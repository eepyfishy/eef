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
        .route("/", get(root))
        .route("/app.js", get(ui_script))
        .route("/app.css", get(ui_style))
        .route("/advanced/legacy", get(legacy))
        .route("/app", get(open_dashboard))
        .route("/app/", get(open_dashboard))
        .route("/app/recovery", get(dashboards))
        .route("/app/{id}", get(module_root_redirect))
        .route("/app/{id}/", get(module_index))
        .route("/app/{id}/{*path}", get(module_file))
}
/// `/app/` opens the chosen dashboard, or the built-in page when none is set.
/// The default dashboard module, embedded with the browser assets.
pub(crate) const BUNDLED: crate::ui_modules::Bundle = &[
    (
        "module.json",
        include_str!("../../../modules/eef.dashboard/module.json"),
    ),
    (
        "index.html",
        include_str!("../../../modules/eef.dashboard/index.html"),
    ),
    (
        "app.js",
        include_str!("../../../modules/eef.dashboard/app.js"),
    ),
    (
        "app.css",
        include_str!("../../../modules/eef.dashboard/app.css"),
    ),
];
async fn open_dashboard(State(runtime): State<Arc<Runtime>>) -> Response {
    match crate::ui_modules::active(&runtime.ui_modules, BUNDLED) {
        Some(id) => axum::response::Redirect::temporary(&format!("/app/{id}/")).into_response(),
        None => dashboards(State(runtime)).await.into_response(),
    }
}
async fn dashboards(State(runtime): State<Arc<Runtime>>) -> impl IntoResponse {
    let page = crate::ui_modules::recovery_page(&crate::ui_modules::installed(
        &runtime.ui_modules,
        BUNDLED,
    ));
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
    if let Some((text, kind)) = crate::ui_modules::bundled_file(BUNDLED, id, path) {
        return (
            [
                (header::CONTENT_TYPE, kind),
                (
                    header::CONTENT_SECURITY_POLICY,
                    crate::ui_modules::CONTENT_SECURITY_POLICY,
                ),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            text,
        )
            .into_response();
    }
    if id == crate::ui_modules::DEFAULT {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(file) = crate::ui_modules::resolve(&runtime.ui_modules, id, path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(&file).await {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, crate::ui_modules::content_type(&file)),
                (
                    header::CONTENT_SECURITY_POLICY,
                    crate::ui_modules::CONTENT_SECURITY_POLICY,
                ),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}
async fn root() -> Html<&'static str> {
    Html(include_str!("../../../dashboard/app.html"))
}
async fn legacy() -> Html<&'static str> {
    Html(include_str!("../../../dashboard/index.html"))
}
async fn ui_script() -> impl IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/javascript; charset=utf-8",
        )],
        include_str!("../../../dashboard/app.js"),
    )
}
async fn ui_style() -> impl IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../../../dashboard/app.css"),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_embedded_default_dashboard_is_a_valid_module() {
        use crate::ui_modules::{DEFAULT, bundled_file, installed};
        let empty = tempfile::tempdir().unwrap();
        let listed = installed(empty.path(), super::BUNDLED);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, DEFAULT);
        for file in ["", "index.html", "app.js", "app.css"] {
            assert!(
                bundled_file(super::BUNDLED, DEFAULT, file).is_some(),
                "{file}"
            );
        }
    }
}
