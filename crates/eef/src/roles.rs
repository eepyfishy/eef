//! Roles (docs/ROLES.md): what each eef node may do to the network, kept in
//! `data/roles.json`. For each permission the first of these that says
//! something decides: what is set for that PC alone, its groups
//! (crate::node_groups, the last id first), its roles from the highest down,
//! then Everyone, which starts as the coordinator behaved before roles. None
//! of them opens anything on another PC: that PC's own permissions still
//! decide there.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MAX_ROLES: usize = 64;
pub const MAX_MEMBERS: usize = 1024;
/// The id that stands for every PC in a change.
pub const EVERYONE: &str = "everyone";
/// Before a group's or one PC's id in a change. Role ids have no colon.
pub const GROUP: &str = "group:";
pub const NODE: &str = "node:";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    /// The role is the owner's yes.
    Allow,
    /// As without a role: the owner is asked, or a standing grant answers.
    Ask,
    No,
}

/// The permissions a role can set today, named as in docs/api/v1/routes.json.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// Ask for and start work on other PCs.
    Work,
    Chat,
    /// Save automations.
    Automations,
    /// Rate PCs through a signed request.
    Nodes,
    /// Read the network's log (crate::network_log).
    Events,
    /// Ask the models of the owner's other nodes (crate::lend_relay).
    AskModels,
}

impl Permission {
    pub const ALL: [Self; 6] = [
        Self::Work,
        Self::Chat,
        Self::Automations,
        Self::Nodes,
        Self::Events,
        Self::AskModels,
    ];

    /// As it is written in commands and files.
    pub fn id(self) -> &'static str {
        match self {
            Self::Work => "work",
            Self::Chat => "chat",
            Self::Automations => "automations",
            Self::Nodes => "nodes",
            Self::Events => "events",
            Self::AskModels => "ask_models",
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Work => "run work on other nodes",
            Self::Chat => "chat",
            Self::Automations => "make automations",
            Self::Nodes => "rate nodes",
            Self::Events => "read the log",
            Self::AskModels => "use the models of other nodes",
        }
    }
    /// What happened before there were roles. The log came later and starts
    /// closed: it says when others are online.
    pub fn default_choice(self) -> Choice {
        match self {
            // For models: as the people at both PCs chose.
            Self::Work | Self::Nodes | Self::AskModels => Choice::Ask,
            Self::Chat | Self::Automations => Choice::Allow,
            Self::Events => Choice::No,
        }
    }
    /// The choices that are carried out: nothing asks the owner about a chat
    /// message, and a rating needs its own standing grant.
    pub fn choices(self) -> &'static [Choice] {
        match self {
            Self::Work | Self::AskModels => &[Choice::Allow, Choice::Ask, Choice::No],
            Self::Nodes => &[Choice::Ask, Choice::No],
            Self::Chat | Self::Automations | Self::Events => &[Choice::Allow, Choice::No],
        }
    }
}

type Choices = BTreeMap<Permission, Choice>;

