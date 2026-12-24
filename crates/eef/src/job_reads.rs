//! Read-only access to the existing coordinator journal. A bounded native worker
//! keeps SQLite waits off async runtime threads, without owning an idle store.
use super::{JobStore, Plan};
use anyhow::{Context, Result, bail};
use std::sync::{Arc, Mutex, mpsc};
use tokio::sync::{Semaphore, oneshot};
use tokio::time::Instant;

const CAPACITY: usize = 4;
type Job = Box<dyn FnOnce() + Send + 'static>;

/// A bounded read was not observed within its bound (deadline, capacity or
/// late completion). Nothing was written and the same read may be retried.
/// Real failures (missing or invalid records, worker failure) never carry it.
#[derive(Debug)]
pub(crate) struct JournalReadUnobserved;
impl std::fmt::Display for JournalReadUnobserved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("journal read not observed within its bound")
    }
}
impl std::error::Error for JournalReadUnobserved {}
/// Keep the existing message, with the typed marker underneath it.
fn unobserved(message: &'static str) -> anyhow::Error {
    anyhow::Error::new(JournalReadUnobserved).context(message)
}

pub(super) struct Queue {
    sender: Mutex<Option<mpsc::SyncSender<Job>>>,
    slots: Arc<Semaphore>,
    #[cfg(test)]
    started: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    snapshot_queries: std::sync::atomic::AtomicUsize,
}
impl Default for Queue {
    fn default() -> Self {
        Self {
            sender: Mutex::new(None),
            slots: Arc::new(Semaphore::new(CAPACITY)),
            #[cfg(test)]
            started: Default::default(),
            #[cfg(test)]
            snapshot_queries: Default::default(),
        }
    }
}
impl std::fmt::Debug for Queue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JournalReadQueue").finish_non_exhaustive()
    }
}
impl Queue {
    fn submit(&self, job: Job) -> Result<()> {
        let sender = {
            let mut saved = self
                .sender
                .lock()
                .map_err(|_| anyhow::anyhow!("Journal read worker unavailable"))?;
            if saved.is_none() {
                let (sender, receiver) = mpsc::sync_channel::<Job>(CAPACITY);
                // The idle receiver owns no JobStore, database, runtime or file
                // lock. Only bounded admitted reads retain the exact journal.
                std::thread::Builder::new()
                    .name("eef-journal-read".into())
                    .spawn(move || {
                        while let Ok(job) = receiver.recv() {
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                        }
                    })
                    .context("Journal read worker could not start")?;
                *saved = Some(sender);
            }
            saved.as_ref().unwrap().clone()
        };
        sender
            .try_send(job)
            .map_err(|_| anyhow::anyhow!("Journal read queue unavailable; no retry requested"))
    }
}

impl JobStore {
    #[cfg(test)]
    pub(crate) fn journal_reads_started(&self) -> usize {
        self.reads.started.load(std::sync::atomic::Ordering::SeqCst)
    }
    #[cfg(test)]
    pub(crate) fn journal_read_capacity_available(&self) -> usize {
        self.reads.slots.available_permits()
    }
    /// Historical read only. The actual reader retains its slot and journal
    /// even if its async waiter times out or disconnects. No source or lease is
    /// passed to the worker; cancellation never creates replacement work.
    pub(crate) async fn get_before(self: &Arc<Self>, id: &str, deadline: Instant) -> Result<Plan> {
        let id = id.to_owned();
        self.read_before(deadline, move |store, current| {
            store.snapshot_current(&id, current)
        })
        .await
    }

    /// The execution snapshot and, under the same lock, whether an auto-grant
    /// behind the plan still holds, whether the plan runs only on PCs whose
    /// bypass is on, and the eef node whose role approved it. One bounded read; no new authority.
    pub(crate) async fn get_for_execution_before(
        self: &Arc<Self>,
        id: &str,
        deadline: Instant,
    ) -> Result<(Plan, Option<&'static str>, bool, Option<String>)> {
        let id = id.to_owned();
        self.read_before(deadline, move |store, current| {
            let connection = store.connection.lock().expect("job journal");
            anyhow::ensure!(current(), "Journal snapshot abandoned before its query");
            #[cfg(test)]
            store
                .reads
                .snapshot_queries
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let plan = super::read(&connection, &id)?;
            let refusal = super::standing_grant_store::execution_refusal_in(
                &connection,
                &id,
                eefn::protocol::now_ms(),
            )?;
            let needs_bypass = super::principal_store::plan_needs_bypass_in(&connection, &id)?;
            let role_node = super::standing_grant_store::role_node_in(&connection, &id)?;
            Ok((plan, refusal, needs_bypass, role_node))
        })
        .await
    }

