//! Owner interpreter-policy commands on a dedicated native journal queue.
//! No provider, model, grant, lease, delegation or allowance lives here.
use super::input_admissions::{Observation, WriteFence};
use crate::jobs::JobStore;
use anyhow::{Context, Result, ensure};
use eefn::interpreter_policy::Command;
use serde_json::Value;
use std::sync::Arc;
use tokio::{sync::oneshot, time::Instant};

/// An entered policy write may have committed after its observer disappeared.
#[derive(Debug)]
pub(crate) struct OwnerPolicyUnconfirmed;
impl std::fmt::Display for OwnerPolicyUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Interpreter policy command unconfirmed; inspect the original operation receipt before another command")
    }
}
impl std::error::Error for OwnerPolicyUnconfirmed {}

/// What a fresh approval needs beyond the journal. Saved settings are read
/// under the configuration edit fence, which is released before any journal
/// wait; the insert then requires that no saved-settings write began since.
#[derive(Clone)]
pub(crate) struct OwnerPolicyAuthority {
    pub(crate) runtime: String,
    pub(crate) config: crate::config::Config,
    pub(crate) applied: eefn::authentication::AuthenticationPolicy,
    pub(crate) changes: tokio::sync::watch::Sender<u64>,
}

impl JobStore {
    /// One owner command: approval receipt lookup, saved authentication for a
    /// fresh approval only, then the journal command. Inspection, revocation and
    /// receipt reuse need no current issuer and never repair or renew authority.
    pub(crate) fn owner_interpreter_policy_command(
        &self,
        command: Command,
        authority: &OwnerPolicyAuthority,
        current: &dyn Fn() -> bool,
        enter: &dyn Fn() -> Result<()>,
    ) -> Result<Value> {
        command.validate()?;
        let new_approval = match &command {
            Command::Approve { operation_id, .. } => self
                .interpreter_policy_receipt_current(operation_id, current)?
                .is_none(),
            _ => false,
        };
        ensure!(
            current(),
            "Interpreter policy command abandoned before storage"
        );
        let value = if new_approval {
            let (saved, generation) = authority.config.saved_with_generation()?;
            let settings = eefn::authentication::AuthenticationPolicy::parse(
                saved.pointer("/node/authentication"),
            )?;
            let issuer = crate::interpreter_policy::current_issuer(&authority.applied, &settings)?;
            ensure!(
                current(),
                "Interpreter policy approval abandoned before storage"
            );
            self.interpreter_policy_command_with(
                command,
                &authority.runtime,
                issuer.as_deref(),
                eefn::protocol::now_ms(),
                current,
                &mut |write: &mut dyn FnMut() -> Result<()>| {
                    // Saved credential replacement cannot race an approval under
                    // the issuer read above: a save that began first refuses it.
                    authority.config.unchanged_since(generation, || {
                        ensure!(
                            current(),
                            "Interpreter policy approval abandoned before its write"
                        );
                        enter()?;
                        write()
                    })
                },
            )?
        } else {
            self.interpreter_policy_command_with(
                command,
                &authority.runtime,
                None,
                eefn::protocol::now_ms(),
                current,
                &mut |write: &mut dyn FnMut() -> Result<()>| {
                    ensure!(
                        current(),
                        "Interpreter policy command abandoned before its write"
                    );
                    enter()?;
                    write()
                },
            )?
        };
        // Committed changes wake policy observers even if the requester left.
        if value["changed"] == true {
            authority
                .changes
                .send_modify(|revision| *revision = revision.wrapping_add(1));
        }
        Ok(value)
    }

    pub(crate) async fn owner_interpreter_policy_before(
        self: &Arc<Self>,
        command: Command,
        authority: OwnerPolicyAuthority,
        deadline: Instant,
    ) -> Result<Value> {
        self.owner_interpreter_policy_fenced(
            command,
            authority,
            deadline,
            Arc::new(WriteFence::default()),
        )
        .await
    }

    async fn owner_interpreter_policy_fenced(
        self: &Arc<Self>,
        command: Command,
        authority: OwnerPolicyAuthority,
        deadline: Instant,
        fence: Arc<WriteFence>,
    ) -> Result<Value> {
        let _observation = Observation(fence.clone());
        command.validate()?;
        ensure!(
            Instant::now() < deadline,
            "Interpreter policy deadline elapsed before admission"
        );
        let slot = self
            .owner_policies
            .slots
            .clone()
            .try_acquire_owned()
            .context("Interpreter policy command capacity unavailable; no queued retry")?;
        let (reply, receiver) = oneshot::channel();
        let store = self.clone();
        let end = deadline.into_std();
        let native_fence = fence.clone();
        self.owner_policies.submit(Box::new(move || {
            let current = || !reply.is_closed() && std::time::Instant::now() < end;
            let result = if current() {
                #[cfg(test)]
                store
                    .owner_policies
                    .started
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    store.owner_interpreter_policy_command(command, &authority, &current, &|| {
                        native_fence.enter()
                    })
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Interpreter policy worker failed")))
            } else {
                Err(anyhow::anyhow!(
                    "Interpreter policy command abandoned before storage"
                ))
            };
            // An entered write may finish after observation. It keeps its actual
            // slot and exact journal until that native operation ends.
            drop(authority);
            drop(store);
            drop(slot);
            let _ = reply.send(result);
        }))?;
        let observed = tokio::time::timeout_at(deadline, receiver).await;
        let entered = fence.close();
        let result = observed
            .context("Interpreter policy observation elapsed")
            .and_then(|reply| reply.context("Interpreter policy worker unavailable"))
            .and_then(|result| result);
        match result {
            Ok(value) if Instant::now() < deadline => Ok(value),
            _ if entered => Err(OwnerPolicyUnconfirmed.into()),
            Err(error) => Err(error),
            Ok(_) => Err(anyhow::anyhow!(
                "Interpreter policy observed late before any write"
            )),
        }
    }
}

#[cfg(test)]
#[path = "job_owner_policies_tests.rs"]
mod tests;
