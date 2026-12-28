//! First-run profile presets: a small, versioned, deterministic table of what a
//! person may want this PC to do. A preset is only a proposal: it lists the
//! exact existing owner commands that would make the change, and runs none of
//! them. No model, download, permission or grant follows from a preset.
use crate::permission_commands::Feature;
use anyhow::{Result, bail};
use clap::ValueEnum;
use serde_json::{Value, json};

/// Bump when a preset's meaning changes, so a saved suggestion can be checked.
pub const PRESETS_VERSION: u32 = 1;

pub struct Preset {
    pub id: &'static str,
    pub title: &'static str,
    pub summary: &'static str,
    /// Whole features the owner would allow with `eefn permissions allow`.
    pub allow: &'static [Feature],
    /// Plain notes about steps that stay separate owner choices.
    pub notes: &'static [&'static str],
}

const MODELS: &str = "Models stay your choice: no model is downloaded or selected by a preset. Use `eefn models` to choose one yourself.";
const LISTENING: &str = "Listening consent stays a separate choice and stays off until you turn it on with `eefn listening`.";

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "minimal",
        title: "Minimal: just connect",
        summary: "Join your eef network with nothing extra enabled.",
        allow: &[],
        notes: &[MODELS],
    },
    Preset {
        id: "main-pc",
        title: "My main PC",
        summary: "The PC you type requests on; coordinator and input on one PC.",
        allow: &[],
        notes: &[
            "Same-PC setup is shown by `eefn setup --local`; it changes nothing by itself.",
            MODELS,
        ],
    },
    Preset {
        id: "share-compute",
        title: "Share this PC's models",
        summary: "Let your other nodes use the models you choose to share from this PC.",
        allow: &[Feature::InterpreterSharing],
        notes: &[
            "Each request still needs owner approval; sharing a model never shares files, devices or other features.",
            MODELS,
        ],
    },
    Preset {
        id: "sensor-node",
        title: "Sensor node",
        summary: "A PC with a camera or microphone that reports bounded events.",
        allow: &[Feature::Camera, Feature::Microphone],
        notes: &[
            LISTENING,
            "Camera and microphone resources are configured with `eefn camera` and `eefn relay`.",
        ],
    },
    Preset {
        id: "remote-target",
        title: "Remote control target",
        summary: "A PC you manage from another PC: updates and app restarts.",
        allow: &[Feature::RemoteManagement, Feature::RemoteUpdates],
        notes: &[
            "Whoever runs the coordinator chooses the update file, which is a program. Use this only for somebody you trust with the whole PC.",
            "Remote updates never install prereleases automatically.",
        ],
    },
];

#[derive(Clone, Debug, clap::Subcommand)]
pub enum Action {
    /// List the profile presets; changes nothing.
    List {},
    /// Show the exact existing commands a preset would use; runs none of them.
    Propose { preset: String },
    /// Ask an OpenAI-compatible endpoint you name to suggest one preset; applies nothing.
    Suggest(crate::profile_suggest::SuggestArgs),
}

pub fn feature_name(feature: Feature) -> String {
    feature
        .to_possible_value()
        .map(|value| value.get_name().to_owned())
        .unwrap_or_default()
}

pub fn find(id: &str) -> Result<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id).ok_or_else(|| {
        let known: Vec<_> = PRESETS.iter().map(|p| p.id).collect();
        anyhow::anyhow!(
            "Unknown profile preset {id}; choose one of: {}",
            known.join(", ")
        )
    })
}

pub fn list() -> Value {
    json!({
        "schema_version": 1,
        "report_type": "profile_presets",
        "presets_version": PRESETS_VERSION,
        "success": true,
        "presets": PRESETS.iter().map(|p| json!({"id":p.id,"title":p.title,"summary":p.summary})).collect::<Vec<_>>(),
        "note": "A preset is a proposal only. `eefn profile propose PRESET` shows the exact commands; nothing runs until you run them.",
    })
}

pub fn propose(id: &str) -> Result<Value> {
    if id.is_empty() || id.len() > 64 {
        bail!("Profile preset names are 1-64 characters");
    }
    let preset = find(id)?;
    let commands: Vec<String> = preset
        .allow
        .iter()
        .map(|f| format!("eefn permissions allow {}", feature_name(*f)))
        .collect();
    Ok(json!({
        "schema_version": 1,
        "report_type": "profile_proposal",
        "presets_version": PRESETS_VERSION,
        "success": true,
        "preset": preset.id,
        "title": preset.title,
        "summary": preset.summary,
        "commands": commands,
        "notes": preset.notes,
        "applied": false,
        "note": "Nothing was changed. Check `eefn permissions show` first, then run the commands you want; each uses its existing owner consent. `eefn permissions deny FEATURE` turns a feature off again.",
    }))
}

