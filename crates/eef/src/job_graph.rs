//! Multi-PC job graphs (v0.5 slice 2).
//!
//! A graph job is a set of parts. Each part is bound to one eef node and runs
//! there under its own schema-1 grant; parts name the parts they depend on, so
//! one part can fan out to several PCs and a later part can fan in their
//! results. The owner approves the whole graph once. A failed part is retried
//! on its own, and only when the plan marks repeating it as safe.
//!
//! Graph state lives in its own journal tables (see `job_graph_store.rs`), so
//! the request rows a 0.4 coordinator reads keep their 0.4 shape.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Bounds for one graph and for the graph tables in the job journal.
pub const MAX_PARTS: usize = 64;
pub const MAX_DEPENDENCIES: usize = 16;
pub const MAX_ATTEMPTS: u32 = 3;
pub const MAX_GRAPHS: usize = 500;
pub const MAX_PARAMS_BYTES: usize = 16 * 1024;
/// Longest continuous part session, and longest pause between its windows.
pub const MAX_SESSION_MS: u64 = 60 * 60 * 1000;
pub const MAX_INTERVAL_MS: u64 = 60 * 1000;
const MAX_ID: usize = 64;
const MAX_CAPABILITY: usize = 128;

fn one() -> u32 {
    1
}
fn yes() -> bool {
    true
}
fn is_true(value: &bool) -> bool {
    *value
}
/// Most other eef nodes one part may move to.
pub const MAX_ALTERNATES: usize = 4;
fn empty_object() -> Value {
    Value::Object(Default::default())
}
fn default_execution_ms() -> u64 {
    eefn::grants::MAX_DURATION_MS
}
fn default_result_bytes() -> usize {
    64 * 1024
}

/// One part of a graph, as the owner reviews and approves it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartSpec {
    pub part_id: String,
    /// The eef node this part runs on. Each part is placed on its own.
    pub node_id: String,
    pub capability: String,
    /// The operation, such as `run` for `system.info`.
    pub action: String,
    #[serde(default = "empty_object")]
    pub params: Value,
    /// Exact resource, model and backend, where the capability needs them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_role: Option<String>,
    /// Bounds for each attempt's grant (at most 30 s and 1 MiB).
    #[serde(default = "default_execution_ms")]
    pub max_execution_ms: u64,
    #[serde(default = "default_result_bytes")]
    pub max_result_bytes: usize,
    /// Parts whose results this part needs. None means it can start at once.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Whether running this part again after a failure is known to be safe.
    #[serde(default)]
    pub repeat_safe: bool,
    /// Attempts allowed, counting the first. Above 1 only when repeat_safe.
    #[serde(default = "one")]
    pub max_attempts: u32,
    /// Run the part continuously, as a series of short leased windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuous: Option<Continuous>,
    /// Hold the part while the person at its PC is busy (a full-screen app,
    /// heavy GPU use or an app the owner listed), and go on when they are not.
    /// On by default.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub yield_to_user: bool,
    /// Other eef nodes, approved with the graph, the part may move to while
    /// its PC is busy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternates: Vec<String>,
    /// Run only on an eef node whose NVIDIA driver supports at least this
    /// CUDA version, such as "12" or "12.4". An attempt is refused where
    /// CUDA is older or not reported, and a busy part moves only to an
    /// alternate that has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_cuda: Option<String>,
}

/// A continuous part runs its operation again and again for up to
/// `session_ms`, each time as one lease window: a new grant that ends after
/// `max_execution_ms` (at most 30 s). The next window is issued only after the
/// last one was confirmed, so if the coordinator stops renewing, the work on
/// the eef node ends with its current window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Continuous {
    pub session_ms: u64,
    /// Pause between one window's end and the next window's start.
    #[serde(default)]
    pub interval_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphSpec {
    pub parts: Vec<PartSpec>,
}

fn valid_id(kind: &str, value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > MAX_ID
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!("{kind} must be 1-{MAX_ID} letters, digits, '-' or '_'")
    }
    Ok(())
}

pub fn validate_graph_id(graph_id: &str) -> Result<()> {
    valid_id("graph ID", graph_id)
}

/// A one-part graph that shows `notice` on `node_id` with notify.show. It
/// runs once (a notice shown twice is not harmless) and waits while the
/// person at that PC is busy, like any part.
pub fn notice_graph(node_id: &str, notice: eefn::notifications::RemoteNotice) -> Result<GraphSpec> {
    let spec = GraphSpec {
        parts: vec![PartSpec {
            part_id: "notice".into(),
            node_id: node_id.into(),
            capability: "notify.show".into(),
            action: "show".into(),
            params: serde_json::to_value(notice)?,
            resource_id: None,
            model_id: None,
            backend: None,
            model_role: None,
            max_execution_ms: 10_000,
            max_result_bytes: 4 * 1024,
            depends_on: vec![],
            repeat_safe: false,
            max_attempts: 1,
            continuous: None,
            yield_to_user: true,
            alternates: vec![],
            requires_cuda: None,
        }],
    };
    spec.validate()?;
    Ok(spec)
}

