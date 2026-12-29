use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::local_peer::OwnPort;
use crate::service::NodeService;

pub(crate) struct ApiError(anyhow::Error);

/// HTTP-adapter ownership; browser availability is not runtime/service state.
pub struct ApiServer {
    task: JoinHandle<()>,
    /// The same at the address every PC shares.
    shared: Option<JoinHandle<()>>,
    ui_enabled: Arc<AtomicBool>,
}
impl ApiServer {
    pub fn set_ui_enabled(&self, enabled: bool) {
        self.ui_enabled.store(enabled, Ordering::Relaxed);
    }
    pub fn abort(&self) {
        self.task.abort();
        if let Some(shared) = &self.shared {
            shared.abort();
        }
    }
}

#[derive(Deserialize)]
struct StartupRequest {
    enabled: bool,
}

impl From<anyhow::Error> for ApiError {
    fn from(value: anyhow::Error) -> Self {
        Self(value)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"success": false, "error": self.0.to_string()})),
        )
            .into_response()
    }
}

impl NodeService {
    pub async fn start(self: &Arc<Self>, host: &str, port: u16) -> Result<JoinHandle<()>> {
        self.start_with_ui(host, port, true).await
    }

    pub async fn start_with_ui(
        self: &Arc<Self>,
        host: &str,
        port: u16,
        ui_enabled: bool,
    ) -> Result<JoinHandle<()>> {
        Ok(self.start_api(host, port, ui_enabled).await?.task)
    }

