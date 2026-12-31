//! Takes eef off this PC again (docs/UNINSTALL.md). Setup leaves its own
//! program, without the files it carries, as `uninstall.exe` in the folder and
//! lists it in Windows' installed apps.
//!
//! The program goes; settings, models, modules and what modules such as eve
//! remember stay unless the person asks to delete them too. Both times only
//! names eef itself uses are deleted: anything else in the folder stays, and
//! no link is followed out of it.
use super::{BundleManifest, Product, payload_path, product, should_preserve_config};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) const EXECUTABLE: &str = "uninstall.exe";
const INVENTORY: &str = "files.sha256.json";
const IDENTITY: &str = "bundle.json";

/// Which product a folder holds. Only a folder that says so is touched.
pub(super) fn installed(folder: &Path) -> Result<&'static Product> {
    let bytes = fs::read(folder.join(IDENTITY))
        .with_context(|| format!("There is no eef in {}", folder.display()))?;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let manifest: BundleManifest =
        serde_json::from_slice(bytes).context("This folder does not say what is installed")?;
    product(&manifest.name)
}

#[derive(Deserialize)]
struct Listed {
    path: String,
}

/// The files the package brought, without the settings it only began.
fn program_files(folder: &Path, product: &Product) -> Result<Vec<PathBuf>> {
    let bytes = fs::read(folder.join(INVENTORY)).context("Read the list of installed files")?;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let listed: Vec<Listed> = serde_json::from_slice(bytes).context("Read the installed files")?;
    let mut files = Vec::new();
    for entry in listed {
        let relative = payload_path(&entry.path)?;
        ensure!(
            !relative.as_os_str().is_empty(),
            "The list of files is damaged"
        );
        if !should_preserve_config(product.directory, &relative) {
            files.push(relative);
        }
    }
    Ok(files)
}

fn is_plain_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_dir() && !found.file_type().is_symlink())
}

/// Whether every folder on the way is a real one, so nothing outside is reached.
fn stays_inside(folder: &Path, relative: &Path) -> bool {
    let mut path = folder.to_path_buf();
    let Some(parents) = relative.parent() else {
        return true;
    };
    parents.components().all(|part| {
        path.push(part);
        is_plain_folder(&path)
    })
}

