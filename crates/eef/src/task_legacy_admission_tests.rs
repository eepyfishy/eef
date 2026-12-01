//! Journal-first legacy admission: start, resume and node-origin requests never
//! hold active admission while waiting for the journal. Shutdown before write
//! entry is a clean refusal; an entered write that fails is unconfirmed.
use super::*;
use std::sync::mpsc;

struct Quiet;
#[async_trait]
impl TaskExecutor for Quiet {
    async fn execute(&self, _: &Task) -> Result<Value> {
        Ok(json!("done"))
    }
}

fn fixture(request_id: &str) -> Plan {
    TaskPlanner
        .plan(
            serde_json::from_value::<Goal>(json!({
                "description":"legacy admission fixture", "template":"write_file",
                "params":{"path":"fixture","content":"private output"},
                "request_context":{"request_id":request_id,"origin_node":"owner","origin_area":[]}
            }))
            .unwrap(),
        )
        .unwrap()
}

fn engine() -> Arc<TaskEngine> {
    let engine = TaskEngine::legacy_for_test(EventBus::new(20));
    engine.set_executor(Arc::new(Quiet));
    engine
}

/// Hold the journal on a plain thread until the returned sender is dropped.
fn hold_journal(
    store: Arc<crate::jobs::JobStore>,
) -> (mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let (ready, held) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        store.with_test_journal_lock(|_| {
            ready.send(()).unwrap();
            let _ = released.recv_timeout(Duration::from_secs(15));
        })
    });
    held.recv_timeout(Duration::from_secs(5)).unwrap();
    (release, holder)
}

