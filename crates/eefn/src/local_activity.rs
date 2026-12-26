//! Whether the person at this PC is busy. eef provides the mechanism; who
//! decides is up to the owner:
//!
//! - The built-in detector (the fallback policy): the person's own CPU, RAM,
//!   GPU or VRAM use stays over a limit for a while, or an app the owner listed
//!   runs, or (opt-in) a full-screen app is in front. eef's own processes and
//!   `ignored_apps` never count. Short spikes don't count: a signal must stay
//!   over its limit for `sustain_seconds`, and below `release_margin_percent`
//!   under it for `release_seconds`, before it changes.
//! - An override: the person at this PC, the owner through the coordinator, or
//!   any client holding an execution grant for `node.busy` (such as eve) marks
//!   the PC busy or idle, replacing the detector until it is cleared or expires.
//!   The person at the PC can always see and clear it.
//!
//! Observed on this PC only; heartbeats carry the busy flag, reason names and
//! usage figures, never app names. The coordinator gives a busy node no new
//! work unless the work names it.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;

pub const MAX_APPS: usize = 64;
/// The longest an override may be set for, when it has an expiry.
pub const MAX_OVERRIDE_SECONDS: u64 = 7 * 24 * 3600;
const MAX_REASON_CHARS: usize = 200;

/// Owner settings, under `local_activity` in the eef node's config file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    /// False turns the detector off (overrides still apply).
    pub enabled: bool,
    /// Busy when programs outside eef use at least this much CPU (all cores).
    /// 0: this signal never counts, though it is still measured and shown; so
    /// for every limit below.
    pub cpu_busy_percent: u32,
    /// Busy when the PC's memory in use, less eef's own, reaches this share.
    pub ram_busy_percent: u32,
    /// Busy when programs outside eef use this much of one GPU engine.
    pub gpu_busy_percent: u32,
    /// Busy when programs outside eef hold this much dedicated GPU memory on
    /// one adapter, in MiB.
    pub vram_busy_mb: u32,
    /// A signal must stay over its limit this long to make the PC busy.
    pub sustain_seconds: u32,
    /// And below its release level this long to make it idle again.
    pub release_seconds: u32,
    /// The release level, in percent below each limit.
    pub release_margin_percent: u32,
    /// A full-screen app, game or presentation is in front. Off by default:
    /// a full-screen window alone does not mean the person needs the PC.
    pub fullscreen: bool,
    /// Busy while any of these programs runs (file names such as game.exe).
    pub apps: Vec<String>,
    /// Use by these programs never counts (eef's own model servers).
    #[serde(alias = "gpu_ignored_apps")]
    pub ignored_apps: Vec<String>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: true,
            cpu_busy_percent: 80,
            ram_busy_percent: 90,
            gpu_busy_percent: 60,
            vram_busy_mb: 4096,
            sustain_seconds: 10,
            release_seconds: 30,
            release_margin_percent: 10,
            fullscreen: false,
            apps: Vec::new(),
            ignored_apps: ["ollama.exe", "ollama app.exe", "llama-server.exe"]
                .map(String::from)
                .to_vec(),
        }
    }
}
impl Policy {
    pub fn parse(value: Option<&Value>) -> Result<Self> {
        let policy: Self = match value {
            None | Some(Value::Null) => Self::default(),
            Some(value) => serde_json::from_value(value.clone())
                .map_err(|_| anyhow::anyhow!("invalid local_activity settings"))?,
        };
        policy.validate()?;
        Ok(policy)
    }
    pub fn validate(&self) -> Result<()> {
        if self.cpu_busy_percent > 100
            || self.ram_busy_percent > 100
            || self.gpu_busy_percent > 100
            || self.vram_busy_mb > 1024 * 1024
            || self.sustain_seconds > 3600
            || self.release_seconds > 3600
            || self.release_margin_percent > 90
            || self.apps.len() > MAX_APPS
            || self.ignored_apps.len() > MAX_APPS
        {
            bail!("local_activity settings exceed supported bounds")
        }
        for app in self.apps.iter().chain(&self.ignored_apps) {
            if app.is_empty()
                || app.len() > 260
                || app.trim() != app
                || app.contains(['/', '\\'])
                || app.chars().any(char::is_control)
            {
                bail!("local_activity apps must be program file names, such as game.exe")
            }
        }
        Ok(())
    }
    pub fn limits(&self) -> Limits {
        Limits {
            enabled: self.enabled,
            cpu_percent: self.cpu_busy_percent,
            ram_percent: self.ram_busy_percent,
            gpu_percent: self.gpu_busy_percent,
            vram_mb: self.vram_busy_mb,
            sustain_seconds: self.sustain_seconds,
            release_seconds: self.release_seconds,
            fullscreen: self.fullscreen,
        }
    }
}

/// Reason names, in the order a heartbeat lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    CpuInUse,
    FullscreenApp,
    GpuInUse,
    /// Set by an override, not by the detector.
    OverrideBusy,
    OwnerListedApp,
    RamInUse,
    VramInUse,
}

/// Heartbeat field `local_activity`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalActivity {
    pub schema_version: u32,
    pub busy: bool,
    pub reasons: Vec<Reason>,
}
impl LocalActivity {
    pub fn idle() -> Self {
        Self::from_reasons(BTreeSet::new())
    }
    pub fn from_reasons(reasons: BTreeSet<Reason>) -> Self {
        Self {
            schema_version: 1,
            busy: !reasons.is_empty(),
            reasons: reasons.into_iter().collect(),
        }
    }
    pub fn from_value(raw: &Value) -> Option<Self> {
        let activity: Self = Deserialize::deserialize(raw).ok()?;
        let unique = activity.reasons.iter().collect::<BTreeSet<_>>();
        (activity.schema_version == 1
            && activity.busy == !activity.reasons.is_empty()
            && unique.len() == activity.reasons.len()
            && unique.into_iter().eq(activity.reasons.iter()))
        .then_some(activity)
    }
}