impl GraphSpec {
    pub fn part(&self, part_id: &str) -> Option<&PartSpec> {
        self.parts.iter().find(|part| part.part_id == part_id)
    }

    /// Check the graph and return its parts in an order where every part
    /// comes after the parts it depends on.
    pub fn validate(&self) -> Result<Vec<String>> {
        if self.parts.is_empty() || self.parts.len() > MAX_PARTS {
            bail!("a job graph needs 1-{MAX_PARTS} parts")
        }
        let mut ids = BTreeSet::new();
        for part in &self.parts {
            valid_id("part ID", &part.part_id)?;
            if !ids.insert(part.part_id.as_str()) {
                bail!("part ID '{}' is used twice", part.part_id)
            }
            eefn::network::validate_remote_node_id(&part.node_id)?;
            if part.capability.is_empty() || part.capability.len() > MAX_CAPABILITY {
                bail!("part '{}' needs a capability name", part.part_id)
            }
            // The same checks an eef node applies to the part's grant.
            part_grant(part, &GrantIdentity::shape_check()).map_err(|why| {
                // Whoever asked sees only one line, so the reason is in it.
                anyhow::anyhow!(
                    "part '{}' is not a grantable operation: {why:#}",
                    part.part_id
                )
            })?;
            if serde_json::to_vec(&part.params)?.len() > MAX_PARAMS_BYTES {
                bail!(
                    "part '{}' parameters exceed {MAX_PARAMS_BYTES} bytes",
                    part.part_id
                )
            }
            if part.max_attempts == 0 || part.max_attempts > MAX_ATTEMPTS {
                bail!("part '{}' allows 1-{MAX_ATTEMPTS} attempts", part.part_id)
            }
            if part.max_attempts > 1 && !part.repeat_safe {
                bail!(
                    "part '{}' is retried only when repeating it is safe",
                    part.part_id
                )
            }
            if let Some(continuous) = &part.continuous {
                if !part.repeat_safe || part.max_attempts != 1 {
                    bail!(
                        "continuous part '{}' runs its operation repeatedly, so it must be repeat_safe with max_attempts 1",
                        part.part_id
                    )
                }
                if continuous.session_ms < part.max_execution_ms
                    || continuous.session_ms > MAX_SESSION_MS
                    || continuous.interval_ms > MAX_INTERVAL_MS
                {
                    bail!(
                        "continuous part '{}' needs a session of one window to {MAX_SESSION_MS} ms and a pause of at most {MAX_INTERVAL_MS} ms",
                        part.part_id
                    )
                }
            }
            if part
                .requires_cuda
                .as_deref()
                .is_some_and(|v| !eefn::gpu_sensors::version_like(v))
            {
                bail!(
                    "part '{}' needs a CUDA version such as 12 or 12.4",
                    part.part_id
                )
            }
            if part.alternates.len() > MAX_ALTERNATES {
                bail!("part '{}' has too many alternate eef nodes", part.part_id)
            }
            let mut nodes = BTreeSet::from([part.node_id.as_str()]);
            for alternate in &part.alternates {
                eefn::network::validate_remote_node_id(alternate)?;
                if !nodes.insert(alternate.as_str()) {
                    bail!("part '{}' lists eef node '{alternate}' twice", part.part_id)
                }
            }
            if !part.alternates.is_empty() && !part.yield_to_user {
                bail!(
                    "part '{}' moves only when it yields to the user",
                    part.part_id
                )
            }
            if part.depends_on.len() > MAX_DEPENDENCIES {
                bail!("part '{}' has too many dependencies", part.part_id)
            }
        }
        for part in &self.parts {
            let mut seen = BTreeSet::new();
            for dependency in &part.depends_on {
                if dependency == &part.part_id {
                    bail!("part '{}' depends on itself", part.part_id)
                }
                if !ids.contains(dependency.as_str()) {
                    bail!(
                        "part '{}' depends on unknown part '{dependency}'",
                        part.part_id
                    )
                }
                if !seen.insert(dependency.as_str()) {
                    bail!("part '{}' lists '{dependency}' twice", part.part_id)
                }
            }
        }
        // Kahn's algorithm, taking ready parts in the order they were written.
        let mut placed = BTreeSet::new();
        let mut order = Vec::with_capacity(self.parts.len());
        while order.len() < self.parts.len() {
            let next = self.parts.iter().find(|part| {
                !placed.contains(part.part_id.as_str())
                    && part
                        .depends_on
                        .iter()
                        .all(|dependency| placed.contains(dependency.as_str()))
            });
            let Some(next) = next else {
                bail!("the job graph has a dependency cycle")
            };
            placed.insert(next.part_id.as_str());
            order.push(next.part_id.clone());
        }
        Ok(order)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartStatus {
    Waiting,
    Running,
    Succeeded,
    Failed,
    Interrupted,
    /// Ended by the owner's Stop: it never started, or it was a continuous
    /// part whose session the Stop ended.
    Stopped,
}
impl PartStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::Stopped => "stopped",
        }
    }
    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "waiting" => Self::Waiting,
            "running" => Self::Running,
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "interrupted" => Self::Interrupted,
            "stopped" => Self::Stopped,
            _ => bail!("unknown graph part status"),
        })
    }
    pub fn is_final(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Interrupted | Self::Stopped
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphStatus {
    /// Recorded for review; nothing runs until the owner approves it.
    Proposed,
    Running,
    Succeeded,
    Failed,
    Interrupted,
    /// The owner stopped it; see each part for how far it got.
    Stopped,
}
impl GraphStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::Stopped => "stopped",
        }
    }
    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "proposed" => Self::Proposed,
            "running" => Self::Running,
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "interrupted" => Self::Interrupted,
            "stopped" => Self::Stopped,
            _ => bail!("unknown job graph status"),
        })
    }
}

