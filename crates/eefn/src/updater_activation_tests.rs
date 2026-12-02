use super::*;

const OLD: &str = "0.4.0";
const NEW: &str = "0.4.1";

fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let install = root.path().canonicalize().unwrap();
    fs::create_dir(install.join("versions")).unwrap();
    fs::write(install.join("current.txt"), b"0.4.0\r\n").unwrap();
    fs::write(install.join("previous.txt"), b"0.3.2\n").unwrap();
    fs::write(
        install.join("config.json"),
        b"owner stable-only update policy",
    )
    .unwrap();
    (root, install)
}

fn staged(install: &Path) -> tempfile::TempDir {
    let stage = tempfile::Builder::new()
        .prefix(".incoming-")
        .tempdir_in(install.join("versions"))
        .unwrap();
    fs::write(
        stage.path().join("eefn.exe"),
        b"payload fixture; never executed",
    )
    .unwrap();
    stage
}

fn partial_failure(path: &Path) -> Result<()> {
    crate::atomic_file::replace_with(path, |file| {
        file.write_all(b"partial selector")?;
        Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "injected storage failure",
        ))
    })?;
    Ok(())
}

fn rollback_backups(install: &Path) -> Vec<std::path::PathBuf> {
    fs::read_dir(install)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".eef-update-previous-")
        })
        .collect()
}

