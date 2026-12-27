//! Opt-in exact-node credentials require owner-pinned TLS around the existing
//! encrypted protocol; this is not an execution grant or peer-session protocol.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    #[default]
    Legacy,
    NodeCredential,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthenticationPolicy {
    #[serde(default = "legacy_allowed")]
    pub allow_legacy: bool,
    /// Take the network-wide key only from this PC, whose own eef node joins
    /// with it by itself. New installations start this way; other PCs join
    /// with an invite.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub legacy_this_pc_only: bool,
    /// Null is a revoked identity, not permission to use the legacy key.
    pub credentials: BTreeMap<String, Option<String>>,
    /// Persistent coordinator identity, installed only through explicit provisioning.
    pub tls: Option<crate::tls::CoordinatorIdentity>,
}
fn legacy_allowed() -> bool {
    true
}
impl Default for AuthenticationPolicy {
    fn default() -> Self {
        Self {
            allow_legacy: true,
            legacy_this_pc_only: false,
            credentials: BTreeMap::new(),
            tls: None,
        }
    }
}

impl AuthenticationPolicy {
    pub fn parse(value: Option<&Value>) -> Result<Self> {
        let policy: Self = serde_json::from_value(value.cloned().unwrap_or_else(|| json!({})))
            .map_err(|_| anyhow::anyhow!("invalid authentication policy"))?;
        policy.validate()?;
        Ok(policy)
    }
    pub fn validate(&self) -> Result<()> {
        if let Some(identity) = &self.tls {
            identity.server_config()?;
        }
        if self.credentials.len() > 256 {
            bail!("authentication identity limit reached")
        }
        let mut keys = HashSet::new();
        for (id, key) in &self.credentials {
            crate::network::validate_remote_node_id(id)?;
            if let Some(key) = key {
                validate_credential(key)?;
                if !keys.insert(key.to_ascii_lowercase()) {
                    bail!("node credentials must be independent")
                }
            }
        }
        Ok(())
    }
    pub fn validate_legacy_key(&self, key: &str) -> Result<()> {
        if self
            .credentials
            .values()
            .flatten()
            .any(|v| v.eq_ignore_ascii_case(key))
        {
            bail!("a node credential cannot reuse the network key")
        }
        Ok(())
    }
    pub fn summary(&self) -> Value {
        let mut summary = json!({"allow_legacy":self.allow_legacy,"tls_configured":self.tls.is_some(),
            "coordinator_fingerprint":self.tls.as_ref().and_then(|v|v.fingerprint().ok()),"identities":self.credentials.iter()
            .map(|(id,key)| json!({"node_id":id,"state":if key.is_some(){"provisioned"}else{"revoked"}}))
            .collect::<Vec<_>>()});
        if self.legacy_this_pc_only {
            summary["legacy_this_pc_only"] = json!(true);
        }
        summary
    }
    /// Whether the network-wide key counts from this address.
    pub fn takes_legacy_from(&self, peer: std::net::IpAddr) -> bool {
        self.allow_legacy && (!self.legacy_this_pc_only || peer.to_canonical().is_loopback())
    }
    pub fn redact(value: &mut Value) {
        if let Some(key) = value.pointer_mut("/node/authentication/tls/private_key") {
            *key = json!(crate::service::SECRET_PLACEHOLDER);
        }
        if let Some(keys) = value
            .pointer_mut("/node/authentication/credentials")
            .and_then(Value::as_object_mut)
        {
            for key in keys.values_mut() {
                if !key.is_null() {
                    *key = json!(crate::service::SECRET_PLACEHOLDER);
                }
            }
        }
    }
}

pub fn validate_credential(key: &str) -> Result<()> {
    // Generated 256-bit secrets only, rather than human passwords.
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("node credential must be a generated 256-bit hexadecimal secret")
    }
    Ok(())
}

pub fn generate_credential() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

/// Validate a redacted observation only; a summary is never a credential or grant.
pub fn valid_summary(value: &Value) -> bool {
    const FIELDS: &[&str] = &[
        "allow_legacy",
        "tls_configured",
        "coordinator_fingerprint",
        "identities",
    ];
    if value.as_object().is_none_or(|v| {
        // Only there when it applies.
        let limited = v.get("legacy_this_pc_only");
        limited.is_some_and(|limited| *limited != json!(true))
            || v.len() != FIELDS.len() + usize::from(limited.is_some())
            || FIELDS.iter().any(|field| !v.contains_key(*field))
    }) || !value["allow_legacy"].is_boolean()
        || !value["tls_configured"].is_boolean()
    {
        return false;
    }
    let valid_fingerprint = if value["tls_configured"] == true {
        value["coordinator_fingerprint"]
            .as_str()
            .is_some_and(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
    } else {
        value["coordinator_fingerprint"].is_null()
    };
    let Some(identities) = value["identities"].as_array() else {
        return false;
    };
    let mut seen = HashSet::new();
    valid_fingerprint
        && identities.len() <= 256
        && identities.iter().all(|id| {
            id.as_object().is_some_and(|v| {
                v.len() == 2 && v.contains_key("node_id") && v.contains_key("state")
            }) && id["node_id"].as_str().is_some_and(|node| {
                crate::network::validate_remote_node_id(node).is_ok() && seen.insert(node)
            }) && matches!(id["state"].as_str(), Some("provisioned" | "revoked"))
        })
}

pub async fn write_selector<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    node_id: &str,
) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    crate::network::validate_remote_node_id(node_id)?;
    let mut bytes = serde_json::to_vec(
        &json!({"type":"node_credential","schema_version":2,"node_id":node_id}),
    )?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CredentialSelector {
    pub r#type: String,
    pub schema_version: u32,
    pub node_id: String,
}

