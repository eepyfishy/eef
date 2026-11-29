//! Explicit origin/owner read of a validated coordinator checkpoint only.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

impl crate::Runtime {
    pub async fn request_stored_result_command(
        &self,
        request: crate::request_execution::ReceiptInspectionRequest,
    ) -> Result<Value> {
        ensure!(
            request.schema_version == 1 && request.expected_runtime_id == self.instance_id,
            "Stored result query schema/runtime changed"
        );
        self.inspect_stored_result(request.command, None).await
    }

    pub(crate) async fn inspect_stored_result(
        &self,
        command: eefn::request_stored_result::Command,
        origin: Option<&str>,
    ) -> Result<Value> {
        self.engine
            .store
            .stored_result_before(
                command,
                origin.map(str::to_owned),
                self.instance_id.clone(),
                tokio::time::Instant::now() + std::time::Duration::from_secs(5),
            )
            .await
    }
}

/// Pure historical projection. Validation and bounded output assembly stay on
/// the same admitted native reader as the exact journal snapshot.
pub(crate) fn view(
    plan: &crate::task::Plan,
    command: &eefn::request_stored_result::Command,
    origin: Option<&str>,
    runtime_id: &str,
) -> Result<Value> {
    let attempt = crate::request_execution::receipt_attempt(plan, command, origin)?;
    let report = attempt.final_report().cloned();
    let digest = report
        .as_ref()
        .map(|r| eefn::grants::definition_digest(&json!(r)))
        .transpose()?;
    let value = json!(eefn::request_stored_result::Report {
            schema_version:1,report_type:"coordinator_stored_result".into(),success:true,runtime_id:runtime_id.into(),
            id:plan.plan_id.clone(),revision:plan.revision,request_context:plan.goal.request_context.clone().context("Stored request context missing")?,
            binding:eefn::request_stored_result::Binding::from_grant(&attempt.grant)?,
            coordinator_attempt_state:serde_json::to_value(attempt.state)?.as_str().context("Invalid stored attempt state")?.into(),
            source:"coordinator_job_journal".into(),executor_ledger_verified:false,
            availability:if report.is_some(){"saved_report"}else{"no_saved_report"}.into(),report,report_sha256:digest,
            execution_requested:false,automatically_retried:false,reconciled:false,
            note:"Saved coordinator report snapshot only; no executor contact or independent ledger verification. A saved failure/unknown state is not success. No recovery, retry, grant renewal or proof all effects stopped.".into(),
        });
    ensure!(
        eefn::request_stored_result::confirmed(&value, command, origin, Some(runtime_id)),
        "Stored result failed scope/format confirmation"
    );
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eefn::grants::{GrantObserver, GrantReport, ReceiptState};

    async fn fixture() -> (tempfile::TempDir, std::sync::Arc<crate::Runtime>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("owner.json");
        std::fs::write(&path,serde_json::to_vec(&json!({"node":{"host":"127.0.0.1","port":0,"authentication":{"allow_legacy":false}},
            "update":{"policy":"off"},"python":{"plugins":[]},"firmware":{"repository":dir.path().join("firmware")}})).unwrap()).unwrap();
        let runtime = crate::Runtime::initialize(
            crate::config::Config::load(Some(&path)).unwrap(),
            dir.path().join("jobs.db"),
            false,
        )
        .await
        .unwrap();
        (dir, runtime)
    }
    #[tokio::test]
    async fn stored_result_reads_exact_finite_checkpoint_without_executor_or_mutation() {
        let (_dir, runtime) = fixture().await;
        let (p, g, journal) = crate::request_execution::tests::issued(&runtime.engine);
        journal
            .record(&GrantReport::new(
                &g,
                ReceiptState::Accepted,
                Value::Null,
                None,
            ))
            .unwrap();
        let final_report = GrantReport::new(
            &g,
            ReceiptState::Completed,
            json!({"content":"private retained output"}),
            None,
        );
        journal.record(&final_report).unwrap();
        let before = runtime.engine.store.get(&p.plan_id).unwrap();
        let command = eefn::request_stored_result::Command {
            id: p.plan_id.clone(),
            grant_id: g.grant_id.clone(),
        };
        let origin = g.request_context.origin_node();
        let read = runtime
            .inspect_stored_result(command.clone(), Some(origin))
            .await
            .unwrap();
        assert!(eefn::request_stored_result::confirmed(
            &read,
            &command,
            Some(origin),
            Some(&runtime.instance_id)
        ));
        assert_eq!(read["report"], json!(final_report));
        assert_eq!(read["availability"], "saved_report");
        assert_eq!(read["executor_ledger_verified"], false);
        assert!(read.get("receipt").is_none());
        assert!(
            runtime
                .inspect_stored_result(command.clone(), Some("another-origin"))
                .await
                .is_err()
        );
        assert!(
            runtime
                .inspect_stored_result(
                    eefn::request_stored_result::Command {
                        grant_id: uuid::Uuid::new_v4().to_string(),
                        ..command.clone()
                    },
                    Some(origin)
                )
                .await
                .is_err()
        );
        let request = |schema_version, expected_runtime_id| {
            crate::request_execution::ReceiptInspectionRequest {
                schema_version,
                expected_runtime_id,
                command: command.clone(),
            }
        };
        assert!(
            runtime
                .request_stored_result_command(request(1, runtime.instance_id.clone()))
                .await
                .is_ok()
        );
        assert!(
            runtime
                .request_stored_result_command(request(2, runtime.instance_id.clone()))
                .await
                .is_err()
        );
        assert!(
            runtime
                .request_stored_result_command(request(1, uuid::Uuid::new_v4().to_string()))
                .await
                .is_err()
        );
        assert_eq!(
            json!(runtime.engine.store.get(&p.plan_id).unwrap()),
            json!(before)
        );
        assert_eq!(
            runtime
                .node_server
                .connection_counts()
                .await
                .connected_node_count,
            0
        );
        assert!(
            runtime
                .inspect_request_result(command, Some(origin))
                .await
                .is_err(),
            "Old executor-ledger query must not fall back to this checkpoint"
        );
    }
    #[tokio::test]
    async fn stored_result_missing_unknown_failed_and_removed_jobs_never_invent_success() {
        let (_dir, runtime) = fixture().await;
        let (p, g, _) = crate::request_execution::tests::issued(&runtime.engine);
        let command = eefn::request_stored_result::Command {
            id: p.plan_id.clone(),
            grant_id: g.grant_id.clone(),
        };
        let origin = g.request_context.origin_node();
        let missing = runtime
            .inspect_stored_result(command.clone(), Some(origin))
            .await
            .unwrap();
        assert_eq!(missing["availability"], "no_saved_report");
        assert!(missing["report"].is_null());
        assert_eq!(missing["coordinator_attempt_state"], "issued");
        runtime.engine.store.interrupt(&p.plan_id).unwrap();
        let unknown = runtime
            .inspect_stored_result(command, Some(origin))
            .await
            .unwrap();
        assert_eq!(unknown["coordinator_attempt_state"], "unknown");
        assert_eq!(unknown["availability"], "no_saved_report");
        for state in [
            ReceiptState::Completed,
            ReceiptState::Unknown,
            ReceiptState::Rejected,
        ] {
            let (p, g, journal) = crate::request_execution::tests::issued(&runtime.engine);
            if state != ReceiptState::Rejected {
                journal
                    .record(&GrantReport::new(
                        &g,
                        ReceiptState::Accepted,
                        Value::Null,
                        None,
                    ))
                    .unwrap();
            }
            journal
                .record(&GrantReport::new(
                    &g,
                    state,
                    Value::Null,
                    Some("fixture_unsuccessful"),
                ))
                .unwrap();
            let command = eefn::request_stored_result::Command {
                id: p.plan_id.clone(),
                grant_id: g.grant_id.clone(),
            };
            let before = runtime.engine.store.get(&p.plan_id).unwrap();
            let snapshot = runtime
                .inspect_stored_result(command.clone(), Some(g.request_context.origin_node()))
                .await
                .unwrap();
            assert_eq!(
                snapshot["success"], true,
                "Read success is separate from operation outcome"
            );
            assert_eq!(snapshot["report"]["success"], false);
            assert!(snapshot["report"]["data"].is_null());
            assert_eq!(
                json!(runtime.engine.store.get(&p.plan_id).unwrap()),
                json!(before)
            );
            if state != ReceiptState::Unknown {
                runtime.engine.store.remove_finished(&p.plan_id).unwrap();
                assert!(
                    runtime
                        .inspect_stored_result(command, Some(g.request_context.origin_node()))
                        .await
                        .is_err()
                );
            }
        }
    }
}
