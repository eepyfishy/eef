//! One eef node lets another ask its model (docs/MODEL-LENDING.md), so a
//! friend needs no model of their own. The person at each PC chooses: here
//! who may ask, there whom to ask. The coordinator passes sealed questions
//! and answers on, and cannot read them. Nothing of it is kept.
use crate::NodeService;
use crate::chat::driver::{network, submit};
use crate::chat::keys::{Card, Keyring, Sealed, open_from, seal_for, valid_id};
use crate::module_link::THINK_WITHIN;
use crate::protocol::now_ms;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// Submissions to the coordinator.
pub const LOOK: &str = "lend.look";
pub const ASK: &str = "lend.ask";
pub const GIVE: &str = "lend.give";
/// Pushes from it: another node's question, and the answer to one of ours.
pub const WANT: &str = "lend_want";
pub const GIVEN: &str = "lend_given";

pub const FILE: &str = "model-lending.json";
const SCHEMA: u32 = 1;
/// Nodes one lends to.
pub const MAX_NODES: usize = 64;
const MAX_WANTS: usize = 8;
/// A picture as base64. A sealed question with one stays below
/// `MAX_PICTURE_QUESTION`, and that below a line between two PCs.
const MAX_PICTURE: usize = 2 << 20;
pub const MAX_PICTURE_QUESTION: usize = 4 << 20;
const INVITE_MINUTES: u32 = 24 * 60;
const MAX_INVITES: usize = 32;
/// This PC may be off when a friend joins, and hear of it later.
const INVITE_KEPT_MS: u64 = 7 * 24 * 3_600_000;
const NOT_LENT: &str = "its owner has not let you use it";
/// How often the coordinator hears again who may ask here.
const EVERY: Duration = Duration::from_secs(60);
/// How often someone who waits for an answer looks whether that PC is there.
const STILL_THERE: Duration = Duration::from_secs(10);
/// How soon a change of that is noticed.
const CHECK: Duration = Duration::from_secs(5);

/// Read and changed only by the person at this PC.
#[derive(Clone, Debug, PartialEq, Eq, clap::Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Who may ask the model here, and which node this one asks.
    Show {},
    /// Let another node ask the model on this PC. Its questions wait while
    /// you need this PC, such as for a game.
    To {
        node: String,
        /// No longer let it.
        #[arg(long)]
        #[serde(default)]
        off: bool,
    },
    /// Ask another node's model when this PC has none. What modules here ask
    /// can then be read on that PC.
    From {
        node: String,
        /// No longer ask it.
        #[arg(long)]
        #[serde(default)]
        off: bool,
    },
    /// Let the roles of the network decide as well (docs/ROLES.md).
    Roles {
        /// Nodes whose role allows it may ask the model on this PC.
        #[arg(long, action = clap::ArgAction::Set)]
        #[serde(default)]
        lend: Option<bool>,
        /// Modules here may ask the models of the network, when the role of
        /// this node allows it. What they ask can then be read on that PC.
        #[arg(long, action = clap::ArgAction::Set)]
        #[serde(default)]
        ask: Option<bool>,
    },
    /// Let the model of another of your own nodes see what a module here asks it
    /// to look at, such as this screen, when no model on this PC can see. Never
    /// a node that is not marked as yours.
    Pictures {
        /// No longer let it.
        #[arg(long)]
        #[serde(default)]
        off: bool,
    },
    /// Make an invite for a friend: whoever joins with it may ask the model
    /// here. Only on the PC with the network's coordinator.
    Invite {
        /// A note for your own list.
        #[arg(long)]
        #[serde(default)]
        label: Option<String>,
        /// How long it can be used, from 5 minutes to 7 days.
        #[arg(long, default_value_t = INVITE_MINUTES)]
        #[serde(default = "invite_minutes")]
        minutes: u32,
    },
}

fn invite_minutes() -> u32 {
    INVITE_MINUTES
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    schema_version: u32,
    pub lends_to: BTreeSet<String>,
    pub asks: Option<String>,
    /// Invites whose first user may ask here too, and until when they work.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub invites: BTreeMap<String, u64>,
    /// Whether the roles of the network decide too. Not chosen, they do only
    /// on the PC whose person also runs the coordinator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lends_by_role: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks_by_role: Option<bool>,
    /// Whether a picture may go to the model of another of the owner's nodes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pictures: bool,
}

