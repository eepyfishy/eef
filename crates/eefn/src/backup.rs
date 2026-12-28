//! Backup coordinators of this eef node (docs/BACKUP-COORDINATOR.md).
//!
//! An eef node belongs to one main coordinator. For each backup it has a
//! credential and certificate of its own, kept beside the config and never in
//! it, so no settings page or report can show them. They count only while the
//! main they were added for is the paired one: a PC that joins another
//! network does not go on signing in to the old network's backup.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const FILE: &str = "backup-coordinators.json";
const MAX_BACKUPS: usize = 3;
/// Of a coordinator that has not said another one (`coordinator.priority`).
pub const PRIORITY: i32 = 100;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backup {
    pub address: String,
    pub psk: String,
    pub coordinator_certificate: String,
}

impl std::fmt::Debug for Backup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Backup([PRIVATE])")
    }
}

impl Backup {
    fn validate(&self) -> Result<()> {
        crate::authentication::validate_credential(&self.psk)?;
        crate::tls::client_config(&self.coordinator_certificate)?;
        crate::network::validate_address(&self.address, true)
    }
    fn fingerprint(&self) -> Result<String> {
        crate::tls::certificate_fingerprint(&self.coordinator_certificate)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    schema_version: u32,
    /// The certificate fingerprint of the main these belong to.
    main: String,
    backups: Vec<Backup>,
}

fn path_for(config: &Path) -> PathBuf {
    config.with_file_name(FILE)
}

/// The fingerprint of the main coordinator in these settings. None while
/// this eef node has no credential of its own.
fn main_of(settings: &Value) -> Option<String> {
    (settings["auth_mode"] == "node_credential").then_some(())?;
    crate::tls::certificate_fingerprint(settings["coordinator_certificate"].as_str()?).ok()
}

/// The backups added for the main in these settings.
pub fn load(config: &Path, settings: &Value) -> Result<Vec<Backup>> {
    let bytes = match std::fs::read(path_for(config)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error).context("the backup coordinators could not be read"),
    };
    // The parser's own message could quote a secret.
    let saved: Saved = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("the list of backup coordinators is not valid"))?;
    ensure!(
        saved.schema_version == 1 && saved.backups.len() <= MAX_BACKUPS,
        "the list of backup coordinators is not valid"
    );
    if main_of(settings).as_ref() != Some(&saved.main) {
        return Ok(vec![]);
    }
    for backup in &saved.backups {
        backup.validate()?;
    }
    Ok(saved.backups)
}

/// `load` with the saved config, for the start of eefn.
pub fn load_saved(config: &Path) -> Result<Vec<Backup>> {
    load(config, &serde_json::from_slice(&std::fs::read(config)?)?)
}

fn save(config: &Path, main: String, backups: Vec<Backup>) -> Result<()> {
    if backups.is_empty() {
        return match std::fs::remove_file(path_for(config)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        };
    }
    let saved = Saved {
        schema_version: 1,
        main,
        backups,
    };
    crate::setup::write_json(&path_for(config), &serde_json::to_value(saved)?)
}

/// The main here and the other backups, when a coordinator with this
/// certificate can be one of them.
fn room_for(config: &Path, settings: &Value, certificate: &str) -> Result<(String, Vec<Backup>)> {
    let main = main_of(settings)
        .context("pair this eef node with its main coordinator first, then with the backup")?;
    let fingerprint = crate::tls::certificate_fingerprint(certificate)?;
    ensure!(
        fingerprint != main,
        "that code is from this eef node's main coordinator, not from a backup"
    );
    let mut backups = load(config, settings)?;
    backups.retain(|b| b.fingerprint().ok().as_ref() != Some(&fingerprint));
    ensure!(
        backups.len() < MAX_BACKUPS,
        "an eef node has at most {MAX_BACKUPS} backup coordinators"
    );
    Ok((main, backups))
}