fn yes() -> bool {
    true
}
fn is_yes(value: &bool) -> bool {
    *value
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Role {
    pub id: String,
    pub name: String,
    /// One of the dashboard's eight colours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u8>,
    /// Its PCs are listed under its name, apart from the others.
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub separate: bool,
    #[serde(default)]
    pub permissions: Choices,
    #[serde(default)]
    pub members: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Roles {
    pub schema_version: u32,
    #[serde(default)]
    pub everyone: Choices,
    /// Highest first.
    #[serde(default)]
    pub roles: Vec<Role>,
    /// By node group, over the roles.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, Choices>,
    /// For one PC alone, over its groups.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub nodes: BTreeMap<String, Choices>,
}

impl Default for Roles {
    fn default() -> Self {
        Self {
            schema_version: 1,
            everyone: Choices::new(),
            roles: Vec::new(),
            groups: BTreeMap::new(),
            nodes: BTreeMap::new(),
        }
    }
}

fn check_choices(choices: &Choices) -> Result<()> {
    for (permission, choice) in choices {
        ensure!(
            permission.choices().contains(choice),
            "{} cannot be set to {} yet",
            json!(permission),
            json!(choice)
        );
    }
    Ok(())
}

fn check_node(node: &str) -> Result<()> {
    ensure!(
        !node.is_empty() && node.len() <= 128 && !node.chars().any(char::is_control),
        "invalid eef node id"
    );
    Ok(())
}

impl Roles {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.schema_version == 1, "unknown roles file");
        ensure!(self.roles.len() <= MAX_ROLES, "at most {MAX_ROLES} roles");
        check_choices(&self.everyone)?;
        let mut seen = BTreeSet::new();
        for role in &self.roles {
            ensure!(
                !role.id.is_empty()
                    && role.id.len() <= 64
                    && role.id.bytes().all(|b| b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || b"-_".contains(&b)),
                "role ids use lowercase letters, digits, - and _ (at most 64)"
            );
            ensure!(role.id != EVERYONE, "every node is in {EVERYONE} already");
            ensure!(seen.insert(&role.id), "role {} is listed twice", role.id);
            crate::node_names::clean(&role.name)?;
            ensure!(role.color.is_none_or(|c| c < 8), "colours are 0 to 7");
            ensure!(
                role.members.len() <= MAX_MEMBERS,
                "at most {MAX_MEMBERS} nodes a role"
            );
            for node in &role.members {
                check_node(node)?;
            }
            check_choices(&role.permissions)?;
        }
        ensure!(
            self.groups.len() <= crate::node_groups::MAX_GROUPS && self.nodes.len() <= MAX_MEMBERS,
            "too many groups or nodes with permissions of their own"
        );
        for (id, choices) in self.groups.iter().chain(&self.nodes) {
            check_node(id)?;
            check_choices(choices)?;
        }
        Ok(())
    }

    /// What a PC may do, and what says so: a role's name, Everyone, or words
    /// for its group or itself. `groups` are the PC's groups, (id, name) in
    /// id order.
    pub fn decide(
        &self,
        node: &str,
        groups: &[(String, String)],
        permission: Permission,
    ) -> (Choice, String) {
        if let Some(own) = self.nodes.get(node).and_then(|c| c.get(&permission)) {
            return (*own, "set for this node alone".into());
        }
        let by_group = groups.iter().rev().find_map(|(id, name)| {
            let choice = self.groups.get(id)?.get(&permission)?;
            Some((*choice, format!("the group {name}")))
        });
        if let Some(found) = by_group {
            return found;
        }
        self.roles
            .iter()
            .filter(|role| role.members.contains(node))
            .find_map(|role| Some((*role.permissions.get(&permission)?, role.name.clone())))
            .unwrap_or_else(|| {
                let own = self.everyone.get(&permission).copied();
                (
                    own.unwrap_or(permission.default_choice()),
                    "Everyone".into(),
                )
            })
    }
}

/// The permission a submission needs. None for what always stays possible:
/// reading, stopping, pausing and removing one's own work, answers to notices
/// and what keeps a PC connected.
pub fn needed(kind: &str, payload: &Value) -> Option<Permission> {
    match kind {
        "message"
        | "requests.intent"
        | "requests.interpreter"
        | "requests.interpretation_claim"
        | "requests.interpretation_promote"
        | "requests.planning"
        | "requests.preparation_checkpoint"
        | "requests.concrete"
        | "requests.audio"
        | "requests.microphone"
        | "requests.camera"
        | "requests.open"
        | "requests.draft_answer"
        | "requests.draft_revise"
        | "requests.draft_resolve"
        | "requests.execute"
        | "jobs.create"
        | "jobs.resume" => Some(Permission::Work),
        "automations.command" => {
            use eefn::automation::AutomationCommand as C;
            match serde_json::from_value::<C>(payload.clone()) {
                Ok(C::List { .. } | C::Show { .. } | C::Remove { .. }) => None,
                _ => Some(Permission::Automations),
            }
        }
        eefn::module_work::WORK if payload["operation"] == "propose" => Some(Permission::Work),
        crate::node_ratings::SUBMISSION_KIND => Some(Permission::Nodes),
        kind if kind.starts_with("chat.") => Some(Permission::Chat),
        _ => None,
    }
}

