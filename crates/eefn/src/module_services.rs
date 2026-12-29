//! Helper programs modules ship (docs/MODULE-SERVICES.md). A module's
//! manifest may name one program inside its own folder; while the module is
//! installed and enabled, eefn keeps it running: started with eefn, stopped
//! when the module is disabled or eefn stops, restarted after it exits as
//! its restart policy says, with a limit, and its output kept in a log in
//! the module's data folder. Settings the owner gives it are written to a
//! file it is told about; nothing else is passed.
use crate::module_link::{Host, Link};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_ARGS: usize = 32;
const MAX_ARG: usize = 512;
/// Restarts allowed in `RESTART_WINDOW` before the helper is left stopped.
pub const MAX_RESTARTS: usize = 5;
const RESTART_WINDOW: Duration = Duration::from_secs(60 * 60);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// A log grows to about this, then moves to `service.log.1`.
pub const MAX_LOG_BYTES: u64 = 1 << 20;
/// Settings for a helper are at most this big.
pub const MAX_SETTINGS_BYTES: usize = 64 * 1024;
/// How often eefn checks its helpers.
pub const CHECK_EVERY: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Restart {
    /// Not started again after it exits.
    Never,
    /// Started again only after it exits with an error.
    #[default]
    OnFailure,
    /// Started again whenever it exits.
    Always,
}

/// The `service` entry of a module manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    /// The program, a path inside the module's folder, such as
    /// `bin/helper.exe`.
    pub command: String,
    /// Its arguments. `{settings}` stands for the settings file and
    /// `{data}` for the module's data folder.
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub restart: Restart,
    /// The helper may offer this eef node another way to its coordinator: a
    /// port on this PC that it forwards (docs/MODULE-SERVICES.md).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub endpoint: bool,
    /// The program talks to eefn over its own input and output
    /// (crate::module_link). Only its error output goes to the log then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub link: bool,
}

impl Service {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            plain_relative(&self.command),
            "a module's service command is a path inside the module"
        );
        ensure!(self.args.len() <= MAX_ARGS, "at most {MAX_ARGS} arguments");
        ensure!(
            self.args
                .iter()
                .all(|a| a.len() <= MAX_ARG && !a.chars().any(char::is_control)),
            "service arguments are at most {MAX_ARG} printable characters"
        );
        Ok(())
    }

    /// The arguments with `{settings}` and `{data}` filled in.
    pub fn arguments(&self, settings: &Path, data: &Path) -> Vec<String> {
        self.args
            .iter()
            .map(|a| {
                a.replace("{settings}", &settings.display().to_string())
                    .replace("{data}", &data.display().to_string())
            })
            .collect()
    }
}

