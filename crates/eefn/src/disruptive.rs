//! Disruptive actions another PC may ask for (docs/OWNER-CONTROL.md):
//! restarting this PC and ending one program. They ask the person at this
//! PC first by default (Prompt), and follow their own mode, set only here:
//! `management.disruptive_actions` = `prompt` (default), `always` or
//! `disabled`. A request waits like a remote settings change
//! (crate::remote_requests) and runs only once accepted.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use crate::modules::RemoteMode as Mode;

pub const RESTART_PC: &str = "restart_pc";
pub const END_PROGRAM: &str = "end_program";

/// Programs ending would break Windows or eef itself.
const PROTECTED: &[&str] = &[
    "system",
    "registry",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
    "svchost.exe",
    "dwm.exe",
    "fontdrvhost.exe",
    "memcompression",
    "msmpeng.exe",
    "eef.exe",
    "eefn.exe",
    "eef-tray.exe",
];

pub fn is_disruptive(action: &str) -> bool {
    matches!(action, RESTART_PC | END_PROGRAM)
}

/// This PC's mode for disruptive actions.
pub fn mode(config: &Value) -> Mode {
    match config
        .pointer("/management/disruptive_actions")
        .and_then(Value::as_str)
    {
        Some("always") => Mode::Always,
        Some("disabled") => Mode::Disabled,
        _ => Mode::Prompt,
    }
}

