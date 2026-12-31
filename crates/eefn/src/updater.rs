//! Verified, versioned node updates.
//!
//! Windows cannot replace a running executable. Updates therefore install into
//! `versions/<version>/` and atomically switch `current.txt`; the next launch
//! uses the new version and the previous directory remains available for rollback.
//! Same-version repair generations are selected by bundle_selection, not by
//! overwriting a semantic version directory.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use sha2::{Digest, Sha256};

#[path = "../../../shared/installer_payload.rs"]
mod installer_payload;

#[path = "updater_activation.rs"]
mod activation;

#[path = "updater_archive.rs"]
mod archive_preparation;

// Installers contain runtimes, never model weights. Bound both declared and
// streamed sizes, including servers that omit Content-Length.
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const MAX_UPDATE_BYTES: usize = 512 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    pub url: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateCheck {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub prerelease_blocked: bool,
    #[serde(default)]
    pub feed_paused: bool,
    pub sha256: String,
    pub dist_url: String,
    /// Offered by eef's test feed, which only PCs in dev mode read
    /// (crate::dev_mode).
    #[serde(default)]
    pub test_build: bool,
    /// Why the test feed could not be read, while the stable one could.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_feed_error: Option<String>,
}

impl UpdateCheck {
    pub fn require_available(&self) -> Result<()> {
        if self.test_build {
            if !self.update_available {
                bail!("No newer test build is available")
            }
            return Ok(());
        }
        if self.feed_paused {
            bail!("The stable update feed is paused")
        }
        if self.prerelease_blocked {
            bail!("The feed offers a prerelease. Feed installation requires a stable release")
        }
        if !self.update_available {
            bail!("No newer stable version is available")
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateApplied {
    pub new_version: String,
    pub previous_version: Option<String>,
    pub restart: bool,
    pub install_dir: PathBuf,
}

/// Read a bounded, validated installed selector; corruption is not "no update".
pub fn installed_version(install_dir: &Path) -> Result<Option<String>> {
    read_version_selector(&install_dir.join("current.txt"))
}

fn read_version_selector(path: &Path) -> Result<Option<String>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(1025).read_to_end(&mut bytes)?;
    if bytes.len() > 1024 {
        bail!("installed version selector is too large")
    }
    let value = String::from_utf8(bytes)?;
    let version = value.trim();
    if version.is_empty() {
        return Ok(None);
    }
    validate_version(version)?;
    Ok(Some(version.into()))
}

/// One-shot owner selection, never persisted as an automatic-update preference.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExplicitUpdate {
    pub schema_version: u32,
    pub expected_node_id: String,
    pub request_id: String,
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub allow_prerelease: bool,
}

impl ExplicitUpdate {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1 {
            bail!("unsupported explicit update schema")
        }
        crate::network::validate_node_id(&self.expected_node_id)?;
        if uuid::Uuid::parse_str(&self.request_id)?.to_string() != self.request_id {
            bail!("update request_id must be a canonical UUID")
        }
        validate_artifact(
            &self.version,
            &self.url,
            &self.sha256,
            self.size_bytes,
            self.allow_prerelease,
        )
    }
}

pub(crate) fn validate_artifact(
    version: &str,
    url: &str,
    sha256: &str,
    size: u64,
    allow_prerelease: bool,
) -> Result<()> {
    validate_version(version)?;
    if version.contains('-') && !allow_prerelease {
        bail!("explicit prerelease selection requires allow_prerelease")
    }
    validate_https_artifact(url)?;
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("explicit selection requires an exact SHA-256")
    }
    if size == 0 || size > MAX_UPDATE_BYTES as u64 {
        bail!("explicit selection size must be positive and at most 512 MiB")
    }
    Ok(())
}

pub(crate) fn validate_https_artifact(url: &str) -> Result<()> {
    if url.len() > 4096 || url.chars().any(char::is_control) {
        bail!("invalid update URL")
    }
    let parsed = reqwest::Url::parse(url)?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
    {
        bail!("explicit update requires HTTPS without credentials or a fragment")
    }
    Ok(())
}

pub async fn apply_explicit_for<G>(
    request: &ExplicitUpdate,
    install_dir: impl AsRef<Path>,
    current_version: &str,
    timeout: Duration,
    program: &str,
    authorize: impl Fn() -> Result<G>,
) -> Result<UpdateApplied> {
    request.validate()?;
    if !is_newer(&request.version, current_version) {
        bail!("explicit update must be newer than the running version")
    }
    drop(authorize()?);
    let manifest = UpdateManifest {
        version: request.version.clone(),
        url: request.url.clone(),
        sha256: request.sha256.clone(),
        size_bytes: Some(request.size_bytes),
    };
    install_manifest(
        &manifest,
        install_dir.as_ref(),
        timeout,
        program,
        current_version,
        true,
        authorize,
    )
    .await
}

/// One release of eef by its version, as it is on GitHub. Naming a version is a
/// choice of its own: it needs no dev mode, and it may be a test build. GitHub
/// gives the size and the SHA-256 that the download is then checked against.
pub async fn named_release(program: &str, version: &str) -> Result<UpdateManifest> {
    let version = version.trim().trim_start_matches('v');
    validate_program(program)?;
    validate_version(version)?;
    let url = format!("https://api.github.com/repos/eepyfishy/eef/releases/tags/v{version}");
    let bytes = fetch_with_policy(&url, Duration::from_secs(30), MAX_MANIFEST_BYTES, true)
        .await
        .map_err(|error| {
            let missing = error
                .downcast_ref::<reqwest::Error>()
                .is_some_and(|e| e.status() == Some(reqwest::StatusCode::NOT_FOUND));
            if missing {
                anyhow::anyhow!("eef has no release {version}")
            } else {
                error.context("could not ask GitHub about this release")
            }
        })?;
    release_file(&serde_json::from_slice(&bytes)?, program, version)
}

fn release_file(
    release: &serde_json::Value,
    program: &str,
    version: &str,
) -> Result<UpdateManifest> {
    if release["tag_name"] != format!("v{version}") || release["draft"] == true {
        bail!("eef has no release {version}")
    }
    let name = format!("{program}-installer.exe");
    let file = release["assets"]
        .as_array()
        .and_then(|files| files.iter().find(|file| file["name"] == name))
        .with_context(|| format!("release {version} has no {name}"))?;
    let sha256 = file["digest"]
        .as_str()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .context("GitHub gives no checksum for this release")?;
    let size = file["size"].as_u64().unwrap_or_default();
    let url = format!("https://github.com/eepyfishy/eef/releases/download/v{version}/{name}");
    validate_artifact(version, &url, sha256, size, true)?;
    Ok(UpdateManifest {
        version: version.into(),
        url,
        sha256: sha256.into(),
        size_bytes: Some(size),
    })
}

/// Install the version somebody named, and nothing else.
pub async fn apply_named(
    version: &str,
    install_dir: impl AsRef<Path>,
    timeout: Duration,
    program: &str,
    current_version: &str,
) -> Result<UpdateApplied> {
    let manifest = named_release(program, version).await?;
    install_manifest(
        &manifest,
        install_dir.as_ref(),
        timeout,
        program,
        current_version,
        true,
        || Ok(()),
    )
    .await
}

/// eef's own feed of test and nightly builds. Only PCs in dev mode read it
/// (crate::dev_mode), and only signed with a test key.
pub const TEST_FEED: &str =
    "https://raw.githubusercontent.com/eepyfishy/eef/test-feed/update/test/";

pub fn test_feed(program: &str) -> String {
    format!("{TEST_FEED}{program}.json")
}

/// The usual spellings of the test feed, for a clear refusal when it is set
/// as a stable feed. Not every spelling is caught (an escaped letter, say):
/// what keeps test builds off the stable path is that only a test key signs
/// them, with its own message, and that a test version always has a "-".
fn is_test_feed(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        let url = url.as_str().to_ascii_lowercase();
        url.starts_with(TEST_FEED)
            || url.starts_with(
                "https://raw.githubusercontent.com/eepyfishy/eef/refs/heads/test-feed/",
            )
            || url.starts_with("https://github.com/eepyfishy/eef/raw/test-feed/")
            || url.starts_with("https://github.com/eepyfishy/eef/raw/refs/heads/test-feed/")
            || url.starts_with("https://github.com/eepyfishy/eef/blob/test-feed/")
    })
}

/// Which builds a feed may offer and who has to have signed it.
#[derive(Clone, Copy)]
enum Trust<'a> {
    /// Stable releases only, signed with a release key once eef has one.
    Stable,
    /// Test builds too, always signed with one of these test keys.
    Test(&'a crate::release_signing::Keys),
}

pub async fn load_manifest(url: &str, timeout: Duration) -> Result<UpdateManifest> {
    load_feed(url, timeout, Trust::Stable)
        .await?
        .context("stable update feed is paused; no artifact is available")
}

