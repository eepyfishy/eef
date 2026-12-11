//! Reviewed session issuance in the existing JobStore/AttemptJournal model.
//! Planning, approval and execution share owner command callers. Production
//! nodes still advertise no execution until full source integration is accepted.
use crate::{
    jobs::JobStore,
    request_approval::ApprovalRecord,
    request_execution::AttemptState,
    task::{Plan, PlanStatus, TaskStatus},
};
use anyhow::{Context, Result, bail, ensure};
use eefn::{
    grants::GrantLimits,
    request_execution::ExecuteCommand,
    workload_leases::{
        IssuerWindow, Policy, Query, Reply,
        definition::{CAPABILITY, Definition, TEMPLATE, Template},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
#[path = "workload_job_acknowledgements.rs"]
mod acknowledgements;
#[path = "workload_job_completion.rs"]
mod completion;
#[path = "workload_job_leases.rs"]
mod leases;
pub use completion::Completion;
pub(crate) const COMPLETION_RESERVE: usize = 16 * 1024;
pub(crate) fn completion_reserve(d: &Definition) -> usize {
    if d.schema_version == 3 {
        eefn::grants::workload::VisionHistory::max_bytes(d)
            .map(|n| n.saturating_add(COMPLETION_RESERVE))
            .unwrap_or(usize::MAX)
    } else {
        COMPLETION_RESERVE
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalCommand {
    pub id: String,
    pub expected_revision: u64,
    pub operation_id: String,
    pub plan_sha256: String,
    pub valid_for_ms: u64,
}
impl ApprovalCommand {
    pub fn validate(&self) -> Result<()> {
        eefn::request_drafts::validate_id(&self.id)?;
        eefn::automation_occurrence::uuid(&self.operation_id)?;
        ensure!(
            self.expected_revision > 0
                && self.expected_revision < u64::MAX
                && hex(&self.plan_sha256)
                && (1..=crate::request_approval::MAX_APPROVAL_VALIDITY_MS)
                    .contains(&self.valid_for_ms),
            "Invalid exact session approval revision, digest or validity"
        );
        Ok(())
    }
    pub(crate) fn confirms(&self, approval: &ApprovalRecord) -> bool {
        approval.schema_version == 2
            && approval.operation_id == self.operation_id
            && approval.source_revision == self.expected_revision
            && approval.plan_sha256 == self.plan_sha256
            && approval.valid_for_ms == self.valid_for_ms
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Execution {
    pub definition: Definition,
    pub issued_at_ms: u64,
    pub state: AttemptState,
    pub acknowledgement: Option<eefn::grants::workload::Receipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<Completion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<crate::execution_stop::Delivery>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observations: Vec<eefn::workload_network::Event>,
}
pub(crate) struct Snapshot {
    immutable: serde_json::Value,
    acknowledgement: Option<serde_json::Value>,
    completion: Option<serde_json::Value>,
    state: AttemptState,
    observations: Vec<eefn::workload_network::Event>,
}
pub(crate) fn snapshot(plan: &Plan) -> Option<Snapshot> {
    let e = plan.execution.as_ref()?;
    let w = e.workload.as_ref()?;
    Some(Snapshot {
        immutable: json!({"definition":w.definition,"issued_at_ms":w.issued_at_ms,
        "command":e.command,"started_at_ms":e.started_at_ms}),
        acknowledgement: w.acknowledgement.as_ref().map(|a| json!(a)),
        completion: w.completion.as_ref().map(|c| json!(c)),
        state: w.state,
        observations: w.observations.clone(),
    })
}
pub(crate) fn preserve(old: &Option<Snapshot>, plan: &Plan) -> Result<()> {
    let Some(old) = old else { return Ok(()) };
    let new = snapshot(plan).context("Retained workload issuance cannot be erased")?;
    ensure!(
        new.observations.starts_with(&old.observations)
            && (matches!(old.state, AttemptState::Issued | AttemptState::Accepted)
                || new.observations == old.observations),
        "Retained workload observations cannot be erased, replaced or extended after retirement"
    );
    ensure!(
        old.immutable == new.immutable
            && (old.acknowledgement.is_none() || old.acknowledgement == new.acknowledgement)
            && (old.completion.is_none() || old.completion == new.completion),
        "Retained workload identity/ACK/completion is immutable"
    );
    ensure!(
        match old.state {
            AttemptState::Issued => matches!(
                new.state,
                AttemptState::Issued | AttemptState::Accepted | AttemptState::Unknown
            ),
            AttemptState::Accepted => matches!(
                new.state,
                AttemptState::Accepted | AttemptState::Completed | AttemptState::Unknown
            ),
            AttemptState::Unknown => new.state == AttemptState::Unknown,
            AttemptState::Completed => new.state == AttemptState::Completed,
            _ => false,
        },
        "Retired workload cannot return to active state"
    );
    Ok(())
}
fn hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn template(plan: &Plan) -> Result<Template> {
    ensure!(
        plan.goal.template == TEMPLATE && plan.tasks.len() == 1,
        "Not one reviewed workload session"
    );
    Template::from_params(&plan.goal.params)
}
fn mirror(w: &Template) -> Result<GrantLimits> {
    // These schema-two fields mirror the short window/reporting budget for
    // compatibility of the common record. scope() refuses them as v1 authority.
    Ok(GrantLimits {
        max_execution_ms: w.limits.max_lease_ms,
        max_result_bytes: w.max_retained_result_bytes()?,
    })
}
fn unique_operation(plan: &Plan, id: &str) -> Result<()> {
    eefn::automation_occurrence::uuid(id)?;
    let draft = plan
        .request_review
        .as_ref()
        .context("Workload lacks review")?;
    ensure!(
        !draft.proposals.iter().any(|p| p.operation_id == id)
            && !draft.answers.iter().any(|a| a.operation_id == id)
            && plan.planning.as_ref().is_none_or(|p| p.operation_id != id),
        "Workload operation identity reused"
    );
    Ok(())
}
pub(crate) fn validate_approval(plan: &Plan) -> Result<()> {
    let a = plan
        .approval
        .as_ref()
        .context("Workload approval unavailable")?;
    let p = plan
        .planning
        .as_ref()
        .context("Workload lacks concrete planning")?;
    let w = template(plan)?;
    unique_operation(plan, &a.operation_id)?;
    ensure!(
        a.schema_version == 2
            && a.workload.as_ref() == Some(&w)
            && a.delegation.is_none()
            && p.schema_version == 2
            && a.plan_sha256 == p.plan_sha256
            && hex(&a.issuer_id)
            && a.limits == mirror(&w)?
            && a.source_revision > p.source_revision
            && a.source_revision < plan.revision
            && a.approved_at_ms >= p.compiled_at_ms
            && a.approved_at_ms > 0
            && (w.limits.max_session_ms..=crate::request_approval::MAX_APPROVAL_VALIDITY_MS)
                .contains(&a.valid_for_ms)
            && a.approved_at_ms.checked_add(a.valid_for_ms) == Some(a.expires_at_ms)
            && crate::request_approval::digest(a)? == a.approval_sha256
            && (plan.execution.is_some()
                || matches!(plan.status, PlanStatus::Approved | PlanStatus::Cancelled)),
        "Damaged workload approval; no v1 fallback or activation"
    );
    Ok(())
}
pub(crate) fn validate_execution(plan: &Plan) -> Result<()> {
    crate::execution_stop::validate(plan)?;
    let e = plan
        .execution
        .as_ref()
        .context("Missing workload execution")?;
    let w = e.workload.as_ref().context("Missing workload issuance")?;
    let a = plan
        .approval
        .as_ref()
        .context("Missing workload approval")?;
    let t = template(plan)?;
    let task = &plan.tasks[0];
    w.definition.validate()?;
    e.command.validate()?;
    unique_operation(plan, &e.command.operation_id)?;
    eefn::workload_network::summarize_events(&w.definition, &w.observations)?;
    let expected_schema = if !w.observations.is_empty() {
        5
    } else if w.stop.is_some() {
        4
    } else if w.completion.is_some() {
        3
    } else {
        2
    };
    ensure!(
        e.schema_version == expected_schema
            && e.attempts.is_empty()
            && e.peer.is_none()
            && e.abandonment.is_none()
            && e.command.id == plan.plan_id
            && e.command.approval_sha256 == a.approval_sha256
            && e.command.operation_id != a.operation_id
            && e.command.expected_revision > a.source_revision
            && e.command.expected_revision < plan.revision
            && e.started_at_ms == w.issued_at_ms
            && w.issued_at_ms >= a.approved_at_ms
            && w.issued_at_ms
                .checked_add(t.limits.max_session_ms)
                .is_some_and(|end| end <= a.expires_at_ms)
            && w.definition.template() == t
            && w.definition.plan_sha256 == a.plan_sha256
            && w.definition.issuer_id == a.issuer_id
            && w.definition.job_id == plan.plan_id
            && w.definition.task_id == task.task_id
            && w.definition.attempt == 1
            && Some(&w.definition.request_context) == plan.goal.request_context.as_ref()
            && w.definition.grant_id != e.command.operation_id
            && w.definition.grant_id != a.operation_id
            && task.capability == CAPABILITY
            && task.attempts == 1
            && task.result.is_none()
            && plan.results.is_empty()
            && task.assignments.len() == 1,
        "Workload issuance differs from its exact approved plan"
    );
    unique_operation(plan, &w.definition.grant_id)?;
    let assignment = &task.assignments[0];
    ensure!(
        assignment.attempt == 1
            && assignment.node_id == t.executor_node
            && assignment.resource_id.as_deref() == Some(t.resource_id())
            && assignment.model_id.as_deref() == t.model_binding().map(|(m, _)| m)
            && assignment.backend.as_deref() == t.model_binding().map(|(_, b)| b)
            && assignment.assigned_at_ms == w.issued_at_ms,
        "Workload assignment changed"
    );
    if let Some(ack) = &w.acknowledgement {
        ack.validate()?;
        ensure!(
            ack.definition == w.definition && ack.receipt.state == "accepted",
            "Wrong workload consumption ACK"
        );
    }
    if let Some(completion) = &w.completion {
        completion.validate_events(&w.definition, &w.observations)?;
        ensure!(
            completion.recorded_at_ms <= plan.updated_at_ms,
            "Completion is newer than its coordinator checkpoint"
        );
        completion.validate(
            &w.definition,
            w.acknowledgement
                .as_ref()
                .context("Completion lacks consumed ACK")?,
            w.issued_at_ms,
        )?;
    }
    ensure!(
        match w.state {
            AttemptState::Issued =>
                w.acknowledgement.is_none()
                    && w.observations.is_empty()
                    && w.completion.is_none()
                    && matches!(
                        (plan.status, e.stop_requested_at_ms),
                        (PlanStatus::Running, None) | (PlanStatus::Stopping, Some(_))
                    )
                    && task.status == TaskStatus::Running,
            AttemptState::Accepted =>
                w.acknowledgement.is_some()
                    && w.completion.is_none()
                    && matches!(
                        (plan.status, e.stop_requested_at_ms),
                        (PlanStatus::Running, None) | (PlanStatus::Stopping, Some(_))
                    )
                    && task.status == TaskStatus::Running,
            AttemptState::Unknown =>
                w.completion.is_none()
                    && plan.status == PlanStatus::Interrupted
                    && task.status == TaskStatus::Interrupted,
            AttemptState::Completed =>
                w.acknowledgement.is_some()
                    && w.completion.is_some()
                    && e.stop_requested_at_ms.is_none()
                    && plan.status == PlanStatus::Completed
                    && task.status == TaskStatus::Completed,
            _ => false,
        },
        "Invalid workload lifecycle; retained evidence cannot resume work"
    );
    Ok(())
}

/// Internal review compiler only. Actual runtime compilation must additionally
/// verify disclosed, fresh authenticated node/resource metadata before using it.
pub(crate) fn compilation(
    saved: &Plan,
    command: &crate::request_planning::PlanningCommand,
) -> Result<Plan> {
    use crate::request_planning::{PlannedBinding, PlanningCommand, PlanningRecord};
    let PlanningCommand::Compile {
        id,
        expected_revision,
        operation_id,
        input,
    } = command
    else {
        bail!("Expected workload compile")
    };
    command.validate()?;
    ensure!(input.template == TEMPLATE, "Not a workload template");
    input.validate_for_new_work()?;
    ensure!(
        saved.plan_id == *id
            && saved.revision == *expected_revision
            && saved.status == PlanStatus::Review
            && saved.planning.is_none()
            && saved
                .request_review
                .as_ref()
                .is_some_and(|r| r.current().workload
                    == eefn::interpretation::Workload::Continuous
                    && !r.current().needs_clarification),
        "Workload review/revision changed"
    );
    let mut compiled = crate::request_planning::unbound_plan(saved, input)?;
    let w = Template::from_params(&input.params)?;
    compiled.plan_id = saved.plan_id.clone();
    compiled.request_review = saved.request_review.clone();
    compiled.status = PlanStatus::AwaitingApproval;
    compiled.revision = saved
        .revision
        .checked_add(1)
        .context("Revision exhausted")?;
    let mut record = PlanningRecord {
        schema_version: 2,
        operation_id: operation_id.clone(),
        source_revision: *expected_revision,
        proposal_index: saved.request_review.as_ref().unwrap().proposals.len() - 1,
        compiled_at_ms: eefn::protocol::now_ms(),
        input: input.clone(),
        bindings: vec![PlannedBinding {
            task_id: compiled.tasks[0].task_id.clone(),
            node_id: w.executor_node.clone(),
            resource_id: Some(w.resource_id().into()),
            model_id: w.model_binding().map(|(m, _)| m.into()),
            backend: w.model_binding().map(|(_, b)| b.into()),
        }],
        plan_sha256: String::new(),
        preparation: None,
        selections: vec![],
    };
    record.plan_sha256 = crate::request_planning::digest(&compiled, &record)?;
    compiled.planning = Some(record);
    Ok(compiled)
}

#[cfg(test)]
pub(crate) fn compile(
    engine: &crate::task::TaskEngine,
    saved: &Plan,
    command: &crate::request_planning::PlanningCommand,
) -> Result<(Plan, bool)> {
    let compiled = compilation(saved, command)?;
    let mut reused = false;
    let result = engine.edit_review_checkpoint(
        &saved.plan_id,
        "Exact continuous source plan retained; no approval or dispatch",
        |plan| {
            let changed = crate::request_planning::checkpoint_compilation(
                plan, saved, command, compiled, None,
            )?;
            reused = !changed;
            Ok(changed)
        },
    )?;
    Ok((result, reused))
}
pub(crate) fn prepare_approval(
    saved: &Plan,
    command: &ApprovalCommand,
    issuer: &str,
) -> Result<Option<ApprovalRecord>> {
    command.validate()?;
    ensure!(
        saved.plan_id == command.id,
        "Session approval source identity changed"
    );
    let w = template(saved)?;
    if let Some(a) = &saved.approval {
        ensure!(
            command.confirms(a) && a.issuer_id == issuer,
            "Conflicting workload approval; no implicit renewal"
        );
        return Ok(None);
    }
    saved
        .planning
        .as_ref()
        .context("Workload planning missing")?
        .input
        .validate_for_new_work()?;
    unique_operation(saved, &command.operation_id)?;
    ensure!(
        hex(issuer)
            && saved.status == PlanStatus::AwaitingApproval
            && saved.revision == command.expected_revision
            && saved
                .planning
                .as_ref()
                .is_some_and(|p| p.plan_sha256 == command.plan_sha256)
            && (w.limits.max_session_ms..=crate::request_approval::MAX_APPROVAL_VALIDITY_MS)
                .contains(&command.valid_for_ms),
        "Workload approval exceeds or differs from its reviewed definition"
    );
    let now = eefn::protocol::now_ms();
    let mut a = ApprovalRecord {
        schema_version: 2,
        operation_id: command.operation_id.clone(),
        source_revision: command.expected_revision,
        plan_sha256: command.plan_sha256.clone(),
        issuer_id: issuer.into(),
        approved_at_ms: now,
        valid_for_ms: command.valid_for_ms,
        expires_at_ms: now
            .checked_add(command.valid_for_ms)
            .context("Approval time overflow")?,
        limits: mirror(&w)?,
        approval_sha256: String::new(),
        delegation: None,
        workload: Some(w),
    };
    a.approval_sha256 = crate::request_approval::digest(&a)?;
    Ok(Some(a))
}

pub(crate) fn checkpoint_approval(
    plan: &mut Plan,
    saved: &Plan,
    command: &ApprovalCommand,
    record: ApprovalRecord,
    now: u64,
) -> Result<bool> {
    command.validate()?;
    ensure!(
        plan.plan_id == command.id
            && saved.plan_id == command.id
            && plan.goal.request_context == saved.goal.request_context,
        "Workload approval source identity/context changed"
    );
    if let Some(retained) = &plan.approval {
        ensure!(
            command.confirms(retained) && retained.issuer_id == record.issuer_id,
            "Conflicting workload approval; no implicit renewal"
        );
        return Ok(false);
    }
    ensure!(
        plan.status == PlanStatus::AwaitingApproval
            && plan.revision == command.expected_revision
            && plan
                .planning
                .as_ref()
                .is_some_and(|p| p.plan_sha256 == command.plan_sha256)
            && json!(plan.request_review) == json!(saved.request_review)
            && command.confirms(&record)
            && record.workload.as_ref() == Some(&template(plan)?)
            && now >= record.approved_at_ms
            && now < record.expires_at_ms,
        "Workload approval source or validity changed before checkpoint"
    );
    plan.approval = Some(record);
    plan.status = PlanStatus::Approved;
    Ok(true)
}

pub(crate) async fn approve_before(
    engine: &crate::task::TaskEngine,
    saved: Plan,
    command: ApprovalCommand,
    issuer: String,
    deadline: tokio::time::Instant,
) -> Result<(Plan, bool)> {
    let Some(record) = prepare_approval(&saved, &command, &issuer)? else {
        return Ok((saved, true));
    };
    engine
        .planning_checkpoint_before(
            command.id.clone(),
            "Explicit workload session approval saved; no issuance",
            deadline,
            move |plan| {
                checkpoint_approval(plan, &saved, &command, record, eefn::protocol::now_ms())
            },
        )
        .await
}

#[cfg(test)]
pub(crate) fn approve(
    engine: &crate::task::TaskEngine,
    command: &ApprovalCommand,
    issuer: &str,
) -> Result<Plan> {
    let saved = engine.store.get(&command.id)?;
    let Some(record) = prepare_approval(&saved, command, issuer)? else {
        return Ok(saved);
    };
    engine.edit_review_checkpoint(
        &command.id,
        "Explicit workload session approval saved; no issuance",
        |plan| checkpoint_approval(plan, &saved, command, record, eefn::protocol::now_ms()),
    )
}

/// Original monotonic issuer ownership. Never serialized or reconstructed from
/// a retained job. Dropping it retains uncertainty and cannot resume a session.
pub struct Issued {
    definition: Definition,
    store: Arc<JobStore>,
    window: IssuerWindow,
    issued: Instant,
    issued_wall: u64,
    deadline: Instant,
    acknowledged: bool,
    retired: bool,
    final_slot: Option<crate::jobs::WorkloadFinalSlot>,
    ownership: Option<crate::task::WorkloadJob>,
}
struct IssuerOperation<'a> {
    issued: &'a mut Issued,
    retire: bool,
}
impl Drop for IssuerOperation<'_> {
    fn drop(&mut self) {
        if self.retire {
            self.issued.retire();
        }
    }
}
pub(crate) fn mark_unknown(store: &JobStore, definition: &Definition) -> Result<()> {
    store.edit(
        &definition.job_id,
        "Workload issuer retired; effects unknown, no replay",
        |plan| {
            let e = plan
                .execution
                .as_mut()
                .context("Missing workload issuance")?;
            let w = e.workload.as_mut().context("Missing workload issuance")?;
            ensure!(
                w.definition == *definition,
                "Workload issuance scope changed"
            );
            if w.state == AttemptState::Unknown {
                return Ok(false);
            }
            ensure!(
                matches!(w.state, AttemptState::Issued | AttemptState::Accepted)
                    && matches!(plan.status, PlanStatus::Running | PlanStatus::Stopping),
                "Workload no longer owns an active issuer"
            );
            w.state = AttemptState::Unknown;
            plan.status = PlanStatus::Interrupted;
            plan.tasks[0].status = TaskStatus::Interrupted;
            Ok(true)
        },
    )?;
    Ok(())
}
impl Drop for Issued {
    fn drop(&mut self) {
        self.retire();
    }
}
impl Issued {
    pub(crate) fn deadline(&self) -> tokio::time::Instant {
        self.deadline.into()
    }
    pub(crate) fn stop_receiver(&self) -> Result<tokio::sync::watch::Receiver<bool>> {
        Ok(self
            .ownership
            .as_ref()
            .context("Workload driver requires original engine ownership")?
            .stop_receiver())
    }
    pub fn definition(&self) -> &Definition {
        &self.definition
    }
    pub(crate) fn retire(&mut self) {
        if self.retired {
            return;
        }
        // Retire authority synchronously; persistence cannot stall this thread
        // or revive the original window after its caller goes away.
        self.retired = true;
        self.window.stop();
        self.checkpoint_unknown();
    }
    fn checkpoint_unknown(&mut self) {
        if let Some(slot) = self.final_slot.take() {
            let _ = self
                .store
                .queue_workload_unknown(self.definition.clone(), slot);
        } else {
            // No replacement reservation, retry or second checkpoint.
            self.store.deny_workload_reporting();
        }
    }
    fn local_live(&self) -> Result<()> {
        self.check_clock()?;
        if let Some(owner) = &self.ownership {
            owner.check(&self.definition.job_id)?;
        }
        Ok(())
    }
    fn check_clock(&self) -> Result<()> {
        ensure!(!self.retired, "Workload issuer permanently retired");
        self.store.require_workload_reporting()?;
        let expected = self
            .issued_wall
            .saturating_add(self.issued.elapsed().as_millis().min(u64::MAX as u128) as u64);
        ensure!(
            Instant::now() < self.deadline && eefn::protocol::now_ms().abs_diff(expected) <= 1000,
            "Workload issuer expired or local clock changed"
        );
        Ok(())
    }
    /// Enqueue one already validated lease under the same in-memory gate as
    /// owner stop/shutdown. Never await or read storage inside this callback.
    pub(crate) fn deliver(&self, send: impl FnOnce() -> Result<()>) -> Result<()> {
        if let Some(owner) = &self.ownership {
            owner.deliver(&self.definition.job_id, || {
                self.check_clock()?;
                send()
            })
        } else {
            self.check_clock()?;
            send()
        }
    }
    fn validate_live(&self, saved: &Plan) -> Result<()> {
        self.local_live()?;
        let w = saved
            .execution
            .as_ref()
            .and_then(|e| e.workload.as_ref())
            .context("Workload issuance missing")?;
        ensure!(
            saved.status == PlanStatus::Running
                && matches!(w.state, AttemptState::Issued | AttemptState::Accepted)
                && w.definition == self.definition,
            "Workload issuance retired or changed"
        );
        Ok(())
    }
}
/// Product issuance reserves an engine lifetime BEFORE any asynchronous storage.
/// Current authenticated node/source checks remain the runtime caller's job.
/// This never dispatches a grant/probe or reconstructs authority from a row.
pub(crate) async fn issue_owned(
    engine: &crate::task::TaskEngine,
    command: &ExecuteCommand,
    session: &str,
    policy: &Policy,
    observation_deadline: tokio::time::Instant,
) -> Result<Issued> {
    command.validate()?;
    let owner = engine.claim_workload(&command.id)?;
    issue_inner(
        &engine.store,
        command,
        session,
        policy,
        observation_deadline,
        Some(owner),
    )
    .await
}
// Existing isolated journal/window tests do not claim a product runtime. There
// is no shipping unowned constructor; product integration must use issue_owned.
#[cfg(test)]
pub(crate) async fn issue(
    store: &Arc<JobStore>,
    command: &ExecuteCommand,
    session: &str,
    policy: &Policy,
    observation_deadline: tokio::time::Instant,
) -> Result<Issued> {
    issue_inner(store, command, session, policy, observation_deadline, None).await
}
async fn issue_inner(
    store: &Arc<JobStore>,
    command: &ExecuteCommand,
    session: &str,
    policy: &Policy,
    observation_deadline: tokio::time::Instant,
    ownership: Option<crate::task::WorkloadJob>,
) -> Result<Issued> {
    command.validate()?;
    if let Some(owner) = &ownership {
        owner.check(&command.id)?;
    }
    eefn::automation_occurrence::uuid(session)?;
    ensure!(
        tokio::time::Instant::now() < observation_deadline,
        "Workload issuance observation deadline elapsed before admission"
    );
    let final_slot = store.reserve_workload_finalization()?;
    let saved = store.get_before(&command.id, observation_deadline).await?;
    let w = template(&saved)?;
    let a = saved
        .approval
        .as_ref()
        .context("Workload approval missing")?;
    saved
        .planning
        .as_ref()
        .context("Workload planning missing")?
        .input
        .validate_for_new_work()?;
    validate_approval(&saved)?;
    unique_operation(&saved, &command.operation_id)?;
    let issued = Instant::now();
    let now = eefn::protocol::now_ms();
    ensure!(
        saved.execution.is_none()
            && saved.status == PlanStatus::Approved
            && saved.revision == command.expected_revision
            && a.approval_sha256 == command.approval_sha256
            && command.operation_id != a.operation_id
            && a.active_at(&saved, now)
            && now
                .checked_add(w.limits.max_session_ms)
                .is_some_and(|end| end <= a.expires_at_ms),
        "Workload source/approval/validity changed before issuance"
    );
    let deadline = issued
        .checked_add(Duration::from_millis(w.limits.max_session_ms))
        .context("Session deadline overflow")?;
    let definition = Definition {
        schema_version: w.schema_version,
        grant_id: uuid::Uuid::new_v4().to_string(),
        issuer_id: a.issuer_id.clone(),
        session_id: session.into(),
        executor_node: w.executor_node.clone(),
        job_id: saved.plan_id.clone(),
        task_id: saved.tasks[0].task_id.clone(),
        attempt: 1,
        plan_sha256: a.plan_sha256.clone(),
        request_context: saved
            .goal
            .request_context
            .clone()
            .context("Missing origin")?,
        priority: w.priority,
        source: w.source.clone(),
        limits: w.limits.clone(),
        events: w.events.clone(),
    };
    // Keep this one original window on the caller, including across native
    // persistence and post-commit inspection. Journal bytes cannot recreate it.
    policy.permits_definition(&definition)?;
    let window = IssuerWindow::new(definition.lease_contract()?, policy, deadline)?;
    let observed_until = observation_deadline.min(tokio::time::Instant::from_std(deadline));
    let mut checkpoint: crate::jobs::CommittedIssue = store
        .checkpoint_workload_issue_before(
            command.clone(),
            definition.clone(),
            now,
            final_slot,
            observed_until,
        )
        .await?;
    // The historical packet still owns retirement throughout this await. A
    // cancelled/expired caller cannot abandon a committed row or get a token.
    let current = store.get_before(&definition.job_id, observed_until).await?;
    ensure!(
        current
            .execution
            .as_ref()
            .and_then(|e| e.workload.as_ref())
            .is_some_and(|w| w.state == AttemptState::Issued && w.acknowledgement.is_none()),
        "Workload changed before original issuer delivery"
    );
    let token = Issued {
        definition,
        store: store.clone(),
        window,
        issued,
        issued_wall: now,
        deadline,
        acknowledged: false,
        retired: false,
        final_slot: Some(checkpoint.take_slot()),
        ownership,
    };
    token.validate_live(&current)?;
    ensure!(
        tokio::time::Instant::now() < observed_until,
        "Workload issuance observation deadline elapsed before token delivery"
    );
    Ok(token)
}

#[cfg(test)]
#[path = "workload_jobs_tests.rs"]
pub(crate) mod tests;
