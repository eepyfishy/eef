//! Node chat's keys and sealed messages (docs/CHAT.md): HPKE (RFC 9180) seals
//! a fresh AES-256-GCM key to each recipient, and an Ed25519 signature inside
//! the sealed part says who wrote it. The coordinator only ever sees
//! `Envelope` and `Delivery`.
use aes_gcm::aead::{Aead, KeyInit, Payload as AeadPayload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{Context, Result, bail, ensure};
use base64::Engine as _;
use hpke::{Deserializable, Kem as _, OpModeR, OpModeS, Serializable};
use rand::{RngCore, SeedableRng};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{MAX_RECIPIENTS, Payload};

type SealKem = hpke::kem::X25519HkdfSha256;
type SealKdf = hpke::kdf::HkdfSha256;
type SealAead = hpke::aead::AesGcm256;

/// Domain separation. Wire format, not display names.
const CARD_DOMAIN: &str = "eef-chat-card-v2";
const MESSAGE_DOMAIN: &str = "eef-chat-message-v2";
const BODY_DOMAIN: &str = "eef-chat-body-v2";
const KEY_INFO: &[u8] = b"eef-chat-key-v2";
const BOX_DOMAIN: &str = "eef-box-v1";
const BOX_INFO: &[u8] = b"eef-box-key-v1";
const SAFETY_DOMAIN: &[u8] = b"eef-chat-safety-v2";
const PAD: usize = 256;
/// Largest sealed body the coordinator or a recipient accepts, base64 text.
pub const MAX_BODY: usize = 40 * 1024;
/// A sealing key is replaced after this long...
pub const SEAL_KEY_LIFE_MS: u64 = 24 * 3600 * 1000;
/// ...and destroyed this long after that; longer than anything waits.
pub const RETIRED_KEY_LIFE_MS: u64 = 8 * 24 * 3600 * 1000;

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

fn rng() -> rand::rngs::StdRng {
    rand::rngs::StdRng::from_os_rng()
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    rng().fill_bytes(&mut bytes);
    bytes
}

pub(super) fn fixed<const N: usize>(text: &str, what: &str) -> Result<[u8; N]> {
    b64()
        .decode(text)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .with_context(|| format!("{what} is malformed"))
}

fn seal_id(public: &str) -> String {
    hex::encode(&Sha256::digest(public.as_bytes())[..8])
}

/// AES-256-GCM with a random nonce in front.
pub fn encrypt(key: &[u8; 32], aad: &[u8], bytes: &[u8]) -> Result<Vec<u8>> {
    let nonce: [u8; 12] = random();
    let mut out = nonce.to_vec();
    out.extend(
        Aes256Gcm::new(key.into())
            .encrypt(Nonce::from_slice(&nonce), AeadPayload { msg: bytes, aad })
            .map_err(|_| anyhow::anyhow!("chat encryption failed"))?,
    );
    Ok(out)
}

pub fn decrypt(key: &[u8; 32], aad: &[u8], bytes: &[u8]) -> Result<Vec<u8>> {
    ensure!(bytes.len() > 28, "chat data is too short");
    let (nonce, sealed) = bytes.split_at(12);
    Aes256Gcm::new(key.into())
        .decrypt(Nonce::from_slice(nonce), AeadPayload { msg: sealed, aad })
        .map_err(|_| anyhow::anyhow!("chat data cannot be opened"))
}

/// A file's own cipher (chat/files.rs), which numbers its nonces.
pub(super) type FileCipher = Aes256Gcm;

pub(super) fn file_cipher(key: &[u8; 32]) -> FileCipher {
    Aes256Gcm::new(key.into())
}

pub(super) fn seal_with(
    cipher: &FileCipher,
    nonce: &[u8; 12],
    aad: &[u8],
    msg: &[u8],
) -> Result<Vec<u8>> {
    cipher
        .encrypt(Nonce::from_slice(nonce), AeadPayload { msg, aad })
        .map_err(|_| anyhow::anyhow!("chat encryption failed"))
}

pub(super) fn open_with(
    cipher: &FileCipher,
    nonce: &[u8; 12],
    aad: &[u8],
    msg: &[u8],
) -> Result<Vec<u8>> {
    cipher
        .decrypt(Nonce::from_slice(nonce), AeadPayload { msg, aad })
        .map_err(|_| anyhow::anyhow!("a piece of the file cannot be opened"))
}

pub(super) fn text(bytes: &[u8]) -> String {
    b64().encode(bytes)
}

pub(super) fn bytes(text: &str) -> Result<Vec<u8>> {
    b64().decode(text).context("chat data is malformed")
}

/// What a PC publishes so that others can seal messages to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    pub schema_version: u32,
    pub node_id: String,
    /// The coordinator this card is for (its certificate's fingerprint).
    pub network: String,
    /// Goes up with every new sealing key; a lower one is an old card.
    pub generation: u64,
    pub sign_key: String,
    pub seal_key: String,
    pub signature: String,
}

