//! Real authenticated CONTROL sockets with emulated executor receipts. This
//! tests coordinator ordering, NOT peer payload IO or physical two-PC acceptance.
use super::*;
use eefn::protocol::{read_message, write_message};
use tokio::io::BufReader;

struct Wire {
    io: BufReader<eefn::tls::NodeStream>,
    crypto: eefn::NodeCrypto,
}
impl Wire {
    async fn connect(server: &eefn::NodeServer, node: &str) -> Self {
        let policy = server.authentication_policy();
        let certificate = &policy.tls.as_ref().unwrap().certificate;
        let secret = policy.credentials[node].as_deref().unwrap();
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", server.port()))
            .await
            .unwrap();
        eefn::authentication::write_selector(&mut socket, node)
            .await
            .unwrap();
        let secured = eefn::tls::connect(
            socket,
            certificate,
            eefn::tls::client_config(certificate).unwrap(),
        )
        .await
        .unwrap();
        let mut wire = Self {
            io: BufReader::new(secured),
            crypto: eefn::NodeCrypto::new(secret).unwrap(),
        };
        wire.send(eefn::protocol::build_auth(
            &wire.crypto,
            node,
            eefn::VERSION,
        ))
        .await;
        assert_eq!(wire.read().await["type"], "ok");
        let offer = eefn::registration::Offer::new(&uuid::Uuid::new_v4().to_string()).unwrap();
        let mut registration = eefn::protocol::build_register(
            node,
            node,
            eefn::VERSION,
            &["peer.transfer".into()],
            &json!({}),
            &[],
        );
        registration["metadata"] =
            json!({"resources":[{"id":"transport","capability":"peer.transfer","available":true}]});
        registration["execution_grants"] = json!({"schema_version":1,"available":true,"limits":eefn::grants::GrantPolicy::default(),
            "deadline_guarantee":"rpc_future_only","timing_mode":eefn::grant_time::MODE,"retained_results":true});
        registration["registration_receipt"] = json!(offer);
        registration["peer_transfer"] = json!({"schema_version":1,"finite_transport":true,"runtime_generation":offer.runtime_id,
            "destination_address":if node=="destination" {Some("127.0.0.1:12345")} else {None}});
        wire.send(registration).await;
        assert_eq!(wire.read().await["type"], "registration_accepted");
        wire
    }
    async fn send(&mut self, value: Value) {
        write_message(&self.crypto, &mut self.io, &value)
            .await
            .unwrap();
    }
    async fn read(&mut self) -> Value {
        read_message(&self.crypto, &mut self.io)
            .await
            .unwrap()
            .unwrap()
    }
    async fn accept(&mut self, request: &Value, g: &ExecutionGrant) {
        let query = eefn::grant_time::LeaseQuery {
            kind: "grant_lease_probe".into(),
            schema_version: 1,
            id: uuid::Uuid::new_v4().to_string(),
            request_id: request["id"].as_str().unwrap().into(),
            node_id: g.executor_node.clone(),
            session_id: g.session_id.clone(),
            grant_id: g.grant_id.clone(),
            grant_sha256: definition_digest(&json!(g)).unwrap(),
        };
        self.send(json!(query)).await;
        let lease = self.read().await;
        assert_eq!(lease["type"], "grant_lease");
        assert!(lease["remaining_ms"].as_u64().unwrap() > 0);
        self.send(json!({"type":"grant_ack","id":request["id"],"grant":GrantReport::new(g,ReceiptState::Accepted,Value::Null,None)})).await;
    }
    fn receipt(request: &Value, g: &ExecutionGrant) -> GrantReport {
        let scope: Scope = serde_json::from_value(request["peer"]["scope"].clone()).unwrap();
        let (role, d) = eefn::peer::admission::Definition::from_grant(g).unwrap();
        GrantReport::new(
            g,
            ReceiptState::Completed,
            json!(eefn::peer::admission::TransferReceipt {
                schema_version: 1,
                pair_session_id: scope.session_id.clone(),
                scope_sha256: scope.digest().unwrap(),
                role,
                payload_bytes: d.payload_bytes,
                payload_sha256: d.payload_sha256.unwrap(),
                data_frames: d
                    .payload_bytes
                    .div_ceil(u64::from(d.limits.max_frame_bytes))
                    as u32,
                payload_retained: false,
                sink_effects_confirmed: false,
                producer_reported: false,
                sink_reported: false
            }),
            None,
        )
    }
}

