//! Tray command line: which installed roles to supervise.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::startup_link::{TrayRole, installation_folder};

/// One installed role, identified by its installation folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleSpec {
    pub role: TrayRole,
    pub dir: PathBuf,
}

impl RoleSpec {
    fn new(role: TrayRole, dir: PathBuf) -> Self {
        let mut spec = Self { role, dir };
        spec.dir = installation_folder(&spec.dir, spec.executable_name());
        spec
    }

    pub fn executable(&self) -> PathBuf {
        self.dir.join(self.executable_name())
    }

    pub fn executable_name(&self) -> &'static str {
        match self.role {
            TrayRole::Coordinator => "eef.exe",
            TrayRole::Node => "eefn.exe",
        }
    }

    pub fn config(&self) -> PathBuf {
        match self.role {
            TrayRole::Coordinator => self.dir.join("config").join("default_identity.yaml"),
            TrayRole::Node => self.dir.join("config.json"),
        }
    }

    /// The same service launch the earlier sign-in launchers used.
    pub fn arguments(&self, open_dashboard: bool) -> Vec<OsString> {
        let mut arguments = vec![OsString::from("--config"), self.config().into_os_string()];
        if open_dashboard {
            arguments.push("--open-dashboard".into());
        }
        arguments
    }

    /// Short name for the event log and menu.
    pub fn name(&self) -> &'static str {
        self.role.display()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    pub roles: Vec<RoleSpec>,
    pub open_dashboard: bool,
}

impl Launch {
    fn set(&mut self, role: TrayRole, dir: PathBuf) {
        self.roles.retain(|spec| spec.role != role);
        self.roles.push(RoleSpec::new(role, dir));
    }
}

pub const USAGE: &str = "Usage: eef-tray [--coordinator FOLDER] [--node FOLDER] [--open-dashboard]\n\nStarts the installed eef coordinator and/or eef node without a console window and keeps them running. Without a folder, the tray uses the installation it was started from.";

pub fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Launch, String> {
    let mut launch = Launch::default();
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        let role = match argument.to_string_lossy().as_ref() {
            "--coordinator" => TrayRole::Coordinator,
            "--node" => TrayRole::Node,
            "--open-dashboard" => {
                launch.open_dashboard = true;
                continue;
            }
            "--help" | "-h" | "/?" => return Err(USAGE.into()),
            other => return Err(format!("Unknown option '{other}'.\n\n{USAGE}")),
        };
        let dir = arguments
            .next()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("{} requires an installation folder.", role.flag()))?;
        launch.set(role, PathBuf::from(dir));
    }
    Ok(launch)
}

/// Roles installed next to the tray executable itself.
pub fn installed_beside(directory: &Path) -> Vec<RoleSpec> {
    [TrayRole::Coordinator, TrayRole::Node]
        .into_iter()
        .map(|role| RoleSpec::new(role, directory.to_path_buf()))
        .filter(|spec| spec.executable().is_file())
        .collect()
}

/// A version as a number that grows with it: 0.5.0-alpha.83 is less than
/// 0.5.0-beta.1 and that less than 0.5.0.
pub fn age(version: &str) -> u64 {
    let (numbers, stage) = version.split_once('-').unwrap_or((version, ""));
    let mut parts = numbers.split('.');
    let mut next = || parts.next().and_then(|part| part.parse::<u64>().ok());
    let numbers = [next(), next(), next()].map(|part| part.unwrap_or(0).min(0x7ff));
    let (name, count) = stage.split_once('.').unwrap_or((stage, "0"));
    let count = count.parse::<u64>().unwrap_or(0).min(0xfff);
    let stage = match name {
        "" => 0xffff,
        "alpha" => 0x1000 + count,
        "beta" => 0x2000 + count,
        "rc" => 0x3000 + count,
        _ => count,
    };
    (numbers.iter().fold(0, |all, part| (all << 11) | part) << 16) | stage
}

/// The installation folder in the arguments of a tray shortcut.
pub fn linked_folder(link: &[u8], role: TrayRole) -> Option<PathBuf> {
    let start: Vec<u8> = format!("{} \"", role.flag())
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let at = link.windows(start.len()).position(|part| part == start)?;
    let units = link[at + start.len()..]
        .chunks_exact(2)
        .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
        .take_while(|unit| *unit != u16::from(b'"'))
        .collect::<Vec<_>>();
    String::from_utf16(&units)
        .ok()
        .filter(|text| !text.is_empty())
        .map(PathBuf::from)
}

/// Text sent to an already running tray: one role or flag per line.
pub fn encode(launch: &Launch) -> String {
    let mut lines = Vec::new();
    for spec in &launch.roles {
        let kind = match spec.role {
            TrayRole::Coordinator => "coordinator",
            TrayRole::Node => "node",
        };
        lines.push(format!("{kind}\t{}", spec.dir.display()));
    }
    if launch.open_dashboard {
        lines.push("open-dashboard".into());
    }
    lines.join("\n")
}

