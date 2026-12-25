//! Runs approved job graphs. Every ready part goes to its own eef node under
//! its own schema 1 execution grant, parts whose dependencies are met run at
//! the same time, and each attempt's outcome comes from the eef node's
//! confirmed grant report. A failed attempt of a repeat-safe part is retried
//! with a new grant; an attempt whose outcome is unknown is never retried.
//! A continuous part runs as one lease window after another, each under its
//! own short grant, until its session ends, a window does not succeed or the
//! owner stops the graph.
use crate::capability::CapabilityRegistry;
use crate::job_graph::{
    AttemptOutcome, GrantIdentity, GraphRecord, GraphStatus, PartStatus, part_grant, ready_parts,
    spec_sha256,
};
use crate::jobs::JobStore;
use anyhow::{Context, Result, bail};
use eefn::grants::{ExecutionGrant, GrantObserver, GrantReport, ReceiptState};
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The attempt outcome a grant report settles, or `None` while it only
/// confirms acceptance.
pub(crate) fn report_outcome(report: &GrantReport) -> Option<AttemptOutcome> {
    match report.state {
        ReceiptState::Accepted => None,
        ReceiptState::Completed if report.success => Some(AttemptOutcome::Succeeded),
        ReceiptState::Completed | ReceiptState::Rejected => Some(AttemptOutcome::Failed),
        ReceiptState::Unknown => Some(AttemptOutcome::Interrupted),
    }
}

/// Records one attempt's, or one lease window's, grant reports in the job
/// journal.
pub(crate) struct AttemptRecorder {
    store: Arc<JobStore>,
    graph_id: String,
    part_id: String,
    attempt: u32,
    /// The lease window, for a continuous part.
    window: Option<u32>,
    grant: ExecutionGrant,
}

impl AttemptRecorder {
    fn still_running(&self) -> Result<bool> {
        if let Some(window) = self.window {
            return Ok(self
                .store
                .graph_window_open(&self.graph_id, &self.part_id)?
                == Some(window));
        }
        let graph = self
            .store
            .graph_read(&self.graph_id)?
            .context("Unknown job graph")?;
        Ok(graph.parts.get(&self.part_id).is_some_and(|state| {
            state.status == PartStatus::Running && state.attempts == self.attempt
        }))
    }

    /// Finish the attempt from a final report, or as interrupted when there is
    /// none. An attempt that already finished is left as it is.
    fn settle(&self, report: Option<&GrantReport>) -> Result<()> {
        if !self.still_running()? {
            return Ok(());
        }
        let outcome = report
            .and_then(report_outcome)
            .unwrap_or(AttemptOutcome::Interrupted);
        let saved = report.map(serde_json::to_value).transpose()?;
        if let Some(window) = self.window {
            self.store.graph_window_finish(
                &self.graph_id,
                &self.part_id,
                window,
                outcome,
                saved.as_ref(),
                eefn::protocol::now_ms(),
            )?;
            return Ok(());
        }
        self.store.graph_part_finish(
            &self.graph_id,
            &self.part_id,
            self.attempt,
            outcome,
            saved.as_ref(),
            eefn::protocol::now_ms(),
        )?;
        Ok(())
    }
}

impl GrantObserver for AttemptRecorder {
    fn record(&self, report: &GrantReport) -> Result<()> {
        if !report.confirms(&self.grant) {
            bail!("Grant report does not confirm this part's grant")
        }
        if report_outcome(report).is_none() {
            if self.still_running()? {
                let now = eefn::protocol::now_ms();
                match self.window {
                    Some(window) => self.store.graph_window_accept(
                        &self.graph_id,
                        &self.part_id,
                        window,
                        now,
                    )?,
                    None => self.store.graph_part_accept(
                        &self.graph_id,
                        &self.part_id,
                        self.attempt,
                        now,
                    )?,
                };
            }
            return Ok(());
        }
        self.settle(Some(report))
    }
}

#[derive(Clone)]
pub(crate) struct GraphDriver {
    pub(crate) store: Arc<JobStore>,
    pub(crate) server: eefn::NodeServer,
    pub(crate) registry: CapabilityRegistry,
    /// The coordinator runtime that issues every part's grant.
    pub(crate) runtime_id: String,
    pub(crate) commands: Arc<crate::module_commands::Commands>,
}

