//! Per-user first-run identity and local pairing. No unauthenticated network pairing.
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub fn defaults() -> Value {
    serde_json::from_str(include_str!("../../../config/node.example.json")).expect("node defaults")
}

pub fn hostname() -> String {
    sysinfo::System::host_name()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "This PC".into())
}

/// The names of the graphics cards once they are known: asking takes a while,
/// so what the node reports each time takes them from here.
pub static GRAPHICS: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Enumerate hardware metadata without opening a camera or recording audio.
pub async fn hardware() -> Value {
    let mut value = crate::system_specs();
    #[cfg(windows)]
    {
        let script = "[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); $gpu=@(Get-CimInstance Win32_VideoController | Select-Object -ExpandProperty Name); $devices=@(Get-CimInstance Win32_PnPEntity | Where-Object {$_.Status -eq 'OK' -and $_.PNPClass -in @('Camera','Image','AudioEndpoint','Monitor')} | Select-Object Name,PNPClass); @{gpu=$gpu;devices=$devices} | ConvertTo-Json -Compress -Depth 4";
        let mut command = tokio::process::Command::new("powershell.exe");
        command
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .kill_on_drop(true)
            .creation_flags(0x0800_0000);
        if let Ok(Ok(output)) =
            tokio::time::timeout(std::time::Duration::from_secs(8), command.output()).await
        {
            if let Ok(extra) = serde_json::from_slice::<Value>(&output.stdout) {
                value["gpu_model"] = json!(
                    extra["gpu"]
                        .as_array()
                        .map(|list| list
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", "))
                        .unwrap_or_default()
                );
                let _ = GRAPHICS.set(value["gpu_model"].as_str().unwrap_or_default().to_owned());
                value["devices"] = extra["devices"].clone();
                value["inventory_available"] = json!(true);
            }
        }
    }
    value
}

pub fn write_json(path: &Path, value: &Value) -> Result<()> {
    crate::atomic_file::write(path, &serde_json::to_vec_pretty(value)?)?;
    Ok(())
}

pub fn initialize_identity(path: &Path) -> Result<Value> {
    let mut value = if path.is_file() {
        serde_json::from_slice(&std::fs::read(path)?)?
    } else {
        defaults()
    };
    if !value.is_object() {
        bail!("Device settings must be an object")
    }
    let before = value.clone();
    let id = value["node_id"].as_str().unwrap_or("");
    if id.trim().is_empty() || id == "node-example" {
        value["node_id"] = json!(format!("device-{}", uuid::Uuid::new_v4()));
    }
    crate::network::validate_remote_node_id(value["node_id"].as_str().unwrap_or(""))?;
    let name = value["name"].as_str().unwrap_or("");
    if name.trim().is_empty() || name == "Example node" {
        value["name"] = json!(hostname());
    }
    if !path.is_file() || value != before {
        write_json(path, &value)?;
    }
    Ok(value)
}

pub fn discovery_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("EEF_DISCOVERY_DIR") {
        return Some(PathBuf::from(path).join("local-eef.json"));
    }
    std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_DATA_HOME"))
        .map(|path| {
            PathBuf::from(path)
                .join("EEF Connection")
                .join("local-eef.json")
        })
}

/// `certificate` is the fingerprint of the one eef shows to eef nodes, once
/// it has one.
pub fn publish_local(
    port: u16,
    dashboard_port: u16,
    name: &str,
    psk: &str,
    certificate: Option<&str>,
) -> Result<()> {
    if let Some(path) = discovery_path() {
        write_json(
            &path,
            &json!({"address":format!("127.0.0.1:{port}"),"dashboard_port":dashboard_port,"name":name,"psk":psk,"certificate":certificate}),
        )?;
    }
    Ok(())
}

/// Add the certificate that eef on `port` has now to what it published.
pub fn publish_local_certificate(port: u16, certificate: &str) -> Result<()> {
    let Some(path) = discovery_path().filter(|path| path.exists()) else {
        return Ok(());
    };
    let mut value: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    if value["address"] == format!("127.0.0.1:{port}") && value["certificate"] != certificate {
        value["certificate"] = json!(certificate);
        write_json(&path, &value)?;
    }
    Ok(())
}

pub fn local_connection() -> Option<Value> {
    let value: Value = serde_json::from_slice(&std::fs::read(discovery_path()?).ok()?).ok()?;
    let address: std::net::SocketAddr = value["address"].as_str()?.parse().ok()?;
    if !address.ip().is_loopback() || value["psk"].as_str()?.len() < 12 {
        return None;
    }
    Some(value)
}

