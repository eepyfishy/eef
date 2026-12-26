//! Bounded durable event log with sequence numbers, so clients can resume.
//!
//! A separate SQLite file beside the job journal (`<database>.events.sqlite`),
//! so event traffic never contends with job journal writes. Only lasting state
//! changes are logged: jobs and approvals (identity and state, never request
//! content), model state, nodes (not heartbeats), local activity, updates,
//! changed roles and settings, and runtime start/stop. The oldest rows are dropped past the bound; a client
//! whose cursor is older must read current state again.
use crate::event::Event;
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Mutex;
use tokio::sync::broadcast;

/// Rows kept by default; older rows are dropped.
pub const DEFAULT_MAX_EVENTS: u64 = 10_000;
/// Larger payloads are replaced by a short marker (the full data stays in the
/// coordinator's state and its own reads).
pub const MAX_DATA_BYTES: usize = 64 * 1024;
pub const MAX_PAGE: usize = 500;

const DURABLE_PREFIXES: &[&str] = &[
    "job.",
    "approval.",
    "model.state",
    "node.",
    "update.",
    "runtime.",
    "roles.",
    "module_commands.",
    "network.groups_applied",
    "config.saved",
    "coordinator.",
];

/// Lasting changes are logged. Heartbeats (`node.updated`) and per-call
/// events that may carry request context (`model.used`, `task.*`) are not.
pub fn durable(topic: &str) -> bool {
    topic != "node.updated" && DURABLE_PREFIXES.iter().any(|p| topic.starts_with(p))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoggedEvent {
    pub seq: u64,
    pub topic: String,
    pub data: Value,
    pub timestamp_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Page {
    pub events: Vec<LoggedEvent>,
    /// Oldest and latest retained sequence numbers (0 when empty).
    pub oldest_seq: u64,
    pub latest_seq: u64,
    /// More events after the last one returned.
    pub more: bool,
    /// Resume from here: the last row read, which may be past the last event
    /// returned when a topic filter skipped rows.
    pub next_after: u64,
}

/// The cursor cannot be resumed: it is older than the log or from another log.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CursorTooOld {
    pub after_seq: u64,
    pub oldest_seq: u64,
    pub latest_seq: u64,
}
impl std::fmt::Display for CursorTooOld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "event cursor {} cannot be resumed (log holds {}..{}); read current state again, then follow from latest_seq",
            self.after_seq, self.oldest_seq, self.latest_seq
        )
    }
}
impl std::error::Error for CursorTooOld {}

pub struct EventLog {
    connection: Mutex<Connection>,
    max_events: u64,
    live: broadcast::Sender<LoggedEvent>,
}

