//! What a module's program shows to the person at this PC, and what they do
//! there (docs/MODULE-LINK.md). A module describes its page in blocks and the
//! dashboard draws them, so a module brings no code of its own into the page.
//! What it shows is only in memory here, and only this Windows account can
//! read it: it may be private.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{mpsc, watch};

/// The local owner command, the same path on the eef node and coordinator.
pub const COMMAND_PATH: &str = "/api/commands/module-views";
const MAX_VIEW_BYTES: usize = 256 * 1024;
const MAX_BLOCKS: usize = 64;
const MAX_ENTRIES: usize = 300;
const MAX_BUTTONS: usize = 8;
const MAX_VALUE_BYTES: usize = 16 * 1024;
/// How much a person can do before the program has looked at any of it.
const MAX_WAITING: usize = 64;
/// How long at most a question for something newer stays open.
const WAIT: Duration = Duration::from_secs(25);

/// `page.show`: the whole page, in place of what was there.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct View {
    title: String,
    /// A word or number beside the page's name, such as how much is new.
    #[serde(default)]
    badge: String,
    blocks: Vec<Block>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Block {
    Heading {
        text: String,
    },
    Text {
        text: String,
        /// Less important than the rest.
        #[serde(default)]
        quiet: bool,
    },
    /// What was said, oldest first.
    Thread {
        entries: Vec<Entry>,
    },
    List {
        items: Vec<Item>,
    },
    Buttons {
        buttons: Vec<Button>,
    },
    /// A field to write in.
    Ask {
        name: String,
        label: String,
        button: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    /// Who said it; left out for something that happened.
    #[serde(default)]
    from: Option<String>,
    /// Said by the person looking at the page.
    #[serde(default)]
    mine: bool,
    text: String,
    #[serde(default)]
    at_ms: Option<u64>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Item {
    id: String,
    title: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    buttons: Vec<Button>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Button {
    name: String,
    label: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    kind: ButtonKind,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum ButtonKind {
    #[default]
    Plain,
    /// The one most people want.
    Main,
    /// Removes something.
    Remove,
}

fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

impl View {
    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=64).contains(&self.title.chars().count()) && self.badge.chars().count() <= 16,
            "a page has a title of 1 to 64 characters and a badge of at most 16"
        );
        ensure!(
            self.blocks.len() <= MAX_BLOCKS,
            "at most {MAX_BLOCKS} blocks"
        );
        let buttons = |buttons: &[Button]| {
            ensure!(
                buttons.len() <= MAX_BUTTONS,
                "at most {MAX_BUTTONS} buttons together"
            );
            ensure!(
                buttons
                    .iter()
                    .all(|b| valid_name(&b.name) && !b.label.trim().is_empty()),
                "a button has a plain name and a label"
            );
            Ok(())
        };
        for block in &self.blocks {
            match block {
                Block::Heading { .. } | Block::Text { .. } => {}
                Block::Thread { entries } => {
                    ensure!(
                        entries.len() <= MAX_ENTRIES,
                        "at most {MAX_ENTRIES} entries"
                    );
                    ensure!(
                        entries.iter().all(|e| valid_name(&e.id)),
                        "entries have ids"
                    );
                }
                Block::List { items } => {
                    ensure!(items.len() <= MAX_ENTRIES, "at most {MAX_ENTRIES} items");
                    for item in items {
                        ensure!(valid_name(&item.id), "items have ids");
                        buttons(&item.buttons)?;
                    }
                }
                Block::Buttons { buttons: all } => buttons(all)?,
                Block::Ask {
                    name,
                    label,
                    button,
                } => ensure!(
                    valid_name(name) && !label.trim().is_empty() && !button.trim().is_empty(),
                    "a field has a plain name, a label and a button"
                ),
            }
        }
        ensure!(
            serde_json::to_vec(self)?.len() <= MAX_VIEW_BYTES,
            "a page is at most {MAX_VIEW_BYTES} bytes"
        );
        Ok(())
    }
}

/// What the person at this PC, or their dashboard, asks for.
#[derive(Clone, Debug, clap::Subcommand, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// The modules that show a page now.
    List {},
    /// One page. With `after`, the answer waits a while for something newer
    /// than that revision.
    Show {
        module: String,
        #[arg(long)]
        #[serde(default)]
        after: Option<u64>,
    },
    /// Press a button, or send what is in a field.
    Do {
        module: String,
        name: String,
        #[arg(default_value = "")]
        #[serde(default)]
        value: String,
    },
}

struct Open {
    line: u64,
    revision: u64,
    view: Option<View>,
    done: mpsc::Sender<Value>,
}

