//! The coordinator's side of node chat (docs/CHAT.md): it keeps the cards of
//! the PCs that take part, and passes sealed messages on. It cannot open
//! them, keeps each only until its recipient has it, and publishes no event.
use anyhow::{Context, Result, ensure};
use eefn::chat::keys::{SealedKey, valid_id};
use eefn::chat::{Card, Delivery, Envelope, Fetched, MAX_WAIT_MS, Piece, SendReply};
use eefn::chat::{SyncRequest, Want};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Mutex;

/// Waiting messages of one sender. More are refused; nobody's are pushed out.
const MAX_PER_SENDER: usize = 200;
const MAX_BYTES_PER_SENDER: usize = 2 << 20;
const MAX_BYTES: usize = 16 << 20;
/// One sender's finished messages remembered (without their content), to
/// answer a repeat and to say who has them.
const MAX_FINISHED_PER_SENDER: usize = 200;
/// One answer to an eef node.
const MAX_PAGE: usize = 20;
const MAX_PAGE_BYTES: usize = 1 << 20;
/// Pieces of files asked for and not yet given: by one eef node, and by all.
const MAX_WANTS_PER_NODE: usize = 12;
const MAX_WANTS: usize = 48;
/// How long a file's sender has to answer.
pub const GIVE_WITHIN: std::time::Duration = std::time::Duration::from_secs(20);

#[derive(Default, Serialize, Deserialize)]
struct State {
    cards: BTreeMap<String, Card>,
    items: Vec<Item>,
}

#[derive(Serialize, Deserialize)]
struct Item {
    from: String,
    id: String,
    at_ms: u64,
    /// Gone once every recipient has it.
    body: Option<String>,
    /// Who still waits, each with their own sealed key.
    keys: BTreeMap<String, SealedKey>,
    refused: Vec<String>,
}

impl Item {
    fn bytes(&self) -> usize {
        self.body
            .as_ref()
            .map_or(0, |body| body.len() + 256 * self.keys.len())
    }

    /// `node` will never get it.
    fn withhold(&mut self, node: &str) -> bool {
        let waited = self.keys.remove(node).is_some();
        if waited {
            self.refused.push(node.into());
            self.finish();
        }
        waited
    }

    fn finish(&mut self) {
        if self.keys.is_empty() {
            self.body = None;
        }
    }
}

/// What a sync answers, and which eef nodes should be told to ask again.
#[derive(Default)]
pub struct Synced {
    pub messages: Vec<Delivery>,
    pub more: bool,
    pub waiting: BTreeMap<String, Vec<String>>,
    pub refused: BTreeMap<String, Vec<String>>,
    pub wake: BTreeSet<String>,
}

/// Who asks whom for which piece.
type Asking = (String, Want);

pub struct Relay {
    path: PathBuf,
    state: Mutex<State>,
    /// Pieces pass through memory only.
    wants: Mutex<HashMap<Asking, tokio::sync::oneshot::Sender<Fetched>>>,
}

/// A fetch waiting for its answer. Forgotten when dropped.
pub struct Fetching<'a> {
    relay: &'a Relay,
    asking: Asking,
    answer: tokio::sync::oneshot::Receiver<Fetched>,
}

impl Fetching<'_> {
    pub async fn answer(mut self) -> Fetched {
        match tokio::time::timeout(GIVE_WITHIN, &mut self.answer).await {
            Ok(Ok(answer)) => answer,
            _ => Fetched::Offline,
        }
    }
}

impl Drop for Fetching<'_> {
    fn drop(&mut self) {
        self.answer.close();
        let mut wants = self.relay.wants();
        // A newer fetch of the same piece may have taken its place.
        if wants.get(&self.asking).is_some_and(|w| w.is_closed()) {
            wants.remove(&self.asking);
        }
    }
}

