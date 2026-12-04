//! Admission-reserved historical checkpoints in the existing JobStore. Native
//! work holds metadata and journal ownership, never an issuer, lease or source.
use super::JobStore;
use anyhow::{Context, Result, ensure};
use eefn::workload_leases::definition::Definition;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

#[path = "job_workload_acks.rs"]
mod workload_acks;
#[path = "job_workload_completion.rs"]
mod workload_completion;
#[path = "job_workload_events.rs"]
mod workload_events;
#[path = "job_workload_stop.rs"]
mod workload_stop;
pub(crate) use workload_stop::StopCheckpoint;
#[path = "job_grant_stop.rs"]
mod grant_stop;
pub(crate) use grant_stop::GrantStopCheckpoint;
#[path = "job_history_controls.rs"]
mod history_controls;
#[path = "job_input_admissions.rs"]
mod input_admissions;
pub(crate) use input_admissions::InputAdmissionUnconfirmed;
#[path = "job_authoring.rs"]
mod authoring;
#[path = "job_planning_writes.rs"]
mod planning_writes;
pub(super) use authoring::AuthoringReads;
pub(crate) use authoring::AuthoringUnconfirmed;
#[path = "job_review_writes.rs"]
mod review_writes;
#[path = "job_stop_intent.rs"]
mod stop_intent;
#[path = "job_workload_issuance.rs"]
mod workload_issuance;
pub(crate) use workload_issuance::CommittedIssue;
#[path = "job_interpreter_retirement.rs"]
mod interpreter_retirement;
#[path = "job_owner_policies.rs"]
mod owner_policies;
pub(crate) use owner_policies::OwnerPolicyAuthority;
#[path = "job_interpretation_transitions.rs"]
mod interpretation_transitions;
pub(crate) use interpretation_transitions::InterpretationUnconfirmed;
#[path = "job_finite_admissions.rs"]
mod finite_admissions;
#[path = "job_tracking_abandonments.rs"]
mod tracking_abandonments;
#[cfg(test)]
pub(crate) use tracking_abandonments::WriteRolledBack;
pub(crate) use tracking_abandonments::{
    AbandonmentUnconfirmed, DriverCheckpointUnconfirmed, InterpreterReservationUnconfirmed,
    RecoveryUnconfirmed, rolled_back,
};
#[path = "job_interpreter_checkpoints.rs"]
mod interpreter_checkpoints;

const MAX_FINALIZATIONS: usize = 64;
type Job = Box<dyn FnOnce() + Send + 'static>;