#[tokio::test]
async fn real_control_dispatch_waits_for_durable_destination_ack_and_both_outcomes() {
    let f = Fixture::new(2 * 1024 * 1024);
    f.server.start().await.unwrap();
    let mut source = Wire::connect(&f.server, "source").await;
    let mut destination = Wire::connect(&f.server, "destination").await;
    let registry = crate::capability::CapabilityRegistry::default();
    for node in ["source", "destination"] {
        let mut p = crate::capability::CapabilityProvider::local(
            "peer.transfer",
            "*",
            json!({"resources":[{
            "id":"transport","capability":"peer.transfer","available":true,"area":[]}]}),
        );
        p.node_id = node.into();
        registry.register(p);
    }
    let driver = crate::request_execution::Driver::peer_fixture(
        f.engine.clone(),
        f.server.clone(),
        registry,
    );
    let (ready_received, ready_seen) = tokio::sync::oneshot::channel();
    let (allow_ready, ready_gate) = tokio::sync::oneshot::channel();
    let (allow_finish, finish_gate) = tokio::sync::oneshot::channel();
    let (source_received, mut source_seen) = tokio::sync::oneshot::channel();
    let (done, closing) = tokio::sync::watch::channel(false);
    let store = f.engine.store.clone();
    let mut closing_dest = closing.clone();
    let dest = tokio::spawn(async move {
        let req = destination.read().await;
        assert_eq!(req["type"], "execute_peer_grant");
        let g: ExecutionGrant = serde_json::from_value(req["grant"].clone()).unwrap();
        let saved = store.get(&g.job_id).unwrap();
        let e = saved.execution.unwrap();
        assert_eq!(e.attempts.len(), 2);
        assert!(e.attempts.iter().all(|a| a.state == AttemptState::Issued));
        assert_eq!(json!(e.peer.unwrap().scope), req["peer"]["scope"]);
        ready_received.send(()).unwrap();
        ready_gate.await.unwrap();
        destination.accept(&req, &g).await;
        finish_gate.await.unwrap();
        destination.send(json!({"type":"response","id":req["id"],"success":true,"grant":Wire::receipt(&req,&g)})).await;
        closing_dest.changed().await.unwrap();
    });
    let mut closing_source = closing;
    let src = tokio::spawn(async move {
        let req = source.read().await;
        assert_eq!(req["type"], "execute_peer_grant");
        source_received.send(()).unwrap();
        let g: ExecutionGrant = serde_json::from_value(req["grant"].clone()).unwrap();
        source.accept(&req, &g).await;
        source.send(json!({"type":"response","id":req["id"],"success":true,"grant":Wire::receipt(&req,&g)})).await;
        closing_source.changed().await.unwrap();
    });
    let id = f.plan.plan_id.clone();
    let job = id.clone();
    let execution = tokio::spawn(async move { driver.drive_peer(&job).await });
    tokio::time::timeout(Duration::from_secs(5), ready_seen)
        .await
        .unwrap()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        matches!(
            source_seen.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ),
        "source sent before durable destination ACK"
    );
    allow_ready.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), source_seen)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let p = f.engine.store.get(&id).unwrap();
            if p.tasks[0].status == TaskStatus::Completed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let waiting = f.engine.store.get(&id).unwrap();
    assert_eq!(waiting.status, PlanStatus::Running);
    assert_eq!(
        waiting.execution.as_ref().unwrap().attempts[1].state,
        AttemptState::Accepted
    );
    allow_finish.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), execution)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        f.engine.store.get(&id).unwrap().status,
        PlanStatus::Completed
    );
    done.send(true).unwrap();
    src.await.unwrap();
    dest.await.unwrap();
    f.server.stop().await;
}

