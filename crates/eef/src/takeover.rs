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

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Record> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let record: Record = serde_json::from_slice(&bytes)
                    .context("coordinator epoch file is unreadable")?;
                if record.schema_version != 1 || record.epoch > eefn::coordinator_epoch::MAX_EPOCH {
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

/// Automatic takeover on a standby (off unless the owner turns it on with
/// `coordinator.auto_takeover`). The witnesses are eef nodes the owner names.
/// An eef node connects to the highest-priority coordinator it can reach, so
/// one that has stayed connected to this standby for the delay cannot reach
/// the main. A strict majority of the named witnesses doing so is the
/// agreement; with two PCs that means both, so a lost link alone never
/// triggers it. It acts only while no eef node has reported an epoch below
/// this coordinator's, so it takes over once per outage.
pub fn should_take_over(
    witnesses: &[String],
    connected_since_ms: &std::collections::HashMap<String, u64>,
    own_epoch: u64,
    epoch_seen: u64,
    delay_ms: u64,
    now_ms: u64,
) -> bool {
    if witnesses.is_empty() || own_epoch > epoch_seen {
        return false;
    }
    let agreeing = witnesses
        .iter()
        .filter(|id| {
            connected_since_ms
                .get(*id)
                .is_some_and(|since| now_ms.saturating_sub(*since) >= delay_ms)
        })
        .count();
    agreeing * 2 > witnesses.len()
}

/// Parts of an owner's setup a standby keeps a read-only copy of. Never
/// credentials, keys or the network secret: each standby is paired itself.
pub const SNAPSHOT_PARTS: &[&str] = &[
    "nodes",
    "principals",
    "standing_grants",
    "scheduling",
    "discovery",
];
pub const MAX_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;

/// A read-only copy of another coordinator's setup, as the owner brought it
/// to this standby (`eef coordinator snapshot export|import`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub schema_version: u32,
    pub coordinator_id: String,
    pub epoch: u64,
    pub taken_at_ms: u64,
    pub parts: serde_json::Map<String, serde_json::Value>,
}

impl Snapshot {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1 {
            bail!("unsupported coordinator snapshot")
        }
        eefn::network::validate_node_id(&self.coordinator_id)?;
        if let Some(part) = self
            .parts
            .keys()
            .find(|part| !SNAPSHOT_PARTS.contains(&part.as_str()))
        {
            bail!("a coordinator snapshot cannot hold {part}")
        }
        let text = serde_json::to_string(&self.parts)?.to_ascii_lowercase();
        for secret in [
            "\"psk\"",
            "private_key",
            "\"secret\"",
            "\"password\"",
            "\"token\"",
        ] {
            if text.contains(secret) {
                bail!("a coordinator snapshot never holds credentials")
            }
        }
        Ok(())
    }

    /// Keep it beside this coordinator's epoch; a newer copy replaces it.
    pub fn store(&self, path: &Path, own_id: &str) -> Result<()> {
        self.validate()?;
        if self.coordinator_id == own_id {
            bail!("this snapshot is this coordinator's own")
        }
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            bail!("coordinator snapshot is too large")
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        eefn::atomic_file::write(path, &bytes)?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Option<Self>> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let snapshot: Self = serde_json::from_slice(&bytes)?;
                snapshot.validate()?;
                Ok(Some(snapshot))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

pub fn snapshot_path(epoch_file: &Path) -> PathBuf {
    epoch_file.with_file_name("standby-snapshot.json")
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
        let witnesses = vec!["gigabyte".to_owned(), "ideapad".to_owned()];
        let mut since = std::collections::HashMap::from([("ideapad".to_owned(), 0)]);
        assert!(
            !should_take_over(&witnesses, &since, 0, 0, 60_000, 120_000),
            "1 of 2"
        );
        since.insert("gigabyte".into(), 100_000);
        assert!(
            !should_take_over(&witnesses, &since, 0, 0, 60_000, 120_000),
            "too recent"
        );
        assert!(should_take_over(&witnesses, &since, 0, 0, 60_000, 160_000));
        assert!(
            !should_take_over(&witnesses, &since, 1, 0, 60_000, 160_000),
            "once"
        );
        assert!(
            should_take_over(&witnesses, &since, 1, 2, 60_000, 160_000),
            "next outage"
        );
        assert!(!should_take_over(&[], &since, 0, 0, 0, 160_000));
        let path = snapshot_path(&default_path(dir.path()));
        let mut parts = serde_json::Map::new();
        parts.insert("nodes".into(), serde_json::json!({"nodes":[]}));
        let copy = Snapshot {
            schema_version: 1,
            coordinator_id: "eef-gigabyte".into(),
            epoch: 0,
            taken_at_ms: 1,
            parts,
        };
        assert!(copy.store(&path, "eef-gigabyte").is_err(), "own copy");
        copy.store(&path, "eef-ideapad").unwrap();
        assert_eq!(Snapshot::load(&path).unwrap(), Some(copy.clone()));
        let mut secret = copy.clone();
        secret
            .parts
            .insert("nodes".into(), serde_json::json!({"psk":"x"}));
        assert!(secret.store(&path, "eef-ideapad").is_err());
        let mut other = copy;
        other
            .parts
            .insert("credentials".into(), serde_json::json!({}));
        assert!(other.validate().is_err());
        assert_eq!(shown["superseded"], true);
    }
}
