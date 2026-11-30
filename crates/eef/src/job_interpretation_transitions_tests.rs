use super::*;
use crate::{
    event::EventBus,
    jobs::JobStore,
    request_interpretation::{Claim, State},
};
use eefn::{context::RequestContext, interpretation::Proposal};
use serde_json::json;
use std::{
    sync::{atomic::Ordering, mpsc},
    time::Duration,
};

fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}
fn fixture(store: Arc<JobStore>) -> (Arc<TaskEngine>, Claim) {
    let engine = TaskEngine::with_store(EventBus::new(10), store);
    let context = RequestContext::new(uuid(), "origin-node".into(), vec!["home".into()]).unwrap();
    let saved = crate::request_intent::save(
        &engine,
        json!({"schema_version":1,"original_text":"Check this node"}),
        &context,
    )
    .unwrap();
    let claim = Claim {
        interpreter: None,
        id: saved["id"].as_str().unwrap().into(),
        expected_revision: saved["revision"].as_u64().unwrap(),
        source_sha256: saved["source_sha256"].as_str().unwrap().into(),
        operation_id: uuid(),
        origin_runtime_id: uuid(),
    };
    (engine, claim)
}
fn proposal() -> Proposal {
    serde_json::from_value(json!({"schema_version":1,"intent":"information","goal":"Check status",
        "context_hints":["this node"],"constraints":[],"suggested_capabilities":["system.info"],
        "complexity":"simple","workload":"one_shot","needs_clarification":false,"clarification":null})).unwrap()
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}
fn started(store: &JobStore) -> usize {
    store
        .interpretation_transitions
        .started
        .load(Ordering::SeqCst)
}
fn slots(store: &JobStore) -> usize {
    store.interpretation_transitions.slots.available_permits()
}
fn changes(store: &JobStore) -> u64 {
    store.with_test_journal_lock(|db| db.total_changes())
}
async fn wait(check: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !check() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("Expected native interpretation observation did not arrive");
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
fn claim_task(
    engine: &Arc<TaskEngine>,
    claim: Claim,
    deadline: Instant,
) -> tokio::task::JoinHandle<Result<(Plan, bool)>> {
    let engine = engine.clone();
    tokio::spawn(async move {
        engine
            .transition_input_interpretation_before(
                claim.id.clone(),
                Transition::Claim(claim),
                "origin-node".into(),
                Vec::new(),
                deadline,
            )
            .await
    })
}

#[tokio::test(flavor = "current_thread")]
async fn waiting_claim_holds_no_admission_and_rechecks_closing_after_the_journal() {
    let store = JobStore::in_memory().unwrap();
    let (engine, c) = fixture(store.clone());
    let before = changes(&store);
    let held = hold(store.clone()).await;
    let task = claim_task(&engine, c.clone(), deadline());
    wait(|| started(&store) == 1).await;
    // The current-thread runtime still runs timers while the claim waits.
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!task.is_finished());
    // Shutdown closes admission at once: the waiting claim owns no active gate.
    engine.begin_shutdown();
    drop(held);
    let error = task.await.unwrap().unwrap_err();
    assert!(error.to_string().contains("stopping"), "{error}");
    assert!(!error.is::<InterpretationUnconfirmed>());
    wait(|| slots(&store) == 2).await;
    assert!(store.get(&c.id).unwrap().input_interpretation.is_none());
    assert_eq!(changes(&store), before);
}

#[tokio::test(flavor = "current_thread")]
async fn queued_conflicting_claims_are_decided_once_under_the_journal() {
    let store = JobStore::in_memory().unwrap();
    let (engine, c) = fixture(store.clone());
    let before = changes(&store);
    let held = hold(store.clone()).await;
    let first = claim_task(&engine, c.clone(), deadline());
    wait(|| started(&store) == 1).await;
    let mut other = c.clone();
    other.operation_id = uuid();
    let second = claim_task(&engine, other, deadline());
    wait(|| slots(&store) == 0).await;
    drop(held);
    let (claimed, changed) = first.await.unwrap().unwrap();
    assert!(changed);
    let error = second.await.unwrap().unwrap_err();
    assert!(
        error
            .to_string()
            .contains("different interpretation attempt"),
        "{error}"
    );
    let record = claimed.input_interpretation.as_ref().unwrap();
    assert_eq!(record.claim, c);
    assert_eq!(record.state, State::Claimed);
    assert!(claimed.request_review.is_none() && claimed.tasks.is_empty());
    assert!(claimed.approval.is_none() && claimed.execution.is_none());
    wait(|| slots(&store) == 2).await;
    assert_eq!(changes(&store), before + 1);
    // Inspection of the same receipt is read-only reuse.
    let (again, changed) = claim_task(&engine, c, deadline()).await.unwrap().unwrap();
    assert!(!changed);
    assert_eq!(json!(again), json!(claimed));
    assert_eq!(changes(&store), before + 1);
}

