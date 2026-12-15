//! Dashboard modules: folders of static files, each with a `module.json` of
//! kind `ui.dashboard`, under the coordinator's `data/ui-modules/<id>/`. The
//! coordinator serves each one read-only at `/app/<id>/`, from inside its own
//! folder only, with a policy that lets its pages reach this coordinator and
//! nothing else. A dashboard module gets no private routes: it uses the same
//! public API, sign-in and grants as any other client.
use eefn::modules::{Kind, Manifest};
use std::path::{Path, PathBuf};

/// Pages may load their own files and call this coordinator; nothing else.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; \
    style-src 'self'; img-src 'self' data:; connect-src 'self'; object-src 'none'; \
    frame-ancestors 'self'; base-uri 'none'; form-action 'self'";
const MAX_MODULES: usize = 64;
const MAX_MANIFEST_BYTES: u64 = 16 * 1024;
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// The valid dashboard modules installed under `root`, sorted by id. Folders
/// whose manifest is missing, invalid, of another kind, or named differently
/// from their folder are skipped.
pub fn installed(root: &Path) -> Vec<Manifest> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut modules = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| manifest(&entry.path()))
        .filter(|manifest| root.join(&manifest.id).is_dir())
        .collect::<Vec<_>>();
    modules.sort_by(|a, b| a.id.cmp(&b.id));
    modules.truncate(MAX_MODULES);
    modules
}

fn manifest(folder: &Path) -> Option<Manifest> {
    let path = folder.join("module.json");
    let metadata = std::fs::metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let manifest: Manifest = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    (manifest.validate().is_ok()
        && manifest.kind == Kind::Dashboard
        && folder.file_name().and_then(|name| name.to_str()) == Some(manifest.id.as_str()))
    .then_some(manifest)
}

/// The file to serve for `/app/<id>/<path>`, or None. Each path segment must be
/// a plain name (letters, digits, `-`, `_`, `.`, not starting with a dot), so
/// nothing outside the module's folder can be named; an empty path means
/// `index.html`. The module must be installed and valid.
pub fn resolve(root: &Path, id: &str, path: &str) -> Option<PathBuf> {
    let module = manifest(&root.join(id))?;
    let mut file = root.join(&module.id);
    let path = if path.is_empty() || path.ends_with('/') {
        format!("{path}index.html")
    } else {
        path.to_owned()
    };
    let segments = path.split('/').collect::<Vec<_>>();
    if segments.len() > 16 {
        return None;
    }
    for segment in segments {
        let plain = !segment.is_empty()
            && segment.len() <= 128
            && !segment.starts_with('.')
            && segment
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !plain {
            return None;
        }
        file.push(segment);
    }
    if file.file_name().and_then(|name| name.to_str()) == Some("module.json") {
        return None;
    }
    let metadata = std::fs::symlink_metadata(&file).ok()?;
    (metadata.is_file() && metadata.len() <= MAX_FILE_BYTES).then_some(file)
}

/// The Content-Type for a served file; unknown kinds are sent as bytes.
pub fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn escape(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '&' => "&amp;".into(),
            '<' => "&lt;".into(),
            '>' => "&gt;".into(),
            '"' => "&quot;".into(),
            '\'' => "&#39;".into(),
            other => other.to_string(),
        })
        .collect()
}

/// The built-in page at `/app/`: always works, even with no dashboard module
/// installed, and lists the installed ones.
pub fn recovery_page(modules: &[Manifest]) -> String {
    let list = if modules.is_empty() {
        "<p>No dashboard module is installed. The command line and the API still \
         work: try <code>eef nodes show</code>.</p>"
            .to_owned()
    } else {
        let items = modules
            .iter()
            .map(|m| {
                format!(
                    "<li><a href=\"/app/{id}/\">{id}</a> {version} {description}</li>",
                    id = escape(&m.id),
                    version = escape(&m.version),
                    description = escape(&m.description)
                )
            })
            .collect::<String>();
        format!("<ul>{items}</ul>")
    };
    format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <title>eef dashboards</title></head><body><h1>eef dashboards</h1>{list}\
         <p>Choose one with <code>eef ui use &lt;id&gt;</code>. The previous dashboard is \
         still at <a href=\"/\">/</a>.</p></body></html>"
    )
}

/// The chosen dashboard, if it is still installed and valid. Stored in
/// `active.json` beside the modules; a missing or broken choice means none.
pub fn active(root: &Path) -> Option<String> {
    let bytes = std::fs::read(root.join("active.json")).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let id = value.get("active")?.as_str()?.to_owned();
    manifest(&root.join(&id)).map(|_| id)
}

/// Choose the dashboard `/app/` opens, or none for the built-in page.
pub fn set_active(root: &Path, id: Option<&str>) -> anyhow::Result<()> {
    if let Some(id) = id {
        if !installed(root).iter().any(|m| m.id == id) {
            anyhow::bail!("no installed dashboard module named {id}; see eef ui list")
        }
    }
    std::fs::create_dir_all(root)?;
    let bytes = serde_json::to_vec_pretty(&serde_json::json!({"schema_version":1,"active":id}))?;
    eefn::atomic_file::write(&root.join("active.json"), &bytes)?;
    Ok(())
}

