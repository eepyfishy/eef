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
/// For every module but the chosen dashboard: its files always run
/// sandboxed, in an origin of their own, even when opened directly, so they
/// reach the API only through the dashboard (docs/MODULE-PAGES.md).
pub const PAGE_MODULE_POLICY: &str = "default-src 'self'; script-src 'self'; \
    style-src 'self'; img-src 'self' data:; connect-src 'none'; object-src 'none'; \
    media-src 'none'; worker-src 'none'; frame-src 'none'; webrtc 'block'; \
    frame-ancestors 'self'; base-uri 'none'; form-action 'none'; sandbox allow-scripts";
/// No camera, microphone, screen, location or other device features for
/// sandboxed module files.
pub const PAGE_MODULE_PERMISSIONS: &str = "camera=(), microphone=(), display-capture=(), \
    geolocation=(), usb=(), serial=(), hid=(), bluetooth=(), payment=(), \
    clipboard-read=(), clipboard-write=()";
const MAX_MODULES: usize = 64;

/// Whether a module's files are served sandboxed: every module but the
/// chosen dashboard.
pub fn sandboxed(root: &Path, id: &str) -> bool {
    active(root).as_deref() != Some(id)
}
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
         <title>eef dashboards</title>\
         <link rel=\"icon\" type=\"image/svg+xml\" href=\"/app/{DEFAULT}/icon.svg\">\
         </head><body><h1>eef dashboards</h1>{list}\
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

/// Remove an installed dashboard module by moving its folder aside to
/// `.removed/<id>-<seconds>` (hidden from listing), so nothing is lost.
pub fn remove(root: &Path, id: &str) -> anyhow::Result<()> {
    if !installed(root).iter().any(|m| m.id == id) {
        anyhow::bail!("no installed dashboard module named {id}; see eef ui list")
    }
    let removed = root.join(".removed");
    std::fs::create_dir_all(&removed)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let mut target = removed.join(format!("{id}-{stamp}"));
    let mut n = 1;
    while target.exists() {
        target = removed.join(format!("{id}-{stamp}-{n}"));
        n += 1;
    }
    std::fs::rename(root.join(id), target)?;
    Ok(())
}

/// The dashboard shipped with eef that also has the pages of one eef node.
pub const DEFAULT: &str = "eef.dashboard";
/// Selected on first start, the first of these that is there.
const FIRST: [&str; 2] = ["eef.workbench", DEFAULT];
const SEEDED: &str = "seeded.json";
const MAX_SEED_FILES: usize = 256;

type Hashes = std::collections::BTreeMap<String, String>;

/// Every regular file under `folder` as (relative path, sha256), or None if
/// anything is a link, too big or too many.
fn hashes(folder: &Path) -> Option<Hashes> {
    use sha2::Digest;
    fn walk(base: &Path, dir: &Path, out: &mut Hashes) -> Option<()> {
        for entry in std::fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let kind = entry.file_type().ok()?;
            let path = entry.path();
            if kind.is_dir() {
                walk(base, &path, out)?;
            } else if kind.is_file() {
                let metadata = entry.metadata().ok()?;
                if metadata.len() > MAX_FILE_BYTES || out.len() >= MAX_SEED_FILES {
                    return None;
                }
                let relative = path.strip_prefix(base).ok()?.to_str()?.replace('\\', "/");
                let digest = sha2::Sha256::digest(std::fs::read(&path).ok()?);
                out.insert(relative, format!("{digest:x}"));
            } else {
                return None;
            }
        }
        Some(())
    }
    let mut out = Hashes::new();
    walk(folder, folder, &mut out)?;
    Some(out)
}

fn copy_files(source: &Path, target: &Path, files: &Hashes) -> anyhow::Result<()> {
    for relative in files.keys() {
        let to = target.join(relative);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(source.join(relative), &to)?;
    }
    Ok(())
}

