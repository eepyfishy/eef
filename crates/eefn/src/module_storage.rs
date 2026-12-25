//! Per-module storage (docs/CHAT.md): each module id has its own data folder
//! beside the eef node's config, `module-data/<id>/`, with a size quota. A
//! module reads and writes only there, through these functions; removing it
//! moves the folder aside rather than deleting it.
use anyhow::{Context, Result, bail};
use std::path::{Component, Path, PathBuf};

/// Default quota for one module's data.
pub const DEFAULT_QUOTA_BYTES: u64 = 64 << 20;
const MAX_FILE_NAME: usize = 128;

pub struct ModuleStorage {
    root: PathBuf,
    pub quota_bytes: u64,
}

impl ModuleStorage {
    /// The storage of module `id` for the eef node whose config is `config`.
    pub fn open(config: &Path, id: &str, quota_bytes: u64) -> Result<Self> {
        if !crate::modules::valid_module_id(id) {
            bail!("not a module id: {id}")
        }
        Ok(Self {
            root: config.with_file_name("module-data").join(id),
            quota_bytes,
        })
    }

    /// A part of this module's folder with a quota of its own.
    pub(crate) fn part(&self, folder: &str, quota_bytes: u64) -> Result<Self> {
        Ok(Self {
            root: self.file(folder)?,
            quota_bytes,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A file inside this module's folder: plain relative names only, no
    /// `..`, roots or drive prefixes.
    fn file(&self, name: &str) -> Result<PathBuf> {
        let relative = Path::new(name);
        if name.is_empty()
            || name.len() > MAX_FILE_NAME
            || relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            bail!("module data names are plain relative paths")
        }
        Ok(self.root.join(relative))
    }

    /// Bytes used by this module's files now.
    pub fn used_bytes(&self) -> u64 {
        fn walk(dir: &Path) -> u64 {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
                .map(|entry| match entry.file_type() {
                    Ok(kind) if kind.is_dir() => walk(&entry.path()),
                    Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |m| m.len()),
                    _ => 0,
                })
                .sum()
        }
        walk(&self.root)
    }

    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        match std::fs::read(self.file(name)?) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).context("module data could not be read"),
        }
    }

    /// Replace a file atomically, refusing when it would pass the quota.
    pub fn write(&self, name: &str, bytes: &[u8]) -> Result<()> {
        let path = self.file(name)?;
        let previous = std::fs::metadata(&path).map_or(0, |m| m.len());
        let after = self.used_bytes() - previous.min(self.used_bytes()) + bytes.len() as u64;
        if after > self.quota_bytes {
            bail!(
                "module data quota reached ({} of {} bytes)",
                after,
                self.quota_bytes
            )
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Ok(crate::atomic_file::write(&path, bytes)?)
    }

    /// Move the whole folder aside to `module-data/.removed/<id>-<seconds>`,
    /// returning where it went (none when there was nothing).
    pub fn remove(&self) -> Result<Option<PathBuf>> {
        if !self.root.exists() {
            return Ok(None);
        }
        let base = self.root.parent().context("module data root")?;
        let removed = base.join(".removed");
        std::fs::create_dir_all(&removed)?;
        let id = self
            .root
            .file_name()
            .context("module id")?
            .to_string_lossy();
        crate::module_sandbox::forget(&id);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        let mut target = removed.join(format!("{id}-{stamp}"));
        let mut n = 1;
        while target.exists() {
            target = removed.join(format!("{id}-{stamp}-{n}"));
            n += 1;
        }
        std::fs::rename(&self.root, &target)?;
        Ok(Some(target))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_module_has_its_own_folder_and_quota() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let chat = ModuleStorage::open(&config, "eef.chat", 16).unwrap();
        assert!(chat.root().ends_with("module-data/eef.chat"));
        assert_eq!(chat.read("history.json").unwrap(), None);
        chat.write("history.json", b"0123456789").unwrap();
        assert_eq!(chat.read("history.json").unwrap().unwrap(), b"0123456789");
        assert_eq!(chat.used_bytes(), 10);
        chat.write("history.json", b"0123456789abcdef").unwrap();
        assert!(chat.write("more.json", b"x").is_err(), "over quota");
        let other = ModuleStorage::open(&config, "eef.media", 16).unwrap();
        assert_eq!(
            other.read("history.json").unwrap(),
            None,
            "separate folders"
        );
        assert!(ModuleStorage::open(&config, "../x", 16).is_err());
    }

    #[test]
    fn names_stay_inside_and_removal_moves_aside() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let chat = ModuleStorage::open(&config, "eef.chat", DEFAULT_QUOTA_BYTES).unwrap();
        for bad in ["", "../escape", "/abs", "a/../../b"] {
            assert!(chat.write(bad, b"x").is_err(), "{bad}");
        }
        chat.write("rooms/network.json", b"[]").unwrap();
        let moved = chat.remove().unwrap().unwrap();
        assert!(
            moved.join("rooms/network.json").is_file(),
            "nothing deleted"
        );
        assert!(!chat.root().exists());
        assert_eq!(chat.remove().unwrap(), None);
    }
}
