//! Work a module asks for (docs/MODULE-LINK.md). A proposal goes to the
//! coordinator, where it waits as an ordinary job until the owner allows it.
//! The module hears how it goes and what came of it, for its own jobs only.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

/// Asks the coordinator for work, or how it stands.
pub const WORK: &str = "module.work";
pub const MAX_PARTS: usize = 8;
/// Jobs of one module on one node that wait for the owner at once.
pub const MAX_WAITING: usize = 5;
/// What one part may give back. All parts fit in one line to the program.
pub const MAX_RESULT_BYTES: usize = 16 * 1024;
const MAX_TITLE: usize = 200;
const MAX_WHY: usize = 1000;
/// How often it looks how its jobs stand while there are any.
pub(crate) const LOOK: Duration = if cfg!(test) {
    Duration::from_millis(50)
} else {
    Duration::from_secs(3)
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub part: String,
    pub node: String,
    pub capability: String,
    pub action: String,
    #[serde(default = "nothing")]
    pub params: Value,
    /// Parts that have to be done first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
}

fn nothing() -> Value {
    Value::Object(Default::default())
}

/// What the module writes in `job.propose`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    /// In a few words, for the owner.
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    pub parts: Vec<Part>,
}

impl Proposal {
    pub fn validate(&self) -> Result<()> {
        let text = |text: &str, most: usize| {
            !text.trim().is_empty() && text.len() <= most && !text.chars().any(char::is_control)
        };
        ensure!(
            text(&self.title, MAX_TITLE) && self.why.as_deref().is_none_or(|w| text(w, MAX_WHY)),
            "a job has a title of at most {MAX_TITLE} bytes and a why of at most {MAX_WHY}, each on one line"
        );
        ensure!(
            (1..=MAX_PARTS).contains(&self.parts.len()),
            "a job has 1 to {MAX_PARTS} parts"
        );
        Ok(())
    }
}

/// From eefn to the coordinator. eefn fills in the module: it started the
/// program and knows which one is asking.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum Ask {
    Propose {
        module: String,
        job: String,
        proposal: Proposal,
    },
    Look {
        module: String,
        jobs: Vec<String>,
    },
    /// What it can ask for from here, by node.
    Commands {
        module: String,
    },
    /// The module no longer wants it. Only while it waits.
    Withdraw {
        module: String,
        job: String,
    },
}

/// A job the module still waits for, kept until it has heard the end.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Open {
    pub person: Option<String>,
    pub state: String,
}
pub(crate) type OpenJobs = BTreeMap<String, Open>;

/// The state to tell, from what the coordinator says and what was told
/// before. A waiting job that is gone was refused; one that had started is
/// lost, and nobody knows what came of it.
pub(crate) fn state<'a>(known: &str, now: &'a Value) -> &'a str {
    match now["state"].as_str() {
        Some(state) => state,
        None if known == "waiting" => "refused",
        None => "lost",
    }
}

pub(crate) fn open(state: &str) -> bool {
    ["waiting", "running"].contains(&state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_proposal_says_what_it_is_for_and_has_a_few_parts() {
        let proposal = |title: &str, parts: usize| Proposal {
            title: title.into(),
            why: None,
            parts: (0..parts)
                .map(|n| {
                    serde_json::from_value(json!({"part": format!("p{n}"), "node": "device-1",
                        "capability": "system.info", "action": "run"}))
                    .unwrap()
                })
                .collect(),
        };
        proposal("Look at the PC", 1).validate().unwrap();
        for wrong in [
            proposal(" ", 1),
            proposal("two\nlines", 1),
            proposal("Nothing", 0),
            proposal("Too much", MAX_PARTS + 1),
        ] {
            assert!(wrong.validate().is_err());
        }
    }

    #[test]
    fn a_job_that_is_gone_was_refused_only_while_it_waited() {
        assert_eq!(state("waiting", &json!(null)), "refused");
        assert_eq!(state("running", &json!(null)), "lost");
        assert_eq!(state("waiting", &json!({"state": "running"})), "running");
        assert!(open("waiting") && open("running") && !open("refused") && !open("succeeded"));
    }
}