/// Add each valid dashboard shipped under `source` (the installed package's
/// read-only `modules` folder) to `root` as an ordinary module folder:
/// - missing and never added before: copied in;
/// - removed by the owner after being added: left removed;
/// - unchanged since it was added and a different version ships: replaced;
/// - changed by the owner: never touched.
///
/// With no saved choice yet, the shipped default becomes the active one.
/// Returns the ids added or replaced.
pub fn seed(root: &Path, source: &Path) -> anyhow::Result<Vec<String>> {
    let shipped = std::fs::read_dir(source)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| manifest(&entry.path()).map(|m| (m, entry.path())))
        .collect::<Vec<_>>();
    if shipped.is_empty() {
        return Ok(Vec::new());
    }
    std::fs::create_dir_all(root)?;
    let record_path = root.join(SEEDED);
    let mut record: serde_json::Value = std::fs::read(&record_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .filter(|value: &serde_json::Value| value["modules"].is_object())
        .unwrap_or_else(|| serde_json::json!({"schema_version":1,"modules":{}}));
    let mut changed = Vec::new();
    for (module, folder) in shipped {
        let Some(files) = hashes(&folder) else {
            continue;
        };
        let target = root.join(&module.id);
        let previous = record["modules"].get(&module.id).cloned();
        let replace = match (&previous, target.exists()) {
            (None, false) => false,
            (Some(_), false) | (None, true) => continue,
            (Some(previous), true) => {
                let unchanged = hashes(&target).is_some_and(|now| {
                    serde_json::to_value(now).ok().as_ref() == Some(&previous["files"])
                });
                // An untouched copy follows the shipped files, also when a
                // build changed them without raising the module's version.
                if !unchanged
                    || serde_json::to_value(&files).ok().as_ref() == Some(&previous["files"])
                {
                    continue;
                }
                true
            }
        };
        let staging = root.join(format!(".adding-{}", module.id));
        let _ = std::fs::remove_dir_all(&staging);
        copy_files(&folder, &staging, &files)?;
        if replace {
            let old = root.join(format!(".replaced-{}", module.id));
            let _ = std::fs::remove_dir_all(&old);
            std::fs::rename(&target, &old)?;
            std::fs::rename(&staging, &target)?;
            let _ = std::fs::remove_dir_all(&old);
        } else {
            std::fs::rename(&staging, &target)?;
        }
        record["modules"][&module.id] = serde_json::json!({"version":module.version,"files":files});
        eefn::atomic_file::write(&record_path, &serde_json::to_vec_pretty(&record)?)?;
        changed.push(module.id);
    }
    if !root.join("active.json").exists() {
        let there = installed(root);
        let first = FIRST.iter().find(|id| there.iter().any(|m| m.id == **id));
        if let Some(id) = first {
            set_active(root, Some(id))?;
        }
    }
    Ok(changed)
}

