//! Remote settings modes (docs/REMOTE-SETTINGS.md): how this eef node treats
//! a settings change asked for by another PC.
//!
//! - **Disabled** (the default): refused.
//! - **Prompt**: kept here as a request, with a notice on this PC's screen;
//!   applied only if the person at this PC accepts it (`eefn remote accept`
//!   or the eef node app), and dropped when it expires or is declined.
//! - **Always**: applied.
//!
//! The mode is set only on this PC. Always is the 0.4 switch
//! `management.allow_remote = true`, so every existing check keeps working;
//! Prompt is `management.remote_settings = "prompt"` with that switch off.
//! Every remote change applied here (Always, or accepted) is logged with
//! when and what, and shown locally.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use crate::modules::RemoteMode as Mode;

const PENDING_FILE: &str = "remote-requests.json";
const LOG_FILE: &str = "remote-changes.json";
const MAX_PENDING: usize = 16;
const MAX_LOG: usize = 200;
const MAX_SUMMARY: usize = 400;
/// A request nobody answers is dropped after this long.
pub const ANSWER_WITHIN_MS: u64 = 15 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq, clap::Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Show the mode, the requests waiting for an answer and recent remote changes.
    Show {},
    /// Set how settings changes from other nodes are handled on this PC.
    Mode {
        #[arg(value_enum)]
        mode: Mode,
    },
    /// Set whether other PCs may restart this PC, end a program here or
    /// control the mouse and keyboard: prompt (ask here first, the
    /// default), always, or disabled.
    Disruptive {
        #[arg(value_enum)]
        mode: Mode,
    },
    /// End an open mouse and keyboard control session now.
    EndInput {},
    /// Apply a waiting request from another PC.
    Accept { id: String },
    /// Drop a waiting request from another PC.
    Decline { id: String },
}

/// This PC's mode, from its config.
pub fn mode(config: &Value) -> Mode {
    if config.pointer("/management/allow_remote") == Some(&json!(true)) {
        Mode::Always
    } else if config.pointer("/management/remote_settings") == Some(&json!("prompt")) {
        Mode::Prompt
    } else {
        Mode::Disabled
    }
}

