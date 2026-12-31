//! Module indexes (docs/MODULE-INDEX.md): lists of modules that can be
//! installed, read from files the owner adds and from `module-index.json`,
//! which the eef node installer brings. Nothing is downloaded on its own.
//!
//! An index is official when it is signed with a key in
//! `module-index-keys.json`, which the eef node installer ships beside
//! eefn.exe like `module-pins.json`. No such key is published yet, so today
//! every index is a local source: listed, marked unsigned, and installable
//! only with the archive hash its entry gives, which `eefn modules install
//! --sha256` checks.
use anyhow::{Context, Result, bail, ensure};
use base64::Engine as _;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const SCHEMA: u32 = 1;
const MAX_INDEX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 2000;
const MAX_SOURCES: usize = 32;
const SOURCES_FILE: &str = "module-sources.json";
const KEYS_FILE: &str = "module-index-keys.json";
/// The index that came with this eef node, beside eefn.exe like the pins.
const SHIPPED_INDEX: &str = "module-index.json";

/// One module an index offers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub version: String,
    pub kind: crate::modules::Kind,
    #[serde(default)]
    pub description: String,
    pub min_engine: String,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    /// The archive's file name, as released.
    pub archive: String,
    pub sha256: String,
    pub size_bytes: u64,
    /// Where the archive is published (https): `eefn modules get` downloads
    /// it when the person at that PC asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// The signed part of an index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Body {
    pub schema_version: u32,
    pub name: String,
    pub published_at_ms: u64,
    pub modules: Vec<Entry>,
}

