//! Hardware ratings and the tier groups eef forms from them
//! (docs/RESOURCE-GROUPS.md). Hardware only, never current load. eef's own
//! rating is always shown (`auto_score`, `auto_tier`); a client or the owner
//! may set a tier, the owner's choice winning, and clearing it returns to
//! the automatic tier. The policy (weights, boundaries, hysteresis) is a
//! network setting kept in `data/node-ratings.json` with the overrides.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    High,
    Mid,
    Low,
}
impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Mid => "mid",
            Self::Low => "low",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// eef's own rating.
    #[serde(rename = "eef")]
    Builtin,
    Client,
    Owner,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Weights {
    pub gpu: f64,
    pub memory: f64,
    pub compute: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub weights: Weights,
    /// Lowest score of `high`, and of `mid`.
    pub high: f64,
    pub mid: f64,
    /// Points past a boundary before a PC changes tier.
    pub hysteresis: f64,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            weights: Weights {
                gpu: 35.0,
                memory: 25.0,
                compute: 20.0,
            },
            high: 70.0,
            mid: 40.0,
            hysteresis: 5.0,
        }
    }
}
impl Policy {
    pub fn validate(&self) -> Result<()> {
        let w = &self.weights;
        let weights = [w.gpu, w.memory, w.compute];
        ensure!(
            weights
                .iter()
                .all(|w| w.is_finite() && (0.0..=100.0).contains(w))
                && weights.iter().sum::<f64>() > 0.0,
            "weights are 0 to 100 and not all 0"
        );
        ensure!(
            self.mid.is_finite() && self.high.is_finite() && 0.0 < self.mid,
            "tier boundaries are numbers"
        );
        ensure!(self.mid < self.high, "mid is under high");
        ensure!(self.high <= 100.0, "high is at most 100");
        ensure!(
            (0.0..=20.0).contains(&self.hysteresis),
            "hysteresis is 0 to 20 points"
        );
        Ok(())
    }

    /// The tier for a score, given the PC's previous automatic tier: it
    /// moves only once the score passes a boundary by the hysteresis.
    pub fn tier(&self, score: f64, previous: Option<Tier>) -> Tier {
        let plain = |score: f64| {
            if score >= self.high {
                Tier::High
            } else if score >= self.mid {
                Tier::Mid
            } else {
                Tier::Low
            }
        };
        let Some(previous) = previous else {
            return plain(score);
        };
        let h = self.hysteresis;
        let candidate = plain(score);
        let passed = match (previous, candidate) {
            (Tier::High, _) => score < self.high - h,
            (Tier::Mid, Tier::High) => score >= self.high + h,
            (Tier::Mid, Tier::Low) => score < self.mid - h,
            (Tier::Low, _) => score >= self.mid + h,
            _ => false,
        };
        if !passed {
            return previous;
        }
        // Past the margin: take the tier the margin-adjusted score gives.
        match previous {
            Tier::High => plain(score + h),
            Tier::Mid => candidate,
            Tier::Low => plain(score - h),
        }
    }
}

