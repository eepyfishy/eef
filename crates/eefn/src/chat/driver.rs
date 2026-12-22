//! Carries node chat between this PC's store and the coordinator while the
//! eef node runs, and answers the owner's chat commands.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use super::state::{Chat, Command, Refused};
use super::{DROP, SEND, SYNC, SendReply, Shown, SyncReply, SyncRequest};
use crate::NodeService;
use crate::notifications::now_ms;
use crate::submission::SubmissionFailure;

/// How often to ask without being woken, in case a wake was lost.
const EVERY: Duration = Duration::from_secs(60);
/// How soon a module change (chat turned on or off) is noticed.
const CHECK: Duration = Duration::from_secs(5);
/// Chat notices whose text can still be filled in.
const MAX_NOTICES: usize = 64;
const HIDDEN: &str = "New message";

#[derive(Default)]
pub struct Driver {
    wake: tokio::sync::Notify,
    chat: Mutex<Option<Chat>>,
    /// Why messages do not flow now, for the page.
    problem: Mutex<Option<&'static str>>,
    /// Notice id to message id. The text itself is read only when shown.
    notices: Mutex<BTreeMap<String, String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// The coordinator this PC is paired with by its own credential: its
/// certificate's fingerprint. None with the shared network key.
fn network(service: &NodeService) -> Option<String> {
    let config = service.read_config().ok()?;
    (config["auth_mode"] == "node_credential").then_some(())?;
    crate::tls::certificate_fingerprint(config["coordinator_certificate"].as_str()?).ok()
}

impl Driver {
    /// Something may have changed at the coordinator or here.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Use the open store, opening it first when chat is on.
    fn with<T>(&self, service: &NodeService, use_it: impl FnOnce(&Chat) -> Result<T>) -> Result<T> {
        let network = network(service);
        let mut slot = lock(&self.chat);
        if slot.is_none() {
            *slot = Some(Chat::open(
                &service.config_path,
                &service.node_id,
                network.clone(),
                now_ms(),
            )?);
        }
        let chat = slot.as_mut().context("chat is not open")?;
        chat.set_network(network)?;
        use_it(chat)
    }

    /// One owner command on this PC.
    pub async fn execute(&self, service: &NodeService, command: Command) -> Result<Value> {
        if !super::enabled(&service.config_path) {
            if matches!(command, Command::State {}) {
                return Ok(json!({"schema_version":2,"available":true,"enabled":false,
                    "node_id":service.node_id,
                    "note":"Chat is off on this PC; its owner can run eefn modules enable eef.chat"}));
            }
            return Err(Refused {
                code: "off",
                text: "chat is off on this PC; its owner can run eefn modules enable eef.chat",
            }
            .into());
        }
        if matches!(command, Command::Reset {}) {
            let mut slot = lock(&self.chat);
            *slot = None;
            let moved = super::store::reset(&service.config_path)?;
            drop(slot);
            self.wake();
            return Ok(json!({"schema_version":2,"success":true,"moved_aside":moved}));
        }
        let (mut value, changed) = self.with(service, |chat| chat.execute(&command, now_ms()))?;
        if matches!(command, Command::State {}) {
            value["problem"] = json!(*lock(&self.problem));
        }
        if let Command::Delete { message } = &command {
            // Whatever still waits at the coordinator goes at once.
            let _ = service
                .submissions
                .request(DROP, json!({"id":message}))
                .await;
        }
        if changed {
            self.wake();
        }
        Ok(value)
    }

    /// Runs as long as the eef node does.
    pub async fn run(&self, service: &NodeService) {
        let mut published = false;
        let mut next = tokio::time::Instant::now();
        loop {
            tokio::select! {
                _ = self.wake.notified() => next = tokio::time::Instant::now(),
                _ = tokio::time::sleep(CHECK) => {}
            }
            if !super::enabled(&service.config_path) {
                if published {
                    // Withdraw this PC's card: nothing more is sealed to it.
                    published = service
                        .submissions
                        .request(SYNC, json!(SyncRequest::default()))
                        .await
                        .is_err();
                }
                *lock(&self.chat) = None;
                *lock(&self.problem) = None;
                continue;
            }
            if published && tokio::time::Instant::now() < next {
                continue;
            }
            next = tokio::time::Instant::now() + EVERY;
            let result = self.exchange(service).await;
            published |= result.is_ok();
            *lock(&self.problem) = match &result {
                Ok(()) => None,
                Err(error) => {
                    tracing::debug!(%error, "chat did not reach the coordinator");
                    Some(match error.downcast_ref::<Refused>() {
                        Some(refused) => refused.code,
                        None if matches!(
                            error.downcast_ref(),
                            Some(SubmissionFailure::Rejected(_))
                        ) =>
                        {
                            "needs_update"
                        }
                        None if super::store::is_trouble(error) => "storage",
                        None => "offline",
                    })
                }
            };
        }
    }

