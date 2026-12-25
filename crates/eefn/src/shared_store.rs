//! A module's shared store (docs/SHARED-STORE.md): the same records on every
//! PC that keeps them. Each PC numbers what it writes, so two PCs only have to
//! compare numbers to know what the other one lacks, and any of them can pass
//! it on. Nothing is ever changed in place by two PCs, so nothing can clash.
//! This file only keeps and merges records; carrying them is separate.
use crate::chat::keys::{decrypt, encrypt, random, valid_id};
use crate::chat::protect;
use crate::module_storage::ModuleStorage;
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const KEY_FILE: &str = "shared.key";
const DATABASE: &str = "shared.db";
pub const MAX_DATA_BYTES: usize = 64 * 1024;
const MAX_NAME_BYTES: usize = 128;
/// Names a module cannot use: eefn keeps its own values under them.
pub const RESERVED: &str = "eef:";
const PERSON: &str = "eef:person/";
const WAKE: &str = "eef:wake/";
pub const MAX_PEOPLE: usize = 32;
/// Far beyond any real use, and still exact in every JSON reader.
const MAX_CLOCK: u64 = 1 << 52;

/// Which record: who wrote it and its number there.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Id {
    pub author: String,
    pub number: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    /// Something to keep, such as one message or one thing remembered.
    Note { kind: String, data: Value },
    /// A named value; the newest one counts. Null removes it.
    Set { name: String, data: Value },
    /// Remove a note's contents everywhere.
    Forget { id: Id },
    /// What stays of a forgotten note or an outdated value: only its number.
    Gone {},
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub id: Id,
    /// Larger than that of everything its writer knew, so it orders records
    /// without trusting any PC's clock.
    pub clock: u64,
    /// The writer's own time, only for showing.
    pub at_ms: u64,
    pub change: Change,
}

/// The highest number held from each writer.
pub type Have = BTreeMap<String, u64>;

pub struct SharedStore {
    db: Connection,
    key: [u8; 32],
    storage: ModuleStorage,
    node: String,
}

fn name_ok(name: &str) -> bool {
    (1..=MAX_NAME_BYTES).contains(&name.len()) && !name.chars().any(char::is_control)
}

