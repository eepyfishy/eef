//! Discovery of this config's actual local API, separate from pending settings.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::Read,
    net::SocketAddr,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    schema_version: u32,
    node_id: String,
    address: SocketAddr,
}
fn marker(config: &Path) -> Result<PathBuf> {
    let name = config
        .file_name()
        .and_then(|s| s.to_str())
        .context("configuration file name is required")?;
    Ok(config.with_file_name(format!("{name}.api.json")))
}
pub fn publish(config: &Path, node_id: &str, address: SocketAddr) -> Result<()> {
    let path = marker(config)?;
    let next = path.with_extension("json.next");
    let bytes = serde_json::to_vec(&Endpoint {
        schema_version: 1,
        node_id: node_id.into(),
        address,
    })?;
    std::fs::write(&next, &bytes)?;
    std::fs::rename(&next, &path).or_else(|_| {
        std::fs::copy(&next, &path)?;
        std::fs::remove_file(&next)
    })?;
    Ok(())
}

/// Caller first checks the config's instance lock. Offline commands ignore markers.
pub fn endpoint(
    config: &Path,
    node_id: &str,
    fallback_host: &str,
    fallback_port: u16,
    fallback_enabled: bool,
) -> Result<SocketAddr> {
    let path = marker(config)?;
    let address = match std::fs::File::open(&path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(4097).read_to_end(&mut bytes)?;
            if bytes.len() > 4096 {
                bail!("local API discovery exceeds bounds")
            }
            let endpoint: Endpoint =
                serde_json::from_slice(&bytes).context("local API discovery is invalid")?;
            if endpoint.schema_version != 1 || endpoint.node_id != node_id {
                bail!("local API discovery does not match this node")
            }
            endpoint.address
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if !fallback_enabled {
                bail!("The node's local API is disabled; stop it before editing offline")
            }
            SocketAddr::new(
                fallback_host
                    .parse()
                    .context("local API host must be an IP address")?,
                fallback_port,
            )
        }
        Err(error) => return Err(error.into()),
    };
    if !address.ip().is_loopback() || address.port() == 0 {
        bail!("commands require a loopback local API with a nonzero port")
    }
    Ok(address)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestartRequest {
    pub schema_version: u32,
    pub expected_node_id: String,
    pub expected_runtime_id: Option<String>,
}

pub fn parse_runtime_id(raw: &str) -> Option<uuid::Uuid> {
    uuid::Uuid::parse_str(raw)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == raw)
}

pub fn observed_runtime_id(value: &Value, node_id: &str) -> Result<uuid::Uuid> {
    if value["success"] != true || value["node_id"] != node_id {
        bail!("diagnostics do not match this node")
    }
    value["runtime_id"]
        .as_str()
        .and_then(parse_runtime_id)
        .ok_or_else(|| anyhow::anyhow!("node requires runtime-aware diagnostics"))
}

pub fn restart_acknowledged(value: &Value, request: &RestartRequest) -> bool {
    request.expected_runtime_id.is_some()
        && value["schema_version"] == 1
        && value["success"] == true
        && value["restarting"] == true
        && value["restart_requested"] == true
        && value["completed"] == false
        && value["node_id"] == request.expected_node_id
        && value["previous_runtime_id"] == serde_json::json!(request.expected_runtime_id)
}

/// Same-user discovery metadata only. This never carries a pairing secret and
/// never proves that the advertised process is still running or trusted.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerCoordinator {
    pub schema_version: u32,
    pub owner_address: SocketAddr,
    pub node_address: SocketAddr,
    pub runtime_id: String,
}
impl OwnerCoordinator {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1
            || [self.owner_address, self.node_address]
                .iter()
                .any(|address| !address.ip().is_loopback() || address.port() == 0)
            || uuid::Uuid::parse_str(&self.runtime_id)
                .map_or(true, |id| id.is_nil() || id.to_string() != self.runtime_id)
        {
            bail!("invalid local coordinator advertisement")
        }
        Ok(())
    }
}
pub fn owner_coordinator_path() -> Option<PathBuf> {
    crate::setup::discovery_path().map(|path| path.with_file_name("owner-eef.json"))
}
pub fn publish_owner_coordinator(value: &OwnerCoordinator) -> Result<()> {
    value.validate()?;
    if let Some(path) = owner_coordinator_path() {
        crate::setup::write_json(&path, &serde_json::to_value(value)?)?;
    }
    Ok(())
}
pub fn read_owner_coordinator(path: &Path) -> Result<Option<OwnerCoordinator>> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => bail!("local coordinator advertisement unavailable"),
    };
    let mut bytes = Vec::new();
    file.take(4097)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow::anyhow!("local coordinator advertisement unavailable"))?;
    if bytes.len() > 4096 {
        bail!("local coordinator advertisement exceeds bounds")
    }
    let value: OwnerCoordinator = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("invalid local coordinator advertisement"))?;
    value.validate()?;
    Ok(Some(value))
}