pub fn pair_local(path: &Path) -> Result<bool> {
    let mut config: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    // Never silently replace independently paired credentials with a shared key.
    if config["auth_mode"] == "node_credential" {
        return Ok(false);
    }
    if config["auto_local"].as_bool() == Some(false) {
        return Ok(false);
    }
    if config["endpoints"]
        .as_array()
        .is_some_and(|v| !v.is_empty())
        && config["local_pairing"].as_bool() != Some(true)
    {
        return Ok(false);
    }
    let Some(local) = local_connection() else {
        return Ok(false);
    };
    let before = config.clone();
    config["endpoints"] = json!([{"address":local["address"],"priority":100}]);
    config["psk"] = local["psk"].clone();
    config["coordinator_name"] = local["name"].clone();
    config["local_pairing"] = json!(true);
    if config != before {
        write_json(path, &config)?;
        return Ok(true);
    }
    Ok(false)
}

/// Marks a request made by a granted `http.request`. It comes from this PC,
/// but not from its owner, so owner controls refuse it.
pub const GRANTED_REQUEST_HEADER: &str = "x-eef-granted-request";

/// Restrict owner controls to a real loopback socket peer, then reject cross-site
/// browser requests/DNS rebinding. Host and forwarding headers are not peer proof.
pub async fn local_ui_guard(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::{StatusCode, header};
    use axum::response::IntoResponse;
    let peer_is_local = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .is_some_and(|peer| match peer.0.ip() {
            std::net::IpAddr::V4(ip) => ip.is_loopback(),
            std::net::IpAddr::V6(ip) => {
                ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback())
            }
        });
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let authority = format!("http://{host}");
    let local = reqwest::Url::parse(&authority)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .is_some_and(|h| {
            h == "localhost"
                || h.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        });
    let foreign = request.headers().get(header::ORIGIN).is_some_and(|v| {
        v.to_str()
            .ok()
            .and_then(|s| reqwest::Url::parse(s).ok())
            .is_none_or(|u| u.scheme() != "http" || u.authority() != host)
    });
    let cross_site = request
        .headers()
        .get("sec-fetch-site")
        .is_some_and(|v| v == "cross-site");
    let granted = request.headers().contains_key(GRANTED_REQUEST_HEADER);
    if !peer_is_local || !local || foreign || cross_site || granted {
        return (
            StatusCode::FORBIDDEN,
            "Open the app on this PC. Owner controls require a local connection.",
        )
            .into_response();
    }
    next.run(request).await
}

pub fn validate_name(name: &str) -> Result<()> {
    if name.trim().is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
        bail!("Choose a node name between 1 and 100 characters")
    }
    Ok(())
}

#[path = "service_instance.rs"]
mod service_instance;
pub use service_instance::{ServiceInstance, service_instance_lock};

pub fn instance_lock(config: &Path) -> Result<Option<std::fs::File>> {
    named_instance_lock(config, "instance.lock")
}