impl Card {
    fn signed_bytes(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&json!([
            CARD_DOMAIN,
            self.node_id,
            self.network,
            self.generation,
            self.sign_key,
            self.seal_key
        ]))?)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(self.schema_version == 2, "unknown chat card");
        crate::network::validate_remote_node_id(&self.node_id)?;
        fixed::<32>(&self.seal_key, "a chat sealing key")?;
        verify(&self.sign_key, &self.signed_bytes()?, &self.signature)
            .context("a chat card is not signed by its own key")
    }

    pub fn seal_id(&self) -> String {
        seal_id(&self.seal_key)
    }
}

fn verify(public: &str, message: &[u8], signature: &str) -> Result<()> {
    let public: [u8; 32] = fixed(public, "a chat identity key")?;
    let signature: [u8; 64] = fixed(signature, "a chat signature")?;
    UnparsedPublicKey::new(&ED25519, public)
        .verify(message, &signature)
        .map_err(|_| anyhow::anyhow!("a chat signature is wrong"))
}

#[derive(Serialize, Deserialize)]
struct SealKey {
    private: String,
    public: String,
    made_ms: u64,
    #[serde(default)]
    retired_ms: Option<u64>,
}

/// This PC's private keys. Only ever saved through the encrypted store.
#[derive(Serialize, Deserialize)]
pub struct Keyring {
    /// Ed25519, PKCS#8.
    sign: String,
    seals: Vec<SealKey>,
    generation: u64,
}

fn new_seal_key(now_ms: u64) -> SealKey {
    let (private, public) = SealKem::gen_keypair(&mut rng());
    SealKey {
        private: b64().encode(private.to_bytes()),
        public: b64().encode(public.to_bytes()),
        made_ms: now_ms,
        retired_ms: None,
    }
}

impl Keyring {
    pub fn generate(now_ms: u64) -> Result<Self> {
        Ok(Self {
            sign: crate::principal::generate()?.0,
            seals: vec![new_seal_key(now_ms)],
            generation: 1,
        })
    }

    fn pair(&self) -> Result<Ed25519KeyPair> {
        Ed25519KeyPair::from_pkcs8(&b64().decode(&self.sign).context("chat identity key")?)
            .map_err(|_| anyhow::anyhow!("this PC's chat identity key is damaged"))
    }

    pub fn sign_key(&self) -> Result<String> {
        Ok(b64().encode(self.pair()?.public_key().as_ref()))
    }

    /// Replace an old sealing key and destroy long-retired ones. True when
    /// something changed and the keyring must be saved.
    pub fn rotate(&mut self, now_ms: u64) -> bool {
        let before = self.seals.len();
        self.seals.retain(|key| {
            key.retired_ms
                .is_none_or(|at| now_ms < at + RETIRED_KEY_LIFE_MS)
        });
        let mut changed = self.seals.len() != before;
        if self.seals.iter().all(|key| {
            key.retired_ms.is_some() || now_ms >= key.made_ms.saturating_add(SEAL_KEY_LIFE_MS)
        }) {
            for key in &mut self.seals {
                key.retired_ms.get_or_insert(now_ms);
            }
            self.seals.push(new_seal_key(now_ms));
            self.generation += 1;
            changed = true;
        }
        changed
    }

    pub fn card(&self, node_id: &str, network: &str) -> Result<Card> {
        let seal = self
            .seals
            .iter()
            .rfind(|key| key.retired_ms.is_none())
            .context("this PC has no current chat sealing key")?;
        let mut card = Card {
            schema_version: 2,
            node_id: node_id.into(),
            network: network.into(),
            generation: self.generation,
            sign_key: self.sign_key()?,
            seal_key: seal.public.clone(),
            signature: String::new(),
        };
        card.signature = b64().encode(self.pair()?.sign(&card.signed_bytes()?).as_ref());
        Ok(card)
    }
}