/// `node~life`: a PC starts a new life when its store was put back from an
/// older copy, because its numbers would otherwise be used twice.
fn author_ok(author: &str) -> bool {
    author.split_once('~').is_some_and(|(node, life)| {
        name_ok(node) && life.len() == 16 && life.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

impl Record {
    fn check(&self) -> Result<()> {
        ensure!(author_ok(&self.id.author), "a record names no valid writer");
        ensure!(
            self.id.number >= 1 && self.id.number <= MAX_CLOCK,
            "a record's number is out of range"
        );
        ensure!(
            self.clock >= 1 && self.clock <= MAX_CLOCK && self.at_ms <= MAX_CLOCK,
            "a record's clock is out of range"
        );
        match &self.change {
            Change::Note { kind: name, data } | Change::Set { name, data } => {
                ensure!(name_ok(name), "a record's name is not valid");
                ensure!(
                    serde_json::to_vec(data)?.len() <= MAX_DATA_BYTES,
                    "a record holds more than {MAX_DATA_BYTES} bytes"
                );
            }
            Change::Forget { id } => ensure!(
                author_ok(&id.author) && id.number <= MAX_CLOCK,
                "no such record"
            ),
            Change::Gone {} => (),
        }
        Ok(())
    }
}

impl SharedStore {
    pub fn open(storage: ModuleStorage, node: &str) -> Result<Self> {
        ensure!(name_ok(node) && !node.contains('~'), "not a node id");
        std::fs::create_dir_all(storage.root())?;
        let database = storage.root().join(DATABASE);
        let key = match storage.read(KEY_FILE)? {
            Some(wrapped) => protect::unwrap(&wrapped)
                .ok()
                .and_then(|key| key.try_into().ok())
                .context("this account cannot open the shared store's key")?,
            // Never write a new key over a store that needs the lost one.
            None if database.exists() => bail!("the shared store's key is missing"),
            None => {
                let key: [u8; 32] = random();
                storage.write(KEY_FILE, &protect::wrap(&key)?)?;
                protect::private_file(&storage.root().join(KEY_FILE))?;
                key
            }
        };
        let db = Connection::open(&database).context("the shared store cannot be opened")?;
        db.execute_batch(
            "PRAGMA secure_delete=ON;
             PRAGMA journal_mode=TRUNCATE;
             CREATE TABLE IF NOT EXISTS records(
               author TEXT NOT NULL, number INTEGER NOT NULL, clock INTEGER NOT NULL,
               at_ms INTEGER NOT NULL, note INTEGER NOT NULL, data BLOB NOT NULL,
               PRIMARY KEY(author, number));
             CREATE INDEX IF NOT EXISTS by_clock ON records(note, clock, author);
             CREATE TABLE IF NOT EXISTS current(
               name TEXT PRIMARY KEY, author TEXT NOT NULL, number INTEGER NOT NULL,
               clock INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS forgotten(
               author TEXT NOT NULL, number INTEGER NOT NULL, PRIMARY KEY(author, number));
             CREATE TABLE IF NOT EXISTS people(id TEXT PRIMARY KEY, gone INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS wakes(
               name TEXT PRIMARY KEY, author TEXT NOT NULL, number INTEGER NOT NULL,
               at_ms INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS by_time ON wakes(at_ms);
             CREATE TABLE IF NOT EXISTS me(one INTEGER PRIMARY KEY CHECK(one=1), life TEXT NOT NULL);",
        )?;
        let store = Self {
            db,
            key,
            storage,
            node: node.to_owned(),
        };
        store.db.execute(
            "INSERT OR IGNORE INTO me(one,life) VALUES(1,?1)",
            [hex::encode(random::<8>())],
        )?;
        Ok(store)
    }

    fn author(&self) -> Result<String> {
        let life: String = self
            .db
            .query_row("SELECT life FROM me", [], |row| row.get(0))?;
        Ok(format!("{}~{life}", self.node))
    }

    /// A keyed digest, so the file does not show the names of values.
    fn blind(&self, name: &str) -> String {
        use hmac::Mac;
        let mut mac =
            <hmac::Hmac<sha2::Sha256> as Mac>::new_from_slice(&self.key).expect("any key length");
        mac.update(b"eef-shared-name\0");
        mac.update(name.as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    fn close(&self, id: &Id, change: &Change) -> Result<Vec<u8>> {
        let place = format!("{}/{}", id.author, id.number);
        encrypt(&self.key, place.as_bytes(), &serde_json::to_vec(change)?)
    }

    fn reveal(&self, id: &Id, data: &[u8]) -> Result<Change> {
        let place = format!("{}/{}", id.author, id.number);
        let plain = decrypt(&self.key, place.as_bytes(), data)
            .ok()
            .context("the shared store holds a damaged record")?;
        Ok(serde_json::from_slice(&plain)?)
    }

    fn live_bytes(&self) -> Result<u64> {
        let pages = |name| {
            self.db
                .pragma_query_value(None, name, |row| row.get::<_, i64>(0))
        };
        let used = pages("page_count")? - pages("freelist_count")?;
        Ok((used * pages("page_size")?) as u64)
    }

    /// The bytes in use, and from how many on it takes no more notes.
    pub fn room(&self) -> Result<(u64, u64)> {
        Ok((self.live_bytes()?, self.storage.quota_bytes))
    }

    fn held(&self, author: &str) -> Result<u64> {
        Ok(self.db.query_row(
            "SELECT COALESCE(MAX(number),0) FROM records WHERE author=?1",
            [author],
            |row| row.get::<_, i64>(0),
        )? as u64)
    }

    /// Keep only the record's number: its contents are gone from this PC.
    fn empty(&self, id: &Id) -> Result<()> {
        self.db.execute(
            "UPDATE records SET note=0, data=?3 WHERE author=?1 AND number=?2",
            params![
                id.author,
                id.number as i64,
                self.close(id, &Change::Gone {})?
            ],
        )?;
        Ok(())
    }

    fn read(&self, id: &Id) -> Result<Option<Record>> {
        let row: Option<(i64, i64, Vec<u8>)> = self
            .db
            .query_row(
                "SELECT clock,at_ms,data FROM records WHERE author=?1 AND number=?2",
                params![id.author, id.number as i64],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        row.map(|(clock, at_ms, data)| {
            Ok(Record {
                id: id.clone(),
                clock: clock as u64,
                at_ms: at_ms as u64,
                change: self.reveal(id, &data)?,
            })
        })
        .transpose()
    }

    fn insert(&self, record: &Record) -> Result<()> {
        let id = &record.id;
        let is_note = matches!(record.change, Change::Note { .. });
        self.db.execute(
            "INSERT INTO records(author,number,clock,at_ms,note,data) VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                id.author,
                id.number as i64,
                record.clock as i64,
                record.at_ms as i64,
                is_note,
                self.close(id, &record.change)?
            ],
        )?;
        match &record.change {
            Change::Note { .. } => {
                let forgotten = self
                    .db
                    .query_row(
                        "SELECT 1 FROM forgotten WHERE author=?1 AND number=?2",
                        params![id.author, id.number as i64],
                        |_| Ok(()),
                    )
                    .optional()?;
                if forgotten.is_some() {
                    self.empty(id)?;
                }
            }
            Change::Set { name, data } => {
                let wake = name.starts_with(WAKE);
                if let Some(person) = name.strip_prefix(PERSON)
                    && valid_id(person)
                {
                    // Once removed, a person never comes back under that id.
                    self.db.execute(
                        "INSERT INTO people(id,gone) VALUES(?1,?2)
                         ON CONFLICT(id) DO UPDATE SET gone=MAX(gone,excluded.gone)",
                        params![person, data.is_null()],
                    )?;
                }
                let name = self.blind(name);
                let before: Option<(String, i64, i64)> = self
                    .db
                    .query_row(
                        "SELECT author,number,clock FROM current WHERE name=?1",
                        [&name],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .optional()?;
                // Every PC picks the same winner, whatever order they arrive in.
                let newer = before.as_ref().is_none_or(|(author, _, clock)| {
                    (record.clock as i64, &id.author) > (*clock, author)
                });
                if newer {
                    self.db.execute(
                        "INSERT INTO current(name,author,number,clock) VALUES(?1,?2,?3,?4)
                         ON CONFLICT(name) DO UPDATE SET author=excluded.author,
                           number=excluded.number, clock=excluded.clock",
                        params![name, id.author, id.number as i64, record.clock as i64],
                    )?;
                    if wake {
                        self.db
                            .execute("DELETE FROM wakes WHERE name=?1", [&name])?;
                        if let Some(at) = data.as_u64().filter(|at| *at <= MAX_CLOCK) {
                            self.db.execute(
                                "INSERT INTO wakes(name,author,number,at_ms) VALUES(?1,?2,?3,?4)",
                                params![name, id.author, id.number as i64, at as i64],
                            )?;
                        }
                    }
                    if let Some((author, number, _)) = before {
                        self.empty(&Id {
                            author,
                            number: number as u64,
                        })?;
                    }
                } else {
                    self.empty(id)?;
                }
            }
            Change::Forget { id: target } => {
                self.db.execute(
                    "INSERT OR IGNORE INTO forgotten(author,number) VALUES(?1,?2)",
                    params![target.author, target.number as i64],
                )?;
                if let Some(found) = self.read(target)?
                    && matches!(found.change, Change::Note { .. })
                {
                    self.empty(target)?;
                }
            }
            Change::Gone {} => (),
        }
        Ok(())
    }

    fn write(&self, change: Change, now_ms: u64) -> Result<Id> {
        // Forgetting and removing must work in a full store, or it could never
        // be emptied. Values have some room of their own after that: a new one
        // replaces the old, and a full store must not stop what comes next.
        let (used, limit) = self.room()?;
        let limit = match &change {
            Change::Note { .. } => limit,
            Change::Set { data, .. } if !data.is_null() => limit + limit / 16,
            _ => u64::MAX,
        };
        ensure!(used <= limit, "this memory is full");
        let transaction = self.db.unchecked_transaction()?;
        let author = self.author()?;
        let clock: i64 =
            self.db
                .query_row("SELECT COALESCE(MAX(clock),0) FROM records", [], |row| {
                    row.get(0)
                })?;
        let record = Record {
            id: Id {
                number: self.held(&author)? + 1,
                author,
            },
            clock: clock as u64 + 1,
            at_ms: now_ms,
            change,
        };
        record.check()?;
        self.insert(&record)?;
        transaction.commit()?;
        Ok(record.id)
    }

    pub fn add(&self, kind: &str, data: Value, now_ms: u64) -> Result<Id> {
        let kind = kind.to_owned();
        self.write(Change::Note { kind, data }, now_ms)
    }

    pub fn set(&self, name: &str, data: Value, now_ms: u64) -> Result<Id> {
        let name = name.to_owned();
        self.write(Change::Set { name, data }, now_ms)
    }

    pub fn forget(&self, id: &Id, now_ms: u64) -> Result<Id> {
        let found = self.read(id)?.context("no such note")?;
        ensure!(
            matches!(found.change, Change::Note { .. }),
            "only a note can be forgotten"
        );
        self.write(Change::Forget { id: id.clone() }, now_ms)
    }

    pub fn get(&self, name: &str) -> Result<Option<Value>> {
        let id: Option<(String, i64)> = self
            .db
            .query_row(
                "SELECT author,number FROM current WHERE name=?1",
                [self.blind(name)],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((author, number)) = id else {
            return Ok(None);
        };
        let number = number as u64;
        Ok(match self.read(&Id { author, number })? {
            Some(Record {
                change: Change::Set { data, .. },
                ..
            }) if !data.is_null() => Some(data),
            _ => None,
        })
    }

    /// Remember a moment under a name, or none any more.
    pub fn wake_at(&self, name: &str, at_ms: Option<u64>, now_ms: u64) -> Result<()> {
        ensure!(!name.is_empty(), "a moment needs a name");
        ensure!(
            at_ms.is_none_or(|at| at <= MAX_CLOCK),
            "that moment is out of range"
        );
        self.set(&format!("{WAKE}{name}"), serde_json::json!(at_ms), now_ms)?;
        Ok(())
    }

    pub fn next_wake(&self) -> Result<Option<u64>> {
        let next: Option<i64> = self
            .db
            .query_row("SELECT MIN(at_ms) FROM wakes", [], |row| row.get(0))?;
        Ok(next.map(|at| at as u64))
    }

    /// The moments up to `until_ms`, earliest first.
    pub fn wakes(&self, until_ms: u64) -> Result<Vec<(String, u64)>> {
        let mut query = self.db.prepare(
            "SELECT author,number,at_ms FROM wakes WHERE at_ms<=?1 ORDER BY at_ms LIMIT 100",
        )?;
        let rows = query
            .query_map([until_ms.min(MAX_CLOCK) as i64], |row| {
                let id = Id {
                    author: row.get(0)?,
                    number: row.get::<_, i64>(1)? as u64,
                };
                Ok((id, row.get::<_, i64>(2)? as u64))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut wakes = vec![];
        for (id, at) in rows {
            if let Some(Record {
                change: Change::Set { name, .. },
                ..
            }) = self.read(&id)?
                && let Some(name) = name.strip_prefix(WAKE)
            {
                wakes.push((name.to_owned(), at));
            }
        }
        Ok(wakes)
    }

    /// Someone this module keeps a store of their own for, under a random id.
    pub fn person_add(&self, now_ms: u64) -> Result<String> {
        ensure!(
            self.people(false)?.len() < MAX_PEOPLE,
            "at most {MAX_PEOPLE} people"
        );
        let id = uuid::Uuid::new_v4().to_string();
        self.set(&format!("{PERSON}{id}"), Value::Bool(true), now_ms)?;
        Ok(id)
    }

    /// Every PC that keeps this store deletes theirs.
    pub fn person_remove(&self, id: &str, now_ms: u64) -> Result<()> {
        ensure!(self.person(id)?, "no such person");
        self.set(&format!("{PERSON}{id}"), Value::Null, now_ms)?;
        Ok(())
    }

    pub fn person(&self, id: &str) -> Result<bool> {
        Ok(self
            .db
            .query_row("SELECT 1 FROM people WHERE id=?1 AND gone=0", [id], |_| {
                Ok(())
            })
            .optional()?
            .is_some())
    }

    /// Those with a store, or those whose store was removed.
    pub fn people(&self, gone: bool) -> Result<Vec<String>> {
        let mut query = self
            .db
            .prepare("SELECT id FROM people WHERE gone=?1 ORDER BY id")?;
        Ok(query
            .query_map([gone], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The newest `limit` notes, oldest first.
    pub fn notes(&self, limit: u32) -> Result<Vec<Record>> {
        let mut query = self.db.prepare(
            "SELECT author,number FROM records WHERE note=1
             ORDER BY clock DESC, author DESC LIMIT ?1",
        )?;
        let ids = query
            .query_map([limit], |row| {
                Ok(Id {
                    author: row.get(0)?,
                    number: row.get::<_, i64>(1)? as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut notes = Vec::new();
        for id in ids.iter().rev() {
            notes.extend(self.read(id)?);
        }
        Ok(notes)
    }

    /// The newest `limit` notes of one kind, oldest first. The kind is
    /// encrypted with the rest, so this opens notes until it has enough.
    pub fn notes_of(&self, wanted: &str, limit: u32) -> Result<Vec<Record>> {
        let mut query = self.db.prepare(
            "SELECT author,number FROM records WHERE note=1 ORDER BY clock DESC, author DESC",
        )?;
        let ids = query.query_map([], |row| {
            Ok(Id {
                author: row.get(0)?,
                number: row.get::<_, i64>(1)? as u64,
            })
        })?;
        let mut notes = Vec::new();
        for id in ids {
            if notes.len() == limit as usize {
                break;
            }
            notes.extend(self.read(&id?)?.filter(
                |record| matches!(&record.change, Change::Note { kind, .. } if kind == wanted),
            ));
        }
        notes.reverse();
        Ok(notes)
    }

    pub fn have(&self) -> Result<Have> {
        let mut query = self
            .db
            .prepare("SELECT author,MAX(number) FROM records GROUP BY author")?;
        Ok(query
            .query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// What a PC holding `theirs` lacks, about `max_bytes` at a time. Forgotten
    /// contents are never in it.
    pub fn missing(&self, theirs: &Have, max_bytes: usize) -> Result<Vec<Record>> {
        let (mut records, mut bytes) = (Vec::new(), 0);
        for (author, held) in self.have()? {
            for number in theirs.get(&author).copied().unwrap_or(0) + 1..=held {
                let id = Id {
                    author: author.clone(),
                    number,
                };
                let record = self.read(&id)?.context("the shared store has a gap")?;
                bytes += serde_json::to_vec(&record)?.len();
                if bytes > max_bytes && !records.is_empty() {
                    return Ok(records);
                }
                records.push(record);
            }
        }
        Ok(records)
    }

    /// Call with what another PC holds before writing. When that is more of
    /// this PC's own records than it has itself, its store was put back from an
    /// older copy, and it goes on under a new life.
    pub fn compare(&self, theirs: &Have) -> Result<()> {
        let author = self.author()?;
        if theirs.get(&author).copied().unwrap_or(0) > self.held(&author)? {
            self.db
                .execute("UPDATE me SET life=?1", [hex::encode(random::<8>())])?;
        }
        Ok(())
    }

    /// Take records from another PC that keeps this store: all or none.
    /// Returns how many were new.
    pub fn receive(&self, records: &[Record]) -> Result<usize> {
        let transaction = self.db.unchecked_transaction()?;
        let mut new = 0;
        for record in records {
            record.check()?;
            let held = self.held(&record.id.author)?;
            if record.id.number <= held {
                continue;
            }
            ensure!(
                record.id.number == held + 1,
                "records are missing before this one"
            );
            self.insert(record)?;
            new += 1;
        }
        transaction.commit()?;
        Ok(new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Pc(tempfile::TempDir, SharedStore);

    fn open(folder: &std::path::Path, node: &str) -> SharedStore {
        let config = folder.join("config.json");
        let storage = ModuleStorage::open(&config, "someone.memory", 1 << 20).unwrap();
        SharedStore::open(storage, node).unwrap()
    }

    fn pc(node: &str) -> Pc {
        let folder = tempfile::tempdir().unwrap();
        let store = open(folder.path(), node);
        Pc(folder, store)
    }

    /// One PC catches up from another, in small pieces.
    fn pull(to: &SharedStore, from: &SharedStore) {
        loop {
            let records = from.missing(&to.have().unwrap(), 200).unwrap();
            if records.is_empty() {
                return;
            }
            let count = records.len();
            assert_eq!(to.receive(&records).unwrap(), count);
            assert_eq!(to.receive(&records).unwrap(), 0, "twice changes nothing");
        }
    }

    fn texts(store: &SharedStore) -> Vec<String> {
        store
            .notes(100)
            .unwrap()
            .into_iter()
            .map(|record| match record.change {
                Change::Note { data, .. } => data.as_str().unwrap().to_owned(),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn pcs_apart_end_up_with_the_same_memory() {
        let (a, b, c) = (pc("a"), pc("b"), pc("c"));
        a.1.add("said", json!("one"), 1).unwrap();
        a.1.set("mood", json!("calm"), 1).unwrap();
        pull(&b.1, &a.1);
        // Apart, both go on.
        a.1.add("said", json!("from a"), 2).unwrap();
        a.1.set("mood", json!("busy"), 2).unwrap();
        b.1.add("said", json!("from b"), 3).unwrap();
        b.1.set("mood", json!("happy"), 3).unwrap();
        b.1.set("task", json!({"step": 2}), 3).unwrap();
        // c hears of a's records only through b.
        pull(&b.1, &a.1);
        pull(&c.1, &b.1);
        pull(&a.1, &c.1);
        for store in [&a.1, &b.1, &c.1] {
            assert_eq!(texts(store), ["one", "from a", "from b"]);
            assert_eq!(store.get("mood").unwrap(), Some(json!("happy")));
            assert_eq!(store.get("task").unwrap(), Some(json!({"step": 2})));
            assert_eq!(store.have().unwrap(), a.1.have().unwrap());
        }
        c.1.set("task", Value::Null, 4).unwrap();
        pull(&a.1, &c.1);
        assert_eq!(a.1.get("task").unwrap(), None);
    }

    #[test]
    fn forgetting_reaches_every_copy_and_late_ones_never_see_it() {
        let (a, b, c) = (pc("a"), pc("b"), pc("c"));
        let secret = a.1.add("said", json!("a secret"), 1).unwrap();
        a.1.add("said", json!("kept"), 1).unwrap();
        pull(&b.1, &a.1);
        b.1.forget(&secret, 2).unwrap();
        assert!(b.1.forget(&secret, 2).is_err(), "already gone");
        let sent = b.1.missing(&Have::new(), usize::MAX).unwrap();
        assert!(!serde_json::to_string(&sent).unwrap().contains("a secret"));
        pull(&a.1, &b.1);
        // c hears that it is forgotten before it hears of the note itself.
        let (from_b, from_a): (Vec<_>, Vec<_>) = sent
            .into_iter()
            .partition(|r| r.id.author.starts_with("b~"));
        c.1.receive(&from_b).unwrap();
        let original = Record {
            change: Change::Note {
                kind: "said".into(),
                data: json!("a secret"),
            },
            ..from_a[0].clone()
        };
        c.1.receive(&[original]).unwrap();
        pull(&c.1, &a.1);
        for store in [&a.1, &b.1, &c.1] {
            assert_eq!(texts(store), ["kept"]);
        }
    }

    #[test]
    fn files_show_nothing_and_need_their_key() {
        let a = pc("a");
        a.1.add("said", json!("private words"), 1).unwrap();
        a.1.set("hidden name", json!("private value"), 1).unwrap();
        let root = a.1.storage.root().to_owned();
        let bytes = std::fs::read(root.join(DATABASE)).unwrap();
        let shown = String::from_utf8_lossy(&bytes);
        for text in ["private words", "hidden name", "private value", "said"] {
            assert!(!shown.contains(text), "{text}");
        }
        let Pc(folder, store) = a;
        drop(store);
        let again = open(folder.path(), "a");
        assert_eq!(
            again.get("hidden name").unwrap(),
            Some(json!("private value"))
        );
        assert_eq!(texts(&again), ["private words"]);
        drop(again);
        std::fs::remove_file(root.join(KEY_FILE)).unwrap();
        let storage = ModuleStorage::open(
            &folder.path().join("config.json"),
            "someone.memory",
            1 << 20,
        )
        .unwrap();
        assert!(SharedStore::open(storage, "a").is_err());
    }

    #[test]
    fn a_store_put_back_from_an_old_copy_starts_a_new_life() {
        let (a, b) = (pc("a"), pc("b"));
        a.1.add("said", json!("before"), 1).unwrap();
        pull(&b.1, &a.1);
        let Pc(folder, store) = a;
        let database = store.storage.root().join(DATABASE);
        drop(store);
        let copy = std::fs::read(&database).unwrap();
        let store = open(folder.path(), "a");
        store.add("said", json!("after the copy"), 2).unwrap();
        pull(&b.1, &store);
        drop(store);
        std::fs::write(&database, copy).unwrap();
        let store = open(folder.path(), "a");
        store.compare(&b.1.have().unwrap()).unwrap();
        store.add("said", json!("in the new life"), 3).unwrap();
        pull(&store, &b.1);
        pull(&b.1, &store);
        for store in [&store, &b.1] {
            let mut found = texts(store);
            found.sort();
            assert_eq!(found, ["after the copy", "before", "in the new life"]);
        }
        assert_eq!(store.have().unwrap().len(), 2);
    }

    #[test]
    fn a_moment_is_known_everywhere_until_it_is_done() {
        let (a, b) = (pc("a"), pc("b"));
        a.1.wake_at("tea", Some(500), 1).unwrap();
        a.1.wake_at("call", Some(300), 1).unwrap();
        a.1.wake_at("never", Some(400), 1).unwrap();
        a.1.wake_at("never", None, 1).unwrap();
        pull(&b.1, &a.1);
        assert_eq!(b.1.next_wake().unwrap(), Some(300));
        assert!(b.1.wakes(299).unwrap().is_empty());
        assert_eq!(
            b.1.wakes(1000).unwrap(),
            [("call".to_owned(), 300), ("tea".to_owned(), 500)]
        );
        b.1.wake_at("tea", Some(900), 2).unwrap();
        b.1.wake_at("call", None, 2).unwrap();
        pull(&a.1, &b.1);
        assert_eq!(a.1.wakes(1000).unwrap(), [("tea".to_owned(), 900)]);
        assert!(a.1.wake_at("tea", Some(u64::MAX), 3).is_err());
        assert!(a.1.wake_at("", Some(1), 3).is_err());
    }

    #[test]
    fn a_removed_person_stays_removed_everywhere() {
        let (a, b) = (pc("a"), pc("b"));
        let one = a.1.person_add(1).unwrap();
        let two = a.1.person_add(1).unwrap();
        pull(&b.1, &a.1);
        assert!(b.1.person(&one).unwrap());
        b.1.person_remove(&one, 2).unwrap();
        // Not even a later record brings the same id back.
        for _ in 0..3 {
            a.1.set(&format!("{PERSON}{one}"), json!(true), 3).unwrap();
        }
        pull(&a.1, &b.1);
        pull(&b.1, &a.1);
        for store in [&a.1, &b.1] {
            assert_eq!(store.people(false).unwrap(), [two.clone()]);
            assert_eq!(store.people(true).unwrap(), [one.clone()]);
            assert!(store.person_remove(&one, 4).is_err());
        }
        for _ in 1..MAX_PEOPLE {
            a.1.person_add(5).unwrap();
        }
        assert!(a.1.person_add(5).is_err());
    }

    #[test]
    fn a_full_store_keeps_its_moments_and_can_be_emptied() {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("config.json");
        let storage = ModuleStorage::open(&config, "eef.memory", 256 << 10).unwrap();
        let store = SharedStore::open(storage, "a").unwrap();
        let first = store.add("said", json!("x".repeat(4096)), 1).unwrap();
        let person = store.person_add(1).unwrap();
        let mut error = None;
        for at in 0..200 {
            if let Err(full) = store.add("said", json!("x".repeat(4096)), at) {
                error = Some(full);
                break;
            }
        }
        assert_eq!(error.unwrap().to_string(), "this memory is full");
        let (used, limit) = store.room().unwrap();
        assert!(used > limit && used < limit + limit / 16);

        // What was to come still comes, and can be stopped.
        store.wake_at("tea", Some(5), 2).unwrap();
        store.wake_at("tea", Some(9), 3).unwrap();
        assert_eq!(store.next_wake().unwrap(), Some(9));
        // Values do not grow without end either.
        let big = |n: u32| store.set(&format!("v{n}"), json!("x".repeat(8192)), 4);
        assert!((0..20).any(|n| big(n).is_err()));
        store.wake_at("tea", None, 5).unwrap();
        assert_eq!(store.next_wake().unwrap(), None);
        store.person_remove(&person, 5).unwrap();

        store.forget(&first, 6).unwrap();
        for note in store.notes(20).unwrap() {
            store.forget(&note.id, 6).unwrap();
        }
        store.add("said", json!("room again"), 7).unwrap();
    }

    #[test]
    fn wrong_records_change_nothing() {
        let (a, b) = (pc("a"), pc("b"));
        for n in 0..3 {
            a.1.add("said", json!(format!("{n}")), n).unwrap();
        }
        let good = a.1.missing(&Have::new(), usize::MAX).unwrap();
        assert!(b.1.receive(&good[1..]).is_err(), "a gap");
        let mut far = good.clone();
        far[2].clock = u64::MAX;
        assert!(b.1.receive(&far).is_err());
        let mut nameless = good.clone();
        nameless[1].id.author = "a".into();
        assert!(b.1.receive(&nameless).is_err());
        assert!(b.1.have().unwrap().is_empty(), "all or none");
        let large = json!("x".repeat(MAX_DATA_BYTES));
        assert!(a.1.add("said", large, 4).is_err());
        assert!(a.1.add("", json!(1), 4).is_err());
        let text = serde_json::to_string(&good[0]).unwrap();
        assert_eq!(serde_json::from_str::<Record>(&text).unwrap(), good[0]);
    }
}
