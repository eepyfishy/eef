//! Owned native archive preparation, before the final authorization/selection.
use super::{UpdateManifest, extract_zip, find_update_binary};
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::PathBuf};

pub(super) struct Prepared<T> {
    // Field order matters: staging cleanup must finish before releasing its
    // installation lock, including an abandoned blocking task's output.
    pub(super) value: T,
    _lock: File,
}

async fn on_worker<T: Send + 'static>(
    lock: File,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<Prepared<T>> {
    tokio::task::spawn_blocking(move || {
        // The caller already holds the exclusive installation lock. Retain it
        // during queued/running native work and when its observer disappears.
        let value = work()?;
        Ok(Prepared { value, _lock: lock })
    })
    .await
    .context("Update archive worker unavailable; inspect before another update")?
}

pub(super) async fn prepare(
    bytes: Vec<u8>,
    manifest: UpdateManifest,
    versions: PathBuf,
    program: String,
    lock: File,
) -> Result<Prepared<tempfile::TempDir>> {
    on_worker(lock, move || {
        if manifest
            .size_bytes
            .is_some_and(|size| size != bytes.len() as u64)
        {
            bail!("Update download did not match its declared size")
        }
        let actual = hex::encode(Sha256::digest(&bytes));
        if !actual.eq_ignore_ascii_case(&manifest.sha256) {
            bail!("dist zip sha256 mismatch; refusing update");
        }
        let staging = tempfile::Builder::new()
            .prefix(".incoming-")
            .tempdir_in(&versions)?;
        extract_zip(&bytes, staging.path())?;
        let binary = find_update_binary(staging.path(), &program)?;
        let metadata_path = binary
            .parent()
            .context("missing update directory")?
            .join("bundle.json");
        let mut metadata = Vec::new();
        File::open(metadata_path)
            .context("update bundle metadata unavailable")?
            .take(65537)
            .read_to_end(&mut metadata)?;
        if metadata.len() > 65536 {
            bail!("update bundle metadata is too large")
        }
        let metadata: serde_json::Value = serde_json::from_slice(&metadata)?;
        if metadata["name"] != program || metadata["version"] != manifest.version {
            bail!("update bundle product/version does not match the requested update")
        }
        Ok(staging)
    })
    .await
}

#[cfg(test)]
#[path = "updater_archive_tests.rs"]
mod tests;
