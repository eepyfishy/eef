//! Owner-approved fixed scopes in the existing journal; no occurrence runner.
use crate::{Runtime, task::Plan};
use anyhow::{Context, Result, bail};
use eefn::automation_policy::{
    Authorization, FixedScope, PolicyCommand, PolicyReport, PolicyRequest, ScopedOperation,
};
use serde_json::{Value, json};

pub(crate) fn fixed_scope(plan: &Plan) -> Result<FixedScope> {
    if crate::peer_jobs::definition(plan)?.is_some() {
        bail!("Paired transport currently requires an explicit one-shot owner approval")
    }
    crate::jobs::validate_retained_review(plan)?;
    let planning = plan
        .planning
        .as_ref()
        .context("Policy requires a compiled source")?;
    let scope = FixedScope {
        owner_context: plan
            .goal
            .request_context
            .clone()
            .context("Missing source origin")?,
        input: planning.input.clone(),
        operations: plan
            .tasks
            .iter()
            .zip(&planning.bindings)
            .enumerate()
            .map(|(index, (task, binding))| ScopedOperation {
                capability: task.capability.clone(),
                action: task.action.clone(),
                params: task.params.clone(),
                constraints: task.constraints.clone(),
                dependencies: (0..index).collect(),
                timeout_ms: task.timeout_ms,
                executor_node: binding.node_id.clone(),
                resource_id: binding.resource_id.clone(),
                model_id: binding.model_id.clone(),
                backend: binding.backend.clone(),
            })
            .collect(),
    };
    scope.validate()?;
    Ok(scope)
}

pub(crate) fn validate_authorization(
    record: &Authorization,
    definition: &eefn::automation::Definition,
) -> Result<()> {
    record.validate()?;
    definition.validate()?;
    let PolicyCommand::Approve {
        definition: id,
        revision,
        definition_sha256,
        valid_for_ms,
        max_runs,
        ..
    } = &record.creation
    else {
        bail!("Missing owner policy command");
    };
    let eefn::automation::AutomationCommand::Define {
        from_job,
        valid_for_ms: declared_validity,
        max_runs: declared_runs,
        ..
    } = &definition.creation
    else {
        bail!("Missing source definition");
    };
    if *id != definition.id
        || *revision != 1
        || *definition_sha256 != definition.definition_sha256
        || valid_for_ms > declared_validity
        || max_runs > declared_runs
        || record.approved_at_ms < definition.created_at_ms
        || record.scope.owner_context != definition.owner_context
    {
        bail!("Approval widens or substitutes the retained definition");
    }
    if let Some(source) = &definition.source {
        let plan: Plan = serde_json::from_value(source.clone())?;
        if fixed_scope(&plan)? != record.scope {
            bail!("Approval scope differs from frozen compiled source");
        }
    }
    validate_scope_compilation(record)?;
    // Private validation objects only, never issued/persisted/returned grants.
    // This preserves exact native-operation contracts even after a definition
    // is removed and its larger source snapshot has been released.
    let limits = record.creation.limits().unwrap();
    for operation in &record.scope.operations {
        let grant = eefn::grants::ExecutionGrant {
            schema_version: 1,
            grant_id: record.id.clone(),
            session_id: record.runtime_id.clone(),
            issuer_id: record.issuer_id.clone(),
            executor_node: operation.executor_node.clone(),
            job_id: from_job.clone(),
            task_id: from_job.clone(),
            attempt: 1,
            plan_sha256: record.scope_sha256.clone(),
            request_context: record.scope.owner_context.clone(),
            capability: operation.capability.clone(),
            action: operation.action.clone(),
            params: operation.params.clone(),
            resource_id: operation.resource_id.clone(),
            model_id: operation.model_id.clone(),
            backend: operation.backend.clone(),
            model_role: operation.constraints["model_role"]
                .as_str()
                .map(str::to_owned),
            priority: 0,
            limits: limits.clone(),
            reporting: "acceptance_and_completion".into(),
            issued_at_ms: record.approved_at_ms,
            expires_at_ms: record
                .approved_at_ms
                .checked_add(limits.max_execution_ms)
                .context("Policy time overflow")?,
        };
        grant.validate()?;
    }
    Ok(())
}

