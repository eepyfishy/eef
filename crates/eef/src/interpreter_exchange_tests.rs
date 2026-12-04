use super::*;
use eefn::{
    context::RequestContext,
    interpreter_policy::{Authorization, Command, Scope},
    interpreter_task::{Snapshot, Source},
};
use serde_json::Value;
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}
fn proposal(question: bool) -> Value {
    json!({"schema_version":1,"intent":"information","goal":"Inspect node status","context_hints":[],"constraints":[],"suggested_capabilities":["system.info"],"complexity":"simple","workload":"one_shot","needs_clarification":question,"clarification":if question{json!("Which node?")}else{Value::Null}})
}
struct Model {
    calls: AtomicUsize,
    requests: Mutex<Vec<Value>>,
    hold: AtomicBool,
    bad: AtomicBool,
    method: AtomicBool,
    question: AtomicBool,
    gate: tokio::sync::Semaphore,
}
struct Fixture {
    runtime: Option<Arc<Runtime>>,
    nodes: Vec<tokio::task::JoinHandle<anyhow::Result<()>>>,
    server: Option<tokio::task::JoinHandle<()>>,
    model: Arc<Model>,
    pin: PolicyPin,
    services: Vec<Arc<eefn::NodeService>>,
    _preview_guards: Vec<eefn::request_preview::PreviewGuard>,
    _dir: tempfile::TempDir,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        for node in &self.nodes {
            node.abort()
        }
        if let Some(server) = &self.server {
            server.abort()
        }
    }
}
impl Fixture {
    fn runtime(&self) -> &Arc<Runtime> {
        self.runtime.as_ref().unwrap()
    }
    async fn new() -> Self {
        Self::with_input_policy(Default::default()).await
    }
    async fn with_input_policy(input_policy: eefn::request_input::InputPolicy) -> Self {
        Self::with_limits(input_policy, None).await
    }
    async fn with_limits(
        input_policy: eefn::request_input::InputPolicy,
        max_bytes: Option<usize>,
    ) -> Self {
        Self::with_model_ceiling(input_policy, max_bytes, None).await
    }
    async fn with_model_ceiling(
        input_policy: eefn::request_input::InputPolicy,
        max_bytes: Option<usize>,
        model_limit: Option<u32>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(Model {
            calls: AtomicUsize::new(0),
            requests: Mutex::new(vec![]),
            hold: AtomicBool::new(false),
            bad: AtomicBool::new(false),
            method: AtomicBool::new(false),
            question: AtomicBool::new(false),
            gate: tokio::sync::Semaphore::new(0),
        });
        let called = model.clone();
        let app = axum::Router::new()
            .route(
                "/api/tags",
                axum::routing::get(|| async { axum::Json(json!({"models":[{"name":"chosen"}]})) }),
            )
            .route(
                "/api/chat",
                axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                    let model = called.clone();
                    async move {
                        model.requests.lock().unwrap().push(body.clone());
                        model.calls.fetch_add(1, Ordering::SeqCst);
                        if model.hold.load(Ordering::SeqCst) {
                            model.gate.acquire().await.unwrap().forget();
                        }
                        let preparing = body["messages"][0]["content"].as_str()
                            .is_some_and(|s| s.starts_with("Propose one method"));
                        let text = if model.bad.load(Ordering::SeqCst) {
                            "broken model output".into()
                        } else if !preparing {
                            proposal(model.question.load(Ordering::SeqCst)).to_string()
                        } else if model.method.load(Ordering::SeqCst) {
                            json!({"schema_version":1,"method":{"schema_version":1,
                                "template":"system_info","params":{},"constraints":{}},"clarification":null}).to_string()
                        } else {
                            json!({"schema_version":1,"method":null,"clarification":"Which node?"})
                                .to_string()
                        };
                        axum::Json(
                            json!({"done":true,"done_reason":"stop","message":{"content":text}}),
                        )
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let identity = eefn::tls::CoordinatorIdentity::generate().unwrap();
        let keys = std::collections::BTreeMap::from([
            ("input", eefn::authentication::generate_credential()),
            ("provider", eefn::authentication::generate_credential()),
        ]);
        let config = dir.path().join("owner.json");
        let mut settings = json!({"node":{"psk":"","host":"127.0.0.1","port":0,"authentication":{"allow_legacy":false,"tls":identity,"credentials":keys}},"discovery":{"grants":{"input":["provider"]},"freshness_seconds":30},"update":{"policy":"off"},"python":{"plugins":[]},"firmware":{"repository":dir.path().join("firmware")}});
        if let Some(max_bytes) = max_bytes {
            settings["jobs"] = json!({"max_count":64,"max_bytes":max_bytes});
        }
        std::fs::write(&config, serde_json::to_vec(&settings).unwrap()).unwrap();
        let runtime = Runtime::initialize(
            crate::config::Config::load(Some(&config)).unwrap(),
            dir.path().join("owner.db"),
            false,
        )
        .await
        .unwrap();
        runtime
            .config
            .edit_for_restart(|saved| {
                saved["node"]["port"] = json!(runtime.node_server.port());
                Ok(((), true))
            })
            .unwrap();
        let mut nodes = vec![];
        let mut services = vec![];
        let mut preview_guards = vec![];
        for node in ["input", "provider"] {
            let serving = node == "provider";
            let selected:eefn::SelectedModel=serde_json::from_value(json!({"model_id":"chosen","modality":"text","selection":{"roles":["request_interpreter"]}})).unwrap();
            let mut settings = eefn::setup::defaults();
            settings["node_id"] = json!(node);
            settings["name"] = json!("Exchange fixture");
            settings["permissions"]["interpreter_sharing"] = json!(serving);
            let applied_input_policy = if serving {
                Default::default()
            } else {
                input_policy
            };
            settings["input_workflow"] = json!(applied_input_policy);
            settings["models"] = json!({"provider":"ollama","ollama":{"base_url":url,"selected":if serving{vec![selected.clone()]}else{vec![]}},"llamacpp":{"slots":[]}});
            let model_policy = eefn::model_lifecycle_policy::ModelLifecyclePolicy {
                max_in_flight_requests: if serving { model_limit } else { None },
                ..Default::default()
            };
            if model_limit.is_some() && serving {
                settings["model_lifecycle"] = json!(model_policy);
            }
            let path = dir.path().join(format!("{node}.json"));
            eefn::setup::write_json(&path, &settings).unwrap();
            let service = eefn::NodeService::new(path, node.into());
            let generation = uuid();
            service.live.lock().unwrap()["runtime_id"] = json!(generation);
            let engine = Arc::new(
                eefn::NodeEngine::new(false, vec![], dir.path().into())
                    .unwrap()
                    .with_policy(serde_json::from_value(settings["permissions"].clone()).unwrap())
                    .unwrap()
                    .with_ollama(
                        url.clone(),
                        if serving {
                            vec![selected.clone()]
                        } else {
                            vec![]
                        },
                    )
                    .unwrap()
                    .with_service(service.clone())
                    .with_model_request_preferences(&model_policy)
                    .unwrap(),
            );
            let client_config:eefn::NodeClientConfig=serde_json::from_value(json!({"node_id":node,"auth_mode":"node_credential","psk":keys[node],"coordinator_certificate":identity.certificate,"endpoints":[format!("127.0.0.1:{}",runtime.node_server.port())],"ollama_url":url,"ollama_models":if serving{vec![selected]}else{vec![]},"heartbeat_seconds":0.2})).unwrap();
            preview_guards.push(service.attach_preview_runtime_with_policy(
                &engine,
                generation.clone(),
                applied_input_policy,
            ));
            let client = eefn::NodeClient::new(client_config, engine)
                .unwrap()
                .with_submissions(service.submissions.clone())
                .with_status(service.live.clone())
                .with_registration_runtime(&generation)
                .unwrap()
                .with_grants(
                    &dir.path().join(format!("{node}-grants.db")),
                    Default::default(),
                );
            nodes.push(tokio::spawn(async move { client.connect_once().await }));
            services.push(service);
        }
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if runtime.model_registry.list().len() == 1
                    && runtime
                        .node_server
                        .interpreter_session("input", 30)
                        .await
                        .is_ok()
                    && runtime
                        .node_server
                        .interpreter_session("provider", 30)
                        .await
                        .is_ok()
                    && runtime
                        .registry
                        .find("llm.infer", "run")
                        .iter()
                        .any(|p| p.node_id == "provider")
                {
                    break;
                }
                if let Some(index) = nodes.iter().position(|n| n.is_finished()) {
                    let result = nodes.swap_remove(index).await;
                    panic!("Private exchange node ended before registration: {result:?}")
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let saved = runtime
            .interpreter_policy_command(eefn::interpreter_policy::Request {
                schema_version: 1,
                expected_runtime_id: runtime.runtime_id().into(),
                command: Command::Approve {
                    operation_id: uuid(),
                    generation: 0,
                    scope: Scope {
                        origin_nodes: vec!["input".into()],
                        provider_nodes: vec!["provider".into()],
                    },
                    limits: Default::default(),
                    valid_for_ms: None,
                },
            })
            .unwrap();
        let policy: Authorization = serde_json::from_value(saved["authorization"].clone()).unwrap();
        let pin = PolicyPin::from(&policy);
        Self {
            runtime: Some(runtime),
            nodes,
            server: Some(server),
            model,
            pin,
            services,
            _preview_guards: preview_guards,
            _dir: dir,
        }
    }
    async fn participants(&self) -> Participants {
        let server = &self.runtime().node_server;
        Participants {
            origin: server.interpreter_session("input", 30).await.unwrap(),
            provider: server.interpreter_session("provider", 30).await.unwrap(),
            backend: "ollama".into(),
            model_id: "chosen".into(),
        }
    }
    async fn task(&self, stage: &str) -> Task {
        let runtime = self.runtime();
        let capabilities = runtime
            .disclosed_interpretation_capabilities("input")
            .await
            .unwrap();
        let context = RequestContext::new(
            uuid(),
            "input".into(),
            vec!["home".into(), "bedroom".into()],
        )
        .unwrap();
        let saved = if stage == "initial" {
            crate::request_intent::save(
                &runtime.engine,
                json!({"schema_version":1,"original_text":"Inspect node status"}),
                &context,
            )
            .unwrap()
        } else {
            let opened=crate::request_drafts::open(&runtime.engine,json!({"schema_version":1,"original_text":"Inspect node status","proposal":proposal(stage=="clarification")}),&context,&capabilities).unwrap();
            if stage == "clarification" {
                let answer = RequestContext::new(uuid(), "input".into(), vec![]).unwrap();
                crate::request_drafts::command(&runtime.engine,"requests.draft_answer",json!({"id":opened["id"],"expected_revision":opened["revision"],"text":"This node"}),&answer,&capabilities).unwrap()
            } else {
                opened
            }
        };
        let source = match stage {
            "initial" => Source::Initial {
                input: serde_json::from_value(saved["input"].clone()).unwrap(),
            },
            "clarification" => Source::Clarification {
                draft: Box::new(serde_json::from_value(saved["draft"].clone()).unwrap()),
            },
            _ => Source::Method {
                draft: Box::new(serde_json::from_value(saved["draft"].clone()).unwrap()),
            },
        };
        Task::new(
            Snapshot {
                schema_version: 1,
                job_id: saved["id"].as_str().unwrap().into(),
                revision: saved["revision"].as_u64().unwrap(),
                operation_id: uuid(),
                request_context: context,
                allowed_capabilities: capabilities,
                source,
            },
            128,
        )
        .unwrap()
    }
    async fn called(&self) {
        tokio::time::timeout(Duration::from_secs(15), async {
            while self.model.calls.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await
            }
        })
        .await
        .unwrap();
    }
    async fn close(mut self) {
        self.model.gate.add_permits(64);
        for node in self.nodes.drain(..) {
            node.abort();
            let _ = node.await;
        }
        self.runtime
            .take()
            .unwrap()
            .retire(Duration::from_secs(5))
            .await
            .unwrap();
        if let Some(server) = self.server.take() {
            server.abort();
            let _ = server.await;
        }
    }
}

#[path = "interpreter_broker_tests.rs"]
mod broker_tests;
#[path = "interpreter_recovery_tests.rs"]
mod recovery_tests;
#[path = "interpreter_retirement_tests.rs"]
mod retirement_tests;

#[tokio::test]
async fn real_core_allowances_exchange_all_three_stages_through_private_grants_without_promotion_or_replay()
 {
    let f = Fixture::new().await;
    for (index, stage) in ["initial", "clarification", "method"]
        .into_iter()
        .enumerate()
    {
        let task = f.task(stage).await;
        let participants = f.participants().await;
        assert!(!participants.origin.serves("ollama", "chosen"));
        let before = f.runtime().engine.store.get(&task.snapshot.job_id).unwrap();
        let outcome = f
            .runtime()
            .exchange_interpreter(task.clone(), f.pin.clone(), &participants)
            .await
            .unwrap();
        let Exchange::Completed(completed) = outcome else {
            panic!("Missing live completion for {stage}")
        };
        let record = completed.record();
        let grant = &record.binding.grant;
        assert_eq!(grant.request_context, task.snapshot.request_context);
        assert_eq!(grant.executor_node, "provider");
        assert_eq!(grant.backend.as_deref(), Some("ollama"));
        assert_eq!(grant.model_id.as_deref(), Some("chosen"));
        assert_eq!(record.stage().unwrap(), stage);
        assert!(record.report.as_ref().unwrap().confirms(grant));
        assert!(record.report.as_ref().unwrap().success);
        assert_eq!(f.model.calls.load(Ordering::SeqCst), index + 1);
        let request = f.model.requests.lock().unwrap()[index].clone();
        let spec = task.validate().unwrap();
        assert_eq!(request["messages"], spec.messages);
        assert_eq!(request.get("format"), spec.output_schema.as_ref());
        assert_eq!(request["options"]["num_predict"], 128);
        let plan = f.runtime().engine.store.get(&task.snapshot.job_id).unwrap();
        assert!(
            plan.tasks.is_empty()
                && plan.planning.is_none()
                && plan.approval.is_none()
                && plan.execution.is_none()
        );
        assert_eq!(json!(plan.request_review), json!(before.request_review));
        drop(completed);
        f.runtime()
            .engine
            .store
            .wait_workload_finalizations_async()
            .await
            .unwrap();
        if stage == "initial" {
            assert_eq!(
                f.runtime()
                    .engine
                    .store
                    .get(&task.snapshot.job_id)
                    .unwrap()
                    .input_interpretation
                    .unwrap()
                    .state,
                eefn::request_interpretation::State::Unknown
            )
        }
        assert!(matches!(
            f.runtime()
                .exchange_interpreter(task, f.pin.clone(), &participants)
                .await
                .unwrap(),
            Exchange::Historical(_)
        ));
        assert_eq!(f.model.calls.load(Ordering::SeqCst), index + 1);
        assert!(
            f.runtime()
                .registry
                .find("llm.infer", "run")
                .iter()
                .all(|p| p.in_flight == 0)
        );
    }
    assert_eq!(
        f.runtime()
            .engine
            .store
            .interpreter_allowance_records()
            .unwrap()
            .1[&f.pin.id]
            .charged
            .calls,
        3
    );
    f.close().await;
}

#[tokio::test]
async fn live_completions_apply_initial_resolution_question_and_concrete_method_without_execution()
{
    let f = Fixture::new().await;
    for (index, stage) in ["initial", "clarification", "method", "concrete"]
        .into_iter()
        .enumerate()
    {
        f.model.method.store(stage == "concrete", Ordering::SeqCst);
        let task = f.task(stage).await;
        let before = f.runtime().engine.store.get(&task.snapshot.job_id).unwrap();
        let parties = f.participants().await;
        let Exchange::Completed(completed) = f
            .runtime()
            .exchange_interpreter(task.clone(), f.pin.clone(), &parties)
            .await
            .unwrap()
        else {
            panic!("Missing live completion: {stage}")
        };
        let saved = f
            .runtime()
            .apply_interpreter_completion(completed)
            .await
            .unwrap();
        assert_eq!(
            saved.goal.request_context,
            Some(task.snapshot.request_context.clone())
        );
        assert_eq!(
            saved.revision,
            before.revision + if stage == "initial" { 2 } else { 1 }
        );
        assert!(saved.approval.is_none() && saved.execution.is_none() && saved.results.is_empty());
        let draft = saved.request_review.as_ref().unwrap();
        assert_eq!(draft.original_text, "Inspect node status");
        match stage {
            "initial" => {
                assert_eq!(
                    saved.input_interpretation.as_ref().unwrap().state,
                    eefn::request_interpretation::State::Promoted
                );
                assert_eq!(draft.proposals.len(), 1);
                assert_eq!(
                    draft.proposals[0].operation_id,
                    task.snapshot.request_context.request_id()
                );
            }
            "clarification" => {
                let old = before.request_review.as_ref().unwrap();
                assert_eq!(json!(draft.answers), json!(old.answers));
                assert_eq!(json!(draft.proposals[0]), json!(old.proposals[0]));
                let revision = draft.proposals.last().unwrap();
                assert_eq!(revision.operation_id, task.snapshot.operation_id);
                assert!(revision.resolution.as_ref().unwrap().confirms_source(old));
                assert!(!revision.proposal.needs_clarification);
            }
            "method" => {
                assert!(draft.current().needs_clarification);
                let revision = draft.proposals.last().unwrap();
                assert_eq!(revision.operation_id, task.snapshot.operation_id);
                assert!(revision.preparation.is_some());
                assert_eq!(
                    json!(draft.answers),
                    json!(before.request_review.as_ref().unwrap().answers)
                );
            }
            _ => {
                assert_eq!(saved.status, crate::task::PlanStatus::AwaitingApproval);
                let planning = saved.planning.as_ref().unwrap();
                assert_eq!(planning.operation_id, task.snapshot.operation_id);
                assert_eq!(planning.input.template, "system_info");
                assert!(planning.preparation.is_some());
                assert_eq!(saved.tasks.len(), 1);
                assert_eq!(saved.tasks[0].capability, "system.info");
                assert_eq!(json!(saved.request_review), json!(before.request_review));
                crate::request_planning::validate_retained(&saved).unwrap();
                assert!(f.runtime().engine.enqueue_request(saved.clone()).is_err());
            }
        }
        if stage != "concrete" {
            assert_eq!(saved.status, crate::task::PlanStatus::Review);
            assert!(saved.tasks.is_empty() && saved.planning.is_none());
        }
        f.runtime()
            .engine
            .store
            .wait_workload_finalizations_async()
            .await
            .unwrap();
        assert!(matches!(
            f.runtime()
                .exchange_interpreter(task, f.pin.clone(), &parties)
                .await
                .unwrap(),
            Exchange::Historical(_)
        ));
        assert_eq!(f.model.calls.load(Ordering::SeqCst), index + 1);
        assert!(
            f.runtime()
                .registry
                .find("llm.infer", "run")
                .iter()
                .all(|p| p.in_flight == 0)
        );
    }
    assert_eq!(
        f.runtime()
            .engine
            .store
            .interpreter_allowance_records()
            .unwrap()
            .1[&f.pin.id]
            .charged
            .calls,
        4
    );
    f.close().await;
}

#[tokio::test]
async fn completed_output_cannot_cross_later_source_policy_authentication_peer_or_deadline_changes()
{
    for stage in ["initial", "clarification", "method"] {
        for change in ["source", "policy", "settings", "peer", "deadline"] {
            let f = Fixture::new().await;
            let task = f.task(stage).await;
            let parties = f.participants().await;
            let Exchange::Completed(mut completed) = f
                .runtime()
                .exchange_interpreter(task.clone(), f.pin.clone(), &parties)
                .await
                .unwrap()
            else {
                panic!("Missing completion")
            };
            match change {
                "source" => {
                    f.runtime().engine.cancel(&task.snapshot.job_id).unwrap();
                }
                "policy" => {
                    f.runtime()
                        .interpreter_policy_command(eefn::interpreter_policy::Request {
                            schema_version: 1,
                            expected_runtime_id: f.runtime().runtime_id().into(),
                            command: Command::Revoke {
                                id: f.pin.id.clone(),
                                revision: 1,
                                operation_id: uuid(),
                            },
                        })
                        .unwrap();
                }
                "settings" => {
                    f.runtime()
                        .config
                        .edit_for_restart(|saved| {
                            saved["node"]["authentication"]["credentials"]["input"] = Value::Null;
                            Ok(((), true))
                        })
                        .unwrap();
                }
                "peer" => {
                    f.nodes[1].abort();
                    tokio::time::timeout(Duration::from_secs(10), async {
                        while f
                            .runtime()
                            .node_server
                            .interpreter_session("provider", 30)
                            .await
                            .is_ok()
                        {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    })
                    .await
                    .unwrap();
                }
                _ => completed.continuation.reserved.deadline = std::time::Instant::now(),
            }
            let before = f.runtime().engine.store.get(&task.snapshot.job_id).unwrap();
            assert!(
                f.runtime()
                    .apply_interpreter_completion(completed)
                    .await
                    .is_err(),
                "{stage}/{change}"
            );
            f.runtime()
                .engine
                .store
                .wait_workload_finalizations_async()
                .await
                .unwrap();
            let after = f.runtime().engine.store.get(&task.snapshot.job_id).unwrap();
            assert_eq!(
                json!(after.request_review),
                json!(before.request_review),
                "{stage}/{change}"
            );
            assert!(
                after.planning.is_none()
                    && after.approval.is_none()
                    && after.execution.is_none()
                    && after.tasks.is_empty()
            );
            if stage == "initial" {
                assert_eq!(
                    after.input_interpretation.unwrap().state,
                    eefn::request_interpretation::State::Unknown
                );
            }
            assert_eq!(f.model.calls.load(Ordering::SeqCst), 1);
            assert_eq!(
                f.runtime()
                    .engine
                    .store
                    .interpreter_allowance_records()
                    .unwrap()
                    .1[&f.pin.id]
                    .charged
                    .calls,
                1
            );
            assert!(matches!(
                f.runtime()
                    .exchange_interpreter(task, f.pin.clone(), &parties)
                    .await
                    .unwrap(),
                Exchange::Historical(_)
            ));
            f.close().await;
        }
    }
}

#[tokio::test]
async fn altered_completion_or_shutdown_cannot_replace_the_saved_source() {
    for change in ["receipt", "candidate", "shutdown"] {
        let f = Fixture::new().await;
        let task = f.task("initial").await;
        let parties = f.participants().await;
        let Exchange::Completed(mut completed) = f
            .runtime()
            .exchange_interpreter(task.clone(), f.pin.clone(), &parties)
            .await
            .unwrap()
        else {
            panic!("Missing completion")
        };
        let mut closing = None;
        match change {
            "receipt" => completed.record.revision += 1,
            "candidate" => {
                completed.record.report.as_mut().unwrap().data = Value::Null;
            }
            _ => {
                let engine = f.runtime().engine.clone();
                let mut observed = engine.shutdown_receiver();
                closing = Some(tokio::spawn(async move { engine.shutdown().await }));
                observed.changed().await.unwrap();
            }
        }
        assert!(
            f.runtime()
                .apply_interpreter_completion(completed)
                .await
                .is_err()
        );
        if let Some(closing) = closing {
            tokio::time::timeout(Duration::from_secs(10), closing)
                .await
                .unwrap()
                .unwrap();
        }
        f.runtime()
            .engine
            .store
            .wait_workload_finalizations_async()
            .await
            .unwrap();
        let saved = f.runtime().engine.store.get(&task.snapshot.job_id).unwrap();
        assert!(
            saved.request_review.is_none() && saved.tasks.is_empty() && saved.approval.is_none()
        );
        assert_eq!(
            saved.input_interpretation.unwrap().state,
            eefn::request_interpretation::State::Unknown
        );
        assert_eq!(f.model.calls.load(Ordering::SeqCst), 1);
        f.close().await;
    }
}

#[tokio::test]
async fn rejected_source_edit_is_atomic_and_keeps_the_original_live_completion_usable() {
    let f = Fixture::new().await;
    let task = f.task("initial").await;
    let parties = f.participants().await;
    let Exchange::Completed(completed) = f
        .runtime()
        .exchange_interpreter(task.clone(), f.pin.clone(), &parties)
        .await
        .unwrap()
    else {
        panic!("Missing completion")
    };
    let before = f.runtime().engine.store.get(&task.snapshot.job_id).unwrap();
    let usage = f.runtime().engine.store.usage().unwrap();
    let permit = f
        .runtime()
        .current_interpreter_permit(&task, &parties)
        .await
        .unwrap();
    let rejected = f.runtime().engine.commit_interpreter_result(
        completed.continuation.registration().unwrap(),
        &completed.continuation.reserved,
        &permit,
        f.runtime().runtime_id(),
        &f.pin,
        completed.record(),
        |plan| {
            plan.status = crate::task::PlanStatus::Cancelled;
            anyhow::bail!("Source edit rejected before saving")
        },
        &|write: &mut dyn FnMut() -> anyhow::Result<()>| write(),
    );
    assert_eq!(
        rejected.unwrap_err().to_string(),
        "Source edit rejected before saving"
    );
    assert_eq!(
        json!(f.runtime().engine.store.get(&task.snapshot.job_id).unwrap()),
        json!(before)
    );
    assert_eq!(f.runtime().engine.store.usage().unwrap(), usage);
    let saved = f
        .runtime()
        .apply_interpreter_completion(completed)
        .await
        .unwrap();
    assert_eq!(
        saved.input_interpretation.unwrap().state,
        eefn::request_interpretation::State::Promoted
    );
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 1);
    f.close().await;
}

fn save_unrelated_settings(config: &crate::config::Config) {
    config
        .edit_for_restart(|saved| {
            saved["update"]["policy"] = json!("off");
            Ok(((), true))
        })
        .unwrap();
}

/// A refused checkpoint writes nothing; the original completion's existing
/// drop path retires source ownership. No promotion and no second model call.
async fn assert_retired_without_promotion(f: &Fixture, task: &Task) {
    f.runtime()
        .engine
        .store
        .wait_workload_finalizations_async()
        .await
        .unwrap();
    let saved = f.runtime().engine.store.get(&task.snapshot.job_id).unwrap();
    assert!(saved.request_review.is_none() && saved.tasks.is_empty() && saved.approval.is_none());
    assert_eq!(
        saved.input_interpretation.unwrap().state,
        eefn::request_interpretation::State::Unknown
    );
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn settings_save_after_issuer_check_leaves_the_result_unapplied_without_reinference() {
    let f = Fixture::new().await;
    let task = f.task("initial").await;
    let parties = f.participants().await;
    let Exchange::Completed(completed) = f
        .runtime()
        .exchange_interpreter(task.clone(), f.pin.clone(), &parties)
        .await
        .unwrap()
    else {
        panic!("Missing completion")
    };
    let config = f.runtime().config.clone();
    let error = f
        .runtime()
        .apply_interpreter_completion_observed(completed, || save_unrelated_settings(&config))
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("Saved coordinator settings changed"),
        "{error:#}"
    );
    assert_retired_without_promotion(&f, &task).await;
    f.close().await;
}

#[tokio::test]
async fn settings_saves_do_not_wait_for_a_result_application_blocked_on_the_journal() {
    let f = Fixture::new().await;
    let task = f.task("initial").await;
    let parties = f.participants().await;
    let Exchange::Completed(completed) = f
        .runtime()
        .exchange_interpreter(task.clone(), f.pin.clone(), &parties)
        .await
        .unwrap()
    else {
        panic!("Missing completion")
    };
    let (checked, issuer_checked) = std::sync::mpsc::channel::<()>();
    let (proceed, may_proceed) = std::sync::mpsc::channel::<()>();
    // Once the issuer is checked, hold the journal, then save settings while
    // the application waits for it. The save must not wait for the journal.
    let observer = {
        let store = f.runtime().engine.store.clone();
        let config = f.runtime().config.clone();
        std::thread::spawn(move || {
            issuer_checked.recv().unwrap();
            let (release, released) = std::sync::mpsc::channel::<()>();
            let (locked, holding) = std::sync::mpsc::channel::<()>();
            let holder = std::thread::spawn(move || {
                store.with_test_journal_lock(|_| {
                    locked.send(()).unwrap();
                    let _ = released.recv_timeout(Duration::from_secs(15));
                })
            });
            holding.recv().unwrap();
            proceed.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            let (saved, done) = std::sync::mpsc::channel();
            let saving = std::thread::spawn(move || {
                save_unrelated_settings(&config);
                saved.send(()).unwrap();
            });
            let prompt = done.recv_timeout(Duration::from_secs(3)).is_ok();
            release.send(()).unwrap();
            holder.join().unwrap();
            saving.join().unwrap();
            prompt
        })
    };
    let error = f
        .runtime()
        .apply_interpreter_completion_observed(completed, move || {
            checked.send(()).unwrap();
            may_proceed.recv().unwrap();
        })
        .await
        .unwrap_err();
    assert!(
        observer.join().unwrap(),
        "A settings save waited for the journal"
    );
    assert!(
        format!("{error:#}").contains("Saved coordinator settings changed"),
        "{error:#}"
    );
    assert_retired_without_promotion(&f, &task).await;
    f.close().await;
}

#[tokio::test]
async fn shutdown_does_not_wait_for_a_result_application_blocked_on_the_journal() {
    let f = Fixture::new().await;
    let task = f.task("initial").await;
    let parties = f.participants().await;
    let Exchange::Completed(completed) = f
        .runtime()
        .exchange_interpreter(task.clone(), f.pin.clone(), &parties)
        .await
        .unwrap()
    else {
        panic!("Missing completion")
    };
    let (checked, issuer_checked) = std::sync::mpsc::channel::<()>();
    let (proceed, may_proceed) = std::sync::mpsc::channel::<()>();
    // Hold the journal once the issuer is checked; shutdown must still close
    // admission at once because the waiting application holds no active gate.
    let observer = {
        let store = f.runtime().engine.store.clone();
        let engine = f.runtime().engine.clone();
        std::thread::spawn(move || {
            issuer_checked.recv().unwrap();
            let (release, released) = std::sync::mpsc::channel::<()>();
            let (locked, holding) = std::sync::mpsc::channel::<()>();
            let holder = std::thread::spawn(move || {
                store.with_test_journal_lock(|_| {
                    locked.send(()).unwrap();
                    let _ = released.recv_timeout(Duration::from_secs(15));
                })
            });
            holding.recv().unwrap();
            proceed.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            let (closed, done) = std::sync::mpsc::channel();
            let closing = std::thread::spawn(move || {
                engine.begin_shutdown();
                closed.send(()).unwrap();
            });
            let prompt = done.recv_timeout(Duration::from_secs(3)).is_ok();
            release.send(()).unwrap();
            holder.join().unwrap();
            closing.join().unwrap();
            prompt
        })
    };
    let error = f
        .runtime()
        .apply_interpreter_completion_observed(completed, move || {
            checked.send(()).unwrap();
            may_proceed.recv().unwrap();
        })
        .await
        .unwrap_err();
    assert!(
        observer.join().unwrap(),
        "Shutdown waited for a result application blocked on the journal"
    );
    assert!(format!("{error:#}").contains("stopping"), "{error:#}");
    let saved = f.runtime().engine.store.get(&task.snapshot.job_id).unwrap();
    assert!(saved.request_review.is_none() && saved.tasks.is_empty() && saved.approval.is_none());
    assert_ne!(
        saved.input_interpretation.unwrap().state,
        eefn::request_interpretation::State::Promoted
    );
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 1);
    f.close().await;
}

/// Hold the journal from the moment the issuer check passes until released.
fn hold_journal_after_issuer_check(
    store: std::sync::Arc<crate::jobs::JobStore>,
) -> (
    impl FnOnce() + Send + 'static,
    std::sync::mpsc::Sender<()>,
    std::thread::JoinHandle<()>,
) {
    let (checked, issuer_checked) = std::sync::mpsc::channel::<()>();
    let (proceed, may_proceed) = std::sync::mpsc::channel::<()>();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        if issuer_checked.recv().is_err() {
            return;
        }
        store.with_test_journal_lock(|_| {
            proceed.send(()).unwrap();
            let _ = released.recv_timeout(Duration::from_secs(15));
        })
    });
    let hook = move || {
        checked.send(()).unwrap();
        may_proceed.recv().unwrap();
    };
    (hook, release, holder)
}

