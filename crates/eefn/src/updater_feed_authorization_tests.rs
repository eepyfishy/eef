//! Stable-feed authorization uses the same owner guard as explicit selection.
use super::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

fn archive(program: &str, version: &str) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    zip.start_file(
        format!("{program}.exe"),
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"fixture only, never executed").unwrap();
    zip.start_file("bundle.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(
        &serde_json::to_vec(&serde_json::json!({"name": program, "version": version})).unwrap(),
    )
    .unwrap();
    zip.finish().unwrap().into_inner()
}

fn manifest_file(path: &Path, version: &str, url: String, bytes: &[u8]) -> PathBuf {
    let manifest = UpdateManifest {
        version: version.into(),
        url,
        sha256: hex::encode(Sha256::digest(bytes)),
        size_bytes: Some(bytes.len() as u64),
    };
    let file = path.join("feed.json");
    fs::write(&file, serde_json::to_vec(&manifest).unwrap()).unwrap();
    file
}

#[tokio::test]
async fn guarded_feed_denial_precedes_manifest_io_and_installation_changes() {
    for program in ["eef", "eefn"] {
        let root = tempfile::tempdir().unwrap();
        let calls = AtomicUsize::new(0);
        let absent_feed = root.path().join("absent-feed.json");
        let error = apply_for_running_authorized(
            absent_feed.to_str().unwrap(),
            root.path(),
            Duration::from_secs(1),
            program,
            "98.0.0",
            || -> Result<()> {
                calls.fetch_add(1, Ordering::SeqCst);
                bail!("owner revoked remote updates")
            },
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("owner revoked remote updates"),
            "{error:#}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn guarded_feed_rechecks_saved_revocation_during_artifact_transfer() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for program in ["eef", "eefn"] {
        let root = tempfile::tempdir().unwrap();
        let install = root.path().join("install");
        fs::create_dir(&install).unwrap();
        fs::write(install.join("current.txt"), b"98.0.0\n").unwrap();
        fs::write(install.join("previous.txt"), b"97.0.0\n").unwrap();
        let config = root.path().join("node.json");
        fs::write(&config, br#"{"permissions":{"remote_updates":true}}"#).unwrap();
        let service = crate::NodeService::new(config.clone(), "feed-fixture".into());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/artifact.zip", listener.local_addr().unwrap());
        let bytes = archive(program, "99.0.0");
        let feed = manifest_file(root.path(), "99.0.0", url, &bytes);
        let feed_before = fs::read(&feed).unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let served = requests.clone();
        let revoking = service.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) =
                tokio::time::timeout(Duration::from_secs(5), listener.accept()).await??;
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                let mut buffer = [0; 256];
                let count = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buffer))
                    .await??;
                anyhow::ensure!(
                    count > 0 && headers.len() + count <= 8192,
                    "Invalid fixture request"
                );
                headers.extend_from_slice(&buffer[..count]);
            }
            anyhow::ensure!(
                headers.starts_with(b"GET /artifact.zip "),
                "Unexpected fixture route"
            );
            served.fetch_add(1, Ordering::SeqCst);
            // Serialize the owner's saved revocation through the real config
            // lock, after the initial check but before delivering the artifact.
            tokio::task::spawn_blocking(move || {
                revoking.serialize_configuration(|| {
                    crate::atomic_file::write(
                        &config,
                        br#"{"permissions":{"remote_updates":false}}"#,
                    )?;
                    Ok(())
                })
            })
            .await??;
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        bytes.len()
                    )
                    .as_bytes(),
                )
                .await?;
            stream.write_all(&bytes).await?;
            Ok::<(), anyhow::Error>(())
        });
        let checks = AtomicUsize::new(0);
        let outcome = apply_for_running_authorized(
            feed.to_str().unwrap(),
            &install,
            Duration::from_secs(5),
            program,
            "98.0.0",
            || {
                checks.fetch_add(1, Ordering::SeqCst);
                service.require_remote_update_permission()
            },
        )
        .await;
        server.await.unwrap().unwrap();
        let error = outcome.unwrap_err();
        assert!(error.to_string().contains("not allowed"), "{error:#}");
        assert_eq!(requests.load(Ordering::SeqCst), 1, "No artifact retry");
        assert_eq!(
            checks.load(Ordering::SeqCst),
            2,
            "Initial and final owner checks"
        );
        assert_eq!(fs::read(install.join("current.txt")).unwrap(), b"98.0.0\n");
        assert_eq!(fs::read(install.join("previous.txt")).unwrap(), b"97.0.0\n");
        assert_eq!(
            fs::read_dir(install.join("versions")).unwrap().count(),
            0,
            "No selected or abandoned staged version"
        );
        assert_eq!(fs::read(feed).unwrap(), feed_before);
        assert_eq!(
            service.read_config().unwrap()["permissions"]["remote_updates"],
            false
        );
    }
}

