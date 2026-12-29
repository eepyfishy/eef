//! What a module may use of this PC through its line to eefn
//! (docs/MODULE-LINK.md), beyond its own things. The module's manifest lists
//! it under `permissions`; the person at this PC says yes once. The answers
//! are kept in their own file, so no settings change from another PC carries
//! one.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const FILE: &str = "module-uses.json";
const SCHEMA: u32 = 1;
/// Ask a model on this PC.
pub const MODELS: &str = "models";
/// Show notices on this PC's screen.
pub const NOTICES: &str = "notices";
/// See how the owner's own nodes are.
pub const STATUS: &str = "status";
/// Ask the owner for work (crate::module_work). Each job still needs a yes.
pub const JOBS: &str = "jobs";
/// Change some settings here, when the person asked (crate::module_settings).
pub const SETTINGS: &str = "settings";
/// Have groups with people at other nodes, on its own page (docs/CHAT.md).
pub const GROUPS: &str = "groups";
/// Show things over this PC's screen (crate::overlays).
pub const OVERLAY: &str = "overlay";
pub const KNOWN: &[&str] = &[MODELS, NOTICES, STATUS, JOBS, SETTINGS, GROUPS, OVERLAY];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answers {
    schema_version: u32,
    modules: BTreeMap<String, BTreeSet<String>>,
}

pub fn path(config: &Path) -> PathBuf {
    config.with_file_name(FILE)
}

fn load(config: &Path) -> Result<Answers> {
    let bytes = match std::fs::read(path(config)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Answers {
                schema_version: SCHEMA,
                modules: BTreeMap::new(),
            });
        }
        Err(error) => return Err(error).context("module permissions could not be read"),
    };
    let answers: Answers =
        serde_json::from_slice(&bytes).context("module permissions are not in a known shape")?;
    ensure!(
        answers.schema_version == SCHEMA,
        "module permissions version is not supported"
    );
    Ok(answers)
}

/// What this module may use. A file that cannot be read gives nothing.
pub fn given(config: &Path, module: &str) -> BTreeSet<String> {
    load(config)
        .ok()
        .and_then(|mut answers| answers.modules.remove(module))
        .unwrap_or_default()
}

/// Returns whether anything changed.
pub fn set(config: &Path, module: &str, what: &str, yes: bool) -> Result<bool> {
    ensure!(
        KNOWN.contains(&what),
        "a module can be given: {}",
        KNOWN.join(", ")
    );
    let mut answers = load(config)?;
    let uses = answers.modules.entry(module.to_owned()).or_default();
    let changed = if yes {
        uses.insert(what.to_owned())
    } else {
        uses.remove(what)
    };
    if changed {
        answers.modules.retain(|_, uses| !uses.is_empty());
        crate::atomic_file::write(&path(config), &serde_json::to_vec_pretty(&answers)?)?;
    }
    Ok(changed)
}

/// Installed again, it asks again.
pub fn forget(config: &Path, module: &str) -> Result<()> {
    for what in given(config, module) {
        set(config, module, &what, false)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_module_has_only_what_it_was_given() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let may = |module: &str| given(&config, module).contains(MODELS);
        assert!(!may("someone.one"));
        assert!(set(&config, "someone.one", MODELS, true).unwrap());
        assert!(!set(&config, "someone.one", MODELS, true).unwrap());
        assert!(may("someone.one") && !may("someone.two"));
        assert!(set(&config, "someone.one", "everything", true).is_err());
        forget(&config, "someone.one").unwrap();
        assert!(!may("someone.one"));
        set(&config, "someone.one", MODELS, true).unwrap();
        std::fs::write(path(&config), r#"{"schema_version":2,"modules":{}}"#).unwrap();
        assert!(!may("someone.one"));
        assert!(set(&config, "someone.two", MODELS, true).is_err());
    }
}