fn plain_relative(path: &str) -> bool {
    let relative = Path::new(path);
    !path.is_empty()
        && path.len() <= 256
        && !path.contains('\\')
        // Drive letters and stream names, which Linux would read as plain names.
        && !path.contains(':')
        && relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

/// The module's data folder (crate::module_storage).
pub fn data_dir(config: &Path, id: &str) -> PathBuf {
    config.with_file_name("module-data").join(id)
}
/// The part of it a sandboxed helper can change, its `{data}`.
pub fn files_dir(config: &Path, id: &str) -> PathBuf {
    data_dir(config, id).join("files")
}
/// The settings file the helper is given.
pub fn settings_path(config: &Path, id: &str) -> PathBuf {
    data_dir(config, id).join("service-settings.json")
}
/// The helper's log.
pub fn log_path(config: &Path, id: &str) -> PathBuf {
    data_dir(config, id).join("service.log")
}

/// The file a helper writes to offer a coordinator endpoint, and removes to
/// withdraw it: `{"address": "127.0.0.1:<port>"}`.
pub fn endpoint_path(config: &Path, id: &str) -> PathBuf {
    data_dir(config, id).join("endpoint.json")
}

/// Module endpoints are tried after every configured one.
pub const ENDPOINT_PRIORITY: i32 = -1000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OfferedEndpoint {
    address: String,
}

/// The address a helper offers, if it is a port on this PC.
pub fn offered_endpoint(bytes: &[u8]) -> Option<std::net::SocketAddr> {
    if bytes.len() > 1024 {
        return None;
    }
    let offered: OfferedEndpoint = serde_json::from_slice(bytes).ok()?;
    let address: std::net::SocketAddr = offered.address.trim().parse().ok()?;
    (address.ip().is_loopback() && address.port() != 0).then_some(address)
}

/// Coordinator endpoints offered by the helpers of enabled modules whose
/// manifest says `endpoint: true`, with the module that offers each. They
/// carry the same pinned coordinator identity checks as any endpoint.
pub fn module_endpoints(config: &Path) -> Vec<(String, std::net::SocketAddr)> {
    wanted(config)
        .into_iter()
        .filter(|(_, wanted)| wanted.service.endpoint)
        .filter_map(|(id, _)| {
            let bytes = std::fs::read(endpoint_path(config, &id)).ok()?;
            offered_endpoint(&bytes).map(|address| (id, address))
        })
        .collect()
}

/// Replace a helper's settings: a JSON object, written whole. The helper
/// reads them when it starts; changing them restarts it.
pub fn set_settings(config: &Path, id: &str, settings: &Value) -> Result<()> {
    ensure!(crate::modules::valid_module_id(id), "not a module id: {id}");
    ensure!(settings.is_object(), "service settings are a JSON object");
    let bytes = serde_json::to_vec_pretty(settings)?;
    ensure!(
        bytes.len() <= MAX_SETTINGS_BYTES,
        "service settings are at most {MAX_SETTINGS_BYTES} bytes"
    );
    std::fs::create_dir_all(data_dir(config, id))?;
    crate::atomic_file::write(&settings_path(config, id), &bytes)?;
    Ok(())
}

/// A helper to run.
#[derive(Clone, Debug)]
pub struct Wanted {
    /// The module's folder.
    pub root: PathBuf,
    pub service: Service,
    /// Runs in the sandbox (crate::module_sandbox).
    pub sandboxed: bool,
}

/// The helper to run for each installed, enabled module that has one.
pub fn wanted(config: &Path) -> BTreeMap<String, Wanted> {
    let Ok(state) = crate::modules::State::load(&crate::modules::State::path_for(config)) else {
        return BTreeMap::new();
    };
    let manifests = crate::modules::known_manifests(config, &state);
    let mut wanted = BTreeMap::new();
    for (id, manifest) in manifests {
        let sandboxed = manifest.level() == Some(crate::module_access::Level::Sandboxed);
        let Some(service) = manifest.service else {
            continue;
        };
        let Some(installed) = state.modules.get(&id).filter(|m| m.enabled) else {
            continue;
        };
        if installed.location.is_some() || service.validate().is_err() {
            continue;
        }
        let root = crate::modules::files_dir(config)
            .join(&id)
            .join(&installed.version);
        wanted.insert(
            id,
            Wanted {
                root,
                service,
                sandboxed,
            },
        );
    }
    wanted
}

/// The program file, if it is inside the module's folder and present.
pub fn program(root: &Path, service: &Service) -> Option<PathBuf> {
    let file = root.join(&service.command);
    let root = std::fs::canonicalize(root).ok()?;
    let file = std::fs::canonicalize(file).ok()?;
    (file.starts_with(&root) && file.is_file()).then_some(file)
}

/// Where the connect helper runs from, whatever its version. Windows Firewall
/// knows a program by its path and would ask again after every update.
fn one_place(config: &Path, id: &str, program: &Path) -> Result<PathBuf> {
    let name = program.file_name().context("the helper has no file name")?;
    let folder = config.with_file_name("module-programs").join(id);
    let place = folder.join(name);
    let wanted = std::fs::read(program)?;
    if std::fs::read(&place).is_ok_and(|current| current == wanted) {
        return Ok(place);
    }
    std::fs::create_dir_all(&folder)?;
    let draft = folder.join("next");
    std::fs::copy(program, &draft)?;
    // Refused while the version before it is still ending; then tried again.
    std::fs::rename(&draft, &place).context("the helper's program could not be replaced")?;
    Ok(place)
}

/// The fingerprint a running helper was started from: a change in any of
/// these restarts it.
fn fingerprint(wanted: &Wanted, settings: &Path) -> String {
    // The first start writes the empty file, which changes nothing.
    let settings = std::fs::read(settings).unwrap_or_else(|_| b"{}".to_vec());
    use sha2::Digest;
    let digest = sha2::Sha256::digest(
        serde_json::to_vec(&json!([
            wanted.root,
            wanted.service,
            wanted.sandboxed,
            String::from_utf8_lossy(&settings)
        ]))
        .unwrap_or_default(),
    );
    format!("{digest:x}")
}

/// Past MAX_LOG_BYTES a log's text moves to `.1`. The file itself stays, since
/// a running helper keeps writing to it.
fn rotate(log: &Path) {
    if std::fs::metadata(log).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        let _ = std::fs::copy(log, log.with_extension("log.1"));
        // Also when the copy failed, as on a full disk.
        if let Err(error) = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(log)
        {
            tracing::warn!(%error, "a module helper's log could not be shortened");
        }
    }
}

