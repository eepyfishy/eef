//! Node chat (docs/CHAT.md): text between the people at the PCs of one eef
//! network. Messages are sealed on the sender's PC for each recipient's PC;
//! the coordinator passes them on and cannot open them. An eef node takes
//! part only while its owner has enabled the `eef.chat` module.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) mod driver;
pub mod files;
pub mod keys;
mod state;
mod store;
mod v1;

pub use driver::{
    Driver, ask, ask_at, check_caller, check_own, read_rest, send_upload, upload_first,
};
pub use keys::{Card, Delivery, Envelope};
pub use state::{Command, Group, Refused, SettingsChange, Shown};
/// Keys wrapped for this Windows account, also for the shared store.
pub(crate) use store::protect;

pub const MODULE: &str = "eef.chat";
pub const MAX_TEXT_BYTES: usize = 4096;
pub const MAX_RECIPIENTS: usize = 128;
pub const MAX_ROOM_NAME: usize = 64;
/// Longest a sealed message waits at the coordinator.
pub const MAX_WAIT_MS: u64 = 7 * 24 * 3600 * 1000;
/// The local owner command, the same path on the eef node and coordinator.
pub const COMMAND_PATH: &str = "/api/commands/chat";
/// Takes a file's raw bytes from this PC's person, before it is sent.
pub const FILE_PATH: &str = "/api/commands/chat/file";
/// What an eef node submits to the coordinator.
pub const SYNC: &str = "chat.sync";
pub const SEND: &str = "chat.send";
pub const DROP: &str = "chat.drop";
/// A recipient asks for a piece of a file, and its sender gives it.
pub const FETCH: &str = "chat.fetch";
pub const PIECE: &str = "chat.piece";
/// What the coordinator pushes: "ask me again". It carries nothing else.
pub const WAKE: &str = "chat_wake";
/// And to a file's sender: someone asks for this piece.
pub const WANT: &str = "chat_want";

/// Which conversation a message belongs to, as its recipients see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Where {
    Everyone {},
    /// Between the sender and the one recipient.
    Direct {},
    /// The room's id is made from its owner and this nonce, so no other PC can
    /// claim to own it.
    Room {
        nonce: String,
        owner: String,
        /// The room revision the sender knew.
        revision: u64,
    },
}

/// One thing a message does. Sealed; the coordinator never sees which.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<String>,
        /// The sender asked for it to be shown on screen.
        #[serde(default)]
        show: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<files::FileInfo>,
        /// In a module's group: the module itself says this, not the person.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        by_module: bool,
    },
    Like {
        message: String,
        on: bool,
    },
    Delete {
        message: String,
    },
    /// Read up to this message.
    Read {
        message: String,
    },
    /// The room as its owner now has it, at the revision in `Where::Room`.
    /// No members means it is over for the recipient.
    Room {
        name: String,
        members: Vec<String>,
        /// The module whose group this is. Node chat does not show it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        module: Option<String>,
        /// The `AskRoom` message this answers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answers: Option<String>,
    },
    /// To the owner: take me out.
    Leave {},
    /// To the owner: send me the room again.
    AskRoom {},
}

/// The signed content of a message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Payload {
    pub v: u32,
    pub from: String,
    /// The message id is made from this and the sender, so no other PC can
    /// take it.
    pub nonce: String,
    /// The coordinator it was sent through (its certificate's fingerprint).
    pub network: String,
    pub recipients: Vec<String>,
    pub sent_ms: u64,
    pub sign_key: String,
    pub conversation: Where,
    pub action: Action,
}

impl Payload {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.v == 2, "unknown chat message version");
        ensure!(
            !self.recipients.is_empty()
                && self.recipients.len() <= MAX_RECIPIENTS
                && self.recipients.iter().all(|to| *to != self.from),
            "a chat message has the wrong recipients"
        );
        if let Where::Room { nonce, owner, .. } = &self.conversation {
            ensure!(keys::valid_id(nonce), "not a chat room id");
            crate::network::validate_remote_node_id(owner)?;
        } else if matches!(self.conversation, Where::Direct {}) {
            ensure!(
                self.recipients.len() == 1,
                "a direct message has one recipient"
            );
        }
        match &self.action {
            Action::Text {
                text,
                reply_to,
                file,
                by_module,
                ..
            } => {
                ensure!(
                    !by_module
                        || matches!(&self.conversation, Where::Room { owner, .. } if *owner == self.from),
                    "a module speaks only from the node that made the group"
                );
                if let Some(file) = file {
                    file.validate()?;
                }
                if file.is_none() || !text.is_empty() {
                    validate_text(text)?;
                }
                ensure!(
                    reply_to.as_deref().is_none_or(keys::valid_id),
                    "not a chat message id"
                );
            }
            Action::Like { message, .. }
            | Action::Delete { message }
            | Action::Read { message } => {
                ensure!(keys::valid_id(message), "not a chat message id")
            }
            Action::Room {
                name,
                members,
                module,
                answers,
            } => {
                ensure!(
                    module
                        .as_deref()
                        .is_none_or(crate::modules::valid_module_id),
                    "not a module"
                );
                ensure!(clean_name(name)? == *name, "not a chat room name");
                ensure!(
                    answers.as_deref().is_none_or(keys::valid_id),
                    "not a chat message id"
                );
                validate_members(members)?;
            }
            Action::Leave {} | Action::AskRoom {} => {}
        }
        ensure!(
            matches!(self.conversation, Where::Room { .. })
                || !matches!(
                    self.action,
                    Action::Room { .. } | Action::Leave {} | Action::AskRoom {}
                ),
            "a chat room change names its room"
        );
        Ok(())
    }
}

