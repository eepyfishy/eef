use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

const DEFAULT_YAML: &str = include_str!("../../../config/default_identity.yaml");

#[derive(Clone, Debug)]
pub struct Config {
    value: Arc<Value>,
    source: Option<Arc<PathBuf>>,
    edit_lock: Arc<Mutex<()>>,
    // Advances before every saved-settings write. Held only around one already
    // journal-locked approval insert, never across a journal or file wait.
    saves: Arc<Mutex<u64>>,
    changes: tokio::sync::watch::Sender<u64>,
}

#[cfg(test)]
mod change_observation_tests {
    use super::*;
    #[test]
    fn only_successful_saved_changes_wake_observers_and_never_apply_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("owner.json");
        std::fs::write(&path, b"{}").unwrap();
        let config = Config::load(Some(&path)).unwrap();
        let clone = config.clone();
        let mut changes = config.changes();
        assert!(!changes.has_changed().unwrap());
        config.edit_for_restart(|_| Ok(((), false))).unwrap();
        assert!(!changes.has_changed().unwrap());
        assert!(
            config
                .edit_for_restart::<()>(|_| anyhow::bail!("Refused edit"))
                .is_err()
        );
        assert!(!changes.has_changed().unwrap());
        assert!(
            config
                .edit_for_restart(|saved| {
                    saved["node"]["port"] = json!(0);
                    Ok(((), true))
                })
                .is_err()
        );
        assert!(!changes.has_changed().unwrap());
        let original = config.string("identity.name", "");
        clone
            .edit_for_restart(|saved| {
                saved["identity"]["name"] = json!("New saved name");
                Ok(((), true))
            })
            .unwrap();
        assert!(changes.has_changed().unwrap());
        let version = *changes.borrow_and_update();
        assert_eq!(config.string("identity.name", ""), original);
        let mut next = Config::load(Some(&path)).unwrap().as_value();
        next["identity"]["name"] = json!("Another saved name");
        config.save_for_restart(&next).unwrap();
        assert!(changes.has_changed().unwrap());
        assert_ne!(*changes.borrow_and_update(), version);
    }
}