/// Where the eef node tells this PC's tray which settings file to ask for
/// notices. The tray reads it on every poll, so a tray started without the
/// eef node's own tray (after an install or restart) still shows its notices.
pub fn node_advertisement_path() -> Option<PathBuf> {
    Some(crate::setup::discovery_path()?.with_file_name("local-eefn.json"))
}
/// The local API of the eef node that advertised itself on this PC.
pub fn advertised_node() -> Option<SocketAddr> {
    let read = |path: &Path| -> Option<Value> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(4096)
            .read_to_end(&mut bytes)
            .ok()?;
        serde_json::from_slice(&bytes).ok()
    };
    let advertised = read(&node_advertisement_path()?)?;
    let config = PathBuf::from(advertised["config"].as_str()?);
    let endpoint: Endpoint = serde_json::from_value(read(&marker(&config).ok()?)?).ok()?;
    (endpoint.address.ip().is_loopback() && endpoint.address.port() != 0)
        .then_some(endpoint.address)
}
pub fn advertise_node(path: &Path, config: &Path) -> Result<()> {
    let config = std::path::absolute(config)?;
    let config = config.to_str().context("settings path is not text")?;
    crate::setup::write_json(
        path,
        &serde_json::json!({"schema_version": 1, "config": config}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn advertises_the_absolute_settings_path_for_the_tray() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local-eefn.json");
        let config = dir.path().join("eefn").join("config.json");
        advertise_node(&path, &config).unwrap();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["config"], config.to_str().unwrap());
        assert_eq!(
            value.as_object().unwrap().len(),
            2,
            "no secrets or addresses"
        );
    }
    #[test]
    fn owner_advertisement_is_bounded_local_metadata_not_a_legacy_secret() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("owner-eef.json");
        assert!(read_owner_coordinator(&path).unwrap().is_none());
        let good = serde_json::json!({"schema_version":1,"owner_address":"127.0.0.1:12345",
            "node_address":"[::1]:12346","runtime_id":uuid::Uuid::new_v4().to_string()});
        std::fs::write(&path, serde_json::to_vec(&good).unwrap()).unwrap();
        read_owner_coordinator(&path)
            .unwrap()
            .unwrap()
            .validate()
            .unwrap();
        for (field, value) in [
            ("schema_version", serde_json::json!(2)),
            ("owner_address", serde_json::json!("192.0.2.1:12345")),
            ("node_address", serde_json::json!("0.0.0.0:12345")),
            ("node_address", serde_json::json!("127.0.0.1:0")),
            (
                "runtime_id",
                serde_json::json!(uuid::Uuid::nil().to_string()),
            ),
            ("psk", serde_json::json!("PRIVATE")),
        ] {
            let mut bad = good.clone();
            bad[field] = value;
            std::fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
            assert!(read_owner_coordinator(&path).is_err());
        }
        std::fs::write(&path, vec![b'x'; 4097]).unwrap();
        assert!(read_owner_coordinator(&path).is_err());
    }
    #[test]
    fn actual_endpoint_wins_over_pending_port_and_disable_settings() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("node.json");
        let actual = "127.0.0.1:12345".parse().unwrap();
        publish(&config, "node", actual).unwrap();
        assert_eq!(
            endpoint(&config, "node", "127.0.0.1", 23456, false).unwrap(),
            actual
        );
        assert!(endpoint(&config, "wrong", "127.0.0.1", 12345, true).is_err());
    }
    #[test]
    fn missing_marker_supports_old_nodes_but_corrupt_or_nonlocal_marker_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("node.json");
        assert_eq!(
            endpoint(&config, "node", "127.0.0.1", 12345, true)
                .unwrap()
                .port(),
            12345
        );
        assert!(endpoint(&config, "node", "127.0.0.1", 12345, false).is_err());
        for raw in ["broken".to_owned(), "x".repeat(4097)] {
            std::fs::write(marker(&config).unwrap(), raw).unwrap();
            assert!(endpoint(&config, "node", "127.0.0.1", 12345, true).is_err());
        }
        publish(&config, "node", "192.0.2.1:12345".parse().unwrap()).unwrap();
        assert!(endpoint(&config, "node", "127.0.0.1", 12345, true).is_err());
    }

    #[tokio::test]
    async fn restart_checks_target_and_runtime_and_only_acknowledges_a_request() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::NodeService::new(dir.path().join("node.json"), "node".into());
        assert!(
            core.request_restart(RestartRequest {
                schema_version: 1,
                expected_node_id: "node".into(),
                expected_runtime_id: None,
            })
            .is_err(),
            "missing runtime cannot authorize a restart even before initialization"
        );
        let runtime = uuid::Uuid::new_v4().to_string();
        core.live.lock().unwrap()["runtime_id"] = serde_json::json!(runtime);
        let make = || RestartRequest {
            schema_version: 1,
            expected_node_id: "node".into(),
            expected_runtime_id: Some(runtime.clone()),
        };
        let mut wrong = make();
        wrong.expected_node_id = "wrong".into();
        assert!(core.request_restart(wrong).is_err());
        let mut stale = make();
        stale.expected_runtime_id = None;
        assert!(core.request_restart(stale).is_err());
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(10),
                core.restart.notified()
            )
            .await
            .is_err()
        );
        let reply = core.request_restart(make()).unwrap();
        assert!(restart_acknowledged(&reply, &make()));
        assert_eq!(reply["restart_requested"], true);
        assert_eq!(reply["completed"], false);
        tokio::time::timeout(std::time::Duration::from_secs(2), core.restart.notified())
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(10),
                core.restart.notified()
            )
            .await
            .is_err()
        );
    }

    #[test]
    fn restart_diagnostics_require_the_exact_node_and_a_canonical_runtime() {
        let runtime = uuid::Uuid::new_v4();
        let value =
            serde_json::json!({"success":true,"node_id":"node","runtime_id":runtime.to_string()});
        assert_eq!(observed_runtime_id(&value, "node").unwrap(), runtime);
        assert!(observed_runtime_id(&value, "other").is_err());
        for invalid in [
            Value::Null,
            serde_json::json!(uuid::Uuid::nil().to_string()),
            serde_json::json!(runtime.simple().to_string()),
        ] {
            let mut invalid_value = value.clone();
            invalid_value["runtime_id"] = invalid;
            assert!(observed_runtime_id(&invalid_value, "node").is_err());
        }
    }
}
