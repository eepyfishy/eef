//! Explicit one-step request admission and compilation in the existing journal.
use anyhow::{Context, Result, bail, ensure};
use eefn::{
    context::RequestContext,
    request_submission::{ConcreteCommand, ConcreteInput, ConcreteReport},
};
use serde_json::{Value, json};

/// One native journal phase. Existing provider/transport bounds stay separate;
/// an elapsed observation never retries work or changes a retained receipt.
pub(crate) fn journal_deadline() -> tokio::time::Instant {
    tokio::time::Instant::now() + std::time::Duration::from_secs(5)
}

pub(crate) enum ResolvedSource {
    Audio(eefn::audio_submission::AudioInput),
    Microphone(eefn::microphone_submission::MicrophoneInput),
    Camera(eefn::camera_submission::CameraInput),
}

/// Says which permission is missing. A node learns nothing about nodes it may
/// not use: turned off and not shared read the same.
fn allowed_somewhere(input: &eefn::request_planning::PlanInput, allowed: &[String]) -> Result<()> {
    let needed = eefn::request_planning::concrete_capabilities(input)?;
    if let Some(missing) = needed.iter().find(|needed| !allowed.contains(needed)) {
        bail!(
            "No connected node you may use allows '{missing}'. Turn it on in that node's settings, or ask its owner."
        )
    }
    Ok(())
}

