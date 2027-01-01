//! A backup coordinator that keeps the main one's setup
//! (docs/BACKUP-COORDINATOR.md): which nodes are the owner's, names, groups,
//! roles, what modules may ask for, and who was removed.
//!
//! Off until the owner turns it on at the backup. The eef node on this PC asks
//! the main for it (eefn::backup_setup). It is bound to the network that node
//! was in when it was turned on. No credential is ever part of it: a node
//! signs in to the backup only with what the backup gave it.
use crate::node_trust::{Reason, Trust};
use crate::runtime::Runtime;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(60);
const MAX_NODES: usize = 4096;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Setup {
    pub schema_version: u32,
    pub coordinator_id: String,
    /// So that a takeover here goes above it, also right after a restart.
    #[serde(default)]
    pub epoch: u64,
    /// Every node that may sign in there, and whether it is the owner's.
    pub nodes: BTreeMap<String, Trust>,
    /// Nodes the owner removed there.
    pub removed: BTreeSet<String>,
    pub names: crate::node_names::Names,
    pub groups: crate::node_groups::Groups,
    pub roles: crate::roles::Roles,
    pub module_commands: Value,
    /// What the main lets the backup that asks do. One from before says none.
    #[serde(default)]
    pub standing: Option<Standing>,
    /// What only the owner's takeover key opens (crate::transfer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeover_copy: Option<eefn::takeover_key::Locked>,
    /// Until when the main wants to hand over to the backup that asks
    /// (crate::handover).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offered_until_ms: Option<u64>,
}

/// Whether a backup may stand in, and its priority among the backups. The
/// owner chooses both at the main (crate::backups).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Standing {
    pub on: bool,
    pub priority: i32,
    /// It may see what the main shows (crate::main_view).
    #[serde(default)]
    pub see: bool,
}

impl Setup {
    /// All of it is checked before any of it is used.
    pub fn validate(&self, own_id: &str) -> Result<()> {
        ensure!(self.schema_version == 1, "unknown setup of a coordinator");
        eefn::network::validate_node_id(&self.coordinator_id)?;
        ensure!(
            self.coordinator_id != own_id,
            "the node on this PC is connected to this coordinator, so there is no other one to follow"
        );
        ensure!(
            self.nodes.len() <= MAX_NODES && self.removed.len() <= MAX_NODES,
            "too many nodes"
        );
        ensure!(
            self.epoch <= eefn::coordinator_epoch::MAX_EPOCH,
            "coordinator epoch is out of range"
        );
        for node in self.nodes.keys().chain(&self.removed) {
            eefn::network::validate_remote_node_id(node)?;
        }
        self.names.validate()?;
        self.groups.validate()?;
        self.roles.validate()?;
        crate::module_commands::check(&self.module_commands)
    }
}

/// Its file is there while this is on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Following {
    pub schema_version: u32,
    pub network: String,
    pub coordinator_id: String,
    /// The main's, as last copied.
    #[serde(default)]
    pub epoch: u64,
    /// What the main said last. It counts while the main is away.
    #[serde(default)]
    pub standing: Option<Standing>,
    /// Nodes that cannot reach the main may come through here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pass_on: bool,
    pub since_ms: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub schema_version: u32,
    pub on: bool,
    /// Whether to pass nodes on to the main. Left out, it stays as it is.
    #[serde(default)]
    pub pass_on: Option<bool>,
}

#[derive(Default)]
struct Last {
    copied_ms: Option<u64>,
    problem: Option<String>,
}

pub struct Follow {
    path: PathBuf,
    last: Mutex<Last>,
    /// One copy or switch at a time.
    busy: tokio::sync::Mutex<()>,
}

impl Follow {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            last: Mutex::default(),
            busy: tokio::sync::Mutex::new(()),
        }
    }

    pub fn load(&self) -> Result<Option<Following>> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let following: Following = serde_json::from_slice(&bytes)?;
                ensure!(
                    following.schema_version == 1,
                    "unknown record of the main coordinator"
                );
                Ok(Some(following))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn save(&self, following: Option<&Following>) -> Result<()> {
        let Some(following) = following else {
            return match std::fs::remove_file(&self.path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
                _ => Ok(()),
            };
        };
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        eefn::atomic_file::write(&self.path, &serde_json::to_vec_pretty(following)?)?;
        Ok(())
    }

    /// This coordinator was the main and is a backup from its next start on.
    pub(crate) fn start(&self, following: &Following) -> Result<()> {
        self.save(Some(following))
    }

    fn note(&self, result: &Result<()>) {
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        match result {
            Ok(()) => {
                last.copied_ms = Some(eefn::protocol::now_ms());
                last.problem = None;
            }
            Err(error) => last.problem = Some(error.to_string()),
        }
    }

    pub fn status(&self) -> Result<Value> {
        let following = self.load()?;
        let last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        let on = following.is_some();
        Ok(json!({"schema_version":1,"on":on,
            "main":following.as_ref().map(|f| &f.coordinator_id),
            "since_ms":following.as_ref().map(|f| f.since_ms),
            "copied_ms":last.copied_ms.filter(|_| on),
            "problem":last.problem.as_ref().filter(|_| on),
            "standing":following.as_ref().and_then(|f| f.standing),
            "pass_on":following.as_ref().is_some_and(|f| f.pass_on),
            "note":"While this is on, this coordinator takes over the main one's names, groups, roles, what modules may ask for, which nodes are yours, and who was removed. What is changed here is replaced at the next copy. Credentials, approvals and jobs are never copied."}))
    }
}

