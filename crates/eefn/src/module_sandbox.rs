//! The locked-down place a sandboxed module's program runs in
//! (docs/MODULE-SANDBOX.md).
//!
//! On Windows it is an AppContainer: an identity of its own for each module.
//! Windows gives that identity nothing of this account's, so the program
//! reads only what `prepare` opened for it, and has no network, no programs
//! of its own to start, and a desktop of its own, away from the person's.
//!
//! eefn cannot start such a program through the standard library, so it
//! starts itself with `ARGUMENT`; that small launcher starts the program and
//! passes on its output and exit code. Both are in one job, which ends them
//! together.
use anyhow::{Result, bail};
use std::ffi::{OsStr, OsString};
use std::path::Path;
use tokio::process::Command;

/// The first argument that turns eefn into the launcher.
pub const ARGUMENT: &str = "--module-sandbox";
/// What every module may be let into: runtimes they share, such as Python.
const SHARED_RUNTIME: &str = "eef.module.runtime";
/// The launcher and the module's program.
pub(crate) const PROCESSES: u32 = 2;
/// The launcher's exit code when the program could not be started.
const NOT_STARTED: i32 = 125;

/// How a program gets going in the sandbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// Closed from its first moment.
    Closed,
    /// Python loads only when it can read Windows' settings, which hold the
    /// person's as well. Its first thread may do that until it gives it up;
    /// `eef_plugin_host.py` does so before it reads the plugin.
    Python,
}
impl Start {
    fn name(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Python => "python",
        }
    }
}
/// Set for a program that has something to give up.
const GIVE_UP: &str = "EEF_SANDBOX_GIVE_UP";

/// Whether this PC has the sandbox. Without it a sandboxed module does not
/// run: it is never run unprotected instead.
pub fn available() -> bool {
    cfg!(windows)
}

/// The name Windows knows a module's identity by, at most 64 characters.
fn identity(module: &str) -> String {
    use sha2::Digest;
    let digest = format!("{:x}", sha2::Sha256::digest(module.as_bytes()));
    format!("eef.module.{}", &digest[..40])
}

/// Let the module read `read` and change `write`; nothing else is opened.
/// Both stay open to it for as long as they exist.
pub fn prepare(module: &str, read: &[&Path], write: &[&Path]) -> Result<()> {
    #[cfg(windows)]
    {
        windows::register(module, &identity(module))?;
        let sid = windows::Identity::new(&identity(module))?;
        for path in read {
            windows::allow(path, &sid, windows::READ)?;
        }
        for path in write {
            windows::allow(path, &sid, windows::CHANGE)?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (module, read, write);
        bail!("sandboxed modules need Windows")
    }
}

/// Remove what Windows keeps for a module that is gone. While its program
/// still runs, or when nothing was kept, nothing happens.
pub fn forget(module: &str) {
    #[cfg(windows)]
    windows::unregister(&identity(module));
    #[cfg(not(windows))]
    let _ = module;
}

/// Let every sandboxed module read a runtime they share.
pub fn prepare_runtime(folder: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        windows::allow(
            folder,
            &windows::Identity::capability(SHARED_RUNTIME)?,
            windows::READ,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (folder, SHARED_RUNTIME);
        bail!("sandboxed modules need Windows")
    }
}

/// A command that runs `program` as `module`. It gets none of eefn's
/// environment: only what Windows programs need, with `folder` as the place
/// for temporary and personal files. Start it with
/// `process_lifetime::spawn_sandboxed`.
pub fn command(module: &str, start: Start, program: &Path, folder: &Path) -> Result<Command> {
    if !available() {
        bail!("sandboxed modules need Windows")
    }
    #[cfg(not(all(test, windows)))]
    let arguments = [ARGUMENT];
    // The test program stands in for eefn.
    #[cfg(all(test, windows))]
    let arguments = tests::breakout::launcher_arguments(true);
    Ok(command_with(
        &std::env::current_exe()?,
        &arguments,
        module,
        start,
        program,
        folder,
    ))
}

fn command_with(
    launcher: &Path,
    arguments: &[&str],
    module: &str,
    start: Start,
    program: &Path,
    folder: &Path,
) -> Command {
    let mut command = Command::new(launcher);
    command
        .args(arguments)
        .arg(identity(module))
        .arg(start.name())
        .arg(program)
        .current_dir(folder)
        .env_clear();
    for name in [
        "SystemRoot",
        "SystemDrive",
        "windir",
        "NUMBER_OF_PROCESSORS",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("PATH", Path::new(&root).join("System32"));
    }
    for name in ["TEMP", "TMP", "APPDATA", "LOCALAPPDATA", "USERPROFILE"] {
        command.env(name, folder);
    }
    if start == Start::Python {
        command.env(GIVE_UP, "1");
    }
    command
}

/// The launcher. Returns the exit code when these are its arguments.
pub fn launcher(arguments: impl IntoIterator<Item = OsString>) -> Option<i32> {
    let mut arguments = arguments.into_iter().skip(1);
    if arguments.next().as_deref() != Some(OsStr::new(ARGUMENT)) {
        return None;
    }
    Some(run_launcher(arguments, true))
}

/// `strict` also closes what Windows opens to every packaged app; only tests
/// compare without it.
fn run_launcher(mut arguments: impl Iterator<Item = OsString>, strict: bool) -> i32 {
    let (Some(identity), Some(start), Some(program)) =
        (arguments.next(), arguments.next(), arguments.next())
    else {
        return NOT_STARTED;
    };
    let start = if start == Start::Python.name() {
        Start::Python
    } else {
        Start::Closed
    };
    let arguments = arguments.collect::<Vec<_>>();
    let identity = identity.to_string_lossy();
    match launch(&identity, start, &program, &arguments, strict) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("the module's program could not be started in the sandbox: {error:#}");
            NOT_STARTED
        }
    }
}

