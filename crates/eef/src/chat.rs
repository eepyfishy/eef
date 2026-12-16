//! The coordinator's side of node chat (docs/CHAT.md): it stamps each post
//! with its authenticated sender, keeps a bounded journal, and forwards it
//! to the eef nodes it is for over their sessions. A PC that is offline
//! gets what it missed from the journal when it reconnects.
use anyhow::Result;
use eefn::chat::{Message, Post};
use std::path::PathBuf;
use std::sync::Mutex;

/// Messages kept in the coordinator's journal.
pub const MAX_JOURNAL: usize = 500;
/// And none older than this.
pub const MAX_AGE_MS: u64 = 7 * 24 * 3600 * 1000;

pub struct ChatLog {
    path: PathBuf,
    messages: Mutex<Vec<Message>>,
}

impl ChatLog {
    pub fn open(path: PathBuf) -> Self {
        let messages = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<Message>>(&bytes).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|m| m.validate().is_ok())
            .collect();
        Self {
            path,
            messages: Mutex::new(messages),
        }
    }

    /// Record a post from `from_node` (named `from_name`) at `now_ms`.
    pub fn post(
        &self,
        from_node: &str,
        from_name: &str,
        post: Post,
        now_ms: u64,
    ) -> Result<Message> {
        post.validate()?;
        let message = Message {
            schema_version: 1,
            id: uuid::Uuid::new_v4().to_string(),
            at_ms: now_ms,
            from_node: from_node.into(),
            from_name: from_name.chars().take(128).collect(),
            to: post.to,
            text: post.text,
        };
        message.validate()?;
        let mut messages = self.messages.lock().expect("chat log");
        messages.push(message.clone());
        let cutoff = now_ms.saturating_sub(MAX_AGE_MS);
        messages.retain(|m| m.at_ms >= cutoff);
        let excess = messages.len().saturating_sub(MAX_JOURNAL);
        messages.drain(..excess);
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        eefn::atomic_file::write(&self.path, &serde_json::to_vec(&*messages)?)?;
        Ok(message)
    }

    /// The newest `limit` messages, oldest first; with `node`, only those that
    /// eef node sees (the channel and its own direct messages).
    pub fn list(&self, node: Option<&str>, limit: usize) -> Vec<Message> {
        let messages = self.messages.lock().expect("chat log");
        let seen: Vec<&Message> = messages
            .iter()
            .filter(|m| node.is_none_or(|n| visible_to(m, n)))
            .collect();
        let skip = seen.len().saturating_sub(limit);
        seen.into_iter().skip(skip).cloned().collect()
    }
}

/// The network channel reaches everyone; a direct message only its two ends.
pub fn visible_to(message: &Message, node: &str) -> bool {
    message.to.as_deref().is_none_or(|to| to == node) || message.from_node == node
}

/// Whether to deliver to `node`: everyone who sees it except the sender.
pub fn deliver_to(message: &Message, node: &str) -> bool {
    node != message.from_node && visible_to(message, node)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(text: &str, to: Option<&str>) -> Post {
        Post {
            text: text.into(),
            to: to.map(str::to_owned),
        }
    }

    #[test]
    fn posts_are_stamped_kept_and_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data/chat.json");
        let log = ChatLog::open(path.clone());
        let a = log
            .post("gigabyte", "Gigabyte", post("hi all", None), 10)
            .unwrap();
        let b = log
            .post("ideapad", "IdeaPad", post("psst", Some("gigabyte")), 11)
            .unwrap();
        assert_eq!(a.from_node, "gigabyte");
        assert!(log.post("x", "X", post("", None), 12).is_err());
        let reopened = ChatLog::open(path);
        assert_eq!(reopened.list(None, 10), vec![a.clone(), b.clone()]);
        assert_eq!(
            reopened.list(Some("third"), 10),
            vec![a.clone()],
            "no one else's DMs"
        );
        assert_eq!(reopened.list(None, 1), vec![b.clone()]);
        assert!(deliver_to(&a, "ideapad") && !deliver_to(&a, "gigabyte"));
        assert!(deliver_to(&b, "gigabyte") && !deliver_to(&b, "third"));
    }

    #[test]
    fn the_journal_is_bounded_by_count_and_age() {
        let dir = tempfile::tempdir().unwrap();
        let log = ChatLog::open(dir.path().join("chat.json"));
        log.post("a", "A", post("old", None), 1).unwrap();
        for n in 0..MAX_JOURNAL {
            log.post("a", "A", post("new", None), MAX_AGE_MS + 10 + n as u64)
                .unwrap();
        }
        let kept = log.list(None, usize::MAX);
        assert_eq!(kept.len(), MAX_JOURNAL);
        assert!(kept.iter().all(|m| m.text == "new"));
    }
}
