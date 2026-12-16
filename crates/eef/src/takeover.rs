//! Manual takeover by a backup coordinator (docs/BACKUP-COORDINATOR.md).
//!
//! The coordinator's epoch is kept in its data folder. A takeover, which only
//! the owner starts, moves it above every epoch the eef nodes have reported,
//! so they accept this coordinator and fence off the one before it
//! (eefn::coordinator_epoch). Handing back is a takeover on the main.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub schema_version: u32,
    pub epoch: u64,
    #[serde(default)]
    pub took_over_at_ms: u64,
}

pub struct Epoch {
    path: PathBuf,
}

impl Epoch {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn load(&self) -> Result<Record> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let record: Record = serde_json::from_slice(&bytes)
                    .context("coordinator epoch file is unreadable")?;
                if record.schema_version != 1 || record.epoch > eefn::coordinator_epoch::MAX_EPOCH
                {
                    bail!("coordinator epoch file is not valid")
                }
                Ok(record)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Record {
                schema_version: 1,
                ..Record::default()
            }),
            Err(error) => Err(error.into()),
        }
    }

    /// Take over: one above both this coordinator's epoch and the highest
    /// an eef node reported. `expected` must be the epoch the owner was
    /// shown, so a takeover never acts on a state the owner did not see.
    pub fn take_over(&self, expected: u64, seen: u64, now_ms: u64) -> Result<Record> {
        let current = self.load()?;
        if current.epoch != expected {
            bail!(
                "this coordinator is at epoch {}, not {expected}; check the status again",
                current.epoch
            )
        }
        let epoch = current.epoch.max(seen) + 1;
        if epoch > eefn::coordinator_epoch::MAX_EPOCH {
            bail!("coordinator epoch is out of range")
        }
        let record = Record {
            schema_version: 1,
            epoch,
            took_over_at_ms: now_ms,
        };
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        eefn::atomic_file::write(&self.path, &serde_json::to_vec_pretty(&record)?)?;
        Ok(record)
    }
}

/// The status shown to the owner.
pub fn status(coordinator_id: &str, own: &Record, seen: u64) -> serde_json::Value {
    let superseded = seen > own.epoch;
    serde_json::json!({"schema_version":1,"coordinator_id":coordinator_id,
        "epoch":own.epoch,"epoch_seen":seen,"superseded":superseded,
        "took_over_at_ms":(own.took_over_at_ms > 0).then_some(own.took_over_at_ms),
        "note": if superseded {
            "An eef node holds a higher epoch: another coordinator took over, and eef nodes that know it refuse this one. Take over again here to hand back."
        } else {
            "Take over only when the other coordinator is down; eef nodes that connect here then refuse the other one."
        }})
}

pub fn default_path(data: &Path) -> PathBuf {
    data.join("coordinator-epoch.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeover_goes_above_every_reported_epoch_and_needs_the_shown_one() {
        let dir = tempfile::tempdir().unwrap();
        let epoch = Epoch::new(default_path(dir.path()));
        assert_eq!(epoch.load().unwrap().epoch, 0);
        assert!(epoch.take_over(3, 0, 1).is_err(), "not the shown epoch");
        assert_eq!(epoch.take_over(0, 0, 1).unwrap().epoch, 1);
        // Another coordinator went to 4 meanwhile; handing back goes above it.
        assert_eq!(epoch.take_over(1, 4, 2).unwrap().epoch, 5);
        assert_eq!(epoch.load().unwrap().epoch, 5);
        let shown = status("gigabyte", &epoch.load().unwrap(), 6);
        assert_eq!(shown["superseded"], true);
    }
}
