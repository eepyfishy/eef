use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tower_http::trace::TraceLayer;

use crate::Runtime;
use crate::assistant::ResponseRule;

#[derive(Debug)]
struct ApiError(anyhow::Error, bool);

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        Self(error, false)
    }
}

impl ApiError {
    /// For read-only handlers only: a journal read that was never observed
    /// changed nothing, so the client may show that the command can simply be
    /// run again. A mutation's unobserved read may follow a saved write, so
    /// mutations never get this code.
    fn read_only(error: anyhow::Error) -> Self {
        let busy = error
            .downcast_ref::<crate::jobs::JournalReadUnobserved>()
            .is_some();
        Self(error, busy)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if self
            .0
            .is::<eefn::execution_boundary::ExecutionGrantRequired>()
        {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"success":false,
                "error":self.0.to_string(),"error_type":"ExecutionGrantRequired",
                "error_code":eefn::execution_boundary::ERROR_CODE,"not_started":true})),
            )
                .into_response();
        }
        let mut body =
            json!({"success": false, "error": self.0.to_string(), "error_type": "RequestError"});
        if self.1 {
            body["error_code"] = json!("journal_busy");
        }
        (StatusCode::BAD_REQUEST, Json(body)).into_response()
    }
}

type ApiResult<T> = std::result::Result<Json<T>, ApiError>;

#[derive(Deserialize)]
struct ChatRequest {
    message: String,
}

#[derive(Deserialize)]
struct StartupRequest {
    enabled: bool,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct InviteRequest {
    address: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeRequest {
    node_id: String,
    #[serde(default = "probe_samples")]
    samples: usize,
}
fn probe_samples() -> usize {
    3
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpeedRequest {
    node_id: String,
}

#[derive(Deserialize)]
struct InvokeRequest {
    capability: String,
    #[serde(default = "run")]
    action: String,
    #[serde(default = "empty_object")]
    params: Value,
    #[serde(default = "empty_object")]
    constraints: Value,
    #[serde(default = "timeout_seconds")]
    timeout: f64,
}

fn run() -> String {
    "run".into()
}
fn empty_object() -> Value {
    json!({})
}
const fn timeout_seconds() -> f64 {
    30.0
}

#[derive(Deserialize)]
struct FirmwareGenerateRequest {
    description: String,
    #[serde(default = "esp_id")]
    node_id: String,
    #[serde(default = "esp_id")]
    node_name: String,
    #[serde(default = "firmware_version")]
    version: String,
    config: Option<Value>,
}

fn esp_id() -> String {
    "esp-01".into()
}
fn firmware_version() -> String {
    "1.0.0".into()
}

#[derive(Deserialize)]
struct FirmwarePushRequest {
    node_id: String,
    source: Option<String>,
    #[serde(default = "firmware_version")]
    version: String,
}

#[derive(Deserialize)]
struct LogsQuery {
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventsQuery {
    after_seq: Option<u64>,
    topics: Option<String>,
    limit: Option<usize>,
}

pub fn router(runtime: Arc<Runtime>) -> Router {
    router_with_ui(runtime, true)
}

/// What this API answers at one address, for a backup that may see it
/// (crate::main_view, which chose the address).
async fn show(runtime: Arc<Runtime>, address: String) -> anyhow::Result<(u16, Value)> {
    use axum::http::{Request, header};
    let here = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
    let request = Request::get(address)
        .header(header::HOST, "127.0.0.1")
        .extension(axum::extract::ConnectInfo(here))
        .body(axum::body::Body::empty())?;
    let mut router = router_with_ui(runtime, false);
    let Ok(answer) = tower_service::Service::call(&mut router, request).await;
    let status = answer.status().as_u16();
    let body = axum::body::to_bytes(answer.into_body(), crate::main_view::MAX_ANSWER)
        .await
        .context("the answer is too large")?;
    Ok((
        status,
        serde_json::from_slice(&body).context("not an answer to show")?,
    ))
}

pub fn router_with_ui(runtime: Arc<Runtime>, ui_enabled: bool) -> Router {
    let weak = Arc::downgrade(&runtime);
    let _ = runtime.show.set(Box::new(move |address| {
        let runtime = weak.upgrade();
        Box::pin(async move {
            let runtime = runtime.context("this coordinator is stopping")?;
            show(runtime, address).await
        })
    }));
    let app = Router::new();
    #[cfg(feature = "dashboard")]
    let app = if ui_enabled {
        app.merge(crate::web_ui::router())
    } else {
        app
    };
    #[cfg(not(feature = "dashboard"))]
    let _ = ui_enabled;
    app.route("/api/ui", get(ui_info))
        .route("/api/restart", post(restart))
        .route("/api/network/invite", post(invite))
        .route(
            "/api/commands/scheduling",
            get(scheduling_status).post(scheduling_command),
        )
        .route(
            "/api/commands/credentials",
            get(credential_status).post(credential_command),
        )
        .route("/api/commands/nodes", get(nodes_status).post(nodes_command))
        .route(
            "/api/commands/ui",
            get(ui_dashboards).post(ui_dashboards_command),
        )
        .route("/api/commands/module-status", get(module_status))
        .route("/api/commands/modules/catalogue", get(module_catalogue))
        .route("/api/commands/catalogue", get(api_catalogue))
        .route(
            "/api/commands/ui/module-token",
            post(ui_module_token).layer(axum::extract::DefaultBodyLimit::max(1024)),
        )
        .route(
            "/api/commands/graphs",
            get(graphs_status).post(graphs_command),
        )
        .route(
            "/api/commands/invites",
            get(invites_status).post(invites_command),
        )
        .route(
            "/api/commands/principals",
            get(principals_status).post(principals_command),
        )
        .route(
            "/api/commands/standing-grants",
            get(standing_grants_status).post(standing_grants_command),
        )
        .route(
            "/api/commands/setup/enrollment",
            get(enrollment_status)
                .post(enrollment_prepare)
                .layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/commands/setup/restart",
            post(enrollment_restart).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route("/api/devices/{node_id}/manage", post(device_manage))
        .route("/api/status", get(status))
        .route("/api/diagnostics", get(diagnostics))
        .route("/api/commands/requests/planning", post(request_planning))
        .route(
            "/api/commands/requests/approve-session",
            post(workload_approval).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route("/api/commands/automations", post(automation_command))
        .route(
            "/api/commands/automation-schedules",
            post(automation_schedule_command),
        )
        .route(
            "/api/commands/automation-policies",
            post(automation_policy_command),
        )
        .route(
            "/api/commands/interpreter-policies",
            post(interpreter_policy_command).layer(axum::extract::DefaultBodyLimit::max(16384)),
        )
        .route(
            "/api/commands/interpreter-route",
            post(interpreter_route_preview).layer(axum::extract::DefaultBodyLimit::max(16384)),
        )
        .route(
            "/api/commands/interpreter-usage",
            post(interpreter_usage).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/commands/automation-occurrences",
            post(automation_occurrence_command),
        )
        .route("/api/commands/requests/execute", post(request_execute))
        .route("/api/commands/requests/receipt", post(request_receipt))
        .route("/api/commands/requests/result", post(request_result))
        .route(
            "/api/commands/requests/stored-result",
            post(request_stored_result),
        )
        .route(
            "/api/commands/jobs/stop-status",
            post(process_stop_status).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/commands/requests/stop-receipt",
            post(request_stop_receipt).layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/commands/requests/recover-result",
            post(request_recovery),
        )
        .route("/api/commands/requests/abandon", post(request_abandon))
        .route("/api/diagnostics/probe", post(diagnostic_probe))
        .route("/api/diagnostics/speed", post(diagnostic_speed))
        .route("/api/commands/models", get(model_inventory))
        .route("/api/commands/models/route", get(model_route_preview))
        .route("/api/commands/node/restart", post(node_restart))
        .route("/api/commands/node/models", post(node_models))
        .route(
            "/api/commands/node/setup",
            post(node_setup).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/commands/node/model-bootstrap-policy",
            post(node_model_bootstrap).layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/commands/node/repair-setup-policy",
            post(node_package_policy).layer(axum::extract::DefaultBodyLimit::max(16384)),
        )
        .route(
            "/api/commands/node/model-verification",
            post(model_verification).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/commands/node/setup-model-check",
            post(setup_model_check).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/commands/node/python",
            post(node_python_policy).layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/commands/node/workload-policy",
            post(node_workload_policy).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/commands/node/permissions",
            post(node_permissions).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/commands/node/workload-sources",
            post(node_workload_sources).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/commands/node/busy",
            post(node_busy).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/commands/node/overlay",
            post(node_overlay).layer(axum::extract::DefaultBodyLimit::max(1 << 20)),
        )
        .route(
            "/api/commands/node/modules",
            post(node_modules).layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/commands/node/notification-settings",
            post(node_notification_settings).layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/commands/node/camera-workload-sources",
            post(node_camera_workload_sources).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/commands/node/vision-workload-sources",
            post(node_vision_workload_sources).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/commands/node/relay",
            post(node_relay).layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/commands/node/camera",
            post(node_camera).layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/commands/node/camera/check",
            post(node_camera_check).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/commands/node/model-lifecycle",
            post(node_model_lifecycle),
        )
        .route(
            "/api/commands/node/model-lifecycle-policy",
            post(node_model_lifecycle_policy),
        )
        .route(
            "/api/commands/discovery",
            get(discovery_status).post(discovery_command),
        )
        .route("/api/config", get(config_get).put(config_save))
        .route("/api/startup", get(startup_get).put(startup_set))
        .route("/api/world", get(world))
        .route("/api/chat", post(chat))
        .route("/api/firmware/generate", post(firmware_generate))
        .route("/api/firmware/push", post(firmware_push))
        .route("/api/firmware/list", get(firmware_list))
        .route("/api/memory", get(memory))
        .route("/api/memory/reset", post(memory_reset))
        .route("/api/tasks", get(tasks))
        .route("/api/jobs", get(jobs_list).post(jobs_create))
        .route("/api/jobs/{id}", get(jobs_get).delete(jobs_remove))
        .route("/api/jobs/{id}/{action}", post(jobs_control))
        .route("/api/logs", get(logs))
        .route("/api/events", get(events))
        .route("/api/commands/log", get(network_log))
        .route(
            "/api/coordinator/epoch",
            get(coordinator_epoch).post(coordinator_takeover),
        )
        .route(
            "/api/coordinator/follow-main",
            get(follow_main_status).post(follow_main),
        )
        .route(
            "/api/coordinator/backups",
            get(coordinator_backups).post(change_coordinator_backup),
        )
        .route(
            "/api/coordinator/takeover-key",
            get(takeover_key_status).post(takeover_key),
        )
        .route("/api/coordinator/takeover-copy", get(takeover_copy))
        .route("/api/coordinator/main-view", get(main_view))
        .route("/api/coordinator/handover", post(handover))
        .route(
            "/api/coordinator/become-main",
            post(become_main).layer(axum::extract::DefaultBodyLimit::max(
                eefn::takeover_key::MAX_COPY_BYTES * 2 + 4096,
            )),
        )
        .route("/api/coordinator/snapshot", get(coordinator_snapshot))
        .route(
            "/api/coordinator/standby-copy",
            get(standby_copy)
                .post(standby_copy_store)
                .layer(axum::extract::DefaultBodyLimit::max(
                    crate::takeover::MAX_SNAPSHOT_BYTES,
                )),
        )
        .route(
            "/api/commands/node-groups",
            get(node_groups_list).post(node_groups_change),
        )
        .route("/api/commands/node-groups/apply", post(node_groups_apply))
        .route("/api/commands/roles", get(roles_list).post(roles_change))
        .route(
            "/api/commands/module-commands",
            get(module_commands_list).post(module_commands_change),
        )
        .route(
            "/api/commands/node-names",
            get(node_names_list).post(node_names_change),
        )
        .route(
            "/api/commands/node-ratings",
            get(node_ratings_list).post(node_ratings_change),
        )
        .route(
            "/api/commands/network-sound",
            get(network_sound_status)
                .put(network_sound_set)
                .delete(network_sound_clear)
                .layer(axum::extract::DefaultBodyLimit::max(
                    eefn::network_sound::MAX_BYTES * 4 / 3 + 4096,
                )),
        )
        .route(
            "/api/commands/chat",
            post(chat_command).layer(axum::extract::DefaultBodyLimit::max(32 * 1024)),
        )
        .route("/api/commands/chat/file", post(chat_file))
        .route(
            "/api/commands/module-views",
            post(module_views).layer(axum::extract::DefaultBodyLimit::max(64 * 1024)),
        )
        .route("/api/capabilities", get(capabilities))
        .route("/api/assistant/status", get(assistant_status))
        .route("/api/assistant/execute", post(assistant_execute))
        .route("/api/rules", get(rules_list).post(rules_create))
        .route("/api/rules/{rule_id}", delete(rules_delete))
        .route("/api/rules/{rule_id}/toggle", post(rules_toggle))
        .route("/api/node/status", get(node_status))
        .route("/api/node/{node_id}/invoke", post(node_invoke))
        .route("/api/update/status", get(update_status))
        .route("/api/update/check", post(update_check))
        .route("/api/update/apply", post(update_apply))
        .route("/api/update", post(update_now))
        .layer(axum::middleware::from_fn_with_state(
            runtime.clone(),
            module_page_gate,
        ))
        .layer(TraceLayer::new_for_http())
        .layer(axum::middleware::from_fn(eefn::setup::local_ui_guard))
        .layer(axum::middleware::from_fn(module_file_loads))
        .with_state(runtime)
}

async fn ui_info(State(runtime): State<Arc<Runtime>>) -> Json<Value> {
    Json(
        json!({"role":"eef","peer_url":runtime.config.string("web.device_dashboard_url","http://127.0.0.1:51336/")}),
    )
}

async fn restart(State(runtime): State<Arc<Runtime>>) -> Json<Value> {
    Json(runtime.request_restart())
}
async fn invite(
    State(runtime): State<Arc<Runtime>>,
    request: Option<Json<InviteRequest>>,
) -> ApiResult<Value> {
    use base64::Engine;
    if !runtime.node_server.authentication_policy().allow_legacy {
        return Err(anyhow::anyhow!(
            "legacy pairing is disabled; provision an exact-node credential instead"
        )
        .into());
    }
    if runtime
        .node_server
        .authentication_policy()
        .legacy_this_pc_only
    {
        return Err(anyhow::anyhow!(
            "other PCs join with an invite: eef invites create --address <this PC>"
        )
        .into());
    }
    let secret = std::env::var("EEF_NODE_PSK")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| runtime.config.string("node.psk", ""));
    let address = request
        .and_then(|r| r.0.address)
        .unwrap_or_else(|| format!("{}:{}", eefn::setup::hostname(), runtime.node_server.port()));
    eefn::network::validate_address(&address, true)?;
    let value =
        json!({"name":format!("eef on {}",eefn::setup::hostname()),"address":address,"psk":secret});
    Ok(Json(
        json!({"code":base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&value).unwrap())}),
    ))
}

async fn diagnostics(State(runtime): State<Arc<Runtime>>) -> Json<Value> {
    Json(runtime.diagnostics().await)
}
async fn request_planning(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::request_planning::PlanningRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.planning_command(request).await?))
}
async fn workload_approval(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::workload_approval::Request>,
) -> ApiResult<Value> {
    Ok(Json(runtime.workload_approval(request).await?))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AutomationRequest {
    schema_version: u32,
    expected_runtime_id: String,
    command: eefn::automation::AutomationCommand,
}
async fn automation_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<AutomationRequest>,
) -> ApiResult<Value> {
    if request.schema_version != 1 || request.expected_runtime_id != runtime.instance_id {
        return Err(anyhow::anyhow!("Automation schema/coordinator runtime changed").into());
    }
    Ok(Json(
        runtime
            .engine
            .store
            .automation_command(request.command, None)?,
    ))
}
async fn automation_policy_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<eefn::automation_policy::PolicyRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.automation_policy_command(request).await?))
}

