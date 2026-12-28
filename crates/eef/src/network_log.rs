//! The network's log in words (docs/LOGS.md): what the person at the
//! coordinator sees, and eef nodes whose role may (crate::roles, `events`).
//!
//! Only what is listed here is in it. The events themselves hold more, such as
//! addresses, hardware and why a PC is in use, and none of that is passed on:
//! a line has a time, a kind, a node and a sentence made here.
use crate::event_log::{EventLog, LoggedEvent};
use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_LINES: usize = 200;

/// The events that can become a line.
const TOPICS: [&str; 21] = [
    "node.connected",
    "node.leaving",
    "node.disconnected",
    "node.invite_used",
    "node.renamed",
    "node.credential_replaced",
    "node.remote_request",
    "node.modules_step",
    "job.updated",
    "approval.recorded",
    "roles.changed",
    "module_commands.changed",
    "config.saved",
    "update.available",
    "update.installed",
    "update.failed",
    "runtime.started",
    "runtime.stopped",
    "coordinator.takeover",
    "coordinator.setup_copied",
    "network.groups_applied",
];

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    /// Lines older than this one (`next_before` of the page before).
    #[serde(default)]
    pub before: Option<u64>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// What ids are called.
#[derive(Default)]
pub struct Names {
    pub nodes: BTreeMap<String, String>,
    pub roles: BTreeMap<String, String>,
}

impl Names {
    fn node(&self, id: &Value) -> String {
        let id = id.as_str().unwrap_or_default();
        let name = self.nodes.get(id).cloned();
        name.unwrap_or_else(|| "A node that is gone".into())
    }

    fn role(&self, id: &Value) -> String {
        let id = id.as_str().unwrap_or_default();
        if id == crate::roles::EVERYONE {
            return "everyone".into();
        }
        if let Some(node) = id.strip_prefix(crate::roles::NODE) {
            return self.node(&json!(node));
        }
        if id.starts_with(crate::roles::GROUP) {
            return "a group".into();
        }
        let name = self.roles.get(id).map_or(id, String::as_str);
        format!("the role {name}")
    }
}

fn role_change(data: &Value, names: &Names) -> Option<String> {
    let (what, change) = data.as_object()?.iter().next()?;
    let node = || names.node(&change["node"]);
    let role = || names.role(&change["id"]);
    Some(match what.as_str() {
        "give" => format!("{} got {}.", node(), role()),
        "take" => format!("{} lost {}.", node(), role()),
        "create" => format!("{} was made.", first_upper(&role())),
        "delete" => format!("{} was deleted.", first_upper(&role())),
        "edit" | "move" => format!("{} was changed.", first_upper(&role())),
        "set" => format!("What {} may do was changed.", role()),
        "sync" => format!("{} follows its groups and roles again.", node()),
        _ => return None,
    })
}

fn first_upper(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|c| c.to_uppercase().to_string());
    first.unwrap_or_default() + letters.as_str()
}

/// How a line went, for its colour. None is neither good nor bad.
fn tone(event: &LoggedEvent) -> Option<&'static str> {
    let data = &event.data;
    match event.topic.as_str() {
        "node.connected" | "node.invite_used" | "update.installed" | "runtime.started" => {
            Some("good")
        }
        "node.disconnected" | "runtime.stopped" | "coordinator.takeover" => Some("warn"),
        "update.failed" => Some("bad"),
        "node.remote_request" => match data["state"].as_str()? {
            "accepted" => Some(if data["applied"] == true {
                "good"
            } else {
                "bad"
            }),
            "declined" => Some("warn"),
            _ => None,
        },
        "job.updated" => match data["status"].as_str()? {
            "completed" => Some("good"),
            "failed" => Some("bad"),
            _ => Some("warn"),
        },
        _ => None,
    }
}