impl Relay {
    /// `trusted` says which eef nodes still have a credential of their own.
    pub fn open(path: PathBuf, trusted: impl Fn(&str) -> bool, now_ms: u64) -> Self {
        // The plain-text journal of 0.5 test builds up to test.7.
        let old = path.with_file_name("chat.json");
        if old.exists()
            && let Err(error) = std::fs::remove_file(&old)
        {
            tracing::warn!(%error, "the old plain-text chat journal could not be deleted");
        }
        let mut state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        state.cards.retain(|node, _| trusted(node));
        for item in &mut state.items {
            let gone: Vec<String> = item.keys.keys().filter(|n| !trusted(n)).cloned().collect();
            for node in gone {
                item.withhold(&node);
            }
        }
        state.items.retain(|item| trusted(&item.from));
        let relay = Self {
            path,
            state: Mutex::new(state),
            wants: Mutex::default(),
        };
        relay.expire(now_ms);
        relay
    }

    /// Change the state and save it, or change nothing.
    fn change<T>(&self, change: impl FnOnce(&mut State) -> Result<(T, bool)>) -> Result<T> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (value, changed) = change(&mut state)?;
        if changed {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            eefn::atomic_file::write(&self.path, &serde_json::to_vec(&*state)?)
                .context("chat messages could not be saved")?;
        }
        Ok(value)
    }

    /// Drop what waited too long. Runs on a timer.
    pub fn expire(&self, now_ms: u64) {
        let result = self.change(|state| {
            let before = state.items.len();
            state
                .items
                .retain(|item| item.at_ms.saturating_add(MAX_WAIT_MS) >= now_ms);
            Ok(((), state.items.len() != before))
        });
        if let Err(error) = result {
            tracing::warn!(%error, "old chat messages not removed");
        }
    }

    pub fn cards(&self) -> BTreeMap<String, Card> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .cards
            .clone()
    }

    /// `node` publishes or withdraws its card, confirms what it stored, and
    /// gets what waits for it.
    pub fn sync(&self, node: &str, network: &str, request: SyncRequest) -> Result<Synced> {
        if let Some(card) = &request.card {
            card.validate()?;
            ensure!(
                card.node_id == node && card.network == network,
                "that chat card is not this eef node's"
            );
        }
        self.change(|state| {
            let mut synced = Synced::default();
            let mut changed = false;
            let known = state.cards.get(node);
            if known != request.card.as_ref() {
                changed = true;
                synced.wake.extend(state.cards.keys().cloned());
                match request.card {
                    Some(card) => {
                        state.cards.insert(node.into(), card);
                    }
                    None => {
                        state.cards.remove(node);
                    }
                }
            }
            let received: BTreeSet<_> = request.received.into_iter().collect();
            let takes_part = state.cards.contains_key(node);
            for item in &mut state.items {
                let got = received
                    .iter()
                    .any(|r| r.id == item.id && r.from == item.from);
                let done = if got {
                    let waited = item.keys.remove(node).is_some();
                    item.finish();
                    waited
                } else {
                    !takes_part && item.withhold(node)
                };
                if done {
                    changed = true;
                    synced.wake.insert(item.from.clone());
                }
            }
            let mut bytes = 0;
            for item in &state.items {
                let (Some(body), Some(key)) = (&item.body, item.keys.get(node)) else {
                    continue;
                };
                if synced.messages.len() >= MAX_PAGE || bytes > MAX_PAGE_BYTES {
                    synced.more = true;
                    break;
                }
                bytes += body.len();
                synced.messages.push(Delivery {
                    schema_version: 2,
                    id: item.id.clone(),
                    from_node: item.from.clone(),
                    at_ms: item.at_ms,
                    body: body.clone(),
                    key: key.clone(),
                });
            }
            for id in request.ask.iter().take(500) {
                let item = state.items.iter().find(|i| i.from == node && i.id == *id);
                if let Some(item) = item {
                    let waiting = item.keys.keys().cloned().collect();
                    synced.waiting.insert(id.clone(), waiting);
                    if !item.refused.is_empty() {
                        synced.refused.insert(id.clone(), item.refused.clone());
                    }
                }
            }
            synced.wake.remove(node);
            Ok((synced, changed))
        })
    }

    /// Take a sealed message from `from`. The same id again changes nothing.
    /// Returns whom to wake.
    pub fn send(
        &self,
        from: &str,
        envelope: Envelope,
        now_ms: u64,
    ) -> Result<(SendReply, Vec<String>)> {
        envelope.validate()?;
        self.change(|state| {
            ensure!(
                state.cards.contains_key(from),
                "this eef node has not joined chat"
            );
            if let Some(item) = state
                .items
                .iter()
                .find(|item| item.from == from && item.id == envelope.id)
            {
                let reply = SendReply {
                    at_ms: item.at_ms,
                    refused: item.refused.clone(),
                };
                return Ok(((reply, vec![]), false));
            }
            let (keys, refused): (Vec<_>, Vec<_>) = envelope
                .keys
                .into_iter()
                .partition(|key| key.to != from && state.cards.contains_key(&key.to));
            let refused: Vec<String> = refused.into_iter().map(|key| key.to).collect();
            let mut item = Item {
                from: from.into(),
                id: envelope.id,
                at_ms: now_ms,
                body: Some(envelope.body),
                keys: keys.into_iter().map(|key| (key.to.clone(), key)).collect(),
                refused: refused.clone(),
            };
            item.finish();
            let mine: Vec<usize> = state
                .items
                .iter()
                .filter(|other| other.from == from && other.body.is_some())
                .map(Item::bytes)
                .collect();
            let all: usize = state.items.iter().map(Item::bytes).sum();
            // The sender keeps it and tries again after "too many".
            ensure!(
                mine.len() < MAX_PER_SENDER
                    && mine.iter().sum::<usize>() + item.bytes() <= MAX_BYTES_PER_SENDER
                    && all + item.bytes() <= MAX_BYTES,
                "too many chat messages are waiting for PCs that are offline"
            );
            let wake = item.keys.keys().cloned().collect();
            state.items.push(item);
            // Finished ones never use up the limits above, so they have their
            // own: the sender's oldest give way.
            let done = |item: &Item| item.from == from && item.body.is_none();
            let mut extra = state
                .items
                .iter()
                .filter(|item| done(item))
                .count()
                .saturating_sub(MAX_FINISHED_PER_SENDER);
            state.items.retain(|item| {
                let drop = extra > 0 && done(item);
                extra -= usize::from(drop);
                !drop
            });
            Ok((
                (
                    SendReply {
                        at_ms: now_ms,
                        refused,
                    },
                    wake,
                ),
                true,
            ))
        })
    }

    /// `node` was removed from the network or got another credential: its card,
    /// what it sent and what waits for it go. Returns whom to wake.
    pub fn forget(&self, node: &str) -> Result<Vec<String>> {
        self.change(|state| {
            let mut changed = state.cards.remove(node).is_some();
            let before = state.items.len();
            state.items.retain(|item| item.from != node);
            changed |= state.items.len() != before;
            for item in &mut state.items {
                changed |= item.withhold(node);
            }
            let wake = if changed {
                state.cards.keys().cloned().collect()
            } else {
                vec![]
            };
            Ok((wake, changed))
        })
    }

    fn wants(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<Asking, tokio::sync::oneshot::Sender<Fetched>>> {
        self.wants
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// `node` asks for a piece of a file. Whether it may have it is for the
    /// file's sender to say. None when that one is not in chat, or when too much
    /// is asked for at once: the eef node tries again later.
    pub fn fetch(&self, node: &str, want: Want) -> Result<Option<Fetching<'_>>> {
        ensure!(valid_id(&want.file), "not a chat file");
        {
            let cards = self.cards();
            ensure!(
                cards.contains_key(node) && want.node != node,
                "this eef node has not joined chat"
            );
            if !cards.contains_key(&want.node) {
                return Ok(None);
            }
        }
        let mut wants = self.wants();
        wants.retain(|_, answer| !answer.is_closed());
        let mine = wants.keys().filter(|(asks, _)| asks == node).count();
        let asking = (node.to_owned(), want);
        // Asking for the same piece again takes no more room.
        if !wants.contains_key(&asking) && (mine >= MAX_WANTS_PER_NODE || wants.len() >= MAX_WANTS)
        {
            return Ok(None);
        }
        let (give, answer) = tokio::sync::oneshot::channel();
        wants.insert(asking.clone(), give);
        drop(wants);
        Ok(Some(Fetching {
            relay: self,
            asking,
            answer,
        }))
    }

    /// `from` gives a piece, or says it has none for that eef node.
    pub fn give(&self, from: &str, piece: Piece) {
        let Want {
            node: to,
            file,
            piece: number,
        } = piece.want;
        let asking = (
            to,
            Want {
                node: from.into(),
                file,
                piece: number,
            },
        );
        // Every sealed piece has the same size; anything else is no piece.
        let fits = |data: &String| data.len() == eefn::chat::files::SEALED.div_ceil(3) * 4;
        // Nobody waits any more, or nobody asked: it goes nowhere.
        if let Some(waiting) = self.wants().remove(&asking) {
            let _ = waiting.send(match piece.data.filter(fits) {
                Some(data) => Fetched::Piece { data },
                None => Fetched::Gone,
            });
        }
    }

    /// The sender deleted a message: it goes to nobody else.
    pub fn drop_message(&self, from: &str, id: &str) -> Result<()> {
        ensure!(valid_id(id), "not a chat message id");
        self.change(|state| {
            let mut changed = false;
            for item in &mut state.items {
                if item.from == from && item.id == id && !item.keys.is_empty() {
                    item.keys.clear();
                    item.finish();
                    changed = true;
                }
            }
            Ok(((), changed))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eefn::chat::keys::{Keyring, message_id, seal};
    use eefn::chat::{Action, Payload, Received, Where};

    const NET: &str = "net";

    fn join(relay: &Relay, ring: &Keyring, node: &str) -> Synced {
        let request = SyncRequest {
            card: Some(ring.card(node, NET).unwrap()),
            ..Default::default()
        };
        relay.sync(node, NET, request).unwrap()
    }

    fn message(ring: &Keyring, from: &str, to: &[(&Keyring, &str)]) -> Envelope {
        let nonce = uuid::Uuid::new_v4().to_string();
        let payload = Payload {
            v: 2,
            from: from.into(),
            nonce: nonce.clone(),
            network: NET.into(),
            recipients: to.iter().map(|(_, node)| (*node).into()).collect(),
            sent_ms: 1,
            sign_key: ring.sign_key().unwrap(),
            conversation: Where::Everyone {},
            action: Action::Text {
                text: "for their eyes".into(),
                reply_to: None,
                show: false,
                file: None,
                by_module: false,
            },
        };
        let cards: Vec<Card> = to
            .iter()
            .map(|(ring, node)| ring.card(node, NET).unwrap())
            .collect();
        seal(ring, &message_id(from, &nonce), &payload, &cards).unwrap()
    }

    #[test]
    fn keeps_sealed_messages_only_until_each_recipient_has_them() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("chat.json"), "[\"old plain text\"]").unwrap();
        let path = dir.path().join("chat-relay.json");
        let relay = Relay::open(path.clone(), |_| true, 1);
        assert!(!dir.path().join("chat.json").exists());
        let (a, b, c) = (
            Keyring::generate(1).unwrap(),
            Keyring::generate(1).unwrap(),
            Keyring::generate(1).unwrap(),
        );
        let sealed = message(&a, "a", &[(&b, "b"), (&c, "c")]);
        assert!(
            relay.send("a", sealed.clone(), 1).is_err(),
            "a has not joined"
        );
        join(&relay, &a, "a");
        assert!(join(&relay, &b, "b").wake.contains("a"));
        let (reply, wake) = relay.send("a", sealed.clone(), 5).unwrap();
        assert_eq!((reply.refused, wake), (vec!["c".into()], vec!["b".into()]));
        assert_eq!(
            relay.send("a", sealed.clone(), 9).unwrap().0.at_ms,
            5,
            "once"
        );
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("eyes"));

        // It survives a restart, and is b's alone.
        let relay = Relay::open(path.clone(), |_| true, 6);
        assert!(join(&relay, &a, "a").messages.is_empty());
        let waiting = join(&relay, &b, "b").messages;
        assert_eq!(waiting.len(), 1);
        assert_eq!(
            (waiting[0].from_node.as_str(), waiting[0].key.to.as_str()),
            ("a", "b")
        );
        let request = SyncRequest {
            card: Some(b.card("b", NET).unwrap()),
            received: vec![Received {
                from: "a".into(),
                id: sealed.id.clone(),
            }],
            ask: vec![],
        };
        let synced = relay.sync("b", NET, request).unwrap();
        assert!(synced.messages.is_empty() && synced.wake.contains("a"));
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains(&sealed.body)
        );
        let request = SyncRequest {
            card: Some(a.card("a", NET).unwrap()),
            received: vec![],
            ask: vec![sealed.id.clone()],
        };
        let answer = relay.sync("a", NET, request).unwrap();
        assert_eq!(
            answer.waiting[&sealed.id],
            Vec::<String>::new(),
            "delivered"
        );
    }

    #[test]
    fn leaving_removal_age_and_delete_all_drop_what_waits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat-relay.json");
        let relay = Relay::open(path.clone(), |_| true, 1);
        let (a, b) = (Keyring::generate(1).unwrap(), Keyring::generate(1).unwrap());
        join(&relay, &a, "a");
        join(&relay, &b, "b");
        let send = |relay: &Relay| {
            let sealed = message(&a, "a", &[(&b, "b")]);
            relay.send("a", sealed.clone(), 5).unwrap();
            sealed
        };
        send(&relay);
        relay.sync("b", NET, SyncRequest::default()).unwrap();
        assert!(
            join(&relay, &b, "b").messages.is_empty(),
            "chat was turned off"
        );
        let sealed = send(&relay);
        relay.drop_message("b", &sealed.id).unwrap();
        assert_eq!(join(&relay, &b, "b").messages.len(), 1, "not b's to delete");
        relay.drop_message("a", &sealed.id).unwrap();
        assert!(join(&relay, &b, "b").messages.is_empty());
        send(&relay);
        relay.expire(5 + MAX_WAIT_MS + 1);
        assert!(join(&relay, &b, "b").messages.is_empty());
        send(&relay);
        let relay = Relay::open(path, |node| node != "b", 6);
        assert!(!relay.cards().contains_key("b"), "revoked");
        assert!(join(&relay, &b, "b").messages.is_empty());
        let stolen = SyncRequest {
            card: Some(b.card("b", NET).unwrap()),
            ..Default::default()
        };
        assert!(relay.sync("a", NET, stolen).is_err(), "another PC's card");

        // Removed while running.
        let sealed = send(&relay);
        assert_eq!(relay.forget("b").unwrap(), ["a"]);
        let request = SyncRequest {
            card: Some(a.card("a", NET).unwrap()),
            received: vec![],
            ask: vec![sealed.id.clone()],
        };
        let answer = relay.sync("a", NET, request).unwrap();
        assert!(answer.waiting[&sealed.id].is_empty());
        assert_eq!(answer.refused[&sealed.id], ["b"], "not called delivered");
        assert!(!relay.cards().contains_key("b"));
        assert!(join(&relay, &b, "b").messages.is_empty());
        send(&relay);
        relay.forget("a").unwrap();
        assert!(
            join(&relay, &b, "b").messages.is_empty(),
            "nor what it sent"
        );
        assert!(relay.forget("a").unwrap().is_empty(), "nothing left to do");
    }

    #[test]
    fn a_flooder_is_refused_and_nobody_elses_messages_go() {
        let dir = tempfile::tempdir().unwrap();
        let relay = Relay::open(dir.path().join("chat-relay.json"), |_| true, 1);
        let rings: Vec<Keyring> = (0..3).map(|_| Keyring::generate(1).unwrap()).collect();
        for (ring, node) in rings.iter().zip(["a", "b", "c"]) {
            join(&relay, ring, node);
        }
        let quiet = message(&rings[2], "c", &[(&rings[1], "b")]);
        relay.send("c", quiet.clone(), 2).unwrap();
        let mut refused = None;
        for _ in 0..=MAX_PER_SENDER {
            let sealed = message(&rings[0], "a", &[(&rings[1], "b")]);
            refused = relay.send("a", sealed, 3).err();
        }
        assert!(refused.unwrap().to_string().contains("too many"));
        assert_eq!(join(&relay, &rings[1], "b").messages[0].id, quiet.id);
        let more = message(&rings[2], "c", &[(&rings[1], "b")]);
        relay.send("c", more, 4).unwrap();

        // Messages for nobody do not pile up either.
        let gone = Keyring::generate(1).unwrap();
        for _ in 0..MAX_FINISHED_PER_SENDER + 20 {
            let sealed = message(&rings[2], "c", &[(&gone, "gone")]);
            relay.send("c", sealed, 5).unwrap();
        }
        let state = relay.state.lock().unwrap();
        let finished = state.items.iter().filter(|i| i.body.is_none()).count();
        assert_eq!(finished, MAX_FINISHED_PER_SENDER);
    }
    #[tokio::test]
    async fn pieces_go_only_from_the_one_asked_to_the_one_who_asked() {
        let dir = tempfile::tempdir().unwrap();
        let relay = Relay::open(dir.path().join("chat-relay.json"), |_| true, 1);
        let want = |node: &str, piece| Want {
            node: node.into(),
            file: "6f9619ff-8b86-4011-b42d-00c04fc964ff".into(),
            piece,
        };
        assert!(relay.fetch("b", want("a", 0)).is_err(), "not in chat");
        for node in ["a", "b", "c"] {
            join(&relay, &Keyring::generate(1).unwrap(), node);
        }
        assert!(relay.fetch("b", want("off", 0)).unwrap().is_none());
        assert!(relay.fetch("b", want("b", 0)).is_err());
        let fetching = relay.fetch("b", want("a", 0)).unwrap().unwrap();
        let sealed = "s".repeat(eefn::chat::files::SEALED.div_ceil(3) * 4);
        let give = |from: &str, to: &str, data: Option<&str>| {
            let piece = Piece {
                want: want(to, 0),
                data: data.map(str::to_owned),
            };
            relay.give(from, piece);
        };
        give("c", "b", Some("false"));
        give("a", "c", Some("astray"));
        give("a", "b", Some(&sealed));
        assert!(matches!(fetching.answer().await, Fetched::Piece { data } if data == sealed));
        let fetching = relay.fetch("b", want("a", 0)).unwrap().unwrap();
        give("a", "b", Some("not a piece"));
        assert!(matches!(fetching.answer().await, Fetched::Gone));
        let fetching = relay.fetch("b", want("a", 0)).unwrap().unwrap();
        give("a", "b", None);
        assert!(matches!(fetching.answer().await, Fetched::Gone));
        // Bounded for each eef node, and freed when nobody waits any more.
        let open: Vec<_> = (0..MAX_WANTS_PER_NODE as u64)
            .map(|n| relay.fetch("b", want("a", n)).unwrap().unwrap())
            .collect();
        assert!(relay.fetch("b", want("a", 99)).unwrap().is_none());
        assert!(relay.fetch("c", want("a", 9)).unwrap().is_some());
        drop(open);
        assert!(relay.fetch("b", want("a", 9)).unwrap().is_some());
    }
}
