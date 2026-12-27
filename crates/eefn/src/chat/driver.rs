//! Carries node chat between this PC's store and the coordinator while the
//! eef node runs, and answers the owner's chat commands.
use anyhow::{Context, Result, bail, ensure};
use futures_util::{
    StreamExt,
    stream::{FuturesOrdered, FuturesUnordered},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use super::files::{Incoming, Saving};
use super::state::{Chat, Command, Group, Progress, Refused};
use super::{DROP, FETCH, Fetched, PIECE, Piece, SEND, SYNC, SendReply, Shown, SyncReply};
use super::{SyncRequest, Want};
use crate::NodeService;
use crate::notifications::now_ms;
use crate::submission::SubmissionFailure;

/// How often to ask without being woken, in case a wake was lost.
const EVERY: Duration = Duration::from_secs(60);
/// How soon a module change (chat turned on or off) is noticed.
const CHECK: Duration = Duration::from_secs(5);
/// Failures in a row after which `EVERY` is soon enough to try again.
const QUICK_TRIES: u32 = 5;
/// Chat notices whose text can still be filled in.
const MAX_NOTICES: usize = 64;
const HIDDEN: &str = "New message";
/// Work on files done at once, and requests of others kept waiting.
const MAX_FILE_JOBS: usize = 16;
const MAX_WANTS: usize = 32;
/// Pieces of one download asked for at once, so that a long way to the sender
/// does not make it slow.
const PIECES_TOGETHER: usize = 4;
/// How long before a file's sender is tried again.
const TRY_AGAIN: Duration = Duration::from_secs(10);

enum FileJob {
    /// Another PC asks for a piece.
    Give(Want),
    /// Download the file of this message, as the download with this number.
    Save(String, u64),
}

#[derive(Default)]
pub struct Driver {
    wake: tokio::sync::Notify,
    chat: Mutex<Option<Chat>>,
    /// Why messages do not flow now, for the page.
    problem: Mutex<Option<&'static str>>,
    /// Notice id to message id. The text itself is read only when shown.
    notices: Mutex<BTreeMap<String, String>>,
    file_jobs: Mutex<VecDeque<FileJob>>,
    more_files: tokio::sync::Notify,
    /// Goes up when a module's group may have something new.
    news: tokio::sync::watch::Sender<u64>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// The coordinator this PC is paired with by its own credential: its
/// certificate's fingerprint. None with the shared network key.
pub(crate) fn network(service: &NodeService) -> Option<String> {
    let config = service.read_config().ok()?;
    (config["auth_mode"] == "node_credential").then_some(())?;
    crate::tls::certificate_fingerprint(config["coordinator_certificate"].as_str()?).ok()
}

/// Submit to the main coordinator. Chat belongs to its network: a backup knows
/// neither the people nor what still waits there, so meanwhile this counts as
/// not connected and everything is sent once the main is back.
pub(crate) async fn submit(service: &NodeService, kind: &str, payload: Value) -> Result<Value> {
    if lock(&service.live)["connection"]["backup"] == true {
        let text = "this waits for the main coordinator";
        return Err(SubmissionFailure::NotSent(text.into()).into());
    }
    service.submissions.request(kind, payload).await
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
            let _ = submit(service, DROP, json!({"id":message})).await;
        }
        if let Command::FileSave { message } = command
            && let Some(download) = self.with(service, |chat| Ok(chat.saving(&message)))?
        {
            lock(&self.file_jobs).push_back(FileJob::Save(message, download));
            self.more_files.notify_one();
        }
        if changed {
            self.wake();
        }
        Ok(value)
    }

    /// One call of a module about its groups. Its line to eefn has checked
    /// that the person here lets it have some.
    pub(crate) fn group(&self, service: &NodeService, module: &str, ask: Group) -> Result<Value> {
        ensure!(
            super::enabled(&service.config_path),
            "groups need chat, which is off on this PC"
        );
        let (value, changed) = self.with(service, |chat| chat.group(module, ask, now_ms()))?;
        if changed {
            self.wake();
            self.news.send_modify(|n| *n += 1);
        }
        Ok(value)
    }

    pub(crate) fn news(&self) -> tokio::sync::watch::Receiver<u64> {
        self.news.subscribe()
    }

    /// Runs as long as the eef node does.
    pub async fn run(&self, service: &NodeService) {
        tokio::join!(self.messages(service), self.files(service));
    }

    async fn messages(&self, service: &NodeService) {
        // Whether the coordinator may have this PC's card. An earlier run may
        // have left it there, and chat may have been turned off since.
        let mut published = super::used(&service.config_path);
        let mut joined = false;
        let mut failures = 0;
        let mut at = network(service);
        let again = |failures| if failures < QUICK_TRIES { CHECK } else { EVERY };
        let mut next = tokio::time::Instant::now();
        loop {
            tokio::select! {
                _ = self.wake.notified() => next = tokio::time::Instant::now(),
                _ = tokio::time::sleep(CHECK) => {}
            }
            if !super::enabled(&service.config_path) {
                if joined {
                    // Just turned off: this cannot wait for the next try.
                    joined = false;
                    failures = 0;
                    next = tokio::time::Instant::now();
                }
                if published && tokio::time::Instant::now() >= next {
                    // Withdraw this PC's card: nothing more is sealed to it.
                    let withdraw = json!(SyncRequest::default());
                    published = match submit(service, SYNC, withdraw).await {
                        Ok(_) => false,
                        // Not connected costs nothing to try again.
                        Err(error)
                            if matches!(
                                error.downcast_ref(),
                                Some(SubmissionFailure::NotSent(_))
                            ) =>
                        {
                            true
                        }
                        Err(_) => {
                            failures += 1;
                            next = tokio::time::Instant::now() + again(failures);
                            true
                        }
                    };
                }
                *lock(&self.chat) = None;
                *lock(&self.problem) = None;
                continue;
            }
            // Another coordinator, or the same one with new keys: the people
            // there have no card of this PC yet, and it has none of theirs.
            let here = network(service);
            if here != at {
                (at, joined, failures) = (here, false, 0);
            }
            if joined && tokio::time::Instant::now() < next {
                continue;
            }
            // Even one that fails may have handed over the card.
            published = true;
            let result = self.exchange(service).await;
            joined |= result.is_ok();
            failures = if result.is_ok() { 0 } else { failures + 1 };
            let wait = if failures == 0 {
                EVERY
            } else {
                again(failures)
            };
            next = tokio::time::Instant::now() + wait;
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
            let reply = submit(service, SYNC, json!(request)).await?;
            let reply: SyncReply = serde_json::from_value(reply)
                .map_err(|_| anyhow::anyhow!("the coordinator's chat answer is malformed"))?;
            let more = reply.more;
            let (shown, stored, trouble) =
                self.with(service, |chat| chat.synced(&ask, reply, now_ms()))?;
            received = stored;
            if !received.is_empty() {
                self.news.send_modify(|n| *n += 1);
            }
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
            match submit(service, SEND, json!(envelope)).await {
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

    // ---- Files

    /// The coordinator says that another PC wants a piece of a file.
    pub fn want(&self, want: Want) {
        let mut jobs = lock(&self.file_jobs);
        // Whoever gets no answer asks again.
        if jobs.len() < MAX_WANTS {
            jobs.push_back(FileJob::Give(want));
            self.more_files.notify_one();
        }
    }

    async fn files(&self, service: &NodeService) {
        let mut running = FuturesUnordered::new();
        loop {
            while running.len() < MAX_FILE_JOBS
                && let Some(job) = self.next_file_job()
            {
                running.push(self.file_job(service, job));
            }
            tokio::select! {
                _ = self.more_files.notified() => {}
                Some(()) = running.next(), if !running.is_empty() => {}
            }
        }
    }

    fn next_file_job(&self) -> Option<FileJob> {
        lock(&self.file_jobs).pop_front()
    }

    async fn file_job(&self, service: &NodeService, job: FileJob) {
        match job {
            FileJob::Give(want) => {
                if let Err(error) = self.give(service, want).await {
                    tracing::debug!(%error, "a piece of a chat file was not sent");
                }
            }
            FileJob::Save(message, download) => {
                let error = match self.save(service, &message, download).await {
                    Ok(()) => return,
                    Err(error) => error.to_string(),
                };
                let failed = Progress {
                    state: "failed",
                    received: 0,
                    error: Some(error),
                    download,
                };
                let _ = self.with_chat_on(service, |chat| chat.progressed(&message, failed));
            }
        }
    }

    /// `with`, but never opens the store of a chat that was turned off.
    fn with_chat_on<T>(
        &self,
        service: &NodeService,
        use_it: impl FnOnce(&Chat) -> Result<T>,
    ) -> Result<T> {
        ensure!(super::enabled(&service.config_path), "chat was turned off");
        self.with(service, use_it)
    }

    async fn give(&self, service: &NodeService, want: Want) -> Result<()> {
        let data = self
            .with_chat_on(service, |chat| {
                chat.piece(&want.node, &want.file, want.piece, now_ms())
            })?
            .map(|sealed| super::keys::text(&sealed));
        let piece = json!(Piece { want, data });
        self.ask_coordinator(service, PIECE, piece).await.map(drop)
    }

    /// Pieces of files can fill the queue to the coordinator for a moment.
    async fn ask_coordinator(
        &self,
        service: &NodeService,
        kind: &str,
        payload: Value,
    ) -> Result<Value> {
        let mut tries = 0;
        loop {
            let result = submit(service, kind, payload.clone()).await;
            match &result {
                Err(error)
                    if tries < 20
                        && matches!(error.downcast_ref(), Some(SubmissionFailure::NotSent(_))) =>
                {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                _ => return result,
            }
        }
    }

    async fn fetch(&self, service: &NodeService, want: Want) -> Result<Fetched> {
        match self.ask_coordinator(service, FETCH, json!(want)).await {
            Ok(reply) => {
                serde_json::from_value(reply).context("the coordinator's answer is malformed")
            }
            Err(error) => match error.downcast_ref() {
                Some(SubmissionFailure::Rejected(reason)) => {
                    bail!("the coordinator refused: {reason}")
                }
                _ => Ok(Fetched::Offline),
            },
        }
    }

    /// Fetch, check and store one file. Ends quietly when it was cancelled.
    async fn save(&self, service: &NodeService, message: &str, number: u64) -> Result<()> {
        let look = || {
            self.with_chat_on(service, |chat| {
                Ok(if chat.saving(message) == Some(number) {
                    Some(chat.download(message, now_ms())?)
                } else {
                    None
                })
            })
        };
        let Some(download) = look()? else {
            return Ok(());
        };
        let info = &download.info;
        let mut saving = Saving::start(&download.folder, info)?;
        self.with_chat_on(service, |chat| chat.part_started(saving.part()))?;
        let mut told: Option<tokio::time::Instant> = None;
        // Asked for together, written in order.
        let mut pieces = FuturesOrdered::new();
        let (mut asked, mut together) = (0, 1);
        let mut waiting = false;
        while saving.next < info.pieces() {
            // Deleted, cancelled, turned off or too old: checked every time.
            if look()?.is_none() {
                return Ok(());
            }
            while pieces.len() < together && asked < info.pieces() {
                let want = Want {
                    node: download.from.clone(),
                    file: info.id.clone(),
                    piece: asked,
                };
                pieces.push_back(self.fetch(service, want));
                asked += 1;
            }
            let Some(reply) = pieces.next().await else {
                break;
            };
            let was_waiting = waiting;
            waiting = false;
            match reply? {
                Fetched::Piece { data } => {
                    saving.write(&super::keys::bytes(&data)?)?;
                    together = (together + 1).min(PIECES_TOGETHER);
                }
                Fetched::Gone => bail!("its sender no longer offers the file"),
                Fetched::Offline => {
                    // Perhaps the connection is too slow for several at once.
                    waiting = true;
                    pieces = FuturesOrdered::new();
                    (asked, together) = (saving.next, 1);
                }
            }
            if waiting != was_waiting
                || told.is_none_or(|told| told.elapsed() >= Duration::from_secs(1))
            {
                told = Some(tokio::time::Instant::now());
                let now = Progress {
                    state: if waiting { "waiting" } else { "saving" },
                    received: saving.received(),
                    error: None,
                    download: number,
                };
                self.with_chat_on(service, |chat| chat.progressed(message, now))?;
            }
            if waiting {
                // Look often enough that a cancel takes effect soon.
                for _ in 0..TRY_AGAIN.as_secs() {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    if look()?.is_none() {
                        return Ok(());
                    }
                }
            }
        }
        if look()?.is_none() {
            return Ok(());
        }
        // Writing out a large file may take long; messages go on meanwhile.
        let path = tokio::task::spawn_blocking(move || saving.finish()).await??;
        self.with_chat_on(service, |chat| chat.saved(message, &path))
    }

    /// Start taking in a file of this many bytes from this PC's person.
    pub fn upload(&self, service: &NodeService, bytes: u64) -> Result<Incoming> {
        self.with_chat_on(service, |chat| chat.kept())?.start(bytes)
    }

    pub fn uploaded(&self, service: &NodeService, incoming: Incoming) -> Result<Value> {
        let info = incoming.finish()?;
        let id = self.with_chat_on(service, |chat| Ok(chat.uploaded(info, now_ms())))?;
        Ok(json!({"schema_version":2,"success":true,"file":id}))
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
        .context("could not check which program is asking")?;
    ensure!(
        caller.same_user,
        "this answers only the Windows account it belongs to"
    );
    if caller.this_process && !cfg!(test) {
        bail!("this does not answer requests made by the eef node itself")
    }
    Ok(())
}

/// The program at `address` is on this PC and belongs to this Windows account.
pub fn check_own(address: std::net::SocketAddr) -> Result<()> {
    ensure!(
        address.ip().is_loopback()
            && crate::local_peer::listening(address).is_some_and(|program| program.same_user),
        "eef is not running on this PC for this Windows account"
    );
    Ok(())
}

pub async fn ask(address: std::net::SocketAddr, command: &Command) -> Result<Value> {
    ask_at(address, super::COMMAND_PATH, command).await
}

/// Hand a command to the eef node at `address` on this PC, after checking
/// that the program there belongs to this Windows account.
pub async fn ask_at(
    address: std::net::SocketAddr,
    path: &str,
    command: &impl serde::Serialize,
) -> Result<Value> {
    check_own(address)?;
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(format!("http://{address}{path}"))
        .timeout(Duration::from_secs(130))
        .json(command)
        .send()
        .await?;
    let ok = response.status().is_success();
    let value = crate::model_manager::bounded_json(response).await?;
    if !ok && value["code"].is_null() {
        bail!(
            "{}",
            value["error"].as_str().unwrap_or("the eef node refused")
        )
    }
    Ok(value)
}

/// Read what is left of a refused upload. If the connection closed with unread
/// bytes, Windows would drop the answer, and with it the reason.
pub async fn read_rest(body: &mut axum::body::BodyDataStream) {
    use futures_util::StreamExt;
    let mut left = 2 * super::files::MAX_FILE_BYTES;
    let _ = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(Ok(chunk)) = body.next().await {
            left = left.saturating_sub(chunk.len() as u64);
            if left == 0 {
                break;
            }
        }
    })
    .await;
}

/// Hand a file's bytes to `url`, which serves `FILE_PATH`. Returns the status
/// and the answer.
pub async fn send_upload(
    url: String,
    bytes: u64,
    body: reqwest::Body,
) -> Result<(reqwest::StatusCode, Value)> {
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(url)
        .header("Content-Type", "application/octet-stream")
        .header("Content-Length", bytes)
        .body(body)
        .send()
        .await?;
    let status = response.status();
    Ok((status, crate::model_manager::bounded_json(response).await?))
}

/// On the command line `send --file` names a path. Hand that file to `address`
/// first, and return the command with the upload's id. The program there must
/// belong to this Windows account, or another one could take the message.
pub async fn upload_first(address: std::net::SocketAddr, command: &Command) -> Result<Command> {
    check_own(address)?;
    let mut command = command.clone();
    if let Command::Send {
        file: Some(file),
        file_name,
        ..
    } = &mut command
    {
        let path = std::path::PathBuf::from(&*file);
        let opened = tokio::fs::File::open(&path)
            .await
            .with_context(|| format!("{} cannot be opened", path.display()))?;
        let meta = opened.metadata().await?;
        ensure!(meta.is_file(), "{} is not a file", path.display());
        ensure!(
            (1..=super::files::MAX_FILE_BYTES).contains(&meta.len()),
            "a file in chat has 1 byte to 100 MB"
        );
        if file_name.is_none() {
            *file_name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
        }
        let stream = futures_util::stream::try_unfold(opened, |mut opened| async move {
            use tokio::io::AsyncReadExt;
            let mut chunk = vec![0; 64 * 1024];
            let length = opened.read(&mut chunk).await?;
            chunk.truncate(length);
            Ok::<_, std::io::Error>((length > 0).then_some((chunk, opened)))
        });
        let body = reqwest::Body::wrap_stream(stream);
        let url = format!("http://{address}{}", super::FILE_PATH);
        let (status, value) = send_upload(url, meta.len(), body).await?;
        *file = value["file"]
            .as_str()
            .filter(|_| status.is_success())
            .with_context(|| {
                let reason = value["error"].as_str();
                reason.unwrap_or("the file was not taken").to_owned()
            })?
            .into();
    }
    Ok(command)
}

/// The text, cut to fit a notice.
fn notice_body(text: &str) -> String {
    const ROOM: usize = 3900;
    let mut body = String::new();
    for c in text.chars() {
        if body.len() + c.len_utf8() > ROOM {
            body.push('…');
            break;
        }
        body.push(c);
    }
    body
}