#[cfg(not(windows))]
fn launch(_: &str, _: Start, _: &OsStr, _: &[OsString], _: bool) -> Result<i32> {
    bail!("sandboxed modules need Windows")
}
#[cfg(windows)]
use windows::launch;

#[cfg(windows)]
mod windows {
    use super::*;
    use anyhow::Context;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GENERIC_ALL, HANDLE, HANDLE_FLAG_INHERIT,
        INVALID_HANDLE_VALUE, LocalFree, SetHandleInformation, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, NO_MULTIPLE_TRUSTEE,
        SDDL_REVISION_1, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID,
        TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
    };
    use windows_sys::Win32::Security::Isolation::{
        CreateAppContainerProfile, DeleteAppContainerProfile,
        DeriveAppContainerSidFromAppContainerName,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION,
        DeriveCapabilitySidsFromName, DuplicateTokenEx, EqualSid, FreeSid, GetAce,
        INHERIT_ONLY_ACE, LABEL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT, SecurityImpersonation, SetUserObjectSecurity,
        TOKEN_ALL_ACCESS, TOKEN_IMPERSONATE, TOKEN_QUERY, TokenImpersonation,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ,
        FILE_GENERIC_WRITE,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::System::StationsAndDesktops::{
        CreateDesktopW, CreateWindowStationW, GetProcessWindowStation, GetUserObjectInformationW,
        SetProcessWindowStation, UOI_NAME,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_SUSPENDED, CreateProcessW, DETACHED_PROCESS, DeleteProcThreadAttributeList,
        EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess, INFINITE,
        InitializeProcThreadAttributeList, OpenProcessToken,
        PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY,
        PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, ResumeThread,
        STARTF_USESTDHANDLES, STARTUPINFOEXW, SetThreadToken, TerminateProcess,
        UpdateProcThreadAttribute, WaitForSingleObject,
    };

    use windows_sys::Win32::System::SystemServices::SE_GROUP_ENABLED;
    use windows_sys::Win32::System::WindowsProgramming::PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT;

    pub const READ: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
    pub const CHANGE: u32 = READ | FILE_GENERIC_WRITE | DELETE;
    /// PROCESS_CREATION_CHILD_PROCESS_RESTRICTED.
    static NO_CHILD_PROCESSES: [u32; 1] = [1];
    static NOT_AS_EVERY_APP: [u32; 1] = [PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT];
    /// ACCESS_ALLOWED_ACE_TYPE.
    const ALLOWED: u8 = 0;

    fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain([0]).collect()
    }
    fn last_error(operation: &'static str) -> anyhow::Error {
        anyhow::Error::from(std::io::Error::last_os_error()).context(operation)
    }

    /// Windows starts programs only as identities it has on record. With the
    /// record comes a small folder and registry branch of the module's own.
    pub fn register(module: &str, name: &str) -> Result<()> {
        let (name, title) = (wide(name), wide(format!("eef module {module}")));
        let mut sid: PSID = null_mut();
        // SAFETY: terminated strings, no permissions, and an output freed
        // by the wrapper when Windows set it.
        let result = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                title.as_ptr(),
                title.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if !sid.is_null() {
            drop(Sid(sid));
        }
        // HRESULT_FROM_WIN32.
        if result < 0 && result as u32 != 0x8007_0000 | ERROR_ALREADY_EXISTS {
            bail!("Windows did not record the sandbox identity ({result:#x})")
        }
        Ok(())
    }
    pub fn unregister(name: &str) {
        // SAFETY: a terminated string.
        unsafe { DeleteAppContainerProfile(wide(name).as_ptr()) };
    }

    /// Windows points the program's TEMP and LOCALAPPDATA below the
    /// launcher's LOCALAPPDATA, but makes no folders there.
    fn personal_folders(name: &str) -> Result<()> {
        let Some(mut folder) = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from)
        else {
            return Ok(());
        };
        for part in ["Packages", name, "AC", "Temp"] {
            folder.push(part);
            // The module can change this folder: follow no link it left.
            match std::fs::symlink_metadata(&folder) {
                Ok(found)
                    if !found.is_dir()
                        || found.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 =>
                {
                    bail!("{} is not a folder", folder.display())
                }
                Ok(_) => {}
                Err(_) => std::fs::create_dir(&folder)
                    .with_context(|| format!("make {}", folder.display()))?,
            }
        }
        Ok(())
    }

    /// A module's identity; Windows derives the same one from the same name.
    pub enum Identity {
        Module(Sid),
        Permission(Local),
    }
    pub struct Sid(PSID);
    impl Identity {
        pub fn new(name: &str) -> Result<Self> {
            let name = wide(name);
            let mut sid: PSID = null_mut();
            // SAFETY: a terminated string and an output the wrapper frees.
            let result =
                unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid) };
            if result < 0 || sid.is_null() {
                bail!("Windows gave no sandbox identity ({result:#x})")
            }
            Ok(Self::Module(Sid(sid)))
        }
        /// The identity of a permission named `name`.
        pub fn capability(name: &str) -> Result<Self> {
            let name = wide(name);
            let (mut groups, mut sids) = (null_mut(), null_mut());
            let (mut group_count, mut count) = (0, 0);
            // SAFETY: a terminated string; Windows allocates both lists and
            // each SID in them, all freed here or by the wrapper.
            unsafe {
                if DeriveCapabilitySidsFromName(
                    name.as_ptr(),
                    &mut groups,
                    &mut group_count,
                    &mut sids,
                    &mut count,
                ) == 0
                {
                    return Err(last_error("name the shared runtime"));
                }
                let (groups, sids) = (Local(groups.cast()), Local(sids.cast()));
                let _groups = (0..group_count as usize)
                    .map(|i| Local(*groups.0.cast::<PSID>().add(i)))
                    .collect::<Vec<_>>();
                let mut sids = (0..count as usize)
                    .map(|i| Local(*sids.0.cast::<PSID>().add(i)))
                    .collect::<Vec<_>>();
                if sids.len() != 1 {
                    bail!("Windows named the shared runtime in an unknown way")
                }
                Ok(Self::Permission(sids.remove(0)))
            }
        }
        fn sid(&self) -> PSID {
            match self {
                Self::Module(sid) => sid.0,
                Self::Permission(sid) => sid.0,
            }
        }
        fn text(&self) -> Result<String> {
            let mut text = null_mut();
            // SAFETY: a live SID; the returned string is freed below.
            if unsafe { ConvertSidToStringSidW(self.sid(), &mut text) } == 0 {
                return Err(last_error("read the sandbox identity"));
            }
            // SAFETY: Windows returned a terminated string.
            let value = unsafe {
                let length = (0..).take_while(|i| *text.add(*i) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
            };
            // SAFETY: allocated by ConvertSidToStringSidW, used no more.
            unsafe { LocalFree(text.cast()) };
            Ok(value)
        }
    }
    impl Drop for Sid {
        fn drop(&mut self) {
            // SAFETY: the SID is ours and used no more.
            unsafe { FreeSid(self.0) };
        }
    }

    /// Something Windows allocated with LocalAlloc.
    pub struct Local(*mut core::ffi::c_void);
    impl Drop for Local {
        fn drop(&mut self) {
            // SAFETY: allocated by Windows for us, used no more.
            unsafe { LocalFree(self.0) };
        }
    }

    /// Give `identity` `rights` on a file or folder and all in it, once.
    pub fn allow(path: &Path, identity: &Identity, rights: u32) -> Result<()> {
        let kind = std::fs::symlink_metadata(path)
            .with_context(|| format!("{} is missing", path.display()))?;
        // A link would open whatever it points to.
        if kind.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            bail!("{} is a link, so it was not opened", path.display())
        }
        let inherit = if kind.is_dir() {
            SUB_CONTAINERS_AND_OBJECTS_INHERIT
        } else {
            0
        };
        let name = wide(path);
        let mut current: *mut ACL = null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: a terminated path and outputs that live as long as
        // `descriptor`, which is freed below.
        let status = unsafe {
            GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut current,
                null_mut(),
                &mut descriptor,
            )
        };
        let failed = |status: u32, operation: &'static str| {
            anyhow::Error::from(std::io::Error::from_raw_os_error(status as i32))
                .context(operation)
                .context(path.display().to_string())
        };
        if status != ERROR_SUCCESS {
            return Err(failed(status, "read who may use it"));
        }
        let _descriptor = Local(descriptor);
        // SAFETY: the list just read, valid while `_descriptor` lives.
        if unsafe { allows(current, identity, rights, inherit) } {
            return Ok(());
        }
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: rights,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: inherit,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_UNKNOWN,
                ptstrName: identity.sid().cast(),
            },
        };
        let mut changed: *mut ACL = null_mut();
        // SAFETY: one initialized entry, the list read above, an output freed
        // below.
        let status = unsafe { SetEntriesInAclW(1, &entry, current, &mut changed) };
        if status != ERROR_SUCCESS {
            return Err(failed(status, "add the module"));
        }
        let _changed = Local(changed.cast());
        // SAFETY: a terminated path and the live list; nothing else is set.
        let status = unsafe {
            SetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                changed,
                null(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(failed(status, "open it to the module"));
        }
        Ok(())
    }

    /// Whether `list` already gives `identity` these rights.
    unsafe fn allows(list: *const ACL, identity: &Identity, rights: u32, inherit: u32) -> bool {
        if list.is_null() {
            return false;
        }
        // SAFETY: the caller passes a valid list; GetAce bounds each index,
        // and only allow entries, which hold a SID, are read as such.
        unsafe {
            (0..u32::from((*list).AceCount)).any(|index| {
                let mut entry = null_mut();
                if GetAce(list, index, &mut entry) == 0 {
                    return false;
                }
                let header = &*entry.cast::<ACE_HEADER>();
                let flags = u32::from(header.AceFlags);
                if header.AceType != ALLOWED
                    || flags & INHERIT_ONLY_ACE != 0
                    || flags & inherit != inherit
                {
                    return false;
                }
                let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
                (*entry).Mask & rights == rights
                    && EqualSid((&raw mut (*entry).SidStart).cast(), identity.sid()) != 0
            })
        }
    }

    fn descriptor(text: &str) -> Result<Local> {
        let text = wide(text);
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: a terminated string and an output the wrapper frees.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(last_error("describe the sandbox's desktop"));
        }
        Ok(Local(descriptor))
    }

    fn object_name(object: HANDLE) -> Result<String> {
        let mut name = [0u16; 256];
        // SAFETY: a live object and a buffer of the given size in bytes.
        if unsafe {
            GetUserObjectInformationW(
                object,
                UOI_NAME,
                name.as_mut_ptr().cast(),
                size_of_val(&name) as u32,
                null_mut(),
            )
        } == 0
        {
            return Err(last_error("name the sandbox's desktop"));
        }
        let length = name.iter().position(|c| *c == 0).unwrap_or(name.len());
        Ok(String::from_utf16_lossy(&name[..length]))
    }

    /// An empty desktop away from the person's, so the program sees neither
    /// their screen nor their keys nor their clipboard. It lasts as long as
    /// the launcher, which keeps it open.
    fn empty_desktop(identity: &Identity) -> Result<String> {
        // The label lets a sandboxed program use it at all. Rights: read its
        // attributes, look up desktops and use global atoms, but neither the
        // clipboard nor new desktops.
        let shared = descriptor(
            "D:(A;;GA;;;OW)(A;;GA;;;SY)(A;;0x20123;;;AC)(A;;0x20123;;;S-1-15-2-2)S:(ML;;NW;;;LW)",
        )?;
        let attributes = |descriptor: &Local| SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        // SAFETY: a terminated or null name and live attributes. Without a
        // name Windows opens the one station of this sign-in for background
        // programs. The handles stay open until the launcher exits.
        unsafe {
            let own = GetProcessWindowStation();
            let station = CreateWindowStationW(null(), 0, GENERIC_ALL, &attributes(&shared));
            if station.is_null() {
                return Err(last_error("make the sandbox's window station"));
            }
            // It may have been made earlier, by something else.
            let which = DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION;
            if SetUserObjectSecurity(station, &which, shared.0) == 0 {
                return Err(last_error("open the sandbox's window station"));
            }
            if SetProcessWindowStation(station) == 0 {
                return Err(last_error("use the sandbox's window station"));
            }
            // Rights: windows and menus of its own, no hooks, no switching.
            let only = descriptor(&format!(
                "D:(A;;GA;;;OW)(A;;GA;;;SY)(A;;0x20087;;;{})S:(ML;;NW;;;LW)",
                identity.text()?
            ))?;
            let name = format!("eef-{}", std::process::id());
            let desktop = CreateDesktopW(
                wide(&name).as_ptr(),
                null(),
                null(),
                0,
                GENERIC_ALL,
                &attributes(&only),
            );
            let failed = desktop
                .is_null()
                .then(|| last_error("make the sandbox's desktop"));
            SetProcessWindowStation(own);
            if let Some(error) = failed {
                return Err(error);
            }
            Ok(format!("{}\\{name}", object_name(station)?))
        }
    }

    struct Attributes(Vec<usize>);
    impl Attributes {
        fn new(count: u32) -> Result<Self> {
            let mut bytes = 0;
            // SAFETY: asks for the size only.
            unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut bytes) };
            let mut list = Self(vec![0; bytes.div_ceil(size_of::<usize>())]);
            // SAFETY: an aligned buffer of the size Windows asked for.
            if unsafe { InitializeProcThreadAttributeList(list.raw(), count, 0, &mut bytes) } == 0 {
                return Err(last_error("prepare the sandbox"));
            }
            Ok(list)
        }
        fn raw(&mut self) -> *mut core::ffi::c_void {
            self.0.as_mut_ptr().cast()
        }
        /// `value` must outlive the list.
        unsafe fn set<T>(&mut self, attribute: u32, value: &[T]) -> Result<()> {
            // SAFETY: an initialized list with room; the caller keeps `value`.
            if unsafe {
                UpdateProcThreadAttribute(
                    self.raw(),
                    0,
                    attribute as usize,
                    value.as_ptr().cast(),
                    size_of_val(value),
                    null_mut(),
                    null(),
                )
            } == 0
            {
                return Err(last_error("set up the sandbox"));
            }
            Ok(())
        }
    }
    impl Drop for Attributes {
        fn drop(&mut self) {
            // SAFETY: initialized in `new`.
            unsafe { DeleteProcThreadAttributeList(self.raw()) };
        }
    }

    pub fn launch(
        name: &str,
        start: Start,
        program: &OsStr,
        arguments: &[OsString],
        strict: bool,
    ) -> Result<i32> {
        let identity = Identity::new(name)?;
        personal_folders(name)?;
        let desktop = empty_desktop(&identity)?;
        let mut desktop = wide(desktop);
        // SAFETY: reads this process's own handles.
        let streams = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
            .map(|which| unsafe { GetStdHandle(which) });
        // Only these are passed on, whatever else the launcher was given.
        let mut passed: Vec<HANDLE> = Vec::new();
        for stream in streams {
            if !stream.is_null() && stream != INVALID_HANDLE_VALUE && !passed.contains(&stream) {
                // SAFETY: a live handle of this process.
                if unsafe { SetHandleInformation(stream, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) }
                    == 0
                {
                    return Err(last_error("pass on the program's output"));
                }
                passed.push(stream);
            }
        }
        // No network of any kind; only the runtimes modules share.
        let runtime = Identity::capability(SHARED_RUNTIME)?;
        let mut capabilities = [SID_AND_ATTRIBUTES {
            Sid: runtime.sid(),
            Attributes: SE_GROUP_ENABLED as u32,
        }];
        let security = [SECURITY_CAPABILITIES {
            AppContainerSid: identity.sid(),
            Capabilities: capabilities.as_mut_ptr(),
            CapabilityCount: capabilities.len() as u32,
            Reserved: 0,
        }];
        let mut attributes = Attributes::new(4)?;
        // SAFETY: each value lives until after CreateProcessW.
        unsafe {
            attributes.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &security)?;
            attributes.set(
                PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,
                &NO_CHILD_PROCESSES,
            )?;
            if strict {
                attributes.set(
                    PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY,
                    &NOT_AS_EVERY_APP,
                )?;
            }
            if !passed.is_empty() {
                attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &passed)?;
            }
        }
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.lpDesktop = desktop.as_mut_ptr();
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            startup.StartupInfo.hStdInput,
            startup.StartupInfo.hStdOutput,
            startup.StartupInfo.hStdError,
        ] = streams;
        startup.lpAttributeList = attributes.raw();
        let mut line = command_line(program, arguments);
        let mut started = PROCESS_INFORMATION::default();
        // SAFETY: terminated strings, initialized structures and live values
        // behind the attribute list.
        if unsafe {
            CreateProcessW(
                wide(program).as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                i32::from(!passed.is_empty()),
                EXTENDED_STARTUPINFO_PRESENT | DETACHED_PROCESS | CREATE_SUSPENDED,
                null(),
                null(),
                &startup.StartupInfo,
                &mut started,
            )
        } == 0
        {
            return Err(last_error("start the program"));
        }
        // SAFETY: both handles are new and ours.
        let (process, thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(started.hProcess),
                OwnedHandle::from_raw_handle(started.hThread),
            )
        };
        let ready = match start {
            Start::Closed => Ok(()),
            Start::Python => ease_start(&identity, &runtime, &thread),
        };
        // SAFETY: live handles; a program that did not run yet is ended.
        let ready = ready.and_then(|()| unsafe {
            if ResumeThread(thread.as_raw_handle()) == u32::MAX {
                return Err(last_error("let the program run"));
            }
            Ok(())
        });
        if let Err(error) = ready {
            unsafe { TerminateProcess(process.as_raw_handle(), NOT_STARTED as u32) };
            return Err(error);
        }
        let mut code = 0;
        // SAFETY: a live process handle and an output.
        unsafe {
            if WaitForSingleObject(process.as_raw_handle(), INFINITE) != WAIT_OBJECT_0
                || GetExitCodeProcess(process.as_raw_handle(), &mut code) == 0
            {
                return Err(last_error("wait for the program"));
            }
        }
        Ok(code as i32)
    }

    #[link(name = "kernelbase", kind = "raw-dylib")]
    unsafe extern "system" {
        /// Not in windows-sys.
        fn CreateAppContainerToken(
            token: HANDLE,
            capabilities: *const SECURITY_CAPABILITIES,
            made: *mut HANDLE,
        ) -> i32;
    }

    /// Let a program's first thread, which has not run yet, read Windows'
    /// settings until it calls RevertToSelf. It is the same identity with
    /// one permission more; the program and its other threads never have it.
    fn ease_start(identity: &Identity, runtime: &Identity, thread: &OwnedHandle) -> Result<()> {
        let settings = Identity::capability("registryRead")?;
        let mut permissions = [runtime, &settings].map(|permission| SID_AND_ATTRIBUTES {
            Sid: permission.sid(),
            Attributes: SE_GROUP_ENABLED as u32,
        });
        let security = SECURITY_CAPABILITIES {
            AppContainerSid: identity.sid(),
            Capabilities: permissions.as_mut_ptr(),
            CapabilityCount: permissions.len() as u32,
            Reserved: 0,
        };
        // Windows' loader hands it to its helper threads while the program
        // loads, so the program must be able to open it.
        let anyone_here = descriptor(&format!(
            "D:(A;;GA;;;OW)(A;;GA;;;SY)(A;;GA;;;{})S:(ML;;NW;;;LW)",
            identity.text()?
        ))?;
        let open = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: anyone_here.0,
            bInheritHandle: 0,
        };
        // SAFETY: live identities, and outputs that are owned at once.
        unsafe {
            let owned = |handle| OwnedHandle::from_raw_handle(handle);
            let mut own = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut own) == 0 {
                return Err(last_error("read eefn's own identity"));
            }
            let own = owned(own);
            let mut made = null_mut();
            if CreateAppContainerToken(own.as_raw_handle(), &security, &mut made) == 0 {
                return Err(last_error("make the starting identity"));
            }
            let made = owned(made);
            let mut starting = null_mut();
            if DuplicateTokenEx(
                made.as_raw_handle(),
                TOKEN_QUERY | TOKEN_IMPERSONATE,
                &open,
                SecurityImpersonation,
                TokenImpersonation,
                &mut starting,
            ) == 0
            {
                return Err(last_error("copy the starting identity"));
            }
            let starting = owned(starting);
            if SetThreadToken(&thread.as_raw_handle(), starting.as_raw_handle()) == 0 {
                return Err(last_error("hand over the starting identity"));
            }
        }
        Ok(())
    }

    /// One command line that Windows programs split back into these.
    fn command_line(program: &OsStr, arguments: &[OsString]) -> Vec<u16> {
        const QUOTE: u16 = b'"' as u16;
        const SLASH: u16 = b'\\' as u16;
        let mut line = Vec::new();
        for part in std::iter::once(program).chain(arguments.iter().map(OsString::as_os_str)) {
            if !line.is_empty() {
                line.push(b' ' as u16);
            }
            line.push(QUOTE);
            let mut slashes = 0;
            for unit in part.encode_wide() {
                if unit == SLASH {
                    slashes += 1;
                } else {
                    if unit == QUOTE {
                        // Double the backslashes before it, and one for it.
                        line.extend(std::iter::repeat_n(SLASH, slashes + 1));
                    }
                    slashes = 0;
                }
                line.push(unit);
            }
            line.extend(std::iter::repeat_n(SLASH, slashes));
            line.push(QUOTE);
        }
        line.push(0);
        line
    }
}

#[cfg(test)]
#[path = "module_sandbox_tests.rs"]
mod tests;
