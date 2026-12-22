//! Short-lived tokens for module pages (docs/MODULE-PAGES.md).
//!
//! The dashboard asks for a token when it opens a module's page in a
//! sandboxed frame and attaches it to every call it makes for that page.
//! A call carrying a token is let through only on a route the module's
//! manifest lists (from a fixed list of reads), and beyond a short status
//! only while the owner has granted the module's principal `module_api`.
//! That principal is derived from the module's id and its route list, so a
//! grant does not carry over to a module that lists other routes.
use eefn::module_pages::{self, Method};
use eefn::modules::Manifest;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// The request header a module page's calls carry.
pub const HEADER: &str = "x-eef-module-token";
/// How long a token lasts.
pub const TTL_MS: u64 = 10 * 60 * 1000;
const MAX_TOKENS: usize = 256;

/// The principal a module's pages act as: a UUID derived from its id and
/// its route list, so standing grants can name it (`eef standing-grants add
/// --principal ...`) and a changed route list needs a new grant.
pub fn principal_id(manifest: &Manifest) -> String {
    let routes = module_pages::routes_digest(&manifest.api_routes);
    let digest = Sha256::digest(format!("eef module principal:{}:{routes}", manifest.id));
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // A version 8 (custom) UUID with the RFC 4122 variant.
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).to_string()
}

#[derive(Default)]
pub struct Tokens {
    /// By SHA-256 of the token: the module and when it expires.
    issued: Mutex<BTreeMap<[u8; 32], (String, u64)>>,
}

fn key(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

impl Tokens {
    /// A new token for `module_id`, and when it expires.
    pub fn issue(&self, module_id: &str, now: u64) -> (String, u64) {
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let expires = now.saturating_add(TTL_MS);
        let mut issued = self.issued.lock().unwrap_or_else(|p| p.into_inner());
        issued.retain(|_, (_, until)| *until > now);
        while issued.len() >= MAX_TOKENS {
            let oldest = issued
                .iter()
                .min_by_key(|(_, (_, until))| *until)
                .map(|(k, _)| *k);
            match oldest {
                Some(oldest) => issued.remove(&oldest),
                None => break,
            };
        }
        issued.insert(key(&token), (module_id.to_owned(), expires));
        (token, expires)
    }

    /// The module a token was issued to, while it has not expired.
    pub fn module(&self, token: &str, now: u64) -> Option<String> {
        if token.len() != 64 {
            return None;
        }
        let issued = self.issued.lock().unwrap_or_else(|p| p.into_inner());
        issued
            .get(&key(token))
            .filter(|(_, until)| *until > now)
            .map(|(module, _)| module.clone())
    }
}

/// Whether a module page's call may go through; the refusal says why.
pub fn allowed(
    manifest: Option<&Manifest>,
    method: &str,
    path: &str,
    granted: bool,
) -> Result<(), &'static str> {
    let Some(manifest) = manifest else {
        return Err("the module is not installed");
    };
    let method = match method {
        "GET" | "HEAD" => Method::Get,
        "POST" => Method::Post,
        _ => return Err("module pages only read and post"),
    };
    let declared = manifest.api_routes.iter().any(|route| {
        route.method == method
            && module_pages::listable(route)
            && module_pages::matches(&route.path, path)
    });
    if !declared {
        return Err("the module's manifest does not list this route");
    }
    let default = method == Method::Get && path == module_pages::STATUS_ROUTE;
    if !default && !granted {
        return Err("the owner has not granted this module module_api");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn module() -> Manifest {
        serde_json::from_value(json!({"schema_version":1,"id":"someone.camera",
            "version":"1.0.0","kind":"ui.dashboard","min_engine":"0.5.0",
            "pages":[{"id":"camera","title":"Camera","path":"camera.html"}],
            "api_routes":[{"method":"GET","path":"/api/commands/module-status"},
                {"method":"GET","path":"/api/status"},
                {"method":"GET","path":"/api/jobs/{id}"}]}))
        .unwrap()
    }

    #[test]
    fn a_token_reaches_only_declared_and_granted_routes() {
        let m = module();
        m.validate().unwrap();
        let m = Some(&m);
        // The short status needs no grant; the rest needs module_api.
        let status = "/api/commands/module-status";
        assert_eq!(allowed(m, "GET", status, false), Ok(()));
        assert!(allowed(m, "GET", "/api/status", false).is_err());
        assert!(allowed(m, "GET", "/api/jobs/j1", false).is_err());
        assert_eq!(allowed(m, "GET", "/api/jobs/j1", true), Ok(()));
        assert_eq!(allowed(m, "GET", "/api/status", true), Ok(()));
        // Not declared, the wrong method, or never listable: never.
        assert!(allowed(m, "GET", "/api/world", true).is_err());
        assert!(allowed(m, "GET", "/api/events", true).is_err());
        assert!(allowed(m, "GET", "/api/jobs/j1/x", true).is_err());
        assert!(allowed(m, "POST", "/api/status", true).is_err());
        assert!(allowed(m, "DELETE", "/api/jobs/j1", true).is_err());
        assert!(allowed(m, "POST", "/api/commands/ui/module-token", true).is_err());
        assert!(allowed(m, "POST", "/api/commands/standing-grants", true).is_err());
        assert!(allowed(None, "GET", "/api/status", true).is_err());
        // A manifest that slipped an unlistable route past validation
        // still reaches nothing through it.
        let mut wide = module();
        wide.api_routes.push(eefn::module_pages::Route {
            method: Method::Get,
            path: "/api/{any}".into(),
        });
        assert!(allowed(Some(&wide), "GET", "/api/events", true).is_err());
    }

    #[test]
    fn tokens_expire_and_unknown_ones_are_refused() {
        let tokens = Tokens::default();
        let (token, expires) = tokens.issue("someone.camera", 1_000);
        assert_eq!(expires, 1_000 + TTL_MS);
        assert_eq!(
            tokens.module(&token, 2_000).as_deref(),
            Some("someone.camera")
        );
        assert_eq!(tokens.module(&token, expires), None, "expired");
        assert_eq!(tokens.module(&"0".repeat(64), 2_000), None);
        assert_eq!(tokens.module("short", 2_000), None);
        let (other, _) = tokens.issue("someone.camera", 1_000);
        assert_ne!(token, other);
    }

    #[test]
    fn module_principals_follow_the_id_and_route_list() {
        let m = module();
        let id = principal_id(&m);
        eefn::principal::validate_id(&id).unwrap();
        assert_eq!(id, principal_id(&module()));
        let mut other = module();
        other.id = "someone.other".into();
        assert_ne!(id, principal_id(&other));
        let mut wider = module();
        wider.api_routes.push(eefn::module_pages::Route {
            method: Method::Get,
            path: "/api/world".into(),
        });
        assert_ne!(id, principal_id(&wider), "a changed list needs a new grant");
    }
}