async fn interpreter_policy_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<eefn::interpreter_policy::Request>,
) -> ApiResult<Value> {
    Ok(Json(
        runtime
            .interpreter_policy_command_before(
                request,
                crate::request_submission::journal_deadline(),
            )
            .await?,
    ))
}
async fn interpreter_route_preview(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::interpreter_routing::Request>,
) -> ApiResult<Value> {
    Ok(Json(runtime.interpreter_route_preview(request).await?))
}
async fn interpreter_usage(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::interpreter_usage::Request>,
) -> ApiResult<Value> {
    Ok(Json(
        runtime
            .interpreter_usage(request)
            .await
            .map_err(ApiError::read_only)?,
    ))
}
async fn automation_occurrence_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<eefn::automation_occurrence::OccurrenceRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.automation_occurrence_command(request).await?))
}
async fn automation_schedule_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::automation_schedule::ScheduleRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.automation_schedule_command(request).await?))
}
async fn request_abandon(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::request_execution::AbandonmentRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(runtime.request_abandonment_command(request).await?))
}
async fn request_receipt(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::request_execution::ReceiptInspectionRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(runtime.request_receipt_command(request).await?))
}
async fn request_stop_receipt(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::request_execution::ReceiptInspectionRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.request_stop_receipt_command(request).await?))
}
async fn process_stop_status(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<eefn::process_stop_status::Request>,
) -> ApiResult<Value> {
    Ok(Json(runtime.process_stop_status_command(request).await?))
}
async fn request_result(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::request_execution::ReceiptInspectionRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(runtime.request_result_command(request).await?))
}
async fn request_stored_result(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::request_execution::ReceiptInspectionRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(runtime.request_stored_result_command(request).await?))
}
async fn request_recovery(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::request_recovery::RecoveryRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(runtime.request_recovery_command(request).await?))
}
async fn request_execute(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::request_execution::ExecutionRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.execution_command(request).await?))
}
async fn diagnostic_probe(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<ProbeRequest>,
) -> ApiResult<Value> {
    Ok(Json(
        runtime
            .diagnostic_probe(&request.node_id, request.samples)
            .await?,
    ))
}
async fn diagnostic_speed(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<SpeedRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.node_speed(&request.node_id).await?))
}
async fn status(State(runtime): State<Arc<Runtime>>) -> Json<Value> {
    Json(runtime.summary().await)
}

async fn config_get(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    // Forms edit saved preferences. Runtime status continues to report the
    // applied configuration until a restart, matching the node dashboard.
    let mut value = crate::config::Config::load(runtime.config.source())?.as_value();
    eefn::authentication::AuthenticationPolicy::redact(&mut value);
    if value.pointer("/node/psk").is_some() {
        value["node"]["psk"] = json!("__KEEP_EXISTING_SECRET__");
    }
    Ok(Json(json!({
        "config": value,
        "path": runtime.config.source().map(|path| path.display().to_string()),
        "note": "Changes are validated and applied on restart"
    })))
}

async fn model_inventory(
    State(runtime): State<Arc<Runtime>>,
    Query(query): Query<crate::model_inventory::InventoryQuery>,
) -> ApiResult<Value> {
    Ok(Json(runtime.model_inventory(query).await?))
}

async fn model_route_preview(
    State(runtime): State<Arc<Runtime>>,
    Query(query): Query<crate::model::RouteQuery>,
) -> ApiResult<Value> {
    Ok(Json(runtime.model_route_preview(query).await?))
}

async fn node_restart(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::node_control::RestartRequest>,
) -> ApiResult<Value> {
    Ok(Json(
        crate::node_control::restart(&runtime.node_server, request).await?,
    ))
}