#[test]
fn selector_write_failures_restore_exact_history_and_allow_a_new_explicit_attempt() {
    for failure in ["previous.txt", "current.txt"] {
        let (_root, install) = fixture();
        let error = publish_with(
            staged(&install),
            &install,
            NEW,
            Some(OLD),
            |path, bytes, owned| {
                if path.file_name().unwrap() == failure {
                    partial_failure(path)
                } else {
                    write_owned(path, bytes, owned)
                }
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("previous selectors restored"));
        assert_eq!(fs::read(install.join("current.txt")).unwrap(), b"0.4.0\r\n");
        assert_eq!(fs::read(install.join("previous.txt")).unwrap(), b"0.3.2\n");
        assert_eq!(
            fs::read(install.join("config.json")).unwrap(),
            b"owner stable-only update policy"
        );
        assert_eq!(fs::read_dir(install.join("versions")).unwrap().count(), 0);
        assert!(rollback_backups(&install).is_empty());

        // No automatic retry: a separate, explicit request can use the same
        // version after recovery, rather than failing "already present".
        publish(staged(&install), &install, NEW, Some(OLD)).unwrap();
        assert_eq!(fs::read(install.join("current.txt")).unwrap(), b"0.4.1\n");
        assert_eq!(fs::read(install.join("previous.txt")).unwrap(), b"0.4.0");
        assert_eq!(
            fs::read(install.join("versions").join(NEW).join("eefn.exe")).unwrap(),
            b"payload fixture; never executed"
        );
        assert!(rollback_backups(&install).is_empty());
    }
}

#[test]
fn first_selection_failure_restores_absence_without_removing_owner_files() {
    let (_root, install) = fixture();
    fs::remove_file(install.join("current.txt")).unwrap();
    fs::remove_file(install.join("previous.txt")).unwrap();
    let error = publish_with(
        staged(&install),
        &install,
        NEW,
        None,
        |path, bytes, owned| {
            if path.file_name().unwrap() == "current.txt" {
                partial_failure(path)
            } else {
                write_owned(path, bytes, owned)
            }
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains("previous selectors restored"));
    assert!(!install.join("current.txt").exists());
    assert!(!install.join("previous.txt").exists());
    assert_eq!(fs::read_dir(install.join("versions")).unwrap().count(), 0);
    assert_eq!(
        fs::read(install.join("config.json")).unwrap(),
        b"owner stable-only update policy"
    );
    assert!(rollback_backups(&install).is_empty());
}

#[test]
fn identical_byte_owner_selector_replacements_are_not_undone_or_deleted() {
    for changed in ["current.txt", "previous.txt"] {
        let (_root, install) = fixture();
        let owner_path = install.join(changed);
        let mut owner = None;
        let error = publish_with(
            staged(&install),
            &install,
            NEW,
            Some(OLD),
            |path, bytes, owned| {
                if path.file_name().unwrap() == "current.txt" {
                    let same_bytes = fs::read(&owner_path).unwrap();
                    crate::atomic_file::write(&owner_path, &same_bytes).unwrap();
                    owner = Some(Snapshot::read(&owner_path).unwrap());
                    bail!("injected storage failure after owner replacement")
                }
                write_owned(path, bytes, owned)
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("recovery needs inspection"));
        assert!(owner.unwrap().matches(&owner_path).unwrap());
        assert!(
            install
                .join("versions")
                .join(NEW)
                .join("eefn.exe")
                .is_file()
        );
        let backups = rollback_backups(&install);
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(&backups[0]).unwrap(), b"0.3.2\n");
        assert!(error.to_string().contains(backups[0].to_str().unwrap()));
    }
}

#[test]
fn recreated_staging_location_is_preserved_and_reported_without_recursive_deletion() {
    let (_root, install) = fixture();
    let stage = staged(&install);
    let original = stage.path().to_owned();
    let error = publish_with(stage, &install, NEW, Some(OLD), |path, bytes, owned| {
        if path.file_name().unwrap() == "current.txt" {
            fs::create_dir(&original).unwrap();
            fs::write(original.join("owner.txt"), b"unrelated owner file").unwrap();
            bail!("injected storage failure")
        }
        write_owned(path, bytes, owned)
    })
    .unwrap_err();
    assert!(error.to_string().contains("recovery needs inspection"));
    assert_eq!(
        fs::read(original.join("owner.txt")).unwrap(),
        b"unrelated owner file"
    );
    assert!(
        install
            .join("versions")
            .join(NEW)
            .join("eefn.exe")
            .is_file()
    );
    assert_eq!(fs::read(install.join("current.txt")).unwrap(), b"0.4.0\r\n");
    assert_eq!(fs::read(install.join("previous.txt")).unwrap(), b"0.3.2\n");
}

#[test]
fn activation_preflight_preserves_oversized_history_and_refuses_outside_staging() {
    let (_root, install) = fixture();
    let huge = vec![b'x'; 1025];
    fs::write(install.join("previous.txt"), &huge).unwrap();
    assert!(
        publish(staged(&install), &install, NEW, Some(OLD))
            .unwrap_err()
            .to_string()
            .contains("too large")
    );
    assert_eq!(fs::read(install.join("previous.txt")).unwrap(), huge);
    assert_eq!(fs::read_dir(install.join("versions")).unwrap().count(), 0);
    fs::write(install.join("previous.txt"), b"0.3.2\n").unwrap();
    let outside = tempfile::tempdir().unwrap();
    assert!(
        publish(outside, &install, NEW, Some(OLD))
            .unwrap_err()
            .to_string()
            .contains("outside")
    );
    assert_eq!(fs::read(install.join("current.txt")).unwrap(), b"0.4.0\r\n");
    assert_eq!(fs::read(install.join("previous.txt")).unwrap(), b"0.3.2\n");
}

#[cfg(windows)]
#[test]
fn refused_rollback_write_keeps_original_history_in_a_synced_recovery_file() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_root, install) = fixture();
    let mut locked = None;
    let error = publish_with(
        staged(&install),
        &install,
        NEW,
        Some(OLD),
        |path, bytes, owned| {
            if path.file_name().unwrap() == "current.txt" {
                locked = Some(
                    fs::OpenOptions::new()
                        .read(true)
                        .share_mode(3)
                        .open(install.join("previous.txt"))
                        .unwrap(),
                );
                bail!("injected current selector failure")
            }
            write_owned(path, bytes, owned)
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains("recovery needs inspection"));
    assert_eq!(fs::read(install.join("current.txt")).unwrap(), b"0.4.0\r\n");
    assert_eq!(fs::read(install.join("previous.txt")).unwrap(), b"0.4.0");
    assert_eq!(fs::read_dir(install.join("versions")).unwrap().count(), 0);
    let backups = rollback_backups(&install);
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(&backups[0]).unwrap(), b"0.3.2\n");
    assert!(error.to_string().contains(backups[0].to_str().unwrap()));
    drop(locked);
}

