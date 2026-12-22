//! The network's default notice sound (docs/NOTIFICATIONS.md): the
//! coordinator keeps one WAV file and a volume and hands them to its eef
//! nodes. A PC whose person chose their own sound file keeps it; turning
//! sound off on a PC always wins. The copy lives beside the eef node's config
//! as `network-sound.wav` and `network-sound.json`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// A notice sound is short; this keeps it to one ordinary message.
pub const MAX_BYTES: usize = 1024 * 1024;
const SOUND_FILE: &str = "network-sound.wav";
const INFO_FILE: &str = "network-sound.json";

/// What the coordinator asks an eef node (`node.configure`, `network_sound`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Which default this PC holds now.
    Show {},
    /// Keep this sound as the network default.
    Set(Sound),
    /// The network has no default any more.
    Clear {},
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sound {
    pub sha256: String,
    pub volume_percent: u32,
    pub wav_base64: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Held {
    pub sha256: String,
    pub volume_percent: u32,
}

impl Sound {
    /// Check a sound and return its bytes.
    pub fn bytes(&self) -> Result<Vec<u8>> {
        if self.volume_percent > 200 {
            bail!("the volume is 0 to 200 percent")
        }
        if self.wav_base64.len() > MAX_BYTES.div_ceil(3) * 4 + 4 {
            bail!("the network sound is larger than {MAX_BYTES} bytes")
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&self.wav_base64)
            .context("the network sound is not base64")?;
        check_wav(&bytes)?;
        if sha256(&bytes) != self.sha256 {
            bail!("the network sound does not match its SHA-256")
        }
        Ok(bytes)
    }

    /// Read a WAV file for the network default.
    pub fn from_file(path: &Path, volume_percent: u32) -> Result<Self> {
        let bytes =
            std::fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
        check_wav(&bytes)?;
        let sound = Self {
            sha256: sha256(&bytes),
            volume_percent,
            wav_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
        };
        sound.bytes()?;
        Ok(sound)
    }
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn check_wav(bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_BYTES {
        bail!("the network sound is larger than {MAX_BYTES} bytes")
    }
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("the network sound must be a WAV file")
    }
    Ok(())
}

fn sound_path(config: &Path) -> PathBuf {
    config.with_file_name(SOUND_FILE)
}

fn info_path(config: &Path) -> PathBuf {
    config.with_file_name(INFO_FILE)
}

/// The default this PC holds, if its file is still there.
pub fn held(config: &Path) -> Option<Held> {
    let info: Held = serde_json::from_slice(&std::fs::read(info_path(config)).ok()?).ok()?;
    sound_path(config).is_file().then_some(info)
}

/// Apply a coordinator's command on this eef node.
pub fn execute(config: &Path, command: &Command) -> Result<Value> {
    let changed = match command {
        Command::Show {} => false,
        Command::Set(sound) => {
            let bytes = sound.bytes()?;
            if held(config).is_some_and(|held| {
                held.sha256 == sound.sha256 && held.volume_percent == sound.volume_percent
            }) {
                false
            } else {
                crate::atomic_file::write(&sound_path(config), &bytes)?;
                crate::setup::write_json(
                    &info_path(config),
                    &json!(Held {
                        sha256: sound.sha256.clone(),
                        volume_percent: sound.volume_percent,
                    }),
                )?;
                true
            }
        }
        Command::Clear {} => {
            let had = held(config).is_some();
            for path in [info_path(config), sound_path(config)] {
                match std::fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            had
        }
    };
    Ok(
        json!({"schema_version":1,"report_type":"network_sound","success":true,
        "changed":changed,"held":held(config)}),
    )
}

/// Fill in the network default where the person at this PC chose no sound
/// file of their own. Sound turned off stays off.
pub fn apply_default(config: &Path, settings: &mut crate::notifications::Settings) {
    if settings.sound_path.is_some() {
        return;
    }
    if let Some(held) = held(config) {
        settings.sound_path = Some(sound_path(config));
        settings.sound_volume_percent = held.volume_percent;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav() -> Vec<u8> {
        let mut bytes = b"RIFF\x24\0\0\0WAVEfmt ".to_vec();
        bytes.extend_from_slice(&[0; 40]);
        bytes
    }

    #[test]
    fn a_network_sound_is_kept_checked_and_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let file = dir.path().join("chime.wav");
        std::fs::write(&file, wav()).unwrap();
        let sound = Sound::from_file(&file, 80).unwrap();
        assert_eq!(
            execute(&config, &Command::Set(sound.clone())).unwrap()["changed"],
            true
        );
        assert_eq!(
            execute(&config, &Command::Set(sound.clone())).unwrap()["changed"],
            false
        );
        assert_eq!(held(&config).unwrap().volume_percent, 80);

        let mut settings = crate::notifications::Settings::default();
        apply_default(&config, &mut settings);
        assert_eq!(settings.sound_path, Some(sound_path(&config)));
        assert_eq!(settings.sound_volume_percent, 80);
        // A sound chosen on this PC wins.
        let mut chosen = crate::notifications::Settings {
            sound_path: Some(file.clone()),
            ..Default::default()
        };
        apply_default(&config, &mut chosen);
        assert_eq!(chosen.sound_path, Some(file.clone()));

        let mut wrong = sound.clone();
        wrong.sha256 = "0".repeat(64);
        assert!(execute(&config, &Command::Set(wrong)).is_err());
        std::fs::write(&file, b"not a wav file").unwrap();
        assert!(Sound::from_file(&file, 100).is_err());
        assert!(Sound::from_file(&dir.path().join("missing.wav"), 100).is_err());
        let mut loud = sound;
        loud.volume_percent = 201;
        assert!(execute(&config, &Command::Set(loud)).is_err());

        assert_eq!(
            execute(&config, &Command::Clear {}).unwrap()["changed"],
            true
        );
        assert!(held(&config).is_none());
        let mut settings = crate::notifications::Settings::default();
        apply_default(&config, &mut settings);
        assert_eq!(settings.sound_path, None);
    }
}
