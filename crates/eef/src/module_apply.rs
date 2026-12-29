//! Planning and applying module changes on an eef node from the coordinator
//! (docs/MODULES.md). The plan orders the steps: a module's requirements are
//! enabled before it, and modules that need one are disabled before it. Apply
//! runs the steps in order over the eef node's session and, if a step fails,
//! undoes the steps already done, newest first. Each eef node decides through
//! its own remote-settings switch (Disabled by default): where changes from
//! other PCs are off, nothing is sent and the plan lists the commands to run
//! at that PC instead.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub schema_version: u32,
    pub node_id: String,
    #[serde(default)]
    pub enable: Vec<String>,
    #[serde(default)]
    pub disable: Vec<String>,
    /// Bring the modules eef releases up to date there: these, or all with an
    /// empty list. Goes alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<Vec<String>>,
    /// False: plan only.
    #[serde(default)]
    pub apply: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub module: String,
    pub enable: bool,
    /// Why this step is in the plan: asked for, or needed by another step.
    pub reason: String,
    pub local_command: String,
}

/// What an eef node reported: each module's requirements and whether it is
/// enabled (`eefn modules list`).
#[derive(Clone, Debug, Default)]
pub struct Known {
    requires: BTreeMap<String, Vec<String>>,
    enabled: BTreeSet<String>,
}

impl Known {
    pub fn from_report(report: &Value) -> Result<Self> {
        let mut known = Self::default();
        for module in report["modules"].as_array().into_iter().flatten() {
            let Some(id) = module["id"].as_str() else {
                continue;
            };
            let requires = module["requires"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            known.requires.insert(id.to_owned(), requires);
            if module["enabled"] == true {
                known.enabled.insert(id.to_owned());
            }
        }
        if known.requires.is_empty() {
            bail!("the eef node reported no modules")
        }
        Ok(known)
    }
}

fn step(module: &str, enable: bool, reason: String) -> Step {
    Step {
        module: module.to_owned(),
        enable,
        reason,
        local_command: format!(
            "eefn modules {} {module}",
            if enable { "enable" } else { "disable" }
        ),
    }
}

/// The ordered steps for the request, given what the eef node has.
pub fn plan(known: &Known, enable: &[String], disable: &[String]) -> Result<Vec<Step>> {
    if let Some(both) = enable.iter().find(|id| disable.contains(id)) {
        bail!("{both} cannot be both enabled and disabled")
    }
    for id in enable.iter().chain(disable) {
        if !known.requires.contains_key(id) {
            bail!("the eef node has no module {id}")
        }
    }
    let mut enabled = known.enabled.clone();
    let mut steps = Vec::new();
    // Disable first: a module going away takes everything that needs it.
    fn disable_with_dependents(
        known: &Known,
        id: &str,
        reason: String,
        enabled: &mut BTreeSet<String>,
        steps: &mut Vec<Step>,
    ) {
        if !enabled.contains(id) {
            return;
        }
        let dependents: Vec<String> = enabled
            .iter()
            .filter(|other| known.requires[*other].iter().any(|need| need == id))
            .cloned()
            .collect();
        for dependent in dependents {
            disable_with_dependents(known, &dependent, format!("needs {id}"), enabled, steps);
        }
        enabled.remove(id);
        steps.push(step(id, false, reason));
    }
    for id in disable {
        disable_with_dependents(known, id, "asked for".into(), &mut enabled, &mut steps);
    }
    fn enable_with_requirements(
        known: &Known,
        id: &str,
        reason: String,
        disabled: &[String],
        enabled: &mut BTreeSet<String>,
        steps: &mut Vec<Step>,
        depth: usize,
    ) -> Result<()> {
        if enabled.contains(id) {
            return Ok(());
        }
        if depth > 16 {
            bail!("module requirements loop at {id}")
        }
        for need in &known.requires[id] {
            if disabled.contains(need) {
                bail!("{id} needs {need}, which is being disabled")
            }
            if !known.requires.contains_key(need) {
                bail!("{id} needs {need}, which the eef node does not have")
            }
            enable_with_requirements(
                known,
                need,
                format!("needed by {id}"),
                disabled,
                enabled,
                steps,
                depth + 1,
            )?;
        }
        enabled.insert(id.to_owned());
        steps.push(step(id, true, reason));
        Ok(())
    }
    for id in enable {
        enable_with_requirements(
            known,
            id,
            "asked for".into(),
            disable,
            &mut enabled,
            &mut steps,
            0,
        )?;
    }
    Ok(steps)
}

/// The step that undoes `step`.
pub fn undo(done: &Step) -> Step {
    step(&done.module, !done.enable, format!("undo {}", done.reason))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn known() -> Known {
        Known::from_report(&json!({"modules":[
            {"id":"eef.python","requires":[],"enabled":false},
            {"id":"eef.media","requires":["eef.python"],"enabled":false},
            {"id":"eef.input","requires":["eef.python"],"enabled":true},
            {"id":"eef.chat","requires":[],"enabled":false},
        ]}))
        .unwrap()
    }

    fn ids(steps: &[Step]) -> Vec<(String, bool)> {
        steps.iter().map(|s| (s.module.clone(), s.enable)).collect()
    }

    #[test]
    fn requirements_come_first_and_dependents_go_first() {
        let steps = plan(&known(), &["eef.media".into()], &[]).unwrap();
        assert_eq!(
            ids(&steps),
            vec![("eef.python".into(), true), ("eef.media".into(), true)]
        );
        assert_eq!(steps[0].reason, "needed by eef.media");
        assert_eq!(steps[1].local_command, "eefn modules enable eef.media");
        let mut with_python = known();
        with_python.enabled.insert("eef.python".into());
        let steps = plan(&with_python, &[], &["eef.python".into()]).unwrap();
        assert_eq!(
            ids(&steps),
            vec![("eef.input".into(), false), ("eef.python".into(), false)]
        );
        assert_eq!(undo(&steps[0]).enable, true);
    }

    #[test]
    fn conflicting_or_unknown_requests_are_refused() {
        assert!(plan(&known(), &["eef.chat".into()], &["eef.chat".into()]).is_err());
        assert!(plan(&known(), &["eef.unknown".into()], &[]).is_err());
        assert!(plan(&known(), &["eef.media".into()], &["eef.python".into()]).is_err());
        assert!(plan(&known(), &["eef.chat".into()], &[]).unwrap().len() == 1);
        assert!(
            plan(&known(), &[], &["eef.chat".into()])
                .unwrap()
                .is_empty()
        );
    }
}
