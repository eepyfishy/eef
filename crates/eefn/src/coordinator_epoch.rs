//! The coordinator epoch fence (docs/BACKUP-COORDINATOR.md).
//!
//! Authority to coordinate is an epoch that only grows. A coordinator sends
//! its `(coordinator_id, epoch)` when it accepts an eef node's session; the
//! node keeps the highest it has accepted, durably, and refuses a session
//! from a coordinator with a lower epoch, or from another coordinator at the
//! same epoch. Epoch 0 is how every coordinator starts and how 0.4
//! coordinators (which send none) count: while a node has only seen epoch 0
//! it accepts any of them, as before. Once an owner has taken over at a
//! higher epoch, a main coordinator that comes back with its old epoch can
//! no longer start a session, and so no work, on that node.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const FILE: &str = "coordinator-epoch.json";
/// Far above any number of takeovers; keeps arithmetic and JSON exact.
pub const MAX_EPOCH: u64 = 1 << 40;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fence {
    pub schema_version: u32,
    pub epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_id: Option<String>,
    #[serde(default)]
    pub accepted_at_ms: u64,
    /// The main coordinator holds it, not a backup.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub main: bool,
    /// Nothing is recorded until the next start (`forget`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    forgotten: bool,
}

static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub fn path_for(config: &Path) -> PathBuf {
    config.parent().unwrap_or_else(|| Path::new(".")).join(FILE)
}

/// The fence this eef node holds; none yet means epoch 0.
pub fn load(config: &Path) -> Result<Fence> {
    match std::fs::read(path_for(config)) {
        Ok(bytes) => {
            let fence: Fence =
                serde_json::from_slice(&bytes).context("coordinator epoch record is unreadable")?;
            if fence.schema_version != 1 || fence.epoch > MAX_EPOCH {
                bail!("coordinator epoch record is not valid")
            }
            Ok(fence)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Fence {
            schema_version: 1,
            ..Fence::default()
        }),
        Err(error) => Err(error.into()),
    }
}

/// Drop the fence, because this eef node leaves the network or removes a
/// backup. The coordinator it leaves may still be connected until the restart
/// that follows, so until then it cannot put its epoch back.
pub(crate) fn forget(config: &Path) -> Result<()> {
    let _guard = lock();
    let fence = Fence {
        schema_version: 1,
        forgotten: true,
        ..Fence::default()
    };
    crate::atomic_file::write(&path_for(config), &serde_json::to_vec_pretty(&fence)?)?;
    Ok(())
}

/// A new start, with no session yet: epochs are recorded again.
pub fn start(config: &Path) -> Result<()> {
    let _guard = lock();
    if load(config)?.forgotten {
        std::fs::remove_file(path_for(config))?;
    }
    Ok(())
}

/// Whether a session from `coordinator_id` at `epoch` may start, given the
/// node's fence. Pure, so the rule is testable on its own.
pub fn decide(fence: &Fence, coordinator_id: Option<&str>, epoch: u64) -> Result<bool> {
    if epoch > MAX_EPOCH {
        bail!("coordinator epoch is out of range")
    }
    if epoch < fence.epoch {
        bail!(
            "coordinator {} is at epoch {epoch}, but {} took over at epoch {}; it is fenced off on this eef node",
            coordinator_id.unwrap_or("(unnamed)"),
            fence
                .coordinator_id
                .as_deref()
                .unwrap_or("another coordinator"),
            fence.epoch
        )
    }
    if epoch == fence.epoch {
        if epoch == 0 {
            return Ok(false);
        }
        if fence.coordinator_id.as_deref() != coordinator_id {
            bail!(
                "coordinator {} claims epoch {epoch}, which {} already holds on this eef node",
                coordinator_id.unwrap_or("(unnamed)"),
                fence
                    .coordinator_id
                    .as_deref()
                    .unwrap_or("another coordinator")
            )
        }
        return Ok(false);
    }
    if epoch > 0 && coordinator_id.is_none() {
        bail!("a coordinator above epoch 0 must name itself")
    }
    Ok(true)
}

/// While the main holds the epoch, a backup with a lower one may stand in.
fn stands_in(fence: &Fence, epoch: u64, backup: bool) -> bool {
    backup && fence.main && epoch < fence.epoch
}

/// Whether `admit` would accept this coordinator now. Records nothing.
pub fn usable(fence: &Fence, coordinator_id: Option<&str>, epoch: u64, backup: bool) -> bool {
    stands_in(fence, epoch, backup) || decide(fence, coordinator_id, epoch).is_ok()
}