/// Write a mode into a config. Returns whether anything changed.
pub fn set_mode(config: &mut Value, mode: Mode) -> Result<bool> {
    let before = self::mode(config);
    if !config.is_object() {
        bail!("node settings must be an object")
    }
    let management = config
        .as_object_mut()
        .expect("checked")
        .entry("management")
        .or_insert_with(|| json!({}));
    let management = management
        .as_object_mut()
        .context("management settings must be an object")?;
    management.insert("allow_remote".into(), json!(mode == Mode::Always));
    if mode == Mode::Prompt {
        management.insert("remote_settings".into(), json!("prompt"));
    } else {
        management.remove("remote_settings");
    }
    Ok(before != mode)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pending {
    pub id: String,
    /// The `node.configure` action and its parameters, applied as asked.
    pub action: String,
    pub params: Value,
    pub summary: String,
    pub asked_ms: u64,
    pub expires_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

/// What an eef node tells its coordinator about a request it asked the
/// person there about: asked, accepted or declined, and how it went. The
/// coordinator only records it (node.remote_request); the answer stays at
/// that PC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub request_id: String,
    pub action: String,
    pub summary: String,
    /// "asked", "accepted", "declined".
    pub state: String,
    #[serde(default)]
    pub applied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub at_ms: u64,
}
impl Status {
    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            ["asked", "accepted", "declined"].contains(&self.state.as_str()),
            "unknown request state"
        );
        anyhow::ensure!(
            !self.request_id.is_empty()
                && self.request_id.len() <= 64
                && self.action.len() <= 64
                && self.summary.chars().count() <= 400
                && self.error.as_ref().is_none_or(|e| e.chars().count() <= 400),
            "invalid request status"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Logged {
    pub at_ms: u64,
    pub action: String,
    pub summary: String,
    /// `always`, `bypass`, `accepted` or `declined`.
    pub how: String,
    pub applied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PendingFile {
    pending: Vec<Pending>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogFile {
    changes: Vec<Logged>,
}

fn beside(config: &Path, name: &str) -> PathBuf {
    config.with_file_name(name)
}

fn read<T: Default + serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("{} is not readable", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error.into()),
    }
}

fn write<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    crate::setup::write_json(path, &serde_json::to_value(value)?)
}

static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A common request in plain words. None unless the words say all of it: the
/// person decides on this line, so nothing that was asked may be left out.
fn plain(action: &str, params: &Value) -> Option<String> {
    use crate::disruptive::{EndProgram, InputSession, RestartPc};
    let (text, reason) = match action {
        crate::disruptive::RESTART_PC => {
            let asked: RestartPc = serde_json::from_value(params.clone()).ok()?;
            let text = format!("Restart this PC, with {} seconds of warning", asked.delay_s);
            (text, asked.reason)
        }
        crate::disruptive::END_PROGRAM => {
            let asked: EndProgram = serde_json::from_value(params.clone()).ok()?;
            let name = json!(asked.name);
            (format!("End {name} (process {})", asked.pid), asked.reason)
        }
        crate::disruptive::INPUT_SESSION => {
            let asked: InputSession = serde_json::from_value(params.clone()).ok()?;
            let text = format!(
                "Use the mouse and keyboard here for {} minutes",
                asked.minutes
            );
            (text, asked.reason)
        }
        "restart" if params.as_object().is_some_and(|p| p.is_empty()) => {
            ("Restart the eef node on this PC".into(), String::new())
        }
        "busy" if *params == json!({"clear":{}}) => (
            "Let eef decide again whether this PC is in use".into(),
            String::new(),
        ),
        "busy" => {
            let set = params["set"].as_object()?;
            let known = ["mode", "reason", "expires_in_s"];
            if params.as_object()?.len() != 1
                || set.keys().any(|key| !known.contains(&key.as_str()))
                || !set.get("expires_in_s").is_none_or(Value::is_null)
            {
                return None;
            }
            let text = match set.get("mode")?.as_str()? {
                "busy" => "Keep eef's work off this PC until it is given back",
                "free" => "Count this PC as free, so eef can give it work",
                _ => return None,
            };
            let reason = match set.get("reason") {
                None | Some(Value::Null) => "",
                Some(reason) => reason.as_str()?,
            };
            (text.into(), reason.into())
        }
        _ => return None,
    };
    Some(if reason.is_empty() {
        text
    } else {
        format!("{text}. Reason given: {}", json!(reason))
    })
}

/// One line saying what is asked, for the notice and the log.
pub fn summary(action: &str, params: &Value) -> String {
    let asked = plain(action, params).unwrap_or_else(|| format!("{action} {params}"));
    // Characters that change the reading direction could reorder the line
    // someone is about to approve, so they are shown as codes.
    let mut text = String::with_capacity(asked.len());
    for c in asked.chars() {
        match c {
            '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => text.extend(c.escape_unicode()),
            _ => text.push(c),
        }
    }
    if text.len() > MAX_SUMMARY {
        let mut end = MAX_SUMMARY;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('…');
    }
    text
}

/// Whether a remote attempt was turned away only because this PC does not
/// allow remote changes (as opposed to a bad request): such an attempt
/// becomes a request for the person at this PC in Prompt mode.
pub fn refused_for_permission(result: &Result<Value>) -> bool {
    match result {
        Ok(value) => value["error_code"] == "approval_required" || value["prompt_required"] == true,
        Err(error) => {
            let text = error.to_string().to_ascii_lowercase();
            [
                "approval required",
                "management approval",
                "consent required",
                "not allowed remote",
                "changes are disabled",
            ]
            .iter()
            .any(|needle| text.contains(needle))
        }
    }
}

/// Keep a request for the person at this PC. An identical request still
/// waiting is reused rather than asked twice.
pub fn queue(config: &Path, action: &str, params: &Value, now_ms: u64) -> Result<(Pending, bool)> {
    let _guard = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let path = beside(config, PENDING_FILE);
    let mut file: PendingFile = read(&path)?;
    file.pending.retain(|p| p.expires_ms > now_ms);
    if let Some(existing) = file
        .pending
        .iter()
        .find(|p| p.action == action && &p.params == params)
    {
        return Ok((existing.clone(), false));
    }
    if file.pending.len() >= MAX_PENDING {
        bail!("this PC already has {MAX_PENDING} remote requests waiting for an answer")
    }
    let pending = Pending {
        id: uuid::Uuid::new_v4().to_string(),
        action: action.into(),
        params: params.clone(),
        summary: summary(action, params),
        asked_ms: now_ms,
        expires_ms: now_ms + ANSWER_WITHIN_MS,
        notice: None,
    };
    file.pending.push(pending.clone());
    write(&path, &file)?;
    Ok((pending, true))
}

/// Record which notice asks about a request.
pub fn set_notice(config: &Path, id: &str, notice: &str) -> Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let path = beside(config, PENDING_FILE);
    let mut file: PendingFile = read(&path)?;
    if let Some(pending) = file.pending.iter_mut().find(|p| p.id == id) {
        pending.notice = Some(notice.into());
        write(&path, &file)?;
    }
    Ok(())
}

