//! What each eef node's modules may ask of the others, command by command
//! (docs/MODULE-COMMANDS.md), kept in `data/module-commands.json`. Only the
//! owner sets it. Each node has a list of its own for what may be done on it
//! (eefn::module_commands) and the stricter answer counts, before a job is
//! taken and again before each part starts.
use crate::job_graph::Asked;
use crate::node_trust::{NodeTrust, Trust};
use crate::roles::{EVERYONE, GROUP, NODE};
use anyhow::{Result, bail, ensure};
use eefn::module_commands::{AskedBy, Choice, Lists, Report, bounded, name, put};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

/// The one answer for what is off, not there or not the module's to know, so
/// that asking around tells nobody what the owner has.
pub const NO: &str = "eef does not do that for this module";
const MAX_TRIED: usize = 256;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    schema_version: u32,
    /// For the owner's own nodes. A borrowed one has only what is set for it
    /// or for a group it is in.
    #[serde(default)]
    everyone: Lists,
    #[serde(default)]
    groups: BTreeMap<String, Lists>,
    #[serde(default)]
    nodes: BTreeMap<String, Lists>,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            schema_version: 1,
            everyone: Lists::new(),
            groups: BTreeMap::new(),
            nodes: BTreeMap::new(),
        }
    }
}

/// Whether `copy` of another coordinator can be used here.
pub(crate) fn check(copy: &Value) -> Result<()> {
    serde_json::from_value::<Saved>(copy.clone())?.validate()
}

impl Saved {
    fn validate(&self) -> Result<()> {
        ensure!(self.schema_version == 1, "unknown module commands file");
        ensure!(
            self.groups.len() <= crate::node_groups::MAX_GROUPS
                && self.nodes.len() <= crate::roles::MAX_MEMBERS,
            "too many groups or nodes with module commands of their own"
        );
        bounded(&self.everyone)?;
        for lists in self.groups.values().chain(self.nodes.values()) {
            bounded(lists)?;
        }
        Ok(())
    }

    /// `groups` in id order: the last one that says something decides.
    fn choice(
        &self,
        node: &str,
        groups: &[String],
        own: bool,
        module: &str,
        command: &str,
    ) -> Choice {
        let said = |lists: &Lists| lists.get(module)?.get(command).copied();
        let set = self.nodes.get(node).and_then(said);
        let group = || {
            groups
                .iter()
                .rev()
                .find_map(|id| self.groups.get(id).and_then(said))
        };
        let everyone = || own.then(|| said(&self.everyone)).flatten();
        let start = if own { Choice::Ask } else { Choice::Off };
        set.or_else(group).or_else(everyone).unwrap_or(start)
    }
}

/// A change from `eef commands` or the API.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    /// For `everyone`, a group (`group:<id>`) or one node (`node:<id>`); no
    /// choice leaves it to what comes after.
    Set {
        id: String,
        module: String,
        command: String,
        #[serde(default)]
        choice: Option<Choice>,
    },
    /// Drop what is set for one node alone.
    Sync { node: String },
}

#[derive(Clone, Debug, Serialize)]
struct Tried {
    node_id: String,
    module: String,
    /// None for something that is no command at all.
    command: Option<String>,
    count: u64,
    last_ms: u64,
}

pub struct Commands {
    path: PathBuf,
    groups: Arc<crate::node_groups::Store>,
    trust: NodeTrust,
    lock: Mutex<()>,
    /// Each node's own list, as it last said.
    theirs: RwLock<BTreeMap<String, Report>>,
    tried: Mutex<Vec<Tried>>,
}

impl Commands {
    pub fn new(path: PathBuf, groups: Arc<crate::node_groups::Store>, trust: NodeTrust) -> Self {
        Self {
            path,
            groups,
            trust,
            lock: Mutex::new(()),
            theirs: Default::default(),
            tried: Default::default(),
        }
    }