#[tokio::test(flavor = "current_thread")]
async fn result_application_waits_for_the_journal_without_blocking_the_runtime() {
    let f = Fixture::new().await;
    let task = f.task("initial").await;
    let parties = f.participants().await;
    let Exchange::Completed(completed) = f
        .runtime()
        .exchange_interpreter(task.clone(), f.pin.clone(), &parties)
        .await
        .unwrap()
    else {
        panic!("Missing completion")
    };
    let (hook, release, holder) = hold_journal_after_issuer_check(f.runtime().engine.store.clone());
    let started = tokio::time::Instant::now();
    let timer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        tokio::time::Instant::now()
    });
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        release.send(()).unwrap();
    });
    let saved = f
        .runtime()
        .apply_interpreter_completion_observed(completed, hook)
        .await
        .unwrap();
    let finished = tokio::time::Instant::now();
    releaser.join().unwrap();
    holder.join().unwrap();
    // The timer fired while the native checkpoint waited for the journal.
    let fired = timer.await.unwrap();
    assert!(fired < started + Duration::from_millis(300));
    assert!(finished >= started + Duration::from_millis(350));
    assert_eq!(
        saved.input_interpretation.unwrap().state,
        eefn::request_interpretation::State::Promoted
    );
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 1);
    f.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn abandoned_result_application_before_write_entry_never_promotes() {
    let f = Fixture::new().await;
    let task = f.task("initial").await;
    let parties = f.participants().await;
    let Exchange::Completed(completed) = f
        .runtime()
        .exchange_interpreter(task.clone(), f.pin.clone(), &parties)
        .await
        .unwrap()
    else {
        panic!("Missing completion")
    };
    let (hook, release, holder) = hold_journal_after_issuer_check(f.runtime().engine.store.clone());
    // The caller leaves while the checkpoint still waits for the journal.
    let abandoned = tokio::time::timeout(
        Duration::from_millis(200),
        f.runtime()
            .apply_interpreter_completion_observed(completed, hook),
    )
    .await;
    assert!(abandoned.is_err(), "The application must still be waiting");
    release.send(()).unwrap();
    holder.join().unwrap();
    // The native worker refuses the write after the journal is released and
    // then retires the completion it owns; wait for that bounded retirement.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        f.runtime()
            .engine
            .store
            .wait_workload_finalizations_async()
            .await
            .unwrap();
        let state = f
            .runtime()
            .engine
            .store
            .get(&task.snapshot.job_id)
            .unwrap()
            .input_interpretation
            .unwrap()
            .state;
        if state != eefn::request_interpretation::State::Claimed {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Abandoned completion was never retired"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_retired_without_promotion(&f, &task).await;
    f.close().await;
}

#[tokio::test]
async fn full_request_hint_excludes_new_placement_without_retiring_the_active_interpreter() {
    let f = Fixture::with_model_ceiling(Default::default(), None, Some(1)).await;
    f.model.hold.store(true, Ordering::SeqCst);
    let task = f.task("initial").await;
    let participants = f.participants().await;
    let original = participants.provider.clone();
    let connected_before = f
        .runtime()
        .bus
        .history(500)
        .await
        .iter()
        .filter(|e| e.topic == "node.connected")
        .count();
    let (runtime, pin, request) = (f.runtime().clone(), f.pin.clone(), task.clone());
    let running = tokio::spawn(async move {
        runtime
            .exchange_interpreter(request, pin, &participants)
            .await
    });
    f.called().await;
    let route = crate::model::ModelRequest {
        modality: crate::model::Modality::Text,
        tier: None,
        model_id: Some("chosen".into()),
        constraints: json!({}),
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while !f
            .runtime()
            .model_registry
            .route(&route, &Default::default())
            .is_empty()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let current = f.participants().await;
    assert!(original.same_connection(&current.provider));
    assert!(current.provider.serves("ollama", "chosen"));
    f.runtime()
        .current_interpreter_permit(&task, &current)
        .await
        .unwrap();
    assert!(
        !running.is_finished(),
        "Capacity publication must not cancel its own admitted exchange"
    );
    f.model.gate.add_permits(1);
    let Exchange::Completed(completed) = running.await.unwrap().unwrap() else {
        panic!("Active interpreter did not complete")
    };
    let saved = f
        .runtime()
        .apply_interpreter_completion(completed)
        .await
        .unwrap();
    assert_eq!(
        saved.goal.request_context,
        Some(task.snapshot.request_context)
    );
    assert!(saved.approval.is_none());
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 1);
    tokio::time::timeout(Duration::from_secs(5), async {
        while f
            .runtime()
            .model_registry
            .route(&route, &Default::default())
            .len()
            != 1
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(original.same_connection(&f.participants().await.provider));
    assert_eq!(
        f.runtime()
            .bus
            .history(500)
            .await
            .iter()
            .filter(|e| e.topic == "node.connected")
            .count(),
        connected_before,
        "Capacity refreshes must not replay connection-triggered automation"
    );
    f.close().await;
}

#[tokio::test]
async fn dropped_live_exchange_retires_exact_ownership_without_reconstructing_a_continuation() {
    let f = Fixture::new().await;
    f.model.hold.store(true, Ordering::SeqCst);
    let task = f.task("initial").await;
    let participants = f.participants().await;
    let (runtime, pin, request) = (f.runtime().clone(), f.pin.clone(), task.clone());
    let running = tokio::spawn(async move {
        runtime
            .exchange_interpreter(request, pin, &participants)
            .await
    });
    f.called().await;
    running.abort();
    assert!(matches!(running.await,Err(error) if error.is_cancelled()));
    f.runtime()
        .engine
        .store
        .wait_workload_finalizations_async()
        .await
        .unwrap();
    let records = f
        .runtime()
        .engine
        .store
        .interpreter_allowance_records()
        .unwrap()
        .0;
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].phase,
        crate::interpreter_allowance::Phase::Interrupted
    );
    assert!(records[0].holds_slot());
    assert_eq!(
        f.runtime()
            .engine
            .store
            .get(&task.snapshot.job_id)
            .unwrap()
            .input_interpretation
            .unwrap()
            .state,
        eefn::request_interpretation::State::Unknown
    );
    let participants = f.participants().await;
    assert!(matches!(
        f.runtime()
            .exchange_interpreter(task, f.pin.clone(), &participants)
            .await
            .unwrap(),
        Exchange::Historical(_)
    ));
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 1);
    f.close().await;
}