/// How one attempt of a part ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptOutcome {
    Succeeded,
    Failed,
    Interrupted,
}
impl AttemptOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }
    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "interrupted" => Self::Interrupted,
            _ => bail!("unknown graph attempt outcome"),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PartState {
    pub node_id: String,
    /// The compact task ID this part's grants carry.
    pub grant_task_id: String,
    pub status: PartStatus,
    pub attempts: u32,
    /// Lease windows a continuous part has started, and when its first began.
    pub windows: u32,
    pub session_started_ms: Option<u64>,
    /// Since when the part has been held because the person at its PC is
    /// busy, and why; and how often it moved to another eef node.
    pub paused_ms: Option<u64>,
    pub pause_reason: Option<String>,
    pub moves: u32,
    /// Why the part could not be issued, when it failed before any attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
}

/// Who issues a part's grant and under which identity. Each attempt gets its
/// own grant ID; the job and task IDs stay fixed for the graph and the part,
/// so an eef node sees retries as later attempts of the same task.
#[derive(Clone, Debug)]
pub struct GrantIdentity {
    pub issuer_id: String,
    pub session_id: String,
    pub grant_id: String,
    /// Compact UUIDs, as eef nodes require.
    pub job_id: String,
    pub task_id: String,
    pub plan_sha256: String,
    pub origin: eefn::context::RequestContext,
    pub attempt: u32,
    pub issued_at_ms: u64,
}
impl GrantIdentity {
    /// Placeholder identity for checking a part's operation shape at review.
    pub(crate) fn shape_check() -> Self {
        let id = uuid::Uuid::from_u128(1).to_string();
        Self {
            issuer_id: "0".repeat(64),
            session_id: id.clone(),
            grant_id: id.clone(),
            job_id: "0".repeat(31) + "1",
            task_id: "0".repeat(31) + "1",
            plan_sha256: "0".repeat(64),
            origin: eefn::context::RequestContext::new(id, "origin".into(), vec![])
                .expect("valid placeholder origin"),
            attempt: 1,
            issued_at_ms: 1,
        }
    }
}

/// The schema-1 grant for one attempt of one part.
pub fn part_grant(part: &PartSpec, id: &GrantIdentity) -> Result<eefn::grants::ExecutionGrant> {
    let grant = eefn::grants::ExecutionGrant {
        schema_version: 1,
        grant_id: id.grant_id.clone(),
        issuer_id: id.issuer_id.clone(),
        session_id: id.session_id.clone(),
        executor_node: part.node_id.clone(),
        job_id: id.job_id.clone(),
        task_id: id.task_id.clone(),
        attempt: id.attempt,
        plan_sha256: id.plan_sha256.clone(),
        request_context: id.origin.clone(),
        capability: part.capability.clone(),
        action: part.action.clone(),
        params: part.params.clone(),
        resource_id: part.resource_id.clone(),
        model_id: part.model_id.clone(),
        backend: part.backend.clone(),
        model_role: part.model_role.clone(),
        priority: 0,
        limits: eefn::grants::GrantLimits {
            max_execution_ms: part.max_execution_ms,
            max_result_bytes: part.max_result_bytes,
        },
        reporting: "acceptance_and_completion".into(),
        issued_at_ms: id.issued_at_ms,
        expires_at_ms: id
            .issued_at_ms
            .checked_add(part.max_execution_ms)
            .context("Grant time overflow")?,
    };
    grant.validate()?;
    Ok(grant)
}

