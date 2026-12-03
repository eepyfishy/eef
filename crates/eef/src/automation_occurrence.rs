//! Owner adapter-independent reservation service; uses existing jobs and driver.
use crate::Runtime;
use anyhow::{Context, Result, bail};
use eefn::automation_occurrence::{
    OccurrenceCommand, OccurrenceReport, OccurrenceRequest, Reservation,
};
use serde_json::{Value, json};

impl Runtime {
    pub async fn automation_occurrence_command(&self, request: OccurrenceRequest) -> Result<Value> {
        if request.schema_version != 1 || request.expected_runtime_id != self.instance_id {
            bail!("Occurrence schema/coordinator runtime changed");
        }
        let command = &request.command;
        command.validate()?;
        // Journal reads run on bounded native readers and the reservation or
        // archive write on its own native slots, never on this async worker.
        // A saved reservation receipt or a Show, List or ArchiveShow view is still
        // read while the coordinator stops.
        let mut stopping = self.engine.shutdown_receiver();
        let mut source = None;
        if let OccurrenceCommand::Reserve { .. } = command {
            let lookup = command.clone();
            let (retained, plan) = self
                .engine
                .store
                .read_committed(&mut stopping, move |store| store.occurrence_source(&lookup))
                .await?;
            source = plan;
            if let Some(record) = retained {
                return Ok(report(
                    &self.instance_id,
                    command,
                    Some(record),
                    vec![],
                    None,
                    true,
                ));
            }
        }
        let value = if let OccurrenceCommand::Reserve {
            job: _,
            revision,
            plan_sha256,
            policy,
            ..
        } = command
        {
            let plan = source.context("Reservation source missing")?;
            if plan.revision != *revision
                || plan.status != crate::task::PlanStatus::AwaitingApproval
                || plan
                    .planning
                    .as_ref()
                    .is_none_or(|p| p.plan_sha256 != *plan_sha256)
            {
                bail!("Reservation names an exact independently compiled awaiting job");
            }
            let policy_id = policy.clone();
            let policy = self
                .engine
                .store
                .read_committed(&mut stopping, move |store| {
                    store.automation_authorization(&policy_id)
                })
                .await?
                .context("Policy missing")?;
            let limits = policy.creation.limits().context("Policy limits missing")?;
            let driver = crate::request_execution::Driver::new(self);
            for index in 0..plan.tasks.len() {
                let session = driver.session(&plan, index).await?;
                let bounds: eefn::grants::GrantPolicy =
                    serde_json::from_value(session["limits"].clone())?;
                bounds.validate()?;
                if session["issuer_id"] != policy.issuer_id
                    || limits.max_execution_ms > bounds.max_duration_ms
                    || limits.max_result_bytes > bounds.max_result_bytes
                {
                    bail!("Exact occurrence issuer/providers/grant bounds are unavailable");
                }
            }
            self.engine
                .occurrence_checkpoint_before(
                    command.clone(),
                    self.instance_id.clone(),
                    Some(policy.issuer_id.clone()),
                )
                .await?
        } else if matches!(command, OccurrenceCommand::Archive { .. }) {
            self.engine
                .occurrence_checkpoint_before(command.clone(), self.instance_id.clone(), None)
                .await?
        } else {
            // Show, List and ArchiveShow only read.
            let (read, runtime) = (command.clone(), self.instance_id.clone());
            self.engine
                .store
                .read_committed(&mut stopping, move |store| {
                    store.occurrence_checkpoint_now(read.clone(), &runtime, None)
                })
                .await?
        };
        if !eefn::automation_occurrence::confirmed(&value, command, &self.instance_id) {
            bail!(
                "Reservation confirmation failed; inspect exact receipt, never replace or retry automatically"
            );
        }
        Ok(value)
    }
}
pub(crate) fn report(
    runtime: &str,
    command: &OccurrenceCommand,
    reservation: Option<Reservation>,
    items: Vec<Value>,
    next_after: Option<String>,
    reused: bool,
) -> Value {
    json!(OccurrenceReport {
        schema_version: 1,
        report_type: "automation_occurrence".into(),
        runtime_id: runtime.into(),
        command: command.clone(),
        reservation,
        archive: None,
        items,
        next_after,
        reused,
        execution_requested: false,
        timers_started: false,
        automatically_retried: false
    })
}

#[cfg(test)]
mod tests {
    use eefn::automation_occurrence::{OccurrenceCommand, OccurrenceRequest};
    use std::{sync::mpsc, time::Duration};

    #[tokio::test(flavor = "current_thread")]
    async fn occurrence_reads_and_writes_leave_the_async_worker_responsive_while_the_journal_is_held()
     {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("owner.json");
        std::fs::write(&path, serde_json::to_vec(&serde_json::json!({
            "node":{"host":"127.0.0.1","port":0,"authentication":{"allow_legacy":false}},
            "update":{"policy":"off"},"python":{"plugins":[]},"firmware":{"repository":dir.path().join("firmware")}
        })).unwrap()).unwrap();
        let runtime = crate::Runtime::initialize(
            crate::config::Config::load(Some(&path)).unwrap(),
            dir.path().join("owner.db"),
            false,
        )
        .await
        .unwrap();
        let uuid = || uuid::Uuid::new_v4().to_string();
        let commands = [
            OccurrenceCommand::Show { id: uuid() },
            OccurrenceCommand::Archive {
                reservation: uuid(),
                reservation_sha256: "a".repeat(64),
                job: uuid::Uuid::new_v4().simple().to_string(),
                revision: 1,
                operation_id: uuid(),
            },
        ];
        let readers = runtime.engine.store.journal_read_capacity_available();
        let slots = runtime.engine.store.occurrence_checkpoints_available();
        for command in commands {
            let archive = matches!(command, OccurrenceCommand::Archive { .. });
            let store = runtime.engine.store.clone();
            let (ready, observed) = tokio::sync::oneshot::channel();
            let (release, waiting) = mpsc::channel::<()>();
            let holder = std::thread::spawn(move || {
                store.with_test_journal_lock(|_| {
                    ready.send(()).unwrap();
                    let _ = waiting.recv_timeout(Duration::from_secs(10));
                })
            });
            observed.await.unwrap();
            let began = std::time::Instant::now();
            let started = runtime.engine.store.journal_reads_started();
            let worker = runtime.clone();
            let request = OccurrenceRequest {
                schema_version: 1,
                expected_runtime_id: runtime.instance_id.clone(),
                command,
            };
            let pending =
                tokio::spawn(async move { worker.automation_occurrence_command(request).await });
            // The command waits on a native reader or its own native write slot,
            // so this single-threaded runtime keeps running.
            tokio::time::timeout(Duration::from_secs(1), async {
                while if archive {
                    runtime.engine.store.occurrence_checkpoints_available() == slots
                } else {
                    runtime.engine.store.journal_read_capacity_available() == readers
                        || runtime.engine.store.journal_reads_started() == started
                } {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the occurrence command never reached its native worker");
            assert!(!pending.is_finished());
            assert!(began.elapsed() < Duration::from_secs(1));
            release.send(()).unwrap();
            holder.join().unwrap();
            let outcome = tokio::time::timeout(Duration::from_secs(10), pending)
                .await
                .expect("the occurrence command did not finish after the journal was released")
                .unwrap();
            assert!(outcome.is_err(), "an unknown occurrence must be refused");
        }
        runtime.shutdown().await;
    }
}
