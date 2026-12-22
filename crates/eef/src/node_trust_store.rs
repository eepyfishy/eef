//! Node trust rows, their change history and the one-time upgrade marker, in
//! the existing job journal. Additive tables only; no existing record changes.
use super::*;
use crate::node_trust::{Change, MAX_CHANGES, MAX_RECORDS, Reason, Trust};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn initialize(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS node_trust (
            node_id TEXT PRIMARY KEY CHECK(length(node_id) BETWEEN 1 AND 128),
            trust TEXT NOT NULL CHECK(trust IN ('owner_controlled','borrowed')),
            updated_ms INTEGER NOT NULL CHECK(updated_ms >= 0));
        CREATE TABLE IF NOT EXISTS node_trust_changes (
            sequence INTEGER PRIMARY KEY AUTOINCREMENT,
            node_id TEXT NOT NULL CHECK(length(node_id) BETWEEN 1 AND 128),
            previous TEXT CHECK(previous IS NULL OR previous IN ('owner_controlled','borrowed')),
            trust TEXT NOT NULL CHECK(trust IN ('owner_controlled','borrowed')),
            reason TEXT NOT NULL
                CHECK(reason IN ('upgrade_migration','owner_command','same_pc_enrollment')),
            changed_ms INTEGER NOT NULL CHECK(changed_ms >= 0));
        CREATE TABLE IF NOT EXISTS node_trust_migration (
            id INTEGER PRIMARY KEY CHECK(id = 1),
            migrated_ms INTEGER NOT NULL CHECK(migrated_ms >= 0),
            node_count INTEGER NOT NULL CHECK(node_count >= 0));",
    )?;
    Ok(())
}

fn records(connection: &Connection) -> Result<BTreeMap<String, Trust>> {
    let mut statement = connection.prepare("SELECT node_id,trust FROM node_trust")?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if rows.len() > MAX_RECORDS {
        bail!("Node trust table exceeds its bound; retained without use")
    }
    rows.into_iter()
        .map(|(node, trust)| -> Result<(String, Trust)> { Ok((node, Trust::parse(&trust)?)) })
        .collect()
}

fn change_count(connection: &Connection) -> Result<usize> {
    let count: i64 =
        connection.query_row("SELECT count(*) FROM node_trust_changes", [], |row| {
            row.get(0)
        })?;
    Ok(usize::try_from(count)?)
}

fn write(
    connection: &Connection,
    node_id: &str,
    previous: Option<Trust>,
    trust: Trust,
    reason: Reason,
    now: u64,
) -> Result<()> {
    let now = i64::try_from(now)?;
    connection.execute(
        "INSERT INTO node_trust(node_id,trust,updated_ms) VALUES(?1,?2,?3)
         ON CONFLICT(node_id) DO UPDATE SET trust=excluded.trust,updated_ms=excluded.updated_ms",
        params![node_id, trust.as_str(), now],
    )?;
    connection.execute(
        "INSERT INTO node_trust_changes(node_id,previous,trust,reason,changed_ms)
         VALUES(?1,?2,?3,?4,?5)",
        params![
            node_id,
            previous.map(Trust::as_str),
            trust.as_str(),
            reason.as_str(),
            now
        ],
    )?;
    Ok(())
}

impl JobStore {
    /// Run the one-time upgrade step, then return the recorded trust.
    ///
    /// The first start of a version with node trust marks every node that
    /// already has its own credential as owner-controlled. Later starts never
    /// repeat it, so a credential provisioned afterwards starts borrowed.
    pub(crate) fn node_trust_start(
        &self,
        credentialed: &BTreeSet<String>,
        now: u64,
    ) -> Result<BTreeMap<String, Trust>> {
        let connection = self.connection.lock().expect("job journal");
        let migrated: Option<i64> = connection
            .query_row(
                "SELECT migrated_ms FROM node_trust_migration WHERE id=1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if migrated.is_none() {
            let existing = records(&connection)?;
            let adopted = credentialed
                .iter()
                .filter(|node| !existing.contains_key(*node))
                .collect::<Vec<_>>();
            if existing.len() + adopted.len() > MAX_RECORDS
                || change_count(&connection)? + adopted.len() > MAX_CHANGES
            {
                bail!("Too many nodes to record trust; no upgrade change was made")
            }
            let tx = connection.unchecked_transaction()?;
            for node in &adopted {
                eefn::network::validate_remote_node_id(node)?;
                write(
                    &tx,
                    node,
                    None,
                    Trust::OwnerControlled,
                    Reason::UpgradeMigration,
                    now,
                )?;
            }
            tx.execute(
                "INSERT INTO node_trust_migration(id,migrated_ms,node_count) VALUES(1,?1,?2)",
                params![i64::try_from(now)?, i64::try_from(adopted.len())?],
            )?;
            tx.commit()?;
        }
        records(&connection)
    }

    /// Set one node's trust. Returns the journaled change, or None when the
    /// recorded value already matched.
    pub(crate) fn node_trust_set(
        &self,
        node_id: &str,
        trust: Trust,
        reason: Reason,
        now: u64,
    ) -> Result<Option<Change>> {
        eefn::network::validate_remote_node_id(node_id)?;
        if reason == Reason::UpgradeMigration {
            bail!("The upgrade step records trust only once, at start")
        }
        let connection = self.connection.lock().expect("job journal");
        let existing = records(&connection)?;
        let previous = existing.get(node_id).copied();
        if previous == Some(trust) {
            return Ok(None);
        }
        if (previous.is_none() && existing.len() >= MAX_RECORDS)
            || change_count(&connection)? >= MAX_CHANGES
        {
            bail!("Node trust storage is full; nothing was changed")
        }
        let tx = connection.unchecked_transaction()?;
        write(&tx, node_id, previous, trust, reason, now)?;
        let sequence = tx.last_insert_rowid();
        tx.commit()?;
        Ok(Some(Change {
            sequence: u64::try_from(sequence)?,
            node_id: node_id.into(),
            previous,
            trust,
            reason,
            changed_ms: now,
        }))
    }

