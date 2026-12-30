//! The line between a module's helper program and eefn (docs/MODULE-LINK.md):
//! JSON lines over the program's own input and output. eefn started the
//! program and holds both ends, so it knows which module is asking, and a
//! sandboxed one needs no network or port for it.
use crate::module_settings;
use crate::module_views::{View, Views};
use crate::module_work::{self, Ask, Open, OpenJobs, Proposal};
use crate::shared_store::{Id, RESERVED, SharedStore};
use crate::store_sync::Stores;
use anyhow::{Context, Result, ensure};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::broadcast::error::RecvError;

/// The longest line either side sends.
pub const MAX_LINE_BYTES: usize = 1 << 20;
/// Room for the parts of an answer around its notes.
const MAX_NOTES_BYTES: usize = MAX_LINE_BYTES - 64 * 1024;
const MAX_NOTES: u32 = 1000;
/// The longest an answer of a model may take, loading it included.
pub(crate) const THINK_WITHIN: Duration = Duration::from_secs(600);
const MAX_MESSAGES: usize = 200;
const MAX_ANSWER_TOKENS: u32 = 8192;
const MAX_SCHEMA_BYTES: usize = 16 * 1024;
/// Notices one module can show in an hour.
const MAX_NOTICES: usize = 20;
/// Messages one module can write in groups in an hour, its person's included.
const MAX_SAID: usize = 600;
/// Asks the coordinator how the owner's own nodes are.
pub const NODES: &str = "nodes.status";
/// Which nodes there are, and which of them are connected.
fn there(status: &Value) -> Vec<(String, bool)> {
    let nodes = status["nodes"].as_array().into_iter().flatten();
    let mut there = nodes
        .map(|node| {
            let id = node["node"].as_str().unwrap_or_default().to_owned();
            (id, node["connected"] == true)
        })
        .collect::<Vec<_>>();
    there.sort();
    there
}

/// How often a module that may know it hears how the nodes are, and how soon
/// after the person's yes the first time. One that came or went is told sooner.
const TELL_NODES: Duration = if cfg!(test) {
    Duration::from_millis(600)
} else {
    Duration::from_secs(60)
};
const LOOK_AT_NODES: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(10)
};
const LOOK_FOR_YES: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(5)
};
/// How long at most until it looks again for moments that have come: whose
/// turn it is and the PC's clock can change without anyone saying so.
const LOOK: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: u64,
    call: String,
    #[serde(default = "nothing")]
    params: Value,
}

fn nothing() -> Value {
    json!({})
}

