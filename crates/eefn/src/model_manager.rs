//! Explicit, owner-requested model installation. Never called during setup.
use crate::service::NodeService;
use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use serde_json::{Value, json};
#[cfg(test)]
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

const MAX_METADATA_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROGRESS_LINE: usize = 64 * 1024;

pub async fn bounded_json(mut response: reqwest::Response) -> Result<Value> {
    if response
        .content_length()
        .is_some_and(|size| size > MAX_METADATA_BYTES as u64)
    {
        bail!("The model service response is too large")
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > MAX_METADATA_BYTES.saturating_sub(bytes.len()) {
            bail!("The model service response is too large")
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&bytes)?)
}

pub(crate) fn installed_index(directory: &std::path::Path) -> Result<Vec<Value>> {
    use std::io::Read;
    let file = match std::fs::File::open(directory.join("installed.json")) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_METADATA_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_METADATA_BYTES {
        bail!("Installed-model index is too large")
    }
    serde_json::from_slice(&bytes)
        .context("The installed-model index is damaged; it was not overwritten")
}

fn storage(directory: &std::path::Path, backend: &str) -> Value {
    if backend == "ollama" {
        return json!({"scope":"ollama","free_bytes":null,"message":"Ollama manages its own storage. Its free space is not reported here; this node's free space is not an Ollama disk check."});
    }
    let absolute = if directory.is_absolute() {
        directory.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(directory)
    };
    let free = absolute
        .ancestors()
        .find(|path| path.is_dir())
        .and_then(|path| fs2::available_space(path).ok());
    json!({"scope":"node","directory":directory,"free_bytes":free,"message":"Free space on this node's model drive. Download size is checked before and during transfer."})
}

pub(crate) fn catalog(config: &Value) -> Value {
    let curated = config.get("model_catalog").cloned().unwrap_or_else(|| {
        serde_json::from_str(include_str!("../../../config/model-catalog.json"))
            .expect("model catalog")
    });
    crate::custom_models::merge(curated, config)
}
fn base(config: &Value) -> String {
    config
        .pointer("/models/ollama/base_url")
        .and_then(Value::as_str)
        .unwrap_or("http://127.0.0.1:11434")
        .trim_end_matches('/')
        .into()
}
async fn ollama_models(config: &Value) -> Result<Value> {
    bounded_json(
        reqwest::Client::new()
            .get(format!("{}/api/tags", base(config)))
            .timeout(Duration::from_secs(2))
            .send()
            .await?
            .error_for_status()?,
    )
    .await
}
pub async fn list(state: &NodeService) -> Result<Value> {
    let config = state.read_config()?;
    let ollama = ollama_models(&config).await.ok();
    let provider = config
        .pointer("/models/provider")
        .and_then(Value::as_str)
        .unwrap_or("auto");
    let backend = if provider == "ollama" || (provider == "auto" && ollama.is_some()) {
        "ollama"
    } else {
        "llamacpp"
    };
    let directory = state.model_directory();
    let mut installed = installed_index(&directory)?;
    for item in &mut installed {
        item["available"] = json!(
            item["path"]
                .as_str()
                .is_some_and(|path| std::path::Path::new(path).is_file())
        );
    }
    Ok(
        json!({"backend":backend,"ollama_available":ollama.is_some(),"ollama_models":ollama.as_ref().and_then(|v|v.get("models")).cloned().unwrap_or(json!([])),"installed":installed,"catalog":catalog(&config),"download":state.live.lock().unwrap()["download"],"directory":directory,"storage":storage(&directory,backend)}),
    )
}

