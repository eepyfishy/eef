//! The coordinator's side of the shared stores (docs/SHARED-STORE.md): it
//! knows which of the owner's PCs keep which store and passes their sealed
//! questions and answers on. All of it is only in memory.
use anyhow::{Result, ensure};
use eefn::chat::keys::{Card, Sealed};
use eefn::store_sync::{MAX_STORES, Passed, Peer, SyncReply, SyncRequest, Want};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, MutexGuard};
use tokio::sync::oneshot;

/// How long the asked PC has to answer.
pub const ANSWER_WITHIN: std::time::Duration = std::time::Duration::from_secs(20);
const MAX_ASKS_PER_NODE: usize = 4;
const MAX_ASKS: usize = 64;

struct Keeper {
    card: Card,
    stores: BTreeSet<String>,
}

/// Who asked, and the question's id.
type Asking = (String, String);

struct Ask {
    of: String,
    store: String,
    answer: oneshot::Sender<Sealed>,
}

#[derive(Default)]
pub struct StoreRelay {
    keepers: Mutex<HashMap<String, Keeper>>,
    asks: Mutex<HashMap<Asking, Ask>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// A question waiting for its answer. Forgotten when dropped.
pub struct Asked<'a> {
    relay: &'a StoreRelay,
    asking: Asking,
    answer: oneshot::Receiver<Sealed>,
}

impl Asked<'_> {
    pub async fn answer(mut self) -> Option<Sealed> {
        tokio::time::timeout(ANSWER_WITHIN, &mut self.answer)
            .await
            .ok()?
            .ok()
    }
}

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        lock(&self.relay.asks).remove(&self.asking);
    }
}

impl StoreRelay {
    /// `node`, one of the owner's own, says what it keeps. `present` says
    /// whether another PC is connected and still the owner's own. Returns
    /// whom to wake.
    pub fn sync(
        &self,
        node: &str,
        network: &str,
        request: SyncRequest,
        present: impl Fn(&str) -> bool,
    ) -> Result<(SyncReply, Vec<String>)> {
        ensure!(
            request.stores.len() <= MAX_STORES
                && request
                    .stores
                    .iter()
                    .all(|name| eefn::store_sync::valid_store(name)),
            "Invalid shared stores"
        );
        let mut keepers = lock(&self.keepers);
        let Some(card) = request.card else {
            keepers.remove(node);
            return Ok((SyncReply::default(), vec![]));
        };
        card.validate()?;
        ensure!(
            card.node_id == node && card.network == network,
            "that card is not this eef node's"
        );
        let new = keepers
            .get(node)
            .is_none_or(|known| known.card != card || known.stores != request.stores);
        let peers: Vec<Peer> = keepers
            .iter()
            .filter(|(id, _)| *id != node && present(id))
            .filter_map(|(_, keeper)| {
                let stores: BTreeSet<String> = keeper
                    .stores
                    .intersection(&request.stores)
                    .cloned()
                    .collect();
                (!stores.is_empty()).then(|| Peer {
                    card: keeper.card.clone(),
                    stores,
                })
            })
            .collect();
        keepers.insert(
            node.to_owned(),
            Keeper {
                card,
                stores: request.stores,
            },
        );
        let wake = if new || request.changed {
            peers.iter().map(|peer| peer.card.node_id.clone()).collect()
        } else {
            vec![]
        };
        Ok((SyncReply { peers }, wake))
    }

    pub fn keepers(&self) -> Vec<String> {
        lock(&self.keepers).keys().cloned().collect()
    }

    /// `node` is no longer one of the owner's own, or got another credential.
    pub fn forget(&self, node: &str) {
        lock(&self.keepers).remove(node);
        lock(&self.asks).retain(|(asks, _), ask| asks != node && ask.of != node);
    }

    /// `node` asks another keeper. Returns what to pass on to that one, and
    /// the wait for its answer.
    pub fn ask(&self, node: &str, question: Passed) -> Result<(Want, Asked<'_>)> {
        question.validate()?;
        let card = {
            let keepers = lock(&self.keepers);
            let keeps = |id: &str| {
                keepers
                    .get(id)
                    .is_some_and(|keeper| keeper.stores.contains(&question.store))
            };
            ensure!(
                question.node != node && keeps(node) && keeps(&question.node),
                "that eef node does not keep this shared store"
            );
            keepers[node].card.clone()
        };
        let mut asks = lock(&self.asks);
        let asking = (node.to_owned(), question.id.clone());
        let mine = asks.keys().filter(|(asks, _)| asks == node).count();
        ensure!(
            mine < MAX_ASKS_PER_NODE && asks.len() < MAX_ASKS && !asks.contains_key(&asking),
            "too many shared store questions are waiting"
        );
        let (sender, answer) = oneshot::channel();
        asks.insert(
            asking.clone(),
            Ask {
                of: question.node,
                store: question.store.clone(),
                answer: sender,
            },
        );
        let pass_on = Want {
            card,
            question: Passed {
                node: node.to_owned(),
                store: question.store,
                id: question.id,
                sealed: question.sealed,
            },
        };
        let asked = Asked {
            relay: self,
            asking,
            answer,
        };
        Ok((pass_on, asked))
    }