/// An index file: its body and, for an official one, an Ed25519 signature
/// over the body's canonical JSON: compact, object keys sorted (as
/// serde_json writes a `Value`).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    pub body: serde_json::Value,
    #[serde(default)]
    pub signature: Option<Signature>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signature {
    pub key_id: String,
    /// Base64 of the 64-byte Ed25519 signature.
    pub value: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    pub schema_version: u32,
    /// key id -> base64 Ed25519 public key.
    pub keys: std::collections::BTreeMap<String, String>,
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

fn is_hex_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Entry {
    fn validate(&self) -> Result<()> {
        ensure!(
            crate::modules::valid_module_id(&self.id),
            "invalid module id {}",
            self.id
        );
        ensure!(
            crate::gpu_sensors::version_like(&self.version)
                && crate::gpu_sensors::version_like(&self.min_engine),
            "module {} has an invalid version",
            self.id
        );
        ensure!(
            is_hex_sha256(&self.sha256),
            "module {} has an invalid sha256",
            self.id
        );
        ensure!(
            !self.archive.is_empty()
                && self.archive.len() <= 200
                && !self.archive.contains(['/', '\\', ':'])
                && self.archive.ends_with(".zip"),
            "module {} has an invalid archive name",
            self.id
        );
        ensure!(
            self.description.len() <= 1000,
            "module {} description is too long",
            self.id
        );
        for need in &self.requires {
            ensure!(
                crate::modules::valid_module_id(need),
                "invalid requirement {need}"
            );
        }
        if let Some(url) = &self.url {
            ensure!(
                url.len() <= 2048 && url.starts_with("https://"),
                "module {} url must be https",
                self.id
            );
        }
        Ok(())
    }
}

/// Where an index came from and whether it is official.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    /// Signed with a key the installer ships.
    Official { key_id: String },
    /// Came with this eef node, like the program itself.
    Shipped,
    /// A file the owner added; not signed by a shipped key.
    Local,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Loaded {
    pub path: PathBuf,
    pub trust: Trust,
    pub body: Body,
}

/// Read and check one index file.
pub fn load(path: &Path, keys: &Keys) -> Result<Loaded> {
    let size = std::fs::metadata(path)
        .with_context(|| format!("cannot read {}", path.display()))?
        .len();
    ensure!(size <= MAX_INDEX_BYTES, "module index is too large");
    let bytes = std::fs::read(path)?;
    let file: File = serde_json::from_slice(&bytes).context("not a module index")?;
    let body: Body = serde_json::from_value(file.body.clone()).context("not a module index")?;
    ensure!(body.schema_version == SCHEMA, "unsupported module index");
    ensure!(
        !body.name.is_empty() && body.name.len() <= 100,
        "module index name must be 1-100 bytes"
    );
    ensure!(
        body.modules.len() <= MAX_ENTRIES,
        "module index lists too many modules"
    );
    let mut seen = std::collections::BTreeSet::new();
    for entry in &body.modules {
        entry.validate()?;
        ensure!(
            seen.insert((entry.id.clone(), entry.version.clone())),
            "module index lists {} {} twice",
            entry.id,
            entry.version
        );
    }
    let trust = match &file.signature {
        None => Trust::Local,
        Some(signature) => {
            let key = keys
                .keys
                .get(&signature.key_id)
                .with_context(|| format!("module index key {} is not shipped", signature.key_id))?;
            let key = b64().decode(key).context("invalid module index key")?;
            let value = b64()
                .decode(&signature.value)
                .context("invalid module index signature")?;
            UnparsedPublicKey::new(&ED25519, key)
                .verify(&serde_json::to_vec(&file.body)?, &value)
                .map_err(|_| anyhow::anyhow!("module index signature does not verify"))?;
            Trust::Official {
                key_id: signature.key_id.clone(),
            }
        }
    };
    Ok(Loaded {
        path: path.to_owned(),
        trust,
        body,
    })
}

/// The index the installer brought, if there is one, then those the owner added.
fn load_all(config: &Path, shipped: Option<&Path>) -> Result<Vec<(PathBuf, Result<Loaded>)>> {
    let keys = shipped_keys();
    let mut all = Vec::new();
    if let Some(path) = shipped.filter(|path| path.is_file()) {
        let loaded = load(path, &keys).map(|loaded| Loaded {
            trust: Trust::Shipped,
            ..loaded
        });
        all.push((path.to_owned(), loaded));
    }
    for file in load_sources(config)?.files {
        let loaded = load(&file, &keys);
        all.push((file, loaded));
    }
    Ok(all)
}

fn shipped_index() -> Option<PathBuf> {
    let exe = crate::one_place::own_executable().ok()?;
    Some(exe.with_file_name(SHIPPED_INDEX))
}

/// The keys shipped beside the running eefn; none yet means no official index.
pub fn shipped_keys() -> Keys {
    crate::one_place::own_executable()
        .ok()
        .and_then(|exe| std::fs::read(exe.with_file_name(KEYS_FILE)).ok())
        .and_then(|bytes| serde_json::from_slice::<Keys>(&bytes).ok())
        .filter(|keys| keys.schema_version == 1)
        .unwrap_or(Keys {
            schema_version: 1,
            ..Keys::default()
        })
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sources {
    pub schema_version: u32,
    pub files: Vec<PathBuf>,
}

pub fn sources_path(config: &Path) -> PathBuf {
    config.with_file_name(SOURCES_FILE)
}

pub fn load_sources(config: &Path) -> Result<Sources> {
    match std::fs::read(sources_path(config)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Sources {
            schema_version: 1,
            files: Vec::new(),
        }),
        Err(error) => Err(error.into()),
    }
}

/// Add an index file the person at this PC chose; it is checked first.
pub fn add_source(config: &Path, file: &Path) -> Result<Loaded> {
    let file =
        std::fs::canonicalize(file).with_context(|| format!("cannot find {}", file.display()))?;
    let loaded = load(&file, &shipped_keys())?;
    let mut sources = load_sources(config)?;
    if !sources.files.contains(&file) {
        if sources.files.len() >= MAX_SOURCES {
            bail!("at most {MAX_SOURCES} module indexes")
        }
        sources.files.push(file);
        crate::atomic_file::write(&sources_path(config), &serde_json::to_vec_pretty(&sources)?)?;
    }
    Ok(loaded)
}

pub fn remove_source(config: &Path, file: &Path) -> Result<bool> {
    let mut sources = load_sources(config)?;
    let before = sources.files.len();
    let target = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_owned());
    sources.files.retain(|f| f != &target && f != file);
    let changed = sources.files.len() != before;
    if changed {
        crate::atomic_file::write(&sources_path(config), &serde_json::to_vec_pretty(&sources)?)?;
    }
    Ok(changed)
}