impl Config {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let defaults: Value = serde_yml::from_str(DEFAULT_YAML)?;
        let source = path.map(|path| {
            path.canonicalize().unwrap_or_else(|_| {
                std::env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join(path)
            })
        });
        let value = if let Some(path) = path.filter(|path| path.is_file()) {
            let loaded: Value = serde_yml::from_slice(&std::fs::read(path)?)
                .with_context(|| format!("parse config {}", path.display()))?;
            if !loaded.is_object() {
                bail!("config must contain a YAML mapping")
            }
            deep_merge(defaults, loaded)
        } else {
            defaults
        };
        validate_ui_preference(&value)?;
        crate::setup_model_check::validate_settings(value.get("setup_model_checks"))?;
        crate::scheduling::SchedulingPolicy::parse(value.get("scheduling"))?;
        crate::model_roles::ModelRoles::parse(value.get("model_roles"))?;
        eefn::authentication::AuthenticationPolicy::parse(value.pointer("/node/authentication"))?;
        Ok(Self {
            value: Arc::new(value),
            source: source.map(Arc::new),
            edit_lock: Arc::new(Mutex::new(())),
            saves: Arc::new(Mutex::new(0)),
            changes: tokio::sync::watch::channel(0).0,
        })
    }

    pub fn get(&self, path: &str) -> Option<&Value> {
        let mut value = self.value.as_ref();
        for part in path.split('.') {
            value = value.get(part)?;
        }
        Some(value)
    }

    /// A wake-up hint only; callers must reread settings under the existing fence.
    pub(crate) fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    pub fn string(&self, path: &str, default: &str) -> String {
        self.get(path)
            .and_then(Value::as_str)
            .unwrap_or(default)
            .into()
    }

    pub fn u64(&self, path: &str, default: u64) -> u64 {
        self.get(path).and_then(Value::as_u64).unwrap_or(default)
    }

    pub fn bool(&self, path: &str, default: bool) -> bool {
        self.get(path).and_then(Value::as_bool).unwrap_or(default)
    }

    pub fn strings(&self, path: &str) -> Vec<String> {
        self.get(path)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    }

    pub fn object(&self, path: &str) -> Map<String, Value> {
        self.get(path)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }

    pub fn as_value(&self) -> Value {
        self.value.as_ref().clone()
    }

    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref().map(PathBuf::as_path)
    }

    pub fn save_for_restart(&self, value: &Value) -> Result<()> {
        let _guard = self
            .edit_lock
            .lock()
            .map_err(|_| anyhow::anyhow!("configuration lock unavailable"))?;
        self.save_unlocked(value)
    }

    /// Serialize read/modify/save using saved settings, not the startup snapshot.
    pub fn edit_for_restart<T>(
        &self,
        edit: impl FnOnce(&mut Value) -> Result<(T, bool)>,
    ) -> Result<T> {
        let _guard = self
            .edit_lock
            .lock()
            .map_err(|_| anyhow::anyhow!("configuration lock unavailable"))?;
        let path = self
            .source()
            .context("no configuration path was supplied at startup")?;
        if !path.is_file() {
            bail!("saved configuration is missing; refusing to replace it with defaults")
        }
        let mut value = Self::load(Some(path))?.as_value();
        let (result, changed) = edit(&mut value)?;
        if changed {
            self.save_unlocked(&value)?;
        }
        Ok(result)
    }

    /// Saved settings and the save generation they were read under. The edit
    /// fence is released on return, before the caller waits for the journal.
    pub(crate) fn saved_with_generation(&self) -> Result<(Value, u64)> {
        self.edit_for_restart(|saved| Ok(((saved.clone(), self.save_generation()?), false)))
    }

    fn save_generation(&self) -> Result<u64> {
        Ok(*self
            .saves
            .lock()
            .map_err(|_| anyhow::anyhow!("configuration save fence unavailable"))?)
    }

    /// Run `write` only if no saved-settings write began since `generation`.
    /// A concurrent save waits for this one call, not for journal contention.
    pub(crate) fn unchanged_since<T>(
        &self,
        generation: u64,
        write: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let saves = self
            .saves
            .lock()
            .map_err(|_| anyhow::anyhow!("configuration save fence unavailable"))?;
        if *saves != generation {
            bail!(
                "Saved coordinator settings changed during this interpreter checkpoint; inspect before trying again"
            )
        }
        let result = write();
        drop(saves);
        result
    }

    fn save_unlocked(&self, value: &Value) -> Result<()> {
        if !value.is_object() {
            bail!("configuration must be a JSON/YAML object")
        }
        crate::discovery::DiscoveryPolicy::parse(value.get("discovery"))?;
        crate::scheduling::SchedulingPolicy::parse(value.get("scheduling"))?;
        crate::model_roles::ModelRoles::parse(value.get("model_roles"))?;
        validate_ui_preference(value)?;
        crate::setup_model_check::validate_settings(value.get("setup_model_checks"))?;
        eefn::authentication::AuthenticationPolicy::parse(value.pointer("/node/authentication"))?;
        for section in [
            "web", "node", "models", "update", "python", "identity", "jobs",
        ] {
            if value.get(section).is_some_and(|v| !v.is_object()) {
                bail!("{section} settings must be an object")
            }
        }
        for (key, minimum) in [("max_count", 1), ("max_bytes", 1024)] {
            if value
                .pointer(&format!("/jobs/{key}"))
                .is_some_and(|v| !v.as_u64().is_some_and(|n| n >= minimum))
            {
                bail!("jobs.{key} must be a whole number of at least {minimum}")
            }
        }
        for section in ["web", "node"] {
            if let Some(port) = value.pointer(&format!("/{section}/port")) {
                if !port.as_u64().is_some_and(|p| p > 0 && p <= 65535) {
                    bail!("{section} port must be between 1 and 65535")
                }
            }
        }
        if let Some(policy) = value.pointer("/update/policy") {
            crate::update::UpdatePolicy::parse(
                policy.as_str().context("Update preference must be text")?,
            )?;
        }
        let path = self
            .source()
            .context("no configuration path was supplied at startup")?;
        {
            // Advance before writing: a failed save may only cause a refusal.
            let mut saves = self
                .saves
                .lock()
                .map_err(|_| anyhow::anyhow!("configuration save fence unavailable"))?;
            *saves = saves.wrapping_add(1);
        }
        let bytes = serde_yml::to_string(value)?;
        if path.is_file() {
            eefn::atomic_file::copy(path, &path.with_extension("yaml.bak"))?;
        }
        eefn::atomic_file::write(path, bytes.as_bytes())?;
        self.changes
            .send_modify(|revision| *revision = revision.wrapping_add(1));
        Ok(())
    }
}

