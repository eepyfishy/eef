//! Live model state pushed by an eef node, with sequence numbers.
//!
//! Sent only to a coordinator that offers `model_state_updates` in its auth
//! reply, inside the existing same-session registration refresh. Older
//! coordinators never receive it, and older nodes never send it: both keep the
//! plain `models` registration. The coordinator ignores a snapshot whose
//! sequence number is not newer than the last one from the same session.
//!
//! Ownership is explicit: eefn starts and stops its llama.cpp models
//! (`owned`); Ollama runs its own models, which eefn only observes
//! (`observed_not_owned`), so eef never claims to load, stop or budget them.
use crate::model_metadata::{ModelAvailability, ModelLifecycle};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const OFFER_FIELD: &str = "model_state_updates";
pub const REGISTRATION_FIELD: &str = "model_state";
pub const MAX_MODELS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ownership {
    Owned,
    ObservedNotOwned,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelState {
    pub backend: String,
    pub model_id: String,
    /// Exact lifecycle (including unloading), when known.
    pub lifecycle: Option<ModelLifecycle>,
    pub availability: Option<ModelAvailability>,
    pub ownership: Ownership,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub schema_version: u32,
    /// Increases with every snapshot sent on one session, starting at 1.
    pub seq: u64,
    pub models: Vec<ModelState>,
}

fn name_valid(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

impl Snapshot {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.schema_version == 1, "unsupported model state schema");
        ensure!(self.seq >= 1, "model state sequence starts at 1");
        ensure!(
            self.models.len() <= MAX_MODELS,
            "too many models in model state"
        );
        let mut seen = BTreeSet::new();
        for model in &self.models {
            ensure!(
                name_valid(&model.backend, 32)
                    && model
                        .backend
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
                "invalid model backend"
            );
            ensure!(name_valid(&model.model_id, 256), "invalid model id");
            ensure!(
                seen.insert((&model.backend, &model.model_id)),
                "duplicate model in model state"
            );
            ensure!(
                model.backend != "ollama" || model.ownership == Ownership::ObservedNotOwned,
                "Ollama models are observed, never owned by eef"
            );
        }
        Ok(())
    }

    /// Parse and validate a snapshot from a registration; None when absent.
    pub fn from_registration(message: &Value) -> Option<Result<Self>> {
        message.get(REGISTRATION_FIELD).map(|value| {
            let snapshot: Self = serde_json::from_value(value.clone())?;
            snapshot.validate()?;
            Ok(snapshot)
        })
    }
}

/// The models of a registration, with exact lifecycles for owned models.
pub fn states(models: &[Value], exact: &BTreeMap<String, ModelLifecycle>) -> Vec<ModelState> {
    let mut states = models
        .iter()
        .filter_map(|model| {
            let backend = model.get("backend")?.as_str()?.to_owned();
            let model_id = model.get("model_id")?.as_str()?.to_owned();
            let metadata = model.get("model_metadata");
            let reported = |field: &str| {
                metadata
                    .and_then(|m| m.get(field))
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
            };
            let owned = backend == "llamacpp";
            Some(ModelState {
                lifecycle: owned
                    .then(|| exact.get(&model_id).copied())
                    .flatten()
                    .or_else(|| reported("lifecycle")),
                availability: reported("availability"),
                ownership: if owned {
                    Ownership::Owned
                } else {
                    Ownership::ObservedNotOwned
                },
                backend,
                model_id,
            })
        })
        .filter(|state| name_valid(&state.backend, 32) && name_valid(&state.model_id, 256))
        .collect::<Vec<_>>();
    states.sort_by(|a, b| (&a.backend, &a.model_id).cmp(&(&b.backend, &b.model_id)));
    states.dedup_by(|a, b| a.backend == b.backend && a.model_id == b.model_id);
    states.truncate(MAX_MODELS);
    states
}

/// One session's sender: adds a snapshot to registrations when offered.
#[derive(Debug, Default)]
pub struct Publisher {
    offered: bool,
    seq: u64,
    last: Option<Vec<ModelState>>,
}

impl Publisher {
    /// From the coordinator's auth reply.
    pub fn new(reply: &Value) -> Self {
        Self {
            offered: reply[OFFER_FIELD]["schema_version"] == 1,
            ..Self::default()
        }
    }
    pub fn offered(&self) -> bool {
        self.offered
    }
    /// The state differs from the last one sent.
    pub fn changed(&self, states: &[ModelState]) -> bool {
        self.offered && self.last.as_deref() != Some(states)
    }
    /// Add the next snapshot to a registration about to be sent.
    pub fn decorate(&mut self, mut registration: Value, states: Vec<ModelState>) -> Value {
        if self.offered {
            self.seq += 1;
            registration[REGISTRATION_FIELD] = serde_json::json!(Snapshot {
                schema_version: 1,
                seq: self.seq,
                models: states.clone(),
            });
            self.last = Some(states);
        }
        registration
    }
}

/// The coordinator's view: the latest snapshot per node.
#[derive(Debug, Default)]
pub struct Tracker {
    nodes: std::collections::HashMap<String, (u64, Vec<ModelState>)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Changed,
    Unchanged,
    /// Not newer than the last snapshot of this session; ignored.
    Stale,
}