/// Check a coordinator's session offer and record a higher epoch before
/// the session is used. Errors refuse the session.
///
/// While the main holds the epoch, a backup with a lower one may still stand
/// in, as before any takeover: this eef node asks it only while the main
/// cannot be used, and leaves it once the main is back. That is not recorded.
pub fn admit(
    config: &Path,
    coordinator_id: Option<&str>,
    epoch: u64,
    backup: bool,
) -> Result<Fence> {
    let _guard = lock();
    let mut fence = load(config)?;
    if fence.forgotten || stands_in(&fence, epoch, backup) {
        return Ok(fence);
    }
    if !decide(&fence, coordinator_id, epoch)? {
        // Recorded before this was kept.
        if epoch > 0 && !backup && !fence.main {
            fence.main = true;
            crate::atomic_file::write(&path_for(config), &serde_json::to_vec_pretty(&fence)?)?;
        }
        return Ok(fence);
    }
    if let Some(id) = coordinator_id {
        crate::network::validate_remote_node_id(id).context("invalid coordinator id")?;
    }
    let fence = Fence {
        schema_version: 1,
        epoch,
        coordinator_id: coordinator_id.map(str::to_owned),
        accepted_at_ms: crate::protocol::now_ms(),
        main: !backup,
        forgotten: false,
    };
    crate::atomic_file::write(&path_for(config), &serde_json::to_vec_pretty(&fence)?)?;
    Ok(fence)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admit(config: &Path, id: Option<&str>, epoch: u64) -> Result<Fence> {
        super::admit(config, id, epoch, id == Some("ideapad"))
    }

    #[test]
    fn a_backup_stands_in_again_after_a_handback() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let backup = |id, epoch| super::admit(&config, Some(id), epoch, true);
        // While a backup is in charge, neither the main nor another backup.
        backup("spare", 1).unwrap();
        assert!(admit(&config, Some("main"), 0).is_err());
        assert!(backup("other", 0).is_err());
        // Handed back: any backup may stand in, and the epoch stays.
        admit(&config, Some("main"), 2).unwrap();
        for (id, epoch) in [("spare", 1), ("other", 0)] {
            assert_eq!(backup(id, epoch).unwrap().epoch, 2);
        }
        assert_eq!(
            load(&config).unwrap().coordinator_id.as_deref(),
            Some("main")
        );
        assert!(backup("spare", 2).is_err(), "the main holds that one");
        let fence = load(&config).unwrap();
        assert!(usable(&fence, Some("spare"), 1, true) && !usable(&fence, Some("spare"), 1, false));
        // It takes over again while it stands in.
        assert_eq!(backup("spare", 3).unwrap().epoch, 3);
        assert!(backup("other", 0).is_err());
        assert!(!usable(&load(&config).unwrap(), Some("other"), 0, true));
        assert!(admit(&config, Some("main"), 2).is_err());
    }

    #[test]
    fn epoch_zero_behaves_like_before_and_a_takeover_fences_the_old_main() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        assert_eq!(load(&config).unwrap().epoch, 0);
        // 0.4 coordinators send nothing; any of them is accepted at epoch 0.
        admit(&config, None, 0).unwrap();
        admit(&config, Some("gigabyte"), 0).unwrap();
        admit(&config, Some("ideapad"), 0).unwrap();
        assert!(!path_for(&config).exists(), "nothing recorded at epoch 0");
        // The owner takes over on the standby.
        let fence = admit(&config, Some("ideapad"), 1).unwrap();
        assert_eq!(
            (fence.epoch, fence.coordinator_id.as_deref()),
            (1, Some("ideapad"))
        );
        admit(&config, Some("ideapad"), 1).unwrap();
        // The main comes back with its old epoch: refused, durably.
        for (id, epoch) in [(Some("gigabyte"), 0), (None, 0), (Some("gigabyte"), 1)] {
            assert!(admit(&config, id, epoch).is_err(), "{id:?} {epoch}");
        }
        assert_eq!(load(&config).unwrap().epoch, 1);
        // Handback is another takeover, on the main.
        admit(&config, Some("gigabyte"), 2).unwrap();
        assert!(super::admit(&config, Some("old"), 1, false).is_err());
        assert!(admit(&config, None, 3).is_err(), "unnamed above 0");
        assert!(admit(&config, Some("x"), MAX_EPOCH + 1).is_err());
        // Leaving that coordinator, which is connected until the restart.
        admit(&config, Some("ideapad"), MAX_EPOCH).unwrap();
        forget(&config).unwrap();
        admit(&config, Some("ideapad"), MAX_EPOCH).unwrap();
        start(&config).unwrap();
        admit(&config, Some("gigabyte"), 0).unwrap();
        admit(&config, Some("gigabyte"), 1).unwrap();
        start(&config).unwrap();
        assert_eq!(load(&config).unwrap().epoch, 1, "kept by a normal start");
    }
}
