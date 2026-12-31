//! Data used between this coordinator and each eef node, by day and by what
//! used it (docs/DATA-USE.md). Kept in `data/traffic.json`, only here.
use anyhow::{Result, ensure};
use eefn::traffic::{Bytes, Counts, Use};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

/// Enough for this month and the one before it.
const MAX_DAYS: usize = 62;
const MAX_NODES: usize = 256;

type Day = BTreeMap<String, BTreeMap<Use, Bytes>>;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    schema_version: u32,
    /// By local date, `2026-12-31`.
    days: BTreeMap<String, Day>,
    /// The last speed test of each eef node.
    #[serde(default)]
    speeds: BTreeMap<String, Speed>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Speed {
    /// How the eef node was connected (eefn::server::NodeServer::way).
    pub way: String,
    pub at_ms: u64,
    pub ping_ms: f64,
    pub to_node_mbit: f64,
    pub from_node_mbit: f64,
    pub bytes_used: u64,
}

#[derive(Default)]
struct State {
    saved: Saved,
    changed: bool,
    /// Bytes per second since the last look.
    now: HashMap<String, Bytes>,
}

pub struct Store {
    path: PathBuf,
    state: Mutex<State>,
}

impl Store {
    pub fn new(path: PathBuf) -> Self {
        let saved = read(&path).unwrap_or_else(|error| {
            tracing::warn!(%error, "data use could not be read; counting starts again");
            Saved::default()
        });
        Self {
            path,
            state: Mutex::new(State {
                saved,
                ..State::default()
            }),
        }
    }

    /// Adds what was counted in `over`, under today's local date.
    pub fn add(&self, today: &str, counts: Counts, over: Duration) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut fresh = HashMap::<String, Bytes>::new();
        for ((node, what), bytes) in counts {
            fresh.entry(node.clone()).or_default().add(bytes);
            let day = state.saved.days.entry(today.into()).or_default();
            if day.len() >= MAX_NODES && !day.contains_key(&node) {
                continue;
            }
            day.entry(node)
                .or_default()
                .entry(what)
                .or_default()
                .add(bytes);
            state.changed = true;
        }
        let seconds = over.as_secs_f64().max(0.1);
        let rate = |bytes: u64| (bytes as f64 / seconds) as u64;
        state.now = fresh
            .into_iter()
            .map(|(node, bytes)| {
                let bytes = Bytes {
                    sent: rate(bytes.sent),
                    received: rate(bytes.received),
                };
                (node, bytes)
            })
            .collect();
        while state.saved.days.len() > MAX_DAYS {
            state.saved.days.pop_first();
        }
    }

    pub fn set_speed(&self, node: &str, speed: Speed) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let speeds = &mut state.saved.speeds;
        if speeds.len() < MAX_NODES || speeds.contains_key(node) {
            speeds.insert(node.into(), speed);
            state.changed = true;
        }
    }

    /// Whether this way of connecting was measured at the last test.
    pub fn measured(&self, node: &str, way: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let speed = state.saved.speeds.get(node);
        speed.is_some_and(|speed| speed.way == way)
    }

    pub fn save(&self) -> Result<()> {
        let saved = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if !std::mem::take(&mut state.changed) {
                return Ok(());
            }
            Saved {
                schema_version: 1,
                ..state.saved.clone()
            }
        };
        let written = serde_json::to_vec(&saved)
            .map_err(anyhow::Error::from)
            .and_then(|text| Ok(eefn::atomic_file::write(&self.path, &text)?));
        if written.is_err() {
            self.state.lock().unwrap_or_else(|p| p.into_inner()).changed = true;
        }
        written
    }

    /// One eef node's use: a moment ago, today and this month.
    pub fn view(&self, node: &str, today: &str) -> Value {
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let month = today.get(..7).unwrap_or(today);
        let sum = |prefix: &str| {
            let mut total = Bytes::default();
            let mut uses = BTreeMap::<Use, Bytes>::new();
            for (_, day) in state
                .saved
                .days
                .iter()
                .filter(|(d, _)| d.starts_with(prefix))
            {
                for (what, bytes) in day.get(node).into_iter().flatten() {
                    total.add(*bytes);
                    uses.entry(*what).or_default().add(*bytes);
                }
            }
            json!({"sent":total.sent,"received":total.received,"uses":uses})
        };
        json!({"per_second":state.now.get(node).copied().unwrap_or_default(),
            "today":sum(today),"month":sum(month),"speed":state.saved.speeds.get(node)})
    }
}

fn read(path: &std::path::Path) -> Result<Saved> {
    let text = match std::fs::read(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error.into()),
    };
    let saved: Saved = serde_json::from_slice(&text)?;
    ensure!(saved.schema_version == 1, "unknown data use file");
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(node: &str, what: Use, sent: u64, received: u64) -> Counts {
        [((node.to_owned(), what), Bytes { sent, received })].into()
    }

    #[test]
    fn adds_up_days_and_months_and_survives_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("traffic.json");
        let store = Store::new(path.clone());
        let ten = Duration::from_secs(10);
        store.add("2026-11-30", counts("one", Use::Chat, 1, 1), ten);
        store.add("2026-12-30", counts("one", Use::Models, 100, 200), ten);
        store.add("2026-12-31", counts("one", Use::Models, 1000, 5000), ten);
        store.add("2026-12-31", counts("one", Use::Chat, 10, 20), ten);
        store.save().unwrap();
        let view = store.view("one", "2026-12-31");
        assert_eq!(view["per_second"], json!({"sent":1,"received":2}));
        assert_eq!(view["today"]["sent"], 1010);
        assert!(view["speed"].is_null() && !store.measured("one", "radmin"));
        let speed = Speed {
            way: "radmin".into(),
            at_ms: 5,
            ping_ms: 12.0,
            to_node_mbit: 17.0,
            from_node_mbit: 12.0,
            bytes_used: 9,
        };
        store.set_speed("one", speed);
        assert!(store.measured("one", "radmin"));
        assert!(!store.measured("one", "connect_helper"));
        store.save().unwrap();
        assert_eq!(view["month"]["received"], 5220);
        assert_eq!(view["month"]["uses"]["models"]["sent"], 1100);
        assert_eq!(store.view("two", "2026-12-31")["month"]["sent"], 0);
        let again = Store::new(path.clone()).view("one", "2026-12-31");
        assert_eq!(again["month"], view["month"]);
        assert_eq!(again["per_second"]["sent"], 0);
        assert_eq!(again["speed"]["to_node_mbit"], 17.0);
        // A damaged file starts the count again instead of stopping eef.
        std::fs::write(&path, "{").unwrap();
        assert_eq!(
            Store::new(path).view("one", "2026-12-31")["month"]["sent"],
            0
        );
    }

    #[test]
    fn keeps_two_months() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::new(folder.path().join("traffic.json"));
        for day in 0..100 {
            let day = format!("2026-{:02}-{:02}", day / 28 + 1, day % 28 + 1);
            store.add(
                &day,
                counts("one", Use::Other, 1, 0),
                Duration::from_secs(10),
            );
        }
        assert_eq!(store.state.lock().unwrap().saved.days.len(), MAX_DAYS);
    }
}
