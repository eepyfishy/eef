use super::*;
use std::sync::atomic::AtomicUsize;

fn engine() -> Arc<TaskEngine> {
    TaskEngine::new(EventBus::new(20))
}
fn approved(engine: &TaskEngine) -> Plan {
    let (plan, _) = crate::workload_jobs::tests::planned(engine);
    crate::workload_jobs::approve(
        engine,
        &crate::workload_jobs::ApprovalCommand {
            id: plan.plan_id.clone(),
            expected_revision: plan.revision,
            operation_id: Uuid::new_v4().to_string(),
            plan_sha256: plan.planning.as_ref().unwrap().plan_sha256.clone(),
            valid_for_ms: 120000,
        },
        &"a".repeat(64),
    )
    .unwrap()
}

#[test]
fn pending_workload_registration_excludes_duplicate_and_legacy_claims_without_creating_history() {
    let engine = engine();
    let id = Uuid::new_v4().simple().to_string();
    let owner = engine.claim_workload(&id).unwrap();
    assert!(engine.claim_workload(&id).is_err());
    assert!(engine.claim(&id, || Ok(())).is_err());
    assert!(owner.check(&Uuid::new_v4().simple().to_string()).is_err());
    owner.check(&id).unwrap();
    assert!(
        engine.store.get(&id).is_err(),
        "Registration is not a persisted job or issuer"
    );
    drop(owner);
    let next = engine.claim_workload(&id).unwrap();
    next.check(&id).unwrap();
}

#[test]
fn engine_workload_capacity_reuses_original_journal_final_reporting_bound() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jobs.db");
    drop(rusqlite::Connection::open(&path).unwrap());
    let store = crate::jobs::JobStore::open(&path, 1, 1024 * 1024).unwrap();
    let engine = TaskEngine::with_store(EventBus::new(20), store);
    let one = Uuid::new_v4().simple().to_string();
    let two = Uuid::new_v4().simple().to_string();
    let owner = engine.claim_workload(&one).unwrap();
    assert!(engine.claim_workload(&two).is_err());
    drop(owner);
    engine.claim_workload(&two).unwrap();
}

#[test]
fn stopping_preparing_workload_cancels_unissued_plan_without_creating_an_execution() {
    let engine = engine();
    let plan = approved(&engine);
    let owner = engine.claim_workload(&plan.plan_id).unwrap();
    let stopped = engine.cancel(&plan.plan_id).unwrap();
    assert_eq!(stopped.status, PlanStatus::Cancelled);
    assert!(stopped.execution.is_none());
    assert!(
        stopped
            .tasks
            .iter()
            .all(|task| task.status == TaskStatus::Cancelled)
    );
    assert!(owner.check(&plan.plan_id).is_err());
    assert!(
        owner
            .deliver(&plan.plan_id, || panic!("Stop cannot enqueue control"))
            .is_err()
    );
    assert!(
        engine.claim_workload(&plan.plan_id).is_err(),
        "Original guard stays tracked until dropped"
    );
}