/// The message key, sealed to one recipient.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealedKey {
    pub to: String,
    pub seal_id: String,
    pub enc: String,
    pub key: String,
}

/// What a sender hands to the coordinator.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub schema_version: u32,
    pub id: String,
    pub body: String,
    pub keys: Vec<SealedKey>,
}

/// What the coordinator hands to one recipient. It sets `from_node` from the
/// authenticated session and `at_ms` from its clock.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delivery {
    pub schema_version: u32,
    pub id: String,
    pub from_node: String,
    pub at_ms: u64,
    pub body: String,
    pub key: SealedKey,
}

pub fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|u| !u.is_nil() && u.to_string() == id)
}

/// The id of `from`'s message with this nonce.
pub fn message_id(from: &str, nonce: &str) -> String {
    bound_id(b"eef-chat-id-v2\0", from, nonce)
}

/// A room's id: its owner's alone, like a message id is its sender's.
pub fn room_id(owner: &str, nonce: &str) -> String {
    bound_id(b"eef-chat-room-v2\0", owner, nonce)
}

fn bound_id(domain: &[u8], from: &str, nonce: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(domain);
    digest.update((from.len() as u32).to_be_bytes());
    digest.update(from.as_bytes());
    digest.update(nonce.as_bytes());
    let digest = digest.finalize();
    let bytes: [u8; 16] = digest[..16].try_into().expect("sixteen bytes");
    uuid::Builder::from_custom_bytes(bytes)
        .into_uuid()
        .to_string()
}

impl Envelope {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == 2 && valid_id(&self.id) && self.body.len() <= MAX_BODY,
            "not a sealed chat message"
        );
        ensure!(
            !self.keys.is_empty() && self.keys.len() <= MAX_RECIPIENTS,
            "a chat message has 1 to {MAX_RECIPIENTS} recipients"
        );
        let mut seen = std::collections::BTreeSet::new();
        for key in &self.keys {
            crate::network::validate_remote_node_id(&key.to)?;
            ensure!(
                key.seal_id.len() == 16 && key.enc.len() == 44 && key.key.len() == 64,
                "a sealed chat key is malformed"
            );
            ensure!(seen.insert(&key.to), "a chat recipient is listed twice");
        }
        Ok(())
    }
}

/// Bytes sealed by one PC for one other, for something other than chat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sealed {
    pub seal_id: String,
    pub enc: String,
    pub body: String,
}

/// `place` says what the bytes are, from whom, to whom and for what. Whoever
/// opens them must name the same.
fn place_bytes(place: &Value) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&json!([BOX_DOMAIN, place]))?)
}

fn signed_box(place: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
    let mut signed = u32::try_from(place.len())?.to_be_bytes().to_vec();
    signed.extend_from_slice(place);
    signed.extend_from_slice(plain);
    Ok(signed)
}

/// Sign and seal bytes for the PC of a card.
pub(crate) fn seal_for(ring: &Keyring, place: &Value, bytes: &[u8], to: &Card) -> Result<Sealed> {
    let place = place_bytes(place)?;
    let padded = pad(bytes)?;
    let mut plain = ring
        .pair()?
        .sign(&signed_box(&place, &padded)?)
        .as_ref()
        .to_vec();
    plain.extend_from_slice(&padded);
    let public: [u8; 32] = fixed(&to.seal_key, "a sealing key")?;
    let public = <SealKem as hpke::Kem>::PublicKey::from_bytes(&public)
        .map_err(|_| anyhow::anyhow!("a sealing key is invalid"))?;
    let (enc, body) = hpke::single_shot_seal::<SealAead, SealKdf, SealKem, _>(
        &OpModeS::Base,
        &public,
        BOX_INFO,
        &plain,
        &place,
        &mut rng(),
    )
    .map_err(|_| anyhow::anyhow!("a message could not be sealed"))?;
    Ok(Sealed {
        seal_id: to.seal_id(),
        enc: b64().encode(enc.to_bytes()),
        body: b64().encode(body),
    })
}

