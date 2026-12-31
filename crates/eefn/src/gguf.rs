//! Read what a GGUF model file says about itself, from its header only
//! (docs/MODEL-BACKENDS.md). Nothing is loaded or run; reading stops at the
//! end of the key-value metadata, and is bounded so a damaged or hostile
//! file cannot make it read or allocate much.
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::io::{BufReader, Read};
use std::path::Path;

/// Read at most this much of a file's header.
const MAX_HEADER_BYTES: u64 = 64 << 20;
const MAX_KEYS: u64 = 65_536;
const MAX_STRING: u64 = 1 << 20;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct GgufInfo {
    pub version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub architecture: Option<String>,
    /// Such as "Q4_K_M", from general.file_type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quantization: Option<String>,
    /// The context length the model was trained for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layers: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameters: Option<u64>,
    /// Whether its chat template was made for tools. Unknown without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    pub size_bytes: u64,
}

/// llama.cpp's general.file_type names.
pub fn quantization_name(file_type: u64) -> Option<&'static str> {
    Some(match file_type {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        8 => "Q5_0",
        9 => "Q5_1",
        10 => "Q2_K",
        11 => "Q3_K_S",
        12 => "Q3_K_M",
        13 => "Q3_K_L",
        14 => "Q4_K_S",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        19 => "IQ2_XXS",
        20 => "IQ2_XS",
        21 => "Q2_K_S",
        22 => "IQ3_XS",
        23 => "IQ3_XXS",
        24 => "IQ1_S",
        25 => "IQ4_NL",
        26 => "IQ3_S",
        27 => "IQ3_M",
        28 => "IQ2_S",
        29 => "IQ2_M",
        30 => "IQ4_XS",
        31 => "IQ1_M",
        32 => "BF16",
        _ => return None,
    })
}

pub fn read(path: &Path) -> Result<GgufInfo> {
    let file = std::fs::File::open(path).context("Cannot open the GGUF file")?;
    let size_bytes = file.metadata()?.len();
    let mut info = parse(BufReader::new(file).take(MAX_HEADER_BYTES))?;
    info.size_bytes = size_bytes;
    Ok(info)
}

/// At most this many files in a models folder are read.
pub const MAX_FOLDER_FILES: usize = 64;

/// A GGUF file found in a models folder.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Found {
    pub path: std::path::PathBuf,
    /// A model id made from the file name, such as "qwen2.5-7b-instruct-q4_k_m".
    pub model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub info: Option<GgufInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A model id from a GGUF file name: lowercase letters, digits, '.', '-'
/// and '_', at most 64 characters.
pub fn model_id_for(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_string_lossy().to_ascii_lowercase();
    let mut id: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    id = id
        .trim_matches(|c| c == '-' || c == '.')
        .chars()
        .take(64)
        .collect();
    (!id.is_empty()).then_some(id)
}

/// The GGUF files directly in `dir` (not its subfolders), sorted by name,
/// with what each header says. Vision projector files (`mmproj`) are left
/// out: they are not models on their own. Nothing is loaded or run.
pub fn scan(dir: &Path) -> Result<Vec<Found>> {
    let mut paths: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("Cannot read the models folder {}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
                && !path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().contains("mmproj"))
        })
        .collect();
    paths.sort_by_key(|p| p.to_string_lossy().to_ascii_lowercase());
    paths.truncate(MAX_FOLDER_FILES);
    Ok(paths
        .into_iter()
        .filter_map(|path| {
            let model_id = model_id_for(&path)?;
            let (info, error) = match read(&path) {
                Ok(info) => (Some(info), None),
                Err(e) => (None, Some(format!("{e:#}"))),
            };
            Some(Found {
                path,
                model_id,
                info,
                error,
            })
        })
        .collect())
}

enum Scalar {
    Int(u64),
    Text(String),
    Other,
}