fn named_instance_lock(config: &Path, extension: &str) -> Result<Option<std::fs::File>> {
    use fs2::FileExt;
    let path = config.with_extension(extension);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    match file.try_lock_exclusive() {
        Ok(()) => Ok(Some(file)),
        Err(e)
            if e.kind() == std::io::ErrorKind::WouldBlock
                || e.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
        {
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

/// Open this eef node's own pages. With the coordinator on this PC they are
/// under its address, so that there is one dashboard; else at the node's own.
pub async fn open_dashboard(host: &str, port: u16) {
    match under_the_coordinator(port).await {
        Some(at) => open_page(&at.ip().to_string(), at.port(), "/this-node/"),
        None if crate::shared_address::is_this_node().await => {
            open_page(host, crate::shared_address::PORT, "/")
        }
        None => open_page(host, port, "/"),
    }
}

/// The coordinator of this account on this PC, if it shows this very node.
async fn under_the_coordinator(port: u16) -> Option<std::net::SocketAddr> {
    if crate::local_commands::advertised_node()?.port() != port {
        return None;
    }
    let at = crate::local_commands::read_owner_coordinator(
        &crate::local_commands::owner_coordinator_path()?,
    )
    .ok()??
    .owner_address;
    shows_a_node(at, "/this-node/api/ui").await.then_some(at)
}

/// Whether a program of this account at `at` answers as an eef node.
pub(crate) async fn shows_a_node(at: std::net::SocketAddr, path: &str) -> bool {
    let ask = async {
        crate::chat::check_own(at)?;
        let response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(3))
            .build()?
            .get(format!("http://{at}{path}"))
            .send()
            .await?;
        crate::model_manager::bounded_json(response).await
    };
    ask.await
        .is_ok_and(|ui: serde_json::Value| ui["role"] == "device")
}

/// Open a page of a local dashboard in the default browser.
/// Open a local page: in a window of its own (Microsoft Edge's app mode,
/// which Windows ships) when Edge is there, else in the default browser.
pub fn open_page(host: &str, port: u16, path: &str) {
    let host = if host == "0.0.0.0" { "127.0.0.1" } else { host };
    let url = format!("http://{host}:{port}{path}");
    #[cfg(windows)]
    {
        if let Some(edge) = edge_path() {
            if std::process::Command::new(edge)
                .arg(format!("--app={url}"))
                .spawn()
                .is_ok()
            {
                return;
            }
        }
        let _ = std::process::Command::new("explorer.exe").arg(url).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = url;
    }
}

/// Edge where Windows installs it, if present. `EEF_OPEN_IN_BROWSER=1`
/// keeps pages in the default browser instead.
#[cfg(windows)]
fn edge_path() -> Option<std::path::PathBuf> {
    if std::env::var_os("EEF_OPEN_IN_BROWSER").is_some_and(|v| v == "1") {
        return None;
    }
    ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|root| std::path::PathBuf::from(root).join(r"Microsoft\Edge\Application\msedge.exe"))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn owner_guard_uses_socket_metadata_not_client_supplied_headers() {
        use axum::{Extension, Router, extract::ConnectInfo, routing::get};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        for peer in [
            None,
            Some("192.0.2.1:12345"),
            Some("[2001:db8::1]:12345"),
            Some("[::ffff:192.0.2.1]:12345"),
            Some("127.0.0.1:12345"),
            Some("[::1]:12345"),
            Some("[::ffff:127.0.0.1]:12345"),
        ] {
            let hits = Arc::new(AtomicUsize::new(0));
            let reached = hits.clone();
            let app = Router::new()
                .route(
                    "/owner",
                    get(move || {
                        reached.fetch_add(1, Ordering::SeqCst);
                        async { "owner handler" }
                    }),
                )
                .layer(axum::middleware::from_fn(super::local_ui_guard));
            // Test-only injection simulates trusted transport metadata. Actual
            // app adapters obtain it from the listener, never a request header.
            let app = if let Some(peer) = peer {
                app.layer(Extension(ConnectInfo(
                    peer.parse::<std::net::SocketAddr>().unwrap(),
                )))
            } else {
                app
            };
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let allowed = matches!(
                peer,
                Some("127.0.0.1:12345" | "[::1]:12345" | "[::ffff:127.0.0.1]:12345")
            );
            let expected = if allowed { 200 } else { 403 };
            let url = format!("http://{address}/owner");
            for forwarded in [false, true] {
                let request = client.get(&url);
                let request = if forwarded {
                    request
                        .header("X-Forwarded-For", "127.0.0.1")
                        .header("X-Real-IP", "127.0.0.1")
                        .header("Forwarded", "for=127.0.0.1;host=localhost")
                } else {
                    request
                };
                assert_eq!(request.send().await.unwrap().status().as_u16(), expected);
            }
            assert_eq!(
                client
                    .get(&url)
                    .header("Origin", "https://untrusted.example")
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );
            assert_eq!(
                client
                    .get(&url)
                    .header("Sec-Fetch-Site", "cross-site")
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );
            assert_eq!(
                client
                    .get(&url)
                    .header("Host", "untrusted.example")
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .as_u16(),
                403
            );
            assert_eq!(hits.load(Ordering::SeqCst), if allowed { 2 } else { 0 });
            server.abort();
        }
    }
    #[test]
    fn invalid_existing_identity_is_not_normalized_or_silently_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.json");
        for id in ["local", "*", " stable", "stable ", "bad\0id"] {
            let original = serde_json::to_vec(&serde_json::json!({
                "node_id":id,"name":"Existing node","permissions":{"remote_updates":false}
            }))
            .unwrap();
            std::fs::write(&path, &original).unwrap();
            assert!(super::initialize_identity(&path).is_err(), "{id:?}");
            assert_eq!(std::fs::read(&path).unwrap(), original);
        }
    }
    use super::*;
    #[test]
    fn second_instance_is_rejected_until_lock_drops() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.json");
        let first = instance_lock(&path).unwrap().unwrap();
        assert!(instance_lock(&path).unwrap().is_none());
        drop(first);
        assert!(instance_lock(&path).unwrap().is_some());
    }
    #[test]
    fn identity_survives_rename_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut first = initialize_identity(&path).unwrap();
        let id = first["node_id"].clone();
        first["name"] = json!("Bedroom");
        write_json(&path, &first).unwrap();
        let next = initialize_identity(&path).unwrap();
        assert_eq!(next["node_id"], id);
        assert_eq!(next["name"], "Bedroom");
        let other = initialize_identity(&dir.path().join("other.json")).unwrap();
        assert_ne!(other["node_id"], id);
    }
    #[test]
    fn sample_identity_is_migrated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        write_json(&path,&json!({"node_id":"node-example","name":"Example node","permissions":{"media":{"camera":false}}})).unwrap();
        let value = initialize_identity(&path).unwrap();
        assert_ne!(value["node_id"], "node-example");
        assert_eq!(value["permissions"]["media"]["camera"], false);
    }
}
