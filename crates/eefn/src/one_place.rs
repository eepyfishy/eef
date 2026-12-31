//! One place for a program that other PCs connect to, whatever its version.
//! Windows Firewall knows a program by its path and would ask again after every
//! update, since each version has its own folder. So eef starts a copy of
//! itself from `module-programs/eef`. Everything else still treats the folder
//! it was copied from as its own (`own_executable`).
use anyhow::{Context, Result, bail};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Names the program the copy was made from, relative to the installation.
const FROM: &str = "from.txt";
/// Set where the copy could not run: then eef stays where it is.
const STAY: &str = "EEF_STAY_IN_PLACE";

fn folder(install: &Path, program: &str) -> PathBuf {
    install.join("module-programs").join(program)
}

/// The program that runs, as part of its package: for the copy in the one
/// place that is the one it was copied from.
pub fn own_executable() -> Result<PathBuf> {
    static COPIED_FROM: OnceLock<PathBuf> = OnceLock::new();
    let running = std::env::current_exe()?;
    if !is_copy(&running) {
        return Ok(running);
    }
    if let Some(from) = COPIED_FROM.get() {
        return Ok(from.clone());
    }
    // Read once: the next version writes its own name there while this one ends.
    let from = copied_from(&running)?;
    Ok(COPIED_FROM.get_or_init(|| from).clone())
}

/// `<installation>/module-programs/eef/eef.exe`.
fn is_copy(running: &Path) -> bool {
    let folder = running.parent();
    let name = folder.and_then(Path::file_name);
    name.is_some()
        && name == running.file_stem()
        && folder.and_then(Path::parent).and_then(Path::file_name)
            == Some(OsStr::new("module-programs"))
}

fn copied_from(copy: &Path) -> Result<PathBuf> {
    let folder = copy.parent().context("the program has no folder")?;
    let install = folder
        .ancestors()
        .nth(2)
        .context("the program is not in an installation")?
        .canonicalize()?;
    let from = std::fs::read_to_string(folder.join(FROM))
        .context("this is only a copy; start eef from its own folder")?;
    let from = install.join(from.trim()).canonicalize()?;
    if from.file_name() != copy.file_name()
        || crate::updater::installation_root(&from)?.canonicalize()? != install
    {
        bail!("the copy does not belong to this installation")
    }
    Ok(from)
}

/// Whether to move: an installed eef on Windows that other PCs can reach, with
/// its own settings, and not there yet.
pub fn wanted(install: &Path, config: &Path, host: &str) -> bool {
    let own = || {
        let install = install.canonicalize().ok()?;
        let running = std::env::current_exe().ok()?;
        let layout = crate::runtime_layout::RuntimeLayout::current().ok()?;
        Some(
            layout.is_managed()
                && !is_copy(&running)
                && config.canonicalize().ok()?.starts_with(install),
        )
    };
    cfg!(windows) && reachable(host) && std::env::var_os(STAY).is_none() && own().unwrap_or(false)
}

fn reachable(host: &str) -> bool {
    host != "localhost"
        && !host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Puts the program and the libraries beside it into the one place.
pub fn prepare(install: &Path, program: &str, executable: &Path) -> Result<PathBuf> {
    let install = install.canonicalize()?;
    let executable = executable.canonicalize()?;
    let from = executable
        .strip_prefix(&install)
        .context("the program is not in the installation")?;
    let from = from
        .to_str()
        .context("the program's folder cannot be written down")?;
    let folder = folder(&install, program);
    std::fs::create_dir_all(&folder)?;
    let own = executable.parent().context("the program has no folder")?;
    // Without this the copy does not start, so a half made one is never used.
    let _ = std::fs::remove_file(folder.join(FROM));
    for entry in std::fs::read_dir(own)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("dll"))
        {
            replace(&path, &folder)?;
        }
    }
    let place = replace(&executable, &folder)?;
    crate::atomic_file::write(&folder.join(FROM), from.as_bytes())?;
    Ok(place)
}

