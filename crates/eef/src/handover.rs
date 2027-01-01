//! Handing this network over to a backup while both PCs run, without a key
//! anyone types (docs/COORDINATOR-TRANSFER.md, "Handing over").
//!
//! The owner says yes twice: here for which backup, and at that PC. The two
//! then swap who they are. Each locks its part with a key the other made for
//! this one time, and the private halves never leave their PCs. The eef node
//! on the backup's PC carries it, signed in with its own credential.
use crate::follow_main::Following;
use crate::runtime::Runtime;
use crate::transfer::Identity;
use anyhow::{Context, Result, bail, ensure};
use eefn::authentication::AuthenticationPolicy;
use eefn::takeover_key::{self, Locked};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::Duration;

/// How long the other PC may take to say yes.
const OFFER_MS: u64 = 15 * 60 * 1000;
/// The old main goes first. It does so within its next round of 5 seconds.
const AFTER_IT: Duration = Duration::from_secs(8);
const TRIES: usize = 3;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandoverRequest {
    pub schema_version: u32,
    /// At the main: the eef node on the PC of the backup that gets it.
    #[serde(default)]
    pub to: Option<String>,
    /// At the main: no longer.
    #[serde(default)]
    pub cancel: bool,
    /// At the backup: take it.
    #[serde(default)]
    pub accept: bool,
}

/// What the other PC says through its eef node.
#[derive(Deserialize)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    /// Its one-time public half, and whether it has the connect helper.
    Ask { public: String, helper: bool },
    /// It could open what it got. What it was until now, for this PC.
    Go { copy: Option<Locked> },
}

#[derive(Clone)]
struct Offer {
    node: String,
    coordinator: String,
    until_ms: u64,
    /// SECRET. Opens what the other PC sends back.
    key: Option<String>,
}

/// What this PC becomes, when the other one has its part.
pub(crate) struct Next(Option<(Identity, AuthenticationPolicy)>);

#[derive(Default)]
pub struct Handover {
    offer: Mutex<Option<Offer>>,
    next: Mutex<Option<Next>>,
    /// Who got it, in case the answer was lost and it asks again.
    given: Mutex<Option<String>>,
    /// At a backup: until when the main offers it.
    offered: Mutex<Option<(String, u64)>>,
}

fn lock<T>(what: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|p| p.into_inner())
}

impl Handover {
    fn offer(&self, node: &str, coordinator: &str, now_ms: u64) -> Option<Offer> {
        let offer = lock(&self.offer).clone()?;
        let right = offer.node == node && offer.coordinator == coordinator;
        (right && now_ms < offer.until_ms).then_some(offer)
    }

    /// For the setup the backup copies.
    pub(crate) fn until(&self, node: &str, coordinator: &str, now_ms: u64) -> Option<u64> {
        Some(self.offer(node, coordinator, now_ms)?.until_ms)
    }

    pub(crate) fn set_offered(&self, main: &str, until_ms: Option<u64>) {
        *lock(&self.offered) = until_ms.map(|until| (main.to_owned(), until));
    }

    /// At a backup: who wants to hand over to it now.
    pub(crate) fn offered(&self) -> Option<Value> {
        let offered = lock(&self.offered);
        let (main, until) = offered.as_ref()?;
        (eefn::protocol::now_ms() < *until).then(|| json!({"main":main,"until_ms":until}))
    }

    pub(crate) fn status(&self) -> Value {
        let now = eefn::protocol::now_ms();
        let offer = lock(&self.offer);
        let offer = offer.as_ref().filter(|offer| now < offer.until_ms);
        json!({"offer":offer.map(|offer| json!({"node_id":offer.node,"until_ms":offer.until_ms})),
            "offered":self.offered()})
    }
}

/// Ask the main, through the eef node on this PC.
async fn tell(own_id: &str, step: Value) -> Result<Value> {
    let address = eefn::local_commands::advertised_node().context("no eef node runs on this PC")?;
    let path = eefn::backup_setup::COMMAND_PATH;
    let command = json!({"coordinator_id":own_id,"handover":step});
    let answer = eefn::chat::ask_at(address, path, &command).await?;
    Ok(answer["handover"].clone())
}

fn refused(answer: &Value) -> Result<()> {
    if let Some(why) = answer["refused"].as_str() {
        bail!("the main coordinator says: {why}")
    }
    Ok(())
}