async fn node_models(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::node_control::ModelsRequest>,
) -> ApiResult<Value> {
    Ok(Json(
        crate::node_control::models(&runtime.node_server, request).await?,
    ))
}
async fn node_model_lifecycle(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<eefn::model_lifecycle::LifecycleRequest>,
) -> ApiResult<Value> {
    Ok(Json(
        crate::node_control::model_lifecycle(&runtime.node_server, request).await?,
    ))
}
async fn node_setup(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::node_setup::Request>,
) -> ApiResult<Value> {
    Ok(Json(
        crate::node_setup::command(&runtime.node_server, request).await?,
    ))
}
async fn node_model_bootstrap(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::node_model_bootstrap::Request>,
) -> ApiResult<Value> {
    Ok(Json(
        crate::node_model_bootstrap::command(&runtime.node_server, request).await?,
    ))
}
async fn node_package_policy(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::node_package_policy::Request>,
) -> ApiResult<Value> {
    Ok(Json(
        crate::node_package_policy::command(&runtime.node_server, request).await?,
    ))
}
async fn model_verification(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::model_verification::Request>,
) -> ApiResult<Value> {
    Ok(Json(runtime.model_verification_command(request).await?))
}
async fn setup_model_check(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::setup_model_check::Request>,
) -> ApiResult<Value> {
    Ok(Json(runtime.setup_model_check_command(request).await?))
}
async fn node_workload_policy(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::node_workload_policy::Request>,
) -> ApiResult<Value> {
    Ok(Json(
        crate::node_workload_policy::command(&runtime.node_server, request).await?,
    ))
}
async fn node_python_policy(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::node_python_policy::Request>,
) -> ApiResult<Value> {
    Ok(Json(
        crate::node_python_policy::command(&runtime.node_server, request).await?,
    ))
}
async fn node_relay(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::node_relay::Request>,
) -> ApiResult<Value> {
    Ok(Json(
        crate::node_relay::command(&runtime.node_server, request).await?,
    ))
}
async fn node_camera(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::node_camera::Request>,
) -> ApiResult<Value> {
    Ok(Json(
        crate::node_camera::command(&runtime.node_server, request).await?,
    ))
}
async fn node_camera_check(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<eefn::camera_check::Request>,
) -> ApiResult<Value> {
    Ok(Json(
        crate::node_camera::check_command(&runtime.node_server, request).await?,
    ))
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeSourceRequest {
    schema_version: u32,
    node_id: String,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeNotificationSettingsRequest {
    schema_version: u32,
    node_id: String,
    command: eefn::notifications::SettingsAction,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeBusyRequest {
    schema_version: u32,
    node_id: String,
    command: eefn::local_activity::Command,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeOverlayRequest {
    schema_version: u32,
    node_id: String,
    command: eefn::overlays::Action,
}
/// Show something over an eef node's screen, or hide it (docs/OVERLAYS.md),
/// where that PC allows changes from other nodes. What it showed is not logged.
async fn node_overlay(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<NodeOverlayRequest>,
) -> ApiResult<Value> {
    if request.schema_version != 1 {
        return Err(anyhow::anyhow!("Unsupported overlay schema").into());
    }
    eefn::network::validate_remote_node_id(&request.node_id)?;
    let shows = matches!(request.command, eefn::overlays::Action::Show(_));
    let response = runtime
        .node_server
        .invoke_remote(
            &request.node_id,
            "node.configure",
            "overlay",
            serde_json::to_value(&request.command).map_err(anyhow::Error::from)?,
            std::time::Duration::from_secs(5),
        )
        .await;
    runtime
        .bus
        .publish(
            "node.overlay_command",
            serde_json::json!({"node_id":request.node_id,"shows":shows,
                "applied":response.as_ref().is_ok_and(|r| r["success"] != false)}),
        )
        .await;
    Ok(Json(response?))
}
/// Show an eef node's use against its busy limits, set or clear an override,
/// or change the limits. Changes apply only where that PC allows remote
/// management; each one is journaled as `node.busy_command`.
async fn node_busy(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<NodeBusyRequest>,
) -> ApiResult<Value> {
    if request.schema_version != 1 {
        return Err(anyhow::anyhow!("Unsupported busy schema").into());
    }
    eefn::network::validate_remote_node_id(&request.node_id)?;
    let params = serde_json::to_value(&request.command).map_err(anyhow::Error::from)?;
    let response = runtime
        .node_server
        .invoke_remote(
            &request.node_id,
            "node.configure",
            "busy",
            params.clone(),
            std::time::Duration::from_secs(5),
        )
        .await;
    if !matches!(request.command, eefn::local_activity::Command::Show {}) {
        runtime
            .bus
            .publish(
                "node.busy_command",
                serde_json::json!({"node_id":request.node_id,"command":params,
                    "applied":response.as_ref().is_ok_and(|r| r["changed"] == true)}),
            )
            .await;
    }
    Ok(Json(response?))
}
/// Plan, or plan and apply, module changes on an eef node (docs/MODULES.md).
/// Applying sends nothing where that PC does not allow remote management;
/// the plan then lists the commands to run at that PC. A failed step undoes
/// the steps already done, newest first.
async fn node_modules(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::module_apply::Request>,
) -> ApiResult<Value> {
    use crate::module_apply::{Known, plan, undo};
    if request.schema_version != 1 {
        return Err(anyhow::anyhow!("Unsupported module change schema").into());
    }
    eefn::network::validate_remote_node_id(&request.node_id)?;
    let timeout = std::time::Duration::from_secs(10);
    let call = |command: eefn::modules::Action| {
        let runtime = runtime.clone();
        let node = request.node_id.clone();
        async move {
            let report = runtime
                .node_server
                .invoke_remote(
                    &node,
                    "node.configure",
                    "modules",
                    serde_json::to_value(&command)?,
                    timeout,
                )
                .await?;
            let data = report.get("data").cloned().unwrap_or(report.clone());
            if report["success"] == false || data["success"] == false {
                anyhow::bail!(
                    "{}",
                    report["error"]
                        .as_str()
                        .or(data["note"].as_str())
                        .unwrap_or("the eef node refused the module change")
                )
            }
            Ok::<Value, anyhow::Error>(data)
        }
    };
    if let Some(ids) = request.update {
        if !request.enable.is_empty() || !request.disable.is_empty() {
            return Err(anyhow::anyhow!("an update of modules goes alone").into());
        }
        let mut report = call(eefn::modules::Action::Update { ids }).await?;
        report["node_id"] = serde_json::json!(request.node_id);
        return Ok(Json(report));
    }
    let listed = call(eefn::modules::Action::List {}).await?;
    let steps = plan(
        &Known::from_report(&listed)?,
        &request.enable,
        &request.disable,
    )?;
    let remote_allowed = listed["remote_allowed"] == true;
    let mut report = serde_json::json!({"schema_version":1,"report_type":"node_module_change",
    "node_id":request.node_id,"steps":steps,"remote_allowed":remote_allowed,
    "applied":false,"note":if remote_allowed {
        "Changes take effect within seconds. An eef node older than 0.5.0-alpha.16 uses them from its next start."
    } else {
        "This PC does not allow changes from other nodes; run the local commands at that PC."
    }});
    if !request.apply || steps.is_empty() {
        return Ok(Json(report));
    }
    if !remote_allowed {
        return Err(anyhow::anyhow!(
            "{} does not allow module changes from other nodes; run these at that PC: {}",
            request.node_id,
            steps
                .iter()
                .map(|s| s.local_command.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        )
        .into());
    }
    let mut results = Vec::new();
    let mut done: Vec<&crate::module_apply::Step> = Vec::new();
    let mut failure = None;
    for (index, step) in steps.iter().enumerate() {
        let id = step.module.clone();
        let command = if step.enable {
            eefn::modules::Action::Enable { id }
        } else {
            eefn::modules::Action::Disable { id }
        };
        let outcome = call(command).await;
        runtime
            .bus
            .publish(
                "node.modules_step",
                serde_json::json!({"node_id":request.node_id,"step":index + 1,"of":steps.len(),
                    "module":step.module,"enable":step.enable,"ok":outcome.is_ok()}),
            )
            .await;
        match outcome {
            Ok(_) => {
                results.push(serde_json::json!({"module":step.module,"enable":step.enable,"state":"applied"}));
                done.push(step);
            }
            Err(error) => {
                results.push(
                    serde_json::json!({"module":step.module,"enable":step.enable,
                    "state":"failed","error":error.to_string()}),
                );
                failure = Some(error.to_string());
                break;
            }
        }
    }
    let mut rolled_back = Vec::new();
    if failure.is_some() {
        for step in done.iter().rev() {
            let back = undo(step);
            let id = back.module.clone();
            let command = if back.enable {
                eefn::modules::Action::Enable { id }
            } else {
                eefn::modules::Action::Disable { id }
            };
            let ok = call(command).await.is_ok();
            rolled_back
                .push(serde_json::json!({"module":back.module,"enable":back.enable,"ok":ok}));
        }
    }
    report["applied"] = serde_json::json!(failure.is_none());
    report["results"] = serde_json::json!(results);
    report["rolled_back"] = serde_json::json!(rolled_back);
    report["error"] = serde_json::json!(failure);
    runtime
        .bus
        .publish(
            "node.modules_applied",
            serde_json::json!({"node_id":request.node_id,"applied":failure.is_none(),
                "steps":steps.len(),"rolled_back":rolled_back.len()}),
        )
        .await;
    Ok(Json(report))
}
/// Show or change an eef node's notification settings. A change applies only
/// where that PC allows remote management; it can never change that switch.
async fn node_notification_settings(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<NodeNotificationSettingsRequest>,
) -> ApiResult<Value> {
    if request.schema_version != 1 {
        return Err(anyhow::anyhow!("Unsupported notification settings schema").into());
    }
    eefn::network::validate_remote_node_id(&request.node_id)?;
    let response = runtime
        .node_server
        .invoke_remote(
            &request.node_id,
            "node.configure",
            "notification_settings",
            serde_json::to_value(&request.command).map_err(anyhow::Error::from)?,
            std::time::Duration::from_secs(5),
        )
        .await?;
    Ok(Json(response))
}
async fn node_workload_sources(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<NodeSourceRequest>,
) -> ApiResult<Value> {
    if request.schema_version != 2 {
        return Err(anyhow::anyhow!("Unsupported source inspection schema").into());
    }
    let report = runtime
        .node_server
        .workload_sources(&request.node_id, 5)
        .await?;
    Ok(Json(serde_json::json!(report)))
}
async fn node_camera_workload_sources(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<NodeSourceRequest>,
) -> ApiResult<Value> {
    if request.schema_version != 2 {
        return Err(anyhow::anyhow!("Unsupported camera source inspection schema").into());
    }
    let report = runtime
        .node_server
        .camera_workload_sources(&request.node_id, 5)
        .await?;
    Ok(Json(serde_json::json!(report)))
}
async fn node_vision_workload_sources(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<NodeSourceRequest>,
) -> ApiResult<Value> {
    if request.schema_version != 2 {
        return Err(anyhow::anyhow!("Unsupported vision source inspection schema").into());
    }
    let report = runtime
        .node_server
        .vision_workload_sources(&request.node_id, 5)
        .await?;
    Ok(Json(serde_json::json!(report)))
}
async fn node_permissions(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::node_control::PermissionRequest>,
) -> ApiResult<Value> {
    Ok(Json(
        crate::node_control::permissions(&runtime.node_server, request).await?,
    ))
}

async fn node_model_lifecycle_policy(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<eefn::model_lifecycle_policy::PolicyRequest>,
) -> ApiResult<Value> {
    Ok(Json(
        crate::node_control::model_lifecycle_policy(&runtime.node_server, request).await?,
    ))
}

async fn discovery_status(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(runtime.discovery_status()?))
}

async fn credential_status(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(runtime.credential_status()?))
}
async fn scheduling_status(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(runtime.scheduling_status()?))
}
async fn scheduling_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::scheduling::SchedulingRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.scheduling_command(request)?))
}
async fn nodes_status(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    let request = crate::node_trust::NodesRequest {
        schema_version: 1,
        expected_runtime_id: runtime.runtime_id().to_owned(),
        command: crate::node_trust::NodesCommand::Show {},
    };
    Ok(Json(runtime.nodes_command(request).await?))
}
async fn nodes_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::node_trust::NodesRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.nodes_command(request).await?))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UiDashboardsRequest {
    schema_version: u32,
    /// The dashboard module /app/ opens, or null for the built-in page.
    #[serde(default, deserialize_with = "present")]
    active: Option<Option<String>>,
    /// A dashboard module to remove (moved aside, not deleted).
    #[serde(default)]
    remove: Option<String>,
}
/// Tells a field sent as null apart from one not sent at all.
fn present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModuleTokenRequest {
    module_id: String,
}
/// A short-lived token for one module's dashboard pages
/// (crate::module_tokens, docs/MODULE-PAGES.md). Owner only: a call that
/// carries a module token never reaches this route.
async fn ui_module_token(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<ModuleTokenRequest>,
) -> ApiResult<Value> {
    let installed = crate::ui_modules::installed(&runtime.ui_modules);
    let Some(module) = installed.iter().find(|m| m.id == request.module_id) else {
        return Err(
            anyhow::anyhow!("no dashboard module {} is installed", request.module_id).into(),
        );
    };
    if module.pages.is_empty() && module.blocks.is_empty() {
        return Err(anyhow::anyhow!("{} adds no pages or blocks", module.id).into());
    }
    let now = eefn::protocol::now_ms();
    let (token, expires_ms) = runtime.module_tokens.issue(&module.id, now);
    Ok(Json(json!({"schema_version":1,"module_id":module.id,
        "principal_id":crate::module_tokens::principal_id(module),
        "token":token,"expires_ms":expires_ms,"header":crate::module_tokens::HEADER})))
}