fn load(config: &Path) -> Result<Choice> {
    let bytes = match std::fs::read(config.with_file_name(FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Choice {
                schema_version: SCHEMA,
                ..Default::default()
            });
        }
        Err(error) => return Err(error).context("who may ask the model could not be read"),
    };
    let choice: Choice =
        serde_json::from_slice(&bytes).context("who may ask the model is not in a known shape")?;
    ensure!(
        choice.schema_version == SCHEMA,
        "the version of who may ask the model is not supported"
    );
    Ok(choice)
}

/// A file that cannot be read lends to nobody and asks nobody.
pub fn choice(config: &Path) -> Choice {
    load(config).unwrap_or_default()
}

/// The same with nothing left open.
fn settled(config: &Path) -> Choice {
    // A file that cannot be read says no to both.
    let Ok(mut choice) = load(config) else {
        return Choice::default();
    };
    if choice.lends_by_role.is_none() || choice.asks_by_role.is_none() {
        let here = crate::own_pc::runs_the_network(config);
        choice.lends_by_role.get_or_insert(here);
        choice.asks_by_role.get_or_insert(here);
    }
    choice
}

/// Whether modules here may ask another node's model.
pub fn asks_elsewhere(config: &Path) -> bool {
    let choice = settled(config);
    choice.asks.is_some() || choice.asks_by_role == Some(true)
}

/// Whether the model of another of the owner's nodes may see a picture.
pub fn shows_pictures(config: &Path) -> bool {
    settled(config).pictures
}

/// What is shown to a model: one picture, and nothing else in its place.
fn picture(data: Value) -> Result<String> {
    use base64::Engine;
    let data = data.as_str().context("that is not a picture")?;
    ensure!(data.len() <= MAX_PICTURE, "the picture is too large");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .context("that is not a picture")?;
    ensure!(
        bytes.starts_with(&[0xff, 0xd8, 0xff]) || bytes.starts_with(b"\x89PNG"),
        "that is not a picture"
    );
    Ok(data.to_owned())
}

fn report(config: &Path) -> Value {
    let choice = settled(config);
    json!({"schema_version": SCHEMA, "lends_to": choice.lends_to, "asks": choice.asks,
        "lends_by_role": choice.lends_by_role == Some(true),
        "asks_by_role": choice.asks_by_role == Some(true), "pictures": choice.pictures})
}

fn save(config: &Path, choice: &Choice) -> Result<()> {
    crate::atomic_file::write(
        &config.with_file_name(FILE),
        &serde_json::to_vec_pretty(choice)?,
    )?;
    Ok(())
}

/// What the person at this PC asks for, making an invite included.
pub async fn act(config: &Path, me: &str, action: &Action) -> Result<Value> {
    let Action::Invite { label, minutes } = action else {
        return run(config, me, action);
    };
    let settings: Value = serde_json::from_slice(&std::fs::read(config)?)?;
    ensure!(
        settings["auth_mode"] == "node_credential",
        "this eef node has no credential of its own yet; try again in a minute"
    );
    let now = now_ms();
    let mut choice = load(config)?;
    choice
        .invites
        .retain(|_, until| *until + INVITE_KEPT_MS > now);
    ensure!(
        choice.invites.len() < MAX_INVITES,
        "too many invites are waiting to be used"
    );
    let desk = crate::own_pc::Desk::here()?;
    let mut create = json!({"operation":"create","minutes":minutes,"model_from":me});
    if let Some(label) = label {
        create["label"] = json!(label);
    }
    let created = desk.ask(create).await?;
    let id = created["created"]["invite_id"]
        .as_str()
        .context("no invite was made")?;
    let kept: Result<Value> = async {
        let code = created["code"].as_str().context("no invite was made")?;
        let invitation = crate::invites::Invitation::parse(code)?;
        ensure!(
            settings["coordinator_certificate"] == invitation.coordinator_certificate
                && invitation.model_from.as_deref() == Some(me),
            "this eef node belongs to another network than the coordinator on this PC"
        );
        choice.invites.insert(id.into(), invitation.expires_ms);
        save(config, &choice)?;
        let mut done = report(config);
        done["invite"] =
            json!({"id": id, "code": code, "expires_ms": invitation.expires_ms, "private": true});
        Ok(done)
    }
    .await;
    if kept.is_err() {
        let _ = desk.ask(json!({"operation":"cancel","id":id})).await;
    }
    kept
}