async fn load_feed(
    url: &str,
    timeout: Duration,
    trust: Trust<'_>,
) -> Result<Option<UpdateManifest>> {
    if matches!(trust, Trust::Stable) && is_test_feed(url) {
        bail!("eef's test feed is read only by a PC in dev mode; turn on dev mode instead")
    }
    let bytes = fetch(url, timeout, MAX_MANIFEST_BYTES).await?;
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).context("manifest is not valid JSON")?;
    if value.get("enabled") == Some(&serde_json::json!(false)) {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct PausedFeed {
            schema_version: u32,
            enabled: bool,
            reason: String,
        }
        let paused: PausedFeed = serde_json::from_value(value)?;
        if paused.schema_version != 1 || paused.enabled || paused.reason.len() > 512 {
            bail!("invalid paused update feed")
        }
        return Ok(None);
    }
    match trust {
        Trust::Stable => {
            crate::release_signing::check(url, &value, &crate::release_signing::Keys::built_in()?)?;
        }
        Trust::Test(keys) => {
            crate::release_signing::check_test(&value, keys)?;
        }
    }
    let manifest: UpdateManifest =
        serde_json::from_value(value).context("manifest is not valid JSON")?;
    if manifest.version.trim().is_empty()
        || manifest.url.trim().is_empty()
        || manifest.sha256.len() != 64
        || !manifest.sha256.bytes().all(|b| b.is_ascii_hexdigit())
    {
        bail!("manifest must contain version, url, and a 64-character sha256");
    }
    validate_version(&manifest.version)?;
    // A test feed offers test versions only, which the stable path always
    // blocks, so a test build never reaches a PC through a stable feed.
    if matches!(trust, Trust::Test(_)) && !manifest.version.contains('-') {
        bail!("the test feed offers a version that is not a test build")
    }
    if manifest
        .size_bytes
        .is_some_and(|size| size == 0 || size > MAX_UPDATE_BYTES as u64)
    {
        bail!("Update size must be positive and no larger than 512 MiB")
    }
    Ok(Some(manifest))
}

pub async fn check(url: &str, current_version: &str, timeout: Duration) -> Result<UpdateCheck> {
    check_as(url, current_version, timeout, Trust::Stable).await
}

async fn check_as(
    url: &str,
    current_version: &str,
    timeout: Duration,
    trust: Trust<'_>,
) -> Result<UpdateCheck> {
    let test_build = matches!(trust, Trust::Test(_));
    let Some(manifest) = load_feed(url, timeout, trust).await? else {
        return Ok(UpdateCheck {
            current_version: current_version.into(),
            latest_version: current_version.into(),
            update_available: false,
            prerelease_blocked: false,
            feed_paused: true,
            sha256: String::new(),
            dist_url: String::new(),
            test_build,
            test_feed_error: None,
        });
    };
    let prerelease_blocked = !test_build && manifest.version.contains('-');
    Ok(UpdateCheck {
        current_version: current_version.into(),
        latest_version: manifest.version.clone(),
        update_available: !prerelease_blocked && is_newer(&manifest.version, current_version),
        prerelease_blocked,
        feed_paused: false,
        sha256: manifest.sha256,
        dist_url: manifest.url,
        test_build,
        test_feed_error: None,
    })
}

/// Check the feeds this PC follows: its stable feed, and with dev mode on
/// eef's test feed too. The newer offer wins; a stable release newer than
/// every test build is offered as usual.
pub async fn check_followed(
    stable: Option<&str>,
    program: &str,
    current_version: &str,
    timeout: Duration,
    dev_mode: bool,
) -> Result<UpdateCheck> {
    let keys = crate::release_signing::Keys::built_in_test()?;
    check_followed_with(
        stable,
        &test_feed(program),
        &keys,
        current_version,
        timeout,
        dev_mode,
    )
    .await
}

async fn check_followed_with(
    stable: Option<&str>,
    test_url: &str,
    keys: &crate::release_signing::Keys,
    current_version: &str,
    timeout: Duration,
    dev_mode: bool,
) -> Result<UpdateCheck> {
    let stable = match stable {
        Some(url) => Some(check(url, current_version, timeout).await),
        None => None,
    };
    if !dev_mode {
        return stable.unwrap_or_else(|| bail!("no update feed is configured"));
    }
    // No test key built in: nothing to ask the test feed for.
    let test = if keys.is_empty() {
        Err(anyhow::anyhow!(
            "This eef has no key for test builds yet, so it can't take any until a build that has one is installed."
        ))
    } else {
        check_as(test_url, current_version, timeout, Trust::Test(keys)).await
    };
    match (stable, test) {
        (Some(Ok(stable)), Ok(test)) => Ok(
            if test.update_available
                && (!stable.update_available
                    || is_newer(&test.latest_version, &stable.latest_version))
            {
                test
            } else {
                stable
            },
        ),
        (Some(Ok(mut stable)), Err(error)) => {
            stable.test_feed_error = Some(format!("{error:#}"));
            Ok(stable)
        }
        (Some(Err(_)) | None, Ok(test)) => Ok(test),
        (Some(Err(error)), Err(_)) | (None, Err(error)) => Err(error),
    }
}