pub fn validate_members(members: &[String]) -> Result<()> {
    ensure!(
        members.len() <= MAX_RECIPIENTS
            && members.iter().collect::<BTreeSet<_>>().len() == members.len(),
        "a chat room has at most {MAX_RECIPIENTS} different members"
    );
    for member in members {
        crate::network::validate_remote_node_id(member)?;
    }
    Ok(())
}

/// Characters that reorder or hide the text around them.
fn deceptive(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{61c}')
}

/// Text as it will be sent: without control or direction-changing characters.
pub fn clean_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .filter(|c| !deceptive(*c) && (!c.is_control() || matches!(c, '\n' | '\t')))
        .collect()
}

/// Plain text of 1 to 4096 bytes, already clean.
pub fn validate_text(text: &str) -> Result<()> {
    ensure!(
        !text.trim().is_empty() && text.len() <= MAX_TEXT_BYTES,
        "a chat message is 1 to {MAX_TEXT_BYTES} bytes of text"
    );
    ensure!(
        clean_text(text) == text,
        "a chat message cannot hold control characters"
    );
    Ok(())
}

/// A name on one line, for a room or a PC shown in chat.
pub fn clean_name(name: &str) -> Result<String> {
    let name: String = clean_text(name)
        .replace(['\n', '\t'], " ")
        .trim()
        .chars()
        .take(MAX_ROOM_NAME)
        .collect::<String>()
        .trim_end()
        .into();
    ensure!(!name.is_empty(), "a chat room needs a name");
    Ok(name)
}

/// One PC with chat on, as the coordinator lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub node_id: String,
    pub name: String,
    pub online: bool,
    pub borrowed: bool,
    pub card: Card,
}

/// Who sent a message, and its id: ids are only unique per sender.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Received {
    pub from: String,
    pub id: String,
}

/// An eef node's regular question to the coordinator.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncRequest {
    /// This PC's card; none withdraws it (chat was turned off).
    pub card: Option<Card>,
    /// Stored here, so the coordinator can forget them.
    #[serde(default)]
    pub received: Vec<Received>,
    /// Own messages whose delivery is still open.
    #[serde(default)]
    pub ask: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SyncReply {
    pub people: Vec<Person>,
    pub messages: Vec<Delivery>,
    /// Ask again at once: there are more messages.
    pub more: bool,
    /// For each id asked about that is still known: who it still waits for.
    pub waiting: BTreeMap<String, Vec<String>>,
    /// And who will never get it, because they left chat or the network.
    #[serde(default)]
    pub refused: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SendReply {
    pub at_ms: u64,
    /// Recipients the coordinator does not serve now; nothing was kept for them.
    #[serde(default)]
    pub refused: Vec<String>,
}

/// One piece of a file. To the coordinator `node` is the other PC: the sender
/// in a fetch, the one who asked in a piece.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Want {
    pub node: String,
    pub file: String,
    pub piece: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Piece {
    pub want: Want,
    /// Sealed, base64. None when the sender does not have it for that PC.
    pub data: Option<String>,
}

/// The coordinator's answer to a fetch.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Fetched {
    Piece {
        data: String,
    },
    /// The sender said no: deleted, too old, or never sent to this PC.
    Gone,
    /// The sender did not answer.
    Offline,
}

/// Whether the owner has enabled eef.chat on the eef node with this config.
pub fn enabled(config: &std::path::Path) -> bool {
    crate::modules::State::load(&crate::modules::State::path_for(config))
        .is_ok_and(|state| state.modules.get(MODULE).is_some_and(|m| m.enabled))
}

/// Whether chat was ever on here.
fn used(config: &std::path::Path) -> bool {
    storage(config).is_ok_and(|storage| storage.root().exists())
}

fn storage(config: &std::path::Path) -> Result<crate::module_storage::ModuleStorage> {
    crate::module_storage::ModuleStorage::open(
        config,
        MODULE,
        crate::module_storage::DEFAULT_QUOTA_BYTES,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_names_are_plain_and_bounded() {
        assert!(validate_text("hello\nthere\t!").is_ok());
        for bad in ["", "   ", "\u{1b}[31mred", "bell\u{7}", "a\u{202e}b"] {
            assert!(validate_text(bad).is_err(), "{bad:?}");
        }
        assert_eq!(clean_text("a\r\nb\u{202e}\u{7}c"), "a\nbc");
        assert_eq!(clean_text("👩‍👩‍👧 ภาษาไทย"), "👩‍👩‍👧 ภาษาไทย");
        assert!(validate_text(&"x".repeat(MAX_TEXT_BYTES)).is_ok());
        assert!(validate_text(&"x".repeat(MAX_TEXT_BYTES + 1)).is_err());
        assert_eq!(clean_name("  Friday\ngames ").unwrap(), "Friday games");
        assert!(clean_name("\u{202e} ").is_err());
    }
}