/// When the next start may happen after `restarts` recent restarts.
pub fn backoff(restarts: usize) -> Duration {
    let seconds = 1u64 << restarts.min(6);
    Duration::from_secs(seconds).min(MAX_BACKOFF)
}

/// Whether to start a helper again after it exited.
pub fn restarts_after(restart: Restart, success: bool) -> bool {
    match restart {
        Restart::Never => false,
        Restart::OnFailure => !success,
        Restart::Always => true,
    }
}

struct Running {
    child: tokio::process::Child,
    _tree: crate::process_lifetime::ProcessTree,
    link: Option<tokio::task::JoinHandle<()>>,
    fingerprint: String,
    started: Instant,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(link) = &self.link {
            link.abort();
        }
    }
}

#[derive(Default)]
struct Record {
    running: Option<Running>,
    restarts: VecDeque<Instant>,
    next_start: Option<Instant>,
    /// Why it is not running, when it is not.
    stopped: Option<String>,
    last_exit: Option<i32>,
}

/// Keeps the helpers of enabled modules running.
pub struct Supervisor {
    config: PathBuf,
    host: Host,
    records: BTreeMap<String, Record>,
}

impl Supervisor {
    pub fn new(config: &Path, host: Host) -> Self {
        Self {
            config: config.to_owned(),
            host,
            records: BTreeMap::new(),
        }
    }

