//! This PC's chat store: a SQLite file in the eef.chat module's folder whose
//! contents are encrypted with a random key. That key is wrapped for the
//! current Windows account, so a copy of the folder opens nothing.
use anyhow::{Context, Result, bail};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use std::path::Path;

use super::keys::{decrypt, encrypt, random};
use crate::module_storage::ModuleStorage;

const KEY_FILE: &str = "chat.key";
const DATABASE: &str = "chat.db";
const FORGOTTEN: &str = "forgotten_before";
/// Seen ids outlive the 8 days in which a message is still accepted.
const SEEN_MS: u64 = 9 * 24 * 3600 * 1000;

/// Live bytes of messages kept; beyond this the largest conversation gives way.
const MESSAGE_BYTES: i64 = 40 << 20;

/// This PC could not store something. The message it was about is not at fault.
#[derive(Debug, thiserror::Error)]
pub enum Trouble {
    #[error("chat has used its {0} bytes of storage")]
    Full(u64),
    #[error("the chat store holds an unknown record")]
    Damaged,
}

/// True when an error is this PC's storage and not a refusal, so that the
/// message must be offered again.
pub fn is_trouble(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.is::<Trouble>()
            || cause.is::<std::io::Error>()
            || cause.downcast_ref::<rusqlite::Error>().is_some_and(|e| {
                // The same id twice stays wrong however often it is tried.
                e.sqlite_error_code() != Some(rusqlite::ErrorCode::ConstraintViolation)
            })
    })
}

pub struct Store {
    db: Connection,
    key: [u8; 32],
    storage: ModuleStorage,
    #[cfg(test)]
    broken: std::cell::Cell<bool>,
}

/// A row to keep: `counts` marks one that adds to the unread number.
pub struct Row<'a, T> {
    pub id: &'a str,
    pub conversation: &'a str,
    pub counts: bool,
    pub at_ms: u64,
    pub data: &'a T,
}