/// Every module the added indexes offer, each with its source; an index
/// that no longer reads is reported, not dropped.
pub fn available(config: &Path) -> Result<serde_json::Value> {
    let keys = shipped_keys();
    let mut modules = Vec::new();
    let mut indexes = Vec::new();
    // Those the installer brought are here already.
    for (manifest, pin, archive) in crate::modules::offered_here() {
        let entry = shipped_entry(&manifest, &pin, &archive);
        modules.push(
            serde_json::json!({"entry":entry,"index":"this eef node","trust":"shipped",
            "get":format!("eefn modules get {}", manifest.id)}),
        );
    }
    for (file, loaded) in load_all(config, shipped_index().as_deref())? {
        match loaded {
            Ok(loaded) => {
                indexes.push(
                    serde_json::json!({"path":loaded.path,"name":loaded.body.name,
                    "trust":loaded.trust,"modules":loaded.body.modules.len()}),
                );
                for entry in &loaded.body.modules {
                    modules.push(serde_json::json!({"entry":entry,"index":loaded.body.name,
                        "trust":loaded.trust,
                        "install":format!("eefn modules install {} --sha256 {}", entry.archive, entry.sha256),
                        "get":entry.url.as_ref().map(|_| format!("eefn modules get {} --version {}", entry.id, entry.version))}));
                }
            }
            Err(error) => {
                indexes.push(serde_json::json!({"path":file,"error":format!("{error:#}")}))
            }
        }
    }
    Ok(
        serde_json::json!({"schema_version":1,"report_type":"module_index",
        "official_keys":keys.keys.len(),"indexes":indexes,"modules":modules,
        "note":"Nothing downloads on its own. eefn modules get <id> downloads an entry with an https address and checks its size and hash; or fetch the archive yourself and install it with the command shown."}),
    )
}

fn shipped_entry(
    manifest: &crate::modules::Manifest,
    pin: &crate::modules::Pin,
    archive: &Path,
) -> Entry {
    Entry {
        id: manifest.id.clone(),
        version: manifest.version.clone(),
        kind: manifest.kind,
        description: manifest.description.clone(),
        min_engine: manifest.min_engine.clone(),
        requires: manifest.requires.clone(),
        permissions: manifest.permissions.clone(),
        archive: format!("{}-module.zip", manifest.id),
        sha256: pin.sha256.clone(),
        size_bytes: std::fs::metadata(archive).map_or(0, |file| file.len()),
        url: None,
    }
}