    fn read(&self) -> Result<Saved> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let saved: Saved = serde_json::from_slice(&bytes)?;
                saved.validate()?;
                Ok(saved)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Saved::default()),
            Err(error) => Err(error.into()),
        }
    }

    fn load(&self) -> Result<Saved> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        self.read()
    }

    fn write(&self, saved: &Saved) -> Result<()> {
        saved.validate()?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        eefn::atomic_file::write(&self.path, &serde_json::to_vec_pretty(saved)?)?;
        Ok(())
    }

    /// For a backup coordinator (crate::follow_main).
    pub fn copy(&self) -> Result<Value> {
        Ok(json!(self.load()?))
    }

    /// The main coordinator's, on a backup. Says whether that changed anything.
    pub fn replace(&self, new: &Value) -> Result<bool> {
        let new: Saved = serde_json::from_value(new.clone())?;
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        if self.read().is_ok_and(|saved| saved == new) {
            return Ok(false);
        }
        self.write(&new)?;
        Ok(true)
    }

    pub fn change(&self, change: &Change) -> Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut saved = self.read()?;
        match change {
            Change::Set {
                id,
                module,
                command,
                choice,
            } => {
                let lists = if id == EVERYONE {
                    &mut saved.everyone
                } else if let Some(group) = id.strip_prefix(GROUP) {
                    let known = self.groups.load()?;
                    ensure!(
                        choice.is_none() || known.groups.iter().any(|g| g.id == group),
                        "no group {group}"
                    );
                    saved.groups.entry(group.to_owned()).or_default()
                } else if let Some(node) = id.strip_prefix(NODE) {
                    ensure!(
                        (1..=128).contains(&node.len()) && !node.chars().any(char::is_control),
                        "invalid eef node id"
                    );
                    saved.nodes.entry(node.to_owned()).or_default()
                } else {
                    bail!("set it for {EVERYONE}, {GROUP}<id> or {NODE}<id>")
                };
                put(lists, module, command, *choice)?;
                saved.groups.retain(|_, lists| !lists.is_empty());
                saved.nodes.retain(|_, lists| !lists.is_empty());
            }
            Change::Sync { node } => {
                saved.nodes.remove(node);
            }
        }
        self.write(&saved)
    }

    /// Before a group is deleted, so a later one with its id starts empty.
    pub fn forget_group(&self, id: &str) -> Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut saved = self.read()?;
        if saved.groups.remove(id).is_some() {
            self.write(&saved)?;
        }
        Ok(())
    }

    /// What a node says about itself with each heartbeat. An older eef node
    /// says nothing: there the owner is always asked.
    pub fn heard(&self, node: &str, list: Option<&Value>) {
        let mut theirs = self.theirs.write().unwrap_or_else(|p| p.into_inner());
        match list {
            Some(list) => theirs.insert(node.to_owned(), Report::from_value(list)),
            None => theirs.remove(node),
        };
    }

    fn own(&self, node: &str) -> bool {
        self.trust.trust(node) == Trust::OwnerControlled
    }

    fn groups_of(&self, node: &str) -> Result<Vec<String>> {
        let groups = self.groups.load()?;
        Ok(groups.of(node).iter().map(|g| g.id.clone()).collect())
    }

    /// The stricter of both lists. A file that cannot be read closes all.
    fn decide(&self, from: &str, to: &str, module: &str, command: &str) -> Choice {
        if !self.own(to) {
            return Choice::Off;
        }
        let theirs = self.theirs.read().unwrap_or_else(|p| p.into_inner());
        let there = theirs
            .get(to)
            .map_or(Choice::Ask, |report| report.choice(module, command));
        if from == to {
            return there;
        }
        let ours = self.load().and_then(|saved| {
            let groups = self.groups_of(from)?;
            Ok(saved.choice(from, &groups, self.own(from), module, command))
        });
        there.min(ours.unwrap_or(Choice::Off))
    }

    /// Whether a job may be asked for: `Allow` when the lists say yes to all
    /// of it, `Ask` when the owner has to look.
    pub fn admit<'a>(
        &self,
        from: &str,
        module: &str,
        parts: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
        now_ms: u64,
    ) -> Result<Choice> {
        let mut all = Choice::Allow;
        for (to, capability, action) in parts {
            let command = name(capability, action);
            let choice = command.as_deref().map_or(Choice::Off, |command| {
                self.decide(from, to, module, command)
            });
            if choice == Choice::Off {
                self.note(from, module, command, now_ms);
                bail!(NO)
            }
            all = all.min(choice);
        }
        Ok(all)
    }

    /// Again before a part starts: what was allowed may be off by now.
    pub fn still(&self, asked: &Asked, to: &str, capability: &str, action: &str) -> Result<()> {
        let choice = name(capability, action).map_or(Choice::Off, |command| {
            self.decide(&asked.node_id, to, &asked.module_id, &command)
        });
        let needed = if asked.by_list {
            Choice::Allow
        } else {
            Choice::Ask
        };
        ensure!(
            choice >= needed,
            "This is no longer allowed for the module that asked"
        );
        Ok(())
    }

    /// What goes to the node beside the grant, if it knows about lists.
    pub fn beside(&self, asked: &Asked, to: &str) -> Option<AskedBy> {
        let theirs = self.theirs.read().unwrap_or_else(|p| p.into_inner());
        theirs.contains_key(to).then(|| AskedBy {
            module: asked.module_id.clone(),
            by_list: asked.by_list,
        })
    }

    /// Repeats count on one line, so trying often does not flood anyone.
    fn note(&self, node: &str, module: &str, command: Option<String>, now_ms: u64) {
        let mut tried = self.tried.lock().unwrap_or_else(|p| p.into_inner());
        let same = |t: &&mut Tried| t.node_id == node && t.module == module && t.command == command;
        if let Some(before) = tried.iter_mut().find(same) {
            before.count += 1;
            before.last_ms = now_ms;
            return;
        }
        if tried.len() >= MAX_TRIED {
            let oldest = (0..tried.len()).min_by_key(|i| tried[*i].last_ms);
            tried.remove(oldest.unwrap_or(0));
        }
        tried.push(Tried {
            node_id: node.to_owned(),
            module: module.to_owned(),
            command,
            count: 1,
            last_ms: now_ms,
        });
    }

    /// What a module on `from` can ask for on `to`: nothing about what is off.
    pub fn open(
        &self,
        from: &str,
        to: &str,
        module: &str,
        commands: &BTreeSet<String>,
    ) -> BTreeMap<String, Choice> {
        commands
            .iter()
            .map(|command| (command.clone(), self.decide(from, to, module, command)))
            .filter(|(_, choice)| *choice != Choice::Off)
            .collect()
    }

    /// For the owner. `nodes` with their commands; `modules` that ask for
    /// work and where they are.
    pub fn report(
        &self,
        nodes: &BTreeMap<String, BTreeSet<String>>,
        modules: &BTreeMap<String, BTreeSet<String>>,
    ) -> Result<Value> {
        let saved = self.load()?;
        let theirs = self.theirs.read().unwrap_or_else(|p| p.into_inner());
        let mut shown = vec![];
        for (node, commands) in nodes {
            shown.push(
                json!({"node_id": node, "own": self.own(node), "commands": commands,
                "on_it": theirs.get(node)}),
            );
        }
        let mut tried = self.tried.lock().unwrap_or_else(|p| p.into_inner()).clone();
        tried.sort_by_key(|t| std::cmp::Reverse(t.last_ms));
        Ok(
            json!({"schema_version": 1, "report_type": "module_commands",
            "everyone": saved.everyone, "groups": saved.groups, "node_lists": saved.nodes,
            "nodes": shown, "modules": modules, "refused": tried,
            "note": "What a node's modules may ask of other nodes. What may be done on a node is set at that node, in on_it. The stricter of both counts."}),
        )
    }
}