/// A sandboxed module page has an origin of its own, so the browser marks
/// the loads of its own scripts, styles, images and fonts cross-site. Those
/// plain file reads under /app/, referred by a page of this coordinator,
/// are let through to the local guard as same-origin; anything else from
/// such a page (API calls, form posts, fetches) is not, and the guard still
/// checks the peer and the Host. Other sites' pages are not referred by
/// this coordinator and are refused as before.
async fn module_file_loads(
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    use axum::http::{HeaderValue, Method, header};
    let headers = request.headers();
    let file_load = matches!(*request.method(), Method::GET | Method::HEAD)
        && request.uri().path().starts_with("/app/")
        && request.uri().query().is_none()
        && headers
            .get("sec-fetch-mode")
            .is_some_and(|v| v == "no-cors")
        && headers
            .get("sec-fetch-dest")
            .is_some_and(|v| matches!(v.to_str(), Ok("script" | "style" | "image" | "font")))
        && headers
            .get(header::ORIGIN)
            .is_none_or(|origin| origin == "null")
        && !headers.contains_key(crate::module_tokens::HEADER)
        && referred_here(headers);
    if file_load {
        let headers = request.headers_mut();
        headers.remove(header::ORIGIN);
        headers.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
    }
    next.run(request).await
}

/// Whether the Referer is a page under /app/ on this same Host.
fn referred_here(headers: &axum::http::HeaderMap) -> bool {
    use axum::http::header;
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    headers
        .get(header::REFERER)
        .and_then(|v| v.to_str().ok())
        .and_then(|referer| referer.strip_prefix("http://"))
        .and_then(|rest| rest.strip_prefix(host))
        .is_some_and(|path| path == "/" || path.starts_with("/app/"))
}

/// The short status a module page may read without a grant: whether the
/// coordinator runs, its version, and how many eef nodes are connected. No
/// names, addresses, notices or chat.
async fn module_status(State(runtime): State<Arc<Runtime>>) -> Json<Value> {
    let world = runtime.world.summary().await;
    let devices = world["devices"].as_array().map_or(0, Vec::len);
    let online = world["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["connected"] == true)
        .count();
    Json(
        json!({"schema_version":1,"running":true,"version":eefn::VERSION,
        "eef_nodes":devices,"eef_nodes_online":online,"time_ms":eefn::protocol::now_ms()}),
    )
}

/// Everything that can be called: the routes, what each does and which
/// permission it needs, and what the connected PCs can do now. For eve and
/// any other client, so none has to guess. Reading it grants nothing.
async fn api_catalogue(State(runtime): State<Arc<Runtime>>) -> Json<Value> {
    let mut report = api_catalogue_report();
    report["capabilities"] = json!(runtime.registry.all_capabilities());
    report["providers"] = json!(runtime.registry.all_providers());
    let world = runtime.world.summary().await;
    let offers = runtime
        .module_offers
        .read()
        .unwrap_or_else(|p| p.into_inner());
    report["node_modules"] = world["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["connected"] == true)
        .filter_map(|d| {
            let modules = offers.get(d["node_id"].as_str()?)?;
            Some(json!({"node_id":d["node_id"],"name":d["name"],"modules":modules}))
        })
        .collect();
    Json(report)
}

fn api_catalogue_report() -> Value {
    let mut listed: Value = serde_json::from_str(include_str!("../../../docs/api/v1/routes.json"))
        .expect("routes.json is checked by the tests");
    for route in listed["routes"].as_array_mut().into_iter().flatten() {
        if let Some(route) = route.as_object_mut() {
            // For the checks in CI, not for callers.
            for key in ["request", "response", "contract", "probe"] {
                route.remove(key);
            }
        }
    }
    json!({"schema_version":1,"report_type":"api_catalogue","success":true,
        "version":eefn::VERSION,"permissions":listed["permissions"].take(),
        "routes":listed["routes"].take()})
}

/// The modules eef ships (eefn's catalogue), so the dashboard lists them
/// without keeping its own copy. Reading it changes nothing.
async fn module_catalogue() -> Json<Value> {
    Json(module_catalogue_report())
}

fn module_catalogue_report() -> Value {
    let modules: Vec<_> = eefn::modules::catalogue().into_values().collect();
    json!({"schema_version":1,"report_type":"module_catalogue","success":true,"modules":modules})
}

/// Calls made for a module's page carry its token: they go through only on
/// routes the module lists and the owner granted (crate::module_tokens).
/// Calls without one are the owner's and pass unchanged.
async fn module_page_gate(
    State(runtime): State<Arc<Runtime>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let Some(token) = request.headers().get(crate::module_tokens::HEADER) else {
        return next.run(request).await;
    };
    let now = eefn::protocol::now_ms();
    let module = token
        .to_str()
        .ok()
        .and_then(|token| runtime.module_tokens.module(token, now));
    let Some(module) = module else {
        let refusal = "the module token is unknown or expired";
        return (StatusCode::UNAUTHORIZED, refusal).into_response();
    };
    let manifest = crate::ui_modules::installed(&runtime.ui_modules)
        .into_iter()
        .find(|m| m.id == module);
    let principal = manifest
        .as_ref()
        .map(crate::module_tokens::principal_id)
        .unwrap_or_default();
    let granted = runtime
        .engine
        .store
        .standing_grants()
        .is_ok_and(|(_, grants)| {
            grants.iter().any(|grant| {
                grant.active(now)
                    && grant.principal_id == principal
                    && grant.class == crate::standing_grants::Class::ModuleApi
            })
        });
    let path = request.uri().path().to_owned();
    let method = request.method().as_str().to_owned();
    match crate::module_tokens::allowed(manifest.as_ref(), &method, &path, granted) {
        Ok(()) => next.run(request).await,
        Err(refusal) => (StatusCode::FORBIDDEN, refusal).into_response(),
    }
}

/// Revoke every active standing grant held by a module's principal.
fn revoke_module_grants(
    store: &crate::jobs::JobStore,
    module: &eefn::modules::Manifest,
    now: u64,
) -> Result<usize> {
    let principal = crate::module_tokens::principal_id(module);
    let (_, grants) = store.standing_grants()?;
    let mut revoked = 0;
    for grant in grants
        .iter()
        .filter(|g| g.principal_id == principal && g.active(now))
    {
        if store.grant_revoke(&grant.grant_id, now)? {
            revoked += 1;
        }
    }
    Ok(revoked)
}

async fn ui_dashboards(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(crate::ui_modules::report(&runtime.ui_modules, false)))
}
async fn ui_dashboards_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<UiDashboardsRequest>,
) -> ApiResult<Value> {
    if request.schema_version != 1 {
        return Err(anyhow::anyhow!("dashboard choice schema is not supported").into());
    }
    let before = crate::ui_modules::active(&runtime.ui_modules);
    match (request.active, request.remove) {
        (Some(active), None) => {
            crate::ui_modules::set_active(&runtime.ui_modules, active.as_deref())?
        }
        (None, Some(id)) => {
            // Its pages lose their grants with it.
            let module = crate::ui_modules::installed(&runtime.ui_modules)
                .into_iter()
                .find(|m| m.id == id);
            crate::ui_modules::remove(&runtime.ui_modules, &id)?;
            if let Some(module) = module {
                let now = eefn::protocol::now_ms();
                revoke_module_grants(&runtime.engine.store, &module, now)?;
            }
        }
        _ => {
            return Err(anyhow::anyhow!("send exactly one of active or remove").into());
        }
    }
    let changed = before != crate::ui_modules::active(&runtime.ui_modules);
    Ok(Json(crate::ui_modules::report(
        &runtime.ui_modules,
        changed,
    )))
}
async fn graphs_status(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    let request = crate::job_graph::GraphsRequest {
        schema_version: 1,
        expected_runtime_id: runtime.runtime_id().to_owned(),
        command: crate::job_graph::GraphsCommand::Show { graph: None },
    };
    Ok(Json(runtime.graphs_command(request).await?))
}
async fn graphs_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::job_graph::GraphsRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.graphs_command(request).await?))
}
async fn invites_status(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    let request = crate::invites::InvitesRequest {
        schema_version: 1,
        expected_runtime_id: runtime.instance_id.clone(),
        command: crate::invites::InvitesCommand::Show {},
    };
    Ok(Json(runtime.invite_command(request).await?))
}
async fn invites_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::invites::InvitesRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.invite_command(request).await?))
}
async fn principals_status(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(runtime.principals_command(
        crate::principals::PrincipalsRequest {
            schema_version: 1,
            expected_runtime_id: runtime.runtime_id().to_owned(),
            command: crate::principals::PrincipalsCommand::Show {},
        },
    )?))
}
async fn principals_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::principals::PrincipalsRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.principals_command(request)?))
}
async fn standing_grants_status(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(
        runtime
            .standing_grants_command(crate::standing_grants::StandingGrantsRequest {
                schema_version: 1,
                expected_runtime_id: runtime.runtime_id().to_owned(),
                command: crate::standing_grants::StandingGrantsCommand::Show {},
            })
            .await?,
    ))
}
async fn standing_grants_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::standing_grants::StandingGrantsRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.standing_grants_command(request).await?))
}
async fn credential_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::credentials::CredentialRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.credential_command(request).await?))
}
async fn enrollment_prepare(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<eefn::enrollment::PrepareRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.prepare_local_enrollment(request)?))
}
async fn enrollment_status(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(runtime.local_enrollment_status()?))
}
async fn enrollment_restart(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<eefn::enrollment::RestartRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.restart_local_enrollment(request)?))
}