impl GraphDriver {
    /// Run an approved graph until it finishes and return its final status.
    pub(crate) async fn run(self, graph_id: String) -> Result<GraphStatus> {
        let mut running = tokio::task::JoinSet::new();
        let mut active = BTreeSet::new();
        loop {
            let graph = self
                .store
                .graph_read(&graph_id)?
                .context("Unknown job graph")?;
            if graph.status != GraphStatus::Running {
                return Ok(graph.status);
            }
            for part_id in ready_parts(&graph.spec, &graph.parts) {
                if active.insert(part_id.clone()) {
                    let driver = self.clone();
                    let graph_id = graph_id.clone();
                    running.spawn(async move {
                        let result = driver.dispatch(&graph_id, &part_id).await;
                        (part_id, result)
                    });
                }
            }
            match running.join_next().await {
                None => bail!("Job graph has no ready or running part but has not finished"),
                Some(Ok((part_id, result))) => {
                    active.remove(&part_id);
                    if let Err(error) = result {
                        tracing::warn!(%graph_id, %part_id, %error, "Job graph part dispatch failed");
                    }
                }
                Some(Err(error)) => bail!("Job graph part task failed: {error}"),
            }
        }
    }

    /// Issue one attempt of a ready part and wait for its outcome. A part that
    /// cannot be issued is refused before anything is sent.
    async fn dispatch(&self, graph_id: &str, part_id: &str) -> Result<()> {
        let graph = self
            .store
            .graph_read(graph_id)?
            .context("Unknown job graph")?;
        if graph
            .spec
            .part(part_id)
            .is_some_and(|part| part.continuous.is_some())
        {
            return self.dispatch_continuous(graph_id, part_id).await;
        }
        if !self.yield_to_user(graph_id, part_id).await? {
            return Ok(());
        }
        // A held part may have moved to another eef node.
        let graph = self
            .store
            .graph_read(graph_id)?
            .context("Unknown job graph")?;
        let prepared = match self.prepare(&graph, part_id, false).await {
            Ok(prepared) => prepared,
            Err(error) => {
                self.store.graph_part_refuse(
                    graph_id,
                    part_id,
                    &format!("{error:#}"),
                    eefn::protocol::now_ms(),
                )?;
                return Ok(());
            }
        };
        let (grant, reservation, lease_deadline) = prepared;
        // The grant ID is in the journal before the grant leaves.
        let attempt = self
            .store
            .graph_part_start(graph_id, part_id, &grant, grant.issued_at_ms)?;
        if attempt != grant.attempt {
            bail!("Part attempt changed before issuance; nothing was sent")
        }
        let recorder = Arc::new(AttemptRecorder {
            store: self.store.clone(),
            graph_id: graph_id.into(),
            part_id: part_id.into(),
            attempt,
            window: None,
            grant: grant.clone(),
        });
        let report = self.issue(&grant, recorder.clone(), lease_deadline).await;
        drop(reservation);
        recorder.settle(report.as_ref())
    }

    /// Send a saved grant and return the eef node's confirmed final report.
    async fn issue(
        &self,
        grant: &ExecutionGrant,
        recorder: Arc<AttemptRecorder>,
        lease_deadline: Instant,
    ) -> Option<GrantReport> {
        let asked = self.store.graph_read(&recorder.graph_id).ok()??.asked;
        let beside = asked.and_then(|asked| self.commands.beside(&asked, &grant.executor_node));
        let wait = Duration::from_millis(
            grant.expires_at_ms.saturating_sub(eefn::protocol::now_ms()) + 5000,
        );
        let reply = self
            .server
            .invoke_grant_asked(grant.clone(), beside, wait, recorder, lease_deadline)
            .await;
        reply
            .ok()
            .and_then(|value| serde_json::from_value::<GrantReport>(value["grant"].clone()).ok())
            .filter(|report| report.confirms(grant) && report_outcome(report).is_some())
    }