impl crate::NodeService {
    pub(crate) fn pair_with_credential_file(&self, path: &std::path::Path) -> Result<()> {
        let invitation = self.read_invitation(path)?;
        self.save_credential_pair(
            &invitation.address,
            &invitation.psk,
            &invitation.coordinator_certificate,
        )
    }

    pub(crate) fn read_invitation(
        &self,
        path: &std::path::Path,
    ) -> Result<crate::credential_pairing::Invitation> {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(crate::credential_pairing::MAX_INPUT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        let code = crate::credential_pairing::input_code(&bytes)?;
        crate::credential_pairing::Invitation::parse(&code, &self.node_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_pairing_preserves_identity_permissions_and_rejects_bad_invitations() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.json");
        let service = crate::NodeService::new(path.clone(), "stable".into());
        service
            .save_config(
                json!({"node_id":"stable","psk":"legacy-secret","endpoints":[],
            "permissions":{"remote_updates":false},"custom":42}),
            )
            .unwrap();
        let key = generate_credential();
        let identity = crate::tls::CoordinatorIdentity::generate().unwrap();
        let invitation = json!({"schema_version":2,"node_id":"stable","address":"127.0.0.1:51335",
            "auth_mode":"node_credential","psk":key,"coordinator_certificate":identity.certificate});
        let file = dir.path().join("private-code.json");
        for bad in [
            json!({"node_id":"wrong"}),
            json!({"psk":"password"}),
            json!({"auth_mode":"legacy"}),
            json!({"permissions":true}),
            json!({"address":"http://bad/path"}),
            json!({"schema_version":1}),
            json!({"coordinator_certificate":"invalid"}),
        ] {
            let mut value = invitation.clone();
            for (key, field) in bad.as_object().unwrap() {
                value[key] = field.clone();
            }
            std::fs::write(
                &file,
                base64::engine::general_purpose::STANDARD
                    .encode(serde_json::to_vec(&value).unwrap()),
            )
            .unwrap();
            let before = std::fs::read(&path).unwrap();
            assert!(service.pair_with_credential_file(&file).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
        std::fs::write(&file, serde_json::to_vec(&json!({"code":base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&invitation).unwrap())})).unwrap()).unwrap();
        service.pair_with_credential_file(&file).unwrap();
        let saved = service.read_config().unwrap();
        assert_eq!(saved["node_id"], "stable");
        assert_eq!(saved["permissions"]["remote_updates"], false);
        assert_eq!(saved["custom"], 42);
        assert_eq!(saved["auto_local"], false);
        assert_eq!(saved["auth_mode"], "node_credential");
        assert_eq!(saved["psk"], key);
        assert_eq!(saved["coordinator_certificate"], identity.certificate);
        assert!(!service.configuration().unwrap().to_string().contains(&key));
        assert!(!crate::setup::pair_local(&path).unwrap());
        assert!(service.pair_with_local_coordinator().is_err());
        assert_eq!(service.read_config().unwrap(), saved);
        std::fs::write(&file, vec![b'x'; 128 * 1024 + 1]).unwrap();
        assert!(service.pair_with_credential_file(&file).is_err());

        // Another coordinator is not held to the epochs of the last one; a new
        // credential from the same one is.
        crate::coordinator_epoch::start(&path).unwrap();
        crate::coordinator_epoch::admit(&path, Some("old"), 7, false).unwrap();
        let pair = |identity: &crate::tls::CoordinatorIdentity| {
            service.save_credential_pair(
                "10.0.0.5:51335",
                &generate_credential(),
                &identity.certificate,
            )
        };
        pair(&identity).unwrap();
        assert_eq!(crate::coordinator_epoch::load(&path).unwrap().epoch, 7);
        pair(&crate::tls::CoordinatorIdentity::generate().unwrap()).unwrap();
        assert_eq!(crate::coordinator_epoch::load(&path).unwrap().epoch, 0);
    }
    #[test]
    fn legacy_defaults_revocation_bounds_independence_and_redaction() {
        assert!(AuthenticationPolicy::parse(None).unwrap().allow_legacy);
        let key = "a".repeat(64);
        let mut value = json!({"node":{"authentication":{"credentials":{"a":key,"b":null}}}});
        let identity = crate::tls::CoordinatorIdentity::generate().unwrap();
        value["node"]["authentication"]["tls"] = serde_json::to_value(&identity).unwrap();
        let saved = value.clone();
        let policy = AuthenticationPolicy::parse(value.pointer("/node/authentication")).unwrap();
        assert!(policy.validate_legacy_key(&key).is_err());
        assert!(!policy.summary().to_string().contains(&key));
        assert!(!policy.summary().to_string().contains(&identity.private_key));
        AuthenticationPolicy::redact(&mut value);
        assert!(!value.to_string().contains(&key));
        assert!(!value.to_string().contains(&identity.private_key));
        assert_eq!(saved["node"]["authentication"]["credentials"]["a"], key);
        for bad in [
            json!({"credentials":{"a":key,"b":key}}),
            json!({"credentials":{"a":"password"}}),
            json!({"allow_legacy":null}),
            json!({"unknown":true}),
            json!({"credentials":{"*":key}}),
            json!({"credentials":{"local":key}}),
            json!({"credentials":{" local":null}}),
        ] {
            assert!(AuthenticationPolicy::parse(Some(&bad)).is_err());
        }
    }
}