/// Open what the PC of a card sealed for this one.
pub(crate) fn open_from(
    ring: &Keyring,
    place: &Value,
    sealed: &Sealed,
    from: &Card,
) -> Result<Vec<u8>> {
    let place = place_bytes(place)?;
    let own = ring
        .seals
        .iter()
        .find(|key| seal_id(&key.public) == sealed.seal_id)
        .context("a message was sealed to a key this PC no longer has")?;
    let private: [u8; 32] = fixed(&own.private, "this PC's sealing key")?;
    let private = <SealKem as hpke::Kem>::PrivateKey::from_bytes(&private)
        .map_err(|_| anyhow::anyhow!("this PC's sealing key is damaged"))?;
    let enc: [u8; 32] = fixed(&sealed.enc, "a sealed message")?;
    let enc = <SealKem as hpke::Kem>::EncappedKey::from_bytes(&enc)
        .map_err(|_| anyhow::anyhow!("a sealed message is malformed"))?;
    let plain = hpke::single_shot_open::<SealAead, SealKdf, SealKem>(
        &OpModeR::Base,
        &private,
        &enc,
        BOX_INFO,
        &bytes(&sealed.body)?,
        &place,
    )
    .map_err(|_| anyhow::anyhow!("a sealed message could not be opened"))?;
    let (signature, padded) = plain
        .split_first_chunk::<64>()
        .context("a sealed message is too short")?;
    verify(
        &from.sign_key,
        &signed_box(&place, padded)?,
        &b64().encode(signature),
    )?;
    Ok(unpad(padded)?.to_vec())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    /// The payload's exact JSON text, as signed.
    payload: String,
    signature: String,
}

fn signed_bytes(id: &str, from: &str, payload: &str) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&json!([
        MESSAGE_DOMAIN,
        id,
        from,
        payload
    ]))?)
}

fn body_aad(id: &str, from: &str) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&json!([BODY_DOMAIN, id, from]))?)
}

fn key_aad(id: &str, from: &str, to: &str) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&json!([id, from, to]))?)
}

/// Length, content, then zeros to a multiple of 256 bytes, so the size says
/// little about the text.
fn pad(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut out = u32::try_from(bytes.len())?.to_be_bytes().to_vec();
    out.extend_from_slice(bytes);
    out.resize(out.len().next_multiple_of(PAD), 0);
    Ok(out)
}

fn unpad(bytes: &[u8]) -> Result<&[u8]> {
    let (length, rest) = bytes
        .split_first_chunk::<4>()
        .context("a chat message is too short")?;
    rest.get(..u32::from_be_bytes(*length) as usize)
        .context("a chat message is cut short")
}

