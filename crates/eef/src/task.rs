use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use async_trait::async_trait;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::adapters::AdapterManager;
use crate::capability::CapabilityRegistry;
use crate::event::EventBus;
use crate::model::{ChatOptions, LlmService, Modality};

#[path = "task_workload.rs"]
mod workload;
pub(crate) use workload::WorkloadJob;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Skipped,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanStatus {
    /// Durable review only. Never admitted to a task runner.
    Review,
    #[serde(rename = "awaiting_approval")]
    AwaitingApproval,
    /// Owner approval retained; not a grant and never admitted to legacy runners.
    Approved,
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
    Paused,
    Pausing,
    Stopping,
    Interrupted,
    /// Explicit local tracking closure; remote effects remain unknown.
    Abandoned,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Goal {
    #[serde(default)]
    pub request_context: Option<eefn::context::RequestContext>,
    pub description: String,
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub constraints: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    #[serde(default)]
    pub request_context: Option<eefn::context::RequestContext>,
    #[serde(default = "short_id")]
    pub task_id: String,
    pub capability: String,
    #[serde(default = "run")]
    pub action: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default = "task_timeout")]
    pub timeout_ms: u64,
    #[serde(default = "retries")]
    pub retry_count: u32,
    #[serde(default = "retry_delay")]
    pub retry_delay_ms: u64,
    #[serde(default)]
    pub constraints: Value,
    #[serde(default = "pending_task")]
    pub status: TaskStatus,
    #[serde(default)]
    pub result: Option<TaskResult>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub assignments: Vec<crate::jobs::Assignment>,
}

fn short_id() -> String {
    Uuid::new_v4().simple().to_string()
}
fn run() -> String {
    "run".into()
}
const fn task_timeout() -> u64 {
    30_000
}
const fn retries() -> u32 {
    2
}
const fn retry_delay() -> u64 {
    500
}
const fn pending_task() -> TaskStatus {
    TaskStatus::Pending
}
const fn pending_plan() -> PlanStatus {
    PlanStatus::Pending
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskResult {
    pub task_id: String,
    pub success: bool,
    #[serde(default)]
    pub data: Value,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub error_type: String,
    pub duration_ms: u64,
    pub attempts: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interpreter_recoveries: Vec<eefn::interpreter_recovery::Record>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_interpretation: Option<Box<crate::request_interpretation::Record>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<crate::request_execution::ExecutionRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<crate::request_approval::ApprovalRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planning: Option<crate::request_planning::PlanningRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_review: Option<eefn::request_drafts::DraftRecord>,
    #[serde(default = "short_id")]
    pub plan_id: String,
    pub goal: Goal,
    pub tasks: Vec<Task>,
    #[serde(default = "pending_plan")]
    pub status: PlanStatus,
    #[serde(default)]
    pub results: BTreeMap<String, TaskResult>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(default)]
    pub history: Vec<crate::jobs::JobEvent>,
}

impl Plan {
    /// Raw and interpreted user requests never use the legacy task runner.
    pub(crate) fn is_review_request(&self) -> bool {
        self.request_review.is_some()
            || matches!(
                self.goal.template.as_str(),
                "request_review" | "request_intent"
            )
    }
    fn ready_indices(&self) -> Vec<usize> {
        self.tasks
            .iter()
            .enumerate()
            .filter(|(_, task)| {
                task.status == TaskStatus::Pending
                    && task.dependencies.iter().all(|dependency| {
                        self.results
                            .get(dependency)
                            .is_some_and(|result| result.success)
                    })
            })
            .map(|(index, _)| index)
            .collect()
    }
}

pub struct TaskPlanner;

impl TaskPlanner {
    pub fn plan(&self, goal: Goal) -> Result<Plan> {
        let template = if goal.template.is_empty() {
            infer_template(&goal.description)
        } else {
            goal.template.clone()
        };
        let steps = eefn::request_planning::template_steps(&template)?;
        let workload = if template == eefn::workload_leases::definition::TEMPLATE {
            if goal.constraints.as_object().is_none_or(|v| !v.is_empty()) {
                bail!("Workload bindings must be explicit inside its definition")
            }
            Some(eefn::workload_leases::definition::Template::from_params(
                &goal.params,
            )?)
        } else {
            None
        };
        let peer = if template == "peer_transfer" {
            if goal.constraints.as_object().is_none_or(|v| !v.is_empty()) {
                bail!("Peer bindings must be explicit inside the pair definition")
            }
            Some(eefn::peer::plan::Pair::from_params(&goal.params)?)
        } else {
            None
        };
        let mut tasks: Vec<Task> = Vec::new();
        for (index, (capability, action, keys)) in steps.into_iter().enumerate() {
            let mut params = goal
                .params
                .as_object()
                .map(|values| {
                    Value::Object(
                        keys.iter()
                            .filter_map(|key| {
                                values.get(*key).map(|value| ((*key).into(), value.clone()))
                            })
                            .collect(),
                    )
                })
                .unwrap_or_else(|| json!({}));
            if !matches!(capability, "llm.infer" | "vlm.analyze") {
                if let Some(resource) = goal.params.get("resource_id") {
                    params["resource_id"] = resource.clone();
                }
            }
            let constraints = if let Some(workload) = &workload {
                json!({"node_id":workload.executor_node,"resource_id":workload.resource_id()})
            } else if let Some(peer) = &peer {
                let role = if index == 0 {
                    eefn::peer::scope::Role::Source
                } else {
                    eefn::peer::scope::Role::Destination
                };
                params = json!(peer.definition(role));
                let endpoint = peer.endpoint(role);
                json!({"node_id":endpoint.node_id,"resource_id":endpoint.resource_id})
            } else {
                goal.constraints.clone()
            };
            tasks.push(Task {
                request_context: goal.request_context.clone(),
                task_id: short_id(),
                capability: capability.into(),
                action: action.into(),
                params,
                dependencies: if peer.is_some() {
                    vec![]
                } else {
                    tasks.iter().map(|task| task.task_id.clone()).collect()
                },
                timeout_ms: workload
                    .as_ref()
                    .map_or_else(task_timeout, |w| w.limits.max_session_ms),
                retry_count: if workload.is_some() { 0 } else { retries() },
                retry_delay_ms: if workload.is_some() { 0 } else { retry_delay() },
                constraints,
                status: TaskStatus::Pending,
                result: None,
                attempts: 0,
                assignments: vec![],
            });
        }
        Ok(Plan {
            interpreter_recoveries: vec![],
            input_interpretation: None,
            execution: None,
            approval: None,
            planning: None,
            request_review: None,
            plan_id: short_id(),
            goal,
            tasks,
            status: PlanStatus::Pending,
            results: BTreeMap::new(),
            revision: 0,
            updated_at_ms: 0,
            history: vec![],
        })
    }
}

fn infer_template(description: &str) -> String {
    let text = description.to_lowercase();
    if regex::Regex::new(r"\b(read|show|cat)\b.*\bfile\b|\bfile\b.*\b(read|show|cat)\b")
        .unwrap()
        .is_match(&text)
    {
        "read_file"
    } else if regex::Regex::new(r"\b(write|create|save)\b.*\bfile\b")
        .unwrap()
        .is_match(&text)
    {
        "write_file"
    } else if text.contains("screenshot") || text.contains("screen") {
        "capture_screen"
    } else if text.contains("look") || text.contains("observe") || text.contains("watch") {
        "observe_room"
    } else if text.contains("temp") || text.contains("sensor") {
        "read_sensor"
    } else if text.contains("list") || text.contains(" ls ") {
        "list_directory"
    } else if text.contains("type") {
        "type_text"
    } else {
        "launch_application"
    }
    .into()
}

#[async_trait]
pub trait TaskExecutor: Send + Sync {
    async fn execute(&self, task: &Task) -> Result<Value>;
    async fn execute_journaled(
        &self,
        task: &Task,
        _journal: crate::jobs::AttemptJournal,
    ) -> Result<Value> {
        self.execute(task).await
    }
}

pub struct Dispatcher {
    registry: CapabilityRegistry,
    adapters: AdapterManager,
    llm: Arc<LlmService>,
    node_server: eefn::NodeServer,
    reviewed_only: bool,
}

impl Dispatcher {
    pub fn new(
        registry: CapabilityRegistry,
        adapters: AdapterManager,
        llm: Arc<LlmService>,
        node_server: eefn::NodeServer,
    ) -> Arc<Self> {
        Self::with_boundary(registry, adapters, llm, node_server, true)
    }
    #[cfg(test)]
    pub(crate) fn legacy_for_test(
        registry: CapabilityRegistry,
        adapters: AdapterManager,
        llm: Arc<LlmService>,
        node_server: eefn::NodeServer,
    ) -> Arc<Self> {
        Self::with_boundary(registry, adapters, llm, node_server, false)
    }
    fn with_boundary(
        registry: CapabilityRegistry,
        adapters: AdapterManager,
        llm: Arc<LlmService>,
        node_server: eefn::NodeServer,
        reviewed_only: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            registry,
            adapters,
            llm,
            node_server,
            reviewed_only,
        })
    }

    pub async fn run_capability(
        &self,
        capability: &str,
        action: &str,
        params: Value,
        constraints: Value,
    ) -> Result<Value> {
        self.run_capability_with_context(capability, action, params, constraints, None)
            .await
    }

    pub async fn run_capability_with_context(
        &self,
        capability: &str,
        action: &str,
        params: Value,
        constraints: Value,
        context: Option<eefn::context::RequestContext>,
    ) -> Result<Value> {
        let task = Task {
            request_context: context,
            task_id: short_id(),
            capability: capability.into(),
            action: action.into(),
            params,
            dependencies: vec![],
            timeout_ms: task_timeout(),
            retry_count: 0,
            retry_delay_ms: 0,
            constraints,
            status: TaskStatus::Pending,
            result: None,
            attempts: 0,
            assignments: vec![],
        };
        self.execute(&task).await
    }
}

