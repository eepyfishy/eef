//! One-use invites in the job journal. An additive table; the invite's secret
//! is never stored, only its hash.
use super::*;
use crate::invites::{Invite, MAX_KEPT, MAX_OPEN, State};
use eefn::invites::Refusal;

const COLUMNS: &str = "invite_id,label,bound_node,owned,rejoin,created_ms,expires_ms,state,used_by,used_ms,secret_sha256,credential_sha256,connect_key";

pub(super) fn initialize(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS node_invites (
            invite_id TEXT PRIMARY KEY CHECK(length(invite_id) = 36),
            label TEXT CHECK(label IS NULL OR length(label) BETWEEN 1 AND 64),
            bound_node TEXT,
            owned INTEGER NOT NULL CHECK(owned IN (0,1)),
            rejoin INTEGER NOT NULL CHECK(rejoin IN (0,1)),
            created_ms INTEGER NOT NULL CHECK(created_ms >= 0),
            expires_ms INTEGER NOT NULL CHECK(expires_ms > created_ms),
            state TEXT NOT NULL CHECK(state IN ('open','used','cancelled')),
            used_by TEXT,
            used_ms INTEGER,
            secret_sha256 TEXT NOT NULL CHECK(length(secret_sha256) = 64),
            join_key TEXT CHECK(join_key IS NULL OR length(join_key) = 64),
            credential_sha256 TEXT,
            connect_key TEXT,
            CHECK((state = 'used') = (used_by IS NOT NULL)),
            CHECK((state = 'used') = (credential_sha256 IS NOT NULL)),
            CHECK(state = 'open' OR join_key IS NULL));",
    )?;
    Ok(())
}

struct Row {
    invite: Invite,
    secret_sha256: String,
    credential_sha256: Option<String>,
}

fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<(Row, String)> {
    let ms = |index| -> rusqlite::Result<Option<u64>> {
        Ok(row
            .get::<_, Option<i64>>(index)?
            .map(|value| u64::try_from(value).unwrap_or(0)))
    };
    Ok((
        Row {
            invite: Invite {
                invite_id: row.get(0)?,
                label: row.get(1)?,
                node_id: row.get(2)?,
                owned: row.get(3)?,
                rejoin: row.get(4)?,
                created_ms: ms(5)?.unwrap_or(0),
                expires_ms: ms(6)?.unwrap_or(0),
                state: State::Open,
                used_by: row.get(8)?,
                used_ms: ms(9)?,
                connect_key: row.get(12)?,
            },
            secret_sha256: row.get(10)?,
            credential_sha256: row.get(11)?,
        },
        row.get(7)?,
    ))
}
fn finish((mut row, state): (Row, String), now: u64) -> Result<Row> {
    row.invite.state = match state.as_str() {
        "open" if now >= row.invite.expires_ms => State::Expired,
        "open" => State::Open,
        "used" => State::Used,
        "cancelled" => State::Cancelled,
        _ => bail!("Damaged invite state"),
    };
    Ok(row)
}
fn get(connection: &Connection, id: &str, now: u64) -> Result<Option<Row>> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM node_invites WHERE invite_id=?1"),
            [id],
            read,
        )
        .optional()?
        .map(|row| finish(row, now))
        .transpose()
}

impl JobStore {
    pub(crate) fn invite_create(
        &self,
        invite: &Invite,
        secret_sha256: &str,
        join_key: Option<&str>,
        now: u64,
    ) -> Result<()> {
        let connection = self.connection.lock().expect("job journal");
        let now_ms = i64::try_from(now)?;
        // Used rows with a connect key are kept while they name that key.
        connection.execute(
            "DELETE FROM node_invites WHERE connect_key IS NULL
               AND (state!='open' OR expires_ms<=?1)
               AND invite_id NOT IN (SELECT invite_id FROM node_invites
                 WHERE state!='open' OR expires_ms<=?1
                 ORDER BY created_ms DESC, invite_id LIMIT ?2)",
            params![now_ms, i64::try_from(MAX_KEPT)?],
        )?;
        connection.execute(
            "UPDATE node_invites SET join_key=NULL WHERE expires_ms<=?1",
            [now_ms],
        )?;
        let open: i64 = connection.query_row(
            "SELECT count(*) FROM node_invites WHERE state='open' AND expires_ms>?1",
            [now_ms],
            |row| row.get(0),
        )?;
        if usize::try_from(open)? >= MAX_OPEN {
            bail!("{MAX_OPEN} invites are already open; cancel one first")
        }
        connection.execute(
            "INSERT INTO node_invites(invite_id,label,bound_node,owned,rejoin,created_ms,expires_ms,state,secret_sha256,join_key)
             VALUES(?1,?2,?3,?4,?5,?6,?7,'open',?8,?9)",
            params![
                invite.invite_id,
                invite.label,
                invite.node_id,
                invite.owned,
                invite.rejoin,
                i64::try_from(invite.created_ms)?,
                i64::try_from(invite.expires_ms)?,
                secret_sha256,
                join_key
            ],
        )?;
        Ok(())
    }

