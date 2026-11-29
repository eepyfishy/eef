use super::*;
use crate::{
    event::EventBus,
    jobs::JobStore,
    request_planning::{self, PlanningCommand},
    task::PlanStatus,
};
use serde_json::json;
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

fn engine() -> Arc<TaskEngine> {
    TaskEngine::new(EventBus::new(20))
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

#[derive(Clone)]
enum Edit {
    Compile {
        saved: Plan,
        command: PlanningCommand,
        compiled: Plan,
    },
    Approve {
        command: PlanningCommand,
        record: crate::request_approval::ApprovalRecord,
    },
}
impl Edit {
    fn apply(self, plan: &mut Plan) -> Result<bool> {
        match self {
            Self::Compile {
                saved,
                command,
                compiled,
            } => request_planning::checkpoint_compilation(plan, &saved, &command, compiled, None),
            Self::Approve { command, record } => crate::request_approval::checkpoint(
                plan,
                &command,
                record,
                eefn::protocol::now_ms(),
            ),
        }
    }
}
fn compilation(engine: &TaskEngine) -> (Plan, Edit) {
    let saved = request_planning::tests::review(engine);
    let compiled = request_planning::tests::compiled(&saved);
    let record = compiled.planning.as_ref().unwrap();
    let command = PlanningCommand::Compile {
        id: saved.plan_id.clone(),
        expected_revision: saved.revision,
        operation_id: record.operation_id.clone(),
        input: record.input.clone(),
    };
    (
        saved.clone(),
        Edit::Compile {
            saved,
            command,
            compiled,
        },
    )
}
fn approval(engine: &TaskEngine) -> (Plan, Edit) {
    let plan = crate::request_approval::tests::compiled(engine);
    let command = crate::request_approval::tests::command(&plan);
    let record = crate::request_approval::tests::record(&command);
    (plan, Edit::Approve { command, record })
}
async fn write(engine: &TaskEngine, id: String, edit: Edit, end: Instant) -> Result<(Plan, bool)> {
    engine
        .planning_checkpoint_before(
            id,
            "Exact planning test checkpoint; no dispatch",
            end,
            move |plan| edit.apply(plan),
        )
        .await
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
            .planning_writes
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
        while store.planning_writes.slots.available_permits() != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

fn session_command(plan: &Plan) -> crate::workload_jobs::ApprovalCommand {
    crate::workload_jobs::ApprovalCommand {
        id: plan.plan_id.clone(),
        expected_revision: plan.revision,
        operation_id: uuid::Uuid::new_v4().to_string(),
        plan_sha256: plan.planning.as_ref().unwrap().plan_sha256.clone(),
        valid_for_ms: 120000,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn session_approval_uses_the_native_checkpoint_and_reuses_without_renewal_or_dispatch() {
    let engine = engine();
    let (saved, _) = crate::workload_jobs::tests::planned(&engine);
    let command = session_command(&saved);
    let issuer = "a".repeat(64);
    let (approved, reused) = crate::workload_jobs::approve_before(
        &engine,
        saved.clone(),
        command.clone(),
        issuer.clone(),
        deadline(),
    )
    .await
    .unwrap();
    assert!(!reused);
    assert_eq!(approved.status, PlanStatus::Approved);
    assert_eq!(approved.revision, saved.revision + 1);
    assert!(approved.execution.is_none() && approved.results.is_empty());
    let changes = engine.store.with_test_journal_lock(|db| db.total_changes());
    // This source predates the first checkpoint, exercising a concurrent exact
    // approval rather than merely reading an already-approved snapshot.
    let (same, reused) = crate::workload_jobs::approve_before(
        &engine,
        saved.clone(),
        command.clone(),
        issuer.clone(),
        deadline(),
    )
    .await
    .unwrap();
    assert!(reused);
    assert_eq!(json!(same), json!(approved));
    let mut conflict = command.clone();
    conflict.valid_for_ms += 1;
    assert!(
        crate::workload_jobs::approve_before(&engine, saved.clone(), conflict, issuer, deadline())
            .await
            .is_err()
    );
    assert!(
        crate::workload_jobs::approve_before(&engine, saved, command, "b".repeat(64), deadline())
            .await
            .is_err()
    );
    assert_eq!(
        engine.store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
    assert_eq!(
        json!(engine.store.get(&approved.plan_id).unwrap()),
        json!(approved)
    );
    assert!(engine.run_plan(approved).await.is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn session_approval_abandoned_and_expired_waiters_keep_capacity_without_a_late_checkpoint() {
    let engine = engine();
    let (saved, _) = crate::workload_jobs::tests::planned(&engine);
    let command = session_command(&saved);
    let before = json!(saved);
    let changes = engine.store.with_test_journal_lock(|db| db.total_changes());
    let locked = hold(engine.store.clone()).await;
    let writing = engine.clone();
    let source = saved.clone();
    let operation = command.clone();
    let first = tokio::spawn(async move {
        crate::workload_jobs::approve_before(
            &writing,
            source,
            operation,
            "a".repeat(64),
            deadline(),
        )
        .await
    });
    started(&engine.store).await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    assert_eq!(engine.store.planning_writes.slots.available_permits(), 1);
    let began = std::time::Instant::now();
    let second = crate::workload_jobs::approve_before(
        &engine,
        saved.clone(),
        command.clone(),
        "a".repeat(64),
        Instant::now() + Duration::from_millis(20),
    )
    .await
    .unwrap_err();
    assert!(second.to_string().contains("unconfirmed"));
    assert!(began.elapsed() < Duration::from_secs(1));
    assert_eq!(engine.store.planning_writes.slots.available_permits(), 0);
    let busy = crate::workload_jobs::approve_before(
        &engine,
        saved.clone(),
        command,
        "a".repeat(64),
        deadline(),
    )
    .await
    .unwrap_err();
    assert!(busy.to_string().contains("capacity unavailable"));
    assert_eq!(engine.store.stop_intents.slots.available_permits(), 2);
    assert_eq!(engine.store.input_admissions.slots.available_permits(), 2);
    assert_eq!(engine.store.review_writes.slots.available_permits(), 2);
    drop(locked);
    available(&engine.store).await;
    assert_eq!(json!(engine.store.get(&saved.plan_id).unwrap()), before);
    assert_eq!(
        engine.store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
}

#[test]
fn session_approval_rechecks_its_original_validity_under_the_journal_without_renewal() {
    let engine = engine();
    let (saved, _) = crate::workload_jobs::tests::planned(&engine);
    let command = session_command(&saved);
    let record = crate::workload_jobs::prepare_approval(&saved, &command, &"a".repeat(64))
        .unwrap()
        .unwrap();
    let before = json!(saved);
    let changes = engine.store.with_test_journal_lock(|db| db.total_changes());
    for now in [record.approved_at_ms - 1, record.expires_at_ms] {
        let outcome = engine.store.edit_current(
            &saved.plan_id,
            "Invalid session approval time",
            || Ok(()),
            |plan| {
                crate::workload_jobs::checkpoint_approval(
                    plan,
                    &saved,
                    &command,
                    record.clone(),
                    now,
                )
            },
        );
        assert!(
            outcome
                .unwrap_err()
                .to_string()
                .contains("validity changed")
        );
        assert_eq!(json!(engine.store.get(&saved.plan_id).unwrap()), before);
        assert_eq!(
            engine.store.with_test_journal_lock(|db| db.total_changes()),
            changes
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn planning_compilation_and_owner_approval_keep_exact_receipts_without_execution() {
    let engine = engine();
    let (saved, compile) = compilation(&engine);
    let id = saved.plan_id.clone();
    let (compiled, reused) = write(&engine, id.clone(), compile.clone(), deadline())
        .await
        .unwrap();
    assert!(!reused);
    assert_eq!(compiled.status, PlanStatus::AwaitingApproval);
    assert_eq!(compiled.revision, saved.revision + 1);
    assert_eq!(compiled.goal.request_context, saved.goal.request_context);
    let changes = engine.store.with_test_journal_lock(|db| db.total_changes());
    let (same, reused) = write(&engine, id.clone(), compile, deadline())
        .await
        .unwrap();
    assert!(reused);
    assert_eq!(json!(same), json!(compiled));
    assert_eq!(
        engine.store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
    let command = crate::request_approval::tests::command(&compiled);
    let record = crate::request_approval::tests::record(&command);
    let approve = Edit::Approve {
        command: command.clone(),
        record,
    };
    let (approved, reused) = write(&engine, id.clone(), approve.clone(), deadline())
        .await
        .unwrap();
    assert!(!reused);
    assert_eq!(approved.status, PlanStatus::Approved);
    assert_eq!(approved.revision, compiled.revision + 1);
    assert_eq!(
        approved.planning.as_ref().unwrap().plan_sha256,
        compiled.planning.as_ref().unwrap().plan_sha256
    );
    let changes = engine.store.with_test_journal_lock(|db| db.total_changes());
    let (same, reused) = write(&engine, id.clone(), approve, deadline())
        .await
        .unwrap();
    assert!(reused);
    assert_eq!(json!(same), json!(approved));
    let mut conflict = command;
    if let PlanningCommand::Approve { operation_id, .. } = &mut conflict {
        *operation_id = uuid::Uuid::new_v4().to_string();
    }
    let record = crate::request_approval::tests::record(&conflict);
    assert!(
        write(
            &engine,
            id.clone(),
            Edit::Approve {
                command: conflict,
                record
            },
            deadline()
        )
        .await
        .is_err()
    );
    assert_eq!(
        engine.store.with_test_journal_lock(|db| db.total_changes()),
        changes
    );
    assert_eq!(json!(engine.store.get(&id).unwrap()), json!(approved));
    assert!(approved.execution.is_none() && approved.results.is_empty());
    assert!(engine.run_plan(approved).await.is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn compilation_and_approval_discard_abandoned_writes_and_keep_actual_capacity() {
    for approve in [false, true] {
        let engine = engine();
        let (saved, edit) = if approve {
            approval(&engine)
        } else {
            compilation(&engine)
        };
        let before = json!(saved);
        let changes = engine.store.with_test_journal_lock(|db| db.total_changes());
        let id = saved.plan_id;
        let locked = hold(engine.store.clone()).await;
        let first_engine = engine.clone();
        let first_id = id.clone();
        let first_edit = edit.clone();
        let first =
            tokio::spawn(
                async move { write(&first_engine, first_id, first_edit, deadline()).await },
            );
        started(&engine.store).await;
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        assert_eq!(engine.store.planning_writes.slots.available_permits(), 1);
        let began = std::time::Instant::now();
        let result = write(
            &engine,
            id.clone(),
            edit.clone(),
            Instant::now() + Duration::from_millis(20),
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("unconfirmed"));
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "Native wait blocked the async timer"
        );
        assert_eq!(engine.store.planning_writes.slots.available_permits(), 0);
        assert!(
            write(&engine, id.clone(), edit, deadline())
                .await
                .unwrap_err()
                .to_string()
                .contains("capacity unavailable")
        );
        for queue in [
            &engine.store.stop_intents,
            &engine.store.history_controls,
            &engine.store.input_admissions,
            &engine.store.review_writes,
        ] {
            assert_eq!(queue.slots.available_permits(), 2);
        }
        assert_eq!(engine.store.journal_read_capacity_available(), 4);
        drop(locked);
        available(&engine.store).await;
        assert_eq!(json!(engine.store.get(&id).unwrap()), before);
        assert_eq!(
            engine.store.with_test_journal_lock(|db| db.total_changes()),
            changes
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_does_not_join_planning_storage_or_authorize_a_queued_checkpoint() {
    for approve in [false, true] {
        let engine = engine();
        let (saved, edit) = if approve {
            approval(&engine)
        } else {
            compilation(&engine)
        };
        let before = json!(saved);
        let id = saved.plan_id;
        let changes = engine.store.with_test_journal_lock(|db| db.total_changes());
        let locked = hold(engine.store.clone()).await;
        let writing = engine.clone();
        let job = id.clone();
        let request = tokio::spawn(async move { write(&writing, job, edit, deadline()).await });
        started(&engine.store).await;
        let began = std::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(1), engine.shutdown())
            .await
            .unwrap();
        assert!(began.elapsed() < Duration::from_secs(1));
        assert_eq!(engine.store.planning_writes.slots.available_permits(), 1);
        drop(locked);
        assert!(
            request
                .await
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("stopping")
        );
        available(&engine.store).await;
        assert_eq!(json!(engine.store.get(&id).unwrap()), before);
        assert_eq!(
            engine.store.with_test_journal_lock(|db| db.total_changes()),
            changes
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn final_planning_check_rejects_changed_and_unchanged_results_after_observation_closes() {
    for changed in [false, true] {
        let engine = engine();
        let saved = request_planning::tests::review(&engine);
        let before = json!(saved);
        let id = saved.plan_id;
        let changes = engine.store.with_test_journal_lock(|db| db.total_changes());
        let (ready, entered) = oneshot::channel();
        let (release, waiting) = mpsc::channel();
        let writing = engine.clone();
        let job = id.clone();
        let request = tokio::spawn(async move {
            writing
                .planning_checkpoint_before(job, "No late planning result", deadline(), move |_| {
                    ready.send(()).unwrap();
                    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
                    Ok(changed)
                })
                .await
        });
        entered.await.unwrap();
        // Closing the observer after edit entry must still fail the final
        // currency check before either the UPDATE or an unchanged receipt.
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        release.send(()).unwrap();
        available(&engine.store).await;
        assert_eq!(json!(engine.store.get(&id).unwrap()), before);
        assert_eq!(
            engine.store.with_test_journal_lock(|db| db.total_changes()),
            changes
        );
    }
}

#[test]
fn runtime_drop_retains_the_actual_planning_journal_until_native_work_ends() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("owner.db");
    drop(rusqlite::Connection::open(&path).unwrap());
    let store = JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
    let engine = TaskEngine::with_store(EventBus::new(20), store.clone());
    let (saved, edit) = compilation(&engine);
    let before = json!(saved);
    let id = saved.plan_id;
    let retired = store.retirement();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (ready, entered) = oneshot::channel();
    let (release, waiting) = mpsc::channel();
    runtime.block_on(async {
        let writing = engine.clone();
        let job = id.clone();
        tokio::spawn(async move {
            writing
                .planning_checkpoint_before(
                    job,
                    "Owned native planning lifetime",
                    deadline(),
                    move |plan| {
                        ready.send(()).unwrap();
                        waiting.recv_timeout(Duration::from_secs(10)).unwrap();
                        edit.apply(plan)
                    },
                )
                .await
        });
        entered.await.unwrap();
    });
    let began = std::time::Instant::now();
    drop(runtime);
    assert!(began.elapsed() < Duration::from_secs(1));
    assert_eq!(store.planning_writes.slots.available_permits(), 1);
    drop(engine);
    drop(store);
    // The native checkpoint is now the only owner. No lock-holder fixture
    // retains another Arc<JobStore> that could explain the failed reopen.
    assert!(JobStore::open(&path, 500, 64 * 1024 * 1024).is_err());
    release.send(()).unwrap();
    let observer = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    observer
        .block_on(retired.wait(Duration::from_secs(2)))
        .unwrap();
    let reopened = JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
    assert_eq!(json!(reopened.get(&id).unwrap()), before);
}

#[tokio::test(flavor = "current_thread")]
async fn public_owner_and_origin_planning_reads_leave_timers_and_engine_closing_responsive() {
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
    let (saved, edit) = compilation(&runtime.engine);
    let Edit::Compile {
        command: compile, ..
    } = edit
    else {
        unreachable!()
    };
    let future = request_planning::tests::compiled(&saved);
    let approve = crate::request_approval::tests::command(&future);
    let before = json!(saved);
    let id = saved.plan_id;
    let changes = runtime
        .engine
        .store
        .with_test_journal_lock(|db| db.total_changes());
    let locked = hold(runtime.engine.store.clone()).await;
    let began = std::time::Instant::now();
    let mut pending = Vec::new();
    for command in [
        PlanningCommand::Inspect { id: id.clone() },
        compile,
        approve,
    ] {
        let owner = runtime.clone();
        pending.push(tokio::spawn(async move {
            owner
                .planning_command(request_planning::PlanningRequest {
                    schema_version: 1,
                    expected_runtime_id: owner.instance_id.clone(),
                    command,
                })
                .await
        }));
    }
    let origin = runtime.clone();
    let job = id.clone();
    let context = saved.goal.request_context.clone().unwrap();
    pending.push(tokio::spawn(async move {
        origin
            .origin_planning_command(
                eefn::request_planning::PlanningCommand::CompileSaved {
                    id: job,
                    expected_revision: saved.revision,
                },
                &context,
            )
            .await
    }));
    tokio::time::timeout(Duration::from_secs(1), async {
        while runtime.engine.store.journal_read_capacity_available() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(1),
        "Public planning blocked the async runtime"
    );
    for request in pending {
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
    }
    let stopping = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(1), runtime.engine.shutdown())
        .await
        .unwrap();
    assert!(stopping.elapsed() < Duration::from_secs(1));
    drop(locked);
    tokio::time::timeout(Duration::from_secs(2), async {
        while runtime.engine.store.journal_read_capacity_available() != 4 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(json!(runtime.engine.store.get(&id).unwrap()), before);
    assert_eq!(
        runtime
            .engine
            .store
            .with_test_journal_lock(|db| db.total_changes()),
        changes
    );
    assert!(
        runtime
            .engine
            .store
            .planning_writes
            .sender
            .lock()
            .unwrap()
            .is_none()
    );
    // Full runtime shutdown also checkpoints automation timers synchronously;
    // that separate path is not covered by this planning-reader guarantee.
    runtime.shutdown().await;
}
