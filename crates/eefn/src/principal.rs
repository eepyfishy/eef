//! Principals: owner-created automation identities, each bound to one eef node.
//!
//! The owner creates a principal on the coordinator for one eef node. That eef
//! node generates the principal's Ed25519 key, keeps the private half in its own
//! credential store (its configuration, beside its node credential) and sends
//! only the public half, once, over its pinned-TLS session with the one-time
//! enrollment code. Requests made as the principal are signed by that eef node
//! with a single-use nonce and a short expiry; the coordinator checks the
//! signature, the eef node, the nonce and the expiry before doing anything.
//!
//! A principal adds identity, never permission: its requests still need the
//! owner's approval unless an owner-enabled standing grant covers them.
use anyhow::{Context, Result, bail, ensure};
use base64::Engine as _;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Signature domain separation. Wire format, not a display name.
const DOMAIN: &str = "eef-principal-request-v1";
/// Longest lifetime of one signed request.
pub const MAX_LIFETIME_MS: u64 = 60_000;
/// Default lifetime used by eef nodes.
pub const DEFAULT_LIFETIME_MS: u64 = 30_000;
/// Clock difference tolerated for a request issued "in the future".
pub const MAX_CLOCK_AHEAD_MS: u64 = 5_000;
pub const ENROLL_KIND: &str = "principals.enroll";

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

pub fn validate_id(id: &str) -> Result<()> {
    crate::job_commands::validate_operation_id(id).context("principal IDs are UUIDs")
}

pub fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty() && name.len() <= 64 && !name.chars().any(char::is_control),
        "principal names are 1-64 printable characters"
    );
    Ok(())
}

/// A new key: (private PKCS#8 for the eef node's store, public key to send).
pub fn generate() -> Result<(String, String)> {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
        .map_err(|_| anyhow::anyhow!("could not generate a principal key"))?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|_| anyhow::anyhow!("generated principal key is invalid"))?;
    Ok((
        b64().encode(pkcs8.as_ref()),
        b64().encode(pair.public_key().as_ref()),
    ))
}

pub fn validate_public_key(key: &str) -> Result<Vec<u8>> {
    let bytes = b64()
        .decode(key)
        .context("principal public keys are base64")?;
    ensure!(
        bytes.len() == 32,
        "principal public keys are 32-byte Ed25519 keys"
    );
    Ok(bytes)
}

/// Digest of what a request asks for, bound into its signature.
pub fn payload_sha256(kind: &str, payload: &Value, operation_id: Option<&str>) -> Result<String> {
    let bytes = serde_json::to_vec(&json!([kind, payload, operation_id]))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub schema_version: u32,
    pub principal_id: String,
    pub node_id: String,
    pub nonce: String,
    pub issued_ms: u64,
    pub expires_ms: u64,
    pub payload_sha256: String,
    pub signature: String,
}

impl Envelope {
    fn signed_bytes(&self, kind: &str) -> Result<Vec<u8>> {
        let fields = json!([
            DOMAIN,
            self.principal_id,
            self.node_id,
            kind,
            self.nonce,
            self.issued_ms,
            self.expires_ms,
            self.payload_sha256
        ]);
        Ok(serde_json::to_vec(&fields)?)
    }

    /// Sign a request as a principal. `key` is the eef node's stored PKCS#8.
    #[allow(clippy::too_many_arguments)]
    pub fn sign(
        key: &str,
        principal_id: &str,
        node_id: &str,
        kind: &str,
        payload: &Value,
        operation_id: Option<&str>,
        now_ms: u64,
        lifetime_ms: u64,
    ) -> Result<Self> {
        validate_id(principal_id)?;
        ensure!(
            lifetime_ms > 0 && lifetime_ms <= MAX_LIFETIME_MS,
            "principal requests expire within {MAX_LIFETIME_MS} ms"
        );
        let pair = Ed25519KeyPair::from_pkcs8(&b64().decode(key).context("stored principal key")?)
            .map_err(|_| anyhow::anyhow!("stored principal key is invalid"))?;
        let mut envelope = Self {
            schema_version: 1,
            principal_id: principal_id.into(),
            node_id: node_id.into(),
            nonce: uuid::Uuid::new_v4().to_string(),
            issued_ms: now_ms,
            expires_ms: now_ms + lifetime_ms,
            payload_sha256: payload_sha256(kind, payload, operation_id)?,
            signature: String::new(),
        };
        envelope.signature = b64().encode(pair.sign(&envelope.signed_bytes(kind)?).as_ref());
        Ok(envelope)
    }

