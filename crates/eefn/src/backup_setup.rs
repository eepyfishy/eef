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
/// Where this node's own API takes the question, from this account only.
pub const COMMAND_PATH: &str = "/api/commands/backup-setup";

/// The main's setup, and which network it is: the main's certificate, which
/// this node checks whenever it connects, so no other coordinator can claim it.
pub async fn ask(service: &NodeService) -> Result<Value> {
    let network = network(service).context("this node is not signed in to a main coordinator")?;
    let setup = submit(service, SETUP, json!({})).await?;
    anyhow::ensure!(
        self::network(service).as_ref() == Some(&network),
        "this node changed its network meanwhile"
    );
    Ok(json!({"schema_version":1,"network":network,"setup":setup}))
}