#[tokio::test(flavor = "current_thread")]
async fn abandoned_claims_keep_capacity_charged_and_cannot_claim_late() {
    let store = JobStore::in_memory().unwrap();
    let (engine, c) = fixture(store.clone());
    let before = changes(&store);
    let held = hold(store.clone()).await;
    let first = claim_task(&engine, c.clone(), deadline());
    wait(|| started(&store) == 1).await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    // Cancellation does not release capacity owned by the actual native work.
    assert_eq!(slots(&store), 1);
    let late = claim_task(
        &engine,
        c.clone(),
        Instant::now() + Duration::from_millis(30),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(!late.is::<InterpretationUnconfirmed>());
    assert_eq!(slots(&store), 0);
    let refused = claim_task(&engine, c.clone(), deadline())
        .await
        .unwrap()
        .unwrap_err();
    assert!(refused.to_string().contains("capacity unavailable"));
    drop(held);
    wait(|| slots(&store) == 2).await;
    assert!(store.get(&c.id).unwrap().input_interpretation.is_none());
    assert_eq!(changes(&store), before);
    // A pre-closed observation also cannot begin a later write.
    let fence = Arc::new(WriteFence::default());
    assert!(!fence.close());
    assert!(
        engine
            .transition_input_interpretation_observed(
                c.id.clone(),
                Transition::Claim(c.clone()),
                "origin-node".into(),
                Vec::new(),
                deadline(),
                fence,
            )
            .await
            .is_err()
    );
    assert!(store.get(&c.id).unwrap().input_interpretation.is_none());
    assert_eq!(changes(&store), before);
}

#[tokio::test(flavor = "current_thread")]
async fn entered_promotion_write_is_unconfirmed_and_commits_once_later() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("interpretation.db");
    drop(rusqlite::Connection::open(&path).unwrap());
    let store = JobStore::open(&path, 10, 2 * 1024 * 1024).unwrap();
    let (engine, c) = fixture(store.clone());
    let (claimed, _) = store
        .input_interpretation_transition(
            &c.id,
            Transition::Claim(c.clone()),
            Some("origin-node"),
            &[],
        )
        .unwrap();
    let before = changes(&store);
    let promotion = || Transition::Promote {
        claim: c.clone(),
        expected_revision: claimed.revision,
        proposal: proposal(),
    };
    let blocker = rusqlite::Connection::open(&path).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let fence = Arc::new(WriteFence::default());
    let native_fence = fence.clone();
    let promoting = engine.clone();
    let id = c.id.clone();
    let transition = promotion();
    let task = tokio::spawn(async move {
        promoting
            .transition_input_interpretation_observed(
                id,
                transition,
                "origin-node".into(),
                vec!["system.info".into()],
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
        .unwrap_err();
    assert!(error.is::<InterpretationUnconfirmed>());
    assert!(crate::runtime::origin_submission_reply("receipt", Err(error)).is_none());
    assert_eq!(slots(&store), 1);
    blocker.execute_batch("ROLLBACK").unwrap();
    wait(|| slots(&store) == 2).await;
    let promoted = store.get(&c.id).unwrap();
    assert_eq!(
        promoted.input_interpretation.as_ref().unwrap().state,
        State::Promoted
    );
    assert!(promoted.approval.is_none() && promoted.execution.is_none());
    assert!(promoted.tasks.is_empty());
    assert_eq!(changes(&store), before + 1);
    let (again, changed) = engine
        .transition_input_interpretation_before(
            c.id.clone(),
            promotion(),
            "origin-node".into(),
            vec!["system.info".into()],
            deadline(),
        )
        .await
        .unwrap();
    assert!(!changed);
    assert_eq!(json!(again), json!(promoted));
    assert_eq!(changes(&store), before + 1);
}