    /// The most recent changes, oldest first.
    pub(crate) fn node_trust_changes(&self, limit: usize) -> Result<Vec<Change>> {
        let connection = self.connection.lock().expect("job journal");
        let mut statement = connection.prepare(
            "SELECT sequence,node_id,previous,trust,reason,changed_ms FROM node_trust_changes
             ORDER BY sequence DESC LIMIT ?1",
        )?;
        let rows = statement
            .query_map(params![i64::try_from(limit)?], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut changes = rows
            .into_iter()
            .map(
                |(sequence, node_id, previous, trust, reason, changed_ms)| -> Result<Change> {
                    Ok(Change {
                        sequence: u64::try_from(sequence)?,
                        node_id,
                        previous: previous.as_deref().map(Trust::parse).transpose()?,
                        trust: Trust::parse(&trust)?,
                        reason: Reason::parse(&reason)?,
                        changed_ms: u64::try_from(changed_ms)?,
                    })
                },
            )
            .collect::<Result<Vec<_>>>()?;
        changes.reverse();
        Ok(changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn upgrade_adopts_existing_credentials_once() {
        let store = JobStore::in_memory().unwrap();
        let first = store.node_trust_start(&ids(&["a", "b"]), 10).unwrap();
        assert_eq!(first.len(), 2);
        assert!(first.values().all(|trust| *trust == Trust::OwnerControlled));
        // A credential provisioned after the upgrade is never adopted.
        let later = store.node_trust_start(&ids(&["a", "b", "c"]), 20).unwrap();
        assert_eq!(later, first);
        let changes = store.node_trust_changes(10).unwrap();
        assert_eq!(changes.len(), 2);
        assert!(
            changes
                .iter()
                .all(|change| change.reason == Reason::UpgradeMigration
                    && change.previous.is_none()
                    && change.changed_ms == 10)
        );
    }

    #[test]
    fn owner_changes_are_journaled_with_the_previous_value() {
        let store = JobStore::in_memory().unwrap();
        store.node_trust_start(&ids(&["a"]), 1).unwrap();
        let change = store
            .node_trust_set("a", Trust::Borrowed, Reason::OwnerCommand, 5)
            .unwrap()
            .unwrap();
        assert_eq!(change.previous, Some(Trust::OwnerControlled));
        assert_eq!(change.trust, Trust::Borrowed);
        assert_eq!(change.changed_ms, 5);
        assert!(
            store
                .node_trust_set("a", Trust::Borrowed, Reason::OwnerCommand, 6)
                .unwrap()
                .is_none()
        );
        let fresh = store
            .node_trust_set("new", Trust::OwnerControlled, Reason::OwnerCommand, 7)
            .unwrap()
            .unwrap();
        assert_eq!(fresh.previous, None);
        let history = store.node_trust_changes(2).unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].node_id, "a");
        assert_eq!(history[1].node_id, "new");
        assert!(history[0].sequence < history[1].sequence);
        assert!(
            store
                .node_trust_set("x", Trust::Borrowed, Reason::UpgradeMigration, 8)
                .is_err()
        );
        let records = store.node_trust_start(&ids(&[]), 9).unwrap();
        assert_eq!(records["a"], Trust::Borrowed);
        assert_eq!(records["new"], Trust::OwnerControlled);
    }

    #[test]
    fn a_real_0_4_0_journal_upgrades_additively() {
        let dir = std::env::temp_dir().join(format!("eef-trust-040-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.db");
        let _ = std::fs::remove_file(&path);
        let columns = |connection: &Connection| {
            let mut statement = connection
                .prepare("SELECT name,sql FROM sqlite_master WHERE name NOT LIKE '%node_trust%' AND name NOT LIKE '%principal%' AND name NOT LIKE '%grant%' AND name NOT LIKE '%graph%' AND name NOT LIKE '%node_invites%' ORDER BY name")
                .unwrap();
            statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        let before = {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch(include_str!("../fixtures/journal-0.4.0.sql"))
                .unwrap();
            // One retained row, so the upgrade can be seen leaving rows alone.
            connection
                .execute("INSERT INTO notes(note,created_at) VALUES('kept',1.0)", [])
                .unwrap();
            columns(&connection)
        };
        let store = JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
        let records = store
            .node_trust_start(&ids(&["paired-under-0.4"]), 100)
            .unwrap();
        assert_eq!(records["paired-under-0.4"], Trust::OwnerControlled);
        drop(store);
        let connection = Connection::open(&path).unwrap();
        // Every 0.4.0 table and index keeps its exact definition.
        assert_eq!(columns(&connection), before);
        let kept: String = connection
            .query_row("SELECT note FROM notes", [], |row| row.get(0))
            .unwrap();
        assert_eq!(kept, "kept");
        drop(connection);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trust_survives_reopening_the_journal() {
        let dir = std::env::temp_dir().join(format!("eef-node-trust-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.db");
        let _ = std::fs::remove_file(&path);
        // The runtime opens the database before the job journal beside it.
        drop(Connection::open(&path).unwrap());
        {
            let store = JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
            store.node_trust_start(&ids(&["a"]), 1).unwrap();
            store
                .node_trust_set("a", Trust::Borrowed, Reason::OwnerCommand, 2)
                .unwrap();
        }
        let store = JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
        let records = store.node_trust_start(&ids(&["a", "b"]), 3).unwrap();
        assert_eq!(
            records,
            BTreeMap::from([("a".to_string(), Trust::Borrowed)])
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
