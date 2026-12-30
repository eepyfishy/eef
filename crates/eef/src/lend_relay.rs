//! The coordinator's side of lending a model (docs/MODEL-LENDING.md): it
//! knows which eef node lets which others ask, and passes their sealed
//! questions and answers on. All of it is only in memory.
use crate::roles::Choice;
use anyhow::{Context, Result, ensure};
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
    /// Also to whom a role allows it.
    by_role: bool,
}

/// What the network says about one node asking (docs/ROLES.md).
pub struct Says<'a> {
    pub choice: Choice,
    /// Whether another node is the owner's own. A role gives nothing else.
    pub own: &'a (dyn Fn(&str) -> bool + Sync),
}

impl Says<'_> {
    /// Pictures of a PC go only from one of the owner's own nodes to another.
    fn both_own(&self, node: &str, of: &str) -> bool {
        (self.own)(node) && (self.own)(of)
    }

    /// Whether `node` may ask, and whether only its role says so.
    fn may(&self, node: &str, of: &str, lender: &Lender) -> Option<bool> {
        if self.choice == Choice::No || node == of {
            return None;
        }
        if lender.to.contains(node) {
            return Some(false);
        }
        (self.choice == Choice::Allow && lender.by_role && (self.own)(of)).then_some(true)
    }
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
        says: &Says,
    ) -> Result<Found> {
        own_card(&look.card, node, network)?;
        ensure!(
            look.lends_to.len() <= MAX_NODES,
            "a model is lent to too many eef nodes"
        );
        let mut lenders = lock(&self.lenders);
        if look.lends_to.is_empty() && !look.lends_by_role {
            lenders.remove(node);
        } else {
            let lender = Lender {
                card: look.card,
                to: look.lends_to,
                by_role: look.lends_by_role,
            };
            lenders.insert(node.to_owned(), lender);
        }
        let pictures = look.pictures;
        let may = |id: &str| {
            let lender = lenders.get(id).filter(|_| present(id))?;
            if pictures && !says.both_own(node, id) {
                return None;
            }
            says.may(node, id, lender).map(|_| lender.card.clone())
        };
        // The one the person chose, else any that the role allows.
        let lender = look.asks.and_then(|id| may(&id)).or_else(|| {
            let mut ids: Vec<_> = lenders.keys().filter(|_| look.asks_by_role).collect();
            ids.sort();
            ids.into_iter().find_map(|id| may(id))
        });
        Ok(Found {
            lender,
            ..Default::default()
        })
    }

    /// `node` asks. Returns whom to pass it on to, and what.
    pub fn ask(
        &self,
        node: &str,
        network: &str,
        want: Want,
        says: &Says,
    ) -> Result<(String, Want)> {
        want.question.validate()?;
        own_card(&want.card, node, network)?;
        let of = want.question.node.clone();
        let by_role = lock(&self.lenders)
            .get(&of)
            .and_then(|lender| says.may(node, &of, lender))
            .context("that node does not lend its model to this one, or is offline")?;
        ensure!(
            !want.pictures || says.both_own(node, &of),
            "pictures go only between the owner's own nodes"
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
        want.by_role = by_role;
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
            lends_by_role: false,
            asks_by_role: false,
            pictures: false,
        }
    }

    const OPEN: Says = Says {
        choice: Choice::Ask,
        own: &|_| true,
    };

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
    fn a_role_opens_the_models_of_the_owners_own_nodes() {
        let relay = LendRelay::default();
        let card = |node: &str| {
            let ring = Keyring::generate(1).unwrap();
            ring.card(node, NETWORK).unwrap()
        };
        let (mine, friend) = (card("mine"), card("friend"));
        let own = |id: &str| id == "mine";
        let says = |choice| Says { choice, own: &own };
        let lend = |node: &str, card: &Card, to: &[&str]| {
            let mut look = look(card, to, None);
            look.lends_by_role = true;
            relay
                .look(node, NETWORK, look, |_| true, &says(Choice::Ask))
                .unwrap();
        };
        // "borrowed" would come first, but is not the owner's.
        lend("borrowed", &card("borrowed"), &[]);
        lend("mine", &mine, &[]);
        let finds = |choice, chosen: Option<&str>, by_role, there| {
            let mut look = look(&friend, &[], chosen);
            look.asks_by_role = by_role;
            let found = relay
                .look("friend", NETWORK, look, |_| there, &says(choice))
                .unwrap();
            found.lender.map(|card| card.node_id)
        };
        assert_eq!(
            finds(Choice::Allow, None, true, true).as_deref(),
            Some("mine")
        );
        assert_eq!(
            finds(Choice::Allow, Some("mine"), false, true).as_deref(),
            Some("mine")
        );
        assert_eq!(
            finds(Choice::Allow, None, false, true),
            None,
            "not wanted there"
        );
        assert_eq!(finds(Choice::Allow, None, true, false), None, "off");
        assert_eq!(finds(Choice::Allow, Some("borrowed"), false, true), None);
        assert_eq!(finds(Choice::Ask, None, true, true), None);
        let ask = |of: &str, id, choice| {
            let want = Want {
                card: friend.clone(),
                question: text(of, id),
                by_role: false,
                pictures: false,
            };
            relay.ask("friend", NETWORK, want, &says(choice))
        };
        assert!(ask("mine", 1, Choice::Allow).unwrap().1.by_role);
        assert!(ask("borrowed", 2, Choice::Allow).is_err());
        assert!(ask("mine", 3, Choice::Ask).is_err());
        // No goes before what the person at the lending PC chose.
        lend("mine", &mine, &["friend"]);
        assert!(!ask("mine", 4, Choice::Ask).unwrap().1.by_role);
        assert!(ask("mine", 5, Choice::No).is_err());
        assert_eq!(finds(Choice::No, Some("mine"), true, true), None);
    }

    #[test]
    fn pictures_go_only_between_the_owners_own_nodes() {
        let relay = LendRelay::default();
        let card = |node: &str| {
            let ring = Keyring::generate(1).unwrap();
            ring.card(node, NETWORK).unwrap()
        };
        let own = |id: &str| ["desk", "laptop"].contains(&id);
        let says = Says {
            choice: Choice::Allow,
            own: &own,
        };
        let all = ["laptop", "friend", "desk"];
        for node in ["desk", "borrowed"] {
            let lend = look(&card(node), &all, None);
            relay.look(node, NETWORK, lend, |_| true, &says).unwrap();
        }
        let tries = |node: &str, of: &str, id, pictures| {
            let card = card(node);
            let mut asks = look(&card, &[], Some(of));
            asks.pictures = pictures;
            let found = relay.look(node, NETWORK, asks, |_| true, &says).unwrap();
            let want = Want {
                card,
                question: text(of, id),
                by_role: false,
                pictures,
            };
            let passed = relay.ask(node, NETWORK, want, &says);
            assert_eq!(found.lender.is_some(), passed.is_ok(), "{node} {of}");
            passed.is_ok_and(|(_, want)| want.pictures == pictures)
        };
        assert!(tries("laptop", "desk", 1, true));
        assert!(!tries("friend", "desk", 2, true), "a friend's screen");
        assert!(!tries("laptop", "borrowed", 3, true), "to a friend's PC");
        assert!(tries("friend", "desk", 4, false));
        assert!(tries("laptop", "borrowed", 5, false));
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
            let found = relay.look(node, NETWORK, look, |id| id != "away", &OPEN);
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
            by_role: true,
            pictures: false,
        };
        assert!(relay.ask("other", NETWORK, want(&other, 1), &OPEN).is_err());
        assert!(
            relay
                .ask("friend", NETWORK, want(&other, 1), &OPEN)
                .is_err()
        );
        let (of, passed) = relay
            .ask("friend", NETWORK, want(&friend, 1), &OPEN)
            .unwrap();
        assert!(!passed.by_role, "only the coordinator says that");
        assert_eq!((of.as_str(), passed.question), ("owner", text("friend", 1)));
        assert!(
            relay
                .ask("friend", NETWORK, want(&friend, 1), &OPEN)
                .is_err(),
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
            relay
                .ask("friend", NETWORK, want(&friend, id), &OPEN)
                .unwrap();
        }
        assert!(
            relay
                .ask("friend", NETWORK, want(&friend, 99), &OPEN)
                .is_err()
        );
        relay.drop_ask("friend", &text("", 10).id);
        relay
            .ask("friend", NETWORK, want(&friend, 99), &OPEN)
            .unwrap();

        // Taken back, or the lender was removed.
        says("owner", look(&owner, &["other"], None)).unwrap();
        assert!(
            relay
                .ask("friend", NETWORK, want(&friend, 100), &OPEN)
                .is_err()
        );
        relay.forget("owner");
        assert!(relay.ask("other", NETWORK, want(&other, 1), &OPEN).is_err());
        assert!(relay.give("owner", text("friend", 99)).is_none());
    }
}