/// Lend to who used an invite that was made here for that.
fn add_joined(config: &Path, me: &str, joined: &BTreeMap<String, String>) -> Result<()> {
    let mut choice = load(config)?;
    let before = choice.clone();
    for (invite, node) in joined {
        if choice.lends_to.len() < MAX_NODES
            && other(node, me).is_ok()
            && choice.invites.remove(invite).is_some()
        {
            choice.lends_to.insert(node.clone());
        }
    }
    if choice != before {
        save(config, &choice)?;
    }
    Ok(())
}

pub fn run(config: &Path, me: &str, action: &Action) -> Result<Value> {
    let mut choice = load(config)?;
    let before = choice.clone();
    match action {
        Action::Show {} => {}
        Action::To { node, off: true } => {
            choice.lends_to.remove(node);
        }
        Action::To { node, off: false } => {
            other(node, me)?;
            choice.lends_to.insert(node.clone());
            ensure!(
                choice.lends_to.len() <= MAX_NODES,
                "a node lends its model to at most {MAX_NODES} others"
            );
        }
        Action::From { node, off: true } => {
            if choice.asks.as_ref() == Some(node) {
                choice.asks = None;
            }
        }
        Action::From { node, off: false } => {
            other(node, me)?;
            choice.asks = Some(node.clone());
        }
        Action::Roles { lend, ask } => {
            choice.lends_by_role = lend.or(choice.lends_by_role);
            choice.asks_by_role = ask.or(choice.asks_by_role);
        }
        Action::Pictures { off } => choice.pictures = !off,
        Action::Invite { .. } => bail!("making an invite needs the coordinator"),
    }
    if choice != before {
        save(config, &choice)?;
    }
    Ok(report(config))
}

fn other(node: &str, me: &str) -> Result<()> {
    crate::network::validate_remote_node_id(node)?;
    ensure!(node != me, "that is this eef node itself");
    Ok(())
}

/// Says who may ask here, and looks for the card of the one to ask.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Look {
    pub card: Card,
    pub lends_to: BTreeSet<String>,
    pub asks: Option<String>,
    /// Invites made here whose user is not known here yet.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub invites: BTreeSet<String>,
    /// Lends to nodes whose role allows it, and asks whom its own role allows.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lends_by_role: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asks_by_role: bool,
    /// For a picture: only between two nodes that are the owner's own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pictures: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Found {
    /// The card of the one to ask, when it is connected and lends.
    pub lender: Option<Card>,
    /// Which eef node used which of those invites.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub joined: BTreeMap<String, String>,
}

/// A sealed question to `node`, or its answer to `node`. The coordinator says
/// in `node` who it comes from when it passes it on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Passed {
    pub node: String,
    pub id: String,
    pub sealed: Sealed,
}

impl Passed {
    pub fn validate(&self) -> Result<()> {
        crate::network::validate_remote_node_id(&self.node)?;
        ensure!(valid_id(&self.id), "not a question to a model");
        Ok(())
    }
}

/// A question with the card of the one asking, for which the coordinator
/// vouches when it passes it on.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Want {
    pub card: Card,
    pub question: Passed,
    /// Only the coordinator says this: the role of the one asking allows it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_role: bool,
    /// It comes with a picture. The coordinator passes such a question on only
    /// between two nodes that are the owner's own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pictures: bool,
}

impl Choice {
    fn lets(&self, want: &Want) -> bool {
        self.lends_to.contains(&want.question.node)
            || want.by_role && self.lends_by_role == Some(true)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Answer {
    Result(Value),
    Error(String),
}

#[derive(Default)]
pub struct Lending {
    /// New for each run of eefn and only in memory.
    ring: Mutex<Option<Keyring>>,
    wants: Mutex<VecDeque<(Instant, Want)>>,
    wanted: tokio::sync::Notify,
    /// Questions asked from here, and of whom.
    asked: Mutex<BTreeMap<String, (String, oneshot::Sender<Sealed>)>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// A question is lost when the PC with the model restarts or goes, so nobody
/// waits on for its answer. `missed` counts the looks that did not find it.
fn still_there(lender: &Card, found: Option<Card>, missed: &mut u32) -> Result<()> {
    match found.filter(|card| card.node_id == lender.node_id) {
        // New for each run of eefn.
        Some(card) if card.sign_key != lender.sign_key => {
            bail!("the PC with the model has restarted")
        }
        Some(_) => *missed = 0,
        None => *missed += 1,
    }
    ensure!(*missed < 3, "the PC with the model went away");
    Ok(())
}

/// What a sealed text belongs to, so it cannot be used anywhere else.
fn place(what: &str, from: &str, to: &str, id: &str) -> Value {
    json!(["lend", what, from, to, id])
}

fn known(card: &Card, node: &str, network: &str) -> bool {
    card.node_id == node && card.network == network && card.validate().is_ok()
}

/// A question that is waited for; forgotten when dropped.
struct Waiting<'a> {
    lending: &'a Lending,
    id: String,
    answer: oneshot::Receiver<Sealed>,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        lock(&self.lending.asked).remove(&self.id);
    }
}

impl Lending {
    fn card(&self, node: &str, network: &str) -> Result<Card> {
        let mut slot = lock(&self.ring);
        if slot.is_none() {
            *slot = Some(Keyring::generate(now_ms())?);
        }
        let ring = slot.as_mut().context("no keys for asking a model")?;
        ring.rotate(now_ms());
        ring.card(node, network)
    }

