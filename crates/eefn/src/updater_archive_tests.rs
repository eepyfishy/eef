use super::*;
use std::{fs, io::Write, path::Path, time::Duration};

fn lock_at(root: &Path) -> File {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join(".update.lock"))
        .unwrap();
    fs2::FileExt::try_lock_exclusive(&file).unwrap();
    file
}

fn probe_at(root: &Path) -> File {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join(".update.lock"))
        .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn abandoned_archive_work_keeps_install_lock_through_native_work_and_staging_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let directory = root.path().to_path_buf();
    let waiting = tokio::spawn(on_worker(lock_at(root.path()), move || {
        let staging = tempfile::Builder::new()
            .prefix(".incoming-")
            .tempdir_in(directory)?;
        fs::write(staging.path().join("inert.txt"), b"never executed")?;
        let _ = entered.send(staging.path().to_path_buf());
        let _ = held.recv();
        Ok(staging)
    }));
    let staging = tokio::time::timeout(Duration::from_secs(3), started)
        .await
        .unwrap()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    assert!(
        !waiting.is_finished(),
        "Current-thread timer remains responsive"
    );
    waiting.abort();
    assert!(
        waiting
            .await
            .err()
            .expect("observer should be cancelled")
            .is_cancelled()
    );
    assert!(staging.join("inert.txt").is_file());
    let probe = probe_at(root.path());
    assert!(fs2::FileExt::try_lock_exclusive(&probe).is_err());
    drop(release);
    tokio::time::timeout(Duration::from_secs(3), async {
        while fs2::FileExt::try_lock_exclusive(&probe).is_err() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        !staging.exists(),
        "Staging cleanup precedes installation lock release"
    );
    assert!(!root.path().join("current.txt").exists());
    assert!(!root.path().join("previous.txt").exists());
}

fn archive(program: &str, version: &str, metadata_product: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file(
        format!("{program}.exe"),
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"archive fixture only, never executed")
        .unwrap();
    zip.start_file("bundle.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(
        &serde_json::to_vec(&serde_json::json!({"name":metadata_product,"version":version}))
            .unwrap(),
    )
    .unwrap();
    zip.finish().unwrap().into_inner()
}

#[tokio::test]
async fn native_archive_validation_preserves_selectors_and_cleans_failed_or_unselected_staging() {
    for program in ["eef", "eefn"] {
        for fault in ["size", "hash", "zip", "product", "version", "valid"] {
            let root = tempfile::tempdir().unwrap();
            let versions = root.path().join("versions");
            fs::create_dir(&versions).unwrap();
            fs::write(root.path().join("current.txt"), b"98.0.0\n").unwrap();
            fs::write(root.path().join("previous.txt"), b"97.0.0\n").unwrap();
            let bytes = if fault == "zip" {
                b"not a ZIP".to_vec()
            } else {
                archive(
                    program,
                    if fault == "version" {
                        "100.0.0"
                    } else {
                        "99.0.0"
                    },
                    if fault == "product" { "other" } else { program },
                )
            };
            let manifest = UpdateManifest {
                version: "99.0.0".into(),
                url: "https://example.invalid/not-requested.zip".into(),
                sha256: if fault == "hash" {
                    "0".repeat(64)
                } else {
                    hex::encode(Sha256::digest(&bytes))
                },
                size_bytes: Some(bytes.len() as u64 + u64::from(fault == "size")),
            };
            let result = prepare(
                bytes,
                manifest,
                versions.clone(),
                program.into(),
                lock_at(root.path()),
            )
            .await;
            if fault == "valid" {
                let prepared = result.ok().expect("Valid inert archive must prepare");
                assert!(
                    prepared
                        .value
                        .path()
                        .join(format!("{program}.exe"))
                        .is_file()
                );
                assert!(fs2::FileExt::try_lock_exclusive(&probe_at(root.path())).is_err());
                drop(prepared);
            } else {
                let error = result.err().expect("Malformed archive must fail");
                let message = format!("{error:#}");
                match fault {
                    "size" => assert!(message.contains("declared size"), "{message}"),
                    "hash" => assert!(message.contains("sha256 mismatch"), "{message}"),
                    "product" | "version" => {
                        assert!(message.contains("product/version"), "{message}")
                    }
                    "zip" => {}
                    _ => unreachable!(),
                }
            }
            fs2::FileExt::try_lock_exclusive(&probe_at(root.path())).unwrap();
            assert_eq!(fs::read_dir(&versions).unwrap().count(), 0);
            assert_eq!(
                fs::read(root.path().join("current.txt")).unwrap(),
                b"98.0.0\n"
            );
            assert_eq!(
                fs::read(root.path().join("previous.txt")).unwrap(),
                b"97.0.0\n"
            );
            assert!(
                !versions.join("99.0.0").exists(),
                "Preparation never selects or publishes"
            );
        }
    }
}