#[cfg(windows)]
#[tokio::test]
async fn actual_updater_recovers_locked_selector_and_accepts_a_later_explicit_request() {
    use super::super::{UpdateManifest, install_manifest};
    use sha2::{Digest, Sha256};
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::Duration;
    for program in ["eef", "eefn"] {
        let (_root, install) = fixture();
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        zip.start_file(
            format!("{program}.exe"),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"never-executed application fixture")
            .unwrap();
        zip.start_file("bundle.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(
            &serde_json::to_vec(&serde_json::json!({"name":program,"version":NEW})).unwrap(),
        )
        .unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let artifact = install.join("test-artifact.zip");
        fs::write(&artifact, &bytes).unwrap();
        let manifest = UpdateManifest {
            version: NEW.into(),
            url: artifact.to_string_lossy().into(),
            sha256: hex::encode(Sha256::digest(&bytes)),
            size_bytes: Some(bytes.len() as u64),
        };
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(install.join("current.txt"))
            .unwrap();
        let error = install_manifest(
            &manifest,
            &install,
            Duration::from_secs(2),
            program,
            OLD,
            false,
            || Ok(()),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("previous selectors restored"));
        assert_eq!(fs::read(install.join("current.txt")).unwrap(), b"0.4.0\r\n");
        assert_eq!(fs::read(install.join("previous.txt")).unwrap(), b"0.3.2\n");
        assert!(!install.join("versions").join(NEW).exists());
        assert!(rollback_backups(&install).is_empty());
        drop(locked);
        let applied = install_manifest(
            &manifest,
            &install,
            Duration::from_secs(2),
            program,
            OLD,
            false,
            || Ok(()),
        )
        .await
        .unwrap();
        assert_eq!(applied.new_version, NEW);
        assert_eq!(applied.previous_version.as_deref(), Some(OLD));
        assert!(applied.restart);
        assert_eq!(
            fs::read(install.join("config.json")).unwrap(),
            b"owner stable-only update policy"
        );
    }
}

#[cfg(windows)]
#[test]
fn refused_directory_withdrawal_reports_both_paths_and_preserves_payload_and_history() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
    let (_root, install) = fixture();
    let stage = staged(&install);
    let original = stage.path().to_owned();
    let destination = install.join("versions").join(NEW);
    let mut locked = None;
    let error = publish_with(stage, &install, NEW, Some(OLD), |path, bytes, owned| {
        if path.file_name().unwrap() == "current.txt" {
            locked = Some(
                fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                    .share_mode(3)
                    .open(&destination)
                    .unwrap(),
            );
            bail!("injected current selector failure")
        }
        write_owned(path, bytes, owned)
    })
    .unwrap_err();
    let message = error.to_string();
    assert!(message.contains("recovery needs inspection"));
    assert!(message.contains(destination.to_str().unwrap()));
    assert!(message.contains(original.to_str().unwrap()));
    assert_eq!(
        fs::read(destination.join("eefn.exe")).unwrap(),
        b"payload fixture; never executed"
    );
    assert!(!original.exists());
    assert_eq!(fs::read(install.join("current.txt")).unwrap(), b"0.4.0\r\n");
    assert_eq!(fs::read(install.join("previous.txt")).unwrap(), b"0.3.2\n");
    let backups = rollback_backups(&install);
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(&backups[0]).unwrap(), b"0.3.2\n");
    drop(locked);
}
