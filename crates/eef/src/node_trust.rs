//! Owner marking of nodes as owner-controlled or borrowed.
//!
//! The scheduler and model routing never pick a borrowed node on their own. A
//! request that names the node exactly (constraint `node_id`, or `node_name`
//! for capability providers) may still use it. Trust is coordinator-local: it
//! is never sent to nodes and adds nothing to node-facing grants.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

/// The coordinator's own adapters use this provider ID. It is always the owner's.
pub const LOCAL_PROVIDER: &str = "local";
/// Bounds for the trust table and its change history in the job journal.
pub const MAX_RECORDS: usize = 1024;
pub const MAX_CHANGES: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    OwnerControlled,
    Borrowed,
}
impl Trust {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OwnerControlled => "owner_controlled",
            Self::Borrowed => "borrowed",
        }
    }
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "owner_controlled" => Ok(Self::OwnerControlled),
            "borrowed" => Ok(Self::Borrowed),
            _ => bail!("unknown node trust value"),
        }
    }
}

/// Where a node's effective trust comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The coordinator's own adapters.
    Coordinator,
    /// A row in the trust table (owner command, upgrade or same-PC enrollment).
    Recorded,
    /// No row, and the node has its own credential: paired after node trust
    /// existed, so it starts borrowed.
    CredentialDefault,
    /// No row and no credential: a node on the pre-0.5 shared network key. It
    /// keeps the 0.4 behaviour until the owner marks it.
    SharedKeyDefault,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    UpgradeMigration,
    OwnerCommand,
    SamePcEnrollment,
}
impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UpgradeMigration => "upgrade_migration",
            Self::OwnerCommand => "owner_command",
            Self::SamePcEnrollment => "same_pc_enrollment",
        }
    }
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "upgrade_migration" => Ok(Self::UpgradeMigration),
            "owner_command" => Ok(Self::OwnerCommand),
            "same_pc_enrollment" => Ok(Self::SamePcEnrollment),
            _ => bail!("unknown node trust change reason"),
        }
    }
}

/// One journaled change. `previous` is the recorded value before the change;
/// None means the node had no row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub sequence: u64,
    pub node_id: String,
    pub previous: Option<Trust>,
    pub trust: Trust,
    pub reason: Reason,
    pub changed_ms: u64,
}

#[derive(Default)]
struct State {
    enforced: bool,
    records: BTreeMap<String, Trust>,
    credentialed: BTreeSet<String>,
    /// Nodes whose last heartbeat said the person at that PC is busy.
    busy: BTreeMap<String, Vec<eefn::local_activity::Reason>>,
    /// The monitors each connected node last reported.
    displays: BTreeMap<String, Vec<eefn::displays::Display>>,
    /// Whether each connected node last said that its bypass switch is on.
    bypass: BTreeMap<String, bool>,
    /// The CUDA version each eef node's NVIDIA driver supports.
    cuda: BTreeMap<String, String>,
    /// Each rated eef node's placement rank by tier (crate::node_ratings).
    tiers: BTreeMap<String, u8>,
    /// Recent pings to each connected node (crate::link_quality).
    links: BTreeMap<String, crate::link_quality::Window>,
    /// A short rolling history of each node's use, for charts that open
    /// with data. crate::last_seen keeps it over a restart.
    history: BTreeMap<String, std::collections::VecDeque<UsageSample>>,
}

/// One point of a node's recent use: `[ms, cpu, ram, gpu, gpu_temp]`:
/// percentages, the GPU temperature in °C, or null.
pub type UsageSample = (u64, Option<f64>, Option<f64>, Option<f64>, Option<f64>);
/// At most one point per this many ms, and this many points (10 minutes).
pub const HISTORY_STEP_MS: u64 = 5_000;
pub const HISTORY_POINTS: usize = 120;