pub(crate) struct Slot {
    _permit: OwnedSemaphorePermit,
    owner: Arc<Semaphore>,
}
pub(super) struct Queue {
    sender: Mutex<Option<mpsc::SyncSender<Job>>>,
    slots: Arc<Semaphore>,
    capacity: usize,
    failed: AtomicBool,
    #[cfg(test)]
    pending: Arc<PendingState>,
    #[cfg(test)]
    started: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    issuance_started: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    event_entered: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    stop_entered: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    grant_stop_entered: std::sync::atomic::AtomicUsize,
    /// Test seam: the next N driver checkpoint attempts end unobserved before
    /// write entry, exercising the caller's retry without a real stall.
    #[cfg(test)]
    injected_unobserved: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    unobserved_retries: std::sync::atomic::AtomicUsize,
}
impl std::fmt::Debug for Queue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkloadCheckpointQueue")
            .field("capacity", &self.capacity)
            .finish_non_exhaustive()
    }
}
impl Default for Queue {
    fn default() -> Self {
        Self::new(
            MAX_FINALIZATIONS,
            MAX_FINALIZATIONS * crate::workload_jobs::COMPLETION_RESERVE,
        )
    }
}
impl Queue {
    pub(super) fn capacity(&self) -> usize {
        self.capacity
    }
    pub(super) fn for_workload_writes(max_count: usize, max_bytes: usize) -> Self {
        Self::new(max_count.min(4), max_bytes)
    }
    pub(super) fn for_stop_intents() -> Self {
        // Small command metadata needs its own admission even when issuance
        // runs out of reserved completion capacity.
        Self::with_capacity(2)
    }
    pub(super) fn for_history_controls() -> Self {
        // Ordinary history controls cannot consume Stop's reserved admission.
        Self::with_capacity(2)
    }
    pub(super) fn for_input_admissions() -> Self {
        // Raw input persistence cannot consume reserved Stop or history capacity.
        Self::with_capacity(2)
    }
    pub(super) fn for_review_writes() -> Self {
        // Review metadata cannot consume input, history or reserved Stop slots.
        Self::with_capacity(2)
    }
    pub(super) fn for_planning_writes() -> Self {
        // Planning/approval metadata cannot consume input, review or Stop slots.
        Self::with_capacity(2)
    }
    fn for_authoring_reads() -> Self {
        // Independent from general historical readers and all mutation queues.
        Self::with_capacity(4)
    }
    pub(super) fn for_authoring_writes() -> Self {
        // Concrete review persistence cannot consume planning, draft or Stop slots.
        Self::with_capacity(2)
    }
    pub(super) fn for_owner_policies() -> Self {
        // Owner policy commands cannot consume authoring, input or Stop slots.
        Self::with_capacity(2)
    }
    pub(super) fn for_interpretation_transitions() -> Self {
        // Claim/promotion cannot consume input, authoring, policy or Stop slots.
        Self::with_capacity(2)
    }
    pub(super) fn for_finite_admissions() -> Self {
        // Execution receipts cannot consume interpretation, policy or Stop slots.
        Self::with_capacity(2)
    }
    pub(super) fn for_tracking_abandonments() -> Self {
        // Tracking abandonment cannot consume history-control or Stop slots.
        Self::with_capacity(2)
    }
    pub(super) fn for_tracking_recoveries() -> Self {
        // Retained-completion recovery cannot consume abandonment or Stop slots.
        Self::with_capacity(2)
    }
    pub(super) fn for_driver_checkpoints() -> Self {
        // Driver stop/grant checkpoints cannot consume tracking or Stop slots.
        Self::with_capacity(4)
    }
    pub(super) fn for_occurrence_checkpoints() -> Self {
        // Occurrence reservation/archive cannot consume driver or Stop slots.
        Self::with_capacity(2)
    }
    pub(super) fn for_trigger_checkpoints() -> Self {
        // A scheduled trigger's launch start, refusal or interruption cannot
        // consume interpreter, occurrence, policy, result or Stop slots.
        Self::with_capacity(2)
    }
    pub(super) fn for_trigger_failures() -> Self {
        // A failed launch's record cannot wait behind launch starts.
        Self::with_capacity(2)
    }
    pub(super) fn for_interpreter_reservations() -> Self {
        // Reservations waiting on a busy journal cannot take the delivery
        // intent's slots, which have the original deadline to meet.
        Self::with_capacity(2)
    }
    pub(super) fn for_interpreter_deliveries() -> Self {
        // A delivery intent before an interpreter send cannot consume result,
        // recovery, claim, reservation or Stop slots.
        Self::with_capacity(2)
    }
    pub(super) fn for_automation_policy_checkpoints() -> Self {
        // Automation policy approval/revocation cannot consume occurrence,
        // driver or Stop slots.
        Self::with_capacity(2)
    }
    pub(super) fn for_finite_retirements() -> Self {
        // Runner retirement waits for a slot rather than being refused.
        Self::with_capacity(8)
    }
    pub(super) fn for_interpreter_checkpoints() -> Self {
        // Interpreter result/recovery checkpoints cannot consume claim or Stop slots.
        Self::with_capacity(2)
    }
    pub(super) fn new(max_count: usize, max_bytes: usize) -> Self {
        // Each issued job already reserves completion headroom in the same
        // owner's quota. Never allocate a channel from an unbounded config value.
        let capacity = max_count
            .min(max_bytes / crate::workload_jobs::COMPLETION_RESERVE)
            .min(MAX_FINALIZATIONS);
        Self::with_capacity(capacity)
    }
    fn with_capacity(capacity: usize) -> Self {
        Self {
            sender: Mutex::new(None),
            slots: Arc::new(Semaphore::new(capacity)),
            capacity,
            failed: AtomicBool::new(false),
            #[cfg(test)]
            pending: Default::default(),
            #[cfg(test)]
            started: Default::default(),
            #[cfg(test)]
            issuance_started: Default::default(),
            #[cfg(test)]
            event_entered: Default::default(),
            #[cfg(test)]
            stop_entered: Default::default(),
            #[cfg(test)]
            grant_stop_entered: Default::default(),
            #[cfg(test)]
            injected_unobserved: Default::default(),
            #[cfg(test)]
            unobserved_retries: Default::default(),
        }
    }
    fn submit(&self, job: Job) -> Result<()> {
        let sender = {
            let mut saved = self
                .sender
                .lock()
                .map_err(|_| anyhow::anyhow!("Workload checkpoint worker unavailable"))?;
            if saved.is_none() {
                let (sender, receiver) = mpsc::sync_channel::<Job>(self.capacity);
                // The idle receiver owns no store, runtime, lease or file lock.
                std::thread::Builder::new()
                    .name("eef-workload-journal".into())
                    .spawn(move || {
                        while let Ok(job) = receiver.recv() {
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                        }
                    })
                    .context("Workload checkpoint worker could not start")?;
                *saved = Some(sender);
            }
            saved.as_ref().unwrap().clone()
        };
        sender
            .try_send(job)
            .map_err(|_| anyhow::anyhow!("Reserved workload checkpoint queue unavailable"))
    }
}
impl JobStore {
    pub(crate) fn require_workload_reporting(&self) -> Result<()> {
        ensure!(
            !self.finalizations.failed.load(Ordering::Acquire),
            "Workload checkpoint failed; new authority denied until owner recovery"
        );
        Ok(())
    }
    pub(crate) fn reserve_workload_finalization(&self) -> Result<Slot> {
        self.require_workload_reporting()?;
        let owner = self.finalizations.slots.clone();
        let permit = owner
            .clone()
            .try_acquire_owned()
            .context("Workload reporting capacity unavailable before issuance")?;
        Ok(Slot {
            _permit: permit,
            owner,
        })
    }
    pub(crate) fn deny_workload_reporting(&self) {
        self.finalizations.failed.store(true, Ordering::Release);
    }
    pub(crate) fn queue_workload_unknown(
        self: &Arc<Self>,
        definition: Definition,
        slot: Slot,
    ) -> Result<()> {
        if !Arc::ptr_eq(&slot.owner, &self.finalizations.slots) {
            self.deny_workload_reporting();
            anyhow::bail!("Workload checkpoint slot belongs to another journal")
        }
        #[cfg(test)]
        let pending = Pending::new(self.finalizations.pending.clone());
        let store = self.clone();
        let submitted = self.finalizations.submit(Box::new(move || {
            // Retiring the original issuer happens BEFORE this queue. These
            // bytes describe historical uncertainty and cannot renew or run it.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::workload_jobs::mark_unknown(&store, &definition)
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Workload checkpoint panicked")));
            if result.is_err() {
                store.deny_workload_reporting();
            }
            // A cancelled caller or runtime never frees actual queued capacity.
            drop(slot);
            drop(store);
            #[cfg(test)]
            drop(pending);
        }));
        if submitted.is_err() {
            self.deny_workload_reporting();
        }
        submitted
    }
    #[cfg(test)]
    pub(crate) fn wait_workload_finalizations(&self) -> Result<()> {
        let state = &self.finalizations.pending;
        let count = state.count.lock().unwrap();
        let (count, _) = state
            .changed
            .wait_timeout_while(count, std::time::Duration::from_secs(3), |n| *n != 0)
            .unwrap();
        ensure!(*count == 0, "Actual workload checkpoint has not finished");
        Ok(())
    }
    #[cfg(test)]
    pub(crate) async fn wait_workload_finalizations_async(&self) -> Result<()> {
        self.finalizations.pending.wait_async().await
    }
    #[cfg(test)]
    pub(crate) fn test_workload_finalization_limit(&mut self, limit: usize) {
        assert!(self.finalizations.sender.lock().unwrap().is_none());
        assert_eq!(
            self.finalizations.slots.available_permits(),
            self.finalizations.capacity
        );
        self.finalizations = Queue::new(limit, self.max_bytes);
    }
    #[cfg(test)]
    pub(crate) fn workload_finalization_available(&self) -> usize {
        self.finalizations.slots.available_permits()
    }
}

