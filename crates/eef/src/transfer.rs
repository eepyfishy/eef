//! Moving the main coordinator to another PC (docs/COORDINATOR-TRANSFER.md).
//!
//! Off until the owner makes a takeover key. The main then keeps a locked copy
//! of what makes it the main; backups that keep its setup get that copy too.
//! Only the key opens it, and nobody but the owner has the key.
use crate::follow_main::Setup;
use crate::runtime::Runtime;
use anyhow::{Context, Result, bail, ensure};
use eefn::authentication::AuthenticationPolicy;
use eefn::takeover_key::{self, Locked};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(60);

/// What is inside a locked copy. SECRET.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Identity {
    schema_version: u32,
    pub(crate) setup: Setup,
    /// Its certificate with the key, and the credential of each node.
    authentication: Value,
    /// Only when nodes on other PCs still sign in with it.
    network_key: Option<String>,
    /// Of the connect helper, when it is installed.
    helper: Option<Value>,
    /// So that the next main goes on making copies for the same key.
    takeover_public: String,
}

impl Identity {
    pub(crate) fn read(bytes: &[u8], own_id: &str) -> Result<(Self, AuthenticationPolicy)> {
        // Its own message could quote a secret.
        let identity: Self = serde_json::from_slice(bytes)
            .map_err(|_| anyhow::anyhow!("the copy needs another version of eef here"))?;
        ensure!(
            identity.schema_version == 1,
            "the copy needs another version of eef here"
        );
        // Also for the main itself on a new installation, with the same id.
        let other = if identity.setup.coordinator_id == own_id {
            ""
        } else {
            own_id
        };
        identity.setup.validate(other)?;
        let policy = AuthenticationPolicy::parse(Some(&identity.authentication))?;
        ensure!(
            policy.tls.is_some(),
            "the copy has no certificate, so no node would accept this PC"
        );
        Ok((identity, policy))
    }
}

/// The public half of the owner's key. It locks and cannot open.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyRecord {
    schema_version: u32,
    public: String,
    made_ms: u64,
}

/// A PC that joined through the helper of the coordinator that moved here.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Place {
    pub name: String,
    pub id: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyRequest {
    pub schema_version: u32,
    /// On makes a new key; the one before opens no copy made from now on.
    pub on: bool,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BecomeRequest {
    pub schema_version: u32,
    pub key: String,
    /// Without one, the copy this backup got from the main.
    #[serde(default)]
    pub copy: Option<Locked>,
    /// Without this it only says what the copy holds.
    #[serde(default)]
    pub apply: bool,
}

pub struct Transfer {
    folder: PathBuf,
    /// Hash of what the newest copy holds, so an unchanged one is kept.
    held: Mutex<Option<[u8; 32]>>,
    pub(crate) busy: tokio::sync::Mutex<()>,
    /// Without a key, while both PCs run (crate::handover).
    pub(crate) handover: crate::handover::Handover,
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    eefn::atomic_file::write(path, &serde_json::to_vec(value)?)?;
    Ok(())
}

fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

impl Transfer {
    /// `folder` is where this coordinator keeps its epoch.
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            held: Mutex::default(),
            busy: tokio::sync::Mutex::new(()),
            handover: Default::default(),
        }
    }
    fn key(&self) -> PathBuf {
        self.folder.join("takeover-key.json")
    }
    fn own_copy(&self) -> PathBuf {
        self.folder.join("takeover-copy.json")
    }
    fn mains_copy(&self) -> PathBuf {
        self.folder.join("main-takeover-copy.json")
    }
    fn places_file(&self) -> PathBuf {
        self.folder.join("moved-places.json")
    }
    fn away_file(&self) -> PathBuf {
        self.folder.join("moved-away.json")
    }

    /// The newest locked copy of this coordinator.
    pub fn copy(&self) -> Result<Option<Locked>> {
        read(&self.own_copy())
    }

    /// A backup keeps what its main sent, also after the main stopped.
    pub(crate) fn keep_mains(&self, copy: Option<&Locked>) -> Result<()> {
        let Some(copy) = copy else {
            return remove(&self.mains_copy());
        };
        copy.validate()?;
        if read::<Locked>(&self.mains_copy()).ok().flatten().as_ref() != Some(copy) {
            write(&self.mains_copy(), copy)?;
        }
        Ok(())
    }

    pub(crate) fn places(&self) -> Vec<Place> {
        read(&self.places_file()).ok().flatten().unwrap_or_default()
    }

    /// Whether this coordinator moved to another PC. A file, so that it stays
    /// so after a restart.
    pub fn moved_away(&self) -> bool {
        self.away_file().exists()
    }
    pub(crate) fn set_moved_away(&self, on: bool) -> Result<()> {
        if on {
            write(&self.away_file(), &json!({"schema_version":1}))
        } else {
            remove(&self.away_file())
        }
    }

    /// The public half of the owner's key, if there is one.
    pub(crate) fn key_public(&self) -> Result<Option<String>> {
        Ok(read::<KeyRecord>(&self.key())?.map(|key| key.public))
    }

    pub(crate) fn forget_key(&self) -> Result<()> {
        remove(&self.key())?;
        remove(&self.own_copy())
    }

    pub fn status(&self) -> Result<Value> {
        let key: Option<KeyRecord> = read(&self.key())?;
        let about = |copy: Option<Locked>| {
            copy.map(|copy| {
                json!({"coordinator_id":copy.coordinator_id,"made_ms":copy.made_ms,
                    "key_id":copy.key_id})
            })
        };
        Ok(json!({"schema_version":1,"on":key.is_some(),
            "key_id":key.as_ref().map(|key| takeover_key::id(&key.public)),
            "key_made_ms":key.as_ref().map(|key| key.made_ms),
            "copy":about(self.copy()?),
            "mains_copy":about(read(&self.mains_copy())?),
            "moved_away":self.moved_away(),"handover":self.handover.status(),
            "note":"The takeover key is shown once, when it is made. Whoever has it and a copy can make another PC the main coordinator."}))
    }
}

