//! GGUF models the owner adds by URL and pinned SHA-256 (docs/MODEL-BACKENDS.md).
//! They join the catalog as `custom` entries, so the existing installer
//! downloads them on request with the same disk-space check, progress and
//! hash check as curated models. Nothing is downloaded when one is added.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::path::Path;

pub const KEY: &str = "model_catalog_custom";
const MAX_ENTRIES: usize = 64;
const MAX_BYTES: u64 = 256 * 1024 * 1024 * 1024;

/// Checks one owner-added entry.
pub fn validate(entry: &Value) -> Result<()> {
    let text = |key: &str| entry[key].as_str();
    let id = text("id").context("a model id is required")?;
    crate::model_selection::validate_id(id)?;
    ensure!(
        id.len() <= 64
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)),
        "model id may use letters, digits, '.', '_' and '-' (up to 64)"
    );
    let url = reqwest::Url::parse(text("url").context("a download URL is required")?)
        .context("the download URL is not valid")?;
    ensure!(
        url.scheme() == "https" && url.host_str().is_some() && url.username().is_empty(),
        "the download URL must be https without a user name"
    );
    ensure!(
        url.path().to_ascii_lowercase().ends_with(".gguf"),
        "the download URL must name a .gguf file"
    );
    let sha = text("sha256").context("the file's SHA-256 is required")?;
    ensure!(
        sha.len() == 64
            && sha
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "sha256 must be 64 lowercase hex characters"
    );
    let bytes = entry["bytes"]
        .as_u64()
        .context("the file size in bytes is required")?;
    ensure!(
        bytes > 0 && bytes <= MAX_BYTES,
        "the file size is out of range"
    );
    if let Some(gb) = entry.get("recommended_ram_gb").filter(|v| !v.is_null()) {
        ensure!(
            gb.as_u64().is_some_and(|gb| (1..=1024).contains(&gb)),
            "recommended RAM must be 1 to 1024 GB"
        );
    }
    for key in ["name", "license", "description"] {
        if let Some(value) = entry.get(key).filter(|v| !v.is_null()) {
            ensure!(
                value
                    .as_str()
                    .is_some_and(|s| s.len() <= 500 && !s.chars().any(char::is_control)),
                "{key} must be short text"
            );
        }
    }
    let known = [
        "id",
        "url",
        "sha256",
        "bytes",
        "name",
        "license",
        "description",
        "recommended_ram_gb",
        "modality",
        "source",
        "custom",
    ];
    if let Some(unknown) = entry
        .as_object()
        .context("a model entry must be an object")?
        .keys()
        .find(|k| !known.contains(&k.as_str()))
    {
        bail!("unknown model field {unknown}")
    }
    Ok(())
}

/// The valid owner-added entries in a configuration.
pub fn entries(config: &Value) -> Vec<Value> {
    config[KEY]
        .as_array()
        .map(|list| {
            list.iter()
                .filter(|entry| validate(entry).is_ok())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// The curated catalog followed by owner-added entries whose ids it does not use.
pub fn merge(mut catalog: Value, config: &Value) -> Value {
    if let Some(list) = catalog.as_array_mut() {
        for entry in entries(config) {
            if !list.iter().any(|known| known["id"] == entry["id"]) {
                list.push(entry);
            }
        }
    }
    catalog
}

/// Add (or replace) one owner-added entry in the configuration at `path`.
pub fn add(path: &Path, catalog: &Value, mut entry: Value) -> Result<Value> {
    entry["custom"] = json!(true);
    if entry.get("modality").is_none() {
        entry["modality"] = json!("text");
    }
    if entry.get("source").is_none() {
        entry["source"] = json!("Added by the owner");
    }
    validate(&entry)?;
    let id = entry["id"].clone();
    if catalog.as_array().is_some_and(|list| {
        list.iter()
            .any(|known| known["id"] == id && known["custom"] != json!(true))
    }) {
        bail!(
            "{} is a curated model id; choose another",
            id.as_str().unwrap_or_default()
        )
    }
    let mut file: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let list = file
        .as_object_mut()
        .context("configuration must be an object")?
        .entry(KEY)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .context("custom models must be a list")?;
    list.retain(|known| known["id"] != id);
    ensure!(
        list.len() < MAX_ENTRIES,
        "too many custom models (up to {MAX_ENTRIES})"
    );
    list.push(entry.clone());
    crate::setup::write_json(path, &file)?;
    Ok(
        json!({"schema_version":1,"report_type":"custom_model_added","model":entry,
        "downloaded":false,
        "note":"Nothing was downloaded. Install it with: eefn models install --model ID"}),
    )
}

/// Forget an owner-added entry. Downloaded files are kept.
pub fn forget(path: &Path, id: &str) -> Result<Value> {
    let mut file: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let removed = match file.get_mut(KEY).and_then(Value::as_array_mut) {
        Some(list) => {
            let before = list.len();
            list.retain(|known| known["id"].as_str() != Some(id));
            before != list.len()
        }
        None => false,
    };
    if removed {
        crate::setup::write_json(path, &file)?;
    }
    Ok(
        json!({"schema_version":1,"report_type":"custom_model_forgotten","id":id,
        "changed":removed,"note":"Downloaded files and selections are kept."}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> Value {
        json!({"id":"tiny-stories","url":"https://huggingface.co/ggml-org/models-moved/resolve/main/tinyllamas/stories260K.gguf",
            "sha256":"270cba1bd5109f42d03350f60406024560464db173c0e387d91f0426d3bd256d","bytes":1185376})
    }

    #[test]
    fn owner_added_models_need_https_a_gguf_hash_and_size() {
        validate(&entry()).unwrap();
        for (key, bad) in [
            ("url", json!("http://example.com/m.gguf")),
            ("url", json!("https://example.com/m.bin")),
            ("url", json!("https://user@example.com/m.gguf")),
            ("sha256", json!("ABC")),
            ("bytes", json!(0)),
            ("id", json!("has space")),
            ("other", json!(1)),
        ] {
            let mut e = entry();
            e[key] = bad;
            assert!(validate(&e).is_err(), "{key}");
        }
    }

    #[test]
    fn added_models_join_the_catalog_and_can_be_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, b"{\"node_id\":\"n\"}").unwrap();
        let curated = json!([{"id":"qwen2.5-small"}]);
        let mut clash = entry();
        clash["id"] = json!("qwen2.5-small");
        assert!(add(&path, &curated, clash).is_err());
        add(&path, &curated, entry()).unwrap();
        let config: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let merged = merge(curated.clone(), &config);
        assert_eq!(merged.as_array().unwrap().len(), 2);
        assert_eq!(merged[1]["custom"], true);
        assert_eq!(forget(&path, "tiny-stories").unwrap()["changed"], true);
        let config: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(merge(curated, &config).as_array().unwrap().len(), 1);
    }
}
