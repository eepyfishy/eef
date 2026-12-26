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
const NOT_LENT: &str = "the model here is not lent to that eef node";
/// How often the coordinator hears again who may ask here.
const EVERY: Duration = Duration::from_secs(60);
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
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    schema_version: u32,
    pub lends_to: BTreeSet<String>,
    pub asks: Option<String>,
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
    }
    if choice != before {
        crate::atomic_file::write(
            &config.with_file_name(FILE),
            &serde_json::to_vec_pretty(&choice)?,
        )?;
    }
    Ok(json!({"schema_version": SCHEMA, "lends_to": choice.lends_to, "asks": choice.asks}))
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
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Found {
    /// The card of the one to ask, when it is connected and lends.
    pub lender: Option<Card>,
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
            Answer::Error(why) => bail!("the PC that lends its model says: {why}"),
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
        let Want { card, question } = want;
        question.validate()?;
        ensure!(choice.lends_to.contains(&question.node), "{NOT_LENT}");
        ensure!(
            question.node != me && known(card, &question.node, network),
            "a question to the model has a wrong card"
        );
        let place = place("question", &question.node, me, &question.id);
        let params = self.unseal(&place, &question.sealed, card)?;
        let mut params = crate::module_link::question(params)?;
        // Whoever is at this PC goes before someone who waits elsewhere.
        params["waited_for"] = json!(false);
        Ok(params)
    }

    fn close(&self, me: &str, want: &Want, answer: Result<Value>) -> Result<Passed> {
        let answer = match answer {
            Ok(result) => Answer::Result(result),
            Err(error) => Answer::Error(error.to_string().chars().take(300).collect()),
        };
        let Want { card, question } = want;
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
    ) -> Result<Option<Card>> {
        let request = Look {
            card: self.card(&service.node_id, network)?,
            lends_to: choice.lends_to.clone(),
            asks: choice.asks.clone(),
        };
        let found: Found = serde_json::from_value(submit(service, LOOK, json!(request)).await?)
            .map_err(|_| anyhow::anyhow!("the coordinator's answer is malformed"))?;
        Ok(found.lender)
    }

    /// Ask the model of the node the person here chose.
    pub async fn think(&self, service: &NodeService, params: Value) -> Result<Value> {
        let choice = choice(&service.config_path);
        let asks = choice.asks.clone().context("no model to ask")?;
        let network = network(service).context("this eef node has no credential of its own")?;
        let me = &service.node_id;
        let lender = self.look(service, &network, &choice).await?;
        let lender = lender
            .context("the PC that lends its model is not connected, or does not lend it to you")?;
        ensure!(
            known(&lender, &asks, &network),
            "the PC that lends its model has a wrong card"
        );
        let mut params = params;
        if let Some(params) = params.as_object_mut() {
            params.remove("timeout");
        }
        let (question, mut waiting) = self.ask(me, &lender, &params)?;
        let want = Want {
            card: self.card(me, &network)?,
            question,
        };
        submit(service, ASK, json!(want)).await?;
        let sealed = tokio::time::timeout(THINK_WITHIN, &mut waiting.answer)
            .await
            .context("the PC that lends its model did not answer")?
            .context("the PC that lends its model did not answer")?;
        self.read(me, &lender, &waiting.id, &sealed)
    }

    /// Runs as long as the eef node does.
    pub async fn run(&self, service: &NodeService) {
        tokio::join!(self.tell(service), self.reply(service));
    }

    /// Say who may ask here: when it changes, and again in case the
    /// coordinator started anew.
    async fn tell(&self, service: &NodeService) {
        let mut told: Option<BTreeSet<String>> = None;
        let mut next = tokio::time::Instant::now();
        loop {
            tokio::time::sleep(CHECK).await;
            let choice = choice(&service.config_path);
            let same = told.as_ref() == Some(&choice.lends_to);
            let nothing = choice.lends_to.is_empty() && told.as_ref().is_none_or(|t| t.is_empty());
            if nothing || same && tokio::time::Instant::now() < next {
                continue;
            }
            let Some(network) = network(service) else {
                continue;
            };
            match self.look(service, &network, &choice).await {
                Ok(_) => {
                    told = Some(choice.lends_to);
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
        // Whoever it comes from hears a no at once instead of waiting for it.
        ensure!(
            want.question.node != *me && known(&want.card, &want.question.node, &network),
            "a question to the model has a wrong card"
        );
        let answer = match self.open(&choice(&service.config_path), me, &network, want) {
            Ok(params) => tokio::time::timeout(THINK_WITHIN, service.think(params))
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the model took too long"))),
            Err(error) => Err(error),
        };
        // The person may have changed their mind meanwhile.
        let lent = choice(&service.config_path)
            .lends_to
            .contains(&want.question.node);
        let answer = if lent {
            answer
        } else {
            Err(anyhow::anyhow!(NOT_LENT))
        };
        submit(service, GIVE, json!(self.close(me, want, answer)?)).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NETWORK: &str = "network";

    fn lends(to: &[&str]) -> Choice {
        Choice {
            schema_version: SCHEMA,
            lends_to: to.iter().map(|node| (*node).to_owned()).collect(),
            asks: None,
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
        }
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
            json!({"schema_version": 1, "lends_to": ["friend"], "asks": "owner"})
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