/// The limits in effect, as reported with the usage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub enabled: bool,
    pub cpu_percent: u32,
    pub ram_percent: u32,
    pub gpu_percent: u32,
    pub vram_mb: u32,
    pub sustain_seconds: u32,
    pub release_seconds: u32,
    pub fullscreen: bool,
}

/// Heartbeat field `local_usage`: the person's own use against the limits,
/// and any override. Figures that cannot be read are null.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    pub schema_version: u32,
    pub cpu_percent: Option<f64>,
    pub ram_percent: Option<f64>,
    pub gpu_percent: Option<f64>,
    pub vram_mb: Option<f64>,
    pub limits: Limits,
    #[serde(rename = "override")]
    pub override_: Option<Override>,
}
impl Usage {
    pub fn from_value(raw: &Value) -> Option<Self> {
        let usage: Self = Deserialize::deserialize(raw).ok()?;
        let percent =
            |value: Option<f64>| value.is_none_or(|v| v.is_finite() && (0.0..=100.0).contains(&v));
        (usage.schema_version == 1
            && percent(usage.cpu_percent)
            && percent(usage.ram_percent)
            && percent(usage.gpu_percent)
            && usage
                .vram_mb
                .is_none_or(|v| v.is_finite() && (0.0..=16.0 * 1024.0 * 1024.0).contains(&v))
            && usage
                .override_
                .as_ref()
                .is_none_or(|o| o.validate().is_ok()))
        .then_some(usage)
    }
}

/// What one sample saw. Process names are lowercase file names.
#[derive(Debug, Default)]
pub struct Observation {
    pub fullscreen: bool,
    /// CPU used by programs outside eef, 0-100 of all cores.
    pub cpu_percent: Option<f64>,
    /// Memory in use less eef's own, 0-100.
    pub ram_percent: Option<f64>,
    /// Per GPU engine: summed utilization (0-100) of processes outside eef.
    pub gpu_engine_percent: Vec<f64>,
    /// Per GPU adapter: dedicated memory held by processes outside eef, MiB.
    pub vram_mb: Vec<f64>,
    pub running: BTreeSet<String>,
}
impl Observation {
    fn gpu_percent(&self) -> Option<f64> {
        self.gpu_engine_percent.iter().copied().reduce(f64::max)
    }
    fn vram_mb(&self) -> Option<f64> {
        self.vram_mb.iter().copied().reduce(f64::max)
    }
}

/// One threshold signal with its sustain and release timers.
#[derive(Clone, Copy, Debug, Default)]
struct Signal {
    busy: bool,
    since_ms: Option<u64>,
}
impl Signal {
    fn step(&mut self, value: Option<f64>, limit: f64, policy: &Policy, now_ms: u64) -> bool {
        // A signal that is off or cannot be read counts as not busy.
        let Some(value) = value.filter(|_| limit > 0.0) else {
            *self = Self::default();
            return false;
        };
        let release = limit * f64::from(100 - policy.release_margin_percent.min(90)) / 100.0;
        let crossing = if self.busy {
            value < release
        } else {
            value >= limit
        };
        if !crossing {
            self.since_ms = None;
            return self.busy;
        }
        let since = *self.since_ms.get_or_insert(now_ms);
        let wait = if self.busy {
            policy.release_seconds
        } else {
            policy.sustain_seconds
        };
        if now_ms.saturating_sub(since) >= u64::from(wait) * 1000 {
            self.busy = !self.busy;
            self.since_ms = None;
        }
        self.busy
    }
}

/// The built-in detector: the fallback policy when no override is set.
#[derive(Debug, Default)]
pub struct Detector {
    cpu: Signal,
    ram: Signal,
    gpu: Signal,
    vram: Signal,
}
impl Detector {
    pub fn step(&mut self, policy: &Policy, observed: &Observation, now_ms: u64) -> LocalActivity {
        let mut reasons = BTreeSet::new();
        if !policy.enabled {
            *self = Self::default();
            return LocalActivity::idle();
        }
        let signals = [
            (
                &mut self.cpu,
                observed.cpu_percent,
                policy.cpu_busy_percent,
                Reason::CpuInUse,
            ),
            (
                &mut self.ram,
                observed.ram_percent,
                policy.ram_busy_percent,
                Reason::RamInUse,
            ),
            (
                &mut self.gpu,
                observed.gpu_percent(),
                policy.gpu_busy_percent,
                Reason::GpuInUse,
            ),
            (
                &mut self.vram,
                observed.vram_mb(),
                policy.vram_busy_mb,
                Reason::VramInUse,
            ),
        ];
        for (signal, value, limit, reason) in signals {
            if signal.step(value, f64::from(limit), policy, now_ms) {
                reasons.insert(reason);
            }
        }
        if policy.fullscreen && observed.fullscreen {
            reasons.insert(Reason::FullscreenApp);
        }
        if policy
            .apps
            .iter()
            .any(|app| observed.running.contains(&app.to_ascii_lowercase()))
        {
            reasons.insert(Reason::OwnerListedApp);
        }
        LocalActivity::from_reasons(reasons)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Busy,
    Idle,
}

/// A busy or idle state set by a person or a client, in place of the detector.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Override {
    pub mode: Mode,
    /// `local` (the person at this PC), `coordinator` (the owner through the
    /// coordinator) or `granted_client` (a client with a node.busy grant).
    pub set_by: String,
    pub reason: Option<String>,
    pub set_ms: u64,
    pub expires_ms: Option<u64>,
}
impl Override {
    fn validate(&self) -> Result<()> {
        if !matches!(
            self.set_by.as_str(),
            "local" | "coordinator" | "granted_client"
        ) || self.reason.as_ref().is_some_and(|r| {
            r.is_empty() || r.chars().count() > MAX_REASON_CHARS || r.chars().any(char::is_control)
        }) || self.expires_ms.is_some_and(|e| e <= self.set_ms)
        {
            bail!("invalid busy override")
        }
        Ok(())
    }
}