struct ObserveSelection {
    path: PathBuf,
    observed: Arc<Mutex<Vec<Vec<u8>>>>,
}
impl Drop for ObserveSelection {
    fn drop(&mut self) {
        self.observed
            .lock()
            .unwrap()
            .push(fs::read(&self.path).unwrap());
    }
}

#[tokio::test]
async fn guarded_feed_keeps_final_guard_until_selection_and_remains_stable_only() {
    for program in ["eef", "eefn"] {
        let root = tempfile::tempdir().unwrap();
        let install = root.path().join("install");
        fs::create_dir(&install).unwrap();
        let selector = install.join("current.txt");
        fs::write(&selector, b"98.0.0\n").unwrap();
        fs::write(install.join("previous.txt"), b"97.0.0\n").unwrap();
        let bytes = archive(program, "99.0.0");
        let artifact = root.path().join("artifact.zip");
        fs::write(&artifact, &bytes).unwrap();
        let feed = manifest_file(
            root.path(),
            "99.0.0",
            artifact.to_str().unwrap().into(),
            &bytes,
        );
        let unchanged_feed = fs::read(&feed).unwrap();
        let drops = Arc::new(Mutex::new(Vec::new()));
        let authorize = || -> Result<ObserveSelection> {
            Ok(ObserveSelection {
                path: selector.clone(),
                observed: drops.clone(),
            })
        };
        let applied = apply_for_running_authorized(
            feed.to_str().unwrap(),
            &install,
            Duration::from_secs(2),
            program,
            "98.0.0",
            &authorize,
        )
        .await
        .unwrap();
        assert_eq!(applied.new_version, "99.0.0");
        assert_eq!(applied.previous_version.as_deref(), Some("98.0.0"));
        assert!(applied.restart);
        assert_eq!(
            *drops.lock().unwrap(),
            vec![b"98.0.0\n".to_vec(), b"99.0.0\n".to_vec()],
            "The final guard drops only after activation"
        );
        assert_eq!(fs::read(&feed).unwrap(), unchanged_feed);
        assert_eq!(fs::read(install.join("previous.txt")).unwrap(), b"98.0.0");
        let selected = fs::read(&selector).unwrap();
        let previous = fs::read(install.join("previous.txt")).unwrap();
        // A guarded caller cannot opt into an alpha through a stable feed.
        manifest_file(
            root.path(),
            "100.0.0-alpha.1",
            artifact.to_str().unwrap().into(),
            &bytes,
        );
        let error = apply_for_running_authorized(
            feed.to_str().unwrap(),
            &install,
            Duration::from_secs(2),
            program,
            "99.0.0",
            &authorize,
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("prerelease updates are blocked"),
            "{error:#}"
        );
        fs::write(
            &feed,
            br#"{"schema_version":1,"enabled":false,"reason":"owner paused"}"#,
        )
        .unwrap();
        let error = apply_for_running_authorized(
            feed.to_str().unwrap(),
            &install,
            Duration::from_secs(2),
            program,
            "99.0.0",
            &authorize,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("paused"), "{error:#}");
        assert_eq!(
            drops.lock().unwrap().len(),
            4,
            "Rejected feeds never reach final activation"
        );
        assert_eq!(fs::read(selector).unwrap(), selected);
        assert_eq!(fs::read(install.join("previous.txt")).unwrap(), previous);
        assert_eq!(fs::read_dir(install.join("versions")).unwrap().count(), 1);
    }
}
