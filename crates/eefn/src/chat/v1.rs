//! The plain-text history of 0.5 test builds up to test.7, read once and
//! moved into the encrypted store.
use anyhow::Result;
use serde::Deserialize;

pub const HISTORY_FILE: &str = "history.json";

#[derive(Deserialize)]
pub struct Message {
    pub id: String,
    pub at_ms: u64,
    pub from_node: String,
    pub from_name: String,
    #[serde(default)]
    pub to: Option<String>,
    pub text: String,
}

pub fn read(storage: &crate::module_storage::ModuleStorage) -> Result<Option<Vec<Message>>> {
    Ok(storage
        .read(HISTORY_FILE)?
        .map(|bytes| serde_json::from_slice(&bytes).unwrap_or_default()))
}