#[async_trait]
impl TaskExecutor for Dispatcher {
    async fn execute(&self, task: &Task) -> Result<Value> {
        self.dispatch(task, None).await
    }
    async fn execute_journaled(
        &self,
        task: &Task,
        journal: crate::jobs::AttemptJournal,
    ) -> Result<Value> {
        self.dispatch(task, Some(journal)).await
    }
}
impl Dispatcher {
    async fn dispatch(
        &self,
        task: &Task,
        journal: Option<crate::jobs::AttemptJournal>,
    ) -> Result<Value> {
        if self.reviewed_only {
            return Err(eefn::execution_boundary::ExecutionGrantRequired.into());
        }
        let mut constraints = task.constraints.clone();
        if !constraints.is_null() && !constraints.is_object() {
            bail!("task scheduling constraints must be an object")
        }
        if let Some(resource) = task.params.get("resource_id") {
            if !constraints.is_object() {
                constraints = json!({});
            }
            if constraints
                .get("resource_id")
                .is_some_and(|value| value != resource)
            {
                bail!("conflicting resource selection")
            }
            constraints["resource_id"] = resource.clone();
        }
        if matches!(task.capability.as_str(), "llm.infer" | "vlm.analyze") {
            if constraints.get("resource_id").is_some() {
                bail!("choose a model and node for inference, not a physical resource ID")
            }
            let images = task
                .params
                .get("images")
                .cloned()
                .unwrap_or_else(|| json!([]));
            let content = self.llm.chat(
                task.params.get("messages").cloned().unwrap_or_else(|| json!([{"role": "user", "content": task.params.get("prompt").and_then(Value::as_str).unwrap_or("")} ])),
                ChatOptions {
                    journal: journal.clone(),
                    request_context: task.request_context.clone(),
                    tier: task.params.get("tier").and_then(Value::as_str).unwrap_or("fast").into(),
                    model_id: task.params.get("model_id").or_else(|| task.params.get("model")).and_then(Value::as_str).map(str::to_owned),
                    modality: Some(if task.capability == "vlm.analyze" { Modality::Vlm } else { Modality::Text }),
                    constraints: task.constraints.clone(),
                    temperature: task.params.get("temperature").and_then(Value::as_f64).unwrap_or(0.7),
                    max_tokens: task.params.get("max_tokens").and_then(Value::as_u64).unwrap_or(1024),
                    images,
                    ..ChatOptions::default()
                },
            ).await?;
            return Ok(json!({"content": content}));
        }
        let reservation = self
            .registry
            .reserve_best_with_context(
                &task.capability,
                &task.action,
                &constraints,
                task.request_context.as_ref(),
            )
            .ok_or_else(|| anyhow::anyhow!("no provider available for '{}'", task.capability))?;
        let provider = reservation.provider();
        if let Some(journal) = &journal {
            journal.assign(
                &provider.node_id,
                provider.properties["selected_resource_id"].as_str(),
                None,
            )?;
        }
        // The reservation releases on every exit, including journal failure,
        // timeout, cancellation and a registration replacement during dispatch.
        let result = async {
            if provider.node_id == "local" {
                self.adapters
                    .invoke(&task.capability, &task.action, task.params.clone())
                    .await
            } else {
                CapabilityRegistry::validate_provider_params(provider, &task.params)?;
                let mut params = task.params.clone();
                if let Some(resource) = provider.properties.get("selected_resource_id") {
                    if !params.is_object() {
                        params = json!({});
                    }
                    params["resource_id"] = resource.clone();
                }
                let response = self
                    .node_server
                    .invoke_remote_with_context(
                        &provider.node_id,
                        &task.capability,
                        &task.action,
                        params,
                        Duration::from_millis(task.timeout_ms),
                        task.request_context.as_ref(),
                    )
                    .await?;
                if response.get("success").and_then(Value::as_bool) == Some(true) {
                    Ok(response.get("data").cloned().unwrap_or(Value::Null))
                } else {
                    bail!(
                        "{}",
                        response
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("remote task failed")
                    )
                }
            }
        }
        .await;
        result
    }
}

#[derive(Clone)]
pub struct TaskEngine {
    bus: EventBus,
    executor: Arc<RwLock<Option<Arc<dyn TaskExecutor>>>>,
    pub store: Arc<crate::jobs::JobStore>,
    active: Arc<std::sync::Mutex<ActiveJobs>>,
    stopping: tokio::sync::watch::Sender<bool>,
    pub(crate) stop_changes: tokio::sync::watch::Sender<u64>,
    reviewed_only: bool,
}

#[derive(Default)]
struct ActiveJobs {
    closing: bool,
    ids: HashSet<String>,
    workloads: BTreeMap<String, Arc<workload::State>>,
    pending_stop_intents: HashSet<String>,
    /// Runners whose interrupted checkpoint is being written. They still count
    /// as active (no new claim, shutdown keeps waiting), but Stop treats them
    /// as having no runner, so it never saves an intent nobody will settle.
    retiring: HashSet<String>,
}

struct PendingStopIntent<'a> {
    active: &'a std::sync::Mutex<ActiveJobs>,
    id: &'a str,
}
impl Drop for PendingStopIntent<'_> {
    fn drop(&mut self) {
        self.active
            .lock()
            .expect("active jobs")
            .pending_stop_intents
            .remove(self.id);
    }
}

pub(crate) struct ActiveJob {
    engine: TaskEngine,
    id: String,
}

/// Admission could not take its short section while holding the journal. Nothing
/// was written; the caller releases the journal and may retry.
#[derive(Debug)]
pub(crate) struct AdmissionBusy;
impl std::fmt::Display for AdmissionBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("admission section busy before the journal write")
    }
}
impl std::error::Error for AdmissionBusy {}
const RECOVER_EVENT: &str =
    "Explicit retained-completion reconciliation; no replay or remaining-step dispatch";
const ABANDON_EVENT: &str =
    "Explicit tracking abandonment; remote effects remain unknown; no stop or retry authorized";
const ADMISSION_BUSY: &str =
    "Coordinator admission busy; nothing was saved. Inspect jobs before retrying";

/// Retry a legacy admission refused as busy before write entry. Each attempt
/// releases the journal first, so an owner holding active while it waits for
/// the journal can finish. Backs off from 2 ms to 50 ms, bounded at 2 s; any
/// other outcome returns at once. Callers are synchronous, so this wait is on
/// the caller's thread.
fn retry_busy_admission<T>(mut attempt: impl FnMut() -> Result<T>) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut backoff = Duration::from_millis(2);
    loop {
        let outcome = attempt();
        let busy = outcome
            .as_ref()
            .is_err_and(|error| error.downcast_ref::<AdmissionBusy>().is_some());
        if !busy || Instant::now() >= deadline {
            return outcome;
        }
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(Duration::from_millis(50));
    }
}

/// A legacy admission's journal write was entered but did not report success.
/// The job may or may not be saved; no runner was registered for it.
#[derive(Debug)]
pub(crate) struct LegacyAdmissionUnconfirmed;
impl std::fmt::Display for LegacyAdmissionUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("job admission unconfirmed after its journal write began")
    }
}
impl std::error::Error for LegacyAdmissionUnconfirmed {}
impl Drop for ActiveJob {
    fn drop(&mut self) {
        // Mark retirement under the admission gate, write the interrupted
        // checkpoint without holding it, then unregister. Until then the ID
        // still blocks claims and shutdown, while Stop treats it as having no
        // runner, so no "stopping" intent is saved for a runner that is
        // disappearing. Admission and Stop never wait for this journal write.
        self.engine
            .active
            .lock()
            .expect("active jobs")
            .retiring
            .insert(self.id.clone());
        if let Err(error) = self.engine.store.interrupt(&self.id) {
            tracing::error!(job_id=%self.id,%error,"Could not checkpoint interrupted job");
        }
        let mut active = self.engine.active.lock().expect("active jobs");
        active.retiring.remove(&self.id);
        active.ids.remove(&self.id);
    }
}

pub fn retry_safe(task: &Task) -> bool {
    matches!(
        (task.capability.as_str(), task.action.as_str()),
        ("system.ping" | "system.info", _)
            | ("filesystem", "read" | "list")
            | ("llm.infer" | "vlm.analyze", _)
    ) || task.constraints.get("retry_safe").and_then(Value::as_bool) == Some(true)
}

