//! What modules may do on this PC through jobs they ask for, command by
//! command (docs/MODULE-COMMANDS.md). The person at this PC decides, also for
//! modules that run on other nodes. The coordinator has a list of its own for
//! what each node's modules may ask of others; the stricter answer counts.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const FILE: &str = "module-commands.json";
const SCHEMA: u32 = 1;
const MAX_MODULES: usize = 64;
const MAX_COMMANDS: usize = 128;

/// The strictest first, so the smaller of two is the one that counts.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Off,
    /// Each job waits for the owner's yes.
    Ask,
    Allow,
}

/// Commands and their choices, by module.
pub type Lists = BTreeMap<String, BTreeMap<String, Choice>>;

/// Not a module's to use, whatever the lists say: these carry other work
/// inside them, or change eef itself.
const NEVER: &[&str] = &[
    "node.update",
    "node.configure",
    "peer.transfer",
    "workload.session",
];

pub fn valid(command: &str) -> bool {
    (1..=128).contains(&command.len())
        && command
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// The command an operation belongs to. None when no module may ask for it.
pub fn name(capability: &str, action: &str) -> Option<String> {
    if !valid(capability) || NEVER.contains(&capability) || crate::pipeline::is_compound(capability)
    {
        return None;
    }
    match (capability, action) {
        ("filesystem", "read" | "list") => Some("filesystem.read".into()),
        ("filesystem", "write" | "mkdir") => Some("filesystem.write".into()),
        ("filesystem", _) => None,
        _ => Some(capability.into()),
    }
}

/// The commands of a node that can do `capabilities`.
pub fn names(capabilities: &[String]) -> BTreeSet<String> {
    let of = |capability: &String| match capability.as_str() {
        "filesystem" => vec![name(capability, "read"), name(capability, "write")],
        _ => vec![name(capability, "")],
    };
    capabilities.iter().flat_map(of).flatten().collect()
}

pub fn check(module: &str, command: &str) -> Result<()> {
    ensure!(
        crate::modules::valid_module_id(module) && valid(command),
        "that is not a module and a command"
    );
    Ok(())
}

/// Put a choice in a list, or take it out.
pub fn put(lists: &mut Lists, module: &str, command: &str, choice: Option<Choice>) -> Result<()> {
    check(module, command)?;
    let commands = lists.entry(module.to_owned()).or_default();
    match choice {
        Some(choice) => commands.insert(command.to_owned(), choice),
        None => commands.remove(command),
    };
    lists.retain(|_, commands| !commands.is_empty());
    bounded(lists)
}

pub fn bounded(lists: &Lists) -> Result<()> {
    ensure!(
        lists.len() <= MAX_MODULES && lists.values().all(|c| c.len() <= MAX_COMMANDS),
        "too many commands are set"
    );
    for (module, commands) in lists {
        for command in commands.keys() {
            check(module, command)?;
        }
    }
    Ok(())
}

/// This PC's list, as the coordinator hears it with each heartbeat.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// The list cannot be read, so nothing is open.
    #[serde(default)]
    pub closed: bool,
    #[serde(default)]
    pub modules: Lists,
}

impl Report {
    pub fn choice(&self, module: &str, command: &str) -> Choice {
        if self.closed {
            return Choice::Off;
        }
        let set = self.modules.get(module).and_then(|c| c.get(command));
        set.copied().unwrap_or(Choice::Ask)
    }

