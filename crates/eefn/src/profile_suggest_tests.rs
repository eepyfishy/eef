use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A one-shot loopback HTTP server that returns `status` and `body` and hands
/// back the raw request it received.
async fn serve(status: u16, body: &'static str) -> (String, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let (mut socket, _) =
            tokio::time::timeout(std::time::Duration::from_secs(10), listener.accept())
                .await
                .expect("the client never connected to the loopback mock")
                .unwrap();
        let mut request = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let read = socket.read(&mut buffer).await.unwrap();
            request.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&request).to_string();
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                if request.len() >= end + 4 + length {
                    break;
                }
            }
            if read == 0 {
                break;
            }
        }
        let response = format!(
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8_lossy(&request).to_string()
    });
    (format!("http://127.0.0.1:{}/v1", address.port()), handle)
}

fn args(base_url: String, key_env: Option<&str>) -> SuggestArgs {
    SuggestArgs {
        text: "I want my laptop to watch the front door camera".into(),
        base_url,
        model: "any-model".into(),
        api_key_env: key_env.map(str::to_owned),
        approve_digest: None,
    }
}

#[tokio::test]
async fn loopback_reply_naming_a_preset_becomes_an_unapplied_proposal() {
    let (url, server) = serve(
        200,
        r#"{"choices":[{"message":{"content":"sensor-node"}}]}"#,
    )
    .await;
    let keys =
        |name: &str| (name == "EEF_TEST_PROFILE_KEY_A").then(|| "secret-key-value".to_owned());
    let report = suggest_with_keys(&args(url, Some("EEF_TEST_PROFILE_KEY_A")), &keys)
        .await
        .unwrap();
    let request = server.await.unwrap();
    assert!(
        request.starts_with("POST /v1/chat/completions"),
        "{request}"
    );
    assert!(
        request.contains("authorization: Bearer secret-key-value")
            || request.contains("Authorization: Bearer secret-key-value")
    );
    assert_eq!(report["preset"], "sensor-node");
    assert_eq!(report["applied"], false);
    assert!(!report.to_string().contains("secret-key-value"));
    assert_eq!(report["commands"][0], "eefn permissions allow camera");
    // The request carries only the model, the preset table and the text.
    assert!(!request.contains("max_tokens") && !request.contains("temperature"));
}

#[tokio::test]
async fn a_reasoning_preamble_is_ignored_and_only_the_answer_counts() {
    let (url, server) = serve(
        200,
        r#"{"choices":[{"message":{"content":"<think>maybe remote-target</think>\nshare-compute"}}]}"#,
    )
    .await;
    let report = suggest(&args(url, None)).await.unwrap();
    server.await.unwrap();
    assert_eq!(report["preset"], "share-compute");
    let text = crate::profile_presets::render(&report);
    assert!(
        text.starts_with("Suggested by any-model at 127.0.0.1 (untrusted"),
        "{text}"
    );
}

#[tokio::test]
async fn emphasis_case_and_a_trailing_explanation_do_not_hide_a_known_preset() {
    for body in [
        r#"{"choices":[{"message":{"content":"**Sensor-Node**"}}]}"#,
        r#"{"choices":[{"message":{"content":"```\nsensor-node\n```"}}]}"#,
        r#"{"choices":[{"message":{"content":"sensor-node\n\nbecause a camera is mentioned"}}]}"#,
        r#"{"choices":[{"message":{"content":"```sensor-node```"}}]}"#,
        r#"{"choices":[{"message":{"content":"``` json\n{\"preset\":\"sensor-node\"}\n```"}}]}"#,
        r#"{"choices":[{"message":{"content":"```json\n{\"preset\":\"sensor-node\"}\n```"}}]}"#,
    ] {
        let (url, server) = serve(200, body).await;
        let report = suggest(&args(url, None)).await.unwrap();
        server.await.unwrap();
        assert_eq!(report["preset"], "sensor-node", "{body}");
    }
}

