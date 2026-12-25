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
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// The longest line either side sends.
pub const MAX_LINE_BYTES: usize = 1 << 20;
/// Room for the parts of an answer around its notes.
const MAX_NOTES_BYTES: usize = MAX_LINE_BYTES - 64 * 1024;
const MAX_NOTES: u32 = 1000;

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

    /// Answer the program until it closes its output. An error means that it
    /// broke the rules and has to be stopped.
    pub async fn serve(
        self,
        from: impl AsyncRead + Unpin,
        mut to: impl AsyncWrite + Unpin,
    ) -> Result<()> {
        let mut from = BufReader::new(from);
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = (&mut from)
                .take(MAX_LINE_BYTES as u64 + 1)
                .read_until(b'\n', &mut line)
                .await?;
            if read == 0 {
                return Ok(());
            }
            ensure!(line.len() <= MAX_LINE_BYTES, "a line was too long");
            if line.trim_ascii().is_empty() {
                continue;
            }
            let mut answer = serde_json::to_vec(&self.answer(&line, crate::protocol::now_ms())?)?;
            answer.push(b'\n');
            to.write_all(&answer).await?;
            to.flush().await?;
        }
    }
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
    async fn a_program_that_breaks_the_rules_is_cut_off() {
        let folder = tempfile::tempdir().unwrap();
        let long = vec![b'x'; MAX_LINE_BYTES + 10];
        for bad in [&b"not json\n"[..], &long] {
            let link = link(folder.path(), "someone.one");
            assert!(link.serve(bad, tokio::io::sink()).await.is_err());
        }
    }
}
