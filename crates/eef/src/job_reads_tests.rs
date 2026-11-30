use super::*;
use crate::task::{Goal, TaskPlanner};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[tokio::test(flavor = "current_thread")]
async fn concrete_authoring_entrypoint_shares_contended_reads_but_validates_each_input() {
    let (_dir, runtime, input, context, saved) = concrete_receipt_fixture(true).await;
    let store = runtime.engine.store.clone();
    let before = json!(saved);
    let prior = store.authoring_read_stats();
    let changes = store.with_test_journal_lock(|db| db.total_changes());
    let (held, ready) = hold(store.clone());
    ready.await.unwrap();
    let mut requests = Vec::new();
    for index in 0..8 {
        let owner = runtime.clone();
        let mut input = input.clone();
        if index % 2 == 1 {
            input.title.push_str(" conflicting");
        }
        let context = context.clone();
        requests.push(tokio::spawn(async move {
            owner.origin_concrete_request(input, &context).await
        }));
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        while store.authoring_read_stats().0 != prior.0 + 1 || store.authoring_read_stats().3 != 24
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(
        Duration::from_secs(1),
        tokio::time::sleep(Duration::from_millis(20)),
    )
    .await
    .unwrap();
    assert_eq!(store.authoring_read_stats().1, prior.1);
    assert_eq!(store.journal_read_capacity_available(), 4);
    drop(held);
    for (index, task) in requests.into_iter().enumerate() {
        let report = task.await.unwrap();
        if index % 2 == 1 {
            assert!(
                report.is_err(),
                "A shared historical read must not share caller input authority"
            );
        } else {
            let report = report.unwrap();
            assert_eq!(report["creation_reused"], true);
            assert_eq!(report["job"], crate::jobs::view(&saved, true));
            assert_eq!(report["execution_authorized"], false);
            assert_eq!(report["dispatched"], false);
        }
    }
    assert_eq!(store.authoring_read_stats().1, prior.1 + 1);
    assert_eq!(json!(store.get(&saved.plan_id).unwrap()), before);
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
}

#[tokio::test(flavor = "current_thread")]
async fn stored_result_entrypoint_keeps_timers_responsive_and_cancelled_reads_accounted() {
    let (_dir, runtime, _, _, _) = concrete_receipt_fixture(true).await;
    let (plan, grant, _) = crate::request_execution::tests::issued(&runtime.engine);
    let before = json!(runtime.engine.store.get(&plan.plan_id).unwrap());
    let prior_reads = runtime.engine.store.journal_reads_started();
    let (held, ready) = hold(runtime.engine.store.clone());
    ready.await.unwrap();
    let worker = runtime.clone();
    let task = tokio::spawn(async move {
        worker
            .inspect_stored_result(
                eefn::request_stored_result::Command {
                    id: plan.plan_id,
                    grant_id: grant.grant_id,
                },
                Some(grant.request_context.origin_node()),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while runtime.engine.store.journal_reads_started() == prior_reads {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(
        Duration::from_secs(1),
        tokio::time::sleep(Duration::from_millis(20)),
    )
    .await
    .unwrap();
    assert_eq!(runtime.engine.store.journal_read_capacity_available(), 3);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(
        runtime.engine.store.journal_read_capacity_available(),
        3,
        "Only the actual native read can retire its slot"
    );
    drop(held);
    tokio::time::timeout(Duration::from_secs(2), async {
        while runtime.engine.store.journal_read_capacity_available() != 4 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        json!(
            runtime
                .engine
                .store
                .get(before["plan_id"].as_str().unwrap())
                .unwrap()
        ),
        before
    );
}

#[tokio::test(flavor = "current_thread")]
async fn reviewed_execution_initial_snapshot_bounds_observation_without_late_admission() {
    for abandoned in [true, false] {
        let (_dir, runtime, _, _, _) = concrete_receipt_fixture(true).await;
        let store = runtime.engine.store.clone();
        let (plan, _, _) = crate::request_execution::tests::issued(&runtime.engine);
        let command = plan.execution.as_ref().unwrap().command.clone();
        command
            .validate()
            .expect("Fixture must reach execution snapshot admission");
        let before = json!(plan);
        let changes = store.with_test_journal_lock(|db| db.total_changes());
        let starts = store.journal_reads_started();
        let queries = store.reads.snapshot_queries.load(Ordering::SeqCst);
        let (held, ready) = hold(store.clone());
        ready.await.unwrap();

        let mut invalid = command.clone();
        invalid.expected_revision = 0;
        assert!(runtime.execute_reviewed(invalid, None).await.is_err());
        assert_eq!(store.journal_reads_started(), starts);
        assert_eq!(store.journal_read_capacity_available(), CAPACITY);

        let owner = runtime.clone();
        let origin = plan
            .goal
            .request_context
            .as_ref()
            .unwrap()
            .origin_node()
            .to_owned();
        let waiting =
            tokio::spawn(async move { owner.execute_reviewed(command, Some(&origin)).await });
        tokio::time::timeout(Duration::from_secs(3), async {
            while store.journal_reads_started() == starts {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("Initial execution snapshot did not enter its native worker");
        tokio::time::timeout(
            Duration::from_secs(1),
            tokio::time::sleep(Duration::from_millis(20)),
        )
        .await
        .expect("Initial snapshot blocked the async runtime");
        assert_eq!(store.journal_read_capacity_available(), CAPACITY - 1);
        assert_eq!(store.reads.snapshot_queries.load(Ordering::SeqCst), queries);
        // This read must not own the active gate while waiting on the journal.
        runtime.engine.begin_shutdown();
        if abandoned {
            waiting.abort();
            assert!(waiting.await.unwrap_err().is_cancelled());
        } else {
            let error = tokio::time::timeout(Duration::from_secs(6), waiting)
                .await
                .expect("Execution snapshot did not honor its original five-second bound")
                .unwrap()
                .unwrap_err();
            assert!(error.to_string().contains("deadline"));
        }
        assert_eq!(
            store.journal_read_capacity_available(),
            CAPACITY - 1,
            "The actual native reader still owns capacity after its observer leaves"
        );
        assert_eq!(store.reads.snapshot_queries.load(Ordering::SeqCst), queries);
        drop(held);
        tokio::time::timeout(Duration::from_secs(3), async {
            while store.journal_read_capacity_available() != CAPACITY {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            store.reads.snapshot_queries.load(Ordering::SeqCst),
            queries,
            "An abandoned initial snapshot cannot query after obtaining the journal"
        );
        assert_eq!(json!(store.get(&plan.plan_id).unwrap()), before);
        assert_eq!(
            store.with_test_journal_lock(|db| db.total_changes()),
            changes
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn reviewed_execution_snapshot_preserves_origin_and_exact_offline_receipt_reuse() {
    let (_dir, runtime, _, _, _) = concrete_receipt_fixture(true).await;
    let store = runtime.engine.store.clone();
    let (plan, _, _) = crate::request_execution::tests::issued(&runtime.engine);
    let command = plan.execution.as_ref().unwrap().command.clone();
    command.validate().unwrap();
    let origin = plan
        .goal
        .request_context
        .as_ref()
        .unwrap()
        .origin_node()
        .to_owned();
    let before = json!(plan);
    let changes = store.with_test_journal_lock(|db| db.total_changes());
    runtime.engine.begin_shutdown();
    // Retained receipt reuse remains read-only, including after closing and
    // without any connected provider session. It cannot restart a driver.
    for actor in [None, Some(origin.as_str())] {
        let reused = runtime
            .execute_reviewed(command.clone(), actor)
            .await
            .unwrap();
        assert_eq!(reused["reused"], true);
        assert_eq!(reused["persisted"], true);
        assert_eq!(reused["automatically_retried"], false);
        assert!(eefn::request_execution::confirmed(
            &reused,
            &command,
            actor,
            Some(&runtime.instance_id)
        ));
    }
    assert!(
        runtime
            .execute_reviewed(command.clone(), Some("other-origin"))
            .await
            .is_err()
    );
    let mut conflict = command.clone();
    conflict.operation_id = uuid::Uuid::new_v4().to_string();
    assert!(
        runtime
            .execute_reviewed(conflict, Some(&origin))
            .await
            .is_err()
    );
    assert_eq!(json!(store.get(&plan.plan_id).unwrap()), before);
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
    assert_eq!(store.journal_read_capacity_available(), CAPACITY);
}

struct HeldLock {
    release: Option<mpsc::SyncSender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Drop for HeldLock {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread.join().expect("Synthetic lock holder failed");
        }
    }
}
fn hold(store: Arc<JobStore>) -> (HeldLock, oneshot::Receiver<()>) {
    let (ready, observed) = oneshot::channel();
    let (release, waiting) = mpsc::sync_channel(1);
    let thread = std::thread::spawn(move || {
        let _guard = store.connection.lock().unwrap();
        let _ = ready.send(());
        // Finite test-only fallback; never a production I/O allowance.
        let _ = waiting.recv_timeout(Duration::from_secs(15));
    });
    (
        HeldLock {
            release: Some(release),
            thread: Some(thread),
        },
        observed,
    )
}
async fn started(store: &JobStore) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while store.reads.started.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("Owned read worker did not enter the journal query");
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

async fn abandoned_snapshot_checks_after_journal_wait(stored_result: bool) {
    for cancel in [true, false] {
        let store = JobStore::in_memory().unwrap();
        let id = uuid::Uuid::new_v4().simple().to_string();
        let grant_id = uuid::Uuid::new_v4().to_string();
        eefn::request_stored_result::Command {
            id: id.clone(),
            grant_id: grant_id.clone(),
        }
        .validate()
        .expect("Stored-result fixture must reach native read admission");
        let (held, ready) = hold(store.clone());
        ready.await.unwrap();
        let reading = store.clone();
        // Allow the native worker to start even on a busy hosted runner. The
        // observation still expires while the separate holder owns the lock.
        let end = Instant::now() + Duration::from_secs(3);
        let task = tokio::spawn(async move {
            if stored_result {
                reading
                    .stored_result_before(
                        eefn::request_stored_result::Command { id, grant_id },
                        None,
                        uuid::Uuid::new_v4().to_string(),
                        end,
                    )
                    .await
                    .map(|_| ())
            } else {
                reading.get_before(&id, end).await.map(|_| ())
            }
        });
        started(&store).await;
        tokio::time::timeout(
            Duration::from_secs(1),
            tokio::time::sleep(Duration::from_millis(20)),
        )
        .await
        .unwrap();
        assert!(!task.is_finished());
        assert_eq!(store.reads.snapshot_queries.load(Ordering::SeqCst), 0);
        if cancel {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        } else {
            let error = tokio::time::timeout(Duration::from_secs(4), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert!(error.to_string().contains("deadline elapsed"));
        }
        assert_eq!(
            store.reads.slots.available_permits(),
            CAPACITY - 1,
            "Observer departure cannot release native ownership"
        );
        drop(held);
        tokio::time::timeout(Duration::from_secs(2), async {
            while store.reads.slots.available_permits() != CAPACITY {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            store.reads.snapshot_queries.load(Ordering::SeqCst),
            0,
            "A contended native snapshot must not query after abandonment"
        );
        // The cancelled read did not poison the worker or hide missing rows.
        let fresh = store
            .get_before(&uuid::Uuid::new_v4().to_string(), deadline())
            .await
            .unwrap_err();
        assert!(fresh.to_string().contains("Job not found"));
        assert_eq!(store.reads.snapshot_queries.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn abandoned_get_snapshot_cannot_query_after_a_contended_lock() {
    abandoned_snapshot_checks_after_journal_wait(false).await;
}

#[tokio::test(flavor = "current_thread")]
async fn abandoned_stored_result_snapshot_cannot_query_after_a_contended_lock() {
    abandoned_snapshot_checks_after_journal_wait(true).await;
}

#[tokio::test(flavor = "current_thread")]
async fn current_snapshot_preserves_valid_and_corrupt_retained_data() {
    let store = JobStore::in_memory().unwrap();
    let plan = TaskPlanner
        .plan(
            serde_json::from_value::<Goal>(json!({
                "description":"Historical snapshot","template":"generate_text",
                "params":{"prompt":"PRIVATE-retained-source"}
            }))
            .unwrap(),
        )
        .unwrap();
    let id = plan.plan_id.clone();
    store.insert(plan).unwrap();
    let expected = json!(store.get(&id).unwrap());
    let before = store.with_test_journal_lock(|db| db.total_changes());
    let read = store.get_before(&id, deadline()).await.unwrap();
    assert_eq!(json!(read), expected);
    assert_eq!(store.reads.snapshot_queries.load(Ordering::SeqCst), 1);
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        before
    );
    store.with_test_journal_lock(|db| {
        db.execute(
            "UPDATE durable_jobs SET plan_json='PRIVATE-corrupt-retained' WHERE job_id=?1",
            [&id],
        )
        .unwrap();
    });
    let corrupt_changes = store.with_test_journal_lock(|db| db.total_changes());
    let refused = store.snapshot_current(&id, &|| false).unwrap_err();
    assert!(refused.to_string().contains("abandoned before its query"));
    assert_eq!(store.reads.snapshot_queries.load(Ordering::SeqCst), 1);
    assert!(store.get_before(&id, deadline()).await.is_err());
    assert_eq!(store.reads.snapshot_queries.load(Ordering::SeqCst), 2);
    let retained = store.with_test_journal_lock(|db| {
        assert_eq!(db.total_changes(), corrupt_changes);
        db.query_row(
            "SELECT plan_json FROM durable_jobs WHERE job_id=?1",
            [&id],
            |row| row.get::<_, String>(0),
        )
        .unwrap()
    });
    assert_eq!(retained, "PRIVATE-corrupt-retained");
}

async fn concrete_receipt_fixture(
    exact_receipt: bool,
) -> (
    tempfile::TempDir,
    Arc<crate::Runtime>,
    eefn::request_submission::ConcreteInput,
    eefn::context::RequestContext,
    crate::task::Plan,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("owner.json");
    std::fs::write(&path, serde_json::to_vec(&json!({
        "node":{"host":"127.0.0.1","port":0,"authentication":{"allow_legacy":false}},
        "update":{"policy":"off"},"python":{"plugins":[]},"firmware":{"repository":dir.path().join("firmware")}
    })).unwrap()).unwrap();
    let runtime = crate::Runtime::initialize(
        crate::config::Config::load(Some(&path)).unwrap(),
        dir.path().join("owner.db"),
        false,
    )
    .await
    .unwrap();
    let (saved, input) = crate::workload_jobs::tests::review_input(
        &runtime.engine,
        crate::workload_jobs::tests::template_input(),
    );
    let draft = saved.request_review.as_ref().unwrap();
    let concrete = eefn::request_submission::ConcreteInput {
        schema_version: 1,
        original_text: draft.original_text.clone(),
        title: draft.current().goal.clone(),
        input: input.clone(),
    };
    let context = saved.goal.request_context.clone().unwrap();
    let operation = if exact_receipt {
        eefn::request_submission::compilation_receipt(
            context.origin_node(),
            context.request_id(),
            &saved.plan_id,
        )
        .unwrap()
    } else {
        uuid::Uuid::new_v4().to_string()
    };
    let command = crate::request_planning::PlanningCommand::Compile {
        id: saved.plan_id.clone(),
        expected_revision: saved.revision,
        operation_id: operation,
        input,
    };
    let compiled = crate::workload_jobs::compile(&runtime.engine, &saved, &command)
        .unwrap()
        .0;
    (dir, runtime, concrete, context, compiled)
}

struct ReadRelease(Option<mpsc::Sender<()>>);
impl Drop for ReadRelease {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            let _ = release.send(());
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn eight_retained_concrete_receipts_inspect_one_snapshot_without_shared_reader_admission() {
    let (_dir, runtime, input, context, saved) = concrete_receipt_fixture(true).await;
    let store = runtime.engine.store.clone();
    let before = json!(saved);
    let changes = store.with_test_journal_lock(|db| db.total_changes());
    // Saturate native read admissions without holding SQLite. Retained concrete
    // receipt inspection already has its validated source snapshot and must not
    // start another planning read merely to serialize the same retained record.
    let (ready, entered) = oneshot::channel();
    let (release, waiting) = mpsc::channel();
    let release = ReadRelease(Some(release));
    let reading = store.clone();
    let first = tokio::spawn(async move {
        reading
            .read_before(
                Instant::now() + Duration::from_secs(10),
                move |_store, _current| {
                    ready.send(()).unwrap();
                    waiting.recv_timeout(Duration::from_secs(10)).unwrap();
                    Ok(())
                },
            )
            .await
    });
    entered.await.unwrap();
    let mut queued = Vec::new();
    for _ in 1..CAPACITY {
        let reading = store.clone();
        queued.push(tokio::spawn(async move {
            reading
                .read_before(
                    Instant::now() + Duration::from_secs(10),
                    |_store, _current| Ok(()),
                )
                .await
        }));
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while store.reads.slots.available_permits() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let began = std::time::Instant::now();
    let replies = futures_util::future::join_all((0..8).map(|index| {
        let owner = runtime.clone();
        let input = input.clone();
        let context = context.clone();
        async move {
            let context = if index % 2 == 0 {
                context
            } else {
                eefn::context::RequestContext::new(
                    context.request_id().into(),
                    context.origin_node().into(),
                    vec!["moved".into()],
                )
                .unwrap()
            };
            owner.origin_concrete_request(input, &context).await
        }
    }))
    .await;
    assert!(began.elapsed() < Duration::from_secs(2));
    for reply in replies {
        let report = reply.unwrap();
        assert_eq!(report["creation_reused"], true);
        assert_eq!(report["plan"]["reused"], true);
        assert_eq!(report["plan"]["id"], saved.plan_id);
        assert_eq!(
            report["plan"]["request_context"],
            json!(saved.goal.request_context)
        );
        assert_eq!(report["job"], crate::jobs::view(&saved, true));
        assert_eq!(report["execution_authorized"], false);
        assert_eq!(report["dispatched"], false);
    }
    assert_eq!(store.reads.slots.available_permits(), 0);
    assert_eq!(store.reads.started.load(Ordering::SeqCst), 1);
    assert_eq!(json!(store.get(&saved.plan_id).unwrap()), before);
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
    drop(release);
    first.await.unwrap().unwrap();
    for task in queued {
        task.await.unwrap().unwrap();
    }
    assert_eq!(store.reads.slots.available_permits(), CAPACITY);
    runtime.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn retained_concrete_receipts_reject_conflicting_sources_and_non_authoring_compilations() {
    for exact_receipt in [true, false] {
        let (_dir, runtime, input, context, saved) = concrete_receipt_fixture(exact_receipt).await;
        let before = json!(saved);
        let store = runtime.engine.store.clone();
        let changes = store.with_test_journal_lock(|db| db.total_changes());
        let supplied = if exact_receipt {
            let mut conflict = input.clone();
            conflict.original_text.push_str(" different intent");
            conflict
        } else {
            input.clone()
        };
        let error = runtime
            .origin_concrete_request(supplied, &context)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("conflicts"));
        let foreign = eefn::context::RequestContext::new(
            context.request_id().into(),
            "foreign-origin".into(),
            vec![],
        )
        .unwrap();
        assert!(
            runtime
                .origin_concrete_request(input, &foreign)
                .await
                .is_err()
        );
        assert_eq!(json!(store.get(&saved.plan_id).unwrap()), before);
        assert_eq!(
            store.with_test_journal_lock(|db| db.total_changes()),
            changes
        );
        assert_eq!(store.reads.started.load(Ordering::SeqCst), 0);
        assert_eq!(store.list().unwrap().len(), 1);
        runtime.shutdown().await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn job_inspection_preserves_origin_filtering_output_and_read_only_operations() {
    let store = JobStore::in_memory().unwrap();
    let engine =
        crate::task::TaskEngine::with_store(crate::event::EventBus::new(10), store.clone());
    let operation = uuid::Uuid::new_v4().to_string();
    let owner =
        eefn::context::RequestContext::new(operation.clone(), "owner".into(), vec![]).unwrap();
    let other = eefn::context::RequestContext::new(
        uuid::Uuid::new_v4().to_string(),
        "other".into(),
        vec![],
    )
    .unwrap();
    let plan = TaskPlanner
        .plan(
            serde_json::from_value::<Goal>(json!({
                "description":"Private synthetic history","template":"generate_text",
                "params":{"prompt":"PRIVATE-input"},"request_context":owner
            }))
            .unwrap(),
        )
        .unwrap();
    let id = plan.plan_id.clone();
    store.insert(plan).unwrap();
    store
        .change(&id, "Synthetic retained completion", |plan| {
            let task = &mut plan.tasks[0];
            let result = crate::task::TaskResult {
                task_id: task.task_id.clone(),
                success: true,
                data: json!({"content":"PRIVATE-output"}),
                error: String::new(),
                error_type: String::new(),
                duration_ms: 1,
                attempts: 1,
            };
            task.result = Some(result.clone());
            task.status = crate::task::TaskStatus::Completed;
            task.attempts = 1;
            plan.results.insert(result.task_id.clone(), result);
            plan.status = crate::task::PlanStatus::Completed;
            Ok(())
        })
        .unwrap();
    let before = json!(store.get(&id).unwrap());
    let changes = store.with_test_journal_lock(|db| db.total_changes());
    for kind in ["jobs.list", "jobs.find", "jobs.get", "jobs.output"] {
        let payload = json!({"id":id,"operation_id":operation,"origin_node":"other"});
        let expected = engine
            .job_request(kind, payload.clone(), Some(owner.clone()))
            .unwrap();
        let actual = engine
            .inspect_job_request(kind, payload.clone(), Some(owner.clone()))
            .await
            .unwrap();
        assert_eq!(actual, expected);
        let denied = engine
            .inspect_job_request(kind, payload, Some(other.clone()))
            .await;
        if matches!(kind, "jobs.list" | "jobs.find") {
            assert_eq!(denied.unwrap()["jobs"], json!([]));
        } else {
            assert!(
                denied
                    .unwrap_err()
                    .to_string()
                    .contains("Job not found for this node")
            );
        }
    }
    assert!(
        engine
            .inspect_job_request("jobs.output", json!({"id":id}), Some(owner))
            .await
            .unwrap()
            .to_string()
            .contains("PRIVATE-output")
    );
    assert_eq!(
        engine
            .inspect_job_request("jobs.get", json!({"id":id}), None)
            .await
            .unwrap(),
        engine
            .job_request("jobs.get", json!({"id":id}), None)
            .unwrap()
    );
    let started = store.journal_reads_started();
    for kind in [
        "jobs.create",
        "jobs.stop",
        "jobs.pause",
        "jobs.resume",
        "jobs.remove",
        "jobs.output.extra",
    ] {
        assert!(
            engine
                .inspect_job_request(kind, json!({"id":id}), None)
                .await
                .unwrap_err()
                .to_string()
                .contains("cannot change jobs")
        );
    }
    assert_eq!(store.journal_reads_started(), started);
    assert_eq!(json!(store.get(&id).unwrap()), before);
    assert_eq!(
        store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_job_inspection_retains_real_capacity_without_blocking_async_timers() {
    let store = JobStore::in_memory().unwrap();
    let engine =
        crate::task::TaskEngine::with_store(crate::event::EventBus::new(10), store.clone());
    let (held, ready) = hold(store.clone());
    ready.await.unwrap();
    let reader = engine.clone();
    let request = tokio::spawn(async move {
        reader
            .inspect_job_request("jobs.get", json!({"id":"missing"}), None)
            .await
    });
    started(&store).await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(!request.is_finished());
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    assert_eq!(store.journal_read_capacity_available(), CAPACITY - 1);
    drop(held);
    tokio::time::timeout(Duration::from_secs(3), async {
        while store.journal_read_capacity_available() != CAPACITY {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(store.with_test_journal_lock(|db| db.total_changes()), 0);
}

#[tokio::test]
async fn reads_keep_exact_history_and_corruption_without_retaining_an_idle_store() {
    let store = JobStore::in_memory().unwrap();
    let plan = TaskPlanner
        .plan(
            serde_json::from_value::<Goal>(json!({
                "description":"Synthetic read history","template":"generate_text",
                "params":{"prompt":"PRIVATE-retained-input"}
            }))
            .unwrap(),
        )
        .unwrap();
    let id = plan.plan_id.clone();
    store.insert(plan).unwrap();
    let before = json!(store.get(&id).unwrap());
    assert_eq!(
        json!(store.get_before(&id, deadline()).await.unwrap()),
        before
    );
    assert_eq!(json!(store.get(&id).unwrap()), before);
    assert!(store.get_before("missing", deadline()).await.is_err());
    store
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE durable_jobs SET plan_json='PRIVATE-damaged' WHERE job_id=?1",
            [&id],
        )
        .unwrap();
    assert!(store.get_before(&id, deadline()).await.is_err());
    let raw: String = store
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT plan_json FROM durable_jobs WHERE job_id=?1",
            [&id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(raw, "PRIVATE-damaged");
    let retired = store.retirement();
    drop(store);
    retired.wait(Duration::from_secs(1)).await.unwrap();
}

#[tokio::test]
async fn blocked_read_keeps_capacity_after_cancel_and_queued_timeout_without_blocking_timers() {
    let store = JobStore::in_memory().unwrap();
    let (locked, ready) = hold(store.clone());
    ready.await.unwrap();
    let first_store = store.clone();
    let first = tokio::spawn(async move {
        first_store
            .get_before("missing", Instant::now() + Duration::from_secs(30))
            .await
    });
    started(&store).await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    assert_eq!(store.reads.slots.available_permits(), CAPACITY - 1);

    let mut queued = Vec::new();
    for _ in 1..CAPACITY {
        let store = store.clone();
        queued.push(tokio::spawn(async move {
            store
                .get_before("missing", Instant::now() + Duration::from_millis(20))
                .await
        }));
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        for read in queued {
            let error = read.await.unwrap().unwrap_err();
            assert!(error.to_string().contains("deadline elapsed"));
        }
    })
    .await
    .expect("SQLite waits blocked the current-thread runtime's timers");
    assert_eq!(store.reads.slots.available_permits(), 0);
    assert!(
        store
            .get_before("missing", deadline())
            .await
            .unwrap_err()
            .to_string()
            .contains("capacity unavailable")
    );
    drop(locked);
    tokio::time::timeout(Duration::from_secs(2), async {
        while store.reads.slots.available_permits() != CAPACITY {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        store.reads.started.load(Ordering::SeqCst),
        1,
        "Expired/cancelled queued reads must never query later"
    );
}

#[tokio::test]
async fn expired_read_never_starts_a_worker_or_queries_the_database() {
    let store = JobStore::in_memory().unwrap();
    let error = store
        .get_before("missing", Instant::now())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("before admission"));
    assert!(store.reads.sender.lock().unwrap().is_none());
    assert_eq!(store.reads.started.load(Ordering::SeqCst), 0);
    assert_eq!(store.reads.slots.available_permits(), CAPACITY);
}

#[tokio::test]
async fn interpreter_inspection_shares_read_capacity_and_keeps_timers_live_during_journal_contention()
 {
    let store = JobStore::in_memory().unwrap();
    let (locked, ready) = hold(store.clone());
    ready.await.unwrap();
    let reading = store.clone();
    let first = tokio::spawn(async move {
        reading
            .interpreter_source_snapshot_before("missing", "input", deadline())
            .await
    });
    started(&store).await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    assert_eq!(store.reads.slots.available_permits(), CAPACITY - 1);
    let mut queued = Vec::new();
    for _ in 1..CAPACITY {
        let reading = store.clone();
        queued.push(tokio::spawn(async move {
            reading
                .interpreter_source_snapshot_before(
                    "missing",
                    "input",
                    Instant::now() + Duration::from_millis(20),
                )
                .await
        }));
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        for read in queued {
            assert!(
                read.await
                    .unwrap()
                    .unwrap_err()
                    .to_string()
                    .contains("deadline elapsed")
            );
        }
    })
    .await
    .expect("Interpreter inspection blocked async timers behind the journal lock");
    assert_eq!(store.reads.slots.available_permits(), 0);
    assert!(
        store
            .get_before("missing", deadline())
            .await
            .unwrap_err()
            .to_string()
            .contains("capacity unavailable")
    );
    assert!(
        store
            .interpreter_source_snapshot_before("missing", "input", deadline())
            .await
            .unwrap_err()
            .to_string()
            .contains("capacity unavailable")
    );
    assert!(
        store
            .interpreter_command_snapshot_before("missing", "input", deadline())
            .await
            .unwrap_err()
            .to_string()
            .contains("capacity unavailable")
    );
    drop(locked);
    tokio::time::timeout(Duration::from_secs(2), async {
        while store.reads.slots.available_permits() != CAPACITY {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(store.reads.started.load(Ordering::SeqCst), 1);
    assert!(store.list().unwrap().is_empty());
    assert!(store.interpreter_allowance_records().unwrap().0.is_empty());
    assert!(
        store
            .interpreter_source_snapshot_before("missing", "input", deadline())
            .await
            .unwrap_err()
            .to_string()
            .contains("Job not found")
    );
    assert_eq!(store.reads.slots.available_permits(), CAPACITY);
}

#[tokio::test]
async fn expired_interpreter_inspection_starts_no_reader_and_preserves_retained_history() {
    let store = JobStore::in_memory().unwrap();
    let error = store
        .interpreter_command_snapshot_before("missing", "input", Instant::now())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("before admission"));
    let error = store
        .interpreter_source_snapshot_before("missing", "input", Instant::now())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("before admission"));
    assert!(store.reads.sender.lock().unwrap().is_none());
    assert_eq!(store.reads.started.load(Ordering::SeqCst), 0);
    assert_eq!(store.reads.slots.available_permits(), CAPACITY);
    let mut plan = TaskPlanner
        .plan(serde_json::from_value::<Goal>(json!({
            "description":"Historical source","template":"generate_text","params":{"prompt":"PRIVATE-source"}
        })).unwrap())
        .unwrap();
    plan.goal.request_context = Some(
        eefn::context::RequestContext::new(
            uuid::Uuid::new_v4().to_string(),
            "input".into(),
            vec![],
        )
        .unwrap(),
    );
    for task in &mut plan.tasks {
        task.request_context = plan.goal.request_context.clone();
    }
    let id = plan.plan_id.clone();
    store.insert(plan).unwrap();
    let expected = json!(store.get(&id).unwrap());
    let (view, attempts) = store
        .interpreter_source_snapshot_before(&id, "input", deadline())
        .await
        .unwrap();
    assert_eq!(json!(view), expected);
    assert!(attempts.is_empty());
    assert!(
        store
            .interpreter_source_snapshot_before(&id, "foreign", deadline())
            .await
            .is_err()
    );
    assert_eq!(json!(store.get(&id).unwrap()), expected);
    let connection = store.connection.lock().unwrap();
    connection
        .execute(
            "UPDATE durable_jobs SET plan_json='PRIVATE-damaged' WHERE job_id=?1",
            [&id],
        )
        .unwrap();
    drop(connection);
    assert!(
        store
            .interpreter_source_snapshot_before(&id, "input", deadline())
            .await
            .is_err()
    );
    let raw: String = store
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT plan_json FROM durable_jobs WHERE job_id=?1",
            [&id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(raw, "PRIVATE-damaged");
    let retired = store.retirement();
    drop(store);
    retired.wait(Duration::from_secs(1)).await.unwrap();
}

#[test]
fn runtime_shutdown_does_not_join_blocked_reads_or_release_the_owned_database_early() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.db");
    drop(rusqlite::Connection::open(&path).unwrap());
    let store = JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
    let retired = store.retirement();
    let (locked, ready) = hold(store.clone());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        ready.await.unwrap();
        let reading = store.clone();
        tokio::spawn(async move { reading.get_before("missing", deadline()).await });
        started(&store).await;
    });
    let stopping = std::time::Instant::now();
    drop(runtime);
    assert!(
        stopping.elapsed() < Duration::from_secs(1),
        "Runtime shutdown joined a blocked SQLite read"
    );
    assert_eq!(store.reads.slots.available_permits(), CAPACITY - 1);
    drop(store);
    assert!(JobStore::open(&path, 500, 64 * 1024 * 1024).is_err());
    drop(locked);
    let observer = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    observer
        .block_on(retired.wait(Duration::from_secs(2)))
        .unwrap();
    let replacement = JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
    assert!(replacement.list().unwrap().is_empty());
}
