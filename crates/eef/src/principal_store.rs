//! Principals, their used nonces and the log of accepted signed requests, in
//! the existing job journal. Additive tables only.
use super::*;
use crate::principals::{Accepted, MAX_ACCEPTED, MAX_PRINCIPALS, Principal, State};

pub(super) fn initialize(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS principals (
            principal_id TEXT PRIMARY KEY CHECK(length(principal_id) = 36),
            name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 64),
            node_id TEXT NOT NULL CHECK(length(node_id) BETWEEN 1 AND 128),
            state TEXT NOT NULL CHECK(state IN ('pending','active','revoked')),
            code_sha256 TEXT CHECK(code_sha256 IS NULL OR length(code_sha256) = 64),
            public_key TEXT CHECK(public_key IS NULL OR length(public_key) <= 64),
            created_ms INTEGER NOT NULL CHECK(created_ms >= 0),
            enrolled_ms INTEGER,
            revoked_ms INTEGER,
            CHECK((state = 'pending') = (public_key IS NULL)),
            CHECK((state = 'pending') = (code_sha256 IS NOT NULL)));
        CREATE TABLE IF NOT EXISTS principal_nonces (
            principal_id TEXT NOT NULL,
            nonce TEXT NOT NULL CHECK(length(nonce) = 36),
            expires_ms INTEGER NOT NULL CHECK(expires_ms >= 0),
            PRIMARY KEY(principal_id, nonce));
        CREATE TABLE IF NOT EXISTS principal_requests (
            sequence INTEGER PRIMARY KEY AUTOINCREMENT,
            principal_id TEXT NOT NULL,
            node_id TEXT NOT NULL,
            kind TEXT NOT NULL CHECK(length(kind) BETWEEN 1 AND 64),
            operation_id TEXT,
            nonce TEXT NOT NULL,
            accepted_ms INTEGER NOT NULL CHECK(accepted_ms >= 0));
        CREATE TABLE IF NOT EXISTS principal_bypass_rules (
            principal_id TEXT PRIMARY KEY CHECK(length(principal_id) = 36));
        CREATE TABLE IF NOT EXISTS principal_bypass_plans (
            plan_id TEXT PRIMARY KEY CHECK(length(plan_id) BETWEEN 1 AND 128));",
    )?;
    Ok(())
}

fn read(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(
    String,
    String,
    String,
    String,
    Option<String>,
    i64,
    Option<i64>,
    Option<i64>,
    bool,
)> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
    ))
}

const COLUMNS: &str =
    "principal_id,name,node_id,state,public_key,created_ms,enrolled_ms,revoked_ms,
     EXISTS(SELECT 1 FROM principal_bypass_rules r WHERE r.principal_id=principals.principal_id)";

fn principal(
    (principal_id, name, node_id, state, public_key, created, enrolled, revoked, needs_bypass): (
        String,
        String,
        String,
        String,
        Option<String>,
        i64,
        Option<i64>,
        Option<i64>,
        bool,
    ),
) -> Result<Principal> {
    Ok(Principal {
        principal_id,
        name,
        node_id,
        state: State::parse(&state)?,
        needs_bypass,
        public_key,
        created_ms: u64::try_from(created)?,
        enrolled_ms: enrolled.map(u64::try_from).transpose()?,
        revoked_ms: revoked.map(u64::try_from).transpose()?,
    })
}

fn get(connection: &Connection, id: &str) -> Result<Option<Principal>> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM principals WHERE principal_id=?1"),
            [id],
            read,
        )
        .optional()?
        .map(principal)
        .transpose()
}

/// Whether a principal limited to bypassed PCs asked for this plan. Runs on
/// the caller's connection, inside the execution snapshot's bounded read.
pub(super) fn plan_needs_bypass_in(connection: &Connection, plan_id: &str) -> Result<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM principal_bypass_plans WHERE plan_id=?1)",
        [plan_id],
        |r| r.get(0),
    )?)
}

