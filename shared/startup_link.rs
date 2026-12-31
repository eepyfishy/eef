//! Per-user sign-in and Start menu shortcuts for the eef tray.
//!
//! Since 0.4.1 the installers and the dashboards' startup switch create Windows
//! shell links (`.lnk`) that start the windowless `eef-tray.exe`, which then
//! starts and supervises the installed coordinator and/or eef node without a
//! console window. Earlier releases wrote `.cmd` launchers; those are moved
//! aside (never silently deleted) when a tray shortcut replaces them.
//!
//! The link bytes follow the documented Shell Link Binary File Format
//! (MS-SHLLINK): a header, the target as a shell item ID list, then the working
//! directory, arguments and description as counted UTF-16 strings.
//! <https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-shllink/>

use std::io;
use std::path::{Path, PathBuf};

/// The installation folder of a program that may be running from a version the
/// updater put under `versions`. The settings are in the installation folder;
/// a version folder only has the ones its package began with. An eef that other
/// PCs reach runs a copy from `module-programs`.
pub fn installation_folder(directory: &std::path::Path, executable: &str) -> std::path::PathBuf {
    let versions = directory.ancestors().skip(1).take(2).find(|folder| {
        folder.file_name().is_some_and(|name| {
            name.eq_ignore_ascii_case("versions") || name.eq_ignore_ascii_case("module-programs")
        })
    });
    let root = versions.and_then(std::path::Path::parent);
    match root {
        Some(root) if root.join(executable).is_file() => root.to_path_buf(),
        _ => directory.to_path_buf(),
    }
}

pub const TRAY_EXECUTABLE: &str = "eef-tray.exe";

const LINK_CLSID: [u8; 16] = [
    0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const HAS_LINK_TARGET_ID_LIST: u32 = 0x0000_0001;
const HAS_NAME: u32 = 0x0000_0004;
const HAS_WORKING_DIR: u32 = 0x0000_0010;
const HAS_ARGUMENTS: u32 = 0x0000_0020;
const IS_UNICODE: u32 = 0x0000_0080;
const SW_SHOWNORMAL: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrayRole {
    Coordinator,
    Node,
}

impl TrayRole {
    pub fn from_product(name: &str) -> Option<Self> {
        match name {
            "eef" => Some(Self::Coordinator),
            "eefn" => Some(Self::Node),
            _ => None,
        }
    }

    /// The tray's command-line flag naming this role's installation folder.
    pub fn flag(self) -> &'static str {
        match self {
            Self::Coordinator => "--coordinator",
            Self::Node => "--node",
        }
    }

    pub fn display(self) -> &'static str {
        match self {
            Self::Coordinator => "eef coordinator",
            Self::Node => "eef node",
        }
    }

    /// File name of the `.cmd` sign-in launcher written by 0.4.0 and earlier.
    pub fn legacy_startup_file(self) -> &'static str {
        match self {
            Self::Coordinator => "eef Coordinator.cmd",
            Self::Node => "eef Node.cmd",
        }
    }
}

/// Where this role's shortcuts live under the user's roaming profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entries {
    pub startup: PathBuf,
    pub legacy_startup: PathBuf,
    pub menu: PathBuf,
    pub legacy_menu: PathBuf,
}

pub fn entries(app_data: &Path, role: TrayRole) -> Entries {
    let programs = app_data
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs");
    let startup = programs.join("Startup");
    let menu = programs.join("eef");
    Entries {
        startup: startup.join(format!("{}.lnk", role.display())),
        legacy_startup: startup.join(role.legacy_startup_file()),
        menu: menu.join(format!("{}.lnk", role.display())),
        legacy_menu: menu.join(format!("{}.cmd", role.display())),
    }
}

pub fn user_entries(role: TrayRole) -> io::Result<Entries> {
    let app_data = std::env::var_os("APPDATA")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "APPDATA is unavailable"))?;
    Ok(entries(Path::new(&app_data), role))
}

/// Arguments for a tray shortcut. The folder is quoted for CommandLineToArgvW;
/// a trailing backslash would escape the closing quote, so it is removed.
pub fn tray_arguments(
    role: TrayRole,
    install_dir: &Path,
    open_dashboard: bool,
) -> io::Result<String> {
    let folder = install_dir.to_string_lossy();
    let folder = folder.trim_end_matches(['\\', '/']);
    if folder.is_empty() || folder.contains(['"', '\r', '\n', '\0']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "installation folder cannot be used in a shortcut",
        ));
    }
    let mut arguments = format!("{} \"{folder}\"", role.flag());
    if open_dashboard {
        arguments.push_str(" --open-dashboard");
    }
    Ok(arguments)
}

fn counted(text: &str) -> io::Result<Vec<u8>> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let count = u16::try_from(units.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "shortcut text is too long"))?;
    let mut bytes = Vec::with_capacity(2 + units.len() * 2);
    bytes.extend_from_slice(&count.to_le_bytes());
    for unit in units {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    Ok(bytes)
}

