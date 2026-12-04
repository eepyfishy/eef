use super::*;
use crate::model_downloads::{DownloadCommand, DownloadRequest, NodeModelsAction};
use std::sync::atomic::{AtomicUsize, Ordering};

fn entry(id: &str) -> Value {
    json!({"id":id,"name":"Capacity fixture","url":"https://example.invalid/not-requested.gguf",
        "sha256":"a".repeat(64),"bytes":100,"recommended_ram_gb":2,"recommended_cpu_threads":2})
}

#[test]
fn comparisons_keep_system_ram_distinct_from_available_ram_and_runtime_fit() {
    let catalog = json!([entry("chosen")]);
    let view = assess(&catalog, Sample::new(4 * GIB, 0, Some(4), Some(100)), 123).unwrap();
    assert_eq!(view["sample"]["available_ram_bytes"], 0);
    let model = &view["candidates"][0];
    for field in ["system_ram", "cpu_parallelism", "uncached_gguf_download"] {
        assert_eq!(model[field]["status"], "within_sampled_capacity", "{field}");
    }
    assert_eq!(model["system_ram"]["required"], 2 * GIB);
    assert_eq!(model["ollama_storage"], "provider_managed_unknown");
    assert_eq!(model["runtime_fit_verified"], false);
    for flag in [
        "default_model_selected",
        "selection_changed",
        "download_started",
        "model_loaded",
        "network_requested",
        "execution_authorized",
        "restart_requested",
        "resources_reserved",
        "storage_policy_checked",
        "runtime_fit_verified",
    ] {
        assert_eq!(view[flag], false, "{flag}");
    }
    let constrained = assess(&catalog, Sample::new(GIB, GIB, Some(1), Some(0)), 124).unwrap();
    for field in ["system_ram", "cpu_parallelism", "uncached_gguf_download"] {
        assert_eq!(
            constrained["candidates"][0][field]["status"],
            "insufficient"
        );
    }
    let unavailable = assess(&catalog, Sample::new(0, 0, None, None), 125).unwrap();
    assert!(unavailable["sample"]["total_ram_bytes"].is_null());
    for field in ["system_ram", "cpu_parallelism", "uncached_gguf_download"] {
        assert_eq!(unavailable["candidates"][0][field]["status"], "unknown");
    }
    assert!(serde_json::to_value(Sample::new(GIB,2*GIB,Some(0),None)).unwrap()["available_ram_bytes"].is_null());
}

