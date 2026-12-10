//! What the tray icon, tooltip and menu show for each supervised role.

use serde_json::Value;

use crate::startup_link::TrayRole;
use crate::supervise::{RoleView, Status};

/// Ordered from best to worst; the icon shows the worst role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Health {
    Running,
    Paused,
    Connecting,
    Stopped,
    Attention,
}

/// What a running role reports about itself through its local API.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Probe {
    #[default]
    Unknown,
    Reachable,
    Connection {
        state: String,
        error: Option<String>,
    },
}

/// Read the eef node's connection state from its `/api/status` report.
pub fn node_probe(status: &Value) -> Probe {
    let connection = &status["connection"];
    let state = match connection["state"].as_str() {
        Some(state) => state,
        None => connection.as_str().unwrap_or("unknown"),
    };
    let error = connection["last_error"].as_str().map(str::to_owned);
    Probe::Connection {
        state: state.into(),
        error,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub role: TrayRole,
    pub text: String,
    pub health: Health,
    pub running: bool,
    pub paused: bool,
    pub detail: Option<String>,
}

fn running_state(role: TrayRole, probe: &Probe, paused: bool) -> (Health, String) {
    if role == TrayRole::Node && paused {
        return (Health::Paused, "paused".into());
    }
    match probe {
        Probe::Unknown => (Health::Connecting, "starting".into()),
        Probe::Reachable => (Health::Running, "running".into()),
        Probe::Connection { state, error } => match state.as_str() {
            "connected" => (Health::Running, "connected".into()),
            "paused" => (Health::Paused, "paused".into()),
            "error" => {
                let reason = error.as_deref().unwrap_or("connection error");
                (Health::Attention, format!("needs attention: {reason}"))
            }
            "waiting" => (Health::Connecting, "waiting for a coordinator".into()),
            _ => (Health::Connecting, "connecting".into()),
        },
    }
}

pub fn line(view: &RoleView, probe: &Probe, paused: bool) -> Line {
    let role = view.spec.role;
    let mut detail = None;
    if let Some(exit) = &view.last_exit {
        detail = Some(format!("Last stop: {exit}"));
    }
    let (health, state, running) = match &view.status {
        Status::Running { .. } => {
            let (health, state) = running_state(role, probe, paused);
            (health, state, true)
        }
        Status::Restarting { in_seconds } => {
            let state = format!("restarting in {} s", in_seconds.max(&1));
            (Health::Connecting, state, false)
        }
        Status::Stopping => (Health::Connecting, "stopping".into(), false),
        Status::Stopped => (Health::Stopped, "stopped".into(), false),
        Status::NeedsAttention { reason } => {
            detail = Some(reason.clone());
            (Health::Attention, "stopped, needs attention".into(), false)
        }
    };
    Line {
        role,
        text: format!("{}: {state}", role.display()),
        health,
        running,
        paused: role == TrayRole::Node && paused,
        detail,
    }
}

pub fn overall(lines: &[Line]) -> Health {
    let mut worst = if lines.is_empty() {
        Health::Stopped
    } else {
        Health::Running
    };
    for line in lines {
        worst = worst.max(line.health);
    }
    worst
}

/// Notification-area tooltips hold at most 127 UTF-16 units.
pub fn tooltip(lines: &[Line], quitting: bool) -> String {
    let mut text = String::from("eef");
    if quitting {
        text.push_str(": stopping");
    }
    for line in lines {
        text.push('\n');
        text.push_str(&line.text);
    }
    let mut fitted = String::new();
    let mut units = 0;
    for character in text.chars() {
        units += character.len_utf16();
        if units > 127 {
            break;
        }
        fitted.push(character);
    }
    fitted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::RoleSpec;
    use serde_json::json;

    fn view(role: TrayRole, status: Status) -> RoleView {
        RoleView {
            spec: RoleSpec {
                role,
                dir: "x".into(),
            },
            status,
            last_exit: None,
        }
    }

    fn running(role: TrayRole) -> RoleView {
        view(role, Status::Running { adopted: false })
    }

    #[test]
    fn node_connection_states_map_to_health() {
        let node = running(TrayRole::Node);
        let connected = node_probe(&json!({"connection": {"state": "connected"}}));
        let line = line(&node, &connected, false);
        assert_eq!(line.text, "eef node: connected");
        assert_eq!(line.health, Health::Running);
        assert!(line.running);
        let report = json!({"connection": {"state": "error", "last_error": "bad pin"}});
        let failed = super::line(&node, &node_probe(&report), false);
        assert_eq!(failed.health, Health::Attention);
        assert_eq!(failed.text, "eef node: needs attention: bad pin");
        let report = json!({"connection": {"state": "disconnected"}});
        let retrying = super::line(&node, &node_probe(&report), false);
        assert_eq!(retrying.health, Health::Connecting);
        let legacy = node_probe(&json!({"connection": "paused"}));
        assert_eq!(super::line(&node, &legacy, false).health, Health::Paused);
        let paused = super::line(&node, &connected, true);
        assert_eq!(paused.text, "eef node: paused");
        assert!(paused.paused);
        let starting = super::line(&node, &Probe::Unknown, false);
        assert_eq!(starting.text, "eef node: starting");
    }

    #[test]
    fn coordinator_is_running_once_its_api_answers() {
        let coordinator = running(TrayRole::Coordinator);
        let line = line(&coordinator, &Probe::Reachable, true);
        assert_eq!(line.text, "eef coordinator: running");
        assert!(!line.paused);
        let starting = super::line(&coordinator, &Probe::Unknown, false);
        assert_eq!(starting.health, Health::Connecting);
    }

    #[test]
    fn supervision_states_and_reasons_are_shown() {
        let mut restarting = view(TrayRole::Node, Status::Restarting { in_seconds: 0 });
        restarting.last_exit = Some("crashed (exit code 0xC0000005)".into());
        let line = line(&restarting, &Probe::Unknown, false);
        assert_eq!(line.text, "eef node: restarting in 1 s");
        let detail = line.detail.unwrap();
        assert_eq!(detail, "Last stop: crashed (exit code 0xC0000005)");
        let reason = "eef node crashed. It stopped 6 times in a row".to_string();
        let attention = view(TrayRole::Node, Status::NeedsAttention { reason });
        let line = super::line(&attention, &Probe::Unknown, false);
        assert_eq!(line.health, Health::Attention);
        assert!(line.detail.unwrap().contains("6 times"));
        assert!(!line.running);
    }

    #[test]
    fn the_icon_shows_the_worst_role_and_the_tooltip_fits() {
        let node = line(&running(TrayRole::Node), &Probe::Unknown, true);
        let coordinator = line(&running(TrayRole::Coordinator), &Probe::Reachable, false);
        let lines = vec![coordinator, node];
        assert_eq!(overall(&lines), Health::Paused);
        assert_eq!(overall(&[]), Health::Stopped);
        let tip = tooltip(&lines, false);
        assert_eq!(tip, "eef\neef coordinator: running\neef node: paused");
        let mut long = lines[1].clone();
        long.text = "ü".repeat(300);
        let tip = tooltip(&[long], true);
        assert!(tip.starts_with("eef: stopping\n"));
        assert_eq!(tip.encode_utf16().count(), 127);
    }
}
