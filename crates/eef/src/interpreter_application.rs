//! Apply a live service completion through ordinary review/compiler transitions.
//! No public DTO, historical receipt or model output can create this continuation.
use super::*;
#[path = "interpreter_recovery_runtime.rs"]
mod recovery;
use crate::{
    interpreter_allowance::Permit,
    task::{Plan, PlanStatus},
};
use eefn::{
    interpreter_task::{Candidate, Source},
    request_preparation::{PreparationCheckpoint, PreparationSource},
    request_resolution::ResolutionEvidence,
};

enum Mutation {
    Initial(eefn::interpretation::Proposal),
    Clarification(eefn::interpretation::Proposal, ResolutionEvidence),
    Question(PreparationCheckpoint),
    Method(Plan),
}
impl Mutation {
    fn apply(self, plan: &mut Plan, reserved: &Reserved, task: &Task) -> Result<bool> {
        let snapshot = &task.snapshot;
        match self {
            Self::Initial(proposal) => {
                let claim = reserved
                    .initial_claim()?
                    .context("Missing interpreter source claim")?;
                let expected_revision = plan.revision;
                crate::request_interpretation::apply(
                    plan,
                    crate::request_interpretation::Transition::Promote {
                        claim,
                        expected_revision,
                        proposal,
                    },
                    Some(snapshot.request_context.origin_node()),
                    &snapshot.allowed_capabilities,
                )
            }
            other => other.apply_review(plan, task),
        }
    }
    fn apply_review(self, plan: &mut Plan, task: &Task) -> Result<bool> {
        let snapshot = &task.snapshot;
        match self {
            Self::Initial(_) => {
                anyhow::bail!("Initial input needs its explicit ownership transition")
            }
            Self::Clarification(proposal, evidence) => {
                let Source::Clarification { draft: source } = &snapshot.source else {
                    anyhow::bail!("Interpreter source stage differs")
                };
                let draft = plan
                    .request_review
                    .as_mut()
                    .context("Missing reviewed source")?;
                crate::request_drafts::append_revision(
                    draft,
                    plan.status,
                    plan.revision,
                    snapshot.revision,
                    &snapshot.operation_id,
                    &source.original_text,
                    &proposal,
                    Some(evidence),
                    &snapshot.allowed_capabilities,
                )
            }
            Self::Question(checkpoint) => crate::request_preparation::apply_question(
                plan,
                &checkpoint,
                snapshot.request_context.origin_node(),
                &snapshot.allowed_capabilities,
            ),
            Self::Method(compiled) => {
                ensure!(
                    compiled.status == PlanStatus::AwaitingApproval
                        && compiled.approval.is_none()
                        && compiled.execution.is_none(),
                    "Interpreter cannot approve or execute a method"
                );
                crate::request_planning::validate_retained(&compiled)?;
                crate::request_planning::apply_compilation(plan, compiled);
                Ok(true)
            }
        }
    }
}

