//! Job graph state in the existing job journal: one row per graph, one per
//! part and one per attempt. New tables only, so the `durable_jobs` rows a
//! downgraded 0.4 coordinator reads keep their 0.4 shape and graph jobs are
//! simply invisible to it.
use super::*;
use crate::job_graph::{
    AttemptOutcome, GraphSpec, GraphStatus, MAX_GRAPHS, PartState, PartStatus, after_attempt,
    graph_status, ready_parts, validate_graph_id,
};
use std::collections::BTreeMap;

pub(super) fn initialize(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS job_graphs (
            graph_id TEXT PRIMARY KEY CHECK(length(graph_id) BETWEEN 1 AND 64),
            spec_json TEXT NOT NULL CHECK(length(spec_json) <= 2097152),
            status TEXT NOT NULL
                CHECK(status IN ('running','succeeded','failed','interrupted')),
            approval_operation_id TEXT NOT NULL
                CHECK(length(approval_operation_id) BETWEEN 1 AND 128),
            created_ms INTEGER NOT NULL CHECK(created_ms >= 0),
            updated_ms INTEGER NOT NULL CHECK(updated_ms >= 0));
        CREATE TABLE IF NOT EXISTS graph_parts (
            graph_id TEXT NOT NULL,
            part_id TEXT NOT NULL CHECK(length(part_id) BETWEEN 1 AND 64),
            node_id TEXT NOT NULL CHECK(length(node_id) BETWEEN 1 AND 128),
            status TEXT NOT NULL
                CHECK(status IN ('waiting','running','succeeded','failed','interrupted')),
            attempts INTEGER NOT NULL CHECK(attempts >= 0),
            updated_ms INTEGER NOT NULL CHECK(updated_ms >= 0),
            PRIMARY KEY(graph_id, part_id));
        CREATE TABLE IF NOT EXISTS graph_part_attempts (
            graph_id TEXT NOT NULL,
            part_id TEXT NOT NULL,
            attempt INTEGER NOT NULL CHECK(attempt >= 1),
            node_id TEXT NOT NULL CHECK(length(node_id) BETWEEN 1 AND 128),
            started_ms INTEGER NOT NULL CHECK(started_ms >= 0),
            finished_ms INTEGER CHECK(finished_ms IS NULL OR finished_ms >= 0),
            outcome TEXT
                CHECK(outcome IS NULL OR outcome IN ('succeeded','failed','interrupted')),
            PRIMARY KEY(graph_id, part_id, attempt));",
    )?;
    Ok(())
}

/// One graph job as stored.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct GraphRecord {
    pub graph_id: String,
    pub spec: GraphSpec,
    pub status: GraphStatus,
    pub approval_operation_id: String,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub parts: BTreeMap<String, PartState>,
}

fn ms(value: u64) -> Result<i64> {
    Ok(i64::try_from(value)?)
}