    /// Start, stop and restart helpers to match the enabled modules.
    pub fn check(&mut self) {
        let wanted = wanted(&self.config);
        let now = Instant::now();
        // Stop helpers of modules no longer enabled.
        for (id, record) in &mut self.records {
            if !wanted.contains_key(id)
                && let Some(mut running) = record.running.take()
            {
                let _ = running.child.start_kill();
                record.stopped = Some("the module is not enabled".into());
                tracing::info!(module = %id, "module helper stopped");
            }
        }
        for (id, wanted) in wanted {
            let service = &wanted.service;
            let settings = settings_path(&self.config, &id);
            let print = fingerprint(&wanted, &settings);
            // What a helper logs can depend on other PCs, so not only at a start.
            rotate(&log_path(&self.config, &id));
            let record = self.records.entry(id.clone()).or_default();
            if let Some(running) = &mut record.running {
                match running.child.try_wait() {
                    Ok(None) if running.fingerprint == print => {
                        // Without its line it can do nothing; it counts as
                        // exited at the next check.
                        if running.link.as_ref().is_some_and(|link| link.is_finished()) {
                            let _ = running.child.start_kill();
                        }
                        continue;
                    }
                    Ok(None) => {
                        // Its files or settings changed: start it afresh.
                        let _ = running.child.start_kill();
                        record.running = None;
                        record.restarts.clear();
                        record.next_start = None;
                    }
                    Ok(Some(status)) => {
                        let success = status.success();
                        record.last_exit = status.code();
                        let ran = running.started.elapsed();
                        record.running = None;
                        tracing::warn!(module = %id, ?status, ?ran, "module helper exited");
                        if !restarts_after(service.restart, success) {
                            record.stopped = Some("it exited".into());
                            continue;
                        }
                        while record
                            .restarts
                            .front()
                            .is_some_and(|at| now.duration_since(*at) > RESTART_WINDOW)
                        {
                            record.restarts.pop_front();
                        }
                        if record.restarts.len() >= MAX_RESTARTS {
                            record.stopped = Some(format!(
                                "it exited {MAX_RESTARTS} times within an hour; enable the module again to retry"
                            ));
                            continue;
                        }
                        record.next_start = Some(now + backoff(record.restarts.len()));
                        record.restarts.push_back(now);
                    }
                    Err(_) => {
                        record.running = None;
                    }
                }
            }
            if record
                .stopped
                .as_deref()
                .is_some_and(|why| why != "the module is not enabled")
                || record.next_start.is_some_and(|at| at > now)
            {
                continue;
            }
            let link = match service.link {
                true => Link::open(&self.config, self.host.clone(), &id).map(Some),
                false => Ok(None),
            };
            match link.and_then(|link| start(&self.config, &id, &wanted, &settings, link)) {
                Ok((child, tree, link)) => {
                    tracing::info!(module = %id, "module helper started");
                    record.running = Some(Running {
                        child,
                        _tree: tree,
                        link,
                        fingerprint: print,
                        started: now,
                    });
                    record.stopped = None;
                    record.next_start = None;
                }
                Err(error) => {
                    tracing::warn!(module = %id, %error, "module helper did not start");
                    record.stopped = Some(error.to_string());
                }
            }
        }
    }

    /// Each helper's state, for `eefn modules services`.
    pub fn report(&self) -> Value {
        let services = self
            .records
            .iter()
            .map(|(id, record)| {
                let pid = record.running.as_ref().and_then(|r| r.child.id());
                json!({"module_id": id, "running": record.running.is_some(), "pid": pid,
                    "restarts_last_hour": record.restarts.len(),
                    "last_exit_code": record.last_exit, "stopped": record.stopped,
                    "log": log_path(&self.config, id)})
            })
            .collect::<Vec<_>>();
        json!({"schema_version": 1, "services": services})
    }