    pub async fn start_api(
        self: &Arc<Self>,
        host: &str,
        port: u16,
        ui_enabled: bool,
    ) -> Result<ApiServer> {
        let listener = tokio::net::TcpListener::bind((host, port))
            .await
            .with_context(|| format!("bind eefn command API {host}:{port}"))?;
        let actual_port = listener.local_addr()?.port();
        if let Err(error) =
            crate::local_commands::publish(&self.config_path, &self.node_id, listener.local_addr()?)
        {
            warn!(%error,"could not save local API discovery; commands may require unchanged API settings");
        }
        // Only a node as it is installed; one with its own port is on its own.
        let shares = ui_enabled && host == "127.0.0.1" && port == 51336;
        let ui_enabled = Arc::new(AtomicBool::new(ui_enabled));
        let app = Router::new();
        #[cfg(feature = "dashboard")]
        let app = app.merge(crate::dashboard::web::router(ui_enabled.clone()));
        let app = app
            .route("/api/ui", get(|| async { Json(json!({"role":"device"})) }))
            .route("/api/status", get(status))
            .route(
                "/api/v1/notifications",
                get(notifications_list).post(notifications_send),
            )
            .route("/api/v1/notifications/deliver", post(notifications_deliver))
            .route("/api/v1/notifications/{id}", get(notifications_show))
            .route(
                "/api/v1/notifications/{id}/respond",
                post(notifications_respond),
            )
            .route(
                "/api/v1/notifications/{id}/shown",
                post(notifications_shown),
            )
            .route(
                "/api/v1/settings/notifications",
                get(notification_settings).put(notification_settings_set),
            )
            .route(
                crate::chat::COMMAND_PATH,
                post(chat_command).layer(axum::extract::DefaultBodyLimit::max(32 * 1024)),
            )
            .route(crate::chat::FILE_PATH, post(chat_file))
            .route(
                crate::module_views::COMMAND_PATH,
                post(module_views).layer(axum::extract::DefaultBodyLimit::max(64 * 1024)),
            )
            .route(crate::backup_setup::COMMAND_PATH, post(backup_setup))
            .route("/api/commands/notifications", post(notifications_command))
            .route("/api/commands/busy", post(busy_command))
            .route(
                crate::overlays::COMMAND_PATH,
                post(overlay_command).layer(axum::extract::DefaultBodyLimit::max(1 << 20)),
            )
            .route("/api/commands/remote", post(remote_command))
            .route(
                "/api/v1/settings/bypass",
                get(bypass_settings).put(bypass_settings_set),
            )
            .route(
                "/api/v1/settings/dev-mode",
                get(dev_mode_settings).put(dev_mode_settings_set),
            )
            .route("/api/v1/memory", axum::routing::post(memory))
            .route("/api/v1/lending", axum::routing::post(lending))
            .route("/api/v1/settings/devices", get(devices).put(devices_set))
            .route(
                "/api/v1/settings/private-folders",
                get(private_folders).put(private_folders_set),
            )
            .route("/api/v1/discover", get(discover_coordinators))
            .route("/api/commands/modules", post(modules_command))
            .route(
                "/api/v1/settings/remote",
                get(remote_settings).put(remote_settings_set),
            )
            .route(
                "/api/v1/remote-requests/{id}/{answer}",
                post(remote_request_answer),
            )
            .route("/api/diagnostics", get(diagnostics))
            .route("/api/commands/network", post(network_command))
            .route("/api/commands/connection", post(connection_command))
            .route(
                "/api/commands/setup/check",
                post(setup_check).layer(axum::extract::DefaultBodyLimit::max(4096)),
            )
            .route(
                "/api/commands/setup/model-verification/prepare",
                post(prepare_model_verification).layer(axum::extract::DefaultBodyLimit::max(4096)),
            )
            .route(
                "/api/commands/setup/local",
                post(local_setup_plan).layer(axum::extract::DefaultBodyLimit::max(4096)),
            )
            .route(
                "/api/commands/setup/enroll",
                post(local_enroll).layer(axum::extract::DefaultBodyLimit::max(4096)),
            )
            .route(
                "/api/commands/connection/pair",
                post(credential_pair).layer(axum::extract::DefaultBodyLimit::max(8192)),
            )
            .route(
                "/api/commands/connection/join",
                post(join).layer(axum::extract::DefaultBodyLimit::max(
                    2 * crate::invites::MAX_CODE_BYTES + 1024,
                )),
            )
            .route("/api/commands/models", post(model_command))
            .route(
                "/api/commands/model-bootstrap-policy",
                post(model_bootstrap_policy).layer(axum::extract::DefaultBodyLimit::max(8192)),
            )
            .route(
                "/api/commands/repair-setup-policy",
                post(package_policy).layer(axum::extract::DefaultBodyLimit::max(16384)),
            )
            .route(
                "/api/commands/python",
                post(python_policy).layer(axum::extract::DefaultBodyLimit::max(8192)),
            )
            .route(
                "/api/commands/listening",
                post(listening_command).layer(axum::extract::DefaultBodyLimit::max(4096)),
            )
            .route(
                "/api/commands/workload-sources",
                post(workload_sources).layer(axum::extract::DefaultBodyLimit::max(4096)),
            )
            .route(
                "/api/commands/camera-workload-sources",
                post(camera_workload_sources).layer(axum::extract::DefaultBodyLimit::max(4096)),
            )
            .route(
                "/api/commands/vision-workload-sources",
                post(vision_workload_sources).layer(axum::extract::DefaultBodyLimit::max(4096)),
            )
            .route(
                "/api/commands/camera-setup",
                post(camera_setup).layer(axum::extract::DefaultBodyLimit::max(8192)),
            )
            .route(
                "/api/commands/camera-check",
                post(camera_check).layer(axum::extract::DefaultBodyLimit::max(4096)),
            )
            .route(
                "/api/commands/workload-policy",
                post(workload_policy).layer(axum::extract::DefaultBodyLimit::max(4096)),
            )
            .route(
                "/api/commands/permissions",
                post(permission_command).layer(axum::extract::DefaultBodyLimit::max(4096)),
            )
            .route(
                "/api/commands/relay",
                post(relay_command).layer(axum::extract::DefaultBodyLimit::max(8192)),
            )
            .route("/api/commands/model-lifecycle", post(model_lifecycle))
            .route(
                "/api/commands/model-lifecycle-policy",
                post(model_lifecycle_policy),
            )
            .route(
                "/api/commands/model-downloads",
                post(model_download_command),
            )
            .route("/api/commands/jobs", post(job_command))
            .route("/api/commands/grants/receipt", post(grant_receipt))
            .route("/api/commands/grants/result", post(grant_result))
            .route("/api/commands/requests/preview", post(request_preview))
            .route("/api/commands/requests/review", post(request_review))
            .route("/api/commands/requests/open", post(request_open))
            .route("/api/commands/requests/input", post(request_input))
            .route("/api/commands/requests/respond", post(request_response))
            .route(
                "/api/commands/requests/workflow",
                post(request_input_policy),
            )
            .route(
                "/api/commands/requests/open-proposal",
                post(request_open_proposal),
            )
            .route("/api/commands/requests/drafts", post(request_draft_command))
            .route("/api/commands/requests/resolve", post(request_resolution))
            .route("/api/commands/requests/prepare", post(request_preparation))
            .route("/api/commands/requests/submit", post(request_submission))
            .route("/api/commands/principals", get(principal_keys))
            .route("/api/commands/principals/enroll", post(principal_enroll))
            .route("/api/commands/principals/request", post(principal_request))
            .route(
                "/api/commands/requests/save-input",
                post(request_save_input).layer(axum::extract::DefaultBodyLimit::max(128 * 1024)),
            )
            .route(
                "/api/commands/requests/interpret-saved",
                post(request_interpret_saved)
                    .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
            )
            .route(
                "/api/commands/requests/interpreter",
                post(request_network_interpreter).layer(axum::extract::DefaultBodyLimit::max(8192)),
            )
            .route(
                "/api/commands/requests/interpreter-recovery",
                post(request_interpreter_recovery)
                    .layer(axum::extract::DefaultBodyLimit::max(8192)),
            )
            .route(
                "/api/commands/requests/microphone",
                post(microphone_submission).layer(axum::extract::DefaultBodyLimit::max(65536)),
            )
            .route(
                "/api/commands/requests/camera",
                post(camera_submission).layer(axum::extract::DefaultBodyLimit::max(65536)),
            )
            .route(
                "/api/commands/requests/audio",
                post(audio_submission).layer(axum::extract::DefaultBodyLimit::max(65536)),
            )
            .route("/api/commands/requests/planning", post(request_planning))
            .route("/api/commands/automations", post(automation_command))
            .route(
                "/api/commands/requests/abandon",
                post(request_abandon_command),
            )
            .route(
                "/api/commands/requests/receipt",
                post(request_receipt_command),
            )
            .route("/api/commands/requests/result", post(request_result))
            .route(
                "/api/commands/requests/stored-result",
                post(request_stored_result),
            )
            .route(
                "/api/commands/requests/stop-receipt",
                post(request_stop_receipt).layer(axum::extract::DefaultBodyLimit::max(8192)),
            )
            .route(
                "/api/commands/requests/recover-result",
                post(request_recovery),
            )
            .route(
                "/api/commands/requests/execute",
                post(request_execute_command),
            )
            .route(
                "/api/commands/requests/review-proposal",
                post(request_review_proposal),
            )
            .route("/api/commands/restart", post(restart_command))
            .route("/api/config", get(config_get).put(config_save))
            .route("/api/startup", get(startup_get).put(startup_set))
            .route("/api/restart", post(restart))
            .route("/api/session-ends", post(session_ends))
            .route("/api/chat", post(chat))
            .route("/api/jobs", get(jobs_list).post(jobs_create))
            .route("/api/log", get(network_log))
            .route("/api/jobs/{id}", get(jobs_get).delete(jobs_remove))
            .route("/api/jobs/{id}/{action}", post(jobs_control))
            .route("/api/config/restore", post(restore))
            .route("/api/config/reset", post(reset))
            .route("/api/network/local", post(pair_local))
            .route("/api/network/pause", post(pause_connection))
            .route(
                crate::shared_address::MAKE_ROOM,
                post(crate::shared_address::make_room),
            )
            .route("/api/models", get(models))
            .route("/api/models/install", post(model_install))
            .route("/api/models/custom", post(model_custom_add))
            .route("/api/models/custom/forget", post(model_custom_forget))
            .route("/api/models/inspect", post(model_inspect))
            .route("/api/models/cancel", post(model_cancel))
            .route("/api/proposal", get(proposal).delete(proposal_discard))
            .route("/api/update/check", post(update_check))
            .route("/api/update/apply", post(update_apply))
            .layer(axum::middleware::from_fn(crate::setup::local_ui_guard))
            .with_state(self.clone());
        let shared = shares.then(|| tokio::spawn(crate::shared_address::serve(app.clone())));
        let app = app.layer(Extension(OwnPort(actual_port)));
        info!(host, port = actual_port, "eefn command API listening");
        Ok(ApiServer {
            ui_enabled,
            shared,
            task: tokio::spawn(async move {
                if let Err(error) = axum::serve(
                    listener,
                    app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
                )
                .await
                {
                    warn!(%error, "eefn command API stopped");
                }
            }),
        })
    }
}

