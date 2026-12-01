//! Explicit reviewed-tracking abandonment on its own native journal slots.
//! Async workers never wait for this journal storage or for active admission.
use super::input_admissions::{Observation, WriteFence};
use crate::task::{Plan, TaskEngine};
use anyhow::{Context, Result, ensure};
use std::sync::Arc;
use tokio::{sync::oneshot, time::Instant};

/// The abandonment write was entered but its outcome was not observed. The
/// tracking may or may not be closed; inspect the request before another command.
#[derive(Debug)]
pub(crate) struct AbandonmentUnconfirmed;
impl std::fmt::Display for AbandonmentUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "Abandonment unconfirmed after its journal write began; inspect the request before another command",
        )
    }
}
impl std::error::Error for AbandonmentUnconfirmed {}

impl TaskEngine {
    /// One bounded observation of a native abandonment. Before write entry,
    /// a lost observation or the deadline prevents the write. After entry, a
    /// lost observation is unconfirmed; the slot stays owned until the native
    /// operation ends.
    pub(crate) async fn abandon_reviewed_before(
        &self,
        command: eefn::request_abandon::AbandonCommand,
        origin: Option<String>,
        deadline: Instant,
    ) -> Result<(Plan, bool)> {
        command.validate()?;
        let fence = Arc::new(WriteFence::default());
        let _observation = Observation(fence.clone());
        ensure!(
            Instant::now() < deadline,
            "Abandonment deadline elapsed before admission"
        );
        let slot = self
            .store
            .tracking_abandonments
            .slots
            .clone()
            .try_acquire_owned()
            .context("Abandonment capacity unavailable; no queued retry")?;
        let (reply, receiver) = oneshot::channel();
        let engine = self.clone();
        let end = deadline.into_std();
        let native_fence = fence.clone();
        self.store.tracking_abandonments.submit(Box::new(move || {
            let current = || !reply.is_closed() && std::time::Instant::now() < end;
            let result = if current() {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    engine.abandon_reviewed_fenced(
                        &command,
                        origin.as_deref(),
                        &|| {
                            ensure!(current(), "Abandonment observation ended before storage");
                            Ok(())
                        },
                        &|| {
                            native_fence
                                .enter()
                                .context("Abandonment observation closed before storage")
                        },
                    )
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Abandonment worker failed")))
            } else {
                Err(anyhow::anyhow!(
                    "Abandonment observation ended before storage"
                ))
            };
            // Cancellation ends observation, not a native operation already
            // entered. Keep the real slot and journal until it ends.
            drop(engine);
            drop(slot);
            let _ = reply.send(result);
        }))?;
        let observed = tokio::time::timeout_at(deadline, receiver).await;
        let entered = fence.close();
        match observed
            .context("Abandonment observation elapsed")
            .and_then(|reply| reply.context("Abandonment worker unavailable"))
            .and_then(|result| result)
        {
            Ok(abandoned) => Ok(abandoned),
            Err(error) if entered => {
                let unconfirmed = anyhow::Error::new(AbandonmentUnconfirmed);
                Err(unconfirmed.context(format!(
                    "Abandonment unconfirmed after its journal write began ({error:#}); inspect the request before another command"
                )))
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
impl super::super::JobStore {
    pub(crate) fn tracking_abandonments_available(&self) -> usize {
        self.tracking_abandonments.slots.available_permits()
    }
}
