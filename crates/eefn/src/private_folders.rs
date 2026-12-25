//! Folders the person at this PC keeps private (docs/PRIVATE-FOLDERS.md).
//! eef does not read, list or change anything in them for anyone: no other
//! PC, no module, no job, also with feature-wide file access or the bypass.
//!
//! Kept in its own file beside the config, so no settings change, proposal or
//! restored backup from another PC carries it, and told to nobody. A list
//! that cannot be read closes all file access.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const FILE: &str = "private-folders.json";
pub const NO: &str = "the person at this PC keeps this folder private";
/// What a job's report says, so whoever asked can tell why.
pub(crate) const CODE: &str = "private_folder_nothing_done";
const SCHEMA: u32 = 1;
const MAX: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, clap::Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// The folders kept private here.
    Show {},
    /// Keep a folder and everything in it private. Only on this PC.
    Add { folder: PathBuf },
    /// No longer keep it private. Only on this PC.
    Remove { folder: PathBuf },
}

#[derive(Debug)]
pub(crate) struct Refused;
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(NO)
    }
}
impl std::error::Error for Refused {}

/// The drive's number and the folder's number on it. Stays the same when the
/// folder is renamed, and under every other name of it.
type Identity = (u64, u64);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Folder {
    path: PathBuf,
    identity: Identity,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    schema_version: u32,
    folders: Vec<Folder>,
}

/// The list as it is now, for one request.
pub struct List(Vec<Folder>);

fn load(config: &Path) -> Result<Vec<Folder>> {
    let bytes = match std::fs::read(config.with_file_name(FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error).context("the private folders could not be read"),
    };
    let saved: Saved =
        serde_json::from_slice(&bytes).context("the private folders are not in a known shape")?;
    ensure!(
        saved.schema_version == SCHEMA,
        "the private folders version is not supported"
    );
    Ok(saved.folders)
}

pub fn current(config: &Path) -> Result<List> {
    load(config).map(List)
}

impl List {
    /// Whether this is one of the folders or lies in one, under any name.
    pub fn covers(&self, path: &Path) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let covered = |path: &Path| {
            path.ancestors().any(|part| {
                let known = identity(part);
                self.0
                    .iter()
                    .any(|f| known == Some(f.identity) || same_name(part, &f.path))
            })
        };
        // The path as written, and where its links really lead.
        covered(path)
            || path.ancestors().any(|part| {
                let rest = path.strip_prefix(part).unwrap_or(Path::new(""));
                part.canonicalize()
                    .is_ok_and(|real| covered(&real.join(rest)))
            })
    }

    pub fn check(&self, path: &Path) -> Result<()> {
        if self.covers(path) {
            return Err(Refused.into());
        }
        Ok(())
    }
}

/// Without the prefix Windows adds to a drive's full path.
fn plain(path: &Path) -> String {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(short) if !short.starts_with("UNC\\") => short.to_owned(),
        _ => text.into_owned(),
    }
}

/// Also for a folder that is not there now, such as on a drive put away.
fn same_name(one: &Path, other: &Path) -> bool {
    let (one, other) = (plain(one), plain(other));
    one == other || cfg!(windows) && one.to_lowercase() == other.to_lowercase()
}

#[cfg(windows)]
fn identity(path: &Path) -> Option<Identity> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, GetFileInformationByHandle,
    };
    // No access is asked for, only what the folder is.
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(7)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let read = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
    (read != 0).then_some((
        u64::from(info.dwVolumeSerialNumber),
        u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    ))
}

#[cfg(unix)]
fn identity(path: &Path) -> Option<Identity> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

/// Returns whether anything changed.
pub fn change(config: &Path, action: &Action, now_ms: u64) -> Result<bool> {
    let mut folders = load(config)?;
    let before = folders.clone();
    match action {
        Action::Show {} => {}
        Action::Add { folder } => {
            ensure!(folder.is_absolute(), "give the whole path of the folder");
            let path = folder
                .canonicalize()
                .context("this folder does not exist here")?;
            ensure!(path.is_dir(), "this is not a folder");
            let identity = identity(&path).context("this folder could not be read")?;
            if !folders.iter().any(|f| f.identity == identity) {
                ensure!(folders.len() < MAX, "at most {MAX} private folders");
                let path = plain(&path).into();
                folders.push(Folder { path, identity });
            }
        }
        Action::Remove { folder } => {
            // By the name in the list, or the one it has now.
            let now = identity(folder);
            folders.retain(|f| !same_name(&f.path, folder) && now != Some(f.identity));
            ensure!(folders != before, "this folder is not in the list");
        }
    }
    if folders == before {
        return Ok(false);
    }
    let added = folders.len() > before.len();
    let saved = Saved {
        schema_version: SCHEMA,
        folders,
    };
    crate::atomic_file::write(
        &config.with_file_name(FILE),
        &serde_json::to_vec_pretty(&saved)?,
    )?;
    // Not which one: other PCs can read this list of changes.
    let summary = if added { "added" } else { "removed" };
    let logged = crate::remote_requests::log(
        config,
        crate::remote_requests::Logged {
            at_ms: now_ms,
            action: "private_folders".into(),
            summary: format!("a private folder was {summary} at this PC"),
            how: "here".into(),
            applied: true,
            error: None,
        },
    );
    if let Err(error) = logged {
        tracing::warn!(%error, "could not log the private folder change");
    }
    Ok(true)
}

