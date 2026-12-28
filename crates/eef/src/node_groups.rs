//! Node groups and presets (docs/NODE-GROUPS.md). The coordinator keeps
//! `data/node-groups.json`: network defaults, named groups of eef nodes, and
//! per-node overrides. A preset holds notice settings and busy limits only;
//! it never grants a permission, names a file, or changes a remote-settings
//! mode. Applying sends each eef node the merged result (network defaults,
//! then its groups in id order, then its own override; eef's own default for
//! what was set once and reset since) as ordinary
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

/// What syncing a node covers: the functions that are on or off. Volume,
/// position and limits fit one PC, so they stay that node's own.
pub const SYNCED: &[&str] = &["notices.enabled", "busy.enabled", "busy.fullscreen"];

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
    /// The fields it sets, as `busy.cpu`.
    fn fields(&self) -> BTreeSet<String> {
        let notices = self.notices.keys().map(|key| format!("notices.{key}"));
        let busy = self.busy.keys().map(|key| format!("busy.{key}"));
        notices.chain(busy).collect()
    }
    /// Later values win, field by field. `quiet` and `no_quiet` are one
    /// setting, so the later one replaces the other.
    fn over(&mut self, other: &Preset) {
        for (one, two) in [("quiet", "no_quiet"), ("no_quiet", "quiet")] {
            if other.notices.contains_key(one) && !other.notices.contains_key(two) {
                self.notices.remove(two);
            }
        }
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

/// eef's own value for each setting, under every level: what a new eef node
/// starts with.
pub fn defaults() -> Preset {
    let notices = eefn::notifications::Settings::default();
    let busy = eefn::local_activity::Policy::default().limits();
    let map = |value: Value| value.as_object().cloned().unwrap_or_default();
    Preset {
        notices: map(json!({"enabled":notices.enabled,"anchor":notices.anchor,
            "box_opacity":notices.box_opacity.to_string(),"hold_wpm":notices.hold_wpm,
            "max_width_percent":notices.max_width_percent,
            "sound_volume":notices.sound_volume_percent,"no_quiet":true})),
        busy: map(
            json!({"enabled":busy.enabled,"cpu":busy.cpu_percent,"ram":busy.ram_percent,
            "gpu":busy.gpu_percent,"vram_mb":busy.vram_mb,"sustain_seconds":busy.sustain_seconds,
            "release_seconds":busy.release_seconds,"fullscreen":busy.fullscreen}),
        ),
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
    /// Fields each target set once and does not set any more. Applying sends
    /// eef's default for them unless another level sets them, so a reset
    /// reaches the node. A field never set here is never sent, so what a
    /// person set at their own PC stays.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reset: BTreeMap<String, BTreeSet<String>>,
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
        let known = |field: &String| match field.split_once('.') {
            Some(("notices", key)) => NOTICE_FIELDS.contains(&key),
            Some(("busy", key)) => BUSY_FIELDS.contains(&key),
            _ => false,
        };
        ensure!(
            self.reset.values().flatten().all(known),
            "unknown setting in the node groups file"
        );
        Ok(())
    }

    /// Remember what `target` sets no more, given what it set before.
    fn note_reset(&mut self, target: &str, before: BTreeSet<String>, now: &Preset) {
        let mut fields = self.reset.remove(target).unwrap_or_default();
        fields.extend(before);
        for field in now.fields() {
            fields.remove(&field);
        }
        if !fields.is_empty() {
            self.reset.insert(target.to_owned(), fields);
        }
    }

    /// An eef node leaves a group: what the group gave it is reset for it.
    fn leaves(&mut self, group: &Group, node: &str) {
        let mut before = group.preset.fields();
        before.extend(self.reset.get(&group.id).into_iter().flatten().cloned());
        let target = format!("node:{node}");
        let own = self.nodes.get(node).cloned().unwrap_or_default();
        self.note_reset(&target, before, &own);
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

    /// eef's default for what was reset, network defaults, then the node's
    /// groups, then its own override.
    pub fn resolve(&self, node: &str) -> Preset {
        let mut targets = vec!["network".to_owned(), format!("node:{node}")];
        targets.extend(self.of(node).iter().map(|g| g.id.clone()));
        let reset: BTreeSet<&String> = targets
            .iter()
            .filter_map(|target| self.reset.get(target))
            .flatten()
            .collect();
        let mut preset = defaults();
        let quiet = reset.contains(&"notices.quiet".to_owned());
        preset.notices.retain(|key, _| {
            reset.contains(&format!("notices.{key}")) || (quiet && key == "no_quiet")
        });
        preset
            .busy
            .retain(|key, _| reset.contains(&format!("busy.{key}")));
        preset.over(&self.network);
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
        let reset = self.reset.keys().filter_map(|t| t.strip_prefix("node:"));
        nodes.extend(reset.map(str::to_owned));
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
    /// Drop the functions (`SYNCED`) one eef node has on or off by itself:
    /// applying then sends them as its groups, every node or eef's default
    /// have them, also where the difference was made at that PC.
    Sync {
        node: String,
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

    /// The main coordinator's, on a backup (crate::follow_main). Says whether that changed anything.
    pub fn replace(&self, new: &Groups) -> Result<bool> {
        new.validate()?;
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        if self.read().is_ok_and(|saved| saved == *new) {
            return Ok(false);
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        eefn::atomic_file::write(&self.path, &serde_json::to_vec_pretty(new)?)?;
        Ok(true)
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
                let group = groups.groups.remove(i);
                for node in &group.members {
                    groups.leaves(&group, node);
                }
                groups.reset.remove(id);
            }
            Change::Add { id, node } | Change::Remove { id, node } => {
                ensure!(!node.is_empty() && node.len() <= 128, "invalid eef node id");
                let i = find(&mut groups, id)?;
                if matches!(change, Change::Add { .. }) {
                    groups.groups[i].members.insert(node.clone());
                } else if groups.groups[i].members.remove(node) {
                    let group = groups.groups[i].clone();
                    groups.leaves(&group, node);
                }
            }
            Change::Sync { node } => {
                ensure!(!node.is_empty() && node.len() <= 128, "invalid eef node id");
                let mut own = groups.nodes.remove(node).unwrap_or_default();
                let synced = |part: &str, key: &str| {
                    SYNCED.iter().any(|field| *field == format!("{part}.{key}"))
                };
                own.notices.retain(|key, _| !synced("notices", key));
                own.busy.retain(|key, _| !synced("busy", key));
                let before = SYNCED.iter().map(|field| field.to_string()).collect();
                groups.note_reset(&format!("node:{node}"), before, &own);
                if !own.is_empty() {
                    groups.nodes.insert(node.clone(), own);
                }
            }
            Change::ApplyOnConnect { enabled } => groups.apply_on_connect = *enabled,
            Change::Preset { target, preset } => {
                let before = if target == "network" {
                    groups.network.fields()
                } else if let Some(node) = target.strip_prefix("node:") {
                    groups
                        .nodes
                        .get(node)
                        .map(Preset::fields)
                        .unwrap_or_default()
                } else {
                    let i = find(&mut groups, target)?;
                    groups.groups[i].preset.fields()
                };
                groups.note_reset(target, before, preset);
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
    fn a_reset_setting_goes_back_to_the_level_above_and_then_to_eefs_default() {
        // The default is one the eef node's own commands accept.
        defaults().validate().unwrap();
        assert_eq!(defaults().busy["cpu"], 80);
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("node-groups.json"));
        let set = |target: &str, notices: Value, busy: Value| {
            store
                .change(&Change::Preset {
                    target: target.into(),
                    preset: preset(notices, busy),
                })
                .unwrap()
        };
        // Nothing was ever set here: nothing is sent.
        assert!(store.load().unwrap().resolve("pc-1").is_empty());
        set(
            "network",
            json!({"quiet":["23:00-07:00"]}),
            json!({"cpu":70}),
        );
        let groups = set("node:pc-1", json!({}), json!({"cpu":50,"gpu":20}));
        assert_eq!(groups.resolve("pc-1").busy["cpu"], 50);
        // Reset on the node: the level above counts, then eef's default.
        let groups = set("node:pc-1", json!({}), json!({}));
        let resolved = groups.resolve("pc-1");
        assert_eq!(resolved.busy["cpu"], 70);
        assert_eq!(resolved.busy["gpu"], 60);
        assert!(!resolved.busy.contains_key("ram"), "never set, never sent");
        assert!(!groups.resolve("pc-2").busy.contains_key("gpu"));
        assert!(groups.named_nodes().contains("pc-1"));
        // Reset for every node, quiet hours too.
        let groups = set("network", json!({}), json!({}));
        let resolved = groups.resolve("pc-2");
        assert_eq!(resolved.busy["cpu"], 80);
        assert_eq!(resolved.notices["no_quiet"], true);
        assert!(!resolved.notices.contains_key("quiet"));
        resolved.validate().unwrap();
        // Setting it again wins over the default, one form of quiet at a time.
        let groups = set("network", json!({"quiet":["22:00-07:00"]}), json!({}));
        assert!(!groups.resolve("pc-2").notices.contains_key("no_quiet"));
        assert!(!groups.reset["network"].contains("notices.quiet"));
    }

    #[test]
    fn syncing_a_node_covers_functions_and_leaves_its_own_values() {
        let known = defaults().fields();
        assert!(SYNCED.iter().all(|field| known.contains(*field)));
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("node-groups.json"));
        for (target, notices, busy) in [
            ("network", json!({}), json!({"fullscreen":true})),
            (
                "node:pc-1",
                json!({"enabled":false,"sound_volume":20}),
                json!({"fullscreen":false,"cpu":5}),
            ),
        ] {
            let target = target.into();
            let preset = preset(notices, busy);
            store.change(&Change::Preset { target, preset }).unwrap();
        }
        let node = "pc-1".to_owned();
        let groups = store.change(&Change::Sync { node }).unwrap();
        let own = preset(json!({"sound_volume":20}), json!({"cpu":5}));
        assert_eq!(groups.nodes["pc-1"], own);
        // The functions are sent, also if the person there changed them.
        assert_eq!(
            groups.resolve("pc-1"),
            preset(
                json!({"enabled":true,"sound_volume":20}),
                json!({"enabled":true,"fullscreen":true,"cpu":5})
            )
        );
        // A node with nothing of its own gets the functions and nothing else.
        let node = "pc-2".to_owned();
        let groups = store.change(&Change::Sync { node }).unwrap();
        assert!(!groups.nodes.contains_key("pc-2"));
        assert_eq!(
            groups.resolve("pc-2"),
            preset(
                json!({"enabled":true}),
                json!({"enabled":true,"fullscreen":true})
            )
        );
    }

    #[test]
    fn leaving_a_group_or_deleting_it_resets_what_the_group_gave() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("node-groups.json"));
        let id = || "games".to_owned();
        store
            .change(&Change::Create {
                id: id(),
                name: "Games".into(),
            })
            .unwrap();
        for node in ["pc-1", "pc-2"] {
            store
                .change(&Change::Add {
                    id: id(),
                    node: node.into(),
                })
                .unwrap();
        }
        store
            .change(&Change::Preset {
                target: id(),
                preset: preset(json!({"sound_volume":20}), json!({})),
            })
            .unwrap();
        let remove = Change::Remove {
            id: id(),
            node: "pc-1".into(),
        };
        let groups = store.change(&remove).unwrap();
        assert_eq!(groups.resolve("pc-1").notices["sound_volume"], 100);
        assert_eq!(groups.resolve("pc-2").notices["sound_volume"], 20);
        let groups = store.change(&Change::Delete { id: id() }).unwrap();
        assert_eq!(groups.resolve("pc-2").notices["sound_volume"], 100);
        assert_eq!(store.load().unwrap(), groups);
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