/// The digest every part's grant carries: the approved graph, exactly.
pub fn spec_sha256(spec: &GraphSpec) -> Result<String> {
    use sha2::Digest;
    Ok(format!(
        "{:x}",
        sha2::Sha256::digest(serde_json::to_vec(spec)?)
    ))
}

/// Which module asked for a graph, and in its own words what for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Asked {
    pub node_id: String,
    pub module_id: String,
    pub title: String,
    pub why: Option<String>,
    /// The lists said yes (crate::module_commands), not a person.
    pub by_list: bool,
}

/// One graph job as stored in the job journal.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GraphRecord {
    pub graph_id: String,
    /// The compact job ID every part's grant carries.
    pub grant_job_id: String,
    pub spec: GraphSpec,
    pub status: GraphStatus,
    /// The owner approval that admitted every part, once approved.
    pub approval_operation_id: Option<String>,
    pub approved_ms: Option<u64>,
    /// When the owner stopped it, if they did.
    pub stop_requested_ms: Option<u64>,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub parts: BTreeMap<String, PartState>,
    /// Set when a module asked for it (docs/MODULE-LINK.md).
    pub asked: Option<Asked>,
}

/// Whether a part failed, was interrupted or was stopped. A blocked graph
/// starts no new parts; the parts already running finish first.
pub fn blocked(states: &BTreeMap<String, PartState>) -> bool {
    states.values().any(|state| {
        matches!(
            state.status,
            PartStatus::Failed | PartStatus::Interrupted | PartStatus::Stopped
        )
    })
}

/// Parts that may start now: waiting, with every dependency succeeded, in a
/// graph that is not blocked.
pub fn ready_parts(spec: &GraphSpec, states: &BTreeMap<String, PartState>) -> Vec<String> {
    if blocked(states) {
        return Vec::new();
    }
    let succeeded = |id: &String| {
        states
            .get(id)
            .is_some_and(|state| state.status == PartStatus::Succeeded)
    };
    spec.parts
        .iter()
        .filter(|part| {
            states
                .get(&part.part_id)
                .is_some_and(|state| state.status == PartStatus::Waiting)
                && part.depends_on.iter().all(succeeded)
        })
        .map(|part| part.part_id.clone())
        .collect()
}

/// The part's status after an attempt ended. A failure goes back to waiting
/// only when the part is repeat-safe and has attempts left. An interrupted
/// attempt is never retried: whether it ran is not known.
pub fn after_attempt(part: &PartSpec, attempts: u32, outcome: AttemptOutcome) -> PartStatus {
    match outcome {
        AttemptOutcome::Succeeded => PartStatus::Succeeded,
        AttemptOutcome::Failed if part.repeat_safe && attempts < part.max_attempts => {
            PartStatus::Waiting
        }
        AttemptOutcome::Failed => PartStatus::Failed,
        AttemptOutcome::Interrupted => PartStatus::Interrupted,
    }
}

/// The graph's status from its parts. It finishes once no part can still
/// run: succeeded when every part succeeded, otherwise interrupted or failed.
pub fn graph_status(states: &BTreeMap<String, PartState>) -> GraphStatus {
    let has = |status| states.values().any(|state| state.status == status);
    if states
        .values()
        .all(|state| state.status == PartStatus::Succeeded)
    {
        GraphStatus::Succeeded
    } else if has(PartStatus::Running) || (has(PartStatus::Waiting) && !blocked(states)) {
        GraphStatus::Running
    } else if has(PartStatus::Interrupted) {
        GraphStatus::Interrupted
    } else {
        GraphStatus::Failed
    }
}

/// Add `members` (a node group) to each part's alternates, skipping the
/// part's own eef node and ones already listed, up to `MAX_ALTERNATES`.
pub fn add_alternates(spec: &mut GraphSpec, members: &[String]) {
    for part in &mut spec.parts {
        for member in members {
            if part.alternates.len() >= MAX_ALTERNATES {
                break;
            }
            if *member != part.node_id && !part.alternates.contains(member) {
                part.alternates.push(member.clone());
            }
        }
    }
}