pub fn report(config: &Path) -> Result<Value> {
    let folders = load(config)?.into_iter().map(|f| f.path);
    Ok(
        json!({"schema_version": 1, "report_type": "private_folders", "success": true,
        "folders": folders.collect::<Vec<_>>(), "limits": LIMITS}),
    )
}

/// What this cannot do. The apps show it as it is.
pub const LIMITS: &str = "Programs you let eef start, modules with full access, and screen capture or keyboard control can still reach these folders.";

#[cfg(test)]
mod tests {
    use super::*;

    fn set(config: &Path, action: Action) -> Result<bool> {
        change(config, &action, 1)
    }

    #[test]
    fn a_private_folder_is_closed_under_every_name() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let config = at("config.json");
        std::fs::create_dir_all(at("Secret/deep")).unwrap();
        std::fs::create_dir_all(at("Secret notes")).unwrap();
        std::fs::write(at("Secret/deep/a.txt"), "x").unwrap();
        assert!(!current(&config).unwrap().covers(&at("Secret")));
        let add = |folder: PathBuf| set(&config, Action::Add { folder });
        assert!(add(at("nothing")).is_err());
        assert!(add("Secret".into()).is_err(), "a whole path");
        assert!(add(at("Secret/deep/a.txt")).is_err(), "not a file");
        assert!(add(at("Secret")).unwrap());
        assert!(!add(at("Secret")).unwrap(), "once is enough");

        let list = current(&config).unwrap();
        for inside in ["Secret", "Secret/deep/a.txt", "Secret/new/b.txt"] {
            assert!(list.covers(&at(inside)), "{inside}");
            assert_eq!(list.check(&at(inside)).unwrap_err().to_string(), NO);
        }
        assert!(!list.covers(&at("Secret notes")), "only a similar name");
        assert!(!list.covers(dir.path()), "what is around it stays open");
        #[cfg(windows)]
        {
            for name in ["SECRET/deep", "Secret./deep", "Secret::$INDEX_ALLOCATION"] {
                assert!(list.covers(&at(name)), "{name}");
            }
            let long = at("Secret").canonicalize().unwrap();
            assert!(list.covers(&long.join("deep")));
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(at("Secret/deep"), at("link")).unwrap();
            assert!(list.covers(&at("link/a.txt")), "a link into it");
        }
        // Renamed, it is still the same folder.
        std::fs::rename(at("Secret"), at("Renamed")).unwrap();
        assert!(list.covers(&at("Renamed/deep/a.txt")));
        assert!(list.covers(&at("Secret/deep")), "nor under its old name");

        let shown = report(&config).unwrap()["folders"][0].clone();
        let folder = PathBuf::from(shown.as_str().unwrap());
        assert!(set(&config, Action::Remove { folder }).unwrap());
        assert!(!current(&config).unwrap().covers(&at("Renamed")));
        // Also by the name it has now, and never silently for nothing.
        assert!(add(at("Renamed")).unwrap());
        std::fs::rename(at("Renamed"), at("Again")).unwrap();
        let remove = |name: &str| set(&config, Action::Remove { folder: at(name) });
        assert!(remove("Secret notes").is_err());
        assert!(remove("Again").unwrap());
        assert!(!current(&config).unwrap().covers(&at("Again")));
    }

    #[test]
    fn a_list_that_cannot_be_read_opens_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        for bad in ["{", r#"{"schema_version":2,"folders":[]}"#] {
            std::fs::write(dir.path().join(FILE), bad).unwrap();
            assert!(current(&config).is_err());
            let folder = dir.path().to_owned();
            assert!(set(&config, Action::Add { folder }).is_err(), "nor lost");
        }
    }
}