/// Install what check_followed offered, or what it offers now. A test build
/// installs only while dev mode is on, from eef's test feed, and only if the
/// offer is the same when it is read again. `dev_mode` is asked again at each
/// authorization, up to the switch to the new version.
#[allow(clippy::too_many_arguments)]
pub async fn apply_followed<G>(
    stable: Option<&str>,
    install_dir: impl AsRef<Path>,
    timeout: Duration,
    program: &str,
    current_version: &str,
    observed: Option<&UpdateCheck>,
    dev_mode: impl Fn() -> bool,
    authorize: impl Fn() -> Result<G>,
) -> Result<UpdateApplied> {
    let keys = crate::release_signing::Keys::built_in_test()?;
    apply_followed_with(
        stable,
        &test_feed(program),
        &keys,
        install_dir.as_ref(),
        timeout,
        program,
        current_version,
        observed,
        dev_mode,
        authorize,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn apply_followed_with<G>(
    stable: Option<&str>,
    test_url: &str,
    keys: &crate::release_signing::Keys,
    install_dir: &Path,
    timeout: Duration,
    program: &str,
    current_version: &str,
    observed: Option<&UpdateCheck>,
    still_dev_mode: impl Fn() -> bool,
    authorize: impl Fn() -> Result<G>,
) -> Result<UpdateApplied> {
    drop(authorize()?);
    let dev_mode = still_dev_mode();
    let checked;
    let offer = match observed {
        Some(offer) => offer,
        None => {
            checked = check_followed_with(
                stable,
                test_url,
                keys,
                current_version,
                timeout.min(Duration::from_secs(30)),
                dev_mode,
            )
            .await?;
            &checked
        }
    };
    offer.require_available()?;
    if offer.test_build {
        let authorize = || {
            if !still_dev_mode() {
                bail!("test builds install only while dev mode is on at this PC")
            }
            authorize()
        };
        install_feed(
            test_url,
            install_dir,
            timeout,
            program,
            &offer.current_version,
            Some(offer),
            Trust::Test(keys),
            authorize,
        )
        .await
    } else {
        install_feed(
            stable.context("no update feed is configured")?,
            install_dir,
            timeout,
            program,
            &offer.current_version,
            Some(offer),
            Trust::Stable,
            authorize,
        )
        .await
    }
}

pub async fn apply(
    url: &str,
    install_dir: impl AsRef<Path>,
    timeout: Duration,
) -> Result<UpdateApplied> {
    apply_for(url, install_dir, timeout, "eefn").await
}

pub async fn apply_for(
    url: &str,
    install_dir: impl AsRef<Path>,
    timeout: Duration,
    program: &str,
) -> Result<UpdateApplied> {
    apply_for_running(url, install_dir, timeout, program, crate::VERSION).await
}

/// Recheck the fetched feed against the app version that requested installation.
pub async fn apply_for_running(
    url: &str,
    install_dir: impl AsRef<Path>,
    timeout: Duration,
    program: &str,
    current_version: &str,
) -> Result<UpdateApplied> {
    apply_for_running_authorized(url, install_dir, timeout, program, current_version, || {
        Ok(())
    })
    .await
}

/// Stable-feed remote apply rechecks current owner permission before reading
/// the feed and retains its final guard through selection. Local-owner callers
/// keep their existing wrappers; no caller can opt into prereleases here.
pub(crate) async fn apply_for_running_authorized<G>(
    url: &str,
    install_dir: impl AsRef<Path>,
    timeout: Duration,
    program: &str,
    current_version: &str,
    authorize: impl Fn() -> Result<G>,
) -> Result<UpdateApplied> {
    install_feed(
        url,
        install_dir.as_ref(),
        timeout,
        program,
        current_version,
        None,
        Trust::Stable,
        authorize,
    )
    .await
}

/// Re-read an observed offer and refuse a changed artifact before transfer.
pub async fn apply_checked_for(
    url: &str,
    install_dir: impl AsRef<Path>,
    timeout: Duration,
    program: &str,
    observed: &UpdateCheck,
) -> Result<UpdateApplied> {
    observed.require_available()?;
    if observed.test_build {
        bail!("a test build installs only through dev mode")
    }
    install_feed(
        url,
        install_dir.as_ref(),
        timeout,
        program,
        &observed.current_version,
        Some(observed),
        Trust::Stable,
        || Ok(()),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn install_feed<G>(
    url: &str,
    install_dir: &Path,
    timeout: Duration,
    program: &str,
    current_version: &str,
    observed: Option<&UpdateCheck>,
    trust: Trust<'_>,
    authorize: impl Fn() -> Result<G>,
) -> Result<UpdateApplied> {
    drop(authorize()?);
    let manifest = load_feed(url, timeout.min(Duration::from_secs(30)), trust)
        .await?
        .with_context(|| match trust {
            Trust::Stable => "stable update feed is paused; no artifact is available",
            Trust::Test(_) => "the test feed is paused; no artifact is available",
        })?;
    validate_version(&manifest.version)?;
    // Recheck the actual manifest being installed, not a previous check result.
    // Only eef's signed test feed, read in dev mode, may offer a prerelease.
    if matches!(trust, Trust::Stable) && manifest.version.contains('-') {
        bail!(
            "prerelease updates are blocked on feeds; use an explicit update command or installer"
        )
    }
    if observed.is_some_and(|check| {
        manifest.version != check.latest_version
            || manifest.url != check.dist_url
            || !manifest.sha256.eq_ignore_ascii_case(&check.sha256)
    }) {
        bail!("The stable update offer changed after checking; check again before installing")
    }
    install_manifest(
        &manifest,
        install_dir,
        timeout,
        program,
        current_version,
        false,
        authorize,
    )
    .await
}

async fn install_manifest<G>(
    manifest: &UpdateManifest,
    install_dir: &Path,
    timeout: Duration,
    program: &str,
    current_version: &str,
    https_only: bool,
    authorize: impl Fn() -> Result<G>,
) -> Result<UpdateApplied> {
    validate_program(program)?;
    if !is_newer(&manifest.version, current_version) {
        bail!("update must be newer than the running version")
    }
    let install = install_dir
        .canonicalize()
        .context("install directory does not exist")?;
    if !install.is_dir() {
        bail!("install directory is not a directory")
    }
    // Serialize explicit and automatic installers, including separate processes.
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(install.join(".update.lock"))?;
    fs2::FileExt::try_lock_exclusive(&lock).context("another update is in progress")?;
    crate::setup_state::require_complete(&install)?;
    let selected = installed_version(&install)?;
    if let Some(version) = selected.as_deref() {
        if crate::bundle_selection::read(&install, version)?.is_some()
            && crate::bundle_selection::pending_executable(
                &install,
                current_version,
                program,
                &crate::one_place::own_executable()?,
            )?
            .is_some()
        {
            bail!("an installed repair is pending; restart and inspect before updating again")
        }
    }
    if selected
        .as_deref()
        .is_some_and(|selected| selected != current_version)
    {
        bail!("an installed update is pending; restart and inspect before updating again")
    }
    let versions = install.join("versions");
    fs::create_dir_all(&versions)?;
    let destination = versions.join(&manifest.version);
    if destination.exists() || crate::bundle_selection::read(&install, &manifest.version)?.is_some()
    {
        bail!("this update version is already present; existing installed files were preserved")
    }
    let limit = manifest
        .size_bytes
        .map(|size| size as usize)
        .unwrap_or(MAX_UPDATE_BYTES);
    let bytes = fetch_with_policy(&manifest.url, timeout, limit, https_only).await?;
    let uninstaller = setup_program(&bytes);
    let prepared =
        archive_preparation::prepare(bytes, manifest.clone(), versions, program.to_owned(), lock)
            .await?;
    // A revoked grant while downloading must not select the staged update.
    let _authorization_guard = authorize()?;
    activation::publish(
        prepared.value,
        &install,
        &manifest.version,
        selected.as_deref(),
    )?;
    if let Some(program) = uninstaller {
        list_in_windows(&install, &program, &manifest.version);
    }
    let previous = selected;
    Ok(UpdateApplied {
        new_version: manifest.version.clone(),
        previous_version: previous,
        restart: true,
        install_dir: install,
    })
}

pub fn rollback(install_dir: impl AsRef<Path>) -> Result<String> {
    rollback_for(install_dir, "eefn")
}

pub fn rollback_for(install_dir: impl AsRef<Path>, program: &str) -> Result<String> {
    validate_program(program)?;
    let install = install_dir.as_ref().canonicalize()?;
    let _lock = lock(&install)?;
    if let Some(version) = installed_version(&install)? {
        if let Some(mut selection) = crate::bundle_selection::read(&install, &version)? {
            if let Some(previous) = selection.previous_slot.take() {
                let target = crate::bundle_selection::directory(&install, &version, &previous)?;
                if !contains_binary(&target, program) {
                    bail!("previous repair bundle is incomplete")
                }
                selection.slot = previous;
                crate::bundle_selection::write(&install, &selection)?;
                return Ok(version);
            }
        }
    }
    // Before its first update an installation runs what the installer put at
    // its root; that is the version before the first update.
    let base = base_version(&install);
    let left = installed_version(&install)?.or_else(|| base.clone());
    let previous = read_version_selector(&install.join("previous.txt"))?
        .or_else(|| base.clone())
        .filter(|previous| Some(previous) != left.as_ref())
        .context("no previous version is available")?;
    for version in [Some(&previous), left.as_ref()].into_iter().flatten() {
        if base.as_ref() == Some(version)
            // What cleaning left there is no version.
            && !contains_binary(&install.join("versions").join(version), program)
            && crate::bundle_selection::read(&install, version)?.is_none()
        {
            fs::create_dir_all(install.join("versions"))?;
            crate::bundle_selection::write(
                &install,
                &crate::bundle_selection::BundleSelection {
                    schema_version: 1,
                    version: version.clone(),
                    slot: crate::bundle_selection::ROOT_SLOT.into(),
                    previous_slot: None,
                },
            )?;
        }
    }
    let target = crate::bundle_selection::selected_directory(&install, &previous)?;
    // An installer may have put another version at the root since.
    if !target.is_dir()
        || !contains_binary(&target, program)
        || (target == install && base.as_ref() != Some(&previous))
    {
        bail!("previous version is incomplete")
    }
    // So that doing it again returns here.
    if let Some(left) = &left {
        crate::atomic_file::write(
            &install.join("previous.txt"),
            format!("{left}\n").as_bytes(),
        )?;
    }
    crate::atomic_file::write(
        &install.join("current.txt"),
        format!("{previous}\n").as_bytes(),
    )?;
    Ok(previous)
}

/// Nobody else changes the installed versions while this is held.
pub(crate) fn lock(install: &Path) -> Result<File> {
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(install.join(".update.lock"))?;
    fs2::FileExt::try_lock_exclusive(&lock).context("another update is in progress")?;
    crate::setup_state::require_complete(install)?;
    Ok(lock)
}

/// The version that going back returns to, unless it is the installer's.
pub(crate) fn version_before(install: &Path) -> Result<Option<String>> {
    read_version_selector(&install.join("previous.txt"))
}

/// The version that the installer put at the root of the installation.
fn base_version(install: &Path) -> Option<String> {
    let bytes = fs::read(install.join("bundle.json")).ok()?;
    let bundle: serde_json::Value =
        serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes)).ok()?;
    let version = bundle["version"].as_str()?;
    validate_version(version).ok()?;
    Some(version.to_owned())
}

pub fn installation_root(executable: impl AsRef<Path>) -> Result<PathBuf> {
    let executable = executable.as_ref().canonicalize()?;
    let parent = executable
        .parent()
        .context("executable has no parent directory")?;
    if let Some(versions) = parent
        .parent()
        .filter(|path| path.file_name().is_some_and(|name| name == "versions"))
    {
        return versions
            .parent()
            .map(Path::to_path_buf)
            .context("versioned executable has no installation root");
    }
    // Legacy and custom update ZIPs may wrap the application in one folder.
    // It owns its own bundled files, but settings still belong above versions/.
    if let Some(version) = parent.parent().filter(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| validate_version(name).is_ok())
    }) {
        if let Some(versions) = version
            .parent()
            .filter(|path| path.file_name().is_some_and(|name| name == "versions"))
        {
            return versions
                .parent()
                .map(Path::to_path_buf)
                .context("versioned executable has no installation root");
        }
    }
    Ok(parent.to_path_buf())
}

pub fn handoff_if_selected(
    install_dir: impl AsRef<Path>,
    current_version: &str,
    program: &str,
) -> Result<bool> {
    let Some(mut command) =
        selected_handoff_command(install_dir.as_ref(), current_version, program)?
    else {
        return Ok(false);
    };
    command.spawn().context("launch selected update")?;
    Ok(true)
}

