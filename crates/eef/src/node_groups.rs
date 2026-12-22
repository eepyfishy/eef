//! Node groups and presets (docs/NODE-GROUPS.md). The coordinator keeps
//! `data/node-groups.json`: network defaults, named groups of eef nodes, and
//! per-node overrides. A preset holds notice settings and busy limits only;
//! it never grants a permission, names a file, or changes a remote-settings
//! mode. Applying sends each eef node the merged result (network defaults,
//! then its groups in id order, then its own override) as ordinary
//! `node.configure` requests, so each PC's remote settings mode still decides.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const MAX_GROUPS: usize = 64;
pub const MAX_MEMBERS: usize = 256;

/// Notice settings a preset may set (eefn notify settings set).
const NOTICE_FIELDS: &[&str] = &[
    "enabled",
    "anchor",
    "box_opacity",
    "hold_wpm",
    "max_width_percent",
    "sound_volume",
    "quiet",
    "no_quiet",
];
/// Busy limits a preset may set (eefn busy limits).
const BUSY_FIELDS: &[&str] = &[
    "enabled",
    "cpu",
    "ram",
    "gpu",
    "vram_mb",
    "sustain_seconds",
    "release_seconds",
    "fullscreen",
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub notices: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub busy: Map<String, Value>,
}

impl Preset {
    pub fn is_empty(&self) -> bool {
        self.notices.is_empty() && self.busy.is_empty()
    }
    pub fn validate(&self) -> Result<()> {
        for (section, fields, map) in [
            ("notices", NOTICE_FIELDS, &self.notices),
            ("busy", BUSY_FIELDS, &self.busy),
        ] {
            for key in map.keys() {
                ensure!(
                    fields.contains(&key.as_str()),
                    "a preset cannot set {section}.{key}: allowed are {}",
                    fields.join(", ")
                );
            }
        }
        self.commands()?;
        Ok(())
    }
    /// Later values win, field by field.
    fn over(&mut self, other: &Preset) {
        for (key, value) in &other.notices {
            self.notices.insert(key.clone(), value.clone());
        }
        for (key, value) in &other.busy {
            self.busy.insert(key.clone(), value.clone());
        }
    }
    /// The `node.configure` requests this preset makes, checked against the
    /// eef node's own command shapes.
    pub fn commands(&self) -> Result<Vec<(&'static str, Value)>> {
        let mut out = Vec::new();
        if !self.notices.is_empty() {
            let params = json!({"set": self.notices});
            serde_json::from_value::<eefn::notifications::SettingsAction>(params.clone())
                .map_err(|e| anyhow::anyhow!("notice settings in the preset: {e}"))?;
            out.push(("notification_settings", params));
        }
        if !self.busy.is_empty() {
            let params = json!({"limits": self.busy});
            serde_json::from_value::<eefn::local_activity::Command>(params.clone())
                .map_err(|e| anyhow::anyhow!("busy limits in the preset: {e}"))?;
            out.push(("busy", params));
        }
        Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub members: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Preset::is_empty")]
    pub preset: Preset,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Groups {
    pub schema_version: u32,
    /// Network defaults, under every group.
    #[serde(default, skip_serializing_if = "Preset::is_empty")]
    pub network: Preset,
    #[serde(default)]
    pub groups: Vec<Group>,
    /// Send an eef node its resolved preset each time it connects. Off by
    /// default; each PC's remote settings mode still decides.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub apply_on_connect: bool,
    /// Per-node overrides, over every group.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub nodes: BTreeMap<String, Preset>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

impl Groups {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.schema_version == 1, "unknown node groups file");
        ensure!(
            self.groups.len() <= MAX_GROUPS,
            "at most {MAX_GROUPS} groups"
        );
        let mut seen = BTreeSet::new();
        for group in &self.groups {
            ensure!(
                valid_id(&group.id),
                "group ids use lowercase letters, digits, - and _ (at most 64)"
            );
            ensure!(seen.insert(&group.id), "group {} is listed twice", group.id);
            ensure!(
                !group.name.trim().is_empty()
                    && group.name.chars().count() <= 100
                    && !group.name.chars().any(char::is_control),
                "group names are 1 to 100 characters"
            );
            ensure!(
                group.members.len() <= MAX_MEMBERS,
                "at most {MAX_MEMBERS} members a group"
            );
            group.preset.validate()?;
        }
        self.network.validate()?;
        for preset in self.nodes.values() {
            preset.validate()?;
        }
        Ok(())
    }

    /// The groups an eef node is in, in id order.
    pub fn of(&self, node: &str) -> Vec<&Group> {
        let mut groups: Vec<&Group> = self
            .groups
            .iter()
            .filter(|g| g.members.contains(node))
            .collect();
        groups.sort_by(|a, b| a.id.cmp(&b.id));
        groups
    }

    /// Network defaults, then the node's groups, then its own override.
    pub fn resolve(&self, node: &str) -> Preset {
        let mut preset = self.network.clone();
        for group in self.of(node) {
            preset.over(&group.preset);
        }
        if let Some(own) = self.nodes.get(node) {
            preset.over(own);
        }
        preset
    }

    /// Every eef node named anywhere: group members and overrides.
    pub fn named_nodes(&self) -> BTreeSet<String> {
        let mut nodes: BTreeSet<String> = self.nodes.keys().cloned().collect();
        for group in &self.groups {
            nodes.extend(group.members.iter().cloned());
        }
        nodes
    }
}

/// A change from `eef groups` or the API.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Create {
        id: String,
        name: String,
    },
    Rename {
        id: String,
        name: String,
    },
    Delete {
        id: String,
    },
    Add {
        id: String,
        node: String,
    },
    Remove {
        id: String,
        node: String,
    },
    /// Replace a preset: a group's, the network defaults (`target`
    /// "network") or one eef node's override (`target` "node:<id>").
    Preset {
        target: String,
        preset: Preset,
    },
    /// Apply presets to each eef node when it connects, or stop.
    ApplyOnConnect {
        enabled: bool,
    },
}

