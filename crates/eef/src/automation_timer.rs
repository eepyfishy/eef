//! Bounded trigger coordination; workload execution remains in the grant driver.
use crate::{
    Runtime,
    jobs::automation_schedules::{State, Trigger},
    task::{PlanStatus, TaskEngine},
};
use anyhow::{Context, Result, bail};
use std::{
    collections::BTreeSet,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

#[path = "automation_timer_close.rs"]
mod close;

pub(crate) struct TimerManager {
    pub(crate) active: Mutex<BTreeSet<String>>,
    pub(crate) closing: AtomicBool,
    pub(crate) max_active: usize,
    max_launches: usize,
    poll: Duration,
    timeout: Duration,
    clock_epoch: AtomicU64,
    clock_samples: AtomicU64,
    clock_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    journal_work: Mutex<JournalWorkState>,
    journal_idle: Condvar,
    /// Activations wait their turn (bounded) rather than being refused busy, so
    /// concurrent identical receipts settle to one activation and reuses.
    activation_turn: Arc<tokio::sync::Semaphore>,
    close_observation: Mutex<Option<close::Observation>>,
    #[cfg(test)]
    close_started: std::sync::atomic::AtomicUsize,
}

#[derive(Default)]
struct JournalWorkState {
    periodic: bool,
    inspection: bool,
    stop: bool,
    activation: bool,
}
#[derive(Clone, Copy)]
enum WorkKind {
    Periodic,
    Inspection,
    Stop,
    Activation,
}
impl JournalWorkState {
    fn slot(&mut self, kind: WorkKind) -> &mut bool {
        match kind {
            WorkKind::Periodic => &mut self.periodic,
            WorkKind::Inspection => &mut self.inspection,
            WorkKind::Stop => &mut self.stop,
            WorkKind::Activation => &mut self.activation,
        }
    }
    fn any(&self) -> bool {
        self.periodic || self.inspection || self.stop || self.activation
    }
}
// One queued/running callback of each class, owned despite waiter cancellation.
// Inspection cannot steal the periodic slot or grant execution authority.
struct JournalWork(Arc<TimerManager>, WorkKind);
impl Drop for JournalWork {
    fn drop(&mut self) {
        *self
            .0
            .journal_work
            .lock()
            .expect("timer journal worker")
            .slot(self.1) = false;
        self.0.journal_idle.notify_all();
    }
}
impl TimerManager {
    pub(crate) fn new(config: &crate::config::Config) -> Result<Arc<Self>> {
        let number = |key: &str, default: u64| -> Result<u64> {
            match config.get(key) {
                None => Ok(default),
                Some(value) => value.as_u64().ok_or_else(|| {
                    anyhow::anyhow!("Automation setting {key} must be an unsigned integer")
                }),
            }
        };
        let poll = number("automations.poll_ms", 200)?;
        let active = number("automations.max_active", 8)?;
        let launches = number("automations.max_launches", 2)?;
        let timeout = number("automations.launch_timeout_ms", 30000)?;
        if !(50..=1000).contains(&poll)
            || !(1..=32).contains(&active)
            || !(1..=8).contains(&launches)
            || launches > active
            || !(1000..=60000).contains(&timeout)
        {
            bail!("Invalid bounded automation timer settings");
        }
        Ok(Arc::new(Self {
            active: Mutex::new(BTreeSet::new()),
            closing: AtomicBool::new(false),
            max_active: active as usize,
            max_launches: launches as usize,
            poll: Duration::from_millis(poll),
            timeout: Duration::from_millis(timeout),
            clock_epoch: AtomicU64::new(0),
            clock_samples: AtomicU64::new(0),
            clock_thread: Mutex::new(None),
            journal_work: Mutex::new(JournalWorkState::default()),
            journal_idle: Condvar::new(),
            activation_turn: Arc::new(tokio::sync::Semaphore::new(1)),
            close_observation: Mutex::new(None),
            #[cfg(test)]
            close_started: Default::default(),
        }))
    }
    /// Native drain body. Runtime callers observe close_before instead of
    /// joining clock/journal work on an async executor thread.
    fn close_native(&self, store: &crate::jobs::JobStore) -> Result<()> {
        self.closing.store(true, Ordering::SeqCst);
        if let Some(thread) = self.clock_thread.lock().expect("timer clock").take() {
            thread
                .join()
                .map_err(|_| anyhow::anyhow!("Timer clock monitor failed; no suspension proof"))?;
        }
        let mut working = self.journal_work.lock().expect("timer journal worker");
        while working.any() {
            working = self
                .journal_idle
                .wait(working)
                .expect("timer journal worker");
        }
        drop(working);
        let ids = self.active.lock().expect("timer active").clone();
        for id in ids {
            store.schedule_interrupt_now(&id, "shutdown")?;
        }
        self.active.lock().expect("timer active").clear();
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn close(&self, store: &crate::jobs::JobStore) -> Result<()> {
        self.close_native(store)
    }
    fn begin_journal_work(self: &Arc<Self>) -> Result<Option<JournalWork>> {
        self.begin_work(WorkKind::Periodic)
    }
    fn begin_work(self: &Arc<Self>, kind: WorkKind) -> Result<Option<JournalWork>> {
        let mut working = self.journal_work.lock().expect("timer journal worker");
        if self.closing.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let slot = working.slot(kind);
        if *slot {
            match kind {
                WorkKind::Periodic => {
                    bail!("Periodic timer checkpoint already queued/running; no extra worker")
                }
                WorkKind::Inspection => {
                    bail!("Schedule inspection busy; no extra worker or queued read")
                }
                WorkKind::Stop => {
                    bail!(
                        "Schedule stop busy; inspect the original receipt before requesting stop again"
                    )
                }
                WorkKind::Activation => {
                    bail!(
                        "Schedule activation busy; inspect the original receipt before another command"
                    )
                }
            }
        }
        *slot = true;
        Ok(Some(JournalWork(self.clone(), kind)))
    }
    pub(crate) async fn inspect<T: Send + 'static>(
        self: &Arc<Self>,
        read: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let work = self
            .begin_work(WorkKind::Inspection)?
            .context("Coordinator stopping; no schedule inspection")?;
        let manager = self.clone();
        tokio::task::spawn_blocking(move || {
            let _owned = work;
            if manager.closing.load(Ordering::SeqCst) {
                bail!("Coordinator stopping; no schedule inspection");
            }
            let value = read()?;
            if manager.closing.load(Ordering::SeqCst) {
                bail!("Coordinator stopped during schedule inspection");
            }
            Ok(value)
        })
        .await
        .context("Schedule inspection worker lost; no retry or execution")?
    }
    /// One admitted stop retains its worker ownership after its waiter leaves.
    /// A queued, abandoned callback cannot start; an operation already underway
    /// may finish. Stop receipt inspection, rather than replay, resolves that case.
    pub(crate) async fn stop<T: Send + 'static>(
        self: &Arc<Self>,
        stop: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.bounded_write(WorkKind::Stop, "stop", None, stop).await
    }
    /// One admitted activation or refusal resolution, with the same ownership,
    /// five-second deadline and unconfirmed-after-entry rules as [`Self::stop`].
    pub(crate) async fn activate<T: Send + 'static>(
        self: &Arc<Self>,
        write: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        // The turn is owned by the native operation itself, so it ends only when
        // the activation worker ends, even if this waiter leaves first.
        let turn = self.activation_turn.clone().acquire_owned();
        let turn = tokio::time::timeout(Duration::from_secs(20), turn)
            .await
            .context("Schedule activation queue deadline elapsed; nothing was saved")?
            .context("Schedule activation queue closed; nothing was saved")?;
        self.bounded_write(WorkKind::Activation, "activation", Some(turn), write)
            .await
    }
    async fn bounded_write<T: Send + 'static>(
        self: &Arc<Self>,
        kind: WorkKind,
        label: &'static str,
        turn: Option<tokio::sync::OwnedSemaphorePermit>,
        stop: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        struct Waiter(Arc<AtomicBool>);
        impl Drop for Waiter {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let work = self.begin_work(kind)?.with_context(|| {
            format!("Coordinator stopping; inspect the schedule {label} receipt")
        })?;
        let abandoned = Arc::new(AtomicBool::new(false));
        let _waiter = Waiter(abandoned.clone());
        let manager = self.clone();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let end = deadline.into_std();
        let worker = tokio::task::spawn_blocking(move || {
            let _owned = (work, turn);
            if abandoned.load(Ordering::SeqCst)
                || manager.closing.load(Ordering::SeqCst)
                || Instant::now() >= end
            {
                bail!("Schedule {label} abandoned before storage; inspect the receipt");
            }
            let value = stop()?;
            if manager.closing.load(Ordering::SeqCst) || Instant::now() >= end {
                bail!("Schedule {label} result unconfirmed; inspect the original receipt");
            }
            Ok(value)
        });
        let result = tokio::time::timeout_at(deadline, worker)
            .await
            .with_context(|| {
                format!(
                    "Schedule {label} deadline elapsed; inspect the original receipt, no automatic retry"
                )
            })?
            .with_context(|| {
                format!(
                    "Schedule {label} worker lost; inspect the original receipt, no automatic retry"
                )
            })?;
        if self.closing.load(Ordering::SeqCst) || tokio::time::Instant::now() >= deadline {
            bail!("Schedule {label} confirmation arrived late; inspect the original receipt");
        }
        result
    }
    #[cfg(test)]
    pub(crate) fn stop_pending(&self) -> bool {
        self.journal_work.lock().unwrap().stop
    }
    async fn poll_schedule(
        self: &Arc<Self>,
        engine: Arc<TaskEngine>,
        id: String,
        runtime: String,
        discontinuity: bool,
        may_launch: bool,
        launching: bool,
    ) -> Result<Option<Trigger>> {
        let Some(work) = self.begin_journal_work()? else {
            return Ok(None);
        };
        let manager = self.clone();
        tokio::task::spawn_blocking(move || {
            let _owned = work;
            // A queued callback cannot admit work after shutdown begins.
            if manager.closing.load(Ordering::SeqCst) {
                return Ok(None);
            }
            let started = Instant::now();
            let step = manager.checkpoint(&engine, &id, &runtime, discontinuity, may_launch, launching);
            if started.elapsed() > Duration::from_millis(500) {
                tracing::warn!(schedule_id=%id,elapsed_ms=started.elapsed().as_millis(),"Slow timer journal checkpoint");
            }
            if let Err(error) = &step {
                tracing::warn!(schedule_id=%id,%error,"Timer checkpoint failed; no catch-up or retry");
                let _ = engine.store.schedule_interrupt_now(&id, "checkpoint_failed");
                manager.active.lock().expect("timer active").remove(&id);
            }
            step
        })
        .await
        .context("Periodic timer worker lost; inspect retained IDs, no retry")?
    }
    fn checkpoint(
        &self,
        engine: &TaskEngine,
        id: &str,
        runtime: &str,
        discontinuity: bool,
        may_launch: bool,
        launching: bool,
    ) -> Result<Option<Trigger>> {
        if !self.active.lock().expect("timer active").contains(id) {
            return Ok(None);
        }
        if discontinuity {
            engine
                .store
                .schedule_interrupt_now(id, "clock_discontinuity")?;
        } else if launching {
            // This callback owns no transition while its launch is pending.
            // Yield the journal to that launch; its admission/dispatch fences
            // still revalidate, and clock discontinuity above never skips I/O.
            return Ok(None);
        }
        let (schedule, plan) = engine.store.schedule_timer_snapshot(id, launching)?;
        match schedule.state {
            State::Waiting if may_launch && !self.closing.load(Ordering::SeqCst) => {
                return engine.claim_schedule_due(id, runtime, &schedule.issuer_id);
            }
            State::InFlight if !launching => {
                let trigger = schedule
                    .active_trigger
                    .as_deref()
                    .context("Missing active trigger")?;
                match plan.as_ref().map(|p| p.status) {
                    Some(PlanStatus::Completed | PlanStatus::Cancelled) => {
                        engine
                            .store
                            .schedule_settle_now(id, runtime, &schedule.issuer_id)?;
                    }
                    Some(PlanStatus::Running | PlanStatus::Stopping) => {}
                    _ => {
                        engine
                            .store
                            .trigger_interrupt_now(trigger, "job_unresolved")?;
                    }
                }
            }
            State::Waiting | State::InFlight => {}
            _ => {
                self.active.lock().expect("timer active").remove(id);
            }
        }
        Ok(None)
    }
    fn start_clock(self: &Arc<Self>) -> Result<()> {
        let mut handle = self.clock_thread.lock().expect("timer clock");
        if handle.is_some() {
            return Ok(());
        }
        let manager = self.clone();
        *handle = Some(
            std::thread::Builder::new()
                .name("eef-timer-clock".into())
                .spawn(move || {
                    let mut previous = (Instant::now(), eefn::protocol::now_ms());
                    while !manager.closing.load(Ordering::SeqCst) {
                        std::thread::sleep(manager.poll);
                        let now = (Instant::now(), eefn::protocol::now_ms());
                        let elapsed = now
                            .0
                            .duration_since(previous.0)
                            .as_millis()
                            .min(u128::from(u64::MAX)) as u64;
                        if clock_discontinuity(
                            previous.1,
                            now.1,
                            elapsed,
                            manager.poll.as_millis() as u64,
                        ) {
                            let _ = manager.clock_epoch.fetch_update(
                                Ordering::SeqCst,
                                Ordering::SeqCst,
                                |n| Some(n.saturating_add(1)),
                            );
                            tracing::warn!(
                                before_wall_ms = previous.1,
                                after_wall_ms = now.1,
                                elapsed_ms = elapsed,
                                "Independent timer clock discontinuity"
                            );
                        }
                        manager.clock_samples.fetch_add(1, Ordering::Relaxed);
                        previous = now;
                    }
                })?,
        );
        Ok(())
    }
    pub(crate) fn start(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
    ) -> Result<tokio::task::JoinHandle<()>> {
        self.start_clock()?;
        let manager = self.clone();
        Ok(tokio::spawn(async move {
            let mut pending = tokio::task::JoinSet::<(String, Result<serde_json::Value>)>::new();
            let mut launching = BTreeSet::<String>::new();
            let mut tasks = std::collections::HashMap::<tokio::task::Id, LaunchTask>::new();
            let mut observed_clock_epoch = manager.clock_epoch.load(Ordering::SeqCst);
            loop {
                tokio::time::sleep(manager.poll).await;
                if manager.closing.load(Ordering::SeqCst) {
                    break;
                }
                while let Some(outcome) = pending.try_join_next_with_id() {
                    let task = match &outcome {
                        Ok((task, _)) => *task,
                        Err(error) => error.id(),
                    };
                    let owner = tasks.remove(&task);
                    match outcome {
                        Ok((_, (id, outcome))) => {
                            launching.remove(&id);
                            if let Err(error) = outcome {
                                tracing::warn!(schedule_id=%id,%error,"Automatic launch stopped for inspection");
                            }
                        }
                        Err(error) => match owner {
                            // A lost launch task interrupts only its own trigger, off
                            // the async worker on the failure record slots; the
                            // schedule stays launching until that record is observed.
                            Some(LaunchTask {
                                schedule,
                                trigger,
                                record: false,
                            }) => {
                                tracing::warn!(schedule_id=%schedule,%error,"Automatic launch task lost; no continuation");
                                let worker = runtime.clone();
                                let (id, lost_trigger) = (schedule.clone(), trigger.clone());
                                let handle = pending.spawn(async move {
                                    let lost = anyhow::anyhow!(
                                        "Automatic launch task lost; its trigger is interrupted as launch_failed if still in flight, no continuation"
                                    );
                                    let result = match worker.engine.record_lost_launch(&lost_trigger).await {
                                        Ok(()) => Err(lost),
                                        Err(record) => Err(lost.context(format!(
                                            "Automatic launch task lost; interruption unconfirmed ({record:#})"
                                        ))),
                                    };
                                    (id, result)
                                });
                                tasks.insert(
                                    handle.id(),
                                    LaunchTask {
                                        schedule,
                                        trigger,
                                        record: true,
                                    },
                                );
                            }
                            // A lost record task is not repeated.
                            Some(LaunchTask {
                                schedule,
                                record: true,
                                ..
                            }) => {
                                launching.remove(&schedule);
                                tracing::warn!(schedule_id=%schedule,%error,"Lost launch record task lost; inspect the schedule, no retry");
                            }
                            None => {
                                tracing::warn!(%error,"Automatic launch task lost without an owner; no continuation");
                            }
                        },
                    }
                }
                // Journal/lock processing is not an OS clock/suspend sample.
                // The independent bounded monitor keeps the same thresholds.
                let epoch = manager.clock_epoch.load(Ordering::SeqCst);
                let discontinuity = epoch != observed_clock_epoch;
                observed_clock_epoch = epoch;
                let ids = manager.active.lock().expect("timer active").clone();
                for id in ids {
                    let step = manager
                        .poll_schedule(
                            runtime.engine.clone(),
                            id.clone(),
                            runtime.instance_id.clone(),
                            discontinuity,
                            launching.len() < manager.max_launches,
                            launching.contains(&id),
                        )
                        .await;
                    if manager.closing.load(Ordering::SeqCst) {
                        break;
                    }
                    match step {
                        Ok(Some(trigger))
                            if manager.active.lock().expect("timer active").contains(&id) =>
                        {
                            launching.insert(id.clone());
                            let worker = runtime.clone();
                            let timeout = manager.timeout;
                            let owner = LaunchTask {
                                schedule: id.clone(),
                                trigger: trigger.id.clone(),
                                record: false,
                            };
                            let handle = pending.spawn(async move {
                                // Only the launch step is under the timeout. Its journal
                                // reads come first, separately bounded, and the report of
                                // an already decided launch is read after it, so neither a
                                // slow read nor a slow report becomes a timed-out launch.
                                let result = match worker.trigger_launch_source(&trigger.id).await {
                                    Err(error) => Err(error),
                                    Ok(source) => match tokio::time::timeout(timeout,worker.launch_automation_trigger(source)).await {
                                        Ok(Ok((launched_trigger, reused))) => worker.trigger_launch_inspection(&launched_trigger, reused).await,
                                        Ok(Err(error)) => Err(worker.trigger_launch_failed(&trigger.id, true, error).await),
                                        Err(_) => Err(worker.trigger_launch_failed(&trigger.id, false, anyhow::anyhow!("Trigger launch timed out; inspect exact retained IDs, no retry")).await),
                                    },
                                };
                                (id,result)
                            });
                            tasks.insert(handle.id(), owner);
                        }
                        Ok(_) => {}
                        Err(error) => {
                            // The worker attempted its one error checkpoint. A
                            // lost/panicked worker is not permission to repeat it.
                            tracing::warn!(schedule_id=%id,%error,"Periodic checkpoint needs inspection; no retry");
                            manager.active.lock().expect("timer active").remove(&id);
                        }
                    }
                }
            }
            pending.shutdown().await;
        }))
    }
}
/// The schedule and trigger a timer launch task (or its lost-launch record)
/// serves, kept by task ID so a lost task interrupts only its own trigger.
struct LaunchTask {
    schedule: String,
    trigger: String,
    record: bool,
}
fn clock_discontinuity(before: u64, now: u64, elapsed: u64, poll: u64) -> bool {
    now < before
        || elapsed > 2000.max(poll.saturating_mul(10))
        || now.saturating_sub(before).abs_diff(elapsed) > 500
}
#[cfg(test)]
mod tests {
    use super::*;

