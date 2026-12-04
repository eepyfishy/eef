//! Read-only catalog comparisons, never runtime-fit or installation authority.
use crate::{NodeService, model_manifest::GgufArtifact};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::Path,
    sync::{Arc, OnceLock},
};
use sysinfo::{MemoryRefreshKind, RefreshKind, System};
use tokio::sync::Semaphore;

const MAX_CANDIDATES: usize = 64;
const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
struct Sample {
    total_ram_bytes: Option<u64>,
    available_ram_bytes: Option<u64>,
    cpu_parallelism: Option<u64>,
    model_drive_free_bytes: Option<u64>,
}

impl Sample {
    fn new(total: u64, available: u64, cpu: Option<u64>, free: Option<u64>) -> Self {
        Self {
            total_ram_bytes: (total > 0).then_some(total),
            available_ram_bytes: (total > 0 && available <= total).then_some(available),
            cpu_parallelism: cpu.filter(|n| *n > 0),
            model_drive_free_bytes: free,
        }
    }
    fn collect(directory: &Path) -> Self {
        // No process scan, CPU usage benchmark, disk enumeration or model query.
        let system = System::new_with_specifics(
            RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
        );
        let absolute = if directory.is_absolute() {
            Some(directory.to_path_buf())
        } else {
            std::env::current_dir()
                .ok()
                .map(|root| root.join(directory))
        };
        let free = absolute.as_deref().and_then(|path| {
            path.ancestors()
                .find(|p| p.is_dir())
                .and_then(|p| fs2::available_space(p).ok())
        });
        Self::new(
            system.total_memory(),
            system.available_memory(),
            std::thread::available_parallelism()
                .ok()
                .map(|n| n.get() as u64),
            free,
        )
    }
}

fn estimate(entry: &Value, field: &str, multiplier: u64) -> (Option<u64>, &'static str) {
    match entry.get(field) {
        None => (None, "catalog_requirement_not_provided"),
        Some(value) => match value
            .as_u64()
            .filter(|n| *n > 0)
            .and_then(|n| n.checked_mul(multiplier))
        {
            Some(value) => (Some(value), "catalog_estimate"),
            None => (None, "invalid_catalog_estimate"),
        },
    }
}

fn compare(
    observed: Option<u64>,
    required: Option<u64>,
    unit: &str,
    basis: &str,
    missing: &str,
) -> Value {
    let (status, reason) = match (observed, required) {
        (_, None) => ("unknown", missing),
        (None, Some(_)) => ("unknown", "measurement_unavailable"),
        (Some(have), Some(need)) if have < need => ("insufficient", "below_catalog_requirement"),
        _ => ("within_sampled_capacity", "catalog_comparison_only"),
    };
    json!({"status":status,"observed":observed,"required":required,"unit":unit,"basis":basis,"reason":reason})
}

fn assess(catalog: &Value, sample: Sample, sampled_at_ms: u64) -> Result<Value> {
    let entries = catalog.as_array().context("Model catalog must be a list")?;
    ensure!(
        entries.len() <= MAX_CANDIDATES,
        "Model capacity report supports at most 64 catalog entries"
    );
    let mut ids = BTreeSet::new();
    let mut candidates = Vec::with_capacity(entries.len());
    for entry in entries {
        let id = entry["id"]
            .as_str()
            .context("Catalog model identity is missing")?;
        crate::model_selection::validate_id(id)?;
        ensure!(ids.insert(id), "Catalog model identities must be unique");
        let name = entry["name"]
            .as_str()
            .filter(|s| s.len() <= 256 && !s.chars().any(char::is_control))
            .unwrap_or(id);
        let (ram, ram_reason) = estimate(entry, "recommended_ram_gb", GIB);
        let (cpu, cpu_reason) = estimate(entry, "recommended_cpu_threads", 1);
        let artifact = GgufArtifact::from_catalog(entry).ok();
        let disk = artifact.as_ref().map(|a| a.bytes);
        candidates.push(json!({
            "id":id,"name":name,
            "system_ram":compare(sample.total_ram_bytes,ram,"bytes","catalog_system_ram_recommendation",ram_reason),
            "cpu_parallelism":compare(sample.cpu_parallelism,cpu,"threads","catalog_cpu_thread_recommendation",cpu_reason),
            "uncached_gguf_download":compare(sample.model_drive_free_bytes,disk,"bytes","verified_catalog_artifact_bytes","artifact_metadata_unavailable_or_invalid"),
            "ollama_storage":"provider_managed_unknown",
            "runtime_fit_verified":false,
        }));
    }
    Ok(json!({
        "schema_version":1,"report_type":"model_capacity","sampled_at_ms":sampled_at_ms,
        "scope":"this_node_catalog_snapshot","sample":sample,"candidates":candidates,
        "default_model_selected":false,"selection_changed":false,"download_started":false,
        "model_loaded":false,"network_requested":false,"execution_authorized":false,
        "restart_requested":false,"resources_reserved":false,"storage_policy_checked":false,
        "runtime_fit_verified":false,"gpu_capacity":"unknown",
        "note":"Point-in-time catalog comparisons only. System RAM recommendations are not runtime allocations; available RAM is reported separately. CPU performance, GPU/context/backend compatibility and model quality are unverified. GGUF space is for a fresh download on this node's model drive, not Ollama storage or cache-policy approval. Inspect install-plan for the chosen model before installation. Nothing is selected, loaded, downloaded or reserved.",
    }))
}

async fn on_worker(
    slots: Arc<Semaphore>,
    collect: impl FnOnce() -> Result<Value> + Send + 'static,
) -> Result<Value> {
    let owned = slots
        .try_acquire_owned()
        .context("Model capacity inspection busy; no queued or automatic retry")?;
    tokio::task::spawn_blocking(move || {
        // Observer cancellation does not release native capacity early.
        let _owned = owned;
        collect()
    })
    .await
    .context("Model capacity worker unavailable; inspection unconfirmed, no retry")?
}

pub(super) async fn report(service: Arc<NodeService>) -> Result<Value> {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let slots = SLOTS.get_or_init(|| Arc::new(Semaphore::new(1))).clone();
    on_worker(slots, move || {
        let config = service.read_config()?;
        let bundled: Value =
            serde_json::from_str(include_str!("../../../config/model-catalog.json"))?;
        let catalog = config.get("model_catalog").unwrap_or(&bundled);
        let sample = Sample::collect(&service.model_directory());
        assess(catalog, sample, crate::protocol::now_ms())
    })
    .await
}

#[cfg(test)]
#[path = "model_capacity_tests.rs"]
mod tests;
