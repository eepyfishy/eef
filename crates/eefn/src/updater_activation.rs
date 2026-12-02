//! Ordinary-error recovery for one verified update's directory and selectors.
//! The caller keeps the update/authorization locks. This is not a crash journal
//! or an isolation boundary against concurrent installation-directory edits.
use crate::setup_journal_format::{FileId, file_id};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};

struct Snapshot {
    _file: Option<File>,
    identity: Option<FileId>,
    bytes: Option<Vec<u8>>,
}
impl Snapshot {
    fn read(path: &Path) -> Result<Self> {
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self {
                    _file: None,
                    identity: None,
                    bytes: None,
                });
            }
            Err(error) => return Err(error.into()),
            Ok(metadata) => {
                ensure!(
                    metadata.is_file() && !metadata.file_type().is_symlink(),
                    "Update selector is not a regular file: {}",
                    path.display()
                );
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                    ensure!(
                        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                        "Update selector is redirected: {}",
                        path.display()
                    );
                }
            }
        }
        let mut file = File::open(path)?;
        let identity = file_id(&file)?;
        let mut bytes = Vec::new();
        (&mut file).take(1025).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= 1024,
            "Update selector is too large: {}",
            path.display()
        );
        Ok(Self {
            _file: Some(file),
            identity: Some(identity),
            bytes: Some(bytes),
        })
    }
    fn matches(&self, path: &Path) -> Result<bool> {
        let now = Self::read(path)?;
        Ok(self.identity == now.identity && self.bytes == now.bytes)
    }
}

struct Published {
    // Keep the original staging object open so its identity cannot be reused.
    _file: File,
    identity: FileId,
    bytes: Vec<u8>,
}
impl Published {
    fn matches(&self, path: &Path) -> Result<bool> {
        let now = Snapshot::read(path)?;
        Ok(now.identity == Some(self.identity)
            && now.bytes.as_deref() == Some(self.bytes.as_slice()))
    }
}

fn write_owned(path: &Path, bytes: &[u8], published: &mut Option<Published>) -> Result<()> {
    crate::atomic_file::replace_with(path, |file| {
        *published = Some(Published {
            _file: file.try_clone()?,
            identity: file_id(file).map_err(io::Error::other)?,
            bytes: bytes.to_vec(),
        });
        file.write_all(bytes)
    })?;
    Ok(())
}

fn directory(path: &Path) -> Result<File> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "Update directory changed: {}",
        path.display()
    );
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        ensure!(
            metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Update directory is redirected: {}",
            path.display()
        );
        options
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
    }
    Ok(options.open(path)?)
}

fn absent(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
        Ok(_) => Ok(false),
    }
}

fn withdraw(mut staging: tempfile::TempDir, destination: &Path, identity: FileId) -> Result<()> {
    ensure!(
        file_id(&directory(destination)?)? == identity,
        "New update directory identity changed; preserved {}",
        destination.display()
    );
    ensure!(
        absent(staging.path())?,
        "Staging location was recreated; preserved {} and {}",
        staging.path().display(),
        destination.display()
    );
    // Return only our own unselected directory to its unique staging name.
    // TempDir then removes that owned tree, never an arbitrary version path.
    fs::rename(destination, staging.path()).with_context(|| {
        format!(
            "Could not withdraw update {} to {}; both locations require inspection",
            destination.display(),
            staging.path().display()
        )
    })?;
    ensure!(
        file_id(&directory(staging.path())?)? == identity,
        "Withdrawn update directory identity changed; preserved {}",
        staging.path().display()
    );
    let withdrawn = staging.path().to_owned();
    staging.disable_cleanup(false);
    staging.close().with_context(|| {
        format!(
            "Could not finish removing the withdrawn update {}",
            withdrawn.display()
        )
    })
}

pub(super) fn publish(
    staging: tempfile::TempDir,
    install: &Path,
    version: &str,
    selected: Option<&str>,
) -> Result<()> {
    publish_with(staging, install, version, selected, write_owned)
}

