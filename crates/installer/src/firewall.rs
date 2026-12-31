//! Windows Firewall rules for the installed programs that other PCs connect to.
//! Only on request, only for exact programs, and only on private networks.
//! Windows asks for an administrator once; setup itself never needs one.
use super::Product;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Change {
    Allow,
    Remove,
}

struct Program {
    path: PathBuf,
    protocols: &'static [&'static str],
}

/// The dashboards, the eef node itself and llama.cpp only listen inside this
/// PC, so they get no rule.
fn programs(install_dir: &Path, product: &Product) -> Vec<Program> {
    match product.directory {
        // It runs from the second one (eefn::one_place), whatever its version,
        // and from the first only where that is not possible.
        "eef" => ["eef.exe", "module-programs\\eef\\eef.exe"]
            .map(|path| Program {
                path: install_dir.join(path),
                protocols: &["TCP"],
            })
            .into(),
        _ => vec![Program {
            path: install_dir.join("module-programs\\eef.connect\\eef-connect.exe"),
            protocols: &["UDP"],
        }],
    }
}

/// Windows refuses a rule for a program that is not there yet. eefn puts the
/// connect helper in place at its first start, replacing this empty file.
fn prepare(install_dir: &Path, product: &Product) -> Result<()> {
    if !install_dir.join(product.executable).is_file() {
        bail!("{} is not installed in this folder", product.display)
    }
    for program in programs(install_dir, product) {
        if !program.path.exists() {
            std::fs::create_dir_all(program.path.parent().context("no folder")?)?;
            std::fs::write(&program.path, [])?;
        }
    }
    Ok(())
}

/// The folder's full name: Windows stores that in a rule, not a short `ABCDEF~1`.
pub(super) fn full_name(folder: &Path) -> PathBuf {
    let Ok(full) = std::fs::canonicalize(folder) else {
        return folder.into();
    };
    match full.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(plain) if !plain.starts_with("UNC") => plain.into(),
        _ => folder.into(),
    }
}

fn rule_name(program: &Program) -> String {
    format!(
        "eef network access ({})",
        program
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
    )
}

/// Removing first keeps one rule per program when setup runs again.
fn commands(program: &Program, change: Change) -> Vec<Vec<String>> {
    let name = format!("name={}", rule_name(program));
    let path = format!("program={}", program.path.display());
    let mut all = vec![vec![
        "delete".into(),
        "rule".into(),
        name.clone(),
        path.clone(),
    ]];
    if change == Change::Allow {
        all.extend(program.protocols.iter().map(|protocol| {
            vec![
                "add".into(),
                "rule".into(),
                name.clone(),
                "dir=in".into(),
                "action=allow".into(),
                path.clone(),
                format!("protocol={protocol}"),
                "profile=private".into(),
                "edge=no".into(),
                "enable=yes".into(),
            ]
        }));
    }
    all
}

fn system_directory() -> Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut path = [0_u16; 260];
    let length = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(
            path.as_mut_ptr(),
            path.len() as u32,
        )
    } as usize;
    if length == 0 || length >= path.len() {
        bail!("Windows did not say where its system folder is")
    }
    Ok(std::ffi::OsString::from_wide(&path[..length]).into())
}

fn netsh(arguments: &[String]) -> Result<Output> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new(system_directory()?.join("netsh.exe"))
        .args(["advfirewall", "firewall"])
        .args(arguments)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("Windows Firewall could not be reached")
}

/// netsh prints in the console's old code page, so letters outside ASCII are
/// left out of the comparison.
fn plain(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_graphic)
        .filter(|letter| *letter != '?')
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Looks for the path, which every Windows language prints the same way.
fn has_rule(program: &Program) -> bool {
    let arguments = [
        "show".into(),
        "rule".into(),
        format!("name={}", rule_name(program)),
        "verbose".into(),
    ];
    netsh(&arguments).is_ok_and(|output| {
        output.status.success()
            && plain(&String::from_utf8_lossy(&output.stdout))
                .contains(&plain(&program.path.display().to_string()))
    })
}

