//! Optional preset suggestion through an OpenAI-compatible chat endpoint that the
//! owner names for this one command (hosted, or a local llama.cpp, Ollama or
//! LM Studio server). Nothing is configured or sent by default. The API key is
//! read only from a named environment variable and never written or reported.
//! A request to a non-loopback endpoint is shown first and sent only with the
//! owner's approval of its exact digest. The reply is untrusted: it can only name
//! one existing preset, which is then shown as an ordinary proposal; nothing is
//! applied. Rate or quota limits end with a clear message, never a retry loop.
use crate::profile_presets::{PRESETS, PRESETS_VERSION, propose};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;

const MAX_TEXT_BYTES: usize = 2048;
const MAX_REPLY_BYTES: usize = 64 * 1024;
const LIMIT: &str = "Provider limit reached; use the manual preset choice: `eefn profile list`, then `eefn profile propose PRESET`. Nothing was changed and no retry was attempted.";

#[derive(Clone, Debug, clap::Args)]
pub struct SuggestArgs {
    /// What you want this PC to do, in your own words.
    #[arg(long)]
    pub text: String,
    /// OpenAI-compatible base URL including /v1, for example
    /// https://api.openai.com/v1 or http://127.0.0.1:11434/v1.
    #[arg(long)]
    pub base_url: String,
    #[arg(long)]
    pub model: String,
    /// Name of the environment variable that holds the API key, if one is needed.
    #[arg(long)]
    pub api_key_env: Option<String>,
    /// Send to a non-loopback endpoint only for this exact shown request digest.
    #[arg(long)]
    pub approve_digest: Option<String>,
}

struct Endpoint {
    url: String,
    host: String,
    loopback: bool,
}

fn endpoint(base_url: &str) -> Result<Endpoint> {
    let url = reqwest::Url::parse(base_url.trim_end_matches('/'))
        .context("Provider base URL must be an absolute http(s) URL")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        bail!("Provider base URL must be an absolute http(s) URL");
    }
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() {
        bail!("Put the API key in an environment variable, not in the base URL");
    }
    if url.fragment().is_some() {
        bail!("Provider base URL must not contain a fragment");
    }
    let host = url.host_str().unwrap_or_default().to_owned();
    // Only literal loopback addresses count: a name such as localhost is
    // resolved at send time and could point elsewhere.
    let loopback = host
        .trim_matches(|c| c == '[' || c == ']')
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback());
    if !loopback && url.scheme() != "https" {
        let name = host.trim_end_matches('.').to_ascii_lowercase();
        if name == "localhost" || name.ends_with(".localhost") {
            bail!(
                "Only literal loopback addresses count as this PC; use http://127.0.0.1:PORT/v1 for a local server"
            );
        }
        bail!("A non-loopback provider must use https");
    }
    Ok(Endpoint {
        url: format!("{}/chat/completions", url.as_str().trim_end_matches('/')),
        host,
        loopback,
    })
}

/// The exact request body. It contains the preset table and the owner's text,
/// and nothing else from this PC.
fn request_body(model: &str, text: &str) -> Value {
    let presets: Vec<String> = PRESETS
        .iter()
        .map(|p| format!("{}: {}", p.id, p.summary))
        .collect();
    json!({
        "model": model,
        "messages": [
            {"role": "system", "content": format!(
                "Choose exactly one preset id for what the user wants this PC to do. Reply with only the id. Presets:\n{}",
                presets.join("\n")
            )},
            {"role": "user", "content": text},
        ],
    })
}

/// Covers the endpoint, the exact body and which key variable (if any) will be
/// sent, so an approval cannot be reused to attach a different credential.
fn digest(url: &str, key_env: Option<&str>, body: &Value) -> String {
    let mut hash = Sha256::new();
    hash.update(url.as_bytes());
    hash.update([0]);
    hash.update(key_env.unwrap_or_default().as_bytes());
    hash.update([0]);
    hash.update(body.to_string().as_bytes());
    format!("{:x}", hash.finalize())
}

/// Rate limits, exhausted quotas and payment-required replies.
fn is_limit(status: u16, body: &Value) -> bool {
    let error = &body["error"];
    let named = |key: &str| {
        error[key]
            .as_str()
            .is_some_and(|value| matches!(value, "insufficient_quota" | "rate_limit_exceeded"))
    };
    matches!(status, 402 | 429) || named("code") || named("type")
}