/// What the rating is worked out from, read from a heartbeat. Missing
/// fields stay `None`: not measured.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hardware {
    pub vram_mb: Option<u64>,
    pub compute_capability: Option<String>,
    pub cuda: Option<String>,
    pub gpus_reported: bool,
    /// The card's memory came from Windows (DXGI), not nvidia-smi.
    pub from_adapter: bool,
    /// llama.cpp here can use the GPU through Vulkan.
    pub vulkan: bool,
    pub ram_bytes: Option<u64>,
    pub threads: Option<u64>,
    pub clock_mhz: Option<u64>,
}
impl Hardware {
    pub fn from_heartbeat(message: &Value) -> Self {
        let gpus = eefn::gpu_sensors::from_value(&message["gpus"]);
        let biggest = gpus.as_ref().and_then(|gpus| {
            gpus.gpus
                .iter()
                .filter(|gpu| gpu.vram_total_mb.is_some())
                .max_by_key(|gpu| gpu.vram_total_mb)
        });
        let specs = &message["specs"];
        let memory = message
            .get("memory_availability")
            .and_then(eefn::protocol::MemoryAvailability::from_value)
            .map(|m| m.total_bytes);
        let ram_mb = specs["ram_mb"].as_u64().filter(|mb| *mb > 0);
        let nvidia = biggest.and_then(|gpu| gpu.vram_total_mb);
        // Other cards: the largest adapter Windows reports, when nvidia-smi
        // gave none.
        let adapter = eefn::adapters::from_value(&message["adapters"])
            .and_then(|list| list.into_iter().map(|a| a.vram_mb).max())
            .filter(|mb| *mb > 0 && nvidia.is_none());
        let vulkan = eefn::backends::from_value(&message["backends"])
            .is_some_and(|b| b.llamacpp.installed && b.llamacpp.vulkan);
        Self {
            vram_mb: nvidia.or(adapter),
            compute_capability: biggest.and_then(|gpu| gpu.compute_capability.clone()),
            cuda: gpus.as_ref().and_then(|gpus| gpus.cuda_driver.clone()),
            gpus_reported: gpus.as_ref().is_some_and(|gpus| !gpus.gpus.is_empty())
                || adapter.is_some(),
            from_adapter: adapter.is_some(),
            vulkan,
            ram_bytes: memory.or(ram_mb.map(|mb| mb * 1024 * 1024)),
            threads: specs["cpu_cores"].as_u64().filter(|n| *n > 0),
            clock_mhz: specs["cpu_freq_mhz"].as_u64().filter(|n| *n > 0),
        }
    }
}

/// Linear between anchor points on a log2 scale, extended below the first
/// segment down to 0, capped at 100.
fn log_scale(value: f64, anchors: &[(f64, f64)]) -> f64 {
    let x = value.max(1e-6).log2();
    let points: Vec<(f64, f64)> = anchors.iter().map(|(v, s)| (v.log2(), *s)).collect();
    let segment = points
        .windows(2)
        .find(|pair| x <= pair[1].0)
        .unwrap_or(&points[points.len() - 2..]);
    let ((x0, y0), (x1, y1)) = (segment[0], segment[1]);
    (y0 + (x - x0) * (y1 - y0) / (x1 - x0)).clamp(0.0, 100.0)
}

fn round(value: f64) -> f64 {
    value.round()
}

pub struct Axis {
    pub score: Option<f64>,
    pub reasons: Vec<String>,
}

pub fn gpu(hw: &Hardware) -> Axis {
    let Some(vram) = hw.vram_mb.filter(|_| hw.gpus_reported) else {
        return Axis {
            score: None,
            reasons: vec!["no_gpu_reported".into()],
        };
    };
    let gb = vram as f64 / 1024.0;
    let anchors = [(4.0, 35.0), (8.0, 55.0), (12.0, 70.0), (24.0, 100.0)];
    let mut score = log_scale(gb, &anchors);
    let mut reasons = vec![format!("vram_mb:{vram}")];
    if hw.from_adapter {
        reasons.push("vram_from:dxgi".into());
    }
    if let Some(cc) = &hw.compute_capability {
        reasons.push(format!("compute_capability:{cc}"));
        if cc.parse::<f64>().is_ok_and(|cc| cc >= 8.0) {
            score += 5.0;
        }
    }
    match &hw.cuda {
        Some(cuda) => reasons.push(format!("cuda:{cuda}")),
        None if hw.vulkan => reasons.push("vulkan".into()),
        None => {
            score *= 0.5;
            reasons.push("no_gpu_backend".into());
        }
    }
    Axis {
        score: Some(round(score.min(100.0))),
        reasons,
    }
}

pub fn memory(hw: &Hardware) -> Axis {
    let Some(bytes) = hw.ram_bytes else {
        return Axis {
            score: None,
            reasons: vec!["no_memory_reported".into()],
        };
    };
    let gb = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let anchors = [(8.0, 35.0), (16.0, 55.0), (32.0, 75.0), (64.0, 100.0)];
    Axis {
        score: Some(round(log_scale(gb, &anchors))),
        reasons: vec![format!("ram_mb:{}", bytes / (1024 * 1024))],
    }
}