/// Plain text for people; `--json` keeps the structured report.
pub fn render(view: &Value) -> String {
    let mut out = String::new();
    if view["success"] == false {
        if let Some(request) = view.get("request") {
            out.push_str("Exact request that would be sent:\n");
            out.push_str(&serde_json::to_string_pretty(request).unwrap_or_default());
            out.push('\n');
        }
        out.push_str(view["message"].as_str().unwrap_or_default());
        out.push('\n');
        return out;
    }
    if view["report_type"] == "profile_presets" {
        for preset in view["presets"].as_array().into_iter().flatten() {
            out.push_str(&format!(
                "{:<14} {}: {}\n",
                preset["id"].as_str().unwrap_or_default(),
                preset["title"].as_str().unwrap_or_default(),
                preset["summary"].as_str().unwrap_or_default()
            ));
        }
    } else {
        if view["report_type"] == "profile_suggestion" {
            out.push_str(&format!(
                "Suggested by {} at {} (untrusted; review before running anything)\n",
                view["suggested_by"]["model"].as_str().unwrap_or_default(),
                view["suggested_by"]["host"].as_str().unwrap_or_default()
            ));
        }
        out.push_str(&format!(
            "{}: {}\n",
            view["title"].as_str().unwrap_or_default(),
            view["summary"].as_str().unwrap_or_default()
        ));
        let commands = view["commands"].as_array().cloned().unwrap_or_default();
        if commands.is_empty() {
            out.push_str("No permission changes.\n");
        }
        for command in commands {
            out.push_str(&format!("  {}\n", command.as_str().unwrap_or_default()));
        }
        for note in view["notes"].as_array().into_iter().flatten() {
            out.push_str(&format!("- {}\n", note.as_str().unwrap_or_default()));
        }
    }
    out.push_str(view["note"].as_str().unwrap_or_default());
    out.push('\n');
    out
}

pub async fn execute(action: &Action) -> Result<Value> {
    match action {
        Action::List {} => Ok(list()),
        Action::Propose { preset } => propose(preset),
        Action::Suggest(args) => crate::profile_suggest::suggest(args).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_unique_and_only_name_real_features() {
        let mut ids: Vec<_> = PRESETS.iter().map(|p| p.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), PRESETS.len());
        for preset in PRESETS {
            for feature in preset.allow {
                let name = feature_name(*feature);
                assert!(!name.is_empty());
                assert_eq!(Feature::from_str(&name, false).unwrap(), *feature);
            }
        }
        assert!(find("minimal").unwrap().allow.is_empty());
    }

    #[test]
    fn proposal_lists_exact_commands_and_changes_nothing() {
        let view = propose("remote-target").unwrap();
        assert_eq!(view["applied"], false);
        assert_eq!(
            view["commands"],
            json!([
                "eefn permissions allow remote-management",
                "eefn permissions allow remote-updates"
            ])
        );
        let sensor = propose("sensor-node").unwrap();
        assert!(
            sensor["notes"][0]
                .as_str()
                .unwrap()
                .contains("Listening consent")
        );
        let text = render(&propose("minimal").unwrap());
        assert!(text.contains("No permission changes."));
        assert!(text.contains("Nothing was changed."));
        // No preset proposes deny, grants, models or downloads.
        for preset in PRESETS {
            for command in propose(preset.id).unwrap()["commands"].as_array().unwrap() {
                assert!(
                    command
                        .as_str()
                        .unwrap()
                        .starts_with("eefn permissions allow ")
                );
            }
        }
    }

    #[test]
    fn unknown_or_invalid_presets_are_refused() {
        let error = propose("everything").unwrap_err().to_string();
        assert!(
            error.contains("Unknown profile preset everything"),
            "{error}"
        );
        assert!(error.contains("minimal"), "{error}");
        assert!(propose("").is_err());
        assert!(propose(&"a".repeat(65)).is_err());
        assert_eq!(list()["presets"].as_array().unwrap().len(), PRESETS.len());
        assert!(render(&list()).starts_with("minimal"));
    }
}