/// Ask the main, through the eef node on this PC: its network, its setup, and
/// where that node reaches it.
async fn ask(own_id: &str) -> Result<(String, Setup, Option<String>)> {
    let address = eefn::local_commands::advertised_node().context("no eef node runs on this PC")?;
    let path = eefn::backup_setup::COMMAND_PATH;
    let answer = eefn::chat::ask_at(address, path, &json!({"coordinator_id":own_id})).await?;
    let network = answer["network"].as_str().context("no network")?.to_owned();
    let setup = serde_json::from_value(answer["setup"].clone())
        .context("the main coordinator's setup needs another version of eef here")?;
    let address = answer["main_address"].as_str().map(str::to_owned);
    Ok((network, setup, address))
}

impl Runtime {
    /// The main's side: its setup, only for the owner's own nodes, and only
    /// over their own credentials.
    pub(crate) fn only_own_nodes(&self, node: &str, credential_transport: bool) -> Result<()> {
        let policy = self.node_server.authentication_policy();
        let trust = self.registry.node_trust().trust(node);
        ensure!(
            credential_transport
                && matches!(policy.credentials.get(node), Some(Some(_)))
                && trust == Trust::OwnerControlled,
            "the setup of this network is only for the owner's own eef nodes"
        );
        Ok(())
    }

    pub(crate) fn backup_setup(
        &self,
        node: &str,
        credential_transport: bool,
        payload: &Value,
    ) -> Result<Value> {
        self.only_own_nodes(node, credential_transport)?;
        let policy = self.node_server.authentication_policy();
        let trust = self.registry.node_trust();
        // A backup from before this could be chosen does not say its id.
        let standing = match payload["coordinator_id"].as_str() {
            Some(id) => {
                ensure!(
                    id != self.coordinator_id,
                    "a coordinator is no backup of itself"
                );
                let own = |id: &str| {
                    matches!(policy.credentials.get(id), Some(Some(_)))
                        && trust.trust(id) == Trust::OwnerControlled
                };
                let now = eefn::protocol::now_ms();
                Some(self.backups.asked(node, id, own, now)?)
            }
            None => None,
        };
        let mut setup = self.setup(&policy, standing)?;
        setup.takeover_copy = self.transfer.copy()?;
        if let Some(id) = payload["coordinator_id"].as_str() {
            let now = eefn::protocol::now_ms();
            setup.offered_until_ms = self.transfer.handover.until(node, id, now);
        }
        Ok(json!(setup))
    }

    /// This coordinator's own, without any credential.
    pub(crate) fn setup(
        &self,
        policy: &eefn::authentication::AuthenticationPolicy,
        standing: Option<Standing>,
    ) -> Result<Setup> {
        let trust = self.registry.node_trust();
        let (mut nodes, mut removed) = (BTreeMap::new(), BTreeSet::new());
        for (id, credential) in &policy.credentials {
            if credential.is_some() {
                nodes.insert(id.clone(), trust.trust(id));
            } else {
                removed.insert(id.clone());
            }
        }
        Ok(Setup {
            schema_version: 1,
            coordinator_id: self.coordinator_id.clone(),
            epoch: self.epoch.load()?.epoch,
            nodes,
            removed,
            names: self.node_names.load()?,
            groups: self.node_groups.load()?,
            roles: self.roles.load()?,
            module_commands: self.module_commands.copy()?,
            standing,
            takeover_copy: None,
            offered_until_ms: None,
        })
    }

