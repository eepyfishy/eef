//! Concrete-authoring journal phases. Shared reads are in-flight metadata only;
//! no cached authorization, provider call, issuer, grant or execution lives here.
use super::{
    Queue,
    input_admissions::{Observation, WriteFence},
};
use crate::{
    jobs::{JobAdmission, JobStore},
    task::{Plan, TaskEngine},
};
use anyhow::{Context, Result, ensure};
use eefn::{context::RequestContext, request_drafts::DraftRecord};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch},
    time::Instant,
};

const MAX_OBSERVERS: usize = 32;
type Key = (String, String);
type ReadOutcome = std::result::Result<Option<Plan>, Arc<str>>;

struct Subscribers(AtomicUsize);
struct Subscription(Arc<Subscribers>);
impl Subscribers {
    fn join(self: &Arc<Self>) -> Result<Subscription> {
        let mut count = self.0.load(Ordering::Acquire);
        loop {
            ensure!(
                count > 0,
                "Original authoring lookup abandoned; no replacement read started"
            );
            let next = count
                .checked_add(1)
                .context("Authoring observer count invalid")?;
            match self
                .0
                .compare_exchange_weak(count, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return Ok(Subscription(self.clone())),
                Err(current) => count = current,
            }
        }
    }
    fn current(&self) -> bool {
        self.0.load(Ordering::Acquire) > 0
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        // Zero is permanent for this flight. A later observer cannot resurrect
        // a queued read after all original observers abandoned it.
        self.0.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Flight {
    token: Arc<()>,
    end: std::time::Instant,
    signal: watch::Sender<Option<Arc<ReadOutcome>>>,
    subscribers: Arc<Subscribers>,
}
pub(crate) struct AuthoringReads {
    native: Queue,
    observers: Arc<Semaphore>,
    flights: Mutex<BTreeMap<Key, Flight>>,
    #[cfg(test)]
    pub(in crate::jobs) queried: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    compiled_queried: std::sync::atomic::AtomicUsize,
}
impl Default for AuthoringReads {
    fn default() -> Self {
        Self {
            native: Queue::for_authoring_reads(),
            observers: Arc::new(Semaphore::new(MAX_OBSERVERS)),
            flights: Mutex::new(BTreeMap::new()),
            #[cfg(test)]
            queried: Default::default(),
            #[cfg(test)]
            compiled_queried: Default::default(),
        }
    }
}
impl std::fmt::Debug for AuthoringReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthoringReads").finish_non_exhaustive()
    }
}
impl AuthoringReads {
    fn retire(&self, key: &Key, token: &Arc<()>, slot: Option<OwnedSemaphorePermit>) {
        // Retirement cannot leave capacity permanently charged after a poisoned
        // metadata lock. New admission still refuses a poisoned map.
        let mut flights = self
            .flights
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if flights
            .get(key)
            .is_some_and(|entry| Arc::ptr_eq(&entry.token, token))
        {
            flights.remove(key);
        }
        // Map retirement and native-capacity release precede another admission.
        // The native read has already ended, including its journal guard.
        drop(slot);
    }
}

/// An entered write may have committed even after its observer disappears.
#[derive(Debug)]
pub(crate) struct AuthoringUnconfirmed;
impl std::fmt::Display for AuthoringUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Concrete authoring unconfirmed; inspect the original operation receipt before another command")
    }
}
impl std::error::Error for AuthoringUnconfirmed {}