    /// Run a continuous part one lease window at a time. The next window is
    /// issued only after the last one succeeded, while the graph runs and
    /// the session has room for a whole window; otherwise the part ends.
    async fn dispatch_continuous(&self, graph_id: &str, part_id: &str) -> Result<()> {
        loop {
            // Between windows: hold, move or go on, as the user's PC allows.
            if !self.yield_to_user(graph_id, part_id).await? {
                return Ok(());
            }
            let graph = self
                .store
                .graph_read(graph_id)?
                .context("Unknown job graph")?;
            let part = graph.spec.part(part_id).context("Unknown graph part")?;
            let continuous = part.continuous.clone().context("Part is not continuous")?;
            let state = graph.parts.get(part_id).context("Unknown graph part")?;
            if graph.status != GraphStatus::Running
                || graph.stop_requested_ms.is_some()
                || state.status.is_final()
            {
                return Ok(());
            }
            let session_over = |now: u64| {
                state.session_started_ms.is_some_and(|started| {
                    now.saturating_add(part.max_execution_ms)
                        > started.saturating_add(continuous.session_ms)
                })
            };
            if session_over(eefn::protocol::now_ms()) {
                self.store
                    .graph_window_close(graph_id, part_id, None, eefn::protocol::now_ms())?;
                return Ok(());
            }
            let first = state.status == PartStatus::Waiting;
            let prepared = self.prepare(&graph, part_id, true).await;
            let (grant, reservation, lease_deadline) = match prepared {
                Ok(prepared) => prepared,
                Err(error) => {
                    let reason = format!("{error:#}");
                    let now = eefn::protocol::now_ms();
                    if first {
                        self.store
                            .graph_part_refuse(graph_id, part_id, &reason, now)?;
                    } else {
                        self.store
                            .graph_window_close(graph_id, part_id, Some(&reason), now)?;
                    }
                    return Ok(());
                }
            };
            let window =
                match self
                    .store
                    .graph_window_start(graph_id, part_id, &grant, grant.issued_at_ms)
                {
                    Ok(window) => window,
                    Err(error) => {
                        // The session ran out while the window was prepared, or
                        // the owner stopped the graph; nothing was sent.
                        if !first && session_over(grant.issued_at_ms) {
                            self.store.graph_window_close(
                                graph_id,
                                part_id,
                                None,
                                grant.issued_at_ms,
                            )?;
                            return Ok(());
                        }
                        return Err(error);
                    }
                };
            let recorder = Arc::new(AttemptRecorder {
                store: self.store.clone(),
                graph_id: graph_id.into(),
                part_id: part_id.into(),
                attempt: 1,
                window: Some(window),
                grant: grant.clone(),
            });
            let report = self.issue(&grant, recorder.clone(), lease_deadline).await;
            drop(reservation);
            recorder.settle(report.as_ref())?;
            tokio::time::sleep(Duration::from_millis(continuous.interval_ms)).await;
        }
    }

