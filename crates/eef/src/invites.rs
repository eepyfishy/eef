//! Invites on the coordinator (see eefn::invites for the exchange).
//!
//! Only the owner makes and cancels them, through the local loopback API
//! (`eef invites ...`). An invite adds one PC, or as many as the owner said,
//! each as a borrowed one unless the owner said otherwise for that exact eef
//! node. It can give them a role (crate::roles) and grants nothing else.
use anyhow::{Context, Result, bail};
use eefn::authentication::AuthenticationPolicy;
use eefn::invites::{Invitation, JoinRequest, Refusal};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Weak;

pub const MAX_OPEN: usize = 32;
/// Finished invites kept for the owner to look back at.
pub const MAX_KEPT: usize = 200;
pub const DEFAULT_MINUTES: u32 = 60;
pub const MAX_MINUTES: u32 = 7 * 24 * 60;
const NOTE: &str = "An invite adds one PC, or as many as you chose. Each PC starts as borrowed: nothing runs on it unless a request names it, until eef nodes trust says otherwise.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Open,
    Used,
    Cancelled,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Invite {
    pub invite_id: String,
    pub label: Option<String>,
    /// The only eef node that may use it, when the owner named one.
    pub node_id: Option<String>,
    pub owned: bool,
    pub rejoin: bool,
    pub created_ms: u64,
    pub expires_ms: u64,
    pub state: State,
    pub used_by: Option<String>,
    pub used_ms: Option<u64>,
    pub connect_key: Option<String>,
    /// How many PCs may join with it; 0 without a limit.
    pub max_uses: u32,
    /// The role each of them gets.
    pub role: Option<String>,
    /// Who joined with it, first to last.
    pub uses: Vec<Use>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Use {
    pub node_id: String,
    pub used_ms: u64,
}

impl Invite {
    /// Whether it is for more than one PC.
    pub(crate) fn several(&self) -> bool {
        self.max_uses != 1
    }
}

/// A PC that joined with an invite for several, as the connect helper keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Joined {
    pub invite_id: String,
    pub place: String,
    pub connect_key: String,
    pub pair_key: String,
}