impl JobStore {
    #[cfg(test)]
    pub(crate) fn authoring_read_stats(&self) -> (usize, usize, usize, usize) {
        (
            self.authoring_reads.native.started.load(Ordering::SeqCst),
            self.authoring_reads.queried.load(Ordering::SeqCst),
            self.authoring_reads.native.slots.available_permits(),
            self.authoring_reads.observers.available_permits(),
        )
    }
    pub(crate) async fn retained_authoring_review_before(
        self: &Arc<Self>,
        origin: &RequestContext,
        deadline: Instant,
    ) -> Result<Option<Plan>> {
        eefn::job_commands::validate_operation_id(origin.request_id())?;
        ensure!(
            Instant::now() < deadline,
            "Authoring lookup deadline elapsed before admission"
        );
        let _observer = self
            .authoring_reads
            .observers
            .clone()
            .try_acquire_owned()
            .context("Authoring observation capacity unavailable; no queued retry")?;
        let key = (
            origin.origin_node().to_owned(),
            origin.request_id().to_owned(),
        );
        let (mut receiver, end, admitted, _subscription) = {
            let mut flights = self
                .authoring_reads
                .flights
                .lock()
                .map_err(|_| anyhow::anyhow!("Authoring lookup metadata unavailable"))?;
            if let Some(flight) = flights.get(&key) {
                ensure!(
                    std::time::Instant::now() < flight.end,
                    "Original authoring lookup expired; no replacement read started"
                );
                let subscription = flight.subscribers.join()?;
                (
                    flight.signal.subscribe(),
                    deadline.min(Instant::from_std(flight.end)),
                    None,
                    subscription,
                )
            } else {
                let slot = self
                    .authoring_reads
                    .native
                    .slots
                    .clone()
                    .try_acquire_owned()
                    .context("Authoring read capacity unavailable; no queued retry")?;
                let token = Arc::new(());
                let subscribers = Arc::new(Subscribers(AtomicUsize::new(1)));
                let (signal, receiver) = watch::channel::<Option<Arc<ReadOutcome>>>(None);
                flights.insert(
                    key.clone(),
                    Flight {
                        token: token.clone(),
                        end: deadline.into_std(),
                        signal: signal.clone(),
                        subscribers: subscribers.clone(),
                    },
                );
                (
                    receiver,
                    deadline,
                    Some((slot, token, signal, subscribers.clone())),
                    Subscription(subscribers),
                )
            }
        };
        if let Some((slot, token, signal, subscribers)) = admitted {
            let store = self.clone();
            let origin = origin.clone();
            let native_key = key.clone();
            let native_token = token.clone();
            let native_signal = signal.clone();
            let native_end = end.into_std();
            let submitted = self.authoring_reads.native.submit(Box::new(move || {
                let current = || subscribers.current() && std::time::Instant::now() < native_end;
                let result = if current() {
                    #[cfg(test)]
                    store
                        .authoring_reads
                        .native
                        .started
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        store.retained_authoring_review_current(&origin, &current)
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("Authoring read worker failed")))
                } else {
                    Err(anyhow::anyhow!("Authoring lookup abandoned before storage"))
                };
                let outcome = Arc::new(result.map_err(|error| Arc::<str>::from(error.to_string())));
                store
                    .authoring_reads
                    .retire(&native_key, &native_token, Some(slot));
                // Idle maps/threads and delivered snapshots must not retain the
                // exact journal. Only actual native work owns it after cancellation.
                drop(store);
                native_signal.send_replace(Some(outcome));
            }));
            if let Err(error) = submitted {
                // The rejected closure already dropped its slot and journal.
                self.authoring_reads.retire(&key, &token, None);
                signal.send_replace(Some(Arc::new(Err(Arc::<str>::from(error.to_string())))));
            }
        }
        let outcome = tokio::time::timeout_at(end, async {
            loop {
                let value = { receiver.borrow_and_update().clone() };
                if let Some(value) = value {
                    return Ok::<_, anyhow::Error>(value);
                }
                receiver
                    .changed()
                    .await
                    .context("Authoring lookup worker unavailable")?;
            }
        })
        .await
        .context("Authoring lookup observation elapsed; inspect the original receipt")??;
        ensure!(
            Instant::now() < end,
            "Authoring lookup observed after its original deadline"
        );
        match outcome.as_ref() {
            Ok(plan) => Ok(plan.clone()),
            Err(error) => Err(anyhow::anyhow!("{error}")),
        }
    }

    /// A new read after compilation. It cannot join a pre-checkpoint lookup or
    /// reuse a completed snapshot, even for the same origin/operation.
    pub(crate) async fn compiled_authoring_before(
        self: &Arc<Self>,
        id: &str,
        deadline: Instant,
    ) -> Result<Plan> {
        eefn::request_drafts::validate_id(id)?;
        ensure!(
            Instant::now() < deadline,
            "Compiled authoring read expired before admission"
        );
        let _observer = self
            .authoring_reads
            .observers
            .clone()
            .try_acquire_owned()
            .context("Authoring observation capacity unavailable; no queued retry")?;
        let slot = self
            .authoring_reads
            .native
            .slots
            .clone()
            .try_acquire_owned()
            .context("Authoring read capacity unavailable; no queued retry")?;
        let (reply, receiver) = oneshot::channel();
        let store = self.clone();
        let id = id.to_owned();
        let end = deadline.into_std();
        self.authoring_reads.native.submit(Box::new(move || {
            let current = || !reply.is_closed() && std::time::Instant::now() < end;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                ensure!(
                    current(),
                    "Compiled authoring read abandoned before storage"
                );
                #[cfg(test)]
                store
                    .authoring_reads
                    .native
                    .started
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let connection = store.connection.lock().expect("job journal");
                ensure!(
                    current(),
                    "Compiled authoring read abandoned before its query"
                );
                #[cfg(test)]
                store
                    .authoring_reads
                    .compiled_queried
                    .fetch_add(1, Ordering::SeqCst);
                let plan = crate::jobs::read(&connection, &id)?;
                ensure!(current(), "Compiled authoring read ended during inspection");
                Ok(plan)
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Compiled authoring read worker failed")));
            drop(slot);
            drop(store);
            let _ = reply.send(result);
        }))?;
        let result = tokio::time::timeout_at(deadline, receiver)
            .await
            .context("Compiled authoring read elapsed; inspect the original receipt")?
            .context("Compiled authoring read worker unavailable")?;
        ensure!(
            Instant::now() < deadline,
            "Compiled authoring read observed after deadline"
        );
        result
    }
}

