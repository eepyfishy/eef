//! What the main coordinator shows, on a backup that may see it
//! (docs/BACKUP-COORDINATOR.md). Off until the owner allows it at the main.
//!
//! The main decides what this is: only reading, and only what its API lists as
//! something to see (docs/api/v1/routes.json). Nothing here can change it.
use crate::node_trust::Trust;
use crate::runtime::Runtime;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::pin::Pin;
use std::sync::LazyLock;

const MAX_PATH: usize = 2048;
/// Below what one message to a node may hold, and what is read of a node's
/// answer (eefn::model_manager::bounded_json).
pub(crate) const MAX_ANSWER: usize = 3 * 1024 * 1024;
const MAY_SEE: [&str; 3] = ["see", "activity", "events"];

type Shown = Pin<Box<dyn Future<Output = Result<(u16, Value)>> + Send>>;
/// Answers one address of this coordinator's own API with its status and body.
/// The API sets it, so nothing here knows how it is served.
pub(crate) type Show = Box<dyn Fn(String) -> Shown + Send + Sync>;

static ROUTES: LazyLock<Vec<String>> = LazyLock::new(|| {
    let listed: Value = serde_json::from_str(include_str!("../../../docs/api/v1/routes.json"))
        .expect("routes.json is checked by the tests");
    listed["routes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|route| {
            route["method"] == "GET"
                && route["needs"]
                    .as_str()
                    .is_some_and(|needs| MAY_SEE.contains(&needs))
        })
        .filter_map(|route| route["path"].as_str().map(str::to_owned))
        .collect()
});

/// Whether this address, with its question, only shows something.
fn shows(address: &str) -> bool {
    let path = address.split('?').next().unwrap_or_default();
    let plain = path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/-_.:".contains(&b));
    if address.len() > MAX_PATH || !plain || path.contains("..") {
        return false;
    }
    ROUTES.iter().any(|route| {
        let (mut wants, mut has) = (route.split('/'), path.split('/'));
        loop {
            match (wants.next(), has.next()) {
                (None, None) => return true,
                (Some(want), Some(part)) if want == part => {}
                (Some(want), Some(part)) if want.starts_with('{') && !part.is_empty() => {}
                _ => return false,
            }
        }
    })
}

impl Runtime {
    /// The main's side: answer one address as its own page would see it.
    pub(crate) async fn backup_view(
        &self,
        node: &str,
        credential_transport: bool,
        payload: &Value,
    ) -> Result<Value> {
        let policy = self.node_server.authentication_policy();
        let own = credential_transport
            && matches!(policy.credentials.get(node), Some(Some(_)))
            && self.registry.node_trust().trust(node) == Trust::OwnerControlled;
        let coordinator = payload["coordinator_id"].as_str().unwrap_or_default();
        ensure!(
            own && self.backups.may_see(node, coordinator)?,
            "the main coordinator does not let this one see its network"
        );
        let path = payload["path"].as_str().unwrap_or_default();
        ensure!(shows(path), "only the main coordinator shows this");
        let show = self
            .show
            .get()
            .context("this coordinator shows nothing yet")?;
        let (status, body) = show(path.to_owned()).await?;
        Ok(json!({"status":status,"body":body}))
    }

    /// The backup's side: ask the main through the eef node on this PC.
    pub(crate) async fn see_main(&self, address: &str) -> Result<(u16, Value)> {
        ensure!(
            self.follow.load()?.is_some(),
            "this coordinator follows no main one"
        );
        ensure!(shows(address), "only the main coordinator shows this");
        let node =
            eefn::local_commands::advertised_node().context("no eef node runs on this PC")?;
        let asks = json!({"coordinator_id":self.coordinator_id,"view":address});
        let path = eefn::backup_setup::COMMAND_PATH;
        let mut answer = eefn::chat::ask_at(node, path, &asks).await?;
        let Some(status) = answer["view"]["status"].as_u64() else {
            bail!("the eef node on this PC needs an update for this")
        };
        Ok((u16::try_from(status)?, answer["view"]["body"].take()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_shows_something_can_be_asked() {
        for address in [
            "/api/status",
            "/api/commands/nodes",
            "/api/events?after_seq=0",
            "/api/jobs/9f0c",
            "/api/commands/graphs?graph=a%20b",
        ] {
            assert!(shows(address), "{address}");
        }
        for address in [
            "",
            "/",
            "/api/config",
            "/api/coordinator/takeover-copy",
            "/api/coordinator/snapshot",
            "/api/commands/credentials",
            "/api/commands/invites",
            "/api/jobs/",
            "/api/jobs/../config",
            "/api/jobs/%2e%2e",
            "//evil.example/api/status",
            "http://evil.example/api/status",
            "/api/status/x",
        ] {
            assert!(!shows(address), "{address}");
        }
    }
}