// Notifications for this PC's screen (docs/NOTIFICATIONS.md). The local API
// is loopback only, so every caller here is the owner on this PC.
fn notify(
    state: &Arc<NodeService>,
    action: crate::notifications::Action,
) -> Result<Json<Value>, ApiError> {
    let report = crate::notifications::execute(
        &state.config_path,
        &action,
        "local",
        crate::modules::Origin::Local,
    )?;
    // An answer to the coordinator's notice goes back to it.
    if matches!(action, crate::notifications::Action::Respond { .. }) {
        if let Some(answer) = crate::notifications::Answer::from_report(&report) {
            let state = state.clone();
            tokio::spawn(async move {
                let payload = serde_json::to_value(&answer).unwrap_or_default();
                if let Err(error) = state.submissions.request("notices.answer", payload).await {
                    tracing::info!(%error, "the notice answer did not reach eef");
                }
            });
        }
    }
    Ok(Json(report))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoticeRequest {
    title: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    needs_response: bool,
    #[serde(default)]
    remind_every_s: Option<u64>,
    #[serde(default)]
    max_reminders: Option<u32>,
    #[serde(default)]
    sound: Option<crate::notifications::Sound>,
    #[serde(default)]
    media: Option<std::path::PathBuf>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoticeReply {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    choice: Option<String>,
}
async fn notifications_list(
    State(state): State<Arc<NodeService>>,
) -> Result<Json<Value>, ApiError> {
    notify(&state, crate::notifications::Action::List {})
}
async fn notifications_send(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<NoticeRequest>,
) -> Result<Json<Value>, ApiError> {
    notify(
        &state,
        crate::notifications::Action::Send {
            title: request.title,
            body: request.body,
            needs_response: request.needs_response,
            remind_every: request.remind_every_s,
            max_reminders: request.max_reminders,
            sound: request.sound,
            media: request.media,
        },
    )
}
async fn notifications_show(
    State(state): State<Arc<NodeService>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    notify(&state, crate::notifications::Action::Show { id })
}
/// Take in a file to send in chat. The body is the file; its size is known
/// before the first byte.
async fn chat_file(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> Result<Json<Value>, ApiError> {
    let mut body = body.into_data_stream();
    let taken = take_chat_file(&state, peer, port, &headers, &mut body).await;
    if taken.is_err() {
        crate::chat::read_rest(&mut body).await;
    }
    Ok(Json(taken?))
}
async fn take_chat_file(
    state: &NodeService,
    peer: SocketAddr,
    port: u16,
    headers: &axum::http::HeaderMap,
    body: &mut axum::body::BodyDataStream,
) -> anyhow::Result<Value> {
    use futures_util::StreamExt;
    crate::chat::check_caller(peer, port)?;
    let bytes = headers
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok()?.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("the size of the file is missing"))?;
    let mut incoming = state.chat.upload(state, bytes)?;
    let idle = std::time::Duration::from_secs(60);
    while let Some(chunk) = tokio::time::timeout(idle, body.next())
        .await
        .map_err(|_| anyhow::anyhow!("the file stopped arriving"))?
    {
        let chunk = chunk.map_err(|_| anyhow::anyhow!("the file did not arrive completely"))?;
        incoming.write(&chunk)?;
    }
    state.chat.uploaded(state, incoming)
}
/// What modules here show (crate::module_views), for this Windows account only.
async fn module_views(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    Json(command): Json<crate::module_views::Command>,
) -> Result<Json<Value>, ApiError> {
    crate::chat::check_caller(peer, port)?;
    Ok(Json(state.views.execute(command).await?))
}
/// The main coordinator's setup, for a backup on this PC (crate::backup_setup).
async fn backup_setup(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    Json(command): Json<crate::backup_setup::Command>,
) -> Result<Json<Value>, ApiError> {
    crate::chat::check_caller(peer, port)?;
    Ok(Json(crate::backup_setup::ask(&state, &command).await?))
}
/// Node chat on this PC (crate::chat), for this Windows account only.
async fn chat_command(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    Json(command): Json<crate::chat::Command>,
) -> Result<Response, ApiError> {
    crate::chat::check_caller(peer, port)?;
    match state.chat.execute(&state, command).await {
        Ok(value) => Ok(Json(value).into_response()),
        Err(error) => match error.downcast_ref::<crate::chat::Refused>() {
            Some(refused) => Ok((
                StatusCode::CONFLICT,
                Json(json!({"success":false,"code":refused.code,"error":refused.text})),
            )
                .into_response()),
            None => Err(error.into()),
        },
    }
}
async fn notifications_respond(
    State(state): State<Arc<NodeService>>,
    Path(id): Path<String>,
    Json(reply): Json<NoticeReply>,
) -> Result<Json<Value>, ApiError> {
    // Answering the notice of a remote request answers the request.
    let accept = match reply.choice.as_deref() {
        Some("accept") => Some(true),
        Some("decline") => Some(false),
        _ => None,
    };
    if let Some(accept) = accept {
        if crate::remote_requests::is_request_notice(
            &state.config_path,
            &id,
            crate::notifications::now_ms(),
        ) {
            return Ok(Json(state.answer_remote(&id, accept).await?));
        }
    }
    notify(
        &state,
        crate::notifications::Action::Respond {
            id,
            text: reply.text,
            choice: reply.choice,
        },
    )
}
/// The renderer on this PC asks for the notices to show now.
/// The body may name the renderer asking (`{"renderer":"<module id>"}`);
/// without one it is the built-in tray overlay.
async fn notifications_deliver(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Asking {
        renderer: String,
    }
    let renderer = if body.iter().all(u8::is_ascii_whitespace) {
        crate::notifications::BUILT_IN_RENDERER.to_owned()
    } else {
        serde_json::from_slice::<Asking>(&body)
            .map_err(|error| anyhow::anyhow!("invalid delivery request: {error}"))?
            .renderer
    };
    let now = crate::notifications::now_ms();
    let mut delivery = crate::notifications::deliver_while(
        &state.config_path,
        now,
        crate::notifications::local_now(),
        &renderer,
        crate::local_activity::busy_now(now),
    )?;
    // Only eef's own overlay, on this account, gets chat text.
    if renderer == crate::notifications::BUILT_IN_RENDERER
        && crate::chat::check_caller(peer, port).is_ok()
    {
        state.chat.fill(&state, &mut delivery);
    }
    Ok(Json(delivery))
}
/// The renderer finished showing a notice.
async fn notifications_shown(
    State(state): State<Arc<NodeService>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state.chat.notice_shown(&id);
    Ok(Json(crate::notifications::shown(
        &state.config_path,
        &id,
        crate::notifications::now_ms(),
    )?))
}
async fn notification_settings(
    State(state): State<Arc<NodeService>>,
) -> Result<Json<Value>, ApiError> {
    notify(
        &state,
        crate::notifications::Action::Settings {
            command: crate::notifications::SettingsAction::Show {},
        },
    )
}
async fn notification_settings_set(
    State(state): State<Arc<NodeService>>,
    Json(command): Json<crate::notifications::SettingsAction>,
) -> Result<Json<Value>, ApiError> {
    notify(&state, crate::notifications::Action::Settings { command })
}
/// `eefn busy` while this eef node runs: the person at this PC can always
/// see and clear an override.
async fn busy_command(
    State(state): State<Arc<NodeService>>,
    Json(command): Json<crate::local_activity::Command>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(crate::local_activity::execute(
        &state.config_path,
        &command,
        crate::local_activity::Origin::Local,
    )?))
}
/// `eefn remote` while this eef node runs (crate::remote_requests).
/// `eefn modules` for the person at this PC (the local app): list, enable,
/// disable, suggest a llama.cpp build, and get one from an added index.
async fn modules_command(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    Json(action): Json<crate::modules::Action>,
) -> Result<Json<Value>, ApiError> {
    if action.gives_full_access() {
        by_the_person_here(peer, port, "full access is given")?;
    }
    if let crate::modules::Action::Get {
        id,
        version,
        full_access,
    } = &action
    {
        return Ok(Json(
            crate::module_index::get(
                &state.config_path,
                id,
                version.as_deref(),
                full_access.as_deref(),
            )
            .await?,
        ));
    }
    if let crate::modules::Action::Update { ids } = &action {
        return Ok(Json(
            crate::module_index::update(&state.config_path, ids).await?,
        ));
    }
    let config = state.config_path.clone();
    let hides = match &action {
        crate::modules::Action::Permit { module, what, off } => {
            (*off && what == crate::module_uses::OVERLAY).then(|| module.clone())
        }
        _ => None,
    };
    let report = tokio::task::spawn_blocking(move || {
        crate::modules::execute(&config, &action, crate::modules::Origin::Local)
    })
    .await
    .map_err(anyhow::Error::from)??;
    if let Some(module) = hides {
        state.overlays.gone(&module);
    }
    Ok(Json(report))
}

/// What is over the screen (docs/OVERLAYS.md), for this account only.
async fn overlay_command(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    Json(action): Json<crate::overlays::Action>,
) -> Result<Json<Value>, ApiError> {
    crate::chat::check_caller(peer, port)?;
    let by = crate::overlays::By::Person;
    state.overlays.only(|module| {
        crate::module_uses::given(&state.config_path, module).contains(crate::module_uses::OVERLAY)
    });
    Ok(Json(state.overlays.execute(by, action).await?))
}

/// Coordinators on the local network that turned discovery on
/// (docs/LAN-DISCOVERY.md). Finding one grants nothing.
async fn discover_coordinators() -> Result<Json<Value>, ApiError> {
    let found = crate::lan_discovery::discover(std::time::Duration::from_millis(1500)).await?;
    Ok(Json(serde_json::json!({"schema_version":1,"found":found})))
}

async fn bypass_settings(State(state): State<Arc<NodeService>>) -> Json<Value> {
    Json(state.bypass_report())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BypassBody {
    enabled: bool,
}
/// Only a program of the same Windows account, and never this eef node
/// itself: a web request made for another PC must not get here.
fn by_the_person_here(peer: SocketAddr, port: u16, what: &str) -> anyhow::Result<()> {
    let caller = crate::local_peer::connected(peer, port)
        .ok_or_else(|| anyhow::anyhow!("could not check which program is asking"))?;
    anyhow::ensure!(
        caller.same_user && (!caller.this_process || cfg!(test)),
        "{what} only by the Windows account this eef node runs as, at this PC"
    );
    Ok(())
}
/// Turning it off is never refused.
async fn bypass_settings_set(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    Json(body): Json<BypassBody>,
) -> Result<Json<Value>, ApiError> {
    if body.enabled {
        by_the_person_here(peer, port, "bypass is turned on")?;
    }
    Ok(Json(state.set_bypass(body.enabled)?))
}

async fn memory(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    Json(action): Json<crate::memory_backup::Action>,
) -> Result<Json<Value>, ApiError> {
    by_the_person_here(peer, port, "a memory is saved or put back")?;
    let config = state.config_path.clone();
    let now = crate::notifications::now_ms();
    let done =
        tokio::task::spawn_blocking(move || crate::memory_backup::run(&config, &action, now));
    Ok(Json(done.await.map_err(anyhow::Error::from)??))
}
async fn lending(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    Json(action): Json<crate::model_lending::Action>,
) -> Result<Json<Value>, ApiError> {
    by_the_person_here(peer, port, "who may ask the model is changed")?;
    let done = crate::model_lending::act(&state.config_path, &state.node_id, &action);
    let mut done = done.await?;
    // Who there is to choose from, by name. The choice itself is made here, so
    // it is shown without them when the coordinator cannot say it now.
    let nodes = state
        .submissions
        .request(crate::module_link::NODES, json!({}));
    if let Ok(Ok(status)) = tokio::time::timeout(std::time::Duration::from_secs(3), nodes).await {
        let nodes = status["nodes"].as_array().into_iter().flatten();
        let nodes = nodes.filter(|node| node["node"] != json!(state.node_id));
        done["nodes"] = nodes
            .map(|node| json!({"node": node["node"], "name": node["name"]}))
            .collect();
    }
    Ok(Json(done))
}
async fn devices(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    let engine = state.model_engine();
    Ok(Json(
        crate::media_devices::report(&state.config_path, engine.as_deref()).await?,
    ))
}
async fn devices_set(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    Json(action): Json<crate::media_devices::Action>,
) -> Result<Json<Value>, ApiError> {
    by_the_person_here(peer, port, "the camera and microphone are chosen")?;
    let engine = state.model_engine();
    Ok(Json(
        crate::media_devices::act(&state.config_path, engine.as_deref(), &action).await?,
    ))
}
async fn private_folders(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(crate::private_folders::report(&state.config_path)?))
}
async fn private_folders_set(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    Json(action): Json<crate::private_folders::Action>,
) -> Result<Json<Value>, ApiError> {
    by_the_person_here(peer, port, "private folders are changed")?;
    let now = crate::notifications::now_ms();
    crate::private_folders::change(&state.config_path, &action, now)?;
    Ok(Json(crate::private_folders::report(&state.config_path)?))
}

async fn dev_mode_settings(State(state): State<Arc<NodeService>>) -> Json<Value> {
    Json(state.dev_mode_report())
}
/// Like the bypass: turned on only by the person at this PC, and turning it
/// off is never refused.
async fn dev_mode_settings_set(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    Json(body): Json<BypassBody>,
) -> Result<Json<Value>, ApiError> {
    if body.enabled {
        by_the_person_here(peer, port, "dev mode is turned on")?;
    }
    Ok(Json(state.set_dev_mode(body.enabled)?))
}

async fn remote_command(
    State(state): State<Arc<NodeService>>,
    Json(action): Json<crate::remote_requests::Action>,
) -> Result<Json<Value>, ApiError> {
    use crate::remote_requests::Action;
    Ok(Json(match action {
        Action::Show {} => state.remote_settings()?,
        Action::Mode { mode } => state.set_remote_mode(mode)?,
        Action::Disruptive { mode } => state.set_disruptive_mode(mode)?,
        Action::EndInput {} => {
            let ended = crate::disruptive::end_input_session(&state.config_path)?;
            let mut report = state.remote_settings()?;
            report["ended"] = json!(ended);
            report
        }
        Action::Accept { id } => state.answer_remote(&id, true).await?,
        Action::Decline { id } => state.answer_remote(&id, false).await?,
    }))
}
async fn remote_settings(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.remote_settings()?))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoteModeBody {
    #[serde(default)]
    mode: Option<crate::remote_requests::Mode>,
    #[serde(default)]
    disruptive: Option<crate::remote_requests::Mode>,
}
async fn remote_settings_set(
    State(state): State<Arc<NodeService>>,
    Json(body): Json<RemoteModeBody>,
) -> Result<Json<Value>, ApiError> {
    let mut report = state.remote_settings()?;
    if let Some(mode) = body.mode {
        report = state.set_remote_mode(mode)?;
    }
    if let Some(mode) = body.disruptive {
        report = state.set_disruptive_mode(mode)?;
    }
    Ok(Json(report))
}
async fn remote_request_answer(
    State(state): State<Arc<NodeService>>,
    Path((id, answer)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let accept = match answer.as_str() {
        "accept" => true,
        "decline" => false,
        _ => return Err(anyhow::anyhow!("answer with accept or decline").into()),
    };
    Ok(Json(state.answer_remote(&id, accept).await?))
}
/// `eefn notify` while this eef node runs.
async fn notifications_command(
    State(state): State<Arc<NodeService>>,
    Json(action): Json<crate::notifications::Action>,
) -> Result<Json<Value>, ApiError> {
    notify(&state, action)
}

async fn status(State(state): State<Arc<NodeService>>) -> Json<Value> {
    Json(state.status())
}

async fn setup_check(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::setup_check::CheckRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.setup_check_async(request).await?))
}
async fn prepare_model_verification(
    State(state): State<Arc<NodeService>>,
    Json(definition): Json<crate::model_verification::Definition>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        state.prepare_model_verification(definition, false).await?,
    ))
}
async fn local_setup_plan(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::setup_check::CheckRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.local_setup_plan(request).await?))
}
async fn local_enroll(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::local_enrollment::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.enroll_local(request).await?))
}