/// Serialize a shell link. `id_list` is the target's absolute item ID list
/// including its two-byte zero terminator, as the shell returns it.
pub fn link_bytes(
    id_list: &[u8],
    working_dir: &str,
    arguments: &str,
    description: &str,
) -> io::Result<Vec<u8>> {
    if id_list.len() < 2 || !id_list.ends_with(&[0, 0]) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "shortcut target list is not terminated",
        ));
    }
    let id_size = u16::try_from(id_list.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "shortcut target is too long"))?;
    let flags = HAS_LINK_TARGET_ID_LIST | HAS_NAME | HAS_WORKING_DIR | HAS_ARGUMENTS | IS_UNICODE;
    let mut bytes = Vec::with_capacity(128 + id_list.len());
    bytes.extend_from_slice(&0x4c_u32.to_le_bytes());
    bytes.extend_from_slice(&LINK_CLSID);
    bytes.extend_from_slice(&flags.to_le_bytes());
    bytes.extend_from_slice(&0_u32.to_le_bytes()); // file attributes
    bytes.extend_from_slice(&[0; 24]); // creation, access and write times
    bytes.extend_from_slice(&0_u32.to_le_bytes()); // target size
    bytes.extend_from_slice(&0_i32.to_le_bytes()); // icon index
    bytes.extend_from_slice(&SW_SHOWNORMAL.to_le_bytes());
    bytes.extend_from_slice(&0_u16.to_le_bytes()); // hot key
    bytes.extend_from_slice(&[0; 10]); // reserved
    debug_assert_eq!(bytes.len(), 0x4c);
    bytes.extend_from_slice(&id_size.to_le_bytes());
    bytes.extend_from_slice(id_list);
    // StringData order is fixed: name, relative path, working dir, arguments.
    bytes.extend(counted(description)?);
    bytes.extend(counted(working_dir)?);
    bytes.extend(counted(arguments)?);
    bytes.extend_from_slice(&0_u32.to_le_bytes()); // terminal extra-data block
    Ok(bytes)
}

/// Resolve an existing target to its shell item ID list.
#[cfg(windows)]
pub fn shell_id_list(target: &Path) -> io::Result<Vec<u8>> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows_sys::Win32::UI::Shell::{ILGetSize, SHParseDisplayName};

    let wide: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut list: *mut ITEMIDLIST = std::ptr::null_mut();
    // SAFETY: valid NUL-terminated input, no bind context and an owned output
    // pointer that is freed with the documented allocator below.
    let result = unsafe {
        SHParseDisplayName(
            wide.as_ptr(),
            std::ptr::null_mut(),
            &mut list,
            0,
            std::ptr::null_mut(),
        )
    };
    if result < 0 || list.is_null() {
        return Err(io::Error::other(format!(
            "Windows could not resolve the shortcut target {} (0x{:08x})",
            target.display(),
            result as u32
        )));
    }
    // SAFETY: the shell returned a valid absolute ID list; ILGetSize includes
    // its terminator, and the copy completes before the list is freed.
    let bytes = unsafe {
        let size = ILGetSize(list) as usize;
        let raw = std::slice::from_raw_parts(list.cast::<u8>(), size);
        let bytes = raw.to_vec();
        CoTaskMemFree(list.cast());
        bytes
    };
    Ok(bytes)
}

/// Bytes of a shortcut that starts the tray for one installed role.
#[cfg(windows)]
pub fn tray_link(role: TrayRole, install_dir: &Path, open_dashboard: bool) -> io::Result<Vec<u8>> {
    let tray = install_dir.join(TRAY_EXECUTABLE);
    let arguments = tray_arguments(role, install_dir, open_dashboard)?;
    let description = if open_dashboard {
        format!("Open {}", role.display())
    } else {
        format!("Start {} in the eef tray", role.display())
    };
    link_bytes(
        &shell_id_list(&tray)?,
        &install_dir.to_string_lossy(),
        &arguments,
        &description,
    )
}

#[cfg(not(windows))]
pub fn tray_link(_: TrayRole, _: &Path, _: bool) -> io::Result<Vec<u8>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "tray shortcuts are only available on Windows",
    ))
}

/// Move an earlier `.cmd` launcher out of the Startup or Start menu folder into
/// `directory`, keeping a copy the owner can restore. Returns the new location.
pub fn retire_legacy(path: &Path, directory: &Path) -> io::Result<Option<PathBuf>> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a regular launcher file", path.display()),
            ));
        }
        Ok(_) => {}
    }
    std::fs::create_dir_all(directory)?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "launcher has no file name"))?
        .to_string_lossy()
        .into_owned();
    let mut destination = directory.join(&name);
    let mut attempt = 1;
    while destination.exists() {
        attempt += 1;
        destination = directory.join(format!("{name}.{attempt}"));
    }
    if std::fs::rename(path, &destination).is_err() {
        std::fs::copy(path, &destination)?;
        std::fs::remove_file(path)?;
    }
    Ok(Some(destination))
}