impl TaskEngine {
    pub(crate) async fn admit_concrete_review_before(
        &self,
        draft: DraftRecord,
        context: RequestContext,
        deadline: Instant,
    ) -> Result<JobAdmission> {
        self.admit_concrete_review_fenced(draft, context, deadline, Arc::new(WriteFence::default()))
            .await
    }

    async fn admit_concrete_review_fenced(
        &self,
        draft: DraftRecord,
        context: RequestContext,
        deadline: Instant,
        fence: Arc<WriteFence>,
    ) -> Result<JobAdmission> {
        let _observation = Observation(fence.clone());
        eefn::job_commands::validate_operation_id(context.request_id())?;
        ensure!(
            draft.concrete_input.is_some(),
            "Concrete authoring requires its original typed input"
        );
        let plan = crate::request_drafts::review_plan(draft, &context)?;
        ensure!(
            Instant::now() < deadline,
            "Concrete review write expired before admission"
        );
        let slot = self
            .store
            .authoring_writes
            .slots
            .clone()
            .try_acquire_owned()
            .context("Concrete review write capacity unavailable; no queued retry")?;
        let (reply, receiver) = oneshot::channel();
        let engine = self.clone();
        let end = deadline.into_std();
        let native_fence = fence.clone();
        self.store.authoring_writes.submit(Box::new(move || {
            let current = || !reply.is_closed() && std::time::Instant::now() < end;
            let result = if current() {
                #[cfg(test)]
                engine
                    .store
                    .authoring_writes
                    .started
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    engine.store_review_fenced(plan, &current, || native_fence.enter())
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Concrete review writer failed")))
            } else {
                Err(anyhow::anyhow!(
                    "Concrete review write abandoned before storage"
                ))
            };
            drop(engine);
            drop(slot);
            let _ = reply.send(result);
        }))?;
        let observed = tokio::time::timeout_at(deadline, receiver).await;
        let entered = fence.close();
        let result = observed
            .context("Concrete review write observation elapsed")
            .and_then(|reply| reply.context("Concrete review writer unavailable"))
            .and_then(|result| result);
        match result {
            Ok(admission) if Instant::now() < deadline => Ok(admission),
            _ if entered => Err(AuthoringUnconfirmed.into()),
            Err(error) => Err(error),
            Ok(_) => Err(anyhow::anyhow!(
                "Concrete review observed late before any write"
            )),
        }
    }
}

#[cfg(test)]
#[path = "job_authoring_tests.rs"]
mod tests;
