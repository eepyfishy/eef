//! What a dashboard module adds to the dashboard: pages, smaller blocks,
//! and the coordinator API routes those pages call (docs/MODULE-PAGES.md).
//! The dashboard shows each page in a sandboxed frame; the coordinator lets
//! a page's calls through only on routes listed here, and only those the
//! owner granted, apart from a few read-only status routes.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

const MAX_ENTRIES: usize = 16;
const MAX_ROUTES: usize = 32;
const MAX_TITLE: usize = 64;
const MAX_SEGMENTS: usize = 12;

/// A page or block: shown under `title`, loaded from `path` in the module.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub path: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    Get,
    Post,
}
impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

/// A coordinator route a module's pages call: `/api/...`, where a
/// `{name}` segment stands for any one plain segment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub method: Method,
    pub path: String,
}

/// Routes a module page never reaches, granted or not: granting, sign-in
/// material, choosing dashboards and minting page tokens, restarting and
/// updating, and invitations.
pub const NEVER: &[&str] = &[
    "/api/commands/standing-grants",
    "/api/commands/principals",
    "/api/commands/credentials",
    "/api/commands/ui",
    "/api/restart",
    "/api/update",
    "/api/network/invite",
    "/api/commands/setup",
];

/// Read-only status routes every module page may call without a grant.
pub const DEFAULT_READ: &[&str] = &[
    "/api/status",
    "/api/events",
    "/api/world",
    "/api/node/status",
    "/api/capabilities",
    "/api/ui",
    "/api/update/status",
    "/api/assistant/status",
];

fn plain(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 128
        && !segment.starts_with('.')
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn parameter(segment: &str) -> bool {
    segment
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .is_some_and(|name| {
            !name.is_empty()
                && name.len() <= 32
                && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')
        })
}

/// Whether `path` is one of the never-reachable routes or below one.
pub fn never(path: &str) -> bool {
    NEVER
        .iter()
        .any(|n| path == *n || path.strip_prefix(n).is_some_and(|rest| rest.starts_with('/')))
}

/// Whether a request path fits a declared route template.
pub fn matches(template: &str, path: &str) -> bool {
    let (mut template, mut path) = (template.split('/'), path.split('/'));
    loop {
        match (template.next(), path.next()) {
            (None, None) => return true,
            (Some(t), Some(p)) if parameter(t) && plain(p) => {}
            (Some(t), Some(p)) if t == p => {}
            _ => return false,
        }
    }
}

impl Route {
    fn validate(&self) -> Result<()> {
        let Some(rest) = self.path.strip_prefix("/api/") else {
            bail!("module API routes start with /api/")
        };
        let segments = rest.split('/').collect::<Vec<_>>();
        ensure!(
            segments.len() <= MAX_SEGMENTS
                && segments.iter().all(|s| plain(s) || parameter(s)),
            "module API route {} is not a plain route",
            self.path
        );
        ensure!(
            !never(&self.path),
            "module pages never call {}",
            self.path
        );
        Ok(())
    }
}

fn validate_entry(entry: &Entry) -> Result<()> {
    ensure!(
        !entry.id.is_empty()
            && entry.id.len() <= 32
            && entry
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
        "page and block ids are lowercase letters, digits and -"
    );
    let title = entry.title.trim();
    ensure!(
        !title.is_empty()
            && entry.title.chars().count() <= MAX_TITLE
            && !entry.title.chars().any(char::is_control),
        "page and block titles are 1 to {MAX_TITLE} printable characters"
    );
    let segments = entry.path.split('/').collect::<Vec<_>>();
    ensure!(
        segments.len() <= 16
            && segments.iter().all(|s| plain(s))
            && entry.path.ends_with(".html"),
        "page and block paths are .html files inside the module"
    );
    Ok(())
}

/// Check a manifest's pages, blocks and routes.
pub fn validate(pages: &[Entry], blocks: &[Entry], routes: &[Route]) -> Result<()> {
    ensure!(
        pages.len() <= MAX_ENTRIES && blocks.len() <= MAX_ENTRIES,
        "a module lists at most {MAX_ENTRIES} pages and {MAX_ENTRIES} blocks"
    );
    ensure!(
        routes.len() <= MAX_ROUTES,
        "a module lists at most {MAX_ROUTES} API routes"
    );
    for list in [pages, blocks] {
        let mut ids = std::collections::BTreeSet::new();
        for entry in list {
            validate_entry(entry)?;
            ensure!(ids.insert(&entry.id), "page and block ids are unique");
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for route in routes {
        route.validate()?;
        ensure!(
            seen.insert((route.method, &route.path)),
            "module API routes are listed once"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(method: Method, path: &str) -> Route {
        Route {
            method,
            path: path.into(),
        }
    }

    #[test]
    fn routes_are_plain_and_never_reach_owner_only_ones() {
        assert!(matches("/api/jobs/{id}", "/api/jobs/abc-1"));
        assert!(!matches("/api/jobs/{id}", "/api/jobs/abc/def"));
        assert!(!matches("/api/jobs/{id}", "/api/jobs/"));
        assert!(!matches("/api/jobs", "/api/jobs/x"));
        assert!(!matches("/api/jobs/{id}", "/api/jobs/.."));
        assert!(never("/api/commands/ui/module-token"));
        assert!(never("/api/update/apply"));
        assert!(!never("/api/update-notes"));
        let ok = [route(Method::Get, "/api/jobs/{id}")];
        validate(&[], &[], &ok).unwrap();
        for bad in [
            route(Method::Post, "/api/commands/standing-grants"),
            route(Method::Get, "/api/commands/ui"),
            route(Method::Post, "/api/commands/ui/module-token"),
            route(Method::Get, "/app/x"),
            route(Method::Get, "/api/../restart"),
            route(Method::Get, "/api/jobs/{Id}"),
        ] {
            assert!(validate(&[], &[], &[bad.clone()]).is_err(), "{bad:?}");
        }
        let twice = [ok[0].clone(), ok[0].clone()];
        assert!(validate(&[], &[], &twice).is_err());
    }

    #[test]
    fn pages_are_html_files_inside_the_module() {
        let page = |id: &str, title: &str, path: &str| Entry {
            id: id.into(),
            title: title.into(),
            path: path.into(),
        };
        validate(&[page("camera", "Camera", "pages/camera.html")], &[], &[]).unwrap();
        for bad in [
            page("Camera", "Camera", "camera.html"),
            page("camera", "", "camera.html"),
            page("camera", "Camera", "../camera.html"),
            page("camera", "Camera", "camera.js"),
            page("camera", "Camera", "/camera.html"),
        ] {
            assert!(validate(&[bad], &[], &[]).is_err());
        }
    }
}
