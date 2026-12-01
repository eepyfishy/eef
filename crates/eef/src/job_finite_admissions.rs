//! Owner-approved finite execution claim and runner retirement on dedicated
//! native journal queues. Async workers never wait for this journal storage.
use super::input_admissions::{Observation, WriteFence};
use crate::task::{ActiveJob, Plan, TaskEngine};
use anyhow::{Context, Result, ensure};
use std::sync::Arc;
use tokio::{sync::oneshot, time::Instant};

/// An entered receipt write may have committed after observation ended. Any
/// runner it registered is retired on the native worker; nothing is driven.
#[derive(Debug)]
pub(crate) struct FiniteClaimUnconfirmed;
impl std::fmt::Display for FiniteClaimUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Execution claim unconfirmed; inspect the request's execution receipt before another command")
    }
}
impl std::error::Error for FiniteClaimUnconfirmed {}

impl TaskEngine {
    /// Journal-first finite claim on a native slot with one observation bound.
    /// Before write entry, abandonment or the deadline prevents admission.
    /// After entry, a lost observation is unconfirmed, the slot stays owned
    /// until the native operation ends, and a late runner registration is
    /// retired there instead of on the async receiver.
    pub(crate) async fn claim_with_policy_receipt_before(
        &self,
        id: String,
        event: &'static str,
        runtime: String,
        issuer: String,
        edit: impl FnOnce(&mut Plan) -> Result<bool> + Send + 'static,
        deadline: Instant,
    ) -> Result<(ActiveJob, Plan)> {
        let fence = Arc::new(WriteFence::default());
        let _observation = Observation(fence.clone());
        ensure!(
            Instant::now() < deadline,
            "Execution claim deadline elapsed before admission"
        );
        let slot = self
            .store
            .finite_admissions
            .slots
            .clone()
            .try_acquire_owned()
            .context("Execution claim capacity unavailable; no queued retry")?;
        let (reply, receiver) = oneshot::channel();
        let engine = self.clone();
        let end = deadline.into_std();
        let native_fence = fence.clone();
        self.store.finite_admissions.submit(Box::new(move || {
            let current = || !reply.is_closed() && std::time::Instant::now() < end;
            let result = if current() {
                #[cfg(test)]
                engine
                    .store
                    .finite_admissions
                    .started
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    engine.claim_with_policy_receipt_fenced(
                        &id,
                        event,
                        &runtime,
                        &issuer,
                        edit,
                        &|| {
                            ensure!(current(), "Execution claim abandoned before storage");
                            native_fence.enter()
                        },
                    )
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Execution claim worker failed")))
            } else {
                Err(anyhow::anyhow!("Execution claim abandoned before storage"))
            };
            // An unobserved result's runner guard drops here, on this native
            // worker, while its slot is still owned.
            drop(reply.send(result));
            drop(engine);
            drop(slot);
        }))?;
        let observed = tokio::time::timeout_at(deadline, receiver).await;
        let entered = fence.close();
        match observed
            .context("Execution claim observation elapsed")
            .and_then(|reply| reply.context("Execution claim worker unavailable"))
            .and_then(|result| result)
        {
            Ok(claimed) => Ok(claimed),
            Err(_) if entered => Err(FiniteClaimUnconfirmed.into()),
            Err(error) => Err(error),
        }
    }

    /// Retire a finite runner on a native slot. Waiting for a slot or for the
    /// interrupted checkpoint never blocks an async worker; shutdown still
    /// waits until the runner is unregistered.
    pub(crate) async fn retire_finite(&self, runner: ActiveJob) {
        let Ok(slot) = self
            .store
            .finite_retirements
            .slots
            .clone()
            .acquire_owned()
            .await
        else {
            drop(runner);
            return;
        };
        let (done, finished) = oneshot::channel::<()>();
        let submitted = self.store.finite_retirements.submit(Box::new(move || {
            drop(runner);
            drop(slot);
            let _ = done.send(());
        }));
        // A refused submission dropped the job (and its runner) in place.
        if submitted.is_ok() {
            let _ = finished.await;
        }
    }
}
