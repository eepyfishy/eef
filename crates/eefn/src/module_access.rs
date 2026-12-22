//! How much of this PC a module's program gets (docs/MODULE-SANDBOX.md):
//! either the sandbox (crate::module_sandbox) or full access, which is
//! everything the person's own programs can do. Full access is given to one
//! module at a time by the person at this PC, who reads a warning and types
//! the module's name. The answers are kept in their own file beside the
//! config, so no settings change from another PC carries one.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE: &str = "module-access.json";
const SCHEMA: u32 = 1;
const MAX_ANSWERS: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Its own folder and what eef hands it; nothing else.
    Sandboxed,
    /// Everything the person's own programs can do.
    FullAccess,
}

/// Shown, in red, before a module gets full access. Apps show it as it is.
pub const WARNING: &str = "This module can do anything you can do on this PC. It can read your files, use your network and control eef itself. eef can't limit it. Install it only if you trust the person who made it.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Given {
    /// The version it was given to, for the record.
    version: String,
    at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answers {
    schema_version: u32,
    /// Modules with full access, by id.
    #[serde(default)]
    modules: BTreeMap<String, Given>,
    /// Python plugins with full access: the file, and the SHA-256 it had.
    #[serde(default)]
    plugins: BTreeMap<PathBuf, String>,
}
impl Default for Answers {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA,
            modules: BTreeMap::new(),
            plugins: BTreeMap::new(),
        }
    }
}

pub fn path(config: &Path) -> PathBuf {
    config.with_file_name(FILE)
}

fn load(config: &Path) -> Result<Answers> {
    let bytes = match std::fs::read(path(config)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Answers::default());
        }
        Err(error) => return Err(error).context("module access could not be read"),
    };
    let answers: Answers =
        serde_json::from_slice(&bytes).context("module access is not in a known shape")?;
    ensure!(
        answers.schema_version == SCHEMA,
        "module access version is not supported"
    );
    Ok(answers)
}

fn save(config: &Path, answers: &Answers) -> Result<()> {
    ensure!(
        answers.modules.len() + answers.plugins.len() <= MAX_ANSWERS,
        "too many modules with full access"
    );
    crate::atomic_file::write(&path(config), &serde_json::to_vec_pretty(answers)?)?;
    Ok(())
}

/// Whether the person here gave this module full access. A file that cannot
/// be read gives nothing.
pub fn given(config: &Path, module: &str) -> bool {
    load(config).is_ok_and(|answers| answers.modules.contains_key(module))
}

pub fn give(config: &Path, module: &str, version: &str) -> Result<()> {
    let mut answers = load(config)?;
    answers.modules.insert(
        module.into(),
        Given {
            version: version.into(),
            at_ms: crate::notifications::now_ms(),
        },
    );
    save(config, &answers)
}

/// Returns whether it had full access.
pub fn take(config: &Path, module: &str) -> Result<bool> {
    let mut answers = load(config)?;
    let had = answers.modules.remove(module).is_some();
    if had {
        save(config, &answers)?;
    }
    Ok(had)
}

fn plugin_hash(plugin: &Path) -> Result<String> {
    use sha2::Digest;
    let bytes =
        std::fs::read(plugin).with_context(|| format!("{} could not be read", plugin.display()))?;
    Ok(format!("{:x}", sha2::Sha256::digest(&bytes)))
}

/// Whether this Python plugin has full access, and is still the file that
/// got it.
pub fn plugin_given(config: &Path, plugin: &Path) -> bool {
    let Ok(plugin) = plugin.canonicalize() else {
        return false;
    };
    load(config).is_ok_and(|answers| {
        answers
            .plugins
            .get(&plugin)
            .is_some_and(|hash| plugin_hash(&plugin).is_ok_and(|now| now == *hash))
    })
}

pub fn give_plugin(config: &Path, plugin: &Path) -> Result<()> {
    let plugin = plugin
        .canonicalize()
        .with_context(|| format!("{} is missing", plugin.display()))?;
    let hash = plugin_hash(&plugin)?;
    let mut answers = load(config)?;
    answers.plugins.insert(plugin, hash);
    save(config, &answers)
}

/// Returns whether it had full access.
pub fn take_plugin(config: &Path, plugin: &Path) -> Result<bool> {
    let mut answers = load(config)?;
    let had = plugin
        .canonicalize()
        .is_ok_and(|plugin| answers.plugins.remove(&plugin).is_some());
    if had {
        save(config, &answers)?;
    }
    Ok(had)
}

/// Whether the person typed the name that was asked for.
pub fn typed(name: &str, answer: Option<&str>) -> Result<bool> {
    match answer {
        None => Ok(false),
        Some(answer) => {
            ensure!(
                answer.trim() == name,
                "that is not its name; type {name} exactly to give it full access"
            );
            Ok(true)
        }
    }
}

/// The answer to a request that needs full access first. Nothing changed.
pub fn question(name: &str, version: Option<&str>, description: &str) -> Value {
    json!({"schema_version":1,"report_type":"node_modules","success":false,"applied":false,
        "needs_full_access":{"name":name,"version":version,"description":description,
            "warning":WARNING,"type_to_continue":name},
        "note":format!("{name} asks for full access to this PC. Nothing was changed. The person at this PC can allow it by typing its name.")})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_access_is_given_and_taken_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        assert!(!given(&config, "someone.x"));
        give(&config, "someone.x", "1.0.0").unwrap();
        assert!(given(&config, "someone.x") && !given(&config, "someone.y"));
        assert!(take(&config, "someone.x").unwrap());
        assert!(!take(&config, "someone.x").unwrap());
        assert!(!given(&config, "someone.x"));
        for broken in ["", "{}", r#"{"schema_version":2,"modules":{}}"#] {
            std::fs::write(path(&config), broken).unwrap();
            assert!(!given(&config, "someone.x"));
            assert!(give(&config, "someone.x", "1.0.0").is_err(), "{broken}");
        }
    }

    #[test]
    fn a_changed_plugin_loses_full_access() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let plugin = dir.path().join("plugin.py");
        assert!(give_plugin(&config, &plugin).is_err());
        std::fs::write(&plugin, "one").unwrap();
        assert!(!plugin_given(&config, &plugin));
        give_plugin(&config, &plugin).unwrap();
        assert!(plugin_given(&config, &plugin));
        std::fs::write(&plugin, "two").unwrap();
        assert!(!plugin_given(&config, &plugin));
        give_plugin(&config, &plugin).unwrap();
        assert!(take_plugin(&config, &plugin).unwrap());
        assert!(!plugin_given(&config, &plugin));
    }

    #[test]
    fn only_the_exact_name_counts() {
        assert!(!typed("someone.x", None).unwrap());
        assert!(typed("someone.x", Some(" someone.x ")).unwrap());
        for wrong in ["", "yes", "someone.X", "someone.x2"] {
            assert!(typed("someone.x", Some(wrong)).is_err(), "{wrong}");
        }
    }
}
