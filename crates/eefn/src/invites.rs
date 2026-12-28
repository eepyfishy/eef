//! One-use invites: how a new PC joins an eef network. The coordinator keeps
//! only a hash of an invite's secret. The joining eef node makes its own
//! credential and sends it once, inside TLS pinned to the coordinator's
//! certificate from the invite, so a used, expired or cancelled invite is
//! worth nothing to whoever finds it later.
use crate::connect_helper::Helper;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::time::timeout;

pub const SCHEMA_VERSION: u32 = 3;
pub const MAX_ADDRESSES: usize = 4;
/// How many PCs one invite may let in, unless it has no limit (`NO_LIMIT`).
pub const MAX_USES: u32 = 100;
pub const NO_LIMIT: u32 = 0;
/// When an invite ends that works until it is cancelled: the year 9999, which
/// every program that reads an invite's end understands.
pub const NEVER_MS: u64 = 253_402_300_799_000;
/// Bounds the connect helper's own block, which eef passes on unread.
pub const MAX_CONNECT_BYTES: usize = 2048;
pub const MAX_CODE_BYTES: usize = 8192;
pub(crate) const MAX_REQUEST_BYTES: usize = 1024;
const MAX_ANSWER_BYTES: usize = 1024;
const SELECTOR: &str = "node_invite";
const STEP: Duration = Duration::from_secs(10);
const JOIN_NOTE: &str = "This eef node joined with its own credential and is restarting its connection. Feature permissions are unchanged; the coordinator treats it as a borrowed PC unless its owner decided otherwise.";
const BACKUP_NOTE: &str = "This eef node stays in its network. It uses the backup coordinator only while the main one cannot be used, and returns by itself.";

/// Why an invite was not accepted. Everything but `NotAccepted` is told only
/// to someone who holds the invite's secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    NotAccepted,
    Expired,
    Cancelled,
    AlreadyUsed,
    /// The invite was made for another eef node.
    OtherNode,
    /// The network already knows an eef node with this id.
    NodeIdKnown,
    /// The coordinator could not finish; the same invite may be tried again.
    Unavailable,
}
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotAccepted => {
                "the coordinator did not accept this invite; check that the whole code was copied"
            }
            Self::Expired => "this invite has expired; ask for a new one",
            Self::Cancelled => "this invite was cancelled; ask for a new one",
            Self::AlreadyUsed => "this invite was already used by another eef node; ask for a new one",
            Self::OtherNode => "this invite was made for another eef node; ask for one for this PC",
            Self::NodeIdKnown => {
                "the network already knows an eef node with this id; its owner can make an invite for exactly this node id"
            }
            Self::Unavailable => {
                "the coordinator could not finish joining this eef node; try the same invite again"
            }
        })
    }
}

/// The coordinator's side: checks, uses up and applies an invite.
pub trait Authority: Send + Sync {
    fn redeem(
        &self,
        invite_id: String,
        request: JoinRequest,
    ) -> BoxFuture<'static, Result<(), Refusal>>;
}

/// The code a person passes on. Private until it is used or expires.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invitation {
    pub schema_version: u32,
    pub invite_id: String,
    pub secret: String,
    pub addresses: Vec<String>,
    pub coordinator_certificate: String,
    pub expires_ms: u64,
    /// Set when the invite is for one known eef node only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// Settings for the optional connect helper, which defines its contents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect: Option<Value>,
    /// The eef node that lets whoever joins ask its model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_from: Option<String>,
    /// How many PCs may join with it, 0 without a limit. Left out for one, so
    /// an older eefn can still read that; it cannot join with one for several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<u32>,
}
impl std::fmt::Debug for Invitation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Invitation([PRIVATE])")
    }
}
impl Invitation {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != SCHEMA_VERSION {
            bail!("unsupported invite; both PCs need a matching eef version")
        }
        validate_id(&self.invite_id)?;
        validate_secret(&self.secret)?;
        validate_addresses(&self.addresses)?;
        crate::tls::client_config(&self.coordinator_certificate)?;
        for node in [&self.node_id, &self.model_from].into_iter().flatten() {
            crate::network::validate_remote_node_id(node)?;
        }
        if let Some(connect) = &self.connect {
            validate_connect(connect)?;
        }
        if self
            .max_uses
            .is_some_and(|uses| uses != NO_LIMIT && !(2..=MAX_USES).contains(&uses))
        {
            bail!("an invite for several PCs lets in 2 to {MAX_USES}")
        }
        Ok(())
    }
    pub fn encode(&self) -> Result<String> {
        self.validate()?;
        let code = STANDARD.encode(serde_json::to_vec(self)?);
        if code.len() > MAX_CODE_BYTES {
            bail!("invite exceeds bounds")
        }
        Ok(code)
    }
    /// Accepts the line breaks and spaces chat programs add to long text.
    pub fn parse(code: &str) -> Result<Self> {
        let code = compact(code)?;
        let bytes = STANDARD
            .decode(&code)
            .map_err(|_| anyhow::anyhow!("this is not a complete eef invite"))?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("this is not a complete eef invite"))?;
        if value["schema_version"] == 2 {
            bail!(
                "this is a credential pairing code, not an invite; use eefn connection pair-stdin"
            )
        }
        let invitation: Self = serde_json::from_value(value).map_err(|_| {
            anyhow::anyhow!("unsupported invite; both PCs need a matching eef version")
        })?;
        invitation.validate()?;
        Ok(invitation)
    }
}

