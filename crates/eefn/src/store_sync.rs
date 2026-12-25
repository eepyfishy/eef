//! Keeps the shared stores (crate::shared_store, docs/SHARED-STORE.md) of this
//! PC's modules the same as on the owner's other PCs. Each PC asks the others
//! for what it lacks. Questions and answers are sealed from PC to PC and pass
//! through the coordinator's memory, which cannot read them and keeps nothing.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::NodeService;
use crate::chat::driver::{network, submit};
use crate::chat::keys::{Card, Keyring, Sealed, open_from, seal_for, valid_id};
use crate::module_storage::ModuleStorage;
use crate::protocol::now_ms;
use crate::shared_store::{Have, Record, SharedStore};
use crate::submission::SubmissionFailure;

/// Submissions to the coordinator.
pub const SYNC: &str = "store.sync";
pub const ASK: &str = "store.ask";
pub const GIVE: &str = "store.give";
/// Pushes from it: look again, and another PC's question.
pub const WAKE: &str = "store_wake";
pub const WANT: &str = "store_want";

/// Shared stores on one PC, with those of single people.
pub const MAX_STORES: usize = 256;
/// What one module may keep in its shared store on this PC.
const STORE_BYTES: u64 = 256 << 20;
/// And for one person.
const PERSON_BYTES: u64 = 64 << 20;
/// Records in one answer. A single one may be a little larger.
const ANSWER_BYTES: usize = 96 * 1024;
const MAX_WANTS: usize = 32;
/// How long to wait for another PC to do what is its turn, and how long
/// without the others until this one counts itself as alone.
pub const PATIENCE: Duration = Duration::from_secs(120);
/// How often to look without being woken, in case a wake was lost.
const EVERY: Duration = Duration::from_secs(60);
/// How soon a module that was turned on or off is noticed.
const CHECK: Duration = Duration::from_secs(5);
/// Several changes in a row are announced once.
const GATHER: Duration = Duration::from_millis(300);

/// A store's name: a module's id, or that and `/` and a person's id.
pub fn valid_store(name: &str) -> bool {
    let (module, person) = parts(name);
    crate::modules::valid_module_id(module) && person.is_none_or(valid_id)
}

fn parts(name: &str) -> (&str, Option<&str>) {
    match name.split_once('/') {
        Some((module, person)) => (module, Some(person)),
        None => (name, None),
    }
}

/// Which stores this PC keeps. Without a card it keeps none any more.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncRequest {
    pub card: Option<Card>,
    pub stores: BTreeSet<String>,
    /// Something new was written here since the last time.
    pub changed: bool,
}

/// Another of the owner's PCs that is connected and keeps some of the same.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    pub card: Card,
    pub stores: BTreeSet<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncReply {
    pub peers: Vec<Peer>,
}

/// A sealed question to `node`, or its sealed answer to `node`. The
/// coordinator says in `node` who it comes from when it passes it on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Passed {
    pub node: String,
    pub store: String,
    pub id: String,
    pub sealed: Sealed,
}

impl Passed {
    pub fn validate(&self) -> Result<()> {
        crate::network::validate_remote_node_id(&self.node)?;
        ensure!(
            valid_store(&self.store) && valid_id(&self.id),
            "not a shared store request"
        );
        Ok(())
    }
}

/// A question as it reaches the PC that is asked, with the card of the one
/// asking, which the coordinator vouches for.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Want {
    pub card: Card,
    pub question: Passed,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    have: Have,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    have: Have,
    records: Vec<Record>,
}

pub type Shared = Arc<Mutex<SharedStore>>;

/// Which of the PCs that keep a store does what must happen once, such as a
/// reminder: the first by id of those that are connected.
struct Turns {
    /// Without the others since then; at first since eefn started.
    apart: Option<Instant>,
    /// In touch with them without a longer gap since then.
    together: Option<Instant>,
    others: BTreeMap<String, BTreeSet<String>>,
}

impl Default for Turns {
    fn default() -> Self {
        Self {
            apart: Some(Instant::now()),
            together: None,
            others: BTreeMap::new(),
        }
    }
}

