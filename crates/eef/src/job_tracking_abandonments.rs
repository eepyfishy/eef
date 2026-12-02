//! Explicit reviewed-tracking writes (abandonment and retained-completion
//! recovery) on their own native journal slots.
//! Async workers never wait for this journal storage or for active admission.
use super::input_admissions::{Observation, WriteFence};
use super::{super::JobStore, Queue};
use crate::task::{Plan, TaskEngine};
use anyhow::{Context, Result, ensure};
use std::sync::Arc;
use tokio::{sync::oneshot, time::Instant};

/// The abandonment write was entered but its outcome was not observed. The
/// tracking may or may not be closed; inspect the request before another command.
#[derive(Debug, Default)]
pub(crate) struct AbandonmentUnconfirmed;
impl std::fmt::Display for AbandonmentUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("abandonment unconfirmed after its journal write began")
    }
}
impl std::error::Error for AbandonmentUnconfirmed {}

/// The recovery write was entered but its outcome was not observed. The
/// reconciliation may or may not be saved; inspect the request before another
/// command.
#[derive(Debug, Default)]
pub(crate) struct RecoveryUnconfirmed;
impl std::fmt::Display for RecoveryUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("recovery unconfirmed after its journal write began")
    }
}
impl std::error::Error for RecoveryUnconfirmed {}

type Fence<'a> = &'a dyn Fn() -> Result<()>;

impl TaskEngine {
    pub(crate) async fn abandon_reviewed_before(
        &self,
        command: eefn::request_abandon::AbandonCommand,
        origin: Option<String>,
        deadline: Instant,
    ) -> Result<(Plan, bool)> {
        command.validate()?;
        self.tracking_write_before::<_, AbandonmentUnconfirmed>(
            "Abandonment",
            |store| &store.tracking_abandonments,
            deadline,
            move |engine, current, before_write| {
                let origin = origin.as_deref();
                engine.abandon_reviewed_fenced(&command, origin, current, before_write)
            },
        )
        .await
    }

    pub(crate) async fn recover_reviewed_before(
        &self,
        command: eefn::request_recovery::RecoverCommand,
        origin: Option<String>,
        evidence: eefn::request_result::RetainedResult,
        deadline: Instant,
    ) -> Result<(Plan, bool)> {
        command.validate()?;
        self.tracking_write_before::<_, RecoveryUnconfirmed>(
            "Recovery",
            |store| &store.tracking_recoveries,
            deadline,
            move |engine, current, before_write| {
                let origin = origin.as_deref();
                engine.recover_reviewed_fenced(&command, origin, &evidence, current, before_write)
            },
        )
        .await
    }

    /// One bounded observation of a native tracking write. Before write entry,
    /// a lost observation or the deadline prevents the write. After entry, a
    /// lost observation is `M`, keeping the native error; the slot stays owned
    /// until the native operation ends.
    async fn tracking_write_before<T, M>(
        &self,
        label: &'static str,
        queue: fn(&JobStore) -> &Queue,
        deadline: Instant,
        write: impl FnOnce(&TaskEngine, Fence<'_>, Fence<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T>
    where
        T: Send + 'static,
        M: std::error::Error + Default + Send + Sync + 'static,
    {
        let fence = Arc::new(WriteFence::default());
        let _observation = Observation(fence.clone());
        ensure!(
            Instant::now() < deadline,
            "{label} deadline elapsed before admission"
        );
        let slot = queue(&self.store)
            .slots
            .clone()
            .try_acquire_owned()
            .with_context(|| format!("{label} capacity unavailable; no queued retry"))?;
        let (reply, receiver) = oneshot::channel();
        let engine = self.clone();
        let end = deadline.into_std();
        let native_fence = fence.clone();
        queue(&self.store).submit(Box::new(move || {
            let current = || !reply.is_closed() && std::time::Instant::now() < end;
            let result = if current() {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    write(
                        &engine,
                        &|| {
                            ensure!(current(), "{label} observation ended before storage");
                            Ok(())
                        },
                        &|| {
                            native_fence.enter().with_context(|| {
                                format!("{label} observation closed before storage")
                            })
                        },
                    )
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("{label} worker failed")))
            } else {
                Err(anyhow::anyhow!("{label} observation ended before storage"))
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
            .with_context(|| format!("{label} observation elapsed"))
            .and_then(|reply| reply.with_context(|| format!("{label} worker unavailable")))
            .and_then(|result| result)
        {
            Ok(written) => Ok(written),
            Err(error) if entered => {
                let unconfirmed = anyhow::Error::new(M::default());
                Err(unconfirmed.context(format!(
                    "{label} unconfirmed after its journal write began ({error:#}); inspect the request before another command"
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
    pub(crate) fn tracking_recoveries_available(&self) -> usize {
        self.tracking_recoveries.slots.available_permits()
    }
}