impl Runtime {
    pub async fn handover(&self, request: &HandoverRequest) -> Result<Value> {
        ensure!(request.schema_version == 1, "unsupported handover request");
        let chosen = [request.to.is_some(), request.cancel, request.accept];
        ensure!(
            chosen.iter().filter(|chosen| **chosen).count() == 1,
            "say to which backup, or cancel, or accept"
        );
        if request.accept {
            return self.accept_handover().await;
        }
        let hands = &self.transfer.handover;
        let Some(node) = &request.to else {
            *lock(&hands.offer) = None;
            return Ok(hands.status());
        };
        ensure!(
            self.follow.load()?.is_none(),
            "this coordinator is a backup; only the main one can be handed over"
        );
        ensure!(
            !self.transfer.moved_away(),
            "this coordinator moved to another PC already"
        );
        ensure!(
            self.node_server.authentication_policy().tls.is_some(),
            "this coordinator has no certificate yet; make an invite first"
        );
        let now = eefn::protocol::now_ms();
        let coordinator = self
            .backups
            .in_touch(node, now)?
            .context("that PC has no backup coordinator that is in touch now")?;
        *lock(&hands.offer) = Some(Offer {
            node: node.clone(),
            coordinator,
            until_ms: now + OFFER_MS,
            key: None,
        });
        Ok(hands.status())
    }

    /// The main's side of what the backup beside `node` says. What speaks
    /// against it is an answer: only then the other PC knows that this one
    /// goes on.
    pub(crate) async fn handover_submission(
        &self,
        node: &str,
        credential_transport: bool,
        payload: &Value,
    ) -> Result<Value> {
        self.only_own_nodes(node, credential_transport)?;
        let done = self.handover_step(node, payload).await;
        Ok(done.unwrap_or_else(|why| json!({"refused":format!("{why:#}")})))
    }

    async fn handover_step(&self, node: &str, payload: &Value) -> Result<Value> {
        let coordinator = payload["coordinator_id"].as_str().context("no id")?;
        // Its own message could quote a secret.
        let step: Step = serde_json::from_value(payload["handover"].clone())
            .map_err(|_| anyhow::anyhow!("the two PCs need the same version of eef"))?;
        let (hands, now) = (&self.transfer.handover, eefn::protocol::now_ms());
        if matches!(step, Step::Go { .. }) && lock(&hands.given).as_deref() == Some(node) {
            return Ok(json!({"ok":true}));
        }
        let offer = hands
            .offer(node, coordinator, now)
            .context("it was not offered to that PC, or too long ago; press Transfer here again")?;
        match step {
            Step::Ask { public, helper } => {
                ensure!(
                    helper || !self.reached_through_helper().await?,
                    "some nodes come in through the connect helper; turn it on at that PC first"
                );
                let kept = self.transfer.key_public()?.unwrap_or_default();
                let bytes = serde_json::to_vec(&self.identity(&kept).await?)?;
                let copy = takeover_key::lock(&public, &self.coordinator_id, now, &bytes)?;
                let (key, back) = takeover_key::generate();
                if let Some(offer) = lock(&hands.offer).as_mut() {
                    offer.key = Some(key);
                }
                Ok(json!({"copy":copy,"public":back}))
            }
            Step::Go { copy } => {
                let key = offer.key.context("it has to ask first")?;
                let theirs = copy
                    .map(|copy| {
                        let bytes = takeover_key::open(&key, &copy)?;
                        let theirs = Identity::read(&bytes, &self.coordinator_id)?;
                        ensure!(
                            theirs.0.setup.coordinator_id == coordinator
                                && coordinator != self.coordinator_id,
                            "that is another coordinator's part"
                        );
                        anyhow::Ok(theirs)
                    })
                    .transpose()?;
                *lock(&hands.next) = Some(Next(theirs));
                *lock(&hands.given) = Some(node.to_owned());
                *lock(&hands.offer) = None;
                Ok(json!({"ok":true}))
            }
        }
    }

    /// The other PC has its part: become what it was, which is a backup that
    /// keeps the setup of the new main.
    pub(crate) async fn give_way(&self) -> Result<()> {
        let Some(Next(theirs)) = lock(&self.transfer.handover.next).take() else {
            return Ok(());
        };
        let _busy = self.transfer.busy.lock().await;
        let Some((identity, policy)) = theirs else {
            // It was nothing any node knows, so this one only steps aside.
            self.transfer.set_moved_away(true)?;
            return Ok(());
        };
        let own = self.node_server.authentication_policy();
        let certificate = &own.tls.as_ref().context("no certificate")?.certificate;
        let following = Following {
            schema_version: 1,
            network: eefn::tls::certificate_fingerprint(certificate)?,
            coordinator_id: self.coordinator_id.clone(),
            epoch: self.epoch.load()?.epoch,
            standing: None,
            pass_on: false,
            since_ms: eefn::protocol::now_ms(),
        };
        // If any of it fails, this one still is the main by its settings, and
        // steps aside when a node tells it of the new one.
        self.keep_what_it_was().await?;
        self.take_helper(&identity).await?;
        self.follow.start(&following)?;
        self.transfer.forget_key()?;
        self.backups.forget()?;
        self.take_settings(&identity, policy)?;
        self.transfer.set_moved_away(false)?;
        tracing::warn!("this coordinator was handed over; this PC is a backup now");
        self.request_restart();
        Ok(())
    }