    /// `node` answers. Only the one that was asked can, and only once.
    pub fn give(&self, node: &str, answer: Passed) {
        let mut asks = lock(&self.asks);
        let asking = (answer.node, answer.id);
        if asks
            .get(&asking)
            .is_some_and(|ask| ask.of == node && ask.store == answer.store)
            && let Some(ask) = asks.remove(&asking)
        {
            let _ = ask.answer.send(answer.sealed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eefn::chat::keys::Keyring;

    const STORE: &str = "someone.memory";

    fn says(relay: &StoreRelay, node: &str, changed: bool) -> (Vec<String>, Vec<String>) {
        let ring = Keyring::generate(1).unwrap();
        says_with(relay, &ring, node, changed)
    }

    fn says_with(
        relay: &StoreRelay,
        ring: &Keyring,
        node: &str,
        changed: bool,
    ) -> (Vec<String>, Vec<String>) {
        let request = SyncRequest {
            card: Some(ring.card(node, "network").unwrap()),
            stores: [STORE.to_owned()].into(),
            changed,
        };
        let (reply, wake) = relay
            .sync(node, "network", request, |id| id != "away")
            .unwrap();
        let peers = reply.peers.into_iter().map(|p| p.card.node_id).collect();
        (peers, wake)
    }

    fn text(node: &str, id: u128, body: &str) -> Passed {
        Passed {
            node: node.into(),
            store: STORE.into(),
            id: uuid::Uuid::from_u128(id).to_string(),
            sealed: Sealed {
                seal_id: String::new(),
                enc: String::new(),
                body: body.into(),
            },
        }
    }

    #[test]
    fn keepers_hear_of_each_other_and_of_changes() {
        let relay = StoreRelay::default();
        says(&relay, "away", false);
        let ring = Keyring::generate(1).unwrap();
        assert_eq!(says_with(&relay, &ring, "a", false), (vec![], vec![]));
        let one = vec!["a".to_owned()];
        assert_eq!(says(&relay, "b", false), (one.clone(), one));
        let b = vec!["b".to_owned()];
        assert_eq!(says_with(&relay, &ring, "a", false), (b.clone(), vec![]));
        assert_eq!(says_with(&relay, &ring, "a", true), (b.clone(), b));
        relay.forget("b");
        assert_eq!(says_with(&relay, &ring, "a", true), (vec![], vec![]));
        // A card of another PC, or nothing kept any more.
        let request = SyncRequest {
            card: Some(ring.card("a", "network").unwrap()),
            ..Default::default()
        };
        assert!(relay.sync("b", "network", request, |_| true).is_err());
        relay
            .sync("a", "network", SyncRequest::default(), |_| true)
            .unwrap();
        assert!(!relay.keepers().contains(&"a".to_owned()));
    }

    #[tokio::test]
    async fn only_the_asked_pc_answers() {
        let relay = StoreRelay::default();
        for node in ["a", "b", "c"] {
            says(&relay, node, false);
        }
        assert!(relay.ask("a", text("nobody", 1, "")).is_err());
        assert!(relay.ask("nobody", text("a", 1, "")).is_err());
        assert!(relay.ask("a", text("a", 1, "")).is_err());
        let (passed, asked) = relay.ask("a", text("b", 1, "question")).unwrap();
        assert_eq!(passed.question, text("a", 1, "question"));
        assert_eq!(passed.card.node_id, "a");
        relay.give("c", text("a", 1, "false"));
        relay.give("b", text("a", 2, "other"));
        relay.give("b", text("a", 1, "answer"));
        assert_eq!(asked.answer().await.unwrap().body, "answer");
        // One that is given up leaves nothing behind.
        for id in 1..=20 {
            drop(relay.ask("a", text("b", id, "")).unwrap());
        }
        let _waiting: Vec<_> = (1..=MAX_ASKS_PER_NODE as u128)
            .map(|id| relay.ask("a", text("b", id, "")).unwrap())
            .collect();
        assert!(relay.ask("a", text("b", 99, "")).is_err());
        // A removed PC is not waited for.
        let (_, asked) = relay.ask("c", text("b", 5, "")).unwrap();
        relay.forget("b");
        assert!(asked.answer().await.is_none());
    }
}
