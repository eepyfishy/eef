//! The versions that updates left behind (docs/UPDATES.md). Listing changes
//! nothing. Cleaning removes only files that eef itself brought and nobody
//! changed, by the list that each version carries; it runs only when the
//! person at this PC asks. The running version, the one before it and one
//! that something still uses stay.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Component, Path, PathBuf};

const INVENTORY: &str = "files.sha256.json";
/// Settings that somebody may have written into a version's own folder.
const SETTINGS: &str = "config.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// The versions on this PC, which of them are needed, and their size.
    List,
    /// Delete those that are not needed any more. Your settings, chats and
    /// memories are elsewhere and stay.
    Clean,
}

#[derive(Deserialize)]
struct File {
    path: String,
    sha256: String,
}

pub fn execute(action: Action, program: &str) -> Result<Value> {
    let running = std::env::current_exe()?;
    let install = crate::updater::installation_root(&running)?;
    let mut used = programs();
    used.push(running);
    run(action, &install.canonicalize()?, program, &used)
}

/// Where the programs that run now are.
fn programs() -> Vec<PathBuf> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    let all = system.processes().values();
    all.filter_map(|process| process.exe().map(Path::to_owned))
        .collect()
}

fn plain_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_dir() && !found.file_type().is_symlink())
}

/// Why a version stays, if it does.
fn needed(
    install: &Path,
    folder: &Path,
    version: &str,
    used: &[PathBuf],
) -> Result<Option<&'static str>> {
    if crate::updater::installed_version(install)?.as_deref() == Some(version) {
        return Ok(Some("in use"));
    }
    if crate::updater::version_before(install)?.as_deref() == Some(version) {
        return Ok(Some("to go back to"));
    }
    let real = folder.canonicalize()?;
    let inside = |path: &PathBuf| {
        path.starts_with(folder) || path.canonicalize().is_ok_and(|p| p.starts_with(&real))
    };
    if used.iter().any(inside) {
        return Ok(Some("a program still runs from it"));
    }
    // Python that an earlier eef node brought is used where it is.
    let state = install.join("modules.json");
    if state.is_file()
        && crate::modules::State::load(&state)?
            .modules
            .values()
            .filter_map(|module| module.location.as_ref())
            .any(|location| inside(location))
    {
        return Ok(Some("a module is in it"));
    }
    if crate::bundle_selection::read(install, version)?.is_some() {
        return Ok(Some("it was repaired"));
    }
    Ok(None)
}

/// The files of a version that are as eef brought them, and their size.
fn own_files(folder: &Path) -> Result<(Vec<PathBuf>, u64)> {
    let bytes = fs::read(folder.join(INVENTORY)).context("it has no list of its files")?;
    let list: Vec<File> =
        serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))?;
    let (mut files, mut size) = (Vec::new(), 0);
    for File { path, sha256 } in list {
        let relative = PathBuf::from(path.replace('\\', "/"));
        let parts = relative.components().collect::<Vec<_>>();
        if relative == Path::new(SETTINGS)
            || !parts
                .iter()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            continue;
        }
        let mut at = folder.to_owned();
        let folders = &parts[..parts.len().saturating_sub(1)];
        if !folders.iter().all(|part| {
            at.push(part);
            plain_folder(&at)
        }) {
            continue;
        }
        let file = folder.join(&relative);
        let Ok(found) = fs::symlink_metadata(&file) else {
            continue;
        };
        if found.is_file() && crate::updater::sha256_file(&file)?.eq_ignore_ascii_case(&sha256) {
            size += found.len();
            files.push(file);
        }
    }
    Ok((files, size))
}

/// Remove folders that are empty now, the innermost first.
fn remove_empty(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if plain_folder(&entry.path()) {
            remove_empty(&entry.path());
        }
    }
    let _ = fs::remove_dir(folder);
}

