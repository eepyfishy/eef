//! Explicit reviewed-tracking writes (abandonment and retained-completion
//! recovery) on their own native journal slots.
//! Async workers never wait for this journal storage or for active admission.
use super::input_admissions::{Observation, WriteFence};
use super::{super::JobStore, Queue};
use crate::task::{Plan, TaskEngine};
use anyhow::{Context, Result};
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

/// A native write was not observed before write entry (deadline, capacity or
/// a lost observation). Nothing was written; the same write may be retried.
#[derive(Debug)]
pub(crate) struct WriteUnobserved;
impl std::fmt::Display for WriteUnobserved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("native write not observed before entry; nothing was written")
    }
}
impl std::error::Error for WriteUnobserved {}
fn unobserved(message: String) -> anyhow::Error {
    anyhow::Error::new(WriteUnobserved).context(message)
}

/// A driver checkpoint (stop settlement or grant issuance) was entered but its
/// outcome was not observed. Nothing is dispatched; inspect the request.
#[derive(Debug, Default)]
pub(crate) struct DriverCheckpointUnconfirmed;
impl std::fmt::Display for DriverCheckpointUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("driver checkpoint unconfirmed after its journal write began")
    }
}
impl std::error::Error for DriverCheckpointUnconfirmed {}

/// An occurrence reservation or archive was entered but its outcome was not
/// observed. It may or may not be saved; inspect the exact receipt before
/// another command, never replace or retry it automatically.
#[derive(Debug, Default)]
pub(crate) struct OccurrenceUnconfirmed;
impl std::fmt::Display for OccurrenceUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("occurrence checkpoint unconfirmed after its journal write began")
    }
}
impl std::error::Error for OccurrenceUnconfirmed {}

/// An interpreter delivery intent was entered but its outcome was not
/// observed. Nothing is sent; the continuation is retired.
#[derive(Debug, Default)]
pub(crate) struct InterpreterDeliveryUnconfirmed;
impl std::fmt::Display for InterpreterDeliveryUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("interpreter delivery intent unconfirmed after its journal write began")
    }
}
impl std::error::Error for InterpreterDeliveryUnconfirmed {}

/// A scheduled trigger checkpoint was entered but its outcome was not
/// observed. Inspect the schedule and its exact trigger; nothing is retried.
#[derive(Debug, Default)]
pub(crate) struct TriggerCheckpointUnconfirmed;
impl std::fmt::Display for TriggerCheckpointUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("trigger checkpoint unconfirmed after its journal write began")
    }
}
impl std::error::Error for TriggerCheckpointUnconfirmed {}

/// An interpreter reservation was entered but its outcome was not observed.
/// Nothing is sent. A reservation that its native job sees saved after its
/// caller stopped observing is marked not sent there; otherwise the exchange
/// marks it not sent on a blocking worker after this error. If both miss it
/// (a failed cleanup, or the exchange cancelled just as the reply arrives), the
/// journal marks it not sent when it is next opened.
#[derive(Debug, Default)]
pub(crate) struct InterpreterReservationUnconfirmed;
impl std::fmt::Display for InterpreterReservationUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("interpreter reservation unconfirmed after its journal write began")
    }
}
impl std::error::Error for InterpreterReservationUnconfirmed {}

/// An automation policy approval or revocation was entered but its outcome
/// was not observed. Inspect the exact receipt before another command.
#[derive(Debug, Default)]
pub(crate) struct PolicyUnconfirmed;
impl std::fmt::Display for PolicyUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("policy checkpoint unconfirmed after its journal write began")
    }
}
impl std::error::Error for PolicyUnconfirmed {}