pub fn compute(hw: &Hardware) -> Axis {
    let (Some(threads), Some(mhz)) = (hw.threads, hw.clock_mhz) else {
        return Axis {
            score: None,
            reasons: vec!["no_cpu_reported".into()],
        };
    };
    let thread_ghz = threads as f64 * mhz as f64 / 1000.0;
    Axis {
        score: Some(round((thread_ghz / 56.0 * 100.0).min(100.0))),
        reasons: vec![format!("threads:{threads}"), format!("clock_mhz:{mhz}")],
    }
}

/// 100 at 5 ms or less, 0 at a second, on a log scale; 2 points off per
/// percent of lost pings.
pub fn network(link: Option<&crate::link_quality::Summary>) -> Axis {
    let Some((link, rtt)) = link.and_then(|link| link.rtt_ms.map(|rtt| (link, rtt))) else {
        return Axis {
            score: None,
            reasons: vec!["no_pings_yet".into()],
        };
    };
    let latency = 100.0 * (1.0 - (rtt.max(5.0) / 5.0).log10() / 200f64.log10());
    let score = (latency - 2.0 * link.loss_percent).clamp(0.0, 100.0);
    Axis {
        score: Some(round(score)),
        reasons: vec![
            format!("rtt_ms:{rtt}"),
            format!("loss_percent:{}", link.loss_percent),
        ],
    }
}

pub fn storage(free_gb: Option<u64>) -> Axis {
    let Some(free) = free_gb else {
        return Axis {
            score: None,
            reasons: vec!["no_storage_reported".into()],
        };
    };
    Axis {
        score: Some(round((free as f64).min(100.0))),
        reasons: vec![format!("free_gb:{free}")],
    }
}

/// The weighted score of the measured axes among gpu, memory and compute,
/// renormalized over those measured; none measured is no score.
pub fn score(
    policy: &Policy,
    gpu: Option<f64>,
    memory: Option<f64>,
    compute: Option<f64>,
) -> Option<f64> {
    let w = &policy.weights;
    let (mut sum, mut weight) = (0.0, 0.0);
    for (score, w) in [(gpu, w.gpu), (memory, w.memory), (compute, w.compute)] {
        if let Some(score) = score {
            sum += score * w;
            weight += w;
        }
    }
    (weight > 0.0).then(|| round(sum / weight))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Override {
    pub tier: Tier,
    pub source: Source,
    pub at_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Saved {
    pub schema_version: u32,
    #[serde(default)]
    pub policy: Policy,
    #[serde(default)]
    pub overrides: BTreeMap<String, Override>,
}

/// A change from `eef nodes rating` or the API. Who made it is never part
/// of the change: it comes from the caller (Caller).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Set { node_id: String, tier: Tier },
    Clear { node_id: String },
    Policy(Policy),
}

/// The capability a client needs a standing grant for to set or clear a
/// tier (class `node_rating`).
pub const SET_CAPABILITY: &str = "node.rating.set";
/// The submission kind an eef node carries a client's change in.
pub const SUBMISSION_KIND: &str = "node.rating.set";

/// Whether a client principal holds an active `node_rating` grant for this
/// PC (or for every PC).
pub fn granted(
    grants: &[crate::standing_grants::StandingGrant],
    principal: &str,
    node_id: &str,
    now: u64,
) -> bool {
    grants.iter().any(|grant| {
        grant.active(now)
            && grant.principal_id == principal
            && grant.class == crate::standing_grants::Class::NodeRating
            && grant.node_id.as_deref().is_none_or(|node| node == node_id)
    })
}

/// Who is asking, as the coordinator established it: the local owner (its
/// loopback API), or a client principal whose standing grant for
/// `node.rating.set` the runtime has checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    Owner,
    Client { principal_id: String },
}
impl Caller {
    fn source(&self) -> Source {
        match self {
            Self::Owner => Source::Owner,
            Self::Client { .. } => Source::Client,
        }
    }
}