fn run(action: Action, install: &Path, program: &str, used: &[PathBuf]) -> Result<Value> {
    // No update may come in between.
    let _lock = (action == Action::Clean)
        .then(|| crate::updater::lock(install))
        .transpose()?;
    let mut names = fs::read_dir(install.join("versions"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| plain_folder(&entry.path()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| crate::updater::validate_version(name).is_ok())
        .collect::<Vec<_>>();
    names.sort_by(|a, b| crate::updater::is_newer(a, b).cmp(&crate::updater::is_newer(b, a)));
    let (mut versions, mut freed, mut not_needed) = (Vec::new(), 0, 0);
    for version in names {
        let folder = install.join("versions").join(&version);
        let mut entry = json!({"version": version});
        // One that cannot be judged stays, and the others go on.
        match needed(install, &folder, &version, used) {
            Ok(Some(why)) => entry["kept"] = json!(why),
            Err(error) => entry["kept"] = json!(format!("{error:#}")),
            Ok(None) => match own_files(&folder) {
                Err(error) => entry["kept"] = json!(format!("{error:#}")),
                Ok((_, size)) if action == Action::List => {
                    entry["bytes"] = json!(size);
                    not_needed += size;
                }
                Ok((files, _)) => {
                    let mut gone = 0;
                    let mut all = true;
                    for file in files {
                        let size = fs::metadata(&file).map_or(0, |found| found.len());
                        match fs::remove_file(&file) {
                            Ok(()) => gone += size,
                            Err(_) => all = false,
                        }
                    }
                    // Without its list the rest could not be tried again.
                    if all {
                        let _ = fs::remove_file(folder.join(INVENTORY));
                    }
                    remove_empty(&folder);
                    freed += gone;
                    entry["removed_bytes"] = json!(gone);
                    if folder.exists() {
                        entry["left"] = json!("files that eef did not bring, or that were changed");
                    }
                }
            },
        }
        versions.push(entry);
    }
    let mut report = json!({"schema_version":1,"report_type":"old_versions","success":true,
        "program":program,"versions":versions});
    match action {
        Action::List => {
            report["not_needed_bytes"] = json!(not_needed);
            report["note"] = json!(format!(
                "{program} versions clean deletes those without \"kept\"."
            ));
        }
        Action::Clean => report["freed_bytes"] = json!(freed),
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_eef_brought_and_nobody_needs_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let version = |name: &str| {
            let folder = root.join("versions").join(name);
            fs::create_dir_all(folder.join("python/lib")).unwrap();
            let files = [
                "eefn.exe",
                "config.json",
                "python/lib/a.py",
                "python/lib/b.py",
            ];
            let list = files.map(|file| {
                fs::write(folder.join(file), format!("{name} {file}")).unwrap();
                let sha256 = crate::updater::sha256_file(folder.join(file)).unwrap();
                json!({"path": file.replace('/', "\\"), "bytes": 1, "sha256": sha256})
            });
            let outside = crate::updater::sha256_file(root.join("mine.txt")).unwrap();
            let outside = json!({"path": "..\\..\\mine.txt", "bytes": 1, "sha256": outside});
            let text = json!([list[0], list[1], list[2], list[3], outside]);
            fs::write(folder.join(INVENTORY), format!("\u{feff}{text}")).unwrap();
            folder
        };
        fs::write(root.join("mine.txt"), "mine").unwrap();
        let [a1, a2, a3, a4, a5, a6] =
            [1, 2, 3, 4, 5, 6].map(|n| version(&format!("0.5.0-alpha.{n}")));
        fs::write(root.join("previous.txt"), "0.5.0-alpha.5").unwrap();
        fs::write(root.join("current.txt"), "0.5.0-alpha.6").unwrap();
        // One without a list, one with something of the person's, one in use.
        let old = root.join("versions/0.4.0");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("eefn.exe"), "old").unwrap();
        fs::write(a2.join("python/lib/b.py"), "changed").unwrap();
        fs::write(a2.join("notes.txt"), "mine").unwrap();
        fs::remove_file(a1.join("config.json")).unwrap();
        fs::remove_file(a4.join("config.json")).unwrap();
        let used = [a3.join("eefn.exe")];

        let kept = |report: &Value| {
            let all = report["versions"].as_array().unwrap().iter();
            all.filter(|v| v["kept"].is_string()).count()
        };
        let list = run(Action::List, &root, "eefn", &used).unwrap();
        assert_eq!(kept(&list), 4, "{list}");
        assert!(list["not_needed_bytes"].as_u64().unwrap() > 0);
        assert!(a1.join("eefn.exe").exists(), "listing changes nothing");
        assert_eq!(list["versions"][0]["version"], "0.4.0");

        let clean = run(Action::Clean, &root, "eefn", &used).unwrap();
        assert_eq!(kept(&clean), 4, "{clean}");
        assert_eq!(clean["freed_bytes"], list["not_needed_bytes"]);
        assert!(!a1.exists() && !a4.exists());
        for file in [
            a2.join("python/lib/b.py"),
            a2.join("notes.txt"),
            a2.join("config.json"),
            a3.join("python/lib/a.py"),
            a5.join("eefn.exe"),
            a6.join("eefn.exe"),
            old.join("eefn.exe"),
            root.join("mine.txt"),
        ] {
            assert!(file.exists(), "{}", file.display());
        }
        assert!(!a2.join("eefn.exe").exists() && !a2.join("python/lib/a.py").exists());
    }
}