fn compact(code: &str) -> Result<String> {
    if code.len() > MAX_CODE_BYTES * 2 {
        bail!("invite exceeds bounds")
    }
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if code.is_empty() || code.len() > MAX_CODE_BYTES {
        bail!("invite is empty or exceeds bounds")
    }
    Ok(code)
}

/// Whether a code is one of these invites, to point people to the command.
pub fn looks_like_invite(code: &str) -> bool {
    compact(code)
        .ok()
        .and_then(|code| STANDARD.decode(code).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .is_some_and(|value| {
            value["schema_version"] == SCHEMA_VERSION && value["invite_id"].is_string()
        })
}

pub fn validate_id(id: &str) -> Result<()> {
    if uuid::Uuid::parse_str(id).map_or(true, |parsed| parsed.is_nil() || parsed.to_string() != id)
    {
        bail!("invalid invite id")
    }
    Ok(())
}
fn validate_secret(secret: &str) -> Result<()> {
    if !lower_hex(secret) {
        bail!("invalid invite secret")
    }
    Ok(())
}
/// 32 bytes, in the one spelling eef writes.
pub(crate) fn lower_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn validate_addresses(addresses: &[String]) -> Result<()> {
    if addresses.is_empty() || addresses.len() > MAX_ADDRESSES {
        bail!("an invite needs 1 to {MAX_ADDRESSES} addresses")
    }
    for (index, address) in addresses.iter().enumerate() {
        crate::network::validate_address(address, true)?;
        if addresses[..index].contains(address) {
            bail!("invite addresses must differ")
        }
    }
    Ok(())
}
pub fn validate_connect(connect: &Value) -> Result<()> {
    if !connect.is_object() || serde_json::to_vec(connect)?.len() > MAX_CONNECT_BYTES {
        bail!("invite connect settings must be an object of at most {MAX_CONNECT_BYTES} bytes")
    }
    Ok(())
}

pub fn generate_secret() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}
pub fn secret_sha256(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}
/// The key the connect helper proves instead of seeing the invite's secret.
pub fn join_key(secret: &str) -> Result<[u8; 32]> {
    validate_secret(secret)?;
    let secret = hex::decode(secret)?;
    let mut key = [0; 32];
    hkdf::Hkdf::<Sha256>::new(None, &secret)
        .expand(b"eef-connect join v1", &mut key)
        .map_err(|_| anyhow::anyhow!("join key derivation failed"))?;
    Ok(key)
}

/// The connect helper's secret for one PC that joined with an invite for
/// several. Made from its credential, which only it and the coordinator know,
/// so others with the same invite cannot look up its addresses.
pub fn pair_key(credential: &str) -> Result<String> {
    validate_secret(credential)?;
    let mut key = [0; 32];
    hkdf::Hkdf::<Sha256>::new(None, &hex::decode(credential)?)
        .expand(b"eef-connect pair v1", &mut key)
        .map_err(|_| anyhow::anyhow!("pair key derivation failed"))?;
    Ok(hex::encode(key))
}

