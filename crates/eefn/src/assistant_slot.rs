//! Generic assistant slot. In this release it is display and preference only:
//! eef never downloads, installs or runs an assistant. eef is eve's extensible
//! framework, and eve is the recommended assistant, but it stays a separate,
//! optional module. Any assistant that registers through eef's typed services
//! can fill the slot by an explicit owner action.
use anyhow::{Result, bail};
use serde_json::{Value, json};

/// The recommended assistant for this framework. This names a separate,
/// optional module; it never selects, installs or starts anything.
pub const RECOMMENDED: &str = "eve";
const FRAMEWORK: &str = "eef = eve's extensible framework";
const RECOMMENDATION: &str = "recommended: eef with eve";
const NOTE: &str = "eve is a separate, optional module. eef never downloads, installs or runs an assistant by itself. Assistant registration is not available in this release; once it is, binding a registered assistant will be an explicit owner action.";

#[derive(Clone, Debug, clap::Subcommand)]
pub enum Action {
    /// Show the assistant slot and the recommended assistant; changes nothing.
    Show {},
    /// Bind a registered assistant provider. Refused: registration is not available yet.
    Bind {
        #[arg(long)]
        provider: String,
    },
}

/// Read-only view of the slot. No assistant provider registry exists yet, so
/// nothing can be bound, and this command installs nothing.
pub fn report() -> Value {
    json!({
        "schema_version": 1,
        "report_type": "assistant_slot",
        "framework": FRAMEWORK,
        "recommended": RECOMMENDED,
        "recommendation": RECOMMENDATION,
        "bound": null,
        "registered_providers": [],
        "automatic_install": false,
        "success": true,
        "note": NOTE,
    })
}

/// Binding requires a provider that has registered with this node. None can
/// register yet, so every request is refused without changing anything.
pub fn bind(provider: &str) -> Result<Value> {
    let valid = !provider.is_empty()
        && provider.len() <= 64
        && provider
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !valid {
        bail!("Assistant provider names use 1-64 lowercase letters, digits, '-' or '_'");
    }
    bail!(
        "No assistant provider named {provider} is registered with this node; nothing was changed. Assistant registration is not available in this release, and eef never installs an assistant ({RECOMMENDATION})."
    )
}

/// Plain text for people; `--json` keeps the structured report.
pub fn render(view: &Value) -> String {
    let text = |key: &str| view[key].as_str().unwrap_or_default().to_owned();
    let bound = view["bound"].as_str().unwrap_or("none");
    format!(
        "{}\n{}\nBound assistant: {bound}\n{}\n",
        text("framework"),
        text("recommendation"),
        text("note")
    )
}

pub fn execute(action: &Action) -> Result<Value> {
    match action {
        Action::Show {} => Ok(report()),
        Action::Bind { provider } => bind(provider),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_recommends_eve_without_installing_or_binding_anything() {
        let view = report();
        assert_eq!(view["recommended"], "eve");
        assert_eq!(view["framework"], "eef = eve's extensible framework");
        assert_eq!(view["recommendation"], "recommended: eef with eve");
        assert!(
            view.get("installed").is_none(),
            "no unchecked installation claim"
        );
        assert_eq!(view["automatic_install"], false);
        assert!(view["bound"].is_null());
        assert_eq!(view["registered_providers"], json!([]));
        assert_eq!(execute(&Action::Show {}).unwrap(), view);
        let text = render(&view);
        assert!(text.starts_with("eef = eve's extensible framework\nrecommended: eef with eve\n"));
        assert!(text.contains("\nBound assistant: none\n"));
        assert!(!text.contains("not installed"));
    }

    #[test]
    fn binding_is_refused_until_a_provider_registers() {
        let longest = "a".repeat(64);
        for provider in ["eve", "other-assistant", longest.as_str()] {
            let error = execute(&Action::Bind {
                provider: provider.into(),
            })
            .unwrap_err()
            .to_string();
            assert!(error.contains("is registered with this node"), "{error}");
            assert!(error.contains("nothing was changed"), "{error}");
        }
        for invalid in ["", "Eve", "../x", &"a".repeat(65)] {
            let error = bind(invalid).unwrap_err().to_string();
            assert!(error.starts_with("Assistant provider names use"), "{error}");
        }
    }
}