/// The requests still waiting.
pub fn waiting(config: &Path, now_ms: u64) -> Result<Vec<Pending>> {
    let _guard = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut file: PendingFile = read(&beside(config, PENDING_FILE))?;
    file.pending.retain(|p| p.expires_ms > now_ms);
    Ok(file.pending)
}

/// Remove a waiting request (by its id or its notice's id) and return it.
pub fn take(config: &Path, id: &str, now_ms: u64) -> Result<Pending> {
    let _guard = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let path = beside(config, PENDING_FILE);
    let mut file: PendingFile = read(&path)?;
    file.pending.retain(|p| p.expires_ms > now_ms);
    let index = file
        .pending
        .iter()
        .position(|p| p.id == id || p.notice.as_deref() == Some(id))
        .with_context(|| format!("no remote request {id} is waiting (it may have expired)"))?;
    let pending = file.pending.remove(index);
    write(&path, &file)?;
    Ok(pending)
}

/// Whether a notice asks about a waiting request.
pub fn is_request_notice(config: &Path, notice: &str, now_ms: u64) -> bool {
    waiting(config, now_ms)
        .is_ok_and(|pending| pending.iter().any(|p| p.notice.as_deref() == Some(notice)))
}

/// Add a remote change to the log: applied, failed or declined here.
pub fn log(config: &Path, entry: Logged) -> Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let path = beside(config, LOG_FILE);
    let mut file: LogFile = read(&path)?;
    file.changes.push(entry);
    let extra = file.changes.len().saturating_sub(MAX_LOG);
    file.changes.drain(..extra);
    write(&path, &file)
}

/// The logged remote changes, newest first.
pub fn history(config: &Path) -> Result<Vec<Logged>> {
    let _guard = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    let mut file: LogFile = read(&beside(config, LOG_FILE))?;
    file.changes.reverse();
    Ok(file.changes)
}

/// Whether a remote result changed something worth logging: it says so,
/// or the request was not a read (`{"show":{}}`, `{"list":{}}`, none).
pub fn changed(params: &Value, value: &Value) -> bool {
    if value["success"] == false || value["changed"] == false {
        return false;
    }
    let says = ["changed", "applied", "saved", "started", "requested"]
        .iter()
        .any(|key| value[*key] == true);
    let read = match params.as_object() {
        None => true,
        Some(object) => {
            object.is_empty()
                || (object.len() == 1
                    && object.keys().all(|k| {
                        ["show", "list", "status", "available", "apis", "history"]
                            .contains(&k.as_str())
                    }))
        }
    };
    says || !read
}

/// The coordinator telling the owner's PC that another PC was asked
/// something (`node.configure` `owner_alert`). The text is composed here
/// from these fields; it names no file and asks nothing of this PC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerAlert {
    /// The eef node that was asked.
    pub node_id: String,
    pub request_id: String,
    pub summary: String,
}

impl OwnerAlert {
    pub fn validate(&self) -> Result<()> {
        let line = |text: &str, max: usize| {
            !text.is_empty() && text.chars().count() <= max && !text.chars().any(char::is_control)
        };
        if !line(&self.node_id, 128) || !line(&self.request_id, 64) || !line(&self.summary, 400) {
            bail!("invalid owner alert")
        }
        Ok(())
    }

    /// The notice shown on the owner's PC.
    pub fn notice(&self) -> crate::notifications::Action {
        let name: String = self.node_id.chars().take(24).collect();
        crate::notifications::Action::Send {
            title: format!("{name} was asked to allow something"),
            body: Some(format!(
                "{}\n\nIt happens only if the person at that PC accepts (request {}).",
                self.summary, self.request_id
            )),
            needs_response: false,
            remind_every: None,
            max_reminders: None,
            sound: None,
            media: None,
        }
    }
}