fn validate_scope_compilation(record: &Authorization) -> Result<()> {
    use crate::request_planning::{PlannedBinding, PlanningRecord};
    // Independently reconstruct only the compiler validation envelope. These
    // temporary identities/review markers are not factual occurrence history,
    // are never saved/returned, and grant no authority. The existing validator
    // checks input/operations/bindings even after source snapshot removal.
    let description = "Fixed automation scope validation";
    let scope = &record.scope;
    let mut plan = crate::task::TaskPlanner.plan(crate::task::Goal {
        request_context: Some(scope.owner_context.clone()),
        description: description.into(),
        template: scope.input.template.clone(),
        params: scope.input.params.clone(),
        constraints: scope.input.constraints.clone(),
    })?;
    if plan.tasks.len() != scope.operations.len() {
        bail!("Fixed scope template shape changed; migration required");
    }
    let capabilities = if matches!(
        scope.input.template.as_str(),
        "local_pipeline" | "conditional_pipeline"
    ) {
        // A compound parent is one scoped operation but its immutable source
        // review must still disclose every child. This validation envelope is
        // neither a model proposal nor a new authorization/occurrence receipt.
        eefn::request_planning::concrete_capabilities(&scope.input)?
    } else {
        scope
            .operations
            .iter()
            .map(|o| o.capability.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
    };
    plan.request_review = Some(serde_json::from_value(
        json!({"schema_version":1,"original_text":description,
        "concrete_input":scope.input,"answers":[],"proposals":[{"operation_id":scope.owner_context.request_id(),
        "allowed_capabilities":capabilities,"at_ms":record.approved_at_ms,"proposal":{"schema_version":1,"intent":"information",
        "goal":description,"context_hints":[],"constraints":[],"suggested_capabilities":capabilities,"complexity":"simple",
        "workload":"one_shot","needs_clarification":false,"clarification":null}}]}),
    )?);
    plan.status = crate::task::PlanStatus::AwaitingApproval;
    plan.revision = 2;
    let mut bindings = Vec::new();
    for (task, operation) in plan.tasks.iter_mut().zip(&scope.operations) {
        task.capability = operation.capability.clone();
        task.action = operation.action.clone();
        task.params = operation.params.clone();
        task.constraints = operation.constraints.clone();
        task.timeout_ms = operation.timeout_ms;
        task.retry_count = 0;
        task.retry_delay_ms = 0;
        bindings.push(PlannedBinding {
            task_id: task.task_id.clone(),
            node_id: operation.executor_node.clone(),
            resource_id: operation.resource_id.clone(),
            model_id: operation.model_id.clone(),
            backend: operation.backend.clone(),
        });
    }
    let mut planning = PlanningRecord {
        schema_version: 1,
        operation_id: uuid::Uuid::new_v4().to_string(),
        source_revision: 1,
        proposal_index: 0,
        compiled_at_ms: record.approved_at_ms,
        input: scope.input.clone(),
        bindings,
        plan_sha256: String::new(),
        preparation: None,
        selections: vec![],
    };
    planning.plan_sha256 = crate::request_planning::digest(&plan, &planning)?;
    plan.planning = Some(planning);
    crate::request_planning::validate_retained(&plan)
}

impl Runtime {
    pub async fn automation_policy_command(&self, request: PolicyRequest) -> Result<Value> {
        if request.schema_version != 1 || request.expected_runtime_id != self.instance_id {
            bail!("Automation policy schema/coordinator runtime changed");
        }
        let command = &request.command;
        command.validate()?;
        // Journal reads run on bounded native readers and approval or
        // revocation on its own native slots, never on this async worker. A
        // saved receipt or a Show or List view is still read while stopping.
        let mut stopping = self.engine.shutdown_receiver();
        // Retained exact receipt reuse is inspection, including after restart,
        // expiry, revocation, definition removal or executor disconnection.
        if let PolicyCommand::Approve { operation_id, .. } = command {
            let lookup = operation_id.clone();
            let retained = self
                .engine
                .store
                .read_committed(&mut stopping, move |store| {
                    store.automation_authorization(&lookup)
                })
                .await?;
            if let Some(existing) = retained {
                if existing.creation != *command {
                    bail!("Approval receipt conflicts; inspect retained policy");
                }
                return Ok(report(
                    &self.instance_id,
                    command,
                    Some(existing),
                    vec![],
                    None,
                    true,
                ));
            }
        }
        let candidate = if let PolicyCommand::Approve {
            definition,
            valid_for_ms,
            operation_id,
            generation,
            ..
        } = command
        {
            let show = eefn::automation::AutomationCommand::Show {
                id: definition.clone(),
            };
            let value = self
                .engine
                .store
                .read_committed(&mut stopping, move |store| {
                    store.automation_command(show.clone(), None)
                })
                .await?;
            let definition: eefn::automation::Definition =
                serde_json::from_value(value["definition"].clone())?;
            let source: Plan = serde_json::from_value(
                definition
                    .source
                    .clone()
                    .context("Removed definition cannot receive approval")?,
            )?;
            let limits = command.limits().unwrap();
            crate::request_approval::validate_options(
                &source.planning.as_ref().unwrap().plan_sha256,
                *valid_for_ms,
                &limits,
            )?;
            let now = eefn::protocol::now_ms();
            let driver = crate::request_execution::Driver::new(self);
            let mut issuer_id = String::new();
            for index in 0..source.tasks.len() {
                let session = driver.session(&source, index).await?;
                let issuer = session["issuer_id"]
                    .as_str()
                    .context("Missing current grant issuer")?;
                if issuer_id.is_empty() {
                    issuer_id = issuer.into();
                }
                let policy: eefn::grants::GrantPolicy =
                    serde_json::from_value(session["limits"].clone())?;
                policy.validate()?;
                if issuer_id != issuer
                    || limits.max_execution_ms > policy.max_duration_ms
                    || limits.max_result_bytes > policy.max_result_bytes
                {
                    bail!("Owner policy exceeds current issuer/node grant bounds");
                }
            }
            let scope = fixed_scope(&source)?;
            let scope_sha256 = eefn::grants::definition_digest(&json!(scope))?;
            let mut record = Authorization {
                schema_version: 1,
                id: operation_id.clone(),
                creation: command.clone(),
                generation: generation
                    .checked_add(1)
                    .context("Policy generation exhausted")?,
                runtime_id: self.instance_id.clone(),
                issuer_id,
                approved_at_ms: now,
                expires_at_ms: now
                    .checked_add(*valid_for_ms)
                    .context("Policy time overflow")?,
                scope,
                scope_sha256,
                authorization_sha256: String::new(),
                revision: 1,
                state: "approved".into(),
                revocation: None,
            };
            record.authorization_sha256 = record.digest()?;
            validate_authorization(&record, &definition)?;
            Some(record)
        } else {
            None
        };
        let checkpoint = if matches!(
            command,
            PolicyCommand::Approve { .. } | PolicyCommand::Revoke { .. }
        ) {
            // A new approval is refused just before its write once the
            // coordinator stops; an exact receipt replay is still reused.
            self.engine
                .policy_checkpoint_before(command.clone(), candidate, self.instance_id.clone())
                .await?
        } else {
            // Show and List only read.
            let (read, runtime) = (command.clone(), self.instance_id.clone());
            self.engine
                .store
                .read_committed_observed(&mut stopping, move |store, current| {
                    // Rechecked once the journal is held: an abandoned read
                    // runs no scan.
                    store.automation_policy_checkpoint_fenced(
                        read.clone(),
                        None,
                        &runtime,
                        eefn::protocol::now_ms,
                        &|| -> Result<()> {
                            anyhow::ensure!(current(), "Journal read abandoned before its query");
                            Ok(())
                        },
                        &|| -> Result<()> { anyhow::bail!("Show and List never write") },
                    )
                })
                .await?
        };
        let mut response: PolicyReport = serde_json::from_value(checkpoint)?;
        response.runtime_id = self.instance_id.clone();
        let value = json!(response);
        if !eefn::automation_policy::confirmed(&value, command, &self.instance_id) {
            bail!("Policy checkpoint reply failed confirmation; inspect receipt before retrying");
        }
        Ok(value)
    }
}
pub(crate) fn report(
    runtime: &str,
    command: &PolicyCommand,
    authorization: Option<Authorization>,
    items: Vec<Value>,
    next_after: Option<String>,
    reused: bool,
) -> Value {
    json!(PolicyReport {
        schema_version: 1,
        report_type: "automation_authorization".into(),
        runtime_id: runtime.into(),
        command: command.clone(),
        authorization,
        items,
        next_after,
        reused,
        occurrence_admission_available: true,
        timers_started: false,
        execution_requested: false,
        dispatched: false,
        automatically_retried: false
    })
}

#[cfg(test)]
mod pipeline_tests {
    use super::*;
    #[test]
    fn frozen_pipeline_reconstruction_keeps_children_and_rejects_operation_rewrites() {
        let engine = crate::task::TaskEngine::new(crate::event::EventBus::new(20));
        let plan = crate::request_approval::tests::compiled(&engine);
        let id = uuid::Uuid::new_v4().to_string();
        let creation = PolicyCommand::Approve {
            definition: uuid::Uuid::new_v4().to_string(),
            revision: 1,
            definition_sha256: "b".repeat(64),
            generation: 0,
            operation_id: id.clone(),
            valid_for_ms: 10000,
            max_runs: 2,
            max_execution_ms_per_task: 1000,
            max_result_bytes_per_task: 1024,
            max_reserved_execution_ms: 2000,
            max_reserved_result_bytes: 2048,
        };
        let scope = fixed_scope(&plan).unwrap();
        let mut record = Authorization {
            schema_version: 1,
            id,
            creation,
            generation: 1,
            runtime_id: uuid::Uuid::new_v4().to_string(),
            issuer_id: "a".repeat(64),
            approved_at_ms: 1,
            expires_at_ms: 10001,
            scope_sha256: eefn::grants::definition_digest(&json!(scope)).unwrap(),
            scope,
            authorization_sha256: String::new(),
            revision: 1,
            state: "approved".into(),
            revocation: None,
        };
        record.authorization_sha256 = record.digest().unwrap();
        record.validate().unwrap();
        let node = record.scope.operations[0].executor_node.clone();
        record.scope.input = serde_json::from_value(json!({"schema_version":1,
            "template":"local_pipeline","constraints":{"node_id":node},"params":{"pipeline":{
            "schema_version":1,"max_retained_bytes":1024,"steps":[
                {"id":"status","capability":"system.info","action":"run","params":{}},
                {"id":"write","capability":"filesystem","action":"write","params":{"path":"owner-fixed.txt","content":"fixed"}}
            ]}}})).unwrap();
        let operation = &mut record.scope.operations[0];
        operation.capability = "pipeline.run".into();
        operation.action = "run".into();
        operation.params = record.scope.input.params.clone();
        operation.constraints = record.scope.input.constraints.clone();
        record.scope_sha256 = eefn::grants::definition_digest(&json!(record.scope)).unwrap();
        record.authorization_sha256 = record.digest().unwrap();
        record.validate().unwrap();
        validate_scope_compilation(&record).unwrap();
        let mut changed = record.clone();
        changed.scope.operations[0].params["pipeline"]["steps"][1]["params"]["path"] =
            json!("other.txt");
        changed.scope_sha256 = eefn::grants::definition_digest(&json!(changed.scope)).unwrap();
        changed.authorization_sha256 = changed.digest().unwrap();
        assert!(validate_scope_compilation(&changed).is_err());
        let mut changed = record.clone();
        changed.scope.operations[0].executor_node = "other".into();
        changed.scope.operations[0].constraints["node_id"] = json!("other");
        assert!(validate_scope_compilation(&changed).is_err());
        assert_eq!(record.scope.operations.len(), 1);
    }
}

#[cfg(test)]
mod responsiveness_tests {
    use eefn::automation_policy::{PolicyCommand, PolicyRequest};
    use std::{sync::mpsc, time::Duration};

    #[tokio::test(flavor = "current_thread")]
    async fn policy_reads_and_writes_leave_the_async_worker_responsive_while_the_journal_is_held() {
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
        let uuid = || uuid::Uuid::new_v4().to_string();
        let readers = runtime.engine.store.journal_read_capacity_available();
        let slots = runtime
            .engine
            .store
            .automation_policy_checkpoints_available();
        for command in [
            PolicyCommand::Show { id: uuid() },
            PolicyCommand::Revoke {
                id: uuid(),
                revision: 1,
                operation_id: uuid(),
            },
        ] {
            let revoke = matches!(command, PolicyCommand::Revoke { .. });
            let store = runtime.engine.store.clone();
            let (ready, observed) = tokio::sync::oneshot::channel();
            let (release, waiting) = mpsc::channel::<()>();
            let holder = std::thread::spawn(move || {
                store.with_test_journal_lock(|_| {
                    ready.send(()).unwrap();
                    let _ = waiting.recv_timeout(Duration::from_secs(10));
                })
            });
            observed.await.unwrap();
            let began = std::time::Instant::now();
            let started = runtime.engine.store.journal_reads_started();
            let worker = runtime.clone();
            let request = PolicyRequest {
                schema_version: 1,
                expected_runtime_id: runtime.instance_id.clone(),
                command,
            };
            let pending =
                tokio::spawn(async move { worker.automation_policy_command(request).await });
            // The command waits on a native reader or its own native write slot,
            // so this single-threaded runtime keeps running.
            tokio::time::timeout(Duration::from_secs(1), async {
                while if revoke {
                    runtime
                        .engine
                        .store
                        .automation_policy_checkpoints_available()
                        == slots
                } else {
                    runtime.engine.store.journal_read_capacity_available() == readers
                        || runtime.engine.store.journal_reads_started() == started
                } {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the policy command never reached its native worker");
            assert!(!pending.is_finished());
            assert!(began.elapsed() < Duration::from_secs(1));
            release.send(()).unwrap();
            holder.join().unwrap();
            let outcome = tokio::time::timeout(Duration::from_secs(10), pending)
                .await
                .expect("the policy command did not finish after the journal was released")
                .unwrap();
            // An unknown policy is a plain refusal, never an unconfirmed write.
            let error = format!("{:#}", outcome.unwrap_err());
            assert!(error.contains("Authorization unavailable"), "{error}");
            assert!(!error.contains("unconfirmed"), "{error}");
        }
        runtime.shutdown().await;
    }
}