#[tokio::test]
async fn peer_issuance_retries_an_unobserved_native_checkpoint_then_dispatches() {
    let f = Fixture::new(2 * 1024 * 1024);
    f.server.start().await.unwrap();
    let mut source = Wire::connect(&f.server, "source").await;
    let mut destination = Wire::connect(&f.server, "destination").await;
    let registry = crate::capability::CapabilityRegistry::default();
    for node in ["source", "destination"] {
        let mut p = crate::capability::CapabilityProvider::local(
            "peer.transfer",
            "*",
            json!({"resources":[{
            "id":"transport","capability":"peer.transfer","available":true,"area":[]}]}),
        );
        p.node_id = node.into();
        registry.register(p);
    }
    let driver = crate::request_execution::Driver::peer_fixture(
        f.engine.clone(),
        f.server.clone(),
        registry,
    );
    let (ready_received, ready_seen) = tokio::sync::oneshot::channel();
    let (allow_ready, ready_gate) = tokio::sync::oneshot::channel();
    let (allow_finish, finish_gate) = tokio::sync::oneshot::channel();
    let (source_received, mut source_seen) = tokio::sync::oneshot::channel();
    let (done, closing) = tokio::sync::watch::channel(false);
    let store = f.engine.store.clone();
    let mut closing_dest = closing.clone();
    let dest = tokio::spawn(async move {
        let req = destination.read().await;
        assert_eq!(req["type"], "execute_peer_grant");
        let g: ExecutionGrant = serde_json::from_value(req["grant"].clone()).unwrap();
        let saved = store.get(&g.job_id).unwrap();
        let e = saved.execution.unwrap();
        assert_eq!(e.attempts.len(), 2);
        assert!(e.attempts.iter().all(|a| a.state == AttemptState::Issued));
        assert_eq!(json!(e.peer.unwrap().scope), req["peer"]["scope"]);
        ready_received.send(()).unwrap();
        ready_gate.await.unwrap();
        destination.accept(&req, &g).await;
        finish_gate.await.unwrap();
        destination.send(json!({"type":"response","id":req["id"],"success":true,"grant":Wire::receipt(&req,&g)})).await;
        closing_dest.changed().await.unwrap();
    });
    let mut closing_source = closing;
    let src = tokio::spawn(async move {
        let req = source.read().await;
        assert_eq!(req["type"], "execute_peer_grant");
        source_received.send(()).unwrap();
        let g: ExecutionGrant = serde_json::from_value(req["grant"].clone()).unwrap();
        source.accept(&req, &g).await;
        source.send(json!({"type":"response","id":req["id"],"success":true,"grant":Wire::receipt(&req,&g)})).await;
        closing_source.changed().await.unwrap();
    });
    let id = f.plan.plan_id.clone();
    let job = id.clone();
    // The first grant checkpoint attempt ends unobserved before write entry;
    // the driver retries it on the native slot and dispatches once saved.
    f.engine.store.inject_driver_checkpoint_unobserved(1);
    let execution = tokio::spawn(async move { driver.drive_peer(&job).await });
    tokio::time::timeout(Duration::from_secs(5), ready_seen)
        .await
        .unwrap()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        matches!(
            source_seen.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ),
        "source sent before durable destination ACK"
    );
    allow_ready.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), source_seen)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let p = f.engine.store.get(&id).unwrap();
            if p.tasks[0].status == TaskStatus::Completed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let waiting = f.engine.store.get(&id).unwrap();
    assert_eq!(waiting.status, PlanStatus::Running);
    assert_eq!(
        waiting.execution.as_ref().unwrap().attempts[1].state,
        AttemptState::Accepted
    );
    allow_finish.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), execution)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        f.engine.store.get(&id).unwrap().status,
        PlanStatus::Completed
    );
    assert_eq!(f.engine.store.driver_checkpoint_retries(), 1);
    done.send(true).unwrap();
    src.await.unwrap();
    dest.await.unwrap();
    f.server.stop().await;
}

#[tokio::test]
async fn peer_stop_before_issuance_settles_through_the_native_checkpoint() {
    let f = Fixture::new(2 * 1024 * 1024);
    let id = f.plan.plan_id.clone();
    f.engine
        .store
        .change(&id, "Fixture stop requested before issuance", |p| {
            p.status = PlanStatus::Stopping;
            Ok(())
        })
        .unwrap();
    let stopping = f.engine.store.get(&id).unwrap();
    assert!(stopping.execution.as_ref().unwrap().attempts.is_empty());
    let driver = crate::request_execution::Driver::peer_fixture(
        f.engine.clone(),
        f.server.clone(),
        crate::capability::CapabilityRegistry::default(),
    );
    // One unobserved attempt, then the settlement is written natively.
    f.engine.store.inject_driver_checkpoint_unobserved(1);
    tokio::time::timeout(Duration::from_secs(5), driver.drive_peer(&id))
        .await
        .unwrap()
        .unwrap();
    let settled = f.engine.store.get(&id).unwrap();
    assert_eq!(settled.status, PlanStatus::Cancelled);
    assert_eq!(settled.revision, stopping.revision + 1);
    assert!(
        settled
            .tasks
            .iter()
            .all(|t| t.status != TaskStatus::Pending)
    );
    assert!(settled.execution.as_ref().unwrap().attempts.is_empty());
    assert_eq!(f.engine.store.driver_checkpoint_retries(), 1);
    // A second driver run on the settled plan writes nothing.
    driver.drive_peer(&id).await.unwrap();
    assert_eq!(json!(f.engine.store.get(&id).unwrap()), json!(settled));
}