/// Process-wide state shared by the heartbeat, the local API and capability
/// calls. An override lasts until it is cleared, it expires, or the eef node
/// restarts.
struct Shared {
    override_: Option<Override>,
    /// Limits changed while running. They stay here: each connection has its
    /// own sampler, made from the settings eefn started with.
    policy: Option<Policy>,
    last: Option<Usage>,
    /// The last answer and when it was sampled.
    busy: Option<(bool, u64)>,
}
static SHARED: Mutex<Shared> = Mutex::new(Shared {
    override_: None,
    policy: None,
    last: None,
    busy: None,
});
fn shared() -> std::sync::MutexGuard<'static, Shared> {
    SHARED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// The override in effect now; an expired one is dropped.
pub fn current_override(now_ms: u64) -> Option<Override> {
    let mut state = shared();
    if state
        .override_
        .as_ref()
        .is_some_and(|o| o.expires_ms.is_some_and(|e| e <= now_ms))
    {
        tracing::info!("busy override expired");
        state.override_ = None;
    }
    state.override_.clone()
}

/// Whether this PC counts as busy now: an override in effect, else the last
/// sample if it is recent. Without either (not sampled yet), not busy.
pub fn busy_now(now_ms: u64) -> bool {
    if let Some(o) = current_override(now_ms) {
        return o.mode == Mode::Busy;
    }
    shared()
        .busy
        .is_some_and(|(busy, at)| busy && now_ms.saturating_sub(at) <= 60_000)
}

/// The final answer: an override replaces the detector entirely.
pub fn apply(override_: Option<&Override>, detected: LocalActivity) -> LocalActivity {
    match override_.map(|o| o.mode) {
        Some(Mode::Busy) => LocalActivity::from_reasons(BTreeSet::from([Reason::OverrideBusy])),
        Some(Mode::Idle) => LocalActivity::idle(),
        None => detected,
    }
}

/// Who is asking, which decides what may change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The person at this PC (CLI or local API): always allowed.
    Local,
    /// The owner through the coordinator; changes follow this PC's remote
    /// management switch.
    Coordinator { remote_allowed: bool },
    /// A client holding an execution grant for `node.busy`: may set and
    /// clear an override, never change the limits.
    Granted,
}
impl Origin {
    fn name(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Coordinator { .. } => "coordinator",
            Self::Granted => "granted_client",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, clap::Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Show this PC's use against the limits, and any override.
    Show {},
    /// Mark this PC busy or idle in place of the detector, until cleared,
    /// expired or the eef node restarts.
    Set {
        #[arg(value_enum)]
        mode: Mode,
        /// Why, shown to the person at this PC.
        #[arg(long)]
        #[serde(default)]
        reason: Option<String>,
        /// Clear it after this many seconds (at most 7 days).
        #[arg(long)]
        #[serde(default)]
        expires_in_s: Option<u64>,
    },
    /// Remove the override; the detector decides again.
    Clear {},
    /// Change the detector's limits, saved in this eef node's config.
    Limits {
        #[arg(long)]
        #[serde(default)]
        enabled: Option<bool>,
        /// CPU used by other programs, percent; 0 turns it off.
        #[arg(long)]
        #[serde(default)]
        cpu: Option<u32>,
        /// Memory in use, percent; 0 turns it off.
        #[arg(long)]
        #[serde(default)]
        ram: Option<u32>,
        /// One GPU engine used by other programs, percent; 0 turns it off.
        #[arg(long)]
        #[serde(default)]
        gpu: Option<u32>,
        /// Dedicated GPU memory held by other programs, MiB; 0 turns it off.
        #[arg(long)]
        #[serde(default)]
        vram_mb: Option<u32>,
        #[arg(long)]
        #[serde(default)]
        sustain_seconds: Option<u32>,
        #[arg(long)]
        #[serde(default)]
        release_seconds: Option<u32>,
        /// Count a full-screen app as busy.
        #[arg(long)]
        #[serde(default)]
        fullscreen: Option<bool>,
    },
}

fn report(changed: bool, policy: &Policy, now_ms: u64) -> Value {
    let override_ = current_override(now_ms);
    let last = shared().last.clone();
    json!({"schema_version":1,"report_type":"node_busy","success":true,"changed":changed,
        "override":override_,"usage":last,"limits":policy.limits()})
}

fn read_policy(config: &Path) -> Result<(Value, Policy)> {
    let file: Value = serde_json::from_str(
        &std::fs::read_to_string(config)
            .with_context(|| format!("cannot read {}", config.display()))?,
    )
    .context("invalid eef node config")?;
    let policy = Policy::parse(file.get("local_activity"))?;
    Ok((file, policy))
}

/// One command, from any origin. The busy state never blocks an action the
/// owner asks for: it only steers placement of new work.
pub fn execute(config: &Path, command: &Command, origin: Origin) -> Result<Value> {
    let now = now_ms();
    let (mut file, mut policy) = read_policy(config)?;
    let allowed = |change_limits: bool| match origin {
        Origin::Local => Ok(()),
        Origin::Coordinator {
            remote_allowed: true,
        } => Ok(()),
        Origin::Coordinator {
            remote_allowed: false,
        } => bail!(
            "remote settings changes are disabled on this eef node; the owner can allow them locally"
        ),
        Origin::Granted if !change_limits => Ok(()),
        Origin::Granted => {
            bail!("a node.busy grant can set or clear an override, not change the limits")
        }
    };
    match command {
        Command::Show {} => Ok(report(false, &policy, now)),
        Command::Set {
            mode,
            reason,
            expires_in_s,
        } => {
            allowed(false)?;
            if expires_in_s.is_some_and(|s| s == 0 || s > MAX_OVERRIDE_SECONDS) {
                bail!("expires_in_s must be between 1 and {MAX_OVERRIDE_SECONDS}")
            }
            let value = Override {
                mode: *mode,
                set_by: origin.name().into(),
                reason: reason.clone(),
                set_ms: now,
                expires_ms: expires_in_s.map(|s| now + s * 1000),
            };
            value.validate()?;
            tracing::info!(mode = ?value.mode, set_by = %value.set_by, expires_ms = ?value.expires_ms, "busy override set");
            shared().override_ = Some(value);
            Ok(report(true, &policy, now))
        }
        Command::Clear {} => {
            allowed(false)?;
            let removed = shared().override_.take();
            if let Some(removed) = &removed {
                tracing::info!(set_by = %removed.set_by, cleared_by = origin.name(), "busy override cleared");
            }
            Ok(report(removed.is_some(), &policy, now))
        }
        Command::Limits {
            enabled,
            cpu,
            ram,
            gpu,
            vram_mb,
            sustain_seconds,
            release_seconds,
            fullscreen,
        } => {
            allowed(true)?;
            let before = policy.clone();
            if let Some(v) = enabled {
                policy.enabled = *v;
            }
            if let Some(v) = cpu {
                policy.cpu_busy_percent = *v;
            }
            if let Some(v) = ram {
                policy.ram_busy_percent = *v;
            }
            if let Some(v) = gpu {
                policy.gpu_busy_percent = *v;
            }
            if let Some(v) = vram_mb {
                policy.vram_busy_mb = *v;
            }
            if let Some(v) = sustain_seconds {
                policy.sustain_seconds = *v;
            }
            if let Some(v) = release_seconds {
                policy.release_seconds = *v;
            }
            if let Some(v) = fullscreen {
                policy.fullscreen = *v;
            }
            policy.validate()?;
            let changed = policy != before;
            if changed {
                file["local_activity"] = serde_json::to_value(&policy)?;
                crate::setup::write_json(config, &file)?;
                tracing::info!(by = origin.name(), "busy limits changed");
                shared().policy = Some(policy.clone());
            }
            Ok(report(changed, &policy, now))
        }
    }
}

/// The `node.busy` capability under an execution grant: `set` with
/// `{mode, reason?, expires_in_s?}`, or `clear` with `{}`.
pub fn granted(config: &Path, action: &str, params: Value) -> Result<Value> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct SetParams {
        mode: Mode,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default)]
        expires_in_s: Option<u64>,
    }
    let command = match action {
        "set" => {
            let p: SetParams = serde_json::from_value(params).context("invalid node.busy set")?;
            Command::Set {
                mode: p.mode,
                reason: p.reason,
                expires_in_s: p.expires_in_s,
            }
        }
        "clear" if params.as_object().is_some_and(|o| o.is_empty()) => Command::Clear {},
        _ => bail!("node.busy supports set and clear"),
    };
    execute(config, &command, Origin::Granted)
}