/// `eef nodes rating` subcommands.
#[derive(Clone, Debug, Serialize, Deserialize, clap::Subcommand)]
pub enum RatingCommand {
    /// Set a PC's tier as the owner; it wins over eef and clients.
    Set { node: String, tier: Tier },
    /// Return a PC to eef's own tier.
    Clear { node: String },
    /// Replace the weights and tier boundaries (JSON file).
    Policy { file: PathBuf },
}

/// One PC's automatic rating as last worked out.
#[derive(Clone, Debug)]
struct Auto {
    hardware: Hardware,
    score: Option<f64>,
    tier: Option<Tier>,
}

pub struct Store {
    path: PathBuf,
    lock: Mutex<()>,
    auto: Mutex<BTreeMap<String, Auto>>,
}

impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
            auto: Mutex::new(BTreeMap::new()),
        }
    }

    fn read(&self) -> Result<Saved> {
        let saved = match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice::<Saved>(&bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Saved {
                schema_version: 1,
                ..Saved::default()
            },
            Err(error) => return Err(error.into()),
        };
        ensure!(saved.schema_version == 1, "unknown node ratings file");
        saved.policy.validate()?;
        Ok(saved)
    }

    pub fn load(&self) -> Result<Saved> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        self.read()
    }

    /// A heartbeat's hardware. The rating is worked out again only when
    /// the hardware changed; returns the new automatic tier when it moved.
    pub fn observe(&self, node_id: &str, hardware: Hardware) -> Option<Option<Tier>> {
        let policy = self.load().map(|saved| saved.policy).unwrap_or_default();
        let mut auto = self.auto.lock().unwrap_or_else(|p| p.into_inner());
        let previous = auto.get(node_id);
        if previous.is_some_and(|known| known.hardware == hardware) {
            return None;
        }
        let before = previous.and_then(|known| known.tier);
        let (score, tier) = rate(&policy, &hardware, before);
        auto.insert(
            node_id.into(),
            Auto {
                hardware,
                score,
                tier,
            },
        );
        (tier != before).then_some(tier)
    }

    /// Work every known PC's automatic rating out again (after a policy
    /// change), keeping each previous tier for the hysteresis.
    fn rerate(&self, policy: &Policy) {
        let mut auto = self.auto.lock().unwrap_or_else(|p| p.into_inner());
        for known in auto.values_mut() {
            (known.score, known.tier) = rate(policy, &known.hardware, known.tier);
        }
    }

    pub fn change(&self, change: &Change, caller: &Caller, now_ms: u64) -> Result<Saved> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut saved = self.read()?;
        let source = caller.source();
        match change {
            Change::Set { node_id, tier } => {
                check_node(node_id)?;
                owner_kept(&saved, node_id, source)?;
                let set = Override {
                    tier: *tier,
                    source,
                    at_ms: now_ms,
                };
                saved.overrides.insert(node_id.clone(), set);
            }
            Change::Clear { node_id } => {
                check_node(node_id)?;
                owner_kept(&saved, node_id, source)?;
                saved.overrides.remove(node_id);
            }
            Change::Policy(policy) => {
                if source != Source::Owner {
                    bail!("only the owner changes the rating policy")
                }
                policy.validate()?;
                saved.policy = policy.clone();
                self.rerate(policy);
            }
        }
        ensure!(saved.overrides.len() <= 1024, "at most 1024 overrides");
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        eefn::atomic_file::write(&self.path, &serde_json::to_vec_pretty(&saved)?)?;
        Ok(saved)
    }

    /// Each PC's effective tier: its override, else its automatic tier.
    pub fn tiers(&self) -> BTreeMap<String, Tier> {
        let overrides = self.load().map(|saved| saved.overrides).unwrap_or_default();
        let auto = self.auto.lock().unwrap_or_else(|p| p.into_inner());
        let mut tiers: BTreeMap<String, Tier> = auto
            .iter()
            .filter_map(|(id, known)| known.tier.map(|tier| (id.clone(), tier)))
            .collect();
        for (id, set) in overrides {
            tiers.insert(id, set.tier);
        }
        tiers
    }

    /// The API view of one PC.
    pub fn view(
        &self,
        saved: &Saved,
        node_id: &str,
        link: Option<&crate::link_quality::Summary>,
        free_gb: Option<u64>,
    ) -> Value {
        let auto = self.auto.lock().unwrap_or_else(|p| p.into_inner());
        let known = auto.get(node_id);
        let hardware = known.map(|k| k.hardware.clone()).unwrap_or_default();
        let axes = [
            ("gpu", gpu(&hardware)),
            ("memory", memory(&hardware)),
            ("compute", compute(&hardware)),
            ("network", network(link)),
            ("storage", storage(free_gb)),
        ];
        let set = saved.overrides.get(node_id);
        let auto_tier = known.and_then(|known| known.tier);
        let mut reasons = serde_json::Map::new();
        let mut subscores = serde_json::Map::new();
        for (name, axis) in axes {
            subscores.insert(name.into(), json!(axis.score));
            reasons.insert(name.into(), json!(axis.reasons));
        }
        let auto_score = known.and_then(|known| known.score);
        if auto_score.is_some()
            && subscores["gpu"].is_null()
            && let Some(list) = reasons["gpu"].as_array_mut()
        {
            list.push(json!("gpu_not_measured"));
        }
        // Which of the axes the score uses were not measured.
        let missing: Vec<&str> = ["gpu", "memory", "compute"]
            .into_iter()
            .filter(|axis| subscores[*axis].is_null())
            .collect();
        json!({"node_id":node_id,"score":auto_score,"auto_score":auto_score,
            "partial":!missing.is_empty(),"missing":missing,
            "auto_tier":auto_tier,"tier":set.map(|s| s.tier).or(auto_tier),
            "source":set.map_or(Source::Builtin, |s| s.source),"override":set,
            "subscores":subscores,"reasons":reasons})
    }
}