    /// Check everything but the nonce's single use, which the coordinator's
    /// journal enforces. `session_node` is the authenticated eef node.
    pub fn verify(
        &self,
        public_key: &str,
        session_node: &str,
        kind: &str,
        payload: &Value,
        operation_id: Option<&str>,
        now_ms: u64,
    ) -> Result<()> {
        ensure!(
            self.schema_version == 1,
            "unsupported principal request schema"
        );
        validate_id(&self.principal_id)?;
        crate::job_commands::validate_operation_id(&self.nonce)
            .context("principal nonces are UUIDs")?;
        if self.node_id != session_node {
            bail!("principal request was not sent by its own eef node")
        }
        if self.expires_ms <= self.issued_ms || self.expires_ms - self.issued_ms > MAX_LIFETIME_MS {
            bail!("principal request lifetime is invalid")
        }
        if now_ms >= self.expires_ms {
            bail!("principal request expired")
        }
        if self.issued_ms > now_ms + MAX_CLOCK_AHEAD_MS {
            bail!("principal request is issued in the future")
        }
        if self.payload_sha256 != payload_sha256(kind, payload, operation_id)? {
            bail!("principal request does not match what was signed")
        }
        let signature = b64()
            .decode(&self.signature)
            .context("principal signatures are base64")?;
        UnparsedPublicKey::new(&ED25519, validate_public_key(public_key)?)
            .verify(&self.signed_bytes(kind)?, &signature)
            .map_err(|_| anyhow::anyhow!("principal signature is invalid"))
    }
}

/// The one-time enrollment an eef node sends for a pending principal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Enrollment {
    pub schema_version: u32,
    pub principal_id: String,
    pub code: String,
    pub public_key: String,
}

impl Enrollment {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == 1,
            "unsupported principal enrollment schema"
        );
        validate_id(&self.principal_id)?;
        ensure!(
            !self.code.is_empty() && self.code.len() <= 128 && self.code.is_ascii(),
            "invalid principal enrollment code"
        );
        validate_public_key(&self.public_key)?;
        Ok(())
    }
}

/// A fresh enrollment code and its stored digest.
pub fn enrollment_code() -> (String, String) {
    let code = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let digest = code_sha256(&code);
    (code, digest)
}

pub fn code_sha256(code: &str) -> String {
    format!("{:x}", Sha256::digest(code.as_bytes()))
}

/// `eefn principals ...`: the eef node's side of principals.
#[derive(Clone, Debug, clap::Subcommand)]
pub enum PrincipalAction {
    /// List the principals whose keys this eef node holds (never the keys).
    Show,
    /// Enroll a principal the owner created for this eef node with `eef principals create`.
    Enroll {
        #[arg(long)]
        principal_id: String,
        #[arg(long)]
        code: String,
    },
    /// Send one request signed as a principal; it still needs approval.
    Request {
        #[arg(long)]
        principal_id: String,
        #[arg(long)]
        kind: String,
        /// The request payload as JSON.
        #[arg(long)]
        payload: String,
        #[arg(long)]
        operation_id: Option<String>,
    },
}

impl PrincipalAction {
    /// (method, local API path, body) for the running eef node.
    pub fn local_call(&self, node_id: &str) -> Result<(&'static str, &'static str, Option<Value>)> {
        Ok(match self {
            Self::Show => ("GET", "/api/commands/principals", None),
            Self::Enroll { principal_id, code } => {
                validate_id(principal_id)?;
                (
                    "POST",
                    "/api/commands/principals/enroll",
                    Some(json!({"schema_version":1,
                    "expected_node_id":node_id,"principal_id":principal_id,"code":code})),
                )
            }
            Self::Request {
                principal_id,
                kind,
                payload,
                operation_id,
            } => {
                validate_id(principal_id)?;
                let payload: Value =
                    serde_json::from_str(payload).context("--payload must be JSON")?;
                (
                    "POST",
                    "/api/commands/principals/request",
                    Some(json!({"schema_version":1,
                    "expected_node_id":node_id,"principal_id":principal_id,"kind":kind,
                    "payload":payload,"operation_id":operation_id})),
                )
            }
        })
    }
}

/// Longest a key store may grow; principals are few and owner-created.
pub const MAX_KEYS: usize = 64;

/// The eef node's principal keys: a private file beside its configuration,
/// never returned by any API and never part of the editable configuration.
pub(crate) struct KeyStore {
    path: std::path::PathBuf,
}

