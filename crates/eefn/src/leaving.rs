//! A node says before it goes, so that nobody takes a restart for a fault.
//!
//! It asks for nothing and grants nothing: the coordinator shows it until the
//! node is back (docs/EVENTS.md). An older coordinator refuses the message,
//! which changes nothing.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};

pub const LEAVING: &str = "node.leaving";
/// The other way round: the coordinator is about to stop or restart.
pub const COORDINATOR: &str = "coordinator_leaving";
/// The longest warning Windows gives before a restart.
const MAX_IN_S: u32 = 3600;
/// A restart does not wait longer than this for its announcement.
const PATIENCE: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// eefn starts again.
    Restart,
    /// eefn starts again as another version.
    Update,
    /// eefn was closed.
    Stop,
    /// The whole computer restarts.
    Computer,
    /// Windows is shutting down or restarting, or the person signs out; it does
    /// not say which.
    Windows,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Leaving {
    pub why: Why,
    /// Seconds until then, 0 for now.
    #[serde(default)]
    pub in_s: u32,
}

impl Leaving {
    pub fn validate(&self) -> Result<()> {
        if self.in_s > MAX_IN_S {
            bail!("a restart is announced an hour ahead at most")
        }
        Ok(())
    }
}

/// What the tray may say for this node when Windows ends the session, which
/// eefn itself is not told.
pub fn session_ends(mailbox: &Arc<crate::submission::SubmissionMailbox>) {
    let mailbox = mailbox.clone();
    tokio::spawn(async move { tell(&mailbox, Why::Windows, 0).await });
}

/// Tell the coordinator, if there is one now. Never fails and never holds a
/// restart up.
pub async fn tell(mailbox: &Arc<crate::submission::SubmissionMailbox>, why: Why, in_s: u32) {
    let Ok(leaving) = serde_json::to_value(Leaving { why, in_s }) else {
        return;
    };
    let told = tokio::time::timeout(PATIENCE, mailbox.request(LEAVING, leaving)).await;
    if !matches!(told, Ok(Ok(_))) {
        tracing::debug!("the coordinator did not hear that this node goes");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_reason_and_a_time_are_said() {
        let read = |value| serde_json::from_value::<Leaving>(value);
        let soon = read(json!({"why": "computer", "in_s": 60})).unwrap();
        assert_eq!((soon.why, soon.in_s), (Why::Computer, 60));
        soon.validate().unwrap();
        assert_eq!(read(json!({"why": "update"})).unwrap().in_s, 0);
        assert!(read(json!({"why": "restart", "text": "hello"})).is_err());
        assert!(read(json!({"why": "bored"})).is_err());
        assert!(
            read(json!({"why": "stop", "in_s": 3601}))
                .unwrap()
                .validate()
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_node_without_a_coordinator_goes_at_once() {
        let started = std::time::Instant::now();
        tell(&Arc::default(), Why::Restart, 0).await;
        assert!(started.elapsed() < PATIENCE);
    }
}
