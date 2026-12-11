//! Role-based model picking for each model part of a plan.
//!
//! Each model part (`llm.infer` or `vlm.analyze`) is placed on its own, not the
//! whole job at once. A part's role is the one its request names
//! (`model_role`), or else the owner's default role for that kind of part
//! (`model_roles.parts`). The owner can pin a role to an exact model
//! (`model_roles.pins`); a pin wins over every automatic choice, and a request
//! that names a different model is refused rather than silently changed. Why a
//! model was chosen is recorded in the reviewed plan, so the owner sees it
//! before approving.
//!
//! ```yaml
//! model_roles:
//!   parts:
//!     llm.infer: general
//!     vlm.analyze: vision
//!   pins:
//!     general: {model_id: qwen2.5-7b, backend: llamacpp}
//! ```
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const MODEL_CAPABILITIES: [&str; 2] = ["llm.infer", "vlm.analyze"];
const MAX_ENTRIES: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRoles {
    /// Default role per kind of model part.
    #[serde(default)]
    pub parts: BTreeMap<String, String>,
    /// Owner pins: a role always uses this exact model.
    #[serde(default)]
    pub pins: BTreeMap<String, Pin>,
}

pub(crate) fn identifier(value: &str, what: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && value.len() <= 64
            && value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')),
        "{what} must be a bounded ASCII identifier"
    );
    Ok(())
}

impl ModelRoles {
    pub fn parse(value: Option<&Value>) -> Result<Self> {
        let roles: Self = match value {
            None | Some(Value::Null) => Self::default(),
            Some(value) => serde_json::from_value(value.clone())
                .context("model_roles must hold only parts and pins")?,
        };
        roles.validate()?;
        Ok(roles)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.parts.len() <= MAX_ENTRIES && self.pins.len() <= MAX_ENTRIES,
            "model_roles holds at most {MAX_ENTRIES} parts and pins"
        );
        for (capability, role) in &self.parts {
            ensure!(
                MODEL_CAPABILITIES.contains(&capability.as_str()),
                "model_roles.parts names model parts only (llm.infer, vlm.analyze)"
            );
            identifier(role, "model role")?;
        }
        for (role, pin) in &self.pins {
            identifier(role, "model role")?;
            eefn::model_selection::validate_id(&pin.model_id)?;
            if let Some(backend) = &pin.backend {
                identifier(backend, "model backend")?;
            }
            if let Some(node) = &pin.node_id {
                eefn::network::validate_remote_node_id(node)
                    .or_else(|error| if node == "local" { Ok(()) } else { Err(error) })?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// The owner pinned the part's role to this model.
    OwnerPin,
    /// The request named the model.
    RequestedModel,
    /// The request named the role; only models with that role were eligible.
    RequestedRole,
    /// The owner's default role for this kind of part.
    PartRole,
    /// No model had the owner's default role; the best eligible model was used.
    PartRoleUnavailable,
    /// No role applies; the best eligible model was used.
    BestAvailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleSource {
    Request,
    OwnerDefault,
}

/// Why a part got its model; part of the reviewed plan and its digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub task_id: String,
    pub basis: Basis,
    pub role: Option<String>,
    pub role_source: Option<RoleSource>,
    /// Matching models considered, best first.
    pub candidates: u32,
    pub note: String,
}

impl Selection {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.task_id.is_empty() && self.task_id.len() <= 128,
            "invalid selection task"
        );
        if let Some(role) = &self.role {
            identifier(role, "model role")?;
        }
        ensure!(
            self.role.is_some() == self.role_source.is_some(),
            "a selection role needs its source"
        );
        ensure!(
            self.note.len() <= 512 && !self.note.chars().any(char::is_control),
            "invalid selection note"
        );
        Ok(())
    }
}

/// How one part is routed, decided before looking at candidates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub basis: Basis,
    pub role: Option<String>,
    pub role_source: Option<RoleSource>,
    /// Only models with this role are eligible.
    pub role_filter: Option<String>,
    pub pin: Option<Pin>,
    /// If no model has the role, retry without it (owner default roles only).
    pub fallback_without_role: bool,
}

