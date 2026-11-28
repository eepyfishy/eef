//! Raw input persistence only; no model, proposal, approval, grant or execution.
use crate::{
    jobs::JobAdmission,
    task::{Plan, TaskEngine},
};
use anyhow::{Context, Result, ensure};
use tokio::{sync::oneshot, time::Instant};

impl TaskEngine {
    pub(crate) async fn admit_input_before(
        &self,
        plan: Plan,
        deadline: Instant,
    ) -> Result<JobAdmission> {
        crate::request_intent::validate(&plan)?;
        ensure!(
            plan.status == crate::task::PlanStatus::Review
                && plan.revision == 0
                && plan.updated_at_ms == 0
                && plan.history.is_empty()
                && plan.input_interpretation.is_none()
                && plan.interpreter_recoveries.is_empty(),
            "Input admission requires a fresh uninterpreted source"
        );
        ensure!(
            Instant::now() < deadline,
            "Input admission deadline elapsed before admission"
        );
        let slot = self
            .store
            .input_admissions
            .slots
            .clone()
            .try_acquire_owned()
            .context("Input admission capacity unavailable; no queued retry")?;
        let (reply, receiver) = oneshot::channel();
        let engine = self.clone();
        let end = deadline.into_std();
        self.store.input_admissions.submit(Box::new(move || {
            let current = || !reply.is_closed() && std::time::Instant::now() < end;
            let outcome = if current() {
                #[cfg(test)]
                engine
                    .store
                    .input_admissions
                    .started
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    engine.admit_input_current(plan, current)
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Input admission worker failed")))
            } else {
                Err(anyhow::anyhow!("Input admission abandoned before storage"))
            };
            // An entered native write may finish after observation. It still
            // owns its actual slot and exact journal until that operation ends.
            drop(engine);
            drop(slot);
            let _ = reply.send(outcome);
        }))?;
        let result = tokio::time::timeout_at(deadline, receiver).await
            .context("Input admission deadline elapsed. Inspect the original input receipt before another command")?
            .context("Input admission worker unavailable. Inspect the original input receipt before another command")?;
        ensure!(
            Instant::now() < deadline,
            "Input admission observed after deadline; inspect the original receipt"
        );
        result
    }
}

#[cfg(test)]
#[path = "job_input_admissions_tests.rs"]
mod tests;
