//! Read-only access to the existing coordinator journal. A bounded native worker
//! keeps SQLite waits off async runtime threads, without owning an idle store.
use super::{JobStore, Plan};
use anyhow::{Context, Result, bail};
use std::sync::{Arc, Mutex, mpsc};
use tokio::sync::{Semaphore, oneshot};
use tokio::time::Instant;

const CAPACITY: usize = 4;
type Job = Box<dyn FnOnce() + Send + 'static>;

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
            bail!("Journal read deadline elapsed before admission")
        }
        let slot = self
            .reads
            .slots
            .clone()
            .try_acquire_owned()
            .context("Journal read capacity unavailable; no queued retry")?;
        let (reply, receiver) = oneshot::channel();
        let store = self.clone();
        let original_end = deadline.into_std();
        self.reads.submit(Box::new(move || {
            let current = || !reply.is_closed() && std::time::Instant::now() < original_end;
            if !current() {
                // A queued abandoned/expired read cannot start a later query.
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
            .context("Journal read deadline elapsed; evidence unavailable")?
            .context("Journal read worker unavailable; no fallback requested")?;
        if Instant::now() >= deadline {
            bail!("Journal read completed after its original deadline")
        }
        result
    }
}

#[cfg(test)]
#[path = "job_reads_tests.rs"]
mod tests;
