//! Optional browser adapter. Core services do not import this module.
pub use crate::service::NodeService as NodeDashboard;

#[cfg(feature = "dashboard")]
pub(crate) mod web {
    use crate::{NodeService, api::ApiError};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::{Value, json};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    // The eef node serves the same dashboard module as the coordinator; the
    // page sees `/api/ui` answer `device` and shows this PC's own pages.
    // They are kept compressed (build.rs), about a third of their size.
    static FILES: std::sync::LazyLock<[axum::body::Bytes; 4]> = std::sync::LazyLock::new(|| {
        let kept: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dashboard.zip"));
        let mut kept = zip::ZipArchive::new(std::io::Cursor::new(kept)).expect("dashboard files");
        ["index.html", "app.js", "app.css", "icon.svg"].map(|name| {
            let mut file = kept.by_name(name).expect("a dashboard file");
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut bytes).expect("a whole dashboard file");
            bytes.into()
        })
    });
    const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; \
        style-src 'self'; img-src 'self' data:; connect-src 'self'; object-src 'none'; \
        frame-ancestors 'self'; base-uri 'none'; form-action 'self'";

    pub(crate) fn router(enabled: Arc<AtomicBool>) -> Router<Arc<NodeService>> {
        Router::new()
            .route("/", get(index))
            // Opened from the tray's Chat item; the page shows its chat view.
            .route("/chat", get(index))
            .route("/app.js", get(script))
            .route("/app.css", get(style))
            .route("/icon.svg", get(icon))
            // Addresses of the old pages lead to the dashboard.
            .route("/advanced/legacy", get(to_dashboard))
            .route("/app", get(to_dashboard))
            .route("/app/", get(to_dashboard))
            .route("/api/pick", post(pick))
            .route_layer(axum::middleware::from_fn_with_state(enabled, ui_guard))
    }
    async fn ui_guard(
        axum::extract::State(enabled): axum::extract::State<Arc<AtomicBool>>,
        request: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        if enabled.load(Ordering::Relaxed) {
            next.run(request).await
        } else {
            axum::http::StatusCode::NOT_FOUND.into_response()
        }
    }
    fn page(content_type: &'static str, body: usize) -> axum::response::Response {
        use axum::http::header;
        (
            [
                (header::CONTENT_TYPE, content_type),
                (header::CONTENT_SECURITY_POLICY, CONTENT_SECURITY_POLICY),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            FILES[body].clone(),
        )
            .into_response()
    }
    async fn index() -> axum::response::Response {
        page("text/html; charset=utf-8", 0)
    }
    async fn script() -> axum::response::Response {
        page("text/javascript; charset=utf-8", 1)
    }
    async fn style() -> axum::response::Response {
        page("text/css; charset=utf-8", 2)
    }
    async fn icon() -> axum::response::Response {
        page("image/svg+xml", 3)
    }
    async fn to_dashboard() -> axum::response::Redirect {
        axum::response::Redirect::to("/")
    }

    async fn pick(Json(request): Json<Value>) -> Result<Json<Value>, ApiError> {
        if !cfg!(windows) {
            return Err(anyhow::anyhow!("Enter the path manually on this platform").into());
        }
        let kind = request["kind"].as_str().unwrap_or("");
        let script = match kind {
            "folder" => {
                "Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.FolderBrowserDialog; if($d.ShowDialog() -eq 'OK'){[Console]::Write($d.SelectedPath)}"
            }
            "program" => {
                "Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.OpenFileDialog; $d.Filter='Programs (*.exe)|*.exe'; if($d.ShowDialog() -eq 'OK'){[Console]::Write($d.FileName)}"
            }
            "model" => {
                "Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.OpenFileDialog; $d.Filter='Models (*.gguf)|*.gguf'; if($d.ShowDialog() -eq 'OK'){[Console]::Write($d.FileName)}"
            }
            "memory" => {
                "Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.OpenFileDialog; $d.Filter='Saved memories (*.eef)|*.eef'; if($d.ShowDialog() -eq 'OK'){[Console]::Write($d.FileName)}"
            }
            _ => return Err(anyhow::anyhow!("Unknown picker type").into()),
        };
        let mut command = tokio::process::Command::new("powershell.exe");
        command
            .args(["-NoProfile", "-STA", "-Command", script])
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let output = tokio::time::timeout(std::time::Duration::from_secs(180), command.output())
            .await
            .map_err(anyhow::Error::from)?
            .map_err(anyhow::Error::from)?;
        if !output.status.success() {
            return Err(anyhow::anyhow!(
                "The file picker could not open. Enter the path manually."
            )
            .into());
        }
        Ok(Json(
            json!({"path":String::from_utf8_lossy(&output.stdout).trim()}),
        ))
    }
}