#[test]
fn missing_invalid_overflow_and_ambiguous_catalog_metadata_do_not_invent_capacity() {
    let sample = Sample::new(4 * GIB, 3 * GIB, Some(4), Some(1000));
    let mut model = entry("chosen");
    model.as_object_mut().unwrap().remove("recommended_ram_gb");
    model["recommended_cpu_threads"] = json!("many");
    model["sha256"] = json!("invalid");
    let view = assess(&json!([model]), sample.clone(), 1).unwrap();
    assert_eq!(
        view["candidates"][0]["system_ram"]["reason"],
        "catalog_requirement_not_provided"
    );
    assert_eq!(
        view["candidates"][0]["cpu_parallelism"]["reason"],
        "invalid_catalog_estimate"
    );
    assert_eq!(
        view["candidates"][0]["uncached_gguf_download"]["status"],
        "unknown"
    );
    for bad in [
        json!(0),
        json!(-1),
        json!(u64::MAX),
        json!(1.5),
        json!(true),
    ] {
        let mut model = entry("chosen");
        model["recommended_ram_gb"] = bad;
        assert_eq!(
            assess(&json!([model]), sample.clone(), 1).unwrap()["candidates"][0]["system_ram"]["status"],
            "unknown"
        );
    }
    assert!(assess(&json!([entry("same"), entry("same")]), sample.clone(), 1).is_err());
    assert!(assess(&json!([{"id":"bad\nidentity"}]), sample.clone(), 1).is_err());
    assert!(assess(&json!({}), sample.clone(), 1).is_err());
    let many = (0..65).map(|n| entry(&format!("m{n}"))).collect::<Vec<_>>();
    assert!(assess(&json!(many), sample.clone(), 1).is_err());
    assert_eq!(
        assess(&json!([]), sample, 1).unwrap()["candidates"],
        json!([])
    );
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_inspection_keeps_native_slot_and_never_queues_more_sampling() {
    let slots = Arc::new(Semaphore::new(1));
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let waiting = tokio::spawn(on_worker(slots.clone(), move || {
        let _ = entered.send(());
        let _ = held.recv();
        Ok(json!({"finished":true}))
    }));
    tokio::time::timeout(std::time::Duration::from_secs(3), started)
        .await
        .unwrap()
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    assert!(
        !waiting.is_finished(),
        "Current-thread timer remains responsive while native work is held"
    );
    waiting.abort();
    assert!(waiting.await.unwrap_err().is_cancelled());
    assert_eq!(slots.available_permits(), 0);
    let calls = Arc::new(AtomicUsize::new(0));
    let reached = calls.clone();
    let error = on_worker(slots.clone(), move || {
        reached.fetch_add(1, Ordering::SeqCst);
        Ok(json!({}))
    })
    .await
    .unwrap_err();
    assert!(error.to_string().contains("inspection busy"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    drop(release);
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while slots.available_permits() != 1 {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn real_capacity_command_reads_only_and_never_queries_the_model_provider() {
    let root = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let path = root.path().join("node.json");
    let config = json!({"node_id":"capacity-fixture","models":{"provider":"ollama","ollama":{"base_url":format!("http://{}",listener.local_addr().unwrap())}},"model_catalog":[entry("chosen")]});
    std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    let service = NodeService::new(path.clone(), "capacity-fixture".into());
    let before = std::fs::read(&path).unwrap();
    let download = service.live.lock().unwrap()["download"].clone();
    let directory = service.model_directory();
    assert!(!directory.exists());
    let request = |node: &str, schema| DownloadRequest {
        schema_version: schema,
        expected_node_id: node.into(),
        command: DownloadCommand::Fit {},
    };
    let report = service
        .download_command(request("capacity-fixture", 1))
        .await;
    assert_eq!(report["success"], true, "{report}");
    assert_eq!(report["report_type"], "model_download");
    assert!(report["operation_id"].is_null());
    assert_eq!(report["retention"], "not_retained");
    assert_eq!(report["progress_retention"], "not_applicable");
    assert_eq!(report["fit"]["schema_version"], 1);
    assert_eq!(report["fit"]["report_type"], "model_capacity");
    assert_eq!(report["fit"]["candidates"][0]["id"], "chosen");
    assert_eq!(report["fit"]["network_requested"], false);
    assert_eq!(
        service.download_command(request("other", 1)).await["success"],
        false
    );
    assert_eq!(
        service
            .download_command(request("capacity-fixture", 2))
            .await["success"],
        false
    );
    assert_eq!(std::fs::read(path).unwrap(), before);
    assert!(!directory.exists());
    assert_eq!(service.live.lock().unwrap()["download"], download);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn fit_cli_maps_to_a_read_only_parameter_free_operation() {
    use clap::Parser;
    #[derive(clap::Parser)]
    struct Cli {
        #[command(subcommand)]
        command: NodeModelsAction,
    }
    let parsed = Cli::try_parse_from(["models", "fit"]).unwrap();
    let command = parsed.command.download_command().unwrap();
    assert!(!command.mutating());
    assert!(command.operation_id().is_none());
    command.validate().unwrap();
    assert_eq!(
        serde_json::to_value(command).unwrap(),
        json!({"operation":"fit"})
    );
    for extra in [
        json!({"operation":"fit","model":"chosen"}),
        json!({"operation":"fit","catalog":[]}),
        json!({"operation":"fit","sample":{}}),
    ] {
        assert!(serde_json::from_value::<DownloadCommand>(extra).is_err());
    }
    assert!(Cli::try_parse_from(["models", "fit", "--install"]).is_err());
    assert!(Cli::try_parse_from(["models", "fit", "--model", "chosen"]).is_err());
}
