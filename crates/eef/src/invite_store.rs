//! Invites in the job journal. Additive tables; the invite's secret is never
//! stored, only its hash. `node_invites` alone is an invite for one PC, as
//! before 0.5.0-alpha.32. For several PCs `node_invite_uses` has who joined,
//! and the invite counts as used once it is full.
use super::*;
use crate::invites::{Invite, Joined, MAX_KEPT, MAX_OPEN, State, Use};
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
            CHECK(state = 'open' OR join_key IS NULL));
         CREATE TABLE IF NOT EXISTS node_invite_rules (
            invite_id TEXT PRIMARY KEY,
            max_uses INTEGER NOT NULL CHECK(max_uses >= 0),
            role TEXT);
         CREATE TABLE IF NOT EXISTS node_invite_uses (
            invite_id TEXT NOT NULL,
            place INTEGER NOT NULL,
            node_id TEXT NOT NULL,
            used_ms INTEGER NOT NULL CHECK(used_ms >= 0),
            credential_sha256 TEXT NOT NULL CHECK(length(credential_sha256) = 64),
            connect_key TEXT,
            pair_key TEXT CHECK(pair_key IS NULL OR length(pair_key) = 64),
            PRIMARY KEY(invite_id, place),
            UNIQUE(invite_id, node_id));",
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
                max_uses: 1,
                role: None,
                uses: Vec::new(),
            },
            secret_sha256: row.get(10)?,
            credential_sha256: row.get(11)?,
        },
        row.get(7)?,
    ))
}
/// How many may use it, the role they get, and who joined with it.
fn finish(connection: &Connection, (mut row, state): (Row, String), now: u64) -> Result<Row> {
    let id = &row.invite.invite_id;
    let rules = connection
        .prepare_cached("SELECT max_uses,role FROM node_invite_rules WHERE invite_id=?1")?
        .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    (row.invite.max_uses, row.invite.role) = rules.unwrap_or((1, None));
    row.invite.uses = if row.invite.several() {
        connection
            .prepare_cached(
                "SELECT node_id,used_ms FROM node_invite_uses WHERE invite_id=?1 ORDER BY place",
            )?
            .query_map([id], |row| {
                Ok(Use {
                    node_id: row.get(0)?,
                    used_ms: u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                })
            })?
            .collect::<rusqlite::Result<_>>()?
    } else {
        let used = row.invite.used_by.clone().zip(row.invite.used_ms);
        used.map(|(node_id, used_ms)| Use { node_id, used_ms })
            .into_iter()
            .collect()
    };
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
        .map(|row| finish(connection, row, now))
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
        let mut connection = self.connection.lock().expect("job journal");
        let connection = connection.transaction()?;
        let now_ms = i64::try_from(now)?;
        // Used rows with a connect key are kept while they name that key.
        connection.execute(
            "DELETE FROM node_invites WHERE connect_key IS NULL
               AND invite_id NOT IN (SELECT invite_id FROM node_invite_uses
                 WHERE connect_key IS NOT NULL)
               AND (state!='open' OR expires_ms<=?1)
               AND invite_id NOT IN (SELECT invite_id FROM node_invites
                 WHERE state!='open' OR expires_ms<=?1
                 ORDER BY created_ms DESC, invite_id LIMIT ?2)",
            params![now_ms, i64::try_from(MAX_KEPT)?],
        )?;
        connection.execute_batch(
            "DELETE FROM node_invite_rules WHERE invite_id NOT IN (SELECT invite_id FROM node_invites);
             DELETE FROM node_invite_uses WHERE invite_id NOT IN (SELECT invite_id FROM node_invites);",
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
        if invite.several() || invite.role.is_some() {
            connection.execute(
                "INSERT INTO node_invite_rules(invite_id,max_uses,role) VALUES(?1,?2,?3)",
                params![invite.invite_id, invite.max_uses, invite.role],
            )?;
        }
        connection.commit()?;
        Ok(())
    }

    /// Before a role is deleted: a later role with its id is not given out by
    /// invites made for this one.
    pub(crate) fn invite_forget_role(&self, role: &str) -> Result<()> {
        let connection = self.connection.lock().expect("job journal");
        connection.execute(
            "UPDATE node_invite_rules SET role=NULL WHERE role=?1",
            [role],
        )?;
        Ok(())
    }

    /// Cancel the open invites a PC joined with, so that a PC the owner
    /// removed cannot come back with the same code under another id.
    pub(crate) fn invite_cancel_joined(&self, node: &str) -> Result<()> {
        let connection = self.connection.lock().expect("job journal");
        connection.execute(
            "UPDATE node_invites SET state='cancelled',join_key=NULL WHERE state='open'
               AND invite_id IN (SELECT invite_id FROM node_invite_uses WHERE node_id=?1)",
            [node],
        )?;
        Ok(())
    }

    /// Who joined with invites for several PCs, for the connect helper.
    pub(crate) fn invite_joined(&self) -> Result<Vec<Joined>> {
        let connection = self.connection.lock().expect("job journal");
        let mut statement = connection.prepare(
            "SELECT invite_id,place,connect_key,pair_key FROM node_invite_uses
             WHERE connect_key IS NOT NULL AND pair_key IS NOT NULL ORDER BY used_ms",
        )?;
        let rows = statement
            .query_map([], |row| {
                let invite_id: String = row.get(0)?;
                Ok(Joined {
                    place: format!("{invite_id}-{}", row.get::<_, i64>(1)?),
                    invite_id,
                    connect_key: row.get(2)?,
                    pair_key: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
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
            .map(|row| Ok(finish(&connection, row, now)?.invite))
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
        let mut connection = self.connection.lock().expect("job journal");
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
        let several = invite.several();
        if several && let Some(known) = invite.uses.iter().find(|u| u.node_id == request.node_id) {
            let same: bool = connection.query_row(
                "SELECT credential_sha256=?3 FROM node_invite_uses WHERE invite_id=?1 AND node_id=?2",
                params![id, request.node_id, credential],
                |row| row.get(0),
            )?;
            invite.used_ms = Some(known.used_ms);
            invite.used_by = Some(request.node_id.clone());
            return Ok(if same {
                Ok(invite)
            } else {
                Err(Refusal::AlreadyUsed)
            });
        }
        match invite.state {
            State::Used if several => return Ok(Err(Refusal::AlreadyUsed)),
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
        if several {
            let place = u32::try_from(invite.uses.len())? + 1;
            let pair_key = request
                .connect_key
                .is_some()
                .then(|| eefn::invites::pair_key(&request.credential))
                .transpose()?;
            let transaction = connection.transaction()?;
            transaction.execute(
                "INSERT INTO node_invite_uses(invite_id,place,node_id,used_ms,credential_sha256,connect_key,pair_key)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    id,
                    place,
                    request.node_id,
                    i64::try_from(now)?,
                    credential,
                    request.connect_key,
                    pair_key
                ],
            )?;
            if invite.max_uses != eefn::invites::NO_LIMIT && place >= invite.max_uses {
                transaction.execute(
                    "UPDATE node_invites SET state='used',used_by=?2,used_ms=?3,credential_sha256=?4,join_key=NULL
                     WHERE invite_id=?1 AND state='open'",
                    params![id, request.node_id, i64::try_from(now)?, credential],
                )?;
                invite.state = State::Used;
            }
            transaction.commit()?;
            invite.used_by = Some(request.node_id.clone());
            invite.used_ms = Some(now);
            invite.uses.push(Use {
                node_id: request.node_id.clone(),
                used_ms: now,
            });
            return Ok(Ok(invite));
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
        invite.uses = vec![Use {
            node_id: request.node_id.clone(),
            used_ms: now,
        }];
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
                "SELECT invite_id,connect_key FROM (
                   SELECT invite_id,connect_key,used_ms FROM node_invites
                     WHERE used_by=?1 AND connect_key IS NOT NULL AND invite_id IS NOT ?2
                   UNION ALL
                   SELECT invite_id,connect_key,used_ms FROM node_invite_uses
                     WHERE node_id=?1 AND connect_key IS NOT NULL AND invite_id IS NOT ?2)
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
        transaction.execute(
            "UPDATE node_invite_uses SET connect_key=NULL,pair_key=NULL
             WHERE node_id=?1 AND invite_id IS NOT ?2",
            rusqlite::params![node_id, keep],
        )?;
        transaction.commit()?;
        Ok(keys)
    }
}