pub fn decode(text: &str) -> Option<Launch> {
    let mut launch = Launch::default();
    for line in text.lines() {
        match line.split_once('\t') {
            Some(("coordinator", dir)) if !dir.is_empty() => {
                launch.set(TrayRole::Coordinator, dir.into())
            }
            Some(("node", dir)) if !dir.is_empty() => launch.set(TrayRole::Node, dir.into()),
            None if line == "open-dashboard" => launch.open_dashboard = true,
            _ => return None,
        }
    }
    Some(launch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(arguments: &[&str]) -> Result<Launch, String> {
        parse(arguments.iter().map(OsString::from))
    }

    #[test]
    fn parses_roles_and_dashboard_flag() {
        let launch = parsed(&["--node", r"C:\a b\eefn", "--open-dashboard"]);
        let launch = launch.unwrap();
        assert!(launch.open_dashboard);
        assert_eq!(launch.roles.len(), 1);
        assert_eq!(launch.roles[0].role, TrayRole::Node);
        let dir = Path::new(r"C:\a b\eefn");
        assert_eq!(launch.roles[0].executable(), dir.join("eefn.exe"));
        assert_eq!(launch.roles[0].config(), dir.join("config.json"));
        let both = parsed(&["--coordinator", "a", "--node", "b", "--node", "c"]);
        let both = both.unwrap();
        assert_eq!(both.roles.len(), 2);
        assert_eq!(both.roles[1].dir, Path::new("c"));
        let coordinator = &both.roles[0];
        let config = Path::new("a").join("config").join("default_identity.yaml");
        assert_eq!(coordinator.config(), config);
        let expected = vec![OsString::from("--config"), config.into_os_string()];
        assert_eq!(coordinator.arguments(false), expected);
    }

    #[test]
    fn rejects_unknown_options_and_missing_folders() {
        assert!(parsed(&["--node"]).is_err());
        assert!(parsed(&["--node", ""]).is_err());
        assert!(parsed(&["--start"]).is_err());
        assert!(parsed(&["--help"]).unwrap_err().starts_with("Usage"));
        assert_eq!(parsed(&[]).unwrap(), Launch::default());
    }

    #[test]
    fn forwarded_launch_round_trips() {
        let launch = parsed(&["--coordinator", r"D:\eef", "--node", r"C:\x\eefn"]);
        let launch = launch.unwrap();
        assert_eq!(decode(&encode(&launch)), Some(launch.clone()));
        let mut open = launch;
        open.open_dashboard = true;
        assert_eq!(decode(&encode(&open)), Some(open));
        assert_eq!(decode("start\tC:\\"), None);
        assert_eq!(decode("node\t"), None);
    }

    #[test]
    fn a_version_folder_never_stands_for_the_installation() {
        let dir = tempfile::tempdir().unwrap();
        let version = dir.path().join("versions").join("0.5.0-alpha.50");
        std::fs::create_dir_all(&version).unwrap();
        std::fs::write(version.join("eefn.exe"), b"new").unwrap();
        std::fs::write(version.join("config.json"), b"{}").unwrap();
        let from = |arguments: &[&str]| parsed(arguments).unwrap().roles[0].config();
        let version = version.to_str().unwrap();
        // Nothing is installed above it: it stands for itself.
        let own = Path::new(version).join("config.json");
        assert_eq!(from(&["--node", version]), own);
        std::fs::write(dir.path().join("eefn.exe"), b"old").unwrap();
        let real = dir.path().join("config.json");
        assert_eq!(from(&["--node", version]), real);
        assert_eq!(installed_beside(Path::new(version))[0].config(), real);
        let told = decode(&format!("node\t{version}")).unwrap();
        assert_eq!(told.roles[0].config(), real);
    }

    #[test]
    fn a_newer_version_has_a_larger_number() {
        let versions = [
            "0.4.0",
            "0.5.0-alpha.9",
            "0.5.0-alpha.83",
            "0.5.0-alpha.100",
            "0.5.0-beta.1",
            "0.5.0-rc.1",
            "0.5.0",
            "0.5.1",
            "0.10.0",
            "1.0.0",
        ];
        assert!(versions.windows(2).all(|two| age(two[0]) < age(two[1])));
        assert!(age("0.0.1-alpha.1") > 0);
        // It has to come through a window message as it is.
        assert!(age("9.99.99") < 1 << 62);
    }

    #[test]
    fn a_shortcut_names_its_folder() {
        use crate::startup_link::{link_bytes, tray_arguments};
        let folder = Path::new(r"C:\Users\A b\eefn");
        let arguments = tray_arguments(TrayRole::Node, folder, true).unwrap();
        let link = link_bytes(&[4, 0, 1, 2, 0, 0], r"C:\x", &arguments, "Open").unwrap();
        assert_eq!(
            linked_folder(&link, TrayRole::Node).as_deref(),
            Some(folder)
        );
        assert_eq!(linked_folder(&link, TrayRole::Coordinator), None);
        assert_eq!(linked_folder(b"no link", TrayRole::Node), None);
    }

    #[test]
    fn detects_roles_installed_beside_the_tray() {
        let dir = tempfile::tempdir().unwrap();
        assert!(installed_beside(dir.path()).is_empty());
        std::fs::write(dir.path().join("eefn.exe"), b"node").unwrap();
        let roles = installed_beside(dir.path());
        assert_eq!(roles.len(), 1);
        assert_eq!(roles[0].role, TrayRole::Node);
    }
}