impl EventLog {
    pub fn open(path: &Path, max_events: u64) -> Result<Self> {
        Self::initialize(
            Connection::open(path).context("Open the event log")?,
            max_events,
            true,
        )
    }
    pub fn in_memory(max_events: u64) -> Result<Self> {
        Self::initialize(Connection::open_in_memory()?, max_events, false)
    }
    fn initialize(connection: Connection, max_events: u64, file: bool) -> Result<Self> {
        anyhow::ensure!(max_events > 0, "The event log must keep at least one event");
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        if file {
            connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        }
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                topic TEXT NOT NULL CHECK(length(topic) BETWEEN 1 AND 128),
                data_json TEXT NOT NULL CHECK(length(CAST(data_json AS BLOB)) <= 70000),
                timestamp_ms INTEGER NOT NULL CHECK(timestamp_ms >= 0));",
        )?;
        Ok(Self {
            connection: Mutex::new(connection),
            max_events,
            live: broadcast::channel(1024).0,
        })
    }

    /// Newly logged events, in sequence order.
    pub fn subscribe(&self) -> broadcast::Receiver<LoggedEvent> {
        self.live.subscribe()
    }

    /// Log one event and send it to subscribers. Sequence numbers are assigned
    /// and sent under one lock, so subscribers see them in order.
    pub fn append(&self, event: &Event) -> Result<u64> {
        let mut data = serde_json::to_string(&event.data)?;
        if data.len() > MAX_DATA_BYTES {
            let mut marker = json!({"truncated":true,"bytes":data.len()});
            for key in ["node_id", "job_id", "id"] {
                if let Some(value) = event.data.get(key).filter(|v| v.is_string()) {
                    marker[key] = value.clone();
                }
            }
            data = marker.to_string();
        }
        let topic: String = event.topic.chars().take(128).collect();
        let connection = self.connection.lock().expect("event log");
        connection.execute(
            "INSERT INTO events(topic,data_json,timestamp_ms) VALUES(?1,?2,?3)",
            params![topic, data, i64::try_from(event.timestamp_ms)?],
        )?;
        let seq = u64::try_from(connection.last_insert_rowid())?;
        if seq % 64 == 0 && seq > self.max_events {
            connection.execute(
                "DELETE FROM events WHERE seq <= ?1",
                params![i64::try_from(seq - self.max_events)?],
            )?;
        }
        let _ = self.live.send(LoggedEvent {
            seq,
            topic,
            data: serde_json::from_str(&data)?,
            timestamp_ms: event.timestamp_ms,
        });
        Ok(seq)
    }

    fn bounds(connection: &Connection, max_events: u64) -> Result<(u64, u64)> {
        let latest: i64 = connection
            .query_row(
                "SELECT seq FROM sqlite_sequence WHERE name='events'",
                [],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let oldest: Option<i64> =
            connection.query_row("SELECT min(seq) FROM events", [], |r| r.get(0))?;
        let latest = u64::try_from(latest)?;
        // Rows past the bound may linger until the next prune; never offer them.
        let floor = latest.saturating_sub(max_events) + 1;
        let oldest = oldest.map_or(latest + 1, |seq| (seq as u64).max(floor));
        Ok((oldest.min(latest + 1), latest))
    }

    /// Events after `after_seq` (None: only the bounds), oldest first, matching
    /// any of `topics` (empty: all). A cursor that cannot resume is refused.
    pub fn read_after(
        &self,
        after_seq: Option<u64>,
        topics: &[String],
        limit: usize,
    ) -> Result<Page> {
        let connection = self.connection.lock().expect("event log");
        let (oldest, latest) = Self::bounds(&connection, self.max_events)?;
        let empty_oldest = if latest == 0 { 0 } else { oldest };
        let Some(after) = after_seq else {
            return Ok(Page {
                events: vec![],
                oldest_seq: empty_oldest,
                latest_seq: latest,
                more: false,
                next_after: latest,
            });
        };
        if after > latest || after + 1 < oldest {
            return Err(CursorTooOld {
                after_seq: after,
                oldest_seq: empty_oldest,
                latest_seq: latest,
            }
            .into());
        }
        let limit = limit.clamp(1, MAX_PAGE);
        let mut statement = connection.prepare(
            "SELECT seq,topic,data_json,timestamp_ms FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let mut rows = statement.query(params![i64::try_from(after)?, (limit * 4) as i64])?;
        let mut events = Vec::new();
        let mut last = after;
        while let Some(row) = rows.next()? {
            let seq = u64::try_from(row.get::<_, i64>(0)?)?;
            last = seq;
            let topic: String = row.get(1)?;
            if !topics.is_empty()
                && !topics
                    .iter()
                    .any(|t| crate::event::topic_matches(t, &topic))
            {
                continue;
            }
            events.push(LoggedEvent {
                seq,
                topic,
                data: serde_json::from_str(&row.get::<_, String>(2)?)?,
                timestamp_ms: u64::try_from(row.get::<_, i64>(3)?)?,
            });
            if events.len() == limit {
                break;
            }
        }
        Ok(Page {
            more: last < latest,
            next_after: last,
            events,
            oldest_seq: empty_oldest,
            latest_seq: latest,
        })
    }
}

impl EventLog {
    /// What `line` makes of the events with one of these topics, newest first
    /// and older than `before`. Also where to go on, when there may be more.
    pub fn read_before<T>(
        &self,
        before: Option<u64>,
        topics: &[&str],
        limit: usize,
        mut line: impl FnMut(LoggedEvent) -> Option<T>,
    ) -> Result<(Vec<T>, Option<u64>)> {
        let connection = self.connection.lock().expect("event log");
        let (oldest, latest) = Self::bounds(&connection, self.max_events)?;
        let before = before.map_or(latest + 1, |before| before.min(latest + 1));
        let mut statement = connection.prepare(
            "SELECT seq,topic,data_json,timestamp_ms FROM events
             WHERE seq < ?1 AND seq >= ?2 AND topic IN (SELECT value FROM json_each(?3))
             ORDER BY seq DESC",
        )?;
        let mut rows = statement.query(params![
            i64::try_from(before)?,
            i64::try_from(oldest)?,
            serde_json::to_string(topics)?
        ])?;
        let mut lines = Vec::new();
        while let Some(row) = rows.next()? {
            let seq = u64::try_from(row.get::<_, i64>(0)?)?;
            if lines.len() == limit {
                return Ok((lines, Some(seq + 1)));
            }
            lines.extend(line(LoggedEvent {
                seq,
                topic: row.get(1)?,
                data: serde_json::from_str(&row.get::<_, String>(2)?)?,
                timestamp_ms: u64::try_from(row.get::<_, i64>(3)?)?,
            }));
        }
        Ok((lines, None))
    }
}

/// Validate client topic filters: exact topics or `prefix.*`, at most 16.
pub fn parse_topics(raw: Option<&str>) -> Result<Vec<String>> {
    let topics = raw
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    anyhow::ensure!(topics.len() <= 16, "at most 16 event topics");
    for topic in &topics {
        let name = topic.strip_suffix(".*").unwrap_or(topic);
        anyhow::ensure!(
            !name.is_empty()
                && name.len() <= 128
                && name.chars().all(|c| c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || matches!(c, '.' | '_')),
            "event topics are names like job.updated or job.*"
        );
    }
    Ok(topics)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(topic: &str, n: u64) -> Event {
        Event {
            topic: topic.into(),
            data: json!({"n":n}),
            timestamp_ms: n,
        }
    }

    #[test]
    fn heartbeats_are_not_logged_but_lasting_changes_are() {
        for topic in [
            "job.updated",
            "approval.recorded",
            "node.connected",
            "node.local_activity",
            "model.state",
            "roles.changed",
        ] {
            assert!(durable(topic), "{topic}");
        }
        for topic in [
            "node.updated",
            "assistant.response",
            "fixture",
            "jobs.x",
            "model.used",
            "task.completed",
        ] {
            assert!(!durable(topic), "{topic}");
        }
    }

    #[test]
    fn resume_returns_exactly_the_events_after_the_cursor() {
        let log = EventLog::in_memory(100).unwrap();
        let mut live = log.subscribe();
        for n in 1..=5 {
            assert_eq!(
                log.append(&event(if n % 2 == 0 { "node.x" } else { "job.updated" }, n))
                    .unwrap(),
                n
            );
        }
        assert_eq!(live.try_recv().unwrap().seq, 1);
        let page = log.read_after(Some(2), &[], 10).unwrap();
        assert_eq!(
            page.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            [3, 4, 5]
        );
        assert_eq!((page.oldest_seq, page.latest_seq, page.more), (1, 5, false));
        let jobs = log.read_after(Some(0), &["job.*".into()], 10).unwrap();
        assert_eq!(
            jobs.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            [1, 3, 5]
        );
        assert_eq!(jobs.next_after, 5);
        let one_job = log.read_after(Some(0), &["job.*".into()], 1).unwrap();
        assert_eq!((one_job.events[0].seq, one_job.next_after), (1, 1));
        let first = log.read_after(Some(0), &[], 2).unwrap();
        assert_eq!(first.events.len(), 2);
        assert!(first.more);
        assert!(log.read_after(Some(5), &[], 10).unwrap().events.is_empty());
        let bounds = log.read_after(None, &[], 10).unwrap();
        assert!(bounds.events.is_empty());
        assert_eq!(bounds.latest_seq, 5);
    }

    #[test]
    fn a_cursor_older_than_the_log_or_from_another_log_must_resync() {
        let log = EventLog::in_memory(64).unwrap();
        for n in 1..=200 {
            log.append(&event("job.updated", n)).unwrap();
        }
        let page = log.read_after(Some(199), &[], 10).unwrap();
        assert_eq!(page.latest_seq, 200);
        assert_eq!(page.oldest_seq, 137);
        assert!(log.read_after(Some(136), &[], 10).is_ok());
        let old = log.read_after(Some(10), &[], 10).unwrap_err();
        let old = old.downcast_ref::<CursorTooOld>().unwrap();
        assert_eq!((old.oldest_seq, old.latest_seq), (137, 200));
        assert!(
            log.read_after(Some(201), &[], 10)
                .unwrap_err()
                .is::<CursorTooOld>()
        );
        let empty = EventLog::in_memory(64).unwrap();
        assert!(
            empty
                .read_after(Some(0), &[], 10)
                .unwrap()
                .events
                .is_empty()
        );
        assert!(
            empty
                .read_after(Some(3), &[], 10)
                .unwrap_err()
                .is::<CursorTooOld>()
        );
    }

    #[test]
    fn large_payloads_are_replaced_by_a_marker_and_the_log_survives_reopening() {
        let dir = std::env::temp_dir().join(format!("eef-event-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("events.sqlite");
        let _ = std::fs::remove_file(&path);
        {
            let log = EventLog::open(&path, 100).unwrap();
            log.append(&Event {
                topic: "node.connected".into(),
                data: json!({"node_id":"pc","models":"x".repeat(MAX_DATA_BYTES)}),
                timestamp_ms: 1,
            })
            .unwrap();
            log.append(&event("job.updated", 2)).unwrap();
        }
        let log = EventLog::open(&path, 100).unwrap();
        assert_eq!(log.append(&event("job.updated", 3)).unwrap(), 3);
        let page = log.read_after(Some(0), &[], 10).unwrap();
        assert_eq!(page.events[0].data["truncated"], true);
        assert_eq!(page.events[0].data["node_id"], "pc");
        assert_eq!(page.events.len(), 3);
        drop(log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn topic_filters_are_bounded_names() {
        assert_eq!(
            parse_topics(Some("job.*, node.connected")).unwrap(),
            ["job.*", "node.connected"]
        );
        assert!(parse_topics(None).unwrap().is_empty());
        for bad in ["Job.*", "*", "job;drop", ".*"] {
            assert!(parse_topics(Some(bad)).is_err(), "{bad}");
        }
        assert!(parse_topics(Some(&vec!["job.*"; 17].join(","))).is_err());
    }
}