impl Tracker {
    /// Apply a snapshot. A new session restarts the sequence.
    pub fn apply(&mut self, node: &str, snapshot: &Snapshot, new_session: bool) -> Outcome {
        match self.nodes.get_mut(node) {
            Some((seq, _)) if !new_session && snapshot.seq <= *seq => Outcome::Stale,
            Some((seq, models)) => {
                *seq = snapshot.seq;
                if *models == snapshot.models {
                    Outcome::Unchanged
                } else {
                    *models = snapshot.models.clone();
                    Outcome::Changed
                }
            }
            None => {
                self.nodes
                    .insert(node.to_owned(), (snapshot.seq, snapshot.models.clone()));
                Outcome::Changed
            }
        }
    }
    /// Forget a node that disconnected. True when it had reported state.
    pub fn remove(&mut self, node: &str) -> bool {
        self.nodes.remove(node).is_some()
    }
    pub fn models(&self, node: &str) -> Option<&[ModelState]> {
        self.nodes.get(node).map(|(_, models)| models.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn models() -> Vec<Value> {
        vec![
            json!({"backend":"ollama","model_id":"llama3","model_metadata":{"lifecycle":"ready","availability":"available"}}),
            json!({"backend":"llamacpp","model_id":"qwen","model_metadata":{"lifecycle":"loading","availability":"unavailable"}}),
        ]
    }

    #[test]
    fn ollama_is_observed_and_owned_models_report_exact_lifecycle() {
        let exact = BTreeMap::from([("qwen".to_owned(), ModelLifecycle::Unloading)]);
        let states = states(&models(), &exact);
        assert_eq!(states[0].backend, "llamacpp");
        assert_eq!(states[0].ownership, Ownership::Owned);
        assert_eq!(states[0].lifecycle, Some(ModelLifecycle::Unloading));
        assert_eq!(states[1].ownership, Ownership::ObservedNotOwned);
        assert_eq!(states[1].lifecycle, Some(ModelLifecycle::Ready));
        let owned_ollama = Snapshot {
            schema_version: 1,
            seq: 1,
            models: vec![ModelState {
                ownership: Ownership::Owned,
                ..states[1].clone()
            }],
        };
        assert!(owned_ollama.validate().is_err());
    }

    #[test]
    fn snapshots_are_sent_only_when_offered_with_increasing_sequence() {
        let states = states(&models(), &BTreeMap::new());
        let mut old = Publisher::new(&json!({"type":"ok"}));
        assert!(!old.changed(&states));
        assert!(
            old.decorate(json!({}), states.clone())
                .get(REGISTRATION_FIELD)
                .is_none()
        );
        let mut publisher = Publisher::new(&json!({"model_state_updates":{"schema_version":1}}));
        assert!(publisher.changed(&states));
        let first = publisher.decorate(json!({"type":"register"}), states.clone());
        let second = publisher.decorate(json!({"type":"register"}), states.clone());
        assert!(!publisher.changed(&states));
        let first = Snapshot::from_registration(&first).unwrap().unwrap();
        let second = Snapshot::from_registration(&second).unwrap().unwrap();
        assert_eq!((first.seq, second.seq), (1, 2));
        assert!(Snapshot::from_registration(&json!({})).is_none());
    }

    #[test]
    fn the_coordinator_ignores_older_snapshots_within_a_session() {
        let snap = |seq, lifecycle| Snapshot {
            schema_version: 1,
            seq,
            models: vec![ModelState {
                backend: "llamacpp".into(),
                model_id: "qwen".into(),
                lifecycle: Some(lifecycle),
                availability: None,
                ownership: Ownership::Owned,
            }],
        };
        let mut tracker = Tracker::default();
        assert_eq!(
            tracker.apply("pc", &snap(1, ModelLifecycle::Loading), true),
            Outcome::Changed
        );
        assert_eq!(
            tracker.apply("pc", &snap(2, ModelLifecycle::Loading), false),
            Outcome::Unchanged
        );
        assert_eq!(
            tracker.apply("pc", &snap(4, ModelLifecycle::Ready), false),
            Outcome::Changed
        );
        assert_eq!(
            tracker.apply("pc", &snap(3, ModelLifecycle::Unloading), false),
            Outcome::Stale
        );
        assert_eq!(
            tracker.models("pc").unwrap()[0].lifecycle,
            Some(ModelLifecycle::Ready)
        );
        // A reconnect starts a new sequence.
        assert_eq!(
            tracker.apply("pc", &snap(1, ModelLifecycle::Unloading), true),
            Outcome::Changed
        );
        assert!(tracker.remove("pc"));
        assert!(!tracker.remove("pc"));
    }

    #[test]
    fn invalid_snapshots_are_refused() {
        for bad in [
            json!({"schema_version":2,"seq":1,"models":[]}),
            json!({"schema_version":1,"seq":0,"models":[]}),
            json!({"schema_version":1,"seq":1,"models":[],"extra":1}),
            json!({"schema_version":1,"seq":1,"models":[
                {"backend":"llamacpp","model_id":"a","lifecycle":null,"availability":null,"ownership":"owned"},
                {"backend":"llamacpp","model_id":"a","lifecycle":null,"availability":null,"ownership":"owned"}]}),
            json!({"schema_version":1,"seq":1,"models":[
                {"backend":"Bad","model_id":"a","lifecycle":null,"availability":null,"ownership":"owned"}]}),
        ] {
            assert!(
                Snapshot::from_registration(&json!({"model_state":bad}))
                    .unwrap()
                    .is_err(),
                "{bad}"
            );
        }
    }
}
