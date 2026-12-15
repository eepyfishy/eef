//! Whether the person at this PC is busy: heavy GPU use by other programs, an
//! app the owner listed, or (when the owner turns it on) a full-screen app. Observed on this PC only;
//! heartbeats carry just the busy flag and the reason names, never app names.
//! The coordinator gives a busy node no new work unless the work names it.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

pub const MAX_APPS: usize = 64;

/// Owner settings, under `local_activity` in the eef node's config file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    /// False reports this node as never busy.
    pub enabled: bool,
    /// A full-screen app, game or presentation is in front. Off by default:
    /// a full-screen window alone does not mean the person needs the PC.
    pub fullscreen: bool,
    /// Busy when other programs use at least this much of one GPU engine.
    /// 0 turns the GPU signal off.
    pub gpu_busy_percent: u32,
    /// Busy while any of these programs runs (file names such as game.exe).
    pub apps: Vec<String>,
    /// GPU use by these programs does not count (eef's own model servers).
    pub gpu_ignored_apps: Vec<String>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: true,
            fullscreen: false,
            gpu_busy_percent: 60,
            apps: Vec::new(),
            gpu_ignored_apps: ["ollama.exe", "ollama app.exe", "llama-server.exe"]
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
        if self.gpu_busy_percent > 100
            || self.apps.len() > MAX_APPS
            || self.gpu_ignored_apps.len() > MAX_APPS
        {
            bail!("local_activity settings exceed supported bounds")
        }
        for app in self.apps.iter().chain(&self.gpu_ignored_apps) {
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    FullscreenApp,
    GpuInUse,
    OwnerListedApp,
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

/// What one sample saw. Process names are lowercase file names.
#[derive(Debug, Default)]
pub struct Observation {
    pub fullscreen: bool,
    /// Per GPU engine: summed utilization (0-100) of processes outside eef.
    pub gpu_engine_percent: Vec<f64>,
    pub running: BTreeSet<String>,
}

pub fn decide(policy: &Policy, observed: &Observation) -> LocalActivity {
    let mut reasons = BTreeSet::new();
    if !policy.enabled {
        return LocalActivity::idle();
    }
    if policy.fullscreen && observed.fullscreen {
        reasons.insert(Reason::FullscreenApp);
    }
    if policy.gpu_busy_percent > 0
        && observed
            .gpu_engine_percent
            .iter()
            .any(|percent| *percent >= f64::from(policy.gpu_busy_percent))
    {
        reasons.insert(Reason::GpuInUse);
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

/// Keeps the GPU counters between samples; utilization needs two readings.
pub struct Sampler {
    policy: Policy,
    #[cfg(windows)]
    gpu: Option<windows::GpuCounters>,
}
impl Sampler {
    pub fn new(policy: Policy) -> Self {
        Self {
            #[cfg(windows)]
            gpu: (policy.enabled && policy.gpu_busy_percent > 0)
                .then(windows::GpuCounters::open)
                .flatten(),
            policy,
        }
    }
    /// Blocking; run it off the async runtime. Signals that cannot be read count
    /// as not busy.
    pub fn sample(&mut self) -> LocalActivity {
        if !self.policy.enabled {
            return LocalActivity::idle();
        }
        let observed = self.observe();
        decide(&self.policy, &observed)
    }
    #[cfg(windows)]
    fn observe(&mut self) -> Observation {
        let processes = windows::processes();
        let own = windows::own_tree(&processes);
        let ignored = self
            .policy
            .gpu_ignored_apps
            .iter()
            .map(|app| app.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        let outside = |pid: u32| {
            !own.contains(&pid)
                && processes
                    .iter()
                    .find(|process| process.pid == pid)
                    .is_none_or(|process| !ignored.contains(&process.name))
        };
        Observation {
            fullscreen: self.policy.fullscreen && windows::fullscreen(),
            gpu_engine_percent: self
                .gpu
                .as_mut()
                .map(|gpu| gpu.engine_percent(&outside))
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

/// Sum utilization per engine over processes that count.
pub fn engine_totals<'a>(
    samples: impl IntoIterator<Item = (&'a str, f64)>,
    counts: &dyn Fn(u32) -> bool,
) -> Vec<f64> {
    let mut engines = std::collections::BTreeMap::<&str, f64>::new();
    for (name, value) in samples {
        if let Some((pid, engine)) = gpu_instance(name)
            && value.is_finite()
            && value > 0.0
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

    pub struct GpuCounters {
        query: PDH_HQUERY,
        counter: PDH_HCOUNTER,
    }
    // SAFETY: PDH query and counter handles are not tied to the thread that
    // opened them, and the sampler is used behind one lock at a time.
    unsafe impl Send for GpuCounters {}

    impl GpuCounters {
        pub fn open() -> Option<Self> {
            let path = "\\GPU Engine(*)\\Utilization Percentage"
                .encode_utf16()
                .chain([0])
                .collect::<Vec<_>>();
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
            Some(Self { query, counter })
        }

        pub fn engine_percent(&mut self, counts: &dyn Fn(u32) -> bool) -> Vec<f64> {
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
                )
            }
        }
    }

    impl Drop for GpuCounters {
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

    fn seen(fullscreen: bool, gpu: &[f64], running: &[&str]) -> Observation {
        Observation {
            fullscreen,
            gpu_engine_percent: gpu.to_vec(),
            running: running.iter().map(|name| name.to_string()).collect(),
        }
    }

    #[test]
    fn each_signal_can_make_the_node_busy_and_each_can_be_turned_off() {
        // By default a full-screen window alone is not busy.
        assert!(!Policy::default().fullscreen);
        assert_eq!(
            decide(&Policy::default(), &seen(true, &[10.0], &[])),
            LocalActivity::idle()
        );
        let policy = Policy {
            fullscreen: true,
            apps: vec!["Game.exe".into()],
            ..Policy::default()
        };
        assert_eq!(
            decide(&policy, &seen(false, &[10.0], &["explorer.exe"])),
            LocalActivity::idle()
        );
        assert_eq!(
            decide(&policy, &seen(true, &[], &[])).reasons,
            [Reason::FullscreenApp]
        );
        assert_eq!(
            decide(&policy, &seen(false, &[5.0, 60.0], &[])).reasons,
            [Reason::GpuInUse]
        );
        assert_eq!(
            decide(&policy, &seen(false, &[], &["game.exe"])).reasons,
            [Reason::OwnerListedApp]
        );
        let all = decide(&policy, &seen(true, &[99.0], &["game.exe"]));
        assert!(all.busy);
        assert_eq!(all.reasons.len(), 3);
        let quiet = Policy {
            fullscreen: false,
            gpu_busy_percent: 0,
            apps: vec![],
            ..Policy::default()
        };
        assert!(!decide(&quiet, &seen(true, &[100.0], &["game.exe"])).busy);
        let off = Policy {
            enabled: false,
            ..policy
        };
        assert!(!decide(&off, &seen(true, &[100.0], &["game.exe"])).busy);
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
        let totals = engine_totals(samples, &|pid| pid != 12);
        assert_eq!(totals, [70.0, 5.0]);
        assert_eq!(
            gpu_instance("pid_42_luid_0x0_phys_0"),
            Some((42, "luid_0x0_phys_0"))
        );
        assert_eq!(gpu_instance("pid_x_luid"), None);
    }

    #[test]
    fn heartbeat_field_is_strict_and_settings_are_bounded() {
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
        assert_eq!(Policy::parse(None).unwrap(), Policy::default());
        assert!(Policy::parse(Some(&json!({"apps":["game.exe"]}))).is_ok());
        for bad in [
            json!({"gpu_busy_percent":101}),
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
        let mut sampler = Sampler::new(Policy::default());
        let first = sampler.sample();
        eprintln!("local activity on this machine: {first:?}");
        assert_eq!(first.busy, !first.reasons.is_empty());
        let mut off = Sampler::new(Policy {
            enabled: false,
            ..Policy::default()
        });
        assert_eq!(off.sample(), LocalActivity::idle());
    }
}