/// A change from `eef roles` or the API.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    /// A new role, under the others.
    Create {
        id: String,
        name: String,
        #[serde(default)]
        color: Option<u8>,
    },
    Edit {
        id: String,
        name: String,
        #[serde(default)]
        color: Option<u8>,
        /// Left out, it stays as it is.
        #[serde(default)]
        separate: Option<bool>,
    },
    Delete {
        id: String,
    },
    /// Move a role to a place in the list; 0 is the highest.
    Move {
        id: String,
        place: usize,
    },
    /// Set a permission of a role, of `everyone`, of a group (`group:<id>`)
    /// or of one PC (`node:<id>`); no choice leaves it to what comes after.
    Set {
        id: String,
        permission: Permission,
        #[serde(default)]
        choice: Option<Choice>,
    },
    Give {
        id: String,
        node: String,
    },
    Take {
        id: String,
        node: String,
    },
    /// Drop what is set for one PC alone, so its groups and roles decide.
    Sync {
        node: String,
    },
}

pub struct Store {
    path: PathBuf,
    /// Who is in which group.
    members: Arc<crate::node_groups::Store>,
    lock: std::sync::Mutex<()>,
}

impl Store {
    pub fn new(path: PathBuf, members: Arc<crate::node_groups::Store>) -> Self {
        Self {
            path,
            members,
            lock: std::sync::Mutex::new(()),
        }
    }