    fn seal(&self, place: &Value, content: &impl Serialize, to: &Card) -> Result<Sealed> {
        let ring = lock(&self.ring);
        let ring = ring.as_ref().context("no keys for asking a model")?;
        seal_for(ring, place, &serde_json::to_vec(content)?, to)
    }

    fn unseal<T: serde::de::DeserializeOwned>(
        &self,
        place: &Value,
        sealed: &Sealed,
        from: &Card,
    ) -> Result<T> {
        let ring = lock(&self.ring);
        let ring = ring.as_ref().context("no keys for asking a model")?;
        let plain = open_from(ring, place, sealed, from)?;
        // The reason could quote the content.
        serde_json::from_slice(&plain)
            .map_err(|_| anyhow::anyhow!("a question to a model has an unknown form"))
    }

    fn ask(&self, me: &str, lender: &Card, params: &Value) -> Result<(Passed, Waiting<'_>)> {
        let id = uuid::Uuid::new_v4().to_string();
        let to = lender.node_id.clone();
        let sealed = self.seal(&place("question", me, &to, &id), params, lender)?;
        let (sender, answer) = oneshot::channel();
        lock(&self.asked).insert(id.clone(), (to.clone(), sender));
        let waiting = Waiting {
            lending: self,
            id: id.clone(),
            answer,
        };
        let question = Passed {
            node: to,
            id,
            sealed,
        };
        Ok((question, waiting))
    }

    fn read(&self, me: &str, lender: &Card, id: &str, sealed: &Sealed) -> Result<Value> {
        let place = place("answer", &lender.node_id, me, id);
        match self.unseal(&place, sealed, lender)? {
            Answer::Result(result) => Ok(result),
            Answer::Error(why) => bail!("the PC with the model says: {why}"),
        }
    }

    /// The answer to a question from here has come.
    pub fn given(&self, answer: Passed) {
        let mut asked = lock(&self.asked);
        if asked
            .get(&answer.id)
            .is_some_and(|(of, _)| *of == answer.node)
            && let Some((_, waits)) = asked.remove(&answer.id)
        {
            let _ = waits.send(answer.sealed);
        }
    }

    /// Another node asks the model here.
    pub fn want(&self, want: Want) {
        let mut wants = lock(&self.wants);
        if wants.len() < MAX_WANTS {
            wants.push_back((Instant::now(), want));
            self.wanted.notify_one();
        }
    }

    /// What is asked, when the person here lets that node ask.
    fn open(&self, choice: &Choice, me: &str, network: &str, want: &Want) -> Result<Value> {
        let Want { card, question, .. } = want;
        question.validate()?;
        ensure!(choice.lets(want), "{NOT_LENT}");
        ensure!(
            question.node != me && known(card, &question.node, network),
            "a question to the model has a wrong card"
        );
        let place = place("question", &question.node, me, &question.id);
        let mut params: Value = self.unseal(&place, &question.sealed, card)?;
        let shown = params.as_object_mut().and_then(|p| p.remove("picture"));
        // Said outside too, where the coordinator can see it.
        ensure!(
            shown.is_some() == want.pictures,
            "a question to the model has an unknown form"
        );
        let shown = shown.map(picture).transpose()?;
        let mut params = crate::module_link::question(params)?;
        if let Some(shown) = shown {
            params["images"] = json!([shown]);
        }
        // Whoever is at this PC goes before someone who waits elsewhere.
        params["waited_for"] = json!(false);
        Ok(params)
    }

    fn close(&self, me: &str, want: &Want, answer: Result<Value>) -> Result<Passed> {
        let answer = match answer {
            Ok(result) => Answer::Result(result),
            Err(error) => Answer::Error(error.to_string().chars().take(300).collect()),
        };
        let Want { card, question, .. } = want;
        let place = place("answer", me, &question.node, &question.id);
        Ok(Passed {
            node: question.node.clone(),
            id: question.id.clone(),
            sealed: self.seal(&place, &answer, card)?,
        })
    }