impl Turns {
    fn met(&mut self, peers: &[Peer], now: Instant) {
        if self
            .apart
            .take()
            .is_some_and(|at| now.duration_since(at) > PATIENCE)
            || self.together.is_none()
        {
            self.together = Some(now);
        }
        self.others.clear();
        for peer in peers {
            for store in &peer.stores {
                let others = self.others.entry(store.clone()).or_default();
                others.insert(peer.card.node_id.clone());
            }
        }
    }

    fn missed(&mut self, now: Instant) {
        self.apart.get_or_insert(now);
    }

    /// How long this PC leaves something that is due to another one; None
    /// while it cannot tell whether it was already done elsewhere.
    fn wait(&self, me: &str, store: &str, now: Instant) -> Option<Duration> {
        if let Some(apart) = self.apart {
            // Perhaps one of the others is doing it right now.
            return (now.duration_since(apart) > PATIENCE).then_some(Duration::ZERO);
        }
        let first = self
            .others
            .get(store)
            .and_then(|others| others.first())
            .is_none_or(|other| me < other.as_str());
        if first {
            return Some(Duration::ZERO);
        }
        self.together
            .is_some_and(|since| now.duration_since(since) > PATIENCE)
            .then_some(PATIENCE)
    }
}

/// When each other PC last held all of a store that this one does, by store
/// and node, and what of it was last written down for the person to see.
#[derive(Default)]
struct Copies {
    held: BTreeMap<String, BTreeMap<String, u64>>,
    written: Option<CopiesOf>,
}

/// The nodes that hold everything of a module, and when that was last sure.
pub type CopiesOf = BTreeMap<String, BTreeMap<String, u64>>;

const COPIES_FILE: &str = "memory-copies.json";
/// A newer time alone is written down this often.
const COPIES_EVERY_MS: u64 = 3_600_000;