    fn read(&self) -> Result<Roles> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let roles: Roles = serde_json::from_slice(&bytes)?;
                roles.validate()?;
                Ok(roles)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Roles::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn load(&self) -> Result<Roles> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        self.read()
    }

    /// The groups of a PC, (id, name) in id order. Not read while no group
    /// has permissions.
    fn groups_of(&self, roles: &Roles, node: &str) -> Result<Vec<(String, String)>> {
        if roles.groups.is_empty() {
            return Ok(Vec::new());
        }
        let groups = self.members.load()?;
        let of = groups.of(node).into_iter();
        Ok(of.map(|g| (g.id.clone(), g.name.clone())).collect())
    }

    /// What a PC may do and what says so. An error means the files that
    /// decide cannot be read.
    fn decide(&self, node: &str, permission: Permission) -> Result<(Choice, String)> {
        let roles = self.load()?;
        let groups = self.groups_of(&roles, node)?;
        Ok(roles.decide(node, &groups, permission))
    }

    /// The roles, what can be set, and what each of `nodes` may do.
    pub fn report<'a>(&self, nodes: impl IntoIterator<Item = &'a str>) -> Result<Value> {
        let roles = self.load()?;
        let nodes = nodes
            .into_iter()
            .map(|node| Ok((node, self.groups_of(&roles, node)?)))
            .collect::<Result<Vec<_>>>()?;
        Ok(report(&roles, &nodes))
    }

    /// Refuses a submission its PC's roles do not allow. A roles file that
    /// cannot be read refuses too: it may have said no.
    pub fn check(&self, node: &str, kind: &str, payload: &Value) -> Result<()> {
        let Some(permission) = needed(kind, payload) else {
            return Ok(());
        };
        let Ok(decided) = self.decide(node, permission) else {
            bail!("The coordinator cannot read its roles, so nothing was started")
        };
        if let (Choice::No, role) = decided {
            bail!(
                "This node may not {} on this network (role: {role}). Nothing was started",
                permission.word()
            )
        }
        Ok(())
    }

    /// Whether this PC may read the network's log.
    pub fn may_read_log(&self, node: &str) -> Result<bool> {
        Ok(self.decide(node, Permission::Events)?.0 == Choice::Allow)
    }

    /// Whether this PC may ask other PCs' models. Unreadable roles say no.
    pub fn may_ask_models(&self, node: &str) -> Choice {
        self.decide(node, Permission::AskModels)
            .map_or(Choice::No, |(choice, _)| choice)
    }

    /// The role that lets this PC's work go ahead without asking the owner.
    /// None when it asks or may not, and when the roles cannot be read.
    pub fn allows_work(&self, node: &str) -> Option<String> {
        match self.decide(node, Permission::Work).ok()? {
            (Choice::Allow, role) => Some(role),
            _ => None,
        }
    }

    /// Before a group is deleted: a later group with its id starts without
    /// permissions.
    pub fn forget_group(&self, id: &str) -> Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut roles = self.read()?;
        if roles.groups.remove(id).is_some() {
            self.write(&roles)?;
        }
        Ok(())
    }

    fn write(&self, roles: &Roles) -> Result<()> {
        roles.validate()?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        eefn::atomic_file::write(&self.path, &serde_json::to_vec_pretty(roles)?)?;
        Ok(())
    }

    /// The main coordinator's, on a backup (crate::follow_main). Says whether that changed anything.
    pub fn replace(&self, new: &Roles) -> Result<bool> {
        new.validate()?;
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        if self.read().is_ok_and(|saved| saved == *new) {
            return Ok(false);
        }
        self.write(new)?;
        Ok(true)
    }

    pub fn change(&self, change: &Change) -> Result<Roles> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut roles = self.read()?;
        let at = |roles: &Roles, id: &str| -> Result<usize> {
            roles
                .roles
                .iter()
                .position(|role| role.id == id)
                .ok_or_else(|| anyhow::anyhow!("no role {id}"))
        };
        match change {
            Change::Create { id, name, color } => {
                ensure!(at(&roles, id).is_err(), "role {id} exists");
                roles.roles.push(Role {
                    id: id.clone(),
                    name: crate::node_names::clean(name)?,
                    color: *color,
                    separate: true,
                    permissions: Choices::new(),
                    members: BTreeSet::new(),
                });
            }
            Change::Edit {
                id,
                name,
                color,
                separate,
            } => {
                let i = at(&roles, id)?;
                roles.roles[i].name = crate::node_names::clean(name)?;
                roles.roles[i].color = *color;
                roles.roles[i].separate = separate.unwrap_or(roles.roles[i].separate);
            }
            Change::Delete { id } => {
                let i = at(&roles, id)?;
                roles.roles.remove(i);
            }
            Change::Move { id, place } => {
                let i = at(&roles, id)?;
                let role = roles.roles.remove(i);
                let place = (*place).min(roles.roles.len());
                roles.roles.insert(place, role);
            }
            Change::Set {
                id,
                permission,
                choice,
            } => {
                let choices = if id == EVERYONE {
                    &mut roles.everyone
                } else if let Some(group) = id.strip_prefix(GROUP) {
                    let known = self.members.load()?;
                    ensure!(
                        choice.is_none() || known.groups.iter().any(|g| g.id == group),
                        "no group {group}"
                    );
                    roles.groups.entry(group.to_owned()).or_default()
                } else if let Some(node) = id.strip_prefix(NODE) {
                    check_node(node)?;
                    roles.nodes.entry(node.to_owned()).or_default()
                } else {
                    let i = at(&roles, id)?;
                    &mut roles.roles[i].permissions
                };
                match choice {
                    Some(choice) => choices.insert(*permission, *choice),
                    None => choices.remove(permission),
                };
                roles.groups.retain(|_, choices| !choices.is_empty());
                roles.nodes.retain(|_, choices| !choices.is_empty());
            }
            Change::Sync { node } => {
                roles.nodes.remove(node);
            }
            Change::Give { id, node } => {
                check_node(node)?;
                let i = at(&roles, id)?;
                roles.roles[i].members.insert(node.clone());
            }
            Change::Take { id, node } => {
                let i = at(&roles, id)?;
                roles.roles[i].members.remove(node);
            }
        }
        self.write(&roles)?;
        Ok(roles)
    }
}

