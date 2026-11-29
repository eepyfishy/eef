//! One native timer shutdown per manager and original journal. Observation is
//! bounded; timeout does not retire ownership, replay cleanup or prove suspension.
use super::TimerManager;
use crate::jobs::JobStore;
use anyhow::{Context, Result, bail};
use std::sync::{Arc, Weak, atomic::Ordering};
use tokio::{sync::watch, time::Instant};

#[derive(Clone)]
enum Outcome {
    Pending,
    Finished(std::result::Result<(), String>),
}
pub(super) struct Observation {
    store: Weak<JobStore>,
    receiver: watch::Receiver<Outcome>,
}

impl TimerManager {
    pub(crate) async fn close_before(
        self: &Arc<Self>,
        store: Arc<JobStore>,
        deadline: Instant,
    ) -> Result<()> {
        // Revoke new timer admission before yielding. Only the native drain may
        // wait for existing work or checkpoint interrupted schedules.
        self.closing.store(true, Ordering::SeqCst);
        let mut receiver = {
            let mut observation = self
                .close_observation
                .lock()
                .map_err(|_| anyhow::anyhow!("Timer shutdown observation unavailable; no retry"))?;
            if let Some(saved) = observation.as_ref() {
                if !saved.store.ptr_eq(&Arc::downgrade(&store)) {
                    bail!("Timer shutdown belongs to another journal; no replacement")
                }
                saved.receiver.clone()
            } else {
                let (sender, receiver) = watch::channel(Outcome::Pending);
                let manager = self.clone();
                let owned_store = store.clone();
                // The observer keeps a Weak identity only. Actual work retains
                // the original journal until it finishes, even after cancellation
                // or runtime drop. This is not a Tokio blocking-pool task.
                let completion = sender.clone();
                let launched = std::thread::Builder::new()
                    .name("eef-timer-shutdown".into())
                    .spawn(move || {
                        #[cfg(test)]
                        manager.close_started.fetch_add(1, Ordering::SeqCst);
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            manager.close_native(&owned_store)
                        }))
                        .map_err(|_| {
                            "Timer shutdown worker failed; suspension unconfirmed".to_owned()
                        })
                        .and_then(|result| result.map_err(|error| error.to_string()));
                        drop(owned_store);
                        drop(manager);
                        completion.send_replace(Outcome::Finished(result));
                    });
                if launched.is_err() {
                    // Cache failure too: later observers cannot silently create
                    // a replacement worker or claim that shutdown succeeded.
                    sender.send_replace(Outcome::Finished(Err(
                        "Timer shutdown worker could not start; suspension unconfirmed".into(),
                    )));
                }
                *observation = Some(Observation {
                    store: Arc::downgrade(&store),
                    receiver: receiver.clone(),
                });
                receiver
            }
        };
        // This waiter need not retain the store after native ownership has been
        // established. Cached observation also must not keep the file lock alive.
        drop(store);
        loop {
            if Instant::now() >= deadline {
                bail!(
                    "Timer shutdown unconfirmed at observation deadline; no replacement work started"
                )
            }
            match receiver.borrow_and_update().clone() {
                Outcome::Pending => {}
                Outcome::Finished(Ok(())) => return Ok(()),
                Outcome::Finished(Err(error)) => bail!(error),
            }
            tokio::time::timeout_at(deadline, receiver.changed()).await
                .context("Timer shutdown unconfirmed at observation deadline; no replacement work started")?
                .context("Timer shutdown result unavailable; no replacement or suspension proof")?;
        }
    }
}

#[cfg(test)]
#[path = "automation_timer_close_tests.rs"]
mod tests;