fn matches_source(
    plan: &crate::task::Plan,
    input: &ConcreteInput,
    source: Option<&eefn::audio_submission::AudioInput>,
    workload: Option<&eefn::microphone_submission::MicrophoneInput>,
    camera: Option<&eefn::camera_submission::CameraInput>,
) -> Result<()> {
    let draft = plan
        .request_review
        .as_ref()
        .context("Not an explicit request")?;
    if draft.original_text != input.original_text
        || draft.concrete_input.as_ref() != Some(&input.input)
        || draft.audio_source.as_ref() != source
        || draft.workload_source.as_ref() != workload
        || draft.camera_source.as_ref() != camera
        || draft.proposals.len() != 1
        || !draft.answers.is_empty()
        || draft.proposals[0].proposal != input.proposal()?
    {
        bail!("Explicit request receipt conflicts with immutable input/review")
    }
    Ok(())
}
impl crate::Runtime {
    pub async fn origin_concrete_request(
        &self,
        input: ConcreteInput,
        context: &RequestContext,
    ) -> Result<Value> {
        self.author_concrete(input, context, None).await
    }
    pub(crate) fn author_resolved_source<'a>(
        &'a self,
        input: ConcreteInput,
        context: &'a RequestContext,
        source: ResolvedSource,
        previous: Option<crate::task::Plan>,
    ) -> futures_util::future::BoxFuture<'a, Result<Value>> {
        self.author_concrete(input, context, Some((source, previous)))
    }
    fn author_concrete<'a>(
        &'a self,
        input: ConcreteInput,
        context: &'a RequestContext,
        resolved: Option<(ResolvedSource, Option<crate::task::Plan>)>,
    ) -> futures_util::future::BoxFuture<'a, Result<Value>> {
        // Keep one heap-owned command phase as source/review types grow. This
        // preserves the same awaited ownership and cancellation on Windows.
        Box::pin(async move {
            input.validate()?;
            eefn::job_commands::validate_operation_id(context.request_id())?;
            let (source, workload, camera, previous) = match resolved {
                Some((ResolvedSource::Audio(source), previous)) => {
                    (Some(source), None, None, previous)
                }
                Some((ResolvedSource::Microphone(source), previous)) => {
                    (None, Some(source), None, previous)
                }
                Some((ResolvedSource::Camera(source), previous)) => {
                    (None, None, Some(source), previous)
                }
                None => (
                    None,
                    None,
                    None,
                    self.engine
                        .store
                        .retained_authoring_review_before(context, journal_deadline())
                        .await?,
                ),
            };
            if let Some(source) = &camera {
                let template =
                    eefn::workload_leases::definition::Template::from_params(&input.input.params)?;
                if source.concrete(&template, Some(context.origin_node()))? != input {
                    bail!("Typed camera intent differs from concrete input");
                }
            }
            if let Some(source) = &workload {
                let template =
                    eefn::workload_leases::definition::Template::from_params(&input.input.params)?;
                if source.concrete(&template, Some(context.origin_node()))? != input {
                    bail!("Typed microphone intent differs from concrete input")
                }
            }
            if let Some(source) = &source {
                let pair = eefn::peer::plan::Pair::from_params(&input.input.params)?;
                if source.concrete(&pair, Some(context.origin_node()))? != input {
                    bail!("Typed audio source differs from concrete input")
                }
            }
            let (saved, creation_reused) = if let Some(saved) = previous {
                crate::jobs::validate_retained_review(&saved)?;
                matches_source(
                    &saved,
                    &input,
                    source.as_ref(),
                    workload.as_ref(),
                    camera.as_ref(),
                )?;
                (saved, true)
            } else {
                input.input.validate_for_new_work()?;
                let mut capabilities = self
                    .disclosed_interpretation_capabilities(context.origin_node())
                    .await?;
                // This wrapper is a concrete reviewed template, not a node's
                // executable capability or a semantic method advertised to a model.
                if input.input.template == eefn::workload_leases::definition::TEMPLATE {
                    let template = eefn::workload_leases::definition::Template::from_params(
                        &input.input.params,
                    )?;
                    if !self
                        .disclosed_planning_nodes(context.origin_node())
                        .await?
                        .contains(&template.executor_node)
                    {
                        bail!("Continuous source node unavailable or not disclosed")
                    }
                    // The typed camera and microphone callers already resolved
                    // their exact choices from an authenticated source snapshot.
                    // An ordinary concrete request provides no such observation.
                    if workload.is_none() && camera.is_none() {
                        self.node_server.workload_source(&template, 5).await?;
                        if !self
                            .disclosed_planning_nodes(context.origin_node())
                            .await?
                            .contains(&template.executor_node)
                        {
                            bail!("Continuous source disclosure changed during inspection")
                        }
                    }
                    // Compilation rechecks the exact source after review is
                    // saved. Authoring has no listening or execution authority.
                    // The retained review describes both the session wrapper and
                    // its reviewed media operation. This source-scoped vocabulary is
                    // justified by the snapshot above, not the one-shot plugin.
                    for capability in eefn::request_planning::concrete_capabilities(&input.input)? {
                        if !capabilities.contains(&capability) {
                            capabilities.push(capability);
                        }
                    }
                }
                allowed_somewhere(&input.input, &capabilities)?;
                let proposal = input.proposal()?;
                eefn::interpretation::validate_concrete(&input, &capabilities)?;
                let draft = eefn::request_drafts::DraftRecord {
                    schema_version: 1,
                    original_text: input.original_text.clone(),
                    concrete_input: Some(input.input.clone()),
                    audio_source: source.clone(),
                    workload_source: workload.clone(),
                    camera_source: camera.clone(),
                    proposals: vec![eefn::request_drafts::ProposalRevision {
                        operation_id: context.request_id().into(),
                        proposal,
                        allowed_capabilities: capabilities,
                        at_ms: eefn::protocol::now_ms(),
                        resolution: None,
                        preparation: None,
                    }],
                    answers: vec![],
                };
                let admission = self
                    .engine
                    .admit_concrete_review_before(draft, context.clone(), journal_deadline())
                    .await?;
                (admission.plan, admission.reused)
            };
            // Admission also checks under the journal lock. A concurrent author
            // may have saved even when the earlier lookup did not find a review.
            if creation_reused && saved.planning.is_none() {
                if workload.is_some() {
                    return Err(
                        eefn::microphone_submission::outcomes::RefusalReason::PreparationIncomplete
                            .into(),
                    );
                }
                if camera.is_some() {
                    return Err(
                        eefn::camera_submission::outcomes::RefusalReason::PreparationIncomplete
                            .into(),
                    );
                }
            }
            let receipt = eefn::request_submission::compilation_receipt(
                context.origin_node(),
                context.request_id(),
                &saved.plan_id,
            )?;
            let command = eefn::request_planning::PlanningCommand::Compile {
                id: saved.plan_id.clone(),
                expected_revision: 1,
                operation_id: receipt.clone(),
                input: input.input.clone(),
            };
            let compile_context = RequestContext::new(
                receipt.clone(),
                context.origin_node().into(),
                context.origin_area().to_vec(),
            )?;
            let (value, plan) = if let Some(record) = &saved.planning {
                // Retained compilation is historical inspection, not another
                // planning operation. Use one validated source snapshot for
                // both views; unrelated read admission must not reject reuse.
                crate::jobs::require_control_origin(&saved, Some(context.origin_node()))?;
                ensure!(
                    saved
                        .goal
                        .request_context
                        .as_ref()
                        .is_some_and(|source| source.request_id() == context.request_id())
                        && record.operation_id == receipt
                        && record.source_revision == 1
                        && record.input == input.input
                        && record.preparation.is_none(),
                    "Retained concrete compilation receipt conflicts with this request"
                );
                let value = self.node_planning_view(&saved, &compile_context, true)?;
                ensure!(
                    eefn::request_planning::confirmed(
                        &value,
                        context.origin_node(),
                        compile_context.request_id(),
                        &command
                    ),
                    "Retained concrete compilation failed protocol confirmation"
                );
                (value, saved)
            } else {
                let value = self
                    .origin_planning_command(command, &compile_context)
                    .await?;
                let plan = self
                    .engine
                    .store
                    .compiled_authoring_before(&saved.plan_id, journal_deadline())
                    .await?;
                (value, plan)
            };
            matches_source(
                &plan,
                &input,
                source.as_ref(),
                workload.as_ref(),
                camera.as_ref(),
            )?;
            let result = json!(ConcreteReport {
                schema_version: 1,
                report_type: "coordinator_concrete_request".into(),
                operation_id: context.request_id().into(),
                compilation_operation_id: receipt,
                creation_reused,
                plan: serde_json::from_value(value)?,
                job: crate::jobs::view(&plan, true),
                execution_authorized: false,
                dispatched: false,
                automatically_retried: false
            });
            let command = ConcreteCommand {
                operation_id: context.request_id().into(),
                request: input,
            };
            let confirmed = if let Some(camera) = &camera {
                eefn::request_submission::confirmed_with_camera(
                    &result,
                    context.origin_node(),
                    &command,
                    camera,
                )
            } else if let Some(workload) = &workload {
                eefn::request_submission::confirmed_with_workload(
                    &result,
                    context.origin_node(),
                    &command,
                    workload,
                )
            } else {
                eefn::request_submission::confirmed_with_source(
                    &result,
                    context.origin_node(),
                    &command,
                    source.as_ref(),
                )
            };
            if !confirmed {
                bail!(
                    "Concrete request checkpoint changed or failed confirmation; inspect retained history"
                )
            }
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        event::EventBus,
        task::{PlanStatus, TaskEngine},
    };
    include!("workload_origin_admission_tests.rs");
    include!("workload_microphone_authoring_tests.rs");
    include!("workload_camera_authoring_tests.rs");
    include!("workload_vision_authoring_tests.rs");
    include!("node_camera_control_tests.rs");
    include!("origin_disclosure_tests.rs");
    fn input() -> ConcreteInput {
        ConcreteInput {
            schema_version: 1,
            original_text: "  Inspect this node\n".into(),
            title: "Explicit status".into(),
            input: eefn::request_planning::PlanInput {
                schema_version: 1,
                template: "system_info".into(),
                params: json!({}),
                constraints: json!({}),
            },
        }
    }
    fn draft(input: &ConcreteInput, context: &RequestContext) -> eefn::request_drafts::DraftRecord {
        eefn::request_drafts::DraftRecord {
            schema_version: 1,
            original_text: input.original_text.clone(),
            concrete_input: Some(input.input.clone()),
            audio_source: None,
            workload_source: None,
            camera_source: None,
            proposals: vec![eefn::request_drafts::ProposalRevision {
                operation_id: context.request_id().into(),
                proposal: input.proposal().unwrap(),
                allowed_capabilities: vec!["system.info".into()],
                at_ms: 1,
                resolution: None,
                preparation: None,
            }],
            answers: vec![],
        }
    }
    #[tokio::test]
    async fn explicit_admission_keeps_original_input_and_deduplicates_without_a_runner_or_model() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs.db");
        drop(rusqlite::Connection::open(&path).unwrap());
        let store = crate::jobs::JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
        let engine = TaskEngine::with_store(EventBus::new(20), store.clone());
        let context = RequestContext::new(
            uuid::Uuid::new_v4().to_string(),
            "owner".into(),
            vec!["Room".into()],
        )
        .unwrap();
        let input = input();
        let saved = crate::request_drafts::store_review(&engine, draft(&input, &context), &context)
            .unwrap();
        matches_source(&saved.plan, &input, None, None, None).unwrap();
        assert_eq!(saved.plan.status, PlanStatus::Review);
        assert_eq!(saved.plan.revision, 1);
        assert!(saved.plan.tasks.is_empty());
        assert!(!saved.reused);
        assert!(engine.enqueue_request(saved.plan.clone()).is_err());
        let moved = RequestContext::new(
            context.request_id().into(),
            "owner".into(),
            vec!["Moved".into()],
        )
        .unwrap();
        let reused =
            crate::request_drafts::store_review(&engine, draft(&input, &moved), &moved).unwrap();
        assert!(reused.reused);
        assert_eq!(json!(reused.plan), json!(saved.plan));
        let mut changed = input.clone();
        changed.input.constraints = json!({"node_id":"other"});
        assert!(
            crate::request_drafts::store_review(&engine, draft(&changed, &context), &context)
                .is_err()
        );
        assert!(matches_source(&saved.plan, &changed, None, None, None).is_err());
        engine.shutdown().await;
        drop(engine);
        drop(store);
        let reopened = crate::jobs::JobStore::open(&path, 500, 64 * 1024 * 1024).unwrap();
        assert_eq!(
            json!(reopened.get(&saved.plan.plan_id).unwrap()),
            json!(saved.plan)
        );
    }
    #[test]
    fn a_missing_permission_is_named() {
        let input = eefn::request_planning::PlanInput {
            schema_version: 1,
            template: "http_request".into(),
            params: json!({"url":"http://node.example/","method":"GET"}),
            constraints: json!({}),
        };
        assert!(allowed_somewhere(&input, &["http.request".into()]).is_ok());
        let error = allowed_somewhere(&input, &["system.info".into()]).unwrap_err();
        assert!(error.to_string().contains("'http.request'"));
    }
    #[test]
    fn explicit_peer_content_survives_review_without_authorizing_execution() {
        let engine = TaskEngine::new(EventBus::new(20));
        for version in [1, 2] {
            let mut transfer = json!({"schema_version":version,
                "source":{"node_id":"source","resource_id":"source::transport"},
                "destination":{"node_id":"sink","resource_id":"sink::transport"},
                "payload_bytes":3,"payload_sha256":"a".repeat(64),
                "limits":{"max_wire_bytes":1048576,"max_bytes_per_second":1048576,
                    "max_frame_bytes":4096,"max_frames":256,"max_inflight_frames":1}});
            if version == 2 {
                transfer.as_object_mut().unwrap().remove("payload_sha256");
                transfer["payload_bytes"] = json!(17026);
                transfer["audio"] = json!({"duration_ms":500,"sample_rate":16000,"channels":1,
                    "source_resource_id":"source::microphone",
                    "destination_resource_id":"sink::speaker"});
            }
            let mut input = input();
            input.input = serde_json::from_value(json!({"schema_version":1,
                "template":"peer_transfer","params":{"transfer":transfer},"constraints":{}}))
            .unwrap();
            let context =
                RequestContext::new(uuid::Uuid::new_v4().to_string(), "source".into(), vec![])
                    .unwrap();
            let mut review = draft(&input, &context);
            review.proposals[0].allowed_capabilities =
                eefn::request_planning::concrete_capabilities(&input.input).unwrap();
            let saved = crate::request_drafts::store_review(&engine, review, &context).unwrap();
            matches_source(&saved.plan, &input, None, None, None).unwrap();
            assert_eq!(saved.plan.status, PlanStatus::Review);
            assert!(saved.plan.approval.is_none());
            assert!(saved.plan.execution.is_none());
            assert!(saved.plan.tasks.is_empty());
            assert!(!eefn::request_planning::METHOD_TEMPLATES.contains(&"peer_transfer"));
            let mut hidden = saved.plan.request_review.unwrap();
            hidden.proposals[0].allowed_capabilities.clear();
            assert!(
                hidden.validate().is_err(),
                "explicit work still needs disclosed capabilities"
            );
        }
    }
    #[test]
    fn explicit_input_cannot_be_rebound_by_compilation_or_hidden_by_omitting_the_source() {
        let engine = TaskEngine::new(EventBus::new(20));
        let mut saved = crate::request_planning::tests::review(&engine);
        let mut compiled = crate::request_planning::tests::compiled(&saved);
        let input = compiled.planning.as_ref().unwrap().input.clone();
        compiled.request_review.as_mut().unwrap().concrete_input = Some(input);
        // Adding an explicit source changes the definition digest; cannot silently
        // relabel an already-compiled legacy source, even with matching inputs.
        assert!(crate::request_planning::validate_retained(&compiled).is_err());
        saved.request_review.as_mut().unwrap().concrete_input =
            Some(eefn::request_planning::PlanInput {
                schema_version: 1,
                template: "system_info".into(),
                params: json!({}),
                constraints: json!({"node_id":"other"}),
            });
        compiled.request_review = saved.request_review;
        assert!(crate::request_planning::validate_retained(&compiled).is_err());
    }
}
