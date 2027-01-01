//! Which backup coordinators this main one accepts, and which goes first
//! (docs/BACKUP-COORDINATOR.md), kept in `data/backups.json`.
//!
//! A backup that keeps this one's setup asks for it every minute through the
//! eef node on its PC, and is on this list from then on. The answer tells it
//! whether it may stand in and its priority. Only the owner changes that.
use crate::follow_main::Standing;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

pub const MAX_BACKUPS: usize = 32;
/// Of the first one. The next is one lower, and all are above a backup that
/// follows nobody and has its own (eefn::backup::PRIORITY).
const FIRST: i32 = 1000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    /// The eef node on the backup's PC, which asked for it.
    node_id: String,
    coordinator_id: String,
    on: bool,
    /// It shows what this one shows. It can change nothing here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    see: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    schema_version: u32,
    /// The one that goes first in front.
    backups: Vec<Entry>,
}

impl Saved {
    fn validate(&self) -> Result<()> {
        ensure!(self.schema_version == 1, "unknown list of backups");
        ensure!(self.backups.len() <= MAX_BACKUPS, "too many backups");
        for (index, entry) in self.backups.iter().enumerate() {
            eefn::network::validate_remote_node_id(&entry.node_id)?;
            eefn::network::validate_node_id(&entry.coordinator_id)?;
            ensure!(
                self.backups[..index]
                    .iter()
                    .all(|other| other.node_id != entry.node_id),
                "a backup is listed twice"
            );
        }
        Ok(())
    }
}

/// A change from `eef coordinator backups` or the API.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub schema_version: u32,
    pub node_id: String,
    /// Whether it may stand in.
    #[serde(default)]
    pub on: Option<bool>,
    /// Whether it may see what this coordinator shows.
    #[serde(default)]
    pub see: Option<bool>,
    /// Its new place, 1 for the first.
    #[serde(default)]
    pub place: Option<usize>,
}

pub struct Backups {
    path: PathBuf,
    /// When each last asked, since this coordinator started.
    asked: Mutex<BTreeMap<String, u64>>,
}

impl Backups {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            asked: Mutex::default(),
        }
    }

    fn read(&self) -> Result<Saved> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let saved: Saved = serde_json::from_slice(&bytes)?;
                saved.validate()?;
                Ok(saved)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Saved {
                schema_version: 1,
                backups: Vec::new(),
            }),
            Err(error) => Err(error.into()),
        }
    }

    fn write(&self, saved: &Saved) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        eefn::atomic_file::write(&self.path, &serde_json::to_vec_pretty(saved)?)?;
        Ok(())
    }

    /// The backup beside `node` asked: put it on the list if it is new, last,
    /// and say what it may do. `own` tells which nodes still are the owner's.
    pub fn asked(
        &self,
        node: &str,
        coordinator: &str,
        own: impl Fn(&str) -> bool,
        now_ms: u64,
    ) -> Result<Standing> {
        eefn::network::validate_node_id(coordinator)?;
        let mut asked = self.asked.lock().unwrap_or_else(|p| p.into_inner());
        let mut saved = self.read()?;
        let before = saved.clone();
        saved.backups.retain(|entry| own(&entry.node_id));
        match saved.backups.iter_mut().find(|entry| entry.node_id == node) {
            Some(entry) => entry.coordinator_id = coordinator.to_owned(),
            None => {
                ensure!(saved.backups.len() < MAX_BACKUPS, "too many backups");
                saved.backups.push(Entry {
                    node_id: node.to_owned(),
                    coordinator_id: coordinator.to_owned(),
                    on: true,
                    see: false,
                });
            }
        }
        if saved != before {
            self.write(&saved)?;
        }
        asked.retain(|id, _| saved.backups.iter().any(|entry| entry.node_id == *id));
        asked.insert(node.to_owned(), now_ms);
        let place = saved
            .backups
            .iter()
            .position(|entry| entry.node_id == node)
            .context("not on the list")?;
        Ok(Standing {
            on: saved.backups[place].on,
            see: saved.backups[place].see,
            priority: priority(place),
        })
    }

    pub fn change(&self, change: &Change) -> Result<()> {
        ensure!(change.schema_version == 1, "unsupported change of a backup");
        ensure!(
            change.on.is_some() || change.place.is_some() || change.see.is_some(),
            "say whether it may stand in or see this network, or its place"
        );
        let _guard = self.asked.lock().unwrap_or_else(|p| p.into_inner());
        let mut saved = self.read()?;
        let at = saved
            .backups
            .iter()
            .position(|entry| entry.node_id == change.node_id)
            .context("that eef node has no backup coordinator that keeps this one's setup")?;
        if let Some(on) = change.on {
            saved.backups[at].on = on;
        }
        if let Some(see) = change.see {
            saved.backups[at].see = see;
        }
        if let Some(place) = change.place {
            ensure!(
                (1..=saved.backups.len()).contains(&place),
                "its place is 1 to {}",
                saved.backups.len()
            );
            let entry = saved.backups.remove(at);
            saved.backups.insert(place - 1, entry);
        }
        self.write(&saved)
    }

    /// The backup beside this eef node, when it asked within the last minutes.
    pub fn in_touch(&self, node: &str, now_ms: u64) -> Result<Option<String>> {
        let asked = self.asked.lock().unwrap_or_else(|p| p.into_inner());
        let recent = asked
            .get(node)
            .is_some_and(|at| now_ms.saturating_sub(*at) < 3 * 60_000);
        let backups = self.read()?.backups;
        let found = backups.into_iter().find(|entry| entry.node_id == node);
        Ok(found.filter(|_| recent).map(|entry| entry.coordinator_id))
    }

    /// This coordinator is not the main any more.
    pub(crate) fn forget(&self) -> Result<()> {
        let _guard = self.asked.lock().unwrap_or_else(|p| p.into_inner());
        self.write(&Saved {
            schema_version: 1,
            backups: Vec::new(),
        })
    }

    /// Whether the owner lets this backup see what this coordinator shows.
    pub fn may_see(&self, node: &str, coordinator: &str) -> Result<bool> {
        Ok(self
            .read()?
            .backups
            .iter()
            .any(|entry| entry.node_id == node && entry.coordinator_id == coordinator && entry.see))
    }

    pub fn status(&self) -> Result<Value> {
        let asked = self.asked.lock().unwrap_or_else(|p| p.into_inner());
        let backups: Vec<_> = self
            .read()?
            .backups
            .iter()
            .enumerate()
            .map(|(place, entry)| {
                json!({"node_id":entry.node_id,"coordinator_id":entry.coordinator_id,
                    "on":entry.on,"see":entry.see,"place":place + 1,"asked_ms":asked.get(&entry.node_id)})
            })
            .collect();
        Ok(json!({"schema_version":1,"backups":backups,
            "note":"Backup coordinators that keep this one's setup, the one that goes first in front. A change reaches each within a minute."}))
    }
}