pub fn set_mode(config: &mut Value, mode: Mode) -> Result<bool> {
    let before = self::mode(config);
    let management = config
        .as_object_mut()
        .context("node settings must be an object")?
        .entry("management")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("management settings must be an object")?;
    if mode == Mode::Prompt {
        management.remove("disruptive_actions");
    } else {
        management.insert("disruptive_actions".into(), json!(mode));
    }
    Ok(before != mode)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestartPc {
    /// Seconds of warning before Windows restarts, 30 to 3600.
    #[serde(default = "default_delay")]
    pub delay_s: u32,
    #[serde(default)]
    pub reason: String,
}

fn default_delay() -> u32 {
    60
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndProgram {
    pub pid: u32,
    /// The program's file name, like `game.exe`: it must match the running
    /// process, so a reused process id never ends something else.
    pub name: String,
    #[serde(default)]
    pub reason: String,
}

fn reason(text: &str) -> Result<()> {
    if text.chars().count() > 200 || text.chars().any(char::is_control) {
        bail!("the reason is one line of at most 200 characters")
    }
    Ok(())
}

impl RestartPc {
    pub fn validate(&self) -> Result<()> {
        if !(30..=3600).contains(&self.delay_s) {
            bail!("the restart warning is 30 to 3600 seconds")
        }
        reason(&self.reason)
    }
}

impl EndProgram {
    pub fn validate(&self) -> Result<()> {
        let name = self.name.to_ascii_lowercase();
        if name.is_empty()
            || name.len() > 128
            || name.contains(['/', '\\', ':'])
            || name.chars().any(char::is_control)
        {
            bail!("name the program by its file name, like game.exe")
        }
        if PROTECTED.contains(&name.as_str()) {
            bail!(
                "{} is part of Windows or eef and is not ended remotely",
                self.name
            )
        }
        if self.pid == 0 || self.pid == std::process::id() {
            bail!("that process cannot be ended")
        }
        reason(&self.reason)
    }
}

/// Check a request before anyone is asked about it.
pub fn validate(action: &str, params: &Value) -> Result<()> {
    match action {
        RESTART_PC => serde_json::from_value::<RestartPc>(params.clone())?.validate(),
        END_PROGRAM => serde_json::from_value::<EndProgram>(params.clone())?.validate(),
        _ => bail!("not a disruptive action"),
    }
}

/// The notice title asking the person at this PC.
pub fn question(action: &str, params: &Value) -> String {
    match action {
        RESTART_PC => "Another PC asks to restart this PC".into(),
        END_PROGRAM => format!(
            "Another PC asks to end {} on this PC",
            params["name"].as_str().unwrap_or("a program")
        ),
        _ => "Another PC asks to change a setting here".into(),
    }
}

/// Run an accepted (or Always) disruptive action.
pub fn run(action: &str, params: &Value) -> Result<Value> {
    validate(action, params)?;
    match action {
        RESTART_PC => {
            let restart: RestartPc = serde_json::from_value(params.clone())?;
            restart_pc(&restart)
        }
        END_PROGRAM => {
            let end: EndProgram = serde_json::from_value(params.clone())?;
            end_program(&end)
        }
        _ => bail!("not a disruptive action"),
    }
}

#[cfg(windows)]
fn restart_pc(restart: &RestartPc) -> Result<Value> {
    let comment = if restart.reason.is_empty() {
        "eef: restart asked from another PC and accepted".to_owned()
    } else {
        format!("eef: {}", restart.reason)
    };
    let status = std::process::Command::new("shutdown.exe")
        .args(["/r", "/t", &restart.delay_s.to_string(), "/c", &comment])
        .status()
        .context("could not ask Windows to restart")?;
    if !status.success() {
        bail!("Windows did not accept the restart ({status})")
    }
    Ok(json!({"schema_version":1,"success":true,"started":true,
        "restart_in_s":restart.delay_s,
        "note":"Windows restarts after the warning. Cancel it on this PC with: shutdown /a"}))
}

#[cfg(not(windows))]
fn restart_pc(_: &RestartPc) -> Result<Value> {
    bail!("restarting a PC is only available on Windows")
}

fn end_program(end: &EndProgram) -> Result<Value> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let pid = Pid::from_u32(end.pid);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    let process = system
        .process(pid)
        .with_context(|| format!("no process {} is running", end.pid))?;
    let running = process.name().to_string_lossy().to_ascii_lowercase();
    if running != end.name.to_ascii_lowercase() {
        bail!(
            "process {} is {}, not {}; nothing was ended",
            end.pid,
            running,
            end.name
        )
    }
    if !process.kill() {
        bail!("Windows did not end {} ({})", end.name, end.pid)
    }
    Ok(json!({"schema_version":1,"success":true,"requested":true,
        "ended":{"pid":end.pid,"name":end.name}}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_default_to_prompt_and_are_set_here() {
        let mut config = json!({});
        assert_eq!(mode(&config), Mode::Prompt);
        assert!(set_mode(&mut config, Mode::Disabled).unwrap());
        assert_eq!(config["management"]["disruptive_actions"], "disabled");
        assert!(set_mode(&mut config, Mode::Always).unwrap());
        assert_eq!(mode(&config), Mode::Always);
        assert!(set_mode(&mut config, Mode::Prompt).unwrap());
        assert!(config["management"].get("disruptive_actions").is_none());
    }

    #[test]
    fn requests_are_checked_before_anyone_is_asked() {
        assert!(validate(RESTART_PC, &json!({})).is_ok());
        assert!(validate(RESTART_PC, &json!({"delay_s":5})).is_err());
        assert!(validate(RESTART_PC, &json!({"delay_s":60,"reason":"a\nb"})).is_err());
        assert!(validate(END_PROGRAM, &json!({"pid":4242,"name":"game.exe"})).is_ok());
        for name in ["lsass.exe", "eefn.exe", "C:\\x\\game.exe", ""] {
            assert!(
                validate(END_PROGRAM, &json!({"pid":4242,"name":name})).is_err(),
                "{name}"
            );
        }
        assert!(validate(END_PROGRAM, &json!({"pid":0,"name":"game.exe"})).is_err());
        assert!(validate(END_PROGRAM, &json!({"pid":1,"name":"game.exe","x":1})).is_err());
        assert!(question(END_PROGRAM, &json!({"name":"game.exe"})).contains("game.exe"));
    }

    #[test]
    fn a_reused_process_id_never_ends_another_program() {
        let own = std::process::id();
        // This test's own process: refused by id before any name check.
        assert!(run(END_PROGRAM, &json!({"pid":own,"name":"game.exe"})).is_err());
        let error = run(
            END_PROGRAM,
            &json!({"pid":u32::MAX - 7,"name":"surely-not-running.exe"}),
        )
        .unwrap_err();
        assert!(error.to_string().contains("no process"));
    }
}