/// Folder that keeps launchers replaced by the tray.
pub fn replaced_launchers_dir() -> io::Result<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA is unavailable"))?;
    Ok(PathBuf::from(local)
        .join("eef-tray")
        .join("replaced-launchers"))
}

#[cfg(test)]
mod startup_link_tests {
    use super::*;

    fn u16_at(bytes: &[u8], offset: usize) -> u16 {
        u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
    }

    fn u32_at(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    fn counted_at(bytes: &[u8], offset: usize) -> (String, usize) {
        let count = u16_at(bytes, offset) as usize;
        let units: Vec<u16> = (0..count)
            .map(|index| u16_at(bytes, offset + 2 + index * 2))
            .collect();
        (String::from_utf16(&units).unwrap(), offset + 2 + count * 2)
    }

    #[test]
    fn link_layout_matches_the_shell_link_format() {
        let ids = [4, 0, 0xaa, 0xbb, 0, 0];
        let bytes = link_bytes(&ids, r"C:\eefn", r#"--node "C:\eefn""#, "Start ü");
        let bytes = bytes.unwrap();
        assert_eq!(u32_at(&bytes, 0), 0x4c);
        assert_eq!(&bytes[4..20], &LINK_CLSID);
        assert_eq!(
            u32_at(&bytes, 20),
            HAS_LINK_TARGET_ID_LIST | HAS_NAME | HAS_WORKING_DIR | HAS_ARGUMENTS | IS_UNICODE
        );
        assert_eq!(u32_at(&bytes, 60), SW_SHOWNORMAL);
        assert_eq!(u16_at(&bytes, 0x4c) as usize, ids.len());
        assert_eq!(&bytes[0x4e..0x4e + ids.len()], &ids);
        let (name, next) = counted_at(&bytes, 0x4e + ids.len());
        let (working, next) = counted_at(&bytes, next);
        let (arguments, next) = counted_at(&bytes, next);
        assert_eq!(name, "Start ü");
        assert_eq!(working, r"C:\eefn");
        assert_eq!(arguments, r#"--node "C:\eefn""#);
        assert_eq!(&bytes[next..], &[0, 0, 0, 0]);
    }

    #[test]
    fn link_requires_a_terminated_target_list() {
        assert!(link_bytes(&[], "", "", "").is_err());
        assert!(link_bytes(&[4, 0, 1, 2], "", "", "").is_err());
    }

    #[test]
    fn arguments_quote_the_folder_and_drop_a_trailing_separator() {
        let node = tray_arguments(TrayRole::Node, Path::new(r"C:\Users\a b\eefn\"), false);
        assert_eq!(node.unwrap(), r#"--node "C:\Users\a b\eefn""#);
        let menu = tray_arguments(TrayRole::Coordinator, Path::new(r"D:\eef"), true);
        assert_eq!(menu.unwrap(), r#"--coordinator "D:\eef" --open-dashboard"#);
        let quoted = tray_arguments(TrayRole::Node, Path::new("bad\"folder"), false);
        assert!(quoted.is_err());
        let root = tray_arguments(TrayRole::Node, Path::new(r"\"), false);
        assert!(root.is_err());
    }

    #[test]
    fn entries_keep_the_legacy_launcher_names() {
        let entries = entries(Path::new("A"), TrayRole::Node);
        let startup = Path::new("A/Microsoft/Windows/Start Menu/Programs/Startup");
        assert_eq!(entries.startup, startup.join("eef node.lnk"));
        assert_eq!(entries.legacy_startup, startup.join("eef Node.cmd"));
        let menu = Path::new("A/Microsoft/Windows/Start Menu/Programs/eef");
        assert_eq!(entries.menu, menu.join("eef node.lnk"));
        assert_eq!(entries.legacy_menu, menu.join("eef node.cmd"));
        let coordinator = super::entries(Path::new("A"), TrayRole::Coordinator);
        assert_eq!(
            coordinator.legacy_startup,
            startup.join("eef Coordinator.cmd")
        );
        assert_eq!(coordinator.startup, startup.join("eef coordinator.lnk"));
    }

    #[test]
    fn legacy_launchers_are_moved_aside_not_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let launcher = dir.path().join("eef Node.cmd");
        let keep = dir.path().join("kept");
        assert_eq!(retire_legacy(&launcher, &keep).unwrap(), None);
        std::fs::write(&launcher, b"@echo off\r\nold").unwrap();
        let first = retire_legacy(&launcher, &keep).unwrap().unwrap();
        assert!(!launcher.exists());
        assert_eq!(std::fs::read(&first).unwrap(), b"@echo off\r\nold");
        std::fs::write(&launcher, b"second").unwrap();
        let second = retire_legacy(&launcher, &keep).unwrap().unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&second).unwrap(), b"second");
        assert_eq!(std::fs::read(&first).unwrap(), b"@echo off\r\nold");
    }
}