    /// Everything there is to fetch and send now.
    async fn exchange(&self, service: &NodeService) -> Result<()> {
        self.with(service, |chat| chat.maintain(now_ms()))?;
        let mut received = vec![];
        // Bounded: a coordinator that always says "more" gets no endless loop.
        for _ in 0..64 {
            let (card, ask) = self.with(service, |chat| Ok((chat.card()?, chat.open_ids()?)))?;
            let request = SyncRequest {
                card: Some(card),
                received: std::mem::take(&mut received),
                ask: ask.clone(),
            };
            let confirmed = !request.received.is_empty();
            let reply = service.submissions.request(SYNC, json!(request)).await?;
            let reply: SyncReply = serde_json::from_value(reply)
                .map_err(|_| anyhow::anyhow!("the coordinator's chat answer is malformed"))?;
            let more = reply.more;
            let (shown, stored, trouble) =
                self.with(service, |chat| chat.synced(&ask, reply, now_ms()))?;
            received = stored;
            for item in shown {
                self.show(service, item);
            }
            if let Some(error) = trouble {
                return Err(error);
            }
            let sent = self.send(service).await?;
            // One more round confirms what was just stored.
            if !more && received.is_empty() && (confirmed || !sent) {
                break;
            }
        }
        Ok(())
    }

    async fn send(&self, service: &NodeService) -> Result<bool> {
        let envelopes = self.with(service, |chat| chat.outgoing(now_ms()))?;
        let any = !envelopes.is_empty();
        for envelope in envelopes {
            match service.submissions.request(SEND, json!(envelope)).await {
                Ok(reply) => {
                    let reply: SendReply = serde_json::from_value(reply)
                        .map_err(|_| anyhow::anyhow!("the coordinator's answer is malformed"))?;
                    self.with(service, |chat| chat.sent(&envelope.id, &reply))?;
                }
                // A known refusal is final. Anything else is tried again with
                // the same id, which the coordinator takes once.
                Err(error)
                    if matches!(
                        error.downcast_ref(),
                        Some(SubmissionFailure::Rejected(reason)) if !reason.contains("too many")
                    ) =>
                {
                    self.with(service, |chat| chat.refused(&envelope.id))?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(any)
    }

    /// Queue a notice that names the sender only. `fill` adds the text when
    /// this PC's own overlay asks for it.
    fn show(&self, service: &NodeService, item: Shown) {
        let action = crate::notifications::Action::Send {
            title: item.title,
            body: Some(HIDDEN.into()),
            needs_response: false,
            remind_every: None,
            max_reminders: None,
            sound: None,
            media: None,
        };
        match crate::notifications::execute(
            &service.config_path,
            &action,
            "chat",
            crate::modules::Origin::Local,
        ) {
            Ok(report) => {
                let mut notices = lock(&self.notices);
                if let (true, Some(id)) = (item.with_text, report["notice"]["id"].as_str())
                    && notices.len() < MAX_NOTICES
                {
                    notices.insert(id.into(), item.message);
                }
            }
            Err(error) => tracing::warn!(%error, "chat notice not shown"),
        }
    }

    /// Put the text into chat notices about to be drawn by eef's own overlay,
    /// marked so that it keeps them out of screen captures.
    pub fn fill(&self, service: &NodeService, delivery: &mut Value) {
        let Some(notices) = delivery["notices"].as_array_mut() else {
            return;
        };
        for notice in notices.iter_mut().filter(|n| n["sender"] == "chat") {
            let id = notice["id"].as_str().unwrap_or_default().to_owned();
            let Some(message) = lock(&self.notices).get(&id).cloned() else {
                continue;
            };
            let text = self.with(service, |chat| chat.text(&message)).ok();
            notice["body"] = json!(match text.flatten() {
                Some(text) => notice_body(&text),
                None => "The message was deleted.".into(),
            });
            notice["private"] = json!(true);
        }
    }

    pub fn notice_shown(&self, id: &str) {
        lock(&self.notices).remove(id);
    }
}

/// Refuse a caller on this PC that is not the same Windows user, or that is
/// this eef node itself (a job's HTTP request must not read chat).
pub fn check_caller(peer: std::net::SocketAddr, port: u16) -> Result<()> {
    let caller = crate::local_peer::connected(peer, port)
        .context("chat could not check which program is asking")?;
    ensure!(
        caller.same_user,
        "chat answers only the Windows account it belongs to"
    );
    if caller.this_process && !cfg!(test) {
        bail!("chat does not answer requests made by the eef node itself")
    }
    Ok(())
}

/// Hand a command to the eef node at `address` on this PC, after checking
/// that the program there belongs to this Windows account.
pub async fn ask(address: std::net::SocketAddr, command: &Command) -> Result<Value> {
    ensure!(
        address.ip().is_loopback()
            && crate::local_peer::listening(address).is_some_and(|program| program.same_user),
        "this PC's eef node is not running for this Windows account"
    );
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(format!("http://{address}{}", super::COMMAND_PATH))
        .timeout(Duration::from_secs(130))
        .json(command)
        .send()
        .await?;
    let ok = response.status().is_success();
    let value = crate::model_manager::bounded_json(response).await?;
    if !ok && value["code"].is_null() {
        bail!(
            "{}",
            value["error"].as_str().unwrap_or("the chat command failed")
        )
    }
    Ok(value)
}

/// The text, cut to fit a notice, and where to reply.
fn notice_body(text: &str) -> String {
    const HINT: &str = "\n\nReply: eef tray menu, Chat";
    const ROOM: usize = 3900;
    let mut body = String::new();
    for c in text.chars() {
        if body.len() + c.len_utf8() > ROOM {
            body.push('…');
            break;
        }
        body.push(c);
    }
    body + HINT
}
