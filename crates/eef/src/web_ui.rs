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
/// The chosen dashboard. One of eef's own is shown here directly, so the
/// address stays `/`. Another may load things beside its page, so it is
/// opened in its own folder.
async fn open_root(State(runtime): State<Arc<Runtime>>) -> Response {
    let Some(id) =
        crate::ui_modules::active(&runtime.ui_modules).filter(|id| id.starts_with("eef."))
    else {
        return axum::response::Redirect::temporary("/app/").into_response();
    };
    let (parts, body) = serve_module(&runtime, &id, "").await.into_parts();
    if parts.status != StatusCode::OK {
        return axum::response::Redirect::temporary("/app/").into_response();
    }
    match axum::body::to_bytes(body, 1024 * 1024).await {
        Ok(page) => {
            let page = from_root(&String::from_utf8_lossy(&page), &id);
            let mut parts = parts;
            parts.headers.remove(header::CONTENT_LENGTH);
            Response::from_parts(parts, page.into())
        }
        Err(_) => axum::response::Redirect::temporary("/app/").into_response(),
    }
}
/// The page with the files beside it named by their whole address.
fn from_root(page: &str, id: &str) -> String {
    let mut out = page.to_owned();
    for name in [" src=\"", " href=\""] {
        let mut parts = out.split(name);
        let mut next = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            next.push_str(name);
            let link = part.split('"').next().unwrap_or_default();
            // Not a place on the page, a whole address or another scheme.
            if !link.is_empty() && !link.starts_with(['#', '/', '?']) && !link.contains(':') {
                next.push_str(&format!("/app/{id}/"));
            }
            next.push_str(part);
        }
        out = next;
    }
    out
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

#[cfg(test)]
mod tests {
    #[test]
    fn a_page_shown_at_the_root_still_finds_its_files() {
        let page = include_str!("../../../modules/eef.workbench/index.html");
        let shown = super::from_root(page, "eef.workbench");
        for file in ["app.js", "app.css", "icon.svg"] {
            assert!(shown.contains(&format!("=\"/app/eef.workbench/{file}\"")));
            assert!(!shown.contains(&format!("=\"{file}\"")));
        }
        assert!(shown.contains("href=\"#home\""), "links on the page stay");
        let other = r#"<a href="/x"> <a href="https://e.org/"> <img src="data:,">"#;
        assert_eq!(super::from_root(other, "eef.workbench"), other);
    }
}
