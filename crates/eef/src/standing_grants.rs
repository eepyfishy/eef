//! Standing grants and the safe auto-grant list (v0.5 slice 1).
//!
//! A principal's request still needs approval. Two things can give it without
//! asking each time, and only for the one plan that request saved:
//!
//! - a standing grant the owner created for that principal and one class of
//!   capability (optionally one eef node), with an expiry (24 h by default);
//! - the safe list, when the owner has turned auto-granting on (it starts off):
//!   every part of the plan is in a class on the list.
//!
//! Never automatic, whatever the setting: creating or widening grants, editing
//! the safe list, turning auto-granting on, pairing and owner-marking nodes.
//! Those are owner commands on the coordinator's loopback API only; no eef
//! node submission, signed or not, reaches them. Work on borrowed eef nodes is
//! never auto-granted. Every auto-grant is journaled, published and checked
//! again before execution, so revoking a grant or turning auto-granting off
//! stops runs that were granted but not yet started.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const MAX_STANDING_GRANTS: usize = 256;
pub const MAX_AUTO_GRANTS: usize = 10_000;
pub const DEFAULT_GRANT_HOURS: u64 = 24;
pub const MAX_GRANT_HOURS: u64 = 24 * 30;
/// Validity of the approval an auto-grant records (24 h by default, the
/// protocol's longest approval).
pub const AUTO_APPROVAL_VALIDITY_MS: u64 = crate::request_approval::MAX_APPROVAL_VALIDITY_MS;
/// The eef node defaults for one execution grant.
pub const AUTO_MAX_EXECUTION_MS: u64 = eefn::grants::MAX_DURATION_MS;
pub const AUTO_MAX_RESULT_BYTES: usize = 64 * 1024;

/// What a part of a plan does, for granting purposes.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
#[value(rename_all = "snake_case")]
pub enum Class {
    /// Status, health, metrics and logs.
    StatusRead,
    /// Text inference with an installed model on an owner-controlled eef node.
    TextInference,
    /// Camera, microphone, screen capture and image analysis.
    Capture,
    /// Reading, writing or listing files.
    Files,
    /// Starting processes, launching or controlling applications, input.
    ProcessControl,
    /// Network requests, wake-on-LAN, transfers between eef nodes.
    Network,
    /// Setting or clearing a PC's hardware tier (docs/RESOURCE-GROUPS.md).
    NodeRating,
    /// A module's dashboard pages calling the routes its manifest lists
    /// (docs/MODULE-PAGES.md).
    ModuleApi,
    /// Sensors, sound output, speech and anything not classified above.
    Other,
}

impl Class {
    pub const ALL: [Class; 9] = [
        Class::StatusRead,
        Class::TextInference,
        Class::Capture,
        Class::Files,
        Class::ProcessControl,
        Class::Network,
        Class::NodeRating,
        Class::ModuleApi,
        Class::Other,
    ];
    /// The design's "safe" column, for the classes that exist today.
    pub const DEFAULT_SAFE: [Class; 2] = [Class::StatusRead, Class::TextInference];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::StatusRead => "status_read",
            Self::TextInference => "text_inference",
            Self::Capture => "capture",
            Self::Files => "files",
            Self::ProcessControl => "process_control",
            Self::Network => "network",
            Self::NodeRating => "node_rating",
            Self::ModuleApi => "module_api",
            Self::Other => "other",
        }
    }
    pub fn parse(value: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|class| class.as_str() == value)
            .ok_or_else(|| anyhow::anyhow!("Unknown capability class '{value}'"))
    }
}

/// The class of one capability. Total: an unknown capability is `Other`.
pub fn classify(capability: &str) -> Class {
    match capability {
        "system.info" | "system.ping" => Class::StatusRead,
        "llm.infer" => Class::TextInference,
        "camera.capture" | "audio.capture" | "screen.capture" | "vlm.analyze" => Class::Capture,
        "filesystem" => Class::Files,
        "process.exec" | "application.control" | "input.control" | "pipeline.run" => {
            Class::ProcessControl
        }
        "http.request" | "network.wol" | "peer.transfer" => Class::Network,
        crate::node_ratings::SET_CAPABILITY => Class::NodeRating,
        _ => Class::Other,
    }
}