fn version_key(version: &str) -> Vec<u64> {
    version
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// The entry for a module across the added indexes: the given version, or
/// the newest one offered.
pub fn find(config: &Path, id: &str, version: Option<&str>) -> Result<(Entry, Trust)> {
    find_in(config, shipped_index().as_deref(), id, version)
}

fn find_in(
    config: &Path,
    shipped: Option<&Path>,
    id: &str,
    version: Option<&str>,
) -> Result<(Entry, Trust)> {
    let mut best: Option<(Entry, Trust)> = None;
    for (_, loaded) in load_all(config, shipped)? {
        let Ok(loaded) = loaded else {
            continue;
        };
        for entry in loaded.body.modules {
            if entry.id != id || version.is_some_and(|v| v != entry.version) {
                continue;
            }
            if best
                .as_ref()
                .is_none_or(|(b, _)| version_key(&entry.version) > version_key(&b.version))
            {
                best = Some((entry, loaded.trust.clone()));
            }
        }
    }
    best.with_context(|| match version {
        Some(version) => format!("no added module index offers {id} {version}"),
        None => format!("no added module index offers {id}"),
    })
}

/// Download an index entry's archive (https only, at most its listed size,
/// checked against its SHA-256) into `module-downloads/` beside the config.
/// Asked for by the person at this PC; nothing downloads on its own.
pub async fn download(config: &Path, entry: &Entry) -> Result<PathBuf> {
    let url = entry
        .url
        .as_deref()
        .with_context(|| format!("{} {} lists no download address", entry.id, entry.version))?;
    let artifact = crate::model_manifest::GgufArtifact::from_catalog(
        &serde_json::json!({"url":url,"sha256":entry.sha256,"bytes":entry.size_bytes}),
    )
    .context("the module's download address must be https without credentials")?;
    let directory = config.with_file_name("module-downloads");
    std::fs::create_dir_all(&directory)?;
    let destination = directory.join(&entry.archive);
    if std::fs::read(&destination).is_ok_and(|bytes| {
        use sha2::Digest;
        format!("{:x}", sha2::Sha256::digest(&bytes)) == entry.sha256
    }) {
        return Ok(destination);
    }
    let partial = directory.join(format!("{}.partial", entry.archive));
    let mut file = tokio::fs::File::create(&partial).await?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() > 8
                || attempt.url().scheme() != "https"
                || !attempt.url().username().is_empty()
                || attempt.url().password().is_some()
            {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()?;
    let received = crate::artifact_transfer::receive(
        &client,
        &artifact,
        &mut file,
        |remaining| {
            if fs2::available_space(&directory)? < remaining.saturating_add(64 << 20) {
                bail!("not enough free space for this module")
            }
            Ok(())
        },
        |_, _, _| Ok(()),
    )
    .await;
    drop(file);
    match received {
        Ok(digest) if digest == entry.sha256 => {
            std::fs::rename(&partial, &destination)?;
            Ok(destination)
        }
        Ok(_) => {
            let _ = std::fs::remove_file(&partial);
            bail!("the downloaded module does not match its SHA-256")
        }
        Err(error) => {
            let _ = std::fs::remove_file(&partial);
            Err(error)
        }
    }
}

/// The entries that are newer than an installed module, from what came with
/// this eef node or is signed by eef. An index the owner added vouches for
/// nobody, so what it lists is only installed when they name it.
pub fn newer(config: &Path) -> Result<Vec<Entry>> {
    newer_in(config, shipped_index().as_deref())
}

fn newer_in(config: &Path, shipped: Option<&Path>) -> Result<Vec<Entry>> {
    use crate::modules::State;
    let state = State::load(&State::path_for(config))?;
    let mut found: Vec<Entry> = Vec::new();
    for (_, loaded) in load_all(config, shipped)? {
        let Ok(loaded) = loaded else { continue };
        if loaded.trust == Trust::Local {
            continue;
        }
        for entry in loaded.body.modules {
            let installed = state.modules.get(&entry.id);
            let newer = installed.is_some_and(|have| {
                have.location.is_none() && version_key(&entry.version) > version_key(&have.version)
            });
            if !newer
                || entry.url.is_none()
                || !crate::modules::supports(&entry.min_engine, crate::VERSION)
            {
                continue;
            }
            match found.iter_mut().find(|other| other.id == entry.id) {
                Some(other) if version_key(&entry.version) > version_key(&other.version) => {
                    *other = entry;
                }
                Some(_) => {}
                None => found.push(entry),
            }
        }
    }
    Ok(found)
}

/// `eefn modules update`: the newer versions of the named modules, or of all.
pub async fn update(config: &Path, ids: &[String]) -> Result<serde_json::Value> {
    use crate::modules::State;
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE
        .try_lock()
        .context("modules are being brought up to date already")?;
    let state = State::load(&State::path_for(config))?;
    if let Some(id) = ids.iter().find(|id| !state.modules.contains_key(*id)) {
        bail!("module {id} is not installed")
    }
    let mut updated = Vec::new();
    for entry in newer(config)? {
        if !ids.is_empty() && !ids.contains(&entry.id) {
            continue;
        }
        let before = state.modules[&entry.id].clone();
        let report = get(config, &entry.id, Some(&entry.version), None)
            .await
            .with_context(|| format!("{} {}", entry.id, entry.version))?;
        if report["needs_full_access"].is_object() {
            bail!(
                "{} asks for full access now; install it with eefn modules get {0}",
                entry.id
            )
        }
        crate::modules::settle_update(config, &entry.id, &before)?;
        updated.push(serde_json::json!({"id":entry.id,"from":before.version,"to":entry.version}));
    }
    Ok(
        serde_json::json!({"schema_version":1,"report_type":"module_update","success":true,
        "updated":updated,
        "note":"A running model or helper uses the new version from its next start."}),
    )
}

/// `eefn modules get`: find, download, check and install a module an added
/// index offers. Only for the person at this PC (the command line or the
/// local app); never from another PC. The archive is kept while the person
/// is asked about full access, so their answer downloads nothing again.
pub async fn get(
    config: &Path,
    id: &str,
    version: Option<&str>,
    full_access: Option<&str>,
) -> Result<serde_json::Value> {
    let brought = tokio::task::spawn_blocking(crate::modules::offered_here).await?;
    if let Some((_, _, archive)) = brought
        .into_iter()
        .find(|(manifest, ..)| manifest.id == id && version.is_none_or(|v| v == manifest.version))
    {
        // Its pin vouches for it, so nothing is downloaded or asked.
        let install = crate::modules::Action::Install {
            archive,
            sha256: None,
            full_access: full_access.map(str::to_owned),
        };
        let config = config.to_owned();
        return tokio::task::spawn_blocking(move || {
            crate::modules::execute(&config, &install, crate::modules::Origin::Local)
        })
        .await?;
    }
    let (entry, trust) = find(config, id, version)?;
    let archive = download(config, &entry).await?;
    let install = crate::modules::Action::Install {
        archive: archive.clone(),
        sha256: Some(entry.sha256.clone()),
        full_access: full_access.map(str::to_owned),
    };
    let config_path = config.to_owned();
    let mut report = tokio::task::spawn_blocking(move || {
        crate::modules::execute(&config_path, &install, crate::modules::Origin::Local)
    })
    .await?;
    if !report
        .as_ref()
        .is_ok_and(|report| report["needs_full_access"].is_object())
    {
        let _ = std::fs::remove_file(&archive);
    }
    if let Ok(report) = &mut report {
        report["downloaded"] = serde_json::json!({"id":entry.id,"version":entry.version,
            "bytes":entry.size_bytes,"index_trust":trust});
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::json;

    fn body() -> serde_json::Value {
        json!({"schema_version":1,"name":"test index","published_at_ms":1,"modules":[{
            "id":"someone.weather","version":"1.2.0","kind":"capabilities",
            "min_engine":"0.5.0","archive":"someone.weather-1.2.0.zip",
            "sha256":"a".repeat(64),"size_bytes":1000,
            "url":"https://example.com/someone.weather-1.2.0.zip"}]})
    }

    #[test]
    fn the_index_that_came_with_the_node_needs_no_adding() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let shipped = dir.path().join(SHIPPED_INDEX);
        let find = |version| find_in(&config, Some(&shipped), "someone.weather", version);
        assert!(find(None).is_err(), "there is none");
        std::fs::write(&shipped, json!({"body": body()}).to_string()).unwrap();
        let (entry, trust) = find(None).unwrap();
        assert_eq!((entry.version.as_str(), trust), ("1.2.0", Trust::Shipped));
        assert!(find(Some("9.0.0")).is_err());
        // The one in this repository can be read by this version.
        let own = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/module-index.json");
        let own = load(&own, &shipped_keys()).unwrap();
        assert!(own.body.modules.iter().all(|entry| entry.url.is_some()));
    }

    #[test]
    fn only_what_eef_releases_is_brought_up_to_date() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let shipped = dir.path().join(SHIPPED_INDEX);
        let installed = |version: &str| {
            json!({"schema_version":1,"modules":{"someone.weather":
                {"version":version,"kind":"capabilities","enabled":false}}})
            .to_string()
        };
        let modules = dir.path().join("modules.json");
        let newer = || {
            let found = newer_in(&config, Some(&shipped)).unwrap();
            found.into_iter().map(|e| e.version).collect::<Vec<_>>()
        };
        // Its index was added by the owner: offered, never by itself.
        let own = dir.path().join("own.json");
        std::fs::write(&own, json!({"body": body()}).to_string()).unwrap();
        add_source(&config, &own).unwrap();
        std::fs::write(&modules, installed("1.0.0")).unwrap();
        assert!(newer().is_empty());
        std::fs::write(&shipped, json!({"body": body()}).to_string()).unwrap();
        assert_eq!(newer(), ["1.2.0"]);
        std::fs::write(&modules, installed("1.2.0")).unwrap();
        assert!(newer().is_empty());
        std::fs::remove_file(&modules).unwrap();
        assert!(newer().is_empty(), "nothing new is installed");
    }

    #[test]
    fn get_finds_the_newest_offered_version() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let mut newer = body();
        newer["modules"][0]["version"] = json!("1.10.0");
        newer["name"] = json!("newer index");
        for (name, value) in [("a.json", body()), ("b.json", newer)] {
            let file = dir.path().join(name);
            std::fs::write(&file, serde_json::to_vec(&json!({"body":value})).unwrap()).unwrap();
            add_source(&config, &file).unwrap();
        }
        let (entry, trust) = find(&config, "someone.weather", None).unwrap();
        assert_eq!(entry.version, "1.10.0");
        assert_eq!(trust, Trust::Local);
        let (entry, _) = find(&config, "someone.weather", Some("1.2.0")).unwrap();
        assert_eq!(entry.version, "1.2.0");
        assert!(find(&config, "someone.weather", Some("9.0.0")).is_err());
        assert!(find(&config, "someone.else", None).is_err());
        let report = available(&config).unwrap();
        assert!(
            report["modules"][0]["get"]
                .as_str()
                .unwrap()
                .starts_with("eefn modules get someone.weather")
        );
    }

    #[test]
    fn local_indexes_list_and_signed_ones_need_a_shipped_key() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let local = dir.path().join("local.json");
        std::fs::write(&local, serde_json::to_vec(&json!({"body":body()})).unwrap()).unwrap();
        let loaded = add_source(&config, &local).unwrap();
        assert_eq!(loaded.trust, Trust::Local);
        let report = available(&config).unwrap();
        assert_eq!(report["modules"][0]["entry"]["id"], "someone.weather");
        assert!(
            report["modules"][0]["install"]
                .as_str()
                .unwrap()
                .contains("--sha256 aaaa")
        );

        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let text = serde_json::to_string(&body()).unwrap();
        let signature = b64().encode(pair.sign(text.as_bytes()).as_ref());
        let signed = dir.path().join("signed.json");
        std::fs::write(
            &signed,
            format!(
                r#"{{"body":{text},"signature":{{"key_id":"eef-2027","value":"{signature}"}}}}"#
            ),
        )
        .unwrap();
        let mut keys = Keys {
            schema_version: 1,
            ..Keys::default()
        };
        assert!(load(&signed, &keys).is_err(), "key not shipped");
        keys.keys
            .insert("eef-2027".into(), b64().encode(pair.public_key().as_ref()));
        assert_eq!(
            load(&signed, &keys).unwrap().trust,
            Trust::Official {
                key_id: "eef-2027".into()
            }
        );
        let tampered = std::fs::read_to_string(&signed)
            .unwrap()
            .replace("test index", "evil index");
        std::fs::write(&signed, tampered).unwrap();
        assert!(load(&signed, &keys).is_err(), "body changed after signing");
        assert!(remove_source(&config, &local).unwrap());
    }

    #[test]
    fn entries_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        for (field, value) in [
            ("sha256", json!("xyz")),
            ("archive", json!("../evil.zip")),
            ("url", json!("http://plain.example/a.zip")),
            ("id", json!("Bad Id")),
        ] {
            let mut bad = body();
            bad["modules"][0][field] = value;
            let path = dir.path().join("bad.json");
            std::fs::write(&path, serde_json::to_vec(&json!({"body":bad})).unwrap()).unwrap();
            assert!(load(&path, &Keys::default()).is_err(), "{field}");
        }
    }
}
