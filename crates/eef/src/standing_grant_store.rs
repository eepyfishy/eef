//! Standing grants, the auto-grant settings and the auto-grant log, in the
//! existing job journal. Additive tables only.
use super::*;
use crate::standing_grants::{
    AutoGrant, Basis, Class, MAX_AUTO_GRANTS, MAX_STANDING_GRANTS, Settings, StandingGrant,
};

pub(super) fn initialize(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS standing_grants (
            grant_id TEXT PRIMARY KEY CHECK(length(grant_id) = 36),
            principal_id TEXT NOT NULL CHECK(length(principal_id) = 36),
            class TEXT NOT NULL CHECK(length(class) BETWEEN 1 AND 32),
            node_id TEXT CHECK(node_id IS NULL OR length(node_id) BETWEEN 1 AND 128),
            created_ms INTEGER NOT NULL CHECK(created_ms >= 0),
            expires_ms INTEGER NOT NULL CHECK(expires_ms > created_ms),
            max_runs INTEGER CHECK(max_runs IS NULL OR max_runs > 0),
            runs INTEGER NOT NULL DEFAULT 0 CHECK(runs >= 0),
            revoked_ms INTEGER);
        CREATE TABLE IF NOT EXISTS auto_grant_settings (
            id INTEGER PRIMARY KEY CHECK(id = 1),
            enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
            safe_json TEXT NOT NULL CHECK(length(safe_json) <= 1024),
            changed_ms INTEGER NOT NULL CHECK(changed_ms >= 0));
        CREATE TABLE IF NOT EXISTS auto_grant_setting_changes (
            sequence INTEGER PRIMARY KEY AUTOINCREMENT,
            enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
            safe_json TEXT NOT NULL CHECK(length(safe_json) <= 1024),
            changed_ms INTEGER NOT NULL CHECK(changed_ms >= 0));
        CREATE TABLE IF NOT EXISTS auto_grants (
            sequence INTEGER PRIMARY KEY AUTOINCREMENT,
            auto_grant_id TEXT NOT NULL UNIQUE CHECK(length(auto_grant_id) = 36),
            principal_id TEXT NOT NULL,
            plan_id TEXT NOT NULL,
            basis_json TEXT NOT NULL CHECK(length(basis_json) <= 4096),
            classes_json TEXT NOT NULL CHECK(length(classes_json) <= 1024),
            approval_operation_id TEXT NOT NULL CHECK(length(approval_operation_id) = 36),
            granted_ms INTEGER NOT NULL CHECK(granted_ms >= 0),
            expires_ms INTEGER NOT NULL,
            revoked_ms INTEGER);
        CREATE INDEX IF NOT EXISTS auto_grants_plan ON auto_grants(plan_id);",
    )?;
    Ok(())
}

fn ms(value: u64) -> Result<i64> {
    Ok(i64::try_from(value)?)
}
fn unsigned(value: i64) -> Result<u64> {
    Ok(u64::try_from(value)?)
}

type GrantRow = (
    String,
    String,
    String,
    Option<String>,
    i64,
    i64,
    Option<i64>,
    i64,
    Option<i64>,
);
const GRANT_COLUMNS: &str =
    "grant_id,principal_id,class,node_id,created_ms,expires_ms,max_runs,runs,revoked_ms";

