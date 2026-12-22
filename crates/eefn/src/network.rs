//! Validated advertisements. Metadata is not proof of reachability or authority.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkAdvertisement {
    #[serde(default)]
    pub advertised_address: Option<String>,
    #[serde(default)]
    pub coordinator: Option<CoordinatorAdvertisement>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoordinatorAdvertisement {
    pub coordinator_id: String,
    pub address: String,
    #[serde(default)]
    pub state: CoordinatorState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordinatorState {
    Active,
    Standby,
    #[default]
    Unknown,
}

impl NetworkAdvertisement {
    pub fn validate(&self) -> Result<()> {
        if let Some(address) = &self.advertised_address {
            validate_address(address, false)?;
        }
        if let Some(coordinator) = &self.coordinator {
            let id = &coordinator.coordinator_id;
            if id.is_empty()
                || id.len() > 128
                || !id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            {
                bail!(
                    "coordinator_id must be 1-128 ASCII letters, digits, dot, underscore or hyphen"
                )
            }
            validate_address(&coordinator.address, true)?;
        }
        Ok(())
    }
}

/// No DNS lookup, socket connection, protocol mode or inferred service port.
pub fn validate_address(address: &str, require_port: bool) -> Result<()> {
    use std::net::IpAddr;
    if address.is_empty()
        || address.len() > 320
        || address.trim() != address
        || address.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        bail!("advertised address must be a bounded host or host:port")
    }
    let (host, port) = if let Some(rest) = address.strip_prefix('[') {
        let (host, suffix) = rest
            .split_once(']')
            .ok_or_else(|| anyhow::anyhow!("invalid bracketed IPv6 address"))?;
        if !matches!(host.parse::<IpAddr>(), Ok(IpAddr::V6(_))) {
            bail!("brackets require IPv6")
        }
        (
            host,
            if suffix.is_empty() {
                None
            } else {
                Some(
                    suffix
                        .strip_prefix(':')
                        .ok_or_else(|| anyhow::anyhow!("invalid IPv6 port"))?,
                )
            },
        )
    } else if address.parse::<IpAddr>().is_ok() {
        (address, None)
    } else if let Some((host, port)) = address.split_once(':') {
        (host, Some(port))
    } else {
        (address, None)
    };
    if let Some(port) = port {
        if port.is_empty()
            || !port.bytes().all(|c| c.is_ascii_digit())
            || port.parse::<u16>().ok().filter(|n| *n > 0).is_none()
        {
            bail!("advertised service port must be 1-65535")
        }
    } else if require_port {
        bail!("coordinator advertisement requires an explicit service port")
    }
    match host.parse::<IpAddr>() {
        Ok(ip) => {
            if ip.is_unspecified()
                || ip.is_multicast()
                || ip == IpAddr::V4(std::net::Ipv4Addr::BROADCAST)
            {
                bail!("advertise a unicast address, not a wildcard, multicast or broadcast address")
            }
        }
        Err(_) => {
            if host.is_empty()
                || host.len() > 253
                || host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                || !host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                bail!("invalid advertised hostname or IP address")
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkChanges {
    pub name: Option<String>,
    pub advertised_address: Option<String>,
    #[serde(default)]
    pub clear_advertised_address: bool,
    pub coordinator: Option<CoordinatorAdvertisement>,
    #[serde(default)]
    pub clear_coordinator: bool,
}

impl NetworkChanges {
    pub fn apply(&self, value: &mut serde_json::Value) -> Result<()> {
        if (self.advertised_address.is_some() && self.clear_advertised_address)
            || (self.coordinator.is_some() && self.clear_coordinator)
        {
            bail!("cannot set and clear the same advertisement")
        }
        if let Some(name) = &self.name {
            crate::setup::validate_name(name)?;
        }
        let mut network: NetworkAdvertisement = serde_json::from_value(
            value
                .get("network")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({})),
        )?;
        if let Some(address) = &self.advertised_address {
            network.advertised_address = Some(address.clone());
        }
        if self.clear_advertised_address {
            network.advertised_address = None;
        }
        if let Some(coordinator) = &self.coordinator {
            network.coordinator = Some(coordinator.clone());
        }
        if self.clear_coordinator {
            network.coordinator = None;
        }
        network.validate()?;
        if let Some(name) = &self.name {
            value["name"] = serde_json::json!(name);
        }
        value["network"] = serde_json::to_value(network)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum NetworkCommand {
    Show,
    Diagnose,
    Set {
        changes: NetworkChanges,
    },
    Peers {
        query: PeerQuery,
    },
    /// Node chat through the coordinator (crate::chat); needs eef.chat.
    Chat {
        post: crate::chat::Post,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerQuery {
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default = "page_size")]
    pub limit: usize,
}

fn page_size() -> usize {
    32
}
impl Default for PeerQuery {
    fn default() -> Self {
        Self {
            node_id: None,
            after: None,
            limit: page_size(),
        }
    }
}
pub fn validate_node_id(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 128 || id.trim() != id || id.chars().any(char::is_control) {
        bail!("node identifier must contain 1-128 bytes without control characters")
    }
    Ok(())
}

/// Remote identities cannot alias the coordinator's internal executor or a
/// query wildcard. Never normalize signed IDs before policy lookup/signature
/// verification: those must use exactly the same bytes.
/// This PC's addresses another PC may reach `port` on, as host:port.
/// `host` is what the port is bound to.
pub fn own_addresses(host: &str, port: u16, limit: usize) -> Vec<String> {
    use std::net::{IpAddr, SocketAddr};
    if let Ok(ip) = host.parse::<IpAddr>()
        && !ip.is_unspecified()
    {
        return vec![SocketAddr::new(ip, port).to_string()];
    }
    let mut found = sysinfo::Networks::new_with_refreshed_list()
        .iter()
        .flat_map(|(_, network)| network.ip_networks().iter().map(|entry| entry.addr))
        .filter_map(|ip| match ip {
            IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() => {
                Some(ip)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    found.sort();
    found.dedup();
    found.truncate(limit.saturating_sub(1));
    let mut addresses = found
        .into_iter()
        .map(|ip| SocketAddr::new(ip.into(), port).to_string())
        .collect::<Vec<_>>();
    addresses.push(format!("{}:{port}", crate::setup::hostname()));
    addresses.retain(|address| validate_address(address, true).is_ok());
    addresses
}

pub fn validate_remote_node_id(id: &str) -> Result<()> {
    validate_node_id(id)?;
    if matches!(id, "local" | "*") {
        bail!("remote node identifier is reserved; use the node's stable device ID")
    }
    Ok(())
}
impl PeerQuery {
    pub fn validate(&self) -> Result<()> {
        if !(1..=32).contains(&self.limit) {
            bail!("network page limit must be 1-32")
        }
        if self.node_id.is_some() && self.after.is_some() {
            bail!("node lookup cannot include a page cursor")
        }
        for id in self.node_id.iter().chain(self.after.iter()) {
            validate_node_id(id)?;
        }
        Ok(())
    }
}

/// Only these registration fields may enter a peer response. No raw metadata.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PeerModel {
    pub model_id: String,
    pub backend: Option<String>,
    pub modality: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_metadata: Option<crate::model_metadata::ModelMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_threads: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_memory_limit_mib: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_successful_owned_load: Option<crate::model_metadata::OwnedModelLoad>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_successful_owned_decode: Option<crate::model_metadata::OwnedModelDecode>,
}

impl PeerModel {
    pub fn normalized_metadata(&self) -> crate::model_metadata::ModelMetadata {
        self.model_metadata.clone().unwrap_or_else(|| {
            crate::model_metadata::ModelMetadata::from_legacy(self.modality.as_deref())
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PeerRecord {
    pub node_id: String,
    pub display_name: String,
    pub network: NetworkAdvertisement,
    pub capabilities: Vec<String>,
    pub models: Vec<PeerModel>,
}

impl PeerRecord {
    pub fn from_registration(message: &serde_json::Value) -> Result<Self> {
        use serde_json::Value;
        fn field(value: &Value, key: &str, max: usize) -> Result<Option<String>> {
            let Some(value) = value.get(key) else {
                return Ok(None);
            };
            let s = value
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("registration {key} must be text"))?;
            if s.len() > max || s.chars().any(char::is_control) {
                bail!("registration {key} exceeds text bounds")
            }
            Ok(Some(s.into()))
        }
        let node_id = field(message, "node_id", 128)?
            .ok_or_else(|| anyhow::anyhow!("registration needs node_id"))?;
        validate_remote_node_id(&node_id)?;
        if let Some(raw) = message.get("model_request_admission") {
            let admission: crate::model_lifecycle_policy::RequestAdmission =
                serde_json::from_value(raw.clone())?;
            admission.validate()?;
        }
        let display_name = field(message, "name", 256)?.unwrap_or_else(|| node_id.clone());
        let network: NetworkAdvertisement = serde_json::from_value(
            message
                .get("network")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({})),
        )?;
        network.validate()?;
        let capabilities: Vec<String> = serde_json::from_value(
            message
                .get("capabilities")
                .cloned()
                .unwrap_or_else(|| serde_json::json!([])),
        )?;
        if capabilities.len() > 128
            || capabilities
                .iter()
                .any(|s| s.is_empty() || s.len() > 128 || s.chars().any(char::is_control))
        {
            bail!("registration capability list exceeds bounds")
        }
        let mut models = Vec::new();
        if let Some(raw) = message.get("models") {
            let raw = raw
                .as_array()
                .ok_or_else(|| anyhow::anyhow!("registration models must be a list"))?;
            if raw.len() > 64 {
                bail!("registration model list exceeds 64 entries")
            }
            for model in raw {
                if !model.is_object() {
                    bail!("registration model must be an object")
                }
                let model_id = field(model, "model_id", 256)?
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("registration model needs model_id"))?;
                let model_metadata = model
                    .get("model_metadata")
                    .map(|raw| {
                        let metadata: crate::model_metadata::ModelMetadata =
                            serde_json::from_value(raw.clone())?;
                        metadata.validate()?;
                        Ok::<_, anyhow::Error>(metadata)
                    })
                    .transpose()?;
                let last_successful_owned_load = if model["backend"] == "llamacpp" {
                    model
                        .get("last_successful_owned_load")
                        .and_then(|raw| {
                            serde_json::from_value::<crate::model_metadata::OwnedModelLoad>(
                                raw.clone(),
                            )
                            .ok()
                        })
                        .filter(crate::model_metadata::OwnedModelLoad::valid)
                } else {
                    None
                };
                let last_successful_owned_decode = if model["backend"] == "llamacpp" {
                    model
                        .get("last_successful_owned_decode")
                        .and_then(|raw| {
                            crate::model_metadata::OwnedModelDecode::deserialize(raw).ok()
                        })
                        .filter(crate::model_metadata::OwnedModelDecode::valid)
                } else {
                    None
                };
                models.push(PeerModel {
                    model_id,
                    backend: field(model, "backend", 64)?,
                    modality: field(model, "modality", 64)?,
                    model_metadata,
                    last_successful_owned_load,
                    last_successful_owned_decode,
                    job_memory_limit_mib: {
                        let limit: Option<u64> = model
                            .get("job_memory_limit_mib")
                            .map(|value| serde_json::from_value(value.clone()))
                            .transpose()?
                            .flatten();
                        crate::model_memory::validate(limit)?;
                        if limit.is_some() && model["backend"] != "llamacpp" {
                            bail!("Job memory limits require an owned local GGUF backend")
                        }
                        limit
                    },
                    cpu_threads: {
                        let threads: Option<u16> = model
                            .get("cpu_threads")
                            .map(|value| serde_json::from_value(value.clone()))
                            .transpose()?
                            .flatten();
                        crate::model_server::validate_cpu_threads(threads)?;
                        if threads.is_some() && model["backend"] != "llamacpp" {
                            bail!("CPU thread settings require a local GGUF backend")
                        }
                        threads
                    },
                });
            }
        }
        let mut identities = std::collections::BTreeSet::new();
        for model in &models {
            if !identities.insert((&model.backend, &model.model_id)) {
                bail!("registration contains duplicate backend/model identities")
            }
        }
        Ok(Self {
            node_id,
            display_name,
            network,
            capabilities,
            models,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRequest {
    pub schema_version: u32,
    pub expected_node_id: String,
    pub command: NetworkCommand,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn job_memory_advertisements_are_bounded_gguf_hints_not_ram_estimates() {
        for limit in [json!(null), json!(128)] {
            let record=PeerRecord::from_registration(&json!({"node_id":"node","models":[{"model_id":"m","backend":"llamacpp","job_memory_limit_mib":limit}]})).unwrap();
            assert_eq!(json!(record.models[0].job_memory_limit_mib), limit);
            assert_eq!(
                record.models[0].normalized_metadata().resource_estimates,
                crate::model_metadata::ResourceEstimates::default()
            );
        }
        for (backend, limit) in [
            ("ollama", json!(128)),
            ("llamacpp", json!(0)),
            ("llamacpp", json!(128.5)),
            ("llamacpp", json!("128")),
        ] {
            assert!(PeerRecord::from_registration(&json!({"node_id":"node","models":[{"model_id":"m","backend":backend,"job_memory_limit_mib":limit}]})).is_err());
        }
    }
    #[test]
    fn cpu_thread_advertisements_are_optional_bounded_and_not_model_estimates() {
        for threads in [serde_json::Value::Null, serde_json::json!(4)] {
            let value = serde_json::json!({"node_id":"node","models":[{"model_id":"m","backend":"llamacpp","cpu_threads":threads}]});
            let model = PeerRecord::from_registration(&value)
                .unwrap()
                .models
                .remove(0);
            assert!(
                model
                    .normalized_metadata()
                    .resource_estimates
                    .ram_mb
                    .is_none()
            );
            assert_eq!(serde_json::to_value(model.cpu_threads).unwrap(), threads);
        }
        for (backend, threads) in [
            ("llamacpp", serde_json::json!(0)),
            ("llamacpp", serde_json::json!(257)),
            ("ollama", serde_json::json!(4)),
            ("llamacpp", serde_json::json!("4")),
        ] {
            assert!(PeerRecord::from_registration(&serde_json::json!({"node_id":"node","models":[{"model_id":"m","backend":backend,"cpu_threads":threads}]})).is_err());
        }
    }
    #[test]
    fn remote_ids_preserve_exact_bytes_but_reject_reserved_or_malformed_identities() {
        for id in [
            "local",
            "*",
            " node",
            "node ",
            "\u{2003}node",
            "bad\0id",
            "",
        ] {
            assert!(validate_remote_node_id(id).is_err(), "{id:?}");
            assert!(PeerRecord::from_registration(&serde_json::json!({"node_id":id})).is_err());
        }
        for id in ["device-stable", "Local", "a:b", "my node", "โหนด"] {
            validate_remote_node_id(id).unwrap();
            assert_eq!(
                PeerRecord::from_registration(&serde_json::json!({"node_id":id}))
                    .unwrap()
                    .node_id,
                id
            );
        }
        // The local scheduler namespace is separate from a remote identity.
        validate_node_id("local").unwrap();
    }
    #[test]
    fn versioned_models_preserve_metadata_without_private_fields() {
        let metadata = crate::model_metadata::ModelMetadata::from_legacy(Some("vlm"));
        let raw = serde_json::json!({"node_id":"a","models":[{"model_id":"m","backend":"ollama","model_metadata":metadata,"path":"SECRET"}]});
        let record = PeerRecord::from_registration(&raw).unwrap();
        assert_eq!(record.models[0].normalized_metadata(), metadata);
        assert!(!serde_json::to_string(&record).unwrap().contains("SECRET"));
        let mut invalid = raw.clone();
        invalid["models"][0]["model_metadata"]["schema_version"] = serde_json::json!(2);
        assert!(PeerRecord::from_registration(&invalid).is_err());
        invalid["models"][0]["model_metadata"] = serde_json::Value::Null;
        assert!(PeerRecord::from_registration(&invalid).is_err());
        let mut duplicate = raw.clone();
        duplicate["models"]
            .as_array_mut()
            .unwrap()
            .push(raw["models"][0].clone());
        assert!(PeerRecord::from_registration(&duplicate).is_err());
        duplicate["models"][1]["backend"] = serde_json::json!("llamacpp");
        assert!(PeerRecord::from_registration(&duplicate).is_ok());
    }
    #[test]
    fn peer_queries_and_registration_projections_are_bounded() {
        assert!(serde_json::from_str::<PeerQuery>(r#"{"requester":"forged"}"#).is_err());
        assert!(
            PeerQuery {
                node_id: Some("a".into()),
                after: Some("b".into()),
                limit: 1
            }
            .validate()
            .is_err()
        );
        assert!(
            PeerQuery {
                limit: 0,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        let raw = serde_json::json!({"node_id":"a","models":[{"model_id":"m","backend":"ollama","path":"SECRET","token":"SECRET"}],"source_ip":"SECRET","metadata":{"binding":"SECRET"}});
        let record = PeerRecord::from_registration(&raw).unwrap();
        assert!(!serde_json::to_string(&record).unwrap().contains("SECRET"));
        assert!(PeerRecord::from_registration(&serde_json::json!({"node_id":"a","models":vec![serde_json::json!({"model_id":"m"});65]})).is_err());
        assert!(
            PeerRecord::from_registration(
                &serde_json::json!({"node_id":"a","capabilities":vec!["x";129]})
            )
            .is_err()
        );
    }
    #[test]
    fn validates_addresses_without_resolving_or_inventing_ports() {
        for address in [
            "26.1.2.3",
            "127.0.0.1:51335",
            "node.example:123",
            "::1",
            "[2001:db8::1]:51335",
        ] {
            validate_address(address, false).unwrap();
        }
        for address in [
            "",
            "0.0.0.0",
            "::",
            "255.255.255.255",
            "224.0.0.1",
            "http://node:12",
            "user@host:12",
            "node:0",
            "node:65536",
            "node:+12",
            " node",
            "bad/path",
            "999.1.1.1",
            "[node]:12",
            "node:12:13",
        ] {
            assert!(validate_address(address, false).is_err(), "{address}");
        }
        assert!(validate_address("26.1.2.3", true).is_err());
        assert!(validate_address("::1", true).is_err());
        validate_address("[::1]:51335", true).unwrap();
    }
    #[test]
    fn legacy_defaults_and_unknown_authority_are_explicit() {
        let legacy: NetworkAdvertisement = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy, NetworkAdvertisement::default());
        let coordinator: CoordinatorAdvertisement =
            serde_json::from_str(r#"{"coordinator_id":"local-eef","address":"26.1.2.3:51335"}"#)
                .unwrap();
        assert_eq!(coordinator.state, CoordinatorState::Unknown);
    }
}