fn report(roles: &Roles, nodes: &[(&str, Vec<(String, String)>)]) -> Value {
    let settable: Vec<Value> = Permission::ALL
        .iter()
        .map(|p| json!({"id":p,"default":p.default_choice(),"choices":p.choices()}))
        .collect();
    let nodes: Vec<Value> = nodes
        .iter()
        .map(|(node, groups)| {
            let may: BTreeMap<Permission, Value> = Permission::ALL
                .iter()
                .map(|p| {
                    let (choice, role) = roles.decide(node, groups, *p);
                    (*p, json!({"choice":choice,"role":role}))
                })
                .collect();
            json!({"node_id":node,"may":may,"roles":roles.roles.iter()
                .filter(|r| r.members.contains(*node)).map(|r| &r.id).collect::<Vec<_>>()})
        })
        .collect();
    let shown: Vec<Value> = roles
        .roles
        .iter()
        .map(|role| {
            let mut value = json!(role);
            value["separate"] = json!(role.separate);
            value
        })
        .collect();
    json!({"schema_version":1,"report_type":"roles","everyone":roles.everyone,
        "roles":shown,"permissions":settable,"nodes":nodes,
        "group_permissions":roles.groups,"node_permissions":roles.nodes,
        "note":"What is set for one node decides first, then its groups, then its roles, highest first, then everyone. A role never opens anything on another PC; that PC's own permissions still decide."})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permission_is_written_the_same_everywhere() {
        for permission in Permission::ALL {
            assert_eq!(json!(permission), permission.id());
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let groups = crate::node_groups::Store::new(dir.path().join("node-groups.json"));
        let store = Store::new(dir.path().join("roles.json"), Arc::new(groups));
        (dir, store)
    }
    fn change(store: &Store, value: Value) -> Result<Roles> {
        store.change(&serde_json::from_value(value).unwrap())
    }

    #[test]
    fn without_roles_everything_stays_as_it_was() {
        let (_dir, store) = store();
        for kind in eefn::submission::KINDS {
            store.check("pc-1", kind, &json!({})).unwrap();
        }
    }

    #[test]
    fn the_highest_role_that_says_something_decides() {
        let (_dir, store) = store();
        change(
            &store,
            json!({"set":{"id":"everyone","permission":"work","choice":"no"}}),
        )
        .unwrap();
        change(
            &store,
            json!({"create":{"id":"trusted","name":"Trusted","color":2}}),
        )
        .unwrap();
        change(&store, json!({"create":{"id":"quiet","name":"Quiet"}})).unwrap();
        change(
            &store,
            json!({"set":{"id":"trusted","permission":"work","choice":"ask"}}),
        )
        .unwrap();
        change(
            &store,
            json!({"set":{"id":"quiet","permission":"work","choice":"no"}}),
        )
        .unwrap();
        change(
            &store,
            json!({"set":{"id":"quiet","permission":"chat","choice":"no"}}),
        )
        .unwrap();
        for id in ["trusted", "quiet"] {
            change(&store, json!({"give":{"id":id,"node":"pc-1"}})).unwrap();
        }
        store.check("pc-1", "requests.execute", &json!({})).unwrap();
        let refused = store.check("pc-1", "chat.send", &json!({})).unwrap_err();
        assert!(refused.to_string().contains("role: Quiet"), "{refused}");
        let other = store.check("pc-2", "requests.concrete", &json!({}));
        assert!(other.unwrap_err().to_string().contains("role: Everyone"));
        store.check("pc-2", "chat.send", &json!({})).unwrap();
        change(&store, json!({"move":{"id":"quiet","place":0}})).unwrap();
        assert!(store.check("pc-1", "requests.execute", &json!({})).is_err());
        change(&store, json!({"take":{"id":"quiet","node":"pc-1"}})).unwrap();
        store.check("pc-1", "requests.execute", &json!({})).unwrap();
    }

    #[test]
    fn only_a_role_that_says_allow_is_the_owners_yes() {
        let (dir, store) = store();
        assert_eq!(store.allows_work("pc-1"), None);
        change(&store, json!({"create":{"id":"trusted","name":"Trusted"}})).unwrap();
        change(
            &store,
            json!({"set":{"id":"trusted","permission":"work","choice":"allow"}}),
        )
        .unwrap();
        assert_eq!(store.allows_work("pc-1"), None);
        change(&store, json!({"give":{"id":"trusted","node":"pc-1"}})).unwrap();
        assert_eq!(store.allows_work("pc-1").as_deref(), Some("Trusted"));
        assert_eq!(store.allows_work("pc-2"), None);
        std::fs::write(dir.path().join("roles.json"), "{").unwrap();
        assert_eq!(store.allows_work("pc-1"), None);
    }

    #[test]
    fn one_pc_then_its_groups_then_its_roles_decide() {
        let (dir, store) = store();
        let groups = |value: Value| {
            let change = serde_json::from_value(value).unwrap();
            store.members.change(&change).unwrap();
        };
        let set = |id: &str, choice: Value| {
            change(
                &store,
                json!({"set":{"id":id,"permission":"work","choice":choice}}),
            )
        };
        let work = |node: &str| store.decide(node, Permission::Work).unwrap();
        assert!(set("group:games", json!("allow")).is_err(), "no such group");
        for id in ["games", "home"] {
            groups(json!({"create":{"id":id,"name":id.to_uppercase()}}));
            groups(json!({"add":{"id":id,"node":"pc-1"}}));
        }
        change(&store, json!({"create":{"id":"quiet","name":"Quiet"}})).unwrap();
        change(&store, json!({"give":{"id":"quiet","node":"pc-1"}})).unwrap();
        set("quiet", json!("no")).unwrap();
        assert_eq!(work("pc-1"), (Choice::No, "Quiet".into()));
        // A group wins over a role, the last group id over the others.
        set("group:games", json!("allow")).unwrap();
        assert_eq!(store.allows_work("pc-1").unwrap(), "the group GAMES");
        assert_eq!(store.allows_work("pc-2"), None);
        set("group:home", json!("ask")).unwrap();
        assert_eq!(work("pc-1"), (Choice::Ask, "the group HOME".into()));
        // One PC alone wins over its groups, until it is synced.
        set("node:pc-1", json!("no")).unwrap();
        let refused = store.check("pc-1", "requests.execute", &json!({}));
        assert!(refused.unwrap_err().to_string().contains("this node alone"));
        let report = store.report(["pc-1"]).unwrap();
        assert_eq!(report["node_permissions"]["pc-1"]["work"], "no");
        assert_eq!(report["nodes"][0]["may"]["work"]["choice"], "no");
        change(&store, json!({"sync":{"node":"pc-1"}})).unwrap();
        assert_eq!(work("pc-1").0, Choice::Ask);
        // Leaving the group is enough; nothing empty is kept.
        set("group:home", Value::Null).unwrap();
        assert!(!store.load().unwrap().groups.contains_key("home"));
        assert_eq!(work("pc-1").0, Choice::Allow);
        groups(json!({"remove":{"id":"games","node":"pc-1"}}));
        assert_eq!(work("pc-1").0, Choice::No);
        // A new group with a deleted one's id has no permissions.
        store.forget_group("games").unwrap();
        assert!(store.load().unwrap().groups.is_empty());
        // Groups that cannot be read refuse once they can decide.
        set("node:pc-2", json!("ask")).unwrap();
        set("group:home", json!("allow")).unwrap();
        std::fs::write(dir.path().join("node-groups.json"), "{").unwrap();
        assert!(store.check("pc-1", "requests.execute", &json!({})).is_err());
        assert_eq!(store.allows_work("pc-1"), None);
        store.check("pc-1", "jobs.stop", &json!({})).unwrap();
    }

    #[test]
    fn the_log_is_closed_until_a_role_opens_it() {
        let (dir, store) = store();
        assert!(!store.may_read_log("pc-1").unwrap());
        change(&store, json!({"create":{"id":"mod","name":"Mod"}})).unwrap();
        change(
            &store,
            json!({"set":{"id":"mod","permission":"events","choice":"allow"}}),
        )
        .unwrap();
        assert!(!store.may_read_log("pc-1").unwrap());
        change(&store, json!({"give":{"id":"mod","node":"pc-1"}})).unwrap();
        assert!(store.may_read_log("pc-1").unwrap());
        assert!(!store.may_read_log("pc-2").unwrap());
        change(&store, json!({"take":{"id":"mod","node":"pc-1"}})).unwrap();
        assert!(!store.may_read_log("pc-1").unwrap());
        std::fs::write(dir.path().join("roles.json"), "{").unwrap();
        assert!(store.may_read_log("pc-1").is_err());
    }

    #[test]
    fn stopping_and_reading_are_never_refused() {
        let (_dir, store) = store();
        for p in Permission::ALL {
            change(
                &store,
                json!({"set":{"id":"everyone","permission":p,"choice":"no"}}),
            )
            .unwrap();
        }
        for kind in [
            "jobs.list",
            "jobs.stop",
            "jobs.pause",
            "jobs.remove",
            "requests.result",
            "requests.abandon",
            "requests.stop_receipt",
            "notices.answer",
            "remote.status",
            "nodes.status",
            "module.work",
            "network.peers",
            "principals.enroll",
        ] {
            assert!(eefn::submission::KINDS.contains(&kind), "{kind}");
            store.check("pc-1", kind, &json!({})).unwrap();
        }
        let propose = json!({"operation": "propose"});
        assert!(store.check("pc-1", "module.work", &propose).is_err());
        for kind in ["jobs.create", "jobs.resume", "chat.sync", "node.rating.set"] {
            assert!(store.check("pc-1", kind, &json!({})).is_err(), "{kind}");
        }
        assert!(
            store
                .check("pc-1", "automations.command", &json!({}))
                .is_err()
        );
    }

    #[test]
    fn changes_that_mean_nothing_are_refused_and_keep_the_file() {
        let (dir, store) = store();
        change(&store, json!({"create":{"id":"a","name":"A"}})).unwrap();
        for bad in [
            json!({"create":{"id":"a","name":"Again"}}),
            json!({"create":{"id":"everyone","name":"All"}}),
            json!({"create":{"id":"b","name":" "}}),
            json!({"create":{"id":"b","name":"B","color":8}}),
            json!({"set":{"id":"a","permission":"nodes","choice":"allow"}}),
            json!({"set":{"id":"a","permission":"chat","choice":"ask"}}),
            json!({"give":{"id":"nobody","node":"pc-1"}}),
            json!({"set":{"id":"group:none","permission":"chat","choice":"no"}}),
            json!({"set":{"id":"node:","permission":"chat","choice":"no"}}),
            json!({"set":{"id":"node:pc-1","permission":"chat","choice":"ask"}}),
        ] {
            assert!(change(&store, bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(store.load().unwrap().roles.len(), 1);
        std::fs::write(dir.path().join("roles.json"), "{").unwrap();
        assert!(store.check("pc-1", "chat.send", &json!({})).is_err());
        store.check("pc-1", "jobs.stop", &json!({})).unwrap();
    }
}
