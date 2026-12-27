//! One address for the dashboard on every PC (docs/API.md). Where a
//! coordinator runs it is the coordinator's; on any other PC the eef node
//! answers there as well, beside its own address, which never changes.
//!
//! A coordinator always comes first: this node does not take the address when
//! one is installed, lets go when one gets installed, and lets go when one
//! asks for it, also one of another Windows account.
use anyhow::{Context, Result};
use axum::{Extension, Router};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Notify;

pub const PORT: u16 = 51334;
pub const MAKE_ROOM: &str = "/api/network/make-room";
const TRIES: u32 = 20;
const EVERY: Duration = Duration::from_millis(500);

/// A coordinator asked for the address; this process does not take it again.
static GIVEN_UP: AtomicBool = AtomicBool::new(false);
static ASKED: Notify = Notify::const_new();

/// Whether a coordinator is installed for this account. One from before 0.5
/// does not ask for the address.
fn coordinator_here() -> bool {
    let program = std::env::var_os("LOCALAPPDATA")
        .map(|local| std::path::PathBuf::from(local).join("eef").join("eef.exe"));
    program.is_some_and(|program| program.is_file())
}

/// Answer at the shared address too, until a coordinator needs it.
pub(crate) async fn serve(app: Router) {
    let mut listener = None;
    for _ in 0..TRIES {
        if GIVEN_UP.load(Ordering::Relaxed) || coordinator_here() {
            return;
        }
        // Taken: an earlier start of this node that ends now, or a stranger.
        match TcpListener::bind(("127.0.0.1", PORT)).await {
            Ok(free) => {
                listener = Some(free);
                break;
            }
            Err(_) => tokio::time::sleep(EVERY).await,
        }
    }
    let Some(listener) = listener else { return };
    tracing::info!(
        port = PORT,
        "this eef node also answers at the shared address"
    );
    let needed = async {
        loop {
            tokio::select! {
                () = ASKED.notified() => return,
                () = tokio::time::sleep(EVERY * 4) => if coordinator_here() { return },
            }
        }
    };
    serve_until(listener, app, needed).await;
    tracing::info!(
        port = PORT,
        "the shared address is free for the coordinator"
    );
}

/// Whether this account's eef node answers there.
pub(crate) async fn is_this_node() -> bool {
    crate::setup::shows_a_node(SocketAddr::from(([127, 0, 0, 1], PORT)), "/api/ui").await
}

async fn serve_until(
    listener: TcpListener,
    app: Router,
    needed: impl Future<Output = ()> + Send + 'static,
) {
    let Ok(at) = listener.local_addr() else {
        return;
    };
    let app = app.layer(Extension(crate::local_peer::OwnPort(at.port())));
    let service = app.into_make_service_with_connect_info::<SocketAddr>();
    // Graceful, so that pages left open do not hold the address; the server
    // stops taking new ones at once.
    if let Err(error) = axum::serve(listener, service)
        .with_graceful_shutdown(needed)
        .await
    {
        tracing::warn!(%error, "the shared address stopped");
    }
}

/// Anyone on this PC may ask: only the second address goes.
pub(crate) async fn make_room() -> axum::Json<serde_json::Value> {
    GIVEN_UP.store(true, Ordering::Relaxed);
    ASKED.notify_one();
    axum::Json(serde_json::json!({"success":true}))
}

/// The coordinator's address, asking an eef node there to let go of it.
pub async fn bind_for_coordinator(host: &str, port: u16) -> Result<TcpListener> {
    let what = || format!("bind eef API {host}:{port}");
    let first = TcpListener::bind((host, port)).await;
    match &first {
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse && ask(port).await => {}
        _ => return first.with_context(what),
    }
    for _ in 0..TRIES {
        tokio::time::sleep(EVERY).await;
        if let Ok(listener) = TcpListener::bind((host, port)).await {
            return Ok(listener);
        }
    }
    first.with_context(what)
}

async fn ask(port: u16) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return false;
    };
    client
        .post(format!("http://127.0.0.1:{port}{MAKE_ROOM}"))
        .send()
        .await
        .is_ok_and(|answer| answer.status().is_success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::{get, post};

    #[tokio::test]
    async fn a_coordinator_gets_the_address_also_with_a_page_open() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new()
            .route("/", get(|| async { "node" }))
            .route(MAKE_ROOM, post(make_room));
        let node = tokio::spawn(serve_until(listener, app, ASKED.notified()));
        let page = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("http://127.0.0.1:{port}/");
        let text = page.get(&url).send().await.unwrap().text().await.unwrap();
        assert_eq!(text, "node");
        let coordinator = bind_for_coordinator("127.0.0.1", port).await.unwrap();
        assert_eq!(coordinator.local_addr().unwrap().port(), port);
        assert!(GIVEN_UP.load(Ordering::Relaxed));
        node.await.unwrap();
        // A program that is not an eef node keeps its port, and that is said.
        let error = bind_for_coordinator("127.0.0.1", port).await.unwrap_err();
        assert!(error.to_string().contains("bind eef API"));
    }
}
