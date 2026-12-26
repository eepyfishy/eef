//! Exact one-operation authority from an owner-pinned TLS coordinator session.
//! A receipt is consumed before acknowledgement/effects. It is never auto-replayed.
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};

pub const MAX_DURATION_MS: u64 = 30_000;
/// Running a model can take minutes (loading it, then generating), so a
/// model part may run for up to 10 minutes. Every other operation, and a
/// model call made for the interpreter, keeps the 30-second limit.
pub const MAX_MODEL_DURATION_MS: u64 = 600_000;
/// The longest any grant for this operation may last.
pub fn duration_ceiling(capability: &str, params: &Value) -> u64 {
    if matches!(capability, "llm.infer" | "vlm.analyze") && params.get("interpreter_task").is_none()
    {
        MAX_MODEL_DURATION_MS
    } else {
        MAX_DURATION_MS
    }
}
fn default_model_duration_ms() -> u64 {
    MAX_MODEL_DURATION_MS
}
const MAX_GRANT_FINALIZATIONS: usize = 128;
const GRANT_FINALIZATION_WAIT: Duration = Duration::from_secs(3);
#[path = "grant_execution_clock.rs"]
mod execution_clock;
#[cfg(test)]
pub(crate) use execution_clock::ControlledClock;
pub(crate) use execution_clock::{ExecutionClock, SystemClock};
#[path = "grant_stop.rs"]
pub mod stop;
#[path = "workload_receipts.rs"]
pub mod workload;
#[path = "workload_journal_worker.rs"]
mod workload_journal_worker;
// Full report identity/flags/error overhead, in addition to bounded output.
pub(crate) const REPORT_HEADROOM: usize = 8192;
/// Durable coordinator journal hook. Called on validated, session-bound reports
/// before acknowledging them to the RPC caller; never relies on broadcast events.
/// The gateway uses bounded owned blocking workers. A started save may outlive
/// cancellation of its async waiter; it must finish without issuing more work.
pub trait GrantObserver: Send + Sync {
    fn record(&self, report: &GrantReport) -> Result<()>;
}
pub fn journal_path(config: &Path) -> std::path::PathBuf {
    let mut name = config.as_os_str().to_os_string();
    name.push(".grant-receipts.sqlite3");
    name.into()
}
fn open_inspection_journal(config: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        journal_path(config),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    db.busy_timeout(Duration::from_millis(200))?;
    Ok(db)
}
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct GrantDenied(pub &'static str);
pub fn denial_code(error: &anyhow::Error) -> &'static str {
    error
        .downcast_ref::<GrantDenied>()
        .map_or("grant_journal_unavailable", |e| e.0)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantRequest {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    pub grant: ExecutionGrant,
    /// The module this work is for (crate::module_commands).
    #[serde(default)]
    pub asked: Option<crate::module_commands::AskedBy>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantAdvertisement {
    pub schema_version: u32,
    pub available: bool,
    pub limits: Option<GrantPolicy>,
    pub deadline_guarantee: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing_mode: Option<String>,
    #[serde(default)]
    pub retained_results: bool,
}
impl GrantAdvertisement {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1
            || self.deadline_guarantee != "rpc_future_only"
            || (self.available && self.limits.is_none())
            || (self.retained_results && !self.available)
            || self
                .timing_mode
                .as_deref()
                .is_some_and(|mode| mode != crate::grant_time::MODE)
        {
            bail!("Invalid grant support advertisement")
        }
        if let Some(p) = &self.limits {
            p.validate()?;
        }
        Ok(())
    }
}
#[derive(Debug, clap::Subcommand)]
pub enum GrantAction {
    /// Read retained stop intent locally; never send another stop or replay work.
    StopReceipt {
        #[arg(long)]
        id: String,
    },
    /// Read owned process exit evidence for a stopped continuous workload locally.
    StopStatus {
        #[arg(long)]
        id: String,
    },
    /// Inspect a consumed receipt locally; no connection or replay.
    Receipt {
        #[arg(long)]
        id: String,
    },
    /// Read an explicitly requested retained final report/output; never replay work.
    Result {
        #[arg(long)]
        id: String,
    },
}
impl GrantAction {
    /// Offline grant commands read the journal directly, without node startup or recovery.
    pub fn inspect_local(&self, config: &Path, node: &str) -> Result<Value> {
        match self {
            Self::Receipt { id } => inspect_consumed(config, node, id),
            Self::Result { id } => inspect_result(config, node, id),
            Self::StopReceipt { id } => stop::inspection::inspect_local(config, node, id),
            Self::StopStatus { id } => crate::workload_stop_exit::inspect_local(config, node, id),
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptRequest {
    pub schema_version: u32,
    pub expected_node_id: String,
    pub grant_id: String,
}

impl crate::NodeService {
    pub fn grant_result(&self, request: ReceiptRequest) -> Result<Value> {
        if request.schema_version != 1 || request.expected_node_id != self.node_id {
            bail!("Invalid grant result schema/node")
        }
        inspect_result(&self.config_path, &self.node_id, &request.grant_id)
    }
    pub fn grant_receipt(&self, request: ReceiptRequest) -> Result<Value> {
        if request.schema_version != 1 || request.expected_node_id != self.node_id {
            bail!("Invalid grant receipt schema/node")
        }
        inspect_consumed(&self.config_path, &self.node_id, &request.grant_id)
    }
}

fn inspect_result(config: &Path, node: &str, id: &str) -> Result<Value> {
    let db = open_inspection_journal(config)?;
    let result = crate::request_result::read_result(&db, node, None, id)?;
    Ok(
        json!({"schema_version":1,"report_type":"node_grant_result","success":true,
        "node_id":node,"grant_id":id,"result":result,
        "execution_requested":false,"automatically_retried":false,"reconciled":false,
        "note":"Explicit read-only retained report/output, not termination, rollback or replay authority. Missing output does not prove no effects. Coordinator tracking is unchanged."}),
    )
}

fn inspect_consumed(config: &Path, node: &str, id: &str) -> Result<Value> {
    crate::job_commands::validate_operation_id(id)?;
    let db = open_inspection_journal(config)?;
    let receipt = crate::request_receipt::read_consumed(&db, node, None, id)?;
    Ok(
        json!({"schema_version":1,"report_type":"node_grant_receipt","success":true,"node_id":node,"grant_id":id,
        "receipt":receipt,"execution_requested":false,"automatically_retried":false,
        "note":"Read-only consumed receipt; accepted may be running or interrupted/uncertain. No output or automatic recovery/replay is provided."}),
    )
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GrantPolicy {
    pub max_receipts: usize,
    pub max_journal_bytes: usize,
    pub max_duration_ms: u64,
    pub max_result_bytes: usize,
    /// This PC's limit for one model part, set by its owner. Not sent to the
    /// coordinator (older coordinators refuse unknown limits); this node
    /// enforces it when the part arrives.
    #[serde(default = "default_model_duration_ms", skip_serializing)]
    pub max_model_duration_ms: u64,
}
impl Default for GrantPolicy {
    fn default() -> Self {
        Self {
            max_receipts: 4096,
            max_journal_bytes: 8 * 1024 * 1024,
            max_duration_ms: MAX_DURATION_MS,
            max_result_bytes: 64 * 1024,
            max_model_duration_ms: MAX_MODEL_DURATION_MS,
        }
    }
}
impl GrantPolicy {
    /// The longest this PC lets one grant for this operation run.
    pub fn duration_limit(&self, capability: &str, params: &Value) -> u64 {
        if duration_ceiling(capability, params) == MAX_MODEL_DURATION_MS {
            self.max_model_duration_ms
        } else {
            self.max_duration_ms
        }
    }
    pub fn validate(&self) -> Result<()> {
        if !(1..=100_000).contains(&self.max_receipts)
            || !(64 * 1024..=64 * 1024 * 1024).contains(&self.max_journal_bytes)
            || !(1..=MAX_DURATION_MS).contains(&self.max_duration_ms)
            || !(1..=MAX_MODEL_DURATION_MS).contains(&self.max_model_duration_ms)
            || !(1024..=1024 * 1024).contains(&self.max_result_bytes)
        {
            bail!("Invalid grant receipt/duration/result bounds")
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantLimits {
    pub max_execution_ms: u64,
    pub max_result_bytes: usize,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionGrant {
    pub schema_version: u32,
    pub grant_id: String,
    pub issuer_id: String,
    pub session_id: String,
    pub executor_node: String,
    pub job_id: String,
    pub task_id: String,
    pub attempt: u32,
    pub plan_sha256: String,
    pub request_context: crate::context::RequestContext,
    pub capability: String,
    pub action: String,
    pub params: Value,
    pub resource_id: Option<String>,
    pub model_id: Option<String>,
    pub backend: Option<String>,
    pub model_role: Option<String>,
    pub priority: i32,
    pub limits: GrantLimits,
    pub reporting: String,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
}
fn hex_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
impl ExecutionGrant {
    pub fn validate(&self) -> Result<()> {
        crate::job_commands::validate_operation_id(&self.grant_id)?;
        crate::job_commands::validate_operation_id(&self.session_id)?;
        if uuid::Uuid::parse_str(&self.session_id)?.is_nil()
            || uuid::Uuid::parse_str(&self.grant_id)?.is_nil()
        {
            bail!("Nil grant/session identity")
        }
        crate::request_drafts::validate_id(&self.job_id)?;
        crate::request_drafts::validate_id(&self.task_id)?;
        crate::network::validate_remote_node_id(&self.executor_node)?;
        crate::network::validate_remote_node_id(self.request_context.origin_node())?;
        crate::job_commands::validate_operation_id(self.request_context.request_id())?;
        if self.schema_version != 1
            || !hex_digest(&self.issuer_id)
            || !hex_digest(&self.plan_sha256)
            || !(1..=11).contains(&self.attempt)
            || !identifier(&self.capability)
            || !identifier(&self.action)
            || !self.params.is_object()
            || serde_json::to_vec(&self.params)?.len() > 64 * 1024
            || !(-1000..=1000).contains(&self.priority)
            || self.reporting != "acceptance_and_completion"
            || !(1..=duration_ceiling(&self.capability, &self.params))
                .contains(&self.limits.max_execution_ms)
            || !(1024..=1024 * 1024).contains(&self.limits.max_result_bytes)
            || self.issued_at_ms == 0
            || self.expires_at_ms <= self.issued_at_ms
            || self.expires_at_ms - self.issued_at_ms
                > duration_ceiling(&self.capability, &self.params)
        {
            bail!("Invalid execution grant scope or limits")
        }
        if self.params.get("interpreter_task").is_some() {
            crate::interpreter_serving::binding(self)?;
        }
        if self.capability == "pipeline.run" {
            crate::pipeline::FinitePipeline::from_grant(self)?;
            return Ok(());
        }
        if self.capability == crate::conditional_pipeline::CAPABILITY {
            crate::conditional_pipeline::ConditionalPipeline::from_grant(self)?;
            return Ok(());
        }
        if self.capability == "peer.transfer" {
            crate::peer::admission::Definition::from_grant(self)?;
            return Ok(());
        }
        OperationShape {
            capability: &self.capability,
            action: &self.action,
            params: &self.params,
            resource_id: self.resource_id.as_deref(),
            model_id: self.model_id.as_deref(),
            backend: self.backend.as_deref(),
            model_role: self.model_role.as_deref(),
        }
        .validate(Some(&self.executor_node))
    }
    pub fn matches_session(&self, issuer: &str, session: &str, node: &str) -> bool {
        self.issuer_id == issuer && self.session_id == session && self.executor_node == node
    }
}

/// Shared operation-shape validation, not a grant, credential, lease or journal
/// claim. A compound definition must eventually be licensed by its own exact
/// reviewed parent; these borrowed fields alone never authorize execution.
pub(crate) struct OperationShape<'a> {
    pub capability: &'a str,
    pub action: &'a str,
    pub params: &'a Value,
    pub resource_id: Option<&'a str>,
    pub model_id: Option<&'a str>,
    pub backend: Option<&'a str>,
    pub model_role: Option<&'a str>,
}
impl OperationShape<'_> {
    pub(crate) fn validate(&self, executor: Option<&str>) -> Result<()> {
        if !self.params.is_object() || serde_json::to_vec(self.params)?.len() > 64 * 1024 {
            bail!("Invalid or oversized operation parameters")
        }
        if !matches!(
            (self.capability, self.action),
            ("system.info" | "system.ping", "run")
                | ("filesystem", "read" | "write" | "list")
                | ("process.exec", "run")
                | ("application.control", "launch" | "list" | "terminate")
                | ("http.request", "send")
                | ("stt.transcribe", "transcribe")
                | ("network.wol", "wake")
                | ("notify.show", "show")
                | ("node.busy", "set" | "clear")
                | ("llm.infer" | "vlm.analyze", "run" | "analyze")
                | ("camera.capture" | "screen.capture", "capture")
                | ("audio.capture", "record")
                | ("audio.play", "play")
                | ("tts.speak", "speak")
                | (
                    "input.control",
                    "type" | "press" | "move" | "click" | "scroll"
                )
        ) {
            bail!(
                "A job cannot do {:?} with {:?}",
                self.action,
                self.capability
            )
        }
        if let Some(resource) = self.resource_id {
            let owned = match executor {
                Some(node) => {
                    let prefix = format!("{node}::");
                    resource.len() > prefix.len() && resource.starts_with(&prefix)
                }
                None => resource.split_once("::").is_some_and(|(node, local)| {
                    !local.is_empty() && crate::network::validate_remote_node_id(node).is_ok()
                }),
            };
            if resource.len() > 256
                || !owned
                || resource.chars().any(char::is_control)
                || self.params["resource_id"] != json!(resource)
            {
                bail!("Grant resource must be exact and belong to its executor")
            }
        } else if self.params.get("resource_id").is_some() {
            bail!("Ungranted physical resource")
        }
        if matches!(self.capability, "llm.infer" | "vlm.analyze") {
            let model = self.model_id.context("Grant requires an exact model")?;
            crate::model_selection::validate_id(model)?;
            let backend = self.backend.context("Grant requires an exact backend")?;
            if !matches!(backend, "ollama" | "llamacpp")
                || self.resource_id.is_some()
                || self.params["model_id"] != json!(model)
                || self.params.get("model").is_some_and(|m| m != &json!(model))
                || self
                    .params
                    .get("backend")
                    .is_some_and(|b| b != &json!(backend))
            {
                bail!("Conflicting granted model/backend")
            }
            if self.model_role.is_some_and(|r| !identifier(r)) {
                bail!("Invalid model role")
            }
        } else if self.model_id.is_some() || self.backend.is_some() || self.model_role.is_some() {
            bail!("Non-model operation cannot claim a model")
        }
        Ok(())
    }
}
/// Explicit sorted-map canonicalization: stable across serde_json feature modes.
pub fn definition_digest(value: &Value) -> Result<String> {
    fn sorted(v: &Value) -> Value {
        match v {
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), sorted(v)))
                    .collect::<std::collections::BTreeMap<_, _>>()
                    .into_iter()
                    .collect(),
            ),
            Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&sorted(
        value,
    ))?)))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptState {
    Accepted,
    Completed,
    Unknown,
    Rejected,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantReport {
    pub schema_version: u32,
    pub state: ReceiptState,
    pub grant_id: String,
    pub grant_sha256: String,
    pub issuer_id: String,
    pub session_id: String,
    pub executor_node: String,
    pub job_id: String,
    pub task_id: String,
    pub attempt: u32,
    pub plan_sha256: String,
    pub accepted: bool,
    pub persisted: bool,
    pub execution_may_have_started: bool,
    pub success: bool,
    pub data: Value,
    pub error_code: Option<String>,
}
impl GrantReport {
    pub fn new(
        g: &ExecutionGrant,
        state: ReceiptState,
        data: Value,
        error_code: Option<&str>,
    ) -> Self {
        Self {
            schema_version: 1,
            state,
            grant_id: g.grant_id.clone(),
            grant_sha256: definition_digest(&json!(g)).expect("Typed grant serialization"),
            issuer_id: g.issuer_id.clone(),
            session_id: g.session_id.clone(),
            executor_node: g.executor_node.clone(),
            job_id: g.job_id.clone(),
            task_id: g.task_id.clone(),
            attempt: g.attempt,
            plan_sha256: g.plan_sha256.clone(),
            accepted: state != ReceiptState::Rejected,
            persisted: state != ReceiptState::Rejected,
            execution_may_have_started: matches!(
                state,
                ReceiptState::Completed | ReceiptState::Unknown
            ),
            success: state == ReceiptState::Completed && error_code.is_none(),
            data,
            error_code: error_code.map(str::to_owned),
        }
    }
    pub fn confirms(&self, g: &ExecutionGrant) -> bool {
        self.schema_version == 1
            && self.grant_id == g.grant_id
            && definition_digest(&json!(g)).is_ok_and(|h| h == self.grant_sha256)
            && self.issuer_id == g.issuer_id
            && self.session_id == g.session_id
            && self.executor_node == g.executor_node
            && self.job_id == g.job_id
            && self.task_id == g.task_id
            && self.attempt == g.attempt
            && self.plan_sha256 == g.plan_sha256
            && self.accepted == (self.state != ReceiptState::Rejected)
            && (!self.persisted || self.accepted)
            && (self.state == ReceiptState::Unknown || self.persisted == self.accepted)
            && self.execution_may_have_started
                == matches!(self.state, ReceiptState::Completed | ReceiptState::Unknown)
            && (!self.success
                || (self.state == ReceiptState::Completed && self.error_code.is_none()))
            && !(self.success
                && g.capability == "process.exec"
                && g.action == "run"
                && self.data.get("success").and_then(Value::as_bool) == Some(false))
            && (!crate::pipeline::is_compound(&g.capability)
                || self.state != ReceiptState::Completed
                || (self.data.is_null()
                    && !self.success
                    && self.error_code.as_deref() == Some("result_too_large"))
                || crate::pipeline_runtime::confirmed_result(g, &self.data).is_ok_and(|success| {
                    self.success == success
                        && self.error_code.as_deref()
                            == if success {
                                None
                            } else {
                                Some("pipeline_stage_unsuccessful")
                            }
                }))
            && (g.capability != "peer.transfer"
                || self.state != ReceiptState::Completed
                || (self.data.is_null()
                    && !self.success
                    && self.error_code.as_deref() == Some("result_too_large"))
                || (self.success
                    && self.error_code.is_none()
                    && crate::peer::admission::confirmed_result(g, &self.data)))
            && (g.params.get("interpreter_task").is_none()
                || self.state != ReceiptState::Completed
                || (self.data.is_null()
                    && !self.success
                    && self.error_code.as_deref() == Some("result_too_large"))
                || (self.success
                    && self.error_code.is_none()
                    && crate::interpreter_serving::confirmed_result(g, &self.data)))
            && (self.state != ReceiptState::Accepted
                || (self.persisted
                    && self.data.is_null()
                    && !self.success
                    && self.error_code.is_none()))
            && serde_json::to_vec(&self.data).is_ok_and(|v| v.len() <= g.limits.max_result_bytes)
            && (self.error_code.as_deref() != Some(crate::process_stop::CAPTURE_STOPPED)
                || (self.state == ReceiptState::Completed
                    && crate::process_stop::capture_observation(g, &self.data).is_some()))
            && self.error_code.as_deref().is_none_or(identifier)
            && match self.state {
                ReceiptState::Rejected | ReceiptState::Unknown => {
                    !self.success && self.data.is_null() && self.error_code.is_some()
                }
                ReceiptState::Completed => self.success == self.error_code.is_none(),
                ReceiptState::Accepted => true,
            }
    }
}
pub struct GrantLedger {
    node_id: String,
    connection: Mutex<Connection>,
    policy: GrantPolicy,
    stops: Arc<stop::Registry>,
    event_workers: Arc<tokio::sync::Semaphore>,
    final_slots: Arc<tokio::sync::Semaphore>,
    final_reporting_failed: std::sync::atomic::AtomicBool,
    workload_worker: workload_journal_worker::JournalWorker,
    grant_final_slots: Arc<Semaphore>,
    grant_final_worker: workload_journal_worker::JournalWorker,
    #[cfg(test)]
    ack_reads_started: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    admission_started: std::sync::atomic::AtomicUsize,
}
// Both operation and continuous receipts share attempt slots and reservation
// accounting. Changing operation kind cannot bypass an unresolved attempt.
fn check_attempt_slot(db: &Connection, scope: &stop::Scope) -> Result<()> {
    if stop::recorded_scope(db, scope)? {
        return Err(GrantDenied("grant_stop_recorded").into());
    }
    let used: i64 = db.query_row(
        "SELECT count(*) FROM execution_receipts WHERE grant_id=?1",
        [&scope.grant_id],
        |r| r.get(0),
    )?;
    let previous: Option<(u32, String)> = db.query_row(
        "SELECT attempt,state FROM execution_receipts WHERE issuer_id=?1 AND job_id=?2 AND task_id=?3 ORDER BY attempt DESC LIMIT 1",
        params![scope.issuer_id,scope.job_id,scope.task_id], |r| Ok((r.get(0)?,r.get(1)?)),
    ).optional()?;
    if used != 0
        || previous.is_some_and(|(attempt, state)| scope.attempt <= attempt || state != "completed")
    {
        return Err(GrantDenied("grant_attempt_replayed_or_unresolved").into());
    }
    Ok(())
}
fn check_receipt_budget(
    db: &Connection,
    policy: &GrantPolicy,
    result_bytes: usize,
    definition_bytes: usize,
    pipeline: bool,
) -> Result<()> {
    let count: i64 = db.query_row("SELECT count(*) FROM execution_receipts", [], |r| r.get(0))?;
    let pages = usize::try_from(db.query_row::<i64, _, _>("PRAGMA page_count", [], |r| r.get(0))?)?;
    let page_size =
        usize::try_from(db.query_row::<i64, _, _>("PRAGMA page_size", [], |r| r.get(0))?)?;
    let reserved: i64 = db.query_row(
        "SELECT coalesce(sum(max_result_bytes+?2+4*?1),0) FROM execution_receipts WHERE state='accepted' AND max_result_bytes>0",
        params![i64::try_from(page_size)?,i64::try_from(REPORT_HEADROOM)?], |r| r.get(0),
    )?;
    let progress_reserved = if crate::pipeline_progress::available(db)? {
        let count: i64 = db.query_row("SELECT count(*) FROM execution_pipeline_progress p JOIN execution_receipts r ON r.grant_id=p.grant_id WHERE r.state='accepted' AND r.max_result_bytes>0", [], |r| r.get(0))?;
        usize::try_from(count)?.saturating_mul(crate::pipeline_progress::JOURNAL_RESERVATION)
    } else {
        0
    };
    if usize::try_from(count)? >= policy.max_receipts
        || pages
            .saturating_mul(page_size)
            .saturating_add(usize::try_from(reserved)?)
            .saturating_add(progress_reserved)
            .saturating_add(workload::event_reserved(db)?)
            .saturating_add(result_bytes)
            .saturating_add(definition_bytes)
            .saturating_add(REPORT_HEADROOM)
            .saturating_add(if pipeline {
                crate::pipeline_progress::JOURNAL_RESERVATION
            } else {
                0
            })
            .saturating_add(4 * page_size)
            > policy.max_journal_bytes
    {
        return Err(GrantDenied("grant_receipt_quota_full").into());
    }
    Ok(())
}
impl GrantLedger {
    pub fn open(path: &Path, policy: GrantPolicy, node_id: &str) -> Result<Arc<Self>> {
        policy.validate()?;
        crate::network::validate_remote_node_id(node_id)?;
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_millis(200))?;
        let check: String = db.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if check != "ok" {
            bail!("Damaged grant journal; retained for recovery")
        }
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if !matches!(version, 0 | 1 | 2 | 3 | 4 | 5 | 6) {
            bail!("Unknown grant journal version; retained for recovery")
        }
        workload::validate_schema(&db, version)?;
        workload::validate_event_orphans(&db)?;
        if crate::pipeline_progress::available(&db)? && version == 0 {
            bail!("Unversioned pipeline observation evidence; retained without initialization")
        }
        if stop::available(&db)? && version == 0 {
            bail!("Unversioned stop evidence; retained without initialization")
        }
        if version == 0 {
            let old: i64 = db.query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='execution_receipts'",
                [],
                |r| r.get(0),
            )?;
            if old != 0 {
                bail!("Unversioned grant receipts; retained for recovery")
            }
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute_batch("CREATE TABLE IF NOT EXISTS execution_receipt_owner(owner TEXT NOT NULL PRIMARY KEY CHECK(owner='node'),node_id TEXT NOT NULL);")?;
            tx.execute(
                "INSERT OR IGNORE INTO execution_receipt_owner VALUES ('node',?1)",
                [node_id],
            )?;
            let owner: String = tx.query_row(
                "SELECT node_id FROM execution_receipt_owner WHERE owner='node'",
                [],
                |r| r.get(0),
            )?;
            if owner != node_id {
                bail!("Grant journal belongs to a different node")
            }
            tx.execute_batch("CREATE TABLE execution_receipts(issuer_id TEXT NOT NULL,job_id TEXT NOT NULL,task_id TEXT NOT NULL,attempt INTEGER NOT NULL,grant_id TEXT NOT NULL UNIQUE,grant_digest TEXT NOT NULL,state TEXT NOT NULL,accepted_ms INTEGER NOT NULL,updated_ms INTEGER NOT NULL,PRIMARY KEY(issuer_id,job_id,task_id,attempt)); PRAGMA user_version=1;")?;
            tx.commit()?;
        }
        let saved_owner: Option<String> = db
            .query_row(
                "SELECT node_id FROM execution_receipt_owner WHERE owner='node'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if saved_owner.is_none() {
            bail!("Damaged grant journal owner; retained for recovery")
        }
        if saved_owner.as_deref().is_some_and(|id| id != node_id) {
            bail!("Grant journal belongs to a different node")
        }
        let invalid:i64=db.query_row("SELECT count(*) FROM execution_receipts WHERE length(issuer_id)!=64 OR length(job_id)!=32 OR length(task_id)!=32 OR attempt<1 OR attempt>11 OR length(grant_id)!=36 OR length(grant_digest)!=64 OR state NOT IN ('accepted','completed','unknown')",[],|r|r.get(0))?;
        if invalid != 0 {
            bail!("Damaged grant receipts; retained for recovery")
        }
        let ids = {
            let mut query = db.prepare("SELECT grant_id FROM execution_receipts")?;
            query
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        // Validate before migrating. Never turn a damaged legacy record into a
        // new schema or admit more work beside malformed retained evidence.
        for id in &ids {
            if workload::is_workload(&db, id)? {
                workload::read(&db, node_id, None, id)?;
            } else {
                crate::request_result::read_result(&db, node_id, None, id)?;
            }
        }
        stop::validate_all(&db, node_id)?;
        db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL;")?;
        let page_size: i64 = db.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        db.pragma_update(
            None,
            "max_page_count",
            i64::try_from(policy.max_journal_bytes)? / page_size,
        )?;
        // Additive migration retains consumed legacy receipts without inventing
        // output/success. Owner/version/metadata checks precede any migration.
        // Older binaries reject version 2; do not overlap or downgrade runtimes.
        if version < 2 {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute_batch("ALTER TABLE execution_receipts ADD COLUMN max_result_bytes INTEGER NOT NULL DEFAULT 0; ALTER TABLE execution_receipts ADD COLUMN report TEXT; ALTER TABLE execution_receipts ADD COLUMN report_sha256 TEXT; PRAGMA user_version=2;")?;
            tx.commit()?;
        }
        if crate::pipeline_progress::available(&db)? {
            crate::pipeline_progress::initialize(&db)?;
        }
        let grant_final_capacity = policy.max_receipts.min(MAX_GRANT_FINALIZATIONS);
        Ok(Arc::new(Self {
            node_id: node_id.into(),
            connection: Mutex::new(db),
            policy,
            stops: Arc::default(),
            event_workers: Arc::new(tokio::sync::Semaphore::new(1)),
            final_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            final_reporting_failed: std::sync::atomic::AtomicBool::new(false),
            workload_worker: workload_journal_worker::JournalWorker::new("eefn-journal", 2),
            grant_final_slots: Arc::new(Semaphore::new(grant_final_capacity)),
            grant_final_worker: workload_journal_worker::JournalWorker::new(
                "eefn-grant-final",
                grant_final_capacity,
            ),
            #[cfg(test)]
            ack_reads_started: Default::default(),
            #[cfg(test)]
            admission_started: Default::default(),
        }))
    }
    pub fn policy(&self) -> &GrantPolicy {
        &self.policy
    }
    pub fn claim(&self, g: &ExecutionGrant) -> Result<()> {
        g.validate()?;
        if g.limits.max_result_bytes > self.policy.max_result_bytes
            || g.limits.max_execution_ms > self.policy.duration_limit(&g.capability, &g.params)
        {
            return Err(GrantDenied("grant_owner_limits_exceeded").into());
        }
        if g.executor_node != self.node_id {
            bail!("Grant journal owner mismatch")
        }
        let digest = definition_digest(&json!(g))?;
        let mut db = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("Grant journal lock unavailable"))?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        check_attempt_slot(&tx, &stop::Scope::from_grant(g)?)?;
        let pipeline = g.capability == "pipeline.run";
        if pipeline && !crate::pipeline_progress::available(&tx)? {
            crate::pipeline_progress::initialize(&tx)?;
        }
        check_receipt_budget(&tx, &self.policy, g.limits.max_result_bytes, 0, pipeline)?;
        let now = i64::try_from(crate::protocol::now_ms())?;
        tx.execute(
            "INSERT INTO execution_receipts(issuer_id,job_id,task_id,attempt,grant_id,grant_digest,state,accepted_ms,updated_ms,max_result_bytes,report) VALUES (?1,?2,?3,?4,?5,?6,'accepted',?7,?7,?8,NULL)",
            params![
                g.issuer_id,
                g.job_id,
                g.task_id,
                g.attempt,
                g.grant_id,
                digest,
                now,
                i64::try_from(g.limits.max_result_bytes)?
            ],
        )?;
        crate::pipeline_progress::initial(&tx, g, u64::try_from(now)?)?;
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn record_pipeline_progress(
        &self,
        g: &ExecutionGrant,
        checkpoint: crate::pipeline_progress::PipelineProgress,
    ) -> Result<crate::pipeline_progress::PipelineProgress> {
        let mut db = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("Grant journal lock unavailable"))?;
        crate::pipeline_progress::update(&mut db, &self.node_id, g, checkpoint)
    }
    fn finish(&self, g: &ExecutionGrant, report: &GrantReport) -> Result<()> {
        if !report.confirms(g) || !report.persisted {
            bail!("Invalid final grant report")
        }
        let state = match report.state {
            ReceiptState::Completed => "completed",
            ReceiptState::Unknown => "unknown",
            _ => bail!("Invalid terminal receipt"),
        };
        let encoded = serde_json::to_string(report)?;
        if encoded.len() > g.limits.max_result_bytes.saturating_add(REPORT_HEADROOM) {
            bail!("Retained report exceeds its reserved bound")
        }
        let db = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("Grant journal lock unavailable"))?;
        let n=db.execute("UPDATE execution_receipts SET state=?2,updated_ms=max(updated_ms,accepted_ms,?3),report=?5,report_sha256=?7 WHERE grant_id=?1 AND grant_digest=?4 AND state='accepted' AND report IS NULL AND report_sha256 IS NULL AND max_result_bytes=?6",
            params![g.grant_id,state,i64::try_from(crate::protocol::now_ms())?,definition_digest(&json!(g))?,encoded,i64::try_from(g.limits.max_result_bytes)?,definition_digest(&json!(report))?])?;
        if n != 1 {
            bail!("Grant receipt changed before completion")
        }
        Ok(())
    }
    pub fn receipt(&self, issuer: &str, grant_id: &str) -> Result<Value> {
        crate::job_commands::validate_operation_id(grant_id)?;
        if !hex_digest(issuer) {
            bail!("Invalid receipt issuer")
        }
        let db = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("Grant journal lock unavailable"))?;
        Ok(json!(crate::request_receipt::read_consumed(
            &db,
            &self.node_id,
            Some(issuer),
            grant_id
        )?))
    }
    pub fn result(&self, issuer: &str, grant_id: &str, expected_digest: &str) -> Result<Value> {
        let db = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("Grant journal lock unavailable"))?;
        let result =
            crate::request_result::read_result(&db, &self.node_id, Some(issuer), grant_id)?;
        if result.receipt.grant_sha256 != expected_digest {
            bail!("Retained report scope changed")
        }
        Ok(json!(result))
    }

    #[cfg(test)]
    pub(crate) async fn wait_for_final_report(&self, grant: &ExecutionGrant) -> Value {
        let digest = definition_digest(&json!(grant)).unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let retained = self
                    .result(&grant.issuer_id, &grant.grant_id, &digest)
                    .unwrap();
                if retained["availability"] == "retained_final_report" {
                    return retained;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Queued grant final report must be retained")
    }
}
pub struct AcceptedGrant {
    grant: ExecutionGrant,
    ledger: Arc<GrantLedger>,
    deadline: Instant,
    accepted: Instant,
    accepted_wall: u64,
    final_slot: Option<OwnedSemaphorePermit>,
    stop: stop::Watch,
    process_stop: Option<tokio::sync::watch::Sender<bool>>,
}
impl Drop for AcceptedGrant {
    fn drop(&mut self) {
        if self.final_slot.is_some() {
            // Connection/task cancellation is not remote/backend termination.
            // Retain uncertainty and consumption while releasing unfinished
            // output reservations when possible. No replay or second write
            // attempt after an explicit final checkpoint failure.
            let report = GrantReport::new(
                &self.grant,
                ReceiptState::Unknown,
                Value::Null,
                Some("grant_runtime_dropped_effects_unknown"),
            );
            let _ = self.queue_final_report(report);
        }
    }
}
impl AcceptedGrant {
    fn queue_final_report(
        &mut self,
        report: GrantReport,
    ) -> Result<oneshot::Receiver<Option<GrantReport>>> {
        let slot = self
            .final_slot
            .take()
            .context("Grant finalization already submitted")?;
        let ledger = self.ledger.clone();
        let grant = self.grant.clone();
        let (reply, receiver) = oneshot::channel();
        self.ledger.grant_final_worker.submit(Box::new(move || {
            // This job may outlive its waiter. It owns the consumed grant scope,
            // report and capacity, with no executing operation or lease sender.
            let saved = ledger.finish(&grant, &report).ok().map(|()| report);
            drop(ledger);
            drop(slot);
            let _ = reply.send(saved);
        }))?;
        Ok(receiver)
    }