/// Whether `add` would take a coordinator with this certificate.
pub fn may_add(config: &Path, settings: &Value, certificate: &str) -> Result<()> {
    room_for(config, settings, certificate).map(|_| ())
}

/// Add a backup, or replace the one with the same certificate.
pub fn add(config: &Path, settings: &Value, backup: Backup) -> Result<()> {
    backup.validate()?;
    let (main, mut backups) = room_for(config, settings, &backup.coordinator_certificate)?;
    backups.push(backup);
    save(config, main, backups)
}

/// Remove the backup with this certificate fingerprint.
pub fn remove(config: &Path, settings: &Value, fingerprint: &str) -> Result<()> {
    let mut backups = load(config, settings)?;
    let before = backups.len();
    backups.retain(|b| b.fingerprint().ok().as_deref() != Some(fingerprint));
    if backups.len() == before {
        bail!("this eef node has no backup coordinator with that fingerprint")
    }
    // It may have taken over last. Without this the main would stay refused.
    crate::coordinator_epoch::forget(config)?;
    save(config, main_of(settings).unwrap_or_default(), backups)
}

/// For reports: where each backup is and which certificate it has.
pub fn list(config: &Path, settings: &Value) -> Result<Vec<Value>> {
    load(config, settings)?
        .iter()
        .map(|b| Ok(json!({"address":b.address,"coordinator_fingerprint":b.fingerprint()?})))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn certificate() -> String {
        crate::tls::CoordinatorIdentity::generate()
            .unwrap()
            .certificate
    }
    fn backup(certificate: &str, address: &str) -> Backup {
        Backup {
            address: address.into(),
            psk: crate::authentication::generate_credential(),
            coordinator_certificate: certificate.into(),
        }
    }

    #[test]
    fn backups_belong_to_the_main_they_were_added_for() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let (main, other) = (certificate(), certificate());
        let settings = |certificate: &str| json!({"auth_mode":"node_credential","coordinator_certificate":certificate});
        assert!(load(&config, &settings(&main)).unwrap().is_empty());
        assert!(add(&config, &json!({}), backup(&other, "10.0.0.2:51335")).is_err());
        assert!(add(&config, &settings(&main), backup(&main, "10.0.0.1:51335")).is_err());
        let spare = backup(&other, "10.0.0.2:51335");
        add(&config, &settings(&main), spare.clone()).unwrap();
        // The same backup again, at a new address, replaces the old entry.
        add(&config, &settings(&main), backup(&other, "10.0.0.3:51335")).unwrap();
        let listed = list(&config, &settings(&main)).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["address"], "10.0.0.3:51335");
        assert!(!format!("{listed:?} {spare:?}").contains(&spare.psk));
        assert!(load(&config, &settings(&certificate())).unwrap().is_empty());
        for n in 0..2 {
            let more = backup(&certificate(), &format!("10.0.1.{n}:51335"));
            add(&config, &settings(&main), more).unwrap();
        }
        let more = backup(&certificate(), "10.0.1.9:51335");
        assert!(add(&config, &settings(&main), more).is_err(), "bounded");
        // However high the epoch a backup took, removing it frees the main.
        let highest = crate::coordinator_epoch::MAX_EPOCH;
        crate::coordinator_epoch::admit(&config, Some("spare"), highest, true).unwrap();
        assert!(crate::coordinator_epoch::admit(&config, Some("main"), 0, false).is_err());
        for entry in list(&config, &settings(&main)).unwrap() {
            let fingerprint = entry["coordinator_fingerprint"].as_str().unwrap();
            remove(&config, &settings(&main), fingerprint).unwrap();
        }
        assert!(!path_for(&config).exists());
        crate::coordinator_epoch::start(&config).unwrap();
        crate::coordinator_epoch::admit(&config, Some("main"), 0, false).unwrap();
        assert!(remove(&config, &settings(&main), "x").is_err());
    }
}
