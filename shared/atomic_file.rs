//! Shared same-directory synchronized staging followed by atomic file replacement.
//! There is deliberately no copy-over-live-file fallback. This is not a
//! multi-file transaction or a power-loss durability guarantee for directories.
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

#[cfg(windows)]
#[path = "windows_atomic_file.rs"]
mod windows;

pub fn replace_with(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    if path.file_name().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a destination file",
        ));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    // Unique create-new files cannot truncate legacy .next siblings. Staging in
    // the destination directory also keeps persistence on the same filesystem.
    let mut pending = tempfile::Builder::new()
        .prefix(".eef-write-")
        .tempfile_in(parent)?;
    write(pending.as_file_mut())?;
    pending.as_file().sync_all()?;
    // On failure PersistError owns the staging file; dropping it cleans up only
    // that new file. Never fall back to modifying the destination in place.
    #[cfg(windows)]
    windows::persist(pending, path)?;
    #[cfg(not(windows))]
    drop(pending.persist(path).map_err(|failure| failure.error)?);
    Ok(())
}

pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace_with(path, |file| file.write_all(bytes))
}

pub fn copy(source: &Path, destination: &Path) -> io::Result<()> {
    let mut source = File::open(source)?;
    replace_with(destination, |file| io::copy(&mut source, file).map(|_| ()))
}

/// Publish a complete new file, never replacing a concurrently created target.
pub fn create(path: &Path, bytes: &[u8]) -> io::Result<()> {
    create_with(path, |file| file.write_all(bytes))
}