fn parse_spec(value: &str) -> std::result::Result<GraphSpec, String> {
    let text = match value.strip_prefix('@') {
        Some(path) => {
            std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?
        }
        None => value.to_owned(),
    };
    serde_json::from_str(&text).map_err(|e| format!("invalid job graph: {e}"))
}

#[derive(Clone, Debug, Serialize, Deserialize, clap::Subcommand)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphsCommand {
    /// Show recent graph jobs, or one graph with its parts and placement.
    Show {
        #[arg(long)]
        #[serde(default)]
        graph: Option<String>,
    },
    /// Record a graph for review. Nothing runs until the owner approves it.
    Propose {
        #[arg(long)]
        graph: String,
        /// The graph as JSON, or @path to a JSON file.
        #[arg(long, value_parser = parse_spec)]
        spec: GraphSpec,
        /// Add the members of this node group (eef groups) as each part's
        /// alternates, up to the limit, before proposing. The proposal then
        /// lists them, so approving it approves exactly those PCs.
        #[arg(long)]
        #[serde(skip)]
        alternates_group: Option<String>,
    },
    /// Approve a proposed graph once, for all of its parts (local owner only).
    Approve {
        #[arg(long)]
        graph: String,
    },
    /// The saved report of a part's latest attempt: what it returned (for
    /// llm.infer, the model's output) or why it failed.
    Output {
        #[arg(long)]
        graph: String,
        #[arg(long)]
        part: String,
    },
    /// Withdraw a proposed graph that was not approved.
    Withdraw {
        #[arg(long)]
        graph: String,
    },
    /// Stop a running graph: no part starts again, and each running part's
    /// eef node is asked to stop it (local owner only).
    Stop {
        #[arg(long)]
        graph: String,
    },
}
impl GraphsCommand {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Show { graph } => graph.as_deref().map_or(Ok(()), validate_graph_id),
            Self::Propose { graph, spec, .. } => {
                validate_graph_id(graph)?;
                spec.validate().map(|_| ())
            }
            Self::Approve { graph } | Self::Withdraw { graph } | Self::Stop { graph } => {
                validate_graph_id(graph)
            }
            Self::Output { graph, part } => {
                validate_graph_id(graph)?;
                if part.is_empty() || part.len() > 64 || part.chars().any(char::is_control) {
                    bail!("invalid part ID")
                }
                Ok(())
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphsRequest {
    pub schema_version: u32,
    pub expected_runtime_id: String,
    pub command: GraphsCommand,
}

/// Whether one part's eef node can take it now, for the owner's review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Placement {
    /// Connected, fresh and advertising the part's capability.
    pub available: bool,
    pub trust: crate::node_trust::Trust,
}

/// The owner command report.
pub fn report(
    runtime_id: &str,
    graphs: &[GraphRecord],
    placement: &BTreeMap<(String, String), Placement>,
    timelines: &BTreeMap<String, BTreeMap<String, Value>>,
    changed: bool,
) -> Value {
    let graphs = graphs
        .iter()
        .map(|graph| {
            let parts = graph
                .spec
                .parts
                .iter()
                .map(|part| {
                    let state = graph.parts.get(&part.part_id);
                    let key = (graph.graph_id.clone(), part.part_id.clone());
                    let timeline = timelines
                        .get(&graph.graph_id)
                        .and_then(|parts| parts.get(&part.part_id));
                    let mut view = serde_json::json!({"part_id":part.part_id,"node_id":part.node_id,
                        "capability":part.capability,"action":part.action,"depends_on":part.depends_on,
                        "repeat_safe":part.repeat_safe,"max_attempts":part.max_attempts,
                        "status":state.map(|s| s.status),"attempts":state.map_or(0, |s| s.attempts),
                        "refusal":state.and_then(|s| s.refusal.as_deref()),
                        "continuous":part.continuous,"windows":state.map_or(0, |s| s.windows),
                        "session_started_ms":state.and_then(|s| s.session_started_ms),
                        "yield_to_user":part.yield_to_user,"alternates":part.alternates,
                        "placed_on":state.map(|s| s.node_id.as_str()),"moves":state.map_or(0, |s| s.moves),
                        "paused_ms":state.and_then(|s| s.paused_ms),
                        "pause_reason":state.and_then(|s| s.pause_reason.as_deref()),
                        "placement":placement.get(&key)});
                    // The counts above stay; the lists sit under "timeline":
                    // started_ms, finished_ms, attempts, windows, moves.
                    view["timeline"] = timeline.cloned().unwrap_or_else(|| {
                        serde_json::json!({"started_ms":null,"finished_ms":null,
                            "attempts":[],"windows":[],"moves":[]})
                    });
                    // Exactly what the owner says yes to.
                    if graph.status == GraphStatus::Proposed {
                        view["params"] = part.params.clone();
                    }
                    // What a notice said, so a list of sent notices can show it.
                    if part.capability == "notify.show" {
                        view["title"] = part.params["title"].clone();
                    }
                    view
                })
                .collect::<Vec<_>>();
            serde_json::json!({"graph_id":graph.graph_id,"status":graph.status,
                "approval_operation_id":graph.approval_operation_id,"approved_ms":graph.approved_ms,
                "stop_requested_ms":graph.stop_requested_ms,
                "created_ms":graph.created_ms,"updated_ms":graph.updated_ms,"parts":parts,"asked":graph.asked})
        })
        .collect::<Vec<_>>();
    serde_json::json!({"schema_version":1,"report_type":"coordinator_job_graphs","success":true,
        "runtime_id":runtime_id,"changed":changed,"graphs":graphs,
        "note":"One owner approval admits every part of a graph. Each part still runs under its own schema-1 grant on its eef node, with that node's permissions and no-replay checks."})
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "device-11111111-1111-4111-8111-111111111111";
    const B: &str = "device-22222222-2222-4222-8222-222222222222";

    fn part(id: &str, node: &str, depends_on: &[&str]) -> PartSpec {
        PartSpec {
            part_id: id.into(),
            node_id: node.into(),
            capability: "system.info".into(),
            action: "run".into(),
            params: json!({}),
            resource_id: None,
            model_id: None,
            backend: None,
            model_role: None,
            max_execution_ms: 10_000,
            max_result_bytes: 64 * 1024,
            depends_on: depends_on.iter().map(|d| d.to_string()).collect(),
            repeat_safe: false,
            max_attempts: 1,
            continuous: None,
            yield_to_user: true,
            alternates: Vec::new(),
            requires_cuda: None,
        }
    }

    #[test]
    fn a_job_may_list_and_close_apps_and_hears_why_a_part_is_refused() {
        let with = |capability: &str, action: &str| {
            let mut one = part("one", A, &[]);
            one.capability = capability.into();
            one.action = action.into();
            GraphSpec { parts: vec![one] }.validate()
        };
        for action in ["launch", "list", "terminate"] {
            with("application.control", action).unwrap();
        }
        let why = with("application.control", "format")
            .unwrap_err()
            .to_string();
        assert!(
            why.contains("cannot do \"format\" with \"application.control\""),
            "{why}"
        );
    }

    /// split, then a continuous `watch` on A, then merge.
    pub(crate) fn with_continuous() -> GraphSpec {
        let mut watch = part("watch", A, &["split"]);
        watch.repeat_safe = true;
        watch.continuous = Some(Continuous {
            session_ms: 60_000,
            interval_ms: 1_000,
        });
        GraphSpec {
            parts: vec![part("split", A, &[]), watch, part("merge", B, &["watch"])],
        }
    }

    #[test]
    fn a_notice_is_one_part_that_runs_once_and_names_no_sender() {
        let notice = eefn::notifications::RemoteNotice {
            title: "Render finished".into(),
            body: Some("The video is saved.".into()),
            needs_response: false,
            remind_every_s: None,
            max_reminders: None,
            sound: None,
        };
        let spec = notice_graph(A, notice).unwrap();
        assert_eq!(spec.parts.len(), 1);
        let part = &spec.parts[0];
        assert_eq!(
            (part.capability.as_str(), part.action.as_str()),
            ("notify.show", "show")
        );
        assert!(!part.repeat_safe && part.max_attempts == 1 && part.yield_to_user);
        assert!(part.params.get("sender").is_none() && part.params.get("media").is_none());
        let forged = json!({"title":"x","sender":"someone"});
        assert!(serde_json::from_value::<eefn::notifications::RemoteNotice>(forged).is_err());
        let file = json!({"title":"x","media":"C:/Users/owner/secret.png"});
        assert!(serde_json::from_value::<eefn::notifications::RemoteNotice>(file).is_err());
    }

    #[test]
    fn continuous_parts_must_repeat_safely_within_bounds() {
        assert!(with_continuous().validate().is_ok());
        let watch = |change: fn(&mut PartSpec)| {
            let mut spec = with_continuous();
            change(&mut spec.parts[1]);
            spec.validate()
        };
        assert!(watch(|p| p.repeat_safe = false).is_err());
        assert!(watch(|p| p.max_attempts = 2).is_err());
        assert!(watch(|p| p.continuous.as_mut().unwrap().session_ms = 5_000).is_err());
        assert!(watch(|p| p.continuous.as_mut().unwrap().session_ms = MAX_SESSION_MS + 1).is_err());
        assert!(
            watch(|p| p.continuous.as_mut().unwrap().interval_ms = MAX_INTERVAL_MS + 1).is_err()
        );
        // A part without `continuous` or yield settings keeps the digest it had before.
        let plain = serde_json::to_value(fan_out_fan_in()).unwrap();
        assert!(plain["parts"][0].get("continuous").is_none());
        assert!(plain["parts"][0].get("yield_to_user").is_none());
        assert!(plain["parts"][0].get("alternates").is_none());
    }

    #[test]
    fn alternates_are_distinct_valid_nodes_of_a_yielding_part() {
        let alternates = |change: fn(&mut PartSpec)| {
            let mut spec = fan_out_fan_in();
            change(&mut spec.parts[1]);
            spec.validate()
        };
        assert!(alternates(|p| p.alternates = vec![B.into()]).is_ok());
        assert!(
            alternates(|p| p.alternates = vec![A.into()]).is_err(),
            "its own node"
        );
        assert!(alternates(|p| p.alternates = vec![B.into(), B.into()]).is_err());
        assert!(alternates(|p| p.alternates = vec!["local".into()]).is_err());
        assert!(
            alternates(|p| {
                p.alternates = vec![B.into()];
                p.yield_to_user = false;
            })
            .is_err()
        );
    }

    pub(crate) fn fan_out_fan_in() -> GraphSpec {
        GraphSpec {
            parts: vec![
                part("split", A, &[]),
                part("left", A, &["split"]),
                part("right", B, &["split"]),
                part("merge", B, &["left", "right"]),
            ],
        }
    }

    fn states(spec: &GraphSpec, status: &[(&str, PartStatus)]) -> BTreeMap<String, PartState> {
        spec.parts
            .iter()
            .map(|p| {
                let status = status
                    .iter()
                    .find(|(id, _)| *id == p.part_id)
                    .map_or(PartStatus::Waiting, |(_, s)| *s);
                (
                    p.part_id.clone(),
                    PartState {
                        node_id: p.node_id.clone(),
                        grant_task_id: "0".repeat(32),
                        status,
                        attempts: 0,
                        windows: 0,
                        session_started_ms: None,
                        paused_ms: None,
                        pause_reason: None,
                        moves: 0,
                        refusal: None,
                    },
                )
            })
            .collect()
    }

    #[test]
    fn a_fan_out_fan_in_graph_orders_its_parts() {
        assert_eq!(
            fan_out_fan_in().validate().unwrap(),
            ["split", "left", "right", "merge"]
        );
    }

    #[test]
    fn each_attempt_gets_a_valid_schema_1_grant() {
        let spec = fan_out_fan_in();
        let mut id = GrantIdentity::shape_check();
        id.attempt = 2;
        id.issued_at_ms = 1_000;
        let grant = part_grant(&spec.parts[2], &id).unwrap();
        assert_eq!(grant.executor_node, B);
        assert_eq!(grant.attempt, 2);
        assert_eq!(grant.expires_at_ms, 11_000);
        assert_eq!(
            (grant.capability.as_str(), grant.action.as_str()),
            ("system.info", "run")
        );
        let mut unsupported = spec.clone();
        unsupported.parts[0].action = "delete".into();
        assert!(unsupported.validate().is_err());
        let mut long = spec.clone();
        long.parts[0].max_execution_ms = eefn::grants::MAX_DURATION_MS + 1;
        assert!(long.validate().is_err());
        let mut no_model = spec.clone();
        no_model.parts[0].capability = "llm.infer".into();
        assert!(no_model.validate().is_err());
        assert_eq!(spec_sha256(&spec).unwrap().len(), 64);
        assert_ne!(spec_sha256(&spec).unwrap(), spec_sha256(&long).unwrap());
    }

    #[test]
    fn invalid_graphs_are_refused() {
        let mut cycle = fan_out_fan_in();
        cycle.parts[0].depends_on = vec!["merge".into()];
        assert!(cycle.validate().unwrap_err().to_string().contains("cycle"));
        let mut unknown = fan_out_fan_in();
        unknown.parts[1].depends_on = vec!["nowhere".into()];
        assert!(unknown.validate().is_err());
        let mut twice = fan_out_fan_in();
        twice.parts[1].part_id = "split".into();
        assert!(twice.validate().is_err());
        let mut own = fan_out_fan_in();
        own.parts[1].depends_on = vec!["left".into()];
        assert!(own.validate().is_err());
        let mut local = fan_out_fan_in();
        local.parts[0].node_id = "local".into();
        assert!(local.validate().is_err());
        let mut unsafe_retry = fan_out_fan_in();
        unsafe_retry.parts[0].max_attempts = 2;
        assert!(unsafe_retry.validate().is_err());
        unsafe_retry.parts[0].repeat_safe = true;
        assert!(unsafe_retry.validate().is_ok());
        unsafe_retry.parts[0].max_attempts = MAX_ATTEMPTS + 1;
        assert!(unsafe_retry.validate().is_err());
        assert!(GraphSpec { parts: vec![] }.validate().is_err());
        let many = GraphSpec {
            parts: (0..=MAX_PARTS)
                .map(|i| part(&format!("p{i}"), A, &[]))
                .collect(),
        };
        assert!(many.validate().is_err());
    }

    #[test]
    fn a_group_adds_alternates_up_to_the_limit_and_never_the_part_itself() {
        let mut spec = GraphSpec {
            parts: vec![part("one", A, &[])],
        };
        spec.parts[0].alternates = vec![B.into()];
        let members: Vec<String> = [A, B, "pc-3", "pc-4", "pc-5", "pc-6"]
            .iter()
            .map(|m| m.to_string())
            .collect();
        add_alternates(&mut spec, &members);
        assert_eq!(spec.parts[0].alternates, [B, "pc-3", "pc-4", "pc-5"]);
    }

    #[test]
    fn parts_become_ready_when_their_dependencies_succeed() {
        let spec = fan_out_fan_in();
        assert_eq!(ready_parts(&spec, &states(&spec, &[])), ["split"]);
        let fanned = states(&spec, &[("split", PartStatus::Succeeded)]);
        assert_eq!(ready_parts(&spec, &fanned), ["left", "right"]);
        let half = states(
            &spec,
            &[
                ("split", PartStatus::Succeeded),
                ("left", PartStatus::Succeeded),
                ("right", PartStatus::Running),
            ],
        );
        assert!(ready_parts(&spec, &half).is_empty());
        let both = states(
            &spec,
            &[
                ("split", PartStatus::Succeeded),
                ("left", PartStatus::Succeeded),
                ("right", PartStatus::Succeeded),
            ],
        );
        assert_eq!(ready_parts(&spec, &both), ["merge"]);
        // A failed part blocks the graph: an independent waiting part does not start.
        let mut wide = spec.clone();
        wide.parts.push(part("other", B, &[]));
        let failed = states(&wide, &[("split", PartStatus::Failed)]);
        assert!(blocked(&failed));
        assert!(ready_parts(&wide, &failed).is_empty());
    }

    #[test]
    fn only_repeat_safe_parts_are_retried() {
        let mut spec = part("p", A, &[]);
        assert_eq!(
            after_attempt(&spec, 1, AttemptOutcome::Failed),
            PartStatus::Failed
        );
        spec.repeat_safe = true;
        spec.max_attempts = 2;
        assert_eq!(
            after_attempt(&spec, 1, AttemptOutcome::Failed),
            PartStatus::Waiting
        );
        assert_eq!(
            after_attempt(&spec, 2, AttemptOutcome::Failed),
            PartStatus::Failed
        );
        assert_eq!(
            after_attempt(&spec, 1, AttemptOutcome::Interrupted),
            PartStatus::Interrupted
        );
        assert_eq!(
            after_attempt(&spec, 1, AttemptOutcome::Succeeded),
            PartStatus::Succeeded
        );
    }

    #[test]
    fn the_graph_finishes_when_no_part_can_still_run() {
        let spec = fan_out_fan_in();
        assert_eq!(graph_status(&states(&spec, &[])), GraphStatus::Running);
        let all = states(
            &spec,
            &[
                ("split", PartStatus::Succeeded),
                ("left", PartStatus::Succeeded),
                ("right", PartStatus::Succeeded),
                ("merge", PartStatus::Succeeded),
            ],
        );
        assert_eq!(graph_status(&all), GraphStatus::Succeeded);
        // A running sibling still has to finish before the graph does.
        let running = states(
            &spec,
            &[
                ("split", PartStatus::Succeeded),
                ("left", PartStatus::Failed),
                ("right", PartStatus::Running),
            ],
        );
        assert_eq!(graph_status(&running), GraphStatus::Running);
        let failed = states(
            &spec,
            &[
                ("split", PartStatus::Succeeded),
                ("left", PartStatus::Failed),
                ("right", PartStatus::Succeeded),
            ],
        );
        assert_eq!(graph_status(&failed), GraphStatus::Failed);
        let interrupted = states(&spec, &[("split", PartStatus::Interrupted)]);
        assert_eq!(graph_status(&interrupted), GraphStatus::Interrupted);
    }
}