#[tokio::test]
async fn executors_silent_after_ack_end_at_the_lease_without_reissue_or_completion() {
    // Gate 4 "partition": both executors stay connected and acknowledge their
    // grants, then never answer again. Nothing is reported complete, the driver
    // stops at the lease bound, and a second driver run issues nothing new.
    let f = Fixture::new(2 * 1024 * 1024);
    f.server.start().await.unwrap();
    let mut source = Wire::connect(&f.server, "source").await;
    let mut destination = Wire::connect(&f.server, "destination").await;
    let registry = crate::capability::CapabilityRegistry::default();
    for node in ["source", "destination"] {
        let mut p = crate::capability::CapabilityProvider::local(
            "peer.transfer",
            "*",
            json!({"resources":[{
            "id":"transport","capability":"peer.transfer","available":true,"area":[]}]}),
        );
        p.node_id = node.into();
        registry.register(p);
    }
    let driver = crate::request_execution::Driver::peer_fixture(
        f.engine.clone(),
        f.server.clone(),
        registry,
    );
    let (done, closing) = tokio::sync::watch::channel(false);
    let mut closing_dest = closing.clone();
    let dest = tokio::spawn(async move {
        let req = destination.read().await;
        assert_eq!(req["type"], "execute_peer_grant");
        let g: ExecutionGrant = serde_json::from_value(req["grant"].clone()).unwrap();
        destination.accept(&req, &g).await;
        // Silent but connected: no completion, no further messages.
        closing_dest.changed().await.unwrap();
    });
    let mut closing_source = closing;
    let src = tokio::spawn(async move {
        // A missing dispatch must fail the assertions below, not hang here.
        let request = tokio::select! {
            req = source.read() => Some(req),
            _ = closing_source.changed() => None,
        };
        if let Some(req) = request {
            assert_eq!(req["type"], "execute_peer_grant");
            let g: ExecutionGrant = serde_json::from_value(req["grant"].clone()).unwrap();
            source.accept(&req, &g).await;
            closing_source.changed().await.unwrap();
        }
    });
    let id = f.plan.plan_id.clone();
    let outcome = tokio::time::timeout(Duration::from_secs(40), driver.drive_peer(&id))
        .await
        .expect("A silent executor kept the driver past its lease bound");
    assert!(
        outcome.is_err(),
        "silence must never be reported as completion"
    );
    let after = f.engine.store.get(&id).unwrap();
    assert_ne!(after.status, PlanStatus::Completed);
    let attempts = &after.execution.as_ref().unwrap().attempts;
    assert_eq!(attempts.len(), 2, "exactly the two original grants");
    for a in attempts {
        assert!(
            matches!(
                a.state,
                AttemptState::Issued | AttemptState::Accepted | AttemptState::Unknown
            ),
            "silence left {:?}",
            a.state
        );
        assert!(
            a.final_report().is_none_or(|r| !r.success),
            "no completion from silence"
        );
    }
    let grants: Vec<_> = attempts.iter().map(|a| a.grant.grant_id.clone()).collect();
    // A second driver run never reissues or replays the uncertain attempts.
    let again = tokio::time::timeout(Duration::from_secs(10), driver.drive_peer(&id)).await;
    assert!(
        again.is_ok(),
        "a second driver run must not wait on the silent executors"
    );
    let later = f.engine.store.get(&id).unwrap();
    let later_attempts = &later.execution.as_ref().unwrap().attempts;
    assert_eq!(
        later_attempts
            .iter()
            .map(|a| a.grant.grant_id.clone())
            .collect::<Vec<_>>(),
        grants
    );
    done.send(true).unwrap();
    src.await.unwrap();
    dest.await.unwrap();
    f.server.stop().await;
}