    /// Stop every helper, for eefn's own stop.
    pub fn stop_all(&mut self) {
        for record in self.records.values_mut() {
            if let Some(mut running) = record.running.take() {
                let _ = running.child.start_kill();
            }
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.stop_all();
    }
}

fn start(
    config: &Path,
    id: &str,
    wanted: &Wanted,
    settings: &Path,
    link: Option<Link>,
) -> Result<(
    tokio::process::Child,
    crate::process_lifetime::ProcessTree,
    Option<tokio::task::JoinHandle<()>>,
)> {
    let service = &wanted.service;
    let Some(program) = program(&wanted.root, service) else {
        bail!(
            "its program {} is not in the module's folder",
            service.command
        )
    };
    let data = data_dir(config, id);
    std::fs::create_dir_all(&data)?;
    if !settings.exists() {
        crate::atomic_file::write(settings, b"{}")?;
    }
    let log = log_path(config, id);
    rotate(&log);
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)?;
    let err = out.try_clone()?;
    // A sandboxed helper reads its settings but changes only its own folder
    // in there, where eefn itself opens nothing.
    let (mut command, data) = if wanted.sandboxed {
        let files = files_dir(config, id);
        std::fs::create_dir_all(&files)?;
        crate::module_sandbox::prepare(id, &[&wanted.root, &data], &[&files])?;
        (
            crate::module_sandbox::command(
                id,
                crate::module_sandbox::Start::Closed,
                &program,
                &files,
            )?,
            files,
        )
    } else {
        // The connect helper is one file, so it can run from another folder.
        let program = if id == crate::connect_helper::MODULE {
            one_place(config, id, &program)?
        } else {
            program
        };
        #[cfg(windows)]
        if crate::frozen_helpers::end_leftovers(&program) > 0 {
            tracing::info!(module = id, "ended a helper that never started");
        }
        let mut command = tokio::process::Command::new(&program);
        command.current_dir(&data);
        (command, data)
    };
    command
        .args(service.arguments(settings, &data))
        .env("EEF_MODULE_ID", id)
        .env("EEF_MODULE_SETTINGS", settings)
        .env("EEF_MODULE_DATA", &data)
        .stdin(std::process::Stdio::null())
        .stdout(out)
        .stderr(err)
        .kill_on_drop(true);
    if link.is_some() {
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
    }
    #[cfg(windows)]
    if !wanted.sandboxed {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let (mut child, tree) = if wanted.sandboxed {
        crate::process_lifetime::spawn_sandboxed(&mut command, None, None, None)?
    } else {
        crate::process_lifetime::spawn_with_job_memory_limit(&mut command, None)?
    };
    let link = match link {
        Some(link) => {
            let from = child.stdout.take().context("the helper has no output")?;
            let to = child.stdin.take().context("the helper has no input")?;
            let module = id.to_owned();
            Some(tokio::spawn(async move {
                if let Err(error) = link.serve(from, to).await {
                    tracing::warn!(%module, %error, "a module's line to eefn ended");
                }
            }))
        }
        None => None,
    };
    Ok((child, tree, link))
}

/// Where the running eefn writes its helpers' state each check.
pub fn status_path(config: &Path) -> PathBuf {
    config.with_file_name("module-services.json")
}

/// Run the supervisor until eefn stops; its helpers stop with it.
pub async fn run(config: PathBuf, host: Host) {
    let mut supervisor = Supervisor::new(&config, host);
    loop {
        supervisor.check();
        crate::modules::finish_removals(&config);
        if let Ok(bytes) = serde_json::to_vec_pretty(&supervisor.report()) {
            let _ = crate::atomic_file::write(&status_path(&config), &bytes);
        }
        tokio::time::sleep(CHECK_EVERY).await;
    }
}

/// The helpers' state as the running eefn last wrote it.
pub fn report(config: &Path) -> Value {
    std::fs::read(status_path(config))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| {
            json!({"schema_version": 1, "services": [],
            "note": "eefn has not reported module helpers yet"})
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_connect_helper_keeps_its_path_through_updates() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let program = |version: &str| {
            let root = folder.path().join(version);
            std::fs::create_dir_all(&root).unwrap();
            let file = root.join("helper.exe");
            std::fs::write(&file, version).unwrap();
            one_place(&config, "eef.connect", &file).unwrap()
        };
        let first = program("0.2.0");
        assert_eq!(std::fs::read(&first).unwrap(), b"0.2.0");
        assert_eq!(program("0.3.0"), first);
        assert_eq!(std::fs::read(&first).unwrap(), b"0.3.0");
        assert_eq!(program("0.3.0"), first);
        assert_eq!(
            std::fs::read_dir(first.parent().unwrap()).unwrap().count(),
            1
        );
    }

    fn service(command: &str) -> Service {
        Service {
            command: command.into(),
            args: vec!["--settings".into(), "{settings}".into()],
            restart: Restart::OnFailure,
            endpoint: false,
            link: false,
        }
    }

    #[test]
    fn the_empty_settings_of_a_first_start_are_no_change() {
        let folder = tempfile::tempdir().unwrap();
        let settings = folder.path().join("settings.json");
        let wanted = Wanted {
            root: folder.path().to_owned(),
            service: service("helper.exe"),
            sandboxed: false,
        };
        let before = fingerprint(&wanted, &settings);
        std::fs::write(&settings, b"{}").unwrap();
        assert_eq!(fingerprint(&wanted, &settings), before);
        std::fs::write(&settings, br#"{"a":1}"#).unwrap();
        assert_ne!(fingerprint(&wanted, &settings), before);
    }

    #[test]
    fn a_log_in_use_is_shortened() {
        use std::io::Write;
        let folder = tempfile::tempdir().unwrap();
        let log = folder.path().join("service.log");
        let mut helper = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .unwrap();
        helper.write_all(&vec![b'x'; 2 << 20]).unwrap();
        rotate(&log);
        helper.write_all(b"next").unwrap();
        assert_eq!(std::fs::read(&log).unwrap(), b"next");
        let moved = folder.path().join("service.log.1");
        assert_eq!(std::fs::metadata(moved).unwrap().len(), 2 << 20);
        rotate(&log);
        assert_eq!(std::fs::read(&log).unwrap(), b"next", "small enough");
    }

    #[test]
    fn the_program_is_inside_the_module() {
        service("bin/helper.exe").validate().unwrap();
        for bad in [
            "",
            "../helper.exe",
            "/bin/helper",
            "C:/helper.exe",
            "bin\\helper.exe",
        ] {
            assert!(service(bad).validate().is_err(), "{bad}");
        }
        let mut control = service("helper");
        control.args.push("a\nb".into());
        assert!(control.validate().is_err());
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("eef.helper").join("1.0.0");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        assert_eq!(program(&root, &service("bin/helper.exe")), None, "missing");
        std::fs::write(root.join("bin").join("helper.exe"), b"").unwrap();
        assert!(program(&root, &service("bin/helper.exe")).is_some());
        std::fs::write(dir.path().join("outside.exe"), b"").unwrap();
        assert_eq!(program(&root, &service("../../outside.exe")), None);
    }

    #[test]
    fn arguments_name_the_settings_and_data() {
        let args = service("x").arguments(Path::new("s.json"), Path::new("d"));
        assert_eq!(args, ["--settings", "s.json"]);
    }

    #[test]
    fn restarts_follow_the_policy_and_back_off() {
        assert!(!restarts_after(Restart::Never, false));
        assert!(restarts_after(Restart::OnFailure, false));
        assert!(!restarts_after(Restart::OnFailure, true));
        assert!(restarts_after(Restart::Always, true));
        assert_eq!(backoff(0), Duration::from_secs(1));
        assert_eq!(backoff(3), Duration::from_secs(8));
        assert_eq!(backoff(20), MAX_BACKOFF);
    }

    #[test]
    fn helpers_offer_only_ports_on_this_pc() {
        let ok = offered_endpoint(br#"{"address":"127.0.0.1:51390"}"#);
        assert_eq!(ok, Some("127.0.0.1:51390".parse().unwrap()));
        assert!(offered_endpoint(br#"{"address":"[::1]:51390"}"#).is_some());
        for bad in [
            &br#"{"address":"192.168.1.5:51335"}"#[..],
            br#"{"address":"example.com:51335"}"#,
            br#"{"address":"127.0.0.1:0"}"#,
            br#"{"address":"127.0.0.1"}"#,
            br#"{"address":"127.0.0.1:1","priority":9}"#,
            b"not json",
        ] {
            assert_eq!(offered_endpoint(bad), None);
        }
    }

    #[test]
    fn settings_are_an_object_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        set_settings(&config, "eef.helper", &json!({"allowed_keys": ["k1"]})).unwrap();
        let saved: Value =
            serde_json::from_slice(&std::fs::read(settings_path(&config, "eef.helper")).unwrap())
                .unwrap();
        assert_eq!(saved["allowed_keys"][0], "k1");
        assert!(set_settings(&config, "eef.helper", &json!([1])).is_err());
        assert!(set_settings(&config, "../x", &json!({})).is_err());
        let big = json!({"x": "a".repeat(MAX_SETTINGS_BYTES)});
        assert!(set_settings(&config, "eef.helper", &big).is_err());
    }
}