    /// The other PC's side, after its owner said yes.
    async fn accept_handover(&self) -> Result<Value> {
        let following = self
            .follow
            .load()?
            .context("this PC keeps no setup of a main coordinator")?;
        let _busy = self.transfer.busy.lock().await;
        let (key, public) = takeover_key::generate();
        let helper = Self::own_helper().await?.is_some();
        let ask = json!({"step":"ask","public":public,"helper":helper});
        let answer = tell(&self.coordinator_id, ask).await?;
        refused(&answer)?;
        let copy: Locked = serde_json::from_value(answer["copy"].clone())
            .context("the main coordinator cannot hand over yet; update eef there")?;
        let bytes = takeover_key::open(&key, &copy)?;
        let (identity, policy) = Identity::read(&bytes, &self.coordinator_id)?;
        let certificate = policy.tls.as_ref().map(|tls| tls.certificate.as_str());
        ensure!(
            identity.setup.coordinator_id == following.coordinator_id
                && eefn::tls::certificate_fingerprint(certificate.context("no certificate")?)?
                    == following.network,
            "that is not the main coordinator this PC follows"
        );
        // Without a certificate no node ever signed in here.
        let mine = if self.node_server.authentication_policy().tls.is_some() {
            let back = answer["public"].as_str().context("no key to answer with")?;
            let bytes = serde_json::to_vec(&self.identity("").await?)?;
            let now = eefn::protocol::now_ms();
            Some(takeover_key::lock(back, &self.coordinator_id, now, &bytes)?)
        } else {
            None
        };
        for left in (0..TRIES).rev() {
            let go = json!({"step":"go","copy":mine});
            match tell(&self.coordinator_id, go).await {
                Ok(answer) => {
                    refused(&answer)?;
                    break;
                }
                // It may have given way and only its answer is missing. Were
                // it still the main, the nodes would tell it of this one.
                Err(error) if left == 0 => {
                    tracing::warn!(%error, "the old main did not answer; going on");
                }
                Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        }
        // Two helpers with one key must not run at once.
        tokio::time::sleep(AFTER_IT).await;
        let (epoch, before) = self.be_main(&identity, policy).await?;
        self.transfer.handover.set_offered("", None);
        Ok(
            json!({"schema_version":1,"applied":true,"coordinator_id":identity.setup.coordinator_id,
            "nodes":identity.setup.nodes.len(),"epoch":epoch,"kept_before":before}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offer_is_for_one_backup_and_ends() {
        let hands = Handover::default();
        assert!(hands.until("node-b", "backup", 5).is_none());
        *lock(&hands.offer) = Some(Offer {
            node: "node-b".into(),
            coordinator: "backup".into(),
            until_ms: 100,
            key: Some("secret".into()),
        });
        assert_eq!(hands.until("node-b", "backup", 99), Some(100));
        assert!(hands.until("node-b", "backup", 100).is_none());
        assert!(hands.until("node-c", "backup", 5).is_none());
        assert!(hands.until("node-b", "another", 5).is_none());
        assert!(hands.status()["offer"].is_null(), "it is over by now");
        let later = eefn::protocol::now_ms() + 60_000;
        lock(&hands.offer).as_mut().unwrap().until_ms = later;
        let status = hands.status();
        assert_eq!(status["offer"]["node_id"], "node-b");
        assert!(!status.to_string().contains("secret"));
        hands.set_offered("main", Some(5));
        assert!(hands.offered().is_none());
        hands.set_offered("main", Some(later));
        assert_eq!(hands.status()["offered"]["main"], "main");
        hands.set_offered("main", None);
        assert!(hands.offered().is_none());
    }

    #[test]
    fn a_step_is_exactly_what_it_should_be() {
        let read = |step: Value| serde_json::from_value::<Step>(step).is_ok();
        assert!(read(json!({"step":"ask","public":"x","helper":false})));
        assert!(read(json!({"step":"go","copy":null})));
        assert!(!read(json!({"step":"ask","public":"x"})));
        assert!(!read(json!({"step":"go","copy":null,"key":"x"})));
        assert!(!read(json!({"step":"now"})));
        assert!(refused(&json!({"refused":"no"})).is_err());
        assert!(refused(&json!({"ok":true})).is_ok());
    }
}