    /// As the coordinator takes it. A report it cannot read opens nothing.
    pub fn from_value(value: &serde_json::Value) -> Self {
        serde_json::from_value::<Self>(value.clone())
            .ok()
            .filter(|report| bounded(&report.modules).is_ok())
            .unwrap_or(Self {
                closed: true,
                modules: Lists::new(),
            })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    schema_version: u32,
    modules: Lists,
}

fn load(config: &Path) -> Result<Lists> {
    let bytes = match std::fs::read(config.with_file_name(FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Lists::new()),
        Err(error) => return Err(error).context("the module commands could not be read"),
    };
    let saved: Saved =
        serde_json::from_slice(&bytes).context("the module commands are not in a known shape")?;
    ensure!(
        saved.schema_version == SCHEMA,
        "the module commands version is not supported"
    );
    bounded(&saved.modules)?;
    Ok(saved.modules)
}

pub fn current(config: &Path) -> Report {
    match load(config) {
        Ok(modules) => Report {
            closed: false,
            modules,
        },
        Err(_) => Report {
            closed: true,
            modules: Lists::new(),
        },
    }
}

/// Looking and listening. Nobody is asked in between, so without a yes in the
/// list a module can't do it at all.
const SENSES: [&str; 3] = ["screen.capture", "camera.capture", "audio.capture"];

/// What counts right now. While the bypass is on, modules on this PC may look
/// and listen without a yes in the list. What was turned off stays off, and
/// the saved list is left as it is.
pub fn effective(config: &Path) -> Report {
    let mut report = current(config);
    if report.closed || !crate::bypass::enabled(config) {
        return report;
    }
    for module in crate::modules::enabled_ids(config).unwrap_or_default() {
        for sense in SENSES {
            let before = report.modules.clone();
            let commands = report.modules.entry(module.clone()).or_default();
            commands.entry(sense.into()).or_insert(Choice::Allow);
            // A report that is too long would close everything.
            if bounded(&report.modules).is_err() {
                report.modules = before;
            }
        }
    }
    report
}

fn save(config: &Path, modules: Lists) -> Result<()> {
    let path: PathBuf = config.with_file_name(FILE);
    let saved = Saved {
        schema_version: SCHEMA,
        modules,
    };
    crate::atomic_file::write(&path, &serde_json::to_vec_pretty(&saved)?)?;
    Ok(())
}

/// Returns whether anything changed. `Ask` is where everything starts, so it
/// is not kept.
pub fn set(config: &Path, module: &str, command: &str, choice: Choice) -> Result<bool> {
    let before = load(config)?;
    let mut lists = before.clone();
    let kept = (choice != Choice::Ask).then_some(choice);
    put(&mut lists, module, command, kept)?;
    if lists == before {
        return Ok(false);
    }
    save(config, lists)?;
    Ok(true)
}

/// A module that is uninstalled loses what it was allowed. What was turned
/// off stays off: it may still ask from another node.
pub fn forget(config: &Path, module: &str) -> Result<()> {
    let mut lists = load(config)?;
    let Some(commands) = lists.get_mut(module) else {
        return Ok(());
    };
    let before = commands.len();
    commands.retain(|_, choice| *choice == Choice::Off);
    if commands.len() == before {
        return Ok(());
    }
    lists.retain(|_, commands| !commands.is_empty());
    save(config, lists)
}

/// Sent beside the grant of a job a module asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskedBy {
    pub module: String,
    /// The lists said yes, not a person looking at this job.
    pub by_list: bool,
}