/// Keeps the counters between samples (rates need two readings) and the
/// detector's timers.
pub struct Sampler {
    policy: Policy,
    detector: Detector,
    #[cfg(windows)]
    counters: windows::Counters,
}
impl Sampler {
    pub fn new(policy: Policy) -> Self {
        Self {
            #[cfg(windows)]
            counters: windows::Counters::open(&policy),
            detector: Detector::default(),
            policy,
        }
    }
    /// Blocking; run it off the async runtime. Signals that cannot be read count
    /// as not busy.
    pub fn sample(&mut self) -> (LocalActivity, Usage) {
        let latest = shared().policy.clone();
        if let Some(policy) = latest.filter(|policy| *policy != self.policy) {
            #[cfg(windows)]
            if policy.enabled != self.policy.enabled {
                self.counters = windows::Counters::open(&policy);
            }
            self.policy = policy;
        }
        let now = now_ms();
        let observed = if self.policy.enabled {
            self.observe()
        } else {
            Observation::default()
        };
        let detected = self.detector.step(&self.policy, &observed, now);
        let override_ = current_override(now);
        let activity = apply(override_.as_ref(), detected);
        let round = |v: f64| (v * 10.0).round() / 10.0;
        let usage = Usage {
            schema_version: 1,
            cpu_percent: observed.cpu_percent.map(round),
            ram_percent: observed.ram_percent.map(round),
            gpu_percent: observed.gpu_percent().map(|v| round(v.min(100.0))),
            vram_mb: observed.vram_mb().map(f64::round),
            limits: self.policy.limits(),
            override_,
        };
        {
            let mut state = shared();
            state.last = Some(usage.clone());
            state.busy = Some((activity.busy, now));
        }
        (activity, usage)
    }
    #[cfg(windows)]
    fn observe(&mut self) -> Observation {
        let processes = windows::processes();
        let own = windows::own_tree(&processes);
        let ignored = self
            .policy
            .ignored_apps
            .iter()
            .map(|app| app.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        let excluded = processes
            .iter()
            .filter(|p| own.contains(&p.pid) || ignored.contains(&p.name))
            .map(|p| p.pid)
            .collect::<BTreeSet<_>>();
        let outside = |pid: u32| !excluded.contains(&pid);
        Observation {
            fullscreen: self.policy.fullscreen && windows::fullscreen(),
            cpu_percent: self.counters.cpu_percent(&excluded),
            ram_percent: windows::ram_percent(&excluded),
            gpu_engine_percent: self
                .counters
                .gpu
                .as_mut()
                .map(|gpu| gpu.totals(&outside))
                .unwrap_or_default(),
            vram_mb: self
                .counters
                .vram
                .as_mut()
                .map(|vram| {
                    vram.totals(&outside)
                        .into_iter()
                        .map(|bytes| bytes / (1024.0 * 1024.0))
                        .collect()
                })
                .unwrap_or_default(),
            running: processes.into_iter().map(|process| process.name).collect(),
        }
    }
    #[cfg(not(windows))]
    fn observe(&mut self) -> Observation {
        Observation::default()
    }
}

/// Parse `pid_1234_luid_0x0_0x1_phys_0_eng_3_engtype_3D` into its process ID
/// and the engine it names.
pub fn gpu_instance(name: &str) -> Option<(u32, &str)> {
    let rest = name.strip_prefix("pid_")?;
    let (pid, engine) = rest.split_once('_')?;
    Some((pid.parse().ok()?, engine))
}

/// Highest believable utilization of one engine by one process.
pub const MAX_PROCESS_GPU_PERCENT: f64 = 100.0;
/// Highest believable dedicated GPU memory of one process, in bytes. Windows
/// sometimes reports nonsense for a process (a game recorder was seen at
/// 14 TB); such a reading is skipped rather than marking the PC busy.
pub const MAX_PROCESS_VRAM_BYTES: f64 = 256.0 * 1024.0 * 1024.0 * 1024.0;

/// Sum utilization (or memory) per engine (or adapter) over processes that
/// count, skipping readings above `max_sample`.
pub fn engine_totals<'a>(
    samples: impl IntoIterator<Item = (&'a str, f64)>,
    counts: &dyn Fn(u32) -> bool,
    max_sample: f64,
) -> Vec<f64> {
    let mut engines = std::collections::BTreeMap::<&str, f64>::new();
    for (name, value) in samples {
        if let Some((pid, engine)) = gpu_instance(name)
            && value.is_finite()
            && value > 0.0
            && value <= max_sample
            && counts(pid)
        {
            *engines.entry(engine).or_default() += value;
        }
    }
    engines.into_values().collect()
}

#[cfg(windows)]
mod windows {
    use std::collections::BTreeSet;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Performance::{
        PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
        PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery,
        PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::Shell::{
        QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
        SHQueryUserNotificationState,
    };

    pub struct Process {
        pub pid: u32,
        pub parent: u32,
        pub name: String,
    }

    pub fn fullscreen() -> bool {
        let mut state = 0;
        // SAFETY: one out-parameter owned by this frame.
        let result = unsafe { SHQueryUserNotificationState(&mut state) };
        result >= 0
            && matches!(
                state,
                QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE
            )
    }

    pub fn processes() -> Vec<Process> {
        let mut result = Vec::new();
        // SAFETY: the snapshot handle is checked and closed in this frame; the
        // entry is initialized with its size before each call.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
                return result;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snapshot, &mut entry) != 0;
            while more && result.len() < 65_536 {
                let length = entry
                    .szExeFile
                    .iter()
                    .position(|unit| *unit == 0)
                    .unwrap_or(entry.szExeFile.len());
                result.push(Process {
                    pid: entry.th32ProcessID,
                    parent: entry.th32ParentProcessID,
                    name: String::from_utf16_lossy(&entry.szExeFile[..length]).to_ascii_lowercase(),
                });
                more = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
        }
        result
    }