/// Shared, cheap-to-clone view used by placement. The default view does not
/// enforce anything, so registries built without a runtime behave as before.
#[derive(Clone, Default)]
pub struct NodeTrust {
    state: Arc<RwLock<State>>,
}
impl NodeTrust {
    /// An enforcing view: unknown nodes follow the defaults described on Source.
    pub fn enforced(
        records: BTreeMap<String, Trust>,
        credentialed: impl IntoIterator<Item = String>,
    ) -> Self {
        Self {
            state: Arc::new(RwLock::new(State {
                enforced: true,
                records,
                credentialed: credentialed.into_iter().collect(),
                busy: BTreeMap::new(),
                displays: BTreeMap::new(),
                bypass: BTreeMap::new(),
                cuda: BTreeMap::new(),
                tiers: BTreeMap::new(),
                links: BTreeMap::new(),
                history: BTreeMap::new(),
            })),
        }
    }
    pub fn is_enforced(&self) -> bool {
        self.state.read().expect("node trust lock").enforced
    }
    pub fn effective(&self, node_id: &str) -> (Trust, Source) {
        let state = self.state.read().expect("node trust lock");
        effective(&state, node_id)
    }
    pub fn trust(&self, node_id: &str) -> Trust {
        self.effective(node_id).0
    }
    /// The scheduler may pick this node for work that does not name a node:
    /// it is owner-controlled and the person at that PC is not busy.
    pub fn schedulable(&self, node_id: &str) -> bool {
        let state = self.state.read().expect("node trust lock");
        !state.enforced
            || (effective(&state, node_id).0 == Trust::OwnerControlled
                && !state.busy.contains_key(node_id))
    }
    /// Record a heartbeat's local activity. Returns true when it changed.
    pub fn set_activity(
        &self,
        node_id: &str,
        activity: &eefn::local_activity::LocalActivity,
    ) -> bool {
        let mut state = self.state.write().expect("node trust lock");
        let previous = if activity.busy {
            state.busy.insert(node_id.into(), activity.reasons.clone())
        } else {
            state.busy.remove(node_id)
        };
        previous.as_ref() != activity.busy.then_some(&activity.reasons)
    }
    /// A disconnected node has no current activity, displays or link record.
    pub fn clear_activity(&self, node_id: &str) -> bool {
        let mut state = self.state.write().expect("node trust lock");
        state.displays.remove(node_id);
        state.bypass.remove(node_id);
        state.cuda.remove(node_id);
        state.links.remove(node_id);
        state.busy.remove(node_id).is_some()
    }
    /// Record the monitors in a heartbeat. A heartbeat without them (0.4
    /// nodes) leaves the node with none.
    pub fn set_displays(&self, node_id: &str, displays: Option<Vec<eefn::displays::Display>>) {
        let mut state = self.state.write().expect("node trust lock");
        match displays {
            Some(displays) => state.displays.insert(node_id.into(), displays),
            None => state.displays.remove(node_id),
        };
    }
    /// Record a heartbeat's bypass switch. A heartbeat without it (older eef
    /// nodes) leaves it unknown.
    pub fn set_bypass(&self, node_id: &str, on: Option<bool>) {
        let mut state = self.state.write().expect("node trust lock");
        match on {
            Some(on) => state.bypass.insert(node_id.into(), on),
            None => state.bypass.remove(node_id),
        };
    }
    /// Whether a connected node says its bypass is on; None when unknown.
    pub fn bypass(&self, node_id: &str) -> Option<bool> {
        let state = self.state.read().expect("node trust lock");
        state.bypass.get(node_id).copied()
    }
    /// Record the CUDA version from the latest heartbeat (none without an
    /// NVIDIA driver or from older eef nodes).
    /// Replace the tier ranks placement uses (crate::node_ratings::rank).
    pub fn set_tier_ranks(&self, ranks: BTreeMap<String, u8>) {
        self.state.write().expect("node trust lock").tiers = ranks;
    }
    /// A node's tier rank: 0 high, 1 mid or not rated, 2 low.
    pub fn tier_rank(&self, node_id: &str) -> u8 {
        let state = self.state.read().expect("node trust lock");
        state.tiers.get(node_id).copied().unwrap_or(1)
    }
    pub fn set_cuda(&self, node_id: &str, cuda: Option<String>) {
        let mut state = self.state.write().expect("node trust lock");
        match cuda {
            Some(cuda) => state.cuda.insert(node_id.into(), cuda),
            None => state.cuda.remove(node_id),
        };
    }
    /// Whether a node's CUDA meets a part's requirement; no requirement
    /// always does.
    pub fn cuda_meets(&self, node_id: &str, needed: Option<&str>) -> bool {
        needed.is_none_or(|needed| {
            self.state
                .read()
                .expect("node trust lock")
                .cuda
                .get(node_id)
                .is_some_and(|have| eefn::gpu_sensors::cuda_at_least(have, needed))
        })
    }
    pub fn displays(&self, node_id: &str) -> Option<Vec<eefn::displays::Display>> {
        self.state
            .read()
            .expect("node trust lock")
            .displays
            .get(node_id)
            .cloned()
    }
    /// Add a point to a node's rolling history, at most one per step.
    pub fn record_usage(&self, node_id: &str, sample: UsageSample) {
        let mut state = self.state.write().expect("node trust lock");
        if !state.history.contains_key(node_id) && state.history.len() >= MAX_RECORDS {
            return;
        }
        let points = state.history.entry(node_id.into()).or_default();
        if points
            .back()
            .is_some_and(|last| sample.0 < last.0 + HISTORY_STEP_MS)
        {
            return;
        }
        points.push_back(sample);
        while points.len() > HISTORY_POINTS {
            points.pop_front();
        }
    }
    /// The history from before eef restarted, for a node without one.
    pub fn restore_history(&self, node_id: &str, points: Vec<UsageSample>) {
        let mut state = self.state.write().expect("node trust lock");
        if state.history.len() < MAX_RECORDS {
            let from = points.len().saturating_sub(HISTORY_POINTS);
            let points = points.into_iter().skip(from).collect();
            state.history.entry(node_id.into()).or_insert(points);
        }
    }
    pub fn history(&self, node_id: &str) -> Vec<UsageSample> {
        self.state
            .read()
            .expect("node trust lock")
            .history
            .get(node_id)
            .map(|points| points.iter().copied().collect())
            .unwrap_or_default()
    }
    /// Record one ping to a connected node; `None` is a lost ping.
    pub fn record_ping(&self, node_id: &str, rtt_ms: Option<f64>) {
        self.state
            .write()
            .expect("node trust lock")
            .links
            .entry(node_id.into())
            .or_default()
            .push(rtt_ms);
    }
    /// Forget pings to nodes that are no longer connected.
    pub fn retain_links(&self, connected: &BTreeSet<String>) {
        self.state
            .write()
            .expect("node trust lock")
            .links
            .retain(|node, _| connected.contains(node));
    }
    pub fn link(&self, node_id: &str) -> Option<crate::link_quality::Summary> {
        self.state
            .read()
            .expect("node trust lock")
            .links
            .get(node_id)
            .and_then(crate::link_quality::Window::summary)
    }
    pub fn link_history(&self, node_id: &str) -> Vec<(u64, Option<f64>)> {
        let state = self.state.read().expect("node trust lock");
        state
            .links
            .get(node_id)
            .map(crate::link_quality::Window::history)
            .unwrap_or_default()
    }
    pub fn busy_reasons(&self, node_id: &str) -> Vec<eefn::local_activity::Reason> {
        self.state
            .read()
            .expect("node trust lock")
            .busy
            .get(node_id)
            .cloned()
            .unwrap_or_default()
    }
    /// The node may serve a request with these constraints: it is schedulable,
    /// or the request names it exactly.
    pub fn permits(&self, node_id: &str, node_name: Option<&str>, constraints: &Value) -> bool {
        self.schedulable(node_id) || names(node_id, node_name, constraints)
    }
    pub(crate) fn record(&self, node_id: &str, trust: Trust) {
        self.state
            .write()
            .expect("node trust lock")
            .records
            .insert(node_id.into(), trust);
    }
    pub(crate) fn records(&self) -> BTreeMap<String, Trust> {
        self.state.read().expect("node trust lock").records.clone()
    }
    /// These nodes sign in with their own credential from now on.
    pub(crate) fn add_credentialed(&self, nodes: impl IntoIterator<Item = String>) {
        self.state
            .write()
            .expect("node trust lock")
            .credentialed
            .extend(nodes);
    }
    pub(crate) fn credentialed(&self) -> BTreeSet<String> {
        self.state
            .read()
            .expect("node trust lock")
            .credentialed
            .clone()
    }
}

