//! The module API registry (docs/MODULE-APIS.md). A module declares the APIs
//! it offers in its manifest: each is named inside the module's namespace
//! (`someone.forecast` or `someone.weather.forecast` for module
//! `someone.weather`), so a module cannot take another publisher's names; it
//! is versioned and describes its operations. The registry is built from the enabled modules.
//! Two enabled modules may not offer the same API name at the same major
//! version: enabling the second is refused and names the first, and the
//! owner decides which to keep. Declaring an API grants nothing; calls still
//! go through permissions and grants.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_APIS: usize = 32;
const MAX_OPERATIONS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Api {
    /// `<namespace>.<name>[.<name>]`, lowercase, in the module's namespace.
    pub name: String,
    /// Numeric, `1.2` or `1.2.0`; the first number is the major version.
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub operations: Vec<Operation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// A JSON Schema for the input, if the module gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<serde_json::Value>,
}

fn simple_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.starts_with(|c: char| c.is_ascii_lowercase())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

pub fn major(version: &str) -> Option<u64> {
    if !crate::gpu_sensors::version_like(version) {
        return None;
    }
    version.split('.').next()?.parse().ok()
}

impl Api {
    /// Checks one API as declared by module `module_id`.
    pub fn validate(&self, module_id: &str) -> Result<()> {
        let namespace = module_id.split('.').next().unwrap_or_default();
        let Some(own) = self
            .name
            .strip_prefix(namespace)
            .and_then(|rest| rest.strip_prefix('.'))
        else {
            bail!(
                "module {module_id} can only offer APIs in its namespace, {namespace}.<name>, not {}",
                self.name
            )
        };
        ensure!(
            own.split('.').count() <= 3 && own.split('.').all(simple_name),
            "invalid API name {}",
            self.name
        );
        ensure!(
            major(&self.version).is_some(),
            "API {} needs a numeric version",
            self.name
        );
        ensure!(
            self.description.len() <= 1000,
            "API {} description is too long",
            self.name
        );
        ensure!(
            !self.operations.is_empty() && self.operations.len() <= MAX_OPERATIONS,
            "API {} needs 1 to {MAX_OPERATIONS} operations",
            self.name
        );
        let mut names = std::collections::BTreeSet::new();
        for operation in &self.operations {
            ensure!(
                simple_name(&operation.name),
                "invalid operation {} in {}",
                operation.name,
                self.name
            );
            ensure!(
                names.insert(&operation.name),
                "operation {} appears twice in {}",
                operation.name,
                self.name
            );
            for schema in [&operation.input, &operation.output].into_iter().flatten() {
                ensure!(
                    schema.is_object() && serde_json::to_vec(schema)?.len() <= 16 * 1024,
                    "operation {} in {} has an invalid schema",
                    operation.name,
                    self.name
                );
            }
        }
        Ok(())
    }
}

/// Checks a module's declared APIs together.
pub fn validate_all(module_id: &str, apis: &[Api]) -> Result<()> {
    ensure!(
        apis.len() <= MAX_APIS,
        "module {module_id} offers too many APIs"
    );
    let mut seen = std::collections::BTreeSet::new();
    for api in apis {
        api.validate(module_id)?;
        ensure!(
            seen.insert((api.name.clone(), major(&api.version))),
            "module {module_id} offers {} {} twice",
            api.name,
            api.version
        );
    }
    Ok(())
}

/// Which enabled module already offers one of `module`'s APIs at the same
/// major version, if any.
pub fn clash<'a>(
    module: &str,
    apis: &[Api],
    enabled: impl Iterator<Item = (&'a str, &'a [Api])>,
) -> Option<(String, String)> {
    for (other, offered) in enabled {
        if other == module {
            continue;
        }
        for api in apis {
            if offered
                .iter()
                .any(|o| o.name == api.name && major(&o.version) == major(&api.version))
            {
                return Some((other.to_owned(), api.name.clone()));
            }
        }
    }
    None
}

/// The registry: API name -> its versions, each with the module offering it.
pub fn registry<'a>(
    enabled: impl Iterator<Item = (&'a str, &'a [Api])>,
) -> BTreeMap<String, Vec<serde_json::Value>> {
    let mut out: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
    for (module, apis) in enabled {
        for api in apis {
            out.entry(api.name.clone())
                .or_default()
                .push(serde_json::json!({
                "version":api.version,"module":module,"description":api.description,
                "operations":api.operations}));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn api(name: &str, version: &str) -> Api {
        serde_json::from_value(json!({"name":name,"version":version,
            "operations":[{"name":"get","input":{"type":"object"}}]}))
        .unwrap()
    }

    #[test]
    fn apis_are_named_inside_their_module_and_versioned() {
        validate_all("someone.weather", &[api("someone.weather.forecast", "1.0")]).unwrap();
        for (name, version) in [
            ("other.weather.forecast", "1.0"),
            ("someonex.forecast", "1.0"),
            ("someone.weather.Forecast", "1.0"),
            ("someone..forecast", "1.0"),
            ("someone.weather.forecast", "v1"),
        ] {
            assert!(
                validate_all("someone.weather", &[api(name, version)]).is_err(),
                "{name}"
            );
        }
        assert!(
            validate_all(
                "someone.weather",
                &[
                    api("someone.weather.forecast", "1.0"),
                    api("someone.weather.forecast", "1.4")
                ]
            )
            .is_err(),
            "same major twice"
        );
    }

    #[test]
    fn the_same_api_and_major_from_two_modules_clashes() {
        validate_all(
            "someone.weather-fork",
            &[api("someone.weather.forecast", "1.3")],
        )
        .unwrap();
        let first = vec![api("someone.weather.forecast", "1.0")];
        let same = vec![api("someone.weather.forecast", "1.3")];
        let next_major = vec![api("someone.weather.forecast", "2.0")];
        let enabled = [("someone.weather", first.as_slice())];
        assert_eq!(
            clash(
                "someone.weather-fork",
                &same,
                enabled.iter().map(|(m, a)| (*m, *a))
            ),
            Some(("someone.weather".into(), "someone.weather.forecast".into()))
        );
        assert_eq!(
            clash(
                "someone.weather-fork",
                &next_major,
                enabled.iter().map(|(m, a)| (*m, *a))
            ),
            None
        );
        let registry = registry(enabled.iter().map(|(m, a)| (*m, *a)));
        assert_eq!(
            registry["someone.weather.forecast"][0]["module"],
            "someone.weather"
        );
    }
}