#[derive(Deserialize)]
#[serde(tag = "call", content = "params")]
enum Call {
    #[serde(rename = "store.add")]
    Add(Add),
    #[serde(rename = "store.set")]
    Set(Set),
    #[serde(rename = "store.get")]
    Get(Get),
    #[serde(rename = "store.notes")]
    Notes(Notes),
    #[serde(rename = "store.forget")]
    Forget(Forget),
    #[serde(rename = "store.room")]
    Room(Room),
    #[serde(rename = "people.add")]
    PersonAdd(Nothing),
    #[serde(rename = "people.list")]
    People(Nothing),
    #[serde(rename = "people.remove")]
    PersonRemove(Person),
    #[serde(rename = "wake.at")]
    WakeAt(WakeAt),
    #[serde(rename = "page.show")]
    Show(View),
    #[serde(rename = "about")]
    About(Nothing),
    #[serde(rename = "notice.show")]
    Notice(Notice),
    #[serde(rename = "overlay.show")]
    OverlayShow(Box<crate::overlays::Item>),
    #[serde(rename = "overlay.hide")]
    OverlayHide(OverlayHide),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OverlayHide {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Person {
    person: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Add {
    #[serde(default)]
    person: Option<String>,
    kind: String,
    data: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Set {
    #[serde(default)]
    person: Option<String>,
    name: String,
    data: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Get {
    #[serde(default)]
    person: Option<String>,
    name: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Notes {
    #[serde(default)]
    person: Option<String>,
    /// Only this kind; all of them without it.
    #[serde(default)]
    kind: Option<String>,
    limit: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Forget {
    #[serde(default)]
    person: Option<String>,
    note: Id,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Room {
    #[serde(default)]
    person: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WakeAt {
    #[serde(default)]
    person: Option<String>,
    name: String,
    /// Null when it should not happen any more.
    at_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Notice {
    title: String,
    #[serde(default)]
    body: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Withdraw {
    job: String,
}

/// Something the coordinator still has to answer: the line's id, the job it
/// adds to the open ones, and the answer.
type Asked = (u64, Option<(String, Open)>, Result<Value>);

/// A moment that has come: whose, its name and when it was.
type Due = (Option<String>, String, u64);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Think {
    messages: Vec<Message>,
    #[serde(default = "short")]
    max_tokens: u32,
    /// Left out, the model does what it usually does.
    #[serde(default)]
    thinking: Option<bool>,
    /// How freely it picks its words, from 0 to 2: low for facts and sums.
    #[serde(default)]
    temperature: Option<f64>,
    /// A person is waiting for this answer, so it does not wait for a game.
    #[serde(default)]
    waited_for: bool,
    /// A JSON schema: the answer is JSON of that shape.
    #[serde(default)]
    schema: Option<Value>,
    /// Let the model see or hear something of this PC with the last message.
    #[serde(default)]
    sense: Option<Sense>,
}

/// What a model may be shown for a module. Only the model gets it, not the
/// module, and it is not kept. A picture goes to another of the owner's nodes
/// only where the person turned that on (crate::model_lending).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Sense {
    Screen,
    Camera,
    Microphone,
}

/// How long it listens.
const LISTEN_SECONDS: u32 = 8;

impl Sense {
    /// The command in the list of this PC (crate::module_commands).
    pub(crate) fn command(self) -> &'static str {
        match self {
            Self::Screen => "screen.capture",
            Self::Camera => "camera.capture",
            Self::Microphone => "audio.capture",
        }
    }

    pub(crate) fn action(self) -> (&'static str, Value) {
        match self {
            Self::Screen => ("capture", json!({"format": "jpeg", "quality": 85})),
            Self::Camera => ("capture", json!({})),
            Self::Microphone => (
                "record",
                json!({"duration_seconds": LISTEN_SECONDS, "sample_rate": 16000}),
            ),
        }
    }

    /// The parameter of the model that takes it.
    pub(crate) fn parameter(self) -> &'static str {
        match self {
            Self::Screen | Self::Camera => "images",
            Self::Microphone => "sounds",
        }
    }
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Message {
    role: Role,
    content: String,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    System,
    User,
    Assistant,
}

/// Whether a recording (WAV, 16 bit, 16000 a second) can have words in it. Speech is loud and
/// quiet in turn; an empty room and a fan stay the same.
pub(crate) fn someone_speaks(wav: &[u8]) -> bool {
    const FRAME: usize = 16_000 * 2 / 33;
    const HEADER: usize = 44;
    let sound = wav.get(HEADER..).unwrap_or_default();
    let mut loud = sound
        .chunks_exact(FRAME & !1)
        .map(|frame| {
            let samples = frame.chunks_exact(2);
            let count = samples.len() as f64;
            let samples = samples.map(|s| f64::from(i16::from_le_bytes([s[0], s[1]])));
            (samples.map(|s| s * s).sum::<f64>() / count).sqrt()
        })
        .collect::<Vec<_>>();
    if loud.len() < 10 {
        return false;
    }
    loud.sort_by(f64::total_cmp);
    let at = |part: f64| loud[((loud.len() - 1) as f64 * part) as usize];
    // One short word is some 5% of the time she listens.
    at(0.97) > 120.0 && at(0.97) > 3.0 * at(0.2)
}

fn short() -> u32 {
    512
}

/// Do some work unless and until something stands in its way; then it is
/// dropped, and there is no result.
pub(crate) async fn unless<T>(
    blocked: impl Fn() -> bool,
    work: impl Future<Output = T>,
) -> Option<T> {
    if blocked() {
        return None;
    }
    let mut look = tokio::time::interval(Duration::from_secs(1));
    tokio::pin!(work);
    loop {
        tokio::select! {
            biased;
            _ = look.tick() => if blocked() {
                return None;
            },
            result = &mut work => return Some(result),
        }
    }
}

/// Asks a model on this PC, or the one another node lends.
pub type Thinks = Arc<dyn Fn(Value) -> BoxFuture<'static, Result<Value>> + Send + Sync>;

pub type Nodes = Arc<dyn Fn() -> BoxFuture<'static, Result<Value>> + Send + Sync>;

pub type Works = Arc<dyn Fn(Ask) -> BoxFuture<'static, Result<Value>> + Send + Sync>;

/// Shows what a module may change here, after a change if there is one.
pub type Settings = Arc<
    dyn Fn(
            String,
            module_settings::Show,
            Option<module_settings::Change>,
        ) -> BoxFuture<'static, Result<Value>>
        + Send
        + Sync,
>;

/// One call of a module about its groups.
pub type Groups = Arc<dyn Fn(&str, crate::chat::Group) -> Result<Value> + Send + Sync>;

/// The parts of this eef node a line leads to.
#[derive(Clone)]
pub struct Host {
    pub stores: Arc<Stores>,
    pub thinks: Thinks,
    pub views: Arc<Views>,
    pub overlays: Arc<crate::overlays::Overlays>,
    /// How the owner's own nodes are.
    pub nodes: Nodes,
    /// Asks the owner for work, at the coordinator.
    pub works: Works,
    pub settings: Settings,
    /// The groups of a module.
    pub groups: Groups,
    /// Goes up when one of them may have something new.
    pub groups_news: tokio::sync::watch::Receiver<u64>,
}

impl Host {
    pub fn new(service: &Arc<crate::NodeService>) -> Self {
        let models = service.clone();
        // The service holds the helpers, which hold this.
        let nodes = Arc::downgrade(service);
        let works = nodes.clone();
        let settings = nodes.clone();
        let groups = nodes.clone();
        Self {
            stores: service.stores.clone(),
            thinks: Arc::new(move |params| {
                let models = models.clone();
                Box::pin(async move { models.think_somewhere(params).await })
            }),
            views: service.views.clone(),
            overlays: service.overlays.clone(),
            nodes: Arc::new(move || {
                let nodes = nodes.clone();
                Box::pin(async move {
                    let service = nodes.upgrade().context("this eef node is closing")?;
                    crate::chat::driver::submit(&service, NODES, json!({})).await
                })
            }),
            works: Arc::new(move |ask| {
                let works = works.clone();
                Box::pin(async move {
                    let service = works.upgrade().context("this eef node is closing")?;
                    crate::chat::driver::submit(&service, module_work::WORK, json!(ask)).await
                })
            }),
            settings: Arc::new(move |module, show, change| {
                let settings = settings.clone();
                Box::pin(async move {
                    let service = settings.upgrade().context("this eef node is closing")?;
                    service.module_settings(&module, show, change).await
                })
            }),
            groups: Arc::new(move |module, ask| {
                let service = groups.upgrade().context("this eef node is closing")?;
                service.chat.group(&service, module, ask)
            }),
            groups_news: service.chat.news(),
        }
    }
}

/// The newest notes that fit in one line, oldest first.
fn newest(store: &SharedStore, kind: Option<&str>, limit: u32) -> Result<Value> {
    ensure!(
        (1..=MAX_NOTES).contains(&limit),
        "ask for 1 to {MAX_NOTES} notes"
    );
    let (mut notes, mut bytes) = (Vec::new(), 0);
    let held = match kind {
        Some(kind) => store.notes_of(kind, limit)?,
        None => store.notes(limit)?,
    };
    for note in held.into_iter().rev() {
        bytes += serde_json::to_vec(&note)?.len() + 1;
        if bytes > MAX_NOTES_BYTES {
            break;
        }
        notes.push(note);
    }
    notes.reverse();
    Ok(json!({"notes": notes}))
}

/// What a model is asked, checked. The model itself is not the module's to
/// choose.
pub(crate) fn question(params: Value) -> Result<Value> {
    let think: Think = serde_json::from_value(params)?;
    ensure!(
        (1..=MAX_MESSAGES).contains(&think.messages.len()),
        "ask with 1 to {MAX_MESSAGES} messages"
    );
    ensure!(
        (1..=MAX_ANSWER_TOKENS).contains(&think.max_tokens),
        "an answer has 1 to {MAX_ANSWER_TOKENS} tokens"
    );
    let mut params = json!({"messages": think.messages, "max_tokens": think.max_tokens,
        "timeout": THINK_WITHIN.as_secs(), "waited_for": think.waited_for});
    if let Some(thinking) = think.thinking {
        params["thinking"] = json!(thinking);
    }
    if let Some(temperature) = think.temperature {
        ensure!(
            (0.0..=2.0).contains(&temperature),
            "a temperature is 0 to 2"
        );
        params["temperature"] = json!(temperature);
    }
    if let Some(schema) = think.schema {
        ensure!(
            schema.is_object() && serde_json::to_vec(&schema)?.len() <= MAX_SCHEMA_BYTES,
            "a schema is a JSON object of at most {MAX_SCHEMA_BYTES} bytes"
        );
        params["schema"] = schema;
    }
    if let Some(sense) = think.sense {
        params["sense"] = json!(sense);
    }
    Ok(params)
}

/// What a module can reach: only its own things.
pub struct Link {
    host: Host,
    config: PathBuf,
    node: String,
    module: String,
    notices: std::sync::Mutex<Vec<std::time::Instant>>,
    present: std::sync::Mutex<module_settings::Present>,
    said: std::sync::Mutex<Vec<std::time::Instant>>,
}

impl Link {
    pub fn open(config: &Path, host: Host, module: &str) -> Result<Self> {
        let settings: Value = serde_json::from_slice(&std::fs::read(config)?)
            .context("this eef node's settings cannot be read")?;
        let node = settings["node_id"]
            .as_str()
            .context("this eef node has no id yet")?;
        // A store that cannot be used stops the program from starting.
        host.stores.open(config, node, module)?;
        Ok(Self {
            host,
            config: config.to_owned(),
            node: node.to_owned(),
            module: module.to_owned(),
            notices: Default::default(),
            present: Default::default(),
            said: Default::default(),
        })
    }

    /// Use the module's own store, or that of one of its people.
    fn with<T>(
        &self,
        person: Option<&str>,
        use_it: impl FnOnce(&SharedStore) -> Result<T>,
    ) -> Result<T> {
        let name = match person {
            Some(person) => format!("{}/{person}", self.module),
            None => self.module.clone(),
        };
        let store = self.host.stores.open(&self.config, &self.node, &name)?;
        let store = store.lock().unwrap_or_else(|poison| poison.into_inner());
        use_it(&store)
    }

    fn call(&self, call: Call, now_ms: u64) -> Result<Value> {
        let writes = !matches!(
            call,
            Call::Get(_)
                | Call::Notes(_)
                | Call::Room(_)
                | Call::People(_)
                | Call::Show(_)
                | Call::About(_)
                | Call::Notice(_)
                | Call::OverlayShow(_)
                | Call::OverlayHide(_)
        );
        let result = match call {
            Call::Show(view) => {
                self.host.views.show(&self.module, view)?;
                Ok(json!({}))
            }
            Call::Add(Add { person, kind, data }) => self.with(person.as_deref(), |store| {
                Ok(json!({"note": store.add(&kind, data, now_ms)?}))
            }),
            Call::Set(Set { person, name, data }) => self.with(person.as_deref(), |store| {
                ensure!(!name.starts_with(RESERVED), "eefn uses that name itself");
                store.set(&name, data, now_ms)?;
                Ok(json!({}))
            }),
            Call::Get(Get { person, name }) => self.with(person.as_deref(), |store| {
                ensure!(!name.starts_with(RESERVED), "eefn uses that name itself");
                Ok(json!({"data": store.get(&name)?}))
            }),
            Call::Notes(Notes {
                person,
                kind,
                limit,
            }) => self.with(person.as_deref(), |store| {
                newest(store, kind.as_deref(), limit)
            }),
            Call::About(Nothing {}) => Ok(json!({"node": self.node, "module": self.module,
                "uses": crate::module_uses::given(&self.config, &self.module)})),
            Call::Notice(notice) => self.notice(notice),
            Call::OverlayShow(item) => {
                self.allowed(crate::module_uses::OVERLAY)?;
                let by = crate::overlays::By::Module(&self.module);
                self.host.overlays.show(by, *item)
            }
            Call::OverlayHide(OverlayHide { name }) => {
                let by = crate::overlays::By::Module(&self.module);
                Ok(self.host.overlays.hide(by, &name))
            }
            Call::Forget(Forget { person, note }) => self.with(person.as_deref(), |store| {
                store.forget(&note, now_ms)?;
                Ok(json!({}))
            }),
            Call::Room(Room { person }) => self.with(person.as_deref(), |store| {
                let (used, limit) = store.room()?;
                Ok(json!({"used_bytes": used, "limit_bytes": limit}))
            }),
            Call::PersonAdd(Nothing {}) => self.with(None, |store| {
                Ok(json!({"person": store.person_add(now_ms)?}))
            }),
            Call::People(Nothing {}) => {
                self.with(None, |store| Ok(json!({"people": store.people(false)?})))
            }
            Call::PersonRemove(Person { person }) => self.with(None, |store| {
                store.person_remove(&person, now_ms)?;
                Ok(json!({}))
            }),
            Call::WakeAt(WakeAt {
                person,
                name,
                at_ms,
            }) => self.with(person.as_deref(), |store| {
                store.wake_at(&name, at_ms, now_ms)?;
                Ok(json!({}))
            }),
        }?;
        if writes {
            self.host.stores.changed();
        }
        Ok(result)
    }

    /// The answer to one line, or an error when it is not a request at all.
    #[cfg(test)]
    fn answer(&self, line: &[u8], now_ms: u64) -> Result<Value> {
        Ok(self.reply(request(line)?, now_ms))
    }

    /// The person at this PC let this module do that, and can take it back.
    fn allowed(&self, what: &str) -> Result<()> {
        ensure!(
            crate::module_uses::given(&self.config, &self.module).contains(what),
            "not allowed yet: the person at this PC can run eefn modules permit {} {what}",
            self.module
        );
        Ok(())
    }

    fn notice(&self, Notice { title, body }: Notice) -> Result<Value> {
        self.allowed(crate::module_uses::NOTICES)?;
        // Whoever has its page open reads it there.
        if self.host.views.is_watched(&self.module) {
            return Ok(json!({"shown": false}));
        }
        let mut shown = self.notices.lock().unwrap_or_else(|p| p.into_inner());
        shown.retain(|at| at.elapsed() < Duration::from_secs(3600));
        ensure!(
            shown.len() < MAX_NOTICES,
            "at most {MAX_NOTICES} notices an hour"
        );
        let action = crate::notifications::Action::Send {
            title,
            body,
            needs_response: false,
            remind_every: None,
            max_reminders: None,
            sound: None,
            media: None,
        };
        let from = crate::modules::Origin::Local;
        crate::notifications::execute(&self.config, &action, &self.module, from)?;
        shown.push(std::time::Instant::now());
        Ok(json!({"shown": true}))
    }

    /// Ask a model, when the person here let this module do that. Its answer
    /// comes later; the program can go on with other things.
    fn think(&self, params: Value) -> Result<BoxFuture<'static, Result<Value>>> {
        self.allowed(crate::module_uses::MODELS)?;
        let params = question(params)?;
        if let Some(sense) = params.get("sense") {
            let sense: Sense = serde_json::from_value(sense.clone())?;
            // Nobody is asked in between, so only a clear yes counts.
            let list = crate::module_commands::effective(&self.config);
            ensure!(
                list.choice(&self.module, sense.command()) == crate::module_commands::Choice::Allow,
                "not allowed yet: the person at this PC can run eefn modules command {} {} allow",
                self.module,
                sense.command()
            );
        }
        let answer = (self.host.thinks)(params);
        Ok(Box::pin(async move {
            tokio::time::timeout(THINK_WITHIN, answer)
                .await
                .context("the model took too long")?
        }))
    }

    /// Jobs of this module on this node it has not heard the end of. The name
    /// has the node, since the other nodes hold this store too.
    fn open_jobs(&self) -> Result<OpenJobs> {
        let held = self.with(None, |store| store.get(&self.jobs_name()))?;
        Ok(held
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default())
    }

    fn jobs_name(&self) -> String {
        format!("{RESERVED}jobs/{}", self.node)
    }

    fn keep_jobs(&self, jobs: &OpenJobs) -> Result<()> {
        let data = if jobs.is_empty() {
            Value::Null
        } else {
            json!(jobs)
        };
        let now_ms = crate::protocol::now_ms();
        self.with(None, |store| store.set(&self.jobs_name(), data, now_ms))?;
        self.host.stores.changed();
        Ok(())
    }

    /// Ask the owner for work, when the person here lets this module ask.
    fn propose(&self, id: u64, mut params: Value) -> Result<BoxFuture<'static, Asked>> {
        self.allowed(crate::module_uses::JOBS)?;
        // Whom it is for stays here, and comes back with each event about it.
        let person = params.as_object_mut().and_then(|p| p.remove("person"));
        let person: Option<String> = serde_json::from_value(person.unwrap_or_default())?;
        let proposal: Proposal = serde_json::from_value(params)?;
        proposal.validate()?;
        if let Some(person) = &person {
            let known = self.with(None, |store| store.people(false))?;
            ensure!(known.contains(person), "nobody with that id");
        }
        let (works, module) = (self.host.works.clone(), self.module.clone());
        let job = uuid::Uuid::new_v4().to_string();
        let withdraw = Ask::Withdraw {
            module: module.clone(),
            job: job.clone(),
        };
        let asked = works(Ask::Propose {
            module,
            job: job.clone(),
            proposal,
        });
        Ok(Box::pin(async move {
            match asked.await {
                Ok(_) => {
                    let state = "waiting".to_owned();
                    let answer = json!({"job": job});
                    (id, Some((job, Open { person, state })), Ok(answer))
                }
                Err(error) => {
                    // It may have arrived all the same, and nobody would hear
                    // what came of it.
                    let _ = works(withdraw).await;
                    (id, None, Err(error))
                }
            }
        }))
    }

    fn withdraw(&self, id: u64, params: Value) -> Result<BoxFuture<'static, Asked>> {
        let Withdraw { job } = serde_json::from_value(params)?;
        ensure!(self.open_jobs()?.contains_key(&job), "no such open job");
        let module = self.module.clone();
        let withdrawn = (self.host.works)(Ask::Withdraw { module, job });
        Ok(Box::pin(async move {
            (id, None, withdrawn.await.map(|_| json!({})))
        }))
    }

    /// Something about this module's groups.
    fn groups(&self, call: String, params: Value) -> Result<Value> {
        self.allowed(crate::module_uses::GROUPS)?;
        let ask: crate::chat::Group =
            serde_json::from_value(json!({"call": call, "params": params}))?;
        if !matches!(ask, crate::chat::Group::Say { .. }) {
            return (self.host.groups)(&self.module, ask);
        }
        let mut said = self.said.lock().unwrap_or_else(|p| p.into_inner());
        said.retain(|at| at.elapsed() < Duration::from_secs(3600));
        ensure!(
            said.len() < MAX_SAID,
            "at most {MAX_SAID} messages in groups an hour"
        );
        let done = (self.host.groups)(&self.module, ask)?;
        said.push(std::time::Instant::now());
        Ok(done)
    }

    /// The groups with something new since `told`, which is brought up to date.
    fn group_events(&self, told: &mut std::collections::BTreeMap<String, Value>) -> Vec<Value> {
        if self.allowed(crate::module_uses::GROUPS).is_err() {
            return vec![];
        }
        let found = match (self.host.groups)(&self.module, crate::chat::Group::List {}) {
            Ok(found) => found,
            Err(error) => {
                tracing::debug!(%error, "the groups cannot be read now");
                return vec![];
            }
        };
        let mut events = vec![];
        for room in found["groups"].as_array().into_iter().flatten() {
            let (id, last) = (room["group"].as_str().unwrap_or_default(), &room["last"]);
            if !last.is_null() && told.get(id) != Some(last) {
                told.insert(id.into(), last.clone());
                events.push(json!({"event": "group", "group": id}));
            }
        }
        events
    }

    fn did_something(&self) {
        let mut present = self.present.lock().unwrap_or_else(|p| p.into_inner());
        present.did_something();
    }

    /// What it may change here for the person, and with `change` that change.
    fn settings(&self, id: u64, params: Value, change: bool) -> Result<BoxFuture<'static, Asked>> {
        self.allowed(crate::module_uses::SETTINGS)?;
        let (show, change) = if change {
            let change: module_settings::Change = serde_json::from_value(params)?;
            change.validate()?;
            let mut present = self.present.lock().unwrap_or_else(|p| p.into_inner());
            present.take()?;
            (Default::default(), Some(change))
        } else {
            (serde_json::from_value(params)?, None)
        };
        let now = (self.host.settings)(self.module.clone(), show, change);
        Ok(Box::pin(async move { (id, None, now.await) }))
    }

    /// What it can ask for from here. eef decides again when it does.
    fn commands(&self, id: u64, params: Value) -> Result<BoxFuture<'static, Asked>> {
        self.allowed(crate::module_uses::JOBS)?;
        let Nothing {} = serde_json::from_value(params)?;
        let module = self.module.clone();
        let asked = (self.host.works)(Ask::Commands { module });
        Ok(Box::pin(async move { (id, None, asked.await) }))
    }

    /// Look how the open jobs stand. It waits while there are none.
    fn watch_jobs(
        &self,
        mut open: tokio::sync::watch::Receiver<Vec<String>>,
        tell: tokio::sync::mpsc::Sender<Value>,
    ) -> impl Future<Output = ()> + Send + use<> {
        let (works, module) = (self.host.works.clone(), self.module.clone());
        async move {
            loop {
                let jobs = open.borrow_and_update().clone();
                if jobs.is_empty() {
                    if open.changed().await.is_err() {
                        return;
                    }
                    continue;
                }
                let module = module.clone();
                match works(Ask::Look { module, jobs }).await {
                    Ok(found) => {
                        if tell.send(found).await.is_err() {
                            return;
                        }
                    }
                    // Not connected: the jobs are still there.
                    Err(error) => tracing::debug!(%error, "how the jobs stand is not known now"),
                }
                tokio::time::sleep(module_work::LOOK).await;
            }
        }
    }

    /// What changed about the open jobs, and those still open after it.
    fn job_events(&self, found: &Value) -> Result<(Vec<Value>, OpenJobs)> {
        let mut jobs = self.open_jobs()?;
        let mut events = vec![];
        // Only what was asked about: a newer one is not in this answer.
        for (job, now) in found["jobs"].as_object().into_iter().flatten() {
            let Some(known) = jobs.get_mut(job) else {
                continue;
            };
            let state = module_work::state(&known.state, now);
            if state == known.state {
                continue;
            }
            let mut event = json!({"event": "job", "job": job, "person": known.person,
                "state": state});
            if !module_work::open(state) && !now["parts"].is_null() {
                event["parts"] = now["parts"].clone();
            }
            events.push(event);
            if module_work::open(state) {
                known.state = state.to_owned();
            } else {
                jobs.remove(job);
            }
        }
        Ok((events, jobs))
    }

    fn reply(&self, request: Request, now_ms: u64) -> Value {
        let Request { id, call, params } = request;
        let outcome = serde_json::from_value(json!({"call": call, "params": params}))
            .map_err(anyhow::Error::from)
            .and_then(|call| self.call(call, now_ms));
        answered(id, outcome)
    }

    /// The moments that have come and are this PC's to tell, and how long
    /// until the next one.
    fn moments(&self, now_ms: u64) -> Result<(Vec<Due>, Duration)> {
        let mut people = vec![None];
        people.extend(self.with(None, |s| s.people(false))?.into_iter().map(Some));
        let (mut due, mut next) = (vec![], LOOK);
        for person in people {
            let name = match &person {
                Some(person) => format!("{}/{person}", self.module),
                None => self.module.clone(),
            };
            let Some(wait) = self.host.stores.wait(&self.node, &name) else {
                continue;
            };
            let until = now_ms.saturating_sub(wait.as_millis() as u64);
            self.with(person.as_deref(), |store| {
                for (name, at) in store.wakes(until)? {
                    due.push((person.clone(), name, at));
                }
                if let Some(at) = store.next_wake()? {
                    next = next.min(Duration::from_millis(at.saturating_sub(until)));
                }
                Ok(())
            })?;
        }
        Ok((due, next.max(Duration::from_millis(100))))
    }

    /// The program was told; it must not be told again, here or elsewhere.
    fn told(&self, (person, name, at): &Due, now_ms: u64) -> Result<()> {
        self.with(person.as_deref(), |store| {
            // Unless it has set another moment under that name meanwhile.
            if store.wakes(*at)?.contains(&(name.clone(), *at)) {
                store.wake_at(name, None, now_ms)?;
            }
            Ok(())
        })?;
        self.host.stores.changed();
        Ok(())
    }

    /// Answer the program until it closes its output. An error means that it
    /// broke the rules and has to be stopped.
    pub async fn serve(
        self,
        from: impl AsyncRead + Unpin,
        mut to: impl AsyncWrite + Unpin,
    ) -> Result<()> {
        let mut from = BufReader::new(from);
        let mut line = Vec::new();
        let mut news = self.host.stores.news();
        let mut page = self.host.views.open(&self.module);
        let _overlays = self.host.overlays.open(&self.module);
        let mut thinking: Option<(u64, BoxFuture<'static, Result<Value>>)> = None;
        // Ends with this line.
        let mut watch = tokio::task::JoinSet::new();
        let (tell, mut nodes) = tokio::sync::mpsc::channel(1);
        watch.spawn(self.watch_nodes(tell));
        let ids = |jobs: &OpenJobs| jobs.keys().cloned().collect::<Vec<_>>();
        let (open, look) = tokio::sync::watch::channel(ids(&self.open_jobs()?));
        let (tell, mut found) = tokio::sync::mpsc::channel(1);
        watch.spawn(self.watch_jobs(look, tell));
        let mut asked = tokio::task::JoinSet::<Asked>::new();
        let mut groups_news = self.host.groups_news.clone();
        groups_news.mark_changed();
        let mut groups_told = std::collections::BTreeMap::new();
        loop {
            let (due, next) = self.moments(crate::protocol::now_ms())?;
            for due in due {
                let (person, name, at) = &due;
                let event = json!({"event": "time", "person": person, "name": name, "at_ms": at});
                send(&mut to, &event).await?;
                self.told(&due, crate::protocol::now_ms())?;
            }
            // A line may arrive in parts, with something else in between; what
            // was read of it stays in `line`.
            let room = (MAX_LINE_BYTES + 1 - line.len()) as u64;
            let mut rest = (&mut from).take(room);
            let read = tokio::select! {
                read = rest.read_until(b'\n', &mut line) => read?,
                _ = tokio::time::sleep(next) => continue,
                answer = async {
                    match &mut thinking {
                        Some((id, answer)) => answered(*id, answer.await),
                        None => std::future::pending().await,
                    }
                } => {
                    thinking = None;
                    send(&mut to, &answer).await?;
                    continue;
                }
                Some(status) = nodes.recv() => {
                    // Taken back while it was on its way.
                    if self.allowed(crate::module_uses::STATUS).is_ok() {
                        send(&mut to, &self.status_event(&status)).await?;
                    }
                    continue;
                }
                Some(answer) = asked.join_next() => {
                    let (id, job, outcome) = answer?;
                    if let Some((job, state)) = job {
                        let mut jobs = self.open_jobs()?;
                        jobs.insert(job, state);
                        self.keep_jobs(&jobs)?;
                        open.send_replace(ids(&jobs));
                    }
                    send(&mut to, &answered(id, outcome)).await?;
                    continue;
                }
                Some(found) = found.recv() => {
                    let (events, jobs) = self.job_events(&found)?;
                    for event in &events {
                        send(&mut to, event).await?;
                    }
                    if !events.is_empty() {
                        self.keep_jobs(&jobs)?;
                        open.send_replace(ids(&jobs));
                    }
                    continue;
                }
                Some(event) = page.done.recv() => {
                    self.did_something();
                    send(&mut to, &event).await?;
                    continue;
                }
                Ok(()) = groups_news.changed() => {
                    for event in self.group_events(&mut groups_told) {
                        send(&mut to, &event).await?;
                    }
                    continue;
                }
                name = news.recv() => {
                    if let Some(event) = self.news_event(name) {
                        send(&mut to, &event).await?;
                    }
                    continue;
                }
            };
            if read == 0 && line.is_empty() {
                return Ok(());
            }
            ensure!(line.len() <= MAX_LINE_BYTES, "a line was too long");
            if !line.trim_ascii().is_empty() {
                let request = request(&line)?;
                let answer = if [
                    "job.propose",
                    "job.withdraw",
                    "job.commands",
                    "settings.show",
                    "settings.change",
                ]
                .contains(&request.call.as_str())
                {
                    let (id, params) = (request.id, request.params);
                    let work = if asked.len() >= module_work::MAX_WAITING {
                        Err(anyhow::anyhow!("too many things at once"))
                    } else if request.call == "job.propose" {
                        self.propose(id, params)
                    } else if request.call == "job.commands" {
                        self.commands(id, params)
                    } else if request.call.starts_with("settings.") {
                        self.settings(id, params, request.call == "settings.change")
                    } else {
                        self.withdraw(id, params)
                    };
                    match work {
                        Ok(work) => {
                            asked.spawn(work);
                            None
                        }
                        Err(error) => Some(answered(id, Err(error))),
                    }
                } else if request.call.starts_with("group.") {
                    Some(answered(
                        request.id,
                        self.groups(request.call, request.params),
                    ))
                } else if request.call != "model.run" {
                    Some(self.reply(request, crate::protocol::now_ms()))
                } else if thinking.is_some() {
                    let busy = anyhow::anyhow!("one question to a model at a time");
                    Some(answered(request.id, Err(busy)))
                } else {
                    match self.think(request.params) {
                        Ok(answer) => {
                            thinking = Some((request.id, answer));
                            None
                        }
                        Err(error) => Some(answered(request.id, Err(error))),
                    }
                };
                if let Some(answer) = answer {
                    send(&mut to, &answer).await?;
                }
            }
            line.clear();
        }
    }

    /// Look how the nodes are, while the person here lets this module know.
    fn watch_nodes(
        &self,
        tell: tokio::sync::mpsc::Sender<Value>,
    ) -> impl Future<Output = ()> + Send + use<> {
        let (config, module) = (self.config.clone(), self.module.clone());
        let look = self.host.nodes.clone();
        async move {
            let mut told: Option<(tokio::time::Instant, Vec<(String, bool)>)> = None;
            loop {
                let may = crate::module_uses::given(&config, &module)
                    .contains(crate::module_uses::STATUS);
                if !may {
                    told = None;
                    tokio::time::sleep(LOOK_FOR_YES).await;
                    continue;
                }
                match look().await {
                    Ok(status) => {
                        let there = there(&status);
                        let known = told.as_ref().is_some_and(|(when, before)| {
                            when.elapsed() < TELL_NODES && *before == there
                        });
                        if !known {
                            if tell.send(status).await.is_err() {
                                return;
                            }
                            told = Some((tokio::time::Instant::now(), there));
                        }
                        tokio::time::sleep(LOOK_AT_NODES).await;
                    }
                    // Not connected, or an older coordinator.
                    Err(error) => {
                        tracing::debug!(%error, "how the nodes are is not known now");
                        tokio::time::sleep(TELL_NODES / 4).await;
                    }
                }
            }
        }
    }

    fn status_event(&self, status: &Value) -> Value {
        let wait = self.host.stores.wait(&self.node, &self.module);
        json!({"event": "status", "nodes": status["nodes"],
            "turn": wait.is_some_and(|wait| wait.is_zero())})
    }

    /// What to tell the program when a store got something from another PC.
    fn news_event(&self, name: Result<String, RecvError>) -> Option<Value> {
        let person = match name {
            Ok(name) if name == self.module => None,
            Ok(name) => Some(
                name.strip_prefix(&self.module)?
                    .strip_prefix('/')?
                    .to_owned(),
            ),
            // Too many at once to say which: look at all of them.
            Err(_) => return Some(json!({"event": "store"})),
        };
        Some(json!({"event": "store", "person": person}))
    }
}

fn request(line: &[u8]) -> Result<Request> {
    serde_json::from_slice(line).context("a line was not a request")
}

fn answered(id: u64, outcome: Result<Value>) -> Value {
    match outcome {
        Ok(result) => json!({"id": id, "result": result}),
        Err(error) => json!({"id": id, "error": format!("{error:#}")}),
    }
}

async fn send(to: &mut (impl AsyncWrite + Unpin), message: &Value) -> Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    to.write_all(&line).await?;
    to.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(folder: &Path, module: &str) -> Link {
        let config = folder.join("config.json");
        std::fs::write(&config, br#"{"node_id":"here"}"#).unwrap();
        let host = Host {
            stores: Arc::default(),
            thinks: echo(),
            views: Arc::default(),
            overlays: Arc::default(),
            nodes: Arc::new(|| {
                Box::pin(async { Ok(json!({"nodes": [{"node": "here", "cpu": 0.5}]})) })
            }),
            works: Arc::new(|_| Box::pin(async { anyhow::bail!("no coordinator") })),
            settings: Arc::new(|_, _, change| {
                Box::pin(async move { Ok(json!({"changed": change.is_some()})) })
            }),
            groups: Arc::new(|_, ask| {
                Ok(match ask {
                    crate::chat::Group::List {} => {
                        json!({"groups": [{"group": "room:a", "last": "1"}, {"group": "room:b", "last": null}]})
                    }
                    _ => json!({}),
                })
            }),
            groups_news: tokio::sync::watch::channel(0).1,
        };
        Link::open(&config, host, module).unwrap()
    }

    /// A model that takes a while to repeat the last message.
    fn echo() -> Thinks {
        Arc::new(|params| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                let messages = params["messages"].as_array().unwrap();
                Ok(json!({"text": messages.last().unwrap()["content"]}))
            })
        })
    }

    fn ask(link: &Link, call: &str, params: Value) -> Value {
        let line = json!({"id": 7, "call": call, "params": params}).to_string();
        let answer = link.answer(line.as_bytes(), 1).unwrap();
        assert_eq!(answer["id"], 7);
        answer
    }

    #[test]
    fn a_module_reaches_only_its_own_store() {
        let folder = tempfile::tempdir().unwrap();
        let (one, two) = (
            link(folder.path(), "someone.one"),
            link(folder.path(), "someone.two"),
        );
        let said = json!({"kind": "said", "data": {"text": "hello"}});
        let note = ask(&one, "store.add", said)["result"]["note"].clone();
        ask(&one, "store.set", json!({"name": "mood", "data": "calm"}));
        let room = ask(&one, "store.room", json!({}))["result"].clone();
        assert!(room["used_bytes"].as_u64().unwrap() < room["limit_bytes"].as_u64().unwrap());
        assert_eq!(
            ask(&one, "store.get", json!({"name": "mood"}))["result"]["data"],
            "calm"
        );
        let notes = ask(&one, "store.notes", json!({"limit": 5}));
        assert_eq!(
            notes["result"]["notes"][0]["change"]["data"]["text"],
            "hello"
        );
        let other = ask(&two, "store.notes", json!({"limit": 5}));
        assert_eq!(other["result"]["notes"], json!([]));
        assert!(ask(&two, "store.forget", json!({"note": note}))["error"].is_string());
        assert!(ask(&one, "store.forget", json!({"note": note}))["error"].is_null());
        let notes = ask(&one, "store.notes", json!({"limit": 5}));
        assert_eq!(notes["result"]["notes"], json!([]));
    }

    #[test]
    fn a_module_has_groups_only_after_a_yes() {
        let folder = tempfile::tempdir().unwrap();
        let link = link(folder.path(), "someone.one");
        let say = || {
            let params = json!({"group": "room:a", "text": "hi"});
            link.groups("group.say".into(), params)
        };
        let mut told = Default::default();
        assert!(say().is_err() && link.group_events(&mut told).is_empty());
        let groups = crate::module_uses::GROUPS;
        crate::module_uses::set(&link.config, "someone.one", groups, true).unwrap();
        let news = json!([{"event": "group", "group": "room:a"}]);
        assert_eq!(json!(link.group_events(&mut told)), news);
        assert!(link.group_events(&mut told).is_empty(), "told once");
        for _ in 0..MAX_SAID {
            say().unwrap();
        }
        assert!(say().unwrap_err().to_string().contains("an hour"));
        assert!(link.groups("group.state".into(), json!({})).is_err());
    }

    #[test]
    fn what_belongs_to_one_person_is_not_in_anothers() {
        let folder = tempfile::tempdir().unwrap();
        let link = link(folder.path(), "someone.one");
        let [one, two] =
            [(); 2].map(|()| ask(&link, "people.add", json!({}))["result"]["person"].clone());
        ask(
            &link,
            "store.add",
            json!({"person": one, "kind": "said", "data": "of one"}),
        );
        let set = json!({"person": two, "name": "mood", "data": "calm"});
        ask(&link, "store.set", set);
        let notes = |person: &Value| {
            let answer = ask(&link, "store.notes", json!({"person": person, "limit": 5}));
            answer["result"]["notes"].as_array().unwrap().len()
        };
        assert_eq!([notes(&one), notes(&two), notes(&Value::Null)], [1, 0, 0]);
        let mood = |person: &Value| {
            let asked = json!({"person": person, "name": "mood"});
            ask(&link, "store.get", asked)["result"]["data"].clone()
        };
        assert_eq!([mood(&one), mood(&two)], [Value::Null, json!("calm")]);
        ask(&link, "people.remove", json!({"person": one}));
        let people = ask(&link, "people.list", json!({}));
        assert_eq!(people["result"]["people"], json!([two]));
        let gone = ask(&link, "store.notes", json!({"person": one, "limit": 5}));
        assert!(gone["error"].is_string());
    }

    #[test]
    fn a_wrong_call_is_refused_with_a_reason() {
        let folder = tempfile::tempdir().unwrap();
        let link = link(folder.path(), "someone.one");
        for (call, params) in [
            ("store.open", json!({})),
            ("store.room", json!({"module": "someone.two"})),
            ("job.propose", json!({})),
            ("store.get", json!({})),
            ("store.get", json!({"name": "x", "module": "someone.two"})),
            ("store.notes", json!({"limit": 0})),
            ("store.set", json!({"name": "eef:person/x", "data": true})),
            (
                "store.get",
                json!({"name": "x", "person": "../someone.two"}),
            ),
            ("people.add", json!({"name": "x"})),
            ("people.remove", json!({"person": "x"})),
        ] {
            assert!(ask(&link, call, params)["error"].is_string(), "{call}");
        }
        assert!(link.answer(b"hello", 1).is_err());
        assert!(link.answer(br#"{"call":"store.get"}"#, 1).is_err());
    }

    #[test]
    fn many_notes_still_fit_in_one_line() {
        let folder = tempfile::tempdir().unwrap();
        let link = link(folder.path(), "someone.one");
        for n in 0..40 {
            let data = json!({"n": n, "text": "x".repeat(60_000)});
            ask(&link, "store.add", json!({"kind": "said", "data": data}));
        }
        let answer = ask(&link, "store.notes", json!({"limit": 40}));
        assert!(answer.to_string().len() < MAX_LINE_BYTES);
        let notes = answer["result"]["notes"].as_array().unwrap();
        assert!((10..40).contains(&notes.len()), "{}", notes.len());
        assert_eq!(notes.last().unwrap()["change"]["data"]["n"], 39);
    }

    #[tokio::test]
    async fn lines_are_answered_in_order_until_the_program_stops() {
        let folder = tempfile::tempdir().unwrap();
        let (program, here) = tokio::io::duplex(4096);
        let (from, to) = tokio::io::split(here);
        let served = tokio::spawn(link(folder.path(), "someone.one").serve(from, to));
        let (answers, mut asks) = tokio::io::split(program);
        asks.write_all(
            b"{\"id\":1,\"call\":\"store.set\",\"params\":{\"name\":\"a\",\"data\":1}}\n\n{\"id\":2,\"call\":\"store.get\",\"params\":{\"name\":\"a\"}}\n",
        )
        .await
        .unwrap();
        let mut answers = BufReader::new(answers).lines();
        for expected in [
            json!({"id": 1, "result": {}}),
            json!({"id": 2, "result": {"data": 1}}),
        ] {
            let line = answers.next_line().await.unwrap().unwrap();
            assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), expected);
        }
        asks.shutdown().await.unwrap();
        served.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_moment_is_told_once_and_only_when_it_is_known_to_be_due_here() {
        let folder = tempfile::tempdir().unwrap();
        let link = link(folder.path(), "someone.one");
        let person = ask(&link, "people.add", json!({}))["result"]["person"].clone();
        for (person, name, at) in [
            (&Value::Null, "past", json!(5)),
            (&person, "theirs", json!(6)),
            (&Value::Null, "cancelled", json!(7)),
            (&Value::Null, "cancelled", Value::Null),
            (&Value::Null, "far", json!(1_u64 << 50)),
        ] {
            let params = json!({"person": person, "name": name, "at_ms": at});
            assert!(ask(&link, "wake.at", params)["error"].is_null());
        }
        // Another PC may have told it while this one was off.
        assert_eq!(link.moments(100).unwrap(), (vec![], LOOK));
        let stores = link.host.stores.clone();
        stores.test_alone();
        let (program, here) = tokio::io::duplex(4096);
        let (from, to) = tokio::io::split(here);
        let served = tokio::spawn(link.serve(from, to));
        let (events, mut asks) = tokio::io::split(program);
        let mut events = BufReader::new(events).lines();
        for expected in [
            json!({"event": "time", "person": null, "name": "past", "at_ms": 5}),
            json!({"event": "time", "person": person, "name": "theirs", "at_ms": 6}),
        ] {
            let line = events.next_line().await.unwrap().unwrap();
            assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), expected);
        }
        // Nothing else comes, and a line in two parts is still one.
        asks.write_all(b"{\"id\":1,\"call\":").await.unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        asks.write_all(b"\"people.list\"}\n").await.unwrap();
        let line = events.next_line().await.unwrap().unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["result"]["people"], json!([person]));
        asks.shutdown().await.unwrap();
        served.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn work_stops_when_the_person_needs_the_pc() {
        let started = std::time::Instant::now();
        let later = || started.elapsed() >= Duration::from_millis(500);
        let work = |seconds| async move {
            tokio::time::sleep(Duration::from_secs(seconds)).await;
            "done"
        };
        assert_eq!(unless(later, work(60)).await, None);
        assert!(started.elapsed() < Duration::from_secs(20));
        assert_eq!(unless(|| false, work(1)).await, Some("done"));
        assert_eq!(unless(|| true, async { "too late" }).await, None);
    }

    #[tokio::test]
    async fn a_model_answers_later_and_only_after_a_yes() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let link = link(folder.path(), "someone.one");
        let (program, here) = tokio::io::duplex(1 << 16);
        let (from, to) = tokio::io::split(here);
        let served = tokio::spawn(link.serve(from, to));
        let (answers, mut asks) = tokio::io::split(program);
        let mut answers = BufReader::new(answers).lines();
        let run = |id: u64, params: Value| {
            format!(
                "{}\n",
                json!({"id": id, "call": "model.run", "params": params})
            )
        };
        let hello = json!({"messages": [{"role": "user", "content": "hello"}]});
        asks.write_all(run(1, hello.clone()).as_bytes())
            .await
            .unwrap();
        let line = answers.next_line().await.unwrap().unwrap();
        assert!(
            line.contains("eefn modules permit someone.one models"),
            "{line}"
        );

        crate::module_uses::set(&config, "someone.one", "models", true).unwrap();
        for wrong in [
            json!({"messages": []}),
            json!({"messages": [{"role": "root", "content": "x"}]}),
            json!({"messages": hello["messages"], "model": "any"}),
            json!({"messages": hello["messages"], "max_tokens": 0}),
        ] {
            asks.write_all(run(2, wrong).as_bytes()).await.unwrap();
            let line = answers.next_line().await.unwrap().unwrap();
            assert!(line.contains("\"error\""), "{line}");
        }
        // Other calls are answered while it thinks; a second question is not.
        asks.write_all(run(3, hello.clone()).as_bytes())
            .await
            .unwrap();
        asks.write_all(run(4, hello).as_bytes()).await.unwrap();
        asks.write_all(b"{\"id\":5,\"call\":\"people.list\"}\n")
            .await
            .unwrap();
        let mut seen = vec![];
        for _ in 0..3 {
            let line = answers.next_line().await.unwrap().unwrap();
            let answer: Value = serde_json::from_str(&line).unwrap();
            seen.push((answer["id"].clone(), answer["result"]["text"].clone()));
        }
        assert_eq!(
            seen,
            [
                (json!(4), Value::Null),
                (json!(5), Value::Null),
                (json!(3), json!("hello"))
            ]
        );
        asks.shutdown().await.unwrap();
        served.await.unwrap().unwrap();
    }