impl JobStore {
    /// Record a new pending principal for one eef node.
    pub(crate) fn principal_create(
        &self,
        id: &str,
        name: &str,
        node_id: &str,
        code_sha256: &str,
        needs_bypass: bool,
        now: u64,
    ) -> Result<Principal> {
        let connection = self.connection.lock().expect("job journal");
        let count: i64 =
            connection.query_row("SELECT count(*) FROM principals", [], |r| r.get(0))?;
        if usize::try_from(count)? >= MAX_PRINCIPALS {
            bail!("Principal storage is full; revoke and remove unused principals first")
        }
        let tx = connection.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO principals(principal_id,name,node_id,state,code_sha256,public_key,created_ms)
             VALUES(?1,?2,?3,'pending',?4,NULL,?5)",
            params![id, name, node_id, code_sha256, i64::try_from(now)?],
        )?;
        if needs_bypass {
            tx.execute(
                "INSERT INTO principal_bypass_rules(principal_id) VALUES(?1)",
                [id],
            )?;
        }
        tx.commit()?;
        get(&connection, id)?.context("Principal was not saved")
    }

    /// Accept the one-time enrollment from the principal's own eef node.
    pub(crate) fn principal_enroll(
        &self,
        id: &str,
        session_node: &str,
        code_sha256: &str,
        public_key: &str,
        now: u64,
    ) -> Result<Principal> {
        let connection = self.connection.lock().expect("job journal");
        let stored: Option<(String, String, Option<String>)> = connection
            .query_row(
                "SELECT node_id,state,code_sha256 FROM principals WHERE principal_id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        // One answer for every failure, so a wrong guess learns nothing.
        let refused = || {
            anyhow::anyhow!(
                "Principal enrollment refused: unknown, already enrolled, revoked, wrong code or wrong eef node"
            )
        };
        let (node, state, code) = stored.ok_or_else(refused)?;
        if node != session_node || state != "pending" || code.as_deref() != Some(code_sha256) {
            return Err(refused());
        }
        let changed = connection.execute(
            "UPDATE principals SET state='active',public_key=?2,code_sha256=NULL,enrolled_ms=?3
             WHERE principal_id=?1 AND state='pending'",
            params![id, public_key, i64::try_from(now)?],
        )?;
        if changed != 1 {
            return Err(refused());
        }
        get(&connection, id)?.context("Principal was not saved")
    }

    pub(crate) fn principal_revoke(&self, id: &str, now: u64) -> Result<Principal> {
        let connection = self.connection.lock().expect("job journal");
        let changed = connection.execute(
            "UPDATE principals SET state='revoked',code_sha256=NULL,
             public_key=COALESCE(public_key,''),revoked_ms=?2
             WHERE principal_id=?1 AND state!='revoked'",
            params![id, i64::try_from(now)?],
        )?;
        let principal = get(&connection, id)?.context("Unknown principal")?;
        if changed == 0 && principal.state != State::Revoked {
            bail!("Principal was not revoked")
        }
        Ok(principal)
    }

    /// Remember that a principal limited to bypassed PCs asked for this plan.
    /// Plans that no longer exist are forgotten.
    pub(crate) fn principal_plan_needs_bypass(&self, plan_id: &str) -> Result<()> {
        let connection = self.connection.lock().expect("job journal");
        connection.execute(
            "DELETE FROM principal_bypass_plans WHERE plan_id<>?1
             AND plan_id NOT IN (SELECT job_id FROM durable_jobs)",
            [plan_id],
        )?;
        connection.execute(
            "INSERT OR IGNORE INTO principal_bypass_plans(plan_id) VALUES(?1)",
            [plan_id],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn plan_needs_bypass(&self, plan_id: &str) -> Result<bool> {
        plan_needs_bypass_in(&self.connection.lock().expect("job journal"), plan_id)
    }

    pub(crate) fn principal_get(&self, id: &str) -> Result<Option<Principal>> {
        get(&self.connection.lock().expect("job journal"), id)
    }

    pub(crate) fn principal_list(&self) -> Result<Vec<Principal>> {
        let connection = self.connection.lock().expect("job journal");
        let mut statement = connection.prepare(&format!(
            "SELECT {COLUMNS} FROM principals ORDER BY created_ms, principal_id"
        ))?;
        let rows = statement
            .query_map([], read)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(principal).collect()
    }

    /// Use a nonce once and log the accepted request, atomically. The caller
    /// has verified the signature; this enforces single use and that the
    /// principal is still active for this eef node at the moment of use.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn principal_accept(
        &self,
        id: &str,
        session_node: &str,
        public_key: &str,
        nonce: &str,
        expires_ms: u64,
        kind: &str,
        operation_id: Option<&str>,
        now: u64,
    ) -> Result<Accepted> {
        let connection = self.connection.lock().expect("job journal");
        let tx = connection.unchecked_transaction()?;
        let current = get(&tx, id)?;
        if !current.as_ref().is_some_and(|p| {
            p.state == State::Active
                && p.node_id == session_node
                && p.public_key.as_deref() == Some(public_key)
        }) {
            bail!("Principal is unknown, not enrolled, revoked or bound to another eef node")
        }
        tx.execute(
            "DELETE FROM principal_nonces WHERE expires_ms < ?1",
            params![i64::try_from(now)?],
        )?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO principal_nonces(principal_id,nonce,expires_ms) VALUES(?1,?2,?3)",
            params![id, nonce, i64::try_from(expires_ms)?],
        )?;
        if inserted != 1 {
            bail!("Principal request was already used (replay refused)")
        }
        tx.execute(
            "INSERT INTO principal_requests(principal_id,node_id,kind,operation_id,nonce,accepted_ms)
             VALUES(?1,?2,?3,?4,?5,?6)",
            params![id, session_node, kind, operation_id, nonce, i64::try_from(now)?],
        )?;
        let sequence = u64::try_from(tx.last_insert_rowid())?;
        if sequence > MAX_ACCEPTED as u64 {
            tx.execute(
                "DELETE FROM principal_requests WHERE sequence <= ?1",
                params![i64::try_from(sequence - MAX_ACCEPTED as u64)?],
            )?;
        }
        tx.commit()?;
        Ok(Accepted {
            sequence,
            principal_id: id.into(),
            node_id: session_node.into(),
            kind: kind.into(),
            operation_id: operation_id.map(str::to_owned),
            accepted_ms: now,
        })
    }

    /// The most recent accepted requests, oldest first.
    pub(crate) fn principal_requests(&self, limit: usize) -> Result<Vec<Accepted>> {
        let connection = self.connection.lock().expect("job journal");
        let mut statement = connection.prepare(
            "SELECT sequence,principal_id,node_id,kind,operation_id,accepted_ms
             FROM principal_requests ORDER BY sequence DESC LIMIT ?1",
        )?;
        let mut rows = statement
            .query_map(params![i64::try_from(limit)?], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(
                |(sequence, principal_id, node_id, kind, operation_id, accepted)| {
                    Ok(Accepted {
                        sequence: u64::try_from(sequence)?,
                        principal_id,
                        node_id,
                        kind,
                        operation_id,
                        accepted_ms: u64::try_from(accepted)?,
                    })
                },
            )
            .collect::<Result<Vec<_>>>()?;
        rows.reverse();
        Ok(rows)
    }
}