    /// Newest first.
    pub(crate) fn invite_list(&self, now: u64) -> Result<Vec<Invite>> {
        let connection = self.connection.lock().expect("job journal");
        let mut statement = connection.prepare(&format!(
            "SELECT {COLUMNS} FROM node_invites ORDER BY created_ms DESC, invite_id"
        ))?;
        let rows = statement
            .query_map([], read)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|row| Ok(finish(row, now)?.invite))
            .collect()
    }

    /// Cancel an open invite. One that was used stays used.
    pub(crate) fn invite_cancel(&self, id: &str, now: u64) -> Result<Invite> {
        let connection = self.connection.lock().expect("job journal");
        connection.execute(
            "UPDATE node_invites SET state='cancelled',join_key=NULL WHERE invite_id=?1 AND state='open'",
            [id],
        )?;
        let invite = get(&connection, id, now)?.context("Unknown invite")?.invite;
        if invite.state == State::Used {
            bail!("This invite was already used; remove the eef node with eef credentials revoke")
        }
        Ok(invite)
    }

    /// Use an invite up for one eef node. `admit` may still refuse; the invite
    /// then stays open. The same eef node repeating its request with the same
    /// credential gets the same answer, so a lost reply can be retried.
    pub(crate) fn invite_use(
        &self,
        id: &str,
        request: &eefn::invites::JoinRequest,
        now: u64,
        admit: impl FnOnce(&Invite) -> std::result::Result<(), Refusal>,
    ) -> Result<std::result::Result<Invite, Refusal>> {
        let connection = self.connection.lock().expect("job journal");
        let Some(row) = get(&connection, id, now)? else {
            return Ok(Err(Refusal::NotAccepted));
        };
        // Both sides are hashes of 256 random bits, so how long the comparison
        // takes says nothing useful about the secret.
        if row.secret_sha256 != eefn::invites::secret_sha256(&request.secret) {
            return Ok(Err(Refusal::NotAccepted));
        }
        let credential = eefn::invites::secret_sha256(&request.credential);
        let mut invite = row.invite;
        match invite.state {
            State::Used => {
                let same = invite.used_by.as_deref() == Some(request.node_id.as_str())
                    && row.credential_sha256.as_deref() == Some(credential.as_str());
                return Ok(if same {
                    Ok(invite)
                } else {
                    Err(Refusal::AlreadyUsed)
                });
            }
            State::Cancelled => return Ok(Err(Refusal::Cancelled)),
            State::Expired => return Ok(Err(Refusal::Expired)),
            State::Open => {}
        }
        if invite
            .node_id
            .as_ref()
            .is_some_and(|node| *node != request.node_id)
        {
            return Ok(Err(Refusal::OtherNode));
        }
        if let Err(refusal) = admit(&invite) {
            return Ok(Err(refusal));
        }
        let changed = connection.execute(
            "UPDATE node_invites SET state='used',used_by=?2,used_ms=?3,credential_sha256=?4,connect_key=?5,join_key=NULL
             WHERE invite_id=?1 AND state='open'",
            params![
                id,
                request.node_id,
                i64::try_from(now)?,
                credential,
                request.connect_key
            ],
        )?;
        if changed != 1 {
            return Ok(Err(Refusal::AlreadyUsed));
        }
        invite.state = State::Used;
        invite.used_by = Some(request.node_id.clone());
        invite.used_ms = Some(now);
        invite.connect_key.clone_from(&request.connect_key);
        Ok(Ok(invite))
    }

    /// Open invites the connect helper may let in, with the key it checks.
    pub(crate) fn invite_join_keys(&self, now: u64) -> Result<Vec<(String, String)>> {
        let connection = self.connection.lock().expect("job journal");
        let mut statement = connection.prepare(
            "SELECT invite_id,join_key FROM node_invites
             WHERE state='open' AND expires_ms>?1 AND join_key IS NOT NULL",
        )?;
        let rows = statement
            .query_map([i64::try_from(now)?], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Take the connect keys an eef node joined with, as (invite id, key), so
    /// the connection helper can drop them. `keep` is the invite it just used.
    pub(crate) fn invite_take_connect_keys(
        &self,
        node_id: &str,
        keep: Option<&str>,
    ) -> Result<Vec<(String, String)>> {
        let mut connection = self.connection.lock().expect("job journal");
        let transaction = connection.transaction()?;
        let keys = transaction
            .prepare(
                "SELECT invite_id,connect_key FROM node_invites
                 WHERE used_by=?1 AND connect_key IS NOT NULL AND invite_id IS NOT ?2
                 ORDER BY used_ms",
            )?
            .query_map(rusqlite::params![node_id, keep], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        transaction.execute(
            "UPDATE node_invites SET connect_key=NULL WHERE used_by=?1 AND invite_id IS NOT ?2",
            rusqlite::params![node_id, keep],
        )?;
        transaction.commit()?;
        Ok(keys)
    }
}