    #[test]
    fn silence_and_a_fan_are_not_speech() {
        // `level` says how loud it is at a moment, in seconds.
        let wav = |level: &dyn Fn(f64) -> f64| {
            let mut wav = vec![0; 44];
            for at in 0..16_000 * 8 {
                let time = f64::from(at) / 16_000.0;
                let tone = (time * 200.0 * std::f64::consts::TAU).sin();
                wav.extend(((tone * level(time)) as i16).to_le_bytes());
            }
            wav
        };
        assert!(!someone_speaks(&[]));
        assert!(!someone_speaks(&wav(&|_| 0.0)));
        assert!(!someone_speaks(&wav(&|_| 20.0)));
        assert!(!someone_speaks(&wav(&|_| 3000.0)));
        let word = |from: f64, long: f64, loud: f64| {
            move |time: f64| {
                if (from..from + long).contains(&time) {
                    loud
                } else {
                    30.0
                }
            }
        };
        assert!(someone_speaks(&wav(&word(2.0, 0.5, 2000.0))));
        assert!(someone_speaks(&wav(&word(0.5, 5.0, 600.0))));
        assert!(!someone_speaks(&wav(&word(2.0, 0.05, 2000.0))));
    }

    #[tokio::test]
    async fn a_model_sees_and_hears_only_after_a_yes_for_that() {
        use crate::module_commands::{Choice, set};
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let link = link(folder.path(), "someone.one");
        crate::module_uses::set(&config, "someone.one", "models", true).unwrap();
        let with = |sense: &str| json!({"messages": [{"role": "user", "content": "what is this"}], "sense": sense});
        let refused = |sense| link.think(with(sense)).err().map(|e| e.to_string());
        assert!(
            refused("screen")
                .unwrap()
                .contains("someone.one screen.capture allow")
        );
        assert!(refused("keyboard").is_some());
        set(&config, "someone.one", "screen.capture", Choice::Allow).unwrap();
        assert_eq!(refused("screen"), None);
        for other in ["camera", "microphone"] {
            assert!(
                refused(other).unwrap().contains("not allowed yet"),
                "{other}"
            );
        }
        set(&config, "someone.one", "screen.capture", Choice::Off).unwrap();
        assert!(refused("screen").is_some());
        let answer = link
            .think(json!({"messages": with("screen")["messages"]}))
            .unwrap();
        assert_eq!(answer.await.unwrap()["text"], "what is this");
    }

