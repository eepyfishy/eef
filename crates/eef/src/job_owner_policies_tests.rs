use super::*;
use eefn::interpreter_policy::{Limits, Scope};
use serde_json::json;
use std::{
    sync::{atomic::Ordering, mpsc},
    time::Duration,
};

fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}
fn approve(generation: u64) -> Command {
    Command::Approve {
        operation_id: uuid(),
        generation,
        scope: Scope {
            origin_nodes: vec!["input-node".into()],
            provider_nodes: vec!["model-node".into()],
        },
        limits: Limits::default(),
        valid_for_ms: None,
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
    .expect("Expected native policy observation did not arrive");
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
struct Owner {
    authority: OwnerPolicyAuthority,
    changes: tokio::sync::watch::Receiver<u64>,
    _directory: tempfile::TempDir,
}
/// Saved settings equal the applied pinned identity, so a fresh approval has
/// a current issuer exactly as on a provisioned coordinator.
fn owner() -> Owner {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("eef.yaml");
    let applied = eefn::authentication::AuthenticationPolicy {
        allow_legacy: false,
        legacy_this_pc_only: false,
        credentials: std::collections::BTreeMap::from([(
            "input-node".into(),
            Some(eefn::authentication::generate_credential()),
        )]),
        tls: Some(eefn::tls::CoordinatorIdentity::generate().unwrap()),
    };
    let saved = json!({"node": {"authentication": serde_json::to_value(&applied).unwrap()}});
    std::fs::write(&path, serde_json::to_string(&saved).unwrap()).unwrap();
    let (changes, observed) = tokio::sync::watch::channel(0);
    Owner {
        authority: OwnerPolicyAuthority {
            runtime: uuid(),
            config: crate::config::Config::load(Some(&path)).unwrap(),
            applied,
            changes,
        },
        changes: observed,
        _directory: directory,
    }
}
fn direct(store: &JobStore, owner: &Owner, command: Command) -> Value {
    store
        .owner_interpreter_policy_command(command, &owner.authority, &|| true, &|| Ok(()))
        .unwrap()
}
fn changes(store: &JobStore) -> u64 {
    store.with_test_journal_lock(|db| db.total_changes())
}

#[tokio::test(flavor = "current_thread")]
async fn owner_policy_commands_keep_async_timers_running_while_the_journal_is_held() {
    let store = JobStore::in_memory().unwrap();
    let owner = owner();
    let seeded = direct(&store, &owner, approve(0));
    assert_eq!(seeded["changed"], true);
    assert!(owner.changes.has_changed().unwrap());
    let id: String = seeded["authorization"]["id"].as_str().unwrap().into();
    let before = changes(&store);
    let held = hold(store.clone()).await;
    let mut tasks = Vec::new();
    for command in [
        Command::Show { id: None },
        Command::List {
            limit: 5,
            after_generation: None,
        },
    ] {
        let reading = store.clone();
        let authority = owner.authority.clone();
        tasks.push(tokio::spawn(async move {
            let value = reading
                .owner_interpreter_policy_before(command.clone(), authority.clone(), deadline())
                .await?;
            anyhow::ensure!(eefn::interpreter_policy::confirmed(
                &value,
                &command,
                &authority.runtime
            ));
            Ok::<Value, anyhow::Error>(value)
        }));
    }
    wait(|| store.owner_policies.started.load(Ordering::SeqCst) == 1).await;
    // One native worker owns the journal wait; the second command stays queued
    // with its capacity charged. The current-thread runtime still runs timers.
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(tasks.iter().all(|task| !task.is_finished()));
    assert_eq!(store.owner_policies.slots.available_permits(), 0);
    let refused = store
        .owner_interpreter_policy_before(
            Command::Revoke {
                id: id.clone(),
                revision: 1,
                operation_id: uuid(),
            },
            owner.authority.clone(),
            deadline(),
        )
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("capacity unavailable"));
    assert_eq!(store.owner_policies.started.load(Ordering::SeqCst), 1);
    drop(held);
    for task in tasks {
        let value = task.await.unwrap().unwrap();
        assert_eq!(value["changed"], false);
        assert_eq!(value["grants_issued"], false);
        assert_eq!(value["model_inference_requested"], false);
    }
    wait(|| store.owner_policies.slots.available_permits() == 2).await;
    assert_eq!(changes(&store), before);
    let shown = store
        .owner_interpreter_policy_before(
            Command::Show { id: Some(id) },
            owner.authority.clone(),
            deadline(),
        )
        .await
        .unwrap();
    assert_eq!(shown["authorization"], seeded["authorization"]);
}

#[test]
fn saved_settings_write_during_fresh_approval_refuses_before_any_write() {
    let store = JobStore::in_memory().unwrap();
    let owner = owner();
    let before = changes(&store);
    let calls = std::cell::Cell::new(0);
    let entered = std::cell::Cell::new(false);
    let command = approve(0);
    let error = store
        .owner_interpreter_policy_command(
            command.clone(),
            &owner.authority,
            &|| {
                calls.set(calls.get() + 1);
                if calls.get() == 4 {
                    // The journal guard is held here; the configuration edit
                    // fence is not, so an ordinary saved-settings edit proceeds.
                    owner
                        .authority
                        .config
                        .edit_for_restart(|saved| {
                            saved["identity"]["name"] = json!("Saved during approval");
                            Ok(((), true))
                        })
                        .unwrap();
                }
                true
            },
            &|| {
                entered.set(true);
                Ok(())
            },
        )
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Saved coordinator settings changed"),
        "{error}"
    );
    assert!(calls.get() >= 4);
    assert!(!entered.get());
    assert_eq!(changes(&store), before);
    assert!(!owner.changes.has_changed().unwrap());
    assert!(direct(&store, &owner, Command::Show { id: None })["authorization"].is_null());
    // The same receipt is still unused; a new read sees the new generation.
    let saved = direct(&store, &owner, command);
    assert_eq!(saved["changed"], true);
    assert_eq!(saved["authorization"]["generation"], 1);
    assert!(owner.changes.has_changed().unwrap());
    assert_eq!(changes(&store), before + 1);
}

