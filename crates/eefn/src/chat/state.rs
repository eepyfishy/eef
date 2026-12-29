//! This PC's side of node chat: conversations, rooms, remembered keys, and
//! what is waiting to be sent. Nothing here talks to the network; the driver
//! carries sealed messages to and from the coordinator.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::files::{FileInfo, Kept};
use super::keys::{self, Card, Delivery, Envelope, Keyring};
use super::store::{Row, Store};
use super::{Action, MAX_WAIT_MS, Payload, Person, Received, SendReply, SyncReply, Where};

const EVERYONE: &str = "everyone";
/// Messages kept of each conversation.
const KEEP: usize = 5000;
/// A message is accepted at most this long after it was written.
const ACCEPT_MS: u64 = 8 * 24 * 3600 * 1000;
const CLOCK_AHEAD_MS: u64 = 10 * 60 * 1000;
const MAX_HELD: usize = 200;
const MAX_HELD_PER_SENDER: usize = 50;
const MAX_WAITING: usize = 500;
/// Own rooms, and rooms of others.
const MAX_ROOMS: usize = 200;
const MAX_ROOMS_PER_OWNER: usize = 40;
/// How long a question to a room's owner stands before it is asked again.
const ASK_MS: u64 = 24 * 3600 * 1000;
const MAX_ASKED: usize = 50;
const MAX_ASKED_PER_SENDER: usize = 5;
/// Replaced identity keys remembered for each PC.
const MAX_REPLACED: usize = 32;
/// Files downloaded at once.
const MAX_SAVING: usize = 3;
/// Files taken in and not yet sent, and how long they are kept.
const MAX_UPLOADS: usize = 8;
const UPLOAD_MS: u64 = 3600 * 1000;

/// `eefn chat ...` and `POST /api/commands/chat` on this PC.
#[derive(Clone, Debug, PartialEq, Eq, clap::Subcommand, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Show the people, conversations with unread counts, and settings.
    State {},
    /// Show one conversation: `everyone`, `pc:<node id>` or `room:<id>`.
    Messages {
        conversation: String,
        /// Only messages before this one.
        #[arg(long)]
        #[serde(default)]
        before: Option<String>,
        #[arg(long)]
        #[serde(default)]
        limit: Option<usize>,
    },
    /// Send a message.
    Send {
        conversation: String,
        /// May be empty when a file is sent.
        #[arg(default_value = "")]
        #[serde(default)]
        text: String,
        /// The message this answers.
        #[arg(long)]
        #[serde(default)]
        reply_to: Option<String>,
        /// Ask for it to be shown on their screen.
        #[arg(long)]
        #[serde(default)]
        show: bool,
        /// A UUID of the caller's choice: sending again with the same one
        /// returns the first message instead of posting twice.
        #[arg(long)]
        #[serde(default)]
        client_id: Option<String>,
        /// A file to send with it. In the API, the id an upload returned.
        #[arg(long, value_name = "PATH")]
        #[serde(default)]
        file: Option<String>,
        /// Another name for the file.
        #[arg(long)]
        #[serde(default)]
        file_name: Option<String>,
    },
    /// Download the file sent with a message to this PC.
    FileSave { message: String },
    /// Stop downloading a file.
    FileCancel { message: String },
    /// Like a message, or take the like back.
    Like {
        message: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        on: bool,
    },
    /// Delete your own message here and ask the other PCs to delete it.
    Delete { message: String },
    /// Mark a conversation read up to a message.
    Read {
        conversation: String,
        message: String,
    },
    /// Start a room with these PCs.
    RoomCreate {
        name: String,
        #[arg(long = "member", required = true)]
        members: Vec<String>,
    },
    /// Rename your room or replace its members.
    RoomSet {
        conversation: String,
        #[arg(long)]
        #[serde(default)]
        name: Option<String>,
        #[arg(long = "member")]
        #[serde(default)]
        members: Option<Vec<String>>,
    },
    /// Leave a room. When its owner leaves, the room ends for everyone.
    RoomLeave { conversation: String },
    /// Accept a PC's new key. Give the exact safety code shown for it.
    AcceptKey { node: String, safety_code: String },
    /// Mark a PC as verified after comparing the safety code with its person.
    Verify {
        node: String,
        safety_code: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        #[serde(default = "yes")]
        verified: bool,
    },
    /// Change what chat shows and keeps on this PC.
    Settings {
        #[command(flatten)]
        changes: SettingsChange,
    },
    /// Remove a conversation's messages from this PC only.
    Clear { conversation: String },
    /// Replace this PC's identity key, after it may have been stolen. The
    /// other PCs must accept the new one.
    ResetIdentity {},
    /// Move all of this PC's chat data aside and start over.
    Reset {},
}

fn yes() -> bool {
    true
}

/// What a module may do with its own groups (docs/MODULE-LINK.md). It reaches
/// no conversation of node chat, and no other module's groups.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "call", content = "params", deny_unknown_fields)]
pub enum Group {
    /// Its groups, and the nodes that can be added to one.
    #[serde(rename = "group.list")]
    List {},
    #[serde(rename = "group.make")]
    Make { name: String, members: Vec<String> },
    /// Rename it, or add and remove nodes. Only where it was made.
    #[serde(rename = "group.set")]
    Set {
        group: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        members: Option<Vec<String>>,
    },
    #[serde(rename = "group.leave")]
    Leave { group: String },
    /// The newest messages, oldest first.
    #[serde(rename = "group.read")]
    Read { group: String, limit: usize },
    #[serde(rename = "group.say")]
    Say {
        group: String,
        text: String,
        #[serde(default)]
        reply_to: Option<String>,
        /// The person at this node wrote it, on the module's page. Otherwise
        /// it is the module's own, which only the node that made the group
        /// can send.
        #[serde(default)]
        by_person: bool,
    },
}
/// The most messages a module reads at once.
const MAX_GROUP_READ: usize = 50;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Notices {
    /// Every message.
    #[default]
    All,
    /// Direct messages and rooms.
    Direct,
    /// Only messages sent with "also show on their screen".
    Asked,
    None,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, clap::Args, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsChange {
    /// Which messages appear on this PC's screen.
    #[arg(long, value_enum)]
    #[serde(default)]
    pub notices: Option<Notices>,
    /// Show the text on screen, or only who wrote.
    #[arg(long)]
    #[serde(default)]
    pub show_text: Option<bool>,
    /// Tell others what you have read, and see what they have.
    #[arg(long)]
    #[serde(default)]
    pub seen: Option<bool>,
    /// Keep messages this many days; 0 sets no limit in days.
    #[arg(long)]
    #[serde(default, deserialize_with = "days")]
    pub keep_days: Option<u32>,
    /// The folder for received files; empty means the Downloads folder.
    #[arg(long, value_name = "FOLDER")]
    #[serde(default, deserialize_with = "folder")]
    pub files_to: Option<String>,
}

/// In a change, `null` means the Downloads folder, like an empty text.
fn folder<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(value).map(|folder| Some(folder.unwrap_or_default()))
}

/// In a change, `null` means no limit in days, like 0. A missing field means
/// no change.
fn days<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<u32>, D::Error> {
    Option::<u32>::deserialize(value).map(|days| Some(days.unwrap_or(0)))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    notices: Notices,
    show_text: bool,
    seen: bool,
    keep_days: u32,
    files_to: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            notices: Notices::All,
            show_text: true,
            seen: true,
            keep_days: 0,
            files_to: String::new(),
        }
    }
}

/// What this PC remembers about another one.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Contact {
    name: String,
    online: bool,
    borrowed: bool,
    /// The identity key first seen, or accepted since.
    sign_key: String,
    generation: u64,
    verified: bool,
    /// Keys replaced by accepting another. They are never offered again.
    #[serde(default)]
    replaced: Vec<String>,
    /// A different identity key, not accepted.
    pending: Option<String>,
    card: Option<Card>,
}

impl Contact {
    /// Its card, when messages may be sealed to it now.
    fn usable(&self) -> Option<&Card> {
        self.card.as_ref().filter(|_| self.pending.is_none())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Room {
    nonce: String,
    name: String,
    owner: String,
    members: Vec<String>,
    /// The module whose group it is; none in node chat.
    #[serde(default)]
    module: Option<String>,
    revision: u64,
    /// This PC left it, was removed, or it ended.
    left: bool,
    /// A member knows a newer revision; nothing is sent until it is here or
    /// the owner says otherwise.
    behind: u64,
}

impl Room {
    fn place(&self) -> Where {
        Where::Room {
            nonce: self.nonce.clone(),
            owner: self.owner.clone(),
            revision: self.revision,
        }
    }
}

/// A question to a room's owner: what is the room now? By room id.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Asked {
    /// The question's message id, which the answer names.
    question: String,
    /// Whose message raised it.
    by: String,
    at_ms: u64,
    /// The revision the owner answered with.
    answer: Option<u64>,
    /// Their claim of a newer revision was false. Ignored for a while.
    wrong: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    #[default]
    Text,
    /// A line about the room itself.
    Room,
}

/// A message as kept on this PC.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Msg {
    id: String,
    at_ms: u64,
    from_node: String,
    conversation: String,
    kind: Kind,
    text: String,
    reply_to: Option<String>,
    likes: BTreeSet<String>,
    deleted: bool,
    /// Own messages: who has not confirmed it yet.
    waiting_for: BTreeSet<String>,
    skipped: BTreeSet<String>,
    /// Every PC it was ever sealed to, so a later delete reaches the same.
    sent_to: BTreeSet<String>,
    failed: bool,
    #[serde(default)]
    file: Option<FileInfo>,
    /// Where this PC saved the file.
    #[serde(default)]
    saved: Option<String>,
    /// The module of that PC said it, not its person.
    #[serde(default)]
    by_module: bool,
}

