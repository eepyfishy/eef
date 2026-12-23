//! Dev mode (docs/DEV-MODE.md): one switch per PC, off by default, that lets
//! this PC take test builds and nightly builds as well as stable ones.
//!
//! Like the bypass (crate::bypass) it is turned on only at this PC, and kept
//! in its own file beside the config, so no settings change, proposal or
//! restored backup from another PC carries it. With it off, updates are
//! stable-only exactly as before.
//!
//! What it changes is only which feeds this PC reads: eef's own test feed is
//! read too, and a newer build there is offered like a stable one. A test
//! feed is taken only when it is signed with one of the test keys built into
//! this eef (crate::release_signing::check_test), never with a release key.
//! The update policy (off, prompt or auto) and every other update check stay.

use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const FILE: &str = "dev-mode.json";
const SCHEMA: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::Subcommand)]
pub enum Action {
    /// Whether it is on, and which updates this PC takes.
    Show,
    /// Also take test builds and nightly builds of eef.
    On,
    /// Take stable releases only.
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

/// Turn it on or off, and list the change with this PC's settings changes.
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
    ensure!(enabled(config) == on, "the dev mode switch was not saved");
    let logged = crate::remote_requests::log(
        config,
        crate::remote_requests::Logged {
            at_ms: now_ms,
            action: "dev_mode".into(),
            summary: format!(
                "dev mode turned {} at this PC",
                if on { "on" } else { "off" }
            ),
            how: "here".into(),
            applied: true,
            error: None,
        },
    );
    if let Err(error) = logged {
        tracing::warn!(%error, "could not log the dev mode change");
    }
    Ok(true)
}

pub fn report(config: &Path) -> Value {
    let since = since(config);
    let test_keys = crate::release_signing::Keys::built_in_test()
        .map(|keys| keys.len())
        .unwrap_or(0);
    json!({"schema_version":1,"report_type":"dev_mode","enabled":since.is_some(),"since_ms":since,
        "takes":if since.is_some() {"stable, test and nightly builds"} else {"stable releases only"},
        "test_feed_ready":test_keys > 0,
        "note":(since.is_some() && test_keys == 0)
            .then_some("This eef has no key for test builds yet, so it can't take any until a build that has one is installed."),
        "keeps":KEEPS})
}

/// What stays as it is. The apps show these as they are.
pub const KEEPS: &[&str] = &[
    "Your update setting (off, ask first or automatic) still decides whether anything installs.",
    "Test builds must be signed with eef's test key; a feed anyone else sets up can't offer one.",
    "Turning it off doesn't go back to an older version: this PC stays on what it has until a newer stable release comes out.",
];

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
        assert_eq!(report(&config)["enabled"], true);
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
}