#[test]
fn abandoned_owner_commands_refuse_before_any_scan_or_write() {
    let store = JobStore::in_memory().unwrap();
    let owner = owner();
    let seeded = direct(&store, &owner, approve(0));
    let id: String = seeded["authorization"]["id"].as_str().unwrap().into();
    let before = changes(&store);
    let entered = std::cell::Cell::new(false);
    for (command, refusal) in [
        (
            approve(1),
            "receipt lookup abandoned before its journal query",
        ),
        (
            Command::Show { id: None },
            "command abandoned before storage",
        ),
        (
            Command::Revoke {
                id: id.clone(),
                revision: 1,
                operation_id: uuid(),
            },
            "command abandoned before storage",
        ),
    ] {
        let error = store
            .owner_interpreter_policy_command(command, &owner.authority, &|| false, &|| {
                entered.set(true);
                Ok(())
            })
            .unwrap_err();
        assert!(error.to_string().contains(refusal), "{error}");
    }
    assert!(!entered.get());
    assert_eq!(changes(&store), before);
}

#[tokio::test(flavor = "current_thread")]
async fn abandoned_policy_commands_cannot_write_late_and_keep_capacity_charged() {
    let store = JobStore::in_memory().unwrap();
    let owner = owner();
    let seeded = direct(&store, &owner, approve(0));
    let id: String = seeded["authorization"]["id"].as_str().unwrap().into();
    let revoke = |operation_id: String| Command::Revoke {
        id: id.clone(),
        revision: 1,
        operation_id,
    };
    let before = changes(&store);
    let held = hold(store.clone()).await;
    let writing = store.clone();
    let authority = owner.authority.clone();
    // A fresh approval: its abandoned initial receipt lookup cannot scan late.
    let command = approve(1);
    let first = tokio::spawn(async move {
        writing
            .owner_interpreter_policy_before(command, authority, deadline())
            .await
    });
    wait(|| store.owner_policies.started.load(Ordering::SeqCst) == 1).await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    // Cancellation does not release capacity owned by the actual native work.
    assert_eq!(store.owner_policies.slots.available_permits(), 1);
    let late = store
        .owner_interpreter_policy_before(
            revoke(uuid()),
            owner.authority.clone(),
            Instant::now() + Duration::from_millis(30),
        )
        .await
        .unwrap_err();
    assert!(!late.is::<OwnerPolicyUnconfirmed>());
    assert_eq!(store.owner_policies.slots.available_permits(), 0);
    let refused = store
        .owner_interpreter_policy_before(revoke(uuid()), owner.authority.clone(), deadline())
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("capacity unavailable"));
    drop(held);
    wait(|| store.owner_policies.slots.available_permits() == 2).await;
    assert_eq!(changes(&store), before);
    let shown = direct(
        &store,
        &owner,
        Command::Show {
            id: Some(id.clone()),
        },
    );
    assert_eq!(shown["authorization"]["revision"], 1);
    assert!(shown["authorization"]["revocation"].is_null());
    assert_eq!(shown["current_generation"], 1);
    // A pre-closed observation also cannot begin a later write.
    let fence = Arc::new(WriteFence::default());
    assert!(!fence.close());
    assert!(
        store
            .owner_interpreter_policy_fenced(
                revoke(uuid()),
                owner.authority.clone(),
                deadline(),
                fence
            )
            .await
            .is_err()
    );
    assert_eq!(changes(&store), before);
}

#[tokio::test(flavor = "current_thread")]
async fn entered_policy_revocation_is_unconfirmed_and_commits_once_later() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("policy.db");
    drop(rusqlite::Connection::open(&path).unwrap());
    let store = JobStore::open(&path, 20, 1024 * 1024).unwrap();
    let mut owner = owner();
    let seeded = direct(&store, &owner, approve(0));
    owner.changes.borrow_and_update();
    let id: String = seeded["authorization"]["id"].as_str().unwrap().into();
    let before = changes(&store);
    let blocker = rusqlite::Connection::open(&path).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let revoke = Command::Revoke {
        id: id.clone(),
        revision: 1,
        operation_id: uuid(),
    };
    let fence = Arc::new(WriteFence::default());
    let native_fence = fence.clone();
    let writing = store.clone();
    let authority = owner.authority.clone();
    let command = revoke.clone();
    let task = tokio::spawn(async move {
        writing
            .owner_interpreter_policy_fenced(
                command,
                authority,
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
    assert!(error.is::<OwnerPolicyUnconfirmed>());
    assert_eq!(store.owner_policies.slots.available_permits(), 1);
    assert_eq!(
        blocker
            .query_row(
                "SELECT count(*) FROM interpreter_service_policies WHERE revocation_receipt IS NOT NULL",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    blocker.execute_batch("ROLLBACK").unwrap();
    wait(|| store.owner_policies.slots.available_permits() == 2).await;
    // The committed revocation still wakes policy observers after abandonment.
    assert!(owner.changes.has_changed().unwrap());
    let shown = direct(&store, &owner, Command::Show { id: Some(id) });
    assert_eq!(shown["authorization"]["revision"], 2);
    assert_eq!(changes(&store), before + 1);
    let reused = store
        .owner_interpreter_policy_before(revoke, owner.authority.clone(), deadline())
        .await
        .unwrap();
    assert_eq!(reused["reused"], true);
    assert_eq!(reused["changed"], false);
    assert_eq!(changes(&store), before + 1);
}