impl Msg {
    /// The time in which its file can be had is over.
    fn file_expired(&self, now_ms: u64) -> bool {
        self.at_ms.saturating_add(MAX_WAIT_MS) < now_ms
    }
}

/// A file being downloaded, or why it was not. Not kept over a restart.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Progress {
    pub state: &'static str,
    pub received: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Which download this is: a cancelled one must not go on as the next.
    #[serde(skip)]
    pub download: u64,
}

impl Progress {
    fn active(&self) -> bool {
        self.state != "failed"
    }
}

/// What a download needs.
pub struct Download {
    pub from: String,
    pub info: FileInfo,
    pub folder: std::path::PathBuf,
}

/// An own action not yet handed to the coordinator.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Waiting {
    id: String,
    nonce: String,
    conversation: String,
    action: Action,
    /// Who could read it when it was written. Never grows.
    audience: BTreeSet<String>,
    /// For a question about a room this PC may not know.
    place: Option<Where>,
    at_ms: u64,
}

/// A received message that cannot be judged yet: its sender's key changed,
/// or the room change it belongs to is not here.
#[derive(Clone, Serialize, Deserialize)]
struct Held {
    delivery: Delivery,
    at_ms: u64,
    /// The room and revision it needs.
    room: Option<(String, u64)>,
}

/// What to show on this PC's screen for a received message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub message: String,
    pub title: String,
    /// False when the owner chose to see only who wrote.
    pub with_text: bool,
}

enum Verdict {
    Done(Option<Shown>),
    Hold(Option<(String, u64)>),
}

pub struct Chat {
    store: Store,
    me: String,
    /// The coordinator's certificate fingerprint; none before pairing.
    network: Option<String>,
    kept: Kept,
    /// Taken in and not yet sent, by id.
    uploads: RefCell<BTreeMap<String, (FileInfo, u64)>>,
    /// Downloads, by message.
    progress: RefCell<BTreeMap<String, Progress>>,
    downloads: Cell<u64>,
}

/// A refusal with a fixed code, for a page to act on.
#[derive(Debug, thiserror::Error)]
#[error("{text}")]
pub struct Refused {
    pub code: &'static str,
    pub text: &'static str,
}

fn refuse(code: &'static str, text: &'static str) -> anyhow::Error {
    Refused { code, text }.into()
}

pub(super) fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn room_conversation(id: &str) -> String {
    format!("room:{id}")
}

impl Chat {
    pub fn open(config: &Path, me: &str, network: Option<String>, now_ms: u64) -> Result<Self> {
        let storage = super::storage(config)?;
        let old = super::v1::read(&storage)?;
        let kept = Kept::new(storage.root());
        let chat = Self {
            store: Store::open(storage)?,
            me: me.into(),
            network,
            kept,
            uploads: RefCell::default(),
            progress: RefCell::default(),
            downloads: Cell::default(),
        };
        // Uploads of an earlier run that were never sent.
        let sent = chat.files()?;
        chat.kept.sweep(|id| sent.contains_key(id));
        // Downloads that a crash or a power cut ended.
        for part in chat.load::<Vec<std::path::PathBuf>>("parts")? {
            let _ = std::fs::remove_file(part);
        }
        chat.save("parts", &Vec::<std::path::PathBuf>::new())?;
        if chat.store.fact::<Keyring>("keys")?.is_none() {
            // Chat is on without being asked for, so only what is meant for
            // this PC shows on its screen; the channel for everyone does not.
            if old.is_none() && chat.store.fact::<Settings>("settings")?.is_none() {
                let quiet = Settings {
                    notices: Notices::Direct,
                    ..Settings::default()
                };
                chat.save("settings", &quiet)?;
            }
            chat.store.set_fact("keys", &Keyring::generate(now_ms)?)?;
        }
        if let Some(messages) = old {
            chat.import(messages, now_ms)?;
            // Only after every message is in the encrypted store.
            std::fs::remove_file(super::storage(config)?.root().join(super::v1::HISTORY_FILE))?;
        }
        chat.maintain(now_ms)?;
        Ok(chat)
    }

    fn import(&self, messages: Vec<super::v1::Message>, now_ms: u64) -> Result<()> {
        self.store.together(|| {
            for old in messages {
                let conversation = match &old.to {
                    None => EVERYONE.to_owned(),
                    Some(to) if *to == self.me => format!("pc:{}", old.from_node),
                    Some(to) => format!("pc:{to}"),
                };
                let text = super::clean_text(&old.text);
                if !keys::valid_id(&old.id)
                    || text.is_empty()
                    || !self.store.first_time(&old.from_node, &old.id, now_ms)?
                {
                    continue;
                }
                let mut contacts = self.contacts()?;
                if old.from_node != self.me && !contacts.contains_key(&old.from_node) {
                    contacts.insert(
                        old.from_node.clone(),
                        Contact {
                            name: super::clean_name(&old.from_name)
                                .unwrap_or_else(|_| old.from_node.clone()),
                            ..Contact::default()
                        },
                    );
                    self.save("contacts", &contacts)?;
                }
                self.insert(
                    false,
                    Msg {
                        id: old.id,
                        at_ms: old.at_ms,
                        from_node: old.from_node,
                        conversation,
                        text,
                        ..Msg::default()
                    },
                )?;
            }
            Ok(())
        })
    }

    /// The coordinator changed (paired again, or a takeover): cards are per
    /// coordinator, remembered keys are not.
    pub fn set_network(&mut self, network: Option<String>) -> Result<()> {
        if self.network != network {
            let mut contacts = self.contacts()?;
            for contact in contacts.values_mut() {
                contact.card = None;
                contact.online = false;
            }
            self.save("contacts", &contacts)?;
            self.network = network;
        }
        Ok(())
    }

    // Facts are small and read when needed, so a failed change leaves nothing
    // half-done in memory.
    fn load<T: DeserializeOwned + Default>(&self, name: &str) -> Result<T> {
        Ok(self.store.fact(name)?.unwrap_or_default())
    }
    fn save(&self, name: &str, value: &impl Serialize) -> Result<()> {
        self.store.set_fact(name, value)
    }
    fn contacts(&self) -> Result<BTreeMap<String, Contact>> {
        self.load("contacts")
    }
    fn rooms(&self) -> Result<BTreeMap<String, Room>> {
        self.load("rooms")
    }
    fn settings(&self) -> Result<Settings> {
        self.load("settings")
    }
    fn waiting(&self) -> Result<Vec<Waiting>> {
        self.load("waiting")
    }
    fn ring(&self) -> Result<Keyring> {
        self.store.fact("keys")?.context("this PC has no chat keys")
    }
    fn network(&self) -> Result<&str> {
        self.network
            .as_deref()
            .ok_or_else(|| refuse("pair_again", "pair this PC again to use chat"))
    }

    pub fn card(&self) -> Result<Card> {
        self.ring()?.card(&self.me, self.network()?)
    }

    /// Regular upkeep: new sealing keys, limits, and giving up on what could
    /// not be sent for a week.
    pub fn maintain(&self, now_ms: u64) -> Result<()> {
        let mut ring = self.ring()?;
        if ring.rotate(now_ms) {
            self.save("keys", &ring)?;
        }
        let days = u64::from(self.settings()?.keep_days);
        let oldest = (days > 0).then(|| now_ms.saturating_sub(days * 24 * 3600 * 1000));
        self.store.trim(KEEP, oldest, now_ms)?;
        self.drop_files(now_ms)?;
        let mut waiting = self.waiting()?;
        let before = waiting.len();
        for item in &waiting {
            if item.at_ms.saturating_add(MAX_WAIT_MS) < now_ms {
                self.change(&item.id, |m| m.failed = true)?;
            }
        }
        waiting.retain(|item| item.at_ms.saturating_add(MAX_WAIT_MS) >= now_ms);
        if waiting.len() != before {
            self.save("waiting", &waiting)?;
        }
        let held: Vec<Held> = self.load("held")?;
        let kept: Vec<&Held> = held
            .iter()
            .filter(|h| h.at_ms.saturating_add(ACCEPT_MS) >= now_ms)
            .collect();
        if kept.len() != held.len() {
            self.save("held", &kept)?;
        }
        self.forget_rooms()?;
        // Unanswered for a day, or false claims long enough ignored.
        let mut asked = self.asked()?;
        let old: Vec<(String, Asked)> = asked
            .iter()
            .filter(|(_, a)| a.at_ms.saturating_add(ASK_MS) < now_ms)
            .map(|(id, a)| (id.clone(), a.clone()))
            .collect();
        if old.is_empty() {
            return Ok(());
        }
        asked.retain(|_, a| a.at_ms.saturating_add(ASK_MS) >= now_ms);
        self.save("asked", &asked)?;
        for (id, question) in old {
            if let Some(room) = self.rooms()?.get(&id).filter(|r| r.behind > r.revision) {
                self.ask(&id, room.place(), &question.by, true, now_ms)?;
            }
        }
        Ok(())
    }

    /// Forget rooms this PC is no longer in once their messages are gone too.
    fn forget_rooms(&self) -> Result<()> {
        let mut rooms = self.rooms()?;
        let before = rooms.len();
        let waiting = self.waiting()?;
        for id in rooms.clone().keys() {
            let conversation = room_conversation(id);
            if rooms[id].left
                && !waiting.iter().any(|item| item.conversation == conversation)
                && self.store.page::<Msg>(&conversation, None, 1)?.is_empty()
            {
                rooms.remove(id);
            }
        }
        if rooms.len() != before {
            self.save("rooms", &rooms)?;
        }
        Ok(())
    }

    // ---- Names

