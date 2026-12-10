//! Tray command line: which installed roles to supervise.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::startup_link::TrayRole;

/// One installed role, identified by its installation folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleSpec {
    pub role: TrayRole,
    pub dir: PathBuf,
}

impl RoleSpec {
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
        self.roles.push(RoleSpec { role, dir });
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
        .map(|role| RoleSpec {
            role,
            dir: directory.to_path_buf(),
        })
        .filter(|spec| spec.executable().is_file())
        .collect()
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
    fn detects_roles_installed_beside_the_tray() {
        let dir = tempfile::tempdir().unwrap();
        assert!(installed_beside(dir.path()).is_empty());
        std::fs::write(dir.path().join("eefn.exe"), b"node").unwrap();
        let roles = installed_beside(dir.path());
        assert_eq!(roles.len(), 1);
        assert_eq!(roles[0].role, TrayRole::Node);
    }
}