/// Query metadata only when the owner inspects/selects an installed model.
/// This does not load model weights or infer capabilities from model names.
pub async fn inspect(state: &NodeService, request: Value) -> Result<Value> {
    let id = request["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() < 200)
        .context("Choose an installed model")?;
    let config = state.read_config()?;
    inspect_config(&config, id).await
}
pub(crate) async fn inspect_config(config: &Value, id: &str) -> Result<Value> {
    let installed = ollama_models(&config).await?;
    if !installed["models"]
        .as_array()
        .is_some_and(|models| models.iter().any(|m| m["name"] == id))
    {
        bail!("This model is no longer installed. Refresh the model list.")
    }
    let result = async {
        let response = reqwest::Client::new()
            .post(format!("{}/api/show", base(&config)))
            .json(&json!({"model":id}))
            .timeout(Duration::from_secs(5))
            .send()
            .await?
            .error_for_status()?;
        bounded_json(response).await
    }
    .await;
    Ok(match result {
        Ok(details) => normalize_capabilities(id, &details),
        Err(_) => {
            json!({"id":id,"capabilities_known":false,"capabilities":[],"modality":null,"message":"The model service did not provide capabilities. Choose the model type explicitly."})
        }
    })
}

fn normalize_capabilities(id: &str, details: &Value) -> Value {
    let reported = details["capabilities"].as_array();
    let has =
        |capability| reported.is_some_and(|items| items.iter().any(|item| item == capability));
    let vision = has("vision");
    let completion = has("completion");
    let capabilities: Vec<&str> = if vision {
        vec!["llm.infer", "vlm.analyze"]
    } else if completion {
        vec!["llm.infer"]
    } else {
        vec![]
    };
    json!({"id":id,"capabilities_known":reported.is_some(),"capabilities":capabilities,"modality":if vision {Some("vlm")} else if completion {Some("text")} else {None}})
}
pub async fn install(state: Arc<NodeService>, request: Value) -> Result<()> {
    install_authorized(
        state,
        request,
        false,
        uuid::Uuid::new_v4().to_string(),
        None,
    )
    .await
}

pub(crate) async fn install_remote(state: Arc<NodeService>, request: Value) -> Result<()> {
    install_authorized(state, request, true, uuid::Uuid::new_v4().to_string(), None).await
}

/// A remote install the person at this PC accepted (Prompt mode).
pub(crate) async fn install_accepted(state: Arc<NodeService>, request: Value) -> Result<()> {
    install_authorized(
        state,
        request,
        false,
        uuid::Uuid::new_v4().to_string(),
        None,
    )
    .await
}

pub(crate) async fn install_identified(
    state: Arc<NodeService>,
    model: String,
    operation_id: String,
) -> Result<()> {
    install_authorized(state, json!({"id":model}), false, operation_id, None).await
}

pub(crate) async fn install_bootstrap(
    state: Arc<NodeService>,
    fence: crate::model_setup::Fence,
    operation_id: String,
) -> Result<()> {
    let model = fence
        .saved
        .policy
        .catalog
        .as_ref()
        .context("Exact owner catalog binding required")?
        .model_id
        .clone();
    install_authorized(state, json!({"id":model}), false, operation_id, Some(fence)).await
}

async fn resolve_install(
    config: &Value,
    selected: &str,
) -> Result<(&'static str, Value, Option<bool>)> {
    crate::model_selection::validate_id(selected)?;
    let catalog = catalog(config);
    let matches = catalog
        .as_array()
        .context("Model catalog must be a list")?
        .iter()
        .filter(|v| v["id"].as_str() == Some(selected))
        .collect::<Vec<_>>();
    if matches.len() > 1 {
        bail!("Model catalog contains duplicate IDs for this selection");
    }
    let provider = config
        .pointer("/models/provider")
        .and_then(Value::as_str)
        .unwrap_or("auto");
    if !matches!(provider, "auto" | "ollama" | "llamacpp") {
        bail!("Unknown model provider");
    }
    // An explicit GGUF preference must not depend on contacting Ollama.
    let available = if provider == "llamacpp" {
        None
    } else {
        Some(ollama_models(config).await.is_ok())
    };
    let backend = if provider == "ollama" || (provider == "auto" && available == Some(true)) {
        "ollama"
    } else {
        "llamacpp"
    };
    let entry = match matches.first() {
        Some(entry) => (*entry).clone(),
        None if backend == "ollama"
            && selected.len() < 200
            && selected
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/_:.-".contains(c)) =>
        {
            json!({"id":selected,"name":selected,"ollama":selected})
        }
        _ => {
            bail!("Choose a model from the catalog. Custom Ollama IDs require the Ollama backend.")
        }
    };
    Ok((backend, entry, available))
}

fn space_check(bytes: u64, free: Option<u64>, cached_size: Option<u64>) -> (&'static str, bool) {
    match cached_size {
        Some(size) if size != bytes => ("cached_size_mismatch", false),
        Some(_) => ("cache_requires_verification", true),
        None => match free {
            Some(free) if free >= bytes => ("sufficient_at_inspection", true),
            Some(_) => ("insufficient_space", false),
            None => ("space_unknown", false),
        },
    }
}

fn plan_snapshot(
    state: &NodeService,
    backend: &str,
    entry: &Value,
    available: Option<bool>,
) -> Result<Value> {
    let directory = state.model_directory();
    let storage = storage(&directory, backend);
    let metadata = |key: &str| entry[key].as_str().filter(|s| s.len() <= 8192);
    let mut plan = json!({"schema_version":1,"model_id":entry["id"],"backend":backend,
        "ollama_available":available,"storage":storage,"license":metadata("license"),
        "source":metadata("source"),"source_page":metadata("source_page"),
        "license_reviewed":false,"runtime_compatibility_verified":false,"download_started":false,
        "selection_changed":false,"reservation_created":false,
        "note":"Read-only inspection, not a reservation or execution grant. Installation rechecks the current catalog and storage."});
    if backend == "ollama" {
        let model = entry["ollama"]
            .as_str()
            .filter(|s| s.len() < 200)
            .context("This catalog entry has no valid Ollama model")?;
        crate::model_selection::validate_id(model)?;
        plan["provider_model_id"] = json!(model);
        // A catalog's GGUF bytes/hash must never be presented as Ollama's manifest.
        plan["artifact"] = Value::Null;
        plan["download_bytes_if_needed"] = Value::Null;
        plan["disk_check"] = json!("provider_managed_unknown");
        plan["can_request"] = json!(available == Some(true));
        plan["blocker"] = if available == Some(true) {
            Value::Null
        } else {
            json!("backend_unavailable")
        };
        plan["artifact_verification"] = json!("provider_managed");
    } else {
        let artifact = crate::model_manifest::GgufArtifact::from_catalog(entry)?;
        let destination = directory.join(format!("{}.gguf", artifact.sha256));
        let existing = match std::fs::metadata(&destination) {
            Ok(metadata) if metadata.is_file() => Some(metadata.len()),
            Ok(_) => bail!("The model cache destination is not a regular file"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let (check, can_request) =
            space_check(artifact.bytes, storage["free_bytes"].as_u64(), existing);
        plan["disk_check"] = json!(check);
        plan["can_request"] = json!(can_request);
        plan["blocker"] = if can_request {
            Value::Null
        } else {
            json!(check)
        };
        plan["cache_candidate_present"] = json!(existing.is_some());
        plan["cache_digest_verified"] = json!(false);
        plan["download_bytes_if_needed"] = json!(artifact.bytes);
        plan["artifact_verification"] = json!("sha256_and_exact_size_at_install");
        plan["artifact"] = serde_json::to_value(artifact)?;
    }
    let live = state.live.lock().unwrap();
    let busy = live["download"]["state"] == "downloading";
    plan["download_busy"] = json!(busy);
    if busy {
        plan["can_request"] = json!(false);
        if plan["blocker"].is_null() {
            plan["blocker"] = json!("download_in_progress");
        }
    }
    drop(live);
    let receipt_storage = state
        .download_receipts
        .lock()
        .map_err(|_| anyhow::anyhow!("Model download receipt owner unavailable"))?
        .availability(&state.read_config()?)?;
    if receipt_storage["available"] != true {
        plan["can_request"] = json!(false);
        if plan["blocker"].is_null() {
            plan["blocker"] = receipt_storage["blocker"].clone();
        }
    }
    plan["receipt_storage"] = receipt_storage;
    Ok(plan)
}

pub async fn install_plan(state: &NodeService, selected: &str) -> Result<Value> {
    let config = state.read_config()?;
    let (backend, entry, available) = resolve_install(&config, selected).await?;
    plan_snapshot(state, backend, &entry, available)
}

async fn install_authorized(
    state: Arc<NodeService>,
    request: Value,
    remote: bool,
    operation_id: String,
    bootstrap: Option<crate::model_setup::Fence>,
) -> Result<()> {
    let config = if remote {
        state.with_remote_authority(|config| Ok(config.clone()))?
    } else {
        state.read_config()?
    };
    let selected = request["id"]
        .as_str()
        .context("Choose a model to install")?;
    if let Some(fence) = &bootstrap {
        state.inspect_grant_configuration(|current| fence.check(&state, current))?;
    }
    {
        let recovered = state
            .download_receipts
            .lock()
            .map_err(|_| anyhow::anyhow!("Model download receipt owner unavailable"))?
            .reopen_for_install(&state.config_path, &state.node_id)?;
        if let Some(progress) = recovered {
            let mut live = state.live.lock().unwrap();
            if live["download"]["state"] == "unavailable" {
                live["download"] = progress;
            }
        }
    }
    let (backend, entry, available) = resolve_install(&config, selected).await?;
    if bootstrap
        .as_ref()
        .is_some_and(|f| f.backend.name() != backend)
    {
        bail!("Setup provider changed during inspection; no fallback or retry")
    }
    let plan = plan_snapshot(&state, backend, &entry, available)?;
    if plan["can_request"] != true {
        bail!(
            "Model installation preflight blocked: {}; inspect install-plan before retrying",
            plan["blocker"].as_str().unwrap_or("preflight_failed")
        );
    }
    let definition_sha256 = crate::grants::definition_digest(
        &json!({"backend":backend,"entry":entry,"models":config.get("models")}),
    )?;
    let progress = json!({"id":operation_id,"model_id":selected,"backend":backend,"definition_sha256":definition_sha256,"state":"downloading","phase":"Starting","name":entry["name"],"completed":0,"total":if backend=="ollama" {Value::Null} else {entry["bytes"].clone()},"cancel_requested":false});
    if let Some(fence) = bootstrap.as_ref() {
        state.begin_model_download_checked(&config, remote, progress, Some(fence))?;
    } else {
        state.begin_model_download(&config, remote, progress)?;
    }
    tokio::spawn(async move {
        let transfer = async {
            if backend == "ollama" {
                pull(&state, &config, &entry).await
            } else {
                download(&state, &entry).await
            }
        };
        let result = tokio::select! {
            biased;
            result = transfer => result,
            _ = async {loop {tokio::time::sleep(Duration::from_millis(250)).await;
                if state.live.lock().unwrap()["download"]["cancel_requested"] == true {break;}
            }} => Err(anyhow::anyhow!("Download cancelled. You can try again later. The model service may retain reusable download layers.")),
        };
        let live = state.live.lock().unwrap();
        if live["download"]["id"].as_str() != Some(&operation_id) {
            return;
        }
        let terminal = if result.is_ok() {
            crate::download_receipts::State::Installed
        } else if live["download"]["cancel_requested"] == true {
            crate::download_receipts::State::Cancelled
        } else {
            crate::download_receipts::State::Error
        };
        drop(live);
        let saved = state
            .download_receipts
            .lock()
            .map_err(|_| anyhow::anyhow!("Model download receipt owner unavailable"))
            .and_then(|mut store| store.finish(&operation_id, terminal));
        let mut live = state.live.lock().unwrap();
        if live["download"]["id"].as_str() != Some(&operation_id) {
            return;
        }
        if saved.is_err() {
            live["download"]["state"] = json!("unknown");
            live["download"]["error"] = json!(
                "Final installation receipt could not be saved. Effects may have completed; inspect installed models. No retry was sent."
            );
            live["download"]["receipt_checkpoint_failed"] = json!(true);
            return;
        }
        match result {
            Ok(()) => live["download"]["state"] = json!("installed"),
            Err(error) => {
                if live["download"]["cancel_requested"] == true {
                    live["download"]["state"] = json!("cancelled");
                    live["download"]["message"] = json!(if backend == "ollama" {
                        "Cancelled this node's pull request. Ollama may retain reusable layers or continue a shared download for another client."
                    } else {
                        "Cancelled this download. Any completed model file is kept; you can try again."
                    });
                } else {
                    live["download"]["state"] = json!("error");
                    live["download"]["error"] = json!(format!("{error:#}"));
                }
            }
        }
    });
    Ok(())
}
pub fn cancel(state: &NodeService, id: Option<&str>) -> Result<bool> {
    let live = state.live.lock().unwrap();
    if live["download"]["state"] != "downloading" {
        return Ok(false);
    }
    if id.is_some_and(|id| live["download"]["id"].as_str() != Some(id)) {
        bail!("That download is no longer active. Refresh its progress before cancelling.")
    }
    let retained = live["download"]["id"]
        .as_str()
        .context("Download receipt ID missing")?
        .to_owned();
    drop(live);
    state
        .download_receipts
        .lock()
        .map_err(|_| anyhow::anyhow!("Model download receipt owner unavailable"))?
        .cancel(&retained)?;
    let mut live = state.live.lock().unwrap();
    if live["download"]["id"].as_str() == Some(&retained) {
        live["download"]["cancel_requested"] = json!(true);
    }
    Ok(true)
}

#[derive(Default)]
struct PullProgress {
    buffer: Vec<u8>,
    layers: BTreeMap<String, (u64, u64)>,
    success: bool,
    phase: String,
}
impl PullProgress {
    fn line(&mut self) -> Result<()> {
        if self.buffer.iter().all(u8::is_ascii_whitespace) {
            self.buffer.clear();
            return Ok(());
        }
        let value: Value = serde_json::from_slice(&self.buffer)?;
        self.buffer.clear();
        if let Some(error) = value["error"].as_str() {
            bail!("Model download failed: {error}")
        }
        if let Some(phase) = value["status"].as_str() {
            self.phase = phase.to_owned();
        }
        self.success = value["status"] == "success";
        if value.get("total").is_some() || value.get("completed").is_some() {
            let digest = value["digest"].as_str().unwrap_or("legacy-progress");
            if digest.len() > 256
                || (!self.layers.contains_key(digest) && self.layers.len() >= 4096)
            {
                bail!("The model service reported too many download layers")
            }
            let entry = self.layers.entry(digest.into()).or_default();
            if let Some(total) = value["total"].as_u64() {
                entry.1 = total;
            }
            if let Some(completed) = value["completed"].as_u64() {
                entry.0 = completed;
            }
            if entry.1 > 0 {
                entry.0 = entry.0.min(entry.1);
            }
        }
        Ok(())
    }
    fn feed(&mut self, chunk: &[u8]) -> Result<()> {
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            if part.len() > MAX_PROGRESS_LINE.saturating_sub(self.buffer.len()) {
                bail!("The model service sent an oversized progress line")
            }
            self.buffer.extend_from_slice(part);
            if part.last() == Some(&b'\n') {
                self.line()?;
            }
        }
        Ok(())
    }
    fn counts(&self) -> Result<(u64, u64)> {
        self.layers
            .values()
            .try_fold((0u64, 0u64), |(done, total), (d, t)| {
                Ok((
                    done.checked_add(*d)
                        .context("Model progress size overflow")?,
                    total
                        .checked_add(*t)
                        .context("Model progress size overflow")?,
                ))
            })
    }
    fn finish(&mut self) -> Result<()> {
        if !self.buffer.is_empty() {
            self.line()?;
        }
        if !self.success {
            bail!(
                "The model service did not confirm installation. Check the connection and try again."
            )
        }
        Ok(())
    }
}
fn progress(state: &NodeService, completed: u64, total: u64) -> Result<()> {
    let mut live = state.live.lock().unwrap();
    if live["download"]["cancel_requested"].as_bool() == Some(true) {
        bail!("Download cancelled. You can install the model again later.")
    }
    live["download"]["completed"] = json!(completed);
    live["download"]["total"] = json!(total);
    Ok(())
}
async fn pull(state: &NodeService, config: &Value, entry: &Value) -> Result<()> {
    let model = entry["ollama"]
        .as_str()
        .context("This catalog entry has no Ollama model")?;
    let response = reqwest::Client::new()
        .post(format!("{}/api/pull", base(config)))
        .json(&json!({"model":model,"stream":true}))
        .timeout(Duration::from_secs(3600))
        .send()
        .await?
        .error_for_status()?;
    let mut stream = response.bytes_stream();
    let mut tracker = PullProgress::default();
    while let Some(chunk) = stream.next().await {
        tracker.feed(&chunk?)?;
        let (completed, total) = tracker.counts()?;
        progress(state, completed, total)?;
        state.live.lock().unwrap()["download"]["phase"] = json!(tracker.phase);
    }
    tracker.finish()?;
    let (completed, total) = tracker.counts()?;
    progress(state, completed, total)?;
    Ok(())
}
struct PartialFile(std::path::PathBuf);
impl Drop for PartialFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
async fn download(state: &NodeService, entry: &Value) -> Result<()> {
    let artifact = crate::model_manifest::GgufArtifact::from_catalog(entry)?;
    let expected = artifact.sha256.as_str();
    let bytes = artifact.bytes;
    let directory = state.model_directory();
    tokio::fs::create_dir_all(&directory).await?;
    let mut installed = installed_index(&directory)?;
    let destination = directory.join(format!("{expected}.gguf"));
    if !destination.is_file() {
        ensure_space(fs2::available_space(&directory)?, bytes)?;
        let temp = PartialFile(directory.join(format!("{}.partial", uuid::Uuid::new_v4())));
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp.0)
            .await?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() > 8
                    || attempt.url().scheme() != "https"
                    || !attempt.url().username().is_empty()
                    || attempt.url().password().is_some()
                    || attempt.url().fragment().is_some()
                {
                    attempt.stop()
                } else {
                    attempt.follow()
                }
            }))
            .build()?;
        let digest = crate::artifact_transfer::receive(
            &client,
            &artifact,
            &mut file,
            |remaining| ensure_space(fs2::available_space(&directory)?, remaining),
            |completed, total, attempt| {
                progress(state, completed, total)?;
                let mut live = state.live.lock().unwrap();
                live["download"]["transfer_attempt"] = json!(attempt + 1);
                live["download"]["phase"] = json!(if attempt == 0 {
                    "downloading"
                } else {
                    "recovering_range"
                });
                Ok(())
            },
        )
        .await?;
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        if digest != expected.to_ascii_lowercase() {
            bail!("Model verification failed. The incomplete download was removed; try again.")
        }
        tokio::fs::rename(&temp.0, &destination).await?;
    } else if std::fs::metadata(&destination)?.len() != bytes
        || crate::updater::sha256_file(&destination)? != expected.to_ascii_lowercase()
    {
        bail!(
            "The existing model file failed verification. Move it aside before downloading again."
        )
    }
    let installed_path = directory.join("installed.json");
    installed.retain(|v| v["id"] != entry["id"]);
    let mut item = entry.clone();
    item["path"] = json!(destination.canonicalize()?);
    installed.push(item);
    crate::setup::write_json(&installed_path, &json!(installed))?;
    Ok(())
}