fn remove_file(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("Delete {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Delete the program. What says that eef is installed goes last, so a removal
/// that was interrupted can be started again.
pub(super) fn remove_program(folder: &Path, product: &Product) -> Result<()> {
    let files = program_files(folder, product)?;
    let mut folders = std::collections::BTreeSet::new();
    for relative in &files {
        if relative == Path::new(IDENTITY) || !stays_inside(folder, relative) {
            continue;
        }
        remove_file(&folder.join(relative))?;
        folders.extend(relative.ancestors().skip(1).map(Path::to_path_buf));
    }
    // Deepest first; a folder that still holds something stays.
    for relative in folders.iter().rev() {
        if !relative.as_os_str().is_empty() && stays_inside(folder, relative) {
            let _ = fs::remove_dir(folder.join(relative));
        }
    }
    // Versions that updates put beside the first one, and which one was chosen.
    let versions = folder.join("versions");
    if is_plain_folder(&versions) {
        fs::remove_dir_all(&versions).context("Delete earlier versions")?;
    }
    for name in ["current.txt", "previous.txt", INVENTORY, "provenance.json"] {
        remove_file(&folder.join(name))?;
    }
    Ok(())
}

const DATA_FOLDERS: &[&str] = &[
    ".package-repair-leases",
    "logs",
    "module-downloads",
    "modules",
    "python",
    "versions",
];
const NODE_FOLDERS: &[&str] = &[
    "models",
    "module-data",
    "module-programs",
    "shipped-modules",
    "tools",
];
const COORDINATOR_FOLDERS: &[&str] = &["config", "data", "module-programs"];
/// Names of files, also with something after them, such as `.bak`.
const DATA_FILES: &[&str] = &[
    ".package-repair-plans.json",
    ".package-repairs.json",
    "current.before-manual-install-",
];
const NODE_FILES: &[&str] = &[
    "backup-coordinators.json",
    "bypass.json",
    "chat.key",
    "config.bootstrap.sqlite3",
    "config.instance.lock",
    "config.join.json",
    "config.json",
    "config.proposal.json",
    "config.service.instance.lock",
    "coordinator-epoch.json",
    "dev-mode.json",
    "input-control-session.json",
    "local-eef.json",
    "media-devices.json",
    "memory-copies.json",
    "memory-saved.json",
    "model-lending.json",
    "module-access.json",
    "module-commands.json",
    "module-index-keys.json",
    "module-index.json",
    "module-pins.json",
    "module-services.json",
    "module-sources.json",
    "module-uses.json",
    "modules.json",
    "network-sound.json",
    "network-sound.wav",
    "notification-settings.json",
    "notifications.json",
    "principal-keys.json",
    "private-folders.json",
    "recovery.key",
    "remote-changes.json",
    "remote-requests.json",
    "shared.key",
    "shipped-modules.json",
];

fn is_data(product: &Product, name: &str, folder: bool) -> bool {
    let name = name.to_ascii_lowercase();
    let (folders, files) = match product.directory {
        "eefn" => (NODE_FOLDERS, NODE_FILES),
        _ => (COORDINATOR_FOLDERS, &[][..]),
    };
    if folder {
        DATA_FOLDERS
            .iter()
            .chain(folders)
            .any(|known| name == *known)
    } else {
        DATA_FILES
            .iter()
            .chain(files)
            .any(|known| name.starts_with(known))
    }
}

/// Delete settings, models, modules and memories as well.
pub(super) fn remove_data(folder: &Path, product: &Product) -> Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name();
        let is_folder = kind.is_dir() || (kind.is_symlink() && entry.path().is_dir());
        if !is_data(product, &name.to_string_lossy(), is_folder) {
            continue;
        }
        let path = entry.path();
        let gone = if kind.is_symlink() && is_folder {
            // Only the link; what it leads to belongs to somebody else.
            fs::remove_dir(&path)
        } else if is_folder {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        gone.with_context(|| format!("Delete {}", path.display()))?;
    }
    Ok(())
}

/// What eef keeps beside its own folders, in the person's `LOCALAPPDATA`: how
/// its programs on this PC find each other, which holds the network's key, and
/// what the tray wrote down. A program that still runs makes its part again.
pub(super) fn remove_beside(local: &Path, product: &Product, tray_logs: bool) -> Result<()> {
    let found: &[&str] = match product.directory {
        "eefn" => &["local-eefn.json"],
        _ => &["local-eef.json", "owner-eef.json"],
    };
    let connection = Path::new("eef Connection");
    if is_plain_folder(&local.join(connection)) {
        for name in found {
            remove_file(&local.join(connection).join(name))?;
        }
        // Only when nothing else is in it.
        let _ = fs::remove_dir(local.join(connection));
    }
    let logs = Path::new("eef-tray/logs");
    if tray_logs && stays_inside(local, &logs.join("a.log")) {
        for entry in fs::read_dir(local.join(logs))?.flatten() {
            if entry.path().extension().is_some_and(|kind| kind == "log") {
                remove_file(&entry.path())?;
            }
        }
        let _ = fs::remove_dir(local.join(logs));
        let _ = fs::remove_dir(local.join("eef-tray"));
    }
    Ok(())
}

/// The names Windows keeps sandboxed modules under (crates/eefn/src/
/// module_sandbox.rs), for every module that is or was in the folder.
#[cfg_attr(not(windows), allow(dead_code))]
fn sandboxes(folder: &Path) -> std::collections::BTreeSet<String> {
    use sha2::Digest;
    ["modules", "module-data"]
        .iter()
        .filter(|name| is_plain_folder(&folder.join(name)))
        .filter_map(|name| fs::read_dir(folder.join(name)).ok())
        .flat_map(|entries| entries.flatten())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .map(|id| {
            let digest = hex::encode(sha2::Sha256::digest(id.as_bytes()));
            format!("eef.module.{}", &digest[..40])
        })
        .collect()
}

/// What is left in the folder, its size, and the folder itself when empty.
fn finish(folder: &Path) -> Result<usize> {
    for name in [
        IDENTITY,
        EXECUTABLE,
        super::INSTALL_LOCK,
        super::package_use::LOCK_NAME,
    ] {
        remove_file(&folder.join(name))?;
    }
    let left = fs::read_dir(folder)?.count();
    if left == 0 {
        let _ = fs::remove_dir(folder);
    }
    Ok(left)
}

/// How much stays when only the program goes.
fn size_of(folder: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(folder) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(found) if found.is_dir() => size_of(&entry.path()),
            Ok(found) if found.is_file() => found.len(),
            _ => 0,
        })
        .sum()
}