/// Sent once inside pinned TLS. Never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinRequest {
    pub schema_version: u32,
    pub secret: String,
    pub node_id: String,
    /// Made by the joining eef node; the coordinator never chooses it.
    pub credential: String,
    /// The connect helper's public key on the joining PC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_key: Option<String>,
}
impl std::fmt::Debug for JoinRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JoinRequest([PRIVATE])")
    }
}
impl JoinRequest {
    pub(crate) fn parse(line: &[u8]) -> Result<Self> {
        let request: Self =
            serde_json::from_slice(line).map_err(|_| anyhow::anyhow!("invalid invite request"))?;
        request.validate()?;
        Ok(request)
    }
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1 {
            bail!("unsupported invite request")
        }
        validate_secret(&self.secret)?;
        crate::network::validate_remote_node_id(&self.node_id)?;
        if !lower_hex(&self.credential)
            || self.connect_key.as_deref().is_some_and(|k| !lower_hex(k))
        {
            bail!("invalid invite request")
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Answer {
    schema_version: u32,
    accepted: bool,
    reason: Option<Refusal>,
}
impl From<&Result<(), Refusal>> for Answer {
    fn from(result: &Result<(), Refusal>) -> Self {
        Self {
            schema_version: 1,
            accepted: result.is_ok(),
            reason: result.err(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selector {
    r#type: String,
    schema_version: u32,
    invite_id: String,
}
/// The invite named by a connection's first line, or None for another kind.
pub(crate) fn selected(line: &[u8]) -> Result<Option<String>> {
    let kind: Value =
        serde_json::from_slice(line).map_err(|_| anyhow::anyhow!("invalid credential selector"))?;
    if kind["type"] != SELECTOR {
        return Ok(None);
    }
    let selector: Selector =
        serde_json::from_value(kind).map_err(|_| anyhow::anyhow!("invalid invite selector"))?;
    if selector.schema_version != 1 {
        bail!("invalid invite selector")
    }
    validate_id(&selector.invite_id)?;
    Ok(Some(selector.invite_id))
}

async fn write_line<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    value: &impl Serialize,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

async fn ask(address: &str, invitation: &Invitation, request: &JoinRequest) -> Result<Answer> {
    let mut stream = timeout(STEP, tokio::net::TcpStream::connect(address))
        .await
        .context("connection timed out")??;
    let selector = Selector {
        r#type: SELECTOR.into(),
        schema_version: 1,
        invite_id: invitation.invite_id.clone(),
    };
    timeout(STEP, write_line(&mut stream, &selector)).await??;
    let config = crate::tls::client_config(&invitation.coordinator_certificate)?;
    // The secret leaves this PC only after the pinned certificate matched.
    let stream = timeout(
        STEP,
        crate::tls::connect(stream, &invitation.coordinator_certificate, config),
    )
    .await
    .context("coordinator TLS timed out")??;
    let (reader, mut writer) = tokio::io::split(stream);
    timeout(STEP, write_line(&mut writer, request)).await??;
    let mut reader = BufReader::new(reader);
    let line = timeout(
        STEP,
        crate::protocol::read_wire_line(&mut reader, MAX_ANSWER_BYTES),
    )
    .await
    .context("the coordinator's answer timed out")??
    .context("the coordinator closed the connection without an answer")?;
    let answer: Answer =
        serde_json::from_slice(&line).map_err(|_| anyhow::anyhow!("invalid invite answer"))?;
    if answer.schema_version != 1 || answer.accepted == answer.reason.is_some() {
        bail!("invalid invite answer")
    }
    Ok(answer)
}

/// Ask each address in turn, twice. `Ok(Err(_))` is the coordinator's refusal.
async fn redeem_at(
    addresses: &[String],
    invitation: &Invitation,
    request: &JoinRequest,
) -> Result<std::result::Result<String, Refusal>> {
    let mut failure = anyhow::anyhow!("no address answered");
    for _ in 0..2 {
        for address in addresses {
            match ask(address, invitation, request).await {
                Ok(answer) => return Ok(answer.reason.map_or(Ok(address.clone()), Err)),
                Err(error) => {
                    tracing::warn!(%address, %error, "invite address did not answer");
                    failure = error;
                }
            }
        }
    }
    Err(failure.context(
        "the coordinator could not be reached at any address in this invite; check the network and try the same invite again",
    ))
}

/// Use an invite at the first of its addresses that answers. Repeating the
/// same request is safe: the coordinator ties an invite to its first user.
pub async fn redeem(invitation: &Invitation, request: &JoinRequest) -> Result<String> {
    invitation.validate()?;
    request.validate()?;
    redeem_at(&invitation.addresses, invitation, request)
        .await?
        .map_err(|refusal| anyhow::anyhow!("{refusal}"))
}

/// How long the connect helper may take to find the coordinator.
const HELPER_WAIT: Duration = Duration::from_secs(120);

/// Joining through the connect helper on this PC.
struct HelperJoin {
    helper: Helper,
    /// What the pairing is called on this PC.
    name: String,
    /// This PC's helper key, sent with the request.
    id: String,
    host: String,
    listen: std::net::SocketAddr,
}
/// What a try with this invite is called. A pairing that works keeps its name
/// and stays until the coordinator accepted the new one: the same invite may
/// be used again, and refused.
fn free_name(invite_id: &str, places: &[crate::connect_helper::Place]) -> String {
    let works = places
        .iter()
        .any(|place| place.name == invite_id && place.expires_ms.is_none());
    if works {
        format!("{invite_id}-again")
    } else {
        invite_id.into()
    }
}

impl HelperJoin {
    /// None when the invite or this PC has no connect helper.
    async fn prepare(config: &Path, invitation: &Invitation) -> Option<Self> {
        let host = crate::connect_helper::invited_by(invitation.connect.as_ref())?;
        let helper = Helper::installed(config)?;
        let prepared = async {
            let id = helper.id().await?;
            let name = free_name(&invitation.invite_id, &helper.places().await?);
            // A repeated try starts over; the coordinator knows this PC's key.
            let _ = helper.remove(&name).await;
            let listen =
                std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?.local_addr()?;
            let key = hex::encode(join_key(&invitation.secret)?);
            helper
                .join(&name, &key, invitation.expires_ms, &host, listen)
                .await?;
            anyhow::Ok((name, id, listen))
        };
        match prepared.await {
            Ok((name, id, listen)) => Some(Self {
                helper,
                name,
                id,
                host,
                listen,
            }),
            Err(error) => {
                tracing::warn!(
                    error = format!("{error:#}"),
                    "joining without the connect helper"
                );
                None
            }
        }
    }

    /// Ask through the helper until it has found the coordinator.
    async fn redeem(
        &self,
        invitation: &Invitation,
        request: &JoinRequest,
    ) -> Result<std::result::Result<String, Refusal>> {
        let address = self.listen.to_string();
        let attempts = async {
            loop {
                if let Ok(answer) = ask(&address, invitation, request).await {
                    return answer.reason.map_or(Ok(address.clone()), Err);
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        timeout(HELPER_WAIT, attempts)
            .await
            .context("the connect helper did not find the coordinator's PC; it may be off, or one of the two networks may block direct connections")
    }
}

impl HelperJoin {
    /// Keep the pairing. One made with an invite for several PCs gets a secret
    /// of its own, as it does on the coordinator.
    async fn keep(&self, invitation: &Invitation, credential: &str) -> Result<()> {
        let name = &self.name;
        if invitation.max_uses.is_none() {
            return self.helper.confirm(name, Some(&self.host)).await;
        }
        let key = pair_key(credential)?;
        self.helper.confirm_own(name, &self.host, name, &key).await
    }
}

/// Drop the pairings for networks this PC left.
async fn leave_others(helper: &Helper, kept: &str) -> Result<()> {
    for place in helper.places().await? {
        if place.role == "guest" && place.name != kept {
            helper.remove(&place.name).await?;
        }
    }
    Ok(())
}

/// Try the invite's addresses and the helper at once; the first answer wins.
async fn redeem_either(
    helper: Option<&HelperJoin>,
    invitation: &Invitation,
    request: &JoinRequest,
) -> Result<std::result::Result<String, Refusal>> {
    let direct = redeem_at(&invitation.addresses, invitation, request);
    let Some(helper) = helper else {
        return direct.await;
    };
    let through = helper.redeem(invitation, request);
    tokio::pin!(direct, through);
    tokio::select! {
        answer = &mut direct => match answer {
            Ok(answer) => Ok(answer),
            Err(error) => through.await.map_err(|other| error.context(other)),
        },
        answer = &mut through => match answer {
            Ok(answer) => Ok(answer),
            Err(_) => direct.await,
        },
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinCommand {
    pub schema_version: u32,
    pub expected_node_id: String,
    pub code: String,
    /// Leave the network this eef node has its own credential for.
    #[serde(default)]
    pub replace: bool,
    /// Ask the model of the eef node that the invite names, if it names one.
    #[serde(default)]
    pub ask_model: bool,
    /// Stay in this network and use the one that invites only while this
    /// one's coordinator cannot be used (docs/BACKUP-COORDINATOR.md).
    #[serde(default)]
    pub backup: bool,
}
impl std::fmt::Debug for JoinCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JoinCommand([PRIVATE])")
    }
}

/// The credential offered with an invite, kept until joining is settled so a
/// lost answer or a restart does not waste the invite.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    schema_version: u32,
    invite_id: String,
    node_id: String,
    credential: String,
}
fn pending_path(config: &Path) -> PathBuf {
    config.with_extension("join.json")
}
fn offered_credential(path: &Path, invite_id: &str, node_id: &str) -> Result<String> {
    if let Ok(bytes) = std::fs::read(path)
        && let Ok(pending) = serde_json::from_slice::<Pending>(&bytes)
        && pending.schema_version == 1
        && pending.invite_id == invite_id
        && pending.node_id == node_id
        && lower_hex(&pending.credential)
    {
        return Ok(pending.credential);
    }
    let pending = Pending {
        schema_version: 1,
        invite_id: invite_id.into(),
        node_id: node_id.into(),
        credential: crate::authentication::generate_credential(),
    };
    crate::atomic_file::write(path, &serde_json::to_vec(&pending)?)?;
    Ok(pending.credential)
}

impl crate::NodeService {
    /// Join a network with an invite. Changes nothing unless the coordinator
    /// accepted it; never changes feature permissions.
    pub async fn join_command(&self, command: JoinCommand) -> Result<Value> {
        self.join(command, None).await
    }

    /// `expected` is the connection that the decision to join was made with.
    pub(crate) async fn join(
        &self,
        command: JoinCommand,
        expected: Option<&Value>,
    ) -> Result<Value> {
        if command.schema_version != 1 || command.expected_node_id != self.node_id {
            bail!("join command schema or target node does not match this instance")
        }
        let invitation = Invitation::parse(&command.code)?;
        if invitation
            .node_id
            .as_ref()
            .is_some_and(|node| *node != self.node_id)
        {
            bail!("{}", Refusal::OtherNode)
        }
        let _joining = self
            .local_enrollment
            .try_lock()
            .map_err(|_| anyhow::anyhow!("this eef node is already joining a network"))?;
        let before = self.read_config()?;
        if before["node_id"] != self.node_id {
            bail!("saved node identity changed; restart eefn before joining")
        }
        if expected
            .is_some_and(|expected| *expected != crate::enrollment::connection_snapshot(&before))
        {
            bail!("the connection settings changed; not joining")
        }
        if command.backup {
            ensure!(
                !command.replace && !command.ask_model,
                "a backup is added to the network this eef node is in; it replaces nothing"
            );
            return self.join_backup(&invitation, &before).await;
        }
        if before["auth_mode"] == "node_credential" && !command.replace {
            bail!(
                "this eef node already belongs to a network; use --replace to leave it and join this one"
            )
        }
        let path = pending_path(&self.config_path);
        let helper = HelperJoin::prepare(&self.config_path, &invitation).await;
        let request = JoinRequest {
            schema_version: 1,
            secret: invitation.secret.clone(),
            node_id: self.node_id.clone(),
            credential: offered_credential(&path, &invitation.invite_id, &self.node_id)?,
            connect_key: helper.as_ref().map(|helper| helper.id.clone()),
        };
        let answer = redeem_either(helper.as_ref(), &invitation, &request).await;
        let address = match answer {
            Ok(Ok(address)) => address,
            other => {
                if let Some(helper) = &helper {
                    let _ = helper.helper.remove(&helper.name).await;
                }
                let error = match other {
                    Ok(Err(refusal)) => anyhow::anyhow!("{refusal}"),
                    Ok(Ok(_)) => unreachable!("handled above"),
                    Err(error) => error,
                };
                if invitation.connect.is_some() && Helper::installed(&self.config_path).is_none() {
                    return Err(error.context(
                        "this invite also works between different home networks when the eef.connect module is on at this PC (eefn modules enable eef.connect)",
                    ));
                }
                return Err(error);
            }
        };
        // The address that answered is tried first from now on. The helper's
        // own port is not saved: it offers that itself while it runs.
        let through_helper = helper
            .as_ref()
            .is_some_and(|helper| helper.listen.to_string() == address);
        let mut addresses = Vec::new();
        if !through_helper {
            addresses.push(address.clone());
        }
        addresses.extend(
            invitation
                .addresses
                .iter()
                .filter(|a| **a != address)
                .cloned(),
        );
        if let Some(helper) = &helper
            && let Err(error) = helper.keep(&invitation, &request.credential).await
        {
            if through_helper {
                return Err(error.context(
                    "the connect helper could not keep the connection; try the same invite again",
                ));
            }
            tracing::warn!(
                error = format!("{error:#}"),
                "the connect helper is not up to date"
            );
        }
        let enabled = self.save_joined(
            &addresses,
            &request.credential,
            &invitation.coordinator_certificate,
            &crate::enrollment::connection_snapshot(&before),
        )?;
        let kept = helper
            .as_ref()
            .map_or(invitation.invite_id.as_str(), |helper| &helper.name);
        if let Some(helper) = Helper::installed(&self.config_path)
            && let Err(error) = leave_others(&helper, kept).await
        {
            tracing::warn!(
                error = format!("{error:#}"),
                "the connect helper is not up to date"
            );
        }
        let mut asks = None;
        if command.ask_model
            && let Some(node) = invitation.model_from.clone()
        {
            let from = crate::model_lending::Action::From { node, off: false };
            match crate::model_lending::run(&self.config_path, &self.node_id, &from) {
                Ok(choice) => asks = choice["asks"].as_str().map(str::to_owned),
                Err(error) => tracing::warn!(%error, "the other node's model was not chosen"),
            }
        }
        if let Err(error) = std::fs::remove_file(&path) {
            tracing::warn!(%error, "could not remove the finished join record");
        }
        Ok(
            json!({"schema_version":1,"report_type":"node_joined","success":true,
            "node_id":self.node_id,"asks_model_of":asks,"address":address,"through_connect_helper":through_helper,
            "saved_coordinator_fingerprint":
                crate::tls::certificate_fingerprint(&invitation.coordinator_certificate)?,
            "saved_connection_enabled":enabled,"restart_requested":true,"execution_authorized":false,
            "note":JOIN_NOTE}),
        )
    }

    /// Add the coordinator that invites as a backup. Without the connect
    /// helper: a backup is one more address that this eef node must reach.
    async fn join_backup(&self, invitation: &Invitation, before: &Value) -> Result<Value> {
        // Refused here, the invite stays unused.
        crate::backup::may_add(
            &self.config_path,
            before,
            &invitation.coordinator_certificate,
        )?;
        let path = pending_path(&self.config_path);
        let request = JoinRequest {
            schema_version: 1,
            secret: invitation.secret.clone(),
            node_id: self.node_id.clone(),
            credential: offered_credential(&path, &invitation.invite_id, &self.node_id)?,
            connect_key: None,
        };
        let address = redeem(invitation, &request).await?;
        self.add_backup(crate::backup::Backup {
            address: address.clone(),
            psk: request.credential.clone(),
            coordinator_certificate: invitation.coordinator_certificate.clone(),
        })?;
        if let Err(error) = std::fs::remove_file(&path) {
            tracing::warn!(%error, "could not remove the finished join record");
        }
        Ok(
            json!({"schema_version":1,"report_type":"node_joined","success":true,"backup":true,
            "node_id":self.node_id,"address":address,"through_connect_helper":false,
            "backup_coordinators":crate::backup::list(&self.config_path, &self.read_config()?)?,
            "restart_requested":true,"execution_authorized":false,"note":BACKUP_NOTE}),
        )
    }
}

#[cfg(test)]
#[path = "invites_tests.rs"]
mod tests;