impl Runtime {
    /// Everything that makes this coordinator the main.
    pub(crate) async fn identity(&self, public: &str) -> Result<Identity> {
        let policy = self.node_server.authentication_policy();
        let helper = match Self::own_helper().await? {
            Some(helper) => Some(helper.export().await?),
            None => None,
        };
        let open_to_others = policy.allow_legacy && !policy.legacy_this_pc_only;
        Ok(Identity {
            schema_version: 1,
            setup: self.setup(&policy, None)?,
            network_key: open_to_others.then(|| self.config.string("node.psk", "")),
            authentication: serde_json::to_value(&policy)?,
            helper,
            takeover_public: public.to_owned(),
        })
    }

    /// Make the locked copy again if something in it changed.
    async fn lock_copy(&self) -> Result<()> {
        let _busy = self.transfer.busy.lock().await;
        let Some(key) = read::<KeyRecord>(&self.transfer.key())? else {
            return Ok(());
        };
        if self.transfer.moved_away() {
            return Ok(());
        }
        let bytes = serde_json::to_vec(&self.identity(&key.public).await?)?;
        let holds: [u8; 32] = Sha256::digest(&bytes).into();
        let mut held = self.transfer.held.lock().unwrap_or_else(|p| p.into_inner());
        if *held != Some(holds) || !self.transfer.own_copy().exists() {
            let now = eefn::protocol::now_ms();
            let copy = takeover_key::lock(&key.public, &self.coordinator_id, now, &bytes)?;
            write(&self.transfer.own_copy(), &copy)?;
            *held = Some(holds);
        }
        Ok(())
    }

    /// Make a new takeover key, which only this answer has, or stop keeping
    /// copies.
    pub async fn takeover_key(&self, request: &KeyRequest) -> Result<Value> {
        ensure!(
            request.schema_version == 1,
            "unsupported takeover key request"
        );
        if !request.on {
            let _busy = self.transfer.busy.lock().await;
            self.transfer.forget_key()?;
            return self.transfer.status();
        }
        ensure!(
            self.follow.load()?.is_none(),
            "this coordinator is a backup; make the key at the main one"
        );
        ensure!(
            self.node_server.authentication_policy().tls.is_some(),
            "this coordinator has no certificate yet; make an invite first"
        );
        let (key, public) = takeover_key::generate();
        {
            let _busy = self.transfer.busy.lock().await;
            write(
                &self.transfer.key(),
                &KeyRecord {
                    schema_version: 1,
                    public,
                    made_ms: eefn::protocol::now_ms(),
                },
            )?;
            // What the key before opens goes.
            remove(&self.transfer.own_copy())?;
        }
        self.lock_copy().await?;
        let mut status = self.transfer.status()?;
        status["key"] = json!(key);
        Ok(status)
    }