#[tokio::test]
async fn source_policy_settings_and_peer_changes_stop_one_exact_exchange_without_substitution() {
    for change in ["source", "policy", "settings", "peer"] {
        let f = Fixture::new().await;
        f.model.hold.store(true, Ordering::SeqCst);
        let task = f.task("initial").await;
        let participants = f.participants().await;
        let (runtime, pin, request) = (f.runtime().clone(), f.pin.clone(), task.clone());
        let running = tokio::spawn(async move {
            runtime
                .exchange_interpreter(request, pin, &participants)
                .await
        });
        f.called().await;
        match change {
            "source" => {
                f.runtime().engine.cancel(&task.snapshot.job_id).unwrap();
            }
            "policy" => {
                f.runtime()
                    .interpreter_policy_command(eefn::interpreter_policy::Request {
                        schema_version: 1,
                        expected_runtime_id: f.runtime().runtime_id().into(),
                        command: Command::Revoke {
                            id: f.pin.id.clone(),
                            revision: 1,
                            operation_id: uuid(),
                        },
                    })
                    .unwrap();
            }
            "settings" => {
                f.runtime()
                    .config
                    .edit_for_restart(|saved| {
                        saved["node"]["authentication"]["credentials"]["input"] = Value::Null;
                        Ok(((), true))
                    })
                    .unwrap();
            }
            _ => f.nodes[1].abort(),
        }
        let result = tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .unwrap()
            .unwrap();
        assert!(result.is_err(), "{change}");
        f.runtime()
            .engine
            .store
            .wait_workload_finalizations_async()
            .await
            .unwrap();
        let records = f
            .runtime()
            .engine
            .store
            .interpreter_allowance_records()
            .unwrap()
            .0;
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert!(record.holds_slot());
        assert!(record.stop.is_some(), "{change}");
        if let Some(report) = &record.stop.as_ref().unwrap().report {
            assert!(!report.execution_stopped && !report.external_effects_stopped);
            assert!(report.confirms(&record.binding.grant));
        }
        assert_eq!(f.model.calls.load(Ordering::SeqCst), 1);
        let plan = f.runtime().engine.store.get(&task.snapshot.job_id).unwrap();
        assert!(plan.request_review.is_none() && plan.tasks.is_empty() && plan.execution.is_none());
        assert_eq!(
            plan.input_interpretation.unwrap().state,
            eefn::request_interpretation::State::Unknown
        );
        f.close().await;
    }
}