impl Runtime {
    async fn prepare_interpreter_mutation(&self, record: &Record) -> Result<(Task, Mutation)> {
        record.validate()?;
        let task = record.task()?;
        let grant = &record.binding.grant;
        let report = record
            .report
            .as_ref()
            .context("Missing interpreter result")?;
        ensure!(
            report.success && report.confirms(grant),
            "Unconfirmed interpreter result"
        );
        // Rebuild the typed candidate, never deserialize peer authority markers.
        let proposal = report
            .data
            .pointer("/candidate/candidate/proposal")
            .context("Missing interpreter semantic proposal")?;
        let backend = grant
            .backend
            .as_deref()
            .context("Missing interpreter backend")?;
        let model = grant
            .model_id
            .as_deref()
            .context("Missing interpreter model")?;
        let candidate = task.candidate(&serde_json::to_vec(proposal)?, backend, model)?;
        let snapshot = &task.snapshot;
        let mutation = match candidate {
            Candidate::Initial(candidate) => Mutation::Initial(candidate.proposal),
            Candidate::Clarification(candidate) => {
                let Source::Clarification { draft } = &snapshot.source else {
                    anyhow::bail!("Interpreter source stage differs")
                };
                Mutation::Clarification(
                    candidate.proposal,
                    ResolutionEvidence {
                        schema_version: 1,
                        source_revision: snapshot.revision,
                        source_sha256: ResolutionEvidence::source_digest(draft)?,
                        source_proposal_count: draft.proposals.len(),
                        source_answer_count: draft.answers.len(),
                        backend: backend.into(),
                        model_id: model.into(),
                    },
                )
            }
            Candidate::Method(candidate) => {
                let checkpoint = PreparationCheckpoint {
                    schema_version: 1,
                    operation_id: snapshot.operation_id.clone(),
                    source: PreparationSource {
                        evidence: candidate.evidence,
                        request_context: snapshot.request_context.clone(),
                    },
                    proposal: candidate.proposal,
                };
                checkpoint.validate()?;
                if let Some(input) = &checkpoint.proposal.method {
                    let mut stopping = self.engine.shutdown_receiver();
                    let saved = Box::pin(
                        self.engine
                            .store
                            .get_retrying(&snapshot.job_id, &mut stopping),
                    )
                    .await?;
                    Mutation::Method(
                        self.prepare_compilation(
                            &saved,
                            input,
                            &snapshot.operation_id,
                            Some(snapshot.request_context.origin_node()),
                            Some(&checkpoint.source),
                        )
                        .await?,
                    )
                } else {
                    Mutation::Question(checkpoint)
                }
            }
        };
        Ok((task, mutation))
    }
    /// Consume once, before its original deadline. The actual source, latest
    /// policy, applied/saved authentication and both live registrations remain
    /// fenced through the same journal write. Failure retires source ownership
    /// through Completion's existing drop path; it never retries inference.
    pub(crate) async fn apply_interpreter_completion(&self, completed: Completion) -> Result<Plan> {
        // Heap-allocate this large future so callers (e.g. API handlers) do
        // not embed the whole checkpoint state machine in their own frames.
        Box::pin(self.apply_interpreter_completion_observed(completed, || {})).await
    }
    /// `after_issuer_check` runs once the saved issuer was read and its fence
    /// released, immediately before the journal checkpoint (a test seam).
    pub(crate) async fn apply_interpreter_completion_observed(
        &self,
        completed: Completion,
        after_issuer_check: impl FnOnce(),
    ) -> Result<Plan> {
        completed.continuation.check()?;
        let (task, mutation) = self
            .prepare_interpreter_mutation(completed.record())
            .await?;
        let grant = &completed.record().binding.grant;
        let backend = grant
            .backend
            .clone()
            .context("Missing interpreter backend")?;
        let model = grant
            .model_id
            .clone()
            .context("Missing interpreter model")?;
        let provider = grant.executor_node.clone();
        let origin = task.snapshot.request_context.origin_node().to_owned();
        let (capabilities, freshness) = self
            .interpreter_participant_context(&origin, &provider)
            .await?;
        let binding = &completed.record().binding;
        let pin = PolicyPin {
            id: binding.policy_id.clone(),
            generation: binding.policy_generation,
            sha256: binding.policy_sha256.clone(),
        };
        let runtime = self.runtime_id().to_owned();
        let config = self.config.clone();
        self.node_server
            .with_interpreter_sessions_async(&origin, &provider, freshness, |origin, provider| {
                async move {
                    let permit = Permit::from_participants(
                        &Participants {
                            origin,
                            provider,
                            backend,
                            model_id: model,
                        },
                        capabilities,
                    )?;
                    permit.validate(&task)?;
                    let generation = self.saved_issuer_matches(
                        &permit,
                        "Interpreter authentication changed before source checkpoint",
                    )?;
                    after_issuer_check();
                    // Both registrations stay pinned while this worker awaits the
                    // native journal write; the settings fence is rechecked by
                    // generation inside that write. The completion (and its
                    // continuation) is owned and dropped by the native worker.
                    self.engine
                        .interpreter_checkpoint_before(
                            tokio::time::Instant::now() + std::time::Duration::from_secs(5),
                            move |engine, before_write| {
                                engine.commit_interpreter_result(
                                    completed.continuation.registration()?,
                                    &completed.continuation.reserved,
                                    &permit,
                                    &runtime,
                                    &pin,
                                    completed.record(),
                                    |plan| {
                                        mutation.apply(
                                            plan,
                                            &completed.continuation.reserved,
                                            &task,
                                        )
                                    },
                                    &|write: &mut dyn FnMut() -> Result<()>| {
                                        config.unchanged_since(generation, || {
                                            before_write()?;
                                            write()
                                        })
                                    },
                                )
                            },
                        )
                        .await
                }
            })
            .await
    }
}