    async fn look(
        &self,
        service: &NodeService,
        network: &str,
        choice: &Choice,
        pictures: bool,
    ) -> Result<Found> {
        let now = now_ms();
        let invites = choice.invites.iter();
        let request = Look {
            card: self.card(&service.node_id, network)?,
            lends_to: choice.lends_to.clone(),
            asks: choice.asks.clone(),
            lends_by_role: lends_by_role(service, choice),
            asks_by_role: choice.asks_by_role == Some(true),
            pictures,
            invites: invites
                .filter(|(_, until)| **until + INVITE_KEPT_MS > now)
                .map(|(id, _)| id.clone())
                .collect(),
        };
        serde_json::from_value(submit(service, LOOK, json!(request)).await?)
            .map_err(|_| anyhow::anyhow!("the coordinator's answer is malformed"))
    }

    /// Ask the model of the node the person here chose, with a picture only
    /// when they turned that on and the other node is the owner's own.
    pub async fn think(
        &self,
        service: &NodeService,
        params: Value,
        shown: Option<String>,
    ) -> Result<Value> {
        let choice = settled(&service.config_path);
        let pictures = shown.is_some();
        ensure!(
            !pictures || choice.pictures,
            "no other PC may see pictures of this one"
        );
        ensure!(
            choice.asks.is_some() || choice.asks_by_role == Some(true),
            "no model to ask"
        );
        let network = network(service).context("this eef node has no credential of its own")?;
        let me = &service.node_id;
        let found = self.look(service, &network, &choice, pictures).await?;
        let lender = found.lender.context(if pictures {
            "no other node that is marked as yours lets this one ask its model now"
        } else if choice.asks.is_some() {
            "the PC with the model is off or not connected, or its owner has not let you use it"
        } else {
            "no model on this PC can answer now, and no other node lets this one ask"
        })?;
        let chosen = choice.asks.as_ref() == Some(&lender.node_id);
        ensure!(
            (chosen || choice.asks_by_role == Some(true))
                && lender.node_id != *me
                && known(&lender, &lender.node_id, &network),
            "the PC with the model could not be checked"
        );
        let mut params = params;
        if let Some(params) = params.as_object_mut() {
            params.remove("timeout");
            if let Some(shown) = shown {
                params.insert("picture".into(), json!(picture(json!(shown))?));
            }
        }
        let (question, mut waiting) = self.ask(me, &lender, &params)?;
        let want = Want {
            card: self.card(me, &network)?,
            question,
            by_role: false,
            pictures,
        };
        submit(service, ASK, json!(want)).await?;
        let end = tokio::time::Instant::now() + THINK_WITHIN;
        let mut missed = 0;
        let sealed = loop {
            tokio::select! {
                sealed = &mut waiting.answer => {
                    break sealed.context("the PC with the model did not answer")?;
                }
                _ = tokio::time::sleep(STILL_THERE) => {}
            }
            ensure!(
                tokio::time::Instant::now() < end,
                "the PC with the model did not answer"
            );
            let found = self.look(service, &network, &choice, pictures).await;
            still_there(&lender, found.ok().and_then(|f| f.lender), &mut missed)?;
        };
        self.read(me, &lender, &waiting.id, &sealed)
    }

    /// Runs as long as the eef node does.
    pub async fn run(&self, service: &NodeService) {
        tokio::join!(self.tell(service), self.reply(service));
    }

    /// Say who may ask here: when it changes, and again in case the
    /// coordinator started anew.
    async fn tell(&self, service: &NodeService) {
        let mut told: Option<(BTreeSet<String>, bool)> = None;
        let mut next = tokio::time::Instant::now();
        loop {
            tokio::time::sleep(CHECK).await;
            let choice = settled(&service.config_path);
            let says = (choice.lends_to.clone(), lends_by_role(service, &choice));
            let same = told.as_ref() == Some(&says);
            let nobody = |(to, by_role): &(BTreeSet<String>, bool)| to.is_empty() && !by_role;
            let nothing = nobody(&says) && told.as_ref().is_none_or(nobody);
            // A friend who just joined wants to ask soon.
            let expected = !choice.invites.is_empty();
            let early = same && tokio::time::Instant::now() < next;
            if !expected && (nothing || early) {
                continue;
            }
            let Some(network) = network(service) else {
                continue;
            };
            match self.look(service, &network, &choice, false).await {
                Ok(found) => {
                    if !found.joined.is_empty()
                        && let Err(error) =
                            add_joined(&service.config_path, &service.node_id, &found.joined)
                    {
                        tracing::warn!(%error, "a friend who joined may not ask the model yet");
                    }
                    told = Some(says);
                    next = tokio::time::Instant::now() + EVERY;
                }
                Err(error) => tracing::debug!(%error, "who may ask the model was not told"),
            }
        }
    }