/// Commands/help/parse errors must wait for the selected executable and return
/// its actual status. A successful spawn is not a successful owner operation.
/// Stdin/stdout/stderr stay inherited, including private pairing input and pipes.
pub fn handoff_command_if_selected(
    install_dir: impl AsRef<Path>,
    current_version: &str,
    program: &str,
) -> Result<Option<i32>> {
    let Some(mut command) =
        selected_handoff_command(install_dir.as_ref(), current_version, program)?
    else {
        return Ok(None);
    };
    let status = command.status().context("wait for selected command")?;
    Ok(Some(status.code().unwrap_or(1)))
}

fn selected_handoff_command(
    install_dir: &Path,
    current_version: &str,
    program: &str,
) -> Result<Option<std::process::Command>> {
    let Some(executable) = crate::bundle_selection::pending_executable(
        install_dir,
        current_version,
        program,
        &crate::one_place::own_executable()?,
    )?
    else {
        return Ok(None);
    };
    let mut command = std::process::Command::new(executable);
    command
        .args(std::env::args_os().skip(1))
        .current_dir(std::env::current_dir()?);
    #[cfg(windows)]
    if !crate::console::attached() {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    Ok(Some(command))
}

pub fn restart_required(install: &Path, current_version: &str, program: &str) -> Result<bool> {
    if let Some(version) = installed_version(install)? {
        if version != current_version {
            crate::bundle_selection::read(install, &version)?;
            return Ok(true);
        }
    }
    Ok(crate::bundle_selection::pending_executable(
        install,
        current_version,
        program,
        &crate::one_place::own_executable()?,
    )?
    .is_some())
}

pub fn sha256_file(path: impl AsRef<Path>) -> Result<String> {
    let mut file = File::open(path)?;
    // Repeated build fences hash complete executables. Use the existing ring
    // implementation here so those checks do not spend seconds in unoptimized
    // debug SHA compression. Never cache a digest or omit a fresh file read.
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = [0_u8; 256 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(hex::encode(hash.finish().as_ref()))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    if validate_version(latest).is_err() || validate_version(current).is_err() {
        return false;
    }
    let (latest_core, latest_pre) = latest
        .split_once('-')
        .map_or((latest, None), |(core, pre)| (core, Some(pre)));
    let (current_core, current_pre) = current
        .split_once('-')
        .map_or((current, None), |(core, pre)| (core, Some(pre)));
    match version_parts(latest_core).cmp(&version_parts(current_core)) {
        std::cmp::Ordering::Greater => return true,
        std::cmp::Ordering::Less => return false,
        std::cmp::Ordering::Equal => {}
    }
    match (latest_pre, current_pre) {
        (None, Some(_)) => true,
        (Some(_), None) | (None, None) => false,
        (Some(latest), Some(current)) => {
            let left: Vec<_> = latest.split('.').collect();
            let right: Vec<_> = current.split('.').collect();
            for (a, b) in left.iter().zip(&right) {
                let order = match (a.parse::<u64>(), b.parse::<u64>()) {
                    (Ok(a), Ok(b)) => a.cmp(&b),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    _ => a.cmp(b),
                };
                if order != std::cmp::Ordering::Equal {
                    return order == std::cmp::Ordering::Greater;
                }
            }
            left.len() > right.len()
        }
    }
}

fn version_parts(version: &str) -> Vec<u64> {
    version
        .replace('-', ".")
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

pub(crate) fn validate_version(version: &str) -> Result<()> {
    let base = version.split('-').next().unwrap_or("");
    let parts: Vec<_> = base.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
        || version.len() > 100
        || !version
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
    {
        bail!("unsafe update version")
    }
    Ok(())
}

pub(crate) fn extract_zip(bytes: &[u8], destination: &Path) -> Result<()> {
    let cursor = io::Cursor::new(update_payload(bytes)?);
    let mut archive = zip::ZipArchive::new(cursor)?;
    if archive.len() > 20000 {
        bail!("update archive contains too many entries")
    }
    let mut required = 0u64;
    let mut paths = std::collections::BTreeSet::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        let path = entry
            .enclosed_name()
            .context("unsafe path in update archive")?;
        let mut names = Vec::new();
        for component in path.components() {
            let std::path::Component::Normal(name) = component else {
                bail!("unsafe update path component")
            };
            let name = name.to_str().context("non-UTF-8 update path")?;
            let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
            if name.ends_with(['.', ' '])
                || matches!(
                    stem.as_str(),
                    "CON"
                        | "PRN"
                        | "AUX"
                        | "NUL"
                        | "COM1"
                        | "COM2"
                        | "COM3"
                        | "COM4"
                        | "COM5"
                        | "COM6"
                        | "COM7"
                        | "COM8"
                        | "COM9"
                        | "LPT1"
                        | "LPT2"
                        | "LPT3"
                        | "LPT4"
                        | "LPT5"
                        | "LPT6"
                        | "LPT7"
                        | "LPT8"
                        | "LPT9"
                )
            {
                bail!("unsafe Windows update path component")
            }
            names.push(name);
        }
        let name = names.join("/");
        if name.is_empty()
            || name.contains(':')
            || name.len() > 4096
            || !paths.insert(name.to_ascii_lowercase())
            || entry
                .unix_mode()
                .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            bail!("unsafe or duplicate path in update archive")
        }
        required = required
            .checked_add(entry.size())
            .context("update archive size overflow")?;
        if required > 2 * 1024 * 1024 * 1024 {
            bail!("update archive expands beyond 2 GiB")
        }
    }
    if fs2::available_space(destination)? < required {
        bail!(
            "Not enough disk space for this update. Free space or choose another installation drive."
        )
    }
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let relative = entry
            .enclosed_name()
            .context("unsafe path in update archive")?
            .to_path_buf();
        let output = destination.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&output)?;
        } else {
            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent)?
            }
            let mut file = File::create(&output)?;
            let expected = entry.size();
            let copied = io::copy(
                &mut entry.by_ref().take(expected.saturating_add(1)),
                &mut file,
            )?;
            if copied != expected {
                bail!("update entry exceeded or did not match its declared size")
            }
            // Programs in a module stay programs where files carry that mark.
            #[cfg(unix)]
            if entry.unix_mode().is_some_and(|mode| mode & 0o111 != 0) {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o755))?;
            }
        }
    }
    Ok(())
}

/// Setup's own program, which an installer carries in front of its files. In an
/// installation it is `uninstall.exe` (docs/UNINSTALL.md).
fn setup_program(bytes: &[u8]) -> Option<Vec<u8>> {
    if !bytes.starts_with(b"MZ") {
        return None;
    }
    let range = installer_payload::payload_range(&mut io::Cursor::new(bytes)).ok()?;
    bytes
        .get(..usize::try_from(range.start).ok()?)
        .map(<[u8]>::to_vec)
}

/// Let Windows' installed apps show the new version, also for an installation
/// from before eef was listed there. The update counts without it.
#[cfg(all(windows, not(test)))]
fn list_in_windows(install: &Path, setup: &[u8], version: &str) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if !install.join("bundle.json").is_file() {
        return;
    }
    let program = install.join("uninstall.exe");
    let listed = crate::atomic_file::write(&program, setup).and_then(|()| {
        std::process::Command::new(&program)
            .args(["--list", version, "--quiet"])
            .current_dir(install)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
    });
    if let Err(error) = listed {
        tracing::warn!(%error, "the installed apps in Windows do not show this update");
    }
}
#[cfg(not(all(windows, not(test))))]
fn list_in_windows(_: &Path, _: &[u8], _: &str) {}

fn update_payload(bytes: &[u8]) -> Result<&[u8]> {
    if bytes.starts_with(b"PK\x03\x04") {
        return Ok(bytes);
    }
    let range = installer_payload::payload_range(&mut io::Cursor::new(bytes))?;
    Ok(&bytes[usize::try_from(range.start)?..usize::try_from(range.end)?])
}

pub(crate) fn validate_program(program: &str) -> Result<()> {
    if program.is_empty()
        || !program
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
    {
        bail!("unsafe program name")
    }
    Ok(())
}

fn binary_in(root: &Path, program: &str) -> Option<PathBuf> {
    let names = [format!("{program}.exe"), program.to_owned()];
    names
        .iter()
        .map(|name| root.join(name))
        .find(|candidate| candidate.is_file())
}

pub(crate) fn find_binary(root: &Path, program: &str) -> Option<PathBuf> {
    if let Some(binary) = binary_in(root, program) {
        return Some(binary);
    }
    for entry in fs::read_dir(root)
        .ok()?
        .flatten()
        .filter(|entry| entry.path().is_dir())
    {
        if let Some(binary) = binary_in(&entry.path(), program) {
            return Some(binary);
        }
    }
    None
}

fn find_update_binary(root: &Path, program: &str) -> Result<PathBuf> {
    if let Some(binary) = binary_in(root, program) {
        return Ok(binary);
    }
    let mut selected = None;
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if path.is_dir() {
            if let Some(binary) = binary_in(&path, program) {
                if selected.replace(binary).is_some() {
                    bail!("update archive contains multiple nested {program} executables")
                }
            }
        }
    }
    selected.with_context(|| format!("update archive does not contain the {program} executable"))
}