#[cfg(test)]
#[derive(Default)]
struct PendingState {
    count: Mutex<usize>,
    changed: std::sync::Condvar,
    async_changed: tokio::sync::Notify,
}
#[cfg(test)]
impl PendingState {
    async fn wait_async(&self) -> Result<()> {
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let changed = self.async_changed.notified();
                tokio::pin!(changed);
                // Register before inspecting the count: the native writer may
                // finish between that inspection and the first await.
                changed.as_mut().enable();
                if *self.count.lock().unwrap() == 0 {
                    return;
                }
                changed.await;
            }
        })
        .await
        .context("Actual workload checkpoint has not finished")
    }
}
#[cfg(test)]
struct Pending(Arc<PendingState>);
#[cfg(test)]
impl Pending {
    fn new(state: Arc<PendingState>) -> Self {
        *state.count.lock().unwrap() += 1;
        Self(state)
    }
}
#[cfg(test)]
impl Drop for Pending {
    fn drop(&mut self) {
        *self.0.count.lock().unwrap() -= 1;
        self.0.changed.notify_all();
        self.0.async_changed.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn async_checkpoint_wait_tracks_all_writes_and_wakes_all_waiters() {
        let state = Arc::new(PendingState::default());
        let first = Pending::new(state.clone());
        let second = Pending::new(state.clone());
        let a = tokio::spawn({
            let state = state.clone();
            async move { state.wait_async().await }
        });
        let b = tokio::spawn({
            let state = state.clone();
            async move { state.wait_async().await }
        });
        tokio::task::yield_now().await;
        drop(first);
        tokio::task::yield_now().await;
        assert!(!a.is_finished());
        assert!(!b.is_finished());
        drop(second);
        a.await.unwrap().unwrap();
        b.await.unwrap().unwrap();
        // Completion before registration must also be observable immediately.
        state.wait_async().await.unwrap();
    }
}
