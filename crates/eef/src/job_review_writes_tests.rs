use super::*;
use crate::{event::EventBus, jobs::JobStore, task::PlanStatus};
use serde_json::json;
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

fn context(node: &str) -> RequestContext {
    RequestContext::new(
        uuid::Uuid::new_v4().to_string(),
        node.into(),
        vec!["room".into()],
    )
    .unwrap()
}
fn input() -> Value {
    json!({"schema_version":1,"original_text":"Inspect that node","proposal":{
        "schema_version":1,"intent":"information","goal":"Inspect node status",
        "context_hints":[],"constraints":[],"suggested_capabilities":["system.info"],
        "complexity":"simple","workload":"one_shot","needs_clarification":true,
        "clarification":"Which node?"}})
}
fn caps() -> Vec<String> {
    vec!["system.info".into()]
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}
fn engine() -> Arc<TaskEngine> {
    TaskEngine::new(EventBus::new(20))
}
async fn write(
    engine: &TaskEngine,
    kind: &str,
    payload: Value,
    context: RequestContext,
) -> Result<Value> {
    engine
        .mutate_request_draft_before(kind, payload, context, caps(), deadline())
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
async fn hold(store: Arc<crate::jobs::JobStore>) -> Held {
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
            .review_writes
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
        while store.review_writes.slots.available_permits() != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn bounded_review_flow_retains_receipts_origin_and_no_execution() {
    let engine = engine();
    let owner = context("owner");
    let opened = write(&engine, "requests.open", input(), owner.clone())
        .await
        .unwrap();
    let id = opened["id"].as_str().unwrap();
    let original = json!(engine.store.get(id).unwrap());
    let moved = RequestContext::new(
        owner.request_id().into(),
        "owner".into(),
        vec!["elsewhere".into()],
    )
    .unwrap();
    let reused = write(&engine, "requests.open", input(), moved)
        .await
        .unwrap();
    assert_eq!(reused["id"], id);
    assert_eq!(reused["request_context"], opened["request_context"]);
    assert_eq!(reused["reused"], true);
    assert_eq!(json!(engine.store.get(id).unwrap()), original);
    let mut conflicting = input();
    conflicting["proposal"]["goal"] = json!("Different goal");
    assert!(
        write(&engine, "requests.open", conflicting, owner.clone())
            .await
            .is_err()
    );
    let answer = json!({"id":id,"expected_revision":1,"text":"The input node"});
    assert!(
        write(
            &engine,
            "requests.draft_answer",
            answer.clone(),
            context("other")
        )
        .await
        .is_err()
    );
    assert_eq!(json!(engine.store.get(id).unwrap()), original);
    let receipt = context("owner");
    let answered = write(
        &engine,
        "requests.draft_answer",
        answer.clone(),
        receipt.clone(),
    )
    .await
    .unwrap();
    let duplicate = write(&engine, "requests.draft_answer", answer, receipt)
        .await
        .unwrap();
    assert_eq!(answered["revision"], 2);
    assert_eq!(duplicate["revision"], 2);
    assert_eq!(duplicate["reused"], true);
    let source = engine.store.get(id).unwrap().request_review.unwrap();
    let evidence = eefn::request_resolution::ResolutionEvidence {
        schema_version: 1,
        source_revision: 2,
        source_sha256: eefn::request_resolution::ResolutionEvidence::source_digest(&source)
            .unwrap(),
        source_proposal_count: 1,
        source_answer_count: 1,
        backend: "ollama".into(),
        model_id: "fixture".into(),
    };
    let mut proposal = source.current().clone();
    proposal.needs_clarification = false;
    proposal.clarification = None;
    let resolution = json!({"id":id,"expected_revision":2,"original_text":source.original_text,
        "proposal":proposal,"evidence":evidence});
    let receipt = context("owner");
    let resolved = write(
        &engine,
        "requests.draft_resolve",
        resolution.clone(),
        receipt.clone(),
    )
    .await
    .unwrap();
    assert_eq!(resolved["revision"], 3);
    assert_eq!(
        write(&engine, "requests.draft_resolve", resolution, receipt)
            .await
            .unwrap()["reused"],
        true
    );
    proposal.goal = "Inspect chosen node status".into();
    let revision = json!({"id":id,"expected_revision":3,"original_text":source.original_text,"proposal":proposal});
    let revised = write(&engine, "requests.draft_revise", revision, context("owner"))
        .await
        .unwrap();
    assert_eq!(revised["revision"], 4);
    for report in [&opened, &answered, &resolved, &revised] {
        assert_eq!(report["execution_authorized"], false);
        assert_eq!(report["dispatched"], false);
    }
    let saved = engine.store.get(id).unwrap();
    assert_eq!(saved.status, PlanStatus::Review);
    assert_eq!(saved.goal.request_context, Some(owner));
    assert!(saved.tasks.is_empty() && saved.results.is_empty());
    assert!(saved.execution.is_none() && saved.planning.is_none() && saved.approval.is_none());
    assert_eq!(engine.store.list().unwrap().len(), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn all_review_mutations_retain_native_capacity_and_discard_abandoned_writes() {
    for kind in [
        "requests.open",
        "requests.draft_answer",
        "requests.draft_revise",
        "requests.draft_resolve",
    ] {
        let engine = engine();
        let owner = context("owner");
        let draft = crate::request_drafts::open(&engine, input(), &owner, &caps()).unwrap();
        let id = draft["id"].as_str().unwrap();
        if kind == "requests.draft_resolve" {
            crate::request_drafts::command(
                &engine,
                "requests.draft_answer",
                json!({"id":id,"expected_revision":1,"text":"Input node"}),
                &context("owner"),
                &[],
            )
            .unwrap();
        }
        let before = json!(engine.store.get(id).unwrap());
        let changes = engine.store.with_test_journal_lock(|db| db.total_changes());
        let payload = match kind {
            "requests.open" => input(),
            "requests.draft_answer" => json!({"id":id,"expected_revision":1,"text":"Input node"}),
            "requests.draft_revise" => json!({"id":id,"expected_revision":1,
                "original_text":input()["original_text"],"proposal":input()["proposal"]}),
            _ => {
                let source = engine.store.get(id).unwrap().request_review.unwrap();
                let mut proposal = source.current().clone();
                proposal.needs_clarification = false;
                proposal.clarification = None;
                json!({"id":id,"expected_revision":2,"original_text":source.original_text,
                    "proposal":proposal,"evidence":{
                    "schema_version":1,"source_revision":2,
                    "source_sha256":eefn::request_resolution::ResolutionEvidence::source_digest(&source).unwrap(),
                    "source_proposal_count":1,"source_answer_count":1,"backend":"ollama","model_id":"fixture"}})
            }
        };
        let locked = hold(engine.store.clone()).await;
        let first_engine = engine.clone();
        let first_payload = payload.clone();
        let first = tokio::spawn(async move {
            write(&first_engine, kind, first_payload, context("owner")).await
        });
        started(&engine.store).await;
        first.abort();
        assert!(first.await.err().unwrap().is_cancelled());
        assert_eq!(engine.store.review_writes.slots.available_permits(), 1);
        let second = engine.mutate_request_draft_before(
            kind,
            payload.clone(),
            context("owner"),
            caps(),
            Instant::now() + Duration::from_millis(20),
        );
        let error = tokio::time::timeout(Duration::from_secs(2), second)
            .await
            .expect("Review writes blocked current-thread timers")
            .err()
            .unwrap();
        assert!(error.to_string().contains("deadline elapsed"));
        assert_eq!(engine.store.review_writes.slots.available_permits(), 0);
        let refused = write(&engine, kind, payload, context("owner"))
            .await
            .err()
            .unwrap();
        assert!(refused.to_string().contains("capacity unavailable"));
        assert_eq!(engine.store.stop_intents.slots.available_permits(), 2);
        assert_eq!(engine.store.history_controls.slots.available_permits(), 2);
        assert_eq!(engine.store.input_admissions.slots.available_permits(), 2);
        assert_eq!(engine.store.journal_read_capacity_available(), 4);
        drop(locked);
        available(&engine.store).await;
        assert_eq!(
            engine
                .store
                .review_writes
                .started
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(
            engine.store.with_test_journal_lock(|db| db.total_changes()),
            changes
        );
        assert_eq!(json!(engine.store.get(id).unwrap()), before);
        assert_eq!(engine.store.list().unwrap().len(), 1);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn review_shutdown_remains_responsive_and_refuses_blocked_open_and_edit() {
    for kind in ["requests.open", "requests.draft_answer"] {
        let engine = engine();
        let draft =
            crate::request_drafts::open(&engine, input(), &context("owner"), &caps()).unwrap();
        let id = draft["id"].as_str().unwrap();
        let before = json!(engine.store.get(id).unwrap());
        let changes = engine.store.with_test_journal_lock(|db| db.total_changes());
        let payload = if kind == "requests.open" {
            input()
        } else {
            json!({"id":id,"expected_revision":1,"text":"Input node"})
        };
        let locked = hold(engine.store.clone()).await;
        let writing = engine.clone();
        let request =
            tokio::spawn(async move { write(&writing, kind, payload, context("owner")).await });
        started(&engine.store).await;
        let began = std::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(1), engine.shutdown())
            .await
            .unwrap();
        assert!(began.elapsed() < Duration::from_secs(1));
        assert_eq!(engine.store.review_writes.slots.available_permits(), 1);
        drop(locked);
        assert!(
            request
                .await
                .unwrap()
                .err()
                .unwrap()
                .to_string()
                .contains("stopping")
        );
        available(&engine.store).await;
        assert_eq!(
            engine.store.with_test_journal_lock(|db| db.total_changes()),
            changes
        );
        assert_eq!(json!(engine.store.get(id).unwrap()), before);
        assert_eq!(engine.store.list().unwrap().len(), 1);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn review_admission_rejects_wrong_operations_injection_and_expiry_without_a_worker() {
    let engine = engine();
    let locked = hold(engine.store.clone()).await;
    for kind in [
        "requests.draft_get",
        "requests.planning",
        "requests.approve",
        "requests.execute",
        "jobs.create",
    ] {
        assert!(
            write(&engine, kind, input(), context("owner"))
                .await
                .is_err()
        );
    }
    let mut forged = input();
    forged["operation"] = json!("get");
    assert!(
        write(&engine, "requests.open", forged, context("owner"))
            .await
            .is_err()
    );
    assert!(
        write(&engine, "requests.open", json!([]), context("owner"))
            .await
            .is_err()
    );
    assert!(
        write(
            &engine,
            "requests.open",
            json!({"text":"x".repeat(65536)}),
            context("owner")
        )
        .await
        .is_err()
    );
    assert!(
        engine
            .mutate_request_draft_before(
                "requests.open",
                input(),
                context("owner"),
                caps(),
                Instant::now()
            )
            .await
            .is_err()
    );
    assert!(engine.store.review_writes.sender.lock().unwrap().is_none());
    assert_eq!(engine.store.review_writes.slots.available_permits(), 2);
    drop(locked);
    assert!(engine.store.list().unwrap().is_empty());
}

#[test]
fn final_review_write_and_receipt_return_check_currency_under_the_same_journal() {
    let engine = engine();
    let draft = crate::request_drafts::open(&engine, input(), &context("owner"), &caps()).unwrap();
    let id = draft["id"].as_str().unwrap();
    let before = json!(engine.store.get(id).unwrap());
    let changes = engine.store.with_test_journal_lock(|db| db.total_changes());
    for changed in [true, false] {
        let checks = std::cell::Cell::new(0);
        let result = engine.store.edit_current(
            id,
            "Review currency regression",
            || {
                checks.set(checks.get() + 1);
                ensure!(checks.get() < 2, "Final review currency revoked");
                Ok(())
            },
            |_| Ok(changed),
        );
        assert!(result.err().unwrap().to_string().contains("revoked"));
        assert_eq!(checks.get(), 2);
        assert_eq!(json!(engine.store.get(id).unwrap()), before);
        assert_eq!(
            engine.store.with_test_journal_lock(|db| db.total_changes()),
            changes
        );
    }
}
