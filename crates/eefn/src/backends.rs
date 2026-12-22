//! Which model backends this PC has, for the coordinator and dashboard
//! (docs/MODEL-BACKENDS.md). Read-only: nothing is installed, started or
//! downloaded. llama.cpp is the default backend; Ollama is optional.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Recheck at most this often; a heartbeat in between reuses the last
/// report.
pub const RECHECK: Duration = Duration::from_secs(180);

fn recheck_signal() -> &'static tokio::sync::Notify {
    static SIGNAL: std::sync::OnceLock<tokio::sync::Notify> = std::sync::OnceLock::new();
    SIGNAL.get_or_init(tokio::sync::Notify::new)
}

/// Check the backends again now instead of at the next `RECHECK`; the next
/// heartbeat carries the result. Read-only like every check.
pub fn recheck_now() {
    recheck_signal().notify_one();
}

/// Wait for the next scheduled or requested recheck.
pub async fn until_next_check() {
    tokio::select! {
        () = tokio::time::sleep(RECHECK) => {}
        () = recheck_signal().notified() => {}
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backends {
    pub schema_version: u32,
    /// The backend this eef node uses now: "llamacpp", "ollama" or none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    pub llamacpp: LlamaCpp,
    pub ollama: Ollama,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlamaCpp {
    /// llama-server is where this eef node looks for it.
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Configured GGUF models.
    pub models: u32,
    /// llama-server sits beside a Vulkan build of ggml, so it can use AMD
    /// and Intel GPUs. Sent only when true, for coordinators that predate it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub vulkan: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ollama {
    /// The Ollama program was found on this PC.
    pub installed: bool,
    /// Its local API answered.
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Models Ollama reports installed, when running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<u32>,
}

/// Whether ggml's Vulkan backend (ggml-vulkan.dll, libggml-vulkan.so) sits
/// beside llama-server.
fn vulkan_build(binary: &std::path::Path) -> bool {
    let Some(Ok(entries)) = binary.parent().map(std::fs::read_dir) else {
        return false;
    };
    entries.flatten().take(1024).any(|entry| {
        entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.to_ascii_lowercase().contains("ggml-vulkan"))
    })
}

/// A reported value from a heartbeat, or none when it is malformed.
pub fn from_value(value: &serde_json::Value) -> Option<Backends> {
    let backends: Backends = serde_json::from_value(value.clone()).ok()?;
    let short = |v: &Option<String>| v.as_ref().is_none_or(|v| v.len() <= 64);
    (backends.schema_version == 1
        && short(&backends.llamacpp.version)
        && short(&backends.ollama.version)
        && backends
            .active
            .as_deref()
            .is_none_or(|a| matches!(a, "llamacpp" | "ollama")))
    .then_some(backends)
}

/// The build in `llama-server --version` output, such as "b4567" from
/// "version: 4567 (abc1234)" or "b10621" from newer builds' "version:
/// 0.3.0-dev (build 10621, commit c1d0e7a00)".
pub fn parse_llama_version(text: &str) -> Option<String> {
    let rest = text.split("version:").nth(1)?.trim_start();
    let digits = |text: &str| -> Option<String> {
        let number: String = text.chars().take_while(char::is_ascii_digit).collect();
        (!number.is_empty() && number.len() <= 12).then(|| format!("b{number}"))
    };
    let line = rest.lines().next().unwrap_or_default();
    if let Some(build) = line.split("(build ").nth(1) {
        return digits(build);
    }
    let first = line.split_whitespace().next().unwrap_or_default();
    if first.contains('.') {
        return None;
    }
    digits(rest)
}

pub struct Detector {
    pub active: Option<String>,
    pub llama_binary: Option<PathBuf>,
    pub gguf_models: u32,
    pub ollama_url: String,
    /// Ask Ollama's API; off when the owner chose llama.cpp explicitly, so
    /// an unrelated provider is never queried (only its program is looked
    /// for).
    pub probe_ollama: bool,
    last: Option<(Instant, Backends)>,
    llama_version: Option<(PathBuf, Option<String>)>,
}

impl Detector {
    pub fn new(
        active: Option<String>,
        llama_binary: Option<PathBuf>,
        gguf_models: u32,
        ollama_url: String,
    ) -> Self {
        Self {
            active,
            llama_binary,
            gguf_models,
            ollama_url,
            probe_ollama: true,
            last: None,
            llama_version: None,
        }
    }

    /// The current report; rechecked every `RECHECK` or when `now` is set.
    pub async fn sample(&mut self, http: &reqwest::Client, now: bool) -> Backends {
        if let Some((at, report)) = &self.last
            && !now
            && at.elapsed() < RECHECK
        {
            return report.clone();
        }
        let installed = self.llama_binary.as_ref().is_some_and(|p| p.is_file());
        let version = match (&self.llama_binary, installed) {
            (Some(binary), true) => match &self.llama_version {
                Some((path, version)) if path == binary => version.clone(),
                _ => {
                    let version = llama_version(binary).await;
                    self.llama_version = Some((binary.clone(), version.clone()));
                    version
                }
            },
            _ => None,
        };
        let report = Backends {
            schema_version: 1,
            active: self.active.clone(),
            llamacpp: LlamaCpp {
                installed,
                version,
                models: self.gguf_models,
                vulkan: installed && self.llama_binary.as_deref().is_some_and(vulkan_build),
            },
            ollama: if self.probe_ollama {
                ollama(http, &self.ollama_url).await
            } else {
                Ollama {
                    installed: ollama_program_found(),
                    ..Ollama::default()
                }
            },
        };
        self.last = Some((Instant::now(), report.clone()));
        report
    }
}

async fn llama_version(binary: &std::path::Path) -> Option<String> {
    let mut command = tokio::process::Command::new(binary);
    command
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let output = tokio::time::timeout(Duration::from_secs(5), command.output())
        .await
        .ok()?
        .ok()?;
    // llama.cpp prints its version on stderr.
    parse_llama_version(&String::from_utf8_lossy(&output.stderr))
        .or_else(|| parse_llama_version(&String::from_utf8_lossy(&output.stdout)))
}

/// Only the model list eefn already reads at startup (`/api/tags`): running
/// when it answers. The version is left out rather than adding a request.
async fn ollama(http: &reqwest::Client, base: &str) -> Ollama {
    let models = crate::client::installed_ollama_models(http, base)
        .await
        .ok()
        .map(|models| models.len().min(u32::MAX as usize) as u32);
    let running = models.is_some();
    Ollama {
        installed: running || ollama_program_found(),
        running,
        version: None,
        models,
    }
}

fn ollama_program_found() -> bool {
    let name = if cfg!(windows) {
        "ollama.exe"
    } else {
        "ollama"
    };
    let mut places: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        places.push(PathBuf::from(local).join("Programs").join("Ollama"));
    }
    places.iter().any(|dir| dir.join(name).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn llama_versions_come_from_the_build_number() {
        assert_eq!(
            parse_llama_version("version: 4567 (abc1234)\nbuilt with MSVC").as_deref(),
            Some("b4567")
        );
        assert_eq!(
            parse_llama_version(
                "version: 0.3.0-dev (build 10621, commit c1d0e7a00)\nbuilt with Clang 20.1.8"
            )
            .as_deref(),
            Some("b10621")
        );
        assert_eq!(parse_llama_version("version: 0.3.0-dev (abc)"), None);
        assert_eq!(parse_llama_version("no version here"), None);
        assert_eq!(parse_llama_version("version: (abc)"), None);
    }

    #[test]
    fn a_vulkan_build_beside_llama_server_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("llama-server.exe");
        std::fs::write(&binary, b"").unwrap();
        assert!(!vulkan_build(&binary));
        std::fs::write(dir.path().join("ggml-vulkan.dll"), b"").unwrap();
        assert!(vulkan_build(&binary));
    }

    #[test]
    fn reports_round_trip_and_reject_unknown_values() {
        let report = Backends {
            schema_version: 1,
            active: Some("llamacpp".into()),
            llamacpp: LlamaCpp {
                installed: true,
                version: Some("b4567".into()),
                models: 2,
                vulkan: false,
            },
            ollama: Ollama::default(),
        };
        assert_eq!(from_value(&json!(report)), Some(report.clone()));
        let mut bad = json!(report);
        bad["active"] = json!("other");
        assert_eq!(from_value(&bad), None);
        let mut extra = json!(report);
        extra["ollama"]["path"] = json!("C:/x");
        assert_eq!(from_value(&extra), None);
        let mut long = json!(report);
        long["ollama"]["version"] = json!("1".repeat(65));
        assert_eq!(from_value(&long), None);
    }

    #[tokio::test]
    async fn a_missing_ollama_and_llama_server_report_unavailable() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let mut detector = Detector::new(None, Some("missing/llama-server".into()), 0, url);
        let report = detector.sample(&reqwest::Client::new(), true).await;
        assert!(!report.llamacpp.installed);
        assert!(!report.ollama.running);
        assert_eq!(report.ollama.models, None);
    }
}