async fn restart_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::local_commands::RestartRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.request_restart(request)?))
}

async fn model_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::model_selection::ModelCommandRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.dispatch_model_command(request, false).await?))
}

async fn audio_submission(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::audio_submission::AudioRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.audio_request(request).await?))
}
async fn microphone_submission(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::microphone_submission::MicrophoneRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.microphone_request(request).await?))
}
async fn camera_submission(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::camera_submission::CameraRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.camera_request(request).await?))
}
async fn permission_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::permission_commands::PermissionRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.permission_command(request, false)?))
}
async fn python_policy(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::python_policy::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.python_policy(request, false)?))
}
async fn listening_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::listening::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.listening_command(request, false)?))
}
async fn workload_sources(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::workload_sources::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.workload_sources(request)?))
}
async fn camera_workload_sources(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::camera_sources::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.camera_workload_sources(request)?))
}
async fn vision_workload_sources(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::vision_sources::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.vision_workload_sources(request)?))
}
async fn workload_policy(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::workload_policy::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.workload_policy_command(request, false)?))
}

async fn model_bootstrap_policy(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::model_bootstrap::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.model_bootstrap_policy(request, false)?))
}
async fn package_policy(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::package_setup::policy::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.repair_setup_policy(request, false).await?))
}
async fn relay_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::relay_setup::RelayRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.relay_command(request, false)?))
}
async fn camera_setup(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::camera_setup::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.camera_setup(request, false)?))
}
async fn camera_check(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::camera_check::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.camera_check(request, false).await?))
}
async fn model_lifecycle(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::model_lifecycle::LifecycleRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.model_lifecycle_command(request, false).await?))
}
async fn model_lifecycle_policy(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::model_lifecycle_policy::PolicyRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        state.model_lifecycle_policy_command(request, false, false)?,
    ))
}