    /// Aligned-wall-clock adapter is test-only; release builds require an
    /// authenticated fresh lease proof and expose no timestamp fallback.
    #[cfg(test)]
    pub fn prepare(
        g: ExecutionGrant,
        ledger: Arc<GrantLedger>,
        engine: &crate::NodeEngine,
        issuer: &str,
        session: &str,
        node: &str,
    ) -> Result<Self> {
        let now = crate::protocol::now_ms();
        if now < g.issued_at_ms || now >= g.expires_at_ms {
            return Err(GrantDenied("grant_clock_or_expiry_invalid").into());
        }
        let deadline = Instant::now()
            + Duration::from_millis(g.limits.max_execution_ms.min(g.expires_at_ms - now));
        Self::prepare_deadline(g, ledger, engine, issuer, session, node, deadline, false)
    }
    pub fn prepare_with_lease(
        g: ExecutionGrant,
        ledger: Arc<GrantLedger>,
        engine: &crate::NodeEngine,
        issuer: &str,
        session: &str,
        node: &str,
        lease: crate::grant_time::GrantLease,
    ) -> Result<Self> {
        let deadline = lease
            .deadline(&g)
            .map_err(|_| GrantDenied("grant_lease_changed_or_expired"))?;
        Self::prepare_deadline(g, ledger, engine, issuer, session, node, deadline, false)
    }
    pub(crate) fn prepare_peer_with_lease(
        g: ExecutionGrant,
        ledger: Arc<GrantLedger>,
        engine: &crate::NodeEngine,
        issuer: &str,
        session: &str,
        node: &str,
        lease: crate::grant_time::GrantLease,
    ) -> Result<Self> {
        let deadline = lease
            .deadline(&g)
            .map_err(|_| GrantDenied("grant_lease_changed_or_expired"))?;
        Self::prepare_deadline(g, ledger, engine, issuer, session, node, deadline, true)
    }
    fn prepare_deadline(
        g: ExecutionGrant,
        ledger: Arc<GrantLedger>,
        engine: &crate::NodeEngine,
        issuer: &str,
        session: &str,
        node: &str,
        deadline: Instant,
        peer: bool,
    ) -> Result<Self> {
        g.validate()
            .map_err(|_| GrantDenied("invalid_grant_scope"))?;
        if (g.capability == "peer.transfer") != peer {
            return Err(GrantDenied("peer_delivery_admission_required").into());
        }
        if !g.matches_session(issuer, session, node) {
            return Err(GrantDenied("grant_identity_changed").into());
        }
        if Instant::now() >= deadline {
            return Err(GrantDenied("grant_lease_changed_or_expired").into());
        }
        if g.limits.max_execution_ms > ledger.policy.duration_limit(&g.capability, &g.params)
            || g.limits.max_result_bytes > ledger.policy.max_result_bytes
        {
            return Err(GrantDenied("grant_owner_limits_exceeded").into());
        }
        engine
            .check_grant_admission(&g)
            .map_err(|_| GrantDenied("local_policy_denied_or_changed"))?;
        let final_slot = ledger
            .grant_final_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| GrantDenied("grant_finalization_capacity_full"))?;
        let accepted = Instant::now();
        // Pair both local clocks before the durable claim. Its I/O consumes
        // the existing lease and a clock jump during it must not be hidden
        // by taking a new wall-clock baseline after the write.
        let accepted_wall = crate::protocol::now_ms();
        let deadline = deadline.min(accepted + Duration::from_millis(g.limits.max_execution_ms));
        ledger.claim(&g)?;
        let stop = ledger.watch_stop(&g)?;
        Ok(Self {
            grant: g,
            ledger,
            deadline,
            accepted,
            accepted_wall,
            final_slot: Some(final_slot),
            stop,
            process_stop: None,
        })
    }
    pub fn acknowledgement(&self) -> GrantReport {
        GrantReport::new(&self.grant, ReceiptState::Accepted, Value::Null, None)
    }
    pub(crate) fn execution_deadline(&self) -> std::time::Instant {
        self.deadline
    }
    pub async fn run(mut self, engine: &crate::NodeEngine) -> GrantReport {
        let g = self.grant.clone();
        let process_stop = crate::process_stop::control(&g).map(|(sender, control)| {
            self.process_stop = Some(sender);
            control
        });
        let ledger = self.ledger.clone();
        let execution_deadline = self.deadline;
        let mut params = g.params.clone();
        if let Some(model) = &g.model_id {
            params["model"] = json!(model);
            params["backend"] = json!(g.backend);
        }
        let operation = async {
            if g.params.get("interpreter_task").is_some() {
                crate::interpreter_serving::execute(engine, &g, execution_deadline).await
            } else if crate::pipeline::is_compound(&g.capability) {
                crate::pipeline_runtime::execute(engine, &g, &ledger, execution_deadline).await
            } else {
                engine
                    .execute_with_execution_control(
                        &g.capability,
                        &g.action,
                        params,
                        Some(g.limits.max_result_bytes),
                        Some(tokio::time::Instant::from_std(execution_deadline)),
                        process_stop,
                    )
                    .await
            }
        };
        self.run_operation(engine, operation).await
    }
    /// Shared lease, permission watcher, uncertainty and durable outcome path.
    /// Peer operations must enter through recipient-bound admission, never this
    /// ordinary executor or a separate receipt implementation.
    pub(crate) fn run_operation<F>(
        self,
        engine: &crate::NodeEngine,
        operation: F,
    ) -> impl std::future::Future<Output = GrantReport>
    where
        F: std::future::Future<Output = Result<Value>>,
    {
        // No public/configuration/wire selector can replace the real clock.
        // Return its future directly: another async wrapper stores another
        // operation frame and can overflow stacks for large peer workloads.
        self.run_operation_with_clock(engine, operation, SystemClock)
    }

    pub(crate) async fn run_operation_with_clock<F, C>(
        mut self,
        engine: &crate::NodeEngine,
        operation: F,
        clock: C,
    ) -> GrantReport
    where
        F: std::future::Future<Output = Result<Value>>,
        C: ExecutionClock,
    {
        let g = &self.grant;
        // Retire the executing future before any synchronous final journal I/O.
        // Deadline/policy loss must not keep owned child processes, peer sockets
        // or adapter guards alive merely because storage is blocked. Dropping a
        // waiter still is not proof that remote/external effects have stopped.
        let mut result = {
            tokio::pin!(operation);
            let deadline = self.deadline;
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            let mut process_stopping = false;
            loop {
                if *self.stop.receiver.borrow() && !process_stopping {
                    if let Some(control) = self.process_stop.take() {
                        // This channel belongs only to this admitted native
                        // operation. Continue driving its bounded OS cleanup;
                        // unsupported providers retain the existing unknown path.
                        control.send_replace(true);
                        process_stopping = true;
                    } else {
                        break GrantReport::new(
                            g,
                            ReceiptState::Unknown,
                            Value::Null,
                            Some("grant_stop_requested_effects_unknown"),
                        );
                    }
                }
                let now = clock.wall_ms();
                let expected = self.accepted_wall.saturating_add(
                    clock
                        .elapsed(self.accepted)
                        .as_millis()
                        .try_into()
                        .unwrap_or(u64::MAX),
                );
                if clock.reached(deadline) || now.abs_diff(expected) > 1000 {
                    break GrantReport::new(
                        g,
                        ReceiptState::Unknown,
                        Value::Null,
                        Some("grant_deadline_or_clock_changed"),
                    );
                }
                if engine.check_grant_policy(g).is_err() {
                    break GrantReport::new(
                        g,
                        ReceiptState::Unknown,
                        Value::Null,
                        Some("local_policy_changed"),
                    );
                }
                tokio::select! {
                    biased;
                    _=self.stop.receiver.changed()=>{},
                    _=clock.sleep_until(deadline)=>break GrantReport::new(g,ReceiptState::Unknown,Value::Null,Some("grant_deadline_exceeded")),
                    _=tick.tick()=>{},
                    value=&mut operation=>break match value {
                        Ok(data) if serde_json::to_vec(&data).is_ok_and(|v|v.len()<=g.limits.max_result_bytes)=>completed_outcome(g,data),
                        Ok(_)=>GrantReport::new(g,ReceiptState::Completed,Value::Null,Some("result_too_large")),
                        Err(error)=>{
                            if process_stopping && let Some(stopped) = error.downcast_ref::<crate::process_stop::CaptureStopped>() {
                                stopped.report(g)
                            } else {
                                let code = if process_stopping { "grant_stop_requested_effects_unknown" } else {
                                    error.downcast_ref::<crate::python::BridgeFailure>().map(|failure|failure.code())
                                        .or_else(||error.downcast_ref::<crate::peer::Failure>().map(|failure|failure.code()))
                                        .or_else(||error.downcast_ref::<crate::disruptive::InputRefused>().map(|refused|refused.code()))
                                        .or_else(||error.downcast_ref::<crate::private_folders::Refused>().map(|_|crate::private_folders::CODE))
                                        .unwrap_or("execution_failed_effects_unknown")
                                };
                                GrantReport::new(g, ReceiptState::Unknown, Value::Null, Some(code))
                            }
                        },
                    }
                }
            }
        };
        if result.state == ReceiptState::Completed && clock.reached(self.deadline) {
            result = GrantReport::new(
                g,
                ReceiptState::Unknown,
                Value::Null,
                Some("completion_after_deadline"),
            );
        }
        let pending = self.queue_final_report(result);
        let g = &self.grant;
        let unconfirmed = |code| {
            let mut report = GrantReport::new(g, ReceiptState::Unknown, Value::Null, Some(code));
            report.persisted = false;
            report
        };
        let result = match pending {
            Ok(receiver) => match tokio::time::timeout(GRANT_FINALIZATION_WAIT, receiver).await {
                Ok(Ok(Some(saved))) => saved,
                Ok(_) => unconfirmed("completion_checkpoint_failed"),
                Err(_) => unconfirmed("completion_checkpoint_unconfirmed"),
            },
            Err(_) => unconfirmed("completion_checkpoint_failed"),
        };
        // Test-only, bounded diagnostics for unexpected pipeline uncertainty.
        // Never emit parameters, paths, model output or node identities. Release
        // builds and their deadline/permission behavior are unchanged.
        #[cfg(test)]
        if crate::pipeline::is_compound(&g.capability) && result.state == ReceiptState::Unknown {
            let progress = if result.persisted {
                self.ledger
                    .receipt(&g.issuer_id, &g.grant_id)
                    .ok()
                    .and_then(|receipt| receipt.get("pipeline_progress").cloned())
            } else {
                None
            };
            let progress = progress.map(|value| json!({
                "phase":value.get("phase"),"sequence":value.get("sequence"),
                "completed_steps":value.get("completed_steps"),"total_steps":value.get("total_steps"),
                "retained_encoded_bytes":value.get("retained_encoded_bytes"),
                "resolved_encoded_bytes":value.get("resolved_encoded_bytes")
            }));
            eprintln!(
                "eef test pipeline outcome {}",
                json!({
                    "code":result.error_code,"elapsed_ms":self.accepted.elapsed().as_millis(),
                    "budget_ms":g.limits.max_execution_ms,"persisted":result.persisted,"progress":progress
                })
            );
        }
        result
    }
}