/// Only an existing preset id is accepted from the untrusted reply.
fn suggested(reply: &Value) -> Option<&'static str> {
    let content = reply["choices"][0]["message"]["content"].as_str()?;
    // Reasoning models may prepend a <think> block; only the answer counts.
    let content = match content.rfind("</think>") {
        Some(end) => &content[end + "</think>".len()..],
        None => content,
    };
    // A line that is only a code-fence marker (```, ```json, ``` text) is
    // formatting; a one-line ```sensor-node``` still carries the answer.
    let fence = |line: &str| {
        line.strip_prefix("```")
            .is_some_and(|tag| !tag.contains('`'))
    };
    let content = content
        .lines()
        .map(str::trim)
        .filter(|line| !fence(line))
        .collect::<Vec<_>>()
        .join("\n");
    let content = content.trim();
    let candidate = serde_json::from_str::<Value>(content)
        .ok()
        .and_then(|v| v["preset"].as_str().map(str::to_owned))
        .unwrap_or_else(|| {
            // Formatting only: first line, without quotes, emphasis or a period.
            content
                .lines()
                .find(|line| !line.is_empty())
                .unwrap_or_default()
                .trim_matches(|c: char| {
                    c.is_whitespace() || matches!(c, '`' | '"' | '\'' | '.' | '*' | '_')
                })
                .to_owned()
        });
    PRESETS
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(candidate.trim()))
        .map(|p| p.id)
}

async fn bounded(mut response: reqwest::Response) -> Result<Value> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > MAX_REPLY_BYTES.saturating_sub(bytes.len()) {
            bail!("Provider reply too large; use the manual preset choice");
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// `sent` records whether the owner's text reached the provider.
fn failure(code: &str, message: String, sent: bool) -> Value {
    json!({"schema_version":1,"report_type":"profile_suggestion","success":false,
        "error_code":code,"message":message,"applied":false,"sent":sent})
}

pub async fn suggest(args: &SuggestArgs) -> Result<Value> {
    suggest_with_keys(args, &|name| std::env::var(name).ok()).await
}

/// `keys` looks up the named environment variable; tests pass their own.
async fn suggest_with_keys(
    args: &SuggestArgs,
    keys: &(dyn Fn(&str) -> Option<String> + Sync),
) -> Result<Value> {
    let text = args.text.trim();
    if text.is_empty() || text.len() > MAX_TEXT_BYTES {
        bail!("Describe what you want in 1-{MAX_TEXT_BYTES} bytes");
    }
    if args.model.trim().is_empty() || args.model.len() > 256 {
        bail!("Provider model names are 1-256 bytes");
    }
    let target = endpoint(&args.base_url)?;
    let body = request_body(&args.model, text);
    let exact = digest(&target.url, args.api_key_env.as_deref(), &body);
    if !target.loopback && args.approve_digest.as_deref() != Some(exact.as_str()) {
        return Ok(json!({
            "schema_version": 1,
            "report_type": "profile_suggestion_review",
            "success": false,
            "error_code": "approval_required",
            "sent": false,
            "applied": false,
            "endpoint": target.url,
            "host": target.host,
            "request": body,
            "api_key_env": args.api_key_env,
            "request_digest": exact,
            "message": format!(
                "Nothing was sent. This exact request would go to {}. To send it, rerun the same command with --approve-digest {exact}.",
                target.host
            ),
        }));
    }
    let key = match &args.api_key_env {
        Some(name) => Some(
            keys(name)
                .filter(|value| !value.is_empty())
                .with_context(|| format!("{name} is not set; nothing was sent"))?,
        ),
        None => None,
    };
    let mut client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        // A connect-phase timeout is then a connect error: nothing was sent.
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none());
    if target.loopback {
        // Loopback skipped approval, so it must never leave this PC via a proxy.
        client = client.no_proxy();
    }
    let client = client.build()?;
    let mut request = client.post(&target.url).json(&body);
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            // Only a failed connection proves nothing left this PC; a timeout or
            // reset after connecting may follow a delivered request.
            let sent = !error.is_connect() && !error.is_builder();
            let message = if sent {
                "Provider did not answer; your text may have been delivered. Use the manual preset choice. Nothing was changed."
            } else {
                "Provider unreachable; nothing was sent. Use the manual preset choice. Nothing was changed."
            };
            return Ok(failure("provider_unavailable", message.into(), sent));
        }
    };
    let status = response.status().as_u16();
    if matches!(status, 402 | 429) {
        return Ok(failure("provider_limit", LIMIT.into(), true));
    }
    let Ok(reply) = bounded(response).await else {
        return Ok(failure(
            "provider_unavailable",
            "Provider reply unreadable; use the manual preset choice. Nothing was changed.".into(),
            true,
        ));
    };
    if is_limit(status, &reply) {
        return Ok(failure("provider_limit", LIMIT.into(), true));
    }
    if !(200..300).contains(&status) {
        return Ok(failure(
            "provider_unavailable",
            format!(
                "Provider returned HTTP {status}; use the manual preset choice. Nothing was changed."
            ),
            true,
        ));
    }
    let Some(preset) = suggested(&reply) else {
        return Ok(failure(
            "unrecognized_suggestion",
            "The provider did not name one known preset; use the manual preset choice. Nothing was changed.".into(),
            true,
        ));
    };
    let mut proposal = propose(preset)?;
    proposal["report_type"] = json!("profile_suggestion");
    proposal["suggested_by"] = json!({"host": target.host, "model": args.model});
    proposal["presets_version"] = json!(PRESETS_VERSION);
    proposal["sent"] = json!(true);
    Ok(proposal)
}

#[cfg(test)]
#[path = "profile_suggest_tests.rs"]
mod tests;