fn grant_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<GrantRow> {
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

fn grant(
    (grant_id, principal_id, class, node_id, created, expires, max_runs, runs, revoked): GrantRow,
) -> Result<StandingGrant> {
    Ok(StandingGrant {
        grant_id,
        principal_id,
        class: Class::parse(&class)?,
        node_id,
        created_ms: unsigned(created)?,
        expires_ms: unsigned(expires)?,
        max_runs: max_runs.map(unsigned).transpose()?,
        runs: unsigned(runs)?,
        revoked_ms: revoked.map(unsigned).transpose()?,
    })
}

fn grants(connection: &Connection) -> Result<Vec<StandingGrant>> {
    let mut statement = connection.prepare(&format!(
        "SELECT {GRANT_COLUMNS} FROM standing_grants ORDER BY created_ms, grant_id"
    ))?;
    let rows = statement
        .query_map([], grant_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(grant).collect()
}

fn settings(connection: &Connection) -> Result<Settings> {
    let row: Option<(i64, String, i64)> = connection
        .query_row(
            "SELECT enabled,safe_json,changed_ms FROM auto_grant_settings WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((enabled, safe, changed)) = row else {
        return Ok(Settings::default());
    };
    let safe: Vec<String> = serde_json::from_str(&safe)?;
    Ok(Settings {
        enabled: enabled == 1,
        safe: safe
            .iter()
            .map(|class| Class::parse(class))
            .collect::<Result<_>>()?,
        changed_ms: Some(unsigned(changed)?),
    })
}

type AutoRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    i64,
    i64,
    Option<i64>,
);
const AUTO_COLUMNS: &str = "auto_grant_id,principal_id,plan_id,basis_json,classes_json,approval_operation_id,granted_ms,expires_ms,revoked_ms";

fn auto_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AutoRow> {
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

fn auto(
    (
        auto_grant_id,
        principal_id,
        plan_id,
        basis,
        classes,
        approval_operation_id,
        granted,
        expires,
        revoked,
    ): AutoRow,
) -> Result<AutoGrant> {
    Ok(AutoGrant {
        auto_grant_id,
        principal_id,
        plan_id,
        basis: serde_json::from_str(&basis)?,
        classes: serde_json::from_str(&classes)?,
        approval_operation_id,
        granted_ms: unsigned(granted)?,
        expires_ms: unsigned(expires)?,
        revoked_ms: revoked.map(unsigned).transpose()?,
    })
}

/// Why execution of an auto-granted plan is refused, or None when it may go on.
pub(crate) fn execution_refusal(
    record: &AutoGrant,
    grants: &[StandingGrant],
    settings: &Settings,
    now: u64,
) -> Option<&'static str> {
    if record.revoked_ms.is_some() {
        return Some("This auto-grant was revoked");
    }
    if now >= record.expires_ms {
        return Some("This auto-grant expired");
    }
    match &record.basis {
        Basis::SafeList if !settings.enabled => Some("Auto-granting was turned off"),
        Basis::SafeList
            if record
                .classes
                .iter()
                .any(|class| !settings.safe.contains(class)) =>
        {
            Some("A class of this plan was removed from the safe list")
        }
        Basis::StandingGrant { grant_ids } => grant_ids
            .iter()
            .any(|id| {
                grants
                    .iter()
                    .find(|g| g.grant_id == *id)
                    .is_none_or(|g| g.revoked_ms.is_some() || now >= g.expires_ms)
            })
            .then_some("A standing grant behind this auto-grant was revoked or expired"),
        _ => None,
    }
}

/// The refusal for executing this plan, if an auto-grant was recorded for it
/// and no longer holds. Plans the owner approved return None. A plan is
/// approved at most once, so its auto-grant rows are all that apply. Runs on
/// the caller's connection, inside the execution snapshot's bounded read.
pub(crate) fn execution_refusal_in(
    connection: &Connection,
    plan_id: &str,
    now: u64,
) -> Result<Option<&'static str>> {
    let mut statement = connection.prepare(&format!(
        "SELECT {AUTO_COLUMNS} FROM auto_grants WHERE plan_id=?1"
    ))?;
    let records = statement
        .query_map([plan_id], auto_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(auto)
        .collect::<Result<Vec<_>>>()?;
    if records.is_empty() {
        return Ok(None);
    }
    let (grants, settings) = (grants(connection)?, settings(connection)?);
    Ok(records
        .iter()
        .find_map(|record| execution_refusal(record, &grants, &settings, now)))
}

/// The eef node whose role approved this plan, if one did.
pub(crate) fn role_node_in(connection: &Connection, plan_id: &str) -> Result<Option<String>> {
    let mut statement =
        connection.prepare("SELECT basis_json FROM auto_grants WHERE plan_id=?1")?;
    let bases = statement
        .query_map([plan_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for basis in bases {
        if let Basis::Role { node_id, .. } = serde_json::from_str(&basis)? {
            return Ok(Some(node_id));
        }
    }
    Ok(None)
}

impl JobStore {
    /// Plans a role approved whose approval has not expired, with the eef
    /// node that asked.
    pub(crate) fn role_granted_plans(&self, now: u64) -> Result<Vec<(String, String)>> {
        let connection = self.connection.lock().expect("job journal");
        let mut statement = connection.prepare(
            "SELECT plan_id,basis_json FROM auto_grants WHERE expires_ms>?1 AND revoked_ms IS NULL",
        )?;
        let rows = statement
            .query_map([ms(now)?], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut plans = Vec::new();
        for (plan, basis) in rows {
            if let Basis::Role { node_id, .. } = serde_json::from_str(&basis)? {
                plans.push((plan, node_id));
            }
        }
        Ok(plans)
    }

    /// Plans whose unexpired auto-grant no longer holds. Their approval is
    /// withdrawn in the plan itself, so a coordinator that does not read
    /// this table (such as 0.4.0 after a downgrade) cannot run them either.
    pub(crate) fn auto_grant_unheld_plans(&self, now: u64) -> Result<Vec<String>> {
        let connection = self.connection.lock().expect("job journal");
        let mut statement = connection.prepare(&format!(
            "SELECT {AUTO_COLUMNS} FROM auto_grants WHERE expires_ms>?1 ORDER BY granted_ms"
        ))?;
        let records = statement
            .query_map([ms(now)?], auto_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(auto)
            .collect::<Result<Vec<_>>>()?;
        let (grants, settings) = (grants(&connection)?, settings(&connection)?);
        let mut plans = records
            .iter()
            .filter(|r| execution_refusal(r, &grants, &settings, now).is_some())
            .map(|r| r.plan_id.clone())
            .collect::<Vec<_>>();
        plans.dedup();
        Ok(plans)
    }

    pub(crate) fn standing_grants(&self) -> Result<(Settings, Vec<StandingGrant>)> {
        let connection = self.connection.lock().expect("job journal");
        Ok((settings(&connection)?, grants(&connection)?))
    }

    pub(crate) fn standing_grant_add(&self, grant: &StandingGrant) -> Result<()> {
        let connection = self.connection.lock().expect("job journal");
        let count: i64 =
            connection.query_row("SELECT count(*) FROM standing_grants", [], |r| r.get(0))?;
        if usize::try_from(count)? >= MAX_STANDING_GRANTS {
            bail!("Standing grant storage is full; nothing was added")
        }
        connection.execute(
            &format!(
                "INSERT INTO standing_grants({GRANT_COLUMNS}) VALUES(?1,?2,?3,?4,?5,?6,?7,0,NULL)"
            ),
            params![
                grant.grant_id,
                grant.principal_id,
                grant.class.as_str(),
                grant.node_id,
                ms(grant.created_ms)?,
                ms(grant.expires_ms)?,
                grant.max_runs.map(ms).transpose()?
            ],
        )?;
        Ok(())
    }

    /// Revoke a standing grant or an auto-grant by its ID; true when changed.
    pub(crate) fn grant_revoke(&self, id: &str, now: u64) -> Result<bool> {
        let connection = self.connection.lock().expect("job journal");
        let tx = connection.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE standing_grants SET revoked_ms=?2 WHERE grant_id=?1 AND revoked_ms IS NULL",
            params![id, ms(now)?],
        )? + tx.execute(
            "UPDATE auto_grants SET revoked_ms=?2 WHERE auto_grant_id=?1 AND revoked_ms IS NULL",
            params![id, ms(now)?],
        )?;
        let known: i64 = tx.query_row(
            "SELECT (SELECT count(*) FROM standing_grants WHERE grant_id=?1)
                  + (SELECT count(*) FROM auto_grants WHERE auto_grant_id=?1)",
            [id],
            |r| r.get(0),
        )?;
        if known == 0 {
            bail!("No standing grant or auto-grant has that ID")
        }
        tx.commit()?;
        Ok(changed > 0)
    }

    pub(crate) fn auto_grant_settings_set(
        &self,
        enabled: bool,
        safe: &[Class],
        now: u64,
    ) -> Result<bool> {
        let connection = self.connection.lock().expect("job journal");
        let current = settings(&connection)?;
        let safe_set = safe
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>();
        if current.changed_ms.is_some() && current.enabled == enabled && current.safe == safe_set {
            return Ok(false);
        }
        let json = serde_json::to_string(&safe_set.iter().map(|c| c.as_str()).collect::<Vec<_>>())?;
        let tx = connection.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO auto_grant_settings(id,enabled,safe_json,changed_ms) VALUES(1,?1,?2,?3)
             ON CONFLICT(id) DO UPDATE SET enabled=excluded.enabled,safe_json=excluded.safe_json,changed_ms=excluded.changed_ms",
            params![i64::from(enabled), json, ms(now)?],
        )?;
        tx.execute(
            "INSERT INTO auto_grant_setting_changes(enabled,safe_json,changed_ms) VALUES(?1,?2,?3)",
            params![i64::from(enabled), json, ms(now)?],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Journal an auto-grant and count a run against its standing grants.
    pub(crate) fn auto_grant_record(&self, record: &AutoGrant) -> Result<()> {
        let connection = self.connection.lock().expect("job journal");
        let tx = connection.unchecked_transaction()?;
        if let Basis::StandingGrant { grant_ids } = &record.basis {
            for id in grant_ids {
                let counted = tx.execute(
                    "UPDATE standing_grants SET runs=runs+1 WHERE grant_id=?1 AND revoked_ms IS NULL
                     AND (max_runs IS NULL OR runs < max_runs)",
                    [id],
                )?;
                if counted != 1 {
                    bail!("A standing grant was revoked or used up; nothing was granted")
                }
            }
        }
        tx.execute(
            &format!(
                "INSERT INTO auto_grants({AUTO_COLUMNS}) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,NULL)"
            ),
            params![
                record.auto_grant_id,
                record.principal_id,
                record.plan_id,
                serde_json::to_string(&record.basis)?,
                serde_json::to_string(&record.classes)?,
                record.approval_operation_id,
                ms(record.granted_ms)?,
                ms(record.expires_ms)?
            ],
        )?;
        let sequence = tx.last_insert_rowid();
        if sequence > MAX_AUTO_GRANTS as i64 {
            // Keep the log bounded, but never drop a grant that may still run.
            tx.execute(
                "DELETE FROM auto_grants WHERE sequence <= ?1 AND expires_ms < ?2",
                params![sequence - MAX_AUTO_GRANTS as i64, ms(record.granted_ms)?],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn auto_grants_recent(&self, limit: usize) -> Result<Vec<AutoGrant>> {
        let connection = self.connection.lock().expect("job journal");
        let mut statement = connection.prepare(&format!(
            "SELECT {AUTO_COLUMNS} FROM auto_grants ORDER BY sequence DESC LIMIT ?1"
        ))?;
        let rows = statement
            .query_map(params![i64::try_from(limit)?], auto_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut records = rows.into_iter().map(auto).collect::<Result<Vec<_>>>()?;
        records.reverse();
        Ok(records)
    }

    /// The refusal for executing this plan, if an auto-grant was recorded for
    /// it and no longer holds (see `execution_refusal_in`).
    #[cfg(test)]
    pub(crate) fn auto_grant_execution_refusal(
        &self,
        plan_id: &str,
        now: u64,
    ) -> Result<Option<&'static str>> {
        execution_refusal_in(&self.connection.lock().expect("job journal"), plan_id, now)
    }

    /// Remove an auto-grant whose approval did not happen.
    pub(crate) fn auto_grant_withdraw(&self, auto_grant_id: &str) -> Result<()> {
        let connection = self.connection.lock().expect("job journal");
        connection.execute(
            "DELETE FROM auto_grants WHERE auto_grant_id=?1",
            [auto_grant_id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::standing_grants::Class;

    const P: &str = "8f6c2c62-1d7e-4a43-9a8b-2f1e6f0f1a01";
    const G: &str = "9f6c2c62-1d7e-4a43-9a8b-2f1e6f0f1a02";
    const A: &str = "af6c2c62-1d7e-4a43-9a8b-2f1e6f0f1a03";

    fn standing(max_runs: Option<u64>) -> StandingGrant {
        StandingGrant {
            grant_id: G.into(),
            principal_id: P.into(),
            class: Class::StatusRead,
            node_id: None,
            created_ms: 1,
            expires_ms: 1_000,
            max_runs,
            runs: 0,
            revoked_ms: None,
        }
    }
    fn record(basis: Basis) -> AutoGrant {
        AutoGrant {
            auto_grant_id: A.into(),
            principal_id: P.into(),
            plan_id: "plan".into(),
            basis,
            classes: vec![Class::StatusRead],
            approval_operation_id: "df6c2c62-1d7e-4a43-9a8b-2f1e6f0f1a06".into(),
            granted_ms: 10,
            expires_ms: 500,
            revoked_ms: None,
        }
    }

    #[test]
    fn settings_start_off_and_changes_are_journaled() {
        let store = JobStore::in_memory().unwrap();
        let (settings, grants) = store.standing_grants().unwrap();
        assert_eq!(settings, Settings::default());
        assert!(grants.is_empty());
        assert!(
            store
                .auto_grant_settings_set(true, &[Class::StatusRead], 5)
                .unwrap()
        );
        assert!(
            !store
                .auto_grant_settings_set(true, &[Class::StatusRead], 6)
                .unwrap()
        );
        let (settings, _) = store.standing_grants().unwrap();
        assert!(settings.enabled);
        assert_eq!(
            settings.safe.into_iter().collect::<Vec<_>>(),
            vec![Class::StatusRead]
        );
        let changes: i64 = store
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM auto_grant_setting_changes", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(changes, 1);
    }

    #[test]
    fn a_plan_a_role_approved_is_found_with_its_node() {
        let store = JobStore::in_memory().unwrap();
        let basis = Basis::Role {
            node_id: "pc-1".into(),
            role: "Trusted".into(),
        };
        let approved = AutoGrant {
            principal_id: String::new(),
            ..record(basis)
        };
        store.auto_grant_record(&approved).unwrap();
        let plans = vec![("plan".to_owned(), "pc-1".to_owned())];
        assert_eq!(store.role_granted_plans(20).unwrap(), plans);
        assert!(store.role_granted_plans(500).unwrap().is_empty());
        assert_eq!(store.auto_grants_recent(5).unwrap(), vec![approved]);
        let connection = store.connection.lock().unwrap();
        let node = role_node_in(&connection, "plan").unwrap();
        assert_eq!(node.as_deref(), Some("pc-1"));
        assert_eq!(role_node_in(&connection, "other").unwrap(), None);
    }

    #[test]
    fn runs_are_counted_and_revocation_stops_execution() {
        let store = JobStore::in_memory().unwrap();
        store.standing_grant_add(&standing(Some(1))).unwrap();
        let granted = record(Basis::StandingGrant {
            grant_ids: vec![G.into()],
        });
        store.auto_grant_record(&granted).unwrap();
        assert_eq!(store.standing_grants().unwrap().1[0].runs, 1);
        // Used up: a second auto-grant from the same grant is refused.
        assert!(
            store
                .auto_grant_record(&AutoGrant {
                    auto_grant_id: "bf6c2c62-1d7e-4a43-9a8b-2f1e6f0f1a04".into(),
                    ..granted.clone()
                })
                .is_err()
        );
        assert_eq!(
            store.auto_grant_execution_refusal("plan", 20).unwrap(),
            None
        );
        assert_eq!(
            store
                .auto_grant_execution_refusal("other-plan", 20)
                .unwrap(),
            None,
            "owner approvals are untouched"
        );
        assert!(
            store
                .auto_grant_execution_refusal("plan", 500)
                .unwrap()
                .is_some(),
            "expired"
        );
        assert!(store.grant_revoke(G, 30).unwrap());
        assert!(!store.grant_revoke(G, 31).unwrap());
        assert!(
            store
                .auto_grant_execution_refusal("plan", 40)
                .unwrap()
                .unwrap()
                .contains("revoked")
        );
        assert!(
            store
                .grant_revoke("cf6c2c62-1d7e-4a43-9a8b-2f1e6f0f1a05", 40)
                .is_err()
        );
    }

    #[test]
    fn safe_list_grants_stop_when_auto_granting_is_turned_off() {
        let store = JobStore::in_memory().unwrap();
        store
            .auto_grant_settings_set(true, &[Class::StatusRead], 1)
            .unwrap();
        store.auto_grant_record(&record(Basis::SafeList)).unwrap();
        assert_eq!(
            store.auto_grant_execution_refusal("plan", 20).unwrap(),
            None
        );
        store.auto_grant_settings_set(true, &[], 21).unwrap();
        assert!(
            store
                .auto_grant_execution_refusal("plan", 22)
                .unwrap()
                .is_some()
        );
        store
            .auto_grant_settings_set(false, &[Class::StatusRead], 23)
            .unwrap();
        assert!(
            store
                .auto_grant_execution_refusal("plan", 24)
                .unwrap()
                .unwrap()
                .contains("off")
        );
        assert!(store.grant_revoke(A, 25).unwrap());
        assert!(
            store
                .auto_grant_execution_refusal("plan", 26)
                .unwrap()
                .unwrap()
                .contains("revoked")
        );
    }
}
