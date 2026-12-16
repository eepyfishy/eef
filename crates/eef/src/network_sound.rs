//! The network's default notice sound (docs/NOTIFICATIONS.md). The
//! coordinator keeps one WAV file and a volume in `data/network-sound.json`
//! and hands them to each eef node when it connects and when they change.
//! An eef node uses it only where the person at that PC chose no sound of
//! their own.

use std::path::PathBuf;

use anyhow::Result;
use eefn::network_sound::{Command, Sound};
use serde_json::{Value, json};

pub struct Store {
    path: PathBuf,
    lock: std::sync::Mutex<()>,
}

impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: std::sync::Mutex::new(()),
        }
    }

    pub fn load(&self) -> Result<Option<Sound>> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let sound: Sound = serde_json::from_slice(&bytes)?;
                sound.bytes()?;
                Ok(Some(sound))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(&self, sound: Option<&Sound>) -> Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        match sound {
            Some(sound) => {
                sound.bytes()?;
                if let Some(parent) = self.path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                Ok(eefn::atomic_file::write(
                    &self.path,
                    &serde_json::to_vec(sound)?,
                )?)
            }
            None => match std::fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.into()),
            },
        }
    }
}

/// What to send an eef node that holds `held` so it matches `network`.
pub fn update_for(held: Option<&Value>, network: Option<&Sound>) -> Option<Command> {
    let held_sha = held.and_then(|h| h["sha256"].as_str());
    let held_volume = held.and_then(|h| h["volume_percent"].as_u64());
    match network {
        None if held_sha.is_some() => Some(Command::Clear {}),
        None => None,
        Some(sound)
            if held_sha == Some(sound.sha256.as_str())
                && held_volume == Some(u64::from(sound.volume_percent)) =>
        {
            None
        }
        Some(sound) => Some(Command::Set(sound.clone())),
    }
}

/// A short view without the sound's bytes.
pub fn view(sound: Option<&Sound>) -> Value {
    match sound {
        Some(sound) => json!({"sha256":sound.sha256,"volume_percent":sound.volume_percent,
            "bytes":sound.bytes().map(|b| b.len()).unwrap_or(0)}),
        None => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_get_only_what_differs() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("chime.wav");
        let mut wav = b"RIFF\x24\0\0\0WAVEfmt ".to_vec();
        wav.extend_from_slice(&[0; 40]);
        std::fs::write(&file, &wav).unwrap();
        let sound = Sound::from_file(&file, 90).unwrap();
        let store = Store::new(dir.path().join("data/network-sound.json"));
        assert!(store.load().unwrap().is_none());
        store.save(Some(&sound)).unwrap();
        assert_eq!(store.load().unwrap(), Some(sound.clone()));

        let same = json!({"sha256":sound.sha256,"volume_percent":90});
        assert_eq!(update_for(Some(&same), Some(&sound)), None);
        let quieter = json!({"sha256":sound.sha256,"volume_percent":50});
        assert!(matches!(
            update_for(Some(&quieter), Some(&sound)),
            Some(Command::Set(_))
        ));
        assert!(matches!(
            update_for(None, Some(&sound)),
            Some(Command::Set(_))
        ));
        assert_eq!(update_for(Some(&same), None), Some(Command::Clear {}));
        assert_eq!(update_for(None, None), None);

        store.save(None).unwrap();
        assert!(store.load().unwrap().is_none());
        assert_eq!(view(None), Value::Null);
        assert_eq!(view(Some(&sound))["bytes"], wav.len());
    }
}
