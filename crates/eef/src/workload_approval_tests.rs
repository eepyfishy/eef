use super::*;
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

async fn runtime() -> (tempfile::TempDir, Arc<crate::Runtime>) {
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
    (dir, runtime)
}
fn command(plan: &Plan) -> ApprovalCommand {
    ApprovalCommand {
        id: plan.plan_id.clone(),
        expected_revision: plan.revision,
        operation_id: uuid::Uuid::new_v4().to_string(),
        plan_sha256: plan.planning.as_ref().unwrap().plan_sha256.clone(),
        valid_for_ms: 120000,
    }
}
fn request(runtime: &crate::Runtime, command: ApprovalCommand) -> Request {
    Request {
        schema_version: 2,
        expected_runtime_id: runtime.instance_id.clone(),
        command,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn owner_session_receipt_inspection_is_offline_exact_and_does_not_renew_cancelled_work() {
    let (_dir, owner) = runtime().await;
    let (planned, _) = crate::workload_jobs::tests::planned(&owner.engine);
    let operation = command(&planned);
    let changes = owner
        .engine
        .store
        .with_test_journal_lock(|db| db.total_changes());
    // There is no registered executor: a fresh approval cannot bypass its
    // authenticated before/source/after inspection merely because it is local.
    assert!(
        owner
            .workload_approval(request(&owner, operation.clone()))
            .await
            .is_err()
    );
    assert_eq!(
        owner
            .engine
            .store
            .with_test_journal_lock(|db| db.total_changes()),
        changes
    );
    crate::workload_jobs::approve(&owner.engine, &operation, &"a".repeat(64)).unwrap();
    let cancelled = owner.engine.cancel(&planned.plan_id).unwrap();
    let before = json!(cancelled);
    let changes = owner
        .engine
        .store
        .with_test_journal_lock(|db| db.total_changes());
    let result = owner
        .workload_approval(request(&owner, operation.clone()))
        .await
        .unwrap();
    assert!(confirmed(&result, &owner.instance_id, &operation));
    assert_eq!(result["reused"], true);
    assert_eq!(result["plan"], before);
    assert_eq!(result["execution_authorized"], false);
    assert_eq!(result["dispatched"], false);
    let mut conflict = operation.clone();
    conflict.operation_id = uuid::Uuid::new_v4().to_string();
    assert!(
        owner
            .workload_approval(request(&owner, conflict))
            .await
            .is_err()
    );
    assert_eq!(
        owner
            .engine
            .store
            .with_test_journal_lock(|db| db.total_changes()),
        changes
    );
    assert_eq!(
        json!(owner.engine.store.get(&planned.plan_id).unwrap()),
        before
    );
    owner.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn owner_session_approval_read_is_bounded_and_schema_refusal_precedes_journal_access() {
    let (_dir, owner) = runtime().await;
    let (saved, _) = crate::workload_jobs::tests::planned(&owner.engine);
    let operation = command(&saved);
    let before = json!(saved);
    let changes = owner
        .engine
        .store
        .with_test_journal_lock(|db| db.total_changes());
    let (ready, held) = tokio::sync::oneshot::channel();
    let (release, waiting) = mpsc::channel();
    let store = owner.engine.store.clone();
    let holder = std::thread::spawn(move || {
        store.with_test_journal_lock(|_| {
            ready.send(()).unwrap();
            let _ = waiting.recv_timeout(Duration::from_secs(10));
        })
    });
    held.await.unwrap();
    let began = std::time::Instant::now();
    let mut invalid = request(&owner, operation.clone());
    invalid.schema_version = 1;
    assert!(
        owner
            .workload_approval(invalid)
            .await
            .unwrap_err()
            .to_string()
            .contains("schema/runtime changed")
    );
    let mut invalid = request(&owner, operation.clone());
    invalid.expected_runtime_id = uuid::Uuid::new_v4().to_string();
    assert!(owner.workload_approval(invalid).await.is_err());
    assert_eq!(owner.engine.store.journal_read_capacity_available(), 4);
    let runtime = owner.clone();
    let reading = tokio::spawn(async move {
        runtime
            .workload_approval(request(&runtime, operation))
            .await
    });
    tokio::time::timeout(Duration::from_secs(1), async {
        while owner.engine.store.journal_read_capacity_available() == 4 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        began.elapsed() < Duration::from_secs(1),
        "Session approval blocked current-thread timers"
    );
    assert!(!reading.is_finished());
    reading.abort();
    assert!(reading.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();
    holder.join().unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while owner.engine.store.journal_read_capacity_available() != 4 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        json!(owner.engine.store.get(&saved.plan_id).unwrap()),
        before
    );
    assert_eq!(
        owner
            .engine
            .store
            .with_test_journal_lock(|db| db.total_changes()),
        changes
    );
    owner.shutdown().await;
}