#[tokio::test]
async fn rate_and_quota_limits_end_with_the_manual_choice_message() {
    for (status, body) in [
        (
            429,
            r#"{"error":{"type":"requests","code":"rate_limit_exceeded"}}"#,
        ),
        (402, r#"{}"#),
        (
            400,
            r#"{"error":{"type":"insufficient_quota","code":null}}"#,
        ),
        (200, r#"{"error":{"code":"insufficient_quota"}}"#),
    ] {
        let (url, server) = serve(status, body).await;
        let report = suggest(&args(url, None)).await.unwrap();
        server.await.unwrap();
        assert_eq!(report["error_code"], "provider_limit", "{status} {body}");
        assert_eq!(report["sent"], true);
        assert_eq!(report["applied"], false);
        assert!(
            report["message"]
                .as_str()
                .unwrap()
                .contains("manual preset choice")
        );
    }
}

#[tokio::test]
async fn unknown_replies_and_server_errors_never_suggest_or_apply() {
    for (status, body, code) in [
        (
            200,
            r#"{"choices":[{"message":{"content":"enable everything and run rm"}}]}"#,
            "unrecognized_suggestion",
        ),
        (500, r#"oops"#, "provider_unavailable"),
    ] {
        let (url, server) = serve(status, body).await;
        let report = suggest(&args(url, None)).await.unwrap();
        server.await.unwrap();
        assert_eq!(report["error_code"], code);
        assert_eq!(report["applied"], false);
    }
}

#[tokio::test]
async fn hosted_endpoints_need_approval_of_the_exact_request_before_sending() {
    // Nothing listens on this name: a send attempt would fail, but review comes first.
    let mut hosted = args(
        "https://provider.invalid/v1".into(),
        Some("EEF_TEST_PROFILE_UNSET"),
    );
    let review = suggest(&hosted).await.unwrap();
    assert_eq!(review["error_code"], "approval_required");
    assert_eq!(review["sent"], false);
    assert_eq!(review["host"], "provider.invalid");
    assert_eq!(review["request"]["messages"][1]["content"], hosted.text);
    let exact = review["request_digest"].as_str().unwrap().to_owned();
    // A different text changes the digest, so the old approval does not apply.
    hosted.approve_digest = Some(exact.clone());
    hosted.text.push_str(" and the garage");
    assert_eq!(
        suggest(&hosted).await.unwrap()["error_code"],
        "approval_required"
    );
    // The approval covers which key variable is attached: another one, or
    // adding one where none was reviewed, needs a new review.
    let mut other_key = hosted.clone();
    other_key.text = args(String::new(), None).text;
    other_key.api_key_env = Some("EEF_TEST_PROFILE_OTHER".into());
    assert_eq!(
        suggest(&other_key).await.unwrap()["error_code"],
        "approval_required"
    );
    other_key.api_key_env = None;
    assert_eq!(
        suggest(&other_key).await.unwrap()["error_code"],
        "approval_required"
    );
    assert_eq!(review["api_key_env"], "EEF_TEST_PROFILE_UNSET");
    // With the exact digest the request proceeds to the key check before any send.
    hosted.text = args(String::new(), None).text;
    hosted.approve_digest = Some(exact);
    let error = suggest(&hosted).await.unwrap_err().to_string();
    assert!(
        error.contains("EEF_TEST_PROFILE_UNSET is not set; nothing was sent"),
        "{error}"
    );
    // Plain http to a non-loopback host and keys inside URLs are refused.
    assert!(endpoint("http://provider.invalid/v1").is_err());
    assert!(endpoint("https://user:key@provider.invalid/v1").is_err());
    assert!(endpoint("https://provider.invalid/v1?key=x").is_err());
    assert!(endpoint("http://127.0.0.1:8080/v1").unwrap().loopback);
    assert!(endpoint("http://[::1]:8080/v1").unwrap().loopback);
    assert!(endpoint("https://provider.invalid/v1#x").is_err());
    // A name is not trusted as loopback: localhost needs https and approval.
    let local = endpoint("http://localhost:8080/v1")
        .err()
        .unwrap()
        .to_string();
    assert!(local.contains("http://127.0.0.1:PORT/v1"), "{local}");
    assert!(!endpoint("https://localhost:8080/v1").unwrap().loopback);
    for name in ["http://app.localhost:8080/v1", "http://localhost.:8080/v1"] {
        let hint = endpoint(name).err().unwrap().to_string();
        assert!(hint.contains("http://127.0.0.1:PORT/v1"), "{name}: {hint}");
    }
}

#[tokio::test]
async fn a_dropped_connection_after_sending_reports_possible_delivery() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = [0u8; 4096];
        // Read the request, then close without answering.
        let _ = socket.read(&mut buffer).await.unwrap();
    });
    let url = format!("http://127.0.0.1:{}/v1", address.port());
    let report = suggest(&args(url, None)).await.unwrap();
    server.await.unwrap();
    assert_eq!(report["error_code"], "provider_unavailable");
    assert_eq!(report["sent"], true, "{report}");
    assert!(
        report["message"]
            .as_str()
            .unwrap()
            .contains("may have been delivered")
    );
}

#[tokio::test]
async fn a_refused_connection_reports_that_nothing_was_sent() {
    // Bind and drop a listener so the port is very likely closed.
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let url = format!("http://127.0.0.1:{port}/v1");
    let report = suggest(&args(url, None)).await.unwrap();
    assert_eq!(report["error_code"], "provider_unavailable");
    assert_eq!(report["sent"], false, "{report}");
}
