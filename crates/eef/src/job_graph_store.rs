//! Job graph state in the existing job journal: one row per graph, one per
//! part and one per attempt. New tables only, so the `durable_jobs` rows a
//! downgraded 0.4 coordinator reads keep their 0.4 shape and graph jobs are
//! simply invisible to it.
use super::*;
use crate::job_graph::{
    Asked, AttemptOutcome, GraphRecord, GraphSpec, GraphStatus, MAX_GRAPHS, PartState, PartStatus,
    after_attempt, graph_status, ready_parts, validate_graph_id,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn initialize(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS job_graphs (
            graph_id TEXT PRIMARY KEY CHECK(length(graph_id) BETWEEN 1 AND 64),
            grant_job_id TEXT NOT NULL UNIQUE CHECK(length(grant_job_id) = 32),
            spec_json TEXT NOT NULL CHECK(length(spec_json) <= 2097152),
            status TEXT NOT NULL CHECK(status IN
                ('proposed','running','succeeded','failed','interrupted','stopped')),
            approval_operation_id TEXT CHECK(approval_operation_id IS NULL
                OR length(approval_operation_id) BETWEEN 1 AND 128),
            approved_ms INTEGER CHECK(approved_ms IS NULL OR approved_ms >= 0),
            stop_requested_ms INTEGER
                CHECK(stop_requested_ms IS NULL OR stop_requested_ms >= 0),
            created_ms INTEGER NOT NULL CHECK(created_ms >= 0),
            updated_ms INTEGER NOT NULL CHECK(updated_ms >= 0));
        CREATE TABLE IF NOT EXISTS graph_parts (
            graph_id TEXT NOT NULL,
            part_id TEXT NOT NULL CHECK(length(part_id) BETWEEN 1 AND 64),
            node_id TEXT NOT NULL CHECK(length(node_id) BETWEEN 1 AND 128),
            grant_task_id TEXT NOT NULL CHECK(length(grant_task_id) = 32),
            status TEXT NOT NULL CHECK(status IN
                ('waiting','running','succeeded','failed','interrupted','stopped')),
            attempts INTEGER NOT NULL CHECK(attempts >= 0),
            windows INTEGER NOT NULL DEFAULT 0 CHECK(windows >= 0),
            session_started_ms INTEGER
                CHECK(session_started_ms IS NULL OR session_started_ms >= 0),
            paused_ms INTEGER CHECK(paused_ms IS NULL OR paused_ms >= 0),
            pause_reason TEXT CHECK(pause_reason IS NULL OR length(pause_reason) <= 256),
            moves INTEGER NOT NULL DEFAULT 0 CHECK(moves >= 0),
            refusal TEXT CHECK(refusal IS NULL OR length(refusal) <= 1024),
            updated_ms INTEGER NOT NULL CHECK(updated_ms >= 0),
            PRIMARY KEY(graph_id, part_id));
        CREATE TABLE IF NOT EXISTS graph_part_attempts (
            graph_id TEXT NOT NULL,
            part_id TEXT NOT NULL,
            attempt INTEGER NOT NULL CHECK(attempt >= 1),
            node_id TEXT NOT NULL CHECK(length(node_id) BETWEEN 1 AND 128),
            grant_id TEXT NOT NULL UNIQUE CHECK(length(grant_id) BETWEEN 1 AND 64),
            grant_json TEXT NOT NULL CHECK(length(grant_json) <= 65536),
            started_ms INTEGER NOT NULL CHECK(started_ms >= 0),
            accepted_ms INTEGER CHECK(accepted_ms IS NULL OR accepted_ms >= 0),
            finished_ms INTEGER CHECK(finished_ms IS NULL OR finished_ms >= 0),
            report_json TEXT CHECK(report_json IS NULL OR length(report_json) <= 2097152),
            stop_sent_ms INTEGER CHECK(stop_sent_ms IS NULL OR stop_sent_ms >= 0),
            stop_settled_ms INTEGER CHECK(stop_settled_ms IS NULL OR stop_settled_ms >= 0),
            stop_json TEXT CHECK(stop_json IS NULL OR length(stop_json) <= 65536),
            outcome TEXT
                CHECK(outcome IS NULL OR outcome IN ('succeeded','failed','interrupted')),
            PRIMARY KEY(graph_id, part_id, attempt));
        CREATE TABLE IF NOT EXISTS graph_part_windows (
            graph_id TEXT NOT NULL,
            part_id TEXT NOT NULL,
            window_no INTEGER NOT NULL CHECK(window_no >= 1),
            node_id TEXT NOT NULL CHECK(length(node_id) BETWEEN 1 AND 128),
            grant_id TEXT NOT NULL UNIQUE CHECK(length(grant_id) BETWEEN 1 AND 64),
            task_id TEXT NOT NULL UNIQUE CHECK(length(task_id) = 32),
            grant_json TEXT NOT NULL CHECK(length(grant_json) <= 65536),
            started_ms INTEGER NOT NULL CHECK(started_ms >= 0),
            accepted_ms INTEGER CHECK(accepted_ms IS NULL OR accepted_ms >= 0),
            finished_ms INTEGER CHECK(finished_ms IS NULL OR finished_ms >= 0),
            report_json TEXT CHECK(report_json IS NULL OR length(report_json) <= 2097152),
            stop_sent_ms INTEGER CHECK(stop_sent_ms IS NULL OR stop_sent_ms >= 0),
            stop_settled_ms INTEGER CHECK(stop_settled_ms IS NULL OR stop_settled_ms >= 0),
            stop_json TEXT CHECK(stop_json IS NULL OR length(stop_json) <= 65536),
            outcome TEXT
                CHECK(outcome IS NULL OR outcome IN ('succeeded','failed','interrupted')),
            PRIMARY KEY(graph_id, part_id, window_no));
        CREATE TABLE IF NOT EXISTS graph_part_moves (
            graph_id TEXT NOT NULL,
            part_id TEXT NOT NULL,
            move_no INTEGER NOT NULL CHECK(move_no >= 1),
            from_node TEXT NOT NULL CHECK(length(from_node) BETWEEN 1 AND 128),
            to_node TEXT NOT NULL CHECK(length(to_node) BETWEEN 1 AND 128),
            at_ms INTEGER NOT NULL CHECK(at_ms >= 0),
            reason TEXT NOT NULL CHECK(reason IN ('busy','lost','manual','other')),
            PRIMARY KEY(graph_id, part_id, move_no));
        CREATE TABLE IF NOT EXISTS graph_asked (
            graph_id TEXT PRIMARY KEY,
            node_id TEXT NOT NULL CHECK(length(node_id) BETWEEN 1 AND 128),
            module_id TEXT NOT NULL CHECK(length(module_id) BETWEEN 1 AND 128),
            title TEXT NOT NULL CHECK(length(title) BETWEEN 1 AND 200),
            why TEXT CHECK(why IS NULL OR length(why) <= 1000),
            by_list INTEGER NOT NULL DEFAULT 0 CHECK(by_list IN (0,1)));",
    )?;
    Ok(())
}

/// Why a part moved to another eef node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MoveReason {
    /// The person at its PC was busy.
    Busy,
    /// Its eef node stopped answering.
    #[allow(dead_code)]
    Lost,
    /// The owner moved it.
    #[allow(dead_code)]
    Manual,
}
impl MoveReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Busy => "busy",
            Self::Lost => "lost",
            Self::Manual => "manual",
        }
    }
}