fn publish_with(
    mut staging: tempfile::TempDir,
    install: &Path,
    version: &str,
    selected: Option<&str>,
    mut write: impl FnMut(&Path, &[u8], &mut Option<Published>) -> Result<()>,
) -> Result<()> {
    let versions_path = install.join("versions");
    let _versions = directory(&versions_path)?;
    let versions = versions_path.canonicalize()?;
    ensure!(
        versions.parent() == Some(install),
        "Update directory is outside the installation"
    );
    ensure!(
        Path::new(version).components().count() == 1
            && Path::new(version).file_name() == Some(std::ffi::OsStr::new(version)),
        "Invalid update version directory"
    );
    ensure!(
        staging
            .path()
            .parent()
            .context("Missing staging parent")?
            .canonicalize()?
            == versions,
        "Update staging is outside the version directory"
    );
    let destination = versions.join(version);
    ensure!(
        absent(&destination)?,
        "Update version already exists; preserved {}",
        destination.display()
    );
    let original = directory(staging.path())?;
    let identity = file_id(&original)?;
    let current_path = install.join("current.txt");
    let previous_path = install.join("previous.txt");
    let current = Snapshot::read(&current_path)?;
    let previous = Snapshot::read(&previous_path)?;
    let value = std::str::from_utf8(current.bytes.as_deref().unwrap_or_default())?.trim();
    ensure!(
        value == selected.unwrap_or_default(),
        "Installed selection changed before activation"
    );
    ensure!(
        current.matches(&current_path)? && previous.matches(&previous_path)?,
        "Update selectors changed before activation"
    );
    // Preserve the old rollback bytes before replacing them. If restoration is
    // refused later, this small synchronized file remains available to the owner.
    let mut backup = if let Some(bytes) = &previous.bytes {
        let mut file = tempfile::Builder::new()
            .prefix(".eef-update-previous-")
            .tempfile_in(install)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        Some(file)
    } else {
        None
    };

    // Once renamed, its old name no longer belongs to this operation. Do not
    // let TempDir delete an unrelated entry created at the now-vacant name.
    staging.disable_cleanup(true);
    if let Err(error) = fs::rename(staging.path(), &destination) {
        if directory(staging.path())
            .and_then(|file| file_id(&file))
            .ok()
            == Some(identity)
        {
            staging.disable_cleanup(false);
        }
        return Err(error).context("Could not publish the verified update directory");
    }
    let mut published_previous = None;
    let mut published_current = None;
    let result = (|| {
        ensure!(
            current.matches(&current_path)? && previous.matches(&previous_path)?,
            "Update selectors changed during activation"
        );
        write(
            &previous_path,
            selected.unwrap_or_default().as_bytes(),
            &mut published_previous,
        )?;
        ensure!(
            current.matches(&current_path)?,
            "Installed selection changed during activation"
        );
        ensure!(
            published_previous
                .as_ref()
                .is_some_and(|owned| owned.matches(&previous_path).unwrap_or(false)),
            "Previous selection changed during activation"
        );
        write(
            &current_path,
            format!("{version}\n").as_bytes(),
            &mut published_current,
        )
    })();
    let Err(error) = result else {
        return Ok(());
    };

    // Never undo an owner's different file, including an identical-byte
    // replacement. Keep all evidence if selection ownership is ambiguous.
    let recovery = (|| -> Result<()> {
        ensure!(
            current.matches(&current_path)?,
            "Current selector changed; inspect both selectors and {}",
            destination.display()
        );
        let unchanged = previous.matches(&previous_path)?;
        ensure!(
            unchanged
                || published_previous
                    .as_ref()
                    .is_some_and(|owned| owned.matches(&previous_path).unwrap_or(false)),
            "Previous selector changed; inspect both selectors and {}",
            destination.display()
        );
        let cleanup = withdraw(staging, &destination, identity);
        // Reclaim the payload first: even a full volume may then have room for
        // the small atomic restoration. Try restoration despite cleanup errors.
        let restoration = if unchanged {
            Ok(())
        } else if let Some(bytes) = &previous.bytes {
            ensure!(
                published_previous
                    .as_ref()
                    .unwrap()
                    .matches(&previous_path)?,
                "Previous selector changed before restoration"
            );
            crate::atomic_file::write(&previous_path, bytes).map_err(anyhow::Error::from)
        } else {
            ensure!(
                published_previous
                    .as_ref()
                    .unwrap()
                    .matches(&previous_path)?,
                "Previous selector changed before removal"
            );
            fs::remove_file(&previous_path).map_err(anyhow::Error::from)
        };
        match (cleanup, restoration) {
            (Ok(()), Ok(())) => Ok(()),
            (cleanup, restoration) => bail!(
                "Payload cleanup: {}; previous selection restoration: {}",
                cleanup
                    .err()
                    .map(|e| format!("{e:#}"))
                    .unwrap_or_else(|| "complete".into()),
                restoration
                    .err()
                    .map(|e| format!("{e:#}"))
                    .unwrap_or_else(|| "complete".into())
            ),
        }
    })();
    match recovery {
        Ok(()) => Err(error).context("Update activation failed; previous selectors restored and new payload withdrawn; no automatic retry"),
        Err(recovery) => {
            let retained = if let Some(file) = &mut backup {
                file.disable_cleanup(true);
                format!("Original previous selector retained at {}", file.path().display())
            } else { "The original previous selector was absent".into() };
            Err(error).context(format!("Update activation failed and recovery needs inspection: {recovery:#}; {retained}; do not delete or overwrite retained files"))
        }
    }
}

#[cfg(test)]
#[path = "updater_activation_tests.rs"]
mod tests;