    /// Turn it on or off. Turning it on copies at once, or changes nothing.
    pub async fn follow_main(&self, request: &Request) -> Result<Value> {
        ensure!(
            request.schema_version == 1,
            "unsupported follow-main request"
        );
        let _busy = self.follow.busy.lock().await;
        // This has to work while the main is away, too.
        if request.on
            && request.pass_on == Some(false)
            && let Some(mut following) = self.follow.load()?
        {
            following.pass_on = false;
            self.follow.save(Some(&following))?;
            self.node_server.set_pass_on(None);
            return self.follow.status();
        }
        if request.on {
            let (network, setup, address) = ask(&self.coordinator_id).await?;
            setup.validate(&self.coordinator_id)?;
            let before = self.follow.load()?.is_some_and(|before| before.pass_on);
            let pass_on = request.pass_on.unwrap_or(before);
            self.follow.save(Some(&Following {
                schema_version: 1,
                network,
                coordinator_id: setup.coordinator_id.clone(),
                epoch: setup.epoch,
                standing: setup.standing,
                pass_on,
                since_ms: eefn::protocol::now_ms(),
            }))?;
            self.node_server.set_pass_on(address.filter(|_| pass_on));
            self.stand(setup.standing);
            self.transfer.keep_mains(setup.takeover_copy.as_ref())?;
            self.transfer
                .handover
                .set_offered(&setup.coordinator_id, setup.offered_until_ms);
            let result = self.copy_setup(&setup).await;
            self.node_server.note_coordinator_epoch(setup.epoch);
            self.follow.note(&result);
            result?;
        } else {
            self.follow.save(None)?;
            self.node_server.set_pass_on(None);
            self.stand(None);
        }
        self.follow.status()
    }

    /// Be the backup the main chose, or by this coordinator's own settings.
    fn stand(&self, standing: Option<Standing>) {
        self.node_server.set_coordinator_priority(
            standing.map_or(self.coordinator_priority, |standing| standing.priority),
        );
        self.node_server
            .set_stands_in(standing.is_none_or(|standing| standing.on));
    }

    /// The owner takes over here by hand: that counts more than what the main
    /// said before, until it is back and says it again.
    pub(crate) fn stand_in_anyway(&self) -> Result<()> {
        if let Some(mut following) = self.follow.load()?
            && let Some(standing) = &mut following.standing
            && !standing.on
        {
            standing.on = true;
            self.follow.save(Some(&following))?;
        }
        self.node_server.set_stands_in(true);
        Ok(())
    }

    /// This coordinator becomes the main itself (crate::transfer).
    pub(crate) async fn stop_following(&self) -> Result<()> {
        let _busy = self.follow.busy.lock().await;
        self.node_server.set_pass_on(None);
        self.follow.save(None)
    }

    async fn follow_once(&self) -> Result<()> {
        let _busy = self.follow.busy.lock().await;
        let Some(mut following) = self.follow.load()? else {
            return Ok(());
        };
        let result = async {
            let (network, setup, address) = ask(&self.coordinator_id).await?;
            ensure!(
                network == following.network,
                "the node on this PC is in another network now; turn this off, or on again to follow that one"
            );
            setup.validate(&self.coordinator_id)?;
            if let Some(address) = address {
                self.node_server
                    .set_pass_on(following.pass_on.then_some(address));
            }
            self.node_server.note_coordinator_epoch(setup.epoch);
            if setup.epoch > following.epoch || setup.standing != following.standing {
                following.epoch = following.epoch.max(setup.epoch);
                following.standing = setup.standing;
                self.follow.save(Some(&following))?;
            }
            self.stand(setup.standing);
            self.transfer.keep_mains(setup.takeover_copy.as_ref())?;
            self.transfer
                .handover
                .set_offered(&setup.coordinator_id, setup.offered_until_ms);
            self.copy_setup(&setup).await
        }
        .await;
        self.follow.note(&result);
        result
    }

    /// Make this coordinator's setup the main's. `setup` was validated.
    pub(crate) async fn copy_setup(&self, setup: &Setup) -> Result<()> {
        let mut changed = BTreeSet::new();
        // Who may no longer come in goes first.
        for node in &setup.removed {
            let policy = self.node_server.authentication_policy();
            if matches!(policy.credentials.get(node), Some(Some(_))) {
                self.credential_command(crate::credentials::CredentialRequest {
                    schema_version: 1,
                    expected_runtime_id: self.instance_id.clone(),
                    command: crate::credentials::CredentialCommand::Revoke { node: node.clone() },
                })
                .await?;
                changed.insert("removed");
            }
        }
        for (node, trust) in &setup.nodes {
            let now = eefn::protocol::now_ms();
            let store = &self.engine.store;
            if store
                .node_trust_set(node, *trust, Reason::OwnerCommand, now)?
                .is_some()
            {
                changed.insert("nodes");
            }
            self.registry.node_trust().record(node, *trust);
        }
        if self.node_groups.replace(&setup.groups)? {
            changed.insert("groups");
        }
        let before = self.roles.load().unwrap_or_default();
        if self.roles.replace(&setup.roles)? {
            // An invite made here does not give a role that is gone.
            for role in &before.roles {
                if !setup.roles.roles.iter().any(|r| r.id == role.id) {
                    self.engine.store.invite_forget_role(&role.id)?;
                }
            }
            changed.insert("roles");
        }
        if self.module_commands.replace(&setup.module_commands)? {
            changed.insert("module_commands");
        }
        if self.node_names.replace(&setup.names)? {
            changed.insert("names");
        }
        if !changed.is_empty() {
            self.withdraw_without_a_yes().await?;
            self.bus
                .publish(
                    "coordinator.setup_copied",
                    json!({"coordinator_id":setup.coordinator_id,"changed":changed}),
                )
                .await;
        }
        Ok(())
    }