    /// The name to show for a PC, with its id when another shows the same.
    fn name(&self, contacts: &BTreeMap<String, Contact>, node: &str) -> String {
        let plain = |id: &str| {
            contacts
                .get(id)
                .map(|c| c.name.as_str())
                .filter(|name| !name.is_empty())
                .unwrap_or(id)
                .to_owned()
        };
        let name = plain(node);
        let shared = contacts
            .keys()
            .any(|other| other != node && plain(other).to_lowercase() == name.to_lowercase());
        if shared && name != node {
            format!("{name} ({node})")
        } else {
            name
        }
    }

    // ---- Messages

    /// Something in this conversation looks different now.
    fn touch(&self, conversation: &str) -> Result<()> {
        let mut changes: BTreeMap<String, u64> = self.load("changes")?;
        *changes.entry(conversation.into()).or_default() += 1;
        self.save("changes", &changes)
    }

    fn put(&self, counts: Option<bool>, msg: &Msg) -> Result<()> {
        self.store.update(&msg.id, counts, msg)?;
        self.touch(&msg.conversation)
    }

    fn insert(&self, counts: bool, msg: Msg) -> Result<()> {
        self.touch(&msg.conversation)?;
        self.store.add(Row {
            id: &msg.id,
            conversation: &msg.conversation,
            counts,
            at_ms: msg.at_ms,
            data: &msg,
        })
    }

    fn change(&self, id: &str, change: impl FnOnce(&mut Msg)) -> Result<()> {
        if let Some((_, mut msg)) = self.store.get::<Msg>(id)? {
            let before = json!(msg);
            change(&mut msg);
            if json!(msg) != before {
                self.put(None, &msg)?;
            }
        }
        Ok(())
    }

    fn erase(&self, mut msg: Msg) -> Result<()> {
        msg.text.clear();
        msg.reply_to = None;
        msg.likes.clear();
        msg.file = None;
        msg.saved = None;
        self.progress.borrow_mut().remove(&msg.id);
        msg.deleted = true;
        self.put(Some(false), &msg)
    }

    fn room_line(&self, id: &str, from: &str, text: String, at_ms: u64) -> Result<()> {
        self.insert(
            false,
            Msg {
                id: new_id(),
                at_ms,
                from_node: from.into(),
                conversation: room_conversation(id),
                kind: Kind::Room,
                text,
                ..Msg::default()
            },
        )
    }

    /// A message in a conversation on this PC, for one that refers to it.
    fn target(&self, id: &str, conversation: &str) -> Result<Option<(i64, Msg)>> {
        Ok(self
            .store
            .get::<Msg>(id)?
            .filter(|(_, m)| m.conversation == conversation && m.kind == Kind::Text))
    }

    // ---- Writing

    fn room(&self, conversation: &str) -> Result<(String, Room)> {
        let id = conversation
            .strip_prefix("room:")
            .context("not a chat room")?;
        let room = self
            .rooms()?
            .remove(id)
            .context("there is no such chat room on this PC")?;
        Ok((id.into(), room))
    }

    /// Who may read something written in this conversation now.
    fn audience(&self, conversation: &str) -> Result<BTreeSet<String>> {
        let others = |nodes: &mut dyn Iterator<Item = String>| -> BTreeSet<String> {
            nodes.filter(|node| *node != self.me).collect()
        };
        if conversation == EVERYONE {
            return Ok(self
                .contacts()?
                .into_iter()
                .filter(|(_, c)| c.card.is_some())
                .map(|(node, _)| node)
                .collect());
        }
        if let Some(node) = conversation.strip_prefix("pc:") {
            crate::network::validate_remote_node_id(node)?;
            ensure!(node != self.me, "that is this PC");
            ensure!(
                self.contacts()?.contains_key(node),
                "that PC is not in this network's chat"
            );
            return Ok(BTreeSet::from([node.to_owned()]));
        }
        let (_, room) = self.room(conversation)?;
        if room.left {
            return Err(refuse("not_member", "this PC is no longer in that room"));
        }
        Ok(others(&mut room.members.into_iter()))
    }

    fn queue(
        &self,
        nonce: String,
        conversation: &str,
        action: Action,
        audience: BTreeSet<String>,
        now_ms: u64,
    ) -> Result<()> {
        let mut waiting = self.waiting()?;
        ensure!(
            waiting.len() < MAX_WAITING,
            "too many chat messages are waiting to be sent"
        );
        waiting.push(Waiting {
            id: keys::message_id(&self.me, &nonce),
            nonce,
            conversation: conversation.into(),
            action,
            audience,
            place: None,
            at_ms: now_ms,
        });
        self.save("waiting", &waiting)
    }

    /// Queue a room's current state for `to`.
    fn announce(
        &self,
        id: &str,
        room: &Room,
        to: BTreeSet<String>,
        answers: Option<String>,
        now_ms: u64,
    ) -> Result<()> {
        // Someone no longer in it learns only that.
        let (members, removed): (BTreeSet<_>, BTreeSet<_>) =
            to.into_iter().partition(|n| room.members.contains(n));
        for (audience, action) in [
            (
                members,
                Action::Room {
                    name: room.name.clone(),
                    members: room.members.clone(),
                    module: room.module.clone(),
                    answers: answers.clone(),
                },
            ),
            (
                removed,
                Action::Room {
                    name: "-".into(),
                    members: vec![],
                    module: room.module.clone(),
                    answers,
                },
            ),
        ] {
            if !audience.is_empty() {
                self.queue(new_id(), &room_conversation(id), action, audience, now_ms)?;
            }
        }
        Ok(())
    }

    fn require_ready(&self, members: &[String]) -> Result<()> {
        let contacts = self.contacts()?;
        for member in members.iter().filter(|m| **m != self.me) {
            ensure!(
                contacts.get(member).is_some_and(|c| c.usable().is_some()),
                "{} cannot be added: chat is off there, or its key changed",
                self.name(&contacts, member)
            );
        }
        Ok(())
    }

    /// Run one owner command. True when something is waiting to be sent.
    pub fn execute(&self, command: &Command, now_ms: u64) -> Result<(Value, bool)> {
        self.store.together(|| self.run(command, now_ms))
    }