fn deep_merge(mut base: Value, overlay: Value) -> Value {
    match (&mut base, overlay) {
        (Value::Object(base), Value::Object(overlay)) => {
            for (key, value) in overlay {
                let old = base.remove(&key).unwrap_or(Value::Null);
                base.insert(key, deep_merge(old, value));
            }
            Value::Object(base.clone())
        }
        (_, overlay) => overlay,
    }
}

pub fn embedded_defaults_for_test() -> Value {
    json!({"identity": {"name": "eef"}})
}

fn validate_ui_preference(value: &Value) -> Result<()> {
    if value
        .pointer("/web/ui_enabled")
        .is_some_and(|value| !value.is_boolean())
    {
        bail!("web.ui_enabled must be true or false")
    }
    Ok(())
}

#[test]
fn browser_preference_is_explicit_boolean_and_legacy_default_is_preserved() {
    assert!(validate_ui_preference(&json!({})).is_ok());
    assert!(validate_ui_preference(&json!({"web":{"ui_enabled":false}})).is_ok());
    assert!(validate_ui_preference(&json!({"web":{"ui_enabled":"false"}})).is_err());
    assert!(validate_ui_preference(&json!({"web":{"ui_enabled":null}})).is_err());
}

#[cfg(test)]
mod tests {
    #[test]
    fn atomic_settings_coordinator_preserves_preexisting_next_sibling() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eef.yaml");
        std::fs::write(&path, "identity:\n  name: Original\n").unwrap();
        let config = super::Config::load(Some(&path)).unwrap();
        let sibling = path.with_file_name("eef.yaml.next");
        let unrelated = b"Existing sibling; not owned by this write";
        std::fs::write(&sibling, unrelated).unwrap();
        let mut value = config.as_value();
        value["identity"]["name"] = serde_json::json!("New name");
        config.save_for_restart(&value).unwrap();
        assert_eq!(std::fs::read(sibling).unwrap(), unrelated);
    }

    #[cfg(windows)]
    #[test]
    fn atomic_settings_coordinator_refuses_delete_locked_target_without_copy_overwrite() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eef.yaml");
        std::fs::write(&path, "identity:\n  name: Original\n").unwrap();
        let config = super::Config::load(Some(&path)).unwrap();
        let before = std::fs::read(&path).unwrap();
        let _guard = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&path)
            .unwrap();
        let mut value = config.as_value();
        value["identity"]["name"] = serde_json::json!("Must not be published");
        assert!(config.save_for_restart(&value).is_err());
        assert_eq!(std::fs::read(path).unwrap(), before);
    }
    use super::*;

    #[test]
    fn default_and_dotted_access() {
        let config = Config::load(None).unwrap();
        assert_eq!(config.string("identity.name", ""), "eef");
        assert_eq!(config.string("missing", "fallback"), "fallback");
    }

    #[test]
    fn saved_job_limits_are_validated_without_changing_applied_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eef.yaml");
        let applied = Config::load(Some(&path)).unwrap();
        let mut value = applied.as_value();
        value["jobs"] = json!({"max_count":250,"max_bytes":32*1024*1024});
        applied.save_for_restart(&value).unwrap();
        assert_eq!(applied.u64("jobs.max_count", 0), 500);
        assert_eq!(
            Config::load(Some(&path)).unwrap().u64("jobs.max_count", 0),
            250
        );
        let saved = std::fs::read(&path).unwrap();
        for invalid in [
            json!({"max_count":0}),
            json!({"max_bytes":1023}),
            json!({"max_count":2.5}),
            json!({"max_bytes":"1048576"}),
            Value::Null,
        ] {
            value["jobs"] = invalid;
            assert!(applied.save_for_restart(&value).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), saved);
        }
    }
}
