//! "Bypass everything" (docs/BYPASS.md): one switch, off by default, that
//! makes this eef node skip its own permission questions and limits.
//!
//! It is turned on only at this PC: `eefn bypass on` or the eef node app. It
//! is kept in its own file beside the config, never in the config itself, so
//! no settings change, proposal or restored backup from another PC carries
//! it. The settings underneath are left as they are and count again as soon
//! as it is off.
//!
//! Who may talk to this eef node does not change: pairing, TLS, credentials
//! and the coordinator's own approval of work stay, and so do Stop and the
//! logs.

use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const FILE: &str = "bypass.json";
const SCHEMA: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::Subcommand)]
pub enum Action {
    /// Whether it is on, what it skips and what it leaves alone.
    Show,
    /// Skip every permission question and limit of this eef node.
    On,
    /// Follow the saved permissions and settings again.
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    schema_version: u32,
    enabled: bool,
    since_ms: u64,
}

pub fn path(config: &Path) -> PathBuf {
    config.with_file_name(FILE)
}

/// Since when it is on. Anything but a readable, current file means off.
pub fn since(config: &Path) -> Option<u64> {
    let saved: Saved = serde_json::from_slice(&std::fs::read(path(config)).ok()?).ok()?;
    (saved.schema_version == SCHEMA && saved.enabled).then_some(saved.since_ms)
}

pub fn enabled(config: &Path) -> bool {
    since(config).is_some()
}

/// Turn it on or off, and list the change with this PC's remote changes.
/// Returns whether anything changed.
pub fn set(config: &Path, on: bool, now_ms: u64) -> Result<bool> {
    if enabled(config) == on {
        return Ok(false);
    }
    let file = path(config);
    if on {
        crate::atomic_file::write(
            &file,
            &serde_json::to_vec_pretty(&Saved {
                schema_version: SCHEMA,
                enabled: true,
                since_ms: now_ms,
            })?,
        )?;
    } else {
        std::fs::remove_file(&file)?;
    }
    ensure!(enabled(config) == on, "the bypass switch was not saved");
    let logged = crate::remote_requests::log(
        config,
        crate::remote_requests::Logged {
            at_ms: now_ms,
            action: "bypass".into(),
            summary: format!("bypass turned {} at this PC", if on { "on" } else { "off" }),
            how: "here".into(),
            applied: true,
            error: None,
        },
    );
    if let Err(error) = logged {
        tracing::warn!(%error, "could not log the bypass change");
    }
    Ok(true)
}

/// What it skips today. The app shows these as they are, so each one has to
/// match the code.
pub const SKIPS: &[&str] = &[
    "Files, programs, web requests, camera, microphone, screen, sound, mouse and keyboard are allowed, in every folder and for every program and address.",
    "Modules: they install without a SHA-256 and get full access to this PC without the warning, Python plugins run outside the sandbox, and the coordinator can turn modules on and off without asking.",
    "Modules on this PC, such as eve, can look at the screen, look through the camera and listen without being allowed to one by one, unless you turned that off for one of them.",
    "Changes to this PC's settings from the coordinator apply without asking.",
    "Restarting this PC, ending a program and controlling the mouse and keyboard don't ask first.",
    "Updates sent by the coordinator are installed without a separate permission.",
];

/// What stays as it is.
pub const KEEPS: &[&str] = &[
    "Only the network this PC is paired with can use it. If that is someone else's network, its owner gets all of this too.",
    "What a friend's PC asks for still needs the network owner's approval first.",
    "Stop still stops work, and the logs still record it.",
    "Permission and automatic-repair settings from other nodes still follow the normal rules, because they would stay after you turn this off.",
    "Windows itself, its administrator questions included, and eef's own size and time limits for one job.",
    "Things that need setting up first, such as always-on listening, speech to text and direct streams between PCs.",
];

pub fn report(config: &Path) -> Value {
    let since = since(config);
    json!({"report_type":"bypass","enabled":since.is_some(),"since_ms":since,"restart_needed":false,
        "skips":SKIPS,"keeps":KEEPS})
}

/// Settings changes that would outlast the bypass: what other PCs may do
/// here once it is off. They keep following this PC's remote-settings mode.
pub fn outlasts(action: &str, params: &Value) -> bool {
    match action {
        "permission_command" | "repair_setup_policy" => true,
        "save" => params
            .get("config")
            .unwrap_or(params)
            .get("permissions")
            .is_some(),
        _ => false,
    }
}

/// The applied permissions with every question and scope answered "yes".
/// Features that need setting up first (speech to text, direct streams,
/// interpreter sharing) stay as they are.
pub fn open(policy: &crate::NodePolicy) -> crate::NodePolicy {
    let mut open = policy.clone();
    open.full_access = [
        "filesystem.read",
        "filesystem.write",
        "process.exec",
        "application.control",
        "http.request",
        "network.wol",
    ]
    .map(String::from)
    .to_vec();
    open.remote_updates = true;
    open.filesystem.read = true;
    open.filesystem.write = true;
    open.process.enabled = true;
    open.applications.enabled = true;
    open.http.enabled = true;
    open.http.allow_private_networks = true;
    open.wake_on_lan.enabled = true;
    open.media = crate::engine::MediaPolicy {
        microphone: true,
        audio_output: true,
        tts: true,
        camera: true,
        screen_capture: true,
        input_control: true,
    };
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_off_by_default_and_anything_unreadable_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        assert!(!enabled(&config));
        assert!(!set(&config, false, 1).unwrap());
        assert!(set(&config, true, 5).unwrap());
        assert!(!set(&config, true, 6).unwrap());
        assert_eq!(report(&config)["since_ms"], 5);
        for bad in [
            &b"{"[..],
            br#"{"schema_version":2,"enabled":true,"since_ms":1}"#,
            br#"{"schema_version":1,"enabled":true,"since_ms":1,"x":1}"#,
            br#"{"schema_version":1,"enabled":false,"since_ms":1}"#,
        ] {
            std::fs::write(path(&config), bad).unwrap();
            assert!(!enabled(&config));
        }
        assert!(set(&config, true, 7).unwrap());
        assert!(set(&config, false, 8).unwrap());
        assert!(!path(&config).exists());
        let log = crate::remote_requests::history(&config).unwrap();
        assert_eq!(log.len(), 3);
        assert!(log[0].summary.contains("off") && log[0].how == "here");
    }

    #[test]
    fn changes_that_would_outlast_it_are_told_apart() {
        assert!(outlasts("permission_command", &json!({})));
        assert!(outlasts("save", &json!({"config":{"permissions":{}}})));
        assert!(outlasts("save", &json!({"permissions":{}})));
        assert!(!outlasts("save", &json!({"config":{"name":"x"}})));
        assert!(!outlasts("modules", &json!({"list":{}})));
    }
}
