use super::super::WorkKind;
use super::*;
use std::time::Duration;

fn manager() -> Arc<TimerManager> {
    TimerManager::new(&crate::config::Config::load(None).unwrap()).unwrap()
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}
async fn started(manager: &TimerManager) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while manager.close_started.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn bounded_close_keeps_owned_work_and_observers_share_one_native_drain() {
    let store = JobStore::in_memory().unwrap();
    let manager = manager();
    let owned = manager.begin_journal_work().unwrap().unwrap();
    let began = std::time::Instant::now();
    let error = manager
        .close_before(store.clone(), Instant::now() + Duration::from_millis(20))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("unconfirmed"));
    assert!(
        began.elapsed() < Duration::from_secs(1),
        "Timer shutdown blocked async observation"
    );
    started(&manager).await;
    assert!(manager.closing.load(Ordering::SeqCst));
    assert!(manager.journal_work.lock().unwrap().periodic);
    for kind in [WorkKind::Periodic, WorkKind::Inspection, WorkKind::Stop] {
        assert!(manager.begin_work(kind).unwrap().is_none());
    }
    let observing = manager.clone();
    let original = store.clone();
    let observer = tokio::spawn(async move { observing.close_before(original, deadline()).await });
    tokio::task::yield_now().await;
    assert!(!observer.is_finished());
    let other = JobStore::in_memory().unwrap();
    assert!(
        manager
            .close_before(other, deadline())
            .await
            .unwrap_err()
            .to_string()
            .contains("another journal")
    );
    drop(owned);
    observer.await.unwrap().unwrap();
    manager
        .close_before(store.clone(), deadline())
        .await
        .unwrap();
    assert_eq!(manager.close_started.load(Ordering::SeqCst), 1);
    assert!(!manager.journal_work.lock().unwrap().any());
    assert_eq!(store.with_test_journal_lock(|db| db.total_changes()), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn abandoned_close_observer_does_not_cancel_or_replace_the_native_drain() {
    let store = JobStore::in_memory().unwrap();
    let manager = manager();
    let owned = manager.begin_journal_work().unwrap().unwrap();
    let closing = manager.clone();
    let journal = store.clone();
    let observer = tokio::spawn(async move { closing.close_before(journal, deadline()).await });
    started(&manager).await;
    observer.abort();
    assert!(observer.await.unwrap_err().is_cancelled());
    assert!(manager.closing.load(Ordering::SeqCst));
    assert!(manager.journal_work.lock().unwrap().periodic);
    assert_eq!(manager.close_started.load(Ordering::SeqCst), 1);
    drop(owned);
    manager
        .close_before(store.clone(), deadline())
        .await
        .unwrap();
    assert_eq!(manager.close_started.load(Ordering::SeqCst), 1);
    assert_eq!(store.with_test_journal_lock(|db| db.total_changes()), 0);
}

#[test]
fn native_close_outlives_runtime_and_completed_observation_releases_journal_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("owner.db");
    drop(rusqlite::Connection::open(&path).unwrap());
    let store = JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
    let retired = store.retirement();
    let manager = manager();
    // This guard owns only the timer manager, not a second journal reference.
    let owned = manager.begin_journal_work().unwrap().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        assert!(
            manager
                .close_before(store.clone(), Instant::now() + Duration::from_millis(20))
                .await
                .is_err()
        );
        started(&manager).await;
    });
    let began = std::time::Instant::now();
    drop(runtime);
    assert!(
        began.elapsed() < Duration::from_secs(1),
        "Runtime joined a detached timer drain"
    );
    drop(store);
    assert!(JobStore::open(&path, 500, 64 * 1024 * 1024).is_err());
    let mut outcome = manager
        .close_observation
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .receiver
        .clone();
    drop(owned);
    let observer = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    observer.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if matches!(*outcome.borrow_and_update(), Outcome::Finished(Ok(()))) {
                    break;
                }
                outcome.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        retired.wait(Duration::from_secs(2)).await.unwrap();
    });
    // The manager and cached observation remain alive, but retain no file lock.
    assert_eq!(manager.close_started.load(Ordering::SeqCst), 1);
    let reopened = JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
    assert!(reopened.list().unwrap().is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn failed_close_is_retained_without_retry_or_false_suspension_confirmation() {
    let store = JobStore::in_memory().unwrap();
    let manager = manager();
    let missing = uuid::Uuid::new_v4().to_string();
    manager.active.lock().unwrap().insert(missing.clone());
    let first = manager
        .close_before(store.clone(), deadline())
        .await
        .unwrap_err()
        .to_string();
    assert!(first.contains("Schedule missing"));
    let second = manager
        .close_before(store.clone(), deadline())
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(first, second);
    assert_eq!(manager.close_started.load(Ordering::SeqCst), 1);
    assert!(manager.active.lock().unwrap().contains(&missing));
    assert!(manager.begin_journal_work().unwrap().is_none());
    assert_eq!(store.with_test_journal_lock(|db| db.total_changes()), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn runtime_shutdown_observes_the_timer_drain_without_blocking_single_thread_timers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("owner.json");
    std::fs::write(&path, serde_json::to_vec(&serde_json::json!({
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
    let manager = runtime.automation_timers.clone();
    let saved = crate::request_planning::tests::review(&runtime.engine);
    let owned = manager.begin_journal_work().unwrap().unwrap();
    let changes = runtime
        .engine
        .store
        .with_test_journal_lock(|db| db.total_changes());
    let closing = runtime.clone();
    let began = std::time::Instant::now();
    let request = tokio::spawn(async move { closing.shutdown().await });
    started(&manager).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        began.elapsed() < Duration::from_secs(1),
        "Runtime shutdown blocked the async timer"
    );
    assert!(!request.is_finished());
    assert!(manager.closing.load(Ordering::SeqCst));
    assert!(*runtime.engine.shutdown_receiver().borrow());
    assert!(
        runtime
            .engine
            .store_review_request(saved)
            .err()
            .unwrap()
            .to_string()
            .contains("stopping")
    );
    drop(owned);
    tokio::time::timeout(Duration::from_secs(3), request)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(manager.close_started.load(Ordering::SeqCst), 1);
    assert!(manager.clock_thread.lock().unwrap().is_none());
    assert!(!manager.journal_work.lock().unwrap().any());
    assert_eq!(
        runtime
            .engine
            .store
            .with_test_journal_lock(|db| db.total_changes()),
        changes
    );
    runtime.shutdown().await;
    assert_eq!(manager.close_started.load(Ordering::SeqCst), 1);
}