    /// Say what a copy holds, or make this coordinator the main it describes.
    /// The caller restarts eef after that.
    pub async fn become_main(&self, request: BecomeRequest) -> Result<Value> {
        ensure!(request.schema_version == 1, "unsupported request");
        let _busy = self.transfer.busy.lock().await;
        let copy = match request.copy {
            Some(copy) => copy,
            None => read(&self.transfer.mains_copy())?
                .context("this PC has no copy of a main coordinator; choose the saved file")?,
        };
        let bytes = takeover_key::open(&request.key, &copy)?;
        let (identity, policy) = Identity::read(&bytes, &self.coordinator_id)?;
        let setup = &identity.setup;
        ensure!(
            setup.coordinator_id == copy.coordinator_id,
            "the copy is damaged"
        );
        let mut found = json!({"schema_version":1,"coordinator_id":setup.coordinator_id,
            "made_ms":copy.made_ms,"nodes":setup.nodes.len(),"applied":false,
            "helper":identity.helper.is_some(),
            "note":"Not in a copy: jobs, automations, open invites, approvals, chat and models."});
        if !request.apply {
            return Ok(found);
        }
        let (epoch, before) = self.be_main(&identity, policy).await?;
        found["applied"] = json!(true);
        found["epoch"] = json!(epoch);
        found["kept_before"] = json!(before);
        Ok(found)
    }

    pub(crate) async fn own_helper() -> Result<Option<eefn::connect_helper::Helper>> {
        Ok(tokio::task::spawn_blocking(eefn::connect_helper::Helper::on_this_pc).await?)
    }

    /// Whether a PC joined this coordinator through the connect helper.
    pub(crate) async fn reached_through_helper(&self) -> Result<bool> {
        Ok(match Self::own_helper().await? {
            Some(helper) => helper.places().await?.iter().any(|p| p.role == "host"),
            None => false,
        })
    }

    /// What this one is now, to put back by hand.
    pub(crate) async fn keep_what_it_was(&self) -> Result<PathBuf> {
        let source = self
            .config
            .source()
            .context("no configuration path was supplied at startup")?;
        let now = eefn::protocol::now_ms();
        let before = self.transfer.folder.join(format!("before-main-{now}"));
        std::fs::create_dir_all(&before)?;
        std::fs::copy(source, before.join("config.yaml"))?;
        write(&before.join("epoch.json"), &self.epoch.load()?)?;
        if let Some(helper) = Self::own_helper().await? {
            write(&before.join("connect-helper.json"), &helper.export().await?)?;
        }
        Ok(before)
    }

    pub(crate) async fn take_helper(&self, identity: &Identity) -> Result<()> {
        let (Some(helper), Some(moved)) = (Self::own_helper().await?, &identity.helper) else {
            return Ok(());
        };
        helper.import(moved).await?;
        let places: Vec<_> = helper
            .places()
            .await?
            .into_iter()
            .filter(|place| place.role == "host")
            .filter_map(|place| {
                Some(Place {
                    name: place.name,
                    id: place.id?,
                })
            })
            .collect();
        write(&self.transfer.places_file(), &places)
    }

    /// Who this is, from the next start on.
    pub(crate) fn take_settings(
        &self,
        identity: &Identity,
        policy: AuthenticationPolicy,
    ) -> Result<()> {
        self.config.edit_for_restart(|value| {
            // How this PC's own node signs in stays, unless others use the key.
            let mut policy = policy;
            if let Some(key) = &identity.network_key {
                value["node"]["psk"] = json!(key);
            } else {
                let here = AuthenticationPolicy::parse(value.pointer("/node/authentication"))?;
                policy.allow_legacy = here.allow_legacy;
                policy.legacy_this_pc_only = here.allow_legacy;
            }
            policy.validate()?;
            policy.validate_legacy_key(value["node"]["psk"].as_str().unwrap_or_default())?;
            value["node"]["authentication"] = serde_json::to_value(&policy)?;
            if !value["coordinator"].is_object() {
                value["coordinator"] = json!({});
            }
            value["coordinator"]["id"] = json!(identity.setup.coordinator_id);
            Ok(((), true))
        })
    }