fn effective(state: &State, node_id: &str) -> (Trust, Source) {
    if node_id == LOCAL_PROVIDER {
        return (Trust::OwnerControlled, Source::Coordinator);
    }
    if let Some(trust) = state.records.get(node_id) {
        return (*trust, Source::Recorded);
    }
    if state.credentialed.contains(node_id) {
        (Trust::Borrowed, Source::CredentialDefault)
    } else {
        (Trust::OwnerControlled, Source::SharedKeyDefault)
    }
}

/// True when the constraints name this exact node.
pub fn names(node_id: &str, node_name: Option<&str>, constraints: &Value) -> bool {
    constraints["node_id"].as_str() == Some(node_id)
        || node_name
            .is_some_and(|name| !name.is_empty() && constraints["node_name"].as_str() == Some(name))
}

#[derive(Clone, Debug, Serialize, Deserialize, clap::Subcommand)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum NodesCommand {
    /// Show each known node's trust and the recent change history.
    Show {},
    /// Mark one node as owner-controlled or borrowed (local owner only).
    Trust {
        #[arg(long)]
        node: String,
        /// The scheduler may pick this node for any work.
        #[arg(
            long,
            conflicts_with = "borrowed",
            required_unless_present = "borrowed"
        )]
        #[serde(default)]
        owned: bool,
        /// The scheduler uses this node only when a request names it.
        #[arg(long, conflicts_with = "owned", required_unless_present = "owned")]
        #[serde(default)]
        borrowed: bool,
    },
    /// Give an eef node a display name on this coordinator, shown at once
    /// everywhere the coordinator lists it; the eef node keeps its own name
    /// (POST /api/commands/node-names).
    #[serde(skip)]
    Rename { node: String, name: String },
    /// Show the eef node's own name again.
    #[serde(skip)]
    ClearName { node: String },
    /// Show each PC's hardware rating and tier, or set, clear or re-weigh
    /// them (docs/RESOURCE-GROUPS.md).
    #[serde(skip)]
    Rating {
        #[command(subcommand)]
        command: Option<crate::node_ratings::RatingCommand>,
    },
}
impl NodesCommand {
    pub fn validate(&self) -> Result<()> {
        if let Self::Trust {
            node,
            owned,
            borrowed,
        } = self
        {
            eefn::network::validate_remote_node_id(node)?;
            if owned == borrowed {
                bail!("choose exactly one of --owned or --borrowed")
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodesRequest {
    pub schema_version: u32,
    pub expected_runtime_id: String,
    pub command: NodesCommand,
}

/// The owner command report. Placement-only: nothing here grants execution.
pub fn report(
    runtime_id: &str,
    trust: &NodeTrust,
    connected: &BTreeSet<String>,
    changes: &[Change],
    changed: bool,
) -> Value {
    let mut known = trust.records().into_keys().collect::<BTreeSet<_>>();
    known.extend(trust.credentialed());
    known.extend(connected.iter().cloned());
    known.remove(LOCAL_PROVIDER);
    let nodes = known
        .iter()
        .take(MAX_RECORDS)
        .map(|node| {
            let (value, source) = trust.effective(node);
            let busy = trust.busy_reasons(node);
            serde_json::json!({"node_id":node,"trust":value,"source":source,
                "connected":connected.contains(node),"busy":!busy.is_empty(),"busy_reasons":busy,
                "schedulable":trust.schedulable(node),"displays":trust.displays(node),
                "link":trust.link(node),"history":trust.history(node),
                "link_history":trust.link_history(node)})
        })
        .collect::<Vec<_>>();
    serde_json::json!({"schema_version":1,"report_type":"coordinator_node_trust","success":true,
        "runtime_id":runtime_id,"enforced":trust.is_enforced(),"changed":changed,
        "nodes":nodes,"nodes_truncated":known.len()>MAX_RECORDS,"recent_changes":changes,
        "execution_authorized":false,
        "note":"Borrowed nodes, and nodes whose user is busy, are skipped by the scheduler and model routing unless a request names the node. Trust is coordinator-local and is not sent to nodes."})
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_keep_shared_key_nodes_and_borrow_new_credentials() {
        let trust = NodeTrust::enforced(
            BTreeMap::from([
                ("owned".into(), Trust::OwnerControlled),
                ("lent".into(), Trust::Borrowed),
            ]),
            ["owned".to_string(), "paired-later".to_string()],
        );
        assert_eq!(
            trust.effective("owned"),
            (Trust::OwnerControlled, Source::Recorded)
        );
        assert_eq!(trust.effective("lent"), (Trust::Borrowed, Source::Recorded));
        assert_eq!(
            trust.effective("paired-later"),
            (Trust::Borrowed, Source::CredentialDefault)
        );
        assert_eq!(
            trust.effective("shared-key"),
            (Trust::OwnerControlled, Source::SharedKeyDefault)
        );
        assert_eq!(
            trust.effective(LOCAL_PROVIDER),
            (Trust::OwnerControlled, Source::Coordinator)
        );
        assert!(trust.schedulable("owned") && trust.schedulable("shared-key"));
        assert!(!trust.schedulable("lent") && !trust.schedulable("paired-later"));
    }

    #[test]
    fn only_an_exact_name_lets_a_borrowed_node_serve() {
        let trust = NodeTrust::enforced(BTreeMap::new(), ["lent".to_string()]);
        assert!(!trust.permits("lent", Some("laptop"), &json!({})));
        assert!(!trust.permits("lent", Some("laptop"), &Value::Null));
        assert!(!trust.permits("lent", Some("laptop"), &json!({"node_id":"other"})));
        assert!(!trust.permits("lent", Some(""), &json!({"node_name":""})));
        assert!(trust.permits("lent", Some("laptop"), &json!({"node_id":"lent"})));
        assert!(trust.permits("lent", Some("laptop"), &json!({"node_name":"laptop"})));
        assert!(trust.permits("lent", None, &json!({"node_id":"lent"})));
    }

    #[test]
    fn a_busy_node_gets_no_unnamed_work_until_it_is_idle_again() {
        use eefn::local_activity::{LocalActivity, Reason};
        let trust = NodeTrust::enforced(BTreeMap::new(), Vec::<String>::new());
        let gaming = LocalActivity::from_reasons([Reason::FullscreenApp].into());
        assert!(trust.set_activity("pc", &gaming));
        assert!(
            !trust.set_activity("pc", &gaming),
            "an unchanged report is not a change"
        );
        assert!(!trust.schedulable("pc"));
        assert!(!trust.permits("pc", None, &json!({})));
        assert!(trust.permits("pc", None, &json!({"node_id":"pc"})));
        assert_eq!(trust.busy_reasons("pc"), [Reason::FullscreenApp]);
        let both = LocalActivity::from_reasons([Reason::FullscreenApp, Reason::GpuInUse].into());
        assert!(trust.set_activity("pc", &both));
        assert!(trust.set_activity("pc", &LocalActivity::idle()));
        assert!(!trust.set_activity("pc", &LocalActivity::idle()));
        assert!(trust.schedulable("pc"));
        trust.set_activity("pc", &gaming);
        assert!(trust.clear_activity("pc"));
        assert!(trust.schedulable("pc"));
        // Registries built without a runtime ignore activity, as they ignore trust.
        let open = NodeTrust::default();
        open.set_activity("pc", &gaming);
        assert!(open.schedulable("pc"));
    }

    #[test]
    fn usage_history_is_rolling_and_one_point_per_step() {
        let trust = NodeTrust::default();
        for second in 0..1000u64 {
            trust.record_usage("n", (second * 1000, Some(1.0), None, None, None));
        }
        let points = trust.history("n");
        assert_eq!(points.len(), HISTORY_POINTS);
        assert!(
            points
                .windows(2)
                .all(|w| w[1].0 - w[0].0 == HISTORY_STEP_MS)
        );
        assert_eq!(points.last().unwrap().0, 995_000);
        assert!(trust.history("other").is_empty());
    }

    #[test]
    fn cuda_requirements_follow_the_latest_heartbeat() {
        let trust = NodeTrust::enforced(BTreeMap::new(), ["pc".to_owned()]);
        assert!(trust.cuda_meets("pc", None));
        assert!(!trust.cuda_meets("pc", Some("12")));
        trust.set_cuda("pc", Some("12.4".into()));
        assert!(trust.cuda_meets("pc", Some("12")));
        assert!(!trust.cuda_meets("pc", Some("12.6")));
        trust.clear_activity("pc");
        assert!(!trust.cuda_meets("pc", Some("12")));
    }
    #[test]
    fn displays_follow_the_latest_heartbeat_and_clear_on_disconnect() {
        let trust = NodeTrust::enforced(BTreeMap::new(), ["pc".to_owned()]);
        assert_eq!(trust.displays("pc"), None);
        let screen = eefn::displays::from_value(&json!([{
            "bounds":{"x":0,"y":0,"width":1920,"height":1080},
            "work_area":{"x":0,"y":0,"width":1920,"height":1040},
            "scale_percent":100,"refresh_hz":null,"primary":true}]))
        .unwrap();
        trust.set_displays("pc", Some(screen.clone()));
        assert_eq!(trust.displays("pc"), Some(screen.clone()));
        let shown = report("r", &trust, &["pc".to_owned()].into(), &[], false);
        assert_eq!(shown["nodes"][0]["displays"][0]["bounds"]["width"], 1920);
        trust.set_displays("pc", None);
        assert_eq!(trust.displays("pc"), None);
        trust.set_displays("pc", Some(screen));
        trust.clear_activity("pc");
        assert_eq!(trust.displays("pc"), None);
        let shown = report("r", &trust, &BTreeSet::new(), &[], false);
        assert_eq!(shown["nodes"][0]["displays"], Value::Null);
    }

    #[test]
    fn bypass_follows_the_latest_heartbeat_and_is_unknown_when_away() {
        let trust = NodeTrust::default();
        assert_eq!(trust.bypass("pc"), None);
        trust.set_bypass("pc", Some(true));
        assert_eq!(trust.bypass("pc"), Some(true));
        trust.set_bypass("pc", Some(false));
        assert_eq!(trust.bypass("pc"), Some(false));
        trust.set_bypass("pc", None);
        assert_eq!(trust.bypass("pc"), None);
        trust.set_bypass("pc", Some(true));
        trust.clear_activity("pc");
        assert_eq!(trust.bypass("pc"), None);
    }

    #[test]
    fn the_default_view_enforces_nothing() {
        let trust = NodeTrust::default();
        assert!(!trust.is_enforced());
        assert!(trust.schedulable("anything"));
    }

    #[test]
    fn commands_need_one_choice_and_an_exact_remote_id() {
        let set = |node: &str, owned, borrowed| NodesCommand::Trust {
            node: node.into(),
            owned,
            borrowed,
        };
        assert!(set("node-a", true, false).validate().is_ok());
        assert!(set("node-a", false, true).validate().is_ok());
        assert!(set("node-a", true, true).validate().is_err());
        assert!(set("node-a", false, false).validate().is_err());
        assert!(set(LOCAL_PROVIDER, true, false).validate().is_err());
        assert!(set("*", true, false).validate().is_err());
        assert!(
            serde_json::from_value::<NodesCommand>(
                json!({"operation":"trust","node":"a","owned":true,"execute":true})
            )
            .is_err()
        );
    }
}