#[tokio::test]
async fn executor_backend_failure_after_ack_fails_without_success_retry_or_reissue() {
    // Gate 4 "backend crash": an executor acknowledges, then reports that its
    // backend failed, exactly as the eefn runtime does (an Unknown receipt with
    // an error code and success false). The failure is retained as evidence,
    // never as success, and no grant is retried or reissued.
    let f = Fixture::new(2 * 1024 * 1024);
    f.server.start().await.unwrap();
    let mut source = Wire::connect(&f.server, "source").await;
    let mut destination = Wire::connect(&f.server, "destination").await;
    let registry = crate::capability::CapabilityRegistry::default();
    for node in ["source", "destination"] {
        let mut p = crate::capability::CapabilityProvider::local(
            "peer.transfer",
            "*",
            json!({"resources":[{
            "id":"transport","capability":"peer.transfer","available":true,"area":[]}]}),
        );
        p.node_id = node.into();
        registry.register(p);
    }
    let driver = crate::request_execution::Driver::peer_fixture(
        f.engine.clone(),
        f.server.clone(),
        registry,
    );
    let failed = |request: &Value, g: &ExecutionGrant| {
        json!({"type":"response","id":request["id"],"success":false,
            "grant":GrantReport::new(g, ReceiptState::Unknown, Value::Null, Some("execution_failed_effects_unknown"))})
    };
    let (done, closing) = tokio::sync::watch::channel(false);
    let mut closing_dest = closing.clone();
    let dest = tokio::spawn(async move {
        let req = destination.read().await;
        assert_eq!(req["type"], "execute_peer_grant");
        let g: ExecutionGrant = serde_json::from_value(req["grant"].clone()).unwrap();
        destination.accept(&req, &g).await;
        destination.send(failed(&req, &g)).await;
        closing_dest.changed().await.unwrap();
    });
    let mut closing_source = closing;
    let src = tokio::spawn(async move {
        // The source is normally dispatched once the destination's ACK is
        // durable. If the failure is settled first, the source may get nothing
        // or a stop instead; only an execution request is answered here.
        let request = tokio::select! {
            req = source.read() => Some(req),
            _ = closing_source.changed() => None,
        };
        if let Some(req) = request.filter(|r| r["type"] == "execute_peer_grant") {
            let g: ExecutionGrant = serde_json::from_value(req["grant"].clone()).unwrap();
            source.accept(&req, &g).await;
            source.send(failed(&req, &g)).await;
            closing_source.changed().await.unwrap();
        }
    });
    let id = f.plan.plan_id.clone();
    let outcome = tokio::time::timeout(Duration::from_secs(30), driver.drive_peer(&id))
        .await
        .expect("A backend failure report kept the driver waiting");
    let after = f.engine.store.get(&id).unwrap();
    assert_ne!(
        after.status,
        PlanStatus::Completed,
        "a backend failure must never complete the plan ({:?})",
        outcome.as_ref().err()
    );
    let attempts = &after.execution.as_ref().unwrap().attempts;
    assert_eq!(attempts.len(), 2, "exactly the two original grants");
    for a in attempts {
        assert!(
            a.final_report().is_none_or(|r| !r.success),
            "no success from a failed backend"
        );
    }
    // The destination's failure report is durably kept as evidence.
    let failed_destination = attempts
        .iter()
        .find(|a| a.grant.executor_node == "destination")
        .unwrap();
    assert_eq!(
        failed_destination.state,
        crate::request_execution::AttemptState::Unknown
    );
    let evidence = failed_destination
        .final_report()
        .expect("the backend failure report was not saved");
    assert_eq!(evidence.state, ReceiptState::Unknown);
    assert_eq!(
        evidence.error_code.as_deref(),
        Some("execution_failed_effects_unknown")
    );
    let grants: Vec<_> = attempts.iter().map(|a| a.grant.grant_id.clone()).collect();
    let _ = tokio::time::timeout(Duration::from_secs(10), driver.drive_peer(&id))
        .await
        .expect("a second driver run must not wait on failed executors");
    let later = f.engine.store.get(&id).unwrap();
    assert_eq!(
        later
            .execution
            .as_ref()
            .unwrap()
            .attempts
            .iter()
            .map(|a| a.grant.grant_id.clone())
            .collect::<Vec<_>>(),
        grants,
        "no retry or reissue"
    );
    done.send(true).unwrap();
    src.await.unwrap();
    dest.await.unwrap();
    f.server.stop().await;
}
