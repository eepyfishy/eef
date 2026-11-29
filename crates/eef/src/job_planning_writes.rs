//! Planning and approval checkpoints only. No issuer, grant or dispatch is owned
//! by this bounded native worker; callers prepare exact metadata beforehand.
use crate::task::{Plan, TaskEngine};
use anyhow::{Context, Result, ensure};
use tokio::{sync::oneshot, time::Instant};

impl TaskEngine {
    pub(crate) async fn planning_checkpoint_before(
        &self,
        id: String,
        event: &'static str,
        deadline: Instant,
        edit: impl FnOnce(&mut Plan) -> Result<bool> + Send + 'static,
    ) -> Result<(Plan, bool)> {
        eefn::request_drafts::validate_id(&id)?;
        ensure!(
            Instant::now() < deadline,
            "Planning deadline elapsed before admission"
        );
        let slot = self
            .store
            .planning_writes
            .slots
            .clone()
            .try_acquire_owned()
            .context("Planning checkpoint capacity unavailable; no queued retry")?;
        let (reply, receiver) = oneshot::channel();
        let engine = self.clone();
        let end = deadline.into_std();
        self.store.planning_writes.submit(Box::new(move || {
            let current = || !reply.is_closed() && std::time::Instant::now() < end;
            let result = if current() {
                #[cfg(test)]
                engine
                    .store
                    .planning_writes
                    .started
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut changed = false;
                    let plan = engine.store.edit_current(
                        &id,
                        event,
                        || engine.review_write_current(&current),
                        |plan| {
                            changed = edit(plan)?;
                            Ok(changed)
                        },
                    )?;
                    Ok((plan, !changed))
                }))
                .unwrap_or_else(|_| {
                    Err(anyhow::anyhow!(
                        "Planning checkpoint worker failed; inspect the original receipt"
                    ))
                })
            } else {
                Err(anyhow::anyhow!(
                    "Planning checkpoint abandoned before storage"
                ))
            };
            // A write already entered into SQLite can finish late. Its actual
            // slot and original journal remain owned until native work ends.
            drop(engine);
            drop(slot);
            let _ = reply.send(result);
        }))?;
        let result = tokio::time::timeout_at(deadline, receiver).await
            .context("Planning checkpoint unconfirmed; inspect the original receipt before another command")?
            .context("Planning checkpoint worker unavailable; inspect the original receipt before another command")?;
        ensure!(
            Instant::now() < deadline,
            "Planning checkpoint observed late; inspect the original receipt before another command"
        );
        result
    }
}

#[cfg(test)]
#[path = "job_planning_writes_tests.rs"]
mod tests;