fn default_minutes() -> u32 {
    DEFAULT_MINUTES
}
fn one() -> u32 {
    1
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, clap::Subcommand)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum InvitesCommand {
    /// List invites and which eef node used each.
    Show {},
    /// Make an invite; prints its private code once.
    Create {
        /// How long it can be used, from 5 minutes to 7 days, or 0 until you
        /// cancel it.
        #[arg(long, default_value_t = DEFAULT_MINUTES)]
        #[serde(default = "default_minutes")]
        minutes: u32,
        /// How many PCs may join with it, up to 100, or 0 without a limit.
        #[arg(long, default_value_t = 1)]
        #[serde(default = "one")]
        uses: u32,
        /// The role every PC that joins with it gets, by its id.
        #[arg(long)]
        #[serde(default)]
        role: Option<String>,
        /// Where the other PC reaches this coordinator, as host:port. Repeat
        /// for up to 4. Left out, this PC's own addresses are used.
        #[arg(long = "address")]
        #[serde(default)]
        addresses: Vec<String>,
        /// A note for your own list.
        #[arg(long)]
        #[serde(default)]
        label: Option<String>,
        /// Allow only this eef node to use it.
        #[arg(long)]
        #[serde(default)]
        node: Option<String>,
        /// The named eef node is your own PC, not a borrowed one.
        #[arg(long, requires = "node")]
        #[serde(default)]
        owned: bool,
        /// The named eef node was in this network before; replace its sign-in.
        #[arg(long, requires = "node")]
        #[serde(default)]
        rejoin: bool,
        /// Settings for the connect helper, passed on unread. Left out, they
        /// come from the eef.connect module on this PC when it is enabled.
        #[arg(skip)]
        #[serde(default)]
        connect: Option<Value>,
        /// The eef node whose model the new one may ask; made with
        /// `eefn lend invite` there, which also lets it.
        #[arg(skip)]
        #[serde(default)]
        model_from: Option<String>,
    },
    /// Cancel an invite. Who joined with it already stays.
    Cancel {
        #[arg(long)]
        id: String,
    },
}
impl InvitesCommand {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Show {} => Ok(()),
            Self::Cancel { id } => eefn::invites::validate_id(id),
            Self::Create {
                minutes,
                uses,
                role: _,
                addresses,
                label,
                node,
                owned,
                rejoin,
                connect,
                model_from,
            } => {
                if *minutes != 0 && !(5..=MAX_MINUTES).contains(minutes) {
                    bail!("an invite lasts from 5 minutes to 7 days, or 0 until it is cancelled")
                }
                if *uses != eefn::invites::NO_LIMIT && !(1..=eefn::invites::MAX_USES).contains(uses)
                {
                    bail!(
                        "an invite lets in 1 to {} PCs, or 0 for no limit",
                        eefn::invites::MAX_USES
                    )
                }
                if *uses != 1 && (node.is_some() || model_from.is_some()) {
                    bail!("an invite for one eef node, or one that lends a model, works once")
                }
                if !addresses.is_empty() {
                    eefn::invites::validate_addresses(addresses)?;
                }
                if let Some(label) = label {
                    eefn::principal::validate_name(label)?;
                }
                match node {
                    Some(node) => eefn::network::validate_remote_node_id(node)?,
                    None if *owned || *rejoin => {
                        bail!("name the eef node when it is your own or was here before")
                    }
                    None => {}
                }
                if let Some(node) = model_from {
                    eefn::network::validate_remote_node_id(node)?;
                }
                connect
                    .as_ref()
                    .map_or(Ok(()), eefn::invites::validate_connect)
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvitesRequest {
    pub schema_version: u32,
    pub expected_runtime_id: String,
    pub command: InvitesCommand,
}

struct Desk(Weak<crate::Runtime>);
impl eefn::invites::Authority for Desk {
    fn redeem(
        &self,
        invite_id: String,
        request: JoinRequest,
    ) -> BoxFuture<'static, Result<(), Refusal>> {
        let runtime = self.0.clone();
        Box::pin(async move {
            let runtime = runtime.upgrade().ok_or(Refusal::Unavailable)?;
            // The caller may hang up; a started change still runs to its end.
            tokio::spawn(async move { runtime.redeem_invite(&invite_id, &request).await })
                .await
                .unwrap_or(Err(Refusal::Unavailable))
        })
    }
}
pub(crate) fn authority(
    runtime: &std::sync::Arc<crate::Runtime>,
) -> std::sync::Arc<dyn eefn::invites::Authority> {
    std::sync::Arc::new(Desk(std::sync::Arc::downgrade(runtime)))
}

fn saved_policy(value: &Value) -> Result<AuthenticationPolicy> {
    AuthenticationPolicy::parse(value.pointer("/node/authentication"))
}

impl crate::Runtime {
    /// Owner-only invite commands from the local loopback API.
    pub async fn invite_command(&self, request: InvitesRequest) -> Result<Value> {
        if request.schema_version != 1 || request.expected_runtime_id != self.instance_id {
            bail!("invite command schema or runtime does not match")
        }
        request.command.validate()?;
        let now = eefn::protocol::now_ms();
        let mut result = json!({"schema_version":1,"success":true,"report_type":"coordinator_invites",
            "runtime_id":self.instance_id,"execution_authorized":false,"note":NOTE,
            "changed":!matches!(request.command, InvitesCommand::Show {})});
        match request.command {
            InvitesCommand::Show {} => {}
            InvitesCommand::Cancel { id } => {
                result["cancelled"] = json!(self.engine.store.invite_cancel(&id, now)?);
            }
            create @ InvitesCommand::Create { .. } => {
                let (invite, code, connect) = self.create_invite(create, now).await?;
                result["created"] = json!(invite);
                result["code"] = json!(code);
                result["connect_from_anywhere"] = json!(connect);
                result["private"] = json!(true);
                result["next_step"] = json!(
                    "On the other PC run eefn connection join and paste the code. Send it privately: whoever uses it first joins."
                );
            }
        }
        result["invites"] = json!(self.engine.store.invite_list(now)?);
        Ok(result)
    }

