use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tokio::task::JoinHandle;

use crate::event::EventBus;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdatePolicy {
    Off,
    Prompt,
    Auto,
}

impl UpdatePolicy {
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_lowercase().as_str() {
            "off" | "disabled" => Ok(Self::Off),
            "prompt" | "notify" | "" => Ok(Self::Prompt),
            "auto" | "automatic" => Ok(Self::Auto),
            other => bail!("unknown update policy '{other}'; use off, prompt, or auto"),
        }
    }
}

/// The ID of the eef node with this ID or name. A name two nodes share names
/// neither.
pub(crate) fn named_node(devices: &serde_json::Value, wanted: &str) -> Result<String> {
    let devices = devices.as_array().map(Vec::as_slice).unwrap_or_default();
    let id = |device: &serde_json::Value| device["node_id"].as_str().map(str::to_owned);
    if devices.iter().any(|d| id(d).as_deref() == Some(wanted)) {
        return Ok(wanted.into());
    }
    let same = |d: &&serde_json::Value| {
        d["name"]
            .as_str()
            .is_some_and(|name| name.to_lowercase() == wanted.to_lowercase())
    };
    let found: Vec<_> = devices.iter().filter(same).filter_map(id).collect();
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => bail!("no eef node is called {wanted}"),
        _ => bail!("more than one eef node is called {wanted}; use its ID"),
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct UpdateState {
    pub enabled: bool,
    pub policy: String,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub feed_paused: Option<bool>,
    pub prerelease_blocked: Option<bool>,
    /// Whether this PC takes test builds too (eefn::dev_mode).
    pub dev_mode: bool,
    /// Whether the offer is a test build.
    pub test_build: bool,
    pub test_feed_error: Option<String>,
    pub installed_version: Option<String>,
    pub restart_required: bool,
    pub last_checked_ms: Option<u64>,
    pub last_error: Option<String>,
}

pub struct UpdateService {
    manifest_url: Option<String>,
    /// eef's config file, beside which dev mode is kept (eefn::dev_mode).
    config: Option<PathBuf>,
    policy: UpdatePolicy,
    interval: Duration,
    install_dir: PathBuf,
    state: RwLock<UpdateState>,
}

impl UpdateService {
    pub fn new(
        manifest_url: Option<String>,
        policy: UpdatePolicy,
        interval: Duration,
        install_dir: PathBuf,
        config: Option<PathBuf>,
    ) -> Arc<Self> {
        let manifest_url = manifest_url.filter(|value| !value.trim().is_empty());
        Arc::new(Self {
            state: RwLock::new(UpdateState {
                enabled: manifest_url.is_some() && policy != UpdatePolicy::Off,
                policy: format!("{policy:?}").to_lowercase(),
                current_version: crate::VERSION.into(),
                ..UpdateState::default()
            }),
            manifest_url,
            config,
            policy,
            interval: interval.max(Duration::from_secs(300)),
            install_dir,
        })
    }

    fn dev_mode(&self) -> bool {
        self.config.as_deref().is_some_and(eefn::dev_mode::enabled)
    }

    pub async fn state(&self) -> UpdateState {
        let mut state = self.state.read().await.clone();
        state.dev_mode = self.dev_mode();
        state.enabled |= state.dev_mode && self.policy != UpdatePolicy::Off;
        // Offline repair/rollback can select a bundle without this service.
        match eefn::updater::installed_version(&self.install_dir).and_then(|selected| {
            let restart =
                eefn::updater::restart_required(&self.install_dir, crate::VERSION, "eef")?;
            Ok((selected, restart))
        }) {
            Ok((selected, restart)) => {
                state.installed_version = selected;
                state.restart_required = restart;
            }
            Err(error) => {
                state.last_error = Some(format!("Package selection needs attention: {error}"))
            }
        }
        state
    }

    pub async fn check(&self) -> Result<eefn::updater::UpdateCheck> {
        let dev_mode = self.dev_mode();
        let url = self.manifest_url.as_deref();
        if url.is_none() && !dev_mode {
            bail!("no update.manifest_url configured")
        }
        match eefn::updater::check_followed(
            url,
            "eef",
            crate::VERSION,
            Duration::from_secs(30),
            dev_mode,
        )
        .await
        {
            Ok(check) => {
                let mut state = self.state.write().await;
                state.test_build = check.test_build;
                state.test_feed_error = check.test_feed_error.clone();
                state.latest_version = Some(check.latest_version.clone());
                state.update_available = check.update_available;
                state.feed_paused = Some(check.feed_paused);
                state.prerelease_blocked = Some(check.prerelease_blocked);
                state.last_checked_ms = Some(eefn::protocol::now_ms());
                state.last_error = None;
                Ok(check)
            }
            Err(error) => {
                let mut state = self.state.write().await;
                state.latest_version = None;
                state.update_available = false;
                state.feed_paused = None;
                state.prerelease_blocked = None;
                state.test_build = false;
                state.test_feed_error = None;
                state.last_error = Some(error.to_string());
                Err(error)
            }
        }
    }

    pub async fn apply(&self) -> Result<eefn::updater::UpdateApplied> {
        let check = self.check().await?;
        self.apply_checked(&check).await
    }

    /// Install one version by its name, whatever the feed and dev mode say.
    pub async fn apply_version(&self, version: &str) -> Result<eefn::updater::UpdateApplied> {
        let applied = eefn::updater::apply_named(
            version,
            &self.install_dir,
            Duration::from_secs(180),
            "eef",
            crate::VERSION,
        )
        .await?;
        let mut state = self.state.write().await;
        state.installed_version = Some(applied.new_version.clone());
        state.restart_required = applied.restart;
        state.update_available = false;
        Ok(applied)
    }

    async fn apply_checked(
        &self,
        check: &eefn::updater::UpdateCheck,
    ) -> Result<eefn::updater::UpdateApplied> {
        let applied = eefn::updater::apply_followed(
            self.manifest_url.as_deref(),
            &self.install_dir,
            Duration::from_secs(180),
            "eef",
            crate::VERSION,
            Some(check),
            || self.dev_mode(),
            || Ok(()),
        )
        .await?;
        let mut state = self.state.write().await;
        state.installed_version = Some(applied.new_version.clone());
        state.restart_required = applied.restart;
        state.update_available = false;
        Ok(applied)
    }

    pub fn start(self: &Arc<Self>, bus: EventBus) -> Option<JoinHandle<()>> {
        if (self.manifest_url.is_none() && !self.dev_mode()) || self.policy == UpdatePolicy::Off {
            return None;
        }
        let service = self.clone();
        Some(tokio::spawn(async move {
            loop {
                match service.check().await {
                    Ok(check) if check.update_available => {
                        bus.publish("update.available", serde_json::json!({"program": "eef", "current": check.current_version, "latest": check.latest_version, "policy": service.state.read().await.policy})).await;
                        if service.policy == UpdatePolicy::Auto {
                            match service.apply_checked(&check).await {
                                Ok(applied) => {bus.publish("update.installed", serde_json::json!({"program": "eef", "version": applied.new_version, "restart_required": true})).await; return;},
                                Err(error) => bus.publish("update.failed", serde_json::json!({"program": "eef", "error": error.to_string()})).await,
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        bus.publish(
                            "update.check_failed",
                            serde_json::json!({"program": "eef", "error": error.to_string()}),
                        )
                        .await
                    }
                }
                tokio::time::sleep(service.interval).await;
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_node_is_found_by_its_id_or_its_name() {
        let devices = json!([{"node_id":"a","name":"Desk"},{"node_id":"b","name":"Lap"},{"node_id":"c","name":"lap"}]);
        assert_eq!(named_node(&devices, "desk").unwrap(), "a");
        assert_eq!(named_node(&devices, "b").unwrap(), "b");
        assert!(named_node(&devices, "Lap").is_err());
        assert!(named_node(&devices, "Other").is_err());
    }

    #[tokio::test]
    async fn update_status_and_apply_distinguish_paused_and_prerelease_feeds() {
        let root = tempfile::tempdir().unwrap();
        let feed = root.path().join("feed.json");
        let service = UpdateService::new(
            Some(feed.to_str().unwrap().into()),
            UpdatePolicy::Prompt,
            Duration::from_secs(300),
            root.path().into(),
            None,
        );
        let save = |value: serde_json::Value| {
            std::fs::write(&feed, serde_json::to_vec(&value).unwrap()).unwrap()
        };
        let release = |version: &str| json!({"version":version,"url":"https://example.invalid/no-artifact","sha256":"0".repeat(64)});
        save(release("99.0.0"));
        let observed = service.check().await.unwrap();
        assert!(observed.update_available);
        assert!(service.state().await.update_available);
        save(release("99.0.1"));
        assert!(
            service
                .apply_checked(&observed)
                .await
                .unwrap_err()
                .to_string()
                .contains("offer changed")
        );
        save(json!({"schema_version":1,"enabled":false,"reason":"Fixture feed"}));
        assert!(
            service
                .apply()
                .await
                .unwrap_err()
                .to_string()
                .contains("paused")
        );
        let paused = service.state().await;
        assert_eq!(paused.feed_paused, Some(true));
        assert!(!paused.update_available);
        save(release("99.0.0-alpha.1"));
        assert!(
            service
                .apply()
                .await
                .unwrap_err()
                .to_string()
                .contains("offers a prerelease")
        );
        let blocked = service.state().await;
        assert_eq!(blocked.feed_paused, Some(false));
        assert_eq!(blocked.prerelease_blocked, Some(true));
        assert!(!blocked.update_available);
        save(json!({}));
        assert!(service.check().await.is_err());
        let failed = service.state().await;
        assert_eq!(failed.latest_version, None);
        assert_eq!(failed.feed_paused, None);
        assert_eq!(failed.prerelease_blocked, None);
        assert!(!failed.update_available);
        assert!(!root.path().join("versions").exists());
    }
}