    #[tokio::test]
    async fn a_node_that_went_is_told_soon() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let on = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut link = link(folder.path(), "someone.one");
        let there = on.clone();
        link.host.nodes = Arc::new(move || {
            let on = there.load(std::sync::atomic::Ordering::Relaxed);
            Box::pin(async move { Ok(json!({"nodes": [{"node": "b", "connected": on}]})) })
        });
        crate::module_uses::set(&config, "someone.one", "status", true).unwrap();
        let (tell, mut told) = tokio::sync::mpsc::channel(8);
        let watch = tokio::spawn(link.watch_nodes(tell));
        assert_eq!(told.recv().await.unwrap()["nodes"][0]["connected"], true);
        let start = tokio::time::Instant::now();
        on.store(false, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(told.recv().await.unwrap()["nodes"][0]["connected"], false);
        assert!(start.elapsed() < TELL_NODES);
        watch.abort();
    }

    #[tokio::test]
    async fn how_the_nodes_are_is_told_only_after_a_yes() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let link = link(folder.path(), "someone.one");
        let (here, program) = tokio::io::duplex(1 << 16);
        let (from, to) = tokio::io::split(here);
        let served = tokio::spawn(link.serve(from, to));
        let (answers, mut asks) = tokio::io::split(program);
        let mut answers = BufReader::new(answers).lines();
        let long = TELL_NODES * 3;
        assert!(
            tokio::time::timeout(long, answers.next_line())
                .await
                .is_err()
        );
        crate::module_uses::set(&config, "someone.one", "status", true).unwrap();
        for _ in 0..2 {
            let line = answers.next_line().await.unwrap().unwrap();
            let event: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(event["event"], "status");
            assert_eq!(event["nodes"][0]["cpu"], 0.5);
            assert!(event["turn"].is_boolean());
        }
        crate::module_uses::set(&config, "someone.one", "status", false).unwrap();
        assert!(
            tokio::time::timeout(long, answers.next_line())
                .await
                .is_err()
        );
        asks.shutdown().await.unwrap();
        served.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn work_is_asked_for_after_a_yes_and_its_end_is_told_once() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let mut link = link(folder.path(), "someone.one");
        // A coordinator with an owner who allows the first job and refuses
        // the second one.
        let seen = Arc::new(std::sync::Mutex::new(vec![]));
        let asks_seen = seen.clone();
        link.host.works = Arc::new(move |ask| {
            let mut seen = asks_seen.lock().unwrap();
            let answer = match ask {
                Ask::Propose { module, job, .. } => {
                    assert_eq!(module, "someone.one");
                    seen.push(job);
                    json!({})
                }
                Ask::Look { jobs, .. } => {
                    let done =
                        json!({"state": "succeeded", "parts": [{"part": "look", "data": 7}]});
                    let states = jobs.iter().map(|job| {
                        let first = seen.first() == Some(job);
                        (job.clone(), if first { done.clone() } else { Value::Null })
                    });
                    json!({"jobs": states.collect::<serde_json::Map<_, _>>()})
                }
                Ask::Commands { .. } => json!({"nodes": []}),
                Ask::Withdraw { .. } => json!({}),
            };
            Box::pin(async move { Ok(answer) })
        });
        let (program, here) = tokio::io::duplex(1 << 16);
        let (from, to) = tokio::io::split(here);
        let served = tokio::spawn(link.serve(from, to));
        let (answers, mut asks) = tokio::io::split(program);
        let mut answers = BufReader::new(answers).lines();
        let propose = json!({"id": 1, "call": "job.propose", "params": {"title": "Look",
            "parts": [{"part": "look", "node": "device-1", "capability": "system.info",
                "action": "run"}]}});
        let line = format!("{propose}\n");
        asks.write_all(line.as_bytes()).await.unwrap();
        let refused = answers.next_line().await.unwrap().unwrap();
        assert!(refused.contains("permit someone.one jobs"), "{refused}");
        assert!(seen.lock().unwrap().is_empty());
        crate::module_uses::set(&config, "someone.one", "jobs", true).unwrap();
        for end in ["succeeded", "refused"] {
            asks.write_all(line.as_bytes()).await.unwrap();
            let mut next = async || -> Value {
                serde_json::from_str(&answers.next_line().await.unwrap().unwrap()).unwrap()
            };
            let answer = next().await;
            let event = next().await;
            assert_eq!(event["event"], "job");
            assert_eq!(event["job"], answer["result"]["job"]);
            assert_eq!(event["state"], end);
            assert_eq!(event["parts"][0]["data"] == 7, end == "succeeded");
        }
        let quiet = module_work::LOOK * 6;
        assert!(
            tokio::time::timeout(quiet, answers.next_line())
                .await
                .is_err()
        );
        asks.shutdown().await.unwrap();
        served.await.unwrap().unwrap();
    }

    #[test]
    fn a_module_knows_what_it_may_use_and_shows_notices_after_a_yes() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let link = link(folder.path(), "someone.one");
        let about = ask(&link, "about", json!({}));
        assert_eq!(
            about["result"],
            json!({"node": "here", "module": "someone.one", "uses": []})
        );
        let notice = || ask(&link, "notice.show", json!({"title": "Hello"}));
        assert!(
            notice()["error"]
                .as_str()
                .unwrap()
                .contains("someone.one notices")
        );
        crate::module_uses::set(&config, "someone.one", "notices", true).unwrap();
        assert_eq!(
            ask(&link, "about", json!({}))["result"]["uses"],
            json!(["notices"])
        );
        for _ in 0..MAX_NOTICES {
            assert_eq!(notice()["error"], Value::Null);
        }
        assert!(notice()["error"].is_string());
        let list = crate::notifications::Action::List {};
        let from = crate::modules::Origin::Local;
        let shown = crate::notifications::execute(&config, &list, "local", from).unwrap();
        assert_eq!(shown["notices"][0]["sender"], "someone.one");
    }

    #[test]
    fn notes_of_one_kind_are_found_among_the_rest() {
        let folder = tempfile::tempdir().unwrap();
        let link = link(folder.path(), "someone.one");
        for (kind, data) in [("fact", "a"), ("said", "b"), ("fact", "c"), ("said", "d")] {
            ask(&link, "store.add", json!({"kind": kind, "data": data}));
        }
        let facts = |limit: u32| {
            let answer = ask(
                &link,
                "store.notes",
                json!({"kind": "fact", "limit": limit}),
            );
            let notes = answer["result"]["notes"].as_array().unwrap().clone();
            notes
                .iter()
                .map(|n| n["change"]["data"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(facts(9), ["a", "c"]);
        assert_eq!(facts(1), ["c"]);
    }

    #[test]
    fn a_module_shows_over_the_screen_only_after_a_yes() {
        let folder = tempfile::tempdir().unwrap();
        let link = link(folder.path(), "someone.one");
        let show = json!({"name": "timer", "text": "3 minutes left"});
        let no = ask(&link, "overlay.show", show.clone())["error"].to_string();
        assert!(no.contains("permit someone.one overlay"), "{no}");
        crate::module_uses::set(&link.config, "someone.one", "overlay", true).unwrap();
        let yes = ask(&link, "overlay.show", show);
        assert_eq!(yes["result"]["shown"], true, "{yes}");
        let hidden = ask(&link, "overlay.hide", json!({"name": "timer"}));
        assert_eq!(hidden["result"]["hidden"], true);
    }

    #[tokio::test]
    async fn a_program_shows_a_page_and_hears_what_is_done_there() {
        use crate::module_views::Command;
        let folder = tempfile::tempdir().unwrap();
        let link = link(folder.path(), "someone.one");
        let views = link.host.views.clone();
        let (program, here) = tokio::io::duplex(1 << 16);
        let (from, to) = tokio::io::split(here);
        let served = tokio::spawn(link.serve(from, to));
        let (answers, mut asks) = tokio::io::split(program);
        let mut answers = BufReader::new(answers).lines();
        let show = json!({"id": 1, "call": "page.show", "params": {"title": "One", "blocks":
            [{"type": "ask", "name": "say", "label": "Write", "button": "Send"}]}});
        asks.write_all(format!("{show}\n").as_bytes())
            .await
            .unwrap();
        let line = answers.next_line().await.unwrap().unwrap();
        assert_eq!(line, r#"{"id":1,"result":{}}"#);
        let say = Command::Do {
            module: "someone.one".into(),
            name: "say".into(),
            value: "hello".into(),
        };
        views.execute(say).await.unwrap();
        let line = answers.next_line().await.unwrap().unwrap();
        let event: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            event,
            json!({"event": "page", "name": "say", "value": "hello"})
        );
        asks.shutdown().await.unwrap();
        served.await.unwrap().unwrap();
        let pages = views.execute(Command::List {}).await.unwrap();
        assert_eq!(pages["pages"], json!([]));
    }

    #[tokio::test]
    async fn settings_change_only_after_the_person_did_something() {
        use crate::module_uses::{SETTINGS, set};
        use crate::module_views::Command;
        let folder = tempfile::tempdir().unwrap();
        let link = link(folder.path(), "someone.one");
        let (views, config) = (link.host.views.clone(), link.config.clone());
        let (program, here) = tokio::io::duplex(1 << 16);
        let (from, to) = tokio::io::split(here);
        let served = tokio::spawn(link.serve(from, to));
        let (answers, mut asks) = tokio::io::split(program);
        let mut answers = BufReader::new(answers).lines();
        let mut ask = async |call: &str, params: Value| {
            let line = json!({"id": 1, "call": call, "params": params});
            asks.write_all(format!("{line}\n").as_bytes())
                .await
                .unwrap();
            let line = answers.next_line().await.unwrap().unwrap();
            let mut line: Value = serde_json::from_str(&line).unwrap();
            // What the person did comes before the answer.
            if line["event"] == "page" {
                let next = answers.next_line().await.unwrap().unwrap();
                line = serde_json::from_str(&next).unwrap();
            }
            line
        };
        let camera = json!({"what": {"permission": {"feature": "camera", "on": true}},
            "why": "needed"});
        let refused = ask("settings.show", json!({})).await;
        assert!(refused["error"].as_str().unwrap().contains("not allowed"));
        set(&config, "someone.one", SETTINGS, true).unwrap();
        let shown = ask("settings.show", json!({})).await;
        assert_eq!(shown["result"]["changed"], false);
        let alone = ask("settings.change", camera.clone()).await;
        assert!(alone["error"].as_str().unwrap().contains("the person"));
        let say = Command::Do {
            module: "someone.one".into(),
            name: "say".into(),
            value: "look through my camera".into(),
        };
        views.execute(say).await.unwrap();
        // It reaches the program first.
        ask("about", json!({})).await;
        let changed = ask("settings.change", camera).await;
        assert_eq!(changed["result"]["changed"], true);
        let writes = json!({"what": {"permission": {"feature": "filesystem_write", "on": true}},
            "why": "asked"});
        assert!(ask("settings.change", writes).await["error"].is_string());
        drop(ask);
        asks.shutdown().await.unwrap();
        served.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_program_that_breaks_the_rules_is_cut_off() {
        let folder = tempfile::tempdir().unwrap();
        let long = vec![b'x'; MAX_LINE_BYTES + 10];
        for bad in [&b"not json\n"[..], &long] {
            let link = link(folder.path(), "someone.one");
            assert!(link.serve(bad, tokio::io::sink()).await.is_err());
        }
    }
}