    async fn create_invite(
        &self,
        command: InvitesCommand,
        now: u64,
    ) -> Result<(Invite, String, bool)> {
        let InvitesCommand::Create {
            minutes,
            uses,
            role,
            addresses,
            label,
            node,
            owned,
            rejoin,
            connect,
            model_from,
        } = command
        else {
            bail!("not an invite to create")
        };
        if let Some(role) = &role
            && !self.roles.load()?.roles.iter().any(|r| r.id == *role)
        {
            bail!("no role {role}")
        }
        let addresses = if addresses.is_empty() {
            eefn::network::own_addresses(
                &self.config.string("node.host", "0.0.0.0"),
                self.node_server.port(),
                eefn::invites::MAX_ADDRESSES,
            )
        } else {
            addresses
        };
        // Nobody needs the helper to reach this PC from this PC.
        let helper = (!addresses.iter().all(|a| a.starts_with("127.0.0.1:")))
            .then(eefn::connect_helper::Helper::on_this_pc)
            .flatten();
        let connect = match (connect, helper) {
            (None, Some(helper)) => match helper.id().await {
                Ok(id) => Some(eefn::connect_helper::invite_settings(&id)),
                Err(error) => {
                    // The invite's addresses still work.
                    tracing::warn!(
                        error = format!("{error:#}"),
                        "invite made without the connect helper"
                    );
                    None
                }
            },
            (connect, _) => connect,
        };
        let _changing = self.credential_changes.lock().await;
        let known = node.clone();
        let (policy, new_identity) = self.config.edit_for_restart(|value| {
            let mut policy = saved_policy(value)?;
            if !rejoin && known.is_some_and(|node| policy.credentials.contains_key(&node)) {
                bail!(
                    "this eef node was in the network before; add --rejoin to replace its sign-in"
                )
            }
            let new_identity = policy.tls.is_none();
            if new_identity {
                policy.tls = Some(eefn::tls::CoordinatorIdentity::generate()?);
                save_policy(value, &policy)?;
            }
            Ok(((policy, new_identity), new_identity))
        })?;
        if new_identity {
            self.apply_saved_credentials(&policy).await?;
        }
        let invite = Invite {
            invite_id: uuid::Uuid::new_v4().to_string(),
            label,
            node_id: node,
            owned,
            rejoin,
            created_ms: now,
            expires_ms: match minutes {
                0 => eefn::invites::NEVER_MS,
                minutes => now + u64::from(minutes) * 60_000,
            },
            state: State::Open,
            used_by: None,
            used_ms: None,
            connect_key: None,
            max_uses: uses,
            role,
            uses: Vec::new(),
        };
        let secret = eefn::invites::generate_secret();
        let code = Invitation {
            schema_version: eefn::invites::SCHEMA_VERSION,
            invite_id: invite.invite_id.clone(),
            secret: secret.clone(),
            addresses,
            coordinator_certificate: policy
                .tls
                .context("coordinator identity unavailable")?
                .certificate,
            expires_ms: invite.expires_ms,
            node_id: invite.node_id.clone(),
            connect,
            model_from,
            max_uses: (uses != 1).then_some(uses),
        };
        let join_key = code
            .connect
            .is_some()
            .then(|| eefn::invites::join_key(&secret))
            .transpose()?
            .map(|key| {
                key.iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
            });
        let code = code.encode()?;
        self.engine.store.invite_create(
            &invite,
            &eefn::invites::secret_sha256(&secret),
            join_key.as_deref(),
            now,
        )?;
        Ok((invite, code, join_key.is_some()))
    }

    /// Open invites made with connect settings: id and join key (hex).
    pub fn invite_join_keys(&self) -> Result<Vec<(String, String)>> {
        self.engine.store.invite_join_keys(eefn::protocol::now_ms())
    }

    /// PCs that joined with invites for several, for the connect helper.
    pub(crate) fn invite_joined(&self) -> Result<Vec<Joined>> {
        self.engine.store.invite_joined()
    }