struct Reader<R> {
    inner: R,
}
impl<R: Read> Reader<R> {
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut buffer = [0; N];
        self.inner
            .read_exact(&mut buffer)
            .context("GGUF header ends early")?;
        Ok(buffer)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.bytes()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.bytes()?))
    }
    fn skip(&mut self, count: u64) -> Result<()> {
        let skipped = std::io::copy(&mut (&mut self.inner).take(count), &mut std::io::sink())?;
        if skipped != count {
            bail!("GGUF header ends early")
        }
        Ok(())
    }
    fn string(&mut self) -> Result<String> {
        let length = self.u64()?;
        if length > MAX_STRING {
            bail!("GGUF string too long")
        }
        let mut text = vec![0; length as usize];
        self.inner
            .read_exact(&mut text)
            .context("GGUF header ends early")?;
        Ok(String::from_utf8_lossy(&text).into_owned())
    }
    fn value(&mut self, kind: u32) -> Result<Scalar> {
        Ok(match kind {
            0 | 1 => Scalar::Int(self.bytes::<1>()?[0] as u64),
            2 | 3 => Scalar::Int(u16::from_le_bytes(self.bytes()?) as u64),
            4 => Scalar::Int(self.u32()? as u64),
            5 => Scalar::Int(i32::from_le_bytes(self.bytes()?).max(0) as u64),
            6 => {
                self.skip(4)?;
                Scalar::Other
            }
            7 => {
                self.skip(1)?;
                Scalar::Other
            }
            8 => Scalar::Text(self.string()?),
            9 => {
                let element = self.u32()?;
                let count = self.u64()?;
                match element {
                    0 | 1 | 7 => self.skip(count.saturating_mul(1))?,
                    2 | 3 => self.skip(count.saturating_mul(2))?,
                    4..=6 => self.skip(count.saturating_mul(4))?,
                    10..=12 => self.skip(count.saturating_mul(8))?,
                    8 => {
                        for _ in 0..count {
                            let length = self.u64()?;
                            self.skip(length)?;
                        }
                    }
                    _ => bail!("GGUF array type not supported"),
                }
                Scalar::Other
            }
            10 => Scalar::Int(self.u64()?),
            11 => Scalar::Int(i64::from_le_bytes(self.bytes()?).max(0) as u64),
            12 => {
                self.skip(8)?;
                Scalar::Other
            }
            _ => bail!("GGUF value type not supported"),
        })
    }
}

