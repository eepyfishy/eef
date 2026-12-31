//! What each eef node last said of itself, so that one that is offline is
//! still listed with its last values after eef restarts. In
//! `data/last-seen.json`, only on this PC, and only for nodes that may join.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;

const MAX_NODES: usize = 256;
/// A node's own words are bounded already; this is only for a damaged file.
const MAX_BYTES: u64 = 16 << 20;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub node: Value,
    #[serde(default)]
    pub history: Vec<crate::node_trust::UsageSample>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    schema_version: u32,
    nodes: BTreeMap<String, Seen>,
}

pub struct Store {
    path: PathBuf,
    /// Nodes that were removed from the network, as of this start.
    removed: BTreeSet<String>,
    /// What is in the file.
    nodes: Mutex<BTreeMap<String, Seen>>,
}

/// The parts of a listed node that are worth keeping.
fn kept(device: &Value) -> Option<(String, Value)> {
    let id = device["node_id"].as_str()?;
    // Right after it connected it has not said anything yet.
    device["telemetry"].as_object()?;
    let parts = ["node_id", "node_name", "last_seen_ms", "specs", "telemetry"];
    let parts = parts.map(|part| (part.to_owned(), device[part].clone()));
    Some((id.into(), Value::Object(parts.into_iter().collect())))
}

impl Store {
    pub fn new(path: PathBuf, removed: BTreeSet<String>) -> Self {
        Self {
            path,
            removed,
            nodes: Mutex::default(),
        }
    }

    /// The nodes of the last run that may still join.
    pub fn load(&self, known: &BTreeSet<String>) -> Result<BTreeMap<String, Seen>> {
        let size = match std::fs::metadata(&self.path) {
            Ok(file) => file.len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(BTreeMap::new());
            }
            Err(error) => return Err(error.into()),
        };
        ensure!(size <= MAX_BYTES, "the file is too large");
        let mut saved: Saved = serde_json::from_slice(&std::fs::read(&self.path)?)?;
        ensure!(saved.schema_version == 1, "it is from another version");
        saved.nodes.retain(|id, seen| {
            known.contains(id)
                && !self.removed.contains(id)
                && seen.node["node_id"] == json!(id)
                && kept(&seen.node).is_some()
        });
        *self.nodes.lock().unwrap_or_else(|p| p.into_inner()) = saved.nodes.clone();
        Ok(saved.nodes)
    }

    /// Keep what the listed nodes say now. Nodes that may no longer join go.
    pub fn save(
        &self,
        devices: &[Value],
        known: &BTreeSet<String>,
        history: impl Fn(&str) -> Vec<crate::node_trust::UsageSample>,
    ) -> Result<()> {
        let mut nodes = self.nodes.lock().unwrap_or_else(|p| p.into_inner());
        let mut next = nodes.clone();
        for (id, node) in devices.iter().filter_map(kept) {
            let history = history(&id);
            next.insert(id, Seen { node, history });
        }
        next.retain(|id, _| known.contains(id) && !self.removed.contains(id));
        while next.len() > MAX_NODES {
            next.pop_last();
        }
        if next == *nodes {
            return Ok(());
        }
        let saved = Saved {
            schema_version: 1,
            nodes: next,
        };
        eefn::atomic_file::write(&self.path, &serde_json::to_vec(&saved)?)?;
        *nodes = saved.nodes;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offline_node_keeps_its_last_values_until_it_may_no_longer_join() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("last-seen.json");
        let known = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<BTreeSet<_>>();
        let device = |id: &str, cpu: f64| {
            json!({"node_id":id,"node_name":"Desk","name":"My desk","last_seen_ms":5,
                "connected":true,"capabilities":["system.info"],"telemetry":{"cpu":cpu}})
        };
        let points = |_: &str| vec![(1, Some(2.0), None, None, None)];
        let open = |removed: &[&str]| Store::new(path.clone(), known(removed));
        let store = open(&[]);
        let both = known(&["one", "two"]);
        assert!(store.load(&both).unwrap().is_empty());
        let now = [device("one", 0.5), device("two", 0.1), device("guest", 0.1)];
        store.save(&now, &both, points).unwrap();
        // It connected again and has not said anything yet.
        let quiet = json!({"node_id":"one","node_name":"Desk","connected":true});
        store.save(&[quiet], &both, points).unwrap();
        let read = open(&[]).load(&both).unwrap();
        assert_eq!(read.keys().collect::<Vec<_>>(), ["one", "two"]);
        assert_eq!(read["one"].node["telemetry"]["cpu"], 0.5);
        assert_eq!(read["one"].history.len(), 1);
        assert!(read["one"].node.get("capabilities").is_none());
        // Removed from the network, though its name is still known.
        let after = open(&["one"]);
        assert_eq!(
            after.load(&both).unwrap().keys().collect::<Vec<_>>(),
            ["two"]
        );
        let now = [device("one", 0.7), device("two", 0.2)];
        after.save(&now, &both, points).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("\"one\""));
        std::fs::write(&path, "{").unwrap();
        assert!(open(&[]).load(&both).is_err());
    }
}