/// The pages of the modules running here.
pub struct Views {
    open: Mutex<BTreeMap<String, Open>>,
    /// Pages someone has open: how many wait for news, and until when one
    /// that just got some still counts.
    watched: Mutex<BTreeMap<String, (usize, std::time::Instant)>>,
    changed: watch::Sender<u64>,
}

impl Default for Views {
    fn default() -> Self {
        // Revisions go on counting after a restart of eefn, so a page that is
        // open in a browser sees that something is new.
        Self {
            open: Mutex::default(),
            watched: Mutex::default(),
            changed: watch::Sender::new(crate::protocol::now_ms()),
        }
    }
}

/// One running program's page. It is gone when the program is.
pub struct Line {
    views: Arc<Views>,
    module: String,
    line: u64,
    pub done: mpsc::Receiver<Value>,
}

impl Drop for Line {
    fn drop(&mut self) {
        let mut open = self.views.lock();
        if open.get(&self.module).is_some_and(|o| o.line == self.line) {
            open.remove(&self.module);
            drop(open);
            self.views.next();
        }
    }
}

/// Between two questions of an open page.
const STILL_OPEN: std::time::Duration = std::time::Duration::from_secs(4);

struct Watching<'a>(&'a Views, String);

impl Drop for Watching<'_> {
    fn drop(&mut self) {
        let mut watched = self.0.watched.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = watched.get_mut(&self.1) {
            *entry = (
                entry.0.saturating_sub(1),
                std::time::Instant::now() + STILL_OPEN,
            );
        }
    }
}

impl Views {
    /// Whether the module's page is open in front of someone. A dashboard
    /// asks for news only while its page is visible.
    pub fn is_watched(&self, module: &str) -> bool {
        let watched = self.watched.lock().unwrap_or_else(|p| p.into_inner());
        let now = std::time::Instant::now();
        watched
            .get(module)
            .is_some_and(|(waiting, until)| *waiting > 0 || now < *until)
    }

