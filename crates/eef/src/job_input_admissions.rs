//! Raw input persistence only; no model, proposal, approval, grant or execution.
use crate::{
    jobs::JobAdmission,
    task::{Plan, TaskEngine},
};
use anyhow::{Context, Result, ensure};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use tokio::{sync::oneshot, time::Instant};

/// Not a refusal: an entered native operation may already have persisted input.
#[derive(Debug)]
pub(crate) struct InputAdmissionUnconfirmed;
impl std::fmt::Display for InputAdmissionUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Input admission unconfirmed; inspect the original operation receipt before another command")
    }
}
impl std::error::Error for InputAdmissionUnconfirmed {}

#[derive(Default)]
pub(super) struct WriteFence(AtomicU8);
impl WriteFence {
    const OPEN: u8 = 0;
    const ENTERED: u8 = 1;
    const CLOSED: u8 = 2;

    #[cfg(test)]
    pub(super) fn entered(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::ENTERED
    }

    pub(super) fn enter(&self) -> Result<()> {
        self.0
            .compare_exchange(
                Self::OPEN,
                Self::ENTERED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map(|_| ())
            .map_err(|_| anyhow::anyhow!("Input observation closed before its first write"))
    }
    /// Closing before entry prohibits a later write. Entry wins irrevocably;
    /// after it wins, an observation failure must remain uncertain.
    pub(super) fn close(&self) -> bool {
        match self.0.compare_exchange(
            Self::OPEN,
            Self::CLOSED,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) | Err(Self::CLOSED) => false,
            Err(Self::ENTERED) => true,
            Err(_) => unreachable!("input write fence state"),
        }
    }
}
pub(super) struct Observation(pub(super) Arc<WriteFence>);
impl Drop for Observation {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl TaskEngine {
    pub(crate) async fn admit_input_before(
        &self,
        plan: Plan,
        deadline: Instant,
    ) -> Result<JobAdmission> {
        self.admit_input_before_fenced(plan, deadline, Arc::new(WriteFence::default()))
            .await
    }

    async fn admit_input_before_fenced(
        &self,
        plan: Plan,
        deadline: Instant,
        fence: Arc<WriteFence>,
    ) -> Result<JobAdmission> {
        let _observation = Observation(fence.clone());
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
        let native_fence = fence.clone();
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
                    engine.admit_input_current(plan, current, || native_fence.enter())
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
        let observed = tokio::time::timeout_at(deadline, receiver).await;
        let entered = fence.close();
        let result = observed
            .context("Input admission deadline elapsed before a write")
            .and_then(|reply| reply.context("Input admission worker unavailable before a write"))
            .and_then(|result| result);
        match result {
            Ok(admission) if Instant::now() < deadline => Ok(admission),
            _ if entered => Err(InputAdmissionUnconfirmed.into()),
            // Closing won before entry: no native operation can subsequently
            // write, even if its last ordinary currency check was already read.
            Err(error) => Err(error),
            Ok(_) => Err(anyhow::anyhow!(
                "Input admission observed after deadline before a write"
            )),
        }
    }
}

#[cfg(test)]
#[path = "job_input_admissions_tests.rs"]
mod tests;
