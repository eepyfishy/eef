//! Which camera and microphone eef uses at this PC (docs/DEVICES.md), by the
//! name Windows shows. Only the person at this PC chooses, so the choice is
//! kept in its own file beside the config, like crate::private_folders.
//!
//! One that is not connected is never replaced by another: that could show or
//! record something the person did not mean to.

use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const FILE: &str = "media-devices.json";
const SCHEMA: u32 = 1;
const MAX_NAME: usize = 256;
/// How long a try listens.
const TRY_SECONDS: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Camera,
    Microphone,
}

impl Kind {
    const ALL: [Self; 2] = [Self::Camera, Self::Microphone];

    fn of(capability: &str, action: &str) -> Option<Self> {
        match (capability, action) {
            ("camera.capture", "capture") => Some(Self::Camera),
            ("audio.capture", "record") => Some(Self::Microphone),
            _ => None,
        }
    }

    fn capability(self) -> &'static str {
        match self {
            Self::Camera => "camera.capture",
            Self::Microphone => "audio.capture",
        }
    }

    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::Microphone => "microphone",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, clap::Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// What is chosen, and the names there are. Opens no device.
    Show {},
    /// Use this one, by its name; without a name the first camera, or the
    /// microphone Windows uses.
    Use { kind: Kind, name: Option<String> },
    /// Take one picture, or listen for a moment. Nothing of it is kept.
    Try { kind: Kind },
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    camera: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    microphone: Option<String>,
}

impl Saved {
    fn slot(&mut self, kind: Kind) -> &mut Option<String> {
        match kind {
            Kind::Camera => &mut self.camera,
            Kind::Microphone => &mut self.microphone,
        }
    }
}

fn load(config: &Path) -> Result<Saved> {
    let bytes = match std::fs::read(config.with_file_name(FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error).context("the chosen camera and microphone"),
    };
    let saved: Saved = serde_json::from_slice(&bytes)
        .context("the chosen camera and microphone are not in a known shape")?;
    ensure!(
        saved.schema_version == SCHEMA,
        "the version of the chosen camera and microphone is not supported"
    );
    Ok(saved)
}

/// Add the person's choice to a request that names no device itself. A choice
/// that cannot be read opens nothing.
pub(crate) fn choose(
    config: &Path,
    capability: &str,
    action: &str,
    params: &mut Value,
) -> Result<()> {
    let Some(kind) = Kind::of(capability, action) else {
        return Ok(());
    };
    let named = |key| params.get(key).is_some_and(|value| !value.is_null());
    if named("device") || named("name") {
        return Ok(());
    }
    if let Some(name) = load(config)?.slot(kind).take() {
        params
            .as_object_mut()
            .context("the request must be an object")?
            .insert("name".into(), json!(name));
    }
    Ok(())
}

fn set(config: &Path, kind: Kind, name: Option<&str>) -> Result<()> {
    if let Some(name) = name {
        ensure!(
            !name.trim().is_empty()
                && name.len() <= MAX_NAME
                && !name.chars().any(char::is_control),
            "this is not the name of a device"
        );
    }
    let mut saved = load(config)?;
    saved.schema_version = SCHEMA;
    *saved.slot(kind) = name.map(str::to_owned);
    crate::atomic_file::write(
        &config.with_file_name(FILE),
        &serde_json::to_vec_pretty(&saved)?,
    )?;
    Ok(())
}

/// How loud the loudest moment of a recording is, from 0 to 100.
fn loudness(wav: &[u8]) -> u32 {
    let loudest = wav
        .get(44..)
        .unwrap_or_default()
        .chunks_exact(2)
        .map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs())
        .max()
        .unwrap_or(0);
    u32::from(loudest) * 100 / 32_768
}

/// The choice, and the names there are. Asking for them opens no device.
pub(crate) async fn report(config: &Path, engine: Option<&crate::NodeEngine>) -> Result<Value> {
    let mut saved = load(config)?;
    let mut report = json!({"schema_version": 1, "report_type": "media_devices", "success": true});
    for kind in Kind::ALL {
        let found = match engine {
            Some(engine) if engine.allows_media(kind.capability()) => {
                engine.execute(kind.capability(), "names", json!({})).await
            }
            Some(_) => Err(anyhow::anyhow!("turn on the {} first", kind.word())),
            None => Err(anyhow::anyhow!("this eef node is still starting")),
        };
        let mut one = json!({"chosen": saved.slot(kind).take()});
        match found {
            Ok(found) => one["found"] = found["names"].clone(),
            Err(error) => one["why_not"] = json!(error.to_string()),
        }
        report[kind.word()] = one;
    }
    Ok(report)
}