fn leaving(data: &Value, node: &str) -> Option<String> {
    let soon = data["in_s"].as_u64().filter(|seconds| *seconds > 0);
    Some(match (data["why"].as_str()?, soon) {
        ("restart", _) => format!("{node} is restarting eef."),
        ("update", _) => format!("{node} is restarting to update eef."),
        ("stop", _) => format!("{node} is closing eef."),
        ("windows", _) => format!("{node} is shutting down or restarting."),
        ("computer", None) => format!("{node} is restarting."),
        ("computer", Some(seconds)) => format!("{node} restarts in {seconds} seconds."),
        _ => return None,
    })
}

/// Kind, node and sentence.
fn words(event: &LoggedEvent, names: &Names) -> Option<(&'static str, String)> {
    let data = &event.data;
    let node = || names.node(&data["node_id"]);
    Some(match event.topic.as_str() {
        "node.connected" => ("nodes", format!("{} connected.", node())),
        "node.leaving" => ("nodes", leaving(data, &node())?),
        "node.disconnected" => ("nodes", format!("{} went offline.", node())),
        "node.invite_used" => ("nodes", format!("{} joined with an invite.", node())),
        "node.renamed" => ("nodes", format!("{} got its name.", node())),
        "node.credential_replaced" => ("nodes", format!("{} got a new key.", node())),
        // What it was about stays between the two.
        "node.remote_request" => {
            let how = match data["state"].as_str()? {
                "asked" => "was asked to change a setting",
                "accepted" if data["applied"] == true => "changed a setting it was asked to",
                "accepted" => "could not change a setting it was asked to",
                "declined" => "declined to change a setting",
                _ => return None,
            };
            ("settings", format!("{} {how}.", node()))
        }
        "node.modules_step" if data["ok"] == true => {
            let how = if data["enable"] == true { "on" } else { "off" };
            let module = data["module"].as_str()?;
            (
                "modules",
                format!("{module} on {} was turned {how}.", node()),
            )
        }
        "job.updated" => {
            let how = match data["status"].as_str()? {
                "completed" => "finished",
                "failed" => "failed",
                "cancelled" => "was stopped",
                "interrupted" => "was cut off",
                _ => return None,
            };
            ("jobs", format!("A job {how}."))
        }
        "approval.recorded" => ("jobs", "A job was approved.".into()),
        "roles.changed" => ("roles", role_change(data, names)?),
        "module_commands.changed" => (
            "roles",
            "What modules may do on other nodes was changed.".into(),
        ),
        "config.saved" => ("settings", "The network's settings were saved.".into()),
        "network.groups_applied" => ("settings", "Settings were sent to the nodes.".into()),
        "update.available" => ("eef", "An update for eef is there.".into()),
        "update.installed" => ("eef", "eef installed an update.".into()),
        "update.failed" => ("eef", "An update of eef did not work.".into()),
        "runtime.started" => {
            let version = data["version"].as_str().unwrap_or_default();
            ("eef", format!("The coordinator started, eef {version}."))
        }
        "runtime.stopped" => ("eef", "The coordinator stopped.".into()),
        "coordinator.takeover" => ("eef", "Another coordinator took over.".into()),
        "coordinator.setup_copied" => (
            "settings",
            "Changes were copied from the main coordinator.".into(),
        ),
        _ => return None,
    })
}

