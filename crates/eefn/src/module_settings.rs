//! What a module may change of this eef node for the person here
//! (docs/MODULE-SETTINGS.md): some permissions, and which camera and
//! microphone eef uses. Never by itself: crate::module_link takes a change
//! only right after the person did something on the module's own page.
use crate::media_devices;
use crate::permission_commands::{Feature, PermissionCommand, PermissionRequest};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// How long what the person did counts. A model may have to load first.
const COUNTS: Duration = Duration::from_secs(300);
/// Changes after one thing the person did.
const MAX_CHANGES: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// The person asked for exactly this.
    Asked,
    /// Something they asked for cannot be done without it.
    Needed,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum What {
    Permission {
        feature: Feature,
        on: bool,
    },
    Device {
        kind: media_devices::Kind,
        name: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub what: What,
    pub why: Why,
}

/// What a module may turn on, and what it may only turn off: with those two
/// it could give itself everything else. The rest is not a module's at all.
fn on(feature: Feature) -> Option<bool> {
    match feature {
        Feature::FilesystemRead
        | Feature::Applications
        | Feature::HttpRequests
        | Feature::SpeechToText
        | Feature::WakeOnLan
        | Feature::Microphone
        | Feature::AudioOutput
        | Feature::TextToSpeech
        | Feature::Camera
        | Feature::ScreenCapture
        | Feature::InputControl => Some(true),
        Feature::FilesystemWrite | Feature::ProcessExecution => Some(false),
        Feature::PeerTransfers
        | Feature::RemoteUpdates
        | Feature::RemoteManagement
        | Feature::RemoteRepairSetupPolicy
        | Feature::InterpreterSharing => None,
    }
}

impl Change {
    pub fn validate(&self) -> Result<()> {
        if let What::Permission { feature, on: yes } = &self.what {
            let may = on(*feature).context("no module can change that permission")?;
            ensure!(
                may || !yes,
                "a module can only turn that off; the person turns it on under Permissions"
            );
        }
        Ok(())
    }

    fn words(&self, module: &str) -> String {
        let why = match self.why {
            Why::Asked => "you asked for it",
            Why::Needed => "something you asked for needs it",
        };
        let what = match &self.what {
            What::Permission { feature, on } => {
                let to = if *on { "on" } else { "off" };
                format!("turned the permission \"{}\" {to}", feature.label())
            }
            What::Device { kind, .. } => format!("chose another {}", kind.word()),
        };
        format!("{module} {what}: {why}")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Show {
    /// The cameras and microphones too, which takes a moment.
    #[serde(default)]
    pub devices: bool,
}

/// When the person last did something on the module's page here, and how many
/// changes that still allows.
#[derive(Default)]
pub struct Present(Option<(Instant, u32)>);

impl Present {
    pub fn did_something(&mut self) {
        self.0 = Some((Instant::now(), MAX_CHANGES));
    }

    pub fn take(&mut self) -> Result<()> {
        let left = self.0.as_mut().filter(|(at, _)| at.elapsed() < COUNTS);
        let (_, left) = left.context("only right after the person here asked for something")?;
        ensure!(*left > 0, "too many changes for one thing they asked");
        *left -= 1;
        Ok(())
    }
}

impl crate::NodeService {
    /// The permissions a module may change, and the cameras and microphones if
    /// it asks for them. With a change, how it is after that.
    pub(crate) async fn module_settings(
        &self,
        module: &str,
        show: Show,
        change: Option<Change>,
    ) -> Result<Value> {
        let engine = self.model_engine();
        if let Some(change) = &change {
            change.validate()?;
            match &change.what {
                What::Permission { feature, on } => {
                    let shown = self.permissions_here(PermissionCommand::Show {})?;
                    let digest = shown["saved_digest"].as_str().unwrap_or_default();
                    self.permissions_here(PermissionCommand::Set {
                        feature: *feature,
                        enabled: *on,
                        expected_digest: digest.to_owned(),
                    })?;
                }
                What::Device { kind, name } => {
                    let shown = media_devices::report(&self.config_path, engine.as_deref()).await?;
                    if let Some(name) = name {
                        let found = shown[kind.word()]["found"].as_array();
                        ensure!(
                            found.is_some_and(|found| found.iter().any(|f| f == name)),
                            "there is no {} with that name now",
                            kind.word()
                        );
                    }
                    let (kind, name) = (*kind, name.clone());
                    let action = media_devices::Action::Use { kind, name };
                    media_devices::act(&self.config_path, engine.as_deref(), &action).await?;
                }
            }
            let logged = crate::remote_requests::Logged {
                at_ms: crate::protocol::now_ms(),
                action: "module_settings".into(),
                summary: change.words(module),
                how: "here".into(),
                applied: true,
                error: None,
            };
            if let Err(error) = crate::remote_requests::log(&self.config_path, logged) {
                tracing::warn!(%error, "could not log what a module changed");
            }
        }
        let shown = self.permissions_here(PermissionCommand::Show {})?;
        let mut permissions = serde_json::Map::new();
        for row in shown["features"].as_array().into_iter().flatten() {
            let feature: Feature = serde_json::from_value(row["feature"].clone())?;
            if let Some(may) = on(feature) {
                let name = row["feature"].as_str().unwrap_or_default().to_owned();
                permissions.insert(
                    name,
                    json!({"on": row["applied"] != "disabled", "may_turn_on": may}),
                );
            }
        }
        // Its own list, so it opens nothing it could not use then.
        let commands = crate::module_commands::effective(&self.config_path);
        let commands = commands.modules.get(module).cloned().unwrap_or_default();
        let mut now = json!({"permissions": permissions, "commands": commands});
        if show.devices {
            let devices = media_devices::report(&self.config_path, engine.as_deref()).await?;
            now["devices"] =
                json!({"camera": devices["camera"], "microphone": devices["microphone"]});
        }
        Ok(now)
    }

    fn permissions_here(&self, command: PermissionCommand) -> Result<Value> {
        let runtime = self.live.lock().unwrap()["runtime_id"].clone();
        self.permission_command(
            PermissionRequest {
                schema_version: 1,
                expected_node_id: self.node_id.clone(),
                expected_runtime_id: runtime
                    .as_str()
                    .context("this eef node is still starting")?
                    .to_owned(),
                command,
            },
            false,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn permission(feature: &str, on: bool) -> Result<()> {
        let change =
            json!({"what": {"permission": {"feature": feature, "on": on}}, "why": "asked"});
        serde_json::from_value::<Change>(change)?.validate()
    }

    #[test]
    fn a_module_cannot_open_what_would_give_it_everything() {
        for feature in ["camera", "microphone", "applications", "filesystem_read"] {
            permission(feature, true).unwrap();
            permission(feature, false).unwrap();
        }
        for feature in ["filesystem_write", "process_execution"] {
            assert!(permission(feature, true).is_err(), "{feature}");
            permission(feature, false).unwrap();
        }
        for feature in [
            "remote_management",
            "remote_repair_setup_policy",
            "remote_updates",
            "peer_transfers",
            "interpreter_sharing",
            "bypass",
        ] {
            assert!(permission(feature, true).is_err(), "{feature}");
            assert!(permission(feature, false).is_err(), "{feature}");
        }
        // It has to say why.
        let without = json!({"what": {"device": {"kind": "camera", "name": null}}});
        assert!(serde_json::from_value::<Change>(without).is_err());
    }

    #[test]
    fn a_change_needs_the_person_and_one_thing_allows_a_few() {
        let mut present = Present::default();
        assert!(present.take().is_err(), "nobody asked for anything");
        present.did_something();
        for _ in 0..MAX_CHANGES {
            present.take().unwrap();
        }
        assert!(present.take().is_err());
        present.did_something();
        present.take().unwrap();
        if let Some(long_ago) = Instant::now().checked_sub(COUNTS) {
            present.0 = Some((long_ago, 1));
            assert!(present.take().is_err(), "too long ago");
        }
    }

    #[test]
    fn what_changed_is_said_plainly() {
        let what = What::Permission {
            feature: Feature::Camera,
            on: true,
        };
        let why = Why::Needed;
        assert_eq!(
            Change { what, why }.words("a.b"),
            "a.b turned the permission \"Camera\" on: something you asked for needs it"
        );
    }
}
