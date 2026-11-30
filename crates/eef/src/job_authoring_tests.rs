use super::*;
use crate::{event::EventBus, task::PlanStatus};
use serde_json::json;
use std::{sync::mpsc, time::Duration};

fn context(node: &str) -> RequestContext {
    RequestContext::new(
        uuid::Uuid::new_v4().to_string(),
        node.into(),
        vec!["room".into()],
    )
    .unwrap()
}
fn draft(origin: &RequestContext) -> DraftRecord {
    let input = eefn::request_submission::ConcreteInput {
        schema_version: 1,
        original_text: "Inspect local status".into(),
        title: "Status".into(),
        input: eefn::request_planning::PlanInput {
            schema_version: 1,
            template: "system_info".into(),
            params: json!({}),
            constraints: json!({}),
        },
    };
    DraftRecord {
        schema_version: 1,
        original_text: input.original_text.clone(),
        concrete_input: Some(input.input.clone()),
        audio_source: None,
        workload_source: None,
        camera_source: None,
        proposals: vec![eefn::request_drafts::ProposalRevision {
            operation_id: origin.request_id().into(),
            proposal: input.proposal().unwrap(),
            allowed_capabilities: vec!["system.info".into()],
            at_ms: 1,
            resolution: None,
            preparation: None,
        }],
        answers: vec![],
    }
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}
async fn wait(check: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !check() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("Expected native authoring observation did not arrive");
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
            let _ = waiting.recv_timeout(Duration::from_secs(15));
        })
    });
    observed.await.unwrap();
    Held {
        release: Some(release),
        thread: Some(thread),
    }
}
fn engine(store: Arc<JobStore>) -> Arc<TaskEngine> {
    TaskEngine::with_store(EventBus::new(20), store)
}
fn seed(store: &JobStore, origin: &RequestContext) -> Plan {
    store
        .admit_request(crate::request_drafts::review_plan(draft(origin), origin).unwrap())
        .unwrap()
        .plan
}

#[tokio::test(flavor = "current_thread")]
async fn authoring_lookup_shares_bounded_observers_while_general_readers_are_full() {
    let store = JobStore::in_memory().unwrap();
    let origin = context("origin");
    let saved = seed(&store, &origin);
    let before = json!(saved);
    let changes = store.with_test_journal_lock(|db| db.total_changes());
    let held = hold(store.clone()).await;
    let mut general = Vec::new();
    for _ in 0..4 {
        let reading = store.clone();
        let id = saved.plan_id.clone();
        general.push(tokio::spawn(async move {
            reading.get_before(&id, deadline()).await
        }));
    }
    wait(|| store.journal_read_capacity_available() == 0).await;
    let mut observers = Vec::new();
    for index in 0..MAX_OBSERVERS {
        let reading = store.clone();
        let origin = RequestContext::new(
            origin.request_id().into(),
            origin.origin_node().into(),
            vec![if index % 2 == 0 {
                "room".into()
            } else {
                "moved".into()
            }],
        )
        .unwrap();
        observers.push(tokio::spawn(async move {
            reading
                .retained_authoring_review_before(&origin, deadline())
                .await
        }));
    }
    wait(|| store.authoring_read_stats() == (1, 0, 3, 0)).await;
    tokio::time::timeout(
        Duration::from_secs(1),
        tokio::time::sleep(Duration::from_millis(20)),
    )
    .await
    .unwrap();
    assert!(
        store
            .retained_authoring_review_before(&origin, deadline())
            .await
            .is_err()
    );
    assert_eq!(store.journal_read_capacity_available(), 0);
    drop(held);
    for task in observers {
        assert_eq!(json!(task.await.unwrap().unwrap().unwrap()), before);
    }
    for task in general {
        assert_eq!(json!(task.await.unwrap().unwrap()), before);
    }
    wait(|| store.authoring_read_stats().2 == 4).await;
    assert_eq!(store.authoring_read_stats(), (1, 1, 4, MAX_OBSERVERS));
    assert!(store.authoring_reads.flights.lock().unwrap().is_empty());
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
}