    /// This process and everything it started: eef's own work never makes the
    /// node busy.
    pub fn own_tree(processes: &[Process]) -> BTreeSet<u32> {
        let mut tree = BTreeSet::from([std::process::id()]);
        loop {
            let before = tree.len();
            for process in processes {
                if process.pid != 0 && tree.contains(&process.parent) {
                    tree.insert(process.pid);
                }
            }
            if tree.len() == before {
                return tree;
            }
        }
    }

    /// The counters one sampler keeps between samples.
    pub struct Counters {
        pub gpu: Option<PdhArray>,
        pub vram: Option<PdhArray>,
        last_system: Option<(u64, u64)>,
        last_excluded: std::collections::BTreeMap<u32, u64>,
    }
    impl Counters {
        pub fn open(policy: &super::Policy) -> Self {
            Self {
                gpu: policy
                    .enabled
                    .then(|| {
                        PdhArray::open(
                            "\\GPU Engine(*)\\Utilization Percentage",
                            super::MAX_PROCESS_GPU_PERCENT,
                        )
                    })
                    .flatten(),
                vram: policy
                    .enabled
                    .then(|| {
                        PdhArray::open(
                            "\\GPU Process Memory(*)\\Dedicated Usage",
                            super::MAX_PROCESS_VRAM_BYTES,
                        )
                    })
                    .flatten(),
                last_system: None,
                last_excluded: Default::default(),
            }
        }

        /// CPU used by every process except `excluded`, 0-100 of all cores,
        /// since the previous sample. None on the first sample.
        pub fn cpu_percent(&mut self, excluded: &BTreeSet<u32>) -> Option<f64> {
            let ticks = |time: FILETIME| {
                (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
            };
            let zero = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let (mut idle, mut kernel, mut user) = (zero, zero, zero);
            // SAFETY: three out-parameters owned by this frame.
            if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
                return None;
            }
            // Kernel time includes idle time.
            let total = ticks(kernel) + ticks(user);
            let busy = total.saturating_sub(ticks(idle));
            let mut excluded_now = std::collections::BTreeMap::new();
            for &pid in excluded {
                // SAFETY: the handle is checked and closed here; out-parameters
                // are owned by this frame.
                unsafe {
                    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if handle.is_null() {
                        continue;
                    }
                    let (mut created, mut exited, mut k, mut u) = (zero, zero, zero, zero);
                    if GetProcessTimes(handle, &mut created, &mut exited, &mut k, &mut u) != 0 {
                        excluded_now.insert(pid, ticks(k) + ticks(u));
                    }
                    CloseHandle(handle);
                }
            }
            let previous = self.last_system.replace((total, busy));
            let before = std::mem::replace(&mut self.last_excluded, excluded_now);
            let (total0, busy0) = previous?;
            let elapsed = total.saturating_sub(total0);
            if elapsed == 0 {
                return None;
            }
            // Only processes seen in both samples; a new one counts from the next.
            let own: u64 = self
                .last_excluded
                .iter()
                .filter_map(|(pid, now)| before.get(pid).map(|then| now.saturating_sub(*then)))
                .sum();
            let outside = busy.saturating_sub(busy0).saturating_sub(own);
            Some((outside as f64 * 100.0 / elapsed as f64).clamp(0.0, 100.0))
        }
    }

