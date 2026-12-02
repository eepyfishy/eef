// Gate 4 "unauthorized lookup": an origin's explicit node selection never
// compiles to a node the owner has not disclosed to it. Real coordinator and
// authenticated registrations; no approval, grant or execution participates.

fn disclosure_context(origin: &str) -> RequestContext {
    RequestContext::new(uuid::Uuid::new_v4().to_string(), origin.into(), vec![]).unwrap()
}

fn explicit_node_input(node: &str) -> ConcreteInput {
    ConcreteInput {
        schema_version: 1,
        original_text: "Inspect status on the selected node".into(),
        title: "Status".into(),
        input: eefn::request_planning::PlanInput {
            schema_version: 1,
            template: "system_info".into(),
            params: json!({}),
            constraints: json!({"node_id": node}),
        },
    }
}

#[tokio::test]
async fn explicit_node_selection_cannot_compile_to_an_undisclosed_node() {
    let dir = tempfile::tempdir().unwrap();
    let identity = eefn::tls::CoordinatorIdentity::generate().unwrap();
    let keys = std::collections::BTreeMap::from([
        ("origin", eefn::authentication::generate_credential()),
        ("shared", eefn::authentication::generate_credential()),
        ("hidden", eefn::authentication::generate_credential()),
    ]);
    let config = dir.path().join("owner.json");
    std::fs::write(&config, serde_json::to_vec(&json!({
        "node":{"psk":"","host":"127.0.0.1","port":0,"authentication":{"allow_legacy":false,"tls":identity,"credentials":keys}},
        "discovery":{"grants":{"origin":["shared"]},"freshness_seconds":30},
        "update":{"policy":"off"},"python":{"plugins":[]},"firmware":{"repository":dir.path().join("firmware")}
    })).unwrap()).unwrap();
    let runtime = crate::Runtime::initialize(
        crate::config::Config::load(Some(&config)).unwrap(),
        dir.path().join("owner.db"),
        false,
    )
    .await
    .unwrap();
    let mut nodes = Vec::new();
    for node in ["origin", "shared", "hidden"] {
        let home = dir.path().join(node);
        std::fs::create_dir_all(&home).unwrap();
        let mut settings = eefn::setup::defaults();
        settings["node_id"] = json!(node);
        let path = home.join("node.json");
        eefn::setup::write_json(&path, &settings).unwrap();
        let service = eefn::NodeService::new(path, node.into());
        let generation = uuid::Uuid::new_v4().to_string();
        service.live.lock().unwrap()["runtime_id"] = json!(generation);
        let engine = std::sync::Arc::new(
            eefn::NodeEngine::new(false, vec![], home.clone())
                .unwrap()
                .with_service(service.clone()),
        );
        let client_config: eefn::NodeClientConfig = serde_json::from_value(json!({
            "node_id":node,"auth_mode":"node_credential","psk":keys[node],
            "coordinator_certificate":identity.certificate,
            "endpoints":[format!("127.0.0.1:{}",runtime.node_server.port())],
            "ollama_url":"http://127.0.0.1:9","heartbeat_seconds":0.2
        }))
        .unwrap();
        let client = eefn::NodeClient::new(client_config, engine)
            .unwrap()
            .with_status(service.live.clone())
            .with_registration_runtime(&generation)
            .unwrap()
            .with_grants(&home.join("grants.db"), Default::default());
        nodes.push(tokio::spawn(async move { client.connect_once().await }));
    }
    // The owner's registry sees every node, including the undisclosed one.
    let visible = |node: &str| {
        runtime
            .registry
            .find_best_scoped("system.info", "run", &json!({"node_id": node}), None, None)
            .is_some()
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let mut ready = true;
            for node in ["origin", "shared", "hidden"] {
                ready &= runtime.node_server.node_state(node).await.is_some() && visible(node);
            }
            if ready {
                break;
            }
            if let Some(index) = nodes.iter().position(|n| n.is_finished()) {
                let ended = nodes.swap_remove(index).await;
                panic!("A fixture node ended before registration: {ended:?}");
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fixture nodes never registered");

    // An undisclosed node and a node that does not exist are refused alike,
    // so the refusal does not reveal that the hidden node is connected.
    let mut refusals = Vec::new();
    for node in ["hidden", "absent"] {
        let context = disclosure_context("origin");
        let error = runtime
            .origin_concrete_request(explicit_node_input(node), &context)
            .await
            .expect_err("an explicit selection outside the origin's disclosure compiled");
        refusals.push(error.to_string());
        // At most the reviewed source is retained: nothing is bound, approved
        // or dispatched, and no binding names the undisclosed node.
        for job in runtime.engine.store.list().unwrap() {
            assert!(
                job.planning
                    .as_ref()
                    .is_none_or(|p| p.bindings.iter().all(|b| b.node_id != "hidden")),
                "a plan was bound to the undisclosed node"
            );
            if job
                .goal
                .request_context
                .as_ref()
                .is_some_and(|c| c.request_id() == context.request_id())
            {
                assert_eq!(job.status, PlanStatus::Review);
                assert!(job.planning.is_none() && job.approval.is_none());
                assert!(job.execution.is_none());
            }
        }
    }
    assert_eq!(
        refusals[0], refusals[1],
        "the refusal must not distinguish a hidden node from a missing one"
    );
    assert!(!refusals[0].contains("hidden"), "{}", refusals[0]);

    // Control: the same request to a disclosed node compiles and binds there.
    let context = disclosure_context("origin");
    runtime
        .origin_concrete_request(explicit_node_input("shared"), &context)
        .await
        .expect("a disclosed explicit node must compile");
    let compiled = runtime
        .engine
        .store
        .list()
        .unwrap()
        .into_iter()
        .find(|job| {
            job.goal
                .request_context
                .as_ref()
                .is_some_and(|c| c.request_id() == context.request_id())
        })
        .unwrap();
    assert_eq!(compiled.status, PlanStatus::AwaitingApproval);
    let bindings = &compiled.planning.as_ref().unwrap().bindings;
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].node_id, "shared");
    assert!(compiled.approval.is_none() && compiled.execution.is_none());
    for node in nodes {
        node.abort();
    }
    runtime.shutdown().await;
}
