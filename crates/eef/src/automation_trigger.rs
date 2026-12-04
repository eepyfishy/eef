//! Fresh trigger admission through the existing compiler/reservation/grant driver.
//! The bounded timer owns triggering; there is no independent workload runner.
use crate::{
    Runtime,
    jobs::automation_schedules::{Schedule, State, Trigger},
};
use anyhow::{Context, Result, bail, ensure};
use eefn::{
    automation_occurrence::{OccurrenceCommand, OccurrenceRequest},
    request_submission::ConcreteInput,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// The journal state a trigger launch needs, read together on one native
/// reader before the launch timeout starts. Each record is validated by its
/// own query; the launch step's admission fence still revalidates.
pub(crate) struct LaunchSource {
    trigger: Trigger,
    schedule: Schedule,
    /// The policy and definition reads, only when the schedule still owns
    /// fresh admission. Their own errors stay with the launch step, which
    /// records them as a refusal before launch, as before.
    fresh: Option<(
        Result<Option<eefn::automation_policy::Authorization>>,
        Result<Value>,
    )>,
}

fn owns_fresh_admission(schedule: &Schedule, trigger: &str, runtime: &str) -> bool {
    schedule.launch_started_at_ms.is_none()
        && schedule.active_trigger.as_deref() == Some(trigger)
        && schedule.state == State::InFlight
        && schedule.runtime_id == runtime
}

impl Runtime {
    /// The read phase of a trigger launch, run before the launch timeout (which
    /// now covers only the launch step). All journal reads happen here on the
    /// bounded native readers, never on this async worker. The first bounded
    /// attempt is not ended by shutdown, like the synchronous reads it replaces;
    /// the whole phase is bounded to 10 seconds. A read that cannot be completed
    /// starts nothing and writes nothing here: the schedule stays in flight
    /// with no job, and the timer's next poll interrupts it as job_unresolved
    /// on its blocking worker (or shutdown interrupts it). No refusal is
    /// claimed and nothing is retried.
    pub(crate) async fn trigger_launch_source(&self, id: &str) -> Result<LaunchSource> {
        let mut stopping = self.engine.shutdown_receiver();
        let (trigger, runtime) = (id.to_owned(), self.instance_id.clone());
        let read = self
            .engine
            .store
            .read_committed(&mut stopping, move |store| {
                let t = store.trigger_get(&trigger)?;
                let schedule = store.schedule_get(&t.schedule_id)?;
                let fresh = if owns_fresh_admission(&schedule, &t.id, &runtime) {
                    let policy = store.automation_authorization(&schedule.creation.policy);
                    let value = store.automation_command(
                        eefn::automation::AutomationCommand::Show {
                            id: schedule.definition_id.clone(),
                        },
                        None,
                    );
                    Some((policy, value))
                } else {
                    None
                };
                Ok(LaunchSource {
                    trigger: t,
                    schedule,
                    fresh,
                })
            });
        match tokio::time::timeout(std::time::Duration::from_secs(10), read).await {
            Ok(outcome) => {
                outcome.context("Trigger launch source unavailable; nothing was started or retried")
            }
            Err(_) => Err(anyhow::anyhow!(
                "Trigger launch source read timed out; nothing was started or retried"
            )),
        }
    }

    /// The bounded launch step, run under the timer's launch timeout with the
    /// snapshot from [`Self::trigger_launch_source`]. It returns the trigger and
    /// whether the launch was reused; the caller reports the saved outcome with
    /// [`Self::trigger_launch_inspection`] after the timeout, so a slow report
    /// read can never turn a committed launch into a timed-out one.
    pub(crate) async fn launch_automation_trigger(
        &self,
        source: LaunchSource,
    ) -> Result<(Trigger, bool)> {
        let LaunchSource {
            trigger: t,
            schedule,
            fresh,
        } = source;
        let Some((policy, value)) = fresh else {
            return Ok((t, true));
        };
        let outcome = self
            .launch_fresh_trigger(&t, &schedule, policy, value)
            .await;
        let launched = match outcome {
            Ok(launched) => launched,
            Err(error) => {
                // Do not turn a lost/partial local checkpoint into a new receipt or
                // continuation. Already-issued work retains its native lease/result
                // lifecycle. The caller records the failure after the launch
                // timeout (see `trigger_launch_failed`), so the timeout cannot
                // drop the record.
                tracing::warn!(trigger_id=%t.id,%error,"Trigger launch needs inspection; no replay");
                return Err(error);
            }
        };
        Ok((t, !launched))
    }
    /// Records a failed launch (see [`crate::task::TaskEngine::record_trigger_launch_failure`]).
    /// The original error stays first; a record not confirmed is added to it
    /// and logged.
    pub(crate) async fn trigger_launch_failed(
        &self,
        id: &str,
        refusal: bool,
        error: anyhow::Error,
    ) -> anyhow::Error {
        let saved = self
            .engine
            .record_trigger_launch_failure(id, &self.instance_id, refusal)
            .await;
        match saved {
            Ok(()) => error,
            Err(record) => {
                tracing::warn!(trigger_id=%id,error=%format!("{record:#}"),"Trigger launch failure record unconfirmed; inspect the schedule");
                // Context keeps the original error for typed checks.
                let reason = error.to_string();
                error.context(format!(
                    "{reason}; trigger launch failure record unconfirmed ({record:#})"
                ))
            }
        }
    }

    async fn launch_fresh_trigger(
        &self,
        t: &Trigger,
        schedule: &Schedule,
        policy: Result<Option<eefn::automation_policy::Authorization>>,
        value: Result<Value>,
    ) -> Result<bool> {
        let mut stopping = self.engine.shutdown_receiver();
        let policy = policy?.context("Policy missing")?;
        let value = value?;
        let definition: eefn::automation::Definition =
            serde_json::from_value(value["definition"].clone())?;
        let source: crate::task::Plan =
            serde_json::from_value(definition.source.context("Definition removed")?)?;
        // This is a new explicit owner-directed request, not reuse of source LM
        // interpretation, preparation, task IDs, approval or execution evidence.
        let input = ConcreteInput {
            schema_version: 1,
            original_text: format!(
                "Owner-scheduled fixed input for definition {}",
                schedule.definition_id
            ),
            title: source.goal.description.clone(),
            input: policy.scope.input.clone(),
        };
        input.validate()?;
        let (_, age) = self
            .node_server
            .peer_records(&BTreeSet::from([t
                .request_context
                .origin_node()
                .to_owned()]))
            .await?
            .pop()
            .context("Origin node not registered")?;
        if age.as_millis() > u128::from(self.registry.scheduling_policy().freshness_seconds) * 1000
        {
            bail!("Origin node is stale");
        }
        let snapshot = self
            .node_server
            .node_state(t.request_context.origin_node())
            .await
            .context("Origin node disconnected")?;
        let metadata: eefn::context::NodeMetadata = serde_json::from_value(
            snapshot
                .registration
                .get("metadata")
                .cloned()
                .unwrap_or_else(|| json!({})),
        )?;
        if metadata.area != t.request_context.origin_area() {
            bail!("Origin area changed; fixed schedule context cannot be retagged");
        }
        let driver = crate::request_execution::Driver::new(self);
        for index in 0..source.tasks.len() {
            let session = driver.session(&source, index).await?;
            let bounds: eefn::grants::GrantPolicy =
                serde_json::from_value(session["limits"].clone())?;
            bounds.validate()?;
            let limits = policy.creation.limits().context("Policy limits missing")?;
            if session["issuer_id"] != policy.issuer_id
                || limits.max_execution_ms > bounds.max_duration_ms
                || limits.max_result_bytes > bounds.max_result_bytes
            {
                bail!("Exact approved providers/issuer/grant bounds changed");
            }
        }
        if !self
            .engine
            .begin_trigger_launch(&t.id, &self.instance_id, eefn::protocol::now_ms)
            .await?
        {
            return Ok(false);
        };
        let submitted = self
            .origin_concrete_request(input, &t.request_context)
            .await?;
        if submitted["creation_reused"] != false {
            bail!("Existing source receipt cannot trigger implicit continuation");
        }
        let id = submitted["plan"]["id"]
            .as_str()
            .context("Fresh compiled job missing")?;
        let compiled = self.engine.store.get_retrying(id, &mut stopping).await?;
        let reserved = self
            .automation_occurrence_command(OccurrenceRequest {
                schema_version: 1,
                expected_runtime_id: self.instance_id.clone(),
                command: OccurrenceCommand::Reserve {
                    policy: policy.id.clone(),
                    policy_sha256: policy.authorization_sha256.clone(),
                    job: id.into(),
                    revision: compiled.revision,
                    plan_sha256: compiled
                        .planning
                        .as_ref()
                        .context("Fresh compilation missing")?
                        .plan_sha256
                        .clone(),
                    operation_id: t.reservation_id.clone(),
                },
            })
            .await?;
        if reserved["reused"] != false {
            bail!("Existing reservation cannot trigger implicit continuation");
        }
        let approved = self.engine.store.get_retrying(id, &mut stopping).await?;
        self.execute_reviewed(
            eefn::request_execution::ExecuteCommand {
                id: id.into(),
                expected_revision: approved.revision,
                operation_id: t.execution_id.clone(),
                approval_sha256: approved
                    .approval
                    .as_ref()
                    .context("Delegated approval missing")?
                    .approval_sha256
                    .clone(),
            },
            Some(t.request_context.origin_node()),
        )
        .await?;
        Ok(true)
    }
    pub(crate) async fn trigger_launch_inspection(
        &self,
        t: &Trigger,
        reused: bool,
    ) -> Result<Value> {
        // A launch may already be committed: the first read is not ended by
        // shutdown, so the saved outcome is still reported while stopping.
        let mut stopping = self.engine.shutdown_receiver();
        let (trigger, schedule_id) = (t.id.clone(), t.schedule_id.clone());
        // Bounded: the launch step is already decided, so a report that cannot
        // be read in time is an unavailable report, not a launch failure.
        let read = self
            .engine
            .store
            .read_committed(&mut stopping, move |store| {
                Ok((
                    store.trigger_job(&trigger)?,
                    store.schedule_get(&schedule_id)?,
                ))
            });
        let (job, schedule) = tokio::time::timeout(std::time::Duration::from_secs(10), read)
            .await
            .map_err(|_| anyhow::anyhow!("Trigger launch report unavailable; the launch step already finished and nothing was retried, inspect the schedule"))?
            .context("Trigger launch report unavailable; the launch step already finished and nothing was retried, inspect the schedule")?;
        Ok(
            json!({"schema_version":1,"report_type":"automation_trigger_launch","runtime_id":self.instance_id,
            "schedule_id":t.schedule_id,"trigger_id":t.id,"request_operation_id":t.request_context.request_id(),
            "reservation_id":t.reservation_id,"execution_operation_id":t.execution_id,"launch_reused":reused,
            "launch_started_at_ms":if schedule.active_trigger.as_deref()==Some(&t.id) {schedule.launch_started_at_ms} else {None},"schedule_state":schedule.state,
            "job_id":job.as_ref().map(|p|&p.plan_id),"job_status":job.as_ref().map(|p|p.status),
            "execution_requested":job.as_ref().is_some_and(|p|p.execution.is_some()),"automatically_retried":false,
            "note":"Actual retained launch/job state, not completion, readiness or remote-stop proof. Exact launch reuse never resumes partial work."}),
        )
    }
}

impl crate::task::TaskEngine {
    /// The launch start on the trigger checkpoint slots, off the async
    /// worker. A busy journal is waited for until the coordinator stops (the
    /// launch timeout still ends the wait); no new launch starts once it stops.
    /// A start saved after its caller left is interrupted at once, in the same
    /// job, so no launch stays in flight without an owner.
    pub(crate) async fn begin_trigger_launch(
        &self,
        id: &str,
        runtime: &str,
        clock: impl Fn() -> u64 + Clone + Send + 'static,
    ) -> Result<bool> {
        let (id, runtime) = (id.to_owned(), runtime.to_owned());
        // Boxed so the retry state is not embedded in the launch future.
        Box::pin(self.trigger_checkpoint_before("Trigger launch start", None, || {
            let (id, runtime, clock) = (id.clone(), runtime.clone(), clock.clone());
            Box::new(
                move |engine: &crate::task::TaskEngine,
                      current: &dyn Fn() -> Result<()>,
                      before_write: &dyn Fn() -> Result<()>| {
                    current()?;
                    let stopping = engine.shutdown_receiver();
                    let begun = engine.store.trigger_begin_launch_at(
                        &id,
                        &runtime,
                        clock,
                        current,
                        &|commit: &mut dyn FnMut() -> Result<()>| {
                            ensure!(
                                !*stopping.borrow(),
                                "Coordinator is stopping; no new trigger launch"
                            );
                            before_write()?;
                            commit()
                        },
                    )?;
                    if begun && *stopping.borrow() {
                        // Shutdown began between the fence's check and the
                        // commit: interrupt the start so nothing continues it.
                        let stopped = anyhow::anyhow!(
                            "Coordinator stopped as the trigger launch started; nothing was submitted"
                        );
                        return Err(match engine.store.trigger_interrupt_now(&id, "shutdown") {
                            Ok(_) => stopped.context("Trigger launch start interrupted"),
                            Err(error) => stopped.context(format!(
                                "Trigger launch start could not be interrupted ({error:#}); it is interrupted when the journal is next opened"
                            )),
                        });
                    }
                    if let (true, Err(ended)) = (begun, current()) {
                        return Err(
                            match engine.store.trigger_interrupt_now(&id, "launch_failed") {
                                Ok(_) => ended.context(
                                    "Trigger launch start saved after its caller left; interrupted",
                                ),
                                Err(error) => ended.context(format!(
                                    "Trigger launch start saved after its caller left and could not be interrupted ({error:#}); it is interrupted when the journal is next opened"
                                )),
                            },
                        );
                    }
                    Ok(begun)
                },
            )
        }))
        .await
    }

    /// Interrupts the trigger whose launch task was lost (panicked), as
    /// launch_failed, only while that exact trigger is still in flight and its
    /// launch has not started (a started launch is left to the timer's poll,
    /// which settles or interrupts it from its job), on the failure record
    /// slots, waiting like [`Self::record_trigger_launch_failure`].
    pub(crate) async fn record_lost_launch(&self, trigger: &str) -> Result<()> {
        let id = trigger.to_owned();
        Box::pin(
            self.trigger_failure_record_before("Lost trigger launch record", None, || {
                let id = id.clone();
                Box::new(
                    move |engine: &crate::task::TaskEngine,
                          current: &dyn Fn() -> Result<()>,
                          before_write: &dyn Fn() -> Result<()>| {
                        current()?;
                        engine
                            .store
                            .trigger_interrupt_at(
                                &id,
                                "launch_failed",
                                true,
                                current,
                                &|commit: &mut dyn FnMut() -> Result<()>| {
                                    before_write()?;
                                    commit()
                                },
                            )
                            .map(|_| ())
                    },
                )
            }),
        )
        .await
    }

    /// Records a failed launch as interrupted, with the refusal before launch
    /// when `refusal` asks and it still applies, on its own failure record
    /// slots (a launch start waiting on a busy journal cannot take them). Like
    /// the synchronous write it replaces, it waits for a busy journal: an
    /// attempt not observed before its write began is retried until the
    /// coordinator stops (its first attempt still runs after the shutdown
    /// signal), so a refusal is not lost to a time limit.
    pub(crate) async fn record_trigger_launch_failure(
        &self,
        id: &str,
        runtime: &str,
        refusal: bool,
    ) -> Result<()> {
        let (id, runtime) = (id.to_owned(), runtime.to_owned());
        Box::pin(
            self.trigger_failure_record_before("Trigger launch failure record", None, || {
                let (id, runtime) = (id.clone(), runtime.clone());
                Box::new(
                    move |engine: &crate::task::TaskEngine,
                          current: &dyn Fn() -> Result<()>,
                          before_write: &dyn Fn() -> Result<()>| {
                        current()?;
                        let fence = |commit: &mut dyn FnMut() -> Result<()>| {
                            before_write()?;
                            commit()
                        };
                        if refusal {
                            engine
                                .store
                                .trigger_refusal_or_interrupt_at(
                                    &id,
                                    &runtime,
                                    "launch_failed",
                                    current,
                                    &fence,
                                )
                                .map(|_| ())
                        } else {
                            engine
                                .store
                                .trigger_interrupt_at(&id, "launch_failed", false, current, &fence)
                                .map(|_| ())
                        }
                    },
                )
            }),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    #[tokio::test(flavor = "current_thread")]
    async fn trigger_launch_reads_leave_the_async_worker_responsive_while_the_journal_is_held() {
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
        let started = runtime.engine.store.journal_reads_started();
        let capacity = runtime.engine.store.journal_read_capacity_available();
        let began = std::time::Instant::now();
        let worker = runtime.clone();
        let missing = uuid::Uuid::new_v4().to_string();
        let launch = tokio::spawn(async move { worker.trigger_launch_source(&missing).await });
        // The read waits on a native reader, so this current-thread runtime
        // keeps running while the journal is held.
        tokio::time::timeout(Duration::from_secs(1), async {
            while runtime.engine.store.journal_reads_started() == started
                || runtime.engine.store.journal_read_capacity_available() == capacity
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the trigger read never reached a native reader");
        // A synchronous read would have blocked this single thread until the
        // journal was released (up to 10 seconds) and finished the launch.
        assert!(!launch.is_finished());
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "the launch read blocked the async runtime"
        );
        release.send(()).unwrap();
        holder.join().unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(10), launch)
            .await
            .expect("the trigger read did not finish after the journal was released")
            .unwrap();
        assert!(outcome.is_err(), "an unknown trigger must be refused");
        runtime.shutdown().await;
    }
}