/// Lines from newest to oldest. `next_before` is null after the last one.
pub fn read(log: &EventLog, query: &Query, names: &Names) -> Result<Value> {
    let limit = query.limit.unwrap_or(100).clamp(1, MAX_LINES);
    // A job that is over may still change a little; that is no second end.
    let mut ended = BTreeSet::new();
    let (lines, next) = log.read_before(query.before, &TOPICS, limit, |event| {
        let (kind, text) = words(&event, names)?;
        if event.topic == "job.updated"
            && !ended.insert(event.data["job_id"].as_str().map(str::to_owned))
        {
            return None;
        }
        Some(
            json!({"seq": event.seq, "at_ms": event.timestamp_ms, "kind": kind, "text": text,
            "tone": tone(&event)}),
        )
    })?;
    Ok(json!({"schema_version": 1, "allowed": true, "lines": lines, "next_before": next}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Event;

    fn log(events: &[(&str, Value)]) -> EventLog {
        let log = EventLog::in_memory(1000).unwrap();
        for (at, (topic, data)) in events.iter().enumerate() {
            assert!(crate::event_log::durable(topic), "{topic} is never logged");
            log.append(&Event {
                topic: (*topic).into(),
                data: data.clone(),
                timestamp_ms: at as u64,
            })
            .unwrap();
        }
        log
    }
    fn names() -> Names {
        Names {
            nodes: [("n1".into(), "Desk".into())].into(),
            roles: [("mod".into(), "Mods".into())].into(),
        }
    }
    fn texts(page: &Value) -> Vec<&str> {
        let lines = page["lines"].as_array().unwrap().iter();
        lines.map(|line| line["text"].as_str().unwrap()).collect()
    }

    #[test]
    fn a_node_that_goes_says_why() {
        let going = |why, in_s| json!({"node_id": "n1", "why": why, "in_s": in_s});
        let log = log(&[
            ("node.leaving", going("computer", 60)),
            ("node.leaving", going("update", 0)),
            ("node.leaving", going("PRIVATE", 0)),
            ("node.leaving", going("windows", 0)),
        ]);
        let page = read(&log, &Query::default(), &names()).unwrap();
        let wanted = [
            "Desk is shutting down or restarting.",
            "Desk is restarting to update eef.",
            "Desk restarts in 60 seconds.",
        ];
        assert_eq!(texts(&page), wanted);
    }

    #[test]
    fn a_line_never_has_more_than_its_words() {
        let log = log(&[
            (
                "node.connected",
                json!({"node_id": "n1", "network": {"address": "PRIVATE"},
                "specs": {"hostname": "PRIVATE"}, "models": ["PRIVATE"]}),
            ),
            (
                "node.remote_request",
                json!({"node_id": "n1", "state": "asked",
                "summary": "PRIVATE", "error": "PRIVATE"}),
            ),
            (
                "node.local_activity",
                json!({"node_id": "n1", "busy": true, "reasons": ["PRIVATE"]}),
            ),
            ("update.failed", json!({"error": "PRIVATE"})),
            (
                "job.updated",
                json!({"job_id": "PRIVATE", "status": "completed"}),
            ),
            (
                "job.updated",
                json!({"job_id": "PRIVATE", "status": "completed"}),
            ),
            (
                "roles.changed",
                json!({"give": {"id": "mod", "node": "n1"}}),
            ),
            ("node.disconnected", json!({"node_id": "PRIVATE"})),
        ]);
        let page = read(&log, &Query::default(), &names()).unwrap();
        assert_eq!(
            texts(&page),
            [
                "A node that is gone went offline.",
                "Desk got the role Mods.",
                "A job finished.",
                "An update of eef did not work.",
                "Desk was asked to change a setting.",
                "Desk connected.",
            ]
        );
        assert!(!page.to_string().contains("PRIVATE"));
        assert_eq!(page["next_before"], Value::Null);
        let tones: Vec<_> = page["lines"].as_array().unwrap().iter().collect();
        let tones: Vec<_> = tones.iter().map(|line| line["tone"].as_str()).collect();
        assert_eq!(
            tones,
            [
                Some("warn"),
                None,
                Some("good"),
                Some("bad"),
                None,
                Some("good")
            ]
        );
    }

    #[test]
    fn pages_follow_each_other_without_gaps() {
        let mut events = vec![];
        for _ in 0..5 {
            events.push(("node.connected", json!({"node_id": "n1"})));
            // Neither of these is a line.
            events.push(("node.submission", json!({"node_id": "n1"})));
            events.push(("job.updated", json!({"status": "running"})));
        }
        let log = log(&events);
        let (mut before, mut seen) = (None, vec![]);
        loop {
            let query = Query {
                before,
                limit: Some(2),
            };
            let page = read(&log, &query, &names()).unwrap();
            let lines = page["lines"].as_array().unwrap();
            assert!(lines.len() <= 2);
            seen.extend(lines.iter().map(|line| line["seq"].as_u64().unwrap()));
            before = page["next_before"].as_u64();
            if before.is_none() {
                break;
            }
        }
        assert_eq!(seen, [13, 10, 7, 4, 1]);
    }
}