impl TaskEngine {
    pub fn new(bus: EventBus) -> Arc<Self> {
        Self::with_store(
            bus,
            crate::jobs::JobStore::in_memory().expect("in-memory jobs"),
        )
    }
    pub fn with_store(bus: EventBus, store: Arc<crate::jobs::JobStore>) -> Arc<Self> {
        Self::with_boundary(bus, store, true)
    }
    #[cfg(test)]
    pub(crate) fn legacy_with_store_for_test(
        bus: EventBus,
        store: Arc<crate::jobs::JobStore>,
    ) -> Arc<Self> {
        Self::with_boundary(bus, store, false)
    }
    #[cfg(test)]
    pub(crate) fn legacy_for_test(bus: EventBus) -> Arc<Self> {
        Self::legacy_with_store_for_test(bus, crate::jobs::JobStore::in_memory().unwrap())
    }
    pub(crate) fn require_legacy_execution(&self) -> Result<()> {
        if self.reviewed_only {
            return Err(eefn::execution_boundary::ExecutionGrantRequired.into());
        }
        Ok(())
    }
    fn with_boundary(
        bus: EventBus,
        store: Arc<crate::jobs::JobStore>,
        reviewed_only: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            bus,
            store,
            executor: Arc::new(RwLock::new(None)),
            active: Arc::new(std::sync::Mutex::new(ActiveJobs::default())),
            stopping: tokio::sync::watch::channel(false).0,
            stop_changes: tokio::sync::watch::channel(0).0,
            reviewed_only,
        })
    }
    pub fn set_executor(&self, executor: Arc<dyn TaskExecutor>) {
        *self.executor.write().expect("executor lock") = Some(executor);
    }
    pub fn has_executor(&self) -> bool {
        self.executor.read().expect("executor lock").is_some()
    }
    pub fn list_plans(&self) -> Result<Vec<Plan>> {
        self.store.list()
    }
    /// Test fixture: register a runner around a caller-chosen preparation.
    /// Production admission is journal-first; see [`Self::legacy_admission_gate`].
    #[cfg(test)]
    pub(crate) fn claim(
        &self,
        id: &str,
        prepare: impl FnOnce() -> Result<()>,
    ) -> Result<ActiveJob> {
        let mut active = self.active.lock().expect("active jobs");
        if active.closing {
            bail!("Coordinator is stopping; no new job execution is accepted")
        }
        if active.contains(id) || active.pending_stop_intents.contains(id) {
            bail!("Job is already running")
        }
        // Admission and shutdown share this lock. Persist before registering a
        // runner, but never save new/resumed work after admission has closed.
        // A failed prepare has no guard and cannot alter an existing checkpoint
        // through ActiveJob::drop. No await or remote execution under this lock.
        prepare()?;
        active.ids.insert(id.into());
        Ok(ActiveJob {
            engine: self.clone(),
            id: id.into(),
        })
    }
    /// Called with the journal held. Brief admission sections are waited for
    /// by yielding for at most 5 ms. Paths that still take active before the
    /// journal (owner Stop, schedules, review checkpoints) would otherwise
    /// deadlock with this journal -> active order, so past the bound the attempt
    /// ends as [`AdmissionBusy`] with nothing saved; callers release the journal
    /// and retry. A poisoned gate is an error, never a panic that would poison
    /// the journal.
    fn lock_active_bounded(&self) -> Result<std::sync::MutexGuard<'_, ActiveJobs>> {
        let deadline = Instant::now() + Duration::from_millis(5);
        loop {
            match self.active.try_lock() {
                Ok(active) => return Ok(active),
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    bail!("Admission state damaged; nothing was saved")
                }
                Err(std::sync::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::yield_now()
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    let busy = anyhow::Error::new(AdmissionBusy);
                    return Err(busy.context(ADMISSION_BUSY));
                }
            }
        }
    }
    /// Journal-first legacy admission (new, resumed and node-origin jobs). The
    /// store calls this with the journal held and every precondition checked,
    /// immediately before the durable write. Shutdown or a duplicate before
    /// write entry refuses with nothing saved. Once the write is entered its
    /// error is reported as unconfirmed, never as a plain failure; a runner is
    /// registered only after the write returns, in the same admission section.
    fn legacy_admission_gate<'a>(
        &'a self,
        id: &'a str,
        registered: &'a mut bool,
    ) -> impl FnOnce(&mut dyn FnMut() -> Result<()>) -> Result<()> + 'a {
        move |write| {
            let mut active = self.lock_active_bounded()?;
            if active.closing {
                bail!("Coordinator is stopping; no new job execution is accepted")
            }
            if active.contains(id) || active.pending_stop_intents.contains(id) {
                bail!("Job is already running")
            }
            if let Err(error) = write() {
                let message = format!(
                    "Job admission unconfirmed after its journal write began ({error:#}); inspect the job before retrying"
                );
                let unconfirmed = anyhow::Error::new(LegacyAdmissionUnconfirmed);
                return Err(unconfirmed.context(message));
            }
            active.ids.insert(id.into());
            *registered = true;
            Ok(())
        }
    }
    fn legacy_runner(&self, id: &str, registered: bool) -> Result<ActiveJob> {
        anyhow::ensure!(registered, "Job was not saved; no runner registered");
        Ok(ActiveJob {
            engine: self.clone(),
            id: id.into(),
        })
    }
    /// Journal first: the execution receipt write and runner registration
    /// happen together under a short non-blocking admission gate held only
    /// around the write. Active admission is never held across the journal
    /// wait, so shutdown, Stop and other admission never wait for it. A busy
    /// gate refuses without retry; a refused or failed write registers nothing.
    #[cfg(test)]
    pub(crate) fn claim_with_policy_receipt(
        &self,
        id: &str,
        event: &str,
        runtime: &str,
        issuer: &str,
        edit: impl FnOnce(&mut Plan) -> Result<bool>,
    ) -> Result<(ActiveJob, Plan)> {
        self.claim_with_policy_receipt_fenced(id, event, runtime, issuer, edit, &|| Ok(()))
    }
    /// `before_write` runs inside the admission gate immediately before the
    /// receipt write; a refusal there writes and registers nothing.
    pub(crate) fn claim_with_policy_receipt_fenced(
        &self,
        id: &str,
        event: &str,
        runtime: &str,
        issuer: &str,
        edit: impl FnOnce(&mut Plan) -> Result<bool>,
        before_write: &dyn Fn() -> Result<()>,
    ) -> Result<(ActiveJob, Plan)> {
        let mut registered = false;
        let plan = self.store.edit_with_policy_fence_gated(
            id,
            event,
            runtime,
            issuer,
            edit,
            |write: &mut dyn FnMut() -> Result<()>| {
                let mut active = self.active.try_lock().map_err(|_| {
                    anyhow::anyhow!(
                        "Coordinator admission busy; inspect the request before executing again"
                    )
                })?;
                if active.closing {
                    bail!("Coordinator is stopping; no new job execution is accepted")
                }
                if active.contains(id) || active.pending_stop_intents.contains(id) {
                    bail!("Job is already running")
                }
                before_write()?;
                write()?;
                active.ids.insert(id.into());
                registered = true;
                Ok(())
            },
        )?;
        anyhow::ensure!(
            registered,
            "Execution receipt was not saved; no runner registered"
        );
        Ok((
            ActiveJob {
                engine: self.clone(),
                id: id.into(),
            },
            plan,
        ))
    }
    #[cfg(test)]
    pub(crate) fn abandon_reviewed(
        &self,
        command: &eefn::request_abandon::AbandonCommand,
        origin: Option<&str>,
    ) -> Result<(Plan, bool)> {
        self.abandon_reviewed_fenced(command, origin, &|| Ok(()), &|| Ok(()))
    }
    /// Journal first: the runner check and the tracking write (abandonment or
    /// recovery) share the journal, and active admission is held only around
    /// the check and the write, never across a journal wait. The check is
    /// repeated in the write section; a change there, or a busy section, saves
    /// nothing and retries. `current` ends a stale attempt before storage;
    /// `before_write` runs once a write is certain to be attempted.
    fn tracking_edit_fenced(
        &self,
        id: &str,
        event: &str,
        label: &str,
        current: &dyn Fn() -> Result<()>,
        before_write: &dyn Fn() -> Result<()>,
        apply: &dyn Fn(&mut Plan, bool) -> Result<bool>,
    ) -> Result<(Plan, bool)> {
        let changed = std::cell::Cell::new(false);
        let decided = std::cell::Cell::new(None);
        let unavailable = || -> Result<bool> {
            let active = self.lock_active_bounded()?;
            Ok(active.closing || active.contains(id))
        };
        let plan = retry_busy_admission(|| {
            changed.set(false);
            decided.set(None);
            let edit = |p: &mut Plan| -> Result<bool> {
                current()?;
                let running = unavailable()?;
                decided.set(Some(running));
                let edited = apply(p, running)?;
                changed.set(edited);
                Ok(edited)
            };
            let gate = |write: &mut dyn FnMut() -> Result<()>| -> Result<()> {
                let active = self.lock_active_bounded()?;
                if decided.get() != Some(active.closing || active.contains(id)) {
                    let busy = anyhow::Error::new(AdmissionBusy);
                    let changed = format!("Job control changed before {label}; nothing was saved");
                    return Err(busy.context(changed));
                }
                current()?;
                before_write()?;
                write()
            };
            self.store.edit_gated(id, event, edit, gate)
        })?;
        Ok((plan, !changed.get()))
    }
    pub(crate) fn abandon_reviewed_fenced(
        &self,
        command: &eefn::request_abandon::AbandonCommand,
        origin: Option<&str>,
        current: &dyn Fn() -> Result<()>,
        before_write: &dyn Fn() -> Result<()>,
    ) -> Result<(Plan, bool)> {
        command.validate()?;
        let apply = |p: &mut Plan, running: bool| {
            let now = eefn::protocol::now_ms();
            crate::request_execution::abandon(p, command, origin, running, now)
        };
        self.tracking_edit_fenced(
            &command.id,
            ABANDON_EVENT,
            "abandonment",
            current,
            before_write,
            &apply,
        )
    }
    /// Test fixture: the eligibility read under active admission.
    #[cfg(test)]
    pub(crate) fn recovery_source(
        &self,
        command: &eefn::request_recovery::RecoverCommand,
        origin: Option<&str>,
    ) -> Result<(Plan, bool)> {
        let active = self.active.lock().expect("active jobs");
        let p = self.store.get(&command.id)?;
        let reused = crate::request_recovery::eligible(
            &p,
            command,
            origin,
            active.closing || active.contains(&command.id),
        )?;
        Ok((p, reused))
    }
    /// Read-only eligibility: a bounded native journal read between two
    /// admission checks with no journal held; a change between them refuses
    /// with nothing saved. The recovery write repeats every check under the
    /// journal.
    pub(crate) async fn recovery_source_before(
        &self,
        command: &eefn::request_recovery::RecoverCommand,
        origin: Option<&str>,
        deadline: tokio::time::Instant,
    ) -> Result<(Plan, bool)> {
        let before = self.runner_or_closing_async(&command.id, deadline).await?;
        let p = self.store.get_before(&command.id, deadline).await?;
        let running = self.runner_or_closing_async(&command.id, deadline).await?;
        if running != before {
            let busy = anyhow::Error::new(AdmissionBusy);
            let changed = "Job control changed during recovery inspection; nothing was saved";
            return Err(busy.context(changed));
        }
        let reused = crate::request_recovery::eligible(&p, command, origin, running)?;
        Ok((p, reused))
    }
    /// Whether `id` has a runner or admission has closed, without blocking an
    /// async worker: brief admission sections are awaited with backoff for up
    /// to 2 s (never past the caller's observation) and then refused as busy.
    /// No journal is held here.
    async fn runner_or_closing_async(
        &self,
        id: &str,
        observation: tokio::time::Instant,
    ) -> Result<bool> {
        let deadline = (Instant::now() + Duration::from_secs(2)).min(observation.into_std());
        let mut backoff = Duration::from_millis(1);
        loop {
            // The guard never lives across an await.
            let observed = match self.active.try_lock() {
                Ok(active) => Some(active.closing || active.contains(id)),
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    bail!("Admission state damaged; nothing was saved")
                }
                Err(std::sync::TryLockError::WouldBlock) => None,
            };
            if let Some(running) = observed {
                return Ok(running);
            }
            if Instant::now() >= deadline {
                let busy = anyhow::Error::new(AdmissionBusy);
                return Err(busy.context(ADMISSION_BUSY));
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_millis(50));
        }
    }
    #[cfg(test)]
    pub(crate) fn recover_reviewed(
        &self,
        command: &eefn::request_recovery::RecoverCommand,
        origin: Option<&str>,
        evidence: &eefn::request_result::RetainedResult,
    ) -> Result<(Plan, bool)> {
        self.recover_reviewed_fenced(command, origin, evidence, &|| Ok(()), &|| Ok(()))
    }
    pub(crate) fn recover_reviewed_fenced(
        &self,
        command: &eefn::request_recovery::RecoverCommand,
        origin: Option<&str>,
        evidence: &eefn::request_result::RetainedResult,
        current: &dyn Fn() -> Result<()>,
        before_write: &dyn Fn() -> Result<()>,
    ) -> Result<(Plan, bool)> {
        let apply = |p: &mut Plan, running: bool| {
            let now = eefn::protocol::now_ms();
            crate::request_recovery::apply(p, command, origin, running, evidence, now)
        };
        self.tracking_edit_fenced(
            &command.id,
            RECOVER_EVENT,
            "recovery",
            current,
            before_write,
            &apply,
        )
    }
    fn admit_new(&self, plan: Plan) -> Result<ActiveJob> {
        if self.reviewed_only {
            return Err(eefn::execution_boundary::ExecutionGrantRequired.into());
        }
        if plan.status != PlanStatus::Pending || plan.is_review_request() {
            bail!("Review records are not executable plans")
        }
        if !self.has_executor() {
            bail!("TaskEngine has no executor")
        }
        let id = plan.plan_id.clone();
        let mut registered = false;
        retry_busy_admission(|| {
            let gate = self.legacy_admission_gate(&id, &mut registered);
            self.store.insert_gated(plan.clone(), gate)
        })?;
        self.legacy_runner(&id, registered)
    }
    pub fn pause(&self, id: &str) -> Result<Plan> {
        self.pause_current(id, None, || true)
    }
    pub(crate) fn pause_current(
        &self,
        id: &str,
        origin: Option<&str>,
        current: impl Fn() -> bool,
    ) -> Result<Plan> {
        self.store
            .change(id, "Pause requested; current batch may finish", |plan| {
                anyhow::ensure!(current(), "Job pause abandoned while waiting for storage");
                crate::jobs::require_control_origin(plan, origin)?;
                if plan.is_review_request() { bail!("Reviewed grant execution has no pause acknowledgement; use Stop and inspect") }
                plan.status = match plan.status {
                    PlanStatus::Running => PlanStatus::Pausing,
                    PlanStatus::Pending | PlanStatus::Paused => PlanStatus::Paused,
                    _ => bail!("This job cannot be paused in its current state"),
                };
                Ok(())
            })
    }
    pub fn cancel(&self, id: &str) -> Result<Plan> {
        // Keep the runner-presence decision valid through its checkpoint.
        // No await, executor call or remote cancellation occurs under the gate.
        let active = self.active.lock().expect("active jobs");
        let workload = active.workloads.get(id).filter(|state| state.active());
        let workload_stop = workload.is_some();
        if let Some(state) = workload {
            state.cancel();
        }
        // A retiring runner settles nothing more; its interrupt leaves a
        // cancelled plan unchanged.
        let has_runner = active.contains(id) && !active.retiring.contains(id);
        let result = self.store.change(
            id,
            "Stop requested; completed actions are not undone",
            |plan| Self::apply_stop_intent(plan, has_runner, workload_stop),
        );
        drop(active);
        self.notify_stop_intent(&result, workload_stop);
        result
    }
    pub(crate) fn cancel_in_journal(
        &self,
        id: &str,
        origin: Option<&str>,
        current: impl Fn() -> bool,
    ) -> Result<Plan> {
        let mut reservation = None;
        let mut workload_stop = false;
        let result = self.store.change(
            id,
            "Stop requested; completed actions are not undone",
            |plan| {
                anyhow::ensure!(current(), "Stop intent abandoned while waiting for storage");
                anyhow::ensure!(
                    origin.is_none_or(|origin| {
                        plan.goal
                            .request_context
                            .as_ref()
                            .is_some_and(|context| context.origin_node() == origin)
                    }),
                    "Job not found for this node"
                );

                // Existing admission and runner retirement use active -> journal.
                // At this point we own the journal and must never wait for active.
                let mut active = self.active.try_lock().map_err(|_| {
                    anyhow::anyhow!(
                        "Active job control is busy. Inspect the job before requesting stop again"
                    )
                })?;
                anyhow::ensure!(
                    current(),
                    "Stop intent abandoned before changing job control"
                );
                anyhow::ensure!(
                    active.pending_stop_intents.insert(id.to_owned()),
                    "Stop intent is already pending"
                );
                reservation = Some(PendingStopIntent {
                    active: &self.active,
                    id,
                });
                let has_runner = active.contains(id) && !active.retiring.contains(id);
                if let Some(state) = active.workloads.get(id).filter(|state| state.active()) {
                    state.cancel();
                    workload_stop = true;
                }
                // Keep new claims out for this ID until publication. An existing
                // runner's durable retirement still serializes on the same journal.
                drop(active);
                Self::apply_stop_intent(plan, has_runner, workload_stop)
            },
        );
        // Do not reacquire active from the reservation's drop under the journal.
        drop(reservation);
        self.notify_stop_intent(&result, workload_stop);
        result
    }
    fn notify_stop_intent(&self, result: &Result<Plan>, workload_stop: bool) {
        if result.is_ok() || workload_stop {
            self.stop_changes
                .send_modify(|version| *version = version.wrapping_add(1));
        }
    }
    fn apply_stop_intent(plan: &mut Plan, has_runner: bool, workload_stop: bool) -> Result<()> {
        if plan.execution.as_ref().is_some_and(|execution| {
            execution
                .attempts
                .iter()
                .any(|attempt| attempt.state == crate::request_execution::AttemptState::Unknown)
        }) {
            bail!(
                "Issued work is uncertain; inspect grant receipts/effects before claiming remote stop. It will not replay or migrate."
            );
        }
        if matches!(
            plan.status,
            PlanStatus::Completed | PlanStatus::Failed | PlanStatus::Cancelled
        ) {
            bail!("Job is already finished")
        }
        let pending_workload = workload_stop && plan.execution.is_none();
        // Review-only interpretation has no executable plan to put in Stopping.
        let unissued_review = plan.is_review_request() && plan.execution.is_none();
        plan.status = if has_runner && !pending_workload && !unissued_review {
            PlanStatus::Stopping
        } else {
            PlanStatus::Cancelled
        };
        if let Some(execution) = &mut plan.execution {
            if execution.stop_requested_at_ms.is_none() {
                execution.stop_requested_at_ms =
                    Some(eefn::protocol::now_ms().max(execution.started_at_ms));
            }
        }
        if !has_runner || pending_workload {
            for task in &mut plan.tasks {
                if task.status == TaskStatus::Pending {
                    task.status = TaskStatus::Cancelled;
                }
            }
        }
        Ok(())
    }
    pub fn resume_job(self: &Arc<Self>, id: &str) -> Result<()> {
        if self.reviewed_only {
            return Err(eefn::execution_boundary::ExecutionGrantRequired.into());
        }
        if !self.has_executor() {
            bail!("TaskEngine has no executor")
        }
        {
            let active = self.active.lock().expect("active jobs");
            if active.closing {
                bail!("Coordinator is stopping; no new job execution is accepted")
            }
            if active.contains(id) || active.pending_stop_intents.contains(id) {
                bail!("Job is already running")
            }
        }
        let mut registered = false;
        retry_busy_admission(|| {
            let gate = self.legacy_admission_gate(id, &mut registered);
            self.store.edit_gated(id,"Owner requested resume",|plan|{
            if plan.is_review_request() {bail!("Reviewed grants cannot resume or replay through legacy runners; inspect uncertain effects")}
            if !matches!(plan.status,PlanStatus::Paused|PlanStatus::Interrupted) {bail!("Only paused or interrupted jobs can resume")}
            if plan.tasks.iter().any(|t|t.status==TaskStatus::Interrupted&&!retry_safe(t)) {
                bail!("An interrupted action may already have happened. This job cannot safely resume; review it and create new work explicitly.")
            }
            for task in &mut plan.tasks {if task.status==TaskStatus::Interrupted {task.status=TaskStatus::Pending;task.result=None;plan.results.remove(&task.task_id);}}
            plan.status=PlanStatus::Pending;Ok(true)
            },gate)
        })?;
        let guard = self.legacy_runner(id, registered)?;
        let engine = self.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            if let Err(error) = engine.drive(&id, guard).await {
                tracing::error!(job_id=%id,%error,"Resumed job needs review");
            }
        });
        Ok(())
    }
    pub fn enqueue(self: &Arc<Self>, plan: Plan) -> Result<String> {
        let id = plan.plan_id.clone();
        let guard = self.admit_new(plan)?;
        let engine = self.clone();
        let started = id.clone();
        tokio::spawn(async move {
            if let Err(error) = engine.drive(&started, guard).await {
                tracing::error!(job_id=%started,%error,"Job needs review");
            }
        });
        Ok(id)
    }

    pub(crate) fn enqueue_request(
        self: &Arc<Self>,
        plan: Plan,
    ) -> Result<crate::jobs::JobAdmission> {
        if self.reviewed_only {
            return Err(eefn::execution_boundary::ExecutionGrantRequired.into());
        }
        if plan.status != PlanStatus::Pending || plan.is_review_request() {
            bail!("Review records are not executable plans")
        }
        if !self.has_executor() {
            bail!("TaskEngine has no executor")
        }
        if self.active.lock().expect("active jobs").closing {
            bail!("Coordinator is stopping; no new job execution is accepted")
        }
        let id = plan.plan_id.clone();
        let mut registered = false;
        let admission = retry_busy_admission(|| {
            let gate = self.legacy_admission_gate(&id, &mut registered);
            self.store
                .admit_request_gated(plan.clone(), || Ok(()), gate)
        })?;
        if admission.reused {
            // Inspection only: do not claim/resume an interrupted job or touch
            // a running/finished job's checkpoints, even after process restart.
            return Ok(admission);
        }
        let guard = self.legacy_runner(&id, registered)?;
        let engine = self.clone();
        tokio::spawn(async move {
            if let Err(error) = engine.drive(&id, guard).await {
                tracing::error!(job_id=%id,%error,"Job needs review");
            }
        });
        Ok(admission)
    }
    pub async fn run_plan(&self, plan: Plan) -> Result<Plan> {
        let id = plan.plan_id.clone();
        let guard = self.admit_new(plan)?;
        self.drive(&id, guard).await
    }
    #[cfg(test)]
    pub(crate) fn store_input_intent(&self, plan: Plan) -> Result<crate::jobs::JobAdmission> {
        let active = self.active.lock().expect("active jobs");
        if active.closing {
            bail!("Coordinator is stopping; no new input is accepted")
        }
        crate::request_intent::validate(&plan)?;
        self.store.admit_request(plan)
    }
    pub(crate) fn admit_input_current(
        &self,
        plan: Plan,
        current: impl Fn() -> bool,
        before_write: impl Fn() -> Result<()>,
    ) -> Result<crate::jobs::JobAdmission> {
        crate::request_intent::validate(&plan)?;
        self.store.admit_request_fenced(
            plan,
            || {
                anyhow::ensure!(
                    current(),
                    "Input admission abandoned while waiting for storage"
                );
                // Never wait for another active -> journal operation while owning
                // the journal. This short gate contains no disk or executor work.
                let active = self.active.try_lock().map_err(|_| {
                anyhow::anyhow!(
                    "Coordinator admission busy; inspect the input receipt before another command"
                )
            })?;
                if active.closing {
                    bail!("Coordinator is stopping; no new input is accepted")
                }
                Ok(())
            },
            before_write,
        )
    }
    #[cfg(test)]
    pub(crate) fn transition_input_interpretation(
        &self,
        id: &str,
        transition: crate::request_interpretation::Transition,
        origin: Option<&str>,
        capabilities: &[String],
    ) -> Result<(Plan, bool)> {
        self.transition_input_interpretation_fenced(
            id,
            transition,
            origin,
            capabilities,
            &|| true,
            &|| Ok(()),
        )
    }
    /// Journal first, then a short non-blocking admission gate. Active admission
    /// is never held across a journal wait, and a journal owner never waits for
    /// an active -> journal operation. Closing/active execution and caller
    /// currency are rechecked after acquisition and again right before writing.
    pub(crate) fn transition_input_interpretation_fenced(
        &self,
        id: &str,
        transition: crate::request_interpretation::Transition,
        origin: Option<&str>,
        capabilities: &[String],
        current: &dyn Fn() -> bool,
        before_write: &dyn Fn() -> Result<()>,
    ) -> Result<(Plan, bool)> {
        self.store.input_interpretation_transition_fenced(
            id,
            transition,
            origin,
            capabilities,
            || {
                anyhow::ensure!(
                    current(),
                    "Interpretation checkpoint abandoned while waiting for storage"
                );
                let active = self.active.try_lock().map_err(|_| {
                    anyhow::anyhow!(
                        "Coordinator admission busy; inspect the interpretation receipt before another command"
                    )
                })?;
                if active.closing || active.contains(id) {
                    bail!("Coordinator is stopping or the request already has active execution")
                }
                Ok(())
            },
            before_write,
        )
    }
    pub(crate) fn store_review_request(&self, plan: Plan) -> Result<crate::jobs::JobAdmission> {
        let active = self.active.lock().expect("active jobs");
        if active.closing {
            bail!("Coordinator is stopping; no new request review is accepted")
        }
        if plan.status != PlanStatus::Review || plan.request_review.is_none() {
            bail!("Expected a review-only request")
        }
        self.store.admit_request(plan)
    }
    pub(crate) fn review_write_current(&self, current: &dyn Fn() -> bool) -> Result<()> {
        anyhow::ensure!(
            current(),
            "Review write abandoned while waiting for storage"
        );
        // A journal-owning worker must not wait for active -> journal callers.
        // No disk I/O or executor call occurs while this short gate is held.
        let active = self.active.try_lock().map_err(|_| {
            anyhow::anyhow!("Coordinator admission busy; inspect the review before another command")
        })?;
        if active.closing {
            bail!("Coordinator is stopping; no review write is accepted")
        }
        Ok(())
    }
    pub(crate) fn store_review_current(
        &self,
        plan: Plan,
        current: &dyn Fn() -> bool,
    ) -> Result<crate::jobs::JobAdmission> {
        self.store_review_fenced(plan, current, || Ok(()))
    }
    pub(crate) fn store_review_fenced(
        &self,
        plan: Plan,
        current: &dyn Fn() -> bool,
        before_write: impl Fn() -> Result<()>,
    ) -> Result<crate::jobs::JobAdmission> {
        if plan.status != PlanStatus::Review || plan.request_review.is_none() {
            bail!("Expected a review-only request")
        }
        self.store
            .admit_request_fenced(plan, || self.review_write_current(current), before_write)
    }
    pub(crate) fn begin_shutdown(&self) {
        // Close admission before notifying runners. Every successfully admitted
        // job is already tracked, including tasks that have not been polled yet.
        {
            let mut active = self.active.lock().expect("active jobs");
            active.closing = true;
            for state in active.workloads.values() {
                state.cancel();
            }
        }
        self.stopping.send_replace(true);
    }
    pub async fn shutdown(&self) {
        self.begin_shutdown();
        while !self.active.lock().expect("active jobs").empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    pub(crate) fn shutdown_receiver(&self) -> tokio::sync::watch::Receiver<bool> {
        self.stopping.subscribe()
    }
    #[cfg(test)]
    pub(crate) fn edit_review_plan(
        &self,
        id: &str,
        edit: impl FnOnce(&mut Plan) -> Result<bool>,
    ) -> Result<Plan> {
        self.edit_review_checkpoint(
            id,
            "Concrete plan saved; awaiting approval and execution grants",
            edit,
        )
    }
    pub(crate) fn commit_interpreter_result(
        &self,
        registration: &WorkloadJob,
        reserved: &crate::interpreter_allowance::Reserved,
        permit: &crate::interpreter_allowance::Permit,
        runtime: &str,
        pin: &crate::interpreter_allowance::PolicyPin,
        completed: &crate::interpreter_allowance::Record,
        edit: impl FnOnce(&mut Plan) -> Result<bool>,
        fence: &dyn Fn(&mut dyn FnMut() -> Result<()>) -> Result<()>,
    ) -> Result<Plan> {
        // Journal first, then a short non-blocking admission gate held only
        // around the write. Active admission is never held across a journal
        // wait, so stop and shutdown never wait for this checkpoint's storage.
        self.store.commit_interpreter_result(
            reserved,
            permit,
            runtime,
            pin,
            completed,
            edit,
            &|write: &mut dyn FnMut() -> Result<()>| {
                // Admission is decided first, with the non-blocking guard held
                // through the caller's fence and the write. The caller's fence
                // (settings currency, then any write-entry marker) runs last, so
                // a definite refusal here is never reported as uncertain.
                let active = self.active.try_lock().map_err(|_| {
                    anyhow::anyhow!(
                        "Coordinator admission busy; the interpreter result was not applied"
                    )
                })?;
                if active.closing {
                    bail!("Coordinator is stopping; no interpreter result can be applied")
                }
                // Stop and shutdown share this gate; a failed stop checkpoint
                // still revokes the in-memory registration before a write.
                registration.check(&reserved.record.binding.grant.job_id)?;
                self.store.require_workload_reporting()?;
                let result = fence(write);
                drop(active);
                result
            },
        )
    }
    /// Closing or active execution of `id`, without waiting for admission. A
    /// busy gate counts as unavailable: no new recovery, read-only reuse only.
    fn recovery_unavailable(&self, id: &str) -> bool {
        self.active
            .try_lock()
            .map_or(true, |active| active.closing || active.contains(id))
    }
    /// Eligibility of an already read plan snapshot. No journal is touched;
    /// admission is only tried, never awaited.
    pub(crate) fn interpreter_recovery_eligible(
        &self,
        plan: Plan,
        command: &eefn::interpreter_recovery::Command,
        origin: &str,
        original: &crate::interpreter_allowance::Record,
    ) -> Result<(Plan, bool)> {
        let reused = crate::interpreter_recovery::eligible(
            &plan,
            command,
            eefn::interpreter_recovery::RecoveryActor::OriginNode,
            Some(origin),
            original,
            self.recovery_unavailable(&command.id),
        )?;
        Ok((plan, reused))
    }
    pub(crate) fn commit_interpreter_recovery(
        &self,
        command: &eefn::interpreter_recovery::Command,
        origin: &str,
        original: &crate::interpreter_allowance::Record,
        capabilities: &[String],
        edit: impl FnOnce(&mut Plan) -> Result<bool>,
        fence: &dyn Fn(&mut dyn FnMut() -> Result<()>) -> Result<()>,
    ) -> Result<(Plan, bool)> {
        // Admission is checked after the journal is acquired and again around
        // the write, never held across a journal wait.
        self.store.commit_interpreter_recovery(
            command,
            eefn::interpreter_recovery::RecoveryActor::OriginNode,
            Some(origin),
            original,
            capabilities,
            &|| self.recovery_unavailable(&command.id),
            edit,
            &|write: &mut dyn FnMut() -> Result<()>| {
                // Admission first (guard held through the fence and write);
                // the caller's fence and write-entry marker run last.
                let active = self.active.try_lock().map_err(|_| {
                    anyhow::anyhow!(
                        "Coordinator admission busy; the interpreter recovery was not applied"
                    )
                })?;
                if active.closing || active.contains(&command.id) {
                    bail!("Coordinator is stopping or the request already has active execution")
                }
                let result = fence(write);
                drop(active);
                result
            },
        )
    }
    pub(crate) fn edit_review_checkpoint(
        &self,
        id: &str,
        event: &str,
        edit: impl FnOnce(&mut Plan) -> Result<bool>,
    ) -> Result<Plan> {
        let active = self.active.lock().expect("active jobs");
        if active.closing {
            bail!("Coordinator is stopping; no new planning checkpoint is accepted")
        }
        self.store.edit(id, event, edit)
    }
    /// Journal-first driver checkpoint, one attempt: every precondition
    /// (including the policy fence) is checked under the journal, then a short
    /// admission section refuses new grants once shutdown has begun. Stop
    /// settlement (no fence) grants no authority and is still allowed then. A
    /// busy section saves nothing and returns [`AdmissionBusy`] at once, so the
    /// async caller backs off instead of the native worker sleeping.
    pub(crate) fn driver_checkpoint_fenced(
        &self,
        id: &str,
        event: &str,
        fence: Option<(&str, &str)>,
        edit: impl Fn(&mut Plan) -> Result<bool>,
        current: &dyn Fn() -> Result<()>,
        before_write: &dyn Fn() -> Result<()>,
    ) -> Result<Plan> {
        let checked = |p: &mut Plan| -> Result<bool> {
            current()?;
            edit(p)
        };
        let gate = |write: &mut dyn FnMut() -> Result<()>| -> Result<()> {
            let active = self.lock_active_bounded()?;
            if fence.is_some() && active.closing {
                bail!("Coordinator is stopping; no new grant checkpoint");
            }
            current()?;
            before_write()?;
            write()
        };
        match fence {
            Some((runtime, issuer)) => self
                .store
                .edit_with_policy_fence_gated(id, event, runtime, issuer, checked, gate),
            None => self.store.edit_gated(id, event, checked, gate),
        }
    }
    /// Occurrence reservation or archive, journal first: the closing and
    /// active-driver checks run under the bounded admission lock while the
    /// journal is held, immediately before the transaction begins.
    pub(crate) fn occurrence_write_fenced(
        &self,
        command: eefn::automation_occurrence::OccurrenceCommand,
        runtime: &str,
        issuer: Option<&str>,
        current: &dyn Fn() -> Result<()>,
        before_write: &dyn Fn() -> Result<()>,
    ) -> Result<serde_json::Value> {
        use eefn::automation_occurrence::OccurrenceCommand;
        let (job, reserve) = match &command {
            OccurrenceCommand::Reserve { job, .. } => (job.clone(), true),
            OccurrenceCommand::Archive { job, .. } => (job.clone(), false),
            _ => bail!("Only reservation and archive are occurrence writes"),
        };
        if reserve && issuer.is_none() {
            bail!("Reservation needs independently checked current providers/issuer");
        }
        let gate = |write: &mut dyn FnMut() -> Result<()>| -> Result<()> {
            let active = self.lock_active_bounded()?;
            if active.closing {
                if reserve {
                    bail!("Coordinator is stopping; no new occurrence reservation");
                }
                bail!("Coordinator is stopping; no new archive checkpoint");
            }
            if active.contains(&job) {
                if reserve {
                    bail!("Cannot reserve an active job");
                }
                bail!("Cannot archive a job still owned by an active driver");
            }
            current()?;
            before_write()?;
            write()
        };
        self.store
            .occurrence_checkpoint_fenced(command, runtime, issuer, &gate)
    }
    pub(crate) fn begin_trigger_launch(&self, id: &str, runtime: &str) -> Result<bool> {
        let active = self.active.lock().expect("active jobs");
        if active.closing {
            bail!("Coordinator is stopping; no new trigger launch");
        }
        self.store.trigger_begin_launch(id, runtime)
    }
    pub(crate) fn arm_schedule(
        &self,
        command: crate::jobs::automation_schedules::Arm,
        runtime: &str,
        issuer: &str,
    ) -> Result<(crate::jobs::automation_schedules::Schedule, bool)> {
        let active = self.active.lock().expect("active jobs");
        if active.closing {
            bail!("Coordinator is stopping; no schedule activation");
        }
        self.store.schedule_arm_now(command, runtime, issuer)
    }
    pub(crate) fn claim_schedule_due(
        &self,
        id: &str,
        runtime: &str,
        issuer: &str,
    ) -> Result<Option<crate::jobs::automation_schedules::Trigger>> {
        let active = self.active.lock().expect("active jobs");
        if active.closing {
            bail!("Coordinator is stopping; no trigger claim");
        }
        self.store.schedule_claim_due_now(id, runtime, issuer)
    }
    pub(crate) fn stop_schedule(
        &self,
        id: &str,
        revision: u64,
        operation: &str,
    ) -> Result<(crate::jobs::automation_schedules::Schedule, bool)> {
        let _active = self.active.lock().expect("active jobs");
        self.store.schedule_stop_now(id, revision, operation)
    }
    pub(crate) fn resolve_schedule_refusal(
        &self,
        id: &str,
        revision: u64,
        trigger: &str,
        hash: &str,
        operation: &str,
    ) -> Result<(crate::jobs::automation_schedules::Schedule, bool)> {
        let _active = self.active.lock().expect("active jobs");
        self.store
            .resolve_trigger_refusal(id, revision, trigger, hash, operation)
    }
    async fn drive(&self, id: &str, _guard: ActiveJob) -> Result<Plan> {
        let mut stopping = self.stopping.subscribe();
        if *stopping.borrow() {
            bail!("Coordinator shutdown interrupted this job")
        }
        tokio::select! {
            biased;
            _=stopping.changed()=>bail!("Coordinator shutdown interrupted this job; remote effects may continue"),
            result=self.drive_loop(id)=>result,
        }
    }
    async fn drive_loop(&self, id: &str) -> Result<Plan> {
        let executor = self
            .executor
            .read()
            .expect("executor lock")
            .clone()
            .context("TaskEngine has no executor")?;
        self.store.change(id, "Job runner started", |plan| {
            if plan.status == PlanStatus::Pending {
                plan.status = PlanStatus::Running;
            }
            Ok(())
        })?;
        loop {
            let plan = self.store.get(id)?;
            match plan.status {
                PlanStatus::Stopping => {
                    return self.store.change(
                        id,
                        "Job stopped; remote effects are not undone",
                        |plan| {
                            plan.status = PlanStatus::Cancelled;
                            for task in &mut plan.tasks {
                                if task.status == TaskStatus::Pending {
                                    task.status = TaskStatus::Cancelled;
                                }
                            }
                            Ok(())
                        },
                    );
                }
                PlanStatus::Pausing => {
                    return self.store.change(id, "Job paused", |p| {
                        p.status = PlanStatus::Paused;
                        Ok(())
                    });
                }
                PlanStatus::Paused | PlanStatus::Cancelled => return Ok(plan),
                PlanStatus::Running => {}
                _ => bail!("Job runner encountered an unexpected state"),
            }
            let ready = plan.ready_indices();
            if ready.is_empty() {
                return self.store.change(id, "Job run finished", |plan| {
                    if matches!(plan.status, PlanStatus::Pausing | PlanStatus::Stopping) {
                        plan.status = if plan.status == PlanStatus::Stopping {
                            PlanStatus::Cancelled
                        } else {
                            PlanStatus::Paused
                        };
                        if plan.status == PlanStatus::Cancelled {
                            for task in &mut plan.tasks {
                                if task.status == TaskStatus::Pending {
                                    task.status = TaskStatus::Cancelled;
                                }
                            }
                        }
                        return Ok(());
                    }
                    // Uncertain predecessors may be explicitly resumed later.
                    // Their dependents must remain pending, not permanently skipped.
                    if plan
                        .tasks
                        .iter()
                        .any(|t| t.status == TaskStatus::Interrupted)
                    {
                        plan.status = PlanStatus::Interrupted;
                        return Ok(());
                    }
                    for task in &mut plan.tasks {
                        if task.status == TaskStatus::Pending {
                            task.status = TaskStatus::Skipped;
                        }
                    }
                    plan.status = if plan
                        .tasks
                        .iter()
                        .any(|t| t.status == TaskStatus::Interrupted)
                    {
                        PlanStatus::Interrupted
                    } else if plan
                        .tasks
                        .iter()
                        .any(|t| matches!(t.status, TaskStatus::Failed | TaskStatus::Skipped))
                    {
                        PlanStatus::Failed
                    } else {
                        PlanStatus::Completed
                    };
                    Ok(())
                });
            }
            let claimed = self.store.change(
                id,
                "Ready task batch checkpointed before dispatch",
                |plan| {
                    if plan.status == PlanStatus::Running {
                        for index in &ready {
                            plan.tasks[*index].status = TaskStatus::Running;
                        }
                    }
                    Ok(())
                },
            )?;
            if claimed.status != PlanStatus::Running {
                continue;
            }
            let outcomes =
                join_all(ready.iter().map(|index| {
                    self.run_task(id, claimed.tasks[*index].clone(), executor.clone())
                }))
                .await;
            for outcome in outcomes {
                outcome?;
            }
        }
    }
    async fn run_task(
        &self,
        job_id: &str,
        mut task: Task,
        executor: Arc<dyn TaskExecutor>,
    ) -> Result<TaskResult> {
        let retries = if retry_safe(&task) {
            task.retry_count
        } else {
            0
        };
        let started = Instant::now();
        for retry in 0..=retries {
            let mut authorized = true;
            let checkpoint = self.store.change(job_id, "Task attempt started", |plan| {
                let current = plan
                    .tasks
                    .iter_mut()
                    .find(|t| t.task_id == task.task_id)
                    .context("Unknown task")?;
                // Close the race between the retry-delay check and this write.
                // A retry is a new dispatch, not another already-sent action.
                if retry > 0 && plan.status != PlanStatus::Running {
                    authorized = false;
                    current.status =
                        if matches!(plan.status, PlanStatus::Pausing | PlanStatus::Paused) {
                            TaskStatus::Pending
                        } else {
                            TaskStatus::Cancelled
                        };
                    return Ok(());
                }
                current.attempts = current
                    .attempts
                    .checked_add(1)
                    .context("Attempt counter exhausted")?;
                Ok(())
            })?;
            task = checkpoint
                .tasks
                .into_iter()
                .find(|t| t.task_id == task.task_id)
                .context("Unknown task")?;
            if !authorized {
                return task
                    .result
                    .clone()
                    .context("Missing preceding attempt result");
            }
            let journal = crate::jobs::AttemptJournal {
                store: self.store.clone(),
                job_id: job_id.into(),
                task_id: task.task_id.clone(),
                attempt: task.attempts,
            };
            self.bus.publish("task.started",json!({"job_id":job_id,"task_id":task.task_id,"attempt":task.attempts,"capability":task.capability,"action":task.action,"request_context":task.request_context})).await;
            let result = timeout(
                Duration::from_millis(task.timeout_ms),
                executor.execute_journaled(&task, journal),
            )
            .await;
            let (data, error, error_type) = match result {
                Ok(Ok(data)) => (data, String::new(), String::new()),
                Ok(Err(error)) => (Value::Null, error.to_string(), "ExecutionError".into()),
                Err(_) => (
                    Value::Null,
                    "Task timed out; remote work may still be running".into(),
                    "TimeoutError".into(),
                ),
            };
            let result = TaskResult {
                task_id: task.task_id.clone(),
                success: error.is_empty(),
                data,
                error,
                error_type,
                duration_ms: started.elapsed().as_millis() as u64,
                attempts: task.attempts,
            };
            let retrying = !result.success
                && retry < retries
                && self.store.get(job_id)?.status == PlanStatus::Running;
            self.store.change(
                job_id,
                if retrying {
                    "Attempt failed; explicit safe retry pending"
                } else {
                    "Task result checkpointed"
                },
                |plan| {
                    let current = plan
                        .tasks
                        .iter_mut()
                        .find(|t| t.task_id == task.task_id)
                        .context("Unknown task")?;
                    current.result = Some(result.clone());
                    if !retrying {
                        current.status = if result.success {
                            TaskStatus::Completed
                        } else if result.error_type == "TimeoutError" {
                            TaskStatus::Interrupted
                        } else {
                            TaskStatus::Failed
                        };
                        plan.results.insert(result.task_id.clone(), result.clone());
                    }
                    Ok(())
                },
            )?;
            if !retrying {
                self.bus.publish("task.completed",json!({"job_id":job_id,"task_id":task.task_id,"success":result.success,"error":result.error,"error_type":result.error_type,"request_context":task.request_context})).await;
                return Ok(result);
            }
            sleep(Duration::from_millis(task.retry_delay_ms)).await;
            if self.store.get(job_id)?.status != PlanStatus::Running {
                self.store
                    .change(job_id, "Retry stopped before another dispatch", |plan| {
                        let current = plan
                            .tasks
                            .iter_mut()
                            .find(|t| t.task_id == task.task_id)
                            .context("Unknown task")?;
                        current.status =
                            if matches!(plan.status, PlanStatus::Pausing | PlanStatus::Paused) {
                                TaskStatus::Pending
                            } else if result.error_type == "TimeoutError" {
                                TaskStatus::Interrupted
                            } else {
                                TaskStatus::Failed
                            };
                        if current.status != TaskStatus::Pending {
                            plan.results.insert(result.task_id.clone(), result.clone());
                        }
                        Ok(())
                    })?;
                return Ok(result);
            }
        }
        unreachable!()
    }
}