async fn model_download_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::model_downloads::DownloadRequest>,
) -> Json<Value> {
    Json(state.download_command(request).await)
}

async fn job_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::job_commands::JobRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.job_command(request).await?))
}

async fn network_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::network::CommandRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.execute_network_command(request).await?))
}

async fn connection_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::connection_commands::ConnectionRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.connection_command(request)?))
}

async fn join(
    State(state): State<Arc<NodeService>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(OwnPort(port)): Extension<OwnPort>,
    Json(command): Json<crate::invites::JoinCommand>,
) -> Result<Json<Value>, ApiError> {
    if command.ask_model {
        by_the_person_here(peer, port, "whose model to ask is chosen")?;
    }
    Ok(Json(state.join_command(command).await?))
}

async fn credential_pair(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::credential_pairing::PairRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.pair_credential_command(request)?))
}

async fn diagnostics(State(state): State<Arc<NodeService>>) -> Json<Value> {
    Json(state.diagnostics())
}
async fn grant_receipt(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::grants::ReceiptRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.grant_receipt(request)?))
}
async fn grant_result(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::grants::ReceiptRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.grant_result(request)?))
}
async fn request_stop_receipt(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_stop_receipt::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.request_stop_receipt(request).await?))
}
async fn request_result(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_result::ResultRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.request_result(request).await?))
}
async fn request_stored_result(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_stored_result::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.request_stored_result(request).await?))
}
async fn request_recovery(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_recovery::RecoverRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.recover_request_command(request).await?))
}