/// While `admit` waits for the held journal, active admission stays free and
/// shutdown closes it at once. The released admission then refuses cleanly.
fn assert_shutdown_refuses_before_entry(
    engine: &Arc<TaskEngine>,
    admit: impl FnOnce() -> Result<()> + Send + 'static,
) {
    let (release, holder) = hold_journal(engine.store.clone());
    let (done, finished) = mpsc::channel();
    let admission = std::thread::spawn(move || done.send(admit()).unwrap());
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        finished.try_recv().is_err(),
        "Admission must still be waiting for the journal"
    );
    let free = (0..100).any(|_| {
        let free = engine.active.try_lock().is_ok();
        if !free {
            std::thread::sleep(Duration::from_millis(10));
        }
        free
    });
    assert!(free, "Admission held active during its journal wait");
    let (closed, shut) = mpsc::channel();
    let closer = std::thread::spawn({
        let engine = engine.clone();
        move || {
            engine.begin_shutdown();
            closed.send(()).unwrap();
        }
    });
    shut.recv_timeout(Duration::from_secs(2))
        .expect("Shutdown waited for an admission's journal wait");
    closer.join().unwrap();
    drop(release);
    holder.join().unwrap();
    let outcome = finished.recv_timeout(Duration::from_secs(5)).unwrap();
    admission.join().unwrap();
    let error = outcome.unwrap_err();
    assert!(error.to_string().contains("stopping"), "{error}");
    assert!(error.downcast_ref::<LegacyAdmissionUnconfirmed>().is_none());
    assert!(engine.active.lock().unwrap().empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_job_waits_for_journal_without_active_and_shutdown_saves_nothing() {
    let engine = engine();
    let admitting = engine.clone();
    let admit = move || admitting.enqueue(fixture("legacy-new")).map(|_| ());
    assert_shutdown_refuses_before_entry(&engine, admit);
    assert!(engine.store.list().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn node_request_waits_for_journal_without_active_and_shutdown_saves_nothing() {
    let engine = engine();
    let admitting = engine.clone();
    let admit = move || admitting.enqueue_request(fixture("legacy-req")).map(|_| ());
    assert_shutdown_refuses_before_entry(&engine, admit);
    assert!(engine.store.list().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_waits_for_journal_without_active_and_shutdown_leaves_job_paused() {
    let engine = engine();
    let paused = fixture("legacy-resume");
    let id = paused.plan_id.clone();
    engine.store.insert(paused).unwrap();
    engine.pause(&id).unwrap();
    let before = serde_json::to_value(engine.store.get(&id).unwrap()).unwrap();
    let admitting = engine.clone();
    let resumed = id.clone();
    assert_shutdown_refuses_before_entry(&engine, move || admitting.resume_job(&resumed));
    assert_eq!(
        serde_json::to_value(engine.store.get(&id).unwrap()).unwrap(),
        before
    );
}

#[tokio::test]
async fn entered_write_failure_is_unconfirmed_and_registers_no_runner() {
    let engine = engine();
    let mut registered = false;
    let gate = engine.legacy_admission_gate("legacy-job", &mut registered);
    let result = gate(&mut || -> Result<()> { bail!("database or disk is full") });
    let error = result.unwrap_err();
    assert!(error.downcast_ref::<LegacyAdmissionUnconfirmed>().is_some());
    assert!(
        error.to_string().contains("database or disk is full"),
        "{error}"
    );
    assert!(!registered);
    assert!(engine.active.lock().unwrap().empty());
}

#[tokio::test]
async fn closed_or_duplicate_admission_refuses_before_write_entry() {
    let engine = engine();
    let mut active = engine.active.lock().unwrap();
    active.ids.insert("running".into());
    drop(active);
    let mut registered = false;
    let gate = engine.legacy_admission_gate("running", &mut registered);
    let result = gate(&mut || -> Result<()> { panic!("reached write") });
    let error = result.unwrap_err();
    assert!(error.to_string().contains("already running"), "{error}");
    let mut active = engine.active.lock().unwrap();
    active.ids.remove("running");
    drop(active);
    engine.begin_shutdown();
    let gate = engine.legacy_admission_gate("next", &mut registered);
    let result = gate(&mut || -> Result<()> { panic!("reached write") });
    let error = result.unwrap_err();
    assert!(error.to_string().contains("stopping"), "{error}");
    assert!(error.downcast_ref::<LegacyAdmissionUnconfirmed>().is_none());
    assert!(!registered);
    assert!(engine.active.lock().unwrap().empty());
}

/// Make the next durable write of `kind` fail inside SQLite, after every
/// precondition and the admission gate.
fn fail_journal_writes(engine: &TaskEngine, kind: &str) {
    let sql = format!(
        "CREATE TEMP TRIGGER injected_failure BEFORE {kind} ON durable_jobs \
         BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;"
    );
    engine
        .store
        .with_test_journal_lock(|connection| connection.execute_batch(&sql))
        .unwrap();
}

fn assert_unconfirmed(engine: &TaskEngine, error: anyhow::Error) {
    assert!(error.downcast_ref::<LegacyAdmissionUnconfirmed>().is_some());
    assert!(
        error.to_string().contains("injected write failure"),
        "{error}"
    );
    assert!(engine.active.lock().unwrap().empty());
}

#[tokio::test]
async fn real_write_failure_through_each_entry_point_is_unconfirmed() {
    let engine = engine();
    fail_journal_writes(&engine, "INSERT");
    let error = engine.enqueue(fixture("failed-new")).unwrap_err();
    assert_unconfirmed(&engine, error);
    let error = engine.enqueue_request(fixture("failed-req")).err().unwrap();
    assert_unconfirmed(&engine, error);
    assert!(engine.store.list().unwrap().is_empty());

    let engine = self::engine();
    let paused = fixture("failed-resume");
    let id = paused.plan_id.clone();
    engine.store.insert(paused).unwrap();
    engine.pause(&id).unwrap();
    fail_journal_writes(&engine, "UPDATE");
    let error = engine.resume_job(&id).unwrap_err();
    assert_unconfirmed(&engine, error);
    assert_eq!(engine.store.get(&id).unwrap().status, PlanStatus::Paused);
}

#[tokio::test]
async fn resuming_a_registered_job_reports_it_running_without_a_write() {
    let engine = engine();
    let paused = fixture("running-resume");
    let id = paused.plan_id.clone();
    engine.store.insert(paused).unwrap();
    engine.pause(&id).unwrap();
    let mut active = engine.active.lock().unwrap();
    active.ids.insert(id.clone());
    drop(active);
    fail_journal_writes(&engine, "UPDATE");
    let error = engine.resume_job(&id).unwrap_err();
    assert!(error.to_string().contains("already running"), "{error}");
    assert!(error.downcast_ref::<LegacyAdmissionUnconfirmed>().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admission_colliding_with_an_active_then_journal_owner_retries_without_deadlock() {
    let engine = engine();
    let (held, holding) = mpsc::channel();
    // An owner that takes active and then needs the journal, as owner Stop does.
    let owner = std::thread::spawn({
        let engine = engine.clone();
        move || {
            let active = engine.active.lock().unwrap();
            held.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            let listed = engine.store.list().map(|jobs| jobs.len());
            drop(active);
            listed
        }
    });
    holding.recv_timeout(Duration::from_secs(5)).unwrap();
    let (done, finished) = mpsc::channel();
    let runtime = tokio::runtime::Handle::current();
    let admitting = engine.clone();
    let admission = std::thread::spawn(move || {
        let _entered = runtime.enter();
        done.send(admitting.enqueue(fixture("busy-new"))).unwrap();
    });
    let id = finished
        .recv_timeout(Duration::from_secs(5))
        .expect("Admission deadlocked with an active -> journal owner")
        .unwrap();
    admission.join().unwrap();
    owner.join().unwrap().unwrap();
    assert!(engine.store.get(&id).is_ok());
    engine.shutdown().await;
}