#[tokio::test(flavor = "current_thread")]
async fn abandoned_authoring_lookup_cannot_resurrect_query_or_keep_idle_journal() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("authoring.db");
    drop(rusqlite::Connection::open(&path).unwrap());
    let store = JobStore::open(&path, 20, 1024 * 1024).unwrap();
    let origin = context("origin");
    let held = hold(store.clone()).await;
    let reading = store.clone();
    let key = origin.clone();
    let first = tokio::spawn(async move {
        reading
            .retained_authoring_review_before(&key, deadline())
            .await
    });
    wait(|| store.authoring_read_stats().0 == 1).await;
    first.abort();
    assert!(matches!(first.await, Err(error) if error.is_cancelled()));
    assert_eq!(store.authoring_read_stats(), (1, 0, 3, MAX_OBSERVERS));
    let error = store
        .retained_authoring_review_before(&origin, deadline())
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("abandoned"));
    assert_eq!(store.authoring_read_stats().0, 1);
    drop(held);
    wait(|| store.authoring_read_stats().2 == 4).await;
    assert_eq!(store.authoring_read_stats().1, 0);
    assert!(
        store
            .retained_authoring_review_before(&origin, deadline())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(store.authoring_read_stats().1, 1);
    let retired = store.retirement();
    drop(store);
    retired.wait(Duration::from_secs(2)).await.unwrap();
    let reopened = JobStore::open(&path, 20, 1024 * 1024).unwrap();
    assert!(reopened.list().unwrap().is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn authoring_native_capacity_and_original_deadline_survive_expired_observers() {
    let store = JobStore::in_memory().unwrap();
    let held = hold(store.clone()).await;
    let origin = context("origin");
    let reading = store.clone();
    let key = origin.clone();
    let first = tokio::spawn(async move {
        reading
            .retained_authoring_review_before(&key, Instant::now() + Duration::from_secs(5))
            .await
    });
    wait(|| store.authoring_read_stats().0 == 1).await;
    let mut queued = Vec::new();
    for _ in 1..4 {
        let reading = store.clone();
        let key = context("origin");
        queued.push(tokio::spawn(async move {
            reading
                .retained_authoring_review_before(&key, Instant::now() + Duration::from_secs(10))
                .await
        }));
    }
    wait(|| store.authoring_read_stats().2 == 0).await;
    let reading = store.clone();
    let key = origin.clone();
    let joined = tokio::spawn(async move {
        reading
            .retained_authoring_review_before(&key, Instant::now() + Duration::from_secs(10))
            .await
    });
    wait(|| store.authoring_read_stats().3 == MAX_OBSERVERS - 5).await;
    assert!(
        store
            .retained_authoring_review_before(&context("other"), deadline())
            .await
            .is_err()
    );
    assert!(first.await.unwrap().is_err());
    assert!(
        tokio::time::timeout(Duration::from_secs(1), joined)
            .await
            .unwrap()
            .unwrap()
            .is_err(),
        "A joined observer must retain the original flight deadline"
    );
    assert!(
        store
            .retained_authoring_review_before(&origin, deadline())
            .await
            .is_err()
    );
    assert_eq!(store.authoring_read_stats().2, 0);
    for task in queued {
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
    }
    assert_eq!(
        store.authoring_read_stats().2,
        0,
        "Abandoning observers cannot free actual native work"
    );
    drop(held);
    wait(|| store.authoring_read_stats().2 == 4).await;
    assert_eq!(store.authoring_read_stats().1, 0);
    assert_eq!(store.journal_read_capacity_available(), 4);
}

#[tokio::test(flavor = "current_thread")]
async fn authoring_lookups_separate_origins_and_do_not_hide_unrelated_corruption() {
    let store = JobStore::in_memory().unwrap();
    let one = context("one");
    let two =
        RequestContext::new(one.request_id().into(), "two".into(), vec!["other".into()]).unwrap();
    let first = seed(&store, &one);
    let second = seed(&store, &two);
    let held = hold(store.clone()).await;
    let mut reads = Vec::new();
    for origin in [one.clone(), two.clone()] {
        let reading = store.clone();
        reads.push(tokio::spawn(async move {
            reading
                .retained_authoring_review_before(&origin, deadline())
                .await
        }));
    }
    wait(|| store.authoring_read_stats().3 == MAX_OBSERVERS - 2).await;
    assert_eq!(store.authoring_reads.flights.lock().unwrap().len(), 2);
    drop(held);
    for (read, expected) in reads.into_iter().zip([first.clone(), second]) {
        assert_eq!(
            json!(read.await.unwrap().unwrap().unwrap()),
            json!(expected)
        );
    }
    store.with_test_journal_lock(|db| {
        db.execute(
            "UPDATE durable_jobs SET plan_json='bad-json' WHERE job_id=?1",
            [&first.plan_id],
        )
        .unwrap();
    });
    assert!(
        store
            .retained_authoring_review_before(&two, deadline())
            .await
            .is_err(),
        "Filtering by origin must not bypass existing whole-history validation"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn concrete_review_closing_remains_responsive_while_journal_is_held() {
    let store = JobStore::in_memory().unwrap();
    let owner = engine(store.clone());
    let held = hold(store.clone()).await;
    let writing = owner.clone();
    let origin = context("origin");
    let task = tokio::spawn(async move {
        writing
            .admit_concrete_review_before(draft(&origin), origin, deadline())
            .await
    });
    wait(|| store.authoring_writes.started.load(Ordering::SeqCst) == 1).await;
    tokio::time::timeout(
        Duration::from_secs(1),
        tokio::time::sleep(Duration::from_millis(20)),
    )
    .await
    .unwrap();
    let began = std::time::Instant::now();
    owner.begin_shutdown();
    assert!(
        began.elapsed() < Duration::from_secs(1),
        "Authoring held active admission across storage"
    );
    assert_eq!(store.authoring_writes.slots.available_permits(), 1);
    assert_eq!(store.stop_intents.slots.available_permits(), 2);
    assert_eq!(store.input_admissions.slots.available_permits(), 2);
    assert_eq!(store.review_writes.slots.available_permits(), 2);
    assert_eq!(store.planning_writes.slots.available_permits(), 2);
    drop(held);
    assert!(task.await.unwrap().is_err());
    assert!(store.list().unwrap().is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn concrete_review_entered_sqlite_write_is_unknown_and_can_commit_once_later() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("write.db");
    drop(rusqlite::Connection::open(&path).unwrap());
    let store = JobStore::open(&path, 20, 1024 * 1024).unwrap();
    let owner = engine(store.clone());
    let changes = store.with_test_journal_lock(|db| db.total_changes());
    let blocker = rusqlite::Connection::open(&path).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let origin = context("origin");
    let writing = owner.clone();
    let key = origin.clone();
    let fence = Arc::new(WriteFence::default());
    let native_fence = fence.clone();
    let task = tokio::spawn(async move {
        writing
            .admit_concrete_review_fenced(
                draft(&key),
                key,
                Instant::now() + Duration::from_secs(2),
                native_fence,
            )
            .await
    });
    wait(|| fence.entered()).await;
    let error = tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap()
        .err()
        .unwrap();
    assert!(error.is::<AuthoringUnconfirmed>());
    assert!(crate::runtime::origin_submission_reply("receipt", Err(error)).is_none());
    assert_eq!(store.authoring_writes.slots.available_permits(), 1);
    assert_eq!(
        blocker
            .query_row("SELECT count(*) FROM durable_jobs", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    blocker.execute_batch("ROLLBACK").unwrap();
    wait(|| store.authoring_writes.slots.available_permits() == 2).await;
    let saved = store.retained_authoring_review(&origin).unwrap().unwrap();
    assert_eq!(saved.goal.request_context.as_ref(), Some(&origin));
    assert_eq!(saved.status, PlanStatus::Review);
    assert!(
        saved.tasks.is_empty()
            && saved.execution.is_none()
            && saved.approval.is_none()
            && saved.planning.is_none()
    );
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        changes + 1
    );
    let reused = owner
        .admit_concrete_review_before(draft(&origin), origin, deadline())
        .await
        .unwrap();
    assert!(reused.reused);
    assert_eq!(reused.plan.plan_id, saved.plan_id);
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        changes + 1
    );
}

#[tokio::test(flavor = "current_thread")]
async fn concrete_review_cancellation_and_preclosed_fence_prevent_late_writes() {
    let store = JobStore::in_memory().unwrap();
    let owner = engine(store.clone());
    let changes = store.with_test_journal_lock(|db| db.total_changes());
    let held = hold(store.clone()).await;
    let writing = owner.clone();
    let origin = context("origin");
    let first = tokio::spawn(async move {
        writing
            .admit_concrete_review_before(draft(&origin), origin, deadline())
            .await
    });
    wait(|| store.authoring_writes.started.load(Ordering::SeqCst) == 1).await;
    first.abort();
    assert!(matches!(first.await, Err(error) if error.is_cancelled()));
    let writing = owner.clone();
    let origin = context("origin");
    let queued = tokio::spawn(async move {
        writing
            .admit_concrete_review_before(
                draft(&origin),
                origin,
                Instant::now() + Duration::from_millis(30),
            )
            .await
    });
    assert!(queued.await.unwrap().is_err());
    assert_eq!(store.authoring_writes.slots.available_permits(), 0);
    let origin = context("origin");
    assert!(
        owner
            .admit_concrete_review_before(draft(&origin), origin, deadline())
            .await
            .is_err()
    );
    drop(held);
    wait(|| store.authoring_writes.slots.available_permits() == 2).await;
    let fence = Arc::new(WriteFence::default());
    assert!(!fence.close());
    let origin = context("origin");
    assert!(
        owner
            .admit_concrete_review_fenced(draft(&origin), origin, deadline(), fence)
            .await
            .is_err()
    );
    assert!(store.list().unwrap().is_empty());
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
}

#[tokio::test(flavor = "current_thread")]
async fn compiled_authoring_snapshot_is_fresh_and_cancelled_queries_do_not_run_late() {
    let store = JobStore::in_memory().unwrap();
    let origin = context("origin");
    let saved = seed(&store, &origin);
    let old = store
        .retained_authoring_review_before(&origin, deadline())
        .await
        .unwrap()
        .unwrap();
    let changed = store
        .edit(&saved.plan_id, "Explicit fixture checkpoint", |plan| {
            plan.status = PlanStatus::Cancelled;
            Ok(true)
        })
        .unwrap();
    assert!(changed.revision > old.revision);
    assert_eq!(
        json!(
            store
                .compiled_authoring_before(&saved.plan_id, deadline())
                .await
                .unwrap()
        ),
        json!(changed)
    );
    assert_eq!(
        store
            .authoring_reads
            .compiled_queried
            .load(Ordering::SeqCst),
        1
    );
    let held = hold(store.clone()).await;
    let reading = store.clone();
    let id = saved.plan_id;
    let before = store.authoring_read_stats().0;
    let task =
        tokio::spawn(async move { reading.compiled_authoring_before(&id, deadline()).await });
    wait(|| store.authoring_read_stats().0 > before).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(store.authoring_read_stats().2, 3);
    drop(held);
    wait(|| store.authoring_read_stats().2 == 4).await;
    assert_eq!(
        store
            .authoring_reads
            .compiled_queried
            .load(Ordering::SeqCst),
        1
    );
    assert_eq!(json!(store.get(&changed.plan_id).unwrap()), json!(changed));
}