    /// Add the eef node that presents an invite. Takes effect at once.
    pub async fn redeem_invite(
        &self,
        invite_id: &str,
        request: &JoinRequest,
    ) -> Result<(), Refusal> {
        request.validate().map_err(|_| Refusal::NotAccepted)?;
        let _changing = self.credential_changes.lock().await;
        let trust = self.registry.node_trust();
        let connected = self.node_server.registered_nodes().await;
        let node = &request.node_id;
        let now = eefn::protocol::now_ms();
        let outcome = self.config.edit_for_restart(|value| {
            let mut policy = saved_policy(value)?;
            let mut next = policy.clone();
            next.credentials
                .insert(node.clone(), Some(request.credential.clone()));
            let usable = next
                .validate()
                .and_then(|()| next.validate_legacy_key(&self.config.string("node.psk", "")));
            if let Err(error) = usable {
                tracing::warn!(%error, "an invite could not be used");
                return Ok((Err(Refusal::Unavailable), false));
            }
            let entry = policy.credentials.get(node).cloned();
            let used = self
                .engine
                .store
                .invite_use(invite_id, request, now, |invite| {
                    let known = if invite.node_id.is_some() {
                        entry.is_some() && !invite.rejoin
                    } else {
                        entry.is_some()
                            || trust.records().contains_key(node)
                            || connected.contains_key(node)
                    };
                    if known || *node == self.coordinator_id {
                        return Err(Refusal::NodeIdKnown);
                    }
                    Ok(())
                })?;
            let invite = match used {
                Ok(invite) => invite,
                Err(refusal) => return Ok((Err(refusal), false)),
            };
            let first = invite.used_ms == Some(now);
            // A repeat may only finish what the first try began: it never
            // brings back an eef node that was removed or changed since.
            let changed = match &entry {
                Some(Some(saved)) if *saved == request.credential => false,
                None => true,
                Some(_) if first => true,
                Some(_) => return Ok((Err(Refusal::AlreadyUsed), false)),
            };
            if changed {
                save_policy(value, &next)?;
                policy = next;
            }
            Ok((Ok((invite, policy, changed)), changed))
        });
        let (invite, policy, changed) = outcome.map_err(|error| {
            tracing::warn!(%error, "an invite could not be finished");
            Refusal::Unavailable
        })??;
        if invite.owned && !trust.records().contains_key(node) {
            let owned = crate::node_trust::Trust::OwnerControlled;
            match self.engine.store.node_trust_set(
                node,
                owned,
                crate::node_trust::Reason::OwnerCommand,
                now,
            ) {
                Ok(_) => trust.record(node, owned),
                Err(error) => tracing::warn!(%error, "invited eef node left borrowed"),
            }
        }
        // Before it can sign in, so that nothing it asks first goes by less.
        // Only the first time: a repeat never brings back a role taken since.
        if changed && let Some(role) = &invite.role {
            let give = crate::roles::Change::Give {
                id: role.clone(),
                node: node.clone(),
            };
            if let Err(error) = self.change_roles(&give).await {
                tracing::warn!(%error, "an invited eef node did not get its role");
            }
        }
        if let Err(error) = self.apply_saved_credentials(&policy).await {
            tracing::warn!(%error, "an invited eef node can sign in only after a restart");
            return Err(Refusal::Unavailable);
        }
        if changed && invite.rejoin {
            let kept = Some(invite.invite_id.as_str());
            if let Err(error) = self.credential_replaced(node, kept, false).await {
                tracing::warn!(%error, "earlier connect keys of an eef node were not dropped");
            }
        }
        if changed {
            self.bus
                .publish(
                    "node.invite_used",
                    json!({"invite_id":invite.invite_id,"node_id":node,"owned":invite.owned,"role":invite.role}),
                )
                .await;
        }
        Ok(())
    }

    /// Put saved credentials in force now, ending sessions they no longer
    /// allow. The caller holds `credential_changes`, so an older policy can
    /// never replace a newer one.
    pub(crate) async fn apply_saved_credentials(
        &self,
        policy: &AuthenticationPolicy,
    ) -> Result<()> {
        // Known before the first sign-in, or the eef node would count as one
        // on the old shared key, which starts as the owner's.
        self.registry
            .node_trust()
            .add_credentialed(policy.credentials.keys().cloned());
        let ended = self
            .node_server
            .apply_authentication(policy.clone())
            .await?;
        if let Some(identity) = &policy.tls
            && let Err(error) = eefn::setup::publish_local_certificate(
                self.node_server.port(),
                &identity.fingerprint()?,
            )
        {
            tracing::warn!(%error, "this PC's own eef node cannot check who this is");
        }
        if !ended.is_empty() {
            tracing::info!(nodes = ?ended, "ended sessions whose sign-in was removed or replaced");
        }
        Ok(())
    }
}

pub(crate) fn save_policy(value: &mut Value, policy: &AuthenticationPolicy) -> Result<()> {
    if !value["node"].is_object() {
        value["node"] = json!({});
    }
    value["node"]["authentication"] = serde_json::to_value(policy)?;
    Ok(())
}

#[cfg(test)]
#[path = "invites_tests.rs"]
mod tests;