async fn config_get(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.configuration()?))
}

async fn config_save(
    State(state): State<Arc<NodeService>>,
    Json(value): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.save_configuration(
        value.get("config").unwrap_or(&value).clone(),
    )?))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LogQuery {
    before: Option<u64>,
    limit: Option<u32>,
}
/// The network's log, when this PC's role may read it (docs/LOGS.md).
async fn network_log(
    State(state): State<Arc<NodeService>>,
    Query(query): Query<LogQuery>,
) -> Result<Json<Value>, ApiError> {
    let payload = json!({"before": query.before, "limit": query.limit});
    let kind = crate::submission::LOG;
    Ok(Json(state.submissions.request(kind, payload).await?))
}

async fn jobs_list(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        state.submissions.request("jobs.list", json!({})).await?,
    ))
}
async fn jobs_create(
    State(state): State<Arc<NodeService>>,
    Json(value): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.submissions.request("jobs.create", value).await?))
}
async fn jobs_get(
    State(state): State<Arc<NodeService>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        state
            .submissions
            .request("jobs.get", json!({"id":id}))
            .await?,
    ))
}
async fn jobs_remove(
    State(state): State<Arc<NodeService>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        state
            .submissions
            .request("jobs.remove", json!({"id":id}))
            .await?,
    ))
}
async fn jobs_control(
    State(state): State<Arc<NodeService>>,
    Path((id, action)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    if !matches!(action.as_str(), "pause" | "resume" | "stop") {
        return Err(anyhow::anyhow!("Unknown job control").into());
    }
    Ok(Json(
        state
            .submissions
            .request(&format!("jobs.{action}"), json!({"id":id}))
            .await?,
    ))
}

async fn request_preview(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_preview::PreviewRequest>,
) -> Json<Value> {
    Json(state.preview_request(request).await)
}

async fn automation_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::automation::AutomationRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.automation_request(request).await?))
}