pub struct Store {
    path: PathBuf,
    lock: std::sync::Mutex<()>,
}

impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: std::sync::Mutex::new(()),
        }
    }

    fn read(&self) -> Result<Groups> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let groups: Groups = serde_json::from_slice(&bytes)?;
                groups.validate()?;
                Ok(groups)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Groups {
                schema_version: 1,
                ..Groups::default()
            }),
            Err(error) => Err(error.into()),
        }
    }

    pub fn load(&self) -> Result<Groups> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        self.read()
    }

    pub fn change(&self, change: &Change) -> Result<Groups> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut groups = self.read()?;
        let find = |groups: &mut Groups, id: &str| -> Result<usize> {
            groups
                .groups
                .iter()
                .position(|g| g.id == id)
                .ok_or_else(|| anyhow::anyhow!("no group {id}"))
        };
        match change {
            Change::Create { id, name } => {
                ensure!(
                    !id.starts_with(CAPABILITY_PREFIX),
                    "group ids starting with {CAPABILITY_PREFIX} are formed by eef"
                );
                if groups.groups.iter().any(|g| g.id == *id) {
                    bail!("group {id} exists")
                }
                groups.groups.push(Group {
                    id: id.clone(),
                    name: name.clone(),
                    members: BTreeSet::new(),
                    preset: Preset::default(),
                });
            }
            Change::Rename { id, name } => {
                let i = find(&mut groups, id)?;
                groups.groups[i].name = name.clone();
            }
            Change::Delete { id } => {
                let i = find(&mut groups, id)?;
                groups.groups.remove(i);
            }
            Change::Add { id, node } | Change::Remove { id, node } => {
                ensure!(!node.is_empty() && node.len() <= 128, "invalid eef node id");
                let i = find(&mut groups, id)?;
                if matches!(change, Change::Add { .. }) {
                    groups.groups[i].members.insert(node.clone());
                } else {
                    groups.groups[i].members.remove(node);
                }
            }
            Change::ApplyOnConnect { enabled } => groups.apply_on_connect = *enabled,
            Change::Preset { target, preset } => {
                if target == "network" {
                    groups.network = preset.clone();
                } else if let Some(node) = target.strip_prefix("node:") {
                    ensure!(!node.is_empty() && node.len() <= 128, "invalid eef node id");
                    if preset.is_empty() {
                        groups.nodes.remove(node);
                    } else {
                        groups.nodes.insert(node.to_owned(), preset.clone());
                    }
                } else {
                    let i = find(&mut groups, target)?;
                    groups.groups[i].preset = preset.clone();
                }
            }
        }
        groups.validate()?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        eefn::atomic_file::write(&self.path, &serde_json::to_vec_pretty(&groups)?)?;
        Ok(groups)
    }
}

/// Ids of the groups eef forms itself start with this; owners cannot create
/// one.
pub const CAPABILITY_PREFIX: &str = "cap-";

/// Groups eef forms from what each known eef node reports (docs/NODE-GROUPS.md):
/// `cap-nvidia` (an NVIDIA GPU measured), `cap-cuda` (a CUDA driver),
/// `cap-llamacpp` and `cap-ollama` (the model backend is installed), and
/// `cap-<capability>` for each advertised capability, dots as dashes. They
/// are read-only and follow the reports; like named groups they pick PCs
/// (`--alternates-group`, `eef notify --group`), and they carry no presets.
pub fn capability_groups<'a>(nodes: impl IntoIterator<Item = &'a Value>) -> Vec<Value> {
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for node in nodes {
        let Some(id) = node["node_id"].as_str() else {
            continue;
        };
        let telemetry = &node["telemetry"];
        let mut add = |group: String| {
            if valid_id(&group) {
                found.entry(group).or_default().insert(id.to_owned());
            }
        };
        if telemetry["gpus"]["gpus"]
            .as_array()
            .is_some_and(|gpus| !gpus.is_empty())
        {
            add("cap-nvidia".into());
        }
        if telemetry["gpus"]["cuda_driver"].is_string() {
            add("cap-cuda".into());
        }
        for backend in ["llamacpp", "ollama"] {
            if telemetry["backends"][backend]["installed"] == true {
                add(format!("cap-{backend}"));
            }
        }
        for capability in node["capabilities"].as_array().into_iter().flatten() {
            if let Some(name) = capability.as_str() {
                add(format!("{CAPABILITY_PREFIX}{}", name.replace('.', "-")));
            }
        }
    }
    found
        .into_iter()
        .take(MAX_GROUPS)
        .map(|(id, members)| json!({"id":id,"name":id,"members":members,"formed_by":"eef"}))
        .collect()
}