/// A native write that had begun was observed to fail before its transaction
/// committed, so it was rolled back: nothing was written. Its observed error
/// is reported as that refusal, not as unconfirmed, with its own message.
#[derive(Debug)]
pub(crate) struct WriteRolledBack(anyhow::Error);
impl std::fmt::Display for WriteRolledBack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.0)
    }
}
impl std::error::Error for WriteRolledBack {}
/// Marks an error raised before a journal transaction committed.
pub(crate) fn rolled_back(error: impl Into<anyhow::Error>) -> anyhow::Error {
    anyhow::Error::new(WriteRolledBack(error.into()))
}

type Fence<'a> = &'a dyn Fn() -> Result<()>;
pub(crate) type NativeWrite<T> =
    Box<dyn FnOnce(&TaskEngine, Fence<'_>, Fence<'_>) -> Result<T> + Send + 'static>;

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
            "the request",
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
            "the request",
            |store| &store.tracking_recoveries,
            deadline,
            move |engine, current, before_write| {
                let origin = origin.as_deref();
                engine.recover_reviewed_fenced(&command, origin, &evidence, current, before_write)
            },
        )
        .await
    }

    /// An occurrence reservation or archive on its own native slots, never on an
    /// async worker. Attempts unobserved before write entry wrote nothing and are
    /// retried until the coordinator stops; a check that fails inside the
    /// transaction is rolled back and stays a plain refusal; only a lost
    /// observation of the commit is [`OccurrenceUnconfirmed`].
    pub(crate) async fn occurrence_checkpoint_before(
        &self,
        command: eefn::automation_occurrence::OccurrenceCommand,
        runtime: String,
        issuer: Option<String>,
    ) -> Result<serde_json::Value> {
        command.validate()?;
        self.owner_checkpoint_retrying::<_, OccurrenceUnconfirmed>(
            "Occurrence checkpoint",
            // These commands have exact receipts, not requests.
            "the exact receipt",
            |store| &store.occurrence_checkpoints,
            "Coordinator is stopping; occurrence checkpoint abandoned before storage",
            None,
            || {
                let (command, runtime, issuer) = (command.clone(), runtime.clone(), issuer.clone());
                Box::new(
                    move |engine: &TaskEngine,
                          current: &dyn Fn() -> Result<()>,
                          before_write: &dyn Fn() -> Result<()>| {
                        current()?;
                        engine.occurrence_write_fenced(
                            command,
                            &runtime,
                            issuer.as_deref(),
                            current,
                            before_write,
                        )
                    },
                )
            },
        )
        .await
    }

    /// An automation policy approval or revocation, on its own native slots
    /// with the same retry and outcome rules as [`Self::occurrence_checkpoint_before`].
    /// Every check runs with the journal held before the single write; only a
    /// lost observation after that write began is [`PolicyUnconfirmed`].
    pub(crate) async fn policy_checkpoint_before(
        &self,
        command: eefn::automation_policy::PolicyCommand,
        candidate: Option<eefn::automation_policy::Authorization>,
        runtime: String,
    ) -> Result<serde_json::Value> {
        command.validate()?;
        self.owner_checkpoint_retrying::<_, PolicyUnconfirmed>(
            "Policy checkpoint",
            "the exact receipt",
            |store| &store.automation_policy_checkpoints,
            "Coordinator is stopping; policy checkpoint abandoned before storage",
            None,
            || {
                let (command, candidate, runtime) =
                    (command.clone(), candidate.clone(), runtime.clone());
                Box::new(
                    move |engine: &TaskEngine,
                          current: &dyn Fn() -> Result<()>,
                          before_write: &dyn Fn() -> Result<()>| {
                        current()?;
                        let approve = matches!(
                            command,
                            eefn::automation_policy::PolicyCommand::Approve { .. }
                        );
                        let stopping = engine.shutdown_receiver();
                        // Like a new grant, a new approval is not written once
                        // the coordinator stops; a revocation still is.
                        let admitted = || -> Result<()> {
                            if approve && *stopping.borrow() {
                                anyhow::bail!("Coordinator is stopping; no new policy approval");
                            }
                            before_write()
                        };
                        engine.store.automation_policy_checkpoint_fenced(
                            command,
                            candidate,
                            &runtime,
                            eefn::protocol::now_ms,
                            current,
                            &admitted,
                        )
                    },
                )
            },
        )
        .await
    }

    /// An interpreter delivery intent on its own native slots, with the same
    /// retry and outcome rules as [`Self::occurrence_checkpoint_before`],
    /// never past the original interpreter deadline `until`.
    pub(crate) async fn interpreter_delivery_before<T: Send + 'static>(
        &self,
        until: Instant,
        attempt: impl Fn() -> NativeWrite<T>,
    ) -> Result<T> {
        self.owner_checkpoint_retrying::<_, InterpreterDeliveryUnconfirmed>(
            "Interpreter delivery intent",
            "the request and its interpreter attempt",
            |store| &store.interpreter_deliveries,
            "Coordinator is stopping; interpreter delivery intent abandoned before storage",
            Some((
                until,
                "Original interpreter deadline reached before the delivery intent was observed; nothing was sent",
            )),
            attempt,
        )
        .await
    }

    /// A scheduled trigger checkpoint (launch start, refusal or interruption)
    /// on its own native slots, with the same retry and outcome rules as the
    /// interpreter reservation, ended by coordinator shutdown or `until`.
    pub(crate) async fn trigger_checkpoint_before<T: Send + 'static>(
        &self,
        label: &'static str,
        until: Option<(Instant, &'static str)>,
        attempt: impl Fn() -> NativeWrite<T>,
    ) -> Result<T> {
        self.owner_checkpoint_retrying::<_, TriggerCheckpointUnconfirmed>(
            label,
            "the schedule and its exact trigger",
            |store| &store.trigger_checkpoints,
            "Coordinator is stopping; trigger checkpoint abandoned before storage",
            until,
            attempt,
        )
        .await
    }

    /// A failed launch's refusal or interruption record, on slots of its own
    /// so launch starts waiting on a busy journal cannot starve it; otherwise
    /// as [`Self::trigger_checkpoint_before`].
    pub(crate) async fn trigger_failure_record_before<T: Send + 'static>(
        &self,
        label: &'static str,
        until: Option<(Instant, &'static str)>,
        attempt: impl Fn() -> NativeWrite<T>,
    ) -> Result<T> {
        self.owner_checkpoint_retrying::<_, TriggerCheckpointUnconfirmed>(
            label,
            "the schedule and its exact trigger",
            |store| &store.trigger_failures,
            "Coordinator is stopping; trigger failure record abandoned before storage",
            until,
            attempt,
        )
        .await
    }

    /// An interpreter reservation on its own native slots, with the delivery
    /// intent's outcome rules. Unlike the delivery intent, which has the
    /// original deadline, it has no overall end: like the synchronous call it
    /// replaces, a busy journal is waited for, retried until the coordinator
    /// stops, and an attempt already submitted is awaited to its own 15-second
    /// bound. The exchange keeps its claim and capacity while it waits.
    pub(crate) async fn interpreter_reservation_before<T: Send + 'static>(
        &self,
        attempt: impl Fn() -> NativeWrite<T>,
    ) -> Result<T> {
        self.owner_checkpoint_retrying::<_, InterpreterReservationUnconfirmed>(
            "Interpreter reservation",
            "the request and its interpreter attempt",
            |store| &store.interpreter_reservations,
            "Coordinator is stopping; interpreter reservation abandoned before storage",
            None,
            attempt,
        )
        .await
    }

    /// Owner automation and interpreter delivery checkpoints wait their turn
    /// like the synchronous calls they replace: an attempt not observed before
    /// its write began (or refused as busy before any check) wrote nothing and
    /// is retried with backoff until the coordinator stops or the optional end
    /// `until` is reached. Each attempt is bounded by that end and awaited to
    /// its own bounded end.
    async fn owner_checkpoint_retrying<T, M>(
        &self,
        label: &'static str,
        inspect: &'static str,
        queue: fn(&JobStore) -> &Queue,
        stopping: &'static str,
        until: Option<(Instant, &'static str)>,
        attempt: impl Fn() -> NativeWrite<T>,
    ) -> Result<T>
    where
        T: Send + 'static,
        M: std::error::Error + Default + Send + Sync + 'static,
    {
        let mut stop = self.shutdown_receiver();
        let mut backoff = std::time::Duration::from_millis(20);
        // An overall end, if any, bounds each attempt's own deadline, so every
        // attempt is still awaited to its bounded end and classified.
        let end = until.map(|(end, _)| end);
        loop {
            let bound = Instant::now() + std::time::Duration::from_secs(15);
            let outcome = self
                .tracking_write_before::<_, M>(
                    label,
                    inspect,
                    queue,
                    // Covers the wait for the journal and the write itself.
                    end.map_or(bound, |end| end.min(bound)),
                    attempt(),
                )
                .await;
            match outcome {
                Err(error)
                    if error.downcast_ref::<WriteUnobserved>().is_some()
                        || error.downcast_ref::<crate::task::AdmissionBusy>().is_some() => {}
                other => return other,
            }
            if *stop.borrow() {
                anyhow::bail!(stopping);
            }
            let mut pause = backoff;
            if let Some((end, ended)) = until {
                let now = Instant::now();
                if now >= end {
                    anyhow::bail!(ended);
                }
                pause = pause.min(end - now);
            }
            tokio::select! {
                biased;
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        anyhow::bail!(stopping)
                    }
                }
                _ = tokio::time::sleep(pause) => {}
            }
            backoff = (backoff * 2).min(std::time::Duration::from_secs(1));
        }
    }

    /// A reviewed execution driver's checkpoint (stop settlement or grant
    /// issuance) on its own native slots. Each attempt is one bounded native
    /// write; only an attempt unobserved before write entry is retried, with
    /// backoff, and coordinator shutdown ends the wait. After entry, a lost
    /// observation is [`DriverCheckpointUnconfirmed`] and nothing is dispatched.
    pub(crate) async fn driver_checkpoint<F>(
        &self,
        id: &str,
        event: &'static str,
        fence: Option<(String, String)>,
        edit: F,
        stop: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<Plan>
    where
        F: Fn(&mut Plan) -> Result<bool> + Clone + Send + 'static,
    {
        // Each attempt is awaited to its own bounded end, never dropped once it
        // may have entered; shutdown is checked between attempts. New grants are
        // not attempted once shutdown has begun; a stop settlement still is.
        let grant = fence.is_some();
        let mut backoff = std::time::Duration::from_millis(50);
        loop {
            if grant && *stop.borrow() {
                anyhow::bail!(
                    "Coordinator is stopping; driver checkpoint abandoned before storage"
                );
            }
            let (id, edit, fence) = (id.to_owned(), edit.clone(), fence.clone());
            #[cfg(test)]
            let injected = self
                .store
                .driver_checkpoints
                .injected_unobserved
                .fetch_update(
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                    |n| n.checked_sub(1),
                )
                .is_ok();
            #[cfg(not(test))]
            let injected = false;
            let outcome = if injected {
                Err(unobserved(
                    "Driver checkpoint unobserved (test seam)".into(),
                ))
            } else {
                self.tracking_write_before::<_, DriverCheckpointUnconfirmed>(
                    "Driver checkpoint",
                    "the request",
                    |store| &store.driver_checkpoints,
                    Instant::now() + std::time::Duration::from_secs(5),
                    move |engine, current, before_write| {
                        let fence = fence.as_ref().map(|(r, i)| (r.as_str(), i.as_str()));
                        engine.driver_checkpoint_fenced(
                            &id,
                            event,
                            fence,
                            edit,
                            current,
                            before_write,
                        )
                    },
                )
                .await
            };
            match outcome {
                Err(error)
                    if error.downcast_ref::<WriteUnobserved>().is_some()
                        || error.downcast_ref::<crate::task::AdmissionBusy>().is_some() =>
                {
                    #[cfg(test)]
                    self.store
                        .driver_checkpoints
                        .unobserved_retries
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                other => return other,
            }
            if *stop.borrow() {
                anyhow::bail!(
                    "Coordinator is stopping; driver checkpoint abandoned before storage"
                );
            }
            tokio::select! {
                biased;
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        anyhow::bail!("Coordinator is stopping; driver checkpoint abandoned before storage")
                    }
                }
                _ = tokio::time::sleep(backoff) => {}
            }
            backoff = (backoff * 2).min(std::time::Duration::from_secs(1));
        }
    }

    /// One bounded observation of a native tracking write. Before write entry,
    /// a lost observation or the deadline prevents the write. After entry, a
    /// lost observation is `M`, keeping the native error; the slot stays owned
    /// until the native operation ends.
    async fn tracking_write_before<T, M>(
        &self,
        label: &'static str,
        inspect: &'static str,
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
        if Instant::now() >= deadline {
            return Err(unobserved(format!(
                "{label} deadline elapsed before admission"
            )));
        }
        let slot = queue(&self.store)
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| unobserved(format!("{label} capacity unavailable; no queued retry")))?;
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
                            if !current() {
                                let ended = format!("{label} observation ended before storage");
                                return Err(unobserved(ended));
                            }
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
                Err(unobserved(format!(
                    "{label} observation ended before storage"
                )))
            };
            // Cancellation ends observation, not a native operation already
            // entered. Keep the real slot and journal until it ends.
            drop(engine);
            drop(slot);
            let _ = reply.send(result);
        }))?;
        let observed = tokio::time::timeout_at(deadline, receiver).await;
        let entered = fence.close();
        let observed = match observed {
            Ok(reply) => reply.with_context(|| format!("{label} worker unavailable")),
            Err(_) => Err(unobserved(format!("{label} observation elapsed"))),
        };
        match observed.and_then(|result| result) {
            Ok(written) => Ok(written),
            // Observed and rolled back before commit: a definite refusal.
            Err(error) if entered && error.downcast_ref::<WriteRolledBack>().is_none() => {
                let unconfirmed = anyhow::Error::new(M::default());
                Err(unconfirmed.context(format!(
                    "{label} unconfirmed after its journal write began ({error:#}); inspect {inspect} before another command"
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
    pub(crate) fn trigger_checkpoints_available(&self) -> usize {
        self.trigger_checkpoints.slots.available_permits()
    }
    pub(crate) fn trigger_failures_available(&self) -> usize {
        self.trigger_failures.slots.available_permits()
    }
    pub(crate) fn occurrence_checkpoints_available(&self) -> usize {
        self.occurrence_checkpoints.slots.available_permits()
    }
    pub(crate) fn interpreter_reservations_available(&self) -> usize {
        self.interpreter_reservations.slots.available_permits()
    }
    pub(crate) fn interpreter_deliveries_available(&self) -> usize {
        self.interpreter_deliveries.slots.available_permits()
    }
    pub(crate) fn automation_policy_checkpoints_available(&self) -> usize {
        self.automation_policy_checkpoints.slots.available_permits()
    }
    pub(crate) fn driver_checkpoints_available(&self) -> usize {
        self.driver_checkpoints.slots.available_permits()
    }
    pub(crate) fn inject_driver_checkpoint_unobserved(&self, attempts: usize) {
        self.driver_checkpoints
            .injected_unobserved
            .store(attempts, std::sync::atomic::Ordering::SeqCst);
    }
    pub(crate) fn driver_checkpoint_retries(&self) -> usize {
        self.driver_checkpoints
            .unobserved_retries
            .load(std::sync::atomic::Ordering::SeqCst)
    }
}