async fn request_review(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_preview::PreviewRequest>,
) -> Json<Value> {
    Json(state.review_request(request).await)
}

async fn request_review_proposal(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_preview::ProposalReviewRequest>,
) -> Json<Value> {
    Json(state.review_supplied_proposal(request).await)
}
async fn request_open(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_preview::PreviewRequest>,
) -> Json<Value> {
    Json(state.open_request(request).await)
}
async fn request_input(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_preview::PreviewRequest>,
) -> Json<Value> {
    Json(state.input_request(request).await)
}
async fn request_response(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_response::RespondRequest>,
) -> Json<Value> {
    Json(state.respond_request(request).await)
}
async fn request_input_policy(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_input::PolicyRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.input_policy_command(request)?))
}
async fn request_open_proposal(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_preview::ProposalReviewRequest>,
) -> Json<Value> {
    Json(state.open_supplied_proposal(request).await)
}
async fn request_draft_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_drafts::DraftRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.draft_command(request).await?))
}
async fn request_resolution(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_resolution::ResolveRequest>,
) -> Json<Value> {
    Json(state.resolve_request(request).await)
}
async fn request_preparation(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_preparation::PrepareRequest>,
) -> Json<Value> {
    Json(state.prepare_request(request).await)
}
async fn request_submission(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_submission::ConcreteRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.concrete_request(request).await?))
}
async fn principal_keys(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.principal_keys()?))
}
async fn principal_enroll(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::principal::EnrollRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.principal_enroll(request).await?))
}
async fn principal_request(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::principal::SignedRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.principal_request(request).await?))
}
async fn request_save_input(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_intent::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.save_input(request).await?))
}
async fn request_interpret_saved(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_interpretation::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.interpret_saved_input(request).await?))
}
async fn request_network_interpreter(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::interpreter_command::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.interpreter_command(request).await?))
}
async fn request_interpreter_recovery(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::interpreter_recovery_command::Request>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.interpreter_recovery_command(request).await?))
}
async fn request_planning(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_planning::PlanningRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.planning_request(request).await?))
}
async fn request_abandon_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_abandon::AbandonRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.abandon_request_command(request).await?))
}
async fn request_receipt_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_receipt::ReceiptRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.request_receipt(request).await?))
}
async fn request_execute_command(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<crate::request_execution::ExecuteRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.execute_command(request).await?))
}