fn completed_outcome(grant: &ExecutionGrant, data: Value) -> GrantReport {
    if grant.capability == "peer.transfer"
        && !crate::peer::admission::confirmed_result(grant, &data)
    {
        return GrantReport::new(
            grant,
            ReceiptState::Unknown,
            Value::Null,
            Some("peer_result_unconfirmed"),
        );
    }
    if crate::pipeline::is_compound(&grant.capability) {
        return match crate::pipeline_runtime::confirmed_result(grant, &data) {
            Ok(success) => GrantReport::new(
                grant,
                ReceiptState::Completed,
                data,
                (!success).then_some("pipeline_stage_unsuccessful"),
            ),
            Err(_) => GrantReport::new(
                grant,
                ReceiptState::Unknown,
                Value::Null,
                Some("pipeline_result_unconfirmed"),
            ),
        };
    }
    // Process completion is not command success. Keep its bounded exit/output
    // evidence and the existing completed-but-unsuccessful report contract so
    // the coordinator fails the task and cancels unissued dependencies. Other
    // capability payloads may legitimately contain an unrelated `success` key.
    let error = (grant.capability == "process.exec"
        && grant.action == "run"
        && data.get("success").and_then(Value::as_bool) == Some(false))
    .then_some("process_exit_unsuccessful");
    GrantReport::new(grant, ReceiptState::Completed, data, error)
}

