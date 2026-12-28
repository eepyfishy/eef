//! The takeover key (docs/COORDINATOR-TRANSFER.md): one key that makes another
//! PC the main coordinator when the main one is lost.
//!
//! It is the private half of a key pair. The main keeps only the public half,
//! so it can lock a new copy of what makes it the main at any time, and
//! neither it nor a backup that holds a copy can open one.
use crate::chat::keys::random;
use anyhow::{Context, Result, ensure};
use base64::Engine as _;
use hpke::{Deserializable, Kem as _, OpModeR, OpModeS, Serializable};
use rand::SeedableRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

type Kem = hpke::kem::X25519HkdfSha256;
type Kdf = hpke::kdf::HkdfSha256;
type Aead = hpke::aead::AesGcm256;

/// Domain separation. Wire format, not display names.
const KEY_DOMAIN: &[u8] = b"eef-takeover-key-v1";
const COPY_DOMAIN: &[u8] = b"eef-takeover-copy-v1";
const KEY_BYTES: usize = 20;
pub const MAX_COPY_BYTES: usize = 16 << 20;

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// A copy that only the takeover key opens. What is outside `body` is there to
/// say what it is without the key; opening it proves that none was changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Locked {
    pub schema_version: u32,
    pub coordinator_id: String,
    /// Which takeover key opens it (`id`).
    pub key_id: String,
    pub made_ms: u64,
    enc: String,
    body: String,
}

impl Locked {
    fn place(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            self.schema_version,
            &self.coordinator_id,
            &self.key_id,
            self.made_ms,
        ))?)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == 1,
            "this copy needs another version of eef"
        );
        crate::network::validate_node_id(&self.coordinator_id)?;
        ensure!(
            self.key_id.len() == 16 && self.key_id.bytes().all(|b| b.is_ascii_hexdigit()),
            "the copy is damaged"
        );
        ensure!(
            self.enc.len() == 44 && self.body.len() <= MAX_COPY_BYTES * 2,
            "the copy is damaged"
        );
        Ok(())
    }
}

/// Which key a public half belongs to, for people to compare.
pub fn id(public: &str) -> String {
    hex::encode(&Sha256::digest(public.as_bytes())[..8])
}

fn pair(raw: &[u8; KEY_BYTES]) -> (<Kem as hpke::Kem>::PrivateKey, String) {
    let mut seed = Sha256::new();
    seed.update(KEY_DOMAIN);
    seed.update(raw);
    let (private, public) = Kem::derive_keypair(&seed.finalize());
    (private, b64().encode(public.to_bytes()))
}

/// A new takeover key as the owner writes it down, and its public half.
pub fn generate() -> (String, String) {
    let raw = random::<KEY_BYTES>();
    (crate::memory_backup::written(&raw), pair(&raw).1)
}

/// The public half of a key someone typed.
pub fn public_of(key: &str) -> Result<String> {
    Ok(pair(&typed(key)?).1)
}

fn typed(key: &str) -> Result<[u8; KEY_BYTES]> {
    crate::memory_backup::typed(key)
        .context("that is not a takeover key: it has 32 letters and figures")
}

/// Lock a copy with the public half.
pub fn lock(public: &str, coordinator_id: &str, made_ms: u64, bytes: &[u8]) -> Result<Locked> {
    ensure!(
        bytes.len() <= MAX_COPY_BYTES,
        "too much for one locked copy"
    );
    let mut copy = Locked {
        schema_version: 1,
        coordinator_id: coordinator_id.to_owned(),
        key_id: id(public),
        made_ms,
        enc: String::new(),
        body: String::new(),
    };
    let public = b64()
        .decode(public)
        .ok()
        .and_then(|bytes| <Kem as hpke::Kem>::PublicKey::from_bytes(&bytes).ok())
        .context("the takeover key's public half is damaged")?;
    let (enc, body) = hpke::single_shot_seal::<Aead, Kdf, Kem, _>(
        &OpModeS::Base,
        &public,
        COPY_DOMAIN,
        bytes,
        &copy.place()?,
        &mut rand::rngs::StdRng::from_os_rng(),
    )
    .map_err(|_| anyhow::anyhow!("the copy could not be locked"))?;
    copy.enc = b64().encode(enc.to_bytes());
    copy.body = b64().encode(body);
    Ok(copy)
}

/// Open a copy with the key the owner wrote down.
pub fn open(key: &str, copy: &Locked) -> Result<Vec<u8>> {
    copy.validate()?;
    let (private, public) = pair(&typed(key)?);
    ensure!(
        id(&public) == copy.key_id,
        "that is not the takeover key of this copy"
    );
    let damaged = "the copy is damaged";
    let enc = b64().decode(&copy.enc).context(damaged)?;
    let enc =
        <Kem as hpke::Kem>::EncappedKey::from_bytes(&enc).map_err(|_| anyhow::anyhow!(damaged))?;
    hpke::single_shot_open::<Aead, Kdf, Kem>(
        &OpModeR::Base,
        &private,
        &enc,
        COPY_DOMAIN,
        &b64().decode(&copy.body).context(damaged)?,
        &copy.place()?,
    )
    .map_err(|_| anyhow::anyhow!(damaged))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_key_opens_a_copy_and_a_changed_one_stays_shut() {
        let (key, public) = generate();
        assert_eq!(public_of(&key).unwrap(), public);
        // As typed from paper.
        let typed = key.to_lowercase().replace('-', " ");
        assert_eq!(public_of(&typed).unwrap(), public);
        let copy = lock(&public, "eef-main", 5, b"what makes it the main").unwrap();
        let text = serde_json::to_string(&copy).unwrap();
        assert!(!text.contains(&key) && !text.contains(&public));
        let copy: Locked = serde_json::from_str(&text).unwrap();
        assert_eq!(open(&typed, &copy).unwrap(), b"what makes it the main");
        let (other, _) = generate();
        let error = open(&other, &copy).unwrap_err().to_string();
        assert!(error.contains("not the takeover key"), "{error}");
        for change in [
            |copy: &mut Locked| copy.coordinator_id = "eef-other".into(),
            |copy: &mut Locked| copy.made_ms += 1,
            |copy: &mut Locked| copy.body.replace_range(0..4, "AAAA"),
        ] {
            let mut changed = copy.clone();
            change(&mut changed);
            assert!(open(&key, &changed).is_err());
        }
        // Two copies of the same differ.
        assert_ne!(
            lock(&public, "eef-main", 5, b"what makes it the main").unwrap(),
            copy
        );
        assert!(lock("nothing", "eef-main", 5, b"x").is_err());
    }
}