/// Sign `payload` and seal it to every card. The payload already names its
/// sender, recipients and identity key.
pub fn seal(ring: &Keyring, id: &str, payload: &Payload, to: &[Card]) -> Result<Envelope> {
    let from = &payload.from;
    let text = serde_json::to_string(payload)?;
    let signature = b64().encode(ring.pair()?.sign(&signed_bytes(id, from, &text)?).as_ref());
    let plain = pad(&serde_json::to_vec(&Signed {
        payload: text,
        signature,
    })?)?;
    let key: [u8; 32] = random();
    let body = b64().encode(encrypt(&key, &body_aad(id, from)?, &plain)?);
    let mut rng = rng();
    let keys = to
        .iter()
        .map(|card| {
            let public: [u8; 32] = fixed(&card.seal_key, "a chat sealing key")?;
            let public = <SealKem as hpke::Kem>::PublicKey::from_bytes(&public)
                .map_err(|_| anyhow::anyhow!("a chat sealing key is invalid"))?;
            let (enc, sealed) = hpke::single_shot_seal::<SealAead, SealKdf, SealKem, _>(
                &OpModeS::Base,
                &public,
                KEY_INFO,
                &key,
                &key_aad(id, from, &card.node_id)?,
                &mut rng,
            )
            .map_err(|_| anyhow::anyhow!("a chat message could not be sealed"))?;
            Ok(SealedKey {
                to: card.node_id.clone(),
                seal_id: card.seal_id(),
                enc: b64().encode(enc.to_bytes()),
                key: b64().encode(sealed),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let envelope = Envelope {
        schema_version: 2,
        id: id.into(),
        body,
        keys,
    };
    envelope.validate()?;
    Ok(envelope)
}

/// Open a delivery to `me` and check everything its content claims about
/// itself. The caller still compares `sign_key` with the remembered one and
/// refuses ids it has seen.
pub fn open(ring: &Keyring, me: &str, delivery: &Delivery) -> Result<Payload> {
    ensure!(
        delivery.schema_version == 2
            && valid_id(&delivery.id)
            && delivery.body.len() <= MAX_BODY
            && delivery.key.to == me,
        "not a sealed chat message for this PC"
    );
    let own = ring
        .seals
        .iter()
        .find(|key| seal_id(&key.public) == delivery.key.seal_id)
        .context("a chat message was sealed to a key this PC no longer has")?;
    let private: [u8; 32] = fixed(&own.private, "this PC's chat sealing key")?;
    let private = <SealKem as hpke::Kem>::PrivateKey::from_bytes(&private)
        .map_err(|_| anyhow::anyhow!("this PC's chat sealing key is damaged"))?;
    let enc: [u8; 32] = fixed(&delivery.key.enc, "a sealed chat key")?;
    let enc = <SealKem as hpke::Kem>::EncappedKey::from_bytes(&enc)
        .map_err(|_| anyhow::anyhow!("a sealed chat key is malformed"))?;
    let sealed = b64()
        .decode(&delivery.key.key)
        .context("a sealed chat key is malformed")?;
    let key: [u8; 32] = hpke::single_shot_open::<SealAead, SealKdf, SealKem>(
        &OpModeR::Base,
        &private,
        &enc,
        KEY_INFO,
        &sealed,
        &key_aad(&delivery.id, &delivery.from_node, me)?,
    )
    .ok()
    .and_then(|key| key.try_into().ok())
    .context("a chat message could not be opened")?;
    let body = b64()
        .decode(&delivery.body)
        .context("a chat message is malformed")?;
    let plain = decrypt(&key, &body_aad(&delivery.id, &delivery.from_node)?, &body)?;
    // Errors from here on must not quote the content.
    let signed: Signed = serde_json::from_slice(unpad(&plain)?)
        .map_err(|_| anyhow::anyhow!("a chat message has an unknown form"))?;
    let payload: Payload = serde_json::from_str(&signed.payload)
        .map_err(|_| anyhow::anyhow!("a chat message has an unknown form"))?;
    verify(
        &payload.sign_key,
        &signed_bytes(&delivery.id, &delivery.from_node, &signed.payload)?,
        &signed.signature,
    )?;
    if payload.from != delivery.from_node
        || message_id(&payload.from, &payload.nonce) != delivery.id
        || !payload.recipients.iter().any(|to| to == me)
    {
        bail!("a chat message was not meant for this PC")
    }
    payload.validate()?;
    Ok(payload)
}

/// Six groups of five digits for one PC's identity.
fn half_code(node: &str, sign_key: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(SAFETY_DOMAIN);
    for part in [node, sign_key] {
        digest.update((part.len() as u32).to_be_bytes());
        digest.update(part.as_bytes());
    }
    digest
        .finalize()
        .chunks_exact(5)
        .take(6)
        .map(|chunk| {
            let value = chunk
                .iter()
                .fold(0u64, |sum, byte| sum << 8 | u64::from(*byte));
            format!("{:05}", value % 100_000)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Thirty digits for each of the two identities, in the same order on both
/// PCs, for two people to compare.
pub fn safety_code(a: (&str, &str), b: (&str, &str)) -> String {
    let mut halves = [a, b];
    halves.sort_unstable();
    halves.map(|(node, key)| half_code(node, key)).join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{Action, Where};

    const NONCE: &str = "6f9619ff-8b86-4011-b42d-00c04fc964ff";

    fn payload(ring: &Keyring, from: &str, to: &[&str]) -> Payload {
        Payload {
            v: 2,
            from: from.into(),
            nonce: NONCE.into(),
            recipients: to.iter().map(|s| (*s).into()).collect(),
            network: "net".into(),
            sent_ms: 5,
            sign_key: ring.sign_key().unwrap(),
            conversation: Where::Direct {},
            action: Action::Text {
                text: "the secret text".into(),
                reply_to: None,
                show: false,
                file: None,
                by_module: false,
            },
        }
    }

    fn deliver(envelope: &Envelope, from: &str, n: usize) -> Delivery {
        Delivery {
            schema_version: 2,
            id: envelope.id.clone(),
            from_node: from.into(),
            at_ms: 6,
            body: envelope.body.clone(),
            key: envelope.keys[n].clone(),
        }
    }

    #[test]
    fn only_a_recipient_opens_it_and_any_change_is_refused() {
        let (a, b, c) = (
            Keyring::generate(1).unwrap(),
            Keyring::generate(1).unwrap(),
            Keyring::generate(1).unwrap(),
        );
        let id = message_id("a", NONCE);
        let sent = payload(&a, "a", &["b"]);
        let envelope = seal(&a, &id, &sent, &[b.card("b", "net").unwrap()]).unwrap();
        let wire = serde_json::to_string(&envelope).unwrap();
        assert!(!wire.contains("secret") && !wire.contains(&b64().encode("the secret")));
        let good = deliver(&envelope, "a", 0);
        assert_eq!(open(&b, "b", &good).unwrap(), sent);
        assert!(open(&c, "b", &good).is_err(), "another PC's keys");
        assert!(open(&b, "c", &good).is_err(), "another PC's id");
        let mut forged = good.clone();
        forged.from_node = "c".into();
        assert!(open(&b, "b", &forged).is_err(), "relabelled sender");
        let mut moved = good.clone();
        moved.id = uuid::Uuid::new_v4().to_string();
        assert!(open(&b, "b", &moved).is_err(), "relabelled id");
        let mut bytes = b64().decode(&good.body).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        let mut changed = good.clone();
        changed.body = b64().encode(bytes);
        assert!(open(&b, "b", &changed).is_err());
    }

    #[test]
    fn a_recipient_cannot_pass_it_on_as_the_senders() {
        // b decrypts a's message and seals the same signed payload to c.
        let (a, b, c) = (
            Keyring::generate(1).unwrap(),
            Keyring::generate(1).unwrap(),
            Keyring::generate(1).unwrap(),
        );
        let id = message_id("a", NONCE);
        let sent = payload(&a, "a", &["b"]);
        let envelope = seal(
            &a,
            &id,
            &sent,
            &[b.card("b", "net").unwrap(), c.card("c", "net").unwrap()],
        )
        .unwrap();
        assert!(open(&b, "b", &deliver(&envelope, "a", 0)).is_ok());
        assert!(
            open(&c, "c", &deliver(&envelope, "a", 1)).is_err(),
            "c is not among the signed recipients"
        );
        // Signed by b's key while claiming a's: the key itself must match.
        let mut claims = sent;
        claims.recipients = vec!["c".into()];
        let forged = seal(&b, &id, &claims, &[c.card("c", "net").unwrap()]).unwrap();
        assert!(open(&c, "c", &deliver(&forged, "a", 0)).is_err());
    }

    #[test]
    fn cards_are_signed_and_keys_rotate_then_go() {
        let mut ring = Keyring::generate(1).unwrap();
        let first = ring.card("a", "net").unwrap();
        first.validate().unwrap();
        let mut changed = first.clone();
        changed.node_id = "b".into();
        assert!(changed.validate().is_err());
        assert!(!ring.rotate(SEAL_KEY_LIFE_MS));
        assert!(ring.rotate(1 + SEAL_KEY_LIFE_MS));
        let second = ring.card("a", "net").unwrap();
        assert_eq!(second.sign_key, first.sign_key);
        assert_ne!(second.seal_key, first.seal_key);
        assert_eq!(ring.seals.len(), 2, "still opens what is waiting");
        ring.rotate(1 + SEAL_KEY_LIFE_MS + RETIRED_KEY_LIFE_MS);
        assert!(ring.seals.iter().all(|key| key.public != first.seal_key));
    }

    #[test]
    fn sizes_are_padded_and_the_safety_code_is_the_same_on_both_sides() {
        assert_eq!(pad(b"a").unwrap().len(), pad(&[7; 200]).unwrap().len());
        assert_eq!(unpad(&pad(b"abc").unwrap()).unwrap(), b"abc");
        assert!(unpad(&[0, 0, 1, 0, 9]).is_err());
        let code = safety_code(("a", "k1"), ("b", "k2"));
        assert_eq!(code, safety_code(("b", "k2"), ("a", "k1")));
        assert_ne!(code, safety_code(("a", "k1"), ("b", "k3")));
        assert_eq!(code.split(' ').count(), 12);
    }
}