trait ContextOption<T> {
    fn context(self, message: &str) -> Result<T>;
}
impl<T> ContextOption<T> for Option<T> {
    fn context(self, message: &str) -> Result<T> {
        self.ok_or_else(|| anyhow::anyhow!(message.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn shipping_boundary_denies_legacy_jobs_before_persistence_or_capacity() {
        let bus = EventBus::new(20);
        let store = crate::jobs::JobStore::in_memory().unwrap();
        let engine = TaskEngine::with_store(bus.clone(), store.clone());
        let registry = CapabilityRegistry::default();
        let adapters = AdapterManager::new(registry.clone(), json!({}));
        let adapter = Arc::new(HeldAdapter {
            entered: tokio::sync::Semaphore::new(0),
            calls: std::sync::atomic::AtomicU32::new(0),
        });
        adapters.load(adapter.clone()).await.unwrap();
        let server = eefn::NodeServer::new("fixture-secret", "127.0.0.1", 0).unwrap();
        let llm = LlmService::new(
            crate::model::ModelRegistry::default(),
            BTreeMap::new(),
            server.clone(),
            bus.clone(),
        );
        let dispatcher = Dispatcher::new(registry.clone(), adapters, llm.clone(), server);
        engine.set_executor(dispatcher.clone());
        let plan = TaskPlanner
            .plan(Goal {
                request_context: None,
                description: "legacy job must not run".into(),
                template: "read_file".into(),
                params: json!({}),
                constraints: json!({}),
            })
            .unwrap();
        let assert_denied = |error: anyhow::Error| {
            assert!(error.is::<eefn::execution_boundary::ExecutionGrantRequired>());
        };
        assert_denied(engine.enqueue(plan.clone()).unwrap_err());
        assert_denied(engine.run_plan(plan.clone()).await.unwrap_err());
        assert_denied(
            engine
                .enqueue_request(plan.clone())
                .err()
                .expect("legacy admission denied"),
        );
        assert_denied(
            engine
                .job_request("jobs.create", json!(plan.goal), None)
                .unwrap_err(),
        );
        assert!(store.list().unwrap().is_empty());
        // A retained legacy job stays byte-for-byte unchanged when resume is denied.
        store.insert(plan.clone()).unwrap();
        store
            .change(&plan.plan_id, "Retained legacy paused fixture", |p| {
                p.status = PlanStatus::Paused;
                Ok(())
            })
            .unwrap();
        let before = json!(store.get(&plan.plan_id).unwrap());
        assert_eq!(
            engine
                .job_request("jobs.get", json!({"id":plan.plan_id}), None)
                .unwrap()["can_resume"],
            false
        );
        assert_denied(engine.resume_job(&plan.plan_id).unwrap_err());
        assert_eq!(json!(store.get(&plan.plan_id).unwrap()), before);
        assert_denied(
            dispatcher
                .run_capability("fixture.work", "run", json!({}), json!({}))
                .await
                .unwrap_err(),
        );
        assert_denied(
            llm.chat(json!([]), ChatOptions::default())
                .await
                .unwrap_err(),
        );
        assert_eq!(adapter.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(registry.find("fixture.work", "run")[0].in_flight, 0);
        assert!(
            bus.history(20)
                .await
                .iter()
                .all(|e| !matches!(e.topic.as_str(), "task.started" | "model.assigned"))
        );
        assert!(engine.active.lock().unwrap().ids.is_empty());
    }

    struct HeldAdapter {
        entered: tokio::sync::Semaphore,
        calls: std::sync::atomic::AtomicU32,
    }
    #[async_trait]
    impl crate::adapters::CapabilityAdapter for HeldAdapter {
        fn capability(&self) -> &str {
            "fixture.work"
        }
        fn actions(&self) -> &[&str] {
            &["run"]
        }
        async fn invoke(&self, _: &str, _: Value) -> Result<Value> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.entered.add_permits(1);
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn dispatcher_releases_capacity_on_cancellation_and_journal_failure() {
        let registry = CapabilityRegistry::default();
        let adapters = AdapterManager::new(registry.clone(), json!({}));
        let adapter = Arc::new(HeldAdapter {
            entered: tokio::sync::Semaphore::new(0),
            calls: std::sync::atomic::AtomicU32::new(0),
        });
        adapters.load(adapter.clone()).await.unwrap();
        let mut provider = registry.find("fixture.work", "run")[0].clone();
        provider.max_concurrent = 1;
        registry.register(provider);
        let server = eefn::NodeServer::new("fixture-secret", "127.0.0.1", 0).unwrap();
        let llm = LlmService::legacy_for_test(
            crate::model::ModelRegistry::default(),
            BTreeMap::new(),
            server.clone(),
            EventBus::new(20),
        );
        let dispatcher = Dispatcher::legacy_for_test(registry.clone(), adapters, llm, server);
        let caller = dispatcher.clone();
        let active = tokio::spawn(async move {
            caller
                .run_capability("fixture.work", "run", json!({}), json!({}))
                .await
        });
        timeout(Duration::from_secs(3), adapter.entered.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
        assert!(
            dispatcher
                .run_capability("fixture.work", "run", json!({}), json!({}))
                .await
                .is_err()
        );
        assert_eq!(adapter.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        active.abort();
        let _ = active.await;
        assert_eq!(registry.find("fixture.work", "run")[0].in_flight, 0);
        let mut task = TaskPlanner
            .plan(Goal {
                request_context: None,
                description: "fixture".into(),
                template: "read_file".into(),
                params: json!({}),
                constraints: json!({}),
            })
            .unwrap()
            .tasks
            .remove(0);
        task.capability = "fixture.work".into();
        task.action = "run".into();
        let journal = crate::jobs::AttemptJournal {
            store: crate::jobs::JobStore::in_memory().unwrap(),
            job_id: "missing-job".into(),
            task_id: task.task_id.clone(),
            attempt: 1,
        };
        assert!(dispatcher.execute_journaled(&task, journal).await.is_err());
        assert_eq!(registry.find("fixture.work", "run")[0].in_flight, 0);
        assert_eq!(adapter.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn dispatcher_releases_failed_remote_reservations_and_rejects_malformed_constraints() {
        let registry = CapabilityRegistry::default();
        let mut provider =
            crate::capability::CapabilityProvider::local("fixture.work", "run", json!({}));
        provider.node_id = "offline".into();
        provider.max_concurrent = 1;
        registry.register(provider);
        let adapters = AdapterManager::new(registry.clone(), json!({}));
        let server = eefn::NodeServer::new("fixture-secret", "127.0.0.1", 0).unwrap();
        let llm = LlmService::legacy_for_test(
            crate::model::ModelRegistry::default(),
            BTreeMap::new(),
            server.clone(),
            EventBus::new(20),
        );
        let dispatcher = Dispatcher::legacy_for_test(registry.clone(), adapters, llm, server);
        assert!(
            dispatcher
                .run_capability("fixture.work", "run", json!({}), json!({}))
                .await
                .is_err()
        );
        assert_eq!(registry.find("fixture.work", "run")[0].in_flight, 0);
        let error = dispatcher
            .run_capability(
                "fixture.work",
                "run",
                json!({"resource_id":"offline::resource"}),
                json!(false),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("constraints must be an object"));
        assert_eq!(registry.find("fixture.work", "run")[0].in_flight, 0);
    }

    #[test]
    fn planner_retains_origin_and_applies_resource_only_to_physical_step() {
        let origin =
            eefn::context::RequestContext::new("req".into(), "desk".into(), vec!["Office".into()])
                .unwrap();
        let plan = TaskPlanner
            .plan(Goal {
                request_context: Some(origin.clone()),
                description: "observe".into(),
                template: "observe_room".into(),
                params: json!({"resource_id":"camera-node::cam","prompt":"Describe it"}),
                constraints: json!({}),
            })
            .unwrap();
        assert!(
            plan.tasks
                .iter()
                .all(|task| task.request_context.as_ref() == Some(&origin))
        );
        assert_eq!(plan.tasks[0].params["resource_id"], "camera-node::cam");
        assert!(plan.tasks[1].params.get("resource_id").is_none());
        let restored: Plan = serde_json::from_value(json!(plan)).unwrap();
        assert_eq!(restored.goal.request_context, Some(origin));
    }

    struct FailsAfterSideEffect(std::sync::atomic::AtomicU32);
    #[async_trait]
    impl TaskExecutor for FailsAfterSideEffect {
        async fn execute(&self, _: &Task) -> Result<Value> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            bail!("connection lost after side effect")
        }
    }
    #[tokio::test]
    async fn mutating_tasks_are_not_automatically_replayed() {
        let engine = TaskEngine::legacy_for_test(EventBus::new(20));
        let executor = Arc::new(FailsAfterSideEffect(std::sync::atomic::AtomicU32::new(0)));
        engine.set_executor(executor.clone());
        let goal: Goal=serde_json::from_value(json!({"description":"launch app","template":"launch_application","params":{"name":"fixture"}})).unwrap();
        let plan = engine
            .run_plan(TaskPlanner.plan(goal).unwrap())
            .await
            .unwrap();
        assert_eq!(plan.status, PlanStatus::Failed);
        assert_eq!(executor.0.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(plan.results.values().next().unwrap().attempts, 1);
    }

    struct Echo;
    #[async_trait]
    impl TaskExecutor for Echo {
        async fn execute(&self, task: &Task) -> Result<Value> {
            Ok(task.params.clone())
        }
    }

    #[test]
    fn stop_racing_runner_retirement_never_leaves_unowned_stopping_job() {
        // Model the interval after a runner has checkpointed Paused, but before
        // its guard has retired. Exercise the real cancel and guard-drop paths.
        for _ in 0..512 {
            let engine = TaskEngine::legacy_for_test(EventBus::new(20));
            engine.set_executor(Arc::new(Echo));
            let job = TaskPlanner
                .plan(Goal {
                    request_context: None,
                    description: "retiring runner fixture".into(),
                    template: "read_file".into(),
                    params: json!({"path":"fixture"}),
                    constraints: json!({}),
                })
                .unwrap();
            let id = job.plan_id.clone();
            let guard = engine.admit_new(job).unwrap();
            engine
                .store
                .change(&id, "Runner paused before retirement", |p| {
                    p.status = PlanStatus::Paused;
                    Ok(())
                })
                .unwrap();
            let barrier = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                let retirement = scope.spawn(|| {
                    barrier.wait();
                    drop(guard);
                });
                barrier.wait();
                engine.cancel(&id).unwrap();
                retirement.join().unwrap();
            });
            assert!(!engine.active.lock().unwrap().ids.contains(&id));
            let saved = engine.store.get(&id).unwrap();
            assert!(
                matches!(
                    saved.status,
                    PlanStatus::Cancelled | PlanStatus::Interrupted
                ),
                "No runner remains to finish {:?}",
                saved.status
            );
            assert_eq!(saved.tasks[0].attempts, 0);
        }
    }

    #[tokio::test]
    async fn plans_really_execute() {
        let engine = TaskEngine::legacy_for_test(EventBus::new(20));
        engine.set_executor(Arc::new(Echo));
        let plan = TaskPlanner
            .plan(Goal {
                request_context: None,
                description: "write file".into(),
                template: "write_file".into(),
                params: json!({"path": "a", "content": "b"}),
                constraints: json!({}),
            })
            .unwrap();
        let plan = engine.run_plan(plan).await.unwrap();
        assert_eq!(plan.status, PlanStatus::Completed);
        assert_eq!(plan.results.len(), 1);
    }
}

#[cfg(test)]
#[path = "task_legacy_admission_tests.rs"]
mod legacy_admission_tests;
