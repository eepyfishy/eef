//! A fresh owner request applies retained data; no old continuation is recreated.
use super::*;
use eefn::interpreter_recovery::Command;

impl Mutation {
    fn apply_recovered(self, plan: &mut Plan, task: &Task, original: &Record) -> Result<bool> {
        match self {
            Self::Initial(proposal) => {
                let claim = crate::interpreter_recovery::initial_claim(original)?;
                let expected_revision = plan.revision;
                crate::request_interpretation::apply(
                    plan,
                    crate::request_interpretation::Transition::Recover {
                        claim,
                        expected_revision,
                        proposal,
                    },
                    Some(task.snapshot.request_context.origin_node()),
                    &task.snapshot.allowed_capabilities,
                )
            }
            other => other.apply_review(plan, task),
        }
    }
}

impl Runtime {
    /// The opaque current origin session comes from the authenticated gateway,
    /// never a request body. The provider may be offline; no work is sent to it.
    pub(crate) async fn recover_interpreter_result(
        &self,
        command: &Command,
        origin: &eefn::interpreter_service::Session,
    ) -> Result<(Plan, bool)> {
        // Heap-allocated for the same reason as result application.
        Box::pin(self.recover_interpreter_result_observed(command, origin, || {})).await
    }
    /// `after_issuer_check` runs once the saved issuer was read and its fence
    /// released, immediately before the journal checkpoint (a test seam).
    pub(crate) async fn recover_interpreter_result_observed(
        &self,
        command: &Command,
        origin: &eefn::interpreter_service::Session,
        after_issuer_check: impl FnOnce(),
    ) -> Result<(Plan, bool)> {
        command.validate()?;
        ensure!(origin.is_fresh(), "Interpreter recovery origin is stale");
        let source = self
            .engine
            .store
            .get_before(
                &command.id,
                tokio::time::Instant::now() + std::time::Duration::from_secs(5),
            )
            .await?;
        ensure!(
            source
                .goal
                .request_context
                .as_ref()
                .is_some_and(|c| c.origin_node() == origin.node_id()),
            "Interpreter recovery source unavailable for this origin"
        );
        // The ledger and the plan come from one lock-aware native snapshot, so
        // they share one journal state; this async worker never waits for SQLite.
        // Eligibility then rechecks that snapshot without touching the journal.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let (plan, records) = self
            .engine
            .store
            .interpreter_source_snapshot_before(&command.id, origin.node_id(), deadline)
            .await?;
        let original = records
            .into_iter()
            .find(|r| r.id() == command.grant_id)
            .context("Retained interpreter result unavailable")?;
        let (_, reused) = self.engine.interpreter_recovery_eligible(
            plan,
            command,
            origin.node_id(),
            &original,
        )?;
        let (task, mutation, capabilities) = if reused {
            (original.task()?, None, vec![])
        } else {
            let capabilities = self
                .disclosed_interpretation_capabilities(origin.node_id())
                .await?;
            // Recheck semantic scope against current disclosure, independently
            // of the original result's canonical old vocabulary and attribution.
            crate::interpreter_recovery::validate_capabilities(&original, &capabilities)?;
            let (task, mutation) = self.prepare_interpreter_mutation(&original).await?;
            (task, Some(mutation), capabilities)
        };
        let freshness = self.node_freshness_seconds();
        let config = self.config.clone();
        let command = command.clone();
        self.node_server
            .with_interpreter_sessions_async(
                origin.node_id(),
                origin.node_id(),
                freshness,
                |current, _| async move {
                    ensure!(
                        current.session_id() == origin.session_id()
                            && current.runtime_id() == origin.runtime_id(),
                        "Interpreter recovery origin session changed"
                    );
                    let (issuer, generation) = crate::interpreter_policy::saved_issuer(
                        &self.config,
                        self.node_server.authentication_policy(),
                    )?;
                    ensure!(
                        issuer.as_deref() == Some(current.issuer_id()),
                        "Interpreter recovery authentication changed"
                    );
                    after_issuer_check();
                    // The origin session stays pinned while this worker awaits the
                    // native journal write. A new receipt is written only if no
                    // saved-settings write began since; reuse never reaches it.
                    let node = current.node_id().to_owned();
                    self.engine
                        .interpreter_checkpoint_before(
                            tokio::time::Instant::now() + std::time::Duration::from_secs(5),
                            move |engine, before_write| {
                                engine.commit_interpreter_recovery(
                                    &command,
                                    &node,
                                    &original,
                                    &capabilities,
                                    |plan| {
                                        mutation
                                            .context("Recovery source decision changed")?
                                            .apply_recovered(plan, &task, &original)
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
                },
            )
            .await
    }
}
