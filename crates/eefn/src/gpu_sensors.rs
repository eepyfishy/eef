//! NVIDIA graphics cards on this PC: use, memory, temperature and power, and
//! the CUDA version the driver supports. Read with `nvidia-smi`, which the
//! NVIDIA driver installs; nothing is installed or linked by eef. A PC without
//! an NVIDIA driver reports nothing. Heartbeats carry the readings; 0.5.0-alpha
//! coordinators that do not know the field ignore it.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, Instant};

/// More cards than this are not reported.
pub const MAX_GPUS: usize = 8;
/// Readings are taken at most this often, however often heartbeats go.
const SAMPLE_EVERY: Duration = Duration::from_secs(4);
/// Where `nvidia-smi` is missing or fails, it is tried again after this.
const RETRY_AFTER: Duration = Duration::from_secs(300);
const MAX_TEXT: usize = 120;

/// One graphics card. Figures the driver does not give are None.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gpu {
    pub name: String,
    /// GPU use, 0-100.
    pub util_percent: Option<f64>,
    pub vram_used_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
    /// GPU core temperature, °C.
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
    /// CUDA compute capability, such as "8.6".
    pub compute_capability: Option<String>,
}
impl Gpu {
    fn valid(&self) -> bool {
        let finite =
            |v: Option<f64>, max: f64| v.is_none_or(|v| v.is_finite() && (0.0..=max).contains(&v));
        !self.name.is_empty()
            && self.name.len() <= MAX_TEXT
            && finite(self.util_percent, 100.0)
            && finite(self.temp_c, 200.0)
            && finite(self.power_w, 5000.0)
            && self.vram_total_mb.is_none_or(|t| t <= 16 * 1024 * 1024)
            && self
                .vram_used_mb
                .is_none_or(|u| u <= self.vram_total_mb.unwrap_or(16 * 1024 * 1024))
            && self.compute_capability.as_deref().is_none_or(version_like)
    }
}

/// Heartbeat field `gpus`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gpus {
    pub schema_version: u32,
    /// The highest CUDA version the installed driver supports, such as "12.4".
    pub cuda_driver: Option<String>,
    /// A CUDA toolkit is installed (CUDA_PATH points at one with nvcc).
    pub cuda_toolkit: Option<String>,
    pub driver_version: Option<String>,
    pub gpus: Vec<Gpu>,
}