/// The dashboards report shared by `eef ui` and `/api/commands/ui`.
pub fn report(root: &Path, changed: bool) -> serde_json::Value {
    let modules = installed(root);
    let dashboards = modules
        .iter()
        .map(|m| serde_json::json!({"id":m.id,"version":m.version,"description":m.description}))
        .collect::<Vec<_>>();
    // Pages and blocks modules add, each with where to load it from.
    let entries = |pick: fn(&Manifest) -> &Vec<eefn::module_pages::Entry>| {
        modules
            .iter()
            .flat_map(|m| {
                pick(m).iter().map(move |entry| {
                    serde_json::json!({"module_id":m.id,"module_description":m.description,
                        "principal_id":crate::module_tokens::principal_id(m),
                        "id":entry.id,"title":entry.title,"path":entry.path,
                        "url":format!("/app/{}/{}", m.id, entry.path),"api_routes":m.api_routes})
                })
            })
            .collect::<Vec<_>>()
    };
    let pages = entries(|m| &m.pages);
    let blocks = entries(|m| &m.blocks);
    serde_json::json!({"schema_version":1,"report_type":"ui_dashboards","success":true,
        "changed":changed,"active":active(root),"dashboards":dashboards,
        "pages":pages,"blocks":blocks,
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
    fn every_module_but_the_chosen_dashboard_is_sandboxed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        install(root, "someone.dark", "someone.dark", "ui.dashboard");
        install(root, "someone.camera", "someone.camera", "ui.dashboard");
        assert!(sandboxed(root, "someone.dark") && sandboxed(root, "someone.camera"));
        set_active(root, Some("someone.dark")).unwrap();
        assert!(!sandboxed(root, "someone.dark"));
        assert!(
            sandboxed(root, "someone.camera"),
            "no pages, still sandboxed"
        );
        assert!(PAGE_MODULE_POLICY.contains("sandbox allow-scripts"));
        assert!(PAGE_MODULE_POLICY.contains("connect-src 'none'"));
        assert!(!PAGE_MODULE_POLICY.contains("allow-same-origin"));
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
    fn the_bundled_dashboards_are_valid_modules() {
        let modules = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules");
        let ids = installed(&modules)
            .into_iter()
            .map(|m| m.id)
            .collect::<Vec<_>>();
        assert_eq!(ids, [DEFAULT, "eef.workbench"]);
        for id in ids {
            assert!(resolve(&modules, &id, "").is_some());
            assert!(resolve(&modules, &id, "app.js").is_some());
        }
    }

    fn ship(source: &Path, version: &str, text: &str) {
        let dir = source.join(DEFAULT);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("js")).unwrap();
        std::fs::write(
            dir.join("module.json"),
            serde_json::json!({"schema_version":1,"id":DEFAULT,"version":version,
                "kind":"ui.dashboard","min_engine":"0.4.0","description":"default"})
            .to_string(),
        )
        .unwrap();
        std::fs::write(dir.join("index.html"), text).unwrap();
        std::fs::write(dir.join("js").join("app.js"), "1").unwrap();
    }

    #[test]
    fn shipped_dashboards_are_added_once_and_owner_changes_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (source, root) = (dir.path().join("bundle"), dir.path().join("data"));
        assert!(seed(&root, &source).unwrap().is_empty(), "nothing shipped");
        ship(&source, "1.0.0", "v1");
        // First start: added as an ordinary folder and chosen by default.
        assert_eq!(seed(&root, &source).unwrap(), [DEFAULT]);
        assert_eq!(
            std::fs::read_to_string(root.join(DEFAULT).join("index.html")).unwrap(),
            "v1"
        );
        assert_eq!(active(&root).as_deref(), Some(DEFAULT));
        assert!(seed(&root, &source).unwrap().is_empty(), "already there");
        // Upgrade with an untouched copy: replaced by the new version.
        ship(&source, "1.1.0", "v2");
        assert_eq!(seed(&root, &source).unwrap(), [DEFAULT]);
        assert_eq!(
            std::fs::read_to_string(root.join(DEFAULT).join("index.html")).unwrap(),
            "v2"
        );
        // A build that changes the files but not the version: still replaced
        // (an untouched 0.5.0 dashboard was left on its first files).
        ship(&source, "1.1.0", "v2 rebuilt");
        assert_eq!(seed(&root, &source).unwrap(), [DEFAULT]);
        assert_eq!(
            std::fs::read_to_string(root.join(DEFAULT).join("index.html")).unwrap(),
            "v2 rebuilt"
        );
        assert!(seed(&root, &source).unwrap().is_empty(), "same files again");
        // The owner edits it: a later upgrade leaves it alone.
        std::fs::write(root.join(DEFAULT).join("index.html"), "mine").unwrap();
        ship(&source, "1.2.0", "v3");
        assert!(seed(&root, &source).unwrap().is_empty());
        assert_eq!(
            std::fs::read_to_string(root.join(DEFAULT).join("index.html")).unwrap(),
            "mine"
        );
        // The owner chose none: a later start does not choose for them.
        set_active(&root, None).unwrap();
        // The owner removes it: it stays removed, also after an upgrade.
        remove(&root, DEFAULT).unwrap();
        assert!(remove(&root, DEFAULT).is_err(), "already removed");
        ship(&source, "1.3.0", "v4");
        assert!(seed(&root, &source).unwrap().is_empty());
        assert!(!root.join(DEFAULT).exists());
        assert_eq!(active(&root), None);
        // Only the removed copy is kept aside; no staging folders remain.
        let hidden = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect::<Vec<_>>();
        assert_eq!(hidden, [".removed"]);
        let kept = std::fs::read_dir(root.join(".removed")).unwrap().count();
        assert_eq!(kept, 1);
        assert!(installed(&root).is_empty());
    }

    #[test]
    fn a_new_coordinator_starts_with_the_newer_dashboard() {
        let dir = tempfile::tempdir().unwrap();
        let modules = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modules");
        seed(dir.path(), &modules).unwrap();
        assert_eq!(active(dir.path()).as_deref(), Some("eef.workbench"));
        // One that already started with the other one keeps it.
        set_active(dir.path(), Some(DEFAULT)).unwrap();
        seed(dir.path(), &modules).unwrap();
        assert_eq!(active(dir.path()).as_deref(), Some(DEFAULT));
    }

    #[test]
    fn a_saved_choice_is_not_replaced_by_the_shipped_default() {
        let dir = tempfile::tempdir().unwrap();
        let (source, root) = (dir.path().join("bundle"), dir.path().join("data"));
        install(&root, "someone.dark", "someone.dark", "ui.dashboard");
        set_active(&root, Some("someone.dark")).unwrap();
        ship(&source, "1.0.0", "v1");
        assert_eq!(seed(&root, &source).unwrap(), [DEFAULT]);
        assert_eq!(active(&root).as_deref(), Some("someone.dark"));
    }
}