pub fn create_with(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    if path.file_name().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a destination file",
        ));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut pending = tempfile::Builder::new()
        .prefix(".eef-write-")
        .tempfile_in(parent)?;
    write(pending.as_file_mut())?;
    pending.as_file().sync_all()?;
    drop(
        pending
            .persist_noclobber(path)
            .map_err(|failure| failure.error)?,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn staging_files(parent: &Path) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(parent)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".eef-write-")
            })
            .collect()
    }

    #[test]
    fn atomic_creation_never_replaces_existing_owner_bytes_or_directories() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("nested/settings.json");
        create(&target, b"complete owner settings").unwrap();
        assert!(create(&target, b"replacement").is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"complete owner settings");
        assert!(create(target.parent().unwrap(), b"not a directory").is_err());
        assert!(staging_files(target.parent().unwrap()).is_empty());
    }

    #[test]
    fn atomic_creation_has_exactly_one_winner_for_the_same_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
        let mut handles = Vec::new();
        for bytes in [
            b"first complete settings".to_vec(),
            b"second complete settings".to_vec(),
        ] {
            let barrier = barrier.clone();
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let result = create(&path, &bytes);
                (bytes, result)
            }));
        }
        barrier.wait();
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|(_, r)| r.is_ok()).count(), 1);
        let winner = results.iter().find(|(_, r)| r.is_ok()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), winner.0);
        assert!(staging_files(dir.path()).is_empty());
    }

    #[test]
    fn atomic_creation_partial_write_failure_never_publishes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new-settings");
        let failure = create_with(&path, |file| {
            file.write_all(b"partial settings")?;
            Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "injected disk failure",
            ))
        });
        assert!(failure.is_err());
        assert!(!path.exists());
        assert!(staging_files(dir.path()).is_empty());
    }

    #[test]
    fn atomic_creation_preserves_owner_file_created_during_staging() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings");
        let other = path.clone();
        let (ready, staged) = std::sync::mpsc::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            create_with(&other, |file| {
                file.write_all(b"losing staged settings")?;
                ready.send(()).unwrap();
                resume
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
                Ok(())
            })
        });
        staged
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        write(&path, b"concurrently published owner settings").unwrap();
        release.send(()).unwrap();
        assert!(worker.join().unwrap().is_err());
        assert_eq!(
            std::fs::read(path).unwrap(),
            b"concurrently published owner settings"
        );
        assert!(staging_files(dir.path()).is_empty());
    }

    #[test]
    fn atomic_settings_shared_writer_replaces_whole_files_and_copies_backups() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("nested/settings.json");
        write(&target, b"first settings").unwrap();
        let backup = target.with_extension("json.bak");
        copy(&target, &backup).unwrap();
        write(&target, b"new").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(std::fs::read(&backup).unwrap(), b"first settings");
        copy(&target, &backup).unwrap();
        assert_eq!(std::fs::read(backup).unwrap(), b"new");
        assert!(staging_files(target.parent().unwrap()).is_empty());
    }

    #[test]
    fn atomic_settings_partial_write_failure_never_publishes_or_deletes_other_files() {
        for existing in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("settings.json");
            if existing {
                std::fs::write(&target, b"old intact settings").unwrap();
            }
            let sibling = dir.path().join("settings.json.next");
            std::fs::write(&sibling, b"unrelated sibling").unwrap();
            let failure = replace_with(&target, |file| {
                file.write_all(b"partial new settings")?;
                Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "Injected partial write failure",
                ))
            });
            assert!(failure.is_err());
            if existing {
                assert_eq!(std::fs::read(&target).unwrap(), b"old intact settings");
            } else {
                assert!(!target.exists());
            }
            assert_eq!(std::fs::read(sibling).unwrap(), b"unrelated sibling");
            assert!(staging_files(dir.path()).is_empty());
        }
    }

    #[test]
    fn atomic_settings_distinct_concurrent_destinations_have_distinct_staging_files() {
        let dir = tempfile::tempdir().unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
        let (ready, received) = std::sync::mpsc::channel();
        let mut threads = Vec::new();
        for name in ["node.json", "node.yaml"] {
            let path = dir.path().join(name);
            let barrier = barrier.clone();
            let ready = ready.clone();
            threads.push(std::thread::spawn(move || {
                replace_with(&path, |file| {
                    file.write_all(name.as_bytes())?;
                    ready.send(()).unwrap();
                    barrier.wait();
                    Ok(())
                })
                .unwrap();
                assert_eq!(std::fs::read(path).unwrap(), name.as_bytes());
            }));
        }
        for _ in 0..2 {
            received
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
        }
        let pending = staging_files(dir.path());
        barrier.wait();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(pending.len(), 2);
        assert_ne!(pending[0], pending[1]);
        assert!(staging_files(dir.path()).is_empty());
    }

    #[test]
    fn atomic_settings_missing_copy_source_preserves_backup_without_staging() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("settings.bak");
        std::fs::write(&backup, b"last valid backup").unwrap();
        assert!(copy(&dir.path().join("missing"), &backup).is_err());
        assert_eq!(std::fs::read(backup).unwrap(), b"last valid backup");
        assert!(staging_files(dir.path()).is_empty());
    }

    #[test]
    fn atomic_settings_failed_publication_preserves_destination_directory() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("existing-directory");
        std::fs::create_dir(&target).unwrap();
        let marker = target.join("user-data");
        std::fs::write(&marker, b"keep this").unwrap();
        assert!(write(&target, b"must not replace a directory").is_err());
        assert_eq!(std::fs::read(marker).unwrap(), b"keep this");
        assert!(staging_files(dir.path()).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn atomic_settings_publication_keeps_open_readers_on_their_original_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("配置-é.json");
        write(&path, b"old complete owner settings").unwrap();
        let mut old = File::open(&path).unwrap();
        write(&path, b"new complete owner settings").unwrap();
        let mut bytes = Vec::new();
        use std::io::Read;
        old.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"old complete owner settings");
        assert_eq!(std::fs::read(path).unwrap(), b"new complete owner settings");
        assert!(staging_files(dir.path()).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn atomic_settings_concurrent_readers_never_see_missing_or_partial_publication() {
        use std::io::Read;
        use std::sync::{
            Arc, Barrier,
            atomic::{AtomicBool, AtomicU64, Ordering},
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.json");
        write(&path, b"complete:00000000:end").unwrap();
        let ready = Arc::new(Barrier::new(5));
        let done = Arc::new(AtomicBool::new(false));
        let count = Arc::new(AtomicU64::new(0));
        let mut readers = vec![];
        for _ in 0..4 {
            let (path, ready, done, count) =
                (path.clone(), ready.clone(), done.clone(), count.clone());
            readers.push(std::thread::spawn(move || {
                ready.wait();
                let mut error = false;
                while !done.load(Ordering::Acquire) {
                    let mut bytes = vec![];
                    match File::open(&path).and_then(|mut file| file.read_to_end(&mut bytes)) {
                        Ok(_)
                            if bytes.len() == 21
                                && bytes.starts_with(b"complete:")
                                && bytes.ends_with(b":end")
                                && bytes[9..17].iter().all(u8::is_ascii_digit) => {}
                        _ => error = true,
                    }
                    count.fetch_add(1, Ordering::Relaxed);
                }
                error
            }));
        }
        ready.wait();
        let mut result = Ok(());
        for index in 0..128 {
            result = write(&path, format!("complete:{index:08}:end").as_bytes());
            if result.is_err() {
                break;
            }
        }
        done.store(true, Ordering::Release);
        for reader in readers {
            assert!(
                !reader.join().unwrap(),
                "a reader observed incomplete/missing data"
            );
        }
        result.unwrap();
        assert!(count.load(Ordering::Relaxed) > 0);
        assert_eq!(std::fs::read(path).unwrap(), b"complete:00000127:end");
        assert!(staging_files(dir.path()).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn atomic_settings_publication_preserves_read_only_owner_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("protected.json");
        std::fs::write(&path, b"protected owner bytes").unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions.clone()).unwrap();
        let result = write(&path, b"must not replace a read-only file");
        let bytes = std::fs::read(&path).unwrap();
        let remained_readonly = std::fs::metadata(&path).unwrap().permissions().readonly();
        permissions.set_readonly(false);
        std::fs::set_permissions(&path, permissions).unwrap();
        assert!(result.is_err());
        assert_eq!(bytes, b"protected owner bytes");
        assert!(remained_readonly);
        assert!(staging_files(dir.path()).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn atomic_settings_wait_for_a_file_that_is_held_briefly() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("settings.json");
        write(&target, b"first").unwrap();
        // As a virus scanner does: no deleting while it reads.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&target)
            .unwrap();
        let scanner = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(held);
        });
        write(&target, b"second").unwrap();
        scanner.join().unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"second");
        assert!(staging_files(dir.path()).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn atomic_settings_backup_replacement_refuses_a_delete_lock() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("settings.json");
        let backup = dir.path().join("settings.json.bak");
        std::fs::write(&source, b"current settings").unwrap();
        std::fs::write(&backup, b"previous backup").unwrap();
        let _guard = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&backup)
            .unwrap();
        assert!(copy(&source, &backup).is_err());
        assert_eq!(std::fs::read(source).unwrap(), b"current settings");
        assert_eq!(std::fs::read(backup).unwrap(), b"previous backup");
        assert!(staging_files(dir.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_settings_new_files_are_owner_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("settings.json");
        write(&target, b"private").unwrap();
        assert_eq!(
            std::fs::metadata(target).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
