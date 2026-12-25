//! The line between a module's helper program and eefn (docs/MODULE-LINK.md):
//! JSON lines over the program's own input and output. eefn started the
//! program and holds both ends, so it knows which module is asking, and a
//! sandboxed one needs no network or port for it.
use crate::shared_store::{Id, RESERVED, SharedStore};
use crate::store_sync::Stores;
use anyhow::{Context, Result, ensure};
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
    #[serde(rename = "people.add")]
    PersonAdd(Nothing),
    #[serde(rename = "people.list")]
    People(Nothing),
    #[serde(rename = "people.remove")]
    PersonRemove(Person),
    #[serde(rename = "wake.at")]
    WakeAt(WakeAt),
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
struct WakeAt {
    #[serde(default)]
    person: Option<String>,
    name: String,
    /// Null when it should not happen any more.
    at_ms: Option<u64>,
}

/// A moment that has come: whose, its name and when it was.
type Due = (Option<String>, String, u64);

/// The newest notes that fit in one line, oldest first.
fn newest(store: &SharedStore, limit: u32) -> Result<Value> {
    ensure!(
        (1..=MAX_NOTES).contains(&limit),
        "ask for 1 to {MAX_NOTES} notes"
    );
    let (mut notes, mut bytes) = (Vec::new(), 0);
    for note in store.notes(limit)?.into_iter().rev() {
        bytes += serde_json::to_vec(&note)?.len() + 1;
        if bytes > MAX_NOTES_BYTES {
            break;
        }
        notes.push(note);
    }
    notes.reverse();
    Ok(json!({"notes": notes}))
}

/// What a module can reach: only its own things.
pub struct Link {
    stores: Arc<Stores>,
    config: PathBuf,
    node: String,
    module: String,
}

impl Link {
    pub fn open(config: &Path, stores: Arc<Stores>, module: &str) -> Result<Self> {
        let settings: Value = serde_json::from_slice(&std::fs::read(config)?)
            .context("this eef node's settings cannot be read")?;
        let node = settings["node_id"]
            .as_str()
            .context("this eef node has no id yet")?;
        // A store that cannot be used stops the program from starting.
        stores.open(config, node, module)?;
        Ok(Self {
            stores,
            config: config.to_owned(),
            node: node.to_owned(),
            module: module.to_owned(),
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
        let store = self.stores.open(&self.config, &self.node, &name)?;
        let store = store.lock().unwrap_or_else(|poison| poison.into_inner());
        use_it(&store)
    }

    fn call(&self, call: Call, now_ms: u64) -> Result<Value> {
        let writes = !matches!(call, Call::Get(_) | Call::Notes(_) | Call::People(_));
        let result = match call {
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
            Call::Notes(Notes { person, limit }) => {
                self.with(person.as_deref(), |store| newest(store, limit))
            }
            Call::Forget(Forget { person, note }) => self.with(person.as_deref(), |store| {
                store.forget(&note, now_ms)?;
                Ok(json!({}))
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
            self.stores.changed();
        }
        Ok(result)
    }

    /// The answer to one line, or an error when it is not a request at all.
    fn answer(&self, line: &[u8], now_ms: u64) -> Result<Value> {
        let Request { id, call, params } =
            serde_json::from_slice(line).context("a line was not a request")?;
        let outcome = serde_json::from_value(json!({"call": call, "params": params}))
            .map_err(anyhow::Error::from)
            .and_then(|call| self.call(call, now_ms));
        Ok(match outcome {
            Ok(result) => json!({"id": id, "result": result}),
            Err(error) => json!({"id": id, "error": format!("{error:#}")}),
        })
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
            let Some(wait) = self.stores.wait(&self.node, &name) else {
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
        self.stores.changed();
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
        let mut news = self.stores.news();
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
                let answer = self.answer(&line, crate::protocol::now_ms())?;
                send(&mut to, &answer).await?;
            }
            line.clear();
        }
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
        Link::open(&config, Arc::default(), module).unwrap()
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
        let stores = link.stores.clone();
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
    async fn a_program_that_breaks_the_rules_is_cut_off() {
        let folder = tempfile::tempdir().unwrap();
        let long = vec![b'x'; MAX_LINE_BYTES + 10];
        for bad in [&b"not json\n"[..], &long] {
            let link = link(folder.path(), "someone.one");
            assert!(link.serve(bad, tokio::io::sink()).await.is_err());
        }
    }
}