fn priority(place: usize) -> i32 {
    FIRST - i32::try_from(place).unwrap_or(FIRST)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(node: &str, on: Option<bool>, place: Option<usize>) -> Change {
        Change {
            schema_version: 1,
            node_id: node.into(),
            on,
            see: None,
            place,
        }
    }

    #[test]
    fn the_owner_chooses_who_stands_in_and_who_goes_first() {
        let dir = tempfile::tempdir().unwrap();
        let backups = Backups::new(dir.path().join("data").join("backups.json"));
        assert_eq!(backups.status().unwrap()["backups"], json!([]));
        assert!(
            backups
                .change(&change("laptop", Some(false), None))
                .is_err()
        );
        let all = |_: &str| true;
        let first = backups.asked("laptop", "eef-laptop", all, 5).unwrap();
        let second = backups.asked("server", "eef-server", all, 6).unwrap();
        assert!(first.on && second.on && first.priority > second.priority);
        assert!(second.priority > eefn::backup::PRIORITY);

        backups.change(&change("server", None, Some(1))).unwrap();
        backups
            .change(&change("laptop", Some(false), None))
            .unwrap();
        let first = backups.asked("server", "eef-server", all, 7).unwrap();
        let second = backups.asked("laptop", "eef-laptop", all, 8).unwrap();
        assert!(first.on && !second.on && first.priority > second.priority);
        let shown = backups.status().unwrap();
        assert_eq!(shown["backups"][0]["node_id"], "server");
        assert_eq!(shown["backups"][1]["asked_ms"], 8);
        assert_eq!(shown["backups"][1]["on"], false);

        // To see this network is a choice of its own, and off at first.
        assert!(!backups.may_see("server", "eef-server").unwrap());
        let see = Change {
            see: Some(true),
            ..change("server", None, None)
        };
        backups.change(&see).unwrap();
        assert!(backups.may_see("server", "eef-server").unwrap());
        assert!(!backups.may_see("server", "eef-other").unwrap());
        assert!(!backups.may_see("laptop", "eef-laptop").unwrap());

        for wrong in [
            change("server", None, None),
            change("server", None, Some(0)),
            change("server", None, Some(3)),
            change("nobody", Some(true), None),
        ] {
            assert!(backups.change(&wrong).is_err());
        }

        // One that is no longer the owner's goes when the next one asks.
        backups
            .asked("laptop", "eef-laptop", |id| id == "laptop", 9)
            .unwrap();
        let shown = backups.status().unwrap();
        assert_eq!(shown["backups"].as_array().unwrap().len(), 1);
        assert_eq!(shown["backups"][0]["on"], false, "the choice stays");
    }
}
