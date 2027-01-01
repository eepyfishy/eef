//! What a backup coordinator needs from the main one, passed on by the eef
//! node on the backup's PC (docs/BACKUP-COORDINATOR.md).
//!
//! That node is signed in to the main with its own credential, so the two
//! coordinators need no connection or key for each other. The main answers
//! only the owner's own nodes, and never with a credential.
use crate::chat::driver::{network, submit};
use crate::service::NodeService;
use anyhow::{Context, Result};
use serde_json::{Value, json};

/// The submission kind the main answers.
pub const SETUP: &str = "backup.setup";
/// A look at what the main shows, for a backup that may see it.
pub const VIEW: &str = "backup.view";
/// A step of handing the network over to that backup.
pub const HANDOVER: &str = "backup.handover";
/// Where this node's own API takes the question, from this account only.
pub const COMMAND_PATH: &str = "/api/commands/backup-setup";

/// Which coordinator asks, so that the main can list it.
#[derive(Debug, Default, serde::Deserialize)]
pub struct Command {
    #[serde(default)]
    pub coordinator_id: Option<String>,
    /// One read-only address of the main's API, instead of its setup.
    #[serde(default)]
    pub view: Option<String>,
    /// Passed on as it is: what matters in it is locked.
    #[serde(default)]
    pub handover: Option<Value>,
}

/// Where this node reaches the main now, so that the backup beside it can pass
/// others on. None when it is itself passed on.
fn main_address(service: &NodeService) -> Option<String> {
    let live = service.live.lock().unwrap_or_else(|p| p.into_inner());
    let connection = &live["connection"];
    let direct = connection["state"] == "connected"
        && connection["backup"] != true
        && connection["through_backup"] != true;
    direct.then(|| connection["address"].as_str().map(str::to_owned))?
}

/// The main's setup, and which network it is: the main's certificate, which
/// this node checks whenever it connects, so no other coordinator can claim it.
pub async fn ask(service: &NodeService, command: &Command) -> Result<Value> {
    let network = network(service).context("this node is not signed in to a main coordinator")?;
    let asks = match &command.coordinator_id {
        Some(id) => json!({"coordinator_id":id}),
        None => json!({}),
    };
    if let Some(path) = &command.view {
        let mut asks = asks;
        asks["path"] = json!(path);
        let view = submit(service, VIEW, asks).await?;
        return Ok(json!({"schema_version":1,"network":network,"view":view}));
    }
    if let Some(step) = &command.handover {
        let mut asks = asks;
        asks["handover"] = step.clone();
        let handover = submit(service, HANDOVER, asks).await?;
        return Ok(json!({"schema_version":1,"network":network,"handover":handover}));
    }
    let setup = submit(service, SETUP, asks).await?;
    anyhow::ensure!(
        self::network(service).as_ref() == Some(&network),
        "this node changed its network meanwhile"
    );
    Ok(
        json!({"schema_version":1,"network":network,"setup":setup,"main_address":main_address(service)}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_may_send_each_question() {
        for kind in [SETUP, VIEW, HANDOVER] {
            assert!(crate::submission::KINDS.contains(&kind), "{kind}");
        }
    }
}