fn ensure_space(available: u64, required: u64) -> Result<()> {
    if available < required {
        bail!("Not enough disk space for this model. Choose a smaller model or free some space.")
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PC without Ollama: an owner-added GGUF resolves to llama.cpp, is
    /// downloaded with its size and hash checked, and answers a prompt.
    /// Runs where CI provides llama-server (Windows headless); fetches the
    /// 1 MiB stories260K model from its pinned address.
    #[tokio::test]
    async fn without_ollama_an_added_gguf_downloads_and_runs_on_llama_cpp() {
        let Some(binary) = std::env::var_os("EEF_TEST_LLAMA_SERVER") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("node.json");
        std::fs::write(
            &config_path,
            serde_json::to_vec(&json!({"node_id":"node","models":{"provider":"auto",
                "ollama":{"base_url":"http://127.0.0.1:9","selected":[]},
                "llamacpp":{"slots":[]}}}))
            .unwrap(),
        )
        .unwrap();
        let state = NodeService::new(config_path.clone(), "node".into());
        let config = state.read_config().unwrap();
        crate::custom_models::add(&config_path, &catalog(&config), json!({
            "id":"tiny-stories","name":"stories260K",
            "url":"https://huggingface.co/ggml-org/models-moved/resolve/main/tinyllamas/stories260K.gguf",
            "sha256":"270cba1bd5109f42d03350f60406024560464db173c0e387d91f0426d3bd256d",
            "bytes":1185376}))
        .unwrap();
        let config = state.read_config().unwrap();
        let (backend, entry, ollama) = resolve_install(&config, "tiny-stories").await.unwrap();
        assert_eq!((backend, ollama), ("llamacpp", Some(false)));
        assert_eq!(entry["custom"], true);
        download(&state, &entry).await.unwrap();
        let installed = installed_index(&state.model_directory()).unwrap();
        let path = std::path::PathBuf::from(installed[0]["path"].as_str().unwrap());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 1185376);

        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let slot: crate::model_server::ModelSlot = serde_json::from_value(json!({
            "model_id": "tiny-stories", "port": port, "model_path": path, "context": 256
        }))
        .unwrap();
        let server =
            crate::model_server::ModelServer::new(std::path::PathBuf::from(binary), vec![slot]);
        server.start(Duration::from_secs(120)).await.unwrap();
        let reply: Value = reqwest::Client::new()
            .post(format!(
                "{}/completion",
                server.base_url(Some("tiny-stories")).unwrap()
            ))
            .json(&json!({"prompt": "Once upon a time", "n_predict": 8}))
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            reply["content"]
                .as_str()
                .is_some_and(|text| !text.is_empty()),
            "{reply}"
        );
        server.stop().await.unwrap();
    }

    #[test]
    fn preflight_never_assumes_unknown_storage_or_verifies_cache_by_name() {
        assert_eq!(
            space_check(100, Some(100), None),
            ("sufficient_at_inspection", true)
        );
        assert_eq!(
            space_check(100, Some(99), None),
            ("insufficient_space", false)
        );
        assert_eq!(space_check(100, None, None), ("space_unknown", false));
        assert_eq!(
            space_check(100, Some(0), Some(100)),
            ("cache_requires_verification", true)
        );
        assert_eq!(
            space_check(100, Some(1000), Some(99)),
            ("cached_size_mismatch", false)
        );
    }

    #[tokio::test]
    async fn preflight_is_read_only_and_invalid_admission_preserves_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("node.json");
        let entry = json!({"id":"fixture","url":"https://example.invalid/not-fetched","sha256":"b".repeat(64),"bytes":100,"license":"owner supplied"});
        let mut config =
            json!({"node_id":"node","models":{"provider":"llamacpp"},"model_catalog":[entry]});
        crate::setup::write_json(&config_path, &config).unwrap();
        let service = NodeService::new(config_path.clone(), "node".into());
        let progress = json!({"id":"previous","state":"installed"});
        service.live.lock().unwrap()["download"] = progress.clone();
        let plan = install_plan(&service, "fixture").await.unwrap();
        assert_eq!(plan["artifact"]["schema_version"], 1);
        assert_eq!(plan["artifact"]["bytes"], 100);
        assert_eq!(plan["download_started"], false);
        assert_eq!(plan["license_reviewed"], false);
        assert_eq!(plan["ollama_available"], Value::Null);
        assert!(!service.model_directory().exists());
        assert_eq!(service.live.lock().unwrap()["download"], progress);
        assert_eq!(service.read_config().unwrap(), config);
        // A successful plan does not authorize or freeze later configuration.
        config["model_catalog"][0]["sha256"] = json!("invalid");
        crate::setup::write_json(&config_path, &config).unwrap();
        assert!(
            install_identified(
                service.clone(),
                "fixture".into(),
                uuid::Uuid::new_v4().to_string()
            )
            .await
            .is_err()
        );
        assert_eq!(service.live.lock().unwrap()["download"], progress);
        assert!(!service.model_directory().exists());
        config["model_catalog"][0] = entry.clone();
        config["model_catalog"][0]["bytes"] = json!(i64::MAX);
        crate::setup::write_json(&config_path, &config).unwrap();
        let full = install_plan(&service, "fixture").await.unwrap();
        assert_eq!(full["can_request"], false);
        assert_eq!(full["blocker"], "insufficient_space");
        assert!(
            install_identified(
                service.clone(),
                "fixture".into(),
                uuid::Uuid::new_v4().to_string()
            )
            .await
            .is_err()
        );
        assert_eq!(service.live.lock().unwrap()["download"], progress);
        assert!(!service.model_directory().exists());
        config["model_catalog"] = json!([entry.clone(), entry]);
        crate::setup::write_json(&config_path, &config).unwrap();
        assert!(install_plan(&service, "fixture").await.is_err());
    }

    #[test]
    fn ollama_plan_does_not_relabel_gguf_digest_or_size_as_provider_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let state = NodeService::new(dir.path().join("node.json"), "node".into());
        let entry =
            json!({"id":"fixture","ollama":"fixture:tag","bytes":100,"sha256":"a".repeat(64)});
        let plan = plan_snapshot(&state, "ollama", &entry, Some(true)).unwrap();
        assert_eq!(plan["artifact"], Value::Null);
        assert_eq!(plan["download_bytes_if_needed"], Value::Null);
        assert_eq!(plan["storage"]["free_bytes"], Value::Null);
        assert_eq!(plan["disk_check"], "provider_managed_unknown");
        assert_eq!(
            plan_snapshot(&state, "ollama", &entry, Some(false)).unwrap()["blocker"],
            "backend_unavailable"
        );
    }

    #[tokio::test]
    async fn existing_gguf_is_verified_reused_and_corruption_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let state = NodeService::new(dir.path().join("node.json"), "node".into());
        let directory = state.model_directory();
        std::fs::create_dir(&directory).unwrap();
        let bytes = b"small verification fixture, not a real model";
        let hash = hex::encode(Sha256::digest(bytes));
        let path = directory.join(format!("{hash}.gguf"));
        std::fs::write(&path, bytes).unwrap();
        let entry = json!({"id":"fixture","url":"https://example.invalid/not-requested","sha256":hash,"bytes":bytes.len()});
        download(&state, &entry).await.unwrap();
        assert_eq!(installed_index(&directory).unwrap().len(), 1);
        download(&state, &entry).await.unwrap();
        assert_eq!(installed_index(&directory).unwrap().len(), 1);
        std::fs::write(&path, b"corrupted fixture").unwrap();
        assert!(
            download(&state, &entry)
                .await
                .unwrap_err()
                .to_string()
                .contains("existing model file failed")
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"corrupted fixture");
        assert_eq!(installed_index(&directory).unwrap().len(), 1);
    }

    #[test]
    fn model_types_come_from_reported_capabilities_not_names() {
        assert_eq!(
            normalize_capabilities(
                "vision-looking-name",
                &json!({"capabilities":["completion"]})
            )["modality"],
            "text"
        );
        let vision = normalize_capabilities(
            "arbitrary",
            &json!({"capabilities":["completion","vision"]}),
        );
        assert_eq!(vision["modality"], "vlm");
        assert_eq!(vision["capabilities"], json!(["llm.infer", "vlm.analyze"]));
        assert!(normalize_capabilities("text-looking-name",&json!({"capabilities":["embedding"]}))["modality"].is_null());
        assert_eq!(
            normalize_capabilities("older-service", &json!({}))["capabilities_known"],
            false
        );
    }

    #[test]
    fn pull_tracks_layers_and_retains_counts_during_verification() {
        let mut progress = PullProgress::default();
        for value in [
            json!({"digest":"a","total":100,"completed":80}),
            json!({"digest":"b","total":50,"completed":20}),
            json!({"status":"verifying sha256 digest"}),
        ] {
            let bytes = format!("{value}\n");
            for chunk in bytes.as_bytes().chunks(3) {
                progress.feed(chunk).unwrap();
            }
        }
        assert_eq!(progress.counts().unwrap(), (100, 150));
        progress.feed(br#"{"status":"success"}"#).unwrap();
        progress.finish().unwrap();
        assert_eq!(progress.counts().unwrap(), (100, 150));
    }

    #[test]
    fn progress_rejects_oversize_errors_truncation_and_size_overflow() {
        let mut progress = PullProgress::default();
        assert!(progress.feed(&vec![b'x'; MAX_PROGRESS_LINE + 1]).is_err());
        assert!(progress.buffer.len() <= MAX_PROGRESS_LINE);
        let mut progress = PullProgress::default();
        progress.feed(br#"{"status":"pulling"}"#).unwrap();
        assert!(progress.finish().is_err());
        let mut progress = PullProgress::default();
        assert!(progress.feed(b"{\"error\":\"disk full\"}\n").is_err());
        let mut progress = PullProgress::default();
        progress.feed(b"{\"status\":").unwrap();
        assert!(progress.finish().is_err());
        let mut progress = PullProgress::default();
        progress.layers.insert("a".into(), (u64::MAX, u64::MAX));
        progress.layers.insert("b".into(), (1, 1));
        assert!(progress.counts().is_err());
    }

    #[test]
    fn cancellation_is_active_job_scoped_and_does_not_poison_next_job() {
        let dir = tempfile::tempdir().unwrap();
        let state = NodeService::new(dir.path().join("node.json"), "node".into());
        assert!(!cancel(&state, None).unwrap());
        let id = uuid::Uuid::new_v4().to_string();
        state.begin_model_download(&state.read_config().unwrap(),false,
            json!({"state":"downloading","id":id,"model_id":"fixture","backend":"ollama","definition_sha256":"a".repeat(64),"cancel_requested":false})).unwrap();
        assert!(cancel(&state, Some("old")).is_err());
        assert_eq!(
            state.live.lock().unwrap()["download"]["cancel_requested"],
            false
        );
        assert!(cancel(&state, Some(&id)).unwrap());
        state.live.lock().unwrap()["download"] =
            json!({"state":"installed","cancel_requested":false});
        assert!(!cancel(&state, None).unwrap());
        assert_eq!(
            state.live.lock().unwrap()["download"]["cancel_requested"],
            false
        );
    }

    #[test]
    fn storage_is_backend_scoped_and_corrupt_index_is_not_silently_reset() {
        let dir = tempfile::tempdir().unwrap();
        assert!(storage(dir.path(), "ollama")["free_bytes"].is_null());
        assert!(storage(&dir.path().join("not-created"), "llamacpp")["free_bytes"].is_u64());
        assert!(ensure_space(99, 100).is_err());
        assert!(ensure_space(100, 100).is_ok());
        assert!(installed_index(dir.path()).unwrap().is_empty());
        std::fs::write(dir.path().join("installed.json"), "damaged").unwrap();
        assert!(installed_index(dir.path()).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("installed.json")).unwrap(),
            "damaged"
        );
    }

    #[tokio::test]
    async fn model_service_json_is_bounded_with_and_without_content_length() {
        use axum::{Router, body::Body, routing::get};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/length",
                get(|| async { "x".repeat(MAX_METADATA_BYTES + 1) }),
            )
            .route(
                "/chunked",
                get(|| async {
                    Body::from_stream(futures_util::stream::iter(
                        (0..65).map(|_| Ok::<_, std::io::Error>(vec![b'x'; 65536])),
                    ))
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for path in ["length", "chunked"] {
            let response = reqwest::get(format!("http://{address}/{path}"))
                .await
                .unwrap();
            assert!(
                bounded_json(response)
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("too large")
            );
        }
        server.abort();
    }
}