/// What was last known, also while eefn does not run.
pub fn copies(config: &Path) -> CopiesOf {
    std::fs::read(config.with_file_name(COPIES_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Names of stores that got something from another PC.
struct News(tokio::sync::broadcast::Sender<String>);

impl Default for News {
    fn default() -> Self {
        Self(tokio::sync::broadcast::channel(64).0)
    }
}

#[derive(Default)]
pub struct Stores {
    open: Mutex<BTreeMap<String, Shared>>,
    /// New for each run of eefn and only in memory: nothing sealed is kept, so
    /// nobody needs an old key.
    ring: Mutex<Option<Keyring>>,
    changed: AtomicBool,
    wake: tokio::sync::Notify,
    turns: Mutex<Turns>,
    news: News,
    wants: Mutex<VecDeque<Want>>,
    wanted: tokio::sync::Notify,
    copies: Mutex<Copies>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// What a sealed text belongs to, so it cannot be used anywhere else.
fn place(what: &str, from: &str, to: &str, store: &str, id: &str) -> Value {
    json!([what, from, to, store, id])
}

/// Whether a card is another PC's, for this network, and signed.
fn known(card: &Card, me: &str, network: &str) -> bool {
    card.node_id != me && card.network == network && card.validate().is_ok()
}

/// The enabled modules here that have a line to eefn, and so a store.
fn linked(config: &Path) -> BTreeSet<String> {
    crate::module_services::wanted(config)
        .into_iter()
        .filter(|(_, wanted)| wanted.service.link)
        .map(|(id, _)| id)
        .collect()
}

impl Stores {
    /// The one open store of that name; everything on this PC shares it.
    pub fn open(&self, config: &Path, node: &str, name: &str) -> Result<Shared> {
        ensure!(valid_store(name), "not a shared store");
        let (module, person) = parts(name);
        if let Some(person) = person {
            let main = self.open(config, node, module)?;
            ensure!(lock(&main).person(person)?, "no such person");
        }
        let mut open = lock(&self.open);
        if let Some(store) = open.get(name) {
            return Ok(store.clone());
        }
        let mut storage = ModuleStorage::open(config, module, STORE_BYTES)?;
        if let Some(person) = person {
            storage = storage.part(&format!("people/{person}"), PERSON_BYTES)?;
        }
        let store = Arc::new(Mutex::new(SharedStore::open(storage, node)?));
        open.insert(name.to_owned(), store.clone());
        Ok(store)
    }

    /// Open the stores of these modules and of the people they know, close
    /// all others, and delete those of removed people. Returns their names.
    fn arrange(&self, config: &Path, node: &str, modules: BTreeSet<String>) -> BTreeSet<String> {
        let mut kept = BTreeSet::new();
        let mut removed = vec![];
        for module in modules {
            let people = self.open(config, node, &module).and_then(|store| {
                let store = lock(&store);
                Ok((store.people(false)?, store.people(true)?))
            });
            match people {
                Ok((people, gone)) => {
                    kept.extend(people.iter().map(|id| format!("{module}/{id}")));
                    removed.extend(gone.into_iter().map(|id| (module.clone(), id)));
                    kept.insert(module);
                }
                Err(error) => {
                    tracing::warn!(%module, %error, "a shared store cannot be used");
                }
            }
        }
        while kept.len() > MAX_STORES {
            kept.pop_last();
        }
        // A module that is off must not keep its files in use.
        lock(&self.open).retain(|name, _| kept.contains(name));
        for name in &kept {
            // Open even while its program is not running, to answer others.
            if let Err(error) = self.open(config, node, name) {
                tracing::warn!(store = %name, %error, "a shared store cannot be used");
            }
        }
        for (module, person) in removed {
            // Refused while it is still in use here; then tried again.
            let folder = crate::module_services::data_dir(config, &module)
                .join("people")
                .join(person);
            if folder.exists()
                && let Err(error) = std::fs::remove_dir_all(&folder)
            {
                tracing::debug!(%module, %error, "a removed person's store is still in use");
            }
        }
        kept
    }

    /// A module here wrote something the others do not have yet.
    pub fn changed(&self) {
        self.changed.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    /// As if compared with the others, of whom there are none.
    #[cfg(test)]
    pub(crate) fn test_alone(&self) {
        lock(&self.turns).met(&[], Instant::now());
    }

    pub fn news(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.news.0.subscribe()
    }

    /// How long this PC leaves something due in `store` to another one that
    /// keeps it; None while it cannot tell.
    pub fn wait(&self, me: &str, store: &str) -> Option<Duration> {
        lock(&self.turns).wait(me, store, Instant::now())
    }

    /// Something may have changed on another PC.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Another PC asks for what it lacks. Whoever gets no answer asks again.
    pub fn want(&self, want: Want) {
        let mut wants = lock(&self.wants);
        if wants.len() < MAX_WANTS {
            wants.push_back(want);
            self.wanted.notify_one();
        }
    }

    fn card(&self, node: &str, network: &str) -> Result<Card> {
        let mut slot = lock(&self.ring);
        if slot.is_none() {
            *slot = Some(Keyring::generate(now_ms())?);
        }
        let ring = slot.as_mut().context("no keys for the shared stores")?;
        ring.rotate(now_ms());
        ring.card(node, network)
    }

    fn seal(&self, place: &Value, content: &impl Serialize, to: &Card) -> Result<Sealed> {
        let ring = lock(&self.ring);
        let ring = ring.as_ref().context("no keys for the shared stores")?;
        seal_for(ring, place, &serde_json::to_vec(content)?, to)
    }

    fn unseal<T: serde::de::DeserializeOwned>(
        &self,
        place: &Value,
        sealed: &Sealed,
        from: &Card,
    ) -> Result<T> {
        let ring = lock(&self.ring);
        let ring = ring.as_ref().context("no keys for the shared stores")?;
        let plain = open_from(ring, place, sealed, from)?;
        // The reason could quote the content.
        serde_json::from_slice(&plain)
            .map_err(|_| anyhow::anyhow!("a shared store message has an unknown form"))
    }

    /// Ask `peer` what this PC lacks of `store`.
    fn question(&self, me: &str, peer: &Peer, store: &str, held: &Shared) -> Result<Passed> {
        let id = uuid::Uuid::new_v4().to_string();
        let have = lock(held).have()?;
        let to = &peer.card.node_id;
        Ok(Passed {
            node: to.clone(),
            sealed: self.seal(
                &place("question", me, to, store, &id),
                &Question { have },
                &peer.card,
            )?,
            store: store.into(),
            id,
        })
    }

    /// `node` holds all that this PC has of `store`. A module counts as
    /// copied there once that is so for its own store and everyone's.
    fn copied(&self, config: &Path, node: &str, store: &str, at_ms: u64) -> Result<()> {
        let module = parts(store).0;
        let all = lock(&self.open)
            .keys()
            .filter(|name| parts(name).0 == module)
            .cloned()
            .collect::<Vec<_>>();
        let mut copies = lock(&self.copies);
        let held = copies.held.entry(store.to_owned()).or_default();
        held.insert(node.to_owned(), at_ms);
        let since = all
            .iter()
            .map(|name| copies.held.get(name)?.get(node).copied())
            .min()
            .flatten();
        let Some(since) = since else { return Ok(()) };
        let mut written = match copies.written.take() {
            Some(written) => written,
            None => self::copies(config),
        };
        let known = written.entry(module.to_owned()).or_default();
        let old = known.get(node).copied().unwrap_or_default();
        let done = if since >= old.saturating_add(COPIES_EVERY_MS) || old > at_ms {
            known.insert(node.to_owned(), since);
            crate::memory_backup::put(
                &config.with_file_name(COPIES_FILE),
                &serde_json::to_vec(&written)?,
            )
        } else {
            Ok(())
        };
        copies.written = done.is_ok().then_some(written);
        done
    }

    /// Answer a question. The coordinator passes on only those of the owner's
    /// own PCs that keep the same store.
    fn answer(&self, config: &Path, me: &str, network: &str, want: &Want) -> Result<Passed> {
        let Want {
            card,
            question: want,
        } = want;
        want.validate()?;
        ensure!(
            card.node_id == want.node && known(card, me, network),
            "a shared store question has a wrong card"
        );
        let held = lock(&self.open)
            .get(&want.store)
            .cloned()
            .context("this PC does not keep that shared store")?;
        let asked = place("question", &want.node, me, &want.store, &want.id);
        let question: Question = self.unseal(&asked, &want.sealed, card)?;
        let answer = {
            let held = lock(&held);
            Answer {
                have: held.have()?,
                records: held.missing(&question.have, ANSWER_BYTES)?,
            }
        };
        if answer.records.is_empty()
            && let Err(error) = self.copied(config, &want.node, &want.store, now_ms())
        {
            tracing::debug!(%error, "it was not noted where a shared store has copies");
        }
        let answered = place("answer", me, &want.node, &want.store, &want.id);
        Ok(Passed {
            node: want.node.clone(),
            store: want.store.clone(),
            id: want.id.clone(),
            sealed: self.seal(&answered, &answer, card)?,
        })
    }

    /// Take the answer to `asked`. Returns how many records were new.
    fn take(
        &self,
        me: &str,
        peer: &Peer,
        asked: &Passed,
        sealed: &Sealed,
        held: &Shared,
    ) -> Result<usize> {
        let answered = place("answer", &peer.card.node_id, me, &asked.store, &asked.id);
        let answer: Answer = self.unseal(&answered, sealed, &peer.card)?;
        let held = lock(held);
        held.compare(&answer.have)?;
        held.receive(&answer.records)
    }

    /// Runs as long as the eef node does.
    pub async fn run(&self, service: &NodeService) {
        tokio::join!(self.follow(service), self.reply(service));
    }

    async fn follow(&self, service: &NodeService) {
        // What was tried last, and whether the coordinator may know of any.
        let mut tried = BTreeSet::new();
        let mut known = false;
        let mut next = tokio::time::Instant::now();
        loop {
            tokio::select! {
                _ = self.wake.notified() => {
                    tokio::time::sleep(GATHER).await;
                    next = tokio::time::Instant::now();
                }
                _ = tokio::time::sleep(CHECK) => {}
            }
            let config = &service.config_path;
            let kept = self.arrange(config, &service.node_id, linked(config));
            if (kept.is_empty() && !known) || (kept == tried && tokio::time::Instant::now() < next)
            {
                continue;
            }
            let mut wait = EVERY;
            match self.exchange(service, &kept).await {
                Ok(()) => known = !kept.is_empty(),
                Err(error) => {
                    known |= !kept.is_empty();
                    // Not connected costs nothing to try again.
                    if matches!(error.downcast_ref(), Some(SubmissionFailure::NotSent(_))) {
                        wait = CHECK;
                    }
                    tracing::debug!(%error, "the shared stores were not compared");
                }
            }
            tried = kept;
            next = tokio::time::Instant::now() + wait;
        }
    }

    /// Say what this PC keeps and fetch what it lacks from each other one.
    async fn exchange(&self, service: &NodeService, kept: &BTreeSet<String>) -> Result<()> {
        let Some(network) = network(service) else {
            lock(&self.turns).missed(Instant::now());
            bail!("this eef node has no credential of its own")
        };
        let me = &service.node_id;
        // Read before asking: a change made meanwhile is announced again.
        let changed = self.changed.swap(false, Ordering::SeqCst);
        let request = SyncRequest {
            card: (!kept.is_empty())
                .then(|| self.card(me, &network))
                .transpose()?,
            stores: kept.clone(),
            changed,
        };
        let reply = match submit(service, SYNC, json!(request)).await {
            Ok(reply) => reply,
            Err(error) => {
                self.changed.fetch_or(changed, Ordering::SeqCst);
                lock(&self.turns).missed(Instant::now());
                return Err(error);
            }
        };
        let reply: SyncReply = serde_json::from_value(reply)
            .map_err(|_| anyhow::anyhow!("the coordinator's answer is malformed"))?;
        let mut peers = reply.peers;
        peers.retain(|peer| known(&peer.card, me, &network));
        for peer in &peers {
            for store in peer.stores.intersection(kept) {
                // One PC that does not answer must not hold up the others.
                if let Err(error) = self.pull(service, peer, store).await {
                    tracing::debug!(%error, module = %store, "a shared store was not compared");
                }
            }
        }
        // Only now: what they had already done is known here.
        lock(&self.turns).met(&peers, Instant::now());
        Ok(())
    }

    async fn pull(&self, service: &NodeService, peer: &Peer, store: &str) -> Result<()> {
        let me = &service.node_id;
        let held = self.open(&service.config_path, me, store)?;
        let mut news = false;
        let result = self.fetch(service, peer, store, &held, &mut news).await;
        if news {
            let _ = self.news.0.send(store.to_owned());
        }
        result
    }

    async fn fetch(
        &self,
        service: &NodeService,
        peer: &Peer,
        store: &str,
        held: &Shared,
        news: &mut bool,
    ) -> Result<()> {
        let me = &service.node_id;
        loop {
            let asked = self.question(me, peer, store, held)?;
            let reply = submit(service, ASK, json!(asked)).await?;
            let sealed: Option<Sealed> = serde_json::from_value(reply)
                .map_err(|_| anyhow::anyhow!("the coordinator's answer is malformed"))?;
            let sealed = sealed.context("the other PC did not answer")?;
            if self.take(me, peer, &asked, &sealed, held)? == 0 {
                return Ok(());
            }
            *news = true;
        }
    }

    async fn reply(&self, service: &NodeService) {
        loop {
            self.wanted.notified().await;
            loop {
                let want = lock(&self.wants).pop_front();
                let Some(want) = want else { break };
                let answer = network(service)
                    .context("this eef node has no credential of its own")
                    .and_then(|network| {
                        self.answer(&service.config_path, &service.node_id, &network, &want)
                    });
                let answer = match answer {
                    Ok(answer) => answer,
                    Err(error) => {
                        tracing::debug!(%error, "a shared store question was not answered");
                        continue;
                    }
                };
                if let Err(error) = submit(service, GIVE, json!(answer)).await {
                    tracing::debug!(%error, "a shared store answer was not sent");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const STORE: &str = "someone.memory";
    const NETWORK: &str = "network";

    struct Pc {
        folder: tempfile::TempDir,
        node: String,
        stores: Stores,
        held: Shared,
    }

    fn pc(node: &str) -> Pc {
        let folder = tempfile::tempdir().unwrap();
        let stores = Stores::default();
        let config = folder.path().join("config.json");
        let held = stores.open(&config, node, STORE).unwrap();
        Pc {
            folder,
            node: node.into(),
            stores,
            held,
        }
    }

    impl Pc {
        fn peer(&self) -> Peer {
            Peer {
                card: self.stores.card(&self.node, NETWORK).unwrap(),
                stores: [STORE.to_owned()].into(),
            }
        }
        fn config(&self) -> PathBuf {
            self.folder.path().join("config.json")
        }
        fn answers(&self, want: &Want) -> Result<Passed> {
            let config = self.config();
            self.stores.answer(&config, &self.node, NETWORK, want)
        }
        /// The PCs known to hold everything this one does.
        fn copies(&self) -> Vec<String> {
            let mut all = copies(&self.config());
            all.remove(STORE).unwrap_or_default().into_keys().collect()
        }
        fn add(&self, text: &str) {
            lock(&self.held).add("said", json!(text), 1).unwrap();
        }
        fn texts(&self) -> Vec<Value> {
            let notes = lock(&self.held).notes(1000).unwrap();
            notes
                .into_iter()
                .map(|record| json!(record.change)["data"].clone())
                .collect()
        }
        /// As the coordinator passes it on: `node` is now the sender.
        fn ask(&self, other: &Pc) -> (Passed, Want) {
            let card = self.peer().card;
            let asked = self
                .stores
                .question(&self.node, &other.peer(), STORE, &self.held)
                .unwrap();
            assert_eq!(asked.node, other.node);
            let mut question = asked.clone();
            question.node = self.node.clone();
            (asked, Want { card, question })
        }
        fn pull(&self, other: &Pc) -> usize {
            let mut rounds = 0;
            loop {
                let (asked, passed) = self.ask(other);
                let answer = other.answers(&passed).unwrap();
                assert_eq!(answer.node, self.node);
                let size = serde_json::to_vec(&answer).unwrap().len();
                assert!(size < 256 * 1024, "{size}");
                let new = self
                    .stores
                    .take(
                        &self.node,
                        &other.peer(),
                        &asked,
                        &answer.sealed,
                        &self.held,
                    )
                    .unwrap();
                rounds += 1;
                if new == 0 {
                    return rounds;
                }
            }
        }
    }

    #[test]
    fn two_pcs_catch_up_with_each_other() {
        let (a, b) = (pc("a"), pc("b"));
        a.add("one");
        b.add("two");
        a.pull(&b);
        b.pull(&a);
        assert_eq!(a.texts().len(), 2);
        assert_eq!(a.texts(), b.texts());
        assert_eq!(a.pull(&b), 1, "nothing more to fetch");
    }

    #[test]
    fn a_large_store_comes_in_parts() {
        let (a, b) = (pc("a"), pc("b"));
        for n in 0..8 {
            a.add(&format!("{n}{}", "\"x".repeat(15_000)));
        }
        assert!(b.pull(&a) > 3);
        assert_eq!(a.texts(), b.texts());
    }

    #[test]
    fn questions_and_answers_fit_only_each_other() {
        let (a, b, stranger) = (pc("a"), pc("b"), pc("c"));
        a.add("private");
        let answer = |want: &Want| a.answers(want);
        let (asked, passed) = b.ask(&a);
        let mut other = passed.clone();
        other.question.store = "someone.else".into();
        assert!(answer(&other).is_err(), "another store");
        // One PC's question under another's card, or under its name.
        let (_, foreign) = stranger.ask(&a);
        let mut lying = foreign.clone();
        lying.card = b.peer().card;
        assert!(answer(&lying).is_err());
        lying.question.node = "b".into();
        assert!(answer(&lying).is_err());
        let mut elsewhere = passed.clone();
        elsewhere.card = b.stores.card("b", "another network").unwrap();
        assert!(answer(&elsewhere).is_err());
        let sealed = answer(&passed).unwrap().sealed;
        // An answer fits only its own question.
        let (newer, _) = b.ask(&a);
        let take = |asked: &Passed| b.stores.take("b", &a.peer(), asked, &sealed, &b.held);
        assert!(take(&newer).is_err());
        assert_eq!(take(&asked).unwrap(), 1);
        assert_eq!(b.texts(), a.texts());
    }

    #[test]
    fn one_pc_takes_the_turn() {
        let b = pc("b");
        let peers = [b.peer()];
        let start = Instant::now();
        let later = |seconds| start + Duration::from_secs(seconds);
        let now = Some(Duration::ZERO);
        let mut turns = Turns {
            apart: Some(start),
            ..Default::default()
        };
        // Just started: another one may have done it already.
        assert_eq!(turns.wait("a", STORE, later(5)), None);
        assert_eq!(turns.wait("a", STORE, later(130)), now, "alone");
        turns.met(&peers, later(130));
        assert_eq!(turns.wait("a", STORE, later(131)), now, "first by id");
        assert_eq!(turns.wait("c", STORE, later(131)), None);
        assert_eq!(turns.wait("c", STORE, later(300)), Some(PATIENCE));
        assert_eq!(turns.wait("c", "someone.else", later(131)), now);
        // A short gap changes nothing for long.
        turns.missed(later(301));
        assert_eq!(turns.wait("a", STORE, later(310)), None);
        turns.met(&peers, later(311));
        assert_eq!(turns.wait("c", STORE, later(312)), Some(PATIENCE));
        turns.missed(later(320));
        turns.missed(later(400));
        assert_eq!(turns.wait("c", STORE, later(450)), now);
        turns.met(&peers, later(451));
        assert_eq!(turns.wait("c", STORE, later(452)), None);
    }

    #[test]
    fn everything_here_shares_one_open_store() {
        let a = pc("a");
        let config = a.folder.path().join("config.json");
        let again = a.stores.open(&config, "a", STORE).unwrap();
        assert!(Arc::ptr_eq(&again, &a.held));
        assert!(linked(&config).is_empty(), "no module here has a line");
    }

    #[test]
    fn each_person_has_a_store_that_goes_as_a_whole() {
        let a = pc("a");
        let config = a.folder.path().join("config.json");
        let module = || BTreeSet::from([STORE.to_owned()]);
        let [one, two] = [(); 2].map(|()| lock(&a.held).person_add(1).unwrap());
        let name = |id: &str| format!("{STORE}/{id}");
        let kept = a.stores.arrange(&config, "a", module());
        assert_eq!(
            kept,
            [STORE.to_owned(), name(&one), name(&two)].into(),
            "opened without anyone asking"
        );
        let of = |id: &str| a.stores.open(&config, "a", &name(id));
        lock(&of(&one).unwrap())
            .add("said", json!("of one"), 1)
            .unwrap();
        assert!(lock(&of(&two).unwrap()).notes(10).unwrap().is_empty());
        assert!(a.texts().is_empty(), "nor in the module's own");
        assert!(of(&uuid::Uuid::new_v4().to_string()).is_err());
        assert!(a.stores.open(&config, "a", "someone.memory/../x").is_err());

        let folder = a
            .folder
            .path()
            .join("module-data")
            .join(STORE)
            .join("people");
        assert!(folder.join(&one).exists());
        lock(&a.held).person_remove(&one, 2).unwrap();
        assert!(of(&one).is_err());
        let kept = a.stores.arrange(&config, "a", module());
        assert_eq!(kept, [STORE.to_owned(), name(&two)].into());
        assert!(!folder.join(&one).exists());
        assert!(folder.join(&two).exists());
        // A module that is off closes its stores and loses nothing.
        assert!(a.stores.arrange(&config, "a", BTreeSet::new()).is_empty());
        assert!(lock(&a.stores.open).is_empty());
        assert!(folder.join(&two).exists());
    }

    #[test]
    fn it_is_known_which_pcs_hold_everything() {
        let (a, b) = (pc("a"), pc("b"));
        a.add("one");
        assert!(a.copies().is_empty());
        b.pull(&a);
        assert_eq!(a.copies(), ["b"]);
        assert!(b.copies().is_empty(), "a has not asked b yet");
        a.pull(&b);
        assert_eq!(b.copies(), ["a"]);

        // With a person in it, only once theirs is there too.
        let c = pc("c");
        let mika = lock(&c.held).person_add(1).unwrap();
        let name = format!("{STORE}/{mika}");
        let theirs = c.stores.open(&c.config(), "c", &name).unwrap();
        lock(&theirs).add("said", json!("hi"), 1).unwrap();
        a.pull(&c);
        assert!(c.copies().is_empty());
        c.stores.copied(&c.config(), "a", &name, now_ms()).unwrap();
        assert_eq!(c.copies(), ["a"]);
    }
}