fn empty_timeline() -> Value {
    json!({"started_ms": null, "finished_ms": null, "attempts": [], "windows": [], "moves": []})
}

fn compact_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn ms(value: u64) -> Result<i64> {
    Ok(i64::try_from(value)?)
}

fn read_graph(connection: &Connection, graph_id: &str) -> Result<Option<GraphRecord>> {
    let row = connection
        .query_row(
            "SELECT spec_json,status,approval_operation_id,approved_ms,created_ms,updated_ms,
             grant_job_id,stop_requested_ms FROM job_graphs WHERE graph_id=?1",
            [graph_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                ))
            },
        )
        .optional()?;
    let Some((spec, status, approval_operation_id, approved, created, updated, grant_job_id, stop)) =
        row
    else {
        return Ok(None);
    };
    let spec: GraphSpec = serde_json::from_str(&spec).context("Stored job graph is invalid")?;
    let mut statement = connection.prepare(
        "SELECT part_id,node_id,status,attempts,grant_task_id,refusal,windows,
                  session_started_ms,paused_ms,pause_reason,moves FROM graph_parts
                  WHERE graph_id=?1",
    )?;
    let rows = statement
        .query_map([graph_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, Option<i64>>(7)?,
                row.get::<_, Option<i64>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, i64>(10)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut parts = BTreeMap::new();
    for (
        part_id,
        node_id,
        status,
        attempts,
        grant_task_id,
        refusal,
        windows,
        session,
        paused,
        pause_reason,
        moves,
    ) in rows
    {
        let state = PartState {
            node_id,
            grant_task_id,
            status: PartStatus::parse(&status)?,
            attempts: u32::try_from(attempts)?,
            windows: u32::try_from(windows)?,
            session_started_ms: session.map(u64::try_from).transpose()?,
            paused_ms: paused.map(u64::try_from).transpose()?,
            pause_reason,
            moves: u32::try_from(moves)?,
            refusal,
        };
        parts.insert(part_id, state);
    }
    if parts.len() != spec.parts.len() || spec.parts.iter().any(|p| !parts.contains_key(&p.part_id))
    {
        bail!("Stored job graph parts do not match its plan; retained without use")
    }
    let asked = connection
        .query_row(
            "SELECT node_id,module_id,title,why,by_list FROM graph_asked WHERE graph_id=?1",
            [graph_id],
            |row| {
                Ok(Asked {
                    node_id: row.get(0)?,
                    module_id: row.get(1)?,
                    title: row.get(2)?,
                    why: row.get(3)?,
                    by_list: row.get(4)?,
                })
            },
        )
        .optional()?;
    Ok(Some(GraphRecord {
        graph_id: graph_id.to_owned(),
        grant_job_id,
        spec,
        status: GraphStatus::parse(&status)?,
        approval_operation_id,
        approved_ms: approved.map(u64::try_from).transpose()?,
        stop_requested_ms: stop.map(u64::try_from).transpose()?,
        created_ms: u64::try_from(created)?,
        updated_ms: u64::try_from(updated)?,
        parts,
        asked,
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

/// The graph's status after a part changed. Once the owner stopped it, any
/// part still waiting is stopped, and a graph that did not fully succeed
/// ends as stopped.
fn settle(connection: &Connection, graph: &mut GraphRecord, now: u64) -> Result<GraphStatus> {
    if graph.stop_requested_ms.is_some() {
        for state in graph.parts.values_mut() {
            if state.status == PartStatus::Waiting {
                state.status = PartStatus::Stopped;
            }
        }
        connection.execute(
            "UPDATE graph_parts SET status='stopped',updated_ms=?2
             WHERE graph_id=?1 AND status='waiting'",
            params![graph.graph_id, ms(now)?],
        )?;
    }
    let status = match graph_status(&graph.parts) {
        GraphStatus::Failed | GraphStatus::Interrupted if graph.stop_requested_ms.is_some() => {
            GraphStatus::Stopped
        }
        status => status,
    };
    set_graph(connection, &graph.graph_id, status, now)?;
    Ok(status)
}

/// Parts of a graph with a lease window still open.
fn open_windows(connection: &Connection, graph_id: &str) -> Result<BTreeSet<String>> {
    let mut statement = connection
        .prepare("SELECT part_id FROM graph_part_windows WHERE graph_id=?1 AND outcome IS NULL")?;
    let parts = statement
        .query_map([graph_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<BTreeSet<_>>>()?;
    Ok(parts)
}

fn set_graph(connection: &Connection, graph_id: &str, status: GraphStatus, now: u64) -> Result<()> {
    connection.execute(
        "UPDATE job_graphs SET status=?2,updated_ms=?3 WHERE graph_id=?1",
        params![graph_id, status.as_str(), ms(now)?],
    )?;
    Ok(())
}

impl JobStore {
    /// Record a graph for the owner's review. Every part starts waiting and
    /// nothing runs until the owner approves it. At the bound, the oldest
    /// finished graph is dropped to make room; running or proposed graphs
    /// are never dropped.
    pub(crate) fn graph_propose(&self, graph_id: &str, spec: &GraphSpec, now: u64) -> Result<()> {
        self.propose(graph_id, spec, None, now)
    }

    /// The same for a module, which can have only a few waiting at once.
    pub(crate) fn graph_propose_asked(
        &self,
        graph_id: &str,
        spec: &GraphSpec,
        asked: &Asked,
        most: usize,
        now: u64,
    ) -> Result<()> {
        self.propose(graph_id, spec, Some((asked, most)), now)
    }

    fn propose(
        &self,
        graph_id: &str,
        spec: &GraphSpec,
        asked: Option<(&Asked, usize)>,
        now: u64,
    ) -> Result<()> {
        validate_graph_id(graph_id)?;
        spec.validate()?;
        let connection = self.connection.lock().expect("job journal");
        let count: i64 =
            connection.query_row("SELECT count(*) FROM job_graphs", [], |row| row.get(0))?;
        let tx = connection.unchecked_transaction()?;
        if usize::try_from(count)? >= MAX_GRAPHS {
            let oldest: Option<String> = tx
                .query_row(
                    "SELECT graph_id FROM job_graphs
                     WHERE status IN ('succeeded','failed','interrupted','stopped')
                     ORDER BY updated_ms, graph_id LIMIT 1",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(oldest) = oldest else {
                bail!(
                    "The job journal holds the most unfinished graph jobs it allows; no graph was recorded"
                )
            };
            for table in [
                "graph_asked",
                "graph_part_moves",
                "graph_part_windows",
                "graph_part_attempts",
                "graph_parts",
                "job_graphs",
            ] {
                tx.execute(&format!("DELETE FROM {table} WHERE graph_id=?1"), [&oldest])?;
            }
        }
        tx.execute(
            "INSERT INTO job_graphs(graph_id,grant_job_id,spec_json,status,created_ms,updated_ms)
             VALUES(?1,?2,?3,'proposed',?4,?4)",
            params![
                graph_id,
                compact_id(),
                serde_json::to_string(spec)?,
                ms(now)?
            ],
        )
        .context("A job graph with this ID already exists")?;
        if let Some((asked, most)) = asked {
            let waiting: i64 = tx.query_row(
                "SELECT count(*) FROM graph_asked JOIN job_graphs USING(graph_id)
                 WHERE graph_asked.node_id=?1 AND module_id=?2 AND status='proposed'",
                params![asked.node_id, asked.module_id],
                |row| row.get(0),
            )?;
            if usize::try_from(waiting)? >= most {
                bail!("{most} jobs of this module already wait for the owner")
            }
            tx.execute(
                "INSERT INTO graph_asked(graph_id,node_id,module_id,title,why)
                 VALUES(?1,?2,?3,?4,?5)",
                params![
                    graph_id,
                    asked.node_id,
                    asked.module_id,
                    asked.title,
                    asked.why
                ],
            )?;
        }
        for part in &spec.parts {
            tx.execute(
                "INSERT INTO graph_parts(graph_id,part_id,node_id,grant_task_id,status,attempts,
                 updated_ms) VALUES(?1,?2,?3,?4,'waiting',0,?5)",
                params![graph_id, part.part_id, part.node_id, compact_id(), ms(now)?],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Record the owner's one approval for every part of a proposed graph.
    pub(crate) fn graph_approve(
        &self,
        graph_id: &str,
        approval_operation_id: &str,
        now: u64,
    ) -> Result<()> {
        if approval_operation_id.is_empty() || approval_operation_id.len() > 128 {
            bail!("A job graph approval needs an operation ID")
        }
        let connection = self.connection.lock().expect("job journal");
        let changed = connection.execute(
            "UPDATE job_graphs SET status='running',approval_operation_id=?2,approved_ms=?3,
             updated_ms=?3 WHERE graph_id=?1 AND status='proposed'",
            params![graph_id, approval_operation_id, ms(now)?],
        )?;
        if changed != 1 {
            bail!("Only a proposed job graph can be approved; nothing was approved")
        }
        Ok(())
    }

    /// Who says yes to a module's job: its lists, or a person. Kept before
    /// the approval, and only while it waits.
    pub(crate) fn graph_by_list(&self, graph_id: &str, by_list: bool) -> Result<()> {
        let connection = self.connection.lock().expect("job journal");
        connection.execute(
            "UPDATE graph_asked SET by_list=?2 WHERE graph_id=?1 AND EXISTS(
             SELECT 1 FROM job_graphs WHERE graph_id=?1 AND status='proposed')",
            params![graph_id, by_list],
        )?;
        Ok(())
    }

    /// Remove a proposed graph the owner did not approve.
    pub(crate) fn graph_withdraw(&self, graph_id: &str) -> Result<()> {
        let connection = self.connection.lock().expect("job journal");
        let tx = connection.unchecked_transaction()?;
        let removed = tx.execute(
            "DELETE FROM job_graphs WHERE graph_id=?1 AND status='proposed'",
            [graph_id],
        )?;
        if removed != 1 {
            bail!("Only a proposed job graph can be withdrawn; nothing was removed")
        }
        tx.execute("DELETE FROM graph_parts WHERE graph_id=?1", [graph_id])?;
        tx.execute("DELETE FROM graph_asked WHERE graph_id=?1", [graph_id])?;
        tx.commit()?;
        Ok(())
    }

    /// The most recent graphs, newest first.
    pub(crate) fn graph_list(&self, limit: usize) -> Result<Vec<GraphRecord>> {
        let connection = self.connection.lock().expect("job journal");
        let mut statement = connection.prepare(
            "SELECT graph_id FROM job_graphs ORDER BY created_ms DESC, graph_id LIMIT ?1",
        )?;
        let ids = statement
            .query_map([i64::try_from(limit)?], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);
        ids.iter()
            .filter_map(|id| read_graph(&connection, id).transpose())
            .collect()
    }

    pub(crate) fn graph_read(&self, graph_id: &str) -> Result<Option<GraphRecord>> {
        let connection = self.connection.lock().expect("job journal");
        read_graph(&connection, graph_id)
    }

    /// Start the next attempt of a ready part and return its number. The
    /// attempt's grant is saved before it is sent.
    pub(crate) fn graph_part_start(
        &self,
        graph_id: &str,
        part_id: &str,
        grant: &eefn::grants::ExecutionGrant,
        now: u64,
    ) -> Result<u32> {
        let connection = self.connection.lock().expect("job journal");
        let graph = read_graph(&connection, graph_id)?.context("Unknown job graph")?;
        if graph.status != GraphStatus::Running {
            bail!("This job graph has finished; no part was started")
        }
        if graph.stop_requested_ms.is_some() {
            bail!("The owner stopped this job graph; no part was started")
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
        let node = &graph.parts[part_id].node_id;
        if &grant.executor_node != node {
            bail!("The grant is not for the part's current eef node")
        }
        let tx = connection.unchecked_transaction()?;
        set_part(&tx, graph_id, part_id, PartStatus::Running, attempt, now)?;
        tx.execute(
            "INSERT INTO graph_part_attempts(graph_id,part_id,attempt,node_id,grant_id,grant_json,
             started_ms) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                graph_id,
                part_id,
                attempt,
                node,
                grant.grant_id,
                serde_json::to_string(grant)?,
                ms(now)?
            ],
        )?;
        tx.commit()?;
        Ok(attempt)
    }

    /// Record that the eef node accepted the running attempt. Returns false
    /// when it was already recorded.
    pub(crate) fn graph_part_accept(
        &self,
        graph_id: &str,
        part_id: &str,
        attempt: u32,
        now: u64,
    ) -> Result<bool> {
        let connection = self.connection.lock().expect("job journal");
        let running: Option<String> = connection
            .query_row(
                "SELECT status FROM graph_parts WHERE graph_id=?1 AND part_id=?2 AND attempts=?3",
                params![graph_id, part_id, attempt],
                |row| row.get(0),
            )
            .optional()?;
        if running.as_deref() != Some("running") {
            bail!("This attempt is not the part's running attempt")
        }
        let changed = connection.execute(
            "UPDATE graph_part_attempts SET accepted_ms=?4 WHERE graph_id=?1 AND part_id=?2
             AND attempt=?3 AND accepted_ms IS NULL AND outcome IS NULL",
            params![graph_id, part_id, attempt, ms(now)?],
        )?;
        Ok(changed == 1)
    }

    /// Fail a waiting part that could not be issued, with the reason. No
    /// attempt is used: nothing was sent to its eef node.
    pub(crate) fn graph_part_refuse(
        &self,
        graph_id: &str,
        part_id: &str,
        reason: &str,
        now: u64,
    ) -> Result<GraphStatus> {
        let connection = self.connection.lock().expect("job journal");
        let mut graph = read_graph(&connection, graph_id)?.context("Unknown job graph")?;
        let state = graph.parts.get_mut(part_id).context("Unknown graph part")?;
        if graph.status != GraphStatus::Running || state.status != PartStatus::Waiting {
            bail!("Only a waiting part of a running graph can be refused")
        }
        state.status = PartStatus::Failed;
        let reason = reason.chars().take(512).collect::<String>();
        let tx = connection.unchecked_transaction()?;
        tx.execute(
            "UPDATE graph_parts SET status='failed',refusal=?3,updated_ms=?4
             WHERE graph_id=?1 AND part_id=?2",
            params![graph_id, part_id, reason, ms(now)?],
        )?;
        let status = settle(&tx, &mut graph, now)?;
        tx.commit()?;
        Ok(status)
    }

    /// The saved report of one attempt, if it finished with one.
    pub(crate) fn graph_part_report(
        &self,
        graph_id: &str,
        part_id: &str,
        attempt: u32,
    ) -> Result<Option<serde_json::Value>> {
        let connection = self.connection.lock().expect("job journal");
        let report: Option<Option<String>> = connection
            .query_row(
                "SELECT report_json FROM graph_part_attempts
                 WHERE graph_id=?1 AND part_id=?2 AND attempt=?3",
                params![graph_id, part_id, attempt],
                |row| row.get(0),
            )
            .optional()?;
        report
            .flatten()
            .map(|text| serde_json::from_str(&text).map_err(Into::into))
            .transpose()
    }

    /// The grant an attempt of a part was sent with.
    pub(crate) fn graph_part_grant(
        &self,
        graph_id: &str,
        part_id: &str,
        attempt: u32,
    ) -> Result<Option<String>> {
        let connection = self.connection.lock().expect("job journal");
        Ok(connection
            .query_row(
                "SELECT grant_id FROM graph_part_attempts
                 WHERE graph_id=?1 AND part_id=?2 AND attempt=?3",
                params![graph_id, part_id, attempt],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Record how a running attempt ended, with the eef node's report when
    /// there is one, and return the graph's status.
    pub(crate) fn graph_part_finish(
        &self,
        graph_id: &str,
        part_id: &str,
        attempt: u32,
        outcome: AttemptOutcome,
        report: Option<&serde_json::Value>,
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
        // An attempt the owner's Stop was sent to, and that then ended
        // without succeeding, was cut short by that Stop: it is stopped, not
        // a failure to retry, whatever the eef node reported. One that ended
        // unknown stays interrupted.
        let stop_sent: Option<i64> = connection.query_row(
            "SELECT stop_sent_ms FROM graph_part_attempts
             WHERE graph_id=?1 AND part_id=?2 AND attempt=?3",
            params![graph_id, part_id, attempt],
            |row| row.get(0),
        )?;
        state.status = match outcome {
            AttemptOutcome::Failed if stop_sent.is_some() => PartStatus::Stopped,
            _ => after_attempt(&part, attempt, outcome),
        };
        let tx = connection.unchecked_transaction()?;
        tx.execute(
            "UPDATE graph_part_attempts SET finished_ms=?4,outcome=?5,report_json=?6
             WHERE graph_id=?1 AND part_id=?2 AND attempt=?3 AND outcome IS NULL",
            params![
                graph_id,
                part_id,
                attempt,
                ms(now)?,
                outcome.as_str(),
                report.map(serde_json::to_string).transpose()?
            ],
        )?;
        set_part(
            &tx,
            graph_id,
            part_id,
            graph.parts[part_id].status,
            attempt,
            now,
        )?;
        let status = settle(&tx, &mut graph, now)?;
        tx.commit()?;
        Ok(status)
    }

    /// Start the next lease window of a continuous part and return its
    /// number. The first window starts the part, like a first attempt; later
    /// windows need the last one to have succeeded. The window's grant, with
    /// its own task ID, is saved before it is sent.
    pub(crate) fn graph_window_start(
        &self,
        graph_id: &str,
        part_id: &str,
        grant: &eefn::grants::ExecutionGrant,
        now: u64,
    ) -> Result<u32> {
        let connection = self.connection.lock().expect("job journal");
        let graph = read_graph(&connection, graph_id)?.context("Unknown job graph")?;
        if graph.status != GraphStatus::Running || graph.stop_requested_ms.is_some() {
            bail!("This job graph has finished or was stopped; no window was started")
        }
        let part = graph.spec.part(part_id).context("Unknown graph part")?;
        let continuous = part
            .continuous
            .as_ref()
            .context("This part is not continuous")?;
        let state = &graph.parts[part_id];
        let first = state.status == PartStatus::Waiting;
        if first {
            if !ready_parts(&graph.spec, &graph.parts)
                .iter()
                .any(|id| id == part_id)
            {
                bail!("This part is not ready to start")
            }
        } else if state.status != PartStatus::Running
            || open_windows(&connection, graph_id)?.contains(part_id)
        {
            bail!("This continuous part has no window to start")
        }
        let started = state.session_started_ms.unwrap_or(now);
        if now.saturating_add(part.max_execution_ms) > started.saturating_add(continuous.session_ms)
        {
            bail!("A new window would outlast the part's session")
        }
        if grant.executor_node != state.node_id {
            bail!("The grant is not for the part's current eef node")
        }
        let window = state.windows + 1;
        let tx = connection.unchecked_transaction()?;
        tx.execute(
            "UPDATE graph_parts SET status='running',attempts=1,windows=?3,
             session_started_ms=?4,updated_ms=?5 WHERE graph_id=?1 AND part_id=?2",
            params![graph_id, part_id, window, ms(started)?, ms(now)?],
        )?;
        tx.execute(
            "INSERT INTO graph_part_windows(graph_id,part_id,window_no,node_id,grant_id,task_id,
             grant_json,started_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                graph_id,
                part_id,
                window,
                state.node_id,
                grant.grant_id,
                grant.task_id,
                serde_json::to_string(grant)?,
                ms(now)?
            ],
        )?;
        tx.commit()?;
        Ok(window)
    }

    /// Hold a part that has not started its next attempt or window because
    /// the person at its PC is busy. Returns true when it was not held yet.
    pub(crate) fn graph_part_pause(
        &self,
        graph_id: &str,
        part_id: &str,
        reason: &str,
        now: u64,
    ) -> Result<bool> {
        let connection = self.connection.lock().expect("job journal");
        let changed = connection.execute(
            "UPDATE graph_parts SET paused_ms=?3,pause_reason=?4,updated_ms=?3
             WHERE graph_id=?1 AND part_id=?2 AND status IN ('waiting','running')
             AND paused_ms IS NULL",
            params![
                graph_id,
                part_id,
                ms(now)?,
                reason.chars().take(256).collect::<String>()
            ],
        )?;
        Ok(changed == 1)
    }

    /// Let a held part go on. Returns true when it was held.
    pub(crate) fn graph_part_resume(
        &self,
        graph_id: &str,
        part_id: &str,
        now: u64,
    ) -> Result<bool> {
        let connection = self.connection.lock().expect("job journal");
        let changed = connection.execute(
            "UPDATE graph_parts SET paused_ms=NULL,pause_reason=NULL,updated_ms=?3
             WHERE graph_id=?1 AND part_id=?2 AND paused_ms IS NOT NULL",
            params![graph_id, part_id, ms(now)?],
        )?;
        Ok(changed == 1)
    }

    /// Move a part to another of its approved eef nodes, before its next
    /// attempt or window: never while one runs.
    pub(crate) fn graph_part_move(
        &self,
        graph_id: &str,
        part_id: &str,
        node_id: &str,
        reason: MoveReason,
        now: u64,
    ) -> Result<()> {
        let connection = self.connection.lock().expect("job journal");
        let graph = read_graph(&connection, graph_id)?.context("Unknown job graph")?;
        let part = graph.spec.part(part_id).context("Unknown graph part")?;
        if node_id != part.node_id && !part.alternates.iter().any(|a| a == node_id) {
            bail!("The part was not approved for this eef node")
        }
        let state = &graph.parts[part_id];
        let between = match state.status {
            PartStatus::Waiting => true,
            PartStatus::Running => {
                part.continuous.is_some() && !open_windows(&connection, graph_id)?.contains(part_id)
            }
            _ => false,
        };
        if graph.status != GraphStatus::Running || !between || state.node_id == node_id {
            bail!("The part cannot move now")
        }
        // The move and its record are one change.
        let tx = connection.unchecked_transaction()?;
        tx.execute(
            "UPDATE graph_parts SET node_id=?3,moves=moves+1,paused_ms=NULL,pause_reason=NULL,
             updated_ms=?4 WHERE graph_id=?1 AND part_id=?2",
            params![graph_id, part_id, node_id, ms(now)?],
        )?;
        tx.execute(
            "INSERT INTO graph_part_moves(graph_id,part_id,move_no,from_node,to_node,at_ms,reason)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                graph_id,
                part_id,
                state.moves + 1,
                state.node_id,
                node_id,
                ms(now)?,
                reason.as_str()
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Each part's history, for a timeline: its attempts, lease windows and
    /// moves, oldest first, and when it first started and last finished.
    pub(crate) fn graph_timeline(&self, graph_id: &str) -> Result<BTreeMap<String, Value>> {
        let connection = self.connection.lock().expect("job journal");
        let mut parts: BTreeMap<String, Value> = BTreeMap::new();
        let opt = |v: Option<i64>| v.map(u64::try_from).transpose();
        for (table, key, number) in [
            ("graph_part_attempts", "attempts", "attempt"),
            ("graph_part_windows", "windows", "window_no"),
        ] {
            let mut statement = connection.prepare(&format!(
                "SELECT part_id,{number},node_id,started_ms,accepted_ms,finished_ms,outcome
                 FROM {table} WHERE graph_id=?1 ORDER BY part_id,{number}"
            ))?;
            let rows = statement
                .query_map([graph_id], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, Option<i64>>(4)?,
                        row.get::<_, Option<i64>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (part, n, node, started, accepted, finished, outcome) in rows {
                let entry = json!({number: n, "node_id": node,
                    "started_ms": u64::try_from(started)?, "accepted_ms": opt(accepted)?,
                    "finished_ms": opt(finished)?, "outcome": outcome});
                let part = parts.entry(part).or_insert_with(empty_timeline);
                if let Some(list) = part[key].as_array_mut() {
                    list.push(entry);
                }
            }
        }
        let mut statement = connection.prepare(
            "SELECT part_id,from_node,to_node,at_ms,reason FROM graph_part_moves
             WHERE graph_id=?1 ORDER BY part_id,move_no",
        )?;
        let rows = statement
            .query_map([graph_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (part, from, to, at, reason) in rows {
            let entry = json!({"from_node": from, "to_node": to,
                "at_ms": u64::try_from(at)?, "reason": reason});
            let part = parts.entry(part).or_insert_with(empty_timeline);
            if let Some(list) = part["moves"].as_array_mut() {
                list.push(entry);
            }
        }
        for part in parts.values_mut() {
            let runs = part["attempts"]
                .as_array()
                .into_iter()
                .flatten()
                .chain(part["windows"].as_array().into_iter().flatten());
            let (mut first, mut last, mut open) = (None::<u64>, None::<u64>, false);
            for run in runs {
                if let Some(started) = run["started_ms"].as_u64() {
                    first = Some(first.map_or(started, |f| f.min(started)));
                }
                match run["finished_ms"].as_u64() {
                    Some(finished) => last = Some(last.map_or(finished, |l| l.max(finished))),
                    None => open = true,
                }
            }
            part["started_ms"] = json!(first);
            // Still running while any attempt or window is open.
            part["finished_ms"] = json!(last.filter(|_| !open));
        }
        Ok(parts)
    }

    /// The open lease window of a continuous part, if one is open.
    pub(crate) fn graph_window_open(&self, graph_id: &str, part_id: &str) -> Result<Option<u32>> {
        let connection = self.connection.lock().expect("job journal");
        Ok(connection
            .query_row(
                "SELECT window_no FROM graph_part_windows
                 WHERE graph_id=?1 AND part_id=?2 AND outcome IS NULL",
                params![graph_id, part_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Record that the eef node accepted an open window.
    pub(crate) fn graph_window_accept(
        &self,
        graph_id: &str,
        part_id: &str,
        window: u32,
        now: u64,
    ) -> Result<bool> {
        let connection = self.connection.lock().expect("job journal");
        let changed = connection.execute(
            "UPDATE graph_part_windows SET accepted_ms=?4 WHERE graph_id=?1 AND part_id=?2
             AND window_no=?3 AND accepted_ms IS NULL AND outcome IS NULL",
            params![graph_id, part_id, window, ms(now)?],
        )?;
        Ok(changed == 1)
    }

    /// Record how an open window ended. A successful window keeps the part
    /// running for its next window, unless the owner stopped the graph; any
    /// other outcome ends the part, with no retry.
    pub(crate) fn graph_window_finish(
        &self,
        graph_id: &str,
        part_id: &str,
        window: u32,
        outcome: AttemptOutcome,
        report: Option<&serde_json::Value>,
        now: u64,
    ) -> Result<GraphStatus> {
        let connection = self.connection.lock().expect("job journal");
        let mut graph = read_graph(&connection, graph_id)?.context("Unknown job graph")?;
        let tx = connection.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE graph_part_windows SET finished_ms=?4,outcome=?5,report_json=?6
             WHERE graph_id=?1 AND part_id=?2 AND window_no=?3 AND outcome IS NULL",
            params![
                graph_id,
                part_id,
                window,
                ms(now)?,
                outcome.as_str(),
                report.map(serde_json::to_string).transpose()?
            ],
        )?;
        if changed != 1 {
            bail!("This window is not open")
        }
        let stopped = graph.stop_requested_ms.is_some();
        let state = graph.parts.get_mut(part_id).context("Unknown graph part")?;
        state.status = match outcome {
            // After a Stop, a window that ended, even cut short, ends the part as stopped.
            AttemptOutcome::Succeeded | AttemptOutcome::Failed if stopped => PartStatus::Stopped,
            AttemptOutcome::Succeeded => PartStatus::Running,
            AttemptOutcome::Failed => PartStatus::Failed,
            AttemptOutcome::Interrupted => PartStatus::Interrupted,
        };
        let (status, attempts) = (state.status, state.attempts);
        set_part(&tx, graph_id, part_id, status, attempts, now)?;
        let status = settle(&tx, &mut graph, now)?;
        tx.commit()?;
        Ok(status)
    }

    /// End a continuous part between windows: succeeded when its session is
    /// over, or failed with the reason when its next window cannot be issued.
    pub(crate) fn graph_window_close(
        &self,
        graph_id: &str,
        part_id: &str,
        failure: Option<&str>,
        now: u64,
    ) -> Result<GraphStatus> {
        let connection = self.connection.lock().expect("job journal");
        let mut graph = read_graph(&connection, graph_id)?.context("Unknown job graph")?;
        if graph
            .spec
            .part(part_id)
            .is_none_or(|p| p.continuous.is_none())
            || graph.parts.get(part_id).map(|s| s.status) != Some(PartStatus::Running)
            || open_windows(&connection, graph_id)?.contains(part_id)
        {
            bail!("Only a continuous part between windows can be closed")
        }
        let status = if failure.is_some() {
            PartStatus::Failed
        } else {
            PartStatus::Succeeded
        };
        graph.parts.get_mut(part_id).unwrap().status = status;
        let tx = connection.unchecked_transaction()?;
        tx.execute(
            "UPDATE graph_parts SET status=?3,refusal=?4,updated_ms=?5
             WHERE graph_id=?1 AND part_id=?2",
            params![
                graph_id,
                part_id,
                status.as_str(),
                failure.map(|f| f.chars().take(512).collect::<String>()),
                ms(now)?
            ],
        )?;
        let status = settle(&tx, &mut graph, now)?;
        tx.commit()?;
        Ok(status)
    }

    /// The owner's Stop for a running graph. Parts still waiting are stopped
    /// at once and no part starts again. Returns whether this was the first
    /// Stop, the graph's status and, the first time, the grants of the
    /// attempts still running, whose eef nodes are asked to stop them. Their
    /// one stop send is reserved here, before any network I/O.
    pub(crate) fn graph_stop(
        &self,
        graph_id: &str,
        now: u64,
    ) -> Result<(
        bool,
        GraphStatus,
        Vec<(String, eefn::grants::ExecutionGrant)>,
    )> {
        let connection = self.connection.lock().expect("job journal");
        let mut graph = read_graph(&connection, graph_id)?.context("Unknown job graph")?;
        if graph.status != GraphStatus::Running {
            bail!("Only a running job graph can be stopped; nothing was changed")
        }
        if graph.stop_requested_ms.is_some() {
            return Ok((false, graph.status, Vec::new()));
        }
        let tx = connection.unchecked_transaction()?;
        tx.execute(
            "UPDATE job_graphs SET stop_requested_ms=?2 WHERE graph_id=?1",
            params![graph_id, ms(now)?],
        )?;
        graph.stop_requested_ms = Some(now);
        // A continuous part between two windows ends now.
        let between = open_windows(&tx, graph_id)?;
        for (part_id, state) in graph.parts.iter_mut() {
            let continuous = graph
                .spec
                .part(part_id)
                .is_some_and(|p| p.continuous.is_some());
            if continuous && state.status == PartStatus::Running && !between.contains(part_id) {
                state.status = PartStatus::Stopped;
                set_part(
                    &tx,
                    graph_id,
                    part_id,
                    PartStatus::Stopped,
                    state.attempts,
                    now,
                )?;
            }
        }
        let status = settle(&tx, &mut graph, now)?;
        let mut statement = tx.prepare(
            "SELECT a.part_id,a.grant_json FROM graph_part_attempts a JOIN graph_parts p
             ON p.graph_id=a.graph_id AND p.part_id=a.part_id AND p.attempts=a.attempt
             WHERE a.graph_id=?1 AND p.status='running' AND a.outcome IS NULL
             UNION ALL SELECT part_id,grant_json FROM graph_part_windows
             WHERE graph_id=?1 AND outcome IS NULL
             ORDER BY 1",
        )?;
        let running: Vec<(String, eefn::grants::ExecutionGrant)> = statement
            .query_map([graph_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(|(part_id, grant)| Ok((part_id, serde_json::from_str(&grant)?)))
            .collect::<Result<Vec<_>>>()?;
        drop(statement);
        for (_, grant) in &running {
            for table in ["graph_part_attempts", "graph_part_windows"] {
                tx.execute(
                    &format!(
                        "UPDATE {table} SET stop_sent_ms=?3
                         WHERE graph_id=?1 AND grant_id=?2 AND stop_sent_ms IS NULL"
                    ),
                    params![graph_id, grant.grant_id, ms(now)?],
                )?;
            }
        }
        tx.commit()?;
        Ok((true, status, running))
    }

    /// Record how the reserved stop send for one attempt ended: the eef
    /// node's stop receipt, or none when its outcome is unknown. Recorded once.
    pub(crate) fn graph_attempt_stop(
        &self,
        graph_id: &str,
        grant_id: &str,
        receipt: Option<&eefn::grants::stop::Report>,
        now: u64,
    ) -> Result<()> {
        let connection = self.connection.lock().expect("job journal");
        let receipt = receipt.map(serde_json::to_string).transpose()?;
        let mut changed = 0;
        for table in ["graph_part_attempts", "graph_part_windows"] {
            changed += connection.execute(
                &format!(
                    "UPDATE {table} SET stop_settled_ms=?3,stop_json=?4
                     WHERE graph_id=?1 AND grant_id=?2 AND stop_sent_ms IS NOT NULL
                     AND stop_settled_ms IS NULL"
                ),
                params![graph_id, grant_id, ms(now)?, receipt],
            )?;
        }
        if changed != 1 {
            bail!("This attempt has no unsettled stop send")
        }
        Ok(())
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
            for table in ["graph_part_attempts", "graph_part_windows"] {
                tx.execute(
                    &format!(
                        "UPDATE {table} SET finished_ms=?2,outcome='interrupted'
                         WHERE graph_id=?1 AND outcome IS NULL"
                    ),
                    params![graph_id, ms(now)?],
                )?;
            }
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

    fn grant() -> eefn::grants::ExecutionGrant {
        let mut identity = crate::job_graph::GrantIdentity::shape_check();
        identity.grant_id = uuid::Uuid::new_v4().to_string();
        crate::job_graph::part_grant(&fan_out_fan_in().parts[0], &identity).unwrap()
    }

    #[test]
    fn stop_ends_waiting_parts_and_returns_the_running_grants_once() {
        let store = JobStore::in_memory().unwrap();
        approved(&store, "g1", &fan_out_fan_in());
        let split = grant();
        let attempt = store.graph_part_start("g1", "split", &split, 2).unwrap();
        let (first, status, running) = store.graph_stop("g1", 3).unwrap();
        assert!(first);
        assert_eq!(status, GraphStatus::Running, "split still runs");
        assert_eq!(running, [("split".to_owned(), split.clone())]);
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.stop_requested_ms, Some(3));
        for part in ["left", "right", "merge"] {
            assert_eq!(graph.parts[part].status, PartStatus::Stopped);
        }
        assert!(ready_parts(&graph.spec, &graph.parts).is_empty());
        assert!(
            store
                .graph_part_start("g1", "left", &grant_for("left"), 4)
                .is_err()
        );
        let (again, _, none) = store.graph_stop("g1", 4).unwrap();
        assert!(!again);
        assert!(none.is_empty());
        store
            .graph_attempt_stop("g1", &split.grant_id, None, 4)
            .unwrap();
        assert!(
            store
                .graph_attempt_stop("g1", &split.grant_id, None, 5)
                .is_err(),
            "a Stop is recorded once"
        );
        // A failure after the Stop was sent is the Stop's doing.
        let mut retried = fan_out_fan_in();
        retried.parts[0].repeat_safe = true;
        retried.parts[0].max_attempts = 3;
        let cut = JobStore::in_memory().unwrap();
        approved(&cut, "g1", &retried);
        let first = grant();
        let attempt_one = cut.graph_part_start("g1", "split", &first, 2).unwrap();
        cut.graph_stop("g1", 3).unwrap();
        let running = &cut.graph_timeline("g1").unwrap()["split"];
        assert_eq!(running["started_ms"], 2);
        assert_eq!(running["finished_ms"], Value::Null, "still running");
        assert_eq!(running["attempts"][0]["attempt"], 1);
        let status = cut
            .graph_part_finish("g1", "split", attempt_one, AttemptOutcome::Failed, None, 4)
            .unwrap();
        assert_eq!(status, GraphStatus::Stopped);
        let graph = cut.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.parts["split"].status, PartStatus::Stopped);
        assert_eq!(graph.parts["split"].attempts, 1, "not retried");
        // Even if split succeeds, the parts after it never run.
        let status = store
            .graph_part_finish("g1", "split", attempt, AttemptOutcome::Succeeded, None, 6)
            .unwrap();
        assert_eq!(status, GraphStatus::Stopped);
        assert!(store.graph_stop("g1", 7).is_err());
    }

    /// A grant for the part's node in `fan_out_fan_in` and `with_continuous`.
    fn grant_for(part: &str) -> eefn::grants::ExecutionGrant {
        let mut grant = grant();
        if matches!(part, "right" | "merge") {
            grant.executor_node = fan_out_fan_in().parts[3].node_id.clone();
        }
        grant
    }

    fn window_grant() -> eefn::grants::ExecutionGrant {
        let mut grant = grant();
        grant.task_id = compact_id();
        grant
    }

    fn continuous_running(store: &JobStore) {
        store
            .graph_propose("g1", &crate::job_graph::tests::with_continuous(), 1)
            .unwrap();
        store.graph_approve("g1", "approval-1", 1).unwrap();
        let split = store
            .graph_part_start("g1", "split", &grant_for("split"), 2)
            .unwrap();
        store
            .graph_part_finish("g1", "split", split, AttemptOutcome::Succeeded, None, 3)
            .unwrap();
    }

    #[test]
    fn a_continuous_part_runs_window_after_window_until_its_session_ends() {
        let store = JobStore::in_memory().unwrap();
        continuous_running(&store);
        // Session 60 s from the first window at 10 s; windows last 10 s.
        assert_eq!(
            store
                .graph_window_start("g1", "watch", &window_grant(), 10_000)
                .unwrap(),
            1
        );
        assert!(
            store
                .graph_window_start("g1", "watch", &window_grant(), 10_001)
                .is_err(),
            "one window at a time"
        );
        assert_eq!(store.graph_window_open("g1", "watch").unwrap(), Some(1));
        assert!(store.graph_window_accept("g1", "watch", 1, 10_002).unwrap());
        store
            .graph_window_finish("g1", "watch", 1, AttemptOutcome::Succeeded, None, 11_000)
            .unwrap();
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.parts["watch"].status, PartStatus::Running);
        assert_eq!(graph.parts["watch"].session_started_ms, Some(10_000));
        assert!(
            ready_parts(&graph.spec, &graph.parts).is_empty(),
            "merge waits"
        );
        assert_eq!(
            store
                .graph_window_start("g1", "watch", &window_grant(), 12_000)
                .unwrap(),
            2
        );
        store
            .graph_window_finish("g1", "watch", 2, AttemptOutcome::Succeeded, None, 13_000)
            .unwrap();
        assert!(
            store
                .graph_window_start("g1", "watch", &window_grant(), 61_000)
                .is_err(),
            "a window may not outlast the session"
        );
        store
            .graph_window_close("g1", "watch", None, 61_000)
            .unwrap();
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.parts["watch"].status, PartStatus::Succeeded);
        assert_eq!(graph.parts["watch"].windows, 2);
        assert_eq!(ready_parts(&graph.spec, &graph.parts), ["merge".to_owned()]);
        let timeline = &store.graph_timeline("g1").unwrap()["watch"];
        let node = &graph.parts["watch"].node_id;
        assert_eq!(timeline["started_ms"], 10_000);
        assert_eq!(timeline["finished_ms"], 13_000);
        assert_eq!(
            timeline["windows"][0],
            json!({"window_no": 1, "node_id": node, "started_ms": 10_000,
                "accepted_ms": 10_002, "finished_ms": 11_000, "outcome": "succeeded"})
        );
        assert_eq!(timeline["windows"][1]["accepted_ms"], Value::Null);
        assert_eq!(timeline["moves"], json!([]));
    }

    #[test]
    fn a_failed_window_ends_a_continuous_part_without_retry() {
        let store = JobStore::in_memory().unwrap();
        continuous_running(&store);
        store
            .graph_window_start("g1", "watch", &window_grant(), 10_000)
            .unwrap();
        let status = store
            .graph_window_finish("g1", "watch", 1, AttemptOutcome::Failed, None, 11_000)
            .unwrap();
        assert_eq!(status, GraphStatus::Failed);
        assert!(
            store
                .graph_window_start("g1", "watch", &window_grant(), 12_000)
                .is_err()
        );
    }

    #[test]
    fn stop_ends_a_continuous_part_during_or_between_windows() {
        // During a window: its grant gets the stop, and the part ends with it.
        let store = JobStore::in_memory().unwrap();
        continuous_running(&store);
        let window = window_grant();
        store
            .graph_window_start("g1", "watch", &window, 10_000)
            .unwrap();
        let (_, status, running) = store.graph_stop("g1", 10_500).unwrap();
        assert_eq!(status, GraphStatus::Running);
        assert_eq!(running, [("watch".to_owned(), window.clone())]);
        store
            .graph_attempt_stop("g1", &window.grant_id, None, 10_600)
            .unwrap();
        let status = store
            .graph_window_finish("g1", "watch", 1, AttemptOutcome::Succeeded, None, 10_700)
            .unwrap();
        assert_eq!(status, GraphStatus::Stopped);
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.parts["watch"].status, PartStatus::Stopped);
        assert_eq!(graph.parts["merge"].status, PartStatus::Stopped);

        // Between windows: the part ends at once, with nothing to send.
        let store = JobStore::in_memory().unwrap();
        continuous_running(&store);
        store
            .graph_window_start("g1", "watch", &window_grant(), 10_000)
            .unwrap();
        store
            .graph_window_finish("g1", "watch", 1, AttemptOutcome::Succeeded, None, 11_000)
            .unwrap();
        let (_, status, running) = store.graph_stop("g1", 11_500).unwrap();
        assert_eq!(status, GraphStatus::Stopped);
        assert!(running.is_empty());
    }

    #[test]
    fn open_windows_are_interrupted_on_restart() {
        let store = JobStore::in_memory().unwrap();
        continuous_running(&store);
        store
            .graph_window_start("g1", "watch", &window_grant(), 10_000)
            .unwrap();
        assert_eq!(store.graph_interrupt_unfinished(20_000).unwrap(), ["g1"]);
        assert_eq!(store.graph_window_open("g1", "watch").unwrap(), None);
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.parts["watch"].status, PartStatus::Interrupted);
    }

    #[test]
    fn a_part_is_held_for_a_busy_user_and_moves_only_to_approved_nodes() {
        let other = "device-33333333-3333-4333-8333-333333333333";
        let mut spec = fan_out_fan_in();
        spec.parts[0].alternates = vec![other.into()];
        let store = JobStore::in_memory().unwrap();
        approved(&store, "g1", &spec);
        assert!(
            store
                .graph_part_pause("g1", "split", "fullscreen_app", 2)
                .unwrap()
        );
        assert!(
            !store
                .graph_part_pause("g1", "split", "fullscreen_app", 3)
                .unwrap()
        );
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.parts["split"].paused_ms, Some(2));
        assert_eq!(
            graph.parts["split"].pause_reason.as_deref(),
            Some("fullscreen_app")
        );
        assert!(
            store
                .graph_part_move(
                    "g1",
                    "split",
                    "device-44444444-4444-4444-8444-444444444444",
                    MoveReason::Busy,
                    4
                )
                .is_err(),
            "not approved for that node"
        );
        let from = graph.parts["split"].node_id.clone();
        store
            .graph_part_move("g1", "split", other, MoveReason::Busy, 4)
            .unwrap();
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.parts["split"].node_id, other);
        assert_eq!(graph.parts["split"].moves, 1);
        let timeline = store.graph_timeline("g1").unwrap();
        assert_eq!(
            timeline["split"]["moves"],
            json!([{"from_node": from, "to_node": other, "at_ms": 4, "reason": "busy"}])
        );
        assert_eq!(graph.parts["split"].paused_ms, None, "moving ends the hold");
        // The next attempt's grant must be for the new node.
        assert!(
            store
                .graph_part_start("g1", "split", &grant_for("split"), 5)
                .is_err()
        );
        let mut moved = grant();
        moved.executor_node = other.into();
        store.graph_part_start("g1", "split", &moved, 5).unwrap();
        assert!(
            store
                .graph_part_move("g1", "split", &spec.parts[0].node_id, MoveReason::Busy, 6)
                .is_err(),
            "never while an attempt runs"
        );
        assert!(
            store
                .graph_part_pause("g1", "left", "gpu_in_use", 6)
                .unwrap()
        );
        assert!(store.graph_part_resume("g1", "left", 7).unwrap());
        assert!(!store.graph_part_resume("g1", "left", 8).unwrap());
    }

    #[test]
    fn stop_with_nothing_running_ends_the_graph_at_once() {
        let store = JobStore::in_memory().unwrap();
        approved(&store, "g1", &fan_out_fan_in());
        let (first, status, running) = store.graph_stop("g1", 3).unwrap();
        assert!(first);
        assert_eq!(status, GraphStatus::Stopped);
        assert!(running.is_empty());
        assert!(
            store
                .graph_part_start("g1", "split", &grant_for("split"), 4)
                .is_err()
        );
    }

    fn approved(store: &JobStore, id: &str, spec: &GraphSpec) {
        store.graph_propose(id, spec, 1).unwrap();
        store.graph_approve(id, "approval-1", 1).unwrap();
    }

    fn finish(store: &JobStore, part: &str, outcome: AttemptOutcome) -> GraphStatus {
        let attempt = store
            .graph_part_start("g1", part, &grant_for(part), 10)
            .unwrap();
        store
            .graph_part_finish("g1", part, attempt, outcome, None, 11)
            .unwrap()
    }

    #[test]
    fn a_fan_out_fan_in_graph_runs_to_success() {
        let store = JobStore::in_memory().unwrap();
        approved(&store, "g1", &fan_out_fan_in());
        assert!(store.graph_propose("g1", &fan_out_fan_in(), 1).is_err());
        assert!(store.graph_approve("g1", "approval-2", 1).is_err());
        // The merge waits for both sides of the fan-out.
        assert!(
            store
                .graph_part_start("g1", "merge", &grant_for("merge"), 2)
                .is_err()
        );
        assert!(
            store
                .graph_part_start("g1", "left", &grant_for("left"), 2)
                .is_err()
        );
        assert_eq!(
            finish(&store, "split", AttemptOutcome::Succeeded),
            GraphStatus::Running
        );
        let left = store
            .graph_part_start("g1", "left", &grant_for("left"), 3)
            .unwrap();
        let right = store
            .graph_part_start("g1", "right", &grant_for("right"), 3)
            .unwrap();
        assert!(
            store
                .graph_part_start("g1", "merge", &grant_for("merge"), 3)
                .is_err()
        );
        store
            .graph_part_finish("g1", "left", left, AttemptOutcome::Succeeded, None, 4)
            .unwrap();
        store
            .graph_part_finish("g1", "right", right, AttemptOutcome::Succeeded, None, 4)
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
        assert_eq!(graph.approval_operation_id.as_deref(), Some("approval-1"));
        // A finished graph starts nothing more.
        assert!(
            store
                .graph_part_start("g1", "split", &grant_for("split"), 12)
                .is_err()
        );
    }

    #[test]
    fn a_proposed_graph_runs_nothing_until_approved() {
        let store = JobStore::in_memory().unwrap();
        store.graph_propose("g1", &fan_out_fan_in(), 1).unwrap();
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.status, GraphStatus::Proposed);
        assert_eq!(graph.approval_operation_id, None);
        assert!(
            store
                .graph_part_start("g1", "split", &grant_for("split"), 2)
                .is_err()
        );
        store.graph_approve("g1", "approval-1", 3).unwrap();
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.status, GraphStatus::Running);
        assert_eq!(graph.approval_operation_id.as_deref(), Some("approval-1"));
        assert_eq!(graph.approved_ms, Some(3));
        // An approved graph cannot be withdrawn; a proposed one can.
        assert!(store.graph_withdraw("g1").is_err());
        store.graph_propose("g2", &fan_out_fan_in(), 4).unwrap();
        store.graph_withdraw("g2").unwrap();
        assert!(store.graph_read("g2").unwrap().is_none());
        assert!(store.graph_approve("g2", "approval-2", 5).is_err());
        let listed = store.graph_list(10).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].graph_id, "g1");
    }

    #[test]
    fn finished_graphs_make_room_at_the_bound() {
        let store = JobStore::in_memory().unwrap();
        for i in 0..MAX_GRAPHS {
            store
                .graph_propose(&format!("g{i}"), &fan_out_fan_in(), 1)
                .unwrap();
        }
        // Proposed graphs are never dropped to make room.
        assert!(store.graph_propose("extra", &fan_out_fan_in(), 2).is_err());
        store.graph_approve("g7", "approval-1", 2).unwrap();
        store.graph_interrupt_unfinished(3).unwrap();
        store.graph_propose("extra", &fan_out_fan_in(), 4).unwrap();
        assert!(store.graph_read("g7").unwrap().is_none());
        assert!(store.graph_read("g8").unwrap().is_some());
    }

    #[test]
    fn a_repeat_safe_part_is_retried_on_its_own() {
        let store = JobStore::in_memory().unwrap();
        let mut spec = fan_out_fan_in();
        spec.parts[0].repeat_safe = true;
        spec.parts[0].max_attempts = 2;
        approved(&store, "g1", &spec);
        assert_eq!(
            finish(&store, "split", AttemptOutcome::Failed),
            GraphStatus::Running
        );
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.parts["split"].status, PartStatus::Waiting);
        assert_eq!(graph.parts["split"].attempts, 1);
        assert_eq!(
            store
                .graph_part_start("g1", "split", &grant_for("split"), 5)
                .unwrap(),
            2
        );
        assert_eq!(
            store
                .graph_part_finish("g1", "split", 2, AttemptOutcome::Failed, None, 6)
                .unwrap(),
            GraphStatus::Failed
        );
    }

    #[test]
    fn a_failed_part_blocks_new_parts_but_running_ones_finish() {
        let store = JobStore::in_memory().unwrap();
        approved(&store, "g1", &fan_out_fan_in());
        finish(&store, "split", AttemptOutcome::Succeeded);
        let left = store
            .graph_part_start("g1", "left", &grant_for("left"), 3)
            .unwrap();
        let right = store
            .graph_part_start("g1", "right", &grant_for("right"), 3)
            .unwrap();
        assert_eq!(
            store
                .graph_part_finish("g1", "left", left, AttemptOutcome::Failed, None, 4)
                .unwrap(),
            GraphStatus::Running
        );
        // A stale or repeated report for the finished attempt is refused.
        assert!(
            store
                .graph_part_finish("g1", "left", left, AttemptOutcome::Succeeded, None, 4)
                .is_err()
        );
        assert_eq!(
            store
                .graph_part_finish("g1", "right", right, AttemptOutcome::Succeeded, None, 5)
                .unwrap(),
            GraphStatus::Failed
        );
        assert!(
            store
                .graph_part_start("g1", "merge", &grant_for("merge"), 6)
                .is_err()
        );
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
            approved(&store, "g1", &fan_out_fan_in());
            store
                .graph_part_start("g1", "split", &grant_for("split"), 2)
                .unwrap();
            approved(&store, "done", &fan_out_fan_in());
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
        assert!(
            store
                .graph_part_start("g1", "split", &grant_for("split"), 4)
                .is_err()
        );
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
        approved(&store, "g1", &fan_out_fan_in());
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