    /// Only for a module with a page, so the list cannot grow.
    fn watching(&self, module: &str) -> Option<Watching<'_>> {
        self.lock().contains_key(module).then(|| {
            let mut watched = self.watched.lock().unwrap_or_else(|p| p.into_inner());
            let now = std::time::Instant::now();
            watched.entry(module.to_owned()).or_insert((0, now)).0 += 1;
            Watching(self, module.to_owned())
        })
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Open>> {
        self.open
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn next(&self) -> u64 {
        let mut now = 0;
        self.changed.send_modify(|revision| {
            *revision += 1;
            now = *revision;
        });
        now
    }

    pub fn open(self: &Arc<Self>, module: &str) -> Line {
        let (sender, done) = mpsc::channel(MAX_WAITING);
        let line = self.next();
        let open = Open {
            line,
            revision: line,
            view: None,
            done: sender,
        };
        self.lock().insert(module.to_owned(), open);
        Line {
            views: self.clone(),
            module: module.to_owned(),
            line,
            done,
        }
    }

    pub fn show(&self, module: &str, view: View) -> Result<()> {
        view.validate()?;
        {
            let mut open = self.lock();
            let open = open.get_mut(module).context("the module has no page now")?;
            open.view = Some(view);
            // Taken while the list is held, so no reader sees the new page
            // under an older number.
            open.revision = self.next();
        }
        Ok(())
    }

    fn page(&self, module: &str) -> Value {
        match self.lock().get(module) {
            Some(Open {
                view: Some(view),
                revision,
                ..
            }) => {
                json!({"schema_version": 1, "module": module, "revision": revision, "view": view})
            }
            _ => json!({"schema_version": 1, "module": module, "revision": 0, "view": null}),
        }
    }

    pub async fn execute(&self, command: Command) -> Result<Value> {
        match command {
            Command::List {} => {
                let open = self.lock();
                let pages = open.iter().filter_map(|(module, open)| {
                    let view = open.view.as_ref()?;
                    Some(
                        json!({"module": module, "title": view.title, "badge": view.badge,
                        "revision": open.revision}),
                    )
                });
                Ok(json!({"schema_version": 1, "pages": pages.collect::<Vec<_>>()}))
            }
            Command::Show { module, after } => {
                let _open = after.and_then(|_| self.watching(&module));
                let mut changed = self.changed.subscribe();
                let newer = async {
                    loop {
                        let page = self.page(&module);
                        if after.is_none_or(|after| page["revision"] != after) {
                            return page;
                        }
                        if changed.changed().await.is_err() {
                            return page;
                        }
                    }
                };
                Ok(match tokio::time::timeout(WAIT, newer).await {
                    Ok(page) => page,
                    Err(_) => self.page(&module),
                })
            }
            Command::Do {
                module,
                name,
                value,
            } => {
                ensure!(
                    valid_name(&name),
                    "that is not the name of a button or field"
                );
                ensure!(
                    value.len() <= MAX_VALUE_BYTES,
                    "that is too long: at most {MAX_VALUE_BYTES} bytes"
                );
                let done = self
                    .lock()
                    .get(&module)
                    .map(|open| open.done.clone())
                    .context("that module is not running now")?;
                let event = json!({"event": "page", "name": name, "value": value});
                done.try_send(event)
                    .ok()
                    .context("that module is not keeping up; try again in a moment")?;
                Ok(json!({"schema_version": 1, "sent": true}))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(text: &str) -> View {
        serde_json::from_value(json!({"title": "Test", "badge": "2", "blocks": [
            {"type": "thread", "entries": [{"id": "1", "from": "you", "mine": true, "text": text}]},
            {"type": "list", "items": [{"id": "a", "title": "One", "buttons":
                [{"name": "forget", "label": "Forget", "value": "a", "kind": "remove"}]}]},
            {"type": "ask", "name": "say", "label": "Write", "button": "Send"}]}))
        .unwrap()
    }

    #[tokio::test]
    async fn a_page_is_there_while_its_program_runs() {
        let views = Arc::new(Views::default());
        let list = async || views.execute(Command::List {}).await.unwrap()["pages"].clone();
        let show = |after| Command::Show {
            module: "someone.one".into(),
            after,
        };
        let press = |name: &str| Command::Do {
            module: "someone.one".into(),
            name: name.into(),
            value: "hello".into(),
        };
        assert!(views.show("someone.one", view("x")).is_err());
        assert!(views.execute(press("say")).await.is_err());

        let mut line = views.open("someone.one");
        assert_eq!(list().await, json!([]), "nothing is shown yet");
        views.show("someone.one", view("first")).unwrap();
        assert_eq!(list().await[0]["title"], "Test");
        let first = views.execute(show(None)).await.unwrap();
        assert_eq!(first["view"]["blocks"][0]["entries"][0]["text"], "first");

        // Someone who has seen it is told when there is something newer.
        assert!(!views.is_watched("someone.one"), "one look is not open");
        let seen = first["revision"].as_u64();
        let (next, _) = tokio::join!(views.execute(show(seen)), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(views.is_watched("someone.one"));
            views.show("someone.one", view("second")).unwrap();
        });
        let next = next.unwrap();
        assert_eq!(next["view"]["blocks"][0]["entries"][0]["text"], "second");
        assert!(views.is_watched("someone.one"), "until it asks again");
        assert!(!views.is_watched("someone.other"));

        views.execute(press("say")).await.unwrap();
        assert_eq!(
            line.done.recv().await.unwrap(),
            json!({"event": "page", "name": "say", "value": "hello"})
        );
        assert!(views.execute(press("no name")).await.is_err());
        for _ in 0..MAX_WAITING {
            views.execute(press("say")).await.unwrap();
        }
        assert!(views.execute(press("say")).await.is_err(), "it is full");

        // A program that was started again has its own page; the end of the
        // one before does not close it.
        let again = views.open("someone.one");
        views.show("someone.one", view("again")).unwrap();
        drop(line);
        assert_eq!(list().await[0]["module"], "someone.one");
        drop(again);
        assert_eq!(list().await, json!([]));
        assert_eq!(
            views.execute(show(None)).await.unwrap()["view"],
            Value::Null
        );
    }

    #[test]
    fn a_page_holds_only_known_and_bounded_blocks() {
        view("fine").validate().unwrap();
        for wrong in [
            json!({"title": "", "blocks": []}),
            json!({"title": "T", "blocks": [{"type": "html", "text": "<b>"}]}),
            json!({"title": "T", "blocks": [{"type": "text", "text": "x", "script": "y"}]}),
            json!({"title": "T", "blocks": [{"type": "ask", "name": "a b", "label": "L", "button": "B"}]}),
            json!({"title": "T", "blocks": [{"type": "text", "text": "x".repeat(MAX_VIEW_BYTES)}]}),
            json!({"title": "T", "blocks": vec![json!({"type": "text", "text": "x"}); MAX_BLOCKS + 1]}),
        ] {
            let read = serde_json::from_value::<View>(wrong.clone());
            assert!(read.is_err() || read.unwrap().validate().is_err());
        }
    }
}