#[tokio::test]
async fn public_stop_holds_only_the_target_claim_gate_during_a_contended_sqlite_write() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jobs.db");
    let blocker = rusqlite::Connection::open(&path).unwrap();
    let store = crate::jobs::JobStore::open(&path, 10, 2 * 1024 * 1024).unwrap();
    let engine = TaskEngine::with_store(EventBus::new(20), store);
    let plan = approved(&engine);
    let id = &plan.plan_id;
    let mut changes = engine.stop_changes.subscribe();
    let original = engine.claim_workload(id).unwrap();
    let mut retired = original.stop_receiver();

    // Another connection reserves the real database writer while allowing reads.
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut stop = Box::pin(engine.stop_job_request(id, None));
    tokio::select! {
        biased;
        result = &mut stop => panic!("Stop completed while the SQLite writer was held: {result:?}"),
        result = timeout(Duration::from_secs(2), async {
            // Wait for the worker's actual revocation before probing the mutex.
            // Earlier probes could cause the intentional busy refusal themselves.
            retired.changed().await.unwrap();
            assert!(*retired.borrow());
            loop {
                if engine.active.try_lock().is_ok_and(|active| active.pending_stop_intents.contains(id)) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        }) => result.expect("Stop must release the active-job lock before writing"),
    }
    drop(original);
    assert!(engine.claim_workload(id).is_err());
    assert!(
        engine
            .claim(id, || panic!("A pending stop must exclude admission"))
            .is_err()
    );
    let unrelated = Uuid::new_v4().simple().to_string();
    engine
        .claim_workload(&unrelated)
        .unwrap()
        .check(&unrelated)
        .unwrap();
    assert!(!changes.has_changed().unwrap());

    blocker.execute_batch("ROLLBACK").unwrap();
    let stopped = stop.await.unwrap();
    assert_eq!(stopped["status"], "cancelled");
    changes.changed().await.unwrap();
    assert!(
        !engine
            .active
            .lock()
            .unwrap()
            .pending_stop_intents
            .contains(id)
    );
    assert!(engine.store.get(id).unwrap().execution.is_none());
}