fn rate(policy: &Policy, hardware: &Hardware, before: Option<Tier>) -> (Option<f64>, Option<Tier>) {
    let score = score(
        policy,
        gpu(hardware).score,
        memory(hardware).score,
        compute(hardware).score,
    );
    (score, score.map(|score| policy.tier(score, before)))
}

fn check_node(node: &str) -> Result<()> {
    ensure!(
        !node.is_empty() && node.len() <= 128 && !node.chars().any(char::is_control),
        "invalid eef node id"
    );
    Ok(())
}

/// A client cannot change or clear a tier the owner set.
fn owner_kept(saved: &Saved, node: &str, source: Source) -> Result<()> {
    let by_owner = saved
        .overrides
        .get(node)
        .is_some_and(|set| set.source == Source::Owner);
    if by_owner && source == Source::Client {
        bail!("the owner set this PC's tier; only the owner can change it")
    }
    Ok(())
}

/// The tier groups (`tier-high`, `tier-mid`, `tier-low`) in the shape of
/// crate::node_groups::capability_groups.
pub fn tier_groups(tiers: &BTreeMap<String, Tier>) -> Vec<Value> {
    [Tier::High, Tier::Mid, Tier::Low]
        .into_iter()
        .map(|tier| {
            let members: Vec<&String> = tiers
                .iter()
                .filter(|(_, t)| **t == tier)
                .map(|(id, _)| id)
                .collect();
            let id = format!("tier-{}", tier.as_str());
            json!({"id":id,"name":id,"members":members,"formed_by":"eef"})
        })
        .collect()
}

