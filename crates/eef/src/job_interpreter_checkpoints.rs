//! Interpreter result-application and retained-result recovery checkpoints on a
//! dedicated native journal queue. Async workers never wait for this storage.
use super::input_admissions::{Observation, WriteFence};
use crate::task::TaskEngine;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;
use tokio::{sync::oneshot, time::Instant};

/// An entered checkpoint write may have committed after observation ended.
#[derive(Debug)]
pub(crate) struct InterpreterCheckpointUnconfirmed;
impl std::fmt::Display for InterpreterCheckpointUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Interpreter checkpoint unconfirmed; inspect the request and its interpreter attempt before another command")
    }
}
impl std::error::Error for InterpreterCheckpointUnconfirmed {}

impl TaskEngine {
    /// Run `work` on a native slot with one observation bound. `work` receives
    /// `before_write`, which it must call inside its final write gate: before
    /// write entry, abandonment or the deadline refuses the write. After entry
    /// a lost observation is unconfirmed, the slot stays owned until the native
    /// write ends, and everything `work` owns is dropped on that worker.
    pub(crate) async fn interpreter_checkpoint_before<T: Send + 'static>(
        &self,
        deadline: Instant,
        work: impl FnOnce(&TaskEngine, &dyn Fn() -> Result<()>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let fence = Arc::new(WriteFence::default());
        let _observation = Observation(fence.clone());
        ensure!(
            Instant::now() < deadline,
            "Interpreter checkpoint deadline elapsed before admission"
        );
        let slot = self
            .store
            .interpreter_checkpoints
            .slots
            .clone()
            .try_acquire_owned()
            .context("Interpreter checkpoint capacity unavailable; no queued retry")?;
        let (reply, receiver) = oneshot::channel();
        let engine = self.clone();
        let end = deadline.into_std();
        let native_fence = fence.clone();
        self.store
            .interpreter_checkpoints
            .submit(Box::new(move || {
                let current = || !reply.is_closed() && std::time::Instant::now() < end;
                let result = if current() {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        work(&engine, &|| {
                            ensure!(current(), "Interpreter checkpoint abandoned before storage");
                            native_fence.enter()
                        })
                    }))
                    .unwrap_or_else(|_| {
                        Err(anyhow::anyhow!("Interpreter checkpoint worker failed"))
                    })
                } else {
                    Err(anyhow::anyhow!(
                        "Interpreter checkpoint abandoned before storage"
                    ))
                };
                drop(reply.send(result));
                drop(engine);
                drop(slot);
            }))?;
        let observed = tokio::time::timeout_at(deadline, receiver).await;
        let entered = fence.close();
        match observed
            .context("Interpreter checkpoint observation elapsed")
            .and_then(|reply| reply.context("Interpreter checkpoint worker unavailable"))
            .and_then(|result| result)
        {
            Ok(saved) => Ok(saved),
            Err(_) if entered => Err(InterpreterCheckpointUnconfirmed.into()),
            Err(error) => Err(error),
        }
    }
}