#[tokio::test]
async fn public_stop_refuses_a_contended_active_gate_without_reversing_lock_order() {
    let engine = engine();
    let plan = approved(&engine);
    let owner = engine.claim_workload(&plan.plan_id).unwrap();
    let active = engine.active.lock().unwrap();
    let error = engine
        .stop_job_request(&plan.plan_id, None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Active job control is busy"));
    drop(active);
    owner.check(&plan.plan_id).unwrap();
    assert_eq!(json!(engine.store.get(&plan.plan_id).unwrap()), json!(plan));
}

#[tokio::test]
async fn shutdown_revokes_control_before_waiting_for_original_workload_lifetime() {
    let engine = engine();
    let id = Uuid::new_v4().simple().to_string();
    let owner = engine.claim_workload(&id).unwrap();
    let mut stopping = Box::pin(engine.shutdown());
    tokio::select! {
        biased;
        _=&mut stopping=>panic!("Shutdown returned while original lifetime was held"),
        _=sleep(Duration::from_millis(20))=>{}
    }
    assert!(owner.check(&id).is_err());
    assert!(
        engine
            .claim_workload(&Uuid::new_v4().simple().to_string())
            .is_err()
    );
    drop(owner);
    timeout(Duration::from_secs(1), stopping).await.unwrap();
}

#[tokio::test]
async fn failed_stop_checkpoint_still_revokes_original_control_and_notifies_its_runner() {
    let engine = engine();
    let plan = approved(&engine);
    let owner = engine.claim_workload(&plan.plan_id).unwrap();
    let mut changes = engine.stop_changes.subscribe();
    engine
        .store
        .with_test_journal_lock(|db| db.execute_batch("PRAGMA query_only=ON"))
        .unwrap();
    assert!(engine.cancel(&plan.plan_id).is_err());
    assert!(owner.check(&plan.plan_id).is_err());
    assert!(
        owner
            .deliver(&plan.plan_id, || panic!(
                "Failed persistence cannot reopen control"
            ))
            .is_err()
    );
    timeout(Duration::from_secs(1), changes.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(json!(engine.store.get(&plan.plan_id).unwrap()), json!(plan));
    engine
        .store
        .with_test_journal_lock(|db| db.execute_batch("PRAGMA query_only=OFF"))
        .unwrap();
}

#[tokio::test]
async fn registration_drop_and_engine_quiescence_do_not_wait_on_a_blocked_journal() {
    let engine = engine();
    let plan = approved(&engine);
    let owner = engine.claim_workload(&plan.plan_id).unwrap();
    let store = engine.store.clone();
    let id = plan.plan_id.clone();
    let (release, wait) = std::sync::mpsc::channel();
    let (locked, ready) = tokio::sync::oneshot::channel();
    let blocker = std::thread::spawn(move || {
        store
            .edit(&id, "Held real journal; no mutation", |_| {
                let _ = locked.send(());
                assert!(wait.recv_timeout(Duration::from_secs(8)).is_ok());
                Ok(false)
            })
            .unwrap();
    });
    ready.await.unwrap();
    let start = Instant::now();
    drop(owner);
    assert!(start.elapsed() < Duration::from_secs(1));
    timeout(Duration::from_secs(1), engine.shutdown())
        .await
        .unwrap();
    release.send(()).unwrap();
    blocker.join().unwrap();
    assert_eq!(json!(engine.store.get(&plan.plan_id).unwrap()), json!(plan));
}

#[test]
fn stop_and_control_delivery_have_one_in_memory_order_without_a_storage_lock() {
    let engine = engine();
    let id = Uuid::new_v4().simple().to_string();
    let owner = engine.claim_workload(&id).unwrap();
    let state = owner.state.clone();
    let count = Arc::new(AtomicUsize::new(0));
    let sent = count.clone();
    let delivery_id = id.clone();
    let (release, wait) = std::sync::mpsc::channel();
    let (entered, ready) = std::sync::mpsc::channel();
    let delivery = std::thread::spawn(move || {
        owner
            .deliver(&delivery_id, || {
                entered.send(()).unwrap();
                assert!(wait.recv_timeout(Duration::from_secs(5)).is_ok());
                sent.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .unwrap();
        owner
    });
    ready.recv_timeout(Duration::from_secs(2)).unwrap();
    let (started, stopping) = std::sync::mpsc::channel();
    let cancel = std::thread::spawn(move || {
        started.send(()).unwrap();
        state.cancel();
    });
    stopping.recv_timeout(Duration::from_secs(2)).unwrap();
    release.send(()).unwrap();
    let owner = delivery.join().unwrap();
    cancel.join().unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert!(
        owner
            .deliver(&id, || {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .is_err()
    );
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn runner_retirement_holds_no_admission_while_its_checkpoint_waits_for_the_journal() {
    let engine = engine();
    let (plan, _, _) = crate::request_execution::tests::issued(&engine);
    let id = plan.plan_id.clone();
    let owner = engine.claim(&id, || Ok(())).unwrap();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (locked, holding) = std::sync::mpsc::channel::<()>();
    let holder = {
        let store = engine.store.clone();
        std::thread::spawn(move || {
            store.with_test_journal_lock(|_| {
                locked.send(()).unwrap();
                let _ = released.recv_timeout(Duration::from_secs(15));
            })
        })
    };
    holding.recv().unwrap();
    let retiring = std::thread::spawn(move || drop(owner));
    let marked = std::time::Instant::now();
    while !engine
        .active
        .try_lock()
        .is_ok_and(|active| active.retiring.contains(&id))
    {
        assert!(
            marked.elapsed() < Duration::from_secs(5),
            "Retirement never started"
        );
        std::thread::yield_now();
    }
    // The runner's interrupted checkpoint waits for the journal without the
    // admission gate: other admission proceeds and the retiring ID stays
    // excluded from new claims.
    let (answered, answers) = std::sync::mpsc::channel();
    let probe = {
        let engine = engine.clone();
        let id = id.clone();
        std::thread::spawn(move || {
            let unrelated = Uuid::new_v4().simple().to_string();
            let admitted = engine.claim_workload(&unrelated).is_ok();
            let duplicate = engine.claim(&id, || panic!("A retiring runner excludes admission"));
            answered.send((admitted, duplicate.is_err())).unwrap();
        })
    };
    let (admitted, excluded) = answers
        .recv_timeout(Duration::from_secs(3))
        .expect("Admission waited for a retiring runner's journal checkpoint");
    probe.join().unwrap();
    assert!(admitted && excluded);
    assert!(!engine.active.lock().unwrap().empty());
    // Stop racing the held checkpoint treats the retiring runner as gone and
    // never leaves a stopping job without a runner, whichever write lands first.
    let stopping = {
        let engine = engine.clone();
        let id = id.clone();
        std::thread::spawn(move || engine.cancel(&id).map(|plan| plan.status))
    };
    std::thread::sleep(Duration::from_millis(50));
    release.send(()).unwrap();
    holder.join().unwrap();
    retiring.join().unwrap();
    // After the interrupt, uncertain issued work may refuse Stop; neither
    // order may return a stopping job.
    assert!(!matches!(
        stopping.join().unwrap(),
        Ok(PlanStatus::Stopping)
    ));
    let retired = engine.store.get(&id).unwrap();
    assert!(
        matches!(
            retired.status,
            PlanStatus::Cancelled | PlanStatus::Interrupted
        ),
        "No runner remains to finish {:?}",
        retired.status
    );
    let active = engine.active.lock().unwrap();
    assert!(!active.contains(&id) && active.retiring.is_empty());
}

#[test]
fn finite_receipt_claim_holds_no_admission_while_waiting_for_the_journal() {
    let engine = engine();
    let (plan, _, _) = crate::request_execution::tests::issued(&engine);
    let id = plan.plan_id.clone();
    let before = serde_json::to_value(engine.store.get(&id).unwrap()).unwrap();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (locked, holding) = std::sync::mpsc::channel::<()>();
    let holder = {
        let store = engine.store.clone();
        std::thread::spawn(move || {
            store.with_test_journal_lock(|_| {
                locked.send(()).unwrap();
                let _ = released.recv_timeout(Duration::from_secs(15));
            })
        })
    };
    holding.recv().unwrap();
    let claiming = {
        let engine = engine.clone();
        let id = id.clone();
        std::thread::spawn(move || {
            engine
                .claim_with_policy_receipt(
                    &id,
                    "Receipt claim fixture",
                    "runtime",
                    "issuer",
                    |_| Ok(true),
                )
                .map(|(_, plan)| plan.revision)
        })
    };
    std::thread::sleep(Duration::from_millis(50));
    // The claim waits for the journal without the admission gate, so shutdown
    // closes admission at once; the claim is then refused before writing.
    let (closed, done) = std::sync::mpsc::channel();
    let closing = {
        let engine = engine.clone();
        std::thread::spawn(move || {
            engine.begin_shutdown();
            closed.send(()).unwrap();
        })
    };
    let prompt = done.recv_timeout(Duration::from_secs(3)).is_ok();
    release.send(()).unwrap();
    holder.join().unwrap();
    closing.join().unwrap();
    assert!(
        prompt,
        "Shutdown waited for a finite claim blocked on the journal"
    );
    let error = claiming.join().unwrap().unwrap_err();
    assert!(error.to_string().contains("stopping"), "{error}");
    assert_eq!(
        serde_json::to_value(engine.store.get(&id).unwrap()).unwrap(),
        before
    );
    assert!(engine.active.lock().unwrap().empty());
}

fn hold_journal(
    store: Arc<crate::jobs::JobStore>,
) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (locked, holding) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        store.with_test_journal_lock(|_| {
            locked.send(()).unwrap();
            let _ = released.recv_timeout(Duration::from_secs(15));
        })
    });
    holding.recv().unwrap();
    (release, holder)
}

#[tokio::test(flavor = "current_thread")]
async fn native_finite_claim_and_retirement_never_block_the_async_worker() {
    let engine = engine();
    let (plan, _, _) = crate::request_execution::tests::issued(&engine);
    let id = plan.plan_id.clone();
    let before = engine.store.get(&id).unwrap().revision;
    let claim = |deadline| {
        engine.claim_with_policy_receipt_before(
            id.clone(),
            "Native receipt claim fixture",
            "runtime".into(),
            "issuer".into(),
            |_| Ok(true),
            deadline,
        )
    };

    // A claim held behind the journal leaves this current-thread runtime free
    // and is abandoned at its deadline before any write.
    let (release, holder) = hold_journal(engine.store.clone());
    let started = tokio::time::Instant::now();
    let timer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        tokio::time::Instant::now()
    });
    let error = match claim(started + Duration::from_millis(300)).await {
        Ok(_) => panic!("A claim held behind the journal must not be admitted"),
        Err(error) => error,
    };
    let fired = timer.await.unwrap();
    assert!(fired < started + Duration::from_millis(250));
    assert!(error.to_string().contains("observation elapsed"), "{error}");
    assert!(!error.to_string().contains("unconfirmed"));
    release.send(()).unwrap();
    holder.join().unwrap();

    // The abandoned claim wrote nothing: the next claim adds exactly one
    // revision and registers one runner.
    let (runner, claimed) = claim(tokio::time::Instant::now() + Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(claimed.revision, before + 1);
    assert!(engine.active.lock().unwrap().contains(&id));

    // Retirement waits for the journal on its native slot, not on this worker.
    let (release, holder) = hold_journal(engine.store.clone());
    let retiring = {
        let engine = engine.clone();
        tokio::spawn(async move { engine.retire_finite(runner).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!retiring.is_finished());
    assert!(engine.active.lock().unwrap().contains(&id));
    release.send(()).unwrap();
    holder.join().unwrap();
    tokio::time::timeout(Duration::from_secs(5), retiring)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        engine.store.get(&id).unwrap().status,
        PlanStatus::Interrupted
    );
    assert!(engine.active.lock().unwrap().empty());
}

/// Fill the journal's main database to a hard page limit so the next growing
/// write fails inside SQLite with a real SQLITE_FULL (as on a full disk).
fn fill_journal(store: &crate::jobs::JobStore) {
    store.with_test_journal_lock(|db| {
        db.execute_batch("CREATE TABLE IF NOT EXISTS test_disk_fill (x BLOB);")
            .unwrap();
        let pages: i64 = db
            .query_row("PRAGMA page_count", [], |row| row.get(0))
            .unwrap();
        db.execute_batch(&format!("PRAGMA max_page_count = {};", pages + 32))
            .unwrap();
        for _ in 0..10_000 {
            match db.execute("INSERT INTO test_disk_fill VALUES (zeroblob(1024))", []) {
                Ok(_) => {}
                Err(rusqlite::Error::SqliteFailure(error, _))
                    if error.code == rusqlite::ErrorCode::DiskFull =>
                {
                    return;
                }
                Err(error) => panic!("Unexpected fill failure: {error}"),
            }
        }
        panic!("The journal never reached its page limit")
    })
}
fn free_journal(store: &crate::jobs::JobStore) {
    store.with_test_journal_lock(|db| {
        db.execute_batch("PRAGMA max_page_count = 1073741823; DROP TABLE test_disk_fill;")
            .unwrap();
        let integrity: String = db
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
    })
}
fn grow(plan: &mut Plan) -> Result<bool> {
    // Large enough to need new overflow pages on any page size.
    plan.history.push(crate::jobs::JobEvent {
        revision: plan.revision,
        at_ms: plan.updated_at_ms,
        message: "x".repeat(256 * 1024),
    });
    Ok(true)
}

#[test]
fn full_journal_refuses_a_finite_claim_without_a_runner_and_recovers_with_space() {
    let engine = engine();
    let (plan, _, _) = crate::request_execution::tests::issued(&engine);
    let id = plan.plan_id.clone();
    let before = serde_json::to_value(engine.store.get(&id).unwrap()).unwrap();
    fill_journal(&engine.store);
    let error = match engine.claim_with_policy_receipt(
        &id,
        "Full journal claim",
        "runtime",
        "issuer",
        grow,
    ) {
        Ok(_) => panic!("A claim must not be admitted on a full journal"),
        Err(error) => format!("{error:#}"),
    };
    assert!(error.contains("full"), "{error}");
    // Nothing was registered or written; the journal still reads.
    assert!(engine.active.lock().unwrap().empty());
    assert_eq!(
        serde_json::to_value(engine.store.get(&id).unwrap()).unwrap(),
        before
    );
    free_journal(&engine.store);
    let (runner, claimed) = engine
        .claim_with_policy_receipt(&id, "Claim after space returned", "runtime", "issuer", grow)
        .unwrap();
    assert_eq!(claimed.revision, plan.revision + 1);
    assert!(engine.active.lock().unwrap().contains(&id));
    drop(runner);
    assert!(engine.active.lock().unwrap().empty());
}

#[test]
fn failed_retirement_checkpoint_on_a_full_journal_unregisters_and_reopen_interrupts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("owner.db");
    drop(rusqlite::Connection::open(&path).unwrap());
    let store = crate::jobs::JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
    let engine = TaskEngine::with_store(EventBus::new(20), store.clone());
    let (plan, _, _) = crate::request_execution::tests::issued(&engine);
    let id = plan.plan_id.clone();
    let (runner, _) = engine
        .claim_with_policy_receipt(
            &id,
            "Claim before the disk fills",
            "runtime",
            "issuer",
            grow,
        )
        .unwrap();
    let running = engine.store.get(&id).unwrap().status;
    fill_journal(&store);
    // Whether or not SQLite can still fit the interrupted checkpoint, the
    // runner is unregistered so admission and shutdown are not wedged.
    drop(runner);
    assert!(engine.active.lock().unwrap().empty());
    let after = engine.store.get(&id).unwrap().status;
    assert!(
        after == running || after == PlanStatus::Interrupted,
        "{after:?}"
    );
    free_journal(&store);
    drop(engine);
    drop(store);
    // Restart reconciliation interrupts the unretired job; it is not replayed.
    let reopened = crate::jobs::JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
    let recovered = reopened.get(&id).unwrap();
    assert_eq!(recovered.status, PlanStatus::Interrupted);
    assert_eq!(recovered.revision, plan.revision + 2);
}

#[tokio::test(flavor = "current_thread")]
async fn retrying_journal_read_returns_real_errors_and_shutdown_ends_a_held_retry() {
    let engine = engine();
    let (plan, _, _) = crate::request_execution::tests::issued(&engine);
    let id = plan.plan_id.clone();
    // A real error (missing job) is returned at once, never retried.
    let mut stopping = engine.shutdown_receiver();
    let started = tokio::time::Instant::now();
    let missing = engine
        .store
        .get_retrying("0123456789abcdef0123456789abcdef", &mut stopping)
        .await
        .unwrap_err();
    assert!(
        missing
            .downcast_ref::<crate::jobs::JournalReadUnobserved>()
            .is_none()
    );
    assert!(started.elapsed() < Duration::from_secs(4));
    // An available journal is read on the first attempt.
    assert_eq!(
        engine
            .store
            .get_retrying(&id, &mut stopping)
            .await
            .unwrap()
            .plan_id,
        id
    );

    // While the journal is held the read keeps retrying without blocking this
    // current-thread runtime, and shutdown ends it promptly.
    let (release, holder) = hold_journal(engine.store.clone());
    let reading = {
        let engine = engine.clone();
        let id = id.clone();
        tokio::spawn(async move {
            let mut stopping = engine.shutdown_receiver();
            engine.store.get_retrying(&id, &mut stopping).await
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!reading.is_finished());
    engine.begin_shutdown();
    let error = tokio::time::timeout(Duration::from_secs(2), reading)
        .await
        .expect("Shutdown waited for a retrying journal read")
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("stopping"), "{error}");
    release.send(()).unwrap();
    holder.join().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn retrying_journal_listing_waits_off_the_runtime_and_shutdown_ends_it() {
    let engine = engine();
    let (plan, _, _) = crate::request_execution::tests::issued(&engine);
    let mut stopping = engine.shutdown_receiver();
    // An available journal is listed on the first attempt.
    let listed = engine.store.list_retrying(&mut stopping).await.unwrap();
    assert!(listed.iter().any(|p| p.plan_id == plan.plan_id));

    // While the journal is held the listing keeps retrying without blocking this
    // current-thread runtime, and shutdown ends it promptly.
    let (release, holder) = hold_journal(engine.store.clone());
    let listing = {
        let engine = engine.clone();
        tokio::spawn(async move {
            let mut stopping = engine.shutdown_receiver();
            engine.store.list_retrying(&mut stopping).await
        })
    };
    let timer = tokio::spawn(tokio::time::sleep(Duration::from_millis(20)));
    tokio::time::timeout(Duration::from_millis(200), timer)
        .await
        .expect("The runtime was blocked by a waiting journal listing")
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!listing.is_finished());
    engine.begin_shutdown();
    let error = tokio::time::timeout(Duration::from_secs(2), listing)
        .await
        .expect("Shutdown waited for a retrying journal listing")
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("stopping"), "{error}");
    release.send(()).unwrap();
    holder.join().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn generic_retrying_journal_read_serves_views_and_shutdown_ends_a_held_retry() {
    let engine = engine();
    let mut stopping = engine.shutdown_receiver();
    // Any read-only journal view is served on the first attempt when free.
    let (records, _) = engine
        .store
        .read_retrying(&mut stopping, |store| store.interpreter_allowance_records())
        .await
        .unwrap();
    assert!(records.is_empty());

    let (release, holder) = hold_journal(engine.store.clone());
    let reading = {
        let engine = engine.clone();
        tokio::spawn(async move {
            let mut stopping = engine.shutdown_receiver();
            engine
                .store
                .read_retrying(&mut stopping, |store| store.interpreter_allowance_records())
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!reading.is_finished());
    engine.begin_shutdown();
    let error = tokio::time::timeout(Duration::from_secs(2), reading)
        .await
        .expect("Shutdown waited for a retrying journal read")
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("stopping"), "{error}");
    release.send(()).unwrap();
    holder.join().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn committed_read_returns_a_saved_view_during_shutdown_and_retries_when_unobserved() {
    let engine = engine();
    engine.begin_shutdown();
    let mut stopping = engine.shutdown_receiver();
    // A free journal is read once even though shutdown has begun.
    let (records, _) = engine
        .store
        .read_committed(&mut stopping, |store| store.interpreter_allowance_records())
        .await
        .unwrap();
    assert!(records.is_empty());
    // While the journal is held, the first attempt waits off the worker; the
    // retrying fallback is then ended by the shutdown already in progress.
    let (release, holder) = hold_journal(engine.store.clone());
    let reading = tokio::spawn({
        let engine = engine.clone();
        async move {
            let mut stopping = engine.shutdown_receiver();
            engine
                .store
                .read_committed(&mut stopping, |store| store.interpreter_allowance_records())
                .await
        }
    });
    // A blocked current-thread worker could not run this timer.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!reading.is_finished());
    let error = tokio::time::timeout(Duration::from_secs(8), reading)
        .await
        .expect("The committed read outlived its first attempt and shutdown")
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("stopping"), "{error}");
    release.send(()).unwrap();
    holder.join().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn interpreter_usage_report_waits_off_the_worker_and_shutdown_ends_it() {
    let engine = engine();
    let options = crate::interpreter_usage::Options {
        id: None,
        limit: 25,
        after_sequence: 0,
    };
    let runtime = uuid::Uuid::new_v4().to_string();
    let mut stopping = engine.shutdown_receiver();
    let report = engine
        .store
        .interpreter_usage_retrying(options.clone(), runtime.clone(), &mut stopping)
        .await
        .unwrap();
    assert_eq!(
        report,
        engine.store.interpreter_usage(&options, &runtime).unwrap()
    );
    let (release, holder) = hold_journal(engine.store.clone());
    let reading = tokio::spawn({
        let engine = engine.clone();
        async move {
            let mut stopping = engine.shutdown_receiver();
            engine
                .store
                .interpreter_usage_retrying(options, runtime, &mut stopping)
                .await
        }
    });
    // A blocked current-thread worker could not run this timer.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!reading.is_finished());
    engine.begin_shutdown();
    let error = tokio::time::timeout(Duration::from_secs(2), reading)
        .await
        .expect("Shutdown waited for the usage read")
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("stopping"), "{error}");
    release.send(()).unwrap();
    holder.join().unwrap();
}