/// What `apply` would send to one eef node.
pub fn plan(groups: &Groups, node: &str) -> Result<Value> {
    let preset = groups.resolve(node);
    let commands = preset.commands()?;
    Ok(json!({"node_id":node,
        "groups":groups.of(node).iter().map(|g| &g.id).collect::<Vec<_>>(),
        "resolved":preset,
        "requests":commands.iter().map(|(action, params)| json!({"action":action,"params":params})).collect::<Vec<_>>()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(notices: Value, busy: Value) -> Preset {
        serde_json::from_value(json!({"notices":notices,"busy":busy})).unwrap()
    }

    #[test]
    fn network_then_groups_then_the_node_win_field_by_field() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("node-groups.json"));
        store
            .change(&Change::Create {
                id: "games".into(),
                name: "Gaming PCs".into(),
            })
            .unwrap();
        store
            .change(&Change::Add {
                id: "games".into(),
                node: "pc-1".into(),
            })
            .unwrap();
        store
            .change(&Change::Preset {
                target: "network".into(),
                preset: preset(json!({"sound_volume":80,"hold_wpm":250}), json!({"cpu":80})),
            })
            .unwrap();
        store
            .change(&Change::Preset {
                target: "games".into(),
                preset: preset(json!({"sound_volume":40}), json!({"gpu":30})),
            })
            .unwrap();
        let groups = store
            .change(&Change::Preset {
                target: "node:pc-1".into(),
                preset: preset(json!({}), json!({"gpu":50})),
            })
            .unwrap();
        let resolved = groups.resolve("pc-1");
        assert_eq!(resolved.notices["sound_volume"], 40);
        assert_eq!(resolved.notices["hold_wpm"], 250);
        assert_eq!(resolved.busy["cpu"], 80);
        assert_eq!(resolved.busy["gpu"], 50);
        // Not in the group: network defaults only.
        assert_eq!(groups.resolve("pc-2").notices["sound_volume"], 80);
        let plan = plan(&groups, "pc-1").unwrap();
        assert_eq!(plan["requests"][0]["action"], "notification_settings");
        assert_eq!(plan["requests"][1]["params"]["limits"]["gpu"], 50);
    }

    #[test]
    fn presets_never_name_files_permissions_or_modes() {
        for bad in [
            preset(json!({"sound":"C:/x.wav"}), json!({})),
            preset(json!({}), json!({"apps":["game.exe"]})),
            preset(json!({"sound_volume":"loud"}), json!({})),
        ] {
            assert!(bad.validate().is_err());
        }
        assert!(serde_json::from_value::<Preset>(json!({"permissions":{"camera":true}})).is_err());
    }

    #[test]
    fn eef_forms_read_only_groups_from_what_nodes_report() {
        let nodes = [
            json!({"node_id":"gigabyte","capabilities":["llm.infer","system.ping","Bad Name"],
                "telemetry":{"gpus":{"schema_version":1,"cuda_driver":"12.4",
                    "gpus":[{"name":"NVIDIA GeForce RTX 4050 Laptop GPU"}]},
                    "backends":{"llamacpp":{"installed":true},"ollama":{"installed":true}}}}),
            json!({"node_id":"ideapad","capabilities":["system.ping"],
                "telemetry":{"gpus":{"schema_version":1,"gpus":[]},
                    "backends":{"llamacpp":{"installed":true},"ollama":{"installed":false}}}}),
            json!({"capabilities":["system.ping"]}),
        ];
        let groups = capability_groups(&nodes);
        let of = |id: &str| {
            groups
                .iter()
                .find(|g| g["id"] == id)
                .map(|g| g["members"].clone())
        };
        assert_eq!(of("cap-nvidia"), Some(json!(["gigabyte"])));
        assert_eq!(of("cap-cuda"), Some(json!(["gigabyte"])));
        assert_eq!(of("cap-ollama"), Some(json!(["gigabyte"])));
        assert_eq!(of("cap-llamacpp"), Some(json!(["gigabyte", "ideapad"])));
        assert_eq!(of("cap-llm-infer"), Some(json!(["gigabyte"])));
        assert_eq!(of("cap-system-ping"), Some(json!(["gigabyte", "ideapad"])));
        assert_eq!(groups.len(), 6, "invalid names form no group: {groups:?}");
        assert!(groups.iter().all(|g| g["formed_by"] == "eef"));

        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("node-groups.json"));
        let owned = store.change(&Change::Create {
            id: "cap-cuda".into(),
            name: "Mine".into(),
        });
        assert!(owned.is_err(), "cap- ids are eef's");
    }
}