#[cfg(test)]
pub(crate) fn for_test(own: &[&str], lent: &[&str]) -> (tempfile::TempDir, Commands) {
    let folder = tempfile::tempdir().unwrap();
    let path = |name: &str| folder.path().join(name);
    let groups = Arc::new(crate::node_groups::Store::new(path("node-groups.json")));
    let marked = |nodes: &[&str], trust: Trust| -> Vec<(String, Trust)> {
        nodes.iter().map(|id| (id.to_string(), trust)).collect()
    };
    let mut records = marked(own, Trust::OwnerControlled);
    records.extend(marked(lent, Trust::Borrowed));
    let trust = NodeTrust::enforced(records.into_iter().collect(), []);
    let commands = Commands::new(path("module-commands.json"), groups, trust);
    (folder, commands)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESK: &str = "device-11111111-1111-4111-8111-111111111111";
    const LENT: &str = "device-22222222-2222-4222-8222-222222222222";
    const EVE: &str = "someone.eve";

    fn commands() -> (tempfile::TempDir, Commands) {
        for_test(&[DESK, "device-big"], &[LENT])
    }
    fn set(id: &str, command: &str, choice: Option<Choice>) -> Change {
        Change::Set {
            id: id.into(),
            module: EVE.into(),
            command: command.into(),
            choice,
        }
    }

    #[test]
    fn both_nodes_have_to_agree_and_the_stricter_one_counts() {
        let (_folder, all) = commands();
        let now = || all.decide(DESK, "device-big", EVE, "system.info");
        let there = |choice: &str| {
            let list = json!({"modules": {EVE: {"system.info": choice}}});
            all.heard("device-big", Some(&list));
        };
        assert_eq!(now(), Choice::Ask, "everything starts there");
        all.change(&set(EVERYONE, "system.info", Some(Choice::Allow)))
            .unwrap();
        assert_eq!(now(), Choice::Ask, "an older node is always asked about");
        there("allow");
        assert_eq!(now(), Choice::Allow);
        there("off");
        assert_eq!(now(), Choice::Off);
        there("allow");
        all.change(&set(
            "node:device-11111111-1111-4111-8111-111111111111",
            "system.info",
            Some(Choice::Off),
        ))
        .unwrap();
        assert_eq!(now(), Choice::Off, "one node before everyone");
        assert_eq!(
            all.decide("device-big", "device-big", EVE, "system.info"),
            Choice::Allow
        );
        all.change(&Change::Sync { node: DESK.into() }).unwrap();
        assert_eq!(now(), Choice::Allow);
        all.heard("device-big", Some(&json!("nonsense")));
        assert_eq!(now(), Choice::Off);
    }

    #[test]
    fn a_borrowed_node_starts_with_nothing_and_learns_nothing() {
        let (_folder, all) = commands();
        all.change(&set(EVERYONE, "llm.infer", Some(Choice::Allow)))
            .unwrap();
        let ask = |to: &str, capability: &str| {
            all.admit(LENT, EVE, [(to, capability, "run")], 5)
                .map_err(|e| e.to_string())
        };
        let off = ask(DESK, "llm.infer").unwrap_err();
        assert_eq!(off, ask("device-not-there", "llm.infer").unwrap_err());
        assert_eq!(off, ask(DESK, "no.such.thing").unwrap_err());
        assert_eq!(off, ask(DESK, "pipeline.run").unwrap_err());
        let commands = BTreeSet::from(["llm.infer".to_owned()]);
        assert!(all.open(LENT, DESK, EVE, &commands).is_empty());
        let lent = format!("{NODE}{LENT}");
        all.change(&set(&lent, "llm.infer", Some(Choice::Ask)))
            .unwrap();
        assert_eq!(ask(DESK, "llm.infer").unwrap(), Choice::Ask);
        assert!(ask(DESK, "system.info").is_err(), "only that one");
        assert!(ask(LENT, "llm.infer").is_err());
        assert_eq!(all.open(LENT, DESK, EVE, &commands).len(), 1);
    }

    #[test]
    fn repeats_are_counted_on_one_line() {
        let (_folder, all) = commands();
        for now in 1..=9 {
            let _ = all.admit(LENT, EVE, [(DESK, "screen.capture", "run")], now);
        }
        let report = all.report(&BTreeMap::new(), &BTreeMap::new()).unwrap();
        assert_eq!(report["refused"].as_array().unwrap().len(), 1);
        assert_eq!(report["refused"][0]["count"], 9);
        assert_eq!(report["refused"][0]["last_ms"], 9);
    }

    #[test]
    fn a_yes_that_is_taken_back_stops_what_has_not_started() {
        let (_folder, all) = commands();
        let mut asked = Asked {
            node_id: DESK.into(),
            module_id: EVE.into(),
            title: "Look".into(),
            why: None,
            by_list: true,
        };
        let still = |asked: &Asked| all.still(asked, "device-big", "system.info", "run").is_ok();
        assert!(!still(&asked), "the lists only say ask");
        asked.by_list = false;
        assert!(still(&asked), "a person said yes");
        assert!(all.beside(&asked, "device-big").is_none(), "an older node");
        all.heard("device-big", Some(&json!({})));
        assert_eq!(all.beside(&asked, "device-big").unwrap().module, EVE);
        all.change(&set(EVERYONE, "system.info", Some(Choice::Off)))
            .unwrap();
        assert!(!still(&asked));
        std::fs::write(&all.path, "broken").unwrap();
        assert!(!still(&asked));
    }
}