/// The dashboards report shared by `eef ui` and `/api/commands/ui`.
pub fn report(root: &Path, changed: bool) -> serde_json::Value {
    let dashboards = installed(root)
        .into_iter()
        .map(|m| serde_json::json!({"id":m.id,"version":m.version,"description":m.description}))
        .collect::<Vec<_>>();
    serde_json::json!({"schema_version":1,"report_type":"ui_dashboards","success":true,
        "changed":changed,"active":active(root),"dashboards":dashboards,
        "note":"Dashboards use only the public API with your normal sign-in and grants. The built-in page is always at /app/recovery."})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install(root: &Path, folder: &str, id: &str, kind: &str) {
        let dir = root.join(folder);
        std::fs::create_dir_all(dir.join("js")).unwrap();
        std::fs::write(
            dir.join("module.json"),
            serde_json::json!({"schema_version":1,"id":id,"version":"1.0.0","kind":kind,
                "min_engine":"0.4.0","description":"<b>dark</b>"})
            .to_string(),
        )
        .unwrap();
        std::fs::write(dir.join("index.html"), "<p>hi</p>").unwrap();
        std::fs::write(dir.join("js").join("app.js"), "1").unwrap();
    }

    #[test]
    fn lists_only_valid_dashboard_modules() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(installed(&root.join("missing")).is_empty());
        install(root, "someone.dark", "someone.dark", "ui.dashboard");
        install(root, "someone.renamed", "someone.other", "ui.dashboard");
        install(root, "eef.media", "eef.media", "capabilities");
        std::fs::create_dir_all(root.join("empty.folder")).unwrap();
        let ids = installed(root)
            .into_iter()
            .map(|m| m.id)
            .collect::<Vec<_>>();
        assert_eq!(ids, ["someone.dark"]);
    }

    #[test]
    fn serves_only_files_inside_the_module() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        install(root, "someone.dark", "someone.dark", "ui.dashboard");
        std::fs::write(root.join("secret.txt"), "no").unwrap();
        let module = root.join("someone.dark");
        assert_eq!(
            resolve(root, "someone.dark", ""),
            Some(module.join("index.html"))
        );
        assert_eq!(
            resolve(root, "someone.dark", "js/app.js"),
            Some(module.join("js").join("app.js"))
        );
        for bad in [
            "../secret.txt",
            "js/../../secret.txt",
            "..",
            "js\\..\\..\\secret.txt",
            "/etc/passwd",
            "C:/Windows/win.ini",
            ".hidden",
            "module.json",
            "js//app.js",
            "missing.html",
            "js",
        ] {
            assert_eq!(resolve(root, "someone.dark", bad), None, "{bad}");
        }
        assert_eq!(resolve(root, "..", "secret.txt"), None);
        assert_eq!(resolve(root, "eef.media", ""), None);
        assert_eq!(
            content_type(Path::new("a/B.JS")),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(content_type(Path::new("a.exe")), "application/octet-stream");
    }

    #[test]
    fn the_recovery_page_escapes_module_text() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path(), "someone.dark", "someone.dark", "ui.dashboard");
        let page = recovery_page(&installed(dir.path()));
        assert!(page.contains("/app/someone.dark/"));
        assert!(page.contains("&lt;b&gt;dark&lt;/b&gt;") && !page.contains("<b>dark"));
        assert!(recovery_page(&[]).contains("No dashboard module is installed"));
    }

    #[test]
    fn the_active_dashboard_must_be_installed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(active(root), None);
        assert!(set_active(root, Some("someone.dark")).is_err());
        install(root, "someone.dark", "someone.dark", "ui.dashboard");
        set_active(root, Some("someone.dark")).unwrap();
        assert_eq!(active(root).as_deref(), Some("someone.dark"));
        assert_eq!(report(root, true)["active"], "someone.dark");
        assert_eq!(report(root, false)["dashboards"][0]["id"], "someone.dark");
        // A removed module is no longer active.
        std::fs::remove_dir_all(root.join("someone.dark")).unwrap();
        assert_eq!(active(root), None);
        set_active(root, None).unwrap();
        assert_eq!(report(root, true)["active"], serde_json::Value::Null);
    }

    #[test]
    fn the_bundled_default_dashboard_is_a_valid_module() {
        let modules = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules");
        let ids = installed(&modules)
            .into_iter()
            .map(|m| m.id)
            .collect::<Vec<_>>();
        assert_eq!(ids, ["eef.dashboard"]);
        assert!(resolve(&modules, "eef.dashboard", "").is_some());
        assert!(resolve(&modules, "eef.dashboard", "app.js").is_some());
    }
}