#[tokio::test]
async fn malformed_model_output_remains_failed_and_never_becomes_a_review_or_another_inference() {
    let f = Fixture::new().await;
    f.model.bad.store(true, Ordering::SeqCst);
    let task = f.task("initial").await;
    let participants = f.participants().await;
    let outcome = f
        .runtime()
        .exchange_interpreter(task.clone(), f.pin.clone(), &participants)
        .await
        .unwrap();
    let Exchange::Failed(record) = outcome else {
        panic!("Malformed output acquired a live completion")
    };
    assert!(!record.report.as_ref().unwrap().success);
    assert!(record.report.as_ref().unwrap().data.is_null());
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 1);
    let plan = f.runtime().engine.store.get(&task.snapshot.job_id).unwrap();
    assert!(
        plan.request_review.is_none()
            && plan.tasks.is_empty()
            && plan.approval.is_none()
            && plan.execution.is_none()
    );
    assert!(matches!(
        f.runtime()
            .exchange_interpreter(task, f.pin.clone(), &participants)
            .await
            .unwrap(),
        Exchange::Historical(_)
    ));
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 1);
    f.close().await;
}

#[tokio::test]
async fn existing_scheduler_capacity_is_reserved_before_any_allowance_charge_or_source_claim() {
    let f = Fixture::new().await;
    let task = f.task("initial").await;
    let participants = f.participants().await;
    let mut provider = f
        .runtime()
        .registry
        .find("llm.infer", "run")
        .into_iter()
        .find(|p| p.node_id == "provider")
        .unwrap();
    provider.max_concurrent = 1;
    f.runtime().registry.register(provider);
    let held = f
        .runtime()
        .registry
        .reserve_best_with_context(
            "llm.infer",
            "run",
            &json!({"node_id":"provider"}),
            Some(&task.snapshot.request_context),
        )
        .unwrap();
    let before = f.runtime().engine.store.usage().unwrap();
    assert!(
        f.runtime()
            .exchange_interpreter(task.clone(), f.pin.clone(), &participants)
            .await
            .is_err()
    );
    assert_eq!(f.runtime().engine.store.usage().unwrap(), before);
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 0);
    assert!(
        f.runtime()
            .engine
            .store
            .get(&task.snapshot.job_id)
            .unwrap()
            .input_interpretation
            .is_none()
    );
    drop(held);
    f.close().await;
}