pub async fn act(
    config: &Path,
    engine: Option<&crate::NodeEngine>,
    action: &Action,
) -> Result<Value> {
    let kind = match action {
        Action::Use { kind, name } => {
            set(config, *kind, name.as_deref())?;
            return report(config, engine).await;
        }
        Action::Show {} => return report(config, engine).await,
        Action::Try { kind } => *kind,
    };
    let engine = engine.context("this eef node is still starting")?;
    let how = match kind {
        Kind::Camera => json!({"width": 640, "height": 480}),
        Kind::Microphone => json!({"duration_seconds": TRY_SECONDS}),
    };
    let act = match kind {
        Kind::Camera => "capture",
        Kind::Microphone => "record",
    };
    let taken = engine.execute(kind.capability(), act, how).await?;
    let mut report = json!({"schema_version": 1, "report_type": "media_device_try",
        "success": true, "kind": kind, "name": taken["name"]});
    match kind {
        Kind::Camera => {
            report["picture"] = taken["data_base64"].clone();
            report["still"] = taken["still"].clone();
        }
        Kind::Microphone => {
            use base64::Engine;
            let data = taken["data_base64"].as_str().context("nothing was heard")?;
            let wav = base64::engine::general_purpose::STANDARD.decode(data)?;
            report["loudness"] = json!(loudness(&wav));
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_is_used_unless_a_request_names_a_device() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let asked = |capability: &str, action: &str, mut params: Value| {
            choose(&config, capability, action, &mut params).map(|()| params)
        };
        let camera = |params| asked("camera.capture", "capture", params).unwrap();
        assert_eq!(camera(json!({})), json!({}), "nothing chosen");
        set(&config, Kind::Camera, Some("Phone")).unwrap();
        assert_eq!(camera(json!({})), json!({"name": "Phone"}));
        assert_eq!(camera(json!({"device": null}))["name"], "Phone");
        assert_eq!(camera(json!({"device": 1})), json!({"device": 1}));
        assert_eq!(camera(json!({"name": "Desk"})), json!({"name": "Desk"}));
        // Only what opens a device, and each kind for itself.
        let same = |capability, action| asked(capability, action, json!({})).unwrap();
        assert_eq!(same("camera.capture", "names"), json!({}));
        assert_eq!(same("audio.capture", "record"), json!({}));
        assert_eq!(same("screen.capture", "capture"), json!({}));
        set(&config, Kind::Microphone, Some("Headset")).unwrap();
        assert_eq!(same("audio.capture", "record")["name"], "Headset");
        set(&config, Kind::Camera, None).unwrap();
        assert_eq!(camera(json!({})), json!({}));
        assert_eq!(same("audio.capture", "record")["name"], "Headset");
        for bad in ["", "  ", "a\nb", &"x".repeat(257)] {
            assert!(set(&config, Kind::Camera, Some(bad)).is_err());
        }
        // A choice that cannot be read opens nothing.
        for bad in ["{", r#"{"schema_version":2}"#] {
            std::fs::write(dir.path().join(FILE), bad).unwrap();
            assert!(asked("camera.capture", "capture", json!({})).is_err());
        }
    }

    #[test]
    fn loudness_is_that_of_the_loudest_moment() {
        let mut wav = vec![0; 44];
        assert_eq!(loudness(&wav), 0);
        wav.extend([0, 0, 0, 0x40, 0, 0]);
        assert_eq!(loudness(&wav), 50);
        wav.extend(i16::MIN.to_le_bytes());
        assert_eq!(loudness(&wav), 100);
    }

    #[tokio::test]
    async fn names_are_not_asked_for_while_the_feature_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let engine = crate::NodeEngine::new(false, vec![], dir.path().into()).unwrap();
        let shown = report(&config, Some(&engine)).await.unwrap();
        assert_eq!(shown["camera"]["why_not"], "turn on the camera first");
        assert_eq!(shown["camera"]["chosen"], Value::Null);
    }
}
