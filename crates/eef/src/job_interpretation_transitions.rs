//! Initial interpretation claim/promotion on a dedicated native journal queue.
//! Ownership checkpoints only: no inference permission, grant, execution or replay.
use super::input_admissions::{Observation, WriteFence};
use crate::{
    request_interpretation::Transition,
    task::{Plan, TaskEngine},
};
use anyhow::{Context, Result, ensure};
use std::sync::Arc;
use tokio::{sync::oneshot, time::Instant};

/// An entered checkpoint write may have committed after observation ended.
#[derive(Debug)]
pub(crate) struct InterpretationUnconfirmed;
impl std::fmt::Display for InterpretationUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Interpretation checkpoint unconfirmed; inspect the original claim receipt before another command")
    }
}
impl std::error::Error for InterpretationUnconfirmed {}

impl TaskEngine {
    pub(crate) async fn transition_input_interpretation_before(
        &self,
        id: String,
        transition: Transition,
        origin: String,
        capabilities: Vec<String>,
        deadline: Instant,
    ) -> Result<(Plan, bool)> {
        self.transition_input_interpretation_observed(
            id,
            transition,
            origin,
            capabilities,
            deadline,
            Arc::new(WriteFence::default()),
        )
        .await
    }

    async fn transition_input_interpretation_observed(
        &self,
        id: String,
        transition: Transition,
        origin: String,
        capabilities: Vec<String>,
        deadline: Instant,
        fence: Arc<WriteFence>,
    ) -> Result<(Plan, bool)> {
        let _observation = Observation(fence.clone());
        ensure!(
            !matches!(
                &transition,
                Transition::Recover { .. } | Transition::Interrupt
            ),
            "Origin interpretation commands only claim or promote"
        );
        ensure!(
            Instant::now() < deadline,
            "Interpretation checkpoint deadline elapsed before admission"
        );
        let slot = self
            .store
            .interpretation_transitions
            .slots
            .clone()
            .try_acquire_owned()
            .context("Interpretation checkpoint capacity unavailable; no queued retry")?;
        let (reply, receiver) = oneshot::channel();
        let engine = self.clone();
        let end = deadline.into_std();
        let native_fence = fence.clone();
        self.store
            .interpretation_transitions
            .submit(Box::new(move || {
                let current = || !reply.is_closed() && std::time::Instant::now() < end;
                let result = if current() {
                    #[cfg(test)]
                    engine
                        .store
                        .interpretation_transitions
                        .started
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        engine.transition_input_interpretation_fenced(
                            &id,
                            transition,
                            Some(origin.as_str()),
                            &capabilities,
                            &current,
                            &|| native_fence.enter(),
                        )
                    }))
                    .unwrap_or_else(|_| {
                        Err(anyhow::anyhow!("Interpretation checkpoint worker failed"))
                    })
                } else {
                    Err(anyhow::anyhow!(
                        "Interpretation checkpoint abandoned before storage"
                    ))
                };
                // An entered write may finish after observation. It keeps its
                // actual slot and exact journal until that native operation ends.
                drop(engine);
                drop(slot);
                let _ = reply.send(result);
            }))?;
        let observed = tokio::time::timeout_at(deadline, receiver).await;
        let entered = fence.close();
        let result = observed
            .context("Interpretation checkpoint observation elapsed")
            .and_then(|reply| reply.context("Interpretation checkpoint worker unavailable"))
            .and_then(|result| result);
        match result {
            Ok(outcome) if Instant::now() < deadline => Ok(outcome),
            _ if entered => Err(InterpretationUnconfirmed.into()),
            Err(error) => Err(error),
            Ok(_) => Err(anyhow::anyhow!(
                "Interpretation checkpoint observed late before any write"
            )),
        }
    }
}

#[cfg(test)]
#[path = "job_interpretation_transitions_tests.rs"]
mod tests;