/// Reserve one live allowance with the journal free, as the exchange does.
async fn reserved(f: &Fixture, task: &Task, parties: &Participants) -> Reserved {
    let Reservation::New(reserved) = f
        .runtime()
        .reserve_interpreter_allowance(task.clone(), f.pin.clone(), parties)
        .await
        .unwrap()
    else {
        panic!("Missing new reservation")
    };
    reserved
}

/// Hold the journal on another thread until released.
fn hold_journal(
    store: std::sync::Arc<crate::jobs::JobStore>,
) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let (held, holding) = std::sync::mpsc::channel::<()>();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        store.with_test_journal_lock(|_| {
            held.send(()).unwrap();
            let _ = released.recv_timeout(Duration::from_secs(15));
        })
    });
    holding.recv().unwrap();
    (release, holder)
}

#[tokio::test(flavor = "current_thread")]
async fn delivery_intent_and_currency_wait_for_the_journal_without_blocking_the_runtime() {
    let f = Fixture::new().await;
    let task = f.task("initial").await;
    let parties = f.participants().await;
    let reserved = reserved(&f, &task, &parties).await;
    let store = f.runtime().engine.store.clone();
    for currency in [false, true] {
        let (release, holder) = hold_journal(store.clone());
        let started = tokio::time::Instant::now();
        let timer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            tokio::time::Instant::now()
        });
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            release.send(()).unwrap();
        });
        if currency {
            let record = f
                .runtime()
                .interpreter_continuation_current(&reserved, &f.pin, &parties)
                .await
                .unwrap();
            assert_eq!(
                record.phase,
                crate::interpreter_allowance::Phase::DeliveryIntent
            );
        } else {
            let dispatch = f
                .runtime()
                .interpreter_delivery_intent(&reserved, &f.pin, &parties)
                .await
                .unwrap();
            assert_eq!(dispatch.grant(), &reserved.record.binding.grant);
        }
        let finished = tokio::time::Instant::now();
        releaser.join().unwrap();
        holder.join().unwrap();
        // The timer fired while the native worker waited for the journal.
        let fired = timer.await.unwrap();
        assert!(fired < started + Duration::from_millis(300), "{currency}");
        assert!(
            finished >= started + Duration::from_millis(350),
            "{currency}"
        );
    }
    // Nothing was sent: retire the exact continuation, as its owner would.
    store
        .retire_interpreter_continuation(reserved.id(), &reserved.record.binding_sha256)
        .unwrap();
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 0);
    // The journal retires only once this test's store handle is gone.
    drop(store);
    f.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_settings_save_while_the_delivery_intent_waits_is_not_blocked_and_refuses_the_intent() {
    let f = Fixture::new().await;
    let task = f.task("initial").await;
    let parties = f.participants().await;
    let reserved = std::sync::Arc::new(reserved(&f, &task, &parties).await);
    let store = f.runtime().engine.store.clone();
    let slots = store.interpreter_deliveries_available();
    let (release, holder) = hold_journal(store.clone());
    let (runtime, pin, intent) = (f.runtime().clone(), f.pin.clone(), reserved.clone());
    let pending = tokio::spawn(async move {
        runtime
            .interpreter_delivery_intent(&intent, &pin, &parties)
            .await
    });
    // Wait until the intent holds its native slot: its settings generation
    // was captured before that, and its write now waits for the journal.
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.interpreter_deliveries_available() == slots && !pending.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the delivery intent never reached its native slot");
    assert!(!pending.is_finished(), "the intent must still be waiting");
    // The settings fence is not held across the journal wait, so this save
    // finishes while the journal is still held and the intent still waits.
    save_unrelated_settings(&f.runtime().config);
    assert!(
        !pending.is_finished(),
        "the intent must not finish before the journal is released"
    );
    release.send(()).unwrap();
    let error = tokio::time::timeout(Duration::from_secs(10), pending)
        .await
        .expect("the intent did not finish after the journal was released")
        .unwrap()
        .err()
        .expect("the intent must be refused");
    holder.join().unwrap();
    assert!(
        format!("{error:#}").contains("Saved coordinator settings changed"),
        "{error:#}"
    );
    assert!(!format!("{error:#}").contains("unconfirmed"), "{error:#}");
    // The refused intent wrote nothing: the reservation is still unsent.
    let record = store
        .interpreter_allowance_records()
        .unwrap()
        .0
        .into_iter()
        .find(|r| r.id() == reserved.id())
        .unwrap();
    assert_eq!(record.phase, crate::interpreter_allowance::Phase::Reserved);
    store
        .retire_interpreter_continuation(reserved.id(), &reserved.record.binding_sha256)
        .unwrap();
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 0);
    // The journal retires only once this test's store handle is gone.
    drop(store);
    f.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn the_reservation_waits_for_the_journal_off_the_async_worker_and_a_settings_save_refuses_it()
{
    let f = Fixture::new().await;
    let task = f.task("initial").await;
    let parties = f.participants().await;
    let store = f.runtime().engine.store.clone();

    // The journal is held: the reservation waits on its native slot while a
    // timer on this single runtime thread keeps firing.
    let (release, holder) = hold_journal(store.clone());
    let started = tokio::time::Instant::now();
    let timer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        tokio::time::Instant::now()
    });
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        release.send(()).unwrap();
    });
    let first = reserved(&f, &task, &parties).await;
    let finished = tokio::time::Instant::now();
    releaser.join().unwrap();
    holder.join().unwrap();
    let fired = timer.await.unwrap();
    assert!(fired < started + Duration::from_millis(300));
    assert!(finished >= started + Duration::from_millis(350));
    store
        .retire_interpreter_continuation(first.id(), &first.record.binding_sha256)
        .unwrap();

    // A settings save made while a second reservation waits for the journal
    // is not blocked by it, and that reservation then commits nothing.
    let second = f.task("initial").await;
    let job = second.snapshot.job_id.clone();
    let slots = store.interpreter_reservations_available();
    let (release, holder) = hold_journal(store.clone());
    let (runtime, pin) = (f.runtime().clone(), f.pin.clone());
    let pending = tokio::spawn(async move {
        runtime
            .reserve_interpreter_allowance(second, pin, &parties)
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.interpreter_reservations_available() == slots && !pending.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the reservation never reached its native slot");
    assert!(
        !pending.is_finished(),
        "the reservation must still be waiting"
    );
    save_unrelated_settings(&f.runtime().config);
    assert!(
        !pending.is_finished(),
        "the reservation must not finish before the journal is released"
    );
    release.send(()).unwrap();
    let error = tokio::time::timeout(Duration::from_secs(10), pending)
        .await
        .expect("the reservation did not finish after the journal was released")
        .unwrap()
        .err()
        .expect("the reservation must be refused");
    holder.join().unwrap();
    assert!(
        format!("{error:#}").contains("Saved coordinator settings changed"),
        "{error:#}"
    );
    assert!(!format!("{error:#}").contains("unconfirmed"), "{error:#}");
    assert!(
        store
            .interpreter_allowance_records()
            .unwrap()
            .0
            .iter()
            .all(|r| r.binding.grant.job_id != job)
    );
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 0);
    // The journal retires only once this test's store handle is gone.
    drop(store);
    f.close().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_stop_intent_not_observed_in_time_is_reported_unconfirmed_and_still_completes() {
    let f = Fixture::new().await;
    let task = f.task("initial").await;
    let parties = f.participants().await;
    let reserved = reserved(&f, &task, &parties).await;
    let store = f.runtime().engine.store.clone();
    let (release, holder) = hold_journal(store.clone());
    let started = tokio::time::Instant::now();
    let timer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        tokio::time::Instant::now()
    });
    let error = f
        .runtime()
        .stop_interpreter_exchange(
            reserved.id().to_owned(),
            reserved.record.binding_sha256.clone(),
            (),
        )
        .await
        .unwrap_err();
    let elapsed = started.elapsed();
    // The stop intent waited on its blocking worker, the timer kept firing,
    // and the wait ended at the time limit with an unconfirmed outcome.
    let fired = timer.await.unwrap();
    assert!(fired < started + Duration::from_millis(300));
    assert!(elapsed >= super::STOP_RECORD_LIMIT, "{elapsed:?}");
    assert!(
        elapsed < super::STOP_RECORD_LIMIT + Duration::from_secs(3),
        "{elapsed:?}"
    );
    assert!(
        format!("{error:#}").contains("Interpreter stop intent unconfirmed")
            && format!("{error:#}").contains("not observed within"),
        "{error:#}"
    );
    release.send(()).unwrap();
    holder.join().unwrap();
    // The intent write itself was not cancelled: once the journal is free the
    // detached follow-up still completes it, here marking the never-sent
    // reservation not sent (a reservation has no stop to send).
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let (records, _) = store.interpreter_allowance_records().unwrap();
            if records.iter().any(|r| {
                r.id() == reserved.id() && r.phase == crate::interpreter_allowance::Phase::NotSent
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the stop intent never finished after the journal was released");
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 0);
    // The journal retires only once this test's store handle is gone.
    drop(store);
    f.close().await;
}
