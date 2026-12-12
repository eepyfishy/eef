//! Job graph state in the existing job journal: one row per graph, one per
//! part and one per attempt. New tables only, so the `durable_jobs` rows a
//! downgraded 0.4 coordinator reads keep their 0.4 shape and graph jobs are
//! simply invisible to it.
use super::*;
use crate::job_graph::{
    AttemptOutcome, GraphRecord, GraphSpec, GraphStatus, MAX_GRAPHS, PartState, PartStatus,
    after_attempt, graph_status, ready_parts, validate_graph_id,
};
use std::collections::BTreeMap;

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
            PRIMARY KEY(graph_id, part_id, attempt));",
    )?;
    Ok(())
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
    let mut statement = connection
        .prepare("SELECT part_id,node_id,status,attempts,grant_task_id,refusal FROM graph_parts WHERE graph_id=?1")?;
    let rows = statement
        .query_map([graph_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut parts = BTreeMap::new();
    for (part_id, node_id, status, attempts, grant_task_id, refusal) in rows {
        let state = PartState {
            node_id,
            grant_task_id,
            status: PartStatus::parse(&status)?,
            attempts: u32::try_from(attempts)?,
            refusal,
        };
        parts.insert(part_id, state);
    }
    if parts.len() != spec.parts.len() || spec.parts.iter().any(|p| !parts.contains_key(&p.part_id))
    {
        bail!("Stored job graph parts do not match its plan; retained without use")
    }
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
            for table in ["graph_part_attempts", "graph_parts", "job_graphs"] {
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
        let tx = connection.unchecked_transaction()?;
        set_part(&tx, graph_id, part_id, PartStatus::Running, attempt, now)?;
        tx.execute(
            "INSERT INTO graph_part_attempts(graph_id,part_id,attempt,node_id,grant_id,grant_json,
             started_ms) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                graph_id,
                part_id,
                attempt,
                part.node_id,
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
    #[cfg_attr(not(test), allow(dead_code))]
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
        let status = settle(&tx, &mut graph, now)?;
        let mut statement = tx.prepare(
            "SELECT a.part_id,a.grant_json FROM graph_part_attempts a JOIN graph_parts p
             ON p.graph_id=a.graph_id AND p.part_id=a.part_id AND p.attempts=a.attempt
             WHERE a.graph_id=?1 AND p.status='running' AND a.outcome IS NULL
             ORDER BY a.part_id",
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
            tx.execute(
                "UPDATE graph_part_attempts SET stop_sent_ms=?3
                 WHERE graph_id=?1 AND grant_id=?2 AND stop_sent_ms IS NULL",
                params![graph_id, grant.grant_id, ms(now)?],
            )?;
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
        let changed = connection.execute(
            "UPDATE graph_part_attempts SET stop_settled_ms=?3,stop_json=?4
             WHERE graph_id=?1 AND grant_id=?2 AND stop_sent_ms IS NOT NULL
             AND stop_settled_ms IS NULL",
            params![
                graph_id,
                grant_id,
                ms(now)?,
                receipt.map(serde_json::to_string).transpose()?
            ],
        )?;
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
        assert!(store.graph_part_start("g1", "left", &grant(), 4).is_err());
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

    #[test]
    fn stop_with_nothing_running_ends_the_graph_at_once() {
        let store = JobStore::in_memory().unwrap();
        approved(&store, "g1", &fan_out_fan_in());
        let (first, status, running) = store.graph_stop("g1", 3).unwrap();
        assert!(first);
        assert_eq!(status, GraphStatus::Stopped);
        assert!(running.is_empty());
        assert!(store.graph_part_start("g1", "split", &grant(), 4).is_err());
    }

    fn approved(store: &JobStore, id: &str, spec: &GraphSpec) {
        store.graph_propose(id, spec, 1).unwrap();
        store.graph_approve(id, "approval-1", 1).unwrap();
    }

    fn finish(store: &JobStore, part: &str, outcome: AttemptOutcome) -> GraphStatus {
        let attempt = store.graph_part_start("g1", part, &grant(), 10).unwrap();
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
        assert!(store.graph_part_start("g1", "merge", &grant(), 2).is_err());
        assert!(store.graph_part_start("g1", "left", &grant(), 2).is_err());
        assert_eq!(
            finish(&store, "split", AttemptOutcome::Succeeded),
            GraphStatus::Running
        );
        let left = store.graph_part_start("g1", "left", &grant(), 3).unwrap();
        let right = store.graph_part_start("g1", "right", &grant(), 3).unwrap();
        assert!(store.graph_part_start("g1", "merge", &grant(), 3).is_err());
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
        assert!(store.graph_part_start("g1", "split", &grant(), 12).is_err());
    }

    #[test]
    fn a_proposed_graph_runs_nothing_until_approved() {
        let store = JobStore::in_memory().unwrap();
        store.graph_propose("g1", &fan_out_fan_in(), 1).unwrap();
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.status, GraphStatus::Proposed);
        assert_eq!(graph.approval_operation_id, None);
        assert!(store.graph_part_start("g1", "split", &grant(), 2).is_err());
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
            store.graph_part_start("g1", "split", &grant(), 5).unwrap(),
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
        let left = store.graph_part_start("g1", "left", &grant(), 3).unwrap();
        let right = store.graph_part_start("g1", "right", &grant(), 3).unwrap();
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
        assert!(store.graph_part_start("g1", "merge", &grant(), 6).is_err());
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
            store.graph_part_start("g1", "split", &grant(), 2).unwrap();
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
        assert!(store.graph_part_start("g1", "split", &grant(), 4).is_err());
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
