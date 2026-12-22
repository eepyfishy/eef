//! Address records two paired PCs leave for each other on the public DHT.
//!
//! A record is stored under a key derived from the pair secret, so outsiders
//! can neither recognise it nor read it. The writer also signs it with its own
//! iroh key, so the lookup network cannot substitute another PC.

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use anyhow::{Context, Result, bail};
use hkdf::Hkdf;
use iroh::{EndpointId, SecretKey, Signature};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::net::SocketAddr;
use zeroize::Zeroizing;

/// The DHT refuses values over 1000 bytes.
const MAX_SEALED: usize = 1000;
pub const MAX_ADDRESSES: usize = 8;
/// Older records are ignored: the PC has been off or has moved since.
pub const MAX_AGE_MS: u64 = 3 * 60 * 60 * 1000;
const MAX_CLOCK_SKEW_MS: u64 = 15 * 60 * 1000;

/// Which end of the pair a PC is. The host runs the coordinator.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Host,
    Guest,
}

impl Role {
    pub fn other(self) -> Self {
        match self {
            Self::Host => Self::Guest,
            Self::Guest => Self::Host,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Guest => "guest",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub id: EndpointId,
    pub written_ms: u64,
    pub addresses: Vec<SocketAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
}

fn derive(secret: &[u8; 32], role: Role, purpose: &str) -> Zeroizing<[u8; 32]> {
    let mut output = Zeroizing::new([0u8; 32]);
    let info = format!("eef-connect {purpose} {} v1", role.label());
    Hkdf::<Sha256>::new(None, secret)
        .expand(info.as_bytes(), output.as_mut())
        .expect("32 bytes is a valid HKDF length");
    output
}

/// Key the record is stored under. Known only to the two PCs.
pub fn storage_key(secret: &[u8; 32], writer: Role) -> mainline::SigningKey {
    mainline::SigningKey::from_bytes(&derive(secret, writer, "record key"))
}

fn signed_bytes(writer: Role, body: &[u8]) -> Vec<u8> {
    [
        b"eef-connect record v1 ",
        writer.label().as_bytes(),
        b"\0",
        body,
    ]
    .concat()
}

pub fn seal(secret: &[u8; 32], writer: Role, key: &SecretKey, record: &Record) -> Result<Vec<u8>> {
    if record.id != key.public() {
        bail!("a PC can only write its own record");
    }
    let body = serde_json::to_vec(record)?;
    let mut plain = key.sign(&signed_bytes(writer, &body)).to_bytes().to_vec();
    plain.extend_from_slice(&body);
    let nonce: [u8; 12] = rand::random();
    let cipher = Aes256Gcm::new_from_slice(derive(secret, writer, "record seal").as_ref())
        .expect("32-byte key");
    let sealed = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: &plain,
                aad: writer.label().as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!("could not seal the address record"))?;
    let output = [nonce.as_slice(), &sealed].concat();
    if output.len() > MAX_SEALED {
        bail!("the address record is too large");
    }
    Ok(output)
}

pub fn open(secret: &[u8; 32], writer: Role, sealed: &[u8], now_ms: u64) -> Result<Record> {
    if sealed.len() > MAX_SEALED || sealed.len() < 12 + 64 {
        bail!("the address record has a wrong size");
    }
    let (nonce, body) = sealed.split_at(12);
    let cipher = Aes256Gcm::new_from_slice(derive(secret, writer, "record seal").as_ref())
        .expect("32-byte key");
    let plain = cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: body,
                aad: writer.label().as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!("the address record was not written by this pair"))?;
    let (signature, body) = plain
        .split_first_chunk::<64>()
        .context("the address record is cut short")?;
    let record: Record = serde_json::from_slice(body).context("unreadable address record")?;
    record
        .id
        .verify(
            &signed_bytes(writer, body),
            &Signature::from_bytes(signature),
        )
        .map_err(|_| anyhow::anyhow!("the address record has a wrong signature"))?;
    if record.addresses.len() > MAX_ADDRESSES {
        bail!("the address record lists too many addresses");
    }
    if record.written_ms > now_ms + MAX_CLOCK_SKEW_MS || now_ms > record.written_ms + MAX_AGE_MS {
        bail!("the address record is out of date");
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(key: &SecretKey) -> Record {
        Record {
            id: key.public(),
            written_ms: 1_000_000_000,
            addresses: (0..MAX_ADDRESSES)
                .map(|n| {
                    format!("[2001:db8:ffff:ffff:ffff:ffff:ffff:{n:x}fff]:65535")
                        .parse()
                        .unwrap()
                })
                .collect(),
            relay: Some("https://aps1-1.relay.n0.iroh.link./".into()),
        }
    }

    #[test]
    fn a_full_record_fits_and_round_trips() {
        let key = SecretKey::generate();
        let sealed = seal(&[1; 32], Role::Host, &key, &sample(&key)).unwrap();
        assert_eq!(
            open(&[1; 32], Role::Host, &sealed, 1_000_000_001).unwrap(),
            sample(&key)
        );
    }

    #[test]
    fn strangers_wrong_roles_edits_and_old_records_are_refused() {
        let key = SecretKey::generate();
        let sealed = seal(&[1; 32], Role::Host, &key, &sample(&key)).unwrap();
        assert!(open(&[2; 32], Role::Host, &sealed, 1_000_000_001).is_err());
        assert!(open(&[1; 32], Role::Guest, &sealed, 1_000_000_001).is_err());
        assert!(open(&[1; 32], Role::Host, &sealed, 1_000_000_001 + MAX_AGE_MS).is_err());
        assert!(open(&[1; 32], Role::Host, &sealed, 1).is_err());
        for position in [0, 12, sealed.len() - 1] {
            let mut edited = sealed.clone();
            edited[position] ^= 1;
            assert!(open(&[1; 32], Role::Host, &edited, 1_000_000_001).is_err());
        }
    }

    #[test]
    fn nothing_readable_is_published() {
        let key = SecretKey::generate();
        let sealed = seal(&[1; 32], Role::Host, &key, &sample(&key)).unwrap();
        assert!(!sealed.windows(4).any(|part| part == b"2001"));
        assert!(
            !sealed
                .windows(32)
                .any(|part| part == key.public().as_bytes())
        );
        assert_ne!(
            storage_key(&[1; 32], Role::Host).verifying_key().to_bytes(),
            *key.public().as_bytes()
        );
        assert_ne!(
            storage_key(&[1; 32], Role::Host).to_bytes(),
            storage_key(&[1; 32], Role::Guest).to_bytes()
        );
    }
}