fn read_graph(connection: &Connection, graph_id: &str) -> Result<Option<GraphRecord>> {
    let row = connection
        .query_row(
            "SELECT spec_json,status,approval_operation_id,created_ms,updated_ms
             FROM job_graphs WHERE graph_id=?1",
            [graph_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((spec, status, approval_operation_id, created, updated)) = row else {
        return Ok(None);
    };
    let spec: GraphSpec = serde_json::from_str(&spec).context("Stored job graph is invalid")?;
    let mut statement = connection
        .prepare("SELECT part_id,node_id,status,attempts FROM graph_parts WHERE graph_id=?1")?;
    let rows = statement
        .query_map([graph_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut parts = BTreeMap::new();
    for (part_id, node_id, status, attempts) in rows {
        let state = PartState {
            node_id,
            status: PartStatus::parse(&status)?,
            attempts: u32::try_from(attempts)?,
        };
        parts.insert(part_id, state);
    }
    if parts.len() != spec.parts.len() || spec.parts.iter().any(|p| !parts.contains_key(&p.part_id))
    {
        bail!("Stored job graph parts do not match its plan; retained without use")
    }
    Ok(Some(GraphRecord {
        graph_id: graph_id.to_owned(),
        spec,
        status: GraphStatus::parse(&status)?,
        approval_operation_id,
        created_ms: u64::try_from(created)?,
        updated_ms: u64::try_from(updated)?,
        parts,
    }))
}

fn set_part(
    connection: &Connection,
    graph_id: &str,
    part_id: &str,
    status: PartStatus,
    attempts: u32,
    now: u64,
) -> Result<()> {
    connection.execute(
        "UPDATE graph_parts SET status=?3,attempts=?4,updated_ms=?5 WHERE graph_id=?1 AND part_id=?2",
        params![graph_id, part_id, status.as_str(), attempts, ms(now)?],
    )?;
    Ok(())
}

fn set_graph(connection: &Connection, graph_id: &str, status: GraphStatus, now: u64) -> Result<()> {
    connection.execute(
        "UPDATE job_graphs SET status=?2,updated_ms=?3 WHERE graph_id=?1",
        params![graph_id, status.as_str(), ms(now)?],
    )?;
    Ok(())
}

impl JobStore {
    /// Record an owner-approved graph. Every part starts waiting.
    pub(crate) fn graph_create(
        &self,
        graph_id: &str,
        spec: &GraphSpec,
        approval_operation_id: &str,
        now: u64,
    ) -> Result<()> {
        validate_graph_id(graph_id)?;
        spec.validate()?;
        if approval_operation_id.is_empty() || approval_operation_id.len() > 128 {
            bail!("A job graph needs the owner approval that admitted it")
        }
        let connection = self.connection.lock().expect("job journal");
        let count: i64 =
            connection.query_row("SELECT count(*) FROM job_graphs", [], |row| row.get(0))?;
        if usize::try_from(count)? >= MAX_GRAPHS {
            bail!("The job journal holds the most graph jobs it allows; no graph was recorded")
        }
        let tx = connection.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO job_graphs(graph_id,spec_json,status,approval_operation_id,created_ms,updated_ms)
             VALUES(?1,?2,'running',?3,?4,?4)",
            params![
                graph_id,
                serde_json::to_string(spec)?,
                approval_operation_id,
                ms(now)?
            ],
        )
        .context("A job graph with this ID already exists")?;
        for part in &spec.parts {
            tx.execute(
                "INSERT INTO graph_parts(graph_id,part_id,node_id,status,attempts,updated_ms)
                 VALUES(?1,?2,?3,'waiting',0,?4)",
                params![graph_id, part.part_id, part.node_id, ms(now)?],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn graph_read(&self, graph_id: &str) -> Result<Option<GraphRecord>> {
        let connection = self.connection.lock().expect("job journal");
        read_graph(&connection, graph_id)
    }

    /// Start the next attempt of a ready part and return its number.
    pub(crate) fn graph_part_start(&self, graph_id: &str, part_id: &str, now: u64) -> Result<u32> {
        let connection = self.connection.lock().expect("job journal");
        let graph = read_graph(&connection, graph_id)?.context("Unknown job graph")?;
        if graph.status != GraphStatus::Running {
            bail!("This job graph has finished; no part was started")
        }
        if !ready_parts(&graph.spec, &graph.parts)
            .iter()
            .any(|id| id == part_id)
        {
            bail!("This part is not ready to start")
        }
        let part = graph.spec.part(part_id).context("Unknown graph part")?;
        let attempt = graph.parts[part_id].attempts + 1;
        if attempt > part.max_attempts {
            bail!("This part has no attempts left")
        }
        let tx = connection.unchecked_transaction()?;
        set_part(&tx, graph_id, part_id, PartStatus::Running, attempt, now)?;
        tx.execute(
            "INSERT INTO graph_part_attempts(graph_id,part_id,attempt,node_id,started_ms)
             VALUES(?1,?2,?3,?4,?5)",
            params![graph_id, part_id, attempt, part.node_id, ms(now)?],
        )?;
        tx.commit()?;
        Ok(attempt)
    }

    /// Record how a running attempt ended and return the graph's status.
    pub(crate) fn graph_part_finish(
        &self,
        graph_id: &str,
        part_id: &str,
        attempt: u32,
        outcome: AttemptOutcome,
        now: u64,
    ) -> Result<GraphStatus> {
        let connection = self.connection.lock().expect("job journal");
        let mut graph = read_graph(&connection, graph_id)?.context("Unknown job graph")?;
        let part = graph
            .spec
            .part(part_id)
            .context("Unknown graph part")?
            .clone();
        let state = graph.parts.get_mut(part_id).context("Unknown graph part")?;
        if state.status != PartStatus::Running || state.attempts != attempt {
            bail!("This attempt is not the part's running attempt")
        }
        state.status = after_attempt(&part, attempt, outcome);
        let status = graph_status(&graph.parts);
        let tx = connection.unchecked_transaction()?;
        tx.execute(
            "UPDATE graph_part_attempts SET finished_ms=?4,outcome=?5
             WHERE graph_id=?1 AND part_id=?2 AND attempt=?3 AND outcome IS NULL",
            params![graph_id, part_id, attempt, ms(now)?, outcome.as_str()],
        )?;
        set_part(
            &tx,
            graph_id,
            part_id,
            graph.parts[part_id].status,
            attempt,
            now,
        )?;
        set_graph(&tx, graph_id, status, now)?;
        tx.commit()?;
        Ok(status)
    }

    /// On coordinator start: every graph left running is interrupted, with its
    /// unfinished parts and attempts. Nothing is resumed; whether a running
    /// attempt took effect is not known, so a new request is needed.
    pub(crate) fn graph_interrupt_unfinished(&self, now: u64) -> Result<Vec<String>> {
        let connection = self.connection.lock().expect("job journal");
        let mut statement = connection
            .prepare("SELECT graph_id FROM job_graphs WHERE status='running' ORDER BY graph_id")?;
        let graphs = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);
        let tx = connection.unchecked_transaction()?;
        for graph_id in &graphs {
            tx.execute(
                "UPDATE graph_part_attempts SET finished_ms=?2,outcome='interrupted'
                 WHERE graph_id=?1 AND outcome IS NULL",
                params![graph_id, ms(now)?],
            )?;
            tx.execute(
                "UPDATE graph_parts SET status='interrupted',updated_ms=?2
                 WHERE graph_id=?1 AND status IN ('waiting','running')",
                params![graph_id, ms(now)?],
            )?;
            set_graph(&tx, graph_id, GraphStatus::Interrupted, now)?;
        }
        tx.commit()?;
        Ok(graphs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job_graph::tests::fan_out_fan_in;

    fn finish(store: &JobStore, part: &str, outcome: AttemptOutcome) -> GraphStatus {
        let attempt = store.graph_part_start("g1", part, 10).unwrap();
        store
            .graph_part_finish("g1", part, attempt, outcome, 11)
            .unwrap()
    }

    #[test]
    fn a_fan_out_fan_in_graph_runs_to_success() {
        let store = JobStore::in_memory().unwrap();
        store
            .graph_create("g1", &fan_out_fan_in(), "approval-1", 1)
            .unwrap();
        assert!(
            store
                .graph_create("g1", &fan_out_fan_in(), "approval-1", 1)
                .is_err()
        );
        // The merge waits for both sides of the fan-out.
        assert!(store.graph_part_start("g1", "merge", 2).is_err());
        assert!(store.graph_part_start("g1", "left", 2).is_err());
        assert_eq!(
            finish(&store, "split", AttemptOutcome::Succeeded),
            GraphStatus::Running
        );
        let left = store.graph_part_start("g1", "left", 3).unwrap();
        let right = store.graph_part_start("g1", "right", 3).unwrap();
        assert!(store.graph_part_start("g1", "merge", 3).is_err());
        store
            .graph_part_finish("g1", "left", left, AttemptOutcome::Succeeded, 4)
            .unwrap();
        store
            .graph_part_finish("g1", "right", right, AttemptOutcome::Succeeded, 4)
            .unwrap();
        assert_eq!(
            finish(&store, "merge", AttemptOutcome::Succeeded),
            GraphStatus::Succeeded
        );
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.status, GraphStatus::Succeeded);
        assert!(
            graph
                .parts
                .values()
                .all(|p| p.status == PartStatus::Succeeded)
        );
        assert_eq!(graph.approval_operation_id, "approval-1");
        // A finished graph starts nothing more.
        assert!(store.graph_part_start("g1", "split", 12).is_err());
    }

    #[test]
    fn a_repeat_safe_part_is_retried_on_its_own() {
        let store = JobStore::in_memory().unwrap();
        let mut spec = fan_out_fan_in();
        spec.parts[0].repeat_safe = true;
        spec.parts[0].max_attempts = 2;
        store.graph_create("g1", &spec, "approval-1", 1).unwrap();
        assert_eq!(
            finish(&store, "split", AttemptOutcome::Failed),
            GraphStatus::Running
        );
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.parts["split"].status, PartStatus::Waiting);
        assert_eq!(graph.parts["split"].attempts, 1);
        assert_eq!(store.graph_part_start("g1", "split", 5).unwrap(), 2);
        assert_eq!(
            store
                .graph_part_finish("g1", "split", 2, AttemptOutcome::Failed, 6)
                .unwrap(),
            GraphStatus::Failed
        );
    }

    #[test]
    fn a_failed_part_blocks_new_parts_but_running_ones_finish() {
        let store = JobStore::in_memory().unwrap();
        store
            .graph_create("g1", &fan_out_fan_in(), "approval-1", 1)
            .unwrap();
        finish(&store, "split", AttemptOutcome::Succeeded);
        let left = store.graph_part_start("g1", "left", 3).unwrap();
        let right = store.graph_part_start("g1", "right", 3).unwrap();
        assert_eq!(
            store
                .graph_part_finish("g1", "left", left, AttemptOutcome::Failed, 4)
                .unwrap(),
            GraphStatus::Running
        );
        // A stale or repeated report for the finished attempt is refused.
        assert!(
            store
                .graph_part_finish("g1", "left", left, AttemptOutcome::Succeeded, 4)
                .is_err()
        );
        assert_eq!(
            store
                .graph_part_finish("g1", "right", right, AttemptOutcome::Succeeded, 5)
                .unwrap(),
            GraphStatus::Failed
        );
        assert!(store.graph_part_start("g1", "merge", 6).is_err());
    }

    #[test]
    fn unfinished_graphs_are_interrupted_on_reopen_and_not_resumed() {
        let dir = std::env::temp_dir().join(format!("eef-graph-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.db");
        let _ = std::fs::remove_file(&path);
        drop(Connection::open(&path).unwrap());
        {
            let store = JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
            store
                .graph_create("g1", &fan_out_fan_in(), "approval-1", 1)
                .unwrap();
            store.graph_part_start("g1", "split", 2).unwrap();
            store
                .graph_create("done", &fan_out_fan_in(), "approval-2", 1)
                .unwrap();
        }
        let store = JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
        let interrupted = store.graph_interrupt_unfinished(3).unwrap();
        assert_eq!(interrupted, ["done", "g1"]);
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.status, GraphStatus::Interrupted);
        assert!(
            graph
                .parts
                .values()
                .all(|p| p.status == PartStatus::Interrupted)
        );
        assert!(store.graph_part_start("g1", "split", 4).is_err());
        let outcome: String = {
            let connection = store.connection.lock().unwrap();
            connection
                .query_row(
                    "SELECT outcome FROM graph_part_attempts WHERE graph_id='g1'",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        };
        assert_eq!(outcome, "interrupted");
        assert!(store.graph_interrupt_unfinished(5).unwrap().is_empty());
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_real_0_4_0_journal_gains_only_the_graph_tables() {
        let dir = std::env::temp_dir().join(format!("eef-graph-040-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.db");
        let _ = std::fs::remove_file(&path);
        let schema = |connection: &Connection| {
            let mut statement = connection
                .prepare("SELECT name,sql FROM sqlite_master ORDER BY name")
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
            schema(&connection)
        };
        let store = JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
        store
            .graph_create("g1", &fan_out_fan_in(), "approval-1", 1)
            .unwrap();
        drop(store);
        let after = schema(&Connection::open(&path).unwrap());
        // Every 0.4.0 table and index keeps its exact definition.
        for entry in &before {
            assert!(after.contains(entry), "{entry:?} changed");
        }
        let names = after
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>();
        for table in ["job_graphs", "graph_parts", "graph_part_attempts"] {
            assert!(names.contains(&table), "{table} missing");
        }
        // 0.4.0 reads durable_jobs; a graph adds no row there.
        let rows: i64 = Connection::open(&path)
            .unwrap()
            .query_row("SELECT count(*) FROM durable_jobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
