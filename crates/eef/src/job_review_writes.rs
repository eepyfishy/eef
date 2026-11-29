//! Origin-owned draft persistence only; no planning, approval or execution.
use crate::task::TaskEngine;
use anyhow::{Context, Result, bail, ensure};
use eefn::context::RequestContext;
use serde_json::Value;
use tokio::{sync::oneshot, time::Instant};

enum Mutation {
    Open,
    Answer,
    Revise,
    Resolve,
}
impl Mutation {
    fn parse(kind: &str) -> Result<Self> {
        Ok(match kind {
            "requests.open" => Self::Open,
            "requests.draft_answer" => Self::Answer,
            "requests.draft_revise" => Self::Revise,
            "requests.draft_resolve" => Self::Resolve,
            _ => bail!("Review writer cannot inspect, plan, approve or execute work"),
        })
    }
    fn kind(&self) -> &'static str {
        match self {
            Self::Open => "requests.open",
            Self::Answer => "requests.draft_answer",
            Self::Revise => "requests.draft_revise",
            Self::Resolve => "requests.draft_resolve",
        }
    }
}

impl TaskEngine {
    pub(crate) async fn mutate_request_draft_before(
        &self,
        kind: &str,
        payload: Value,
        context: RequestContext,
        capabilities: Vec<String>,
        deadline: Instant,
    ) -> Result<Value> {
        let mutation = Mutation::parse(kind)?;
        eefn::job_commands::validate_operation_id(context.request_id())?;
        ensure!(
            payload.is_object()
                && payload.get("operation").is_none()
                && serde_json::to_vec(&payload)?.len() <= 64 * 1024,
            "Invalid review write payload"
        );
        ensure!(
            Instant::now() < deadline,
            "Review write deadline elapsed before admission"
        );
        let slot = self
            .store
            .review_writes
            .slots
            .clone()
            .try_acquire_owned()
            .context("Review write capacity unavailable; no queued retry")?;
        let (reply, receiver) = oneshot::channel();
        let engine = self.clone();
        let end = deadline.into_std();
        self.store.review_writes.submit(Box::new(move || {
            let current = || !reply.is_closed() && std::time::Instant::now() < end;
            let outcome = if current() {
                #[cfg(test)]
                engine
                    .store
                    .review_writes
                    .started
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match mutation {
                    Mutation::Open => crate::request_drafts::open_current(
                        &engine,
                        payload,
                        &context,
                        &capabilities,
                        Some(&current),
                    ),
                    _ => crate::request_drafts::command_current(
                        &engine,
                        mutation.kind(),
                        payload,
                        &context,
                        &capabilities,
                        &|| engine.review_write_current(&current),
                    ),
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Review write worker failed")))
            } else {
                Err(anyhow::anyhow!("Review write abandoned before storage"))
            };
            // An entered write may finish after its caller stops observing.
            // Keep its actual slot and exact journal until native work ends.
            drop(engine);
            drop(slot);
            let _ = reply.send(outcome);
        }))?;
        let result = tokio::time::timeout_at(deadline, receiver).await
            .context("Review write deadline elapsed. Inspect the original review or jobs.find before another command")?
            .context("Review write worker unavailable. Inspect the original review or jobs.find before another command")?;
        ensure!(
            Instant::now() < deadline,
            "Review write observed after deadline; inspect the original receipt"
        );
        result
    }
}

#[cfg(test)]
#[path = "job_review_writes_tests.rs"]
mod tests;
