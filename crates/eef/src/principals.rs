//! Principals on the coordinator: owner commands, enrollment and the check of
//! every signed request (see eefn::principal for the wire format).
//!
//! Only the owner creates, lists and revokes principals, through the local
//! loopback API (`eef principals ...`). A principal can never create, widen or
//! approve anything by itself: being signed adds who asked, not permission.
use crate::jobs::JobStore;
use anyhow::{Result, bail};
use eefn::principal::{Enrollment, Envelope};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MAX_PRINCIPALS: usize = 256;
pub const MAX_ACCEPTED: usize = 10_000;
pub const WIRE_FIELD: &str = "principal";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Created by the owner; its eef node has not enrolled a key yet.
    Pending,
    Active,
    Revoked,
}
impl State {
    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "pending" => Self::Pending,
            "active" => Self::Active,
            "revoked" => Self::Revoked,
            _ => bail!("Damaged principal state"),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Principal {
    pub principal_id: String,
    pub name: String,
    pub node_id: String,
    pub state: State,
    /// Its requests run only on PCs whose own bypass switch is on.
    pub needs_bypass: bool,
    #[serde(skip)]
    pub public_key: Option<String>,
    pub created_ms: u64,
    pub enrolled_ms: Option<u64>,
    pub revoked_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Accepted {
    pub sequence: u64,
    pub principal_id: String,
    pub node_id: String,
    pub kind: String,
    pub operation_id: Option<String>,
    pub accepted_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, clap::Subcommand)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum PrincipalsCommand {
    /// List principals and their recent signed requests.
    Show {},
    /// Create a principal for one eef node; prints its one-time enrollment code.
    Create {
        #[arg(long)]
        node: String,
        #[arg(long)]
        name: String,
        /// Its requests run only on PCs whose own bypass switch is on, also
        /// after you approve them (docs/PRINCIPALS.md). For an AI, for example.
        #[arg(long)]
        #[serde(default)]
        needs_bypass: bool,
    },
    /// Revoke a principal; its signed requests are refused from now on.
    Revoke {
        #[arg(long)]
        id: String,
    },
}

impl PrincipalsCommand {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Show {} => Ok(()),
            Self::Create { node, name, .. } => {
                eefn::network::validate_remote_node_id(node)?;
                eefn::principal::validate_name(name)
            }
            Self::Revoke { id } => eefn::principal::validate_id(id),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrincipalsRequest {
    pub schema_version: u32,
    pub expected_runtime_id: String,
    pub command: PrincipalsCommand,
}

pub fn report(store: &JobStore, runtime_id: &str) -> Result<Value> {
    Ok(
        json!({"schema_version":1,"success":true,"report_type":"coordinator_principals",
        "runtime_id":runtime_id,"principals":store.principal_list()?,
        "recent_requests":store.principal_requests(50)?,"execution_authorized":false,
        "note":"A principal identifies which automation on which eef node asked. It grants nothing; its requests still need approval."}),
    )
}

/// Run an owner command. The enrollment code is returned once and never stored.
pub fn command(
    store: &JobStore,
    runtime_id: &str,
    command: &PrincipalsCommand,
    now: u64,
) -> Result<Value> {
    command.validate()?;
    let mut result = match command {
        PrincipalsCommand::Show {} => report(store, runtime_id)?,
        PrincipalsCommand::Create {
            node,
            name,
            needs_bypass,
        } => {
            let id = uuid::Uuid::new_v4().to_string();
            let (code, digest) = eefn::principal::enrollment_code();
            let principal = store.principal_create(&id, name, node, &digest, *needs_bypass, now)?;
            let mut result = report(store, runtime_id)?;
            result["created"] = json!(principal);
            result["enrollment_code"] = json!(code);
            result["private"] = json!(true);
            result["next_step"] = json!(format!(
                "On the eef node {node}, run: eefn principals enroll --principal-id {id} --code <code>. The code works once, only from that eef node."
            ));
            result
        }
        PrincipalsCommand::Revoke { id } => {
            let principal = store.principal_revoke(id, now)?;
            let mut result = report(store, runtime_id)?;
            result["revoked"] = json!(principal);
            result
        }
    };
    result["changed"] = json!(!matches!(command, PrincipalsCommand::Show {}));
    Ok(result)
}

/// Enrollment sent by an eef node over its session.
pub fn enroll(
    store: &JobStore,
    session_node: &str,
    credential_transport: bool,
    payload: &Value,
    now: u64,
) -> Result<Value> {
    if !credential_transport {
        bail!("Principal enrollment needs the eef node's own pinned-TLS connection")
    }
    let enrollment: Enrollment = serde_json::from_value(payload.clone())?;
    enrollment.validate()?;
    let principal = store.principal_enroll(
        &enrollment.principal_id,
        session_node,
        &eefn::principal::code_sha256(&enrollment.code),
        &enrollment.public_key,
        now,
    )?;
    Ok(
        json!({"schema_version":1,"success":true,"report_type":"principal_enrolled","principal":principal}),
    )
}

/// Check a submission's principal signature; None when it carries none.
///
/// Refused unless: the session is the eef node's own pinned-TLS connection,
/// the principal is active and bound to that eef node, the signature covers
/// exactly this kind, payload and operation, it has not expired, and its nonce
/// was never used before (checked and recorded atomically in the journal).
pub fn verify_submission(
    store: &JobStore,
    message: &Value,
    session_node: &str,
    credential_transport: bool,
    now: u64,
) -> Result<Option<Accepted>> {
    let Some(raw) = message.get(WIRE_FIELD) else {
        return Ok(None);
    };
    if !credential_transport {
        bail!("Principal requests need the eef node's own pinned-TLS connection")
    }
    let envelope: Envelope = serde_json::from_value(raw.clone())
        .map_err(|_| anyhow::anyhow!("Invalid principal request envelope"))?;
    let kind = message["kind"].as_str().unwrap_or("message");
    let operation_id = message.get("operation_id").and_then(Value::as_str);
    let Some(principal) = store
        .principal_get(&envelope.principal_id)?
        .filter(|p| p.state == State::Active && p.node_id == session_node)
    else {
        bail!("Principal is unknown, not enrolled, revoked or bound to another eef node")
    };
    let public_key = principal.public_key.unwrap_or_default();
    envelope.verify(
        &public_key,
        session_node,
        kind,
        &message["payload"],
        operation_id,
        now,
    )?;
    store
        .principal_accept(
            &envelope.principal_id,
            session_node,
            &public_key,
            &envelope.nonce,
            envelope.expires_ms,
            kind,
            operation_id,
            now,
        )
        .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        store: std::sync::Arc<JobStore>,
        id: String,
        key: String,
    }

    fn enrolled(node: &str) -> Fixture {
        let store = JobStore::in_memory().unwrap();
        let created = command(
            &store,
            "rt",
            &PrincipalsCommand::Create {
                node: node.into(),
                name: "eve".into(),
                needs_bypass: false,
            },
            1,
        )
        .unwrap();
        let id = created["created"]["principal_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let code = created["enrollment_code"].as_str().unwrap().to_owned();
        assert_eq!(created["created"]["state"], "pending");
        assert!(created["created"].get("public_key").is_none());
        let (key, public_key) = eefn::principal::generate().unwrap();
        let enrollment =
            json!({"schema_version":1,"principal_id":id,"code":code,"public_key":public_key});
        // Only over the eef node's own pinned connection, only from that eef node.
        assert!(enroll(&store, node, false, &enrollment, 2).is_err());
        assert!(enroll(&store, "another-pc", true, &enrollment, 2).is_err());
        assert!(enroll(&store, node, true, &json!({"schema_version":1,"principal_id":id,"code":"wrong","public_key":public_key}), 2).is_err());
        enroll(&store, node, true, &enrollment, 2).unwrap();
        // The code works once.
        assert!(enroll(&store, node, true, &enrollment, 3).is_err());
        Fixture { store, id, key }
    }

    fn message(f: &Fixture, node: &str, now: u64) -> Value {
        let payload = json!({"template":"system_info"});
        let envelope = Envelope::sign(
            &f.key,
            &f.id,
            node,
            "requests.concrete",
            &payload,
            None,
            now,
            30_000,
        )
        .unwrap();
        json!({"type":"submit","kind":"requests.concrete","payload":payload,"principal":envelope})
    }

    #[test]
    fn a_signed_request_is_accepted_once_and_logged() {
        let f = enrolled("pc-1");
        let signed = message(&f, "pc-1", 10_000);
        let accepted = verify_submission(&f.store, &signed, "pc-1", true, 10_100)
            .unwrap()
            .unwrap();
        assert_eq!(
            (accepted.principal_id.as_str(), accepted.kind.as_str()),
            (f.id.as_str(), "requests.concrete")
        );
        // Replay of the same signed request is refused.
        let replay = verify_submission(&f.store, &signed, "pc-1", true, 10_200).unwrap_err();
        assert!(replay.to_string().contains("replay"), "{replay}");
        assert_eq!(f.store.principal_requests(10).unwrap().len(), 1);
        // A submission without a principal is unchanged.
        assert!(
            verify_submission(
                &f.store,
                &json!({"kind":"requests.concrete"}),
                "pc-1",
                true,
                1
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn expired_wrong_node_plaintext_tampered_and_revoked_requests_are_refused() {
        let f = enrolled("pc-1");
        let expired =
            verify_submission(&f.store, &message(&f, "pc-1", 10_000), "pc-1", true, 40_001)
                .unwrap_err();
        assert!(expired.to_string().contains("expired"), "{expired}");
        // Signed for its own eef node but sent by another one.
        assert!(
            verify_submission(&f.store, &message(&f, "pc-1", 10_000), "pc-2", true, 10_100)
                .is_err()
        );
        // Claims another eef node.
        assert!(
            verify_submission(&f.store, &message(&f, "pc-2", 10_000), "pc-2", true, 10_100)
                .is_err()
        );
        assert!(
            verify_submission(
                &f.store,
                &message(&f, "pc-1", 10_000),
                "pc-1",
                false,
                10_100
            )
            .is_err()
        );
        let mut tampered = message(&f, "pc-1", 10_000);
        tampered["payload"] = json!({"template":"shell"});
        assert!(verify_submission(&f.store, &tampered, "pc-1", true, 10_100).is_err());
        assert!(
            f.store.principal_requests(10).unwrap().is_empty(),
            "nothing refused is logged as accepted"
        );
        command(
            &f.store,
            "rt",
            &PrincipalsCommand::Revoke { id: f.id.clone() },
            20_000,
        )
        .unwrap();
        let revoked =
            verify_submission(&f.store, &message(&f, "pc-1", 20_100), "pc-1", true, 20_200)
                .unwrap_err();
        assert!(revoked.to_string().contains("revoked"), "{revoked}");
        let shown = report(&f.store, "rt").unwrap();
        assert_eq!(shown["principals"][0]["state"], "revoked");
    }

    #[test]
    fn needs_bypass_is_kept_with_the_principal_and_its_plans() {
        let store = JobStore::in_memory().unwrap();
        let create = |needs_bypass| {
            let command_ = PrincipalsCommand::Create {
                node: "pc-1".into(),
                name: "assistant".into(),
                needs_bypass,
            };
            let made = command(&store, "rt", &command_, 1).unwrap();
            assert_eq!(made["created"]["needs_bypass"], needs_bypass);
            made["created"]["principal_id"].as_str().unwrap().to_owned()
        };
        let (limited, ordinary) = (create(true), create(false));
        assert!(store.principal_get(&limited).unwrap().unwrap().needs_bypass);
        assert!(
            !store
                .principal_get(&ordinary)
                .unwrap()
                .unwrap()
                .needs_bypass
        );
        store.principal_plan_needs_bypass("plan-1").unwrap();
        store.principal_plan_needs_bypass("plan-1").unwrap();
        assert!(store.plan_needs_bypass("plan-1").unwrap());
        assert!(!store.plan_needs_bypass("plan-2").unwrap());
        // Without the field, as an older client sends it, nothing is limited.
        let old: PrincipalsCommand =
            serde_json::from_value(json!({"operation":"create","node":"a","name":"b"})).unwrap();
        assert!(matches!(
            old,
            PrincipalsCommand::Create {
                needs_bypass: false,
                ..
            }
        ));
    }

    #[test]
    fn a_pending_principal_cannot_sign_and_commands_are_bounded() {
        let store = JobStore::in_memory().unwrap();
        let created = command(
            &store,
            "rt",
            &PrincipalsCommand::Create {
                node: "pc-1".into(),
                name: "eve".into(),
                needs_bypass: false,
            },
            1,
        )
        .unwrap();
        let id = created["created"]["principal_id"].as_str().unwrap();
        let (key, _) = eefn::principal::generate().unwrap();
        let payload = json!({});
        let envelope = Envelope::sign(
            &key,
            id,
            "pc-1",
            "requests.concrete",
            &payload,
            None,
            10,
            30_000,
        )
        .unwrap();
        let signed = json!({"kind":"requests.concrete","payload":payload,"principal":envelope});
        assert!(verify_submission(&store, &signed, "pc-1", true, 20).is_err());
        assert!(
            PrincipalsCommand::Create {
                node: "pc-1".into(),
                name: String::new(),
                needs_bypass: false,
            }
            .validate()
            .is_err()
        );
        assert!(
            PrincipalsCommand::Revoke { id: "x".into() }
                .validate()
                .is_err()
        );
        assert!(
            serde_json::from_value::<PrincipalsCommand>(json!({"operation":"grant","id":id}))
                .is_err()
        );
    }
}
