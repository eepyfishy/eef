//! Optional browser routes; no coordinator operations live here.
use crate::Runtime;
use axum::{
    Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use std::sync::Arc;
pub(crate) fn router() -> Router<Arc<Runtime>> {
    Router::new()
        // / opens the chosen dashboard. The 0.4 pages are gone; the
        // dashboard module covers devices, configuration and settings.
        .route("/", get(open_root))
        .route("/app", get(open_dashboard))
        .route("/app/", get(open_dashboard))
        .route("/app/recovery", get(dashboards))
        .route("/app/{id}", get(module_root_redirect))
        .route("/app/{id}/", get(module_index))
        .route("/app/{id}/{*path}", get(module_file))
}
async fn open_root() -> Response {
    axum::response::Redirect::temporary("/app/").into_response()
}
/// `/app/` opens the chosen dashboard, or the built-in page when none is set.
async fn open_dashboard(State(runtime): State<Arc<Runtime>>) -> Response {
    match crate::ui_modules::active(&runtime.ui_modules) {
        Some(id) => axum::response::Redirect::temporary(&format!("/app/{id}/")).into_response(),
        None => dashboards(State(runtime)).await.into_response(),
    }
}
async fn dashboards(State(runtime): State<Arc<Runtime>>) -> impl IntoResponse {
    let page = crate::ui_modules::recovery_page(&crate::ui_modules::installed(&runtime.ui_modules));
    (
        [(
            header::CONTENT_SECURITY_POLICY,
            crate::ui_modules::CONTENT_SECURITY_POLICY,
        )],
        Html(page),
    )
}
async fn module_root_redirect(Path(id): Path<String>) -> Response {
    if id.is_empty()
        || id.len() > 64
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-'))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    axum::response::Redirect::permanent(&format!("/app/{id}/")).into_response()
}
async fn module_index(State(runtime): State<Arc<Runtime>>, Path(id): Path<String>) -> Response {
    serve_module(&runtime, &id, "").await
}
async fn module_file(
    State(runtime): State<Arc<Runtime>>,
    Path((id, path)): Path<(String, String)>,
) -> Response {
    serve_module(&runtime, &id, &path).await
}
async fn serve_module(runtime: &Runtime, id: &str, path: &str) -> Response {
    let Some(file) = crate::ui_modules::resolve(&runtime.ui_modules, id, path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    use crate::ui_modules::{
        CONTENT_SECURITY_POLICY, PAGE_MODULE_PERMISSIONS, PAGE_MODULE_POLICY, sandboxed,
    };
    // The chosen dashboard's files are for this origin only. Other modules
    // run sandboxed; their own frames load these files cross-origin, which
    // the local guard checks (crate::api::module_file_loads).
    let (policy, permissions, resources) = if sandboxed(&runtime.ui_modules, id) {
        (PAGE_MODULE_POLICY, PAGE_MODULE_PERMISSIONS, "cross-origin")
    } else {
        (CONTENT_SECURITY_POLICY, "", "same-origin")
    };
    match tokio::fs::read(&file).await {
        Ok(bytes) => {
            let mut response = (
                [
                    (header::CONTENT_TYPE, crate::ui_modules::content_type(&file)),
                    (header::CONTENT_SECURITY_POLICY, policy),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                bytes,
            )
                .into_response();
            let headers = response.headers_mut();
            headers.insert(
                "cross-origin-resource-policy",
                header::HeaderValue::from_static(resources),
            );
            if !permissions.is_empty() {
                headers.insert(
                    "permissions-policy",
                    header::HeaderValue::from_static(permissions),
                );
            }
            response
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}
