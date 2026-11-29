//! Explicit coordinator checkpoint inspection, never an executor-ledger receipt.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use crate::request_receipt::{ReceiptCommand as Command, ReceiptRequest as Request};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub grant_id: String,
    pub grant_sha256: String,
    pub issuer_id: String,
    pub session_id: String,
    pub executor_node: String,
    pub task_id: String,
    pub attempt: u32,
    pub plan_sha256: String,
    pub max_result_bytes: usize,
}
impl Binding {
    pub fn from_grant(grant: &crate::grants::ExecutionGrant) -> Result<Self> {
        grant.validate()?;
        Ok(Self {
            grant_id: grant.grant_id.clone(),
            grant_sha256: crate::grants::definition_digest(&json!(grant))?,
            issuer_id: grant.issuer_id.clone(),
            session_id: grant.session_id.clone(),
            executor_node: grant.executor_node.clone(),
            task_id: grant.task_id.clone(),
            attempt: grant.attempt,
            plan_sha256: grant.plan_sha256.clone(),
            max_result_bytes: grant.limits.max_result_bytes,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub schema_version: u32,
    pub report_type: String,
    /// Confirms this read, not execution success or independent ledger evidence.
    pub success: bool,
    pub runtime_id: String,
    pub id: String,
    pub revision: u64,
    pub request_context: crate::context::RequestContext,
    pub binding: Binding,
    pub coordinator_attempt_state: String,
    pub source: String,
    pub executor_ledger_verified: bool,
    pub availability: String,
    pub report: Option<crate::grants::GrantReport>,
    pub report_sha256: Option<String>,
    pub execution_requested: bool,
    pub automatically_retried: bool,
    pub reconciled: bool,
    pub note: String,
}

pub fn confirmed(
    value: &Value,
    cmd: &Command,
    origin: Option<&str>,
    runtime: Option<&str>,
) -> bool {
    let Ok(r) = serde_json::from_value::<Report>(value.clone()) else {
        return false;
    };
    let b = &r.binding;
    let digest = |s: &str| crate::request_result::valid_digest(s);
    let uuid = |s: &str| {
        crate::job_commands::validate_operation_id(s).is_ok()
            && uuid::Uuid::parse_str(s).is_ok_and(|id| !id.is_nil())
    };
    if cmd.validate().is_err()
        || r.schema_version != 1
        || r.report_type != "coordinator_stored_result"
        || !r.success
        || r.id != cmd.id
        || r.revision == 0
        || b.grant_id != cmd.grant_id
        || !uuid(&r.runtime_id)
        || !uuid(&b.session_id)
        || !digest(&b.grant_sha256)
        || !digest(&b.issuer_id)
        || !digest(&b.plan_sha256)
        || crate::request_drafts::validate_id(&b.task_id).is_err()
        || crate::network::validate_remote_node_id(&b.executor_node).is_err()
        || !(1..=11).contains(&b.attempt)
        || !(1024..=1024 * 1024).contains(&b.max_result_bytes)
        || crate::job_commands::validate_operation_id(r.request_context.request_id()).is_err()
        || crate::network::validate_remote_node_id(r.request_context.origin_node()).is_err()
        || origin.is_some_and(|node| node != r.request_context.origin_node())
        || runtime.is_some_and(|id| id != r.runtime_id)
        || r.source != "coordinator_job_journal"
        || r.executor_ledger_verified
        || r.execution_requested
        || r.automatically_retried
        || r.reconciled
        || r.note.len() > 2048
    {
        return false;
    }
    let Some(report) = &r.report else {
        return r.availability == "no_saved_report"
            && r.report_sha256.is_none()
            && matches!(
                r.coordinator_attempt_state.as_str(),
                "issued" | "accepted" | "unknown"
            );
    };
    r.availability == "saved_report"
        && report.schema_version == 1
        && report.grant_id == b.grant_id
        && report.grant_sha256 == b.grant_sha256
        && report.job_id == r.id
        && report.task_id == b.task_id
        && report.attempt == b.attempt
        && report.executor_node == b.executor_node
        && report.issuer_id == b.issuer_id
        && report.session_id == b.session_id
        && report.plan_sha256 == b.plan_sha256
        && serde_json::to_vec(&report.data).is_ok_and(|bytes| bytes.len() <= b.max_result_bytes)
        && serde_json::to_vec(report)
            .is_ok_and(|bytes| bytes.len() <= b.max_result_bytes + crate::grants::REPORT_HEADROOM)
        && report.accepted == (report.state != crate::grants::ReceiptState::Rejected)
        && report.execution_may_have_started
            == matches!(
                report.state,
                crate::grants::ReceiptState::Completed | crate::grants::ReceiptState::Unknown
            )
        && report.success
            == (report.state == crate::grants::ReceiptState::Completed
                && report.error_code.is_none())
        && report.error_code.as_deref().is_none_or(|s| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
        && match report.state {
            crate::grants::ReceiptState::Completed => {
                r.coordinator_attempt_state == "completed" && report.persisted
            }
            crate::grants::ReceiptState::Unknown => {
                r.coordinator_attempt_state == "unknown"
                    && report.data.is_null()
                    && report.error_code.is_some()
            }
            crate::grants::ReceiptState::Rejected => {
                r.coordinator_attempt_state == "rejected"
                    && !report.persisted
                    && report.data.is_null()
                    && report.error_code.is_some()
            }
            crate::grants::ReceiptState::Accepted => false,
        }
        && r.report_sha256.as_deref().is_some_and(|hash| {
            digest(hash)
                && crate::grants::definition_digest(&json!(report))
                    .is_ok_and(|actual| actual == hash)
        })
}

pub fn confirmed_node(value: &Value, cmd: &Command, node: &str, request_id: &str) -> bool {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Envelope {
        schema_version: u32,
        report_type: String,
        node_id: String,
        request_id: String,
        id: String,
        grant_id: String,
        success: bool,
        execution_requested: bool,
        automatically_retried: bool,
        reconciled: bool,
        note: String,
        result: Option<Value>,
        error_code: Option<String>,
    }
    let Ok(r) = serde_json::from_value::<Envelope>(value.clone()) else {
        return false;
    };
    cmd.validate().is_ok()
        && r.schema_version == 1
        && r.report_type == "request_stored_result"
        && r.node_id == node
        && r.request_id == request_id
        && r.id == cmd.id
        && r.grant_id == cmd.grant_id
        && !r.execution_requested
        && !r.automatically_retried
        && !r.reconciled
        && r.note.len() <= 2048
        && if r.success {
            r.error_code.is_none()
                && r.result
                    .as_ref()
                    .is_some_and(|v| confirmed(v, cmd, Some(node), None))
        } else {
            r.result.is_none() && r.error_code.as_deref() == Some("stored_result_unavailable")
        }
}

impl crate::NodeService {
    pub async fn request_stored_result(&self, req: Request) -> Result<Value> {
        ensure!(
            req.schema_version == 1 && req.expected_node_id == self.node_id,
            "Stored result query schema/node changed"
        );
        req.command.validate()?;
        crate::job_commands::validate_operation_id(&req.request_id)?;
        let result = self
            .submissions
            .request_correlated(
                "requests.stored_result",
                json!(req.command),
                Some(req.request_id.clone()),
            )
            .await;
        let mut report = json!({"schema_version":1,"report_type":"request_stored_result","node_id":self.node_id,
            "request_id":req.request_id,"id":req.command.id,"grant_id":req.command.grant_id,"success":false,
            "execution_requested":false,"automatically_retried":false,"reconciled":false,
            "note":"Read-only coordinator checkpoint, not an independent executor ledger read. No execution, retry, reconciliation or fallback."});
        match result {
            Ok(value) if confirmed(&value, &req.command, Some(&self.node_id), None) => {
                report["success"] = json!(true);
                report["result"] = value;
            }
            _ => report["error_code"] = json!("stored_result_unavailable"),
        }
        Ok(report)
    }
}

pub fn render(value: &Value, command: &Command) -> Result<String> {
    command.validate()?;
    if value["success"] != true {
        return Ok(
            "Saved result unavailable. No work, retry, recovery or fallback was requested.\n"
                .into(),
        );
    }
    let candidate = if value["report_type"] == "request_stored_result" {
        &value["result"]
    } else {
        value
    };
    ensure!(
        confirmed(candidate, command, None, None),
        "Unconfirmed stored result display"
    );
    let report: Report = serde_json::from_value(candidate.clone())?;
    let mut text = format!(
        "Saved result for job {}\nSource: coordinator checkpoint; executor ledger not checked.\nAttempt tracking: {}\n",
        report.id, report.coordinator_attempt_state
    );
    if let Some(result) = report.report {
        text.push_str(if result.success {
            "Saved operation result: success\n"
        } else {
            "Saved operation result: unsuccessful or unknown\n"
        });
        // JSON escapes terminal controls and keeps arbitrary capability data
        // inspectable without assigning it execution or presentation authority.
        text.push_str(&serde_json::to_string_pretty(&result.data)?);
        text.push('\n');
    } else {
        text.push_str("No final report is saved. This does not prove that no work happened.\n");
    }
    text.push_str("No execution, retry or reconciliation requested. Saved completion is not proof all external effects stopped.\n");
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn saved(state: crate::grants::ReceiptState) -> (Value, Command) {
        let g = crate::grants::tests::grant();
        let result = crate::grants::GrantReport::new(
            &g,
            state,
            if state == crate::grants::ReceiptState::Completed {
                json!({"content":"saved\u{1b}[31m"})
            } else {
                Value::Null
            },
            if state == crate::grants::ReceiptState::Completed {
                None
            } else {
                Some("outcome_unknown")
            },
        );
        let hash = crate::grants::definition_digest(&json!(result)).unwrap();
        let cmd = Command {
            id: g.job_id.clone(),
            grant_id: g.grant_id.clone(),
        };
        let value = json!(Report {
            schema_version: 1,
            report_type: "coordinator_stored_result".into(),
            success: true,
            runtime_id: uuid::Uuid::new_v4().to_string(),
            id: g.job_id.clone(),
            revision: 4,
            request_context: g.request_context.clone(),
            binding: Binding::from_grant(&g).unwrap(),
            coordinator_attempt_state: if state == crate::grants::ReceiptState::Completed {
                "completed"
            } else {
                "unknown"
            }
            .into(),
            source: "coordinator_job_journal".into(),
            executor_ledger_verified: false,
            availability: "saved_report".into(),
            report: Some(result),
            report_sha256: Some(hash),
            execution_requested: false,
            automatically_retried: false,
            reconciled: false,
            note: "Historical checkpoint only".into()
        });
        (value, cmd)
    }
    #[test]
    fn stored_result_rejects_substitution_corruption_and_ledger_or_authority_claims() {
        let (good, cmd) = saved(crate::grants::ReceiptState::Completed);
        let origin = good["request_context"]["origin_node"].as_str().unwrap();
        assert!(confirmed(
            &good,
            &cmd,
            Some(origin),
            good["runtime_id"].as_str()
        ));
        assert!(!confirmed(&good, &cmd, Some("another-origin"), None));
        assert!(!confirmed(
            &good,
            &cmd,
            None,
            Some(&uuid::Uuid::new_v4().to_string())
        ));
        assert!(!crate::request_result::confirmed(&good, &cmd, None, None));
        for (pointer, bad) in [
            ("/schema_version", json!(2)),
            ("/executor_ledger_verified", json!(true)),
            ("/execution_requested", json!(true)),
            ("/reconciled", json!(true)),
            ("/automatically_retried", json!(true)),
            ("/source", json!("executor_ledger")),
            ("/availability", json!("retained_final_report")),
            ("/binding/max_result_bytes", json!(0)),
            ("/binding/attempt", json!(12)),
            ("/binding/session_id", json!(uuid::Uuid::nil().to_string())),
            (
                "/report/job_id",
                json!(uuid::Uuid::new_v4().simple().to_string()),
            ),
            ("/report/executor_node", json!("another-node")),
            ("/report/grant_sha256", json!("c".repeat(64))),
            ("/report/data", json!("x".repeat(1024 * 1024 + 1))),
            ("/report/persisted", json!(false)),
            ("/report_sha256", json!("f".repeat(64))),
            ("/coordinator_attempt_state", json!("unknown")),
            ("/note", json!("x".repeat(2049))),
        ] {
            let mut v = good.clone();
            *v.pointer_mut(pointer).unwrap() = bad;
            assert!(!confirmed(&v, &cmd, None, None), "{pointer}");
        }
        let mut added = good.clone();
        added["receipt"] = json!({});
        assert!(!confirmed(&added, &cmd, None, None));
        let request_id = uuid::Uuid::new_v4().to_string();
        let envelope = json!({"schema_version":1,"report_type":"request_stored_result","node_id":origin,"request_id":request_id,
            "id":cmd.id,"grant_id":cmd.grant_id,"success":true,"execution_requested":false,"automatically_retried":false,"reconciled":false,"note":"Snapshot only","result":good});
        assert!(confirmed_node(&envelope, &cmd, origin, &request_id));
        assert!(!confirmed_node(
            &envelope,
            &cmd,
            origin,
            &uuid::Uuid::new_v4().to_string()
        ));
        assert!(!confirmed_node(
            &envelope,
            &cmd,
            "another-origin",
            &request_id
        ));
        let mut bad = envelope;
        bad["retry"] = json!(true);
        assert!(!confirmed_node(&bad, &cmd, origin, &request_id));
    }
    #[test]
    fn stored_result_preserves_missing_and_unknown_evidence_and_renders_controls_as_json() {
        let (good, cmd) = saved(crate::grants::ReceiptState::Completed);
        let plain = render(&good, &cmd).unwrap();
        assert!(plain.contains("coordinator checkpoint"));
        assert!(plain.contains("executor ledger not checked"));
        assert!(!plain.contains('\u{1b}'));
        assert!(plain.contains("\\u001b"));
        let (unknown, unknown_cmd) = saved(crate::grants::ReceiptState::Unknown);
        assert!(confirmed(&unknown, &unknown_cmd, None, None));
        assert!(
            render(&unknown, &unknown_cmd)
                .unwrap()
                .contains("unsuccessful or unknown")
        );
        let mut missing = unknown;
        missing["report"] = Value::Null;
        missing["report_sha256"] = Value::Null;
        missing["availability"] = json!("no_saved_report");
        assert!(confirmed(&missing, &unknown_cmd, None, None));
        assert!(
            render(&missing, &unknown_cmd)
                .unwrap()
                .contains("does not prove")
        );
        missing["coordinator_attempt_state"] = json!("completed");
        assert!(!confirmed(&missing, &unknown_cmd, None, None));
        assert!(
            !render(&json!({"success":false,"error":"PRIVATE_DIAGNOSTIC"}), &cmd)
                .unwrap()
                .contains("PRIVATE_DIAGNOSTIC")
        );
    }
}