    /// A native reader may wait for the journal after its observer has left.
    /// Recheck under that lock before querying; this grants no new authority.
    fn snapshot_current(&self, id: &str, current: &dyn Fn() -> bool) -> Result<Plan> {
        let connection = self.connection.lock().expect("job journal");
        anyhow::ensure!(current(), "Journal snapshot abandoned before its query");
        #[cfg(test)]
        self.reads
            .snapshot_queries
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        super::read(&connection, id)
    }

    pub(crate) async fn stored_result_before(
        self: &Arc<Self>,
        command: eefn::request_stored_result::Command,
        origin: Option<String>,
        runtime_id: String,
        deadline: Instant,
    ) -> Result<serde_json::Value> {
        command.validate()?;
        self.read_before(deadline, move |store, current| {
            let plan = store.snapshot_current(&command.id, current)?;
            anyhow::ensure!(
                current(),
                "Stored result observation ended before validation"
            );
            let result = crate::request_stored_result::view(
                &plan,
                &command,
                origin.as_deref(),
                &runtime_id,
            )?;
            anyhow::ensure!(current(), "Stored result observation ended during assembly");
            Ok(result)
        })
        .await
    }

    /// Existing journal reader shared by strictly historical views. The check
    /// also lets a reader refuse a query after acquiring a contended lock.
    pub(super) async fn read_before<T, F>(self: &Arc<Self>, deadline: Instant, read: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&JobStore, &dyn Fn() -> bool) -> Result<T> + Send + 'static,
    {
        if Instant::now() >= deadline {
            return Err(unobserved("Journal read deadline elapsed before admission"));
        }
        let slot = self
            .reads
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| unobserved("Journal read capacity unavailable; no queued retry"))?;
        let (reply, receiver) = oneshot::channel();
        let store = self.clone();
        let original_end = deadline.into_std();
        self.reads.submit(Box::new(move || {
            let current = || !reply.is_closed() && std::time::Instant::now() < original_end;
            if !current() {
                // A queued abandoned/expired read cannot start a later query.
                // Its caller, if still waiting, sees an unobserved read rather
                // than a closed channel.
                // Release journal ownership (the store and anything the read
                // captured) before waking a caller that may retire it.
                drop(read);
                drop(slot);
                drop(store);
                let _ = reply.send(Err(unobserved(
                    "Journal read deadline elapsed before its query",
                )));
                return;
            }
            #[cfg(test)]
            store
                .reads
                .started
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read(&store, &current)))
                    .unwrap_or_else(|_| {
                        Err(anyhow::anyhow!("Journal read failed; evidence retained"))
                    });
            // Do not free capacity when only the network waiter goes away.
            drop(slot);
            // A delivered snapshot no longer needs journal ownership. Release
            // it before waking a caller that may retire/reopen this journal.
            drop(store);
            let _ = reply.send(result);
        }))?;
        let result = tokio::time::timeout_at(deadline, receiver)
            .await
            .map_err(|_| unobserved("Journal read deadline elapsed; evidence unavailable"))?
            .context("Journal read worker unavailable; no fallback requested")?;
        if Instant::now() >= deadline {
            return Err(unobserved(
                "Journal read completed after its original deadline",
            ));
        }
        result
    }

    /// Bounded-retry snapshot for long-lived drivers and multi-step sequences
    /// that must keep waiting for the journal. Each attempt is a bounded native
    /// read, so no async worker waits on SQLite. Only an unobserved attempt is
    /// retried, with exponential backoff (never a busy loop); real errors return
    /// at once. Coordinator shutdown ends the wait before and between attempts.
    pub(crate) async fn get_retrying(
        self: &Arc<Self>,
        id: &str,
        stop: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<Plan> {
        retry_unobserved(stop, || {
            self.get_before(id, Instant::now() + std::time::Duration::from_secs(5))
        })
        .await
    }

    /// Read a view whose state was already committed. The first bounded attempt
    /// is not ended by shutdown, so a saved outcome is still returned while the
    /// coordinator stops; only an unobserved first attempt falls back to
    /// bounded retries that shutdown does end, as in [`Self::read_retrying`].
    pub(crate) async fn read_committed<T, F>(
        self: &Arc<Self>,
        stop: &mut tokio::sync::watch::Receiver<bool>,
        read: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: Fn(&JobStore) -> Result<T> + Clone + Send + 'static,
    {
        self.read_committed_observed(stop, move |store, _| read(store))
            .await
    }

    /// [`Self::read_committed`] for a read that also rechecks `current` once
    /// it holds the journal, so an abandoned attempt runs no query.
    pub(crate) async fn read_committed_observed<T, F>(
        self: &Arc<Self>,
        stop: &mut tokio::sync::watch::Receiver<bool>,
        read: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: Fn(&JobStore, &dyn Fn() -> bool) -> Result<T> + Clone + Send + 'static,
    {
        let first = read.clone();
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        let outcome = self
            .read_before(deadline, move |store, current| {
                anyhow::ensure!(current(), "Journal read abandoned before its query");
                first(store, current)
            })
            .await;
        match outcome {
            Err(error) if error.downcast_ref::<JournalReadUnobserved>().is_some() => {
                // Later attempts are ended by shutdown, like read_retrying.
                retry_unobserved(stop, || {
                    let read = read.clone();
                    self.read_before(
                        Instant::now() + std::time::Duration::from_secs(5),
                        move |store, current| {
                            anyhow::ensure!(current(), "Journal read abandoned before its query");
                            read(store, current)
                        },
                    )
                })
                .await
            }
            other => other,
        }
    }

    /// Bounded native listing of every retained plan (one attempt).
    async fn list_before(self: &Arc<Self>, deadline: Instant) -> Result<Vec<Plan>> {
        self.read_before(deadline, |store, current| {
            anyhow::ensure!(current(), "Journal listing abandoned before its query");
            store.list()
        })
        .await
    }

    /// Bounded-retry read of any journal view, with the same retry, backoff and
    /// shutdown rules as [`Self::get_retrying`]. `read` runs on the native reader
    /// and must be read-only.
    pub(crate) async fn read_retrying<T, F>(
        self: &Arc<Self>,
        stop: &mut tokio::sync::watch::Receiver<bool>,
        read: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: Fn(&JobStore) -> Result<T> + Clone + Send + 'static,
    {
        retry_unobserved(stop, || {
            let read = read.clone();
            self.read_before(
                Instant::now() + std::time::Duration::from_secs(5),
                move |store, current| {
                    anyhow::ensure!(current(), "Journal read abandoned before its query");
                    read(store)
                },
            )
        })
        .await
    }

    /// Bounded-retry listing with the same retry, backoff and shutdown rules as
    /// [`Self::get_retrying`], for async callers that must keep waiting.
    pub(crate) async fn list_retrying(
        self: &Arc<Self>,
        stop: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<Vec<Plan>> {
        retry_unobserved(stop, || {
            self.list_before(Instant::now() + std::time::Duration::from_secs(5))
        })
        .await
    }
}

/// Retry `attempt` only while it ends unobserved, with 50 ms..1 s exponential
/// backoff. Shutdown ends the wait before an attempt, during an attempt that is
/// still waiting (the native reader then skips the abandoned query) and during
/// backoff. Any other outcome, success or real error, returns at once.
pub(super) async fn retry_unobserved<T, Fut>(
    stop: &mut tokio::sync::watch::Receiver<bool>,
    mut attempt: impl FnMut() -> Fut,
) -> Result<T>
where
    Fut: std::future::Future<Output = Result<T>>,
{
    let mut backoff = std::time::Duration::from_millis(50);
    loop {
        if *stop.borrow() {
            bail!("Coordinator is stopping; journal read abandoned")
        }
        let outcome = tokio::select! {
            biased;
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    bail!("Coordinator is stopping; journal read abandoned")
                }
                continue;
            }
            result = attempt() => result,
        };
        match outcome {
            Ok(value) => return Ok(value),
            Err(error) if error.downcast_ref::<JournalReadUnobserved>().is_some() => {}
            Err(error) => return Err(error),
        }
        tokio::select! {
            biased;
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    bail!("Coordinator is stopping; journal read abandoned")
                }
            }
            _ = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(std::time::Duration::from_secs(1));
    }
}

#[cfg(test)]
#[path = "job_reads_tests.rs"]
mod tests;
