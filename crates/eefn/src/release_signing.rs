//! Signed update feeds (docs/UPDATES.md). The person who releases eef signs
//! each feed file with a key that only they keep. The public half is built
//! into eef and eefn, so whoever takes over the place the feed is served
//! from still cannot offer a program of their own.
use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const SCHEMA: u32 = 1;
const MAX_FILE_BYTES: u64 = 64 * 1024;
/// Where eef's own feeds are. Another feed is its owner's to vouch for.
const OFFICIAL: [&str; 2] = [
    "https://raw.githubusercontent.com/eepyfishy/eef/",
    "https://github.com/eepyfishy/eef/",
];

#[derive(Clone, Debug, clap::Subcommand)]
pub enum Action {
    /// Make the key that signs releases, in a new file that only you keep.
    /// Prints the public half, which goes into update/release-keys.json.
    New { file: PathBuf },
    /// Sign update feed files with it.
    Sign {
        key: PathBuf,
        #[arg(required = true)]
        feeds: Vec<PathBuf>,
    },
    /// Check a feed file against the keys built into this eef.
    Check { feed: PathBuf },
}

/// Public keys by id. More than one lets a new key take over from an old.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    schema_version: u32,
    /// Base64 Ed25519 public keys.
    keys: BTreeMap<String, String>,
}

