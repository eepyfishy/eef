//! What a dashboard module adds to the dashboard: pages, smaller blocks,
//! and the coordinator API routes those pages call (docs/MODULE-PAGES.md).
//! The dashboard shows each page in a sandboxed frame; the coordinator lets
//! a page's calls through only on routes listed here, which must come from
//! a fixed list of reads, and beyond a short status only those the owner
//! granted.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

const MAX_ENTRIES: usize = 16;
const MAX_ROUTES: usize = 32;
const MAX_TITLE: usize = 64;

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

/// Every route a module page may ever call; new routes start closed. All
/// are reads. A module lists the ones it needs, exactly as written here.
pub const ROUTES: &[(Method, &str)] = &[
    (Method::Get, STATUS_ROUTE),
    (Method::Get, "/api/status"),
    (Method::Get, "/api/world"),
    (Method::Get, "/api/node/status"),
    (Method::Get, "/api/capabilities"),
    (Method::Get, "/api/update/status"),
    (Method::Get, "/api/assistant/status"),
    (Method::Get, "/api/jobs"),
    (Method::Get, "/api/jobs/{id}"),
    (Method::Get, "/api/tasks"),
    (Method::Get, "/api/commands/graphs"),
    (Method::Get, "/api/commands/node-groups"),
    (Method::Get, "/api/commands/node-names"),
    (Method::Get, "/api/commands/node-ratings"),
];

/// The one route a module page may call without a grant: a short status
/// with no names, addresses or notices.
pub const STATUS_ROUTE: &str = "/api/commands/module-status";

/// Whether a module may list this route.
pub fn listable(route: &Route) -> bool {
    ROUTES
        .iter()
        .any(|(method, path)| *method == route.method && *path == route.path)
}

/// A digest of a module's route list, in a fixed order: a grant made for
/// one list does not carry over to a changed one.
pub fn routes_digest(routes: &[Route]) -> String {
    use sha2::Digest;
    let mut sorted = routes
        .iter()
        .map(|r| format!("{} {}", r.method.as_str(), r.path))
        .collect::<Vec<_>>();
    sorted.sort();
    format!("{:x}", sha2::Sha256::digest(sorted.join("\n")))
}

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
        ensure!(
            listable(self),
            "module pages cannot call {} {}",
            self.method.as_str(),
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
        segments.len() <= 16 && segments.iter().all(|s| plain(s)) && entry.path.ends_with(".html"),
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
    fn modules_list_only_allowed_routes_exactly() {
        assert!(matches("/api/jobs/{id}", "/api/jobs/abc-1"));
        assert!(!matches("/api/jobs/{id}", "/api/jobs/abc/def"));
        assert!(!matches("/api/jobs/{id}", "/api/jobs/"));
        assert!(!matches("/api/jobs", "/api/jobs/x"));
        assert!(!matches("/api/jobs/{id}", "/api/jobs/.."));
        let ok = [route(Method::Get, "/api/jobs/{id}")];
        validate(&[], &[], &ok).unwrap();
        for bad in [
            route(Method::Post, "/api/commands/standing-grants"),
            route(Method::Get, "/api/commands/ui"),
            route(Method::Post, "/api/commands/ui/module-token"),
            route(Method::Get, "/api/events"),
            route(Method::Post, "/api/commands/chat"),
            route(Method::Post, "/api/jobs/{id}"),
            route(Method::Get, "/api/jobs/{job}"),
            route(Method::Get, "/api/{any}"),
            route(Method::Get, "/api/{a}/{b}"),
            route(Method::Get, "/api/jobs/"),
            route(Method::Get, "/app/x"),
        ] {
            assert!(validate(&[], &[], &[bad.clone()]).is_err(), "{bad:?}");
        }
        let twice = [ok[0].clone(), ok[0].clone()];
        assert!(validate(&[], &[], &twice).is_err());
    }

    #[test]
    fn every_allowed_route_is_a_registered_read() {
        let spec: serde_json::Value =
            serde_json::from_str(include_str!("../../../docs/api/v1/routes.json")).unwrap();
        let registered = spec["routes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["method"].as_str().unwrap(), r["path"].as_str().unwrap()))
            .collect::<Vec<_>>();
        for (method, path) in ROUTES {
            assert_eq!(*method, Method::Get, "{path}");
            assert!(registered.contains(&(method.as_str(), path)), "{path}");
        }
    }

    #[test]
    fn a_changed_route_list_has_another_digest() {
        let one = [route(Method::Get, "/api/status")];
        let two = [
            route(Method::Get, "/api/world"),
            route(Method::Get, "/api/status"),
        ];
        let same = [
            route(Method::Get, "/api/status"),
            route(Method::Get, "/api/world"),
        ];
        assert_ne!(routes_digest(&one), routes_digest(&two));
        assert_eq!(
            routes_digest(&two),
            routes_digest(&same),
            "order does not matter"
        );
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