/// The last word is here, whatever the coordinator said.
pub fn admit(config: &Path, asked: &AskedBy, capability: &str, action: &str) -> Result<()> {
    let Some(command) = name(capability, action) else {
        bail!("no module may do this")
    };
    let needed = if asked.by_list {
        Choice::Allow
    } else {
        Choice::Ask
    };
    ensure!(
        effective(config).choice(&asked.module, &command) >= needed,
        "not allowed for this module on this PC"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const EVE: &str = "someone.eve";

    #[test]
    fn work_that_hides_other_work_is_never_a_command() {
        for hidden in [
            "pipeline.run",
            "pipeline.when",
            "workload.session",
            "node.update",
            "a b",
        ] {
            assert_eq!(name(hidden, "run"), None, "{hidden}");
        }
        assert_eq!(name("filesystem", "list").unwrap(), "filesystem.read");
        assert_eq!(name("filesystem", "mkdir").unwrap(), "filesystem.write");
        assert_eq!(name("filesystem", "erase"), None);
        let all = ["filesystem", "system.info", "node.update"].map(String::from);
        assert_eq!(
            names(&all).into_iter().collect::<Vec<_>>(),
            ["filesystem.read", "filesystem.write", "system.info"]
        );
    }

    #[test]
    fn the_bypass_lets_modules_here_look_but_keeps_what_is_off() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let state = json!({"schema_version": 1, "modules": {EVE: {"version": "1.0.0", "kind": "runtime", "enabled": true}}});
        std::fs::write(crate::modules::State::path_for(&config), state.to_string()).unwrap();
        assert_eq!(crate::modules::enabled_ids(&config).unwrap(), [EVE]);
        set(&config, EVE, "camera.capture", Choice::Off).unwrap();
        let saved = current(&config);
        assert_eq!(effective(&config), saved);
        crate::bypass::set(&config, true, 1).unwrap();
        let now = effective(&config);
        assert_eq!(now.choice(EVE, "screen.capture"), Choice::Allow);
        assert_eq!(now.choice(EVE, "audio.capture"), Choice::Allow);
        assert_eq!(now.choice(EVE, "camera.capture"), Choice::Off);
        // Other work still asks, and a module that is not here gets nothing.
        assert_eq!(now.choice(EVE, "filesystem.write"), Choice::Ask);
        assert_eq!(now.choice("other.one", "screen.capture"), Choice::Ask);
        assert_eq!(current(&config), saved);
        crate::bypass::set(&config, false, 2).unwrap();
        assert_eq!(effective(&config), saved);
    }

    #[test]
    fn this_pc_has_the_last_word() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let may = |module: &str, by_list| {
            let module = module.into();
            admit(
                &config,
                &AskedBy { module, by_list },
                "screen.capture",
                "run",
            )
            .is_ok()
        };
        assert!(may(EVE, false) && !may(EVE, true), "a person looks at each");
        assert!(set(&config, EVE, "screen.capture", Choice::Allow).unwrap());
        assert!(!set(&config, EVE, "screen.capture", Choice::Allow).unwrap());
        assert!(may(EVE, true) && !may("someone.else", true));
        assert!(set(&config, EVE, "screen.capture", Choice::Off).unwrap());
        assert!(!may(EVE, false) && !may(EVE, true));
        assert!(set(&config, "not an id", "screen.capture", Choice::Allow).is_err());
        std::fs::write(config.with_file_name(FILE), "broken").unwrap();
        assert!(!may(EVE, false) && !may("someone.else", false));
        assert!(set(&config, EVE, "system.info", Choice::Allow).is_err());
    }

    #[test]
    fn uninstalling_takes_a_yes_away_and_leaves_a_no() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        set(&config, EVE, "system.info", Choice::Allow).unwrap();
        set(&config, EVE, "camera.capture", Choice::Off).unwrap();
        forget(&config, EVE).unwrap();
        let now = current(&config);
        assert_eq!(now.choice(EVE, "system.info"), Choice::Ask);
        assert_eq!(now.choice(EVE, "camera.capture"), Choice::Off);
    }

    #[test]
    fn a_report_that_makes_no_sense_opens_nothing() {
        let report = Report::from_value;
        let good = json!({"closed": false, "modules": {EVE: {"system.info": "allow"}}});
        assert_eq!(report(&good).choice(EVE, "system.info"), Choice::Allow);
        assert_eq!(report(&good).choice(EVE, "camera.capture"), Choice::Ask);
        for wrong in [
            json!("open"),
            json!({"modules": {EVE: {"system.info": "always"}}}),
            json!({"modules": {"not an id": {"system.info": "allow"}}}),
        ] {
            assert_eq!(report(&wrong).choice(EVE, "system.info"), Choice::Off);
        }
    }
}