impl KeyStore {
    pub(crate) fn beside(config_path: &std::path::Path) -> Self {
        Self {
            path: config_path.with_file_name("principal-keys.json"),
        }
    }

    fn load(&self) -> Result<std::collections::BTreeMap<String, String>> {
        if !self.path.is_file() {
            return Ok(Default::default());
        }
        let keys: std::collections::BTreeMap<String, String> =
            serde_json::from_slice(&std::fs::read(&self.path)?)
                .context("principal key store is damaged; no principal can sign")?;
        ensure!(
            keys.len() <= MAX_KEYS,
            "principal key store exceeds its bound"
        );
        Ok(keys)
    }

    fn save(&self, keys: &std::collections::BTreeMap<String, String>) -> Result<()> {
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_vec(keys)?)?;
        std::fs::rename(&temporary, &self.path)?;
        Ok(())
    }

    pub(crate) fn get(&self, id: &str) -> Result<Option<String>> {
        Ok(self.load()?.get(id).cloned())
    }

    pub(crate) fn insert(&self, id: &str, key: &str) -> Result<()> {
        let mut keys = self.load()?;
        ensure!(
            !keys.contains_key(id),
            "this principal already has a key on this eef node"
        );
        ensure!(keys.len() < MAX_KEYS, "principal key store is full");
        keys.insert(id.into(), key.into());
        self.save(&keys)
    }

    pub(crate) fn remove(&self, id: &str) -> Result<bool> {
        let mut keys = self.load()?;
        let removed = keys.remove(id).is_some();
        if removed {
            self.save(&keys)?;
        }
        Ok(removed)
    }

    pub(crate) fn ids(&self) -> Result<Vec<String>> {
        Ok(self.load()?.into_keys().collect())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnrollRequest {
    pub schema_version: u32,
    pub expected_node_id: String,
    pub principal_id: String,
    pub code: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedRequest {
    pub schema_version: u32,
    pub expected_node_id: String,
    pub principal_id: String,
    pub kind: String,
    pub payload: Value,
    #[serde(default)]
    pub operation_id: Option<String>,
}

impl crate::NodeService {
    /// Enroll a principal the owner created for this eef node. The key is
    /// generated and kept here; only its public half leaves this eef node.
    pub async fn principal_enroll(&self, request: EnrollRequest) -> Result<Value> {
        if request.schema_version != 1 || request.expected_node_id != self.node_id {
            bail!("Principal enrollment schema/node changed")
        }
        validate_id(&request.principal_id)?;
        let store = KeyStore::beside(&self.config_path);
        let (key, public_key) = generate()?;
        // Keep the key before asking, so an accepted enrollment is never
        // left without its key; a refused one removes it again.
        store.insert(&request.principal_id, &key)?;
        let enrollment = Enrollment {
            schema_version: 1,
            principal_id: request.principal_id.clone(),
            code: request.code,
            public_key,
        };
        enrollment.validate()?;
        match self
            .submissions
            .request(ENROLL_KIND, json!(enrollment))
            .await
        {
            Ok(value) if value["report_type"] == "principal_enrolled" => Ok(json!({
                "schema_version":1,"success":true,"report_type":"node_principal_enrolled",
                "node_id":self.node_id,"principal_id":request.principal_id,"coordinator":value})),
            Ok(_) => bail!(
                "Principal enrollment outcome unconfirmed; the key was kept. Check eef principals show on the coordinator"
            ),
            Err(error) => {
                if error
                    .downcast_ref::<crate::submission::SubmissionFailure>()
                    .is_some()
                {
                    let _ = store.remove(&request.principal_id);
                    bail!("Principal enrollment refused or not sent: {error}")
                }
                bail!("Principal enrollment outcome unknown; the key was kept: {error}")
            }
        }
    }

    pub fn principal_keys(&self) -> Result<Value> {
        Ok(
            json!({"schema_version":1,"report_type":"node_principals","node_id":self.node_id,
            "principal_ids":KeyStore::beside(&self.config_path).ids()?,
            "note":"Private keys stay on this eef node and are never shown."}),
        )
    }

    /// Send one request signed as a principal. Signing adds who asked;
    /// the coordinator still decides, and approvals are still required.
    pub async fn principal_request(&self, request: SignedRequest) -> Result<Value> {
        if request.schema_version != 1 || request.expected_node_id != self.node_id {
            bail!("Principal request schema/node changed")
        }
        if request.kind == ENROLL_KIND {
            bail!("Enrollment is not a principal request")
        }
        let key = KeyStore::beside(&self.config_path)
            .get(&request.principal_id)?
            .context("This eef node holds no key for that principal")?;
        let envelope = Envelope::sign(
            &key,
            &request.principal_id,
            &self.node_id,
            &request.kind,
            &request.payload,
            request.operation_id.as_deref(),
            crate::protocol::now_ms(),
            DEFAULT_LIFETIME_MS,
        )?;
        self.submissions
            .request_signed(
                &request.kind,
                request.payload,
                request.operation_id,
                json!(envelope),
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "8f6c2c62-1d7e-4a43-9a8b-2f1e6f0f1a01";

    fn signed(now: u64) -> (Envelope, String, Value) {
        let (key, public) = generate().unwrap();
        let payload = json!({"template":"system_info"});
        let envelope = Envelope::sign(
            &key,
            ID,
            "pc-1",
            "requests.concrete",
            &payload,
            None,
            now,
            30_000,
        )
        .unwrap();
        (envelope, public, payload)
    }

    #[test]
    fn a_signed_request_verifies_only_as_signed() {
        let (envelope, public, payload) = signed(1_000_000);
        envelope
            .verify(
                &public,
                "pc-1",
                "requests.concrete",
                &payload,
                None,
                1_000_100,
            )
            .unwrap();
        let wrong = |r: Result<()>, text: &str| {
            let error = r.unwrap_err().to_string();
            assert!(error.contains(text), "{error}");
        };
        wrong(
            envelope.verify(
                &public,
                "pc-2",
                "requests.concrete",
                &payload,
                None,
                1_000_100,
            ),
            "own eef node",
        );
        wrong(
            envelope.verify(
                &public,
                "pc-1",
                "requests.concrete",
                &payload,
                None,
                1_030_000,
            ),
            "expired",
        );
        wrong(
            envelope.verify(
                &public,
                "pc-1",
                "requests.concrete",
                &json!({"template":"shell"}),
                None,
                1_000_100,
            ),
            "does not match",
        );
        wrong(
            envelope.verify(
                &public,
                "pc-1",
                "requests.execute",
                &payload,
                None,
                1_000_100,
            ),
            "does not match",
        );
        wrong(
            envelope.verify(
                &public,
                "pc-1",
                "requests.concrete",
                &payload,
                Some(ID),
                1_000_100,
            ),
            "does not match",
        );
        wrong(
            envelope.verify(
                &public,
                "pc-1",
                "requests.concrete",
                &payload,
                None,
                900_000,
            ),
            "future",
        );
        let (_, other_public) = generate().unwrap();
        wrong(
            envelope.verify(
                &other_public,
                "pc-1",
                "requests.concrete",
                &payload,
                None,
                1_000_100,
            ),
            "signature",
        );
        let mut longer = envelope.clone();
        longer.expires_ms += 1;
        wrong(
            longer.verify(
                &public,
                "pc-1",
                "requests.concrete",
                &payload,
                None,
                1_000_100,
            ),
            "signature",
        );
        let mut forever = envelope.clone();
        forever.expires_ms = forever.issued_ms + MAX_LIFETIME_MS + 1;
        wrong(
            forever.verify(
                &public,
                "pc-1",
                "requests.concrete",
                &payload,
                None,
                1_000_100,
            ),
            "lifetime",
        );
        let mut renamed = envelope.clone();
        renamed.node_id = "pc-2".into();
        wrong(
            renamed.verify(
                &public,
                "pc-2",
                "requests.concrete",
                &payload,
                None,
                1_000_100,
            ),
            "signature",
        );
    }

    #[test]
    fn lifetimes_and_enrollments_are_bounded() {
        let (key, public) = generate().unwrap();
        assert!(
            Envelope::sign(
                &key,
                ID,
                "pc",
                "k",
                &json!({}),
                None,
                1,
                MAX_LIFETIME_MS + 1
            )
            .is_err()
        );
        assert!(Envelope::sign(&key, "not-a-uuid", "pc", "k", &json!({}), None, 1, 1000).is_err());
        let (code, digest) = enrollment_code();
        assert_eq!(code_sha256(&code), digest);
        let enrollment = Enrollment {
            schema_version: 1,
            principal_id: ID.into(),
            code,
            public_key: public,
        };
        enrollment.validate().unwrap();
        assert!(
            Enrollment {
                public_key: "AAAA".into(),
                ..enrollment.clone()
            }
            .validate()
            .is_err()
        );
        assert!(validate_name("eve").is_ok());
        assert!(validate_name(" ").is_err());
    }
}