    /// Before a part's next attempt or window: while the person at its PC is
    /// busy, move it to an approved alternate eef node that is free and can
    /// take it, or hold it until they are not busy. A running attempt or
    /// window is never interrupted for this. Returns false when the graph or
    /// the part ended meanwhile.
    async fn yield_to_user(&self, graph_id: &str, part_id: &str) -> Result<bool> {
        let trust = self.registry.node_trust();
        let freshness = self.registry.scheduling_policy().freshness_seconds;
        loop {
            let graph = self
                .store
                .graph_read(graph_id)?
                .context("Unknown job graph")?;
            let part = graph.spec.part(part_id).context("Unknown graph part")?;
            let state = graph.parts.get(part_id).context("Unknown graph part")?;
            if graph.status != GraphStatus::Running
                || graph.stop_requested_ms.is_some()
                || state.status.is_final()
            {
                return Ok(false);
            }
            if !part.yield_to_user {
                return Ok(true);
            }
            let now = eefn::protocol::now_ms();
            let reasons = trust.busy_reasons(&state.node_id);
            if reasons.is_empty() {
                if self.store.graph_part_resume(graph_id, part_id, now)? {
                    tracing::info!(%graph_id, %part_id, "Job graph part resumes: its PC is free");
                }
                return Ok(true);
            }
            for node in std::iter::once(&part.node_id).chain(&part.alternates) {
                if node != &state.node_id
                    && trust.busy_reasons(node).is_empty()
                    && trust.cuda_meets(node, part.requires_cuda.as_deref())
                    && crate::request_planning::live_peer(
                        &self.server,
                        node,
                        &part.capability,
                        freshness,
                    )
                    .await
                    .is_ok()
                {
                    let busy = crate::jobs::MoveReason::Busy;
                    self.store
                        .graph_part_move(graph_id, part_id, node, busy, now)?;
                    tracing::info!(%graph_id, %part_id, node_id = %node,
                        "Job graph part moves to a free eef node");
                    return Ok(true);
                }
            }
            let reason = reasons
                .iter()
                .filter_map(|reason| {
                    serde_json::to_value(reason)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                })
                .collect::<Vec<_>>()
                .join(",");
            if self
                .store
                .graph_part_pause(graph_id, part_id, &reason, now)?
            {
                tracing::info!(%graph_id, %part_id, %reason,
                    "Job graph part held: the person at its PC is busy");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    /// Check the part's eef node and build the next grant: the part's next
    /// attempt, or for a continuous part a new window with its own task ID.
    async fn prepare(
        &self,
        graph: &GraphRecord,
        part_id: &str,
        window: bool,
    ) -> Result<(
        ExecutionGrant,
        crate::capability::ProviderReservation,
        Instant,
    )> {
        let state = graph.parts.get(part_id).context("Unknown graph part")?;
        // The part runs where it is placed now: its own eef node, or the
        // approved alternate it moved to.
        let mut part = graph
            .spec
            .part(part_id)
            .context("Unknown graph part")?
            .clone();
        part.node_id = state.node_id.clone();
        let part = &part;
        if let Some(asked) = &graph.asked {
            self.commands
                .still(asked, &part.node_id, &part.capability, &part.action)?;
        }
        let approval = graph
            .approval_operation_id
            .clone()
            .context("Job graph was not approved")?;
        let freshness = self.registry.scheduling_policy().freshness_seconds;
        crate::request_planning::live_peer(
            &self.server,
            &part.node_id,
            &part.capability,
            freshness,
        )
        .await
        .context("Part's eef node cannot take it now")?;
        if !self
            .registry
            .node_trust()
            .cuda_meets(&part.node_id, part.requires_cuda.as_deref())
        {
            bail!(
                "Part needs CUDA {} or newer; its eef node does not report it",
                part.requires_cuda.as_deref().unwrap_or_default()
            )
        }
        let session = self.server.grant_session(&part.node_id).await?;
        let policy: eefn::grants::GrantPolicy = serde_json::from_value(session["limits"].clone())?;
        policy.validate()?;
        if part.max_execution_ms > policy.duration_limit(&part.capability, &part.params)
            || part.max_result_bytes > policy.max_result_bytes
        {
            bail!("Part's limits exceed what its eef node allows")
        }
        let origin = eefn::context::RequestContext::new(approval, self.runtime_id.clone(), vec![])?;
        let mut constraints = json!({"node_id": part.node_id});
        if let Some(resource) = &part.resource_id {
            constraints["resource_id"] = json!(resource);
        }
        let reservation = self
            .registry
            .reserve_bundle_with_context(
                &part.capability,
                &part.action,
                &constraints,
                Some(&origin),
                &[],
            )
            .context("Part's eef node has no scheduling capacity")?;
        if reservation.provider().node_id != part.node_id {
            bail!("Reservation cannot move a part to another eef node")
        }
        let issued = Instant::now();
        let identity = GrantIdentity {
            issuer_id: session["issuer_id"]
                .as_str()
                .context("No grant issuer")?
                .into(),
            session_id: session["session_id"]
                .as_str()
                .context("No grant session")?
                .into(),
            grant_id: uuid::Uuid::new_v4().to_string(),
            job_id: graph.grant_job_id.clone(),
            task_id: if window {
                uuid::Uuid::new_v4().simple().to_string()
            } else {
                state.grant_task_id.clone()
            },
            plan_sha256: spec_sha256(&graph.spec)?,
            origin,
            attempt: if window { 1 } else { state.attempts + 1 },
            issued_at_ms: eefn::protocol::now_ms(),
        };
        let grant = part_grant(part, &identity)?;
        let lease_deadline = issued + Duration::from_millis(part.max_execution_ms);
        Ok((grant, reservation, lease_deadline))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job_graph::tests::fan_out_fan_in;

    fn recorder(store: &Arc<JobStore>, part_id: &str) -> AttemptRecorder {
        let graph = store.graph_read("g1").unwrap().unwrap();
        let part = graph.spec.part(part_id).unwrap();
        let state = &graph.parts[part_id];
        let identity = GrantIdentity {
            issuer_id: "a".repeat(64),
            session_id: uuid::Uuid::new_v4().to_string(),
            grant_id: uuid::Uuid::new_v4().to_string(),
            job_id: graph.grant_job_id.clone(),
            task_id: state.grant_task_id.clone(),
            plan_sha256: spec_sha256(&graph.spec).unwrap(),
            origin: eefn::context::RequestContext::new(
                graph.approval_operation_id.clone().unwrap(),
                "coordinator".into(),
                vec![],
            )
            .unwrap(),
            attempt: state.attempts + 1,
            issued_at_ms: 10,
        };
        let grant = part_grant(part, &identity).unwrap();
        let attempt = store.graph_part_start("g1", part_id, &grant, 10).unwrap();
        AttemptRecorder {
            store: store.clone(),
            graph_id: "g1".into(),
            part_id: part_id.into(),
            attempt,
            window: None,
            grant,
        }
    }

    fn store() -> Arc<JobStore> {
        let store = JobStore::in_memory().unwrap();
        store.graph_propose("g1", &fan_out_fan_in(), 1).unwrap();
        store
            .graph_approve("g1", &uuid::Uuid::new_v4().to_string(), 1)
            .unwrap();
        store
    }

    fn report(recorder: &AttemptRecorder, state: ReceiptState, error: Option<&str>) -> GrantReport {
        // As eef nodes send them: only a completion carries data.
        let data = if state == ReceiptState::Completed {
            json!({"ok": error.is_none()})
        } else {
            serde_json::Value::Null
        };
        GrantReport::new(&recorder.grant, state, data, error)
    }

    #[test]
    fn reports_map_onto_attempt_outcomes() {
        let store = store();
        let split = recorder(&store, "split");
        assert_eq!(
            report_outcome(&report(&split, ReceiptState::Accepted, None)),
            None
        );
        assert_eq!(
            report_outcome(&report(&split, ReceiptState::Completed, None)),
            Some(AttemptOutcome::Succeeded)
        );
        assert_eq!(
            report_outcome(&report(&split, ReceiptState::Completed, Some("failed"))),
            Some(AttemptOutcome::Failed)
        );
        assert_eq!(
            report_outcome(&report(&split, ReceiptState::Rejected, Some("refused"))),
            Some(AttemptOutcome::Failed)
        );
        assert_eq!(
            report_outcome(&report(&split, ReceiptState::Unknown, None)),
            Some(AttemptOutcome::Interrupted)
        );
    }

    #[test]
    fn confirmed_reports_settle_the_attempt_and_save_the_report() {
        let store = store();
        let split = recorder(&store, "split");
        split
            .record(&report(&split, ReceiptState::Accepted, None))
            .unwrap();
        let completed = report(&split, ReceiptState::Completed, None);
        split.record(&completed).unwrap();
        // A repeated final report changes nothing.
        split.record(&completed).unwrap();
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.parts["split"].status, PartStatus::Succeeded);
        assert_eq!(
            ready_parts(&graph.spec, &graph.parts),
            ["left".to_owned(), "right".to_owned()]
        );
        let saved = store.graph_part_report("g1", "split", 1).unwrap().unwrap();
        assert_eq!(saved["grant_id"], json!(split.grant.grant_id));
    }

    #[test]
    fn a_report_for_another_grant_is_refused() {
        let store = store();
        let split = recorder(&store, "split");
        let mut other = split.grant.clone();
        other.grant_id = uuid::Uuid::new_v4().to_string();
        let foreign = GrantReport::new(&other, ReceiptState::Completed, json!({}), None);
        assert!(split.record(&foreign).is_err());
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.parts["split"].status, PartStatus::Running);
    }

    #[test]
    fn no_final_report_leaves_the_attempt_interrupted_and_unretried() {
        let store = store();
        let split = recorder(&store, "split");
        split.settle(None).unwrap();
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.parts["split"].status, PartStatus::Interrupted);
        assert_eq!(graph.status, GraphStatus::Interrupted);
        assert!(ready_parts(&graph.spec, &graph.parts).is_empty());
    }

    #[test]
    fn a_part_that_cannot_be_issued_is_refused_without_an_attempt() {
        let store = store();
        let status = store
            .graph_part_refuse("g1", "split", "eef node offline", 5)
            .unwrap();
        assert_eq!(status, GraphStatus::Failed);
        let graph = store.graph_read("g1").unwrap().unwrap();
        assert_eq!(graph.parts["split"].attempts, 0);
        assert_eq!(graph.parts["split"].status, PartStatus::Failed);
        assert_eq!(
            graph.parts["split"].refusal.as_deref(),
            Some("eef node offline")
        );
    }
}