    fn run(&self, command: &Command, now_ms: u64) -> Result<(Value, bool)> {
        let done = json!({"schema_version":2,"success":true});
        Ok(match command {
            Command::State {} => (self.state()?, false),
            Command::Messages {
                conversation,
                before,
                limit,
            } => (
                self.messages(conversation, before.as_deref(), limit.unwrap_or(100))?,
                false,
            ),
            Command::Send {
                conversation,
                text,
                reply_to,
                show,
                client_id,
                file,
                file_name,
            } => {
                let nonce = client_id.clone().unwrap_or_else(new_id);
                ensure!(keys::valid_id(&nonce), "client_id is not a UUID");
                let id = keys::message_id(&self.me, &nonce);
                if self.store.get::<Msg>(&id)?.is_some() {
                    let mut value = done;
                    value["message"] = self.shown_message(&id)?;
                    return Ok((value, false));
                }
                let text = super::clean_text(text);
                let file = file
                    .as_ref()
                    .map(|id| self.uploaded_file(id, file_name.as_deref()))
                    .transpose()?;
                if file.is_none() || !text.is_empty() {
                    super::validate_text(&text)?;
                }
                self.network()?;
                if let Some(target) = reply_to {
                    ensure!(
                        self.target(target, conversation)?.is_some(),
                        "the message to answer is not in this conversation"
                    );
                }
                let audience = self.audience(conversation)?;
                if let Some(node) = conversation.strip_prefix("pc:")
                    && self
                        .contacts()?
                        .get(node)
                        .is_some_and(|c| c.pending.is_some())
                {
                    return Err(refuse(
                        "key_changed",
                        "that PC's key changed; compare the safety code and accept it first",
                    ));
                }
                self.insert(
                    false,
                    Msg {
                        id: id.clone(),
                        at_ms: now_ms,
                        from_node: self.me.clone(),
                        conversation: conversation.clone(),
                        text: text.clone(),
                        reply_to: reply_to.clone(),
                        waiting_for: audience.clone(),
                        file: file.clone(),
                        ..Msg::default()
                    },
                )?;
                let action = Action::Text {
                    text,
                    reply_to: reply_to.clone(),
                    show: *show,
                    file: file.clone(),
                    by_module: false,
                };
                if let Some(file) = &file {
                    let mut files = self.files()?;
                    files.insert(file.id.clone(), id.clone());
                    self.save("files", &files)?;
                }
                self.queue(nonce, conversation, action, audience, now_ms)?;
                let mut value = done;
                value["message"] = self.shown_message(&id)?;
                (value, true)
            }
            Command::FileSave { message } => {
                self.start_saving(message, now_ms)?;
                let mut value = done;
                value["message"] = self.shown_message(message)?;
                (value, false)
            }
            Command::FileCancel { message } => {
                self.progress.borrow_mut().remove(message);
                self.touch_message(message)?;
                let mut value = done;
                value["message"] = self.shown_message(message)?;
                (value, false)
            }
            Command::Like { message, on } => {
                let (_, mut msg) = self
                    .store
                    .get::<Msg>(message)?
                    .filter(|(_, m)| m.kind == Kind::Text && !m.deleted)
                    .context("there is no such chat message on this PC")?;
                let changed = if *on {
                    msg.likes.insert(self.me.clone())
                } else {
                    msg.likes.remove(&self.me)
                };
                if changed {
                    self.put(None, &msg)?;
                    let action = Action::Like {
                        message: message.clone(),
                        on: *on,
                    };
                    let audience = self.audience(&msg.conversation)?;
                    self.queue(new_id(), &msg.conversation, action, audience, now_ms)?;
                }
                (done, changed)
            }
            Command::Delete { message } => {
                let (_, msg) = self
                    .store
                    .get::<Msg>(message)?
                    .filter(|(_, m)| m.kind == Kind::Text && m.from_node == self.me)
                    .context("only your own messages can be deleted")?;
                let mut waiting = self.waiting()?;
                let unsent = waiting.len();
                waiting.retain(|item| item.id != *message);
                let unsent = waiting.len() != unsent;
                self.save("waiting", &waiting)?;
                // Everyone who may have it, also those no longer in the room.
                let conversation = msg.conversation.clone();
                let told = !unsent && !msg.deleted;
                if told {
                    let action = Action::Delete {
                        message: message.clone(),
                    };
                    if !msg.sent_to.is_empty() {
                        let audience = msg.sent_to.clone();
                        self.queue(new_id(), &conversation, action, audience, now_ms)?;
                    }
                }
                self.erase(msg)?;
                self.drop_files(now_ms)?;
                (done, told)
            }
            Command::Read {
                conversation,
                message,
            } => {
                let (seq, _) = self
                    .store
                    .get::<Msg>(message)?
                    .filter(|(_, m)| m.conversation == *conversation)
                    .context("that message is not in this conversation")?;
                let mut read: BTreeMap<String, i64> = self.load("read")?;
                let before = read.get(conversation).copied().unwrap_or(0);
                if seq <= before {
                    return Ok((done, false));
                }
                let news = self.store.unread(conversation, before)?
                    > self.store.unread(conversation, seq)?;
                read.insert(conversation.clone(), seq);
                self.save("read", &read)?;
                let tell = news
                    && conversation != EVERYONE
                    && self.settings()?.seen
                    && self.audience(conversation).is_ok();
                if tell {
                    let action = Action::Read {
                        message: message.clone(),
                    };
                    let audience = self.audience(conversation)?;
                    self.queue(new_id(), conversation, action, audience, now_ms)?;
                }
                (done, tell)
            }
            Command::RoomCreate { name, members } => {
                let id = self.make_room(name, members, None, now_ms)?;
                let mut value = done;
                value["conversation"] = json!(room_conversation(&id));
                (value, true)
            }
            Command::RoomSet {
                conversation,
                name,
                members,
            } => {
                let (id, before) = self.room(conversation)?;
                ensure!(
                    before.owner == self.me && !before.left,
                    "only the room's owner can change it"
                );
                let mut after = before.clone();
                if let Some(name) = name {
                    after.name = super::clean_name(name)?;
                }
                if let Some(members) = members {
                    let mut set: BTreeSet<String> = members.iter().cloned().collect();
                    set.insert(self.me.clone());
                    after.members = set.into_iter().collect();
                    super::validate_members(&after.members)?;
                    let new: Vec<String> = after
                        .members
                        .iter()
                        .filter(|m| !before.members.contains(m))
                        .cloned()
                        .collect();
                    self.require_ready(&new)?;
                }
                let changed = after != before;
                if changed {
                    self.replace_room(&id, &before, after, now_ms)?;
                }
                (done, changed)
            }
            Command::RoomLeave { conversation } => {
                let (id, mut room) = self.room(conversation)?;
                if room.left {
                    return Err(refuse("not_member", "this PC is no longer in that room"));
                }
                if room.owner == self.me {
                    let to = self.audience(conversation)?;
                    room.members = vec![];
                    room.revision += 1;
                    self.announce(&id, &room, to, None, now_ms)?;
                } else {
                    let to = BTreeSet::from([room.owner.clone()]);
                    self.queue(new_id(), conversation, Action::Leave {}, to, now_ms)?;
                }
                room.left = true;
                self.set_room(&id, room)?;
                self.room_line(&id, &self.me, "You left the room".into(), now_ms)?;
                (done, true)
            }
            Command::AcceptKey { node, safety_code } => {
                let mut contacts = self.contacts()?;
                let contact = contacts
                    .get_mut(node)
                    .context("that PC is not in this network's chat")?;
                let pending = contact
                    .pending
                    .clone()
                    .context("that PC has no new key to accept")?;
                ensure!(
                    self.code(node, &pending)? == *safety_code,
                    "that is not the safety code of the key now offered; look again"
                );
                let old = std::mem::replace(&mut contact.sign_key, pending);
                contact.replaced.retain(|key| *key != contact.sign_key);
                if !old.is_empty() {
                    contact.replaced.push(old);
                }
                let extra = contact.replaced.len().saturating_sub(MAX_REPLACED);
                contact.replaced.drain(..extra);
                contact.pending = None;
                contact.generation = 0;
                contact.verified = false;
                contact.card = None;
                self.save("contacts", &contacts)?;
                (done, true)
            }
            Command::Verify {
                node,
                safety_code,
                verified,
            } => {
                let mut contacts = self.contacts()?;
                let contact = contacts
                    .get_mut(node)
                    .filter(|c| !c.sign_key.is_empty())
                    .context("that PC has no chat key yet")?;
                ensure!(
                    contact.pending.is_none()
                        && self.code(node, &contact.sign_key)? == *safety_code,
                    "that is not the current safety code; look again"
                );
                contact.verified = *verified;
                self.save("contacts", &contacts)?;
                (done, false)
            }
            Command::Settings { changes } => {
                let mut settings = self.settings()?;
                if let Some(value) = changes.notices {
                    settings.notices = value;
                }
                if let Some(value) = changes.show_text {
                    settings.show_text = value;
                }
                if let Some(value) = changes.seen {
                    settings.seen = value;
                }
                if let Some(value) = changes.keep_days {
                    ensure!(value <= 3650, "keep_days is at most 3650");
                    settings.keep_days = value;
                }
                if let Some(folder) = &changes.files_to {
                    let path = Path::new(folder);
                    ensure!(
                        folder.is_empty() || (path.is_absolute() && path.is_dir()),
                        "files_to is the full path of an existing folder"
                    );
                    settings.files_to = folder.clone();
                }
                self.save("settings", &settings)?;
                let mut value = done;
                value["settings"] = json!(settings);
                (value, false)
            }
            Command::Clear { conversation } => {
                let mut value = done;
                value["removed"] = json!(self.store.clear(conversation)?);
                self.touch(conversation)?;
                self.drop_files(now_ms)?;
                (value, false)
            }
            Command::ResetIdentity {} => {
                self.save("keys", &Keyring::generate(now_ms)?)?;
                let mut contacts = self.contacts()?;
                for contact in contacts.values_mut() {
                    contact.verified = false;
                }
                self.save("contacts", &contacts)?;
                let mut value = done;
                value["note"] = json!(
                    "The other nodes must accept this PC's new key before they can write to it."
                );
                (value, true)
            }
            Command::Reset {} => bail!("reset is not run on an open store"),
        })
    }

    fn code(&self, node: &str, sign_key: &str) -> Result<String> {
        Ok(keys::safety_code(
            (&self.me, &self.ring()?.sign_key()?),
            (node, sign_key),
        ))
    }

    fn set_room(&self, id: &str, room: Room) -> Result<()> {
        let mut rooms = self.rooms()?;
        rooms.insert(id.into(), room);
        self.save("rooms", &rooms)
    }

    /// The owner's change: a new revision, told to everyone it concerns.
    fn replace_room(&self, id: &str, before: &Room, mut after: Room, now_ms: u64) -> Result<()> {
        after.revision = before.revision + 1;
        let to: BTreeSet<String> = before
            .members
            .iter()
            .chain(&after.members)
            .filter(|node| **node != self.me)
            .cloned()
            .collect();
        self.room_lines(id, Some(before), &after, now_ms)?;
        self.set_room(id, after.clone())?;
        self.announce(id, &after, to, None, now_ms)
    }

    // ---- Groups of modules

    /// A room of node chat, or a group of this module.
    fn make_room(
        &self,
        name: &str,
        members: &[String],
        module: Option<&str>,
        now_ms: u64,
    ) -> Result<String> {
        let mut members: BTreeSet<String> = members.iter().cloned().collect();
        members.insert(self.me.clone());
        let members: Vec<String> = members.into_iter().collect();
        super::validate_members(&members)?;
        ensure!(
            members.len() > 1 || module.is_some(),
            "a room needs someone else in it"
        );
        self.require_ready(&members)?;
        let mut rooms = self.rooms()?;
        ensure!(
            rooms.values().filter(|r| r.owner == self.me).count() < MAX_ROOMS,
            "at most {MAX_ROOMS} chat rooms"
        );
        let nonce = new_id();
        let id = keys::room_id(&self.me, &nonce);
        let room = Room {
            nonce,
            name: super::clean_name(name)?,
            owner: self.me.clone(),
            members,
            module: module.map(Into::into),
            revision: 1,
            left: false,
            behind: 0,
        };
        rooms.insert(id.clone(), room.clone());
        self.save("rooms", &rooms)?;
        self.room_line(&id, &self.me, "You started the room".into(), now_ms)?;
        let to = self.audience(&room_conversation(&id))?;
        self.announce(&id, &room, to, None, now_ms)?;
        Ok(id)
    }

    /// One call of a module. True when something is waiting to be sent.
    pub fn group(&self, module: &str, ask: Group, now_ms: u64) -> Result<(Value, bool)> {
        self.store.together(|| self.ask_group(module, ask, now_ms))
    }