/// Parse a header from its first bytes.
pub fn parse(source: impl Read) -> Result<GgufInfo> {
    let mut reader = Reader { inner: source };
    if &reader.bytes::<4>()? != b"GGUF" {
        bail!("Not a GGUF file")
    }
    let version = reader.u32()?;
    if !(2..=3).contains(&version) {
        bail!("GGUF version {version} not supported")
    }
    let _tensors = reader.u64()?;
    let keys = reader.u64()?;
    if keys > MAX_KEYS {
        bail!("GGUF header has too many keys")
    }
    let mut info = GgufInfo {
        version,
        ..Default::default()
    };
    let mut ints = std::collections::BTreeMap::new();
    for _ in 0..keys {
        let key = reader.string()?;
        let kind = reader.u32()?;
        match reader.value(kind)? {
            Scalar::Text(text) if key == "general.name" => info.name = Some(text),
            Scalar::Text(text) if key == "general.architecture" => info.architecture = Some(text),
            // The template names the tools it was given; a model without that
            // may still use some, but was not made for it.
            Scalar::Text(text) if key == "tokenizer.chat_template" => {
                info.tools = Some(text.contains("tools") || text.contains("tool_call"));
            }
            Scalar::Int(value) => {
                ints.insert(key, value);
            }
            _ => {}
        }
    }
    info.quantization = ints
        .get("general.file_type")
        .and_then(|t| quantization_name(*t))
        .map(str::to_owned);
    info.parameters = ints.get("general.parameter_count").copied();
    if let Some(arch) = &info.architecture {
        info.context_length = ints.get(&format!("{arch}.context_length")).copied();
        info.layers = ints.get(&format!("{arch}.block_count")).copied();
    }
    if info.name.as_ref().is_some_and(|n| n.len() > 256) {
        info.name = None;
    }
    if info.architecture.as_ref().is_some_and(|a| a.len() > 64) {
        info.architecture = None;
        info.context_length = None;
        info.layers = None;
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(out: &mut Vec<u8>, value: &str) {
        out.extend((value.len() as u64).to_le_bytes());
        out.extend(value.as_bytes());
    }
    fn header(entries: &[(&str, u32, Vec<u8>)]) -> Vec<u8> {
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(1u64.to_le_bytes());
        out.extend((entries.len() as u64).to_le_bytes());
        for (key, kind, value) in entries {
            text(&mut out, key);
            out.extend(kind.to_le_bytes());
            out.extend(value);
        }
        out
    }
    fn string_value(value: &str) -> Vec<u8> {
        let mut out = Vec::new();
        text(&mut out, value);
        out
    }

    #[test]
    fn reads_name_architecture_quantization_and_context() {
        let mut tokens = 8u32.to_le_bytes().to_vec();
        tokens.extend(2u64.to_le_bytes());
        text(&mut tokens, "<s>");
        text(&mut tokens, "</s>");
        let bytes = header(&[
            ("general.architecture", 8, string_value("llama")),
            ("general.name", 8, string_value("Tiny Model")),
            ("general.file_type", 4, 15u32.to_le_bytes().to_vec()),
            ("tokenizer.ggml.tokens", 9, tokens),
            ("llama.context_length", 4, 4096u32.to_le_bytes().to_vec()),
            ("llama.block_count", 4, 22u32.to_le_bytes().to_vec()),
            ("llama.rope.freq_base", 6, 10000f32.to_le_bytes().to_vec()),
        ]);
        let info = parse(&bytes[..]).unwrap();
        assert_eq!(info.version, 3);
        assert_eq!(info.name.as_deref(), Some("Tiny Model"));
        assert_eq!(info.architecture.as_deref(), Some("llama"));
        assert_eq!(info.quantization.as_deref(), Some("Q4_K_M"));
        assert_eq!(info.context_length, Some(4096));
        assert_eq!(info.layers, Some(22));
    }

    #[test]
    fn the_chat_template_tells_whether_it_was_made_for_tools() {
        let tools = |template: Option<&str>| {
            let entry = template.map(|t| ("tokenizer.chat_template", 8, string_value(t)));
            parse(&header(entry.as_slice())[..]).unwrap().tools
        };
        assert_eq!(
            tools(Some("{% if tools %}{{ tools }}{% endif %}")),
            Some(true)
        );
        assert_eq!(tools(Some("{{ messages[0].content }}")), Some(false));
        assert_eq!(tools(None), None);
    }

    #[test]
    fn refuses_other_files_and_truncated_or_oversized_headers() {
        assert!(parse(&b"PK\x03\x04rest"[..]).is_err());
        let mut bytes = header(&[("general.name", 8, string_value("x"))]);
        bytes.truncate(bytes.len() - 1);
        assert!(parse(&bytes[..]).is_err());
        let mut huge = b"GGUF".to_vec();
        huge.extend(3u32.to_le_bytes());
        huge.extend(0u64.to_le_bytes());
        huge.extend(u64::MAX.to_le_bytes());
        assert!(parse(&huge[..]).is_err());
        let mut long = b"GGUF".to_vec();
        long.extend(3u32.to_le_bytes());
        long.extend(0u64.to_le_bytes());
        long.extend(1u64.to_le_bytes());
        long.extend(u64::MAX.to_le_bytes());
        assert!(parse(&long[..]).is_err());
    }

    #[test]
    fn a_file_reports_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tiny.gguf");
        let mut bytes = header(&[("general.file_type", 4, 7u32.to_le_bytes().to_vec())]);
        bytes.extend([0; 32]);
        std::fs::write(&path, &bytes).unwrap();
        let info = read(&path).unwrap();
        assert_eq!(info.size_bytes, bytes.len() as u64);
        assert_eq!(info.quantization.as_deref(), Some("Q8_0"));
    }

    #[test]
    fn a_models_folder_lists_its_gguf_files_but_not_projectors() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "B Model Q4_K_M.gguf",
            "a.gguf",
            "mmproj-a.gguf",
            "notes.txt",
        ] {
            std::fs::write(dir.path().join(name), b"not a real header").unwrap();
        }
        let found = scan(dir.path()).unwrap();
        let ids: Vec<_> = found.iter().map(|f| f.model_id.as_str()).collect();
        assert_eq!(ids, ["a", "b-model-q4_k_m"]);
        assert!(found.iter().all(|f| f.info.is_none() && f.error.is_some()));
    }
}