    async fn wait_for(check: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !check() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("bounded worker transition");
    }

    #[test]
    fn cancelled_stop_waiter_cannot_start_queued_storage_without_shutdown() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let store = crate::jobs::JobStore::in_memory().unwrap();
            let manager = TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap();
            let (started, ready) = tokio::sync::oneshot::channel();
            let (release, held) = std::sync::mpsc::channel();
            let occupied = tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                let _ = held.recv_timeout(Duration::from_secs(5));
            });
            ready.await.unwrap();
            let ran = Arc::new(AtomicBool::new(false));
            let attempted = ran.clone();
            let worker = manager.clone();
            let request = tokio::spawn(async move {
                worker
                    .stop(move || {
                        attempted.store(true, Ordering::SeqCst);
                        Ok(())
                    })
                    .await
            });
            wait_for(|| manager.stop_pending()).await;
            request.abort();
            assert!(request.await.unwrap_err().is_cancelled());
            assert!(manager.stop_pending());
            assert!(manager.stop(|| Ok(())).await.is_err());
            release.send(()).unwrap();
            occupied.await.unwrap();
            wait_for(|| !manager.stop_pending()).await;
            assert!(!ran.load(Ordering::SeqCst));
            assert!(!manager.closing.load(Ordering::SeqCst));
            assert_eq!(manager.stop(|| Ok(7u8)).await.unwrap(), 7);
            manager.close(&store).unwrap();
        });
    }

    #[tokio::test(flavor = "current_thread")]
    async fn timed_out_stop_keeps_capacity_and_shutdown_drains_the_actual_operation() {
        let store = crate::jobs::JobStore::in_memory().unwrap();
        let manager = TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap();
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let worker = manager.clone();
        let request = tokio::spawn(async move {
            worker
                .stop(move || {
                    started.send(()).unwrap();
                    held.recv_timeout(Duration::from_secs(15)).unwrap();
                    Ok(())
                })
                .await
        });
        ready.await.unwrap();
        let error = tokio::time::timeout(Duration::from_secs(8), request)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("deadline elapsed"));
        assert!(manager.stop_pending());
        assert!(manager.stop(|| Ok(())).await.is_err());
        assert_eq!(manager.inspect(|| Ok(11u8)).await.unwrap(), 11);
        let closing = manager.clone();
        let stopped = std::thread::spawn(move || closing.close(&store));
        wait_for(|| manager.closing.load(Ordering::SeqCst)).await;
        assert!(!stopped.is_finished());
        assert!(manager.stop_pending());
        release.send(()).unwrap();
        stopped.join().unwrap().unwrap();
        assert!(!manager.stop_pending());
        assert!(manager.stop(|| Ok(())).await.is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stop_result_completed_before_shutdown_is_not_confirmed_after_shutdown() {
        let store = crate::jobs::JobStore::in_memory().unwrap();
        let manager = TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap();
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let mut request = Box::pin(manager.stop(move || {
            started.send(()).unwrap();
            held.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(9u8)
        }));
        assert!(futures_util::poll!(request.as_mut()).is_pending());
        ready.await.unwrap();
        release.send(()).unwrap();
        wait_for(|| !manager.stop_pending()).await;
        // The native result is ready but the owner has not observed it yet.
        manager.close(&store).unwrap();
        assert!(
            request
                .await
                .unwrap_err()
                .to_string()
                .contains("confirmation arrived late")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn inspection_is_single_flight_independent_of_periodic_slot_and_off_async_executor() {
        let store = crate::jobs::JobStore::in_memory().unwrap();
        let manager = TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap();
        let periodic = manager.begin_journal_work().unwrap().unwrap();
        let (ready, held) = tokio::sync::oneshot::channel();
        let (release, hold) = std::sync::mpsc::channel();
        let locked = store.clone();
        let holder = std::thread::spawn(move || {
            locked.with_test_journal_lock(|_| {
                ready.send(()).unwrap();
                let _ = hold.recv_timeout(Duration::from_secs(5));
            })
        });
        held.await.unwrap();
        let worker = manager.clone();
        let journal = store.clone();
        let reader = tokio::spawn(async move {
            worker
                .inspect(move || journal.schedule_snapshot(&uuid::Uuid::new_v4().to_string()))
                .await
        });
        wait_for(|| manager.journal_work.lock().unwrap().inspection).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!reader.is_finished());
        assert!(manager.begin_work(WorkKind::Inspection).is_err());
        assert!(manager.begin_journal_work().is_err());
        drop(periodic);
        let periodic = manager.begin_journal_work().unwrap().unwrap();
        assert!(manager.journal_work.lock().unwrap().inspection);
        drop(periodic);
        release.send(()).unwrap();
        holder.join().unwrap();
        assert!(reader.await.unwrap().is_err());
        assert!(!manager.journal_work.lock().unwrap().any());
        assert_eq!(store.with_test_journal_lock(|db| db.total_changes()), 0);
        manager.close(&store).unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn shutdown_drains_inspection_and_discards_result_after_closing() {
        let store = crate::jobs::JobStore::in_memory().unwrap();
        let manager = TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap();
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let worker = manager.clone();
        let reader = tokio::spawn(async move {
            worker
                .inspect(move || {
                    started.send(()).unwrap();
                    held.recv_timeout(Duration::from_secs(5)).unwrap();
                    Ok(5u8)
                })
                .await
        });
        ready.await.unwrap();
        let closing = manager.clone();
        let stopped = std::thread::spawn(move || closing.close(&store));
        wait_for(|| manager.closing.load(Ordering::SeqCst)).await;
        assert!(manager.journal_work.lock().unwrap().inspection);
        assert!(manager.begin_work(WorkKind::Inspection).unwrap().is_none());
        assert!(manager.begin_journal_work().unwrap().is_none());
        release.send(()).unwrap();
        assert!(reader.await.unwrap().is_err());
        stopped.join().unwrap().unwrap();
        assert!(!manager.journal_work.lock().unwrap().any());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn periodic_checkpoint_keeps_async_executor_available_while_journal_is_held() {
        let store = crate::jobs::JobStore::in_memory().unwrap();
        let engine = TaskEngine::with_store(crate::event::EventBus::new(10), store.clone());
        let manager = TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        manager.active.lock().unwrap().insert(id.clone());
        let (ready, held) = tokio::sync::oneshot::channel();
        let (release, hold) = std::sync::mpsc::channel();
        let locked = store.clone();
        let holder = std::thread::spawn(move || {
            locked.with_test_journal_lock(|_| {
                ready.send(()).unwrap();
                let _ = hold.recv_timeout(Duration::from_secs(5));
            })
        });
        held.await.unwrap();
        let worker = manager.clone();
        let checkpoint = tokio::spawn(async move {
            worker
                .poll_schedule(engine, id, "fixture-runtime".into(), false, true, false)
                .await
        });
        wait_for(|| manager.journal_work.lock().unwrap().periodic).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!checkpoint.is_finished());
        release.send(()).unwrap();
        holder.join().unwrap();
        assert!(
            checkpoint.await.unwrap().is_err(),
            "missing fixture schedule is not authority"
        );
        assert!(!manager.journal_work.lock().unwrap().periodic);
        assert_eq!(store.with_test_journal_lock(|db| db.total_changes()), 0);
        manager.close(&store).unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn launching_checkpoint_yields_held_journal_without_claiming_authority() {
        let store = crate::jobs::JobStore::in_memory().unwrap();
        let engine = TaskEngine::with_store(crate::event::EventBus::new(10), store.clone());
        let manager = TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        manager.active.lock().unwrap().insert(id.clone());
        let (ready, held) = tokio::sync::oneshot::channel();
        let (release, hold) = std::sync::mpsc::channel();
        let locked = store.clone();
        let holder = std::thread::spawn(move || {
            locked.with_test_journal_lock(|_| {
                ready.send(()).unwrap();
                let _ = hold.recv_timeout(Duration::from_secs(5));
            })
        });
        held.await.unwrap();
        // Missing synthetic schedule cannot grant authority. An already-owned
        // launch's observer must return None without competing for this lock.
        let outcome = tokio::time::timeout(
            Duration::from_secs(3),
            manager.poll_schedule(
                engine,
                id.clone(),
                "fixture-runtime".into(),
                false,
                true,
                true,
            ),
        )
        .await;
        let returned_while_held = !holder.is_finished();
        release.send(()).unwrap();
        holder.join().unwrap();
        wait_for(|| !manager.journal_work.lock().unwrap().any()).await;
        manager.active.lock().unwrap().remove(&id);
        manager.close(&store).unwrap();
        assert!(returned_while_held);
        assert!(
            outcome
                .expect("no-op observation must not wait for launch journal")
                .unwrap()
                .is_none()
        );
        assert_eq!(store.with_test_journal_lock(|db| db.total_changes()), 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn launching_checkpoint_does_not_skip_clock_discontinuity() {
        let store = crate::jobs::JobStore::in_memory().unwrap();
        let engine = TaskEngine::with_store(crate::event::EventBus::new(10), store.clone());
        let manager = TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        manager.active.lock().unwrap().insert(id.clone());
        let (ready, held) = tokio::sync::oneshot::channel();
        let (release, hold) = std::sync::mpsc::channel();
        let locked = store.clone();
        let holder = std::thread::spawn(move || {
            locked.with_test_journal_lock(|_| {
                ready.send(()).unwrap();
                let _ = hold.recv_timeout(Duration::from_secs(5));
            })
        });
        held.await.unwrap();
        let worker = manager.clone();
        let checkpoint = tokio::spawn(async move {
            worker
                .poll_schedule(engine, id, "fixture-runtime".into(), true, true, true)
                .await
        });
        wait_for(|| manager.journal_work.lock().unwrap().periodic).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        let blocked_for_clock_checkpoint = !checkpoint.is_finished();
        release.send(()).unwrap();
        holder.join().unwrap();
        let outcome = checkpoint.await.unwrap();
        manager.close(&store).unwrap();
        assert!(
            blocked_for_clock_checkpoint,
            "clock fence must still use the journal while launch is owned"
        );
        assert!(
            outcome.is_err(),
            "missing schedule cannot accept clock-fence mutation"
        );
        assert_eq!(store.with_test_journal_lock(|db| db.total_changes()), 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn shutdown_drains_owned_checkpoint_and_refuses_extra_or_later_workers() {
        let store = crate::jobs::JobStore::in_memory().unwrap();
        let manager = TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap();
        let owned = manager.begin_journal_work().unwrap().unwrap();
        assert!(manager.begin_journal_work().is_err());
        let closing = manager.clone();
        let stopped = tokio::task::spawn_blocking(move || closing.close(&store));
        wait_for(|| manager.closing.load(Ordering::SeqCst)).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(
            !stopped.is_finished(),
            "shutdown must not forget an owned callback"
        );
        assert!(manager.begin_journal_work().unwrap().is_none());
        drop(owned);
        stopped.await.unwrap().unwrap();
        assert!(!manager.journal_work.lock().unwrap().periodic);
    }

    #[test]
    fn cancelled_waiter_keeps_queued_callback_owned_until_shutdown_observes_it() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        for kind in [WorkKind::Periodic, WorkKind::Inspection, WorkKind::Stop] {
            runtime.block_on(async {
                let store = crate::jobs::JobStore::in_memory().unwrap();
                let engine = TaskEngine::with_store(crate::event::EventBus::new(10), store.clone());
                let manager =
                    TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap();
                let (started, ready) = tokio::sync::oneshot::channel();
                let (release, held) = std::sync::mpsc::channel();
                let occupied = tokio::task::spawn_blocking(move || {
                    started.send(()).unwrap();
                    let _ = held.recv_timeout(Duration::from_secs(5));
                });
                ready.await.unwrap();
                let worker = manager.clone();
                let read_ran = Arc::new(AtomicBool::new(false));
                let read_probe = read_ran.clone();
                let checkpoint = tokio::spawn(async move {
                    if matches!(kind, WorkKind::Inspection) {
                        return worker
                            .inspect(move || {
                                read_probe.store(true, Ordering::SeqCst);
                                Ok(None::<Trigger>)
                            })
                            .await;
                    }
                    if matches!(kind, WorkKind::Stop) {
                        return worker
                            .stop(move || {
                                read_probe.store(true, Ordering::SeqCst);
                                Ok(None::<Trigger>)
                            })
                            .await;
                    }
                    worker
                        .poll_schedule(
                            engine,
                            uuid::Uuid::new_v4().to_string(),
                            "fixture-runtime".into(),
                            false,
                            true,
                            false,
                        )
                        .await
                });
                wait_for(|| *manager.journal_work.lock().unwrap().slot(kind)).await;
                checkpoint.abort();
                match checkpoint.await {
                    Err(error) => assert!(error.is_cancelled()),
                    Ok(_) => panic!("queued waiter should be cancelled"),
                }
                assert!(*manager.journal_work.lock().unwrap().slot(kind));
                let closing = manager.clone();
                let journal = store.clone();
                let stopped = std::thread::spawn(move || closing.close(&journal));
                wait_for(|| manager.closing.load(Ordering::SeqCst)).await;
                assert!(*manager.journal_work.lock().unwrap().slot(kind));
                release.send(()).unwrap();
                occupied.await.unwrap();
                stopped.join().unwrap().unwrap();
                assert!(!manager.journal_work.lock().unwrap().any());
                assert!(!read_ran.load(Ordering::SeqCst));
                assert_eq!(store.with_test_journal_lock(|db| db.total_changes()), 0);
                assert!(manager.begin_journal_work().unwrap().is_none());
            });
        }
    }

    #[test]
    fn backward_wall_steps_forward_jumps_and_long_gaps_suspend_without_catchup() {
        assert!(!clock_discontinuity(1000, 1200, 200, 200));
        assert!(clock_discontinuity(1000, 900, 200, 200));
        assert!(clock_discontinuity(1000, 3000, 200, 200));
        assert!(clock_discontinuity(1000, 5000, 4000, 200));
        assert!(!clock_discontinuity(1000, 1500, 200, 200));
    }
    #[test]
    fn bounded_settings_reject_wrong_types_and_inconsistent_launch_capacity() {
        for text in [
            "poll_ms: 0",
            "poll_ms: bad",
            "max_active: 0",
            "max_launches: 9",
            "max_active: 1\n  max_launches: 2",
            "launch_timeout_ms: 999",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.yaml");
            std::fs::write(&path, format!("automations:\n  {text}\n")).unwrap();
            let config = crate::config::Config::load(Some(&path)).unwrap();
            assert!(TimerManager::new(&config).is_err(), "{text}");
        }
        let manager = TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap();
        assert!(manager.active.lock().unwrap().is_empty());
        assert!(!manager.closing.load(Ordering::SeqCst));
    }
    #[test]
    fn independent_clock_monitor_keeps_sampling_during_coordinator_processing_pause() {
        let manager = TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap();
        manager.start_clock().unwrap();
        // Stand-in for ordinary coordinator processing, not a monitor sleep.
        std::thread::sleep(Duration::from_millis(2300));
        assert!(manager.clock_samples.load(Ordering::Relaxed) >= 5);
        assert_eq!(manager.clock_epoch.load(Ordering::SeqCst), 0);
        manager
            .close(&crate::jobs::JobStore::in_memory().unwrap())
            .unwrap();
        assert!(manager.clock_thread.lock().unwrap().is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_activations_take_turns_instead_of_being_refused() {
        let manager = TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap();
        let (entered, first_in) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let first = tokio::spawn({
            let manager = manager.clone();
            async move {
                manager
                    .activate(move || {
                        entered.send(()).unwrap();
                        let _ = held.recv_timeout(Duration::from_secs(4));
                        Ok(1u8)
                    })
                    .await
            }
        });
        first_in.recv_timeout(Duration::from_secs(5)).unwrap();
        let ran = Arc::new(AtomicBool::new(false));
        let second = tokio::spawn({
            let manager = manager.clone();
            let ran = ran.clone();
            async move {
                manager
                    .activate(move || {
                        ran.store(true, Ordering::SeqCst);
                        Ok(2u8)
                    })
                    .await
            }
        });
        // The second waits its turn: it neither runs nor fails while the first
        // still owns the activation worker.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!second.is_finished());
        assert!(!ran.load(Ordering::SeqCst));
        release.send(()).unwrap();
        assert_eq!(first.await.unwrap().unwrap(), 1);
        assert_eq!(second.await.unwrap().unwrap(), 2);
        manager
            .close(&crate::jobs::JobStore::in_memory().unwrap())
            .unwrap();
    }
}
