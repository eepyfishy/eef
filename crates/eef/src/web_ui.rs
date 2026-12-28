//! Optional browser routes; no coordinator operations live here.
use crate::Runtime;
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Router,
    extract::{ConnectInfo, Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{any, get},
};
use eefn::local_peer::OwnPort;
use std::net::SocketAddr;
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
        .route(
            "/this-node",
            get(|| async { axum::response::Redirect::permanent("/this-node/") }),
        )
        .route(
            "/main",
            get(|| async { axum::response::Redirect::permanent("/main/") }),
        )
        // The pages of the main coordinator, only to look at.
        .route("/main/", get(open_root))
        .route("/main/api/{*path}", get(the_main))
        .route("/this-node/", any(this_node))
        .route("/this-node/{*path}", any(this_node))
}
/// What the pages of this PC's own eef node send and get, kept as it is.
const TO_NODE: [header::HeaderName; 3] =
    [header::CONTENT_TYPE, header::CONTENT_LENGTH, header::ACCEPT];
const FROM_NODE: [header::HeaderName; 6] = [
    header::CONTENT_TYPE,
    header::CONTENT_LENGTH,
    header::CONTENT_SECURITY_POLICY,
    header::CONTENT_DISPOSITION,
    header::X_CONTENT_TYPE_OPTIONS,
    header::CACHE_CONTROL,
];
/// The pages and the local API of this PC's own eef node, under the address of
/// the coordinator, so that one dashboard shows both (docs/API.md).
///
/// That node lets only its own Windows account and a person at this PC do some
/// things. Passed on, every call comes from eef, so the caller is checked here
/// in the same way: the same account, never a module's page, and never while a
/// dashboard that is not eef's own could make the calls.
async fn this_node(
    State(runtime): State<Arc<Runtime>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    port: Option<Extension<OwnPort>>,
    request: Request,
) -> Response {
    let ours = crate::ui_modules::active(&runtime.ui_modules)
        .is_none_or(|id| OWN_DASHBOARDS.contains(&id.as_str()));
    // A person who opens the page reads the reason; a call gets it as data.
    let page = request.uri().path() == "/this-node/";
    match may_pass(peer, port.map(|port| port.0.0), ours, request.headers()) {
        Ok(()) => {}
        Err(error) => return refusal(page, StatusCode::FORBIDDEN, &error),
    }
    let Some(node) = eefn::local_commands::advertised_node() else {
        let error = anyhow::anyhow!("No eef node runs on this PC.");
        return refusal(page, StatusCode::SERVICE_UNAVAILABLE, &error);
    };
    match pass_on(node, request).await {
        Ok(response) => response,
        Err(error) => refusal(page, StatusCode::BAD_GATEWAY, &error),
    }
}
/// One address of the main coordinator, for a backup that may see it
/// (crate::main_view). The caller is checked as for this PC's eef node.
async fn the_main(
    State(runtime): State<Arc<Runtime>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    port: Option<Extension<OwnPort>>,
    request: Request,
) -> Response {
    let ours = crate::ui_modules::active(&runtime.ui_modules)
        .is_none_or(|id| OWN_DASHBOARDS.contains(&id.as_str()));
    let port = port.map(|port| port.0.0);
    if let Err(error) = may_pass(peer, port, ours, request.headers()) {
        return refusal(false, StatusCode::FORBIDDEN, &error);
    }
    let address = request
        .uri()
        .path_and_query()
        .and_then(|whole| whole.as_str().strip_prefix("/main"))
        .unwrap_or_default();
    match runtime.see_main(address).await {
        Ok((status, body)) => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            axum::Json(body),
        )
            .into_response(),
        Err(error) => refusal(false, StatusCode::BAD_GATEWAY, &error),
    }
}
const OWN_DASHBOARDS: [&str; 2] = ["eef.workbench", "eef.dashboard"];
fn may_pass(peer: SocketAddr, port: Option<u16>, ours: bool, headers: &HeaderMap) -> Result<()> {
    ensure!(
        ours,
        "This works only with a dashboard that came with eef. Open the node at its own address."
    );
    ensure!(
        !headers.contains_key(crate::module_tokens::HEADER),
        "A module's page may not use this."
    );
    let port = port.context("could not check which program is asking")?;
    eefn::chat::check_caller(peer, port)
}
fn refusal(page: bool, status: StatusCode, error: &anyhow::Error) -> Response {
    if page {
        // Only eef's own fixed texts; the detail of a failure stays out.
        let text = format!(
            "<!DOCTYPE html><html lang=\"en\"><title>This node</title><body><p>{error}</p>\
             <p><a href=\"/\">Back to the network</a></p></body></html>"
        );
        let policy = [(
            header::CONTENT_SECURITY_POLICY,
            crate::ui_modules::CONTENT_SECURITY_POLICY,
        )];
        return (status, policy, Html(text)).into_response();
    }
    let answer = serde_json::json!({"error": format!("{error:#}")});
    (status, axum::Json(answer)).into_response()
}
async fn pass_on(node: SocketAddr, request: Request) -> Result<Response> {
    eefn::chat::check_own(node)?;
    let whole = request.uri().path_and_query().context("no address")?;
    let path = whole
        .as_str()
        .strip_prefix("/this-node")
        .context("not for the node")?;
    // Without the slash, the rest could name another host.
    ensure!(path.starts_with('/'), "not for the node");
    let url = reqwest::Url::parse(&format!("http://{node}{path}"))?;
    let (parts, body) = request.into_parts();
    let mut call = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(5))
        .build()?
        .request(parts.method, url);
    for name in TO_NODE {
        if let Some(value) = parts.headers.get(&name) {
            call = call.header(name, value);
        }
    }
    // A request without a body stays one without.
    let has_body = parts.headers.contains_key(header::TRANSFER_ENCODING)
        || parts
            .headers
            .get(header::CONTENT_LENGTH)
            .is_some_and(|length| length != "0");
    if has_body {
        call = call.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }
    let answer = call
        .send()
        .await
        .context("This PC's eef node is not answering")?;
    let mut response = Response::builder().status(answer.status());
    for name in FROM_NODE {
        if let Some(value) = answer.headers().get(&name) {
            response = response.header(name, value);
        }
    }
    if let Some(place) = answer
        .headers()
        .get(header::LOCATION)
        .and_then(|place| place.to_str().ok())
        .filter(|place| place.starts_with('/') && !place.starts_with("//"))
    {
        response = response.header(header::LOCATION, format!("/this-node{place}"));
    }
    Ok(response.body(axum::body::Body::from_stream(answer.bytes_stream()))?)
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
    use super::*;

    #[tokio::test]
    async fn the_node_of_this_pc_answers_under_the_coordinators_address() {
        let app = Router::new()
            .route(
                "/api/x",
                axum::routing::post(
                    |uri: axum::http::Uri, headers: HeaderMap, body: String| async move {
                        let told = headers.contains_key("x-eef-granted-request")
                            || headers.contains_key(header::ORIGIN);
                        format!("{uri} {body} {told}")
                    },
                ),
            )
            .route(
                "/app",
                get(|| async { axum::response::Redirect::temporary("/") }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let node = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        let ask = |method: &str, path: &str, body: &'static str| {
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::CONTENT_LENGTH, body.len())
                .header(header::ORIGIN, "http://127.0.0.1:51334")
                .header("x-eef-granted-request", "1")
                .body(axum::body::Body::from(body))
                .unwrap()
        };
        let answer = pass_on(node, ask("POST", "/this-node/api/x?a=1", "hello"))
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        let text = axum::body::to_bytes(answer.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(text, "/api/x?a=1 hello false");
        let moved = pass_on(node, ask("GET", "/this-node/app", ""))
            .await
            .unwrap();
        assert_eq!(moved.headers()[header::LOCATION], "/this-node/");
        // Nothing in the path leads to another address.
        for path in [
            "/this-node/",
            "/this-node//evil.example/",
            "/this-node/@evil.example/",
        ] {
            let answer = pass_on(node, ask("GET", path, "")).await.unwrap();
            assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{path}");
        }
        assert!(
            pass_on(node, ask("GET", "/this-node@evil.example/", ""))
                .await
                .is_err()
        );
    }

    #[test]
    fn only_eefs_own_pages_reach_the_node_of_this_pc() {
        let peer = SocketAddr::from(([127, 0, 0, 1], 9));
        let why = |ours, headers: &HeaderMap| {
            may_pass(peer, None, ours, headers).unwrap_err().to_string()
        };
        let mut headers = HeaderMap::new();
        assert!(why(false, &headers).contains("came with eef"));
        assert!(why(true, &headers).contains("which program"));
        headers.insert(crate::module_tokens::HEADER, "x".parse().unwrap());
        assert!(why(true, &headers).contains("module"));
    }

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