/// Changes no prompt may carry: they would widen what other PCs may do.
pub fn never_by_prompt(action: &str, params: &Value) -> bool {
    use crate::permission_commands::{Feature, PermissionCommand, PermissionRequest};
    // Repair consent is given only on this PC (docs/REMOTE-SETTINGS.md).
    if action == "repair_setup_policy" {
        return true;
    }
    action == "permission_command"
        && serde_json::from_value::<PermissionRequest>(params.clone()).is_ok_and(|request| {
            matches!(
                request.command,
                PermissionCommand::Set {
                    feature: Feature::RemoteManagement | Feature::RemoteRepairSetupPolicy,
                    ..
                }
            )
        })
}

pub fn report(config_value: &Value, config: &Path, now_ms: u64) -> Result<Value> {
    Ok(json!({"schema_version":1,"report_type":"remote_settings",
        "mode":mode(config_value),"disruptive_mode":crate::disruptive::mode(config_value),
        "input_control_until_ms":crate::disruptive::input_session_until(config, now_ms),
        "waiting":waiting(config, now_ms)?,
        "recent_changes":history(config)?.into_iter().take(50).collect::<Vec<_>>(),
        "note":"Set only on this PC. Disabled refuses settings changes from other nodes, Prompt asks here first, Always applies them and logs them here."}))
}

#[cfg(test)]
mod tests {
    #[test]
    fn owner_alerts_are_one_line_fields_and_ask_nothing() {
        let alert = OwnerAlert {
            node_id: "pc-games".into(),
            request_id: "r1".into(),
            summary: "restart this PC in 60 s".into(),
        };
        alert.validate().unwrap();
        match alert.notice() {
            crate::notifications::Action::Send {
                title,
                needs_response,
                media,
                ..
            } => {
                assert!(title.contains("pc-games"));
                assert!(!needs_response);
                assert!(media.is_none());
            }
            _ => panic!("an owner alert is a notice"),
        }
        for bad in [
            OwnerAlert {
                summary: String::new(),
                ..alert.clone()
            },
            OwnerAlert {
                summary: "a\nb".into(),
                ..alert.clone()
            },
            OwnerAlert {
                request_id: "x".repeat(65),
                ..alert.clone()
            },
        ] {
            assert!(bad.validate().is_err());
        }
        assert!(
            serde_json::from_value::<OwnerAlert>(
                json!({"node_id":"a","request_id":"b","summary":"c","media":"C:/x.png"})
            )
            .is_err()
        );
    }

    #[test]
    fn request_statuses_are_checked() {
        let status = Status {
            request_id: "r1".into(),
            action: "restart_pc".into(),
            summary: "restart this PC in 60 s".into(),
            state: "accepted".into(),
            applied: true,
            error: None,
            at_ms: 1,
        };
        status.validate().unwrap();
        let mut odd = status.clone();
        odd.state = "approved_by_coordinator".into();
        assert!(odd.validate().is_err());
    }

    use super::*;

