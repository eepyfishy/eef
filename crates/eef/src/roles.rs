//! Roles (docs/ROLES.md): what each eef node may do to the network, kept in
//! `data/roles.json`. Roles stand in order. For each permission the highest
//! role of a PC that says something decides, then Everyone, which starts as
//! the coordinator behaved before roles. A role never opens anything on
//! another PC: that PC's own permissions still decide there.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MAX_ROLES: usize = 64;
pub const MAX_MEMBERS: usize = 1024;
/// The id that stands for every PC in a change.
pub const EVERYONE: &str = "everyone";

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
}

impl Permission {
    pub const ALL: [Self; 4] = [Self::Work, Self::Chat, Self::Automations, Self::Nodes];

    fn word(self) -> &'static str {
        match self {
            Self::Work => "run work on other PCs",
            Self::Chat => "chat",
            Self::Automations => "make automations",
            Self::Nodes => "rate PCs",
        }
    }
    /// What happened before there were roles.
    pub fn default_choice(self) -> Choice {
        match self {
            Self::Work | Self::Nodes => Choice::Ask,
            Self::Chat | Self::Automations => Choice::Allow,
        }
    }
    /// The choices that are carried out: nothing asks the owner about a chat
    /// message, and a rating needs its own standing grant.
    pub fn choices(self) -> &'static [Choice] {
        match self {
            Self::Work => &[Choice::Allow, Choice::Ask, Choice::No],
            Self::Nodes => &[Choice::Ask, Choice::No],
            Self::Chat | Self::Automations => &[Choice::Allow, Choice::No],
        }
    }
}

type Choices = BTreeMap<Permission, Choice>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Role {
    pub id: String,
    pub name: String,
    /// One of the dashboard's eight colours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u8>,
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
}

impl Default for Roles {
    fn default() -> Self {
        Self {
            schema_version: 1,
            everyone: Choices::new(),
            roles: Vec::new(),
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
            ensure!(role.id != EVERYONE, "every PC is in {EVERYONE} already");
            ensure!(seen.insert(&role.id), "role {} is listed twice", role.id);
            crate::node_names::clean(&role.name)?;
            ensure!(role.color.is_none_or(|c| c < 8), "colours are 0 to 7");
            ensure!(
                role.members.len() <= MAX_MEMBERS,
                "at most {MAX_MEMBERS} PCs a role"
            );
            for node in &role.members {
                check_node(node)?;
            }
            check_choices(&role.permissions)?;
        }
        Ok(())
    }

    /// What a PC may do, and the role that says so.
    pub fn decide(&self, node: &str, permission: Permission) -> (Choice, &str) {
        self.roles
            .iter()
            .filter(|role| role.members.contains(node))
            .find_map(|role| Some((*role.permissions.get(&permission)?, role.name.as_str())))
            .unwrap_or_else(|| {
                let own = self.everyone.get(&permission).copied();
                (own.unwrap_or(permission.default_choice()), "Everyone")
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
    },
    Delete {
        id: String,
    },
    /// Move a role to a place in the list; 0 is the highest.
    Move {
        id: String,
        place: usize,
    },
    /// Set a permission of a role or of `everyone`; no choice leaves it to
    /// the roles below.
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

    /// Refuses a submission its PC's roles do not allow. A roles file that
    /// cannot be read refuses too: it may have said no.
    pub fn check(&self, node: &str, kind: &str, payload: &Value) -> Result<()> {
        let Some(permission) = needed(kind, payload) else {
            return Ok(());
        };
        let Ok(roles) = self.load() else {
            bail!("The coordinator cannot read its roles, so nothing was started")
        };
        if let (Choice::No, role) = roles.decide(node, permission) {
            bail!(
                "This PC may not {} on this network (role: {role}). Nothing was started",
                permission.word()
            )
        }
        Ok(())
    }

    /// The role that lets this PC's work go ahead without asking the owner.
    /// None when it asks or may not, and when the roles cannot be read.
    pub fn allows_work(&self, node: &str) -> Option<String> {
        let roles = self.load().ok()?;
        match roles.decide(node, Permission::Work) {
            (Choice::Allow, role) => Some(role.to_owned()),
            _ => None,
        }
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
                    permissions: Choices::new(),
                    members: BTreeSet::new(),
                });
            }
            Change::Edit { id, name, color } => {
                let i = at(&roles, id)?;
                roles.roles[i].name = crate::node_names::clean(name)?;
                roles.roles[i].color = *color;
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
                } else {
                    let i = at(&roles, id)?;
                    &mut roles.roles[i].permissions
                };
                match choice {
                    Some(choice) => choices.insert(*permission, *choice),
                    None => choices.remove(permission),
                };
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
        roles.validate()?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        eefn::atomic_file::write(&self.path, &serde_json::to_vec_pretty(&roles)?)?;
        Ok(roles)
    }
}

/// The roles, what can be set, and what each of `nodes` may do.
pub fn report<'a>(roles: &Roles, nodes: impl IntoIterator<Item = &'a str>) -> Value {
    let settable: Vec<Value> = Permission::ALL
        .iter()
        .map(|p| json!({"id":p,"default":p.default_choice(),"choices":p.choices()}))
        .collect();
    let nodes: Vec<Value> = nodes
        .into_iter()
        .map(|node| {
            let may: BTreeMap<Permission, Value> = Permission::ALL
                .iter()
                .map(|p| {
                    let (choice, role) = roles.decide(node, *p);
                    (*p, json!({"choice":choice,"role":role}))
                })
                .collect();
            json!({"node_id":node,"may":may,"roles":roles.roles.iter()
                .filter(|r| r.members.contains(node)).map(|r| &r.id).collect::<Vec<_>>()})
        })
        .collect();
    json!({"schema_version":1,"report_type":"roles","everyone":roles.everyone,
        "roles":roles.roles,"permissions":settable,"nodes":nodes,
        "note":"Highest role first. A role never opens anything on another PC; that PC's own permissions still decide."})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("roles.json"));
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
            "network.peers",
            "principals.enroll",
        ] {
            assert!(eefn::submission::KINDS.contains(&kind), "{kind}");
            store.check("pc-1", kind, &json!({})).unwrap();
        }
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
        ] {
            assert!(change(&store, bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(store.load().unwrap().roles.len(), 1);
        std::fs::write(dir.path().join("roles.json"), "{").unwrap();
        assert!(store.check("pc-1", "chat.send", &json!({})).is_err());
        store.check("pc-1", "jobs.stop", &json!({})).unwrap();
    }
}