    fn ask_group(&self, module: &str, ask: Group, now_ms: u64) -> Result<(Value, bool)> {
        let contacts = self.contacts()?;
        let own = |group: &str| -> Result<Room> {
            let (_, room) = self.room(group)?;
            ensure!(
                room.module.as_deref() == Some(module),
                "this module has no such group"
            );
            Ok(room)
        };
        match ask {
            Group::List {} => {
                let mut groups = vec![];
                for (id, room) in self.rooms()? {
                    if room.module.as_deref() != Some(module) {
                        continue;
                    }
                    let group = room_conversation(&id);
                    let last = self.store.page::<Msg>(&group, None, 1)?.pop();
                    let members = room
                        .members
                        .iter()
                        .filter(|_| !room.left)
                        .map(|node| json!({"node":node,"name":self.name(&contacts, node)}));
                    groups.push(json!({"group":group,"name":room.name,
                        "owner":room.owner,"left":room.left,
                        "last":last.map(|(_, m)| m.id),
                        "members":members.collect::<Vec<_>>()}));
                }
                let people = contacts
                    .iter()
                    .filter(|(node, c)| **node != self.me && c.usable().is_some())
                    .map(|(node, c)| {
                        json!({"node":node,"name":self.name(&contacts, node),"online":c.online})
                    });
                let people = people.collect::<Vec<_>>();
                Ok((json!({"groups":groups,"people":people}), false))
            }
            Group::Make { name, members } => {
                let id = self.make_room(&name, &members, Some(module), now_ms)?;
                Ok((json!({"group":room_conversation(&id)}), true))
            }
            Group::Set {
                group,
                name,
                members,
            } => {
                own(&group)?;
                let command = Command::RoomSet {
                    conversation: group,
                    name,
                    members,
                };
                let (_, changed) = self.run(&command, now_ms)?;
                Ok((json!({}), changed))
            }
            Group::Leave { group } => {
                own(&group)?;
                let command = Command::RoomLeave {
                    conversation: group,
                };
                let (_, changed) = self.run(&command, now_ms)?;
                Ok((json!({}), changed))
            }
            Group::Read { group, limit } => {
                ensure!(
                    (1..=MAX_GROUP_READ).contains(&limit),
                    "read 1 to {MAX_GROUP_READ} messages"
                );
                own(&group)?;
                let page = self.store.page::<Msg>(&group, None, limit)?;
                let messages = page.into_iter().filter(|(_, m)| !m.deleted).map(|(_, m)| {
                    json!({"id":m.id,"at_ms":m.at_ms,"node":m.from_node,"kind":m.kind,
                        "name":self.name(&contacts, &m.from_node),"by_module":m.by_module,
                        "text":m.text,"reply_to":m.reply_to})
                });
                Ok((json!({"messages":messages.collect::<Vec<_>>()}), false))
            }
            Group::Say {
                group,
                text,
                reply_to,
                by_person,
            } => {
                let room = own(&group)?;
                ensure!(
                    by_person || room.owner == self.me,
                    "a module speaks only from the node that made the group"
                );
                let text = super::clean_text(&text);
                super::validate_text(&text)?;
                self.network()?;
                if let Some(target) = &reply_to {
                    ensure!(
                        self.target(target, &group)?.is_some(),
                        "the message to answer is not in this group"
                    );
                }
                let nonce = new_id();
                let message = keys::message_id(&self.me, &nonce);
                let audience = self.audience(&group)?;
                self.insert(
                    false,
                    Msg {
                        id: message.clone(),
                        at_ms: now_ms,
                        from_node: self.me.clone(),
                        conversation: group.clone(),
                        text: text.clone(),
                        reply_to: reply_to.clone(),
                        waiting_for: audience.clone(),
                        by_module: !by_person,
                        ..Msg::default()
                    },
                )?;
                if !audience.is_empty() {
                    let action = Action::Text {
                        text,
                        reply_to,
                        show: false,
                        file: None,
                        by_module: !by_person,
                    };
                    self.queue(nonce, &group, action, audience, now_ms)?;
                }
                Ok((json!({ "message": message }), true))
            }
        }
    }

    /// Say what changed between two versions of a room.
    fn room_lines(&self, id: &str, before: Option<&Room>, after: &Room, now_ms: u64) -> Result<()> {
        let contacts = self.contacts()?;
        let line = |text| self.room_line(id, &after.owner, text, now_ms);
        let owner = if after.owner == self.me {
            "You".to_owned()
        } else {
            self.name(&contacts, &after.owner)
        };
        let Some(before) = before else {
            return line(format!(
                "{owner} added you to {}, with {} members",
                after.name,
                after.members.len()
            ));
        };
        if before.name != after.name {
            line(format!("{owner} renamed the room to {}", after.name))?;
        }
        for node in after.members.iter().filter(|n| !before.members.contains(n)) {
            line(format!("{owner} added {}", self.name(&contacts, node)))?;
        }
        for node in before.members.iter().filter(|n| !after.members.contains(n)) {
            line(format!(
                "{} is no longer in the room",
                self.name(&contacts, node)
            ))?;
        }
        Ok(())
    }

    // ---- Sending

    /// The next messages to hand over, sealed. What cannot go yet stays.
    pub fn outgoing(&self, now_ms: u64) -> Result<Vec<Envelope>> {
        self.store.together(|| {
            let (network, ring) = (self.network()?.to_owned(), self.ring()?);
            let (contacts, rooms) = (self.contacts()?, self.rooms()?);
            let mut waiting = self.waiting()?;
            let mut envelopes = vec![];
            let mut finished = BTreeSet::new();
            for item in &waiting {
                if envelopes.len() >= 20 {
                    break;
                }
                let mut allowed = item.audience.clone();
                let conversation = if item.conversation == EVERYONE {
                    Where::Everyone {}
                } else if item.conversation.starts_with("pc:") {
                    Where::Direct {}
                } else if let Some(place) = &item.place {
                    place.clone()
                } else {
                    let id = item.conversation.trim_start_matches("room:");
                    let Some(room) = rooms.get(id) else {
                        finished.insert(item.id.clone());
                        continue;
                    };
                    let content = !matches!(
                        item.action,
                        Action::Room { .. }
                            | Action::Leave {}
                            | Action::AskRoom {}
                            | Action::Delete { .. }
                    );
                    if content {
                        if room.left {
                            self.change(&item.id, |m| m.failed = true)?;
                            finished.insert(item.id.clone());
                            continue;
                        }
                        if room.behind > room.revision {
                            continue;
                        }
                        // Added since: did not see it. Removed since: may not.
                        allowed.retain(|node| room.members.contains(node));
                    }
                    room.place()
                };
                let cards: Vec<Card> = allowed
                    .iter()
                    .filter_map(|node| contacts.get(node)?.usable().cloned())
                    .collect();
                if cards.is_empty() && matches!(conversation, Where::Direct {}) {
                    // Off, or its key changed: it can still go later.
                    continue;
                }
                let reached: BTreeSet<String> =
                    cards.iter().map(|card| card.node_id.clone()).collect();
                let skipped: BTreeSet<String> =
                    item.audience.difference(&reached).cloned().collect();
                self.change(&item.id, |m| {
                    m.sent_to.extend(reached.iter().cloned());
                    m.waiting_for = reached.clone();
                    m.skipped = skipped;
                })?;
                if cards.is_empty() {
                    finished.insert(item.id.clone());
                    continue;
                }
                let payload = Payload {
                    v: 2,
                    from: self.me.clone(),
                    nonce: item.nonce.clone(),
                    network: network.clone(),
                    recipients: reached.into_iter().collect(),
                    sent_ms: now_ms,
                    sign_key: ring.sign_key()?,
                    conversation,
                    action: item.action.clone(),
                };
                envelopes.push(keys::seal(&ring, &item.id, &payload, &cards)?);
            }
            if !finished.is_empty() {
                waiting.retain(|item| !finished.contains(&item.id));
                self.save("waiting", &waiting)?;
            }
            Ok(envelopes)
        })
    }

    /// The coordinator took a message.
    pub fn sent(&self, id: &str, reply: &SendReply) -> Result<()> {
        self.store.together(|| {
            let mut waiting = self.waiting()?;
            waiting.retain(|item| item.id != id);
            self.save("waiting", &waiting)?;
            self.change(id, |m| {
                m.at_ms = reply.at_ms;
                for node in &reply.refused {
                    m.waiting_for.remove(node);
                    m.skipped.insert(node.clone());
                }
            })?;
            let mut open: BTreeSet<String> = self.load("open")?;
            if self.store.get::<Msg>(id)?.is_some() && open.insert(id.into()) {
                self.save("open", &open)?;
            }
            Ok(())
        })
    }

    /// The coordinator refused it for good.
    pub fn refused(&self, id: &str) -> Result<()> {
        self.store.together(|| {
            let mut waiting = self.waiting()?;
            waiting.retain(|item| item.id != id);
            self.save("waiting", &waiting)?;
            self.change(id, |m| m.failed = true)
        })
    }

    /// Own messages to ask the coordinator about.
    pub fn open_ids(&self) -> Result<Vec<String>> {
        let open: BTreeSet<String> = self.load("open")?;
        Ok(open.into_iter().take(200).collect())
    }

    // ---- Receiving

    /// Take the coordinator's answer in: the people, delivery news, and
    /// messages. Returns what to show, what to confirm as stored, and the
    /// storage error that stopped it, if one did.
    pub fn synced(
        &self,
        asked: &[String],
        reply: SyncReply,
        now_ms: u64,
    ) -> Result<(Vec<Shown>, Vec<Received>, Option<anyhow::Error>)> {
        self.store.together(|| self.people(&reply.people))?;
        self.store.together(|| {
            let mut open: BTreeSet<String> = self.load("open")?;
            for id in asked {
                let expired = self
                    .store
                    .get::<Msg>(id)?
                    .is_none_or(|(_, m)| m.at_ms.saturating_add(MAX_WAIT_MS) < now_ms);
                // Absent: another coordinator took it. Undecided until it ages.
                let still = reply.waiting.get(id);
                if expired || still.is_some_and(Vec::is_empty) {
                    open.remove(id);
                }
                self.change(id, |m| {
                    if let Some(still) = still {
                        m.waiting_for = still.iter().cloned().collect();
                    }
                    if let Some(never) = reply.refused.get(id) {
                        m.skipped.extend(never.iter().cloned());
                    }
                    m.failed |= expired && !m.waiting_for.is_empty();
                })?;
            }
            self.save("open", &open)
        })?;
        let mut shown = vec![];
        let mut received = vec![];
        for delivery in &reply.messages {
            match self.receive(delivery, now_ms, now_ms) {
                Ok(show) => shown.extend(show),
                // Not confirmed, so the coordinator keeps it and the sender
                // still sees it as waiting.
                Err(error) => return Ok((shown, received, Some(error))),
            }
            received.push(Received {
                from: delivery.from_node.clone(),
                id: delivery.id.clone(),
            });
        }
        let trouble = match self.retry_held(now_ms) {
            Ok(more) => {
                shown.extend(more);
                None
            }
            Err(error) => Some(error),
        };
        Ok((shown, received, trouble))
    }