    /// Be the main coordinator of this identity after the next start. Its epoch
    /// and where what this one was is kept.
    pub(crate) async fn be_main(
        &self,
        identity: &Identity,
        policy: AuthenticationPolicy,
    ) -> Result<(u64, PathBuf)> {
        let setup = &identity.setup;
        let before = self.keep_what_it_was().await?;
        // Every step can be repeated. Who this is comes last, so that until
        // then it stays what it was.
        self.stop_following().await?;
        self.take_helper(identity).await?;
        self.copy_setup(setup).await?;
        let now = eefn::protocol::now_ms();
        // Handed over by a main whose owner never made a key, there is none.
        if !identity.takeover_public.is_empty() {
            let key = KeyRecord {
                schema_version: 1,
                public: identity.takeover_public.clone(),
                made_ms: now,
            };
            write(&self.transfer.key(), &key)?;
        }
        let own = self.epoch.load()?.epoch;
        let seen = self.node_server.coordinator_epoch_seen().max(setup.epoch);
        let record = self.epoch.take_over(own, seen, now)?;
        self.take_settings(identity, policy)?;
        self.transfer.set_moved_away(false)?;
        self.transfer.keep_mains(None)?;
        Ok((record.epoch, before))
    }

    /// Nodes of the owner said that this same coordinator runs elsewhere at a
    /// higher epoch: let go of the way they find it.
    async fn step_aside(&self) -> Result<()> {
        if self.transfer.moved_away() || !self.node_server.moved_elsewhere() {
            return Ok(());
        }
        self.transfer.set_moved_away(true)?;
        tracing::warn!("this coordinator moved to another PC; it no longer acts as the main");
        self.bus
            .publish(
                "coordinator.moved_away",
                json!({"coordinator_id":self.coordinator_id}),
            )
            .await;
        Ok(())
    }

    pub(crate) fn start_transfer(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let runtime = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(5));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut since = None::<tokio::time::Instant>;
            loop {
                ticker.tick().await;
                let Some(runtime) = runtime.upgrade() else {
                    break;
                };
                if let Err(error) = runtime.give_way().await {
                    tracing::warn!(%error, "this PC did not become a backup");
                }
                if let Err(error) = runtime.step_aside().await {
                    tracing::warn!(%error, "could not note that this coordinator moved");
                }
                if since.is_none_or(|since| since.elapsed() >= EVERY) {
                    since = Some(tokio::time::Instant::now());
                    if let Err(error) = runtime.lock_copy().await {
                        tracing::warn!(
                            error = format!("{error:#}"),
                            "the locked copy was not made"
                        );
                    }
                }
            }
        })
    }

    /// A takeover by hand here makes this one the main again.
    pub(crate) fn is_the_main_again(&self) -> Result<()> {
        self.transfer.set_moved_away(false)
    }

    pub fn takeover_copy(&self) -> Result<Locked> {
        match self.transfer.copy()? {
            Some(copy) => Ok(copy),
            None => bail!("there is no copy yet; make a takeover key first"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_keeps_the_mains_copy_until_the_main_has_none() {
        let dir = tempfile::tempdir().unwrap();
        let transfer = Transfer::new(dir.path().join("data"));
        assert_eq!(transfer.status().unwrap()["on"], false);
        let (key, public) = takeover_key::generate();
        let copy = takeover_key::lock(&public, "eef-main", 5, b"inside").unwrap();
        transfer.keep_mains(Some(&copy)).unwrap();
        let status = transfer.status().unwrap();
        assert_eq!(status["mains_copy"]["coordinator_id"], "eef-main");
        assert_eq!(status["mains_copy"]["key_id"], takeover_key::id(&public));
        assert!(!status.to_string().contains(&key));
        let mut damaged = copy.clone();
        damaged.key_id = "x".into();
        assert!(transfer.keep_mains(Some(&damaged)).is_err());
        transfer.keep_mains(None).unwrap();
        assert!(transfer.status().unwrap()["mains_copy"].is_null());
        assert!(!transfer.moved_away());
        transfer.set_moved_away(true).unwrap();
        assert!(Transfer::new(dir.path().join("data")).moved_away());
        transfer.set_moved_away(false).unwrap();
        assert!(!transfer.moved_away());
    }

    #[test]
    fn a_copy_without_a_certificate_or_of_something_else_is_refused() {
        assert!(Identity::read(b"{}", "me").is_err());
        let setup = json!({"schema_version":1,"coordinator_id":"eef-main","epoch":1,
            "nodes":{},"removed":[],"names":{"schema_version":1},"groups":{"schema_version":1},
            "roles":{"schema_version":1},"module_commands":{"schema_version":1}});
        let bytes = json!({"schema_version":1,"setup":setup,
            "authentication":{"allow_legacy":false},"network_key":null,"helper":null,
            "takeover_public":"x"})
        .to_string();
        let error = Identity::read(bytes.as_bytes(), "me").err().unwrap();
        assert!(error.to_string().contains("certificate"), "{error:#}");
    }
}