async fn discovery_command(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::discovery::DiscoveryRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.discovery_command(request)?))
}

async fn config_save(
    State(runtime): State<Arc<Runtime>>,
    Json(value): Json<Value>,
) -> ApiResult<Value> {
    runtime.save_configuration(value.get("config").unwrap_or(&value).clone())?;
    runtime
        .bus
        .publish("config.saved", json!({"restart_required": true}))
        .await;
    Ok(Json(json!({"saved": true, "restart_required": true})))
}

async fn startup_get() -> ApiResult<Value> {
    Ok(Json(json!(eefn::startup_status("eef Coordinator")?)))
}

async fn startup_set(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<StartupRequest>,
) -> ApiResult<Value> {
    let current = eefn::one_place::own_executable()?;
    let root = eefn::updater::installation_root(&current)?;
    let stable = root.join("eef.exe");
    let executable = if stable.is_file() { stable } else { current };
    let config = runtime
        .config
        .source()
        .context("eef was not started with a configuration path")?;
    Ok(Json(json!(eefn::set_startup(
        "eef Coordinator",
        &executable,
        &["--config".into(), config.display().to_string()],
        request.enabled,
    )?)))
}
async fn world(State(runtime): State<Arc<Runtime>>) -> Json<Value> {
    Json(runtime.world.summary().await)
}

async fn chat(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<ChatRequest>,
) -> ApiResult<Value> {
    Ok(Json(
        json!({"reply": runtime.handle_message(&request.message).await?}),
    ))
}

async fn firmware_generate(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<FirmwareGenerateRequest>,
) -> ApiResult<Value> {
    Ok(Json(
        runtime
            .firmware
            .generate(
                &request.description,
                &request.node_id,
                &request.node_name,
                &request.version,
                request.config,
            )
            .await?,
    ))
}

async fn firmware_push(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<FirmwarePushRequest>,
) -> ApiResult<Value> {
    Ok(Json(
        runtime
            .firmware
            .push(&request.node_id, request.source, &request.version)
            .await?,
    ))
}

async fn firmware_list(State(runtime): State<Arc<Runtime>>) -> Json<Value> {
    Json(json!({"firmware": runtime.firmware.list().await}))
}

async fn memory(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(json!({
        "identity": runtime.identity.summary(), "facts": runtime.memory.list_facts(100)?,
        "notes": runtime.memory.list_notes(100)?, "conversation": runtime.memory.recent_conversation(20)?,
    })))
}

async fn memory_reset(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    runtime.memory.reset()?;
    runtime.working.lock().expect("working memory lock").clear();
    Ok(Json(json!({"reset": true, "identity_preserved": true})))
}

async fn tasks(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(
        json!({"plans": runtime.engine.inspect_task_plans().await?}),
    ))
}

async fn jobs_list(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(
        runtime
            .engine
            .inspect_job_request("jobs.list", json!({}), None)
            .await?,
    ))
}
async fn jobs_create(
    State(runtime): State<Arc<Runtime>>,
    Json(value): Json<Value>,
) -> ApiResult<Value> {
    Ok(Json(runtime.engine.job_request(
        "jobs.create",
        value,
        None,
    )?))
}
async fn jobs_get(State(runtime): State<Arc<Runtime>>, Path(id): Path<String>) -> ApiResult<Value> {
    Ok(Json(
        runtime
            .engine
            .inspect_job_request("jobs.get", json!({"id":id}), None)
            .await?,
    ))
}
async fn jobs_remove(
    State(runtime): State<Arc<Runtime>>,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    Ok(Json(
        runtime
            .engine
            .control_history_job_request("jobs.remove", &id, None)
            .await?,
    ))
}
async fn jobs_control(
    State(runtime): State<Arc<Runtime>>,
    Path((id, action)): Path<(String, String)>,
) -> ApiResult<Value> {
    if !matches!(action.as_str(), "pause" | "resume" | "stop") {
        return Err(anyhow::anyhow!("Unknown job control").into());
    }
    if action == "stop" {
        return Ok(Json(runtime.engine.stop_job_request(&id, None).await?));
    }
    if action == "pause" {
        return Ok(Json(
            runtime
                .engine
                .control_history_job_request("jobs.pause", &id, None)
                .await?,
        ));
    }
    Ok(Json(runtime.engine.job_request(
        &format!("jobs.{action}"),
        json!({"id":id}),
        None,
    )?))
}

async fn logs(State(runtime): State<Arc<Runtime>>, Query(query): Query<LogsQuery>) -> Json<Value> {
    Json(json!({"logs": runtime.bus.history(query.limit.unwrap_or(100).min(500)).await}))
}

/// GET /api/commands/log: what happened, in words, newest first
/// (crate::network_log).
async fn network_log(
    State(runtime): State<Arc<Runtime>>,
    Query(query): Query<crate::network_log::Query>,
) -> ApiResult<Value> {
    Ok(Json(runtime.network_log(query).await?))
}

/// GET /api/events: logged events after `after_seq`, oldest first.
///
/// With `Accept: text/event-stream` the response is a server-sent event stream
/// that sends the backlog, then new events as they are logged; each event's
/// `id` is its sequence number, so `Last-Event-ID` resumes. Without it, one
/// JSON page. Without `after_seq` (and no `Last-Event-ID`) only the bounds are
/// returned, or the stream starts at the latest event. A cursor the log no
/// longer covers is refused with 410 and `event_cursor_too_old`: read current
/// state again, then follow from `latest_seq`.
async fn events(
    State(runtime): State<Arc<Runtime>>,
    headers: axum::http::HeaderMap,
    query: Result<Query<EventsQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
    let refuse = |status: StatusCode, code: &str, error: String, extra: Value| {
        let mut body = json!({"success":false,"error":error,"error_code":code});
        if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
            body.extend(extra.clone());
        }
        (status, Json(body)).into_response()
    };
    let Ok(Query(query)) = query else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "invalid_event_query",
            "use after_seq, topics and limit only".into(),
            json!({}),
        );
    };
    let Some(log) = runtime.bus.log().cloned() else {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "event_log_unavailable",
            "this coordinator has no event log".into(),
            json!({}),
        );
    };
    let topics = match crate::event_log::parse_topics(query.topics.as_deref()) {
        Ok(topics) => topics,
        Err(error) => {
            return refuse(
                StatusCode::BAD_REQUEST,
                "invalid_event_query",
                error.to_string(),
                json!({}),
            );
        }
    };
    let stream = headers
        .get(axum::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"));
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let after = query
        .after_seq
        .or(if stream { last_event_id } else { None });
    let limit = query.limit.unwrap_or(100);
    // Subscribe before reading the backlog so nothing falls in between.
    let mut live = log.subscribe();
    let first = {
        let log = log.clone();
        let topics = topics.clone();
        let after = if stream {
            Some(after.unwrap_or(u64::MAX))
        } else {
            after
        };
        tokio::task::spawn_blocking(move || match after {
            // A stream without a cursor starts at the latest event.
            Some(u64::MAX) => {
                log.read_after(None, &topics, limit)
                    .map(|page| crate::event_log::Page {
                        next_after: page.latest_seq,
                        ..page
                    })
            }
            after => log.read_after(after, &topics, limit),
        })
        .await
    };
    let page = match first {
        Ok(Ok(page)) => page,
        Ok(Err(error)) => {
            if let Some(old) = error.downcast_ref::<crate::event_log::CursorTooOld>() {
                return refuse(
                    StatusCode::GONE,
                    "event_cursor_too_old",
                    error.to_string(),
                    json!({"oldest_seq":old.oldest_seq,"latest_seq":old.latest_seq,"resync_required":true}),
                );
            }
            return refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "event_log_failed",
                format!("{error:#}"),
                json!({}),
            );
        }
        Err(error) => {
            return refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "event_log_failed",
                error.to_string(),
                json!({}),
            );
        }
    };
    if !stream {
        return Json(
            json!({"schema_version":1,"success":true,"events":page.events,
            "oldest_seq":page.oldest_seq,"latest_seq":page.latest_seq,"more":page.more,
            "next_after":page.next_after}),
        )
        .into_response();
    }
    let sse = |event: &crate::event_log::LoggedEvent| {
        SseEvent::default()
            .id(event.seq.to_string())
            .event("eef")
            .json_data(event)
            .unwrap_or_else(|_| SseEvent::default().comment("unencodable event"))
    };
    let resync = |error: &anyhow::Error| {
        SseEvent::default().event("resync").data(
            json!({"error_code":"event_cursor_too_old","error":error.to_string(),"resync_required":true})
                .to_string(),
        )
    };
    let body = async_stream_events(move |tx| async move {
        let mut cursor = page.next_after;
        let mut more = page.more;
        for event in &page.events {
            if tx.send(sse(event)).await.is_err() {
                return;
            }
        }
        loop {
            // Backlog first, in pages; then live events.
            while more {
                let (log2, topics2) = (log.clone(), topics.clone());
                let next = tokio::task::spawn_blocking(move || {
                    log2.read_after(Some(cursor), &topics2, 500)
                })
                .await;
                match next {
                    Ok(Ok(page)) => {
                        for event in &page.events {
                            if tx.send(sse(event)).await.is_err() {
                                return;
                            }
                        }
                        cursor = page.next_after;
                        more = page.more;
                    }
                    Ok(Err(error)) => {
                        let _ = tx.send(resync(&error)).await;
                        return;
                    }
                    Err(_) => return,
                }
            }
            match live.recv().await {
                Ok(event) if event.seq <= cursor => {}
                Ok(event) if event.seq == cursor + 1 => {
                    cursor = event.seq;
                    if (topics.is_empty()
                        || topics
                            .iter()
                            .any(|t| crate::event::topic_matches(t, &event.topic)))
                        && tx.send(sse(&event)).await.is_err()
                    {
                        return;
                    }
                }
                // A gap or a slow reader: read the missed events from the log.
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => more = true,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    });
    Sse::new(body)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

/// A stream of SSE events fed by a task; the task stops when the client leaves.
fn async_stream_events<F, Fut>(
    producer: F,
) -> impl futures_util::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>>
where
    F: FnOnce(tokio::sync::mpsc::Sender<axum::response::sse::Event>) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(producer(tx));
    futures_util::stream::unfold(
        rx,
        |mut rx| async move { rx.recv().await.map(|e| (Ok(e), rx)) },
    )
}

async fn capabilities(State(runtime): State<Arc<Runtime>>) -> Json<Value> {
    Json(
        json!({"capabilities": runtime.registry.all_capabilities(), "providers": runtime.registry.all_providers()}),
    )
}

async fn assistant_status(State(runtime): State<Arc<Runtime>>) -> Json<Value> {
    Json(json!({"rules": runtime.assistant.list_rules(), "firings": runtime.assistant.firings()}))
}

async fn assistant_execute(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<InvokeRequest>,
) -> ApiResult<Value> {
    let data = runtime
        .dispatcher
        .run_capability(
            &request.capability,
            &request.action,
            request.params,
            request.constraints,
        )
        .await?;
    Ok(Json(json!({"success": true, "data": data})))
}

async fn rules_list(State(runtime): State<Arc<Runtime>>) -> Json<Value> {
    Json(json!({"rules": runtime.assistant.list_rules()}))
}

async fn rules_create(
    State(runtime): State<Arc<Runtime>>,
    Json(rule): Json<ResponseRule>,
) -> ApiResult<Value> {
    runtime.assistant.add_rule(rule.clone())?;
    Ok(Json(json!({"rule": rule})))
}

async fn rules_delete(
    State(runtime): State<Arc<Runtime>>,
    Path(rule_id): Path<String>,
) -> Json<Value> {
    Json(json!({"removed": runtime.assistant.remove_rule(&rule_id)}))
}

async fn rules_toggle(
    State(runtime): State<Arc<Runtime>>,
    Path(rule_id): Path<String>,
) -> ApiResult<Value> {
    let enabled = runtime
        .assistant
        .toggle_rule(&rule_id)
        .ok_or_else(|| anyhow::anyhow!("rule not found"))?;
    Ok(Json(json!({"rule_id": rule_id, "enabled": enabled})))
}

async fn node_status(State(runtime): State<Arc<Runtime>>) -> Json<Value> {
    let connected = runtime.node_server.connected_nodes().await;
    let registered = runtime.node_server.registered_nodes().await;
    Json(json!({"nodes": connected, "registered": registered, "port": runtime.node_server.port()}))
}

async fn node_invoke(
    State(runtime): State<Arc<Runtime>>,
    Path(node_id): Path<String>,
    Json(request): Json<InvokeRequest>,
) -> ApiResult<Value> {
    let response = runtime
        .node_server
        .invoke_remote(
            &node_id,
            &request.capability,
            &request.action,
            request.params,
            Duration::from_secs_f64(request.timeout.clamp(0.1, 300.0)),
        )
        .await?;
    Ok(Json(response))
}

async fn device_manage(
    State(runtime): State<Arc<Runtime>>,
    Path(node_id): Path<String>,
    Json(request): Json<Value>,
) -> ApiResult<Value> {
    let action = request["action"]
        .as_str()
        .context("Choose a device action")?;
    let response = runtime
        .node_server
        .invoke_remote(
            &node_id,
            "node.configure",
            action,
            request.get("params").cloned().unwrap_or(json!({})),
            Duration::from_secs(30),
        )
        .await?;
    // A request waiting for the person at that PC is an answer, not a failure.
    if response["success"].as_bool() == Some(false) && response["prompt_required"] != true {
        return Err(anyhow::anyhow!(
            "{}",
            response["error"]
                .as_str()
                .unwrap_or("The device could not apply this request")
        )
        .into());
    }
    Ok(Json(response.get("data").cloned().unwrap_or(response)))
}

/// Backup coordinator: this coordinator's epoch and the highest eef nodes
/// reported (docs/BACKUP-COORDINATOR.md).
async fn coordinator_epoch(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(crate::takeover::status(
        &runtime.coordinator_id,
        &runtime.epoch.load()?,
        runtime.node_server.coordinator_epoch_seen(),
    )))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TakeoverRequest {
    schema_version: u32,
    /// The epoch the owner was shown.
    expected_epoch: u64,
}

/// Take over as the active coordinator, as the owner, by hand. eef nodes
/// that connect here from now on refuse the coordinator before it.
async fn coordinator_takeover(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<TakeoverRequest>,
) -> ApiResult<Value> {
    if request.schema_version != 1 {
        return Err(anyhow::anyhow!("unsupported takeover request").into());
    }
    let seen = runtime.node_server.coordinator_epoch_seen();
    let record =
        runtime
            .epoch
            .take_over(request.expected_epoch, seen, eefn::notifications::now_ms())?;
    runtime.stand_in_anyway()?;
    runtime.is_the_main_again()?;
    runtime
        .node_server
        .set_coordinator_epoch(&runtime.coordinator_id, record.epoch);
    runtime.node_server.announce_coordinator_epoch().await;
    runtime
        .bus
        .publish(
            "coordinator.takeover",
            json!({"coordinator_id":runtime.coordinator_id,"epoch":record.epoch}),
        )
        .await;
    Ok(Json(crate::takeover::status(
        &runtime.coordinator_id,
        &record,
        seen,
    )))
}

/// A backup that keeps the main coordinator's setup (crate::follow_main).
async fn follow_main_status(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(runtime.follow.status()?))
}

