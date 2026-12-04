use super::*;
use sha2::{Digest, Sha256};
use std::io::Write;

#[tokio::test]
async fn successful_remote_feed_apply_records_staged_version_and_restart_hints_only_after_authorization()
 {
    let root = tempfile::tempdir().unwrap();
    let install = root.path().join("install");
    std::fs::create_dir(&install).unwrap();
    std::fs::write(install.join("current.txt"), b"98.0.0\n").unwrap();
    std::fs::write(install.join("previous.txt"), b"97.0.0\n").unwrap();
    let config_path = root.path().join("node.json");
    let mut config = json!({"node_id":"update-status-fixture","permissions":{"remote_updates":false},"owner_marker":"preserved"});
    std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let service = crate::NodeService::new(config_path.clone(), "update-status-fixture".into());
    {
        let mut live = service.live.lock().unwrap();
        live["version"] = json!("98.0.0");
        live["update"] = json!({"installed_version":"98.0.0","restart_required":false,"owner_marker":"preserved"});
    }
    let before = service.live.lock().unwrap().clone();

    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("eefn.exe", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"update status fixture only, never executed")
        .unwrap();
    zip.start_file("bundle.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(br#"{"name":"eefn","version":"99.0.0"}"#)
        .unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    let artifact = root.path().join("artifact.zip");
    std::fs::write(&artifact, &bytes).unwrap();
    let manifest = crate::updater::UpdateManifest {
        version: "99.0.0".into(),
        url: artifact.to_str().unwrap().into(),
        sha256: hex::encode(Sha256::digest(&bytes)),
        size_bytes: Some(bytes.len() as u64),
    };
    let feed = root.path().join("feed.json");
    std::fs::write(&feed, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let feed_before = std::fs::read(&feed).unwrap();
    let policy = NodePolicy {
        remote_updates: true,
        ..Default::default()
    };
    let engine = NodeEngine::new(false, vec![], install.clone())
        .unwrap()
        .with_policy(policy)
        .unwrap()
        .with_service(service.clone())
        .with_update_manifest(Some(feed.to_str().unwrap().into()));

    // An applied allowance does not revive a saved owner denial or publish hints.
    let error = engine
        .execute("node.update", "apply", json!({}))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("not allowed"), "{error:#}");
    assert_eq!(*service.live.lock().unwrap(), before);
    assert!(!install.join("versions").exists());
    assert!(!install.join(".update.lock").exists());

    config["permissions"]["remote_updates"] = json!(true);
    let saved = serde_json::to_vec(&config).unwrap();
    crate::atomic_file::write(&config_path, &saved).unwrap();
    let applied = engine
        .execute("node.update", "apply", json!({}))
        .await
        .unwrap();
    assert_eq!(applied["new_version"], "99.0.0");
    assert_eq!(applied["previous_version"], "98.0.0");
    assert_eq!(applied["restart"], true);
    assert_eq!(
        std::fs::read(install.join("current.txt")).unwrap(),
        b"99.0.0\n"
    );
    assert_eq!(
        std::fs::read(install.join("previous.txt")).unwrap(),
        b"98.0.0"
    );
    let mut expected = before;
    expected["pending_restart"] = json!(true);
    expected["update"]["installed_version"] = json!("99.0.0");
    expected["update"]["restart_required"] = json!(true);
    assert_eq!(*service.live.lock().unwrap(), expected);
    assert_eq!(
        expected["version"], "98.0.0",
        "Running version remains distinct from the staged update"
    );
    assert_eq!(std::fs::read(config_path).unwrap(), saved);
    assert_eq!(std::fs::read(&feed).unwrap(), feed_before);

    // A later feed check keeps the staged version and restart hints, and does
    // not offer the already staged version again.
    let check = service
        .observe_update_feed(feed.to_str().unwrap())
        .await
        .unwrap();
    assert_eq!(check.latest_version, "99.0.0");
    // The returned check agrees with the status, so no caller re-applies it.
    assert!(!check.update_available);
    assert!(check.require_available().is_err());
    let live = service.live.lock().unwrap().clone();
    assert_eq!(live["pending_restart"], true);
    assert_eq!(live["update"]["installed_version"], "99.0.0");
    assert_eq!(live["update"]["restart_required"], true);
    assert_eq!(live["update"]["latest_version"], "99.0.0");
    assert_eq!(live["update"]["update_available"], false);
    // No other feed version is offered before the restart either: the
    // installer refuses any install while an update is staged.
    for version in ["50.0.0", "100.0.0"] {
        let feed_manifest = crate::updater::UpdateManifest {
            version: version.into(),
            ..manifest.clone()
        };
        std::fs::write(&feed, serde_json::to_vec(&feed_manifest).unwrap()).unwrap();
        let check = service
            .observe_update_feed(feed.to_str().unwrap())
            .await
            .unwrap();
        assert!(!check.update_available, "{version}");
        let live = service.live.lock().unwrap().clone();
        assert_eq!(live["update"]["latest_version"], version);
        assert_eq!(live["update"]["update_available"], false, "{version}");
        assert_eq!(live["update"]["installed_version"], "99.0.0");
        assert_eq!(live["update"]["restart_required"], true);
    }
    // A failed check keeps them too.
    std::fs::write(&feed, b"not a feed").unwrap();
    assert!(
        service
            .observe_update_feed(feed.to_str().unwrap())
            .await
            .is_err()
    );
    let live = service.live.lock().unwrap().clone();
    assert_eq!(live["update"]["check_unconfirmed"], true);
    assert_eq!(live["update"]["installed_version"], "99.0.0");
    assert_eq!(live["update"]["restart_required"], true);
}