/// Decide a model part's role, pin and basis. Refuses when an owner pin and
/// the request disagree; the owner's pin is never silently overridden.
pub fn decide(
    roles: &ModelRoles,
    capability: &str,
    requested_model: Option<&str>,
    requested_role: Option<&str>,
    requested_backend: Option<&str>,
    requested_node: Option<&str>,
) -> Result<Decision> {
    let (role, role_source) = match requested_role {
        Some(role) => (Some(role.to_owned()), Some(RoleSource::Request)),
        None => match roles.parts.get(capability) {
            Some(role) => (Some(role.clone()), Some(RoleSource::OwnerDefault)),
            None => (None, None),
        },
    };
    let pin = role.as_ref().and_then(|role| roles.pins.get(role)).cloned();
    if let (Some(pin), Some(role)) = (&pin, &role) {
        let conflict = |what: &str, requested: &str, pinned: &str| {
            format!(
                "The owner pinned role {role} to {what} {pinned}; this request names {requested}. Change the pin (model_roles.pins) or the request; nothing was substituted."
            )
        };
        if let Some(model) = requested_model.filter(|m| *m != pin.model_id) {
            bail!(conflict("model", model, &pin.model_id))
        }
        if let (Some(requested), Some(pinned)) = (requested_backend, &pin.backend) {
            if requested != pinned {
                bail!(conflict("backend", requested, pinned))
            }
        }
        if let (Some(requested), Some(pinned)) = (requested_node, &pin.node_id) {
            if requested != pinned {
                bail!(conflict("eef node", requested, pinned))
            }
        }
        return Ok(Decision {
            basis: Basis::OwnerPin,
            role: Some(role.clone()),
            role_source,
            role_filter: None,
            pin: Some(pin.clone()),
            fallback_without_role: false,
        });
    }
    let requested = role_source == Some(RoleSource::Request);
    let basis = match (requested_model, &role, requested) {
        (Some(_), _, _) => Basis::RequestedModel,
        (None, Some(_), true) => Basis::RequestedRole,
        (None, Some(_), false) => Basis::PartRole,
        (None, None, _) => Basis::BestAvailable,
    };
    Ok(Decision {
        basis,
        // A requested role is strict; an owner default role is a preference,
        // except when the request also names its own model.
        role_filter: if requested || requested_model.is_none() {
            role.clone()
        } else {
            None
        },
        fallback_without_role: !requested && role.is_some() && requested_model.is_none(),
        role,
        role_source,
        pin: None,
    })
}

/// A short reason for the owner, recorded with the selection.
pub fn note(decision: &Decision, model: &str, backend: &str, node: &str) -> String {
    let role = decision.role.as_deref().unwrap_or("");
    let chosen = format!("{model} ({backend}) on {node}");
    let text = match decision.basis {
        Basis::OwnerPin => format!("Owner pin for role {role}: {chosen}"),
        Basis::RequestedModel => format!("The request names this model: {chosen}"),
        Basis::RequestedRole => {
            format!("Best eligible model with the requested role {role}: {chosen}")
        }
        Basis::PartRole => {
            format!("Best eligible model with the owner's role {role} for this part: {chosen}")
        }
        Basis::PartRoleUnavailable => format!(
            "No eligible model has the owner's role {role} for this part; best eligible model: {chosen}"
        ),
        Basis::BestAvailable => format!("No role applies; best eligible model: {chosen}"),
    };
    text.chars().take(512).collect()
}