    fn people(&self, people: &[Person]) -> Result<()> {
        let network = self.network()?;
        let mut contacts = self.contacts()?;
        for contact in contacts.values_mut() {
            contact.online = false;
            contact.borrowed = false;
        }
        let mut listed = BTreeSet::new();
        for person in people {
            let card = &person.card;
            if card.node_id != person.node_id || card.network != network || card.validate().is_err()
            {
                continue;
            }
            let contact = contacts.entry(person.node_id.clone()).or_default();
            contact.name = super::clean_name(&person.name).unwrap_or_default();
            contact.online = person.online;
            contact.borrowed = person.borrowed;
            if person.node_id == self.me {
                continue;
            }
            if contact.sign_key.is_empty() {
                contact.sign_key = card.sign_key.clone();
            }
            if contact.replaced.contains(&card.sign_key) {
                continue;
            }
            if contact.sign_key != card.sign_key {
                contact.pending = Some(card.sign_key.clone());
                continue;
            }
            if card.generation < contact.generation {
                continue;
            }
            contact.pending = None;
            contact.generation = card.generation;
            contact.card = Some(card.clone());
            listed.insert(person.node_id.clone());
        }
        for (node, contact) in &mut contacts {
            if !listed.contains(node) {
                contact.card = None;
            }
        }
        self.save("contacts", &contacts)
    }

    /// Judge one delivery, first seen at `since`. Anything wrong with it is
    /// dropped without saying what it contained; an error is this PC's own.
    fn receive(&self, delivery: &Delivery, since: u64, now_ms: u64) -> Result<Option<Shown>> {
        let ring = self.ring()?;
        let payload = match keys::open(&ring, &self.me, delivery) {
            Ok(payload) => payload,
            Err(error) => {
                tracing::warn!(from = %delivery.from_node, %error, "chat message refused");
                return Ok(None);
            }
        };
        match self
            .store
            .together(|| self.accept(delivery, payload, now_ms))
        {
            Ok(Verdict::Done(shown)) => Ok(shown),
            Ok(Verdict::Hold(room)) => {
                let mut held: Vec<Held> = self.load("held")?;
                let from = &delivery.from_node;
                let same = |h: &Held| h.delivery.from_node == *from;
                if held.iter().filter(|h| same(h)).count() < MAX_HELD_PER_SENDER
                    && held.len() < MAX_HELD
                    && !held.iter().any(|h| same(h) && h.delivery.id == delivery.id)
                {
                    held.push(Held {
                        delivery: delivery.clone(),
                        at_ms: since,
                        room,
                    });
                    self.save("held", &held)?;
                }
                Ok(None)
            }
            Err(error) if super::store::is_trouble(&error) => Err(error),
            Err(error) => {
                tracing::warn!(from = %delivery.from_node, %error, "chat message refused");
                Ok(None)
            }
        }
    }

    /// Look again at messages that waited for a key or a room.
    fn retry_held(&self, now_ms: u64) -> Result<Vec<Shown>> {
        let held: Vec<Held> = self.load("held")?;
        if held.is_empty() {
            return Ok(vec![]);
        }
        self.save("held", &Vec::<Held>::new())?;
        let mut shown = vec![];
        for (n, item) in held.iter().enumerate() {
            match self.receive(&item.delivery, item.at_ms, now_ms) {
                Ok(show) => shown.extend(show),
                Err(error) => {
                    // Keep it and the rest for the next time.
                    let mut rest: Vec<Held> = self.load("held")?;
                    rest.extend_from_slice(&held[n..]);
                    self.save("held", &rest)?;
                    tracing::warn!(%error, "held chat messages could not be stored");
                    break;
                }
            }
        }
        Ok(shown)
    }

    fn accept(&self, delivery: &Delivery, payload: Payload, now_ms: u64) -> Result<Verdict> {
        let from = &payload.from;
        ensure!(
            payload.network == self.network()?,
            "it was sent through another coordinator"
        );
        ensure!(
            payload.sent_ms.saturating_add(ACCEPT_MS) >= now_ms
                && payload.sent_ms <= now_ms + CLOCK_AHEAD_MS
                && payload.sent_ms > self.store.forgotten_before()? + CLOCK_AHEAD_MS,
            "it is too old, or a clock is wrong"
        );
        let mut contacts = self.contacts()?;
        let contact = contacts.entry(from.clone()).or_default();
        if contact.sign_key.is_empty() {
            contact.sign_key = payload.sign_key.clone();
            self.save("contacts", &contacts)?;
        } else if contact.replaced.contains(&payload.sign_key) {
            bail!("it was signed with a key that has been replaced")
        } else if contact.sign_key != payload.sign_key {
            if contact.pending.is_none() {
                contact.pending = Some(payload.sign_key.clone());
                self.save("contacts", &contacts)?;
            }
            return Ok(Verdict::Hold(None));
        }

        let conversation = match &payload.conversation {
            Where::Everyone {} => EVERYONE.to_owned(),
            Where::Direct {} => format!("pc:{from}"),
            Where::Room {
                nonce,
                owner,
                revision,
            } => {
                let id = &keys::room_id(owner, nonce);
                let rooms = self.rooms()?;
                let room = rooms.get(id);
                let control = matches!(
                    payload.action,
                    Action::Room { .. }
                        | Action::Leave {}
                        | Action::AskRoom {}
                        | Action::Delete { .. }
                );
                if !control {
                    let known = room.map_or(0, |room| room.revision);
                    if *revision > known {
                        ensure!(*owner != self.me, "the room has no such revision");
                        // The owner already said this PC is not in it.
                        let told = self.asked()?.get(id).is_some_and(|a| {
                            a.wrong.contains(from) && a.answer.is_some_and(|r| *revision <= r)
                        });
                        ensure!(!told, "this PC is not in that room");
                        // Only a member's word stops this PC from writing.
                        let member = room.is_some_and(|r| !r.left && r.members.contains(from));
                        self.ask(id, payload.conversation.clone(), from, member, now_ms)?;
                        return Ok(Verdict::Hold(Some((id.clone(), *revision))));
                    }
                    let room = room.context("there is no such room here")?;
                    if room.left {
                        return Ok(Verdict::Done(None));
                    }
                    ensure!(room.members.contains(from), "the sender is not in the room");
                    ensure!(
                        *revision < known
                            || payload.recipients.iter().all(|n| room.members.contains(n)),
                        "it was also sent outside the room"
                    );
                }
                room_conversation(id)
            }
        };

        if !self.store.first_time(from, &delivery.id, now_ms)? {
            return Ok(Verdict::Done(None));
        }
        // The coordinator's clock orders messages, within reason.
        let at_ms = delivery.at_ms.clamp(
            payload.sent_ms.saturating_sub(CLOCK_AHEAD_MS),
            now_ms + CLOCK_AHEAD_MS,
        );
        match payload.action {
            Action::Text {
                text,
                reply_to,
                show,
                file,
                by_module,
            } => {
                let id = conversation.trim_start_matches("room:");
                let group = self.rooms()?.get(id).is_some_and(|r| r.module.is_some());
                ensure!(group || !by_module, "a module writes only in its groups");
                let reply_to = match reply_to {
                    Some(id) if self.target(&id, &conversation)?.is_some() => Some(id),
                    _ => None,
                };
                self.insert(
                    true,
                    Msg {
                        id: delivery.id.clone(),
                        at_ms,
                        from_node: from.clone(),
                        conversation: conversation.clone(),
                        text,
                        reply_to,
                        file,
                        by_module,
                        ..Msg::default()
                    },
                )?;
                let settings = self.settings()?;
                let wanted = match settings.notices {
                    // The module tells its person itself.
                    _ if group => false,
                    Notices::All => true,
                    Notices::Direct => show || conversation != EVERYONE,
                    Notices::Asked => show,
                    Notices::None => false,
                };
                let name = self.name(&contacts, from);
                Ok(Verdict::Done(wanted.then(|| Shown {
                    message: delivery.id.clone(),
                    title: if conversation.starts_with("pc:") {
                        format!("{name} (to you)")
                    } else {
                        name
                    },
                    with_text: settings.show_text,
                })))
            }
            Action::Like { message, on } => {
                if let Some((_, mut msg)) = self
                    .target(&message, &conversation)?
                    .filter(|(_, m)| !m.deleted)
                {
                    if on {
                        msg.likes.insert(from.clone());
                    } else {
                        msg.likes.remove(from);
                    }
                    self.put(None, &msg)?;
                }
                Ok(Verdict::Done(None))
            }
            Action::Delete { message } => {
                match self.target(&message, &conversation)? {
                    Some((_, msg)) if msg.from_node == *from => self.erase(msg)?,
                    Some(_) => bail!("only its writer can delete a message"),
                    // It overtook the message: never take that one in.
                    None => {
                        self.store.first_time(from, &message, now_ms)?;
                    }
                }
                Ok(Verdict::Done(None))
            }
            Action::Read { message } => {
                if let Some((seq, _)) = self.target(&message, &conversation)? {
                    let mut readers: BTreeMap<String, BTreeMap<String, i64>> =
                        self.load("readers")?;
                    let mark = readers
                        .entry(conversation.clone())
                        .or_default()
                        .entry(from.clone())
                        .or_default();
                    if seq > *mark {
                        *mark = seq;
                        self.save("readers", &readers)?;
                        self.touch(&conversation)?;
                    }
                }
                Ok(Verdict::Done(None))
            }
            Action::Room {
                name,
                members,
                module,
                answers,
            } => {
                let Where::Room {
                    nonce,
                    owner,
                    revision,
                } = payload.conversation
                else {
                    bail!("a room change names its room")
                };
                ensure!(owner == *from, "only a room's owner can change it");
                let id = keys::room_id(&owner, &nonce);
                let room = Room {
                    nonce,
                    name,
                    owner,
                    members,
                    module,
                    revision,
                    left: false,
                    behind: 0,
                };
                self.room_changed(&id, room, at_ms)?;
                if let Some(question) = answers {
                    self.answered(&id, &question, revision, now_ms)?;
                }
                Ok(Verdict::Done(None))
            }
            Action::Leave {} | Action::AskRoom {} => {
                let id = conversation.trim_start_matches("room:");
                let Some(room) = self
                    .rooms()?
                    .remove(id)
                    .filter(|room| room.owner == self.me)
                else {
                    return Ok(Verdict::Done(None));
                };
                if matches!(payload.action, Action::Leave {}) {
                    if room.members.contains(from) && !room.left {
                        let mut after = room.clone();
                        after.members.retain(|node| node != from);
                        self.replace_room(id, &room, after, at_ms)?;
                    }
                } else {
                    // One answer at a time to each PC.
                    let mut waiting = self.waiting()?;
                    waiting.retain(|item| {
                        item.conversation != conversation
                            || !item.audience.iter().eq([from])
                            || !matches!(
                                item.action,
                                Action::Room {
                                    answers: Some(_),
                                    ..
                                }
                            )
                    });
                    self.save("waiting", &waiting)?;
                    let to = BTreeSet::from([from.clone()]);
                    self.announce(id, &room, to, Some(delivery.id.clone()), now_ms)?;
                }
                Ok(Verdict::Done(None))
            }
        }
    }