impl Keys {
    /// The keys built into this eef. None yet means feeds are not signed.
    pub fn built_in() -> Result<Self> {
        let keys: Self = serde_json::from_str(include_str!("../../../update/release-keys.json"))?;
        ensure!(keys.schema_version == SCHEMA, "unknown release keys");
        Ok(keys)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Signature {
    key_id: String,
    /// Base64 of the 64-byte Ed25519 signature.
    value: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrivateKey {
    schema_version: u32,
    note: String,
    key_id: String,
    /// Base64 PKCS#8.
    private_key: String,
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// What is signed: everything that decides which program is installed.
fn message(feed: &Value) -> Result<Vec<u8>> {
    let text = |name: &str| {
        feed[name]
            .as_str()
            .filter(|value| !value.is_empty() && !value.chars().any(char::is_control))
            .with_context(|| format!("the update feed has no usable {name}"))
    };
    let size = match &feed["size_bytes"] {
        Value::Null => 0,
        size => size
            .as_u64()
            .filter(|size| *size > 0)
            .context("the update feed has no usable size_bytes")?,
    };
    Ok(format!(
        "eef update 1\n{}\n{}\n{}\n{size}\n",
        text("version")?,
        text("url")?,
        text("sha256")?.to_ascii_lowercase()
    )
    .into_bytes())
}

/// Refuse a feed that eef's releaser did not sign. A feed someone set up
/// themselves may go unsigned, but a signature always has to be right.
pub fn check(url: &str, feed: &Value, keys: &Keys) -> Result<Option<String>> {
    let Some(signature) = feed.get("signature") else {
        if keys.keys.is_empty() || !official(url) {
            return Ok(None);
        }
        bail!("the update is not signed, so it was not installed")
    };
    let signature: Signature =
        serde_json::from_value(signature.clone()).context("the update's signature is damaged")?;
    let key = keys
        .keys
        .get(&signature.key_id)
        .context("the update is signed with a key this eef does not know")?;
    let key = b64().decode(key).context("invalid release key")?;
    let value = b64()
        .decode(&signature.value)
        .context("the update's signature is damaged")?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&message(feed)?, &value)
        .map_err(|_| {
            anyhow::anyhow!("the update does not match its signature, so it was not installed")
        })?;
    Ok(Some(signature.key_id))
}

/// Compared the way it is fetched, so another spelling is the same place.
fn official(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        let url = url.as_str().to_ascii_lowercase();
        OFFICIAL.iter().any(|ours| url.starts_with(ours))
    })
}

fn read(path: &Path) -> Result<Value> {
    let size = std::fs::metadata(path)
        .with_context(|| format!("cannot read {}", path.display()))?
        .len();
    ensure!(size <= MAX_FILE_BYTES, "{} is too large", path.display());
    serde_json::from_slice(&std::fs::read(path)?)
        .with_context(|| format!("{} is not JSON", path.display()))
}

fn new_key(file: &Path) -> Result<Value> {
    use sha2::Digest;
    use std::io::Write;
    let secret = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
        .map_err(|_| anyhow::anyhow!("no key could be made"))?;
    let pair = Ed25519KeyPair::from_pkcs8(secret.as_ref())
        .map_err(|_| anyhow::anyhow!("no key could be made"))?;
    let public = pair.public_key().as_ref();
    let key_id = format!(
        "eef-{}",
        &format!("{:x}", sha2::Sha256::digest(public))[..8]
    );
    let saved = PrivateKey {
        schema_version: SCHEMA,
        note: "PRIVATE: whoever has this file can sign eef updates. Never share it.".into(),
        key_id: key_id.clone(),
        private_key: b64().encode(secret.as_ref()),
    };
    let mut options = std::fs::OpenOptions::new();
    // Never over an earlier key.
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut output = options
        .open(file)
        .with_context(|| format!("{} could not be made", file.display()))?;
    output.write_all(&serde_json::to_vec_pretty(&saved)?)?;
    output.sync_all()?;
    Ok(
        json!({"schema_version":1,"report_type":"release_key","file":file,
        "public":{"key_id":key_id,"key":b64().encode(public)},
        "note":"Keep the file to yourself, with a copy somewhere safe such as a USB stick. Only the \"public\" part is meant to be shared."}),
    )
}

fn sign(key: &Path, feeds: &[PathBuf]) -> Result<Value> {
    let key: PrivateKey =
        serde_json::from_value(read(key)?).context("that is not a release key")?;
    ensure!(key.schema_version == SCHEMA, "unknown release key");
    let secret = b64()
        .decode(&key.private_key)
        .context("the release key is damaged")?;
    let pair = Ed25519KeyPair::from_pkcs8(&secret)
        .map_err(|_| anyhow::anyhow!("the release key is damaged"))?;
    // All are read and signed before any is written.
    let mut signed = Vec::new();
    for feed in feeds {
        let mut value = read(feed)?;
        let signature = pair.sign(&message(&value).with_context(|| feed.display().to_string())?);
        value["signature"] = json!({"key_id":key.key_id,"value":b64().encode(signature.as_ref())});
        signed.push((feed, value));
    }
    let mut report = Vec::new();
    for (feed, value) in signed {
        let mut bytes = serde_json::to_vec_pretty(&value)?;
        bytes.push(b'\n');
        crate::atomic_file::write(feed, &bytes)?;
        report.push(json!({"file":feed,"version":value["version"],"sha256":value["sha256"]}));
    }
    Ok(
        json!({"schema_version":1,"report_type":"signed_feeds","key_id":key.key_id,
        "signed":report}),
    )
}

pub fn execute(action: &Action) -> Result<Value> {
    match action {
        Action::New { file } => new_key(file),
        Action::Sign { key, feeds } => sign(key, feeds),
        Action::Check { feed } => {
            // As if it came from eef's own feed.
            let key_id = check(OFFICIAL[0], &read(feed)?, &Keys::built_in()?)?;
            Ok(
                json!({"schema_version":1,"report_type":"feed_check","signed_by":key_id,
                "note":key_id.is_none().then_some("This eef has no release key yet, so feeds are not signed.")}),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_releasers_feed_passes() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("release.key");
        let made = new_key(&key).unwrap();
        assert!(new_key(&key).is_err(), "an earlier key stays");
        let public = |made: &Value| Keys {
            schema_version: SCHEMA,
            keys: [(
                made["public"]["key_id"].as_str().unwrap().to_owned(),
                made["public"]["key"].as_str().unwrap().to_owned(),
            )]
            .into(),
        };
        let keys = public(&made);
        assert!(!made.to_string().contains("private_key"));
        let plain = json!({"version":"0.5.0","url":"https://example.com/eefn.exe",
            "sha256":"A".repeat(64),"size_bytes":10});
        let feed = dir.path().join("eefn.json");
        std::fs::write(&feed, plain.to_string()).unwrap();
        sign(&key, std::slice::from_ref(&feed)).unwrap();
        let signed = read(&feed).unwrap();
        let ours = format!("{}main/update/eefn.json", OFFICIAL[0]);
        assert_eq!(
            check(&ours, &signed, &keys).unwrap().as_deref(),
            made["public"]["key_id"].as_str()
        );
        for (name, value) in [
            ("version", json!("0.6.0")),
            ("url", json!("https://example.com/other.exe")),
            ("sha256", json!("b".repeat(64))),
            ("size_bytes", json!(11)),
            ("size_bytes", Value::Null),
        ] {
            let mut changed = signed.clone();
            changed[name] = value;
            assert!(check(&ours, &changed, &keys).is_err(), "{name}");
        }
        // Unsigned: refused from eef's own feed once it has a key.
        let shouted = ours.to_ascii_uppercase().replace("HTTPS", "https");
        for url in [ours.as_str(), &shouted] {
            assert!(check(url, &plain, &keys).is_err(), "{url}");
        }
        let theirs = "https://example.com/eefn.json";
        assert_eq!(check(theirs, &plain, &keys).unwrap(), None);
        let none = Keys::default();
        assert_eq!(check(&ours, &plain, &none).unwrap(), None);
        // Someone else's key, even under the same name.
        let other = public(&new_key(&dir.path().join("other.key")).unwrap());
        assert!(check(&ours, &signed, &other).is_err());
        let mut same_name = keys.clone();
        *same_name.keys.values_mut().next().unwrap() = other.keys.values().next().unwrap().clone();
        assert!(check(theirs, &signed, &same_name).is_err());
    }

    #[test]
    fn a_feed_without_an_artifact_is_not_signed() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("release.key");
        new_key(&key).unwrap();
        let paused = dir.path().join("eef.json");
        let text = include_str!("../../../update/eef.json");
        std::fs::write(&paused, text).unwrap();
        if read(&paused).unwrap()["enabled"] == json!(false) {
            assert!(sign(&key, std::slice::from_ref(&paused)).is_err());
            assert_eq!(std::fs::read_to_string(&paused).unwrap(), text);
        }
    }

    #[test]
    fn the_built_in_keys_are_usable() {
        for key in Keys::built_in().unwrap().keys.values() {
            assert_eq!(b64().decode(key).unwrap().len(), 32);
        }
    }
}
