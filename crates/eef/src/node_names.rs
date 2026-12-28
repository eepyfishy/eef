//! Display names the owner gives eef nodes on the coordinator
//! (`data/node-names.json`). They are shown wherever the coordinator lists
//! eef nodes, at once and without asking the PC anything: the eef node keeps
//! its own name, reported beside it as `node_name`. Clearing one shows the
//! eef node's own name again.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const MAX_NAMES: usize = 1024;
pub const MAX_NAME_CHARS: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Names {
    pub schema_version: u32,
    #[serde(default)]
    pub names: BTreeMap<String, String>,
}

/// A change from `eef nodes rename` or the API: a name, or none to clear.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rename {
    pub node_id: String,
    #[serde(default)]
    pub name: Option<String>,
}

fn check_node(node: &str) -> Result<()> {
    ensure!(
        !node.is_empty() && node.len() <= 128 && !node.chars().any(char::is_control),
        "invalid eef node id"
    );
    Ok(())
}

/// The name as it will be kept: trimmed, 1 to 64 characters, no control
/// characters.
pub fn clean(name: &str) -> Result<String> {
    let name = name.trim();
    ensure!(
        !name.is_empty()
            && name.chars().count() <= MAX_NAME_CHARS
            && !name.chars().any(char::is_control),
        "names are 1 to {MAX_NAME_CHARS} characters"
    );
    Ok(name.to_owned())
}

impl Names {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.schema_version == 1, "unknown node names file");
        ensure!(self.names.len() <= MAX_NAMES, "at most {MAX_NAMES} names");
        for (node, name) in &self.names {
            check_node(node)?;
            ensure!(clean(name)? == *name, "names are kept trimmed");
        }
        Ok(())
    }
}

pub struct Store {
    path: PathBuf,
    lock: std::sync::Mutex<()>,
}

impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: std::sync::Mutex::new(()),
        }
    }

    fn read(&self) -> Result<Names> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let names: Names = serde_json::from_slice(&bytes)?;
                names.validate()?;
                Ok(names)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Names {
                schema_version: 1,
                ..Names::default()
            }),
            Err(error) => Err(error.into()),
        }
    }

    pub fn load(&self) -> Result<Names> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        self.read()
    }

    /// The main coordinator's, on a backup (crate::follow_main). Says whether that changed anything.
    pub fn replace(&self, new: &Names) -> Result<bool> {
        new.validate()?;
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        if self.read().is_ok_and(|saved| saved == *new) {
            return Ok(false);
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        eefn::atomic_file::write(&self.path, &serde_json::to_vec_pretty(new)?)?;
        Ok(true)
    }

    /// Set or clear one name; returns the cleaned name and all names.
    pub fn rename(&self, rename: &Rename) -> Result<(Option<String>, Names)> {
        check_node(&rename.node_id)?;
        let name = rename.name.as_deref().map(clean).transpose()?;
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut names = self.read()?;
        match &name {
            Some(name) => {
                names.names.insert(rename.node_id.clone(), name.clone());
            }
            None => {
                names.names.remove(&rename.node_id);
            }
        }
        names.validate()?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        eefn::atomic_file::write(&self.path, &serde_json::to_vec_pretty(&names)?)?;
        Ok((name, names))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_kept_cleaned_and_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("data").join("node-names.json"));
        assert!(store.load().unwrap().names.is_empty());
        let rename = |node: &str, name: Option<&str>| {
            store.rename(&Rename {
                node_id: node.into(),
                name: name.map(str::to_owned),
            })
        };
        let (name, names) = rename("pc-1", Some("  Gaming PC  ")).unwrap();
        assert_eq!(name.as_deref(), Some("Gaming PC"));
        assert_eq!(names.names["pc-1"], "Gaming PC");
        assert_eq!(store.load().unwrap().names["pc-1"], "Gaming PC");
        let long = "x".repeat(MAX_NAME_CHARS + 1);
        for bad in ["", "   ", "a\nb", long.as_str()] {
            assert!(rename("pc-1", Some(bad)).is_err(), "{bad:?}");
        }
        assert!(rename("", Some("Name")).is_err());
        let (name, names) = rename("pc-1", None).unwrap();
        assert_eq!(name, None);
        assert!(names.names.is_empty());
        // Clearing a name that was never set is fine.
        assert!(rename("pc-2", None).is_ok());
    }
}