    /// One after the other: a PC has one model in use at a time.
    async fn reply(&self, service: &NodeService) {
        loop {
            self.wanted.notified().await;
            loop {
                let want = lock(&self.wants).pop_front();
                let Some((since, want)) = want else { break };
                if since.elapsed() > THINK_WITHIN {
                    continue;
                }
                if let Err(error) = self.answer(service, &want).await {
                    tracing::debug!(%error, "another node's question to the model was not answered");
                }
            }
        }
    }

    async fn answer(&self, service: &NodeService, want: &Want) -> Result<()> {
        let network = network(service).context("this eef node has no credential of its own")?;
        let me = &service.node_id;
        // Right after a start there are no keys yet to say no with.
        self.card(me, &network)?;
        // Whoever it comes from hears a no at once instead of waiting for it.
        ensure!(
            want.question.node != *me && known(&want.card, &want.question.node, &network),
            "a question to the model has a wrong card"
        );
        let answer = match self.open(&settled(&service.config_path), me, &network, want) {
            Ok(params) => tokio::time::timeout(THINK_WITHIN, service.think(params))
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the model took too long"))),
            Err(error) => Err(error),
        };
        // The person may have changed their mind meanwhile.
        let answer = if settled(&service.config_path).lets(want) {
            answer
        } else {
            Err(anyhow::anyhow!(NOT_LENT))
        };
        submit(service, GIVE, json!(self.close(me, want, answer)?)).await?;
        Ok(())
    }
}

/// Only a node with a model of its own offers one to the network's roles.
fn lends_by_role(service: &NodeService, choice: &Choice) -> bool {
    choice.lends_by_role == Some(true)
        && service
            .model_engine()
            .and_then(|engine| engine.text_model())
            .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NETWORK: &str = "network";

    fn lends(to: &[&str]) -> Choice {
        Choice {
            schema_version: SCHEMA,
            lends_to: to.iter().map(|node| (*node).to_owned()).collect(),
            ..Default::default()
        }
    }

    fn params() -> Value {
        json!({"messages": [{"role": "user", "content": "private words"}], "max_tokens": 9,
            "thinking": false, "waited_for": true, "schema": {"type": "object"}})
    }

    /// As the coordinator passes it on: `node` is now the sender.
    fn passed(from: &str, card: &Card, question: &Passed) -> Want {
        let mut question = question.clone();
        question.node = from.into();
        Want {
            card: card.clone(),
            question,
            by_role: false,
            pictures: false,
        }
    }

    #[test]
    fn a_picture_goes_along_only_when_it_is_said_and_is_one() {
        use base64::Engine;
        let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let (laptop, desk) = (Lending::default(), Lending::default());
        let theirs = laptop.card("laptop", NETWORK).unwrap();
        let mine = desk.card("desk", NETWORK).unwrap();
        let jpeg = b64(&[0xff, 0xd8, 0xff, 0xe0, 1, 2, 3]);
        let opened = |shown: Value, said: bool| {
            let mut params = params();
            if !shown.is_null() {
                params["picture"] = shown;
            }
            let (question, _waiting) = laptop.ask("laptop", &mine, &params).unwrap();
            let mut want = passed("laptop", &theirs, &question);
            want.pictures = said;
            desk.open(&lends(&["laptop"]), "desk", NETWORK, &want)
        };
        let asked = opened(json!(jpeg), true).unwrap();
        assert_eq!(asked["images"], json!([jpeg]));
        assert!(
            opened(json!(jpeg), false).is_err(),
            "the coordinator was not told"
        );
        assert!(opened(Value::Null, true).is_err());
        assert!(opened(Value::Null, false).unwrap().get("images").is_none());
        for other in [
            json!("not base64!"),
            json!(b64(b"MZ a program")),
            json!([jpeg]),
        ] {
            assert!(opened(other, true).is_err());
        }
        let large = b64(&[&[0xff, 0xd8, 0xff][..], &vec![0; MAX_PICTURE]].concat());
        assert!(opened(json!(large), true).is_err());
        // The largest still fits into what one PC may send.
        let full = b64(&[&[0xff, 0xd8, 0xff][..], &vec![0; MAX_PICTURE / 4 * 3 - 6]].concat());
        let mut params = params();
        params["picture"] = json!(full);
        let (question, _waiting) = laptop.ask("laptop", &mine, &params).unwrap();
        let mut want = passed("laptop", &theirs, &question);
        want.pictures = true;
        assert!(serde_json::to_vec(&want).unwrap().len() < MAX_PICTURE_QUESTION);
        assert!(MAX_PICTURE_QUESTION < crate::protocol::MAX_WIRE_LINE);
    }

    #[test]
    fn pictures_are_off_until_the_person_turns_them_on() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        assert!(!shows_pictures(&config));
        let pictures = |off| run(&config, "me", &Action::Pictures { off }).unwrap();
        assert_eq!(pictures(false)["pictures"], true);
        assert!(shows_pictures(&config));
        assert_eq!(pictures(true)["pictures"], false);
        pictures(false);
        std::fs::write(config.with_file_name(FILE), "{").unwrap();
        assert!(!shows_pictures(&config));
    }