/// Runs only in CI's tiny-model step, which downloads the pinned llama.cpp
/// CPU build and a 1 MiB GGUF and points these variables at them.
#[cfg(test)]
mod tiny_model {
    use std::time::Duration;

    #[tokio::test]
    async fn llama_server_runs_a_tiny_gguf_end_to_end() {
        let (Some(binary), Some(model)) = (
            std::env::var_os("EEF_TEST_LLAMA_SERVER"),
            std::env::var_os("EEF_TEST_TINY_GGUF"),
        ) else {
            return;
        };
        let (binary, model) = (
            std::path::PathBuf::from(binary),
            std::path::PathBuf::from(model),
        );
        let info = crate::gguf::read(&model).unwrap();
        assert_eq!(info.architecture.as_deref(), Some("llama"));
        assert!(info.context_length.is_some_and(|c| c > 0));

        let mut detector = super::Detector::new(
            Some("llamacpp".into()),
            Some(binary.clone()),
            1,
            "http://127.0.0.1:9".into(),
        );
        let report = detector.sample(&reqwest::Client::new(), true).await;
        assert!(report.llamacpp.installed);
        assert!(report.llamacpp.version.is_some(), "{report:?}");

        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let slot: crate::model_server::ModelSlot = serde_json::from_value(serde_json::json!({
            "model_id": "tiny", "port": port, "model_path": model, "context": 256
        }))
        .unwrap();
        let advertised = slot.advertise().unwrap();
        assert_eq!(advertised["family"], "llama");
        assert_eq!(advertised["size_bytes"], info.size_bytes);
        let server = crate::model_server::ModelServer::new(binary, vec![slot]);
        server.start(Duration::from_secs(120)).await.unwrap();
        let reply: serde_json::Value = reqwest::Client::new()
            .post(format!(
                "{}/completion",
                server.base_url(Some("tiny")).unwrap()
            ))
            .json(&serde_json::json!({"prompt": "Once upon a time", "n_predict": 8}))
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        server.stop().await.unwrap();
        assert!(
            reply["content"]
                .as_str()
                .is_some_and(|text| !text.is_empty()),
            "{reply}"
        );
    }
}
