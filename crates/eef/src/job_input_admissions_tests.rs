use super::*;
use crate::{event::EventBus, jobs::JobStore};
use eefn::context::RequestContext;
use serde_json::{Value, json};
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

#[tokio::test(flavor = "current_thread")]
async fn sqlite_write_outliving_observation_is_unknown_and_can_commit_once_later() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("input.db");
    std::fs::File::create(&path).unwrap();
    let store = JobStore::open(&path, 20, 1024 * 1024).unwrap();
    let changes = store.with_test_journal_lock(|db| db.total_changes());
    // A separate SQLite writer permits the admission's reads but blocks its
    // first INSERT. This is actual native I/O, not a delayed test callback.
    let blocker = rusqlite::Connection::open(&path).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let engine = TaskEngine::with_store(EventBus::new(10), store.clone());
    let origin = context();
    let input = plan(&origin);
    let id = input.plan_id.clone();
    let fence = Arc::new(WriteFence::default());
    let writing = engine.clone();
    let native_fence = fence.clone();
    let observation = tokio::spawn(async move {
        writing
            .admit_input_before_fenced(input, Instant::now() + Duration::from_secs(2), native_fence)
            .await
    });
    tokio::time::timeout(Duration::from_secs(1), async {
        while fence.0.load(Ordering::Acquire) != WriteFence::ENTERED {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("Input never entered its SQLite write");
    let error = tokio::time::timeout(Duration::from_secs(3), observation)
        .await
        .expect("Native write blocked current-thread observation timers")
        .unwrap()
        .err()
        .unwrap();
    assert!(error.is::<InputAdmissionUnconfirmed>());
    assert!(crate::runtime::origin_submission_reply("late-input", Err(error)).is_none());
    assert_eq!(store.input_admissions.slots.available_permits(), 1);
    assert_eq!(
        blocker
            .query_row("SELECT count(*) FROM durable_jobs", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    blocker.execute_batch("ROLLBACK").unwrap();
    available(&store).await;
    let saved = store.get(&id).unwrap();
    assert_eq!(saved.goal.request_context, Some(origin));
    assert_eq!(saved.status, crate::task::PlanStatus::Review);
    assert!(saved.tasks.is_empty() && saved.execution.is_none() && saved.approval.is_none());
    assert_eq!(store.list().unwrap().len(), 1);
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        changes + 1
    );
}

#[tokio::test(flavor = "current_thread")]
async fn closing_observation_fences_the_write_even_after_a_stale_currency_read() {
    let store = JobStore::in_memory().unwrap();
    let changes = store.with_test_journal_lock(|db| db.total_changes());
    let locked = hold(store.clone()).await;
    let fence = Arc::new(WriteFence::default());
    let observation = Observation(fence.clone());
    let native_store = store.clone();
    let native_fence = fence.clone();
    let input = plan(&context());
    let (ready, started) = oneshot::channel();
    let worker = std::thread::spawn(move || {
        ready.send(()).unwrap();
        native_store.admit_request_fenced(input, || Ok(()), || native_fence.enter())
    });
    started.await.unwrap();
    drop(observation);
    assert!(!fence.close());
    drop(locked);
    let error = worker.join().unwrap().err().unwrap();
    assert!(error.to_string().contains("closed before its first write"));
    assert!(store.list().unwrap().is_empty());
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
}

fn context() -> RequestContext {
    RequestContext::new(
        uuid::Uuid::new_v4().to_string(),
        "input".into(),
        vec!["home".into()],
    )
    .unwrap()
}
fn payload() -> Value {
    json!({"schema_version":1,"original_text":"Inspect local status"})
}
fn plan(origin: &RequestContext) -> Plan {
    crate::request_intent::input_plan(payload(), origin).unwrap()
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}
struct Held {
    release: Option<mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Drop for Held {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}
async fn hold(store: Arc<JobStore>) -> Held {
    let (ready, observed) = oneshot::channel();
    let (release, waiting) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        store.with_test_journal_lock(|_| {
            ready.send(()).unwrap();
            let _ = waiting.recv_timeout(Duration::from_secs(10));
        })
    });
    observed.await.unwrap();
    Held {
        release: Some(release),
        thread: Some(thread),
    }
}
async fn started(store: &JobStore) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while store
            .input_admissions
            .started
            .load(std::sync::atomic::Ordering::SeqCst)
            == 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
async fn available(store: &JobStore) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while store.input_admissions.slots.available_permits() != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn native_input_preserves_receipts_origin_snapshot_and_no_execution() {
    let store = JobStore::in_memory().unwrap();
    let engine = TaskEngine::with_store(EventBus::new(10), store.clone());
    let origin = context();
    let first = crate::request_intent::save_bounded(&engine, payload(), &origin)
        .await
        .unwrap();
    let saved: eefn::request_intent::Saved = serde_json::from_value(first.clone()).unwrap();
    saved.validate().unwrap();
    assert!(!saved.reused);
    assert!(!saved.interpretation_requested);
    assert!(!saved.execution_authorized);
    assert!(!saved.dispatched);
    let original = json!(store.get(&saved.id).unwrap());
    let moved = RequestContext::new(
        origin.request_id().into(),
        origin.origin_node().into(),
        vec!["elsewhere".into()],
    )
    .unwrap();
    let reused = crate::request_intent::save_bounded(&engine, payload(), &moved)
        .await
        .unwrap();
    assert_eq!(reused["id"], saved.id);
    assert_eq!(reused["reused"], true);
    assert_eq!(reused["request_context"], first["request_context"]);
    assert_eq!(json!(store.get(&saved.id).unwrap()), original);
    assert!(
        crate::request_intent::save_bounded(
            &engine,
            json!({"schema_version":1,"original_text":"Different input"}),
            &origin
        )
        .await
        .is_err()
    );
    assert_eq!(store.list().unwrap().len(), 1);
    let other = RequestContext::new(origin.request_id().into(), "other".into(), vec![]).unwrap();
    let separate = crate::request_intent::save_bounded(&engine, payload(), &other)
        .await
        .unwrap();
    assert_ne!(separate["id"], saved.id);
    assert_eq!(store.list().unwrap().len(), 2);
    assert_eq!(json!(store.get(&saved.id).unwrap()), original);
}

#[tokio::test(flavor = "current_thread")]
async fn input_capacity_survives_cancellation_and_expired_queue_never_writes() {
    let store = JobStore::in_memory().unwrap();
    let engine = TaskEngine::with_store(EventBus::new(10), store.clone());
    let changes = store.with_test_journal_lock(|db| db.total_changes());
    let locked = hold(store.clone()).await;
    let first_engine = engine.clone();
    let input = plan(&context());
    let first =
        tokio::spawn(async move { first_engine.admit_input_before(input, deadline()).await });
    started(&store).await;
    first.abort();
    assert!(first.await.err().unwrap().is_cancelled());
    assert_eq!(store.input_admissions.slots.available_permits(), 1);
    let second =
        engine.admit_input_before(plan(&context()), Instant::now() + Duration::from_millis(20));
    let error = tokio::time::timeout(Duration::from_secs(2), second)
        .await
        .expect("Input storage blocked current-thread timers")
        .err()
        .unwrap();
    assert!(error.to_string().contains("deadline elapsed"));
    assert_eq!(store.input_admissions.slots.available_permits(), 0);
    let refused = engine
        .admit_input_before(plan(&context()), deadline())
        .await
        .err()
        .unwrap();
    assert!(refused.to_string().contains("capacity unavailable"));
    assert_eq!(store.stop_intents.slots.available_permits(), 2);
    assert_eq!(store.history_controls.slots.available_permits(), 2);
    assert_eq!(store.journal_read_capacity_available(), 4);
    drop(locked);
    available(&store).await;
    assert_eq!(
        store
            .input_admissions
            .started
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert!(store.list().unwrap().is_empty());
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_does_not_wait_for_blocked_input_and_closing_prevents_its_write() {
    let store = JobStore::in_memory().unwrap();
    let engine = TaskEngine::with_store(EventBus::new(10), store.clone());
    let changes = store.with_test_journal_lock(|db| db.total_changes());
    let locked = hold(store.clone()).await;
    let writing = engine.clone();
    let input = plan(&context());
    let request = tokio::spawn(async move { writing.admit_input_before(input, deadline()).await });
    started(&store).await;
    let began = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(1), engine.shutdown())
        .await
        .unwrap();
    assert!(began.elapsed() < Duration::from_secs(1));
    assert_eq!(store.input_admissions.slots.available_permits(), 1);
    drop(locked);
    let error = request.await.unwrap().err().unwrap();
    assert!(error.to_string().contains("stopping"));
    available(&store).await;
    assert!(store.list().unwrap().is_empty());
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
}

#[tokio::test(flavor = "current_thread")]
async fn invalid_or_expired_input_never_enters_worker_and_last_write_check_is_required() {
    let store = JobStore::in_memory().unwrap();
    let engine = TaskEngine::with_store(EventBus::new(10), store.clone());
    let mut input = plan(&context());
    input.status = crate::task::PlanStatus::Cancelled;
    assert!(engine.admit_input_before(input, deadline()).await.is_err());
    assert!(
        engine
            .admit_input_before(plan(&context()), Instant::now())
            .await
            .is_err()
    );
    assert!(store.input_admissions.sender.lock().unwrap().is_none());
    assert_eq!(store.input_admissions.slots.available_permits(), 2);
    let checks = std::cell::Cell::new(0);
    let changes = store.with_test_journal_lock(|db| db.total_changes());
    let result = store.admit_request_checked(plan(&context()), || {
        checks.set(checks.get() + 1);
        anyhow::ensure!(checks.get() < 3, "Final input write was revoked");
        Ok(())
    });
    assert!(result.err().unwrap().to_string().contains("revoked"));
    assert_eq!(checks.get(), 3);
    assert!(store.list().unwrap().is_empty());
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
}