    fn asked(&self) -> Result<BTreeMap<String, Asked>> {
        self.load("asked")
    }

    /// `from` named a revision of a room that is not here. Ask the owner, once
    /// at a time; and when a `member` said so, write nothing there meanwhile.
    /// Does nothing when too much is open already: the message is held and
    /// comes back here.
    fn ask(&self, id: &str, place: Where, from: &str, member: bool, now_ms: u64) -> Result<()> {
        let Where::Room {
            owner, revision, ..
        } = &place
        else {
            bail!("not a chat room")
        };
        let mut asked = self.asked()?;
        let before = asked.get(id);
        if before.is_some_and(|a| a.wrong.contains(from)) {
            return Ok(());
        }
        let mut rooms = self.rooms()?;
        let known = rooms.contains_key(id);
        if let Some(room) = rooms.get_mut(id).filter(|r| member && r.behind < *revision) {
            room.behind = *revision;
            self.save("rooms", &rooms)?;
        }
        if before.is_some_and(|a| a.answer.is_none()) {
            return Ok(());
        }
        // For a room it knows, this PC always has a question left.
        let open = asked.values().filter(|a| a.by == from).count();
        if !known && (asked.len() >= MAX_ASKED || open >= MAX_ASKED_PER_SENDER) {
            return Ok(());
        }
        let mut waiting = self.waiting()?;
        if waiting.len() >= MAX_WAITING / 2 {
            return Ok(());
        }
        let nonce = new_id();
        let question = keys::message_id(&self.me, &nonce);
        waiting.push(Waiting {
            id: question.clone(),
            nonce,
            conversation: room_conversation(id),
            action: Action::AskRoom {},
            audience: BTreeSet::from([owner.clone()]),
            place: Some(place.clone()),
            at_ms: now_ms,
        });
        self.save("waiting", &waiting)?;
        let wrong = before.map(|a| a.wrong.clone()).unwrap_or_default();
        asked.insert(
            id.into(),
            Asked {
                question,
                by: from.into(),
                at_ms: now_ms,
                answer: None,
                wrong,
            },
        );
        self.save("asked", &asked)
    }

    /// The owner answered: the room is at `revision`. Whoever had named a
    /// newer one before the question was wrong. When this PC is not in the
    /// room, so was whoever wrote to it here, up to that revision: a message
    /// still held for that would only raise the same question again.
    fn answered(&self, id: &str, question: &str, revision: u64, now_ms: u64) -> Result<()> {
        let mut asked = self.asked()?;
        let Some(open) = asked
            .get_mut(id)
            .filter(|a| a.question == question && a.answer.is_none())
        else {
            return Ok(());
        };
        let mut rooms = self.rooms()?;
        let outside = rooms.get(id).is_none_or(|room| room.left);
        let held: Vec<Held> = self.load("held")?;
        let (wrong, held): (Vec<Held>, Vec<Held>) = held.into_iter().partition(|h| {
            h.room.as_ref().is_some_and(|(room, claimed)| {
                room == id
                    && if *claimed > revision {
                        h.at_ms <= open.at_ms
                    } else {
                        outside
                    }
            })
        });
        open.wrong
            .extend(wrong.into_iter().map(|h| h.delivery.from_node));
        open.answer = Some(revision);
        open.at_ms = now_ms;
        self.save("held", &held)?;
        self.save("asked", &asked)?;
        if let Some(room) = rooms.get_mut(id) {
            room.behind = 0;
            self.save("rooms", &rooms)?;
        }
        Ok(())
    }

    /// The owner's word on a room.
    fn room_changed(&self, id: &str, mut after: Room, at_ms: u64) -> Result<()> {
        let mut rooms = self.rooms()?;
        let before = rooms.get(id).cloned();
        if before
            .as_ref()
            .is_some_and(|room| after.revision <= room.revision)
        {
            return Ok(());
        }
        if !after.members.contains(&self.me) {
            // Removed, or the room ended. Keep its name and history.
            if let Some(mut room) = before {
                let was_in = !room.left;
                room.revision = after.revision;
                room.left = true;
                rooms.insert(id.into(), room);
                self.save("rooms", &rooms)?;
                if was_in {
                    let owner = self.name(&self.contacts()?, &after.owner);
                    let text = format!("{owner} removed this PC or ended the room");
                    self.room_line(id, &after.owner, text, at_ms)?;
                }
            }
            return Ok(());
        }
        ensure!(
            after.members.contains(&after.owner),
            "a room's owner is in it"
        );
        ensure!(
            before.as_ref().is_none_or(|r| r.module == after.module),
            "a room stays what it is"
        );
        if before.is_none() {
            let others = rooms.values().filter(|r| r.owner != self.me).count();
            let same = |r: &&Room| r.owner == after.owner && !r.left;
            ensure!(
                others < MAX_ROOMS && rooms.values().filter(same).count() < MAX_ROOMS_PER_OWNER,
                "too many chat rooms"
            );
        }
        after.behind = before.as_ref().map_or(0, |room| room.behind);
        self.room_lines(id, before.as_ref().filter(|r| !r.left), &after, at_ms)?;
        rooms.insert(id.into(), after);
        self.save("rooms", &rooms)
    }

    // ---- Files

    /// Sent files this PC keeps, with their messages.
    fn files(&self) -> Result<BTreeMap<String, String>> {
        self.load("files")
    }

    /// Where a file being taken in goes.
    pub fn kept(&self) -> Result<Kept> {
        ensure!(
            self.uploads.borrow().len() < MAX_UPLOADS,
            "too many files were added and not sent; try again in an hour"
        );
        Ok(self.kept.clone())
    }

    pub fn uploaded(&self, info: FileInfo, now_ms: u64) -> String {
        let id = info.id.clone();
        self.uploads.borrow_mut().insert(id.clone(), (info, now_ms));
        id
    }

    /// It stays an upload until the message is stored, so sending can be
    /// tried again.
    fn uploaded_file(&self, id: &str, name: Option<&str>) -> Result<FileInfo> {
        let uploads = self.uploads.borrow();
        let (info, _) = uploads
            .get(id)
            .filter(|_| self.kept.has(id))
            .context("that file is not here any more; add it again")?;
        ensure!(
            !self.files()?.contains_key(id),
            "that file was already sent; add it again"
        );
        Ok(FileInfo {
            name: super::files::clean_file_name(name.unwrap_or("file")),
            ..info.clone()
        })
    }

    /// Forget sent files whose message or time is gone, and old uploads.
    fn drop_files(&self, now_ms: u64) -> Result<()> {
        let files = self.files()?;
        let mut left = files.clone();
        for (file, message) in &files {
            let wanted = self.store.get::<Msg>(message)?.is_some_and(|(_, m)| {
                m.file.as_ref().is_some_and(|f| f.id == *file) && !m.file_expired(now_ms)
            });
            if !wanted {
                left.remove(file);
            }
        }
        if left.len() != files.len() {
            self.save("files", &left)?;
        }
        for file in files.keys().filter(|id| !left.contains_key(*id)) {
            self.kept.remove(file);
        }
        self.uploads.borrow_mut().retain(|id, (_, at_ms)| {
            let sent = left.contains_key(id);
            let keep = !sent && at_ms.saturating_add(UPLOAD_MS) >= now_ms;
            if !keep && !sent {
                self.kept.remove(id);
            }
            keep
        });
        Ok(())
    }

    /// A sealed piece of a file, when it was sent to `to` and still counts.
    /// Fails while `to` is not known with an accepted key, as after a PC was
    /// removed or replaced: it gets no answer then and may ask later.
    pub fn piece(&self, to: &str, file: &str, piece: u64, now_ms: u64) -> Result<Option<Vec<u8>>> {
        ensure!(
            self.contacts()?
                .get(to)
                .is_some_and(|c| c.usable().is_some()),
            "that PC is not in chat now, or its key changed"
        );
        let files = self.files()?;
        let Some(message) = files.get(file) else {
            return Ok(None);
        };
        let found = self.store.get::<Msg>(message)?.map(|(_, m)| m);
        let Some(msg) = found.filter(|m| {
            m.sent_to.contains(to) && !m.skipped.contains(to) && !m.file_expired(now_ms)
        }) else {
            return Ok(None);
        };
        match msg.file {
            Some(info) if info.id == file => Ok(self
                .kept
                .piece(&info, piece)
                .inspect_err(|error| tracing::warn!(%error, "a sent chat file cannot be read"))
                .ok()),
            _ => Ok(None),
        }
    }