    pub(crate) fn start_following(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        if let Ok(Some(following)) = self.follow.load() {
            self.node_server.note_coordinator_epoch(following.epoch);
            self.stand(following.standing);
        }
        let runtime = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(EVERY);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // The node on this PC needs a moment to sign in.
            ticker.reset_after(Duration::from_secs(15));
            loop {
                ticker.tick().await;
                let Some(runtime) = runtime.upgrade() else {
                    break;
                };
                if let Err(error) = runtime.follow_once().await {
                    tracing::debug!(%error, "the main coordinator's setup was not copied");
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup {
            schema_version: 1,
            coordinator_id: "eef-main".into(),
            epoch: 2,
            nodes: BTreeMap::from([("laptop".into(), Trust::OwnerControlled)]),
            removed: BTreeSet::from(["gone".into()]),
            names: serde_json::from_value(json!({"schema_version":1,"names":{"laptop":"Desk"}}))
                .unwrap(),
            groups: serde_json::from_value(json!({"schema_version":1})).unwrap(),
            roles: serde_json::from_value(json!({"schema_version":1,"roles":[
                {"id":"mods","name":"Mods","permissions":{"work":"allow"},"members":["laptop"]}]}))
            .unwrap(),
            module_commands: json!({"schema_version":1}),
            standing: Some(Standing {
                on: false,
                priority: 999,
                see: false,
            }),
            takeover_copy: None,
            offered_until_ms: None,
        }
    }

    #[test]
    fn a_setup_is_checked_as_a_whole() {
        setup().validate("eef-backup").unwrap();
        assert!(setup().validate("eef-main").is_err(), "its own");
        let mut wrong = setup();
        wrong.nodes.insert("no\nnode".into(), Trust::Borrowed);
        assert!(wrong.validate("eef-backup").is_err());
        let mut wrong = setup();
        wrong.module_commands = json!({"schema_version":1,"more":true});
        assert!(wrong.validate("eef-backup").is_err());
        let mut wrong = setup();
        wrong.roles.schema_version = 9;
        assert!(wrong.validate("eef-backup").is_err());
        let mut wrong = setup();
        wrong.epoch = u64::MAX;
        assert!(wrong.validate("eef-backup").is_err());
        // Passed on as JSON, it stays the same.
        let sent = json!(setup());
        let read: Setup = serde_json::from_value(sent.clone()).unwrap();
        assert_eq!(json!(read), sent);
    }

    #[test]
    fn it_is_off_until_turned_on_and_says_what_went_wrong() {
        let dir = tempfile::tempdir().unwrap();
        let follow = Follow::new(dir.path().join("data").join("follow-main.json"));
        assert_eq!(follow.status().unwrap()["on"], false);
        let following = Following {
            schema_version: 1,
            network: "sha256:aa".into(),
            coordinator_id: "eef-main".into(),
            epoch: 2,
            standing: None,
            pass_on: false,
            since_ms: 5,
        };
        follow.save(Some(&following)).unwrap();
        assert_eq!(follow.status().unwrap()["pass_on"], false);
        assert_eq!(follow.load().unwrap(), Some(following));
        follow.note(&Err(anyhow::anyhow!("not reached")));
        let status = follow.status().unwrap();
        assert_eq!(
            (&status["on"], &status["main"], &status["problem"]),
            (&json!(true), &json!("eef-main"), &json!("not reached"))
        );
        follow.note(&Ok(()));
        let status = follow.status().unwrap();
        assert!(status["copied_ms"].is_u64() && status["problem"].is_null());
        follow.save(None).unwrap();
        follow.save(None).unwrap();
        assert_eq!(follow.status().unwrap()["copied_ms"], Value::Null);
    }
}