/// A clear refusal when no model is eligible for a part.
pub fn refusal(
    task_id: &str,
    capability: &str,
    decision: &Decision,
    status: &str,
    stale: usize,
) -> String {
    let what = match (&decision.pin, &decision.role_filter) {
        (Some(pin), _) => format!(
            "the model {} pinned by the owner for role {}",
            pin.model_id,
            decision.role.as_deref().unwrap_or("")
        ),
        (None, Some(role)) => format!("a model with role {role}"),
        (None, None) => "a matching model".into(),
    };
    let why = if stale > 0 {
        "matching models are registered, but their eef nodes are not reachable right now or no longer offer them".to_owned()
    } else {
        match status {
            "only_borrowed_nodes_match" => {
                "only borrowed or busy eef nodes have one; they run only work that names them"
                    .into()
            }
            "all_matching_gates_full" => {
                "every matching model is at its request limit; try again later".into()
            }
            _ => "no connected eef node has one".into(),
        }
    };
    format!(
        "No eligible model for part {task_id} ({capability}): it needs {what}, and {why}. Nothing was planned or started."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn roles() -> ModelRoles {
        ModelRoles::parse(Some(&json!({
            "parts":{"llm.infer":"general","vlm.analyze":"vision"},
            "pins":{"vision":{"model_id":"llava","backend":"ollama"}}
        })))
        .unwrap()
    }

    #[test]
    fn owner_pins_win_and_conflicting_requests_are_refused() {
        let pinned = decide(&roles(), "vlm.analyze", None, None, None, None).unwrap();
        assert_eq!(pinned.basis, Basis::OwnerPin);
        assert_eq!(pinned.pin.as_ref().unwrap().model_id, "llava");
        assert_eq!(pinned.role_source, Some(RoleSource::OwnerDefault));
        assert_eq!(
            decide(&roles(), "vlm.analyze", Some("llava"), None, None, None)
                .unwrap()
                .basis,
            Basis::OwnerPin
        );
        let refused = decide(&roles(), "vlm.analyze", Some("other"), None, None, None).unwrap_err();
        assert!(
            refused.to_string().contains("nothing was substituted"),
            "{refused}"
        );
        assert!(decide(&roles(), "vlm.analyze", None, None, Some("llamacpp"), None).is_err());
        // A requested role with a pin uses the pin too.
        assert_eq!(
            decide(&roles(), "llm.infer", None, Some("vision"), None, None)
                .unwrap()
                .basis,
            Basis::OwnerPin
        );
    }

    #[test]
    fn requested_roles_are_strict_and_owner_defaults_fall_back() {
        let requested = decide(&roles(), "llm.infer", None, Some("coder"), None, None).unwrap();
        assert_eq!(
            (requested.basis, requested.role_filter.as_deref()),
            (Basis::RequestedRole, Some("coder"))
        );
        assert!(!requested.fallback_without_role);
        let default = decide(&roles(), "llm.infer", None, None, None, None).unwrap();
        assert_eq!(
            (default.basis, default.role_filter.as_deref()),
            (Basis::PartRole, Some("general"))
        );
        assert!(default.fallback_without_role);
        let named = decide(&roles(), "llm.infer", Some("qwen"), None, None, None).unwrap();
        assert_eq!(
            (named.basis, named.role_filter),
            (Basis::RequestedModel, None)
        );
        let none = decide(&ModelRoles::default(), "llm.infer", None, None, None, None).unwrap();
        assert_eq!((none.basis, none.role), (Basis::BestAvailable, None));
    }

    #[test]
    fn configuration_is_bounded_and_refusals_are_clear() {
        for bad in [
            json!({"parts":{"system_info":"x"}}),
            json!({"parts":{"llm.infer":"bad role"}}),
            json!({"pins":{"r":{"model_id":""}}}),
            json!({"pins":{"r":{"model_id":"m","extra":1}}}),
            json!({"other":{}}),
        ] {
            assert!(ModelRoles::parse(Some(&bad)).is_err(), "{bad}");
        }
        assert_eq!(ModelRoles::parse(None).unwrap(), ModelRoles::default());
        let decision = decide(&roles(), "vlm.analyze", None, None, None, None).unwrap();
        let text = refusal(
            "t1",
            "vlm.analyze",
            &decision,
            "only_borrowed_nodes_match",
            0,
        );
        assert!(
            text.contains("llava") && text.contains("borrowed"),
            "{text}"
        );
        assert!(
            refusal("t1", "llm.infer", &decision, "no_matching_model", 2)
                .contains("not reachable right now")
        );
        let selection = Selection {
            task_id: "t1".into(),
            basis: Basis::PartRole,
            role: Some("general".into()),
            role_source: None,
            candidates: 1,
            note: String::new(),
        };
        assert!(selection.validate().is_err());
    }
}