    fn start_saving(&self, message: &str, now_ms: u64) -> Result<()> {
        self.download(message, now_ms)?;
        let mut progress = self.progress.borrow_mut();
        ensure!(
            !progress.get(message).is_some_and(Progress::active),
            "that file is already being saved"
        );
        ensure!(
            progress.values().filter(|p| p.active()).count() < MAX_SAVING,
            "{MAX_SAVING} files are being saved; wait until one is done"
        );
        self.downloads.set(self.downloads.get() + 1);
        let start = Progress {
            state: "saving",
            download: self.downloads.get(),
            ..Progress::default()
        };
        progress.insert(message.into(), start);
        drop(progress);
        self.touch_message(message)
    }

    /// What to fetch for a message's file. Fails once it was deleted.
    pub fn download(&self, message: &str, now_ms: u64) -> Result<Download> {
        let (_, msg) = self
            .store
            .get::<Msg>(message)?
            .filter(|(_, m)| !m.deleted)
            .context("the message is not on this PC")?;
        ensure!(msg.from_node != self.me, "this PC sent that file");
        ensure!(
            !msg.file_expired(now_ms),
            "the file can no longer be had; ask for it again"
        );
        let folder = self.settings()?.files_to;
        Ok(Download {
            from: msg.from_node.clone(),
            info: msg.file.context("the message has no file")?,
            folder: if folder.is_empty() {
                super::files::downloads()?
            } else {
                folder.into()
            },
        })
    }

    /// Remember an unfinished file, to remove it if eefn ends before it does.
    pub fn part_started(&self, part: &Path) -> Result<()> {
        let mut parts: Vec<std::path::PathBuf> = self.load("parts")?;
        parts.retain(|part| part.exists());
        parts.push(part.into());
        self.save("parts", &parts)
    }

    /// The download of this message's file that runs now.
    pub fn saving(&self, message: &str) -> Option<u64> {
        let progress = self.progress.borrow();
        let now = progress.get(message).filter(|p| p.active());
        now.map(|p| p.download)
    }

    /// Nothing happens when that download was stopped.
    pub fn progressed(&self, message: &str, now: Progress) -> Result<()> {
        if self.saving(message) != Some(now.download) {
            return Ok(());
        }
        self.progress.borrow_mut().insert(message.into(), now);
        self.touch_message(message)
    }

    pub fn saved(&self, message: &str, path: &Path) -> Result<()> {
        self.progress.borrow_mut().remove(message);
        self.change(message, |m| m.saved = Some(path.display().to_string()))?;
        self.touch_message(message)
    }

    fn touch_message(&self, message: &str) -> Result<()> {
        match self.store.get::<Msg>(message)? {
            Some((_, msg)) => self.touch(&msg.conversation),
            None => Ok(()),
        }
    }

    // ---- Showing

    /// A received message's text, unless it is gone.
    pub fn text(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .store
            .get::<Msg>(id)?
            .filter(|(_, m)| !m.deleted)
            .map(|(_, m)| match m.file {
                Some(file) if m.text.is_empty() => format!("Sent a file: {}", file.name),
                Some(file) => format!("{}\n(with a file: {})", m.text, file.name),
                None => m.text,
            }))
    }

    fn message_view(
        &self,
        contacts: &BTreeMap<String, Contact>,
        readers: &BTreeMap<String, i64>,
        seq: i64,
        msg: &Msg,
    ) -> Value {
        let own = msg.from_node == self.me;
        let mut value = json!({
            "id":msg.id,"at_ms":msg.at_ms,"from_node":msg.from_node,
            "from_name":self.name(contacts, &msg.from_node),
            "conversation":msg.conversation,"kind":msg.kind,"text":msg.text,
            "likes":msg.likes,"deleted":msg.deleted,
        });
        if let Some(id) = &msg.reply_to {
            value["reply_to"] = json!(id);
        }
        if let Some(file) = &msg.file {
            let progress = self.progress.borrow().get(&msg.id).cloned();
            let gone = msg.file_expired(crate::notifications::now_ms());
            value["file"] = match progress {
                Some(progress) => json!(progress),
                None => json!({"state":match (own, &msg.saved) {
                    (false, Some(_)) => "saved",
                    _ if gone => "gone",
                    (true, _) => "sent",
                    (false, None) => "offered",
                }}),
            };
            value["file"]["name"] = json!(file.name);
            value["file"]["bytes"] = json!(file.bytes);
            if let Some(path) = &msg.saved {
                value["file"]["path"] = json!(path);
            }
        }
        if let (true, Some(node)) = (own, msg.conversation.strip_prefix("pc:")) {
            value["to"] = json!(node);
        }
        if own && msg.kind == Kind::Text {
            // Nobody got it: everyone it was for left or was out of reach.
            let nobody = !msg.skipped.is_empty()
                && msg.waiting_for.is_empty()
                && msg.sent_to.is_subset(&msg.skipped);
            value["state"] = json!(if msg.failed || nobody {
                "failed"
            } else if msg.waiting_for.is_empty() {
                "delivered"
            } else {
                "waiting"
            });
            value["waiting_for"] = json!(msg.waiting_for);
            value["skipped"] = json!(msg.skipped);
            value["seen_by"] = json!(
                readers
                    .iter()
                    .filter(|(_, mark)| **mark >= seq)
                    .map(|(node, _)| node)
                    .collect::<Vec<_>>()
            );
        }
        value
    }

    fn readers(&self, conversation: &str) -> Result<BTreeMap<String, i64>> {
        if !self.settings()?.seen {
            return Ok(BTreeMap::new());
        }
        let mut all: BTreeMap<String, BTreeMap<String, i64>> = self.load("readers")?;
        Ok(all.remove(conversation).unwrap_or_default())
    }

    fn shown_message(&self, id: &str) -> Result<Value> {
        let (seq, msg) = self
            .store
            .get::<Msg>(id)?
            .context("the message is not on this PC")?;
        let readers = self.readers(&msg.conversation)?;
        Ok(self.message_view(&self.contacts()?, &readers, seq, &msg))
    }

    fn messages(&self, conversation: &str, before: Option<&str>, limit: usize) -> Result<Value> {
        let before = match before {
            Some(id) => Some(
                self.store
                    .get::<Msg>(id)?
                    .context("there is no such chat message on this PC")?
                    .0,
            ),
            None => None,
        };
        let limit = limit.clamp(1, 500);
        let mut page: Vec<(i64, Msg)> = self.store.page(conversation, before, limit + 1)?;
        let more = page.len() > limit;
        if more {
            page.remove(0);
        }
        let (contacts, readers) = (self.contacts()?, self.readers(conversation)?);
        Ok(
            json!({"schema_version":2,"conversation":conversation,"more":more,
            "messages":page.iter().map(|(seq, msg)|
                self.message_view(&contacts, &readers, *seq, msg)).collect::<Vec<_>>()}),
        )
    }

    fn state(&self) -> Result<Value> {
        let (contacts, rooms) = (self.contacts()?, self.rooms()?);
        let read: BTreeMap<String, i64> = self.load("read")?;
        let changes: BTreeMap<String, u64> = self.load("changes")?;
        let mut people = vec![];
        let mut conversations = vec![(
            EVERYONE.to_owned(),
            json!({"kind":"everyone","name":"Everyone",
                "members":contacts.iter().filter(|(node, c)| c.card.is_some() || **node == self.me)
                    .map(|(node, _)| node).collect::<Vec<_>>()}),
        )];
        for (node, contact) in contacts.iter().filter(|(node, _)| **node != self.me) {
            let offered = contact.pending.as_ref().unwrap_or(&contact.sign_key);
            people.push(json!({"node_id":node,"name":self.name(&contacts, node),
                "online":contact.online,"borrowed":contact.borrowed,
                "chat":if contact.pending.is_some() {"key_changed"}
                    else if contact.card.is_some() {"ready"} else {"off"},
                "verified":contact.verified && contact.pending.is_none(),
                "safety_code":if offered.is_empty() {None} else {Some(self.code(node, offered)?)}}));
            conversations.push((
                format!("pc:{node}"),
                json!({"kind":"pc","name":self.name(&contacts, node),"members":[self.me, node]}),
            ));
        }
        for (id, room) in rooms.iter().filter(|(_, room)| room.module.is_none()) {
            // Out of a room, or once it ended, this PC no longer hears who is
            // in it, so its last list is not shown.
            let members: &[String] = if room.left { &[] } else { &room.members };
            conversations.push((
                room_conversation(id),
                json!({"kind":"room","name":room.name,"members":members,
                    "owner":room.owner,"left":room.left}),
            ));
        }
        let conversations = conversations
            .into_iter()
            .map(|(id, mut value)| {
                let after = read.get(&id).copied().unwrap_or(0);
                value["revision"] = json!(changes.get(&id).copied().unwrap_or(0));
                value["unread"] = json!(self.store.unread(&id, after)?);
                if let Some((seq, msg)) = self.store.page::<Msg>(&id, None, 1)?.pop() {
                    value["last"] = self.message_view(&contacts, &self.readers(&id)?, seq, &msg);
                }
                value["id"] = json!(id);
                Ok(value)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(
            json!({"schema_version":2,"available":true,"enabled":true,"node_id":self.me,
            "features":["rooms","replies","likes","delete","seen","people","files"],
            "people":people,"conversations":conversations,"settings":self.settings()?}),
        )
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