async fn chat(
    State(state): State<Arc<NodeService>>,
    Json(value): Json<ChatInput>,
) -> Result<Json<Value>, ApiError> {
    // Compatibility adapter only: same runtime-owned input service as CLI.
    // Never send raw messages or silently fall back to keyword execution.
    let receipt = value
        .request_id
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let is_answer = value.response_to.is_some();
    let mut report = if let Some(target) = value.response_to {
        state
            .respond_request(crate::request_response::RespondRequest {
                schema_version: 1,
                expected_node_id: state.node_id.clone(),
                inference_timeout_seconds: None,
                command: crate::request_response::RespondCommand {
                    id: target.id,
                    expected_revision: target.expected_revision,
                    text: value.message,
                    operation_id: receipt,
                },
            })
            .await
    } else {
        state
            .input_request(crate::request_preview::PreviewRequest {
                schema_version: 1,
                expected_node_id: state.node_id.clone(),
                request_id: receipt,
                text: value.message,
                inference_timeout_seconds: None,
            })
            .await
    };
    // Human-readable compatibility output, not fabricated model output or a
    // browser-owned execution decision. The complete receipt remains present.
    report["reply"] = json!(if is_answer {
        crate::request_response::reply(&report)
    } else {
        crate::request_input::input_reply(&report)
    });
    Ok(Json(report))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatInput {
    message: String,
    request_id: Option<String>,
    response_to: Option<ResponseTarget>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ResponseTarget {
    id: String,
    expected_revision: u64,
}

async fn pause_connection(
    State(state): State<Arc<NodeService>>,
    Json(value): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let paused = value["paused"]
        .as_bool()
        .context("paused must be true or false")?;
    Ok(Json(state.set_connection_paused(paused)?))
}

async fn session_ends(State(state): State<Arc<NodeService>>) -> Json<Value> {
    crate::leaving::session_ends(&state.submissions);
    Json(json!({"schema_version":1,"success":true}))
}

async fn restart(State(state): State<Arc<NodeService>>) -> Json<Value> {
    Json(state.queue_restart())
}
async fn restore(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.restore_configuration()?))
}
async fn reset(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.reset_configuration()?))
}
async fn pair_local(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.pair_with_local_coordinator()?))
}
async fn models(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(crate::model_manager::list(&state).await?))
}
async fn model_install(
    State(state): State<Arc<NodeService>>,
    Json(value): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    crate::model_manager::install(state, value).await?;
    Ok(Json(json!({"started":true})))
}
/// Add a GGUF by https URL with its pinned SHA-256 and size; downloads nothing.
async fn model_custom_add(
    State(state): State<Arc<NodeService>>,
    Json(value): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let config = state.read_config()?;
    Ok(Json(crate::custom_models::add(
        &state.config_path,
        &crate::model_manager::catalog(&config),
        value,
    )?))
}
async fn model_custom_forget(
    State(state): State<Arc<NodeService>>,
    Json(value): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let id = value["id"].as_str().unwrap_or_default();
    Ok(Json(crate::custom_models::forget(&state.config_path, id)?))
}
async fn model_inspect(
    State(state): State<Arc<NodeService>>,
    Json(value): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(crate::model_manager::inspect(&state, value).await?))
}
async fn model_cancel(
    State(state): State<Arc<NodeService>>,
    value: Option<Json<Value>>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        json!({"requested":crate::model_manager::cancel(&state, value.as_ref().and_then(|value|value.0["id"].as_str()))?}),
    ))
}
async fn proposal(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.configuration_proposal()?))
}
async fn proposal_discard(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.discard_configuration_proposal()?))
}
async fn update_check(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.check_update().await?))
}
async fn update_apply(State(state): State<Arc<NodeService>>) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.apply_update().await?))
}

async fn startup_get() -> Result<Json<Value>, ApiError> {
    Ok(Json(json!(crate::startup_status("eef Node")?)))
}

async fn startup_set(
    State(state): State<Arc<NodeService>>,
    Json(request): Json<StartupRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!(state.set_startup(request.enabled)?)))
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn browser_gate_never_disables_or_rebinds_command_services() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.json");
        let service = crate::NodeService::new(path.clone(), "stable".into());
        let api = service.start_api("127.0.0.1", 0, false).await.unwrap();
        let address =
            crate::local_commands::endpoint(&path, "stable", "127.0.0.1", 0, true).unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let base = format!("http://{address}");
        for enabled in [false, true, false] {
            api.set_ui_enabled(enabled);
            let expected = if enabled && cfg!(feature = "dashboard") {
                200
            } else {
                404
            };
            assert_eq!(
                client
                    .get(format!("{base}/"))
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .as_u16(),
                expected
            );
            let reply: serde_json::Value = client
                .get(format!("{base}/api/diagnostics"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(reply["node_id"], "stable");
            assert_eq!(
                crate::local_commands::endpoint(&path, "stable", "127.0.0.1", 0, true).unwrap(),
                address
            );
        }
        api.abort();
    }
}
