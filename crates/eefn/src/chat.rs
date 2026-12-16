//! Node chat (docs/CHAT.md): plain text between the people at the PCs of one
//! eef network. Messages travel over the eef nodes' existing authenticated
//! sessions through the coordinator; nothing new listens. Text is only ever
//! shown as text. An eef node takes part only while the owner has enabled
//! the `eef.chat` module, and keeps its history in that module's storage.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

pub const MODULE: &str = "eef.chat";
pub const MAX_TEXT_BYTES: usize = 4096;
/// Messages kept in one PC's history; older ones drop off.
pub const MAX_HISTORY: usize = 1000;
const HISTORY_FILE: &str = "history.json";

/// A chat message as the coordinator relays it. The sender fields are set by
/// the coordinator from the authenticated session, never by the sender.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub schema_version: u32,
    pub id: String,
    pub at_ms: u64,
    pub from_node: String,
    pub from_name: String,
    /// A direct message to one eef node; none for the network channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub text: String,
}

/// What a sender may choose: the text and, for a direct message, the
/// recipient.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Post {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

/// Plain text of 1 to 4096 bytes, no control characters but line breaks
/// and tabs.
pub fn validate_text(text: &str) -> Result<()> {
    if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
        bail!("a chat message is 1 to {MAX_TEXT_BYTES} bytes of text")
    }
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        bail!("a chat message cannot hold control characters")
    }
    Ok(())
}

impl Post {
    pub fn validate(&self) -> Result<()> {
        validate_text(&self.text)?;
        if let Some(to) = &self.to {
            crate::network::validate_remote_node_id(to)?;
        }
        Ok(())
    }
}

impl Message {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1
            || uuid::Uuid::parse_str(&self.id).is_err()
            || self.from_name.len() > 128
        {
            bail!("not a chat message")
        }
        crate::network::validate_node_id(&self.from_node)?;
        Post {
            text: self.text.clone(),
            to: self.to.clone(),
        }
        .validate()
    }
}

/// This PC's chat history, in the eef.chat module's storage.
pub struct History {
    storage: crate::module_storage::ModuleStorage,
}

impl History {
    pub fn open(config: &std::path::Path) -> Result<Self> {
        Ok(Self {
            storage: crate::module_storage::ModuleStorage::open(
                config,
                MODULE,
                crate::module_storage::DEFAULT_QUOTA_BYTES,
            )?,
        })
    }

    pub fn list(&self) -> Result<Vec<Message>> {
        Ok(match self.storage.read(HISTORY_FILE)? {
            Some(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            None => Vec::new(),
        })
    }

    /// Keep a message once (by id), dropping the oldest past the limit.
    pub fn add(&self, message: &Message) -> Result<bool> {
        message.validate()?;
        let mut messages = self.list()?;
        if messages.iter().any(|m| m.id == message.id) {
            return Ok(false);
        }
        messages.push(message.clone());
        let excess = messages.len().saturating_sub(MAX_HISTORY);
        messages.drain(..excess);
        self.storage
            .write(HISTORY_FILE, &serde_json::to_vec(&messages)?)?;
        Ok(true)
    }
}

/// Whether the owner has enabled eef.chat on the eef node with this config.
pub fn enabled(config: &std::path::Path) -> bool {
    crate::modules::State::load(&crate::modules::State::path_for(config))
        .is_ok_and(|state| state.modules.get(MODULE).is_some_and(|m| m.enabled))
}

/// The notice shown for a received message: who sent it and the text,
/// which pages like subtitles when long.
pub fn notice(message: &Message) -> crate::notifications::Action {
    let title = if message.to.is_some() {
        format!("{} (to you)", message.from_name)
    } else {
        message.from_name.clone()
    };
    crate::notifications::Action::Send {
        title: title.chars().take(120).collect(),
        body: Some(notice_body(&message.text)),
        needs_response: false,
        remind_every: None,
        max_reminders: None,
        sound: None,
        media: None,
    }
}

/// The text, cut to fit a notice, and where to reply.
fn notice_body(text: &str) -> String {
    const HINT: &str = "\n\nReply: eef tray menu, Chat";
    const ROOM: usize = 3900;
    let mut body = String::new();
    for c in text.chars() {
        if body.len() + c.len_utf8() > ROOM {
            body.push('…');
            break;
        }
        body.push(c);
    }
    body + HINT
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &str) -> Message {
        Message {
            schema_version: 1,
            id: uuid::Uuid::new_v4().to_string(),
            at_ms: 1,
            from_node: "gigabyte".into(),
            from_name: "Gigabyte".into(),
            to: None,
            text: text.into(),
        }
    }

    #[test]
    fn text_is_plain_and_bounded() {
        assert!(validate_text("hello\nthere\t!").is_ok());
        for bad in ["", "   ", "\u{1b}[31mred", "bell\u{7}"] {
            assert!(validate_text(bad).is_err(), "{bad:?}");
        }
        assert!(validate_text(&"x".repeat(MAX_TEXT_BYTES)).is_ok());
        assert!(validate_text(&"x".repeat(MAX_TEXT_BYTES + 1)).is_err());
        assert!(
            Post {
                text: "hi".into(),
                to: Some("*".into())
            }
            .validate()
            .is_err()
        );
        let forged = serde_json::json!({"text":"hi","from_node":"other"});
        assert!(
            serde_json::from_value::<Post>(forged).is_err(),
            "no sender field"
        );
    }

    #[test]
    fn history_keeps_each_message_once_and_stays_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        assert!(!enabled(&config));
        let history = History::open(&config).unwrap();
        let first = message("hello");
        assert!(history.add(&first).unwrap());
        assert!(!history.add(&first).unwrap(), "same id twice");
        for n in 0..MAX_HISTORY {
            history.add(&message(&format!("m{n}"))).unwrap();
        }
        let kept = history.list().unwrap();
        assert_eq!(kept.len(), MAX_HISTORY);
        assert!(kept.iter().all(|m| m.id != first.id), "oldest dropped");
        let mut bad = message("x");
        bad.id = "not-a-uuid".into();
        assert!(history.add(&bad).is_err());
    }

    #[test]
    fn notices_name_the_sender_and_mark_direct_messages() {
        let mut direct = message("psst");
        direct.to = Some("ideapad".into());
        let crate::notifications::Action::Send { title, body, .. } = notice(&direct) else {
            panic!()
        };
        assert_eq!(title, "Gigabyte (to you)");
        assert!(body.as_deref().unwrap().starts_with("psst\n\nReply:"));
        let long = notice(&message(&"é".repeat(2048)));
        let crate::notifications::Action::Send { body, .. } = long else {
            panic!()
        };
        assert!(body.unwrap().len() <= 4000, "fits a notice");
    }
}