    /// Memory in use, less what `excluded` processes hold, 0-100.
    pub fn ram_percent(excluded: &BTreeSet<u32>) -> Option<f64> {
        // SAFETY: the status struct is sized before the call; process handles
        // are checked and closed here.
        unsafe {
            let mut status: MEMORYSTATUSEX = std::mem::zeroed();
            status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut status) == 0 || status.ullTotalPhys == 0 {
                return None;
            }
            let used = status.ullTotalPhys.saturating_sub(status.ullAvailPhys);
            let mut own = 0u64;
            for &pid in excluded {
                let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if handle.is_null() {
                    continue;
                }
                let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
                counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                if K32GetProcessMemoryInfo(handle, &mut counters, counters.cb) != 0 {
                    own += counters.WorkingSetSize as u64;
                }
                CloseHandle(handle);
            }
            Some(
                (used.saturating_sub(own) as f64 * 100.0 / status.ullTotalPhys as f64)
                    .clamp(0.0, 100.0),
            )
        }
    }

    /// A wildcard PDH counter whose instances are named per process
    /// (`pid_1234_luid_...`), summed per engine or adapter.
    pub struct PdhArray {
        query: PDH_HQUERY,
        counter: PDH_HCOUNTER,
        max_sample: f64,
    }
    // SAFETY: PDH query and counter handles are not tied to the thread that
    // opened them, and the sampler is used behind one lock at a time.
    unsafe impl Send for PdhArray {}