/// One part of a plan as granting sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub capability: String,
    pub node_id: String,
    /// Recorded owner-controlled under enforced node trust.
    pub owner_controlled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StandingGrant {
    pub grant_id: String,
    pub principal_id: String,
    pub class: Class,
    pub node_id: Option<String>,
    pub created_ms: u64,
    pub expires_ms: u64,
    pub max_runs: Option<u64>,
    pub runs: u64,
    pub revoked_ms: Option<u64>,
}

impl StandingGrant {
    pub fn active(&self, now: u64) -> bool {
        self.revoked_ms.is_none()
            && now < self.expires_ms
            && self.max_runs.is_none_or(|max| self.runs < max)
    }
    fn covers(&self, principal: &str, part: &Part, now: u64) -> bool {
        self.active(now)
            && self.principal_id == principal
            && self.class == classify(&part.capability)
            && self
                .node_id
                .as_ref()
                .is_none_or(|node| *node == part.node_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Settings {
    pub enabled: bool,
    pub safe: BTreeSet<Class>,
    pub changed_ms: Option<u64>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            safe: Class::DEFAULT_SAFE.into_iter().collect(),
            changed_ms: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Basis {
    StandingGrant {
        grant_ids: Vec<String>,
    },
    SafeList,
    /// The requesting eef node's role allows work (crate::roles). Its
    /// `principal_id` is empty when no principal signed the request.
    Role {
        node_id: String,
        role: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AutoGrant {
    pub auto_grant_id: String,
    pub principal_id: String,
    pub plan_id: String,
    pub basis: Basis,
    pub classes: Vec<Class>,
    pub approval_operation_id: String,
    pub granted_ms: u64,
    pub expires_ms: u64,
    pub revoked_ms: Option<u64>,
}

/// Whether a principal's plan can be granted without asking, and why not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Grant {
        basis: Basis,
        classes: Vec<Class>,
        expires_ms: u64,
    },
    Ask(String),
}

pub fn decide(
    principal: &str,
    parts: &[Part],
    grants: &[StandingGrant],
    settings: &Settings,
    now: u64,
) -> Decision {
    if parts.is_empty() {
        return Decision::Ask("The plan has no parts".into());
    }
    if let Some(part) = parts.iter().find(|part| !part.owner_controlled) {
        return Decision::Ask(format!(
            "Part on {} runs on a borrowed or unmarked eef node; that always asks you",
            part.node_id
        ));
    }
    let classes = parts
        .iter()
        .map(|part| classify(&part.capability))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    // Standing grants: every part covered by an active grant for this principal.
    let mut used = BTreeSet::new();
    let mut expires = u64::MAX;
    let covered = parts.iter().all(|part| {
        grants
            .iter()
            .filter(|grant| grant.covers(principal, part, now))
            .min_by_key(|grant| grant.expires_ms)
            .map(|grant| {
                used.insert(grant.grant_id.clone());
                expires = expires.min(grant.expires_ms);
            })
            .is_some()
    });
    if covered {
        return Decision::Grant {
            basis: Basis::StandingGrant {
                grant_ids: used.into_iter().collect(),
            },
            classes,
            expires_ms: expires.min(now.saturating_add(AUTO_APPROVAL_VALIDITY_MS)),
        };
    }
    if !settings.enabled {
        return Decision::Ask(
            "No standing grant covers every part, and auto-granting is off".into(),
        );
    }
    if let Some(class) = classes.iter().find(|class| !settings.safe.contains(class)) {
        return Decision::Ask(format!(
            "Class {} is not on the safe list and no standing grant covers it",
            class.as_str()
        ));
    }
    Decision::Grant {
        basis: Basis::SafeList,
        classes,
        expires_ms: now.saturating_add(AUTO_APPROVAL_VALIDITY_MS),
    }
}

/// The same for a request from an eef node whose role allows work: every part
/// runs on a PC recorded as the owner's.
pub fn decide_by_role(node: &str, role: &str, parts: &[Part], now: u64) -> Decision {
    if parts.is_empty() {
        return Decision::Ask("The plan has no parts".into());
    }
    if let Some(part) = parts.iter().find(|part| !part.owner_controlled) {
        return Decision::Ask(format!(
            "Part on {} runs on a borrowed or unmarked eef node; that always asks you",
            part.node_id
        ));
    }
    let classes: BTreeSet<_> = parts.iter().map(|p| classify(&p.capability)).collect();
    Decision::Grant {
        basis: Basis::Role {
            node_id: node.into(),
            role: role.into(),
        },
        classes: classes.into_iter().collect(),
        expires_ms: now.saturating_add(AUTO_APPROVAL_VALIDITY_MS),
    }
}

/// Owner commands. None of these is reachable from an eef node submission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, clap::Subcommand)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum StandingGrantsCommand {
    /// Show standing grants, the safe list, the auto-grant switch and recent auto-grants.
    Show {},
    /// Grant one principal one class of capability, optionally on one eef node.
    Add {
        #[arg(long)]
        principal: String,
        #[arg(long, value_enum)]
        class: Class,
        #[arg(long)]
        node: Option<String>,
        /// Hours until it expires (default 24, at most 720).
        #[arg(long, default_value_t = DEFAULT_GRANT_HOURS)]
        hours: u64,
        #[arg(long)]
        max_runs: Option<u64>,
    },
    /// Revoke a standing grant or one auto-grant; runs not yet started are refused.
    Revoke {
        #[arg(long)]
        id: String,
    },
    /// Turn auto-granting from the safe list on or off (it starts off).
    Auto {
        #[arg(long, conflicts_with = "disable", required_unless_present = "disable")]
        enable: bool,
        #[arg(long)]
        disable: bool,
    },
    /// Replace the safe list. Adding a class beyond the defaults needs --accept-wider.
    SafeList {
        #[arg(long, value_enum, value_delimiter = ',', num_args = 0..)]
        classes: Vec<Class>,
        #[arg(long)]
        accept_wider: bool,
    },
}

impl StandingGrantsCommand {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Add {
                principal,
                node,
                hours,
                max_runs,
                ..
            } => {
                eefn::principal::validate_id(principal)?;
                if let Some(node) = node {
                    eefn::network::validate_remote_node_id(node)?;
                }
                ensure!(
                    (1..=MAX_GRANT_HOURS).contains(hours),
                    "Standing grants last 1 to {MAX_GRANT_HOURS} hours"
                );
                ensure!(
                    max_runs.is_none_or(|runs| runs > 0),
                    "max runs must be at least 1"
                );
            }
            Self::Revoke { id } => eefn::principal::validate_id(id)?,
            Self::Auto { enable, disable } => {
                ensure!(enable != disable, "Choose --enable or --disable")
            }
            Self::SafeList {
                classes,
                accept_wider,
            } => {
                let wider = classes
                    .iter()
                    .filter(|class| !Class::DEFAULT_SAFE.contains(class))
                    .map(|class| class.as_str())
                    .collect::<Vec<_>>();
                if !wider.is_empty() && !accept_wider {
                    bail!(
                        "{} would be auto-granted without asking you. Run again with --accept-wider to confirm",
                        wider.join(", ")
                    )
                }
            }
            Self::Show {} => {}
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StandingGrantsRequest {
    pub schema_version: u32,
    pub expected_runtime_id: String,
    pub command: StandingGrantsCommand,
}

pub fn report(
    runtime_id: &str,
    settings: &Settings,
    grants: &[StandingGrant],
    auto: &[AutoGrant],
    now: u64,
) -> Value {
    json!({"schema_version":1,"success":true,"report_type":"coordinator_standing_grants",
        "runtime_id":runtime_id,"auto_grant":{"enabled":settings.enabled,"safe":settings.safe,
            "changed_ms":settings.changed_ms,"defaults":Class::DEFAULT_SAFE},
        "standing_grants":grants.iter().map(|grant| {
            let mut value = json!(grant);
            value["active"] = json!(grant.active(now));
            value
        }).collect::<Vec<_>>(),
        "recent_auto_grants":auto,
        "never_automatic":["creating or widening grants","editing the safe list","turning auto-granting on",
            "pairing eef nodes","marking eef nodes owned or borrowed"],
        "note":"Standing grants and the safe list approve one principal's plan without asking; borrowed eef nodes always ask. Revoking stops runs not yet started."})
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "8f6c2c62-1d7e-4a43-9a8b-2f1e6f0f1a01";

    fn part(capability: &str, node: &str) -> Part {
        Part {
            capability: capability.into(),
            node_id: node.into(),
            owner_controlled: true,
        }
    }
    fn grant(id: &str, class: Class, node: Option<&str>) -> StandingGrant {
        StandingGrant {
            grant_id: id.into(),
            principal_id: P.into(),
            class,
            node_id: node.map(str::to_owned),
            created_ms: 0,
            expires_ms: 1_000,
            max_runs: None,
            runs: 0,
            revoked_ms: None,
        }
    }

    #[test]
    fn auto_granting_starts_off_and_asks() {
        let settings = Settings::default();
        assert!(!settings.enabled);
        assert!(matches!(
            decide(P, &[part("system.info", "a")], &[], &settings, 1),
            Decision::Ask(_)
        ));
    }

    #[test]
    fn the_safe_list_grants_only_safe_parts_on_owned_eef_nodes() {
        let settings = Settings {
            enabled: true,
            ..Settings::default()
        };
        let safe = decide(
            P,
            &[part("system.info", "a"), part("llm.infer", "b")],
            &[],
            &settings,
            1,
        );
        assert!(
            matches!(
                safe,
                Decision::Grant {
                    basis: Basis::SafeList,
                    ..
                }
            ),
            "{safe:?}"
        );
        for capability in [
            "process.exec",
            "camera.capture",
            "filesystem",
            "http.request",
            "tts.speak",
            "made.up",
        ] {
            assert!(
                matches!(
                    decide(
                        P,
                        &[part("system.info", "a"), part(capability, "a")],
                        &[],
                        &settings,
                        1
                    ),
                    Decision::Ask(_)
                ),
                "{capability}"
            );
        }
        let mut borrowed = part("system.info", "b");
        borrowed.owner_controlled = false;
        assert!(matches!(
            decide(P, &[borrowed], &[], &settings, 1),
            Decision::Ask(_)
        ));
        assert!(matches!(
            decide(P, &[], &[], &settings, 1),
            Decision::Ask(_)
        ));
    }

    #[test]
    fn standing_grants_cover_only_their_principal_class_node_and_time() {
        let settings = Settings::default();
        let grants = [grant("g1", Class::ProcessControl, Some("a"))];
        let granted = decide(P, &[part("process.exec", "a")], &grants, &settings, 10);
        assert_eq!(
            granted,
            Decision::Grant {
                basis: Basis::StandingGrant {
                    grant_ids: vec!["g1".into()]
                },
                classes: vec![Class::ProcessControl],
                expires_ms: 1_000
            }
        );
        let ask = |parts: &[Part], grants: &[StandingGrant], principal: &str, now: u64| {
            matches!(
                decide(principal, parts, grants, &settings, now),
                Decision::Ask(_)
            )
        };
        assert!(
            ask(&[part("process.exec", "b")], &grants, P, 10),
            "other eef node"
        );
        assert!(
            ask(&[part("filesystem", "a")], &grants, P, 10),
            "other class"
        );
        assert!(
            ask(
                &[part("process.exec", "a")],
                &grants,
                "11111111-1111-4111-8111-111111111111",
                10
            ),
            "other principal"
        );
        assert!(
            ask(&[part("process.exec", "a")], &grants, P, 1_000),
            "expired"
        );
        assert!(
            ask(
                &[part("process.exec", "a"), part("filesystem", "a")],
                &grants,
                P,
                10
            ),
            "every part must be covered"
        );
        let mut revoked = grants[0].clone();
        revoked.revoked_ms = Some(5);
        assert!(
            ask(&[part("process.exec", "a")], &[revoked], P, 10),
            "revoked"
        );
        let mut used = grants[0].clone();
        used.max_runs = Some(1);
        used.runs = 1;
        assert!(
            ask(&[part("process.exec", "a")], &[used], P, 10),
            "runs used up"
        );
        let mut borrowed = part("process.exec", "a");
        borrowed.owner_controlled = false;
        assert!(
            ask(&[borrowed], &grants, P, 10),
            "borrowed eef nodes always ask"
        );
    }

    #[test]
    fn widening_needs_confirmation_and_commands_are_bounded() {
        let wide = StandingGrantsCommand::SafeList {
            classes: vec![Class::StatusRead, Class::Files],
            accept_wider: false,
        };
        assert!(wide.validate().unwrap_err().to_string().contains("files"));
        assert!(
            StandingGrantsCommand::SafeList {
                classes: vec![Class::Files],
                accept_wider: true
            }
            .validate()
            .is_ok()
        );
        assert!(
            StandingGrantsCommand::SafeList {
                classes: vec![],
                accept_wider: false
            }
            .validate()
            .is_ok()
        );
        let add = |hours, max_runs| StandingGrantsCommand::Add {
            principal: P.into(),
            class: Class::Files,
            node: None,
            hours,
            max_runs,
        };
        assert!(add(24, None).validate().is_ok());
        assert!(add(0, None).validate().is_err());
        assert!(add(MAX_GRANT_HOURS + 1, None).validate().is_err());
        assert!(add(1, Some(0)).validate().is_err());
        assert!(
            StandingGrantsCommand::Auto {
                enable: true,
                disable: true
            }
            .validate()
            .is_err()
        );
    }

    /// Automation coverage: every capability in the request vocabulary has a
    /// class, so it can be standing-granted (none is "interactive only"), and
    /// no eef node submission kind is an owner-only granting operation.
    #[test]
    fn every_capability_is_automatable_and_granting_is_never_a_submission() {
        let mut templates = eefn::request_planning::METHOD_TEMPLATES.to_vec();
        templates.extend([
            "local_pipeline",
            "conditional_pipeline",
            "peer_transfer",
            "observe_room",
        ]);
        for template in templates {
            for (capability, _, _) in eefn::request_planning::template_steps(template).unwrap() {
                let class = classify(capability);
                assert!(Class::ALL.contains(&class), "{template}: {capability}");
                let grant = StandingGrant {
                    class,
                    ..grant("g", class, None)
                };
                assert!(
                    matches!(
                        decide(
                            P,
                            &[part(capability, "a")],
                            &[grant],
                            &Settings::default(),
                            1
                        ),
                        Decision::Grant { .. }
                    ),
                    "{capability} has an automation path through a standing grant"
                );
            }
        }
        for kind in eefn::submission::KINDS {
            for owner_only in [
                "grant",
                "principals.create",
                "principals.revoke",
                "safe",
                "trust",
                "credential",
                "pair",
                "auto_grant",
            ] {
                assert!(
                    !kind.contains(owner_only),
                    "{kind} must not be reachable from an eef node"
                );
            }
        }
        assert!(eefn::submission::KINDS.contains(&"requests.concrete"));
        assert!(eefn::submission::KINDS.contains(&"requests.execute"));
    }
}