#[cfg(windows)]
pub(super) use on_windows::{Closed, add, run, runs};

#[cfg(windows)]
mod on_windows {
    use super::super::{
        Options, app_shortcut_path, ask_yes_no, firewall, installer_payload, package_use,
        show_info, startup_link, startup_path, transaction, wide,
    };
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::Isolation::DeleteAppContainerProfile;
    use windows_sys::Win32::System::Console::{
        AttachConsole, CTRL_C_EVENT, FreeConsole, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RRF_RT_REG_SZ, RegDeleteTreeW, RegGetValueW,
        RegSetKeyValueW,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        QueryFullProcessImageNameW, TerminateProcess,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const STOP_GRACE: Duration = Duration::from_secs(15);

    fn key(product: &Product) -> Vec<u16> {
        wide(&format!(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{}",
            product.directory
        ))
    }

    /// The folder that Windows' installed apps name for this product.
    fn listed_folder(product: &Product) -> Option<PathBuf> {
        let mut text = vec![0_u16; 32768];
        let mut bytes = (text.len() * 2) as u32;
        // SAFETY: terminated names and a buffer of the length given.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key(product).as_ptr(),
                wide("InstallLocation").as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                text.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        let length = text.iter().position(|unit| *unit == 0)?;
        (result == 0 && length > 0).then(|| String::from_utf16_lossy(&text[..length]).into())
    }

    /// Whether the entry is for another folder that still has eef in it.
    fn listed_elsewhere(folder: &Path, product: &Product) -> bool {
        listed_folder(product).is_some_and(|listed| {
            let same = match (listed.canonicalize(), folder.canonicalize()) {
                (Ok(listed), Ok(folder)) => listed == folder,
                _ => false,
            };
            !same && installed(&listed).is_ok_and(|found| found.directory == product.directory)
        })
    }

    /// Setup's own program, without the files it carries.
    fn own_program() -> Result<Vec<u8>> {
        let mut bytes = fs::read(std::env::current_exe()?)?;
        let start = installer_payload::payload_range(&mut std::io::Cursor::new(&bytes[..]))?.start;
        bytes.truncate(usize::try_from(start)?);
        Ok(bytes)
    }

    /// List eef in Windows' installed apps, for this user only.
    pub(in super::super) fn add(folder: &Path, product: &Product, version: &str) -> Result<()> {
        let program = folder.join(EXECUTABLE);
        // Started as the uninstaller itself, after an update put it there.
        if !super::super::is_uninstaller() {
            crate::atomic_file::write(&program, &own_program()?)
                .context("Write the uninstaller")?;
        }
        // A second copy in another folder has its uninstaller there, and leaves
        // the entry of the first one alone.
        if listed_elsewhere(folder, product) {
            return Ok(());
        }
        let place = folder.display().to_string();
        let command = format!("\"{}\" --uninstall", program.display());
        let size = program_files(folder, product)?
            .iter()
            .filter_map(|file| fs::metadata(folder.join(file)).ok())
            .map(|found| found.len())
            .sum::<u64>();
        let key = key(product);
        let set = |name: &str, kind: u32, data: *const u8, length: usize| {
            // SAFETY: terminated names, and data of the length given.
            let result = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    wide(name).as_ptr(),
                    kind,
                    data.cast(),
                    length as u32,
                )
            };
            ensure!(
                result == 0,
                "Windows did not list eef as installed ({result})"
            );
            Ok(())
        };
        let icon = folder.join(product.executable).display().to_string();
        let quiet = format!("{command} --quiet");
        for (name, value) in [
            ("DisplayName", product.display),
            ("DisplayVersion", version),
            ("Publisher", "eepyfishy"),
            ("InstallLocation", &place),
            ("DisplayIcon", &icon),
            ("UninstallString", &command),
            ("QuietUninstallString", &quiet),
        ] {
            let text = wide(value);
            set(name, REG_SZ, text.as_ptr().cast(), text.len() * 2)?;
        }
        let kilobytes = u32::try_from(size / 1024).unwrap_or(u32::MAX);
        for (name, value) in [
            ("NoModify", 1),
            ("NoRepair", 1),
            ("EstimatedSize", kilobytes),
        ] {
            set(name, REG_DWORD, (&raw const value).cast(), 4)?;
        }
        Ok(())
    }

    struct Running {
        id: u32,
        path: PathBuf,
    }

    fn name_of(path: &Path) -> String {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase()
    }

    /// Programs of this user, with the file each runs from.
    fn running() -> Vec<Running> {
        let mut found = Vec::new();
        // SAFETY: a snapshot owned here, and buffers of the lengths given.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return found;
            }
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut more = Process32FirstW(snapshot, &mut entry) != 0;
            while more {
                let id = entry.th32ProcessID;
                let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
                if !process.is_null() {
                    let mut path = vec![0_u16; 32768];
                    let mut length = path.len() as u32;
                    if QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length) != 0 {
                        found.push(Running {
                            id,
                            path: String::from_utf16_lossy(&path[..length as usize]).into(),
                        });
                    }
                    CloseHandle(process);
                }
                more = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
        }
        found
    }

    fn inside(folder: &Path, path: &Path) -> bool {
        let path = path.canonicalize().unwrap_or_else(|_| path.into());
        path.starts_with(folder)
    }

    fn end(id: u32) {
        // SAFETY: a handle opened and closed here.
        unsafe {
            let process: HANDLE = OpenProcess(PROCESS_TERMINATE, 0, id);
            if !process.is_null() {
                TerminateProcess(process, 1);
                CloseHandle(process);
            }
        }
    }

    /// The clean stop: Ctrl+C in the program's own console.
    fn ask_to_stop(id: u32) {
        // SAFETY: this program has no console of its own; while it is attached
        // to the other one it ignores the Ctrl+C itself.
        unsafe {
            FreeConsole();
            if AttachConsole(id) == 0 {
                return;
            }
            SetConsoleCtrlHandler(None, 1);
            GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0);
            std::thread::sleep(Duration::from_millis(200));
            FreeConsole();
            SetConsoleCtrlHandler(None, 0);
        }
    }

    /// Stop what runs from this folder. The tray goes first, as it would start
    /// the program again; it may be the tray of the other product.
    /// Answers whether a tray was ended.
    fn stop(folder: &Path, product: &Product) -> Result<bool> {
        let mut ended_tray = false;
        for tray in running() {
            let beside = tray.path.with_file_name(IDENTITY);
            if name_of(&tray.path) == startup_link::TRAY_EXECUTABLE && beside.is_file() {
                end(tray.id);
                ended_tray = true;
            }
        }
        for program in running() {
            if inside(folder, &program.path) && name_of(&program.path) == product.executable {
                ask_to_stop(program.id);
            }
        }
        let started = Instant::now();
        loop {
            let left: Vec<_> = running()
                .into_iter()
                .filter(|program| program.id != std::process::id() && inside(folder, &program.path))
                .collect();
            if left.is_empty() {
                return Ok(ended_tray);
            }
            ensure!(
                started.elapsed() < STOP_GRACE * 2,
                "{} is still running. Close it and try again",
                name_of(&left[0].path)
            );
            if started.elapsed() > STOP_GRACE {
                left.iter().for_each(|program| end(program.id));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// The other product may have lost its tray above: give it one again.
    fn bring_back_trays() {
        for program in running() {
            let name = name_of(&program.path);
            let Some(folder) = program.path.parent() else {
                continue;
            };
            // One that was updated from elsewhere runs from a version folder.
            let folder = &startup_link::installation_folder(folder, &name_of(&program.path));
            let Ok(found) = installed(folder) else {
                continue;
            };
            if name == found.executable && folder.join(startup_link::TRAY_EXECUTABLE).is_file() {
                let _ = super::super::launch_after_install(folder, found);
            }
        }
    }

    /// Whether anything runs from this folder.
    pub(in super::super) fn runs(folder: &Path) -> bool {
        folder.canonicalize().is_ok_and(|folder| {
            running()
                .iter()
                .any(|program| program.id != std::process::id() && inside(&folder, &program.path))
        })
    }

    /// An eef that setup closed so that it can replace it.
    pub(in super::super) struct Closed {
        ended_tray: bool,
    }

    impl Closed {
        /// None when nothing ran.
        pub(in super::super) fn close(folder: &Path, product: &Product) -> Result<Option<Self>> {
            if !runs(folder) {
                return Ok(None);
            }
            let ended_tray = stop(&folder.canonicalize()?, product)?;
            Ok(Some(Self { ended_tray }))
        }

        pub(in super::super) fn bring_back_trays(self) {
            if self.ended_tray {
                bring_back_trays();
            }
        }
    }

    /// Wait until the first copy, which lies in the folder, has ended.
    fn run_from_a_copy(folder: &Path, options: &Options) -> Result<()> {
        let copy = tempfile::Builder::new()
            .prefix("eef-uninstall-")
            .tempdir()?
            .keep()
            .join(EXECUTABLE);
        fs::copy(std::env::current_exe()?, &copy).context("Prepare the uninstaller")?;
        let mut command = Command::new(&copy);
        command
            .args(["--uninstall", "--install-dir"])
            .arg(folder)
            .current_dir(std::env::temp_dir())
            .creation_flags(CREATE_NO_WINDOW);
        if options.quiet {
            command.arg("--quiet");
        }
        if options.delete_data {
            command.arg("--delete-data");
        }
        command.spawn().context("Start the uninstaller")?;
        Ok(())
    }

    fn gigabytes(bytes: u64) -> String {
        match bytes {
            0..1_000_000_000 => format!("{} MB", bytes.div_ceil(1_000_000)),
            _ => format!("{:.1} GB", bytes as f64 / 1e9),
        }
    }

    pub(in super::super) fn run(options: Options) -> Result<()> {
        if let Some(version) = &options.list {
            let program = std::env::current_exe()?;
            let folder = program.parent().context("No folder")?;
            let folder = firewall::full_name(folder);
            return add(&folder, installed(&folder)?, version);
        }
        let here = std::env::current_exe()?.canonicalize()?;
        let folder = match &options.install_dir {
            Some(folder) => super::super::absolute(folder.clone())?,
            None => here.parent().context("No folder")?.to_path_buf(),
        };
        let folder = folder
            .canonicalize()
            .context("The folder of eef is not there")?;
        let product = installed(&folder)?;
        if here.starts_with(&folder) {
            return run_from_a_copy(&firewall::full_name(&folder), &options);
        }
        let place = firewall::full_name(&folder);
        let mut delete_data = options.delete_data;
        if !options.quiet {
            if !ask_yes_no(
                "Uninstall eef",
                &format!("Remove the {} from this PC?", product.display),
            ) {
                return Ok(());
            }
            delete_data = super::super::ask_no_yes(
                "Uninstall eef",
                &format!(
                    "Also delete its settings, models, modules and everything they remember, such as what eve knows?\n\nThis cannot be undone.\n\nWith No, up to {} stay in {}, and installing it again brings everything back.",
                    gigabytes(size_of(&folder)),
                    place.display()
                ),
            );
        }
        // The rule names a program that will be gone; Windows asks for it.
        // Without approval it stays, and lets nothing through.
        if !options.quiet || firewall::may_change() {
            let _ = firewall::change(&place, product, firewall::Change::Remove, false);
        }
        let ended_tray = stop(&folder, product)?;
        let update = super::super::lock_folder(&folder)?;
        let in_use = package_use::for_setup(&folder)?;
        ensure!(
            transaction::pending_role(&folder)?.is_none(),
            "An earlier setup did not finish. Run the installer once more, then uninstall"
        );
        let entries = startup_link::user_entries(product.role)?;
        for link in [
            entries.startup,
            entries.menu,
            startup_path(product)?,
            app_shortcut_path(product)?,
        ] {
            remove_file(&link)?;
            if link.parent().is_some_and(|parent| parent.ends_with("eef")) {
                let _ = fs::remove_dir(link.parent().expect("a menu folder"));
            }
        }
        remove_program(&folder, product)?;
        if delete_data {
            let sandboxes = sandboxes(&folder);
            remove_data(&folder, product)?;
            for name in sandboxes {
                // SAFETY: a terminated name. One that is not there is as good.
                unsafe { DeleteAppContainerProfile(wide(&name).as_ptr()) };
            }
        }
        drop(in_use);
        drop(update);
        let left = finish(&folder)?;
        if !listed_elsewhere(&folder, product) {
            let other = if product.directory == "eefn" {
                "eef"
            } else {
                "eefn"
            };
            let other = super::super::product(other)?;
            let alone = !listed_folder(other).is_some_and(|folder| installed(&folder).is_ok());
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                // The program is gone already; this never makes that a failure.
                let _ = remove_beside(Path::new(&local), product, delete_data && alone);
            }
            // Last: when it is no longer listed, it is done.
            // SAFETY: a terminated name. A missing key is as good.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key(product).as_ptr()) };
        }
        if ended_tray {
            bring_back_trays();
        }
        if !options.quiet {
            show_info(&match (left, delete_data) {
                (0, _) => format!("The {} is removed.", product.display),
                (_, false) => format!(
                    "The {} is removed. Your settings and data are still in\n{}",
                    product.display,
                    place.display()
                ),
                _ => format!(
                    "The {} is removed. Files that are not from eef were left in\n{}",
                    product.display,
                    place.display()
                ),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(folder: &Path, name: &str) {
        let path = folder.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, name).unwrap();
    }

    fn node(folder: &Path) {
        let listed = [
            "bundle.json",
            "config.json",
            "eefn.exe",
            "python\\lib\\a.py",
            "LICENSE",
        ];
        for name in listed {
            put(folder, &name.replace('\\', "/"));
        }
        fs::write(
            folder.join(IDENTITY),
            b"\xef\xbb\xbf{\"name\":\"eefn\",\"version\":\"1.0.0\"}",
        )
        .unwrap();
        let listed = listed.map(|path| serde_json::json!({"path": path, "bytes": 1}));
        fs::write(folder.join(INVENTORY), serde_json::to_vec(&listed).unwrap()).unwrap();
        for name in [
            "versions/1.0.1/eefn.exe",
            "current.txt",
            "previous.txt",
            "provenance.json",
            EXECUTABLE,
            ".update.lock",
            ".package-use.lock",
        ] {
            put(folder, name);
        }
    }

    const DATA: [&str; 7] = [
        "config.json.bak",
        "models/a.gguf",
        "modules/eepyfishy.eve/1.0.0/module.json",
        "module-data/eepyfishy.eve/shared.db",
        "python/kept.txt",
        "recovery.key",
        "notification-settings.json",
    ];

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn removing_the_program_keeps_settings_models_and_memories() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path();
        node(folder);
        DATA.iter().for_each(|name| put(folder, name));
        put(folder, "my holiday.txt");
        let product = installed(folder).unwrap();
        remove_program(folder, product).unwrap();
        // Until the end it still says what it was, so it can be tried again.
        assert_eq!(installed(folder).unwrap().directory, "eefn");
        assert_eq!(finish(folder).unwrap(), 9);
        for name in DATA.iter().chain(&["config.json", "my holiday.txt"]) {
            assert!(folder.join(name).is_file(), "{name}");
        }
        for name in ["eefn.exe", "LICENSE", "versions", "python/lib", EXECUTABLE] {
            assert!(!folder.join(name).exists(), "{name}");
        }
        assert!(installed(folder).is_err());
    }

    /// A file that eefn starts to keep beside its settings goes too.
    #[test]
    fn every_file_eefn_names_is_known_here() {
        let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../eefn/src");
        let eefn = super::super::product("eefn").unwrap();
        let mut found = 0;
        for entry in fs::read_dir(sources).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|kind| kind != "rs") {
                continue;
            }
            for line in fs::read_to_string(&path).unwrap().lines() {
                let named = line
                    .split_once("const FILE: &str = \"")
                    .and_then(|(_, rest)| rest.split_once('"'));
                if let Some((name, _)) = named {
                    assert!(is_data(eefn, name, false), "{name} of {}", path.display());
                    found += 1;
                }
            }
        }
        assert!(found >= 10, "only {found} names found");
    }

    #[test]
    fn deleting_everything_leaves_what_is_not_from_eef() {
        for (extra, left) in [
            (None, 0),
            (Some("my holiday.txt"), 1),
            (Some("photos/a.jpg"), 1),
        ] {
            let root = tempfile::tempdir().unwrap();
            let folder = &root.path().join("eefn");
            node(folder);
            DATA.iter().for_each(|name| put(folder, name));
            extra.into_iter().for_each(|name| put(folder, name));
            let product = installed(folder).unwrap();
            remove_program(folder, product).unwrap();
            remove_data(folder, product).unwrap();
            assert_eq!(finish(folder).unwrap(), left, "{extra:?}");
            assert_eq!(folder.exists(), left > 0);
            if let Some(extra) = extra {
                assert!(folder.join(extra).is_file());
                assert_eq!(names(folder).len(), 1);
            }
        }
    }

    #[test]
    fn what_eef_keeps_beside_its_folders_goes_with_the_program_that_wrote_it() {
        let root = tempfile::tempdir().unwrap();
        let local = root.path();
        let files = [
            "eef Connection/local-eef.json",
            "eef Connection/local-eefn.json",
            "eef Connection/owner-eef.json",
            "eef-tray/logs/tray.log",
            "eef-tray/logs/my notes.txt",
        ];
        files.iter().for_each(|name| put(local, name));
        let left = || files.map(|name| local.join(name).exists());
        let product = |name| super::super::product(name).unwrap();
        remove_beside(local, product("eef"), false).unwrap();
        assert_eq!(left(), [false, true, false, true, true]);
        remove_beside(local, product("eefn"), true).unwrap();
        assert_eq!(left(), [false, false, false, false, true]);
        assert!(!local.join("eef Connection").exists());
        // Nothing there is fine too.
        fs::remove_dir_all(local.join("eef-tray")).unwrap();
        remove_beside(local, product("eefn"), true).unwrap();
    }

    #[test]
    fn a_modules_sandbox_is_named_as_eefn_names_it() {
        let root = tempfile::tempdir().unwrap();
        put(root.path(), "modules/someone.memory/1.0.0/module.json");
        put(root.path(), "module-data/someone.memory/shared.db");
        put(root.path(), "module-data/someone.gone/shared.db");
        let names = sandboxes(root.path());
        assert_eq!(names.len(), 2);
        assert!(
            names.contains("eef.module.d3b74cee01e19fd8e3b76be44ada48a30926c4e2"),
            "{names:?}"
        );
    }

    #[test]
    fn a_folder_that_is_not_eef_or_a_bad_list_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path();
        put(folder, "eefn.exe");
        assert!(installed(folder).is_err());
        node(folder);
        let product = installed(folder).unwrap();
        for bad in ["../outside.txt", "C:/outside.txt", "/outside.txt", ""] {
            let listed = serde_json::json!([{"path": "eefn.exe"}, {"path": bad}]);
            fs::write(folder.join(INVENTORY), listed.to_string()).unwrap();
            assert!(remove_program(folder, product).is_err(), "{bad}");
            assert!(folder.join("eefn.exe").is_file());
        }
    }

    #[test]
    fn links_out_of_the_folder_are_not_followed() {
        let root = tempfile::tempdir().unwrap();
        let (folder, outside) = (&root.path().join("eefn"), &root.path().join("outside"));
        node(folder);
        put(outside, "lib/a.py");
        put(outside, "b.gguf");
        fs::remove_dir_all(folder.join("python")).unwrap();
        for name in ["python", "models"] {
            #[cfg(unix)]
            std::os::unix::fs::symlink(outside, folder.join(name)).unwrap();
            // A junction needs no special right on Windows.
            #[cfg(windows)]
            assert!(
                std::process::Command::new("cmd")
                    .args(["/c", "mklink", "/J"])
                    .arg(folder.join(name))
                    .arg(outside)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let product = installed(folder).unwrap();
        remove_program(folder, product).unwrap();
        assert!(outside.join("lib/a.py").is_file());
        #[cfg(windows)]
        {
            remove_data(folder, product).unwrap();
            assert_eq!(finish(folder).unwrap(), 0);
        }
        assert!(outside.join("lib/a.py").is_file() && outside.join("b.gguf").is_file());
    }
}