impl Store {
    pub fn open(storage: ModuleStorage) -> Result<Self> {
        std::fs::create_dir_all(storage.root())?;
        let database = storage.root().join(DATABASE);
        let key = match storage.read(KEY_FILE)? {
            Some(wrapped) => protect::unwrap(&wrapped)?
                .try_into()
                .ok()
                .context("the chat key file is damaged")?,
            // Never write a new key over a store that needs the lost one.
            None if database.exists() => {
                bail!("the chat key file is missing; `eefn chat reset` starts over")
            }
            None => {
                let key: [u8; 32] = random();
                storage.write(KEY_FILE, &protect::wrap(&key)?)?;
                protect::private_file(&storage.root().join(KEY_FILE))?;
                key
            }
        };
        let db = Connection::open(&database).context("the chat store cannot be opened")?;
        db.execute_batch(
            "PRAGMA secure_delete=ON;
             PRAGMA journal_mode=TRUNCATE;
             CREATE TABLE IF NOT EXISTS messages(
               seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
               conversation TEXT NOT NULL, counts INTEGER NOT NULL,
               at_ms INTEGER NOT NULL, data BLOB NOT NULL);
             CREATE INDEX IF NOT EXISTS by_conversation ON messages(conversation, seq);
             CREATE TABLE IF NOT EXISTS seen(id TEXT PRIMARY KEY, at_ms INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS facts(name TEXT PRIMARY KEY, data BLOB NOT NULL);",
        )?;
        Ok(Self {
            db,
            key,
            storage,
            #[cfg(test)]
            broken: Default::default(),
        })
    }

    /// A keyed digest, so the file does not say who talks to whom.
    fn blind(&self, name: &str) -> String {
        let mut mac =
            <Hmac<sha2::Sha256> as Mac>::new_from_slice(&self.key).expect("any key length");
        mac.update(b"eef-chat-name\0");
        mac.update(name.as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    fn close(&self, name: &str, data: &impl Serialize) -> Result<Vec<u8>> {
        encrypt(&self.key, name.as_bytes(), &serde_json::to_vec(data)?)
    }

    fn reveal<T: DeserializeOwned>(&self, name: &str, data: &[u8]) -> Result<T> {
        let plain = decrypt(&self.key, name.as_bytes(), data).map_err(|_| Trouble::Damaged)?;
        Ok(serde_json::from_slice(&plain).map_err(|_| Trouble::Damaged)?)
    }

    pub fn fact<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>> {
        let data: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT data FROM facts WHERE name=?1",
                [self.blind(name)],
                |row| row.get(0),
            )
            .optional()?;
        data.map(|data| self.reveal(name, &data)).transpose()
    }

    pub fn set_fact(&self, name: &str, data: &impl Serialize) -> Result<()> {
        self.db.execute(
            "INSERT INTO facts(name,data) VALUES(?1,?2)
             ON CONFLICT(name) DO UPDATE SET data=excluded.data",
            params![self.blind(name), self.close(name, data)?],
        )?;
        Ok(())
    }

    /// Run `change` so that all of it is saved or none of it.
    pub fn together<T>(&self, change: impl FnOnce() -> Result<T>) -> Result<T> {
        let transaction = self.db.unchecked_transaction()?;
        let value = change()?;
        transaction.commit()?;
        Ok(value)
    }

    /// False when this sender's id was seen before, deleted ones included.
    pub fn first_time(&self, from: &str, id: &str, now_ms: u64) -> Result<bool> {
        Ok(self.db.execute(
            "INSERT OR IGNORE INTO seen(id,at_ms) VALUES(?1,?2)",
            params![self.blind(&format!("{from}\0{id}")), now_ms as i64],
        )? == 1)
    }

    #[cfg(test)]
    pub fn break_for_test(&self, broken: bool) {
        self.broken.set(broken);
    }

    /// Bytes in use. The file itself does not shrink; its free pages are used
    /// again.
    fn live_bytes(&self) -> Result<u64> {
        let pages = |name| {
            self.db
                .pragma_query_value(None, name, |row| row.get::<_, i64>(0))
        };
        let used = pages("page_count")? - pages("freelist_count")?;
        Ok((used * pages("page_size")?) as u64)
    }

    pub fn add<T: Serialize>(&self, row: Row<'_, T>) -> Result<()> {
        #[cfg(test)]
        if self.broken.get() {
            return Err(Trouble::Full(0).into());
        }
        if self.live_bytes()? > self.storage.quota_bytes {
            return Err(Trouble::Full(self.storage.quota_bytes).into());
        }
        self.db.execute(
            "INSERT INTO messages(id,conversation,counts,at_ms,data) VALUES(?1,?2,?3,?4,?5)",
            params![
                row.id,
                self.blind(row.conversation),
                row.counts,
                row.at_ms as i64,
                self.close(row.id, row.data)?
            ],
        )?;
        Ok(())
    }

    pub fn get<T: DeserializeOwned>(&self, id: &str) -> Result<Option<(i64, T)>> {
        let found: Option<(i64, Vec<u8>)> = self
            .db
            .query_row("SELECT seq,data FROM messages WHERE id=?1", [id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        found
            .map(|(seq, data)| Ok((seq, self.reveal(id, &data)?)))
            .transpose()
    }

    pub fn update(&self, id: &str, counts: Option<bool>, data: &impl Serialize) -> Result<()> {
        self.db.execute(
            "UPDATE messages SET data=?2, counts=COALESCE(?3,counts) WHERE id=?1",
            params![id, self.close(id, data)?, counts],
        )?;
        Ok(())
    }

    /// Up to `limit` messages before `before`, oldest first.
    pub fn page<T: DeserializeOwned>(
        &self,
        conversation: &str,
        before: Option<i64>,
        limit: usize,
    ) -> Result<Vec<(i64, T)>> {
        let mut query = self.db.prepare(
            "SELECT seq,id,data FROM messages WHERE conversation=?1 AND seq<?2
             ORDER BY seq DESC LIMIT ?3",
        )?;
        let rows = query.query_map(
            params![
                self.blind(conversation),
                before.unwrap_or(i64::MAX),
                limit as i64
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            },
        )?;
        let mut page = rows
            .map(|row| {
                let (seq, id, data) = row?;
                Ok((seq, self.reveal(&id, &data)?))
            })
            .collect::<Result<Vec<_>>>()?;
        page.reverse();
        Ok(page)
    }

    pub fn unread(&self, conversation: &str, after: i64) -> Result<u64> {
        Ok(self.db.query_row(
            "SELECT COUNT(*) FROM messages WHERE conversation=?1 AND seq>?2 AND counts=1",
            params![self.blind(conversation), after],
            |row| row.get::<_, i64>(0),
        )? as u64)
    }

    pub fn clear(&self, conversation: &str) -> Result<usize> {
        Ok(self.db.execute(
            "DELETE FROM messages WHERE conversation=?1",
            [self.blind(conversation)],
        )?)
    }

    /// Seen ids from before this time are gone, so nothing sent before it is
    /// accepted again, whatever the clock says now.
    pub fn forgotten_before(&self) -> Result<u64> {
        Ok(self.fact(FORGOTTEN)?.unwrap_or(0))
    }

    /// Apply the limits: the newest `keep` messages of each conversation, none
    /// older than `oldest_ms`, and seen ids only as long as they matter. One
    /// busy conversation never costs another its messages.
    pub fn trim(&self, keep: usize, oldest_ms: Option<u64>, now_ms: u64) -> Result<()> {
        self.db.execute(
            "DELETE FROM messages WHERE seq IN (SELECT seq FROM
             (SELECT seq, ROW_NUMBER() OVER (PARTITION BY conversation ORDER BY seq DESC) AS n
              FROM messages) WHERE n>?1)",
            [keep as i64],
        )?;
        self.shrink(MESSAGE_BYTES)?;
        if let Some(oldest) = oldest_ms {
            self.db
                .execute("DELETE FROM messages WHERE at_ms<?1", [oldest as i64])?;
        }
        let cutoff = now_ms.saturating_sub(SEEN_MS);
        let forgotten = self
            .db
            .execute("DELETE FROM seen WHERE at_ms<?1", [cutoff as i64])?;
        if forgotten > 0 && self.forgotten_before()? < cutoff {
            self.set_fact(FORGOTTEN, &cutoff)?;
        }
        Ok(())
    }
}

impl Store {
    /// While the messages take more than `limit` bytes, drop the oldest tenth
    /// of the conversation that takes the most.
    fn shrink(&self, limit: i64) -> Result<()> {
        loop {
            let mut query = self.db.prepare_cached(
                "SELECT conversation, COUNT(*), SUM(LENGTH(data)+200) AS bytes
                 FROM messages GROUP BY conversation ORDER BY bytes DESC",
            )?;
            let sizes = query
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<Vec<(String, i64, i64)>>>()?;
            if sizes.iter().map(|(_, _, bytes)| bytes).sum::<i64>() <= limit {
                return Ok(());
            }
            let (conversation, count, _) = &sizes[0];
            self.db.execute(
                "DELETE FROM messages WHERE seq IN
                 (SELECT seq FROM messages WHERE conversation=?1 ORDER BY seq LIMIT ?2)",
                params![conversation, (count / 10).max(1)],
            )?;
        }
    }
}

/// Wrapping the store's key for the current Windows account (DPAPI).
#[cfg(windows)]
pub(crate) mod protect {
    use anyhow::{Result, bail};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    const PURPOSE: &[u8] = b"eef.chat store key v2";

    fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: bytes.len() as u32,
            pbData: bytes.as_ptr().cast_mut(),
        }
    }

    fn run(bytes: &[u8], wrap: bool) -> Option<Vec<u8>> {
        let (input, purpose) = (blob(bytes), blob(PURPOSE));
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: the input blobs point at live slices that Windows only
        // reads; on success it fills `output` with a buffer it allocated,
        // which is copied and then freed exactly once.
        unsafe {
            let ok = if wrap {
                CryptProtectData(
                    &input,
                    std::ptr::null(),
                    &purpose,
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    std::ptr::null_mut(),
                    &purpose,
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            };
            if ok == 0 || output.pbData.is_null() {
                return None;
            }
            let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            std::ptr::write_bytes(output.pbData, 0, output.cbData as usize);
            LocalFree(output.pbData.cast());
            Some(result)
        }
    }

    pub fn wrap(key: &[u8]) -> Result<Vec<u8>> {
        match run(key, true) {
            Some(bytes) => Ok(bytes),
            None => bail!("Windows could not protect the chat key"),
        }
    }

    pub fn unwrap(bytes: &[u8]) -> Result<Vec<u8>> {
        match run(bytes, false) {
            Some(key) => Ok(key),
            None => bail!(
                "this Windows account cannot open the chat store; `eefn chat reset` starts over"
            ),
        }
    }

    pub fn private_file(_: &std::path::Path) -> Result<()> {
        Ok(())
    }
}

/// Elsewhere the key is a file only this user can read.
#[cfg(not(windows))]
pub(crate) mod protect {
    use anyhow::Result;

    pub fn wrap(key: &[u8]) -> Result<Vec<u8>> {
        Ok(key.to_vec())
    }

    pub fn unwrap(bytes: &[u8]) -> Result<Vec<u8>> {
        Ok(bytes.to_vec())
    }

    pub fn private_file(path: &std::path::Path) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        Ok(std::fs::set_permissions(
            path,
            std::fs::Permissions::from_mode(0o600),
        )?)
    }
}

/// Move the whole folder aside; the next use starts with new keys. Copies of
/// sent files are deleted: they would only take space there.
pub fn reset(config: &Path) -> Result<bool> {
    let storage = super::storage(config)?;
    super::files::Kept::new(storage.root()).sweep(|_| false);
    Ok(storage.remove()?.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(dir: &Path) -> Store {
        Store::open(super::super::storage(&dir.join("config.json")).unwrap()).unwrap()
    }

    fn add(store: &Store, id: &str, conversation: &str, at_ms: u64) {
        store
            .add(Row {
                id,
                conversation,
                counts: true,
                at_ms,
                data: &format!("private words {id}"),
            })
            .unwrap();
    }

    #[test]
    fn deleted_rows_are_overwritten_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        let on: i64 = store
            .db
            .query_row("PRAGMA secure_delete", [], |row| row.get(0))
            .unwrap();
        assert_eq!(on, 1, "secure_delete must stay on in the SQLite eef builds");
    }

    #[test]
    fn nothing_readable_is_on_disk_and_a_reopen_reads_it_back() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = store(dir.path());
            add(&store, "one", "pc:ideapad", 1);
            store.set_fact("rooms", &"hidden room").unwrap();
        }
        let root = dir.path().join("module-data/eef.chat");
        let bytes = std::fs::read(root.join(DATABASE)).unwrap();
        for word in ["private words", "ideapad", "hidden room", "rooms"] {
            assert!(
                !bytes
                    .windows(word.len())
                    .any(|part| part == word.as_bytes()),
                "{word}"
            );
        }
        let again = store(dir.path());
        let (_, text): (i64, String) = again.get("one").unwrap().unwrap();
        assert_eq!(text, "private words one");
        assert_eq!(
            again.fact::<String>("rooms").unwrap().unwrap(),
            "hidden room"
        );
        drop(again);
        // Without its key the store is refused, never silently replaced.
        std::fs::remove_file(root.join(KEY_FILE)).unwrap();
        let storage = super::super::storage(&dir.path().join("config.json")).unwrap();
        assert!(Store::open(storage).is_err());
        assert!(reset(&dir.path().join("config.json")).unwrap());
    }

    #[test]
    fn pages_counts_and_limits() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        for n in 0..10u64 {
            add(&store, &format!("m{n}"), "everyone", n);
        }
        add(&store, "other", "pc:x", 20);
        let page: Vec<(i64, String)> = store.page("everyone", None, 3).unwrap();
        assert_eq!(page.len(), 3);
        assert!(page[0].1.ends_with("m7") && page[2].1.ends_with("m9"));
        let earlier: Vec<(i64, String)> = store.page("everyone", Some(page[0].0), 3).unwrap();
        assert!(earlier[2].1.ends_with("m6"));
        assert_eq!(store.unread("everyone", page[0].0).unwrap(), 2);
        store.trim(5, None, 100).unwrap();
        assert_eq!(store.unread("everyone", 0).unwrap(), 5);
        assert_eq!(store.unread("pc:x", 0).unwrap(), 1, "its own limit");
        store.trim(5, Some(9), 100).unwrap();
        assert_eq!(store.unread("everyone", 0).unwrap(), 1);
        assert_eq!(store.clear("everyone").unwrap(), 1);
        assert_eq!(store.unread("pc:x", 0).unwrap(), 1);
        assert!(store.first_time("x", "a", 100).unwrap());
        assert!(!store.first_time("x", "a", 101).unwrap());
        assert!(store.first_time("y", "a", 101).unwrap(), "per sender");
        let failed: Result<()> = store.together(|| {
            store.first_time("x", "b", 102)?;
            bail!("later step failed")
        });
        assert!(failed.is_err());
        assert!(store.first_time("x", "b", 102).unwrap(), "not burnt");
        store.trim(5, None, 200 + SEEN_MS).unwrap();
        assert_eq!(store.forgotten_before().unwrap(), 200);
    }

    #[test]
    fn a_flood_only_costs_its_own_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path());
        for n in 0..3 {
            add(&store, &format!("quiet{n}"), "pc:quiet", n);
        }
        for n in 0..200 {
            add(&store, &format!("loud{n}"), "pc:loud", n);
        }
        store.shrink(10_000).unwrap();
        assert_eq!(store.unread("pc:quiet", 0).unwrap(), 3);
        let left = store.unread("pc:loud", 0).unwrap();
        assert!((1..60).contains(&left), "{left}");
        assert!(
            store.get::<String>("loud199").unwrap().is_some(),
            "the newest stay"
        );
    }
}