async fn follow_main(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::follow_main::Request>,
) -> ApiResult<Value> {
    Ok(Json(runtime.follow_main(&request).await?))
}

/// The backups of this coordinator, and the owner's choice among them
/// (crate::backups).
async fn coordinator_backups(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(runtime.backups.status()?))
}

async fn change_coordinator_backup(
    State(runtime): State<Arc<Runtime>>,
    Json(change): Json<crate::backups::Change>,
) -> ApiResult<Value> {
    runtime.backups.change(&change)?;
    Ok(Json(runtime.backups.status()?))
}

/// The takeover key and the copies it opens (crate::transfer).
async fn takeover_key_status(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(runtime.transfer.status()?))
}

/// Make a new key. Only this answer has it.
async fn takeover_key(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::transfer::KeyRequest>,
) -> ApiResult<Value> {
    Ok(Json(runtime.takeover_key(&request).await?))
}

/// The locked copy, to keep it somewhere else.
async fn takeover_copy(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(json!(runtime.takeover_copy()?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewQuery {
    /// Such as /api/commands/nodes.
    address: String,
}

/// What the main shows at one address, on a backup that may see it
/// (crate::main_view).
async fn main_view(
    State(runtime): State<Arc<Runtime>>,
    Query(query): Query<ViewQuery>,
) -> ApiResult<Value> {
    let (status, body) = runtime.see_main(&query.address).await?;
    Ok(Json(
        json!({"schema_version":1,"status":status,"body":body}),
    ))
}

/// Make this coordinator the main one of a locked copy, with its key.
async fn become_main(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::transfer::BecomeRequest>,
) -> ApiResult<Value> {
    let result = runtime.become_main(request).await?;
    if result["applied"] == true {
        runtime.request_restart();
    }
    Ok(Json(result))
}

/// Hand this network over to a backup, or take it there (crate::handover).
async fn handover(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<crate::handover::HandoverRequest>,
) -> ApiResult<Value> {
    // It goes on when whoever asked is gone: the other PC may have given way.
    let done = tokio::spawn(async move {
        let result = runtime.handover(&request).await?;
        if result["applied"] == true {
            runtime.request_restart();
        }
        anyhow::Ok(result)
    });
    Ok(Json(done.await.map_err(anyhow::Error::from)??))
}

/// This coordinator's setup, read-only, for the owner to keep on a standby
/// coordinator. No credentials (crate::takeover::SNAPSHOT_PARTS).
async fn coordinator_snapshot(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    let mut parts = serde_json::Map::new();
    let Json(nodes) = nodes_status(State(runtime.clone())).await?;
    parts.insert("nodes".into(), nodes);
    let Json(principals) = principals_status(State(runtime.clone())).await?;
    parts.insert("principals".into(), principals);
    let Json(grants) = standing_grants_status(State(runtime.clone())).await?;
    parts.insert("standing_grants".into(), grants);
    parts.insert("scheduling".into(), runtime.scheduling_status()?);
    parts.insert("discovery".into(), runtime.discovery_status()?);
    let snapshot = crate::takeover::Snapshot {
        schema_version: 1,
        coordinator_id: runtime.coordinator_id.clone(),
        epoch: runtime.epoch.load()?.epoch,
        taken_at_ms: eefn::notifications::now_ms(),
        parts,
    };
    snapshot.validate()?;
    Ok(Json(json!(snapshot)))
}

/// The read-only copy of another coordinator's setup kept here, if any.
async fn standby_copy(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    let path = crate::takeover::snapshot_path(runtime.epoch.path());
    Ok(Json(json!({"schema_version":1,
        "copy":crate::takeover::Snapshot::load(&path)?,
        "note":"Read-only: nothing in it is applied here. It shows what the other coordinator had, for the owner to set up the same by hand after a takeover."})))
}

async fn standby_copy_store(
    State(runtime): State<Arc<Runtime>>,
    Json(snapshot): Json<crate::takeover::Snapshot>,
) -> ApiResult<Value> {
    let path = crate::takeover::snapshot_path(runtime.epoch.path());
    snapshot.store(&path, &runtime.coordinator_id)?;
    Ok(Json(json!({"schema_version":1,"stored":true,
        "coordinator_id":snapshot.coordinator_id,"taken_at_ms":snapshot.taken_at_ms})))
}

/// The network's default notice sound (crate::network_sound), without its bytes.
/// Node groups and presets (crate::node_groups).
async fn node_groups_list(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    let groups = runtime.node_groups.load()?;
    let plans = groups
        .named_nodes()
        .iter()
        .map(|node| crate::node_groups::plan(&groups, node))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let world = runtime.world.summary().await;
    let mut formed =
        crate::node_groups::capability_groups(world["devices"].as_array().into_iter().flatten());
    let tiers = runtime.node_ratings.tiers();
    formed.extend(crate::node_ratings::tier_groups(&tiers));
    Ok(Json(
        json!({"schema_version":1,"groups":groups,"capability_groups":formed,"nodes":plans,
        "defaults":crate::node_groups::defaults(),
        "note":"Presets hold notice settings and busy limits only; they never grant permissions. Applying follows each PC's remote settings mode."}),
    ))
}

async fn node_groups_change(
    State(runtime): State<Arc<Runtime>>,
    Json(change): Json<crate::node_groups::Change>,
) -> ApiResult<Value> {
    let (groups, withdrawn) = runtime.change_node_groups(&change).await?;
    Ok(Json(
        json!({"schema_version":1,"groups":groups,"withdrawn_plans":withdrawn}),
    ))
}

/// The owner's display names for eef nodes (crate::node_names).
async fn node_names_list(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(
        json!({"schema_version":1,"names":runtime.node_names.load()?.names,
        "note":"Shown wherever the coordinator lists eef nodes; each eef node keeps its own name (node_name)."}),
    ))
}

async fn node_names_change(
    State(runtime): State<Arc<Runtime>>,
    Json(rename): Json<crate::node_names::Rename>,
) -> ApiResult<Value> {
    let (name, names) = runtime.node_names.rename(&rename)?;
    let event = json!({"node_id": rename.node_id, "name": name});
    runtime.bus.publish("node.renamed", event).await;
    Ok(Json(
        json!({"schema_version":1,"node_id":rename.node_id,"name":name,"names":names.names}),
    ))
}

/// Roles (crate::roles, docs/ROLES.md).
async fn roles_list(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    let world = runtime.world.summary().await;
    let nodes = world["devices"].as_array().into_iter().flatten();
    Ok(Json(runtime.roles.report(
        nodes.filter_map(|node| node["node_id"].as_str()),
    )?))
}

async fn roles_change(
    State(runtime): State<Arc<Runtime>>,
    Json(change): Json<crate::roles::Change>,
) -> ApiResult<Value> {
    let withdrawn = runtime.change_roles(&change).await?;
    let Json(mut report) = roles_list(State(runtime)).await?;
    report["withdrawn_plans"] = json!(withdrawn);
    Ok(Json(report))
}

/// What each node's modules may ask of others (crate::module_commands).
async fn module_commands_list(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    let (nodes, modules) = runtime.module_commands_now().await?;
    Ok(Json(runtime.module_commands.report(&nodes, &modules)?))
}

async fn module_commands_change(
    State(runtime): State<Arc<Runtime>>,
    Json(change): Json<crate::module_commands::Change>,
) -> ApiResult<Value> {
    runtime.module_commands.change(&change)?;
    let event = json!(change);
    runtime.bus.publish("module_commands.changed", event).await;
    module_commands_list(State(runtime)).await
}

/// Hardware ratings and tiers (crate::node_ratings, docs/RESOURCE-GROUPS.md).
async fn node_ratings_list(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    let saved = runtime.node_ratings.load()?;
    let world = runtime.world.summary().await;
    let trust = runtime.registry.node_trust();
    let nodes: Vec<Value> = world["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| {
            let id = node["node_id"].as_str()?;
            let free = node["telemetry"]["disk_free_gb"].as_u64();
            let link = trust.link(id);
            let mut view = runtime.node_ratings.view(&saved, id, link.as_ref(), free);
            view["name"] = node["name"].clone();
            Some(view)
        })
        .collect();
    Ok(Json(
        json!({"schema_version":1,"policy":saved.policy,"nodes":nodes}),
    ))
}

async fn node_ratings_change(
    State(runtime): State<Arc<Runtime>>,
    Json(change): Json<crate::node_ratings::Change>,
) -> ApiResult<Value> {
    // This loopback API is the local owner's; clients come through
    // Runtime::client_rating with a grant.
    let owner = crate::node_ratings::Caller::Owner;
    let saved = runtime
        .node_ratings
        .change(&change, &owner, eefn::protocol::now_ms())?;
    runtime.sync_tiers();
    let event = json!({"change": change, "by": "owner"});
    runtime.bus.publish("node.rating_changed", event).await;
    Ok(Json(json!({"schema_version":1,"policy":saved.policy,
        "overrides":saved.overrides,"tiers":runtime.node_ratings.tiers()})))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyGroups {
    #[serde(default)]
    node: Option<String>,
}

async fn node_groups_apply(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<ApplyGroups>,
) -> ApiResult<Value> {
    Ok(Json(
        runtime.apply_node_groups(request.node.as_deref()).await?,
    ))
}

async fn network_sound_status(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    let sound = runtime.network_sound.load()?;
    Ok(Json(json!({"schema_version":1,
        "sound":crate::network_sound::view(sound.as_ref()),
        "note":"eef nodes use it where the person at that PC chose no sound of their own."})))
}

/// Set the network sound and share it with every connected eef node.
async fn network_sound_set(
    State(runtime): State<Arc<Runtime>>,
    Json(sound): Json<eefn::network_sound::Sound>,
) -> ApiResult<Value> {
    sound.bytes()?;
    Ok(Json(runtime.set_network_sound(Some(sound)).await?))
}

/// Remove the network sound; eef nodes go back to their own setting.
async fn network_sound_clear(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(runtime.set_network_sound(None).await?))
}

/// Node chat as the person at this PC: passed to this PC's own eef node,
/// which holds the keys. The coordinator itself can read nothing.
async fn chat_command(
    connection: axum::extract::ConnectInfo<std::net::SocketAddr>,
    port: Option<Extension<eefn::local_peer::OwnPort>>,
    Json(command): Json<eefn::chat::Command>,
) -> std::result::Result<Response, ApiError> {
    let Some(Extension(port)) = port else {
        return Err(anyhow::anyhow!("chat could not check which program is asking").into());
    };
    eefn::chat::check_caller(connection.0, port.0)?;
    let Some(address) = eefn::local_commands::advertised_node() else {
        return Ok(Json(json!({"schema_version":2,"available":false,
            "reason":"no eef node runs on this PC; chat is between eef nodes"}))
        .into_response());
    };
    let value = eefn::chat::ask(address, &command).await?;
    let status = if value["code"].is_null() {
        StatusCode::OK
    } else {
        StatusCode::CONFLICT
    };
    Ok((status, Json(value)).into_response())
}

/// What modules on this PC show, for the person here: passed to this PC's own
/// eef node. The coordinator keeps none of it.
async fn module_views(
    connection: axum::extract::ConnectInfo<std::net::SocketAddr>,
    port: Option<Extension<eefn::local_peer::OwnPort>>,
    Json(command): Json<eefn::module_views::Command>,
) -> ApiResult<Value> {
    let port = port.context("could not check which program is asking")?;
    eefn::chat::check_caller(connection.0, port.0.0)?;
    let Some(address) = eefn::local_commands::advertised_node() else {
        return Ok(Json(
            json!({"schema_version":1,"available":false,"pages":[],
            "reason":"no eef node runs on this PC"}),
        ));
    };
    let path = eefn::module_views::COMMAND_PATH;
    Ok(Json(eefn::chat::ask_at(address, path, &command).await?))
}

/// A file to send in chat, passed to this PC's own eef node as it arrives.
async fn chat_file(
    connection: axum::extract::ConnectInfo<std::net::SocketAddr>,
    port: Option<Extension<eefn::local_peer::OwnPort>>,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> std::result::Result<Response, ApiError> {
    let mut body = body.into_data_stream();
    let checked = || -> Result<_> {
        let port = port.context("chat could not check which program is asking")?;
        eefn::chat::check_caller(connection.0, port.0.0)?;
        let bytes = headers
            .get(axum::http::header::CONTENT_LENGTH)
            .and_then(|length| length.to_str().ok()?.parse().ok())
            .context("the size of the file is missing")?;
        let address = eefn::local_commands::advertised_node()
            .context("no eef node runs on this PC; chat is between eef nodes")?;
        eefn::chat::check_own(address)?;
        Ok((bytes, address))
    }();
    if checked.is_err() {
        eefn::chat::read_rest(&mut body).await;
    }
    let (bytes, address) = checked?;
    let body = reqwest::Body::wrap_stream(body);
    let url = format!("http://{address}{}", eefn::chat::FILE_PATH);
    let (status, value) = eefn::chat::send_upload(url, bytes, body).await?;
    Ok((status, Json(value)).into_response())
}

async fn update_status(State(runtime): State<Arc<Runtime>>) -> Json<Value> {
    Json(json!(runtime.update.state().await))
}

async fn update_check(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(json!(runtime.update.check().await?)))
}

async fn update_apply(State(runtime): State<Arc<Runtime>>) -> ApiResult<Value> {
    Ok(Json(json!(runtime.update.apply().await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateNow {
    /// An eef node, by its ID or name; this coordinator without one.
    node: Option<String>,
    /// One exact version; the newest its feed offers without one.
    version: Option<String>,
    /// Whether it starts with the new version at once.
    #[serde(default = "restarts")]
    restart: bool,
}
fn restarts() -> bool {
    true
}

/// What `eef update` does (docs/UPDATES.md). It runs the new version
/// afterwards unless the caller wants to restart it later.
async fn update_now(
    State(runtime): State<Arc<Runtime>>,
    Json(request): Json<UpdateNow>,
) -> ApiResult<Value> {
    let Some(node) = request.node else {
        let applied = match request.version {
            Some(version) => runtime.update.apply_version(&version).await?,
            None => runtime.update.apply().await?,
        };
        let mut result = json!({"schema_version":1,"node_id":null,"applied":applied});
        if request.restart && applied.restart {
            result["restart"] = runtime.request_restart();
        }
        return Ok(Json(result));
    };
    let status = runtime.summary().await;
    let node_id = crate::update::named_node(&status["world"]["devices"], &node)?;
    let (action, params) = match request.version {
        None => ("apply", json!({})),
        Some(version) => {
            let file = eefn::updater::named_release("eefn", &version).await?;
            let update = eefn::updater::ExplicitUpdate {
                schema_version: 1,
                expected_node_id: node_id.clone(),
                request_id: uuid::Uuid::new_v4().to_string(),
                version: file.version,
                url: file.url,
                sha256: file.sha256,
                size_bytes: file.size_bytes.unwrap_or_default(),
                // Naming the version is the consent to a test build.
                allow_prerelease: true,
            };
            update.validate()?;
            ("apply_explicit", json!(update))
        }
    };
    let answer = runtime
        .node_server
        .invoke_remote(
            &node_id,
            "node.update",
            action,
            params,
            Duration::from_secs(130),
        )
        .await?;
    if answer["success"] != true {
        let error = answer["error"]
            .as_str()
            .unwrap_or("the eef node did not confirm the update; look before trying again");
        return Err(anyhow::anyhow!("{error}").into());
    }
    let data = &answer["data"];
    let applied = data.get("applied").unwrap_or(data);
    let mut result = json!({"schema_version":1,"node_id":node_id,"applied":applied});
    if request.restart && applied["restart"] == true {
        // Installed it is either way, so a restart that fails is told, not an error.
        let restart = crate::node_control::RestartRequest {
            node_id,
            wait_seconds: 60,
        };
        result["restart"] = crate::node_control::restart(&runtime.node_server, restart)
            .await
            .unwrap_or_else(|error| json!({"completed":false,"note":error.to_string()}));
    }
    Ok(Json(result))
}

#[allow(dead_code)]
fn _assert_result_send(_: Result<()>) {}

#[cfg(test)]
mod job_inspection_tests {
    use super::*;

    async fn error_body(error: ApiError) -> Value {
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn the_api_catalogue_describes_every_route() {
        let report = api_catalogue_report();
        let permissions = report["permissions"].as_object().unwrap();
        let routes = report["routes"].as_array().unwrap();
        assert!(routes.len() > 100);
        for route in routes {
            assert!(!route["about"].as_str().unwrap().is_empty(), "{route}");
            assert!(
                permissions.contains_key(route["needs"].as_str().unwrap()),
                "{route}"
            );
            assert!(route.get("contract").is_none());
        }
        // Handing out authority is never for a role.
        for operation in ["standing_grants_command", "principals_command"] {
            let route = routes.iter().find(|r| r["operation"] == operation);
            assert_eq!(route.unwrap()["needs"], "owner");
        }
    }

    #[test]
    fn the_module_catalogue_lists_what_eefn_ships() {
        let report = module_catalogue_report();
        assert_eq!(report["report_type"], "module_catalogue");
        let ids: Vec<_> = report["modules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        for id in ["eef.chat", "eef.connect", "eef.python", "eef.llamacpp"] {
            assert!(ids.contains(&id), "{id}");
        }
        let media = report["modules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == "eef.media")
            .unwrap();
        assert_eq!(media["requires"], json!(["eef.python"]));
        assert_eq!(media["kind"], "capabilities");
    }

    #[tokio::test]
    async fn only_a_read_only_unobserved_journal_read_is_reported_as_journal_busy() {
        let unobserved = || {
            anyhow::Error::new(crate::jobs::JournalReadUnobserved)
                .context("Interpreter usage unavailable while the journal stays busy; run it again")
        };
        let busy = error_body(ApiError::read_only(unobserved())).await;
        assert_eq!(busy["error_code"], "journal_busy");
        assert_eq!(
            busy["error"],
            "Interpreter usage unavailable while the journal stays busy; run it again"
        );
        // Any other handler's unobserved read, which may follow a saved
        // write, and a read-only handler's real refusal carry no such code.
        for error in [
            ApiError::from(unobserved()),
            ApiError::read_only(anyhow::anyhow!("Policy missing")),
        ] {
            let refused = error_body(error).await;
            assert!(refused.get("error_code").is_none(), "{refused}");
            assert_eq!(refused["error_type"], "RequestError");
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn public_history_handlers_keep_timers_live_and_cancelled_reads_owned_under_contention() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("owner.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&json!({
                "node":{"host":"127.0.0.1","port":0,"authentication":{"allow_legacy":false}},
                "update":{"policy":"off"},"python":{"plugins":[]},
                "firmware":{"repository":dir.path().join("firmware")}
            }))
            .unwrap(),
        )
        .unwrap();
        let runtime = Runtime::initialize(
            crate::config::Config::load(Some(&path)).unwrap(),
            dir.path().join("owner.db"),
            false,
        )
        .await
        .unwrap();
        let store = runtime.engine.store.clone();
        let plan = crate::task::TaskPlanner.plan(serde_json::from_value(json!({
            "description":"Owner history","template":"generate_text","params":{"prompt":"private"}
        })).unwrap()).unwrap();
        let id = plan.plan_id.clone();
        store.insert(plan).unwrap();
        let changes = store.with_test_journal_lock(|db| db.total_changes());
        let (ready, held) = tokio::sync::oneshot::channel();
        let (release, hold) = std::sync::mpsc::channel();
        let locked = store.clone();
        let holder = std::thread::spawn(move || {
            locked.with_test_journal_lock(|_| {
                ready.send(()).unwrap();
                let _ = hold.recv_timeout(Duration::from_secs(10));
            })
        });
        held.await.unwrap();
        // Refusals must stay independent of journal access, including missing
        // IDs and malformed execution payloads. Tokio timeouts alone cannot
        // detect synchronous blocking when a handler returns Ready afterward.
        let rejecting = std::time::Instant::now();
        let denied = jobs_create(State(runtime.clone()), Json(json!({})))
            .await
            .unwrap_err();
        assert!(
            denied
                .0
                .is::<eefn::execution_boundary::ExecutionGrantRequired>()
        );
        for job_id in [id.as_str(), "missing", ""] {
            let denied = jobs_control(
                State(runtime.clone()),
                Path((job_id.to_owned(), "resume".into())),
            )
            .await
            .unwrap_err();
            assert!(
                denied
                    .0
                    .is::<eefn::execution_boundary::ExecutionGrantRequired>()
            );
        }
        let origin = eefn::context::RequestContext::new(
            uuid::Uuid::new_v4().to_string(),
            "authenticated-origin".into(),
            vec![],
        )
        .unwrap();
        for kind in ["jobs.create", "jobs.resume"] {
            let denied = runtime
                .engine
                .job_request(kind, json!({"id":id}), Some(origin.clone()))
                .unwrap_err();
            assert!(denied.is::<eefn::execution_boundary::ExecutionGrantRequired>());
        }
        let unknown = runtime
            .engine
            .job_request("jobs.unsupported", json!({"id":id}), Some(origin))
            .unwrap_err();
        assert_eq!(unknown.to_string(), "Unknown job operation");
        assert!(
            rejecting.elapsed() < Duration::from_secs(1),
            "Execution/unknown-operation refusal waited for the held journal"
        );
        assert_eq!(store.journal_reads_started(), 0);
        assert_eq!(store.history_control_started(), 0);
        let getter = tokio::spawn(jobs_get(State(runtime.clone()), Path(id.clone())));
        let listing = tokio::spawn(jobs_list(State(runtime.clone())));
        let task_listing = tokio::spawn(tasks(State(runtime.clone())));
        let pauser = tokio::spawn(jobs_control(
            State(runtime.clone()),
            Path((id.clone(), "pause".into())),
        ));
        let remover = tokio::spawn(jobs_remove(State(runtime.clone()), Path(id.clone())));
        tokio::time::timeout(Duration::from_secs(3), async {
            while store.journal_reads_started() == 0
                || store.journal_read_capacity_available() != 1
                || store.history_control_started() == 0
                || store.history_control_available() != 0
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("public handlers admitted their bounded native reads");
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!getter.is_finished());
        assert!(!listing.is_finished());
        assert!(!task_listing.is_finished());
        assert!(!pauser.is_finished());
        assert!(!remover.is_finished());
        getter.abort();
        assert!(getter.await.unwrap_err().is_cancelled());
        assert_eq!(store.journal_read_capacity_available(), 1);
        pauser.abort();
        remover.abort();
        assert!(pauser.await.unwrap_err().is_cancelled());
        assert!(remover.await.unwrap_err().is_cancelled());
        assert_eq!(store.history_control_available(), 0);
        release.send(()).unwrap();
        holder.join().unwrap();
        let listed = listing.await.unwrap().unwrap().0;
        assert_eq!(listed["jobs"][0]["id"], id);
        let task_history = task_listing.await.unwrap().unwrap().0;
        assert_eq!(
            task_history,
            json!({"plans":runtime.engine.list_plans().unwrap()})
        );
        let got = jobs_get(State(runtime.clone()), Path(id.clone()))
            .await
            .unwrap()
            .0;
        assert_eq!(
            got,
            runtime
                .engine
                .job_request("jobs.get", json!({"id":id}), None)
                .unwrap()
        );
        tokio::time::timeout(Duration::from_secs(3), async {
            while store.history_control_available() != 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            store.get(&id).unwrap().status,
            crate::task::PlanStatus::Pending
        );
        assert_eq!(
            store.with_test_journal_lock(|db| db.total_changes()),
            changes
        );
        runtime.shutdown().await;
    }
}

#[cfg(test)]
mod workload_receipt_tests {
    use super::*;
    use crate::workload_jobs::{
        ApprovalCommand, approve, issue,
        tests::{execute, planned, policy, synthetic_ack},
    };
    include!("workload_command_acceptance_tests.rs");
    include!("workload_driver_command_tests.rs");
}

#[cfg(all(test, windows, feature = "native-test-fixtures"))]
mod workload_full_native_acceptance {
    use super::*;
    use crate::{
        request_execution::AttemptState,
        task::{Plan, PlanStatus},
        workload_jobs::{
            ApprovalCommand,
            tests::{execute, template_input},
        },
    };
    use eefn::workload_leases::definition::{EnergyParameters, Template};
    include!("workload_full_native_tests.rs");
    include!("workload_vision_full_native_tests.rs");
}

#[cfg(test)]
mod module_page_tests {
    use super::*;

    #[test]
    fn removing_a_module_revokes_its_grants() {
        use crate::standing_grants::{Class, StandingGrant};
        let store = crate::jobs::JobStore::in_memory().unwrap();
        let module: eefn::modules::Manifest = serde_json::from_value(json!({
            "schema_version":1,"id":"someone.camera","version":"1.0.0",
            "kind":"ui.dashboard","min_engine":"0.5.0",
            "api_routes":[{"method":"GET","path":"/api/status"}]}))
        .unwrap();
        let grant = |id: &str, principal: String| StandingGrant {
            grant_id: id.into(),
            principal_id: principal,
            class: Class::ModuleApi,
            node_id: None,
            created_ms: 1,
            expires_ms: 1_000,
            max_runs: None,
            runs: 0,
            revoked_ms: None,
        };
        let mine = crate::module_tokens::principal_id(&module);
        let other = uuid::Uuid::new_v4().to_string();
        let first = uuid::Uuid::new_v4().to_string();
        let second = uuid::Uuid::new_v4().to_string();
        store.standing_grant_add(&grant(&first, mine)).unwrap();
        store.standing_grant_add(&grant(&second, other)).unwrap();
        assert_eq!(revoke_module_grants(&store, &module, 5).unwrap(), 1);
        let (_, grants) = store.standing_grants().unwrap();
        let active = |id: &str| grants.iter().any(|g| g.grant_id == id && g.active(5));
        assert!(!active(&first) && active(&second));
    }

    #[test]
    fn only_pages_of_this_coordinator_refer_module_file_loads() {
        let headers = |referer: Option<&str>| {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert("host", "127.0.0.1:51334".parse().unwrap());
            if let Some(referer) = referer {
                headers.insert("referer", referer.parse().unwrap());
            }
            headers
        };
        assert!(referred_here(&headers(Some("http://127.0.0.1:51334/"))));
        assert!(referred_here(&headers(Some(
            "http://127.0.0.1:51334/app/someone.camera/camera.html"
        ))));
        assert!(!referred_here(&headers(None)));
        assert!(!referred_here(&headers(Some("http://evil.example/"))));
        assert!(!referred_here(&headers(Some(
            "http://127.0.0.1:51334.evil/"
        ))));
        assert!(!referred_here(&headers(Some("http://127.0.0.1:513345/"))));
        assert!(!referred_here(&headers(Some(
            "http://127.0.0.1:51334/api/x"
        ))));
    }
}