/// Placement order: high first, then mid and unrated, then low.
pub fn rank(tier: Option<Tier>) -> u8 {
    match tier {
        Some(Tier::High) => 0,
        None | Some(Tier::Mid) => 1,
        Some(Tier::Low) => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gigabyte() -> Value {
        json!({"specs":{"cpu_cores":12,"cpu_freq_mhz":2100,"ram_mb":32768,"storage_gb":40},
            "memory_availability":{"schema_version":1,"total_bytes":34359738368u64,
                "available_bytes":1},
            "gpus":{"schema_version":1,"cuda_driver":"12.4","gpus":[{"name":"RTX 4050",
                "vram_total_mb":6144,"compute_capability":"8.9"}]}})
    }

    #[test]
    fn axes_follow_the_published_scales_and_unmeasured_is_null() {
        let hw = Hardware::from_heartbeat(&gigabyte());
        assert_eq!(hw.vram_mb, Some(6144));
        // 6 GB between 4 (35) and 8 (55) on a log scale, +5 for CC 8.9.
        assert_eq!(gpu(&hw).score, Some(52.0));
        assert_eq!(memory(&hw).score, Some(75.0));
        // 12 threads x 2.1 GHz = 25.2 of 56.
        assert_eq!(compute(&hw).score, Some(45.0));
        let mut no_cuda = hw.clone();
        no_cuda.cuda = None;
        assert_eq!(gpu(&no_cuda).score, Some(26.0));
        let anchors = [(8.0, 35.0), (16.0, 55.0), (32.0, 75.0), (64.0, 100.0)];
        assert_eq!(log_scale(16.0, &anchors), 55.0);
        assert_eq!(log_scale(128.0, &anchors), 100.0);

        // An AMD card Windows reports, with and without llama.cpp Vulkan.
        let mut amd = json!({"adapters":[{"name":"AMD Radeon RX 7600","vendor_id":4098,
            "vram_mb":8192}]});
        let hw = Hardware::from_heartbeat(&amd);
        assert_eq!((hw.vram_mb, hw.from_adapter), (Some(8192), true));
        assert_eq!(gpu(&hw).score, Some(28.0), "no GPU backend halves 55");
        amd["backends"] = json!({"schema_version":1,"llamacpp":{"installed":true,
            "models":1,"vulkan":true},"ollama":{"installed":false,"running":false}});
        let hw = Hardware::from_heartbeat(&amd);
        assert_eq!(gpu(&hw).score, Some(55.0));
        assert!(gpu(&hw).reasons.contains(&"vram_from:dxgi".to_owned()));
        // nvidia-smi wins over the adapter list.
        let mut both = gigabyte();
        both["adapters"] = amd["adapters"].clone();
        assert_eq!(Hardware::from_heartbeat(&both).vram_mb, Some(6144));

        let bare = Hardware::from_heartbeat(&json!({}));
        assert_eq!(gpu(&bare).score, None);
        assert_eq!(memory(&bare).score, None);
        assert_eq!(compute(&bare).score, None);
        assert_eq!(network(None).score, None);
        assert_eq!(storage(None).score, None);
        let p = Policy::default();
        assert_eq!(score(&p, None, None, None), None);
        // Without a GPU the other two are renormalized.
        assert_eq!(score(&p, None, Some(60.0), Some(30.0)), Some(47.0));
        // 52*35 + 75*25 + 45*20 over 80.
        assert_eq!(score(&p, Some(52.0), Some(75.0), Some(45.0)), Some(57.0));
    }

    #[test]
    fn tiers_change_only_past_the_hysteresis() {
        let policy = Policy::default();
        assert_eq!(policy.tier(71.0, None), Tier::High);
        assert_eq!(policy.tier(69.0, None), Tier::Mid);
        assert_eq!(policy.tier(39.0, None), Tier::Low);
        assert_eq!(policy.tier(66.0, Some(Tier::High)), Tier::High);
        assert_eq!(policy.tier(64.0, Some(Tier::High)), Tier::Mid);
        assert_eq!(policy.tier(73.0, Some(Tier::Mid)), Tier::Mid);
        assert_eq!(policy.tier(75.0, Some(Tier::Mid)), Tier::High);
        assert_eq!(policy.tier(36.0, Some(Tier::Mid)), Tier::Mid);
        assert_eq!(policy.tier(34.0, Some(Tier::Mid)), Tier::Low);
        assert_eq!(policy.tier(44.0, Some(Tier::Low)), Tier::Low);
        assert_eq!(policy.tier(46.0, Some(Tier::Low)), Tier::Mid);
        assert_eq!(policy.tier(90.0, Some(Tier::Low)), Tier::High);
        assert_eq!(policy.tier(10.0, Some(Tier::High)), Tier::Low);
    }

    #[test]
    fn the_owner_wins_and_clearing_returns_to_eefs_tier() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("node-ratings.json"));
        let moved = store.observe("pc-1", Hardware::from_heartbeat(&gigabyte()));
        assert_eq!(moved, Some(Some(Tier::Mid)));
        let again = store.observe("pc-1", Hardware::from_heartbeat(&gigabyte()));
        assert_eq!(again, None, "unchanged hardware is not rated again");
        let set = |tier| Change::Set {
            node_id: "pc-1".into(),
            tier,
        };
        let clear = Change::Clear {
            node_id: "pc-1".into(),
        };
        let eve = Caller::Client {
            principal_id: "eve".into(),
        };
        let owner = Caller::Owner;
        let saved = store.change(&set(Tier::Low), &eve, 1).unwrap();
        assert_eq!(saved.overrides["pc-1"].source, Source::Client);
        assert_eq!(store.tiers()["pc-1"], Tier::Low);
        store.change(&set(Tier::High), &owner, 2).unwrap();
        assert!(store.change(&set(Tier::Low), &eve, 3).is_err());
        assert!(store.change(&clear, &eve, 4).is_err());
        assert_eq!(store.tiers()["pc-1"], Tier::High);
        let saved = store.change(&clear, &owner, 5).unwrap();
        assert_eq!(store.tiers()["pc-1"], Tier::Mid);
        let view = store.view(&saved, "pc-1", None, Some(40));
        assert_eq!(view["auto_tier"], "mid");
        assert_eq!(view["tier"], "mid");
        assert_eq!(view["source"], "eef");
        assert_eq!(view["partial"], false);
        assert_eq!(view["missing"], json!([]));
        let unknown = store.view(&saved, "pc-9", None, None);
        assert_eq!(unknown["partial"], true);
        assert_eq!(unknown["missing"], json!(["gpu", "memory", "compute"]));
        assert_eq!(view["subscores"]["network"], Value::Null);
        assert_eq!(view["subscores"]["storage"], 40.0);
        let groups = tier_groups(&store.tiers());
        assert_eq!(groups[1]["id"], "tier-mid");
        assert_eq!(groups[1]["members"], json!(["pc-1"]));
        // A stricter policy re-rates known PCs.
        let mut strict = Policy::default();
        strict.mid = 60.0;
        strict.high = 80.0;
        strict.hysteresis = 0.0;
        let policy = Change::Policy(strict);
        assert!(store.change(&policy, &eve, 6).is_err(), "owner only");
        store.change(&policy, &owner, 6).unwrap();
        assert_eq!(store.tiers()["pc-1"], Tier::Low);
    }

    #[test]
    fn a_client_needs_a_node_rating_grant_for_that_pc() {
        use crate::standing_grants::{Class, StandingGrant};
        let grant = |class, node: Option<&str>| StandingGrant {
            grant_id: "g".into(),
            principal_id: "eve".into(),
            class,
            node_id: node.map(str::to_owned),
            created_ms: 0,
            expires_ms: 100,
            max_runs: None,
            runs: 0,
            revoked_ms: None,
        };
        assert!(granted(&[grant(Class::NodeRating, None)], "eve", "pc-1", 5));
        let pc2 = grant(Class::NodeRating, Some("pc-2"));
        assert!(!granted(&[pc2], "eve", "pc-1", 5));
        assert!(!granted(&[grant(Class::Other, None)], "eve", "pc-1", 5));
        let any = grant(Class::NodeRating, None);
        assert!(!granted(&[any.clone()], "someone", "pc-1", 5));
        assert!(!granted(&[any], "eve", "pc-1", 100), "expired");
        assert_eq!(
            crate::standing_grants::classify(SET_CAPABILITY),
            Class::NodeRating
        );
    }

    #[test]
    fn a_client_cannot_claim_to_be_the_owner() {
        // Who is asking is never read from the request.
        for body in [
            json!({"set":{"node_id":"pc-1","tier":"high","source":"owner"}}),
            json!({"clear":{"node_id":"pc-1","source":"owner"}}),
        ] {
            assert!(serde_json::from_value::<Change>(body).is_err());
        }
        let ok = json!({"set":{"node_id":"pc-1","tier":"high"}});
        assert!(serde_json::from_value::<Change>(ok).is_ok());
    }
}