fn contains_binary(root: &Path, program: &str) -> bool {
    find_binary(root, program).is_some()
}

async fn fetch(url: &str, timeout: Duration, limit: usize) -> Result<Vec<u8>> {
    fetch_with_policy(url, timeout, limit, false).await
}

/// Updates are programs: never read them over a connection others can change.
/// Plain HTTP is only for a server on this PC.
fn validate_feed(url: &reqwest::Url) -> Result<()> {
    let this_pc = url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if url.scheme() != "https" && !(url.scheme() == "http" && this_pc) {
        bail!("updates need an https address")
    }
    Ok(())
}

pub(crate) async fn fetch_with_policy(
    url: &str,
    timeout: Duration,
    limit: usize,
    https_only: bool,
) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    if https_only {
        validate_https_artifact(url)?;
    }
    if let Some(path) = url
        .strip_prefix("file://")
        .or_else(|| Path::new(url).is_file().then_some(url))
    {
        let file = tokio::fs::File::open(path).await?;
        if file.metadata().await?.len() > limit as u64 {
            bail!("Update response exceeds its size limit")
        }
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1).read_to_end(&mut bytes).await?;
        if bytes.len() > limit {
            bail!("Update response exceeds its size limit")
        }
        return Ok(bytes);
    }
    let client = if https_only {
        // GitHub answers only programs that say what they are.
        reqwest::Client::builder()
            .user_agent("eef")
            .https_only(true)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 5
                    || validate_https_artifact(attempt.url().as_str()).is_err()
                {
                    attempt.error("unsafe update redirect")
                } else {
                    attempt.follow()
                }
            }))
            .build()?
    } else {
        validate_feed(&reqwest::Url::parse(url)?)?;
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 5 || validate_feed(attempt.url()).is_err() {
                    attempt.error("unsafe update redirect")
                } else {
                    attempt.follow()
                }
            }))
            .build()?
    };
    let mut response = client
        .get(url)
        .timeout(timeout)
        .send()
        .await?
        .error_for_status()?;
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        bail!("Update response exceeds its size limit")
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > limit.saturating_sub(bytes.len()) {
            bail!("Update response exceeds its size limit")
        }
        bytes
            .try_reserve(chunk.len())
            .context("Not enough memory to receive this update")?;
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_file_sha256_matches_known_vectors_and_block_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("payload.bin");
        for (bytes, expected) in [
            (
                b"".as_slice(),
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                b"abc".as_slice(),
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
        ] {
            fs::write(&path, bytes).unwrap();
            assert_eq!(sha256_file(&path).unwrap(), expected);
        }
        for length in [55, 56, 63, 64, 65, 262_143, 262_144, 262_145, 524_289] {
            let bytes: Vec<u8> = (0..length).map(|index| (index % 251) as u8).collect();
            fs::write(&path, &bytes).unwrap();
            assert_eq!(
                sha256_file(&path).unwrap(),
                hex::encode(Sha256::digest(&bytes))
            );
        }
    }

    #[test]
    fn streamed_file_sha256_rechecks_content_and_preserves_read_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("payload.bin");
        fs::write(&path, b"abc").unwrap();
        let before = sha256_file(&path).unwrap();
        fs::write(&path, b"abd").unwrap();
        assert_ne!(sha256_file(&path).unwrap(), before);
        assert_eq!(
            sha256_file(&path).unwrap(),
            hex::encode(Sha256::digest(b"abd"))
        );
        assert!(sha256_file(dir.path().join("missing.bin")).is_err());
        assert!(sha256_file(dir.path()).is_err());
    }

    #[tokio::test]
    async fn paused_feeds_have_no_artifact_and_fail_closed_for_old_and_new_installers() {
        for text in [
            r#"{"schema_version":1,"enabled":false,"reason":"No stable coordinator release"}"#,
            r#"{"schema_version":1,"enabled":false,"reason":"No stable node release"}"#,
        ] {
            assert!(
                serde_json::from_str::<UpdateManifest>(text).is_err(),
                "old clients must not find an artifact"
            );
            let dir = tempfile::tempdir().unwrap();
            let feed = dir.path().join("paused.json");
            fs::write(&feed, text).unwrap();
            let status = check(
                feed.to_str().unwrap(),
                "0.4.0-alpha.4",
                Duration::from_secs(1),
            )
            .await
            .unwrap();
            assert!(status.feed_paused);
            assert!(!status.update_available);
            assert!(status.dist_url.is_empty());
            for program in ["eef", "eefn"] {
                assert!(
                    apply_for(
                        feed.to_str().unwrap(),
                        dir.path(),
                        Duration::from_secs(1),
                        program
                    )
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("paused")
                );
            }
            assert!(!dir.path().join("versions").exists());
            let mut ambiguous: serde_json::Value = serde_json::from_str(text).unwrap();
            ambiguous["url"] = serde_json::json!("https://example.invalid/never");
            fs::write(&feed, serde_json::to_vec(&ambiguous).unwrap()).unwrap();
            assert!(
                check(feed.to_str().unwrap(), "0.3.1", Duration::from_secs(1))
                    .await
                    .is_err()
            );
        }
    }

    #[test]
    fn installed_selector_is_bounded_and_fails_closed_on_corruption() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(installed_version(dir.path()).unwrap(), None);
        let path = dir.path().join("current.txt");
        fs::write(&path, "0.4.0-alpha.5\n").unwrap();
        assert_eq!(
            installed_version(dir.path()).unwrap().as_deref(),
            Some("0.4.0-alpha.5")
        );
        for bytes in [b"../invalid".to_vec(), vec![b'a'; 1025], vec![255]] {
            fs::write(&path, &bytes).unwrap();
            assert!(installed_version(dir.path()).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }

    fn explicit_request() -> ExplicitUpdate {
        ExplicitUpdate {
            schema_version: 1,
            expected_node_id: "fixture-node".into(),
            request_id: uuid::Uuid::new_v4().to_string(),
            version: "0.4.0-alpha.5".into(),
            url: "https://example.invalid/node.exe".into(),
            sha256: "a".repeat(64),
            size_bytes: 123,
            allow_prerelease: true,
        }
    }

    #[test]
    fn explicit_request_requires_exact_bounded_selection_and_one_shot_consent() {
        let request = explicit_request();
        request.validate().unwrap();
        let mut bad = request.clone();
        bad.allow_prerelease = false;
        assert!(bad.validate().is_err());
        bad.version = "0.4.0".into();
        bad.validate().unwrap();
        for url in [
            "http://example.org/a",
            "file:///a",
            "https://user:password@example.org/a",
            "https://example.org/a#fragment",
        ] {
            bad = request.clone();
            bad.url = url.into();
            assert!(bad.validate().is_err());
        }
        for bytes in [0, MAX_UPDATE_BYTES as u64 + 1] {
            bad = request.clone();
            bad.size_bytes = bytes;
            assert!(bad.validate().is_err());
        }
        bad = request.clone();
        bad.sha256 = "x".repeat(64);
        assert!(bad.validate().is_err());
        bad = request.clone();
        bad.schema_version = 2;
        assert!(bad.validate().is_err());
        bad = request.clone();
        bad.request_id = "not-a-uuid".into();
        assert!(bad.validate().is_err());
        let mut value = serde_json::to_value(request).unwrap();
        value["automatic_policy"] = serde_json::json!("alpha");
        assert!(serde_json::from_value::<ExplicitUpdate>(value).is_err());
    }

    #[tokio::test]
    async fn explicit_update_rejects_no_consent_downgrade_and_denied_authority_before_io() {
        let dir = tempfile::tempdir().unwrap();
        let mut request = explicit_request();
        for version in ["0.4.0-alpha.5", "0.4.0", "1.0.0"] {
            assert!(
                apply_explicit_for(
                    &request,
                    dir.path(),
                    version,
                    Duration::from_secs(1),
                    "eefn",
                    || Ok(())
                )
                .await
                .unwrap_err()
                .to_string()
                .contains("newer")
            );
        }
        assert!(
            apply_explicit_for(
                &request,
                dir.path(),
                "0.4.0-alpha.4",
                Duration::from_secs(1),
                "eefn",
                || -> Result<()> { anyhow::bail!("revoked") }
            )
            .await
            .unwrap_err()
            .to_string()
            .contains("revoked")
        );
        request.allow_prerelease = false;
        assert!(
            apply_explicit_for(
                &request,
                dir.path(),
                "0.4.0-alpha.4",
                Duration::from_secs(1),
                "eefn",
                || Ok(())
            )
            .await
            .unwrap_err()
            .to_string()
            .contains("allow_prerelease")
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn pending_setup_blocks_rollback_before_reading_or_replacing_selectors() {
        for program in ["eef", "eefn"] {
            let dir = tempfile::tempdir().unwrap();
            let journal = dir.path().join(crate::setup_state::JOURNAL_NAME);
            fs::write(&journal, b"pending setup fixture").unwrap();
            fs::write(dir.path().join("current.txt"), b"owner selector bytes").unwrap();
            let error = rollback_for(dir.path(), program).unwrap_err();
            assert!(error.to_string().contains("matching installer"));
            assert_eq!(
                fs::read(dir.path().join("current.txt")).unwrap(),
                b"owner selector bytes"
            );
            assert_eq!(fs::read(&journal).unwrap(), b"pending setup fixture");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
        }
    }

    #[test]
    fn going_back_returns_to_the_installers_version_and_forward_again() {
        for program in ["eef", "eefn"] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let binary = |folder: &Path| {
                fs::create_dir_all(folder).unwrap();
                let binary = folder.join(format!("{program}.exe"));
                fs::write(&binary, b"fixture only, never executed").unwrap();
                binary
            };
            let bundle = |version: &str| {
                let text = serde_json::json!({"name": program, "version": version});
                fs::write(root.join("bundle.json"), format!("\u{feff}{text}")).unwrap();
            };
            let (old, new) = ("0.5.0-alpha.1", "0.5.0-alpha.2");
            let first = binary(&root);
            bundle(old);
            assert!(rollback_for(&root, program).is_err(), "never updated");
            let second = binary(&root.join("versions").join(new));
            fs::create_dir_all(root.join("versions").join(old)).unwrap();
            fs::write(root.join("versions").join(old).join("notes.txt"), b"left").unwrap();
            fs::write(root.join("current.txt"), new).unwrap();
            // What the running version `from` starts instead of itself.
            let next = |version: &str, from: &Path| {
                crate::bundle_selection::pending_executable(&root, version, program, from).unwrap()
            };
            assert_eq!(rollback_for(&root, program).unwrap(), old);
            assert_eq!(next(new, &second).as_ref(), Some(&first));
            assert_eq!(next(old, &first), None);
            assert!(restart_required(&root, new, program).unwrap());
            assert_eq!(rollback_for(&root, program).unwrap(), new);
            assert_eq!(next(old, &first).as_ref(), Some(&second));
            assert_eq!(next(new, &second), None);
            // The installer put another version there meanwhile.
            bundle("0.5.0-alpha.3");
            assert!(rollback_for(&root, program).is_err());
            assert_eq!(installed_version(&root).unwrap().as_deref(), Some(new));
        }
    }

    #[tokio::test]
    async fn explicit_install_core_checks_artifact_authority_lock_and_preserves_feed() {
        use std::io::Write;
        for program in ["eef", "eefn"] {
            let dir = tempfile::tempdir().unwrap();
            let version = "0.4.0-alpha.5";
            let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
            zip.start_file(
                format!("{program}.exe"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(b"fixture only, never executed").unwrap();
            zip.start_file("bundle.json", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(
                &serde_json::to_vec(&serde_json::json!({"name":program,"version":version}))
                    .unwrap(),
            )
            .unwrap();
            let bytes = zip.finish().unwrap().into_inner();
            let artifact = dir.path().join("artifact.zip");
            fs::write(&artifact, &bytes).unwrap();
            let manifest = UpdateManifest {
                version: version.into(),
                url: artifact.to_string_lossy().into(),
                sha256: hex::encode(Sha256::digest(&bytes)),
                size_bytes: Some(bytes.len() as u64),
            };
            let current = "0.4.0-alpha.4";
            fs::write(dir.path().join("current.txt"), current).unwrap();
            fs::write(
                dir.path().join("config.json"),
                b"owner stable-only feed fixture",
            )
            .unwrap();
            let assert_unchanged = || {
                assert_eq!(
                    fs::read_to_string(dir.path().join("current.txt")).unwrap(),
                    current
                );
                assert!(!dir.path().join("versions").join(version).exists());
            };
            let mut bad = manifest.clone();
            bad.sha256 = "0".repeat(64);
            assert!(
                install_manifest(
                    &bad,
                    dir.path(),
                    Duration::from_secs(1),
                    program,
                    current,
                    false,
                    || Ok(())
                )
                .await
                .is_err()
            );
            assert_unchanged();
            bad = manifest.clone();
            bad.size_bytes = Some(bytes.len() as u64 + 1);
            assert!(
                install_manifest(
                    &bad,
                    dir.path(),
                    Duration::from_secs(1),
                    program,
                    current,
                    false,
                    || Ok(())
                )
                .await
                .is_err()
            );
            bad = manifest.clone();
            bad.version = "0.4.0-alpha.6".into();
            assert!(
                install_manifest(
                    &bad,
                    dir.path(),
                    Duration::from_secs(1),
                    program,
                    current,
                    false,
                    || Ok(())
                )
                .await
                .unwrap_err()
                .to_string()
                .contains("product/version")
            );
            assert!(
                install_manifest(
                    &manifest,
                    dir.path(),
                    Duration::from_secs(1),
                    program,
                    current,
                    false,
                    || -> Result<()> { bail!("revoked after download") }
                )
                .await
                .unwrap_err()
                .to_string()
                .contains("revoked")
            );
            assert_unchanged();
            let lock = File::options()
                .read(true)
                .write(true)
                .open(dir.path().join(".update.lock"))
                .unwrap();
            fs2::FileExt::try_lock_exclusive(&lock).unwrap();
            assert!(
                install_manifest(
                    &manifest,
                    dir.path(),
                    Duration::from_secs(1),
                    program,
                    current,
                    false,
                    || Ok(())
                )
                .await
                .unwrap_err()
                .to_string()
                .contains("in progress")
            );
            drop(lock);
            let journal = dir.path().join(crate::setup_state::JOURNAL_NAME);
            fs::write(&journal, b"pending setup fixture").unwrap();
            let refusal = install_manifest(
                &manifest,
                dir.path(),
                Duration::from_secs(1),
                program,
                current,
                false,
                || Ok(()),
            )
            .await
            .unwrap_err();
            assert!(refusal.to_string().contains("matching installer"));
            assert_unchanged();
            assert_eq!(fs::read(&journal).unwrap(), b"pending setup fixture");
            fs::remove_file(journal).unwrap();
            let applied = install_manifest(
                &manifest,
                dir.path(),
                Duration::from_secs(1),
                program,
                current,
                false,
                || Ok(()),
            )
            .await
            .unwrap();
            assert_eq!(applied.new_version, version);
            assert_eq!(
                fs::read_to_string(dir.path().join("previous.txt")).unwrap(),
                current
            );
            assert_eq!(
                fs::read(dir.path().join("config.json")).unwrap(),
                b"owner stable-only feed fixture"
            );
            assert!(
                install_manifest(
                    &manifest,
                    dir.path(),
                    Duration::from_secs(1),
                    program,
                    current,
                    false,
                    || Ok(())
                )
                .await
                .unwrap_err()
                .to_string()
                .contains("pending")
            );
            assert_eq!(
                fs::read_to_string(dir.path().join("current.txt")).unwrap(),
                format!("{version}\n")
            );
        }
    }

    #[tokio::test]
    async fn fetch_limits_local_declared_and_chunked_content() {
        use axum::{Router, body::Body, routing::get};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture");
        std::fs::write(&path, [b'x'; 65]).unwrap();
        assert!(
            fetch(path.to_str().unwrap(), Duration::from_secs(2), 64)
                .await
                .is_err()
        );
        assert_eq!(
            fetch(path.to_str().unwrap(), Duration::from_secs(2), 65)
                .await
                .unwrap()
                .len(),
            65
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/length", get(|| async { "x".repeat(65) }))
            .route(
                "/chunked",
                get(|| async {
                    Body::from_stream(futures_util::stream::iter(
                        (0..5).map(|_| Ok::<_, std::io::Error>(vec![b'x'; 16])),
                    ))
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for path in ["length", "chunked"] {
            assert!(
                fetch(
                    &format!("http://{address}/{path}"),
                    Duration::from_secs(2),
                    64
                )
                .await
                .unwrap_err()
                .to_string()
                .contains("size limit")
            );
        }
        server.abort();
    }

    #[test]
    fn a_named_version_is_exactly_that_release() {
        let release = serde_json::json!({"tag_name":"v0.5.0-alpha.70","draft":false,"assets":[
            {"name":"eef-installer.exe","size":7,"digest":format!("sha256:{}", "a".repeat(64)),
             "browser_download_url":"https://example.invalid/other.exe"},
            {"name":"eefn-installer.exe","size":7,"digest":null}]});
        let found = release_file(&release, "eef", "0.5.0-alpha.70").unwrap();
        assert_eq!(found.version, "0.5.0-alpha.70");
        assert_eq!(found.size_bytes, Some(7));
        assert_eq!(
            found.url,
            "https://github.com/eepyfishy/eef/releases/download/v0.5.0-alpha.70/eef-installer.exe"
        );
        assert!(release_file(&release, "eef", "0.5.0-alpha.71").is_err());
        assert!(release_file(&release, "eefn", "0.5.0-alpha.70").is_err());
        let mut draft = release.clone();
        draft["draft"] = true.into();
        assert!(release_file(&draft, "eef", "0.5.0-alpha.70").is_err());
    }

    #[test]
    fn updates_are_not_read_over_plain_http_from_elsewhere() {
        let check = |url: &str| validate_feed(&reqwest::Url::parse(url).unwrap());
        for good in [
            "https://example.com/a",
            "http://127.0.0.1:1/a",
            "http://[::1]:1/a",
        ] {
            assert!(check(good).is_ok(), "{good}");
        }
        for bad in [
            "http://example.com/a",
            "http://192.168.1.2/a",
            "ftp://127.0.0.1/a",
        ] {
            assert!(check(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn update_size_hash_and_existing_versions_preserve_installation() {
        use std::io::Write;
        for (program, prefix) in [("eef", ""), ("eefn", "wrapped/")] {
            let dir = tempfile::tempdir().unwrap();
            let mut archive = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
            archive
                .start_file(
                    format!("{prefix}{program}.exe"),
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            archive.write_all(b"test fixture, never executed").unwrap();
            archive
                .start_file(
                    format!("{prefix}bundle.json"),
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            archive
                .write_all(
                    &serde_json::to_vec(&serde_json::json!({"name":program,"version":"0.4.0"}))
                        .unwrap(),
                )
                .unwrap();
            let bytes = archive.finish().unwrap().into_inner();
            let artifact = dir.path().join("fixture.zip");
            fs::write(&artifact, &bytes).unwrap();
            let feed = dir.path().join("feed.json");
            let manifest = serde_json::json!({"version":"0.4.0","url":artifact,"sha256":hex::encode(Sha256::digest(&bytes)),"size_bytes":bytes.len()});
            let save = |value: &serde_json::Value| {
                fs::write(&feed, serde_json::to_vec(value).unwrap()).unwrap()
            };
            let apply = || {
                apply_for_running(
                    feed.to_str().unwrap(),
                    dir.path(),
                    Duration::from_secs(2),
                    program,
                    "0.3.2",
                )
            };
            fs::write(dir.path().join("current.txt"), "0.3.2\n").unwrap();
            let mut bad = manifest.clone();
            bad["sha256"] = serde_json::json!("0".repeat(64));
            save(&bad);
            assert!(apply().await.is_err());
            assert_eq!(
                fs::read_to_string(dir.path().join("current.txt")).unwrap(),
                "0.3.2\n"
            );
            bad = manifest.clone();
            bad["size_bytes"] = serde_json::json!(bytes.len() + 1);
            save(&bad);
            assert!(apply().await.is_err());
            save(&manifest);
            let offer = check(feed.to_str().unwrap(), "0.3.2", Duration::from_secs(2))
                .await
                .unwrap();
            apply_checked_for(
                feed.to_str().unwrap(),
                dir.path(),
                Duration::from_secs(2),
                program,
                &offer,
            )
            .await
            .unwrap();
            assert_eq!(
                fs::read_to_string(dir.path().join("current.txt")).unwrap(),
                "0.4.0\n"
            );
            let installed = dir
                .path()
                .join("versions/0.4.0")
                .join(format!("{prefix}{program}.exe"));
            assert_eq!(
                fs::read(&installed).unwrap(),
                b"test fixture, never executed"
            );
            assert_eq!(
                installation_root(&installed).unwrap(),
                dir.path().canonicalize().unwrap()
            );
            let boot = dir.path().join(format!("{program}.exe"));
            fs::write(&boot, b"older root, never executed").unwrap();
            assert_eq!(
                crate::bundle_selection::pending_executable(dir.path(), "0.3.2", program, &boot)
                    .unwrap(),
                Some(installed.canonicalize().unwrap())
            );
            assert_eq!(
                crate::bundle_selection::running_slot(dir.path(), "0.4.0", &installed).unwrap(),
                "0.4.0"
            );
            let layout = crate::runtime_layout::RuntimeLayout::from_executable(&installed).unwrap();
            let config = Path::new("config.json");
            assert_eq!(
                layout.configuration(config, config),
                dir.path().canonicalize().unwrap().join(config)
            );
            bad = manifest.clone();
            bad["url"] = serde_json::json!("http://127.0.0.1:1/not-requested");
            save(&bad);
            assert!(apply().await.unwrap_err().to_string().contains("pending"));
            assert_eq!(
                fs::read_to_string(dir.path().join("previous.txt")).unwrap(),
                "0.3.2"
            );
        }
    }

    #[tokio::test]
    async fn stable_install_refuses_offer_changes_before_artifact_access() {
        use serde_json::json;
        let root = tempfile::tempdir().unwrap();
        let feed = root.path().join("feed.json");
        let path = feed.to_str().unwrap();
        let original = json!({"version":"0.4.0","url":root.path().join("not-present.zip"),"sha256":"0".repeat(64)});
        let save = |value: &serde_json::Value| {
            fs::write(&feed, serde_json::to_vec(value).unwrap()).unwrap()
        };
        let timeout = Duration::from_secs(2);
        for program in ["eef", "eefn"] {
            save(&original);
            let observed = check(path, "0.4.0-alpha.6", timeout).await.unwrap();
            for (field, different) in [
                ("version", json!("0.4.1")),
                ("url", json!(root.path().join("other-not-present.zip"))),
                ("sha256", json!("1".repeat(64))),
            ] {
                let mut changed = original.clone();
                changed[field] = different;
                save(&changed);
                let error = apply_checked_for(path, root.path(), timeout, program, &observed)
                    .await
                    .unwrap_err();
                assert!(
                    error.to_string().contains("offer changed"),
                    "{field}: {error}"
                );
                assert!(!root.path().join(".update.lock").exists());
                assert!(!root.path().join("versions").exists());
                assert!(!root.path().join("current.txt").exists());
            }
        }
    }

    #[test]
    fn update_package_requires_a_unique_nested_target_without_a_root_executable() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let first = root.join("first");
        fs::create_dir(&first).unwrap();
        fs::write(first.join("eef.exe"), b"fixture").unwrap();
        assert_eq!(
            find_update_binary(root, "eef").unwrap(),
            first.join("eef.exe")
        );
        let second = root.join("second");
        fs::create_dir(&second).unwrap();
        fs::write(second.join("eef.exe"), b"fixture").unwrap();
        assert!(
            find_update_binary(root, "eef")
                .unwrap_err()
                .to_string()
                .contains("multiple nested")
        );
        fs::write(root.join("eef.exe"), b"preferred direct target").unwrap();
        assert_eq!(
            find_update_binary(root, "eef").unwrap(),
            root.join("eef.exe")
        );
    }

    #[tokio::test]
    async fn stable_feed_rejects_mislabeled_bundles_and_older_running_versions() {
        use std::io::Write;
        for (program, other_program) in [("eef", "eefn"), ("eefn", "eef")] {
            let root = tempfile::tempdir().unwrap();
            let feed = root.path().join("feed.json");
            let artifact = root.path().join("package.zip");
            let write_feed =
                |version: &str, bytes: &[u8]| {
                    fs::write(&feed, serde_json::to_vec(&serde_json::json!({
                    "version":version,"url":artifact,"sha256":hex::encode(Sha256::digest(bytes))
                })).unwrap()).unwrap();
                };
            let install = || {
                apply_for_running(
                    feed.to_str().unwrap(),
                    root.path(),
                    Duration::from_secs(2),
                    program,
                    "0.4.0-alpha.6",
                )
            };
            write_feed("0.3.2", b"absent older artifact, must never be opened");
            assert!(
                install()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("newer than the running version")
            );
            assert!(!root.path().join("versions").exists());
            for metadata in [
                None,
                Some(serde_json::json!({"name":program,"version":"0.4.0-alpha.6"})),
                Some(serde_json::json!({"name":other_program,"version":"0.4.0"})),
            ] {
                let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
                zip.start_file(
                    format!("{program}.exe"),
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
                zip.write_all(b"synthetic package, never executed").unwrap();
                let error_fragment = if let Some(metadata) = metadata {
                    zip.start_file("bundle.json", zip::write::SimpleFileOptions::default())
                        .unwrap();
                    zip.write_all(&serde_json::to_vec(&metadata).unwrap())
                        .unwrap();
                    "product/version"
                } else {
                    "metadata unavailable"
                };
                let bytes = zip.finish().unwrap().into_inner();
                fs::write(&artifact, &bytes).unwrap();
                write_feed("0.4.0", &bytes);
                assert!(
                    install()
                        .await
                        .unwrap_err()
                        .to_string()
                        .contains(error_fragment)
                );
                assert!(!root.path().join("current.txt").exists());
                assert!(!root.path().join("previous.txt").exists());
                assert_eq!(
                    fs::read_dir(root.path().join("versions")).unwrap().count(),
                    0
                );
            }
        }
    }

    #[tokio::test]
    async fn feed_updates_never_install_prereleases_even_after_a_stable_check() {
        let dir = tempfile::tempdir().unwrap();
        let feed = dir.path().join("feed.json");
        let save = |version: &str| {
            fs::write(&feed, serde_json::to_vec(&serde_json::json!({
            "version":version,"url":"http://127.0.0.1:1/must-not-download","sha256":"0".repeat(64),
            "allow_prerelease":true,"manual_only":true
        })).unwrap()).unwrap()
        };
        for program in ["eef", "eefn"] {
            save("0.4.0");
            assert!(
                check(
                    feed.to_str().unwrap(),
                    "0.4.0-alpha.2",
                    Duration::from_secs(1)
                )
                .await
                .unwrap()
                .update_available
            );
            for version in [
                "0.4.0-alpha.3",
                "99.0.0-beta.1",
                "99.0.0-rc.1",
                "99.0.0-dev.1",
            ] {
                save(version);
                let report = check(feed.to_str().unwrap(), "0.3.2", Duration::from_secs(1))
                    .await
                    .unwrap();
                assert!(!report.update_available);
                assert!(report.prerelease_blocked);
                let error = apply_for(
                    feed.to_str().unwrap(),
                    dir.path(),
                    Duration::from_secs(1),
                    program,
                )
                .await
                .unwrap_err();
                assert!(error.to_string().contains("prerelease updates are blocked"));
                assert!(!dir.path().join("versions").exists());
                assert!(!dir.path().join("current.txt").exists());
            }
        }
    }

    #[tokio::test]
    async fn test_builds_come_only_from_a_signed_test_feed_in_dev_mode() {
        use crate::release_signing::{Action, Keys, execute};
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("test.key");
        let keys = Keys::from_new_key(
            &execute(&Action::New {
                file: key.clone(),
                test: true,
            })
            .unwrap(),
        );
        let stable = dir.path().join("stable.json");
        let test = dir.path().join("test.json");
        let offer = |path: &Path, version: &str, signed: bool| {
            fs::write(
                path,
                serde_json::to_vec(&serde_json::json!({
                "version":version,"url":"http://127.0.0.1:1/must-not-download",
                "sha256":"0".repeat(64),"size_bytes":10}))
                .unwrap(),
            )
            .unwrap();
            if signed {
                execute(&Action::Sign {
                    key: key.clone(),
                    feeds: vec![path.to_owned()],
                })
                .unwrap();
            }
        };
        let (stable_url, test_url) = (stable.to_str().unwrap(), test.to_str().unwrap());
        let followed = |dev_mode: bool| {
            check_followed_with(
                Some(stable_url),
                test_url,
                &keys,
                "0.5.0-alpha.9",
                Duration::from_secs(1),
                dev_mode,
            )
        };
        offer(&stable, "0.4.0", false);
        offer(&test, "0.5.0-alpha.10", true);
        // Dev mode off: the test feed is not read at all.
        let off = followed(false).await.unwrap();
        assert!(!off.test_build && !off.update_available);
        // On: the signed test build is offered.
        let on = followed(true).await.unwrap();
        assert!(on.test_build && on.update_available);
        assert_eq!(on.latest_version, "0.5.0-alpha.10");
        on.require_available().unwrap();
        // A newer stable release wins over an older test build.
        offer(&stable, "0.5.0", false);
        let newer = followed(true).await.unwrap();
        assert!(!newer.test_build && newer.update_available);
        assert_eq!(newer.latest_version, "0.5.0");
        offer(&stable, "0.4.0", false);
        // A test key can't offer a stable version, which would hide later ones.
        offer(&test, "99.0.0", true);
        let posing = followed(true).await.unwrap();
        assert!(!posing.test_build);
        assert!(posing.test_feed_error.unwrap().contains("not a test build"));
        // Unsigned, changed after signing, or signed with no test key known:
        // the stable offer stands and the reason is kept.
        offer(&test, "0.5.0-alpha.10", false);
        let unsigned = followed(true).await.unwrap();
        assert!(!unsigned.test_build && unsigned.test_feed_error.is_some());
        offer(&test, "0.5.0-alpha.10", true);
        let mut changed: serde_json::Value =
            serde_json::from_slice(&fs::read(&test).unwrap()).unwrap();
        changed["version"] = serde_json::json!("0.5.0-alpha.11");
        fs::write(&test, serde_json::to_vec(&changed).unwrap()).unwrap();
        assert!(!followed(true).await.unwrap().test_build);
        offer(&test, "0.5.0-alpha.10", true);
        let none = check_followed_with(
            Some(stable_url),
            test_url,
            &Keys::default(),
            "0.5.0-alpha.9",
            Duration::from_secs(1),
            true,
        )
        .await
        .unwrap();
        assert!(!none.test_build);
        assert!(
            none.test_feed_error
                .unwrap()
                .contains("no key for test builds")
        );
        // Not even read: a feed that can't be reached gives the same answer.
        let unread = check_followed_with(
            None,
            "https://127.0.0.1:1/unreachable.json",
            &Keys::default(),
            "0.5.0-alpha.9",
            Duration::from_secs(1),
            true,
        )
        .await
        .unwrap_err();
        assert!(
            unread.to_string().contains("no key for test builds"),
            "{unread:#}"
        );
        // A stable feed never offers it, even signed with a test key.
        assert!(
            check(test_url, "0.5.0-alpha.9", Duration::from_secs(1))
                .await
                .unwrap_err()
                .to_string()
                .contains("does not know")
        );
        assert!(
            check(&test_feed("eefn"), "0.4.0", Duration::from_secs(1))
                .await
                .unwrap_err()
                .to_string()
                .contains("dev mode")
        );
        // A test offer installs only with dev mode on, and never through the
        // stable install path.
        let error = apply_followed_with(
            Some(stable_url),
            test_url,
            &keys,
            dir.path(),
            Duration::from_secs(1),
            "eefn",
            "0.5.0-alpha.9",
            Some(&on),
            || false,
            || Ok(()),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("dev mode"), "{error:#}");
        let error = apply_checked_for(stable_url, dir.path(), Duration::from_secs(1), "eefn", &on)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("dev mode"), "{error:#}");
        // With dev mode on, a changed offer is refused before any download.
        offer(&test, "0.5.0-alpha.11", true);
        let error = apply_followed_with(
            Some(stable_url),
            test_url,
            &keys,
            dir.path(),
            Duration::from_secs(1),
            "eefn",
            "0.5.0-alpha.9",
            Some(&on),
            || true,
            || Ok(()),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("changed"), "{error:#}");
        assert!(!dir.path().join("versions").exists());
        assert!(!dir.path().join("current.txt").exists());
    }

    /// Nightly builds (nightly.yml) sit after the test build they follow and
    /// before the next one, and after a stable release before its next test.
    #[test]
    fn nightly_versions_sit_between_test_builds() {
        let order = [
            "0.5.0-alpha.10",
            "0.5.0-alpha.10.nightly.202612231900",
            "0.5.0-alpha.10.nightly.202612241900",
            "0.5.0-alpha.11",
            "0.5.0",
            "0.5.1-0.nightly.202701011900",
            "0.5.1-alpha.1",
            "0.5.1",
        ];
        for pair in order.windows(2) {
            assert!(is_newer(pair[1], pair[0]), "{} after {}", pair[1], pair[0]);
            assert!(
                !is_newer(pair[0], pair[1]),
                "{} before {}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(!is_newer("1.0.0", "1.0.0"));
        assert!(is_newer("0.4.0", "0.4.0-dev.1"));
        assert!(!is_newer("0.4.0-dev.1", "0.4.0"));
        assert!(is_newer("0.4.0-dev.10", "0.4.0-dev.2"));
        assert!(is_newer("0.4.0", "0.4.0-alpha.1"));
        assert!(!is_newer("0.3.2", "0.4.0-alpha.1"));
        assert!(!is_newer("0.4.0-alpha.1", "0.4.0"));
        assert!(is_newer("0.4.0-alpha.2", "0.4.0-alpha.1"));
        assert!(validate_version("0.4.0a").is_err()); // public tag, not internal version
        for bad in [".", "..", "../escape", "1..0", ""] {
            assert!(validate_version(bad).is_err());
        }
    }

    #[test]
    fn installer_update_payload_is_recovered() {
        let zip = b"PK\x03\x04payload";
        let mut installer = b"MZ stub".to_vec();
        installer.extend_from_slice(zip);
        installer.extend_from_slice(&(zip.len() as u64).to_le_bytes());
        installer.extend_from_slice(b"EEFINST1");
        assert_eq!(update_payload(&installer).unwrap(), zip);
        assert_eq!(update_payload(zip).unwrap(), zip);
        assert!(update_payload(b"not an update").is_err());
        assert_eq!(setup_program(&installer).unwrap(), b"MZ stub");
        assert!(setup_program(zip).is_none() && setup_program(b"MZ but no files").is_none());
    }
}

#[cfg(test)]
#[path = "updater_feed_authorization_tests.rs"]
mod feed_authorization_tests;