    #[test]
    fn reading_direction_marks_are_shown_as_codes() {
        let said = summary("restart_pc", &json!({"reason":"a\u{202e}b\u{2069}"}));
        assert!(said.ends_with(r#""a\u{202e}b\u{2069}""#), "{said}");
        let raw = summary("other", &json!({"x":"\u{2066}y"}));
        assert_eq!(raw, r#"other {"x":"\u{2066}y"}"#);
    }

    #[test]
    fn common_requests_read_as_words() {
        for (action, params, words) in [
            (
                "restart_pc",
                json!({"delay_s":60,"reason":"updates"}),
                r#"Restart this PC, with 60 seconds of warning. Reason given: "updates""#,
            ),
            (
                "end_program",
                json!({"pid":42,"name":"game.exe"}),
                r#"End "game.exe" (process 42)"#,
            ),
            (
                "input_control_session",
                json!({"minutes":5}),
                "Use the mouse and keyboard here for 5 minutes",
            ),
            ("restart", json!({}), "Restart the eef node on this PC"),
            (
                "busy",
                json!({"set":{"mode":"busy","reason":"a\nb","expires_in_s":null}}),
                r#"Keep eef's work off this PC until it is given back. Reason given: "a\nb""#,
            ),
            (
                "busy",
                json!({"clear":{}}),
                "Let eef decide again whether this PC is in use",
            ),
        ] {
            assert_eq!(summary(action, &params), words);
        }
        // Anything the words would leave out is shown as it was sent.
        for (action, params) in [
            ("restart", json!({"later":true})),
            ("restart_pc", json!({"delay_s":60,"extra":1})),
            ("busy", json!({"set":{"mode":"busy","expires_in_s":60}})),
            ("busy", json!({"set":{"mode":"busy"},"clear":{}})),
            ("notification_settings", json!({"volume":10})),
        ] {
            assert_eq!(summary(action, &params), format!("{action} {params}"));
        }
    }

    #[test]
    fn modes_read_and_write_the_existing_switch() {
        let mut config = json!({"node_id":"n"});
        assert_eq!(mode(&config), Mode::Disabled);
        assert!(set_mode(&mut config, Mode::Prompt).unwrap());
        assert_eq!(config["management"]["allow_remote"], false);
        assert_eq!(mode(&config), Mode::Prompt);
        assert!(set_mode(&mut config, Mode::Always).unwrap());
        assert_eq!(config["management"]["allow_remote"], true);
        assert!(config["management"].get("remote_settings").is_none());
        assert!(!set_mode(&mut config, Mode::Always).unwrap());
        assert!(set_mode(&mut config, Mode::Disabled).unwrap());
        assert_eq!(mode(&config), Mode::Disabled);
        // The 0.4 switch alone still means Always.
        assert_eq!(
            mode(&json!({"management":{"allow_remote":true,"remote_settings":"prompt"}})),
            Mode::Always
        );
    }

    #[test]
    fn requests_wait_once_expire_and_are_taken_by_id_or_notice() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let params = json!({"command":{"set":{"feature":"camera"}}});
        let (first, new) = queue(&config, "permission_command", &params, 1_000).unwrap();
        assert!(new);
        let (again, new) = queue(&config, "permission_command", &params, 2_000).unwrap();
        assert!(!new);
        assert_eq!(again.id, first.id);
        set_notice(&config, &first.id, "notice-1").unwrap();
        assert!(is_request_notice(&config, "notice-1", 3_000));
        assert_eq!(take(&config, "notice-1", 3_000).unwrap().id, first.id);
        assert!(take(&config, &first.id, 3_000).is_err());
        queue(&config, "relay_command", &json!({}), 1_000).unwrap();
        assert!(
            waiting(&config, 1_000 + ANSWER_WITHIN_MS)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn the_log_is_bounded_and_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        for at_ms in 0..(MAX_LOG as u64 + 5) {
            log(
                &config,
                Logged {
                    at_ms,
                    action: "busy".into(),
                    summary: "busy".into(),
                    how: "always".into(),
                    applied: true,
                    error: None,
                },
            )
            .unwrap();
        }
        let history = history(&config).unwrap();
        assert_eq!(history.len(), MAX_LOG);
        assert_eq!(history[0].at_ms, MAX_LOG as u64 + 4);
    }

    #[test]
    fn only_permission_refusals_become_requests() {
        assert!(refused_for_permission(&Err(anyhow::anyhow!(
            "Current local owner approval required for remote relay configuration"
        ))));
        assert!(refused_for_permission(&Err(anyhow::anyhow!(
            "remote settings changes are disabled on this eef node; the owner can allow them locally"
        ))));
        assert!(refused_for_permission(&Ok(
            json!({"error_code":"approval_required"})
        )));
        assert!(!refused_for_permission(&Err(anyhow::anyhow!(
            "unknown module x"
        ))));
        assert!(!refused_for_permission(&Ok(json!({"changed":false}))));
        assert!(never_by_prompt(
            "permission_command",
            &json!({"schema_version":1,"expected_node_id":"node-a",
                "expected_runtime_id":"6f1f8c1e-0000-4000-8000-000000000001",
                "command":{"operation":"set","feature":"remote_management","enabled":true,
                "expected_digest":"x"}})
        ));
        assert!(!never_by_prompt(
            "permission_command",
            &json!({"schema_version":1,"expected_node_id":"node-a",
                "expected_runtime_id":"6f1f8c1e-0000-4000-8000-000000000001",
                "command":{"operation":"set","feature":"camera","enabled":true,
                "expected_digest":"x"}})
        ));
    }
}