fn apply(programs: &[Program], change: Change) -> Result<()> {
    for program in programs {
        for arguments in commands(program, change) {
            let output = netsh(&arguments)?;
            // Deleting a rule that is not there also counts as a failure.
            if arguments[0] == "add" && !output.status.success() {
                bail!(
                    "Windows Firewall refused the rule for {}: {}",
                    program.path.display(),
                    String::from_utf8_lossy(&output.stdout).trim()
                )
            }
        }
        // Some code pages reuse ASCII letters, so only a plain path is certain.
        let certain = program.path.display().to_string().is_ascii();
        if certain && has_rule(program) != (change == Change::Allow) {
            bail!(
                "Windows Firewall did not keep the change for {}",
                program.path.display()
            )
        }
    }
    Ok(())
}

/// Whether the rules can be changed without asking anyone.
pub(super) fn may_change() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

/// `elevated` marks the copy Windows started with approval, which never asks again.
pub(super) fn change(
    install_dir: &Path,
    product: &Product,
    change: Change,
    elevated: bool,
) -> Result<()> {
    let install_dir = &full_name(install_dir);
    let programs = programs(install_dir, product);
    if change == Change::Allow {
        prepare(install_dir, product)?;
    }
    if programs
        .iter()
        .all(|program| has_rule(program) == (change == Change::Allow))
    {
        return Ok(());
    }
    if may_change() {
        return apply(&programs, change);
    }
    if elevated {
        bail!("Windows did not give administrator access")
    }
    ask_windows(install_dir, change)
}

fn ask_windows(install_dir: &Path, change: Change) -> Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, INFINITE, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    let folder = install_dir.display().to_string();
    if folder.contains('"') {
        bail!("the installation folder's name cannot be used in a firewall rule")
    }
    let option = match change {
        Change::Allow => "--allow-firewall",
        Change::Remove => "--remove-firewall",
    };
    // A final backslash would escape the closing quote.
    let arguments = super::wide(&format!(
        "{option} --elevated --quiet --install-dir \"{}\"",
        folder.trim_end_matches('\\')
    ));
    let executable = super::wide(&std::env::current_exe()?.display().to_string());
    let verb = super::wide("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb.as_ptr(),
        lpFile: executable.as_ptr(),
        lpParameters: arguments.as_ptr(),
        ..Default::default()
    };
    let mut code = 1;
    unsafe {
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            bail!("administrator approval was not given")
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
    }
    if code != 0 {
        bail!("Windows Firewall did not accept the change")
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_name_one_program_and_stay_on_private_networks() {
        let folder = Path::new("C:\\some folder\\eef");
        for (name, at, file, protocol) in [
            ("eef", 0, "C:\\some folder\\eef\\eef.exe", "protocol=TCP"),
            (
                "eef",
                1,
                "C:\\some folder\\eef\\module-programs\\eef\\eef.exe",
                "protocol=TCP",
            ),
            (
                "eefn",
                0,
                "C:\\some folder\\eef\\module-programs\\eef.connect\\eef-connect.exe",
                "protocol=UDP",
            ),
        ] {
            let programs = programs(folder, super::super::product(name).unwrap());
            assert_eq!(programs.len(), if name == "eef" { 2 } else { 1 });
            let all = commands(&programs[at], Change::Allow);
            assert_eq!(all.len(), 2);
            assert_eq!(all[0][0], "delete");
            for expected in [format!("program={file}"), protocol.into()] {
                assert!(all[1].contains(&expected), "{expected}");
            }
            assert!(all[1].contains(&"profile=private".to_owned()));
            assert_eq!(commands(&programs[at], Change::Remove), all[..1]);
        }
    }

    /// Changes the real firewall, so it runs only on GitHub's throwaway PCs.
    #[test]
    fn a_rule_is_added_once_and_removed_again() {
        if std::env::var_os("GITHUB_ACTIONS").is_none() {
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let product = super::super::product("eefn").unwrap();
        let folder = full_name(folder.path()).join("with a space");
        assert!(prepare(&folder, product).is_err());
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("eefn.exe"), []).unwrap();
        prepare(&folder, product).unwrap();
        let programs = programs(&folder, product);
        assert!(!has_rule(&programs[0]));
        apply(&programs, Change::Allow).unwrap();
        apply(&programs, Change::Allow).unwrap();
        assert!(has_rule(&programs[0]));
        apply(&programs, Change::Remove).unwrap();
        assert!(!has_rule(&programs[0]));
    }
}
