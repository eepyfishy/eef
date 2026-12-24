//! What this PC's enabled modules offer, told to the coordinator when a
//! session starts and again when it changes (docs/MODULE-APIS.md). It
//! describes; it carries no module data, files or settings and grants nothing.
use crate::modules::{Kind, State, known_manifests, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

/// The whole report, as JSON. Descriptions of operations go first when a PC
/// has more to say.
pub const MAX_BYTES: usize = 48 * 1024;
const MAX_MODULES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub id: String,
    pub version: String,
    pub kind: Kind,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Permissions of that PC it needs; it does not say that they are on.
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub apis: Vec<Api>,
    /// Whether its helper program runs; None for a module without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_running: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Api {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub operations: Vec<Operation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Operation {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

/// The enabled modules beside `config`; None when they cannot be read.
pub fn current(config: &Path) -> Option<Vec<Offer>> {
    let state = State::load(&State::path_for(config)).ok()?;
    let manifests = known_manifests(config, &state);
    let services = crate::module_services::report(config);
    let mut offers: Vec<Offer> = state
        .modules
        .iter()
        .filter(|(_, installed)| installed.enabled)
        .filter_map(|(id, _)| manifests.get(id))
        .take(MAX_MODULES)
        .map(|m| Offer {
            id: m.id.clone(),
            version: m.version.clone(),
            kind: m.kind,
            description: one_line(&m.description),
            capabilities: m.capabilities.clone(),
            permissions: m.permissions.clone(),
            apis: m
                .apis
                .iter()
                .map(|api| Api {
                    name: api.name.clone(),
                    version: api.version.clone(),
                    description: one_line(&api.description),
                    operations: api
                        .operations
                        .iter()
                        .map(|o| Operation {
                            name: o.name.clone(),
                            description: one_line(&o.description),
                        })
                        .collect(),
                })
                .collect(),
            helper_running: m.service.as_ref().map(|_| {
                services["services"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|s| s["module_id"] == m.id.as_str() && s["running"] == true)
            }),
        })
        .collect();
    if !fits(&offers) {
        for operation in offers
            .iter_mut()
            .flat_map(|o| &mut o.apis)
            .flat_map(|a| &mut a.operations)
        {
            operation.description.clear();
        }
    }
    while !fits(&offers) {
        // Still too much: the last module with APIs only names itself.
        let last = offers.iter_mut().rev().find(|o| !o.apis.is_empty())?;
        last.apis.clear();
    }
    Some(offers)
}

/// Line breaks and tabs become spaces: the coordinator takes plain text only.
fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn fits(offers: &[Offer]) -> bool {
    serde_json::to_vec(offers).is_ok_and(|bytes| bytes.len() <= MAX_BYTES)
}

/// A PC's report as the coordinator takes it: within bounds or not at all.
pub fn from_value(value: &Value) -> Option<Vec<Offer>> {
    let offers: Vec<Offer> = serde_json::from_value(value.clone()).ok()?;
    let plain = |text: &str| !text.chars().any(char::is_control);
    let sound = offers.len() <= MAX_MODULES
        && fits(&offers)
        && offers.iter().all(|offer| {
            let own = offer.id.split('.').next().unwrap_or_default();
            valid_id(&offer.id)
                && plain(&offer.version)
                && plain(&offer.description)
                && offer.apis.iter().all(|api| {
                    // A module speaks only for its own namespace.
                    api.name.split('.').next() == Some(own)
                        && plain(&api.name)
                        && plain(&api.version)
                        && plain(&api.description)
                        && api
                            .operations
                            .iter()
                            .all(|o| plain(&o.name) && plain(&o.description))
                })
        });
    sound.then_some(offers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn weather() -> Value {
        json!([{"id":"someone.weather","version":"1.2.0","kind":"capabilities",
            "description":"Weather","apis":[{"name":"someone.weather.forecast",
            "version":"1.2","operations":[{"name":"get","description":"The next days"}]}]}])
    }

    #[test]
    fn a_report_is_taken_whole_or_not_at_all() {
        let offers = from_value(&weather()).unwrap();
        assert_eq!(offers[0].apis[0].operations[0].name, "get");
        assert_eq!(from_value(&json!(offers)), Some(offers));
        assert_eq!(from_value(&json!([])), Some(vec![]));
        let mut other = weather();
        other[0]["apis"][0]["name"] = json!("eef.forecast");
        assert_eq!(from_value(&other), None, "another publisher's name");
        let mut long = weather();
        long[0]["description"] = json!("x".repeat(MAX_BYTES));
        assert_eq!(from_value(&long), None);
        let mut odd = weather();
        odd[0]["id"] = json!("Bad Id");
        assert_eq!(from_value(&odd), None);
        odd = weather();
        odd[0]["description"] = json!("two\nlines");
        assert_eq!(from_value(&odd), None);
        assert_eq!(
            one_line("two\nlines,\t one\u{7} text"),
            "two lines, one text"
        );
    }

    #[test]
    fn only_enabled_modules_are_told() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        assert_eq!(current(&config), Some(vec![]));
        std::fs::write(
            State::path_for(&config),
            json!({"schema_version":1,"modules":{
                "eef.chat":{"version":"0.5.0","kind":"capabilities","enabled":true},
                "eef.media":{"version":"0.5.0","kind":"capabilities","enabled":false}}})
            .to_string(),
        )
        .unwrap();
        let offers = current(&config).unwrap();
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].id, "eef.chat");
        assert_eq!(offers[0].version, crate::VERSION);
        assert_eq!(from_value(&json!(offers)), Some(offers));
    }
}