    impl PdhArray {
        pub fn open(path: &str, max_sample: f64) -> Option<Self> {
            let path = path.encode_utf16().chain([0]).collect::<Vec<_>>();
            let mut query = std::ptr::null_mut();
            let mut counter = std::ptr::null_mut();
            // SAFETY: out-parameters owned by this frame; the path is
            // NUL-terminated and outlives the call; the query is closed on error.
            unsafe {
                if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                    return None;
                }
                if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                    PdhCloseQuery(query);
                    return None;
                }
                // The first collection only sets the baseline.
                PdhCollectQueryData(query);
            }
            Some(Self {
                query,
                counter,
                max_sample,
            })
        }

        pub fn totals(&mut self, counts: &dyn Fn(u32) -> bool) -> Vec<f64> {
            let mut size = 0u32;
            let mut count = 0u32;
            // SAFETY: the buffer is sized by PDH's first call and aligned for
            // the item type; item names point into the same buffer.
            unsafe {
                if PdhCollectQueryData(self.query) != 0 {
                    return Vec::new();
                }
                let status = PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut count,
                    std::ptr::null_mut(),
                );
                if status != PDH_MORE_DATA || size == 0 || size > 64 * 1024 * 1024 {
                    return Vec::new();
                }
                let item = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
                let mut buffer =
                    vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); (size as usize).div_ceil(item)];
                if PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut count,
                    buffer.as_mut_ptr(),
                ) != 0
                {
                    return Vec::new();
                }
                let mut samples = Vec::with_capacity(count as usize);
                for entry in buffer.iter().take(count as usize) {
                    let status = entry.FmtValue.CStatus;
                    if (status != PDH_CSTATUS_VALID_DATA && status != PDH_CSTATUS_NEW_DATA)
                        || entry.szName.is_null()
                    {
                        continue;
                    }
                    let mut length = 0;
                    while length < 512 && *entry.szName.add(length) != 0 {
                        length += 1;
                    }
                    let name =
                        String::from_utf16_lossy(std::slice::from_raw_parts(entry.szName, length));
                    samples.push((name, entry.FmtValue.Anonymous.doubleValue));
                }
                super::engine_totals(
                    samples.iter().map(|(name, value)| (name.as_str(), *value)),
                    counts,
                    self.max_sample,
                )
            }
        }
    }

    impl Drop for PdhArray {
        fn drop(&mut self) {
            // SAFETY: the query was opened by this value and is closed once.
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Held by tests that change or read the limits every sampler shares.
    static SHARED_LIMITS: Mutex<()> = Mutex::new(());

    fn seen(fullscreen: bool, gpu: &[f64], running: &[&str]) -> Observation {
        Observation {
            fullscreen,
            gpu_engine_percent: gpu.to_vec(),
            running: running.iter().map(|name| name.to_string()).collect(),
            ..Observation::default()
        }
    }
    fn instant() -> Policy {
        Policy {
            sustain_seconds: 0,
            release_seconds: 0,
            ..Policy::default()
        }
    }

    #[test]
    fn each_signal_can_make_the_node_busy_and_each_can_be_turned_off() {
        // By default a full-screen window alone is not busy.
        assert!(!Policy::default().fullscreen);
        assert_eq!(
            Detector::default().step(&instant(), &seen(true, &[10.0], &[]), 0),
            LocalActivity::idle()
        );
        let policy = Policy {
            fullscreen: true,
            apps: vec!["Game.exe".into()],
            ..instant()
        };
        let step = |observed: &Observation| Detector::default().step(&policy, observed, 0);
        assert_eq!(
            step(&seen(false, &[10.0], &["explorer.exe"])),
            LocalActivity::idle()
        );
        assert_eq!(step(&seen(true, &[], &[])).reasons, [Reason::FullscreenApp]);
        assert_eq!(
            step(&seen(false, &[5.0, 60.0], &[])).reasons,
            [Reason::GpuInUse]
        );
        assert_eq!(
            step(&seen(false, &[], &["game.exe"])).reasons,
            [Reason::OwnerListedApp]
        );
        let heavy = Observation {
            cpu_percent: Some(85.0),
            ram_percent: Some(95.0),
            vram_mb: vec![512.0, 6000.0],
            ..seen(true, &[99.0], &["game.exe"])
        };
        let all = step(&heavy);
        assert_eq!(
            all.reasons,
            [
                Reason::CpuInUse,
                Reason::FullscreenApp,
                Reason::GpuInUse,
                Reason::OwnerListedApp,
                Reason::RamInUse,
                Reason::VramInUse
            ]
        );
        let quiet = Policy {
            cpu_busy_percent: 0,
            ram_busy_percent: 0,
            gpu_busy_percent: 0,
            vram_busy_mb: 0,
            ..instant()
        };
        assert!(!Detector::default().step(&quiet, &heavy, 0).busy);
        let off = Policy {
            enabled: false,
            ..policy.clone()
        };
        assert!(!Detector::default().step(&off, &heavy, 0).busy);
        // Unreadable figures count as not busy.
        assert!(!step(&Observation::default()).busy);
    }

    #[test]
    fn short_spikes_do_not_count_and_release_has_hysteresis() {
        let policy = Policy::default(); // CPU 80%, 10 s to become busy, 30 s to release, 10% margin.
        let cpu = |value: f64| Observation {
            cpu_percent: Some(value),
            ..Observation::default()
        };
        let mut detector = Detector::default();
        let at = |detector: &mut Detector, s: u64, value: f64| {
            detector.step(&policy, &cpu(value), s * 1000).busy
        };
        // A 5-second spike, then a dip: never busy.
        assert!(!at(&mut detector, 0, 95.0));
        assert!(!at(&mut detector, 5, 95.0));
        assert!(!at(&mut detector, 6, 50.0));
        // Sustained for 10 s: busy.
        assert!(!at(&mut detector, 10, 90.0));
        assert!(!at(&mut detector, 19, 90.0));
        assert!(at(&mut detector, 20, 90.0));
        // Just under the limit but above the release level (72%): stays busy.
        assert!(at(&mut detector, 30, 75.0));
        assert!(at(&mut detector, 80, 75.0));
        // Under the release level, but not for 30 s yet; a rise resets the timer.
        assert!(at(&mut detector, 81, 60.0));
        assert!(at(&mut detector, 100, 60.0));
        assert!(at(&mut detector, 105, 79.0));
        assert!(at(&mut detector, 106, 60.0));
        assert!(at(&mut detector, 135, 60.0));
        assert!(!at(&mut detector, 136, 60.0));
    }

    #[test]
    fn an_override_replaces_the_detector_and_expires() {
        let busy = Override {
            mode: Mode::Busy,
            set_by: "granted_client".into(),
            reason: Some("eve: game is running".into()),
            set_ms: 10,
            expires_ms: Some(20),
        };
        assert_eq!(
            apply(Some(&busy), LocalActivity::idle()).reasons,
            [Reason::OverrideBusy]
        );
        let detected = LocalActivity::from_reasons(BTreeSet::from([Reason::CpuInUse]));
        let idle = Override {
            mode: Mode::Idle,
            ..busy.clone()
        };
        assert_eq!(apply(Some(&idle), detected.clone()), LocalActivity::idle());
        assert_eq!(apply(None, detected.clone()), detected);
        for bad in [
            Override {
                set_by: "eve".into(),
                ..busy.clone()
            },
            Override {
                reason: Some(String::new()),
                ..busy.clone()
            },
            Override {
                reason: Some("a\nb".into()),
                ..busy.clone()
            },
            Override {
                expires_ms: Some(10),
                ..busy.clone()
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn commands_follow_origin_and_the_person_here_can_always_clear() {
        let _alone = SHARED_LIMITS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = std::env::temp_dir().join(format!("eefn-busy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.json");
        std::fs::write(
            &config,
            r#"{"node_id":"n","local_activity":{"apps":["game.exe"]}}"#,
        )
        .unwrap();
        let set = Command::Set {
            mode: Mode::Busy,
            reason: Some("rendering".into()),
            expires_in_s: Some(60),
        };
        // A granted client may set an override but not change the limits.
        let report = execute(&config, &set, Origin::Granted).unwrap();
        assert_eq!(report["override"]["set_by"], "granted_client");
        assert_eq!(report["override"]["mode"], "busy");
        let limits = Command::Limits {
            enabled: None,
            cpu: Some(50),
            ram: None,
            gpu: None,
            vram_mb: None,
            sustain_seconds: None,
            release_seconds: None,
            fullscreen: Some(true),
        };
        assert!(execute(&config, &limits, Origin::Granted).is_err());
        assert!(
            execute(
                &config,
                &limits,
                Origin::Coordinator {
                    remote_allowed: false
                }
            )
            .is_err()
        );
        assert!(
            execute(
                &config,
                &Command::Clear {},
                Origin::Coordinator {
                    remote_allowed: false
                }
            )
            .is_err()
        );
        // The person at this PC always sees and clears it.
        let shown = execute(&config, &Command::Show {}, Origin::Local).unwrap();
        assert_eq!(shown["override"]["reason"], "rendering");
        assert_eq!(
            execute(&config, &Command::Clear {}, Origin::Local).unwrap()["changed"],
            true
        );
        assert_eq!(
            execute(&config, &Command::Show {}, Origin::Local).unwrap()["override"],
            Value::Null
        );
        // Limits are saved in the config, keeping the rest of it.
        let report = execute(
            &config,
            &limits,
            Origin::Coordinator {
                remote_allowed: true,
            },
        )
        .unwrap();
        assert_eq!(report["limits"]["cpu_percent"], 50);
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(saved["node_id"], "n");
        assert_eq!(saved["local_activity"]["apps"], json!(["game.exe"]));
        assert_eq!(saved["local_activity"]["fullscreen"], true);
        // They also count after the node connected again: every connection
        // makes a new sampler from the settings eefn started with.
        for _connection in 0..2 {
            let (_, usage) = Sampler::new(Policy::default()).sample();
            assert_eq!(usage.limits.cpu_percent, 50);
        }
        shared().policy = None;
        // The capability form.
        assert!(granted(&config, "set", json!({"mode":"idle","expires_in_s":5})).is_ok());
        assert!(granted(&config, "clear", json!({})).is_ok());
        assert!(granted(&config, "set", json!({"mode":"busy","expires_in_s":0})).is_err());
        assert!(granted(&config, "set", json!({"mode":"busy","sender":"x"})).is_err());
        assert!(granted(&config, "kill", json!({})).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn gpu_use_by_eef_itself_and_ignored_apps_does_not_count() {
        let samples = [
            ("pid_10_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 40.0),
            ("pid_11_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 30.0),
            ("pid_12_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 90.0),
            ("pid_10_luid_0x0_0x1_phys_0_eng_1_engtype_Copy", 5.0),
            ("not-a-gpu-instance", 100.0),
            ("pid_13_luid_0x0_0x1_phys_0_eng_0_engtype_3D", f64::NAN),
        ];
        // Process 12 is eef's own model server.
        let totals = engine_totals(samples, &|pid| pid != 12, MAX_PROCESS_GPU_PERCENT);
        assert_eq!(totals, [70.0, 5.0]);
        // Dedicated memory instances are named per adapter.
        let memory = engine_totals(
            [
                ("pid_10_luid_0x0_0x1_phys_0", 1.0e9),
                ("pid_11_luid_0x0_0x1_phys_0", 2.0e9),
                ("pid_11_luid_0x0_0x2_phys_0", 3.0e9),
                // Windows reported 14 TB for one game recorder; skipped.
                ("pid_14_luid_0x0_0x1_phys_0", 1.5e13),
            ],
            &|_| true,
            MAX_PROCESS_VRAM_BYTES,
        );
        assert_eq!(memory, [3.0e9, 3.0e9]);
        assert_eq!(
            engine_totals(
                [("pid_10_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 250.0)],
                &|_| true,
                MAX_PROCESS_GPU_PERCENT
            ),
            Vec::<f64>::new()
        );
        assert_eq!(
            gpu_instance("pid_42_luid_0x0_phys_0"),
            Some((42, "luid_0x0_phys_0"))
        );
        assert_eq!(gpu_instance("pid_x_luid"), None);
    }

    #[test]
    fn heartbeat_fields_are_strict_and_settings_are_bounded() {
        let busy = LocalActivity::from_reasons(BTreeSet::from([
            Reason::OwnerListedApp,
            Reason::FullscreenApp,
        ]));
        assert_eq!(
            json!(busy),
            json!({"schema_version":1,"busy":true,"reasons":["fullscreen_app","owner_listed_app"]})
        );
        assert_eq!(LocalActivity::from_value(&json!(busy)), Some(busy));
        for bad in [
            json!({"schema_version":2,"busy":false,"reasons":[]}),
            json!({"schema_version":1,"busy":true,"reasons":[]}),
            json!({"schema_version":1,"busy":false,"reasons":["gpu_in_use"]}),
            json!({"schema_version":1,"busy":true,"reasons":["gpu_in_use","gpu_in_use"]}),
            json!({"schema_version":1,"busy":true,"reasons":["owner_listed_app","fullscreen_app"]}),
            json!({"schema_version":1,"busy":true,"reasons":["gpu_in_use"],"app":"game.exe"}),
            json!({"schema_version":1,"busy":true,"reasons":["unknown"]}),
        ] {
            assert_eq!(LocalActivity::from_value(&bad), None, "{bad}");
        }
        let usage = Usage {
            schema_version: 1,
            cpu_percent: Some(12.5),
            ram_percent: None,
            gpu_percent: Some(0.0),
            vram_mb: Some(300.0),
            limits: Policy::default().limits(),
            override_: None,
        };
        let raw = json!(usage);
        assert_eq!(raw["override"], Value::Null);
        assert_eq!(raw["limits"]["cpu_percent"], 80);
        assert_eq!(Usage::from_value(&raw), Some(usage));
        for bad in [
            json!({"schema_version":1,"cpu_percent":101.0,"ram_percent":null,"gpu_percent":null,"vram_mb":null,"limits":raw["limits"],"override":null}),
            json!({"schema_version":1,"cpu_percent":1.0,"ram_percent":null,"gpu_percent":null,"vram_mb":null,"limits":raw["limits"],"override":null,"apps":["x"]}),
        ] {
            assert_eq!(Usage::from_value(&bad), None, "{bad}");
        }
        assert_eq!(Policy::parse(None).unwrap(), Policy::default());
        assert!(Policy::parse(Some(&json!({"apps":["game.exe"]}))).is_ok());
        // Configs written before the rename still load.
        let old = Policy::parse(Some(
            &json!({"gpu_ignored_apps":["x.exe"],"fullscreen":true}),
        ))
        .unwrap();
        assert_eq!(old.ignored_apps, ["x.exe"]);
        for bad in [
            json!({"gpu_busy_percent":101}),
            json!({"cpu_busy_percent":101}),
            json!({"release_margin_percent":95}),
            json!({"apps":["C:\\games\\game.exe"]}),
            json!({"apps":[" game.exe"]}),
            json!({"apps":[""]}),
            json!({"unknown":true}),
        ] {
            assert!(Policy::parse(Some(&bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn sampling_never_fails() {
        let _alone = SHARED_LIMITS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut sampler = Sampler::new(Policy::default());
        let (first, usage) = sampler.sample();
        let (_, second) = sampler.sample();
        eprintln!("local activity on this machine: {first:?} {usage:?} {second:?}");
        assert_eq!(first.busy, !first.reasons.is_empty());
        assert!(Usage::from_value(&json!(second)).is_some());
        let mut off = Sampler::new(Policy {
            enabled: false,
            ..Policy::default()
        });
        assert_eq!(off.sample().0, LocalActivity::idle());
        // Limits of 0 never make the PC busy, but its use is still measured.
        let mut never = Sampler::new(Policy {
            cpu_busy_percent: 0,
            ram_busy_percent: 0,
            gpu_busy_percent: 0,
            vram_busy_mb: 0,
            sustain_seconds: 0,
            ..Policy::default()
        });
        let (activity, usage) = never.sample();
        assert_eq!(activity, LocalActivity::idle());
        #[cfg(windows)]
        assert!(usage.ram_percent.is_some());
        #[cfg(not(windows))]
        assert!(usage.ram_percent.is_none());
    }
}