    #[test]
    fn a_role_counts_only_where_the_person_lets_roles_decide() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let (friend, owner) = (Lending::default(), Lending::default());
        let mine = owner.card("owner", NETWORK).unwrap();
        let theirs = friend.card("friend", NETWORK).unwrap();
        let (question, _waiting) = friend.ask("friend", &mine, &params()).unwrap();
        let mut want = passed("friend", &theirs, &question);
        want.by_role = true;
        let open = |want: &Want| {
            owner
                .open(&settled(&config), "owner", NETWORK, want)
                .is_ok()
        };
        assert!(!open(&want), "not chosen, and no coordinator here");
        assert!(!asks_elsewhere(&config));
        let roles = |lend, ask| run(&config, "owner", &Action::Roles { lend, ask }).unwrap();
        let shown = roles(Some(true), None);
        assert_eq!(shown["lends_by_role"], true);
        assert_eq!(shown["asks_by_role"], false);
        assert!(open(&want));
        want.by_role = false;
        assert!(!open(&want), "the role does not allow it");
        roles(Some(false), Some(true));
        want.by_role = true;
        assert!(!open(&want));
        assert!(asks_elsewhere(&config));
        std::fs::write(config.with_file_name(FILE), "{").unwrap();
        assert!(!open(&want) && !asks_elsewhere(&config));
    }

    #[test]
    fn a_question_reaches_only_who_lends_and_the_answer_only_who_asked() {
        let (friend, owner) = (Lending::default(), Lending::default());
        let (theirs, mine) = (
            friend.card("friend", NETWORK).unwrap(),
            owner.card("owner", NETWORK).unwrap(),
        );
        let (question, mut waiting) = friend.ask("friend", &mine, &params()).unwrap();
        assert!(!json!(question).to_string().contains("private"));
        let want = passed("friend", &theirs, &question);
        let open = |choice: &Choice, want: &Want| owner.open(choice, "owner", NETWORK, want);
        assert!(open(&lends(&[]), &want).is_err(), "nobody was let in");
        assert!(open(&lends(&["other"]), &want).is_err());
        let asked = open(&lends(&["friend"]), &want).unwrap();
        assert_eq!(asked["messages"], params()["messages"]);
        assert_eq!(asked["schema"], params()["schema"]);
        assert_eq!(asked["waited_for"], false, "the owner's game goes first");

        // Under another's name or card, or for another network.
        let stranger = Lending::default();
        let card = stranger.card("friend", NETWORK).unwrap();
        assert!(open(&lends(&["friend"]), &passed("friend", &card, &question)).is_err());
        assert!(open(&lends(&["x"]), &passed("x", &theirs, &question)).is_err());
        let elsewhere = friend.card("friend", "elsewhere").unwrap();
        let elsewhere = passed("friend", &elsewhere, &question);
        assert!(open(&lends(&["friend"]), &elsewhere).is_err());

        let answer = owner
            .close("owner", &want, Ok(json!({"text": "hi"})))
            .unwrap();
        assert_eq!(answer.node, "friend");
        let mut back = answer.clone();
        back.node = "stranger".into();
        friend.given(back.clone());
        assert!(waiting.answer.try_recv().is_err(), "not whom it asked");
        back.node = "owner".into();
        friend.given(back);
        let sealed = waiting.answer.try_recv().unwrap();
        let read = |id: &str| friend.read("friend", &mine, id, &sealed);
        assert_eq!(read(&waiting.id).unwrap(), json!({"text": "hi"}));
        assert!(read("another").is_err());
        let no = owner.close("owner", &want, Err(anyhow::anyhow!("no model")));
        let no = friend.read("friend", &mine, &waiting.id, &no.unwrap().sealed);
        assert!(no.unwrap_err().to_string().ends_with("no model"));
        drop(waiting);
        assert!(lock(&friend.asked).is_empty());
    }

    #[test]
    fn nobody_waits_for_a_pc_that_went_or_restarted() {
        let card = |lending: &Lending| lending.card("owner", NETWORK).unwrap();
        let owner = Lending::default();
        let (asked, mut missed) = (card(&owner), 0);
        still_there(&asked, None, &mut missed).unwrap();
        still_there(&asked, None, &mut missed).unwrap();
        still_there(&asked, Some(card(&owner)), &mut missed).unwrap();
        assert_eq!(missed, 0, "a short break is no end");
        let again = Some(card(&Lending::default()));
        let why = still_there(&asked, again, &mut missed).unwrap_err();
        assert!(why.to_string().ends_with("restarted"));
        let other = owner.card("other", NETWORK).unwrap();
        for _ in 0..2 {
            still_there(&asked, Some(other.clone()), &mut missed).unwrap();
        }
        assert!(still_there(&asked, None, &mut missed).is_err());
    }

    #[test]
    fn only_who_used_an_invite_made_here_may_ask() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let mut mine = lends(&[]);
        mine.invites = [("one".into(), 1), ("two".into(), 1)].into();
        save(&config, &mine).unwrap();
        let joined = |invite: &str, node: &str| {
            add_joined(&config, "me", &[(invite.into(), node.into())].into()).unwrap();
            choice(&config)
        };
        assert_eq!(joined("another", "stranger"), mine);
        assert_eq!(joined("one", "me"), mine);
        assert_eq!(
            joined("one", "friend").lends_to,
            lends(&["friend"]).lends_to
        );
        let once = joined("one", "stranger");
        assert_eq!(once.lends_to, lends(&["friend"]).lends_to, "it works once");
        assert_eq!(once.invites.len(), 1);
    }

    #[test]
    fn only_a_question_in_the_known_shape_is_asked() {
        let (friend, owner) = (Lending::default(), Lending::default());
        let theirs = friend.card("friend", NETWORK).unwrap();
        let mine = owner.card("owner", NETWORK).unwrap();
        for change in [
            json!({"max_tokens": 1_000_000}),
            json!({"messages": []}),
            json!({"model": "another"}),
        ] {
            let mut params = params();
            for (name, value) in change.as_object().unwrap() {
                params[name] = value.clone();
            }
            let (question, _waiting) = friend.ask("friend", &mine, &params).unwrap();
            let want = passed("friend", &theirs, &question);
            let opened = owner.open(&lends(&["friend"]), "owner", NETWORK, &want);
            assert!(opened.is_err(), "{change}");
        }
    }

    #[test]
    fn the_person_chooses_and_a_broken_file_closes_it() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let to = |node: &str, off| Action::To {
            node: node.into(),
            off,
        };
        let from = |node: &str, off| Action::From {
            node: node.into(),
            off,
        };
        assert_eq!(choice(&config), lends(&[]));
        run(&config, "me", &to("friend", false)).unwrap();
        run(&config, "me", &from("owner", false)).unwrap();
        assert!(run(&config, "me", &to("me", false)).is_err());
        assert!(run(&config, "me", &from("*", false)).is_err());
        let shown = run(&config, "me", &Action::Show {}).unwrap();
        assert_eq!(
            shown,
            json!({"schema_version": 1, "lends_to": ["friend"], "asks": "owner",
                "lends_by_role": false, "asks_by_role": false, "pictures": false})
        );
        run(&config, "me", &from("someone", true)).unwrap();
        assert_eq!(choice(&config).asks.as_deref(), Some("owner"));
        run(&config, "me", &from("owner", true)).unwrap();
        run(&config, "me", &to("friend", true)).unwrap();
        assert_eq!(choice(&config), lends(&[]));
        run(&config, "me", &to("friend", false)).unwrap();
        std::fs::write(config.with_file_name(FILE), "{").unwrap();
        assert!(choice(&config).lends_to.is_empty());
        assert!(run(&config, "me", &to("other", false)).is_err());
    }
}
