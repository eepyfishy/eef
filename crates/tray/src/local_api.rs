//! Loopback-only requests to the roles' existing local owner APIs, and where
//! the roles advertise those APIs. The tray never contacts another computer.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

const MAX_RESPONSE: u64 = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: String,
}

pub fn request(
    address: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout: Duration,
) -> Result<Response, String> {
    if !address.ip().is_loopback() {
        return Err("the tray only talks to apps on this PC".into());
    }
    let mut stream = TcpStream::connect_timeout(&address, timeout)
        .map_err(|error| format!("could not reach the app: {error}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let payload = body.map(Value::to_string).unwrap_or_default();
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nAccept: application/json\r\nConnection: close\r\n"
    );
    if body.is_some() {
        head.push_str("Content-Type: application/json\r\n");
        head.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    head.push_str("\r\n");
    head.push_str(&payload);
    stream
        .write_all(head.as_bytes())
        .map_err(|error| format!("could not send the request: {error}"))?;
    let mut raw = Vec::new();
    stream
        .take(MAX_RESPONSE)
        .read_to_end(&mut raw)
        .map_err(|error| format!("no answer from the app: {error}"))?;
    parse_response(&raw)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let last = haystack.len().checked_sub(needle.len())?;
    for start in 0..=last {
        if haystack[start..].starts_with(needle) {
            return Some(start);
        }
    }
    None
}

pub fn parse_response(raw: &[u8]) -> Result<Response, String> {
    let Some(split) = find(raw, b"\r\n\r\n") else {
        return Err("incomplete answer from the app".into());
    };
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let code = status_line.split(' ').nth(1).unwrap_or_default();
    let Ok(status) = code.parse::<u16>() else {
        return Err("unexpected answer from the app".into());
    };
    let mut chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim();
            let value = value.trim();
            if name.eq_ignore_ascii_case("transfer-encoding") && value.contains("chunked") {
                chunked = true;
            }
        }
    }
    let mut body = raw[split + 4..].to_vec();
    if chunked {
        body = dechunk(&body).ok_or("malformed answer from the app")?;
    }
    Ok(Response {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn dechunk(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let end = find(data, b"\r\n")?;
        let size_text = std::str::from_utf8(&data[..end]).ok()?;
        let size_text = size_text.split(';').next()?.trim();
        let size = usize::from_str_radix(size_text, 16).ok()?;
        data = &data[end + 2..];
        if size == 0 {
            return Some(body);
        }
        if data.len() < size + 2 {
            return None;
        }
        body.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

/// GET or POST and parse a JSON answer; non-success statuses become errors.
pub fn json(
    address: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&Value>,
    timeout: Duration,
) -> Result<Value, String> {
    let response = request(address, method, path, body, timeout)?;
    let value: Value = serde_json::from_str(&response.body).unwrap_or(Value::Null);
    if !(200..300).contains(&response.status) {
        let message = match value["error"].as_str() {
            Some(error) => error.to_string(),
            None => response.body.trim().chars().take(300).collect(),
        };
        return Err(format!("the app answered {}: {message}", response.status));
    }
    Ok(value)
}

fn loopback(text: Option<&str>) -> Option<SocketAddr> {
    let address: SocketAddr = text?.parse().ok()?;
    if address.ip().is_loopback() && address.port() != 0 {
        Some(address)
    } else {
        None
    }
}

fn read_small(path: &Path) -> Option<Value> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(64 * 1024).read_to_end(&mut bytes).ok()?;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    serde_json::from_slice(bytes).ok()
}

/// The eef node publishes its API next to its settings as `<config>.api.json`.
pub fn node_marker(config: &Path) -> PathBuf {
    let mut name = config.file_name().unwrap_or_default().to_os_string();
    name.push(".api.json");
    config.with_file_name(name)
}

pub fn node_address(config: &Path) -> Option<SocketAddr> {
    let marker = read_small(&node_marker(config))?;
    loopback(marker["address"].as_str())
}

/// Where eef and the eef node advertise themselves to local clients.
fn discovery_dir() -> Option<PathBuf> {
    if let Some(directory) = std::env::var_os("EEF_DISCOVERY_DIR") {
        return Some(PathBuf::from(directory));
    }
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join("EEF Connection"))
}

/// The coordinator advertises its owner API for local clients.
const OWNER_MARKER: &str = "owner-eef.json";

/// The settings file of the running eef node on this PC, as it advertises
/// it, so a tray started without the eef node's own tray (after an install
/// or restart) still asks it for notices.
pub fn advertised_node_config() -> Option<PathBuf> {
    node_config_from(&discovery_dir()?.join("local-eefn.json"))
}

fn node_config_from(advertisement: &Path) -> Option<PathBuf> {
    let value = read_small(advertisement)?;
    if value["schema_version"] != 1 {
        return None;
    }
    let config = PathBuf::from(value["config"].as_str()?);
    // Only a settings file whose eef node has published a loopback API.
    (config.is_absolute() && node_address(&config).is_some()).then_some(config)
}

pub fn coordinator_address() -> Option<SocketAddr> {
    coordinator_address_in(&discovery_dir()?)
}

/// A coordinator that takes nodes at one address of this PC only writes no
/// owner marker; the port of its dashboard is in what it writes every time.
fn coordinator_address_in(directory: &Path) -> Option<SocketAddr> {
    let marked = read_small(&directory.join(OWNER_MARKER))
        .and_then(|marker| loopback(marker["owner_address"].as_str()));
    marked.or_else(|| {
        let local = read_small(&directory.join("local-eef.json"))?;
        let port = u16::try_from(local["dashboard_port"].as_u64()?).ok()?;
        (port != 0).then(|| SocketAddr::from(([127, 0, 0, 1], port)))
    })
}

/// The node's saved choice; pausing is an existing owner setting.
pub fn node_paused(config: &Path) -> bool {
    match read_small(config) {
        Some(value) => value["connection_enabled"] == false,
        None => false,
    }
}

/// How the eef node handles settings changes from other nodes
/// (eefn::remote_requests::mode): "always", "prompt" or "disabled".
pub fn node_remote_mode(config: &Path) -> &'static str {
    let Some(value) = read_small(config) else {
        return "disabled";
    };
    if value.pointer("/management/allow_remote") == Some(&Value::Bool(true)) {
        "always"
    } else if value
        .pointer("/management/remote_settings")
        .and_then(Value::as_str)
        == Some("prompt")
    {
        "prompt"
    } else {
        "disabled"
    }
}

/// Short text for an update check answer.
pub fn describe_update(value: &Value) -> String {
    let current = value["current_version"].as_str().unwrap_or("unknown");
    if value["check_unconfirmed"] == true {
        return format!("The update check could not be completed. Installed: {current}.");
    }
    if value["update_available"] == true {
        let version = match value["version"].as_str() {
            Some(version) => version,
            None => "a newer version",
        };
        return format!(
            "{version} is available (installed: {current}). Install it from the dashboard."
        );
    }
    format!("No update found. Installed: {current}.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_plain_and_chunked_answers() {
        let plain = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}";
        let expected = Response {
            status: 200,
            body: "{}".into(),
        };
        assert_eq!(parse_response(plain).unwrap(), expected);
        let chunked =
            b"HTTP/1.1 403 Forbidden\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nOpen\r\n3\r\n it\r\n0\r\n\r\n";
        let response = parse_response(chunked).unwrap();
        assert_eq!(response.status, 403);
        assert_eq!(response.body, "Open it");
        assert!(parse_response(b"HTTP/1.1 200 OK\r\n").is_err());
        let broken = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n";
        assert!(parse_response(broken).is_err());
    }

    #[test]
    fn refuses_other_computers() {
        let remote: SocketAddr = "192.168.1.5:51334".parse().unwrap();
        let timeout = Duration::from_millis(10);
        let refused = request(remote, "GET", "/api/status", None, timeout);
        assert!(refused.is_err());
        assert_eq!(loopback(Some("10.0.0.2:80")), None);
        assert_eq!(loopback(Some("127.0.0.1:0")), None);
        let local = loopback(Some("127.0.0.1:51335")).unwrap();
        assert_eq!(local.port(), 51335);
    }

    #[test]
    fn talks_to_a_local_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = vec![0; 4096];
            let read = stream.read(&mut request).unwrap();
            let request = String::from_utf8_lossy(&request[..read]).into_owned();
            let answer = "HTTP/1.1 200 OK\r\ncontent-length: 15\r\n\r\n{\"paused\":true}";
            stream.write_all(answer.as_bytes()).unwrap();
            request
        });
        let body = json!({"paused": true});
        let timeout = Duration::from_secs(5);
        let value = json(address, "POST", "/api/network/pause", Some(&body), timeout);
        assert_eq!(value.unwrap(), body);
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /api/network/pause HTTP/1.1\r\n"));
        assert!(request.contains(&format!("Host: {address}\r\n")));
        assert!(!request.to_ascii_lowercase().contains("origin:"));
        assert!(request.ends_with("\r\n\r\n{\"paused\":true}"));
    }

    #[test]
    fn finds_the_eef_node_a_restarted_tray_was_not_given() {
        let dir = tempfile::tempdir().unwrap();
        let advertisement = dir.path().join("local-eefn.json");
        let config = dir.path().join("eefn").join("config.json");
        assert_eq!(node_config_from(&advertisement), None);
        let written = json!({"schema_version": 1, "config": config.to_str().unwrap()});
        std::fs::write(&advertisement, written.to_string()).unwrap();
        // Not running yet: no published API next to the settings.
        assert_eq!(node_config_from(&advertisement), None);
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let marker = json!({"schema_version": 1, "node_id": "n", "address": "127.0.0.1:51336"});
        std::fs::write(node_marker(&config), marker.to_string()).unwrap();
        assert_eq!(node_config_from(&advertisement), Some(config.clone()));
        for bad in [
            json!({"schema_version": 2, "config": config.to_str().unwrap()}),
            json!({"schema_version": 1, "config": "eefn/config.json"}),
            json!({"schema_version": 1}),
        ] {
            std::fs::write(&advertisement, bad.to_string()).unwrap();
            assert_eq!(node_config_from(&advertisement), None, "{bad}");
        }
        let remote = json!({"schema_version": 1, "node_id": "n", "address": "192.0.2.4:51336"});
        std::fs::write(node_marker(&config), remote.to_string()).unwrap();
        std::fs::write(&advertisement, written.to_string()).unwrap();
        assert_eq!(node_config_from(&advertisement), None, "loopback only");
    }

    #[test]
    fn reads_the_advertised_addresses_and_pause_choice() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let marker_path = dir.path().join("config.json.api.json");
        assert_eq!(node_marker(&config), marker_path);
        assert_eq!(node_address(&config), None);
        let marker = json!({"schema_version": 1, "node_id": "n", "address": "127.0.0.1:51335"});
        std::fs::write(&marker_path, marker.to_string()).unwrap();
        assert_eq!(node_address(&config).unwrap().port(), 51335);
        assert!(!node_paused(&config));
        let saved = b"\xef\xbb\xbf{\"connection_enabled\":false}";
        std::fs::write(&config, saved).unwrap();
        assert!(node_paused(&config));
        assert_eq!(node_remote_mode(&config), "disabled");
        std::fs::write(&config, br#"{"management":{"remote_settings":"prompt"}}"#).unwrap();
        assert_eq!(node_remote_mode(&config), "prompt");
        std::fs::write(&config, br#"{"management":{"allow_remote":true}}"#).unwrap();
        assert_eq!(node_remote_mode(&config), "always");
    }

    #[test]
    fn finds_a_coordinator_that_wrote_no_owner_marker() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, value: Value| {
            std::fs::write(dir.path().join(name), value.to_string()).unwrap();
        };
        let found = || coordinator_address_in(dir.path()).map(|address| address.port());
        assert_eq!(found(), None);
        write("local-eef.json", json!({"dashboard_port": 0}));
        assert_eq!(found(), None);
        write("local-eef.json", json!({"dashboard_port": 51334}));
        assert_eq!(found(), Some(51334));
        write(
            "owner-eef.json",
            json!({"owner_address": "127.0.0.1:51400"}),
        );
        assert_eq!(found(), Some(51400));
    }

    #[test]
    fn describes_update_answers() {
        let none = json!({"current_version": "0.4.1", "update_available": false});
        let text = describe_update(&none);
        assert_eq!(text, "No update found. Installed: 0.4.1.");
        let some =
            json!({"current_version": "0.4.1", "update_available": true, "version": "0.4.2"});
        assert!(describe_update(&some).starts_with("0.4.2 is available"));
        let unknown = json!({"current_version": "0.4.1", "check_unconfirmed": true});
        let text = describe_update(&unknown);
        assert!(text.contains("could not be completed"));
    }
}
