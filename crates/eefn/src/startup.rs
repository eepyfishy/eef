//! The dashboards' "start at sign-in" switch. Installations that include the
//! eef tray get a tray shortcut, which starts the role without a console
//! window and keeps it running; others keep the earlier `.cmd` launcher.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::startup_link::{self, TrayRole};

#[derive(Clone, Debug, Serialize)]
pub struct StartupStatus {
    pub supported: bool,
    pub enabled: bool,
    pub path: Option<PathBuf>,
}

pub fn startup_status(name: &str) -> Result<StartupStatus> {
    let Some(path) = startup_path(name)? else {
        return Ok(StartupStatus {
            supported: false,
            enabled: false,
            path: None,
        });
    };
    if let Some(link) = tray_entry(name)? {
        if link.is_file() {
            return Ok(StartupStatus {
                supported: true,
                enabled: true,
                path: Some(link),
            });
        }
    }
    Ok(StartupStatus {
        supported: true,
        enabled: path.is_file(),
        path: Some(path),
    })
}

/// The path as Windows' shortcuts take it: without the `\\\\?\\` that
/// `canonicalize` puts in front.
fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// The role a legacy startup name belongs to.
fn tray_role(name: &str) -> Option<TrayRole> {
    match name {
        "eef Node" => Some(TrayRole::Node),
        "eef Coordinator" => Some(TrayRole::Coordinator),
        _ => None,
    }
}

fn tray_entry(name: &str) -> Result<Option<PathBuf>> {
    let Some(role) = tray_role(name) else {
        return Ok(None);
    };
    Ok(Some(startup_link::user_entries(role)?.startup))
}

/// The installation folder when the tray can start this exact launch: the
/// tray sits beside the executable and the launch uses its default settings.
fn tray_installation(role: TrayRole, executable: &Path, arguments: &[String]) -> Option<PathBuf> {
    let directory = executable.parent()?;
    if !directory.join(startup_link::TRAY_EXECUTABLE).is_file() {
        return None;
    }
    let default = match role {
        TrayRole::Coordinator => directory.join("config").join("default_identity.yaml"),
        TrayRole::Node => directory.join("config.json"),
    };
    let [flag, config] = arguments else {
        return None;
    };
    let same = Path::new(config).canonicalize().ok()? == default.canonicalize().ok()?;
    (flag == "--config" && same).then(|| directory.to_path_buf())
}

/// The tray that came with an update, when this program runs from one: its
/// folder under `versions` and not the installation folder, with the settings
/// of that installation.
fn updated_tray(install: &Path, executable: &Path, config: &Path) -> Option<PathBuf> {
    let install = install.canonicalize().ok()?;
    let directory = executable.canonicalize().ok()?.parent()?.to_path_buf();
    let tray = directory.join(startup_link::TRAY_EXECUTABLE);
    let own = config.canonicalize().ok()?.starts_with(&install);
    let updated = directory != install && directory.starts_with(install.join("versions"));
    (own && updated && tray.is_file()).then_some(tray)
}

/// An update cannot replace the program of the tray that runs. So the updated
/// eef or eef node starts the tray that came with it, which takes the place of
/// an older one and ends at once where no tray is used.
pub fn renew_tray(program: &str, install: &Path, config: &Path) {
    let Some(role) = TrayRole::from_product(program).filter(|_| cfg!(windows)) else {
        return;
    };
    let Ok(executable) = crate::one_place::own_executable() else {
        return;
    };
    let Some(tray) = updated_tray(install, &executable, config) else {
        return;
    };
    let null = std::process::Stdio::null;
    let started = std::process::Command::new(plain(&tray))
        .arg(role.flag())
        .arg(plain(install))
        .env("EEF_TRAY_TAKE_OVER", "1")
        .current_dir(plain(install))
        .stdin(null())
        .stdout(null())
        .stderr(null())
        .spawn();
    if let Err(error) = started {
        eprintln!("The tray of this version could not be started: {error}");
    }
}

#[cfg(windows)]
fn enable_tray(role: TrayRole, directory: &Path, legacy: &Path) -> Result<()> {
    let entries = startup_link::user_entries(role)?;
    let link = startup_link::tray_link(role, directory, false)?;
    crate::atomic_file::write(&entries.startup, &link)?;
    startup_link::retire_legacy(legacy, &startup_link::replaced_launchers_dir()?)?;
    Ok(())
}

#[cfg(not(windows))]
fn enable_tray(_: TrayRole, _: &Path, _: &Path) -> Result<()> {
    bail!("the eef tray is only available on Windows")
}