fn replace(file: &Path, folder: &Path) -> Result<PathBuf> {
    let name = file.file_name().context("no file name")?;
    let place = folder.join(name);
    let old = folder.join([name, OsStr::new(".old")].join(OsStr::new("")));
    // Left by the last change, when the version before it was still ending.
    let _ = std::fs::remove_file(&old);
    let wanted = std::fs::read(file)?;
    if std::fs::read(&place).is_ok_and(|current| current == wanted) {
        return Ok(place);
    }
    // Windows lets a program that still runs be renamed, not replaced.
    if place.exists() {
        std::fs::rename(&place, &old).context("the copy before it could not be put aside")?;
    }
    if let Err(error) = crate::atomic_file::write(&place, &wanted) {
        let _ = std::fs::rename(&old, &place);
        return Err(error.into());
    }
    let _ = std::fs::remove_file(&old);
    Ok(place)
}

fn command(program: &Path) -> Result<std::process::Command> {
    let mut command = std::process::Command::new(plain(program));
    command
        .args(std::env::args_os().skip(1))
        .current_dir(std::env::current_dir()?);
    #[cfg(windows)]
    if !crate::console::attached() {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    Ok(command)
}

/// Windows writes the path a program was started with into its first firewall
/// question, so it is the usual one and not `\\?\C:\...`.
fn plain(path: &Path) -> OsString {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(plain) if !plain.starts_with("UNC") => plain.into(),
        _ => path.into(),
    }
}

/// Starts the copy, once nothing of this one is in its way. Where it ends at
/// once with an error, eef starts again from its own folder and stays there.
pub fn start(place: &Path, executable: &Path) -> Result<()> {
    let stays = match command(place)?.spawn() {
        Ok(mut child) => {
            std::thread::sleep(std::time::Duration::from_secs(2));
            !child.try_wait()?.is_some_and(|ended| !ended.success())
        }
        Err(error) => {
            tracing::warn!(%error, "eef could not start from its one place");
            false
        }
    };
    if !stays {
        command(executable)?
            .env(STAY, "1")
            .spawn()
            .context("start eef from its own folder")?;
    }
    Ok(())
}

/// The versions that a copy still runs for: their folders are in use too.
pub fn in_use(install: &Path, program: &str) -> Option<PathBuf> {
    copied_from(
        &folder(install, program).join(format!("{program}{}", std::env::consts::EXE_SUFFIX)),
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_knows_where_it_is_from() {
        let root = tempfile::tempdir().unwrap();
        let name = format!("eef{}", std::env::consts::EXE_SUFFIX);
        let version = |version: &str, bytes: &[u8]| {
            let folder = root.path().join("versions").join(version);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(&name), bytes).unwrap();
            std::fs::write(folder.join("part.dll"), bytes).unwrap();
            folder.join(&name)
        };
        let (first, second) = (version("0.5.0", b"one"), version("0.5.1", b"two"));
        let place = prepare(root.path(), "eef", &first).unwrap();
        assert!(is_copy(&place) && !is_copy(&first));
        assert_eq!(copied_from(&place).unwrap(), first.canonicalize().unwrap());
        // The same path after an update, with the new program and libraries.
        assert_eq!(prepare(root.path(), "eef", &second).unwrap(), place);
        assert_eq!(std::fs::read(&place).unwrap(), b"two");
        assert_eq!(
            std::fs::read(place.with_file_name("part.dll")).unwrap(),
            b"two"
        );
        assert_eq!(
            in_use(root.path(), "eef").unwrap(),
            second.canonicalize().unwrap()
        );
        // Names outside the installation are refused, and so is none.
        let from = place.with_file_name(FROM);
        for bad in [
            "../eef.exe",
            "versions/0.5.1/part.dll",
            "module-programs/eef/eef.exe",
            "",
        ] {
            std::fs::write(&from, bad).unwrap();
            assert!(copied_from(&place).is_err(), "{bad}");
        }
        std::fs::remove_file(&from).unwrap();
        assert!(copied_from(&place).is_err());
    }

    #[test]
    fn only_what_others_reach_moves() {
        for host in ["0.0.0.0", "::", "192.168.1.5"] {
            assert!(reachable(host), "{host}");
        }
        for host in ["127.0.0.1", "::1", "localhost"] {
            assert!(!reachable(host), "{host}");
        }
        assert!(!is_copy(Path::new(
            "module-programs/eef.connect/eef-connect.exe"
        )));
    }
}
