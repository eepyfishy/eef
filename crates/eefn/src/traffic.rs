//! How many bytes eef sent to and got from each eef node, and what for.
//! Counts only eef's own messages, never the rest of what the PC does online.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

/// What a message was for, as the pages show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Use {
    Models,
    Media,
    Chat,
    Modules,
    SpeedTest,
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bytes {
    /// From this coordinator to the eef node.
    pub sent: u64,
    pub received: u64,
}

impl Bytes {
    pub fn add(&mut self, other: Bytes) {
        self.sent = self.sent.saturating_add(other.sent);
        self.received = self.received.saturating_add(other.received);
    }
}

pub type Counts = HashMap<(String, Use), Bytes>;

/// Requests remembered to know what their answer was for.
const MAX_OPEN: usize = 1024;

#[derive(Default)]
struct State {
    counts: Counts,
    open: HashMap<String, Use>,
    order: VecDeque<String>,
}

/// Counts until someone takes the counts.
#[derive(Default)]
pub struct Meter(Mutex<State>);

/// What a message names itself; an answer names only its request.
fn named(message: &Value) -> Option<Use> {
    if message.pointer("/params/reply_bytes").is_some() {
        return Some(Use::SpeedTest);
    }
    let name = ["/capability", "/grant/capability", "/kind"]
        .iter()
        .find_map(|place| message.pointer(place)?.as_str())?;
    Some(match name.split('.').next().unwrap_or_default() {
        "llm" | "vlm" | "stt" | "lend" => Use::Models,
        "camera" | "screen" | "audio" | "tts" => Use::Media,
        "chat" | "filesystem" => Use::Chat,
        "store" | "module" | "modules" => Use::Modules,
        _ => Use::Other,
    })
}

impl Meter {
    pub fn sent(&self, node: &str, message: &Value, bytes: usize) {
        self.count(
            node,
            message,
            Bytes {
                sent: bytes as u64,
                received: 0,
            },
        );
    }

    pub fn received(&self, node: &str, message: &Value, bytes: usize) {
        self.count(
            node,
            message,
            Bytes {
                sent: 0,
                received: bytes as u64,
            },
        );
    }

    fn count(&self, node: &str, message: &Value, bytes: Bytes) {
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let id = message["id"].as_str().filter(|id| id.len() <= 128);
        // Two eef nodes may use the same id.
        let key = id.map(|id| format!("{node}/{id}"));
        let known = key.as_ref().and_then(|key| state.open.get(key).copied());
        let purpose = named(message).or(known).unwrap_or(Use::Other);
        if let Some(key) = key.filter(|_| known.is_none() && purpose != Use::Other) {
            if state.order.len() >= MAX_OPEN
                && let Some(oldest) = state.order.pop_front()
            {
                state.open.remove(&oldest);
            }
            state.order.push_back(key.clone());
            state.open.insert(key, purpose);
        }
        state
            .counts
            .entry((node.into(), purpose))
            .or_default()
            .add(bytes);
    }

    pub fn take(&self) -> Counts {
        std::mem::take(&mut self.0.lock().unwrap_or_else(|p| p.into_inner()).counts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_answer_counts_for_what_was_asked() {
        let meter = Meter::default();
        let ask = json!({"type":"execute_grant","id":"a","grant":{"capability":"llm.infer"}});
        meter.sent("one", &ask, 100);
        meter.received("one", &json!({"type":"response","id":"a"}), 900);
        // The same id at another eef node is something else.
        meter.received("two", &json!({"type":"response","id":"a"}), 7);
        meter.received(
            "two",
            &json!({"type":"submit","id":"b","kind":"chat.send"}),
            30,
        );
        meter.sent("two", &json!({"type":"submission_result","id":"b"}), 5);
        let ping = json!({"type":"request","id":"c","capability":"system.ping","params":{"reply_bytes":9}});
        meter.sent("two", &ping, 50);
        let counts = meter.take();
        let of = |node: &str, what| counts.get(&(node.to_owned(), what)).copied();
        let bytes = |sent, received| Some(Bytes { sent, received });
        assert_eq!(of("one", Use::Models), bytes(100, 900));
        assert_eq!(of("two", Use::Other), bytes(0, 7));
        assert_eq!(of("two", Use::Chat), bytes(5, 30));
        assert_eq!(of("two", Use::SpeedTest), bytes(50, 0));
        assert!(meter.take().is_empty());
    }

    #[test]
    fn remembers_only_so_many_requests() {
        let meter = Meter::default();
        for id in 0..MAX_OPEN + 10 {
            let ask = json!({"id":id.to_string(),"capability":"llm.infer"});
            meter.sent("one", &ask, 1);
        }
        let state = meter.0.lock().unwrap();
        assert_eq!((state.open.len(), state.order.len()), (MAX_OPEN, MAX_OPEN));
    }
}