/// A dotted version such as "12" or "12.4".
pub fn version_like(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 32
        && text
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// The cards in a heartbeat, or None when the field is not in this shape.
pub fn from_value(raw: &Value) -> Option<Gpus> {
    let gpus: Gpus = Deserialize::deserialize(raw).ok()?;
    (gpus.schema_version == 1
        && gpus.gpus.len() <= MAX_GPUS
        && gpus.gpus.iter().all(Gpu::valid)
        && gpus.cuda_driver.as_deref().is_none_or(version_like)
        && gpus.cuda_toolkit.as_deref().is_none_or(version_like)
        && gpus.driver_version.as_deref().is_none_or(version_like))
    .then_some(gpus)
}

/// Whether a PC's CUDA meets a requirement such as "12" or "12.4".
pub fn cuda_at_least(have: &str, need: &str) -> bool {
    let parse =
        |text: &str| -> Vec<u32> { text.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    let (have, need) = (parse(have), parse(need));
    for i in 0..need.len().max(have.len()) {
        let (h, n) = (
            have.get(i).copied().unwrap_or(0),
            need.get(i).copied().unwrap_or(0),
        );
        if h != n {
            return h > n;
        }
    }
    true
}

fn number(field: &str) -> Option<f64> {
    let field = field.trim();
    field.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Parse `nvidia-smi --query-gpu=name,utilization.gpu,memory.used,
/// memory.total,temperature.gpu,power.draw,compute_cap,driver_version
/// --format=csv,noheader,nounits`. "[N/A]" and similar become None.
pub fn parse_query(text: &str) -> (Vec<Gpu>, Option<String>) {
    let mut driver = None;
    let mut gpus = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        if fields.len() < 8 {
            continue;
        }
        let name: String = fields[0].chars().take(MAX_TEXT).collect();
        let cap = Some(fields[6].to_owned()).filter(|c| version_like(c));
        if driver.is_none() {
            driver = Some(fields[7].to_owned()).filter(|d| version_like(d));
        }
        let gpu = Gpu {
            name,
            util_percent: number(fields[1]),
            vram_used_mb: number(fields[2]).map(|v| v as u64),
            vram_total_mb: number(fields[3]).map(|v| v as u64),
            temp_c: number(fields[4]),
            power_w: number(fields[5]),
            compute_capability: cap,
        };
        if gpu.valid() {
            gpus.push(gpu);
        }
        if gpus.len() == MAX_GPUS {
            break;
        }
    }
    (gpus, driver)
}

/// The "CUDA Version: 12.4" in nvidia-smi's summary ("CUDA UMD Version" in
/// newer drivers).
pub fn parse_cuda_version(text: &str) -> Option<String> {
    let at = ["CUDA Version:", "CUDA UMD Version:"]
        .iter()
        .find_map(|label| text.find(label).map(|at| at + label.len()))?;
    let version: String = text[at..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    version_like(&version).then_some(version)
}

fn nvidia_smi(args: &[&str]) -> Option<String> {
    let mut command = std::process::Command::new("nvidia-smi");
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn cuda_toolkit() -> Option<String> {
    let root = std::path::PathBuf::from(std::env::var_os("CUDA_PATH")?);
    let nvcc = root
        .join("bin")
        .join(if cfg!(windows) { "nvcc.exe" } else { "nvcc" });
    if !nvcc.is_file() {
        return None;
    }
    // CUDA_PATH ends in ...\CUDA\v12.4 on Windows.
    let name = root
        .file_name()?
        .to_string_lossy()
        .trim_start_matches('v')
        .to_owned();
    version_like(&name).then_some(name)
}

/// Takes readings at most every few seconds and remembers a PC without
/// `nvidia-smi`, so a heartbeat never waits on it more than once in a while.
#[derive(Default)]
pub struct Sampler {
    last: Option<(Instant, Gpus)>,
    missing_since: Option<Instant>,
    cuda_driver: Option<String>,
    cuda_toolkit: Option<String>,
    static_read: bool,
}
impl Sampler {
    pub fn sample(&mut self) -> Option<Gpus> {
        let now = Instant::now();
        if self
            .missing_since
            .is_some_and(|since| now.duration_since(since) < RETRY_AFTER)
        {
            return None;
        }
        if let Some((at, gpus)) = &self.last
            && now.duration_since(*at) < SAMPLE_EVERY
        {
            return Some(gpus.clone());
        }
        let Some(text) = nvidia_smi(&[
            "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,compute_cap,driver_version",
            "--format=csv,noheader,nounits",
        ]) else {
            self.missing_since = Some(now);
            self.last = None;
            return None;
        };
        self.missing_since = None;
        if !self.static_read {
            self.static_read = true;
            self.cuda_driver = nvidia_smi(&[]).as_deref().and_then(parse_cuda_version);
            self.cuda_toolkit = cuda_toolkit();
        }
        let (gpus, driver_version) = parse_query(&text);
        if gpus.is_empty() {
            self.missing_since = Some(now);
            return None;
        }
        let reading = Gpus {
            schema_version: 1,
            cuda_driver: self.cuda_driver.clone(),
            cuda_toolkit: self.cuda_toolkit.clone(),
            driver_version,
            gpus,
        };
        self.last = Some((now, reading.clone()));
        Some(reading)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn readings_are_parsed_and_unknown_figures_are_none() {
        let (gpus, driver) = parse_query(
            "NVIDIA GeForce RTX 4050 Laptop GPU, 37, 2048, 6141, 54, 12.31, 8.9, 566.14\n\
             Other card, [N/A], [N/A], 4096, [N/A], [N/A], [N/A], 566.14\n\
             short, line\n",
        );
        assert_eq!(driver.as_deref(), Some("566.14"));
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].util_percent, Some(37.0));
        assert_eq!(gpus[0].vram_used_mb, Some(2048));
        assert_eq!(gpus[0].vram_total_mb, Some(6141));
        assert_eq!(gpus[0].temp_c, Some(54.0));
        assert_eq!(gpus[0].compute_capability.as_deref(), Some("8.9"));
        assert_eq!(gpus[1].util_percent, None);
        assert_eq!(gpus[1].compute_capability, None);
        assert_eq!(
            parse_cuda_version(
                "| NVIDIA-SMI 566.14   Driver Version: 566.14   CUDA Version: 12.7     |"
            ),
            Some("12.7".into())
        );
        assert_eq!(
            parse_cuda_version(
                "| NVIDIA-SMI 610.47   KMD Version: 610.47   CUDA UMD Version: 13.3     |"
            ),
            Some("13.3".into())
        );
        assert_eq!(parse_cuda_version("no driver"), None);
    }

    #[test]
    fn only_sane_heartbeats_are_kept() {
        let good = json!({"schema_version":1,"cuda_driver":"12.7","cuda_toolkit":null,"driver_version":"566.14",
            "gpus":[{"name":"RTX","util_percent":12.0,"vram_used_mb":100,"vram_total_mb":6000,"temp_c":50.0,
                "power_w":10.0,"compute_capability":"8.9"}]});
        assert!(from_value(&good).is_some());
        for (field, value) in [
            ("util_percent", json!(101.0)),
            ("vram_used_mb", json!(7000)),
            ("compute_capability", json!("x")),
            ("name", json!("")),
        ] {
            let mut bad = good.clone();
            bad["gpus"][0][field] = value;
            assert!(from_value(&bad).is_none(), "{field}");
        }
        let mut extra = good.clone();
        extra["gpus"][0]["fan"] = json!(1);
        assert!(from_value(&extra).is_none());
        assert!(from_value(&json!({"schema_version":2,"gpus":[]})).is_none());
    }

    #[test]
    fn cuda_versions_compare_by_part() {
        assert!(cuda_at_least("12.4", "12"));
        assert!(cuda_at_least("12.4", "12.4"));
        assert!(!cuda_at_least("12.4", "12.6"));
        assert!(cuda_at_least("13.0", "12.9"));
        assert!(!cuda_at_least("11.8", "12"));
    }
}