#[cfg(test)]
#[path = "grant_cleanup_tests.rs"]
mod cleanup_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    #[test]
    fn a_structural_pipeline_never_authorizes_an_existing_one_operation_grant() {
        let definition: crate::pipeline::FinitePipeline =
            serde_json::from_value(json!({"schema_version":1,"max_retained_bytes":1024,
            "steps":[{"id":"inspect","capability":"system.info","action":"run","params":{}}]}))
            .unwrap();
        definition.validate().unwrap();
        let mut attempted = grant();
        attempted.capability = "pipeline.run".into();
        attempted.params = json!({"pipeline":definition});
        attempted.validate().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let disabled = crate::NodeEngine::new(false, vec![], directory.path().into()).unwrap();
        assert!(
            disabled.check_grant_admission(&attempted).is_err(),
            "shape is not runtime enablement or node permission"
        );
        assert!(!crate::engine::CAPABILITIES.contains(&"pipeline.run"));
        assert!(crate::execution_boundary::require_control("pipeline.run").is_err());
    }
    #[test]
    fn completed_process_failure_preserves_exit_evidence_but_never_claims_success() {
        let mut g = grant();
        g.capability = "process.exec".into();
        g.params = json!({"program":"owner-selected-tool"});
        let data = json!({"success":false,"exit_code":17,"stdout":"bounded output","stderr":"failed check","truncated":false});
        let report = completed_outcome(&g, data.clone());
        assert_eq!(report.state, ReceiptState::Completed);
        assert!(!report.success);
        assert_eq!(
            report.error_code.as_deref(),
            Some("process_exit_unsuccessful")
        );
        assert_eq!(report.data, data);
        assert!(report.confirms(&g));
        let old_false_success = GrantReport::new(&g, ReceiptState::Completed, data, None);
        assert!(
            !old_false_success.confirms(&g),
            "Older/forged false-success reports must not validate or authorize recovery"
        );
        let successful = completed_outcome(&g, json!({"success":true,"exit_code":0}));
        assert!(successful.success);
        assert!(successful.error_code.is_none());
        assert!(successful.confirms(&g));
    }
    #[test]
    fn arbitrary_payload_success_fields_do_not_reinterpret_other_capabilities() {
        let g = grant();
        let data = json!({"success":false,"exit_code":17});
        let report = completed_outcome(&g, data.clone());
        assert!(report.success);
        assert!(report.error_code.is_none());
        assert_eq!(report.data, data);
        assert!(report.confirms(&g));
    }
    #[tokio::test]
    async fn dropped_grant_retains_uncertainty_without_replay_and_never_overwrites_completed_evidence()
     {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("receipts.db");
        let ledger = GrantLedger::open(&path, Default::default(), "owner").unwrap();
        let g = grant();
        let engine = engine(dir.path());
        let accepted = AcceptedGrant::prepare(
            g.clone(),
            ledger.clone(),
            &engine,
            &g.issuer_id,
            &g.session_id,
            "owner",
        )
        .unwrap();
        assert_eq!(
            ledger
                .result(
                    &g.issuer_id,
                    &g.grant_id,
                    &definition_digest(&json!(g)).unwrap()
                )
                .unwrap()["availability"],
            "no_final_checkpoint"
        );
        drop(accepted);
        let unknown: crate::request_result::RetainedResult =
            serde_json::from_value(ledger.wait_for_final_report(&g).await).unwrap();
        assert_eq!(unknown.receipt.state, "unknown");
        assert!(unknown.confirms(&g));
        let report = unknown.report.as_ref().unwrap();
        assert!(!report.success);
        assert!(report.data.is_null());
        assert_eq!(
            report.error_code.as_deref(),
            Some("grant_runtime_dropped_effects_unknown")
        );
        assert!(
            AcceptedGrant::prepare(
                g.clone(),
                ledger.clone(),
                &engine,
                &g.issuer_id,
                &g.session_id,
                "owner"
            )
            .is_err()
        );
        let completed = grant();
        let accepted = AcceptedGrant::prepare(
            completed.clone(),
            ledger.clone(),
            &engine,
            &completed.issuer_id,
            &completed.session_id,
            "owner",
        )
        .unwrap();
        let report = accepted.run(&engine).await;
        assert!(report.success);
        let saved = ledger
            .result(
                &completed.issuer_id,
                &completed.grant_id,
                &definition_digest(&json!(completed)).unwrap(),
            )
            .unwrap();
        assert_eq!(
            saved["report"],
            json!(report),
            "normal completion must not run the dropped-runtime checkpoint"
        );
        drop(ledger);
        let reopened = GrantLedger::open(&path, Default::default(), "owner").unwrap();
        assert_eq!(
            json!(
                reopened
                    .result(
                        &g.issuer_id,
                        &g.grant_id,
                        &definition_digest(&json!(g)).unwrap()
                    )
                    .unwrap()
            ),
            json!(unknown)
        );
    }
    pub(crate) fn grant() -> ExecutionGrant {
        let now = crate::protocol::now_ms();
        ExecutionGrant {
            schema_version: 1,
            grant_id: uuid::Uuid::new_v4().to_string(),
            issuer_id: "a".repeat(64),
            session_id: uuid::Uuid::new_v4().to_string(),
            executor_node: "owner".into(),
            job_id: uuid::Uuid::new_v4().simple().to_string(),
            task_id: uuid::Uuid::new_v4().simple().to_string(),
            attempt: 1,
            plan_sha256: "b".repeat(64),
            request_context: crate::context::RequestContext::new(
                uuid::Uuid::new_v4().to_string(),
                "owner".into(),
                vec!["Room".into()],
            )
            .unwrap(),
            capability: "system.ping".into(),
            action: "run".into(),
            params: json!({}),
            resource_id: None,
            model_id: None,
            backend: None,
            model_role: None,
            priority: 0,
            limits: GrantLimits {
                max_execution_ms: 5000,
                max_result_bytes: 65536,
            },
            reporting: "acceptance_and_completion".into(),
            issued_at_ms: now - 1,
            expires_at_ms: now + 10_000,
        }
    }

    #[test]
    fn fractional_result_round_trips_preserve_integrity_digest() {
        let g = grant();
        // Timestamp-scale floats plus signed fractions/subnormals. A default
        // approximate decimal parser may change a last bit after storage/wire
        // decode; valid retained evidence must not fail its exact checksum.
        for index in 0..512_u64 {
            let sample = f64::from_bits(0x41dab2de80000000 + index * 7919);
            let report = GrantReport::new(
                &g,
                ReceiptState::Completed,
                json!({"time":sample,"signed":-sample,"tiny":f64::from_bits(index+1),"fraction":sample/7.0}),
                None,
            );
            let encoded = serde_json::to_vec(&report).unwrap();
            let decoded: GrantReport = serde_json::from_slice(&encoded).unwrap();
            assert_eq!(
                definition_digest(&json!(report)).unwrap(),
                definition_digest(&json!(decoded)).unwrap(),
                "Valid numeric evidence changed at sample {index}"
            );
            assert_eq!(serde_json::to_vec(&decoded).unwrap(), encoded);
        }
    }
    fn engine(dir: &Path) -> crate::NodeEngine {
        crate::NodeEngine::new(false, vec![], dir.to_owned()).unwrap()
    }
    #[test]
    fn strict_scope_and_report_reject_authority_widening() {
        let g = grant();
        g.validate().unwrap();
        let mut raw = json!(g);
        raw["permissions"] = json!(true);
        assert!(serde_json::from_value::<ExecutionGrant>(raw).is_err());
        let mutations: [fn(&mut ExecutionGrant); 6] = [
            |g: &mut ExecutionGrant| g.session_id = uuid::Uuid::nil().to_string(),
            |g: &mut ExecutionGrant| g.executor_node = "local".into(),
            |g: &mut ExecutionGrant| g.capability = "node.configure".into(),
            |g: &mut ExecutionGrant| g.limits.max_execution_ms = 30001,
            |g: &mut ExecutionGrant| g.params["resource_id"] = json!("other::cam"),
            |g: &mut ExecutionGrant| g.model_id = Some("ungranted".into()),
        ];
        for mutate in mutations {
            let mut bad = g.clone();
            mutate(&mut bad);
            assert!(bad.validate().is_err());
        }
        let ack = GrantReport::new(&g, ReceiptState::Accepted, Value::Null, None);
        assert!(ack.confirms(&g));
        let mut bad = ack.clone();
        bad.persisted = false;
        assert!(!bad.confirms(&g));
        let mut bad = ack.clone();
        bad.execution_may_have_started = true;
        assert!(!bad.confirms(&g));
        let mut bad = ack.clone();
        bad.grant_sha256 = "c".repeat(64);
        assert!(!bad.confirms(&g));
        let result = GrantReport::new(&g, ReceiptState::Completed, json!({"ok":true}), None);
        assert!(result.confirms(&g));
        let mut bad = result;
        bad.persisted = false;
        assert!(!bad.confirms(&g));
        let mut vision = g.clone();
        vision.capability = "llm.infer".into();
        vision.model_id = Some("m".into());
        vision.backend = Some("ollama".into());
        vision.params = json!({"model_id":"m","prompt":"x"});
        vision.validate().unwrap();
        vision.params["backend"] = json!("llamacpp");
        assert!(vision.validate().is_err());
    }
    #[test]
    fn model_parts_may_run_longer_only_where_the_pc_allows() {
        let plain = json!({});
        assert_eq!(duration_ceiling("llm.infer", &plain), MAX_MODEL_DURATION_MS);
        assert_eq!(
            duration_ceiling("vlm.analyze", &plain),
            MAX_MODEL_DURATION_MS
        );
        let interpreter = json!({"interpreter_task": {}});
        assert_eq!(duration_ceiling("llm.infer", &interpreter), MAX_DURATION_MS);
        assert_eq!(duration_ceiling("system.ping", &plain), MAX_DURATION_MS);
        let mut policy = GrantPolicy::default();
        assert_eq!(
            policy.duration_limit("llm.infer", &plain),
            MAX_MODEL_DURATION_MS
        );
        policy.max_model_duration_ms = 90_000;
        policy.validate().unwrap();
        assert_eq!(policy.duration_limit("llm.infer", &plain), 90_000);
        assert_eq!(
            policy.duration_limit("system.ping", &plain),
            MAX_DURATION_MS
        );
        // Never sent to a coordinator, which may be older and refuse it.
        let sent = serde_json::to_value(&policy).unwrap();
        assert!(sent.get("max_model_duration_ms").is_none());
        let saved: GrantPolicy =
            serde_json::from_value(json!({"max_model_duration_ms": 90_000})).unwrap();
        assert_eq!(saved.max_model_duration_ms, 90_000);
        policy.max_model_duration_ms = MAX_MODEL_DURATION_MS + 1;
        assert!(policy.validate().is_err());
        let mut long = grant();
        long.limits.max_execution_ms = MAX_DURATION_MS + 1;
        long.expires_at_ms = long.issued_at_ms + MAX_DURATION_MS + 1;
        assert!(long.validate().is_err(), "a ping keeps the 30-second limit");
    }
    #[test]
    fn racing_receipts_replay_and_quota_fail_before_effects() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("receipts.db");
        let ledger = GrantLedger::open(
            &path,
            GrantPolicy {
                max_receipts: 1,
                ..Default::default()
            },
            "owner",
        )
        .unwrap();
        let g = grant();
        let independent = GrantLedger::open(
            &path,
            GrantPolicy {
                max_receipts: 1,
                ..Default::default()
            },
            "owner",
        )
        .unwrap();
        let barrier = std::sync::Barrier::new(24);
        let wins = std::thread::scope(|s| {
            let futures = (0..24)
                .map(|index| {
                    let handle = if index % 2 == 0 {
                        &ledger
                    } else {
                        &independent
                    };
                    let barrier = &barrier;
                    let g = &g;
                    s.spawn(move || {
                        barrier.wait();
                        handle.claim(g).is_ok()
                    })
                })
                .collect::<Vec<_>>();
            futures
                .into_iter()
                .map(|f| f.join().unwrap())
                .filter(|ok| *ok)
                .count()
        });
        assert_eq!(wins, 1);
        assert!(ledger.claim(&g).is_err());
        assert_eq!(
            ledger.receipt(&g.issuer_id, &g.grant_id).unwrap()["state"],
            "accepted"
        );
        let another = grant();
        assert_eq!(
            denial_code(&ledger.claim(&another).unwrap_err()),
            "grant_receipt_quota_full"
        );
        let mut higher = g.clone();
        higher.attempt = 2;
        higher.grant_id = uuid::Uuid::new_v4().to_string();
        assert!(ledger.claim(&higher).is_err());
        drop(ledger);
        drop(independent);
        let reopened = GrantLedger::open(&path, Default::default(), "owner").unwrap();
        assert!(reopened.claim(&g).is_err());
        assert!(reopened.claim(&higher).is_err());
        assert!(reopened.receipt(&"c".repeat(64), &g.grant_id).is_err());
        assert!(GrantLedger::open(&path, Default::default(), "other").is_err());
    }
    #[tokio::test]
    async fn preparation_requires_exact_session_clock_policy_and_durable_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let ledger =
            GrantLedger::open(&dir.path().join("receipts.db"), Default::default(), "owner")
                .unwrap();
        let engine = engine(dir.path());
        let g = grant();
        assert!(
            AcceptedGrant::prepare(
                g.clone(),
                ledger.clone(),
                &engine,
                "other",
                &g.session_id,
                "owner"
            )
            .is_err()
        );
        let mut expired = g.clone();
        expired.expires_at_ms = expired.issued_at_ms + 1;
        assert!(
            AcceptedGrant::prepare(
                expired,
                ledger.clone(),
                &engine,
                &g.issuer_id,
                &g.session_id,
                "owner"
            )
            .is_err()
        );
        let mut future = g.clone();
        future.issued_at_ms = crate::protocol::now_ms() + 1000;
        future.expires_at_ms = future.issued_at_ms + 1000;
        assert!(
            AcceptedGrant::prepare(
                future,
                ledger.clone(),
                &engine,
                &g.issuer_id,
                &g.session_id,
                "owner"
            )
            .is_err()
        );
        let mut denied = g.clone();
        denied.capability = "filesystem".into();
        denied.action = "write".into();
        denied.params = json!({"path":"out","content":"data"});
        assert!(
            AcceptedGrant::prepare(
                denied.clone(),
                ledger.clone(),
                &engine,
                &g.issuer_id,
                &g.session_id,
                "owner"
            )
            .is_err()
        );
        assert!(ledger.receipt(&g.issuer_id, &denied.grant_id).is_err());
        let prepared = AcceptedGrant::prepare(
            g.clone(),
            ledger.clone(),
            &engine,
            &g.issuer_id,
            &g.session_id,
            "owner",
        )
        .unwrap();
        assert!(prepared.acknowledgement().confirms(&g));
        assert_eq!(
            ledger.receipt(&g.issuer_id, &g.grant_id).unwrap()["state"],
            "accepted"
        );
        let done = prepared.run(&engine).await;
        assert!(done.success);
        assert!(done.confirms(&g));
        assert_eq!(
            ledger.receipt(&g.issuer_id, &g.grant_id).unwrap()["state"],
            "completed"
        );
        assert!(
            AcceptedGrant::prepare(
                g.clone(),
                ledger.clone(),
                &engine,
                &g.issuer_id,
                &g.session_id,
                "owner"
            )
            .is_err()
        );
        let mut later = grant();
        later.limits.max_execution_ms = 1;
        let prepared = AcceptedGrant::prepare(
            later.clone(),
            ledger.clone(),
            &engine,
            &later.issuer_id,
            &later.session_id,
            "owner",
        )
        .unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        let timed = prepared.run(&engine).await;
        assert_eq!(timed.state, ReceiptState::Unknown);
        assert!(timed.confirms(&later));
        assert_eq!(
            ledger.receipt(&later.issuer_id, &later.grant_id).unwrap()["state"],
            "unknown"
        );
    }
    #[tokio::test]
    async fn saved_permission_revocation_rejects_prepared_work_without_restart() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("node.json");
        let policy: crate::NodePolicy = serde_json::from_value(
            json!({"filesystem":{"write":true},"full_access":["filesystem.write"]}),
        )
        .unwrap();
        std::fs::write(
            &config,
            serde_json::to_vec(&json!({"node_id":"owner","permissions":policy})).unwrap(),
        )
        .unwrap();
        let service = crate::NodeService::new(config, "owner".into());
        let engine = engine(dir.path())
            .with_policy(policy)
            .unwrap()
            .with_service(service.clone());
        let ledger =
            GrantLedger::open(&dir.path().join("receipts.db"), Default::default(), "owner")
                .unwrap();
        let mut g = grant();
        let out = dir.path().join("effect.txt");
        g.capability = "filesystem".into();
        g.action = "write".into();
        g.params = json!({"path":out,"content":"must not happen"});
        let prepared = AcceptedGrant::prepare(
            g.clone(),
            ledger.clone(),
            &engine,
            &g.issuer_id,
            &g.session_id,
            "owner",
        )
        .unwrap();
        service
            .save_configuration(json!({"node_id":"owner","permissions":{}}))
            .unwrap();
        let report = prepared.run(&engine).await;
        assert_eq!(report.state, ReceiptState::Unknown);
        assert!(!out.exists());
        assert!(
            AcceptedGrant::prepare(
                grant(),
                ledger,
                &engine,
                &g.issuer_id,
                &g.session_id,
                "owner"
            )
            .is_err()
        ); // A different session is denied too.
    }
    #[tokio::test]
    async fn typed_feature_denial_rejects_prepared_work_without_restart_or_effects() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("node.json");
        let policy: crate::NodePolicy = serde_json::from_value(
            json!({"filesystem":{"write":true},"full_access":["filesystem.write"]}),
        )
        .unwrap();
        std::fs::write(
            &config,
            serde_json::to_vec(&json!({"node_id":"owner","permissions":policy})).unwrap(),
        )
        .unwrap();
        let service = crate::NodeService::new(config, "owner".into());
        let engine = Arc::new(
            engine(dir.path())
                .with_policy(policy)
                .unwrap()
                .with_service(service.clone()),
        );
        let runtime = uuid::Uuid::new_v4().to_string();
        service.live.lock().unwrap()["runtime_id"] = json!(runtime);
        let _binding = service.attach_preview_runtime(&engine, runtime.clone());
        let ledger =
            GrantLedger::open(&dir.path().join("receipts.db"), Default::default(), "owner")
                .unwrap();
        let mut g = grant();
        let effect = dir.path().join("must-not-exist.txt");
        g.capability = "filesystem".into();
        g.action = "write".into();
        g.params = json!({"path":effect,"content":"not allowed after denial"});
        let prepared = AcceptedGrant::prepare(
            g.clone(),
            ledger.clone(),
            &engine,
            &g.issuer_id,
            &g.session_id,
            "owner",
        )
        .unwrap();
        let request = crate::permission_commands::PermissionRequest {
            schema_version: 1,
            expected_node_id: "owner".into(),
            expected_runtime_id: runtime,
            command: crate::permission_commands::PermissionCommand::Show {},
        };
        let inspected = service.permission_command(request.clone(), false).unwrap();
        let denied = service
            .permission_command(
                crate::permission_commands::PermissionRequest {
                    command: crate::permission_commands::PermissionCommand::Set {
                        feature: crate::permission_commands::Feature::FilesystemWrite,
                        enabled: false,
                        expected_digest: inspected["saved_digest"].as_str().unwrap().into(),
                    },
                    ..request
                },
                false,
            )
            .unwrap();
        assert_eq!(denied["restart_requested"], false);
        let report = prepared.run(&engine).await;
        assert_eq!(report.state, ReceiptState::Unknown);
        assert!(!effect.exists());
        assert!(
            !service.read_config().unwrap()["permissions"]["filesystem"]["write"]
                .as_bool()
                .unwrap()
        );
    }
    #[test]
    fn corrupt_journal_is_not_recreated_and_canonical_digest_is_stable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("receipts.db");
        std::fs::write(&path, b"damaged private receipt file").unwrap();
        assert!(GrantLedger::open(&path, Default::default(), "owner").is_err());
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"damaged private receipt file"
        );
        assert_eq!(
            definition_digest(&json!({"b":[{"z":1,"a":2}],"a":0})).unwrap(),
            definition_digest(&serde_json::from_str(r#"{"a":0,"b":[{"a":2,"z":1}]}"#).unwrap())
                .unwrap()
        );
        assert_ne!(
            journal_path(Path::new("node.json")),
            journal_path(Path::new("node.yaml"))
        );
    }
    #[test]
    fn local_receipt_inspection_never_creates_replays_or_exports_parameters() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("node.json");
        let path = journal_path(&config);
        let service = crate::NodeService::new(config, "owner".into());
        let g = grant();
        let request = || ReceiptRequest {
            schema_version: 1,
            expected_node_id: "owner".into(),
            grant_id: g.grant_id.clone(),
        };
        assert!(service.grant_receipt(request()).is_err());
        assert!(!path.exists());
        let ledger = GrantLedger::open(&path, Default::default(), "owner").unwrap();
        ledger.claim(&g).unwrap();
        let before = std::fs::read(&path).unwrap();
        let report = service.grant_receipt(request()).unwrap();
        assert_eq!(report["receipt"]["state"], "accepted");
        assert_eq!(report["execution_requested"], false);
        assert_eq!(report["automatically_retried"], false);
        assert!(report.get("params").is_none());
        assert!(report["receipt"].get("request_context").is_none());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let mut wrong = request();
        wrong.expected_node_id = "other".into();
        assert!(service.grant_receipt(wrong).is_err());
        let mut future = request();
        future.schema_version = 2;
        assert!(service.grant_receipt(future).is_err());
        assert!(serde_json::from_value::<ReceiptRequest>(json!({"schema_version":1,"expected_node_id":"owner","grant_id":g.grant_id,"replay":true})).is_err());
    }
    #[test]
    fn existing_future_or_damaged_receipt_metadata_is_not_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("receipts.db");
        drop(GrantLedger::open(&path, Default::default(), "owner").unwrap());
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA user_version=99;").unwrap();
        drop(db);
        let before = std::fs::read(&path).unwrap();
        assert!(GrantLedger::open(&path, Default::default(), "owner").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA user_version=1; DELETE FROM execution_receipt_owner;")
            .unwrap();
        drop(db);
        let before = std::fs::read(&path).unwrap();
        assert!(GrantLedger::open(&path, Default::default(), "owner").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn final_reports_are_atomic_bounded_durable_and_explicitly_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("node.json");
        let path = journal_path(&config);
        let service = crate::NodeService::new(config, "owner".into());
        let g = grant();
        let request = || ReceiptRequest {
            schema_version: 1,
            expected_node_id: "owner".into(),
            grant_id: g.grant_id.clone(),
        };
        assert!(service.grant_result(request()).is_err());
        assert!(!path.exists());
        let ledger = GrantLedger::open(&path, Default::default(), "owner").unwrap();
        ledger.claim(&g).unwrap();
        let pending = service.grant_result(request()).unwrap();
        assert_eq!(pending["result"]["availability"], "no_final_checkpoint");
        assert!(pending["result"].get("report").is_none());
        let good = GrantReport::new(
            &g,
            ReceiptState::Completed,
            json!({"content":"private completed result"}),
            None,
        );
        let mut bad = good.clone();
        bad.data = json!("x".repeat(g.limits.max_result_bytes + 1));
        assert!(ledger.finish(&g, &bad).is_err());
        assert_eq!(
            ledger.receipt(&g.issuer_id, &g.grant_id).unwrap()["state"],
            "accepted"
        );
        bad = good.clone();
        bad.grant_sha256 = "c".repeat(64);
        assert!(ledger.finish(&g, &bad).is_err());
        ledger.finish(&g, &good).unwrap();
        assert!(ledger.finish(&g, &good).is_err());
        assert!(ledger.claim(&g).is_err());
        // Routine metadata inspection still does not export output.
        assert!(
            !service
                .grant_receipt(request())
                .unwrap()
                .to_string()
                .contains("private completed result")
        );
        let before = std::fs::read(&path).unwrap();
        let result = service.grant_result(request()).unwrap();
        assert_eq!(result["result"]["report"], json!(good));
        assert_eq!(result["execution_requested"], false);
        assert_eq!(result["reconciled"], false);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        drop(ledger);
        let ledger = GrantLedger::open(&path, Default::default(), "owner").unwrap();
        assert_eq!(service.grant_result(request()).unwrap(), result);
        assert!(ledger.claim(&g).is_err());
        let db = Connection::open(&path).unwrap();
        let mut changed = json!(good);
        changed["data"] = json!({"content":"changed cached output"});
        db.execute(
            "UPDATE execution_receipts SET report=?1 WHERE grant_id=?2",
            params![changed.to_string(), g.grant_id],
        )
        .unwrap();
        assert!(
            service.grant_result(request()).is_err(),
            "valid JSON output changes must fail the retained checksum"
        );
        db.execute(
            "UPDATE execution_receipts SET report=?1 WHERE grant_id=?2",
            params![serde_json::to_string(&good).unwrap(), g.grant_id],
        )
        .unwrap();
        let mut bad = json!(good);
        bad["issuer_id"] = json!("d".repeat(64));
        db.execute(
            "UPDATE execution_receipts SET report=?1 WHERE grant_id=?2",
            params![bad.to_string(), g.grant_id],
        )
        .unwrap();
        assert!(service.grant_result(request()).is_err());
        let before = std::fs::read(&path).unwrap();
        assert!(GrantLedger::open(&path, Default::default(), "owner").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn accepted_report_reservations_deny_before_effects_and_release_after_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("receipts.db");
        let policy = GrantPolicy {
            max_journal_bytes: 64 * 1024,
            max_result_bytes: 1024,
            ..Default::default()
        };
        let ledger = GrantLedger::open(&path, policy.clone(), "owner").unwrap();
        let independent = GrantLedger::open(&path, policy, "owner").unwrap();
        let mut g = grant();
        g.limits.max_result_bytes = 1024;
        ledger.claim(&g).unwrap();
        let mut other = grant();
        other.limits.max_result_bytes = 1024;
        assert_eq!(
            denial_code(&independent.claim(&other).unwrap_err()),
            "grant_receipt_quota_full"
        );
        assert!(
            independent
                .receipt(&other.issuer_id, &other.grant_id)
                .is_err()
        );
        ledger
            .finish(
                &g,
                &GrantReport::new(&g, ReceiptState::Completed, json!({"ok":true}), None),
            )
            .unwrap();
        independent.claim(&other).unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() <= 64 * 1024);
    }

    #[tokio::test]
    async fn failed_final_checkpoint_keeps_consumption_uncertain_without_output_or_replay() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("node.json");
        let path = journal_path(&config);
        let ledger = GrantLedger::open(&path, Default::default(), "owner").unwrap();
        let g = grant();
        let engine = engine(dir.path());
        let accepted = AcceptedGrant::prepare(
            g.clone(),
            ledger.clone(),
            &engine,
            &g.issuer_id,
            &g.session_id,
            "owner",
        )
        .unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TRIGGER refuse_completion BEFORE UPDATE ON execution_receipts BEGIN SELECT RAISE(ABORT,'fixture checkpoint failure'); END;").unwrap();
        let result = accepted.run(&engine).await;
        assert_eq!(result.state, ReceiptState::Unknown);
        assert_eq!(
            result.error_code.as_deref(),
            Some("completion_checkpoint_failed")
        );
        assert!(!result.persisted);
        assert!(result.data.is_null());
        assert_eq!(
            ledger.receipt(&g.issuer_id, &g.grant_id).unwrap()["state"],
            "accepted"
        );
        let service = crate::NodeService::new(config, "owner".into());
        let report = service
            .grant_result(ReceiptRequest {
                schema_version: 1,
                expected_node_id: "owner".into(),
                grant_id: g.grant_id.clone(),
            })
            .unwrap();
        assert_eq!(report["result"]["availability"], "no_final_checkpoint");
        assert!(report["result"].get("report").is_none());
        assert!(ledger.claim(&g).is_err());
    }

    #[test]
    fn legacy_journals_migrate_consumption_without_inventing_results_or_rewriting_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.db");
        let g = grant();
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE execution_receipt_owner(owner TEXT NOT NULL PRIMARY KEY,node_id TEXT NOT NULL); CREATE TABLE execution_receipts(issuer_id TEXT NOT NULL,job_id TEXT NOT NULL,task_id TEXT NOT NULL,attempt INTEGER NOT NULL,grant_id TEXT NOT NULL UNIQUE,grant_digest TEXT NOT NULL,state TEXT NOT NULL,accepted_ms INTEGER NOT NULL,updated_ms INTEGER NOT NULL,PRIMARY KEY(issuer_id,job_id,task_id,attempt)); PRAGMA user_version=1;").unwrap();
        db.execute(
            "INSERT INTO execution_receipt_owner VALUES('node','owner')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO execution_receipts VALUES(?1,?2,?3,1,?4,?5,'completed',1,2)",
            params![
                g.issuer_id,
                g.job_id,
                g.task_id,
                g.grant_id,
                definition_digest(&json!(g)).unwrap()
            ],
        )
        .unwrap();
        let before = std::fs::read(&path).unwrap();
        let original = crate::request_result::read_result(&db, "owner", None, &g.grant_id).unwrap();
        assert_eq!(original.availability, "legacy_metadata_only");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        db.execute(
            "UPDATE execution_receipts SET grant_digest=?1",
            ["z".repeat(64)],
        )
        .unwrap();
        let corrupted = std::fs::read(&path).unwrap();
        assert!(GrantLedger::open(&path, Default::default(), "owner").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), corrupted);
        db.execute(
            "UPDATE execution_receipts SET grant_digest=?1",
            [definition_digest(&json!(g)).unwrap()],
        )
        .unwrap();
        let ledger = GrantLedger::open(&path, Default::default(), "owner").unwrap();
        let migrated = crate::request_result::read_result(&db, "owner", None, &g.grant_id).unwrap();
        assert_eq!(json!(migrated), json!(original));
        assert_eq!(
            db.query_row::<i64, _, _>("PRAGMA user_version", [], |r| r.get(0))
                .unwrap(),
            2
        );
        assert!(ledger.claim(&g).is_err());
        drop(ledger);
        assert!(GrantLedger::open(&path, Default::default(), "owner").is_ok());
    }
}