pub fn set_startup(
    name: &str,
    executable: &Path,
    arguments: &[String],
    enabled: bool,
) -> Result<StartupStatus> {
    let Some(path) = startup_path(name)? else {
        bail!("startup applications are not supported on this platform")
    };
    let role = tray_role(name);
    if enabled {
        let executable = plain(
            &executable
                .canonicalize()
                .context("executable does not exist")?,
        );
        // An updated one runs from a version folder; sign-in starts the
        // installation, which starts the chosen version.
        let executable = match (executable.parent(), executable.file_name()) {
            (Some(folder), Some(name)) => {
                startup_link::installation_folder(folder, &name.to_string_lossy()).join(name)
            }
            _ => executable,
        };
        let tray = role.and_then(|role| {
            let directory = tray_installation(role, &executable, arguments)?;
            Some((role, directory))
        });
        if let Some((role, directory)) = tray {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            enable_tray(role, &directory, &path)?;
            return startup_status(name);
        }
        reject_cmd_metacharacters(&executable.to_string_lossy())?;
        for argument in arguments {
            reject_cmd_metacharacters(argument)?;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let args = arguments
            .iter()
            .map(|argument| format!("\"{argument}\""))
            .collect::<Vec<_>>()
            .join(" ");
        std::fs::write(
            &path,
            format!(
                "@echo off\r\nstart \"\" /min \"{}\" {}\r\n",
                executable.display(),
                args
            ),
        )?;
    } else {
        if path.is_file() {
            std::fs::remove_file(&path)?;
        }
        if let Some(link) = tray_entry(name)? {
            if link.is_file() {
                std::fs::remove_file(&link)?;
            }
        }
    }
    startup_status(name)
}

fn reject_cmd_metacharacters(value: &str) -> Result<()> {
    if value.contains(['\r', '\n', '"', '&', '|', '<', '>', '^']) {
        bail!("path or argument contains unsupported command characters")
    }
    Ok(())
}

fn startup_path(name: &str) -> Result<Option<PathBuf>> {
    if !name
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, ' ' | '-' | '_'))
    {
        bail!("unsafe startup application name")
    }
    if !cfg!(windows) {
        return Ok(None);
    }
    let app_data = std::env::var_os("APPDATA").context("APPDATA is unavailable")?;
    Ok(Some(
        PathBuf::from(app_data)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Startup")
            .join(format!("{name}.cmd")),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsafe_startup_names_and_arguments() {
        assert!(startup_status("../bad").is_err());
        assert!(reject_cmd_metacharacters("ok").is_ok());
        assert!(reject_cmd_metacharacters("bad & command").is_err());
    }

    #[test]
    fn only_an_update_brings_its_own_tray() {
        let dir = tempfile::tempdir().unwrap();
        let install = dir.path().join("eefn");
        let version = install.join("versions").join("0.5.0-alpha.83");
        std::fs::create_dir_all(&version).unwrap();
        let config = install.join("config.json");
        let elsewhere = dir.path().join("config.json");
        for file in [&config, &elsewhere] {
            std::fs::write(file, b"{}").unwrap();
        }
        for folder in [&install, &version] {
            std::fs::write(folder.join("eefn.exe"), b"node").unwrap();
        }
        let from = |folder: &Path, config: &Path| {
            updated_tray(&install, &folder.join("eefn.exe"), config).is_some()
        };
        std::fs::write(install.join("eef-tray.exe"), b"tray").unwrap();
        assert!(!from(&version, &config));
        std::fs::write(version.join("eef-tray.exe"), b"tray").unwrap();
        assert!(from(&version, &config));
        assert!(!from(&install, &config));
        assert!(!from(&version, &elsewhere));
    }

    #[test]
    fn a_shortcut_gets_a_path_windows_takes() {
        for (given, wanted) in [
            (r"\\?\C:\a b\eef.exe", r"C:\a b\eef.exe"),
            (r"C:\a\eef.exe", r"C:\a\eef.exe"),
            (r"\\?\UNC\pc\a\eef.exe", r"\\?\UNC\pc\a\eef.exe"),
        ] {
            assert_eq!(plain(Path::new(given)), Path::new(wanted));
        }
    }

    #[test]
    fn the_tray_starts_only_default_launches_from_its_own_folder() {
        assert_eq!(tray_role("eef Node"), Some(TrayRole::Node));
        assert_eq!(tray_role("eef Coordinator"), Some(TrayRole::Coordinator));
        assert_eq!(tray_role("other"), None);
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("eefn.exe");
        let config = dir.path().join("config.json");
        std::fs::write(&executable, b"node").unwrap();
        std::fs::write(&config, b"{}").unwrap();
        let arguments = ["--config".to_string(), config.display().to_string()];
        let node = TrayRole::Node;
        assert_eq!(tray_installation(node, &executable, &arguments), None);
        std::fs::write(dir.path().join("eef-tray.exe"), b"tray").unwrap();
        let found = tray_installation(node, &executable, &arguments);
        assert_eq!(found.as_deref(), Some(dir.path()));
        let other = dir.path().join("other.json");
        std::fs::write(&other, b"{}").unwrap();
        let custom = ["--config".to_string(), other.display().to_string()];
        assert_eq!(tray_installation(node, &executable, &custom), None);
        let coordinator = TrayRole::Coordinator;
        assert_eq!(
            tray_installation(coordinator, &executable, &arguments),
            None
        );
    }
}
