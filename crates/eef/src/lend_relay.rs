//! The coordinator's side of lending a model (docs/MODEL-LENDING.md): it
//! knows which eef node lets which others ask, and passes their sealed
//! questions and answers on. All of it is only in memory.
use anyhow::{Result, ensure};
use eefn::chat::keys::Card;
use eefn::model_lending::{Found, Look, MAX_NODES, Passed, Want};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long an answer may take, with loading the model.
const ANSWER_WITHIN: Duration = Duration::from_secs(660);
const MAX_ASKS_PER_NODE: usize = 4;
const MAX_ASKS: usize = 64;

struct Lender {
    card: Card,
    to: BTreeSet<String>,
}

#[derive(Default)]
pub struct LendRelay {
    lenders: Mutex<HashMap<String, Lender>>,
    /// Who asked and the question's id: whom, and since when.
    asks: Mutex<HashMap<(String, String), (String, Instant)>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn own_card(card: &Card, node: &str, network: &str) -> Result<()> {
    card.validate()?;
    ensure!(
        card.node_id == node && card.network == network,
        "that card is not this eef node's"
    );
    Ok(())
}

impl LendRelay {
    /// `node` says whom it lends to and finds whom it wants to ask. `present`
    /// says whether another node is connected.
    pub fn look(
        &self,
        node: &str,
        network: &str,
        look: Look,
        present: impl Fn(&str) -> bool,
    ) -> Result<Found> {
        own_card(&look.card, node, network)?;
        ensure!(
            look.lends_to.len() <= MAX_NODES,
            "a model is lent to too many eef nodes"
        );
        let mut lenders = lock(&self.lenders);
        if look.lends_to.is_empty() {
            lenders.remove(node);
        } else {
            let lender = Lender {
                card: look.card,
                to: look.lends_to,
            };
            lenders.insert(node.to_owned(), lender);
        }
        let lender = look.asks.filter(|id| present(id)).and_then(|id| {
            let lender = lenders.get(&id)?;
            lender.to.contains(node).then(|| lender.card.clone())
        });
        Ok(Found {
            lender,
            ..Default::default()
        })
    }

    /// `node` asks. Returns whom to pass it on to, and what.
    pub fn ask(&self, node: &str, network: &str, want: Want) -> Result<(String, Want)> {
        want.question.validate()?;
        own_card(&want.card, node, network)?;
        let of = want.question.node.clone();
        ensure!(
            lock(&self.lenders)
                .get(&of)
                .is_some_and(|lender| lender.to.contains(node)),
            "that node does not lend its model to this one, or is offline"
        );
        let mut asks = lock(&self.asks);
        asks.retain(|_, (_, since)| since.elapsed() < ANSWER_WITHIN);
        let mine = asks.keys().filter(|(asks, _)| asks == node).count();
        let asking = (node.to_owned(), want.question.id.clone());
        ensure!(
            mine < MAX_ASKS_PER_NODE && asks.len() < MAX_ASKS && !asks.contains_key(&asking),
            "too many questions to a model are waiting"
        );
        asks.insert(asking, (of.clone(), Instant::now()));
        let mut want = want;
        want.question.node = node.to_owned();
        Ok((of, want))
    }

    /// `node` answers. Only the one that was asked can, and only once.
    /// Returns whom to pass it on to, and what.
    pub fn give(&self, node: &str, answer: Passed) -> Option<(String, Passed)> {
        let mut asks = lock(&self.asks);
        let asking = (answer.node.clone(), answer.id.clone());
        asks.get(&asking).filter(|(of, _)| of == node)?;
        asks.remove(&asking);
        let to = answer.node.clone();
        let mut answer = answer;
        answer.node = node.to_owned();
        Some((to, answer))
    }

    /// `node` was removed or got another credential.
    pub fn forget(&self, node: &str) {
        lock(&self.lenders).remove(node);
        lock(&self.asks).retain(|(asks, _), (of, _)| asks != node && of != node);
    }

    /// It could not be passed on.
    pub fn drop_ask(&self, node: &str, id: &str) {
        lock(&self.asks).remove(&(node.to_owned(), id.to_owned()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eefn::chat::keys::{Keyring, Sealed};

    const NETWORK: &str = "network";

    fn look(card: &Card, to: &[&str], asks: Option<&str>) -> Look {
        Look {
            card: card.clone(),
            lends_to: to.iter().map(|node| (*node).to_owned()).collect(),
            asks: asks.map(str::to_owned),
            invites: Default::default(),
        }
    }

    fn text(node: &str, id: u128) -> Passed {
        Passed {
            node: node.into(),
            id: uuid::Uuid::from_u128(id).to_string(),
            sealed: Sealed {
                seal_id: String::new(),
                enc: String::new(),
                body: "sealed".into(),
            },
        }
    }

    #[test]
    fn only_who_is_let_in_finds_and_asks_the_lender() {
        let relay = LendRelay::default();
        let card = |node: &str| {
            let ring = Keyring::generate(1).unwrap();
            ring.card(node, NETWORK).unwrap()
        };
        let (owner, friend, other) = (card("owner"), card("friend"), card("other"));
        let says = |node: &str, look: Look| {
            let found = relay.look(node, NETWORK, look, |id| id != "away");
            found.map(|found| found.lender.map(|card| card.node_id))
        };
        assert_eq!(
            says("friend", look(&friend, &[], Some("owner"))).unwrap(),
            None
        );
        says("owner", look(&owner, &["friend"], None)).unwrap();
        let found = says("friend", look(&friend, &[], Some("owner"))).unwrap();
        assert_eq!(found.as_deref(), Some("owner"));
        assert_eq!(
            says("other", look(&other, &[], Some("owner"))).unwrap(),
            None
        );
        assert!(
            says("other", look(&owner, &[], None)).is_err(),
            "not its card"
        );

        let want = |card: &Card, id| Want {
            card: card.clone(),
            question: text("owner", id),
        };
        assert!(relay.ask("other", NETWORK, want(&other, 1)).is_err());
        assert!(relay.ask("friend", NETWORK, want(&other, 1)).is_err());
        let (of, passed) = relay.ask("friend", NETWORK, want(&friend, 1)).unwrap();
        assert_eq!((of.as_str(), passed.question), ("owner", text("friend", 1)));
        assert!(
            relay.ask("friend", NETWORK, want(&friend, 1)).is_err(),
            "twice"
        );
        assert!(relay.give("other", text("friend", 1)).is_none());
        assert!(relay.give("owner", text("friend", 2)).is_none());
        let (to, answer) = relay.give("owner", text("friend", 1)).unwrap();
        assert_eq!((to.as_str(), answer), ("friend", text("owner", 1)));
        assert!(
            relay.give("owner", text("friend", 1)).is_none(),
            "only once"
        );

        for id in 10..10 + MAX_ASKS_PER_NODE as u128 {
            relay.ask("friend", NETWORK, want(&friend, id)).unwrap();
        }
        assert!(relay.ask("friend", NETWORK, want(&friend, 99)).is_err());
        relay.drop_ask("friend", &text("", 10).id);
        relay.ask("friend", NETWORK, want(&friend, 99)).unwrap();

        // Taken back, or the lender was removed.
        says("owner", look(&owner, &["other"], None)).unwrap();
        assert!(relay.ask("friend", NETWORK, want(&friend, 100)).is_err());
        relay.forget("owner");
        assert!(relay.ask("other", NETWORK, want(&other, 1)).is_err());
        assert!(relay.give("owner", text("friend", 99)).is_none());
    }
}
