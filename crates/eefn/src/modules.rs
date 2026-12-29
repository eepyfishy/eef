//! Modules: optional parts of eef that the owner adds to a PC, such as the
//! Python runtime, media capture, input control, a dashboard design or a
//! notification renderer. This file holds the manifest a module ships with and
//! the per-PC record of what is installed and enabled (`modules.json`, next to
//! the config file, with its own version number so 0.4 ignores it).
//!
//! Installing or enabling a module grants nothing: its capabilities are
//! advertisements, and the node's permissions and coordinator grants still
//! decide every call. See docs/V0.5-SLICE3-CHECK.md.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::module_access::{self, Level};

pub const MANIFEST_SCHEMA: u32 = 1;
pub const STATE_SCHEMA: u32 = 1;
const MAX_ID: usize = 64;
const MAX_LIST: usize = 64;
const MAX_TEXT: usize = 200;

/// What a module provides.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A runtime other modules build on (the bundled Python).
    Runtime,
    /// Capabilities an eef node can advertise (camera, microphone, ...).
    Capabilities,
    /// A dashboard design, served by the coordinator at /app/<id>/.
    #[serde(rename = "ui.dashboard")]
    Dashboard,
    /// Draws notifications on this PC.
    #[serde(rename = "ui.notifications")]
    NotificationRenderer,
}

/// The manifest a module ships with (`module.json` at its root).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    /// Namespaced, lowercase: `eef.media`, `someone.dark-dashboard`.
    pub id: String,
    pub version: String,
    pub kind: Kind,
    #[serde(default)]
    pub description: String,
    /// The oldest eef version it works with, such as "0.5.0".
    pub min_engine: String,
    /// Other modules that must be installed and enabled first.
    #[serde(default)]
    pub requires: Vec<String>,
    /// Capabilities it may advertise. Advertising is not permission.
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Node permissions it needs to be useful (`media.camera`, ...), shown to
    /// the owner before enabling. Enabling does not turn them on.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// APIs it offers, named in its namespace (crate::module_apis).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apis: Vec<crate::module_apis::Api>,
    /// Dashboard pages it adds (crate::module_pages).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<crate::module_pages::Entry>,
    /// Smaller blocks it adds to dashboard pages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<crate::module_pages::Entry>,
    /// Coordinator API routes its pages call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub api_routes: Vec<crate::module_pages::Route>,
    /// A helper program eefn keeps running while the module is enabled
    /// (crate::module_services).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<crate::module_services::Service>,
    /// Whether its program runs in the sandbox. Without it the module asks
    /// for full access (crate::module_access).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
}

/// Whether `id` is a well-formed module id such as `eef.chat`.
pub fn valid_module_id(id: &str) -> bool {
    valid_id(id)
}

pub(crate) fn valid_id(id: &str) -> bool {
    let mut parts = id.split('.');
    let namespace = parts.next().unwrap_or_default();
    let name = parts.collect::<Vec<_>>().join(".");
    let part = |text: &str| {
        !text.is_empty()
            && text.starts_with(|c: char| c.is_ascii_lowercase())
            && text
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.'))
            && !text.ends_with(['-', '.'])
            && !text.contains("..")
    };
    id.len() <= MAX_ID && part(namespace) && part(&name)
}

/// "major.minor.patch" with an optional "-label"; returns the numbers.
fn version_numbers(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.split_once('-').map_or(version, |(core, label)| {
        if label.is_empty() || label.len() > 32 {
            ""
        } else {
            core
        }
    });
    let mut numbers = core.split('.').map(|n| {
        if !n.is_empty() && n.len() <= 9 && n.bytes().all(|b| b.is_ascii_digit()) {
            n.parse::<u64>().ok()
        } else {
            None
        }
    });
    let parsed = (numbers.next()??, numbers.next()??, numbers.next()??);
    numbers.next().is_none().then_some(parsed)
}

fn valid_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_ID
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

impl Manifest {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != MANIFEST_SCHEMA {
            bail!(
                "module manifest schema {} is not supported",
                self.schema_version
            )
        }
        if !valid_id(&self.id) {
            bail!("module id must be namespaced and lowercase, like eef.media")
        }
        if version_numbers(&self.version).is_none() || version_numbers(&self.min_engine).is_none() {
            bail!("module version and min_engine must look like 0.5.0")
        }
        crate::module_apis::validate_all(&self.id, &self.apis)?;
        if self.description.chars().count() > MAX_TEXT {
            bail!("module description is too long")
        }
        for (name, list) in [
            ("requires", &self.requires),
            ("capabilities", &self.capabilities),
            ("permissions", &self.permissions),
        ] {
            if list.len() > MAX_LIST {
                bail!("module {name} list is too long")
            }
            let mut sorted = list.clone();
            sorted.sort();
            sorted.dedup();
            if sorted.len() != list.len() {
                bail!("module {name} has duplicates")
            }
        }
        if self
            .requires
            .iter()
            .any(|id| !valid_id(id) || *id == self.id)
        {
            bail!("module requires must name other modules")
        }
        if !self.capabilities.iter().all(|c| valid_name(c))
            || !self.permissions.iter().all(|p| valid_name(p))
        {
            bail!("module capabilities and permissions must be lowercase names")
        }
        if self.is_ui() && !self.capabilities.is_empty() {
            bail!("a UI module advertises no capabilities")
        }
        crate::module_pages::validate(&self.pages, &self.blocks, &self.api_routes)?;
        if let Some(service) = &self.service {
            if self.is_ui() {
                bail!("a UI module runs no helper program")
            }
            service.validate()?;
            if service.endpoint && self.level == Some(Level::Sandboxed) {
                bail!("a sandboxed module has no network, so it offers no endpoint")
            }
        }
        if self.level.is_some() && self.is_ui() {
            bail!("a UI module runs in the dashboard, not at a level")
        }
        if self.kind != Kind::Dashboard
            && !(self.pages.is_empty() && self.blocks.is_empty() && self.api_routes.is_empty())
        {
            bail!("only dashboard modules add pages, blocks and API routes")
        }
        Ok(())
    }

    fn is_ui(&self) -> bool {
        matches!(self.kind, Kind::Dashboard | Kind::NotificationRenderer)
    }

    /// How much of the PC its program gets; None when it has none: a UI
    /// module, a runtime others use, or a part of eef itself.
    pub fn level(&self) -> Option<Level> {
        const PARTS: [&str; 3] = ["eef.chat", "eef.cuda-runtime", "eef.python"];
        if self.is_ui() || (PARTS.contains(&self.id.as_str()) && self.service.is_none()) {
            return None;
        }
        Some(self.level.unwrap_or(Level::FullAccess))
    }

    /// Whether this eef version is new enough for the module.
    pub fn supports(&self, engine_version: &str) -> bool {
        supports(&self.min_engine, engine_version)
    }
}

pub(crate) fn supports(min_engine: &str, engine_version: &str) -> bool {
    match (version_numbers(engine_version), version_numbers(min_engine)) {
        (Some(engine), Some(min)) => engine >= min,
        _ => false,
    }
}

/// One installed module on this PC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Installed {
    pub version: String,
    pub kind: Kind,
    /// Installed but disabled keeps its files and settings.
    pub enabled: bool,
    /// Where the files are when they are not under `modules/<id>/<version>/`:
    /// the Python runtime an earlier eef node bundled, kept in place on upgrade.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<PathBuf>,
}

/// `modules.json`: what is installed here. A missing file means none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub schema_version: u32,
    pub modules: BTreeMap<String, Installed>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            schema_version: STATE_SCHEMA,
            modules: BTreeMap::new(),
        }
    }
}

impl State {
    /// `modules.json` beside the eef node's config file.
    pub fn path_for(config: &Path) -> PathBuf {
        config.with_file_name("modules.json")
    }

    pub fn load(path: &Path) -> Result<Self> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error).context("module state could not be read"),
        };
        let state: Self =
            serde_json::from_slice(&bytes).context("module state is not in a known shape")?;
        state.validate()?;
        Ok(state)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        crate::setup::write_json(path, &serde_json::to_value(self)?)
    }

    fn validate(&self) -> Result<()> {
        if self.schema_version != STATE_SCHEMA {
            bail!(
                "module state version {} is newer than this eef node; kept unchanged",
                self.schema_version
            )
        }
        if self.modules.len() > 256 {
            bail!("too many modules recorded")
        }
        for (id, module) in &self.modules {
            if !valid_id(id) || version_numbers(&module.version).is_none() {
                bail!("module state names an invalid module")
            }
        }
        Ok(())
    }

    /// Whether this eef node may use a module's files at startup. A module
    /// with no record is still part of the bundle and works as in 0.4; a
    /// recorded one must be enabled, and so must everything it requires.
    pub fn permits(&self, id: &str, manifests: &BTreeMap<String, Manifest>) -> bool {
        fn check(
            state: &State,
            id: &str,
            manifests: &BTreeMap<String, Manifest>,
            depth: usize,
        ) -> bool {
            depth < 8
                && state.modules.get(id).is_none_or(|m| m.enabled)
                && manifests.get(id).is_none_or(|manifest| {
                    manifest
                        .requires
                        .iter()
                        .all(|need| check(state, need, manifests, depth + 1))
                })
        }
        check(self, id, manifests, 0)
    }

    /// Enable or disable an installed module. Enabling checks that what it
    /// requires is enabled; disabling refuses while an enabled module needs it.
    pub fn set_enabled(
        &mut self,
        id: &str,
        enabled: bool,
        manifests: &BTreeMap<String, Manifest>,
    ) -> Result<bool> {
        let current = self
            .modules
            .get(id)
            .with_context(|| format!("module {id} is not installed"))?
            .enabled;
        if current == enabled {
            return Ok(false);
        }
        if enabled {
            let manifest = manifests
                .get(id)
                .with_context(|| format!("module {id} has no manifest"))?;
            if let Some(missing) = manifest
                .requires
                .iter()
                .find(|need| !self.modules.get(*need).is_some_and(|m| m.enabled))
            {
                bail!("module {id} needs {missing} enabled first")
            }
            let enabled = self
                .modules
                .iter()
                .filter(|(_, m)| m.enabled)
                .filter_map(|(other, _)| manifests.get(other))
                .map(|m| (m.id.as_str(), m.apis.as_slice()));
            if let Some((owner, api)) = crate::module_apis::clash(id, &manifest.apis, enabled) {
                bail!(
                    "module {id} offers {api}, which {owner} already offers at the same major version; disable {owner} first to use {id} instead"
                )
            }
        } else if let Some(user) = self.modules.iter().find(|(other, m)| {
            m.enabled
                && manifests
                    .get(*other)
                    .is_some_and(|manifest| manifest.requires.iter().any(|need| need == id))
        }) {
            bail!("module {} needs {id}; disable it first", user.0)
        }
        self.modules.get_mut(id).expect("checked above").enabled = enabled;
        Ok(true)
    }
}

/// The modules `modules.json` beside `config` records as enabled, sorted by
/// id: what an eef node reports in its heartbeat. None when the file cannot
/// be read; an empty list when nothing is recorded.
pub fn enabled_ids(config: &Path) -> Option<Vec<String>> {
    let state = State::load(&State::path_for(config)).ok()?;
    let enabled = state.modules.iter().filter(|(_, m)| m.enabled);
    Some(enabled.map(|(id, _)| id.clone()).collect())
}

/// A heartbeat's `modules` list, when it is one: at most 64 well-formed ids.
pub fn ids_from_value(value: &serde_json::Value) -> Option<Vec<String>> {
    let list: Vec<String> = serde_json::from_value(value.clone()).ok()?;
    (list.len() <= MAX_LIST && list.iter().all(|id| valid_id(id))).then_some(list)
}

/// The modules this eef version knows how to provide today. Their files are
/// still bundled; slice 3 later ships them separately.
pub fn catalogue() -> BTreeMap<String, Manifest> {
    let entry =
        |id: &str, kind, description: &str, requires: &[&str], caps: &[&str], perms: &[&str]| {
            let manifest = Manifest {
                schema_version: MANIFEST_SCHEMA,
                id: id.into(),
                version: crate::VERSION.into(),
                kind,
                description: description.into(),
                min_engine: crate::VERSION.into(),
                requires: requires.iter().map(|s| (*s).into()).collect(),
                capabilities: caps.iter().map(|s| (*s).into()).collect(),
                permissions: perms.iter().map(|s| (*s).into()).collect(),
                apis: Vec::new(),
                pages: Vec::new(),
                blocks: Vec::new(),
                api_routes: Vec::new(),
                service: None,
                level: None,
            };
            (id.to_owned(), manifest)
        };
    [
        entry(
            "eef.python",
            Kind::Runtime,
            "Bundled Python runtime for plugins",
            &[],
            &[],
            &[],
        ),
        entry(
            "eef.media",
            Kind::Capabilities,
            "Camera, microphone, screen capture, audio output and speech",
            &["eef.python"],
            &[
                "audio.capture",
                "audio.play",
                "camera.capture",
                "screen.capture",
                "tts.speak",
            ],
            &[
                "media.audio_output",
                "media.camera",
                "media.microphone",
                "media.screen_capture",
                "media.tts",
            ],
        ),
        entry(
            "eef.chat",
            Kind::Capabilities,
            "Text chat with the people at the other nodes of this network",
            &[],
            &["chat.message"],
            &[],
        ),
        entry(
            crate::connect_helper::MODULE,
            Kind::Runtime,
            "Connects PCs on different home networks without router settings",
            &[],
            &[],
            &[],
        ),
        entry(
            "eef.llamacpp",
            Kind::Runtime,
            "llama.cpp server for GGUF models, the default model backend",
            &[],
            &[],
            &[],
        ),
        entry(
            "eef.llamacpp-cuda",
            Kind::Runtime,
            "llama.cpp server built for NVIDIA graphics cards (CUDA)",
            &["eef.cuda-runtime"],
            &[],
            &[],
        ),
        entry(
            "eef.cuda-runtime",
            Kind::Runtime,
            "NVIDIA CUDA libraries the CUDA llama.cpp server needs",
            &[],
            &[],
            &[],
        ),
        entry(
            "eef.llamacpp-vulkan",
            Kind::Runtime,
            "llama.cpp server for most graphics cards (Vulkan)",
            &[],
            &[],
            &[],
        ),
        entry(
            "eef.input",
            Kind::Capabilities,
            "Keyboard and mouse control",
            &["eef.python"],
            &["input.control", "keyboard"],
            &["media.input_control"],
        ),
    ]
    .into()
}

/// Who asks for a module change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The owner on this PC (the eefn command line, tray or local app).
    Local,
    /// Another PC, under this eef node's remote-settings mode for it.
    Remote(RemoteMode),
}

/// docs/REMOTE-SETTINGS.md: set only locally, Disabled by default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum RemoteMode {
    #[default]
    Disabled,
    Prompt,
    Always,
}

#[derive(Clone, Debug, PartialEq, Eq, clap::Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// List the modules this eef node knows and whether each is installed and enabled.
    List {},
    /// Mark a module enabled. Turns on no permission; feature permissions stay as they are.
    Enable { id: String },
    /// Mark a module disabled, keeping its files and settings. A running eef
    /// node stops using it within seconds.
    Disable { id: String },
    /// Take an installed module out and delete its files. Its settings and
    /// saved data stay, for when it is installed again. Only on this PC.
    Uninstall { id: String },
    /// Install a module from a local archive: a .zip with `module.json` at its
    /// root. Nothing is downloaded. The archive's SHA-256 must match the one
    /// given; its files go under `modules/<id>/<version>/` beside the config.
    Install {
        archive: PathBuf,
        /// The archive's expected SHA-256, from its release notes. Leave it
        /// out for a module this eef node's installer pins in module-pins.json.
        #[arg(long)]
        sha256: Option<String>,
        /// Give it full access to this PC without the question: the module's
        /// name, after reading the warning in docs/MODULE-SANDBOX.md.
        #[arg(long, value_name = "NAME")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_access: Option<String>,
    },
    /// Download a module an added index offers, check its size and SHA-256,
    /// and install it. Only on this PC, and only when asked.
    Get {
        id: String,
        /// A version the index lists; the newest one without it.
        #[arg(long)]
        version: Option<String>,
        /// Give it full access to this PC without the question: the module's
        /// name, after reading the warning in docs/MODULE-SANDBOX.md.
        #[arg(long, value_name = "NAME")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_access: Option<String>,
    },
    /// Bring installed modules that eef itself releases, such as llama.cpp, to
    /// the version this eef node offers. Other people's modules stay as they
    /// are. A module that is off stays off.
    Update {
        /// Only these; all of them without a name.
        #[serde(default)]
        ids: Vec<String>,
    },
    /// Give an installed module, or a Python plugin file, full access to this
    /// PC. Asks for its name first. Only on this PC.
    Allow {
        /// The module, or the path of a plugin from the settings.
        module: String,
        /// Its name typed out, in place of the question.
        #[arg(long, value_name = "NAME")]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_access: Option<String>,
    },
    /// Take full access away again. A module that needs it stops; a plugin
    /// goes back to the sandbox.
    Disallow { module: String },
    /// Let a module's program use something of this PC that its manifest asks
    /// for, such as `models` (docs/MODULE-LINK.md). Only on this PC.
    Permit {
        module: String,
        what: String,
        /// Take it away again.
        #[arg(long)]
        #[serde(default)]
        off: bool,
    },
    /// What modules may do on this PC through jobs they ask for
    /// (docs/MODULE-COMMANDS.md). Commands that are not listed ask each time.
    Commands {},
    /// Decide one of those commands for a module, also one that runs on
    /// another node. Only on this PC.
    Command {
        module: String,
        /// Such as `system.info`, `screen.capture` or `filesystem.read`.
        command: String,
        choice: crate::module_commands::Choice,
    },
    /// List the modules the added module indexes offer (docs/MODULE-INDEX.md).
    Available {},
    /// Which llama.cpp build suits this PC's graphics card. Downloads nothing.
    SuggestLlama {},
    /// The APIs the enabled modules offer (docs/MODULE-APIS.md).
    Apis {},
    /// The helper programs of enabled modules: running or not, restarts,
    /// last exit and log (docs/MODULE-SERVICES.md).
    Services {},
    /// Give a module's helper its settings: a JSON object file, such as the
    /// keys it accepts. The helper is restarted with them. Only on this PC.
    ServiceSettings { id: String, file: PathBuf },
    /// Add a module index file. Nothing is downloaded.
    AddIndex { file: PathBuf },
    /// Stop using a module index file.
    RemoveIndex { file: PathBuf },
}

impl Action {
    /// Whether it answers the question about full access.
    pub fn gives_full_access(&self) -> bool {
        matches!(
            self,
            Action::Allow { .. }
                | Action::Install {
                    full_access: Some(_),
                    ..
                }
                | Action::Get {
                    full_access: Some(_),
                    ..
                }
        )
    }
}

const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const PINS_SCHEMA: u32 = 1;

/// One pinned module archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub version: String,
    pub sha256: String,
    /// The installer brings its archive but only offers it: it is installed
    /// when someone here asks for it ([`offered`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub offer: bool,
}

/// `module-pins.json`, shipped by the eef node installer beside eefn.exe and
/// covered by its installed-file hash inventory. It names the module archives
/// released with this eef version. Modules never write there. It stops a
/// mismatched or altered archive, not code already running as this Windows
/// user, which could change it like any installed file; a signed release
/// manifest replaces it once release signing exists.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pins {
    pub schema_version: u32,
    pub modules: BTreeMap<String, Pin>,
}
impl Pins {
    /// The pins of the running eef node's installed package; none when absent
    /// or unreadable (then only an owner-given SHA-256 installs a module).
    pub fn current() -> Self {
        crate::runtime_layout::RuntimeLayout::current()
            .ok()
            .and_then(|layout| Self::load(&layout.module_pins()).ok())
            .unwrap_or_default()
    }
    pub fn load(path: &Path) -> Result<Self> {
        let pins: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if pins.schema_version != PINS_SCHEMA {
            bail!("module pins version is not supported")
        }
        Ok(pins)
    }
    fn matching(&self, sha256: &str) -> Option<(&String, &Pin)> {
        self.modules
            .iter()
            .find(|(_, pin)| pin.sha256.eq_ignore_ascii_case(sha256))
    }
}

/// Where installed module files live: `modules/` beside the eef node's config.
pub fn files_dir(config: &Path) -> PathBuf {
    config.with_file_name("modules")
}

/// The interpreter of an installed, enabled eef.python module, if its files
/// are in place: `modules/eef.python/<version>/python/python.exe` (Windows)
/// or `.../python/bin/python3`.
pub fn installed_python(config: &Path) -> Option<PathBuf> {
    let state = State::load(&State::path_for(config)).ok()?;
    let module = state.modules.get("eef.python").filter(|m| m.enabled)?;
    let root = module.location.clone().unwrap_or_else(|| {
        files_dir(config)
            .join("eef.python")
            .join(&module.version)
            .join("python")
    });
    let executable = python_in(&root);
    executable.is_file().then_some(executable)
}

/// llama.cpp builds as modules, the first one installed and enabled wins:
/// CUDA, then Vulkan, then the CPU build (docs/MODEL-BACKENDS.md).
pub const LLAMACPP_BUILDS: [&str; 3] = ["eef.llamacpp-cuda", "eef.llamacpp-vulkan", "eef.llamacpp"];

/// A llama-server from a module, and the folders its libraries are in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlamaServer {
    pub module: &'static str,
    pub binary: PathBuf,
    /// Searched for libraries before PATH (the CUDA runtime module).
    pub library_dirs: Vec<PathBuf>,
}
impl LlamaServer {
    /// A graphics-card build, used in place of the bundled CPU one.
    pub fn is_gpu(&self) -> bool {
        self.module != "eef.llamacpp"
    }
}

fn enabled_root(config: &Path, state: &State, id: &str) -> Option<PathBuf> {
    let module = state.modules.get(id).filter(|m| m.enabled)?;
    let root = module
        .location
        .clone()
        .unwrap_or_else(|| files_dir(config).join(id).join(&module.version));
    root.is_dir().then_some(root)
}

/// llama-server from an installed, enabled llama.cpp module, if its files are
/// in place: `modules/<id>/<version>/llama-server.exe` (or `llama-server`
/// elsewhere). The CUDA build counts only with the CUDA runtime module.
pub fn installed_llama_server(config: &Path) -> Option<LlamaServer> {
    let state = State::load(&State::path_for(config)).ok()?;
    for module in LLAMACPP_BUILDS {
        let Some(root) = enabled_root(config, &state, module) else {
            continue;
        };
        let binary = root.join(if cfg!(windows) {
            "llama-server.exe"
        } else {
            "llama-server"
        });
        if !binary.is_file() {
            continue;
        }
        let mut library_dirs = Vec::new();
        if module == "eef.llamacpp-cuda" {
            let Some(runtime) = enabled_root(config, &state, "eef.cuda-runtime") else {
                continue;
            };
            library_dirs.push(runtime);
        }
        return Some(LlamaServer {
            module,
            binary,
            library_dirs,
        });
    }
    None
}

/// Which llama.cpp build suits this PC, from its graphics card readings.
/// A suggestion only: nothing is downloaded or installed.
pub fn suggest_llama_build(gpus: Option<&crate::gpu_sensors::Gpus>) -> serde_json::Value {
    let nvidia = gpus.is_some_and(|g| !g.gpus.is_empty());
    let cuda = gpus
        .and_then(|g| g.cuda_driver.as_deref())
        .is_some_and(|have| crate::gpu_sensors::cuda_at_least(have, "12.4"));
    let (modules, why): (&[&str], &str) = if nvidia && cuda {
        (
            &["eef.llamacpp-cuda", "eef.cuda-runtime"],
            "an NVIDIA graphics card whose driver supports CUDA 12.4",
        )
    } else if nvidia {
        (
            &["eef.llamacpp-vulkan"],
            "an NVIDIA graphics card whose driver is older than CUDA 12.4; updating the driver allows the CUDA build",
        )
    } else {
        (
            &[],
            "no NVIDIA graphics card was found; the bundled CPU build is used, and eef.llamacpp-vulkan suits most AMD and Intel graphics cards",
        )
    };
    serde_json::json!({"schema_version":1,"report_type":"llama_build_suggestion",
        "suggested":modules,"why":why,
        "note":"Nothing is downloaded until the person here runs eefn modules get <id> for each one."})
}

fn python_in(root: &Path) -> PathBuf {
    if cfg!(windows) {
        root.join("python.exe")
    } else {
        root.join("bin").join("python3")
    }
}

/// An eef node upgraded from one that bundled Python keeps that runtime as
/// its eef.python module: the first folder in `kept` that holds an interpreter
/// is recorded, enabled, where it is. Nothing is moved, copied or deleted.
/// Does nothing once eef.python is recorded (installed, kept or disabled).
pub fn keep_earlier_python(config: &Path, kept: &[PathBuf]) -> Result<Option<PathBuf>> {
    let path = State::path_for(config);
    let mut state = State::load(&path)?;
    if state.modules.contains_key("eef.python") {
        return Ok(None);
    }
    let Some(root) = kept.iter().find(|root| python_in(root).is_file()) else {
        return Ok(None);
    };
    let manifests = catalogue();
    let manifest = manifests
        .get("eef.python")
        .context("eef.python is not a known module")?;
    state.modules.insert(
        "eef.python".into(),
        Installed {
            version: manifest.version.clone(),
            kind: manifest.kind,
            enabled: true,
            location: Some(root.clone()),
        },
    );
    state.save(&path)?;
    Ok(Some(root.clone()))
}

/// Chat is on until someone at this PC turns it off: a record of either kind
/// is kept as it is. Returns whether this start turned it on.
pub fn start_with_chat(config: &Path) -> Result<bool> {
    let path = State::path_for(config);
    let mut state = State::load(&path)?;
    if state.modules.contains_key(crate::chat::MODULE) {
        return Ok(false);
    }
    let manifests = catalogue();
    let manifest = manifests
        .get(crate::chat::MODULE)
        .context("eef.chat is not a known module")?;
    state.modules.insert(
        manifest.id.clone(),
        Installed {
            version: manifest.version.clone(),
            kind: manifest.kind,
            enabled: true,
            location: None,
        },
    );
    state.save(&path)?;
    Ok(true)
}

const SHIPPED_FILE: &str = "shipped-modules.json";

/// Which version of each shipped module this PC was given. It is what keeps a
/// module the owner turned off, or an update that failed, from coming back.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Shipped {
    schema_version: u32,
    modules: BTreeMap<String, String>,
}

/// Modules that are part of the eef node itself but stay programs of their
/// own: the installer brings `<id>-module.zip` in `archives`, pinned like any
/// released module. Each is installed and enabled once; a newer one replaces
/// it on an update and stays off if the owner turned it off.
/// Returns what was added.
pub fn add_shipped(config: &Path, archives: &Path, pins: &Pins) -> Result<Vec<String>> {
    let given = config.with_file_name(SHIPPED_FILE);
    let mut shipped: Shipped = match std::fs::read(&given) {
        Ok(bytes) => serde_json::from_slice(&bytes).context("shipped modules are unreadable")?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Shipped::default(),
        Err(error) => return Err(error).context("shipped modules could not be read"),
    };
    let mut added = Vec::new();
    for (id, pin) in &pins.modules {
        let archive = archives.join(format!("{id}-module.zip"));
        let before = shipped.modules.get(id).cloned();
        if before.as_ref() == Some(&pin.version) || !archive.is_file() {
            continue;
        }
        let path = State::path_for(config);
        let mut state = State::load(&path)?;
        let folder = |version: &str| files_dir(config).join(id).join(version);
        let recorded = state.modules.get(id).cloned();
        if pin.offer && recorded.is_none() {
            continue;
        }
        // A record without files comes from enabling it before it was shipped.
        let newer = recorded.as_ref().is_none_or(|old| {
            old.location.is_none()
                && (!folder(&old.version).join("module.json").is_file()
                    || version_numbers(&old.version) < version_numbers(&pin.version))
        });
        // Given before and gone now: the owner removed it.
        if newer && (recorded.is_some() || before.is_none()) {
            if folder(&pin.version).join("module.json").is_file() {
                // Put in place by a start that ended before it was recorded.
                state.modules.insert(
                    id.clone(),
                    Installed {
                        version: pin.version.clone(),
                        kind: Kind::Runtime,
                        enabled: true,
                        location: None,
                    },
                );
            } else {
                let manifests = known_manifests(config, &state);
                install(
                    config, &mut state, &manifests, &archive, None, pins, false, None,
                )?;
            }
            if let (Some(old), Some(new)) = (&recorded, state.modules.get_mut(id)) {
                new.enabled = old.enabled;
            }
            state.save(&path)?;
            added.push(format!("{id} {}", pin.version));
            // Its program may still be ending; then the old files stay.
            if let Some(old) = recorded.filter(|old| before.as_ref() == Some(&old.version)) {
                let _ = std::fs::remove_dir_all(folder(&old.version));
            }
        }
        shipped.schema_version = 1;
        shipped.modules.insert(id.clone(), pin.version.clone());
        crate::setup::write_json(&given, &serde_json::to_value(&shipped)?)?;
    }
    Ok(added)
}

/// [`add_shipped`] for the package this program runs from.
pub fn add_shipped_here(config: &Path) -> Result<Vec<String>> {
    let layout = crate::runtime_layout::RuntimeLayout::current()?;
    add_shipped(config, &layout.shipped_modules(), &Pins::current())
}

/// The modules the installer brings and only offers, each with its archive.
/// One whose archive does not match its pin is left out.
pub fn offered(archives: &Path, pins: &Pins) -> Vec<(Manifest, Pin, PathBuf)> {
    use sha2::Digest;
    let read = |id: &str, pin: &Pin| -> Option<(Manifest, Pin, PathBuf)> {
        let archive = archives.join(format!("{id}-module.zip"));
        let bytes = std::fs::read(&archive).ok()?;
        if format!("{:x}", sha2::Sha256::digest(&bytes)) != pin.sha256 {
            return None;
        }
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
        let manifest: Manifest = serde_json::from_reader(zip.by_name("module.json").ok()?).ok()?;
        manifest.validate().ok()?;
        (manifest.id == id && manifest.version == pin.version)
            .then(|| (manifest, pin.clone(), archive))
    };
    let offers = pins.modules.iter().filter(|(_, pin)| pin.offer);
    offers.filter_map(|(id, pin)| read(id, pin)).collect()
}

/// [`offered`] for the package this program runs from.
pub fn offered_here() -> Vec<(Manifest, Pin, PathBuf)> {
    crate::runtime_layout::RuntimeLayout::current()
        .map(|layout| offered(&layout.shipped_modules(), &Pins::current()))
        .unwrap_or_default()
}

/// Install a verified module archive and record it in `modules.json`.
fn install(
    config: &Path,
    state: &mut State,
    manifests: &BTreeMap<String, Manifest>,
    archive: &Path,
    sha256: Option<&str>,
    pins: &Pins,
    bypass: bool,
    full_access: Option<&str>,
) -> Result<Outcome> {
    use sha2::Digest;
    let given = sha256.map(|s| s.trim().to_ascii_lowercase());
    if given
        .as_ref()
        .is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        bail!("give the archive's SHA-256 as 64 hexadecimal characters")
    }
    let size = std::fs::metadata(archive)
        .context("module archive could not be read")?
        .len();
    if size > MAX_ARCHIVE_BYTES {
        bail!("module archive is larger than 512 MiB")
    }
    let bytes = std::fs::read(archive).context("module archive could not be read")?;
    let actual = format!("{:x}", sha2::Sha256::digest(&bytes));
    let pinned = pins.matching(&actual);
    match &given {
        Some(given) if *given != actual => {
            bail!("module archive does not match the given SHA-256; nothing was installed")
        }
        None if pinned.is_none() && !bypass => bail!(
            "this archive is not one released with this eef node; give its SHA-256 with --sha256 to install it anyway"
        ),
        _ => {}
    }
    if !bytes.starts_with(b"PK\x03\x04") {
        bail!("module archive is not a .zip file")
    }
    let root = files_dir(config);
    std::fs::create_dir_all(&root)?;
    let staging = tempfile::Builder::new()
        .prefix(".installing-")
        .tempdir_in(&root)
        .context("module staging folder could not be created")?;
    crate::updater::extract_zip(&bytes, staging.path())?;
    let manifest: Manifest = serde_json::from_slice(
        &std::fs::read(staging.path().join("module.json"))
            .context("module archive has no module.json at its root")?,
    )
    .context("module.json is not in a known shape")?;
    manifest.validate()?;
    if given.is_none() {
        if let Some((id, pin)) = pinned {
            if *id != manifest.id || pin.version != manifest.version {
                bail!("module archive does not contain the pinned module; nothing was installed")
            }
        }
    }
    match manifests.get(&manifest.id) {
        Some(known) if known.kind != manifest.kind => {
            bail!("module {} is not a {:?} module", manifest.id, known.kind)
        }
        None if manifest.is_ui() && !bypass => {
            bail!(
                "{} is a dashboard, which is added at the coordinator",
                manifest.id
            )
        }
        _ => {}
    }
    if !manifest.supports(crate::VERSION) {
        bail!(
            "module {} needs eef {} or newer",
            manifest.id,
            manifest.min_engine
        )
    }
    let target = root.join(&manifest.id).join(&manifest.version);
    if removal_mark(config, &manifest.id).exists() && remove_files(config, &manifest.id).is_err() {
        bail!(
            "the files of the {} that was uninstalled are still in use; try again in a moment",
            manifest.id
        )
    }
    if target.exists() {
        bail!(
            "module {} {} is already installed",
            manifest.id,
            manifest.version
        )
    }
    // eef runs the files of modules it knows itself, whatever they say.
    let sandboxed =
        manifest.level() == Some(Level::Sandboxed) && !catalogue().contains_key(&manifest.id);
    if sandboxed {
        // A later version that wants full access asks again.
        module_access::take(config, &manifest.id)?;
    } else if !bypass && pinned.is_none() && !module_access::given(config, &manifest.id) {
        if !module_access::typed(&manifest.id, full_access)? {
            return Ok(Outcome::NeedsFullAccess(manifest));
        }
        module_access::give(config, &manifest.id, &manifest.version)?;
    }
    std::fs::create_dir_all(root.join(&manifest.id))?;
    std::fs::rename(staging.keep(), &target).context("module files could not be put in place")?;
    // Enabled when everything it needs is usable; otherwise installed only.
    let ready = manifest
        .requires
        .iter()
        .all(|need| state.permits(need, manifests))
        && crate::module_apis::clash(
            &manifest.id,
            &manifest.apis,
            state
                .modules
                .iter()
                .filter(|(_, m)| m.enabled)
                .filter_map(|(id, _)| manifests.get(id))
                .map(|m| (m.id.as_str(), m.apis.as_slice())),
        )
        .is_none();
    state.modules.insert(
        manifest.id.clone(),
        Installed {
            version: manifest.version.clone(),
            kind: manifest.kind,
            enabled: ready,
            location: None,
        },
    );
    Ok(Outcome::Installed(manifest.id, manifest.version))
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Installed(String, String),
    /// Nothing was installed; the person here has to allow it first.
    NeedsFullAccess(Manifest),
}

/// Marks a module whose files are to be deleted.
fn removal_mark(config: &Path, id: &str) -> PathBuf {
    files_dir(config).join(format!(".removed-{id}"))
}

/// After an update: a module that was off stays off, and the files of the
/// version before it go unless a program still runs from them.
pub(crate) fn settle_update(config: &Path, id: &str, before: &Installed) -> Result<()> {
    let path = State::path_for(config);
    let mut state = State::load(&path)?;
    let Some(now) = state.modules.get_mut(id) else {
        bail!("{id} is not installed any more")
    };
    if now.enabled && !before.enabled {
        now.enabled = false;
        state.save(&path)?;
    }
    if state.modules[id].version != before.version && before.location.is_none() {
        let _ = std::fs::remove_dir_all(files_dir(config).join(id).join(&before.version));
    }
    Ok(())
}

/// Delete an uninstalled module's files. Fails while a program of it still
/// runs; then the files are left whole and it is tried again.
fn remove_files(config: &Path, id: &str) -> Result<()> {
    let root = files_dir(config);
    let folder = root.join(id);
    // Moved first: a folder in use would otherwise lose half of its files.
    let moved = root.join(format!(".removing-{id}"));
    let programs = config.with_file_name("module-programs").join(id);
    let gone = |folder: &Path| match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    };
    gone(&moved)?;
    match std::fs::rename(&folder, &moved) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => gone(&moved)?,
    }
    gone(&programs)?;
    std::fs::remove_file(removal_mark(config, id))?;
    Ok(())
}

/// Delete the files of uninstalled modules that were still in use before.
pub fn finish_removals(config: &Path) {
    let Ok(entries) = std::fs::read_dir(files_dir(config)) else {
        return;
    };
    let marked = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            Some(name.strip_prefix(".removed-")?.to_owned())
        })
        .filter(|id| valid_id(id))
        .collect::<Vec<_>>();
    if marked.is_empty() {
        return;
    }
    let Ok(state) = State::load(&State::path_for(config)) else {
        return;
    };
    for id in marked {
        if !state.modules.contains_key(&id)
            && let Err(error) = remove_files(config, &id)
        {
            tracing::debug!(module = %id, %error, "module files are still in use");
        }
    }
}

fn uninstall(
    config: &Path,
    state: &mut State,
    manifests: &BTreeMap<String, Manifest>,
    id: &str,
) -> Result<()> {
    let installed = state
        .modules
        .get(id)
        .with_context(|| format!("module {id} is not installed"))?;
    // What came with eefn has no files of its own here, and would count as on
    // again without a record.
    if installed.location.is_some() || !files_dir(config).join(id).is_dir() {
        bail!("{id} is part of this eef node and cannot be uninstalled; disable it instead")
    }
    // Refused while an enabled module needs it.
    state.set_enabled(id, false, manifests)?;
    std::fs::write(removal_mark(config, id), b"")?;
    state.modules.remove(id);
    if let Err(error) = state.save(&State::path_for(config)) {
        let _ = std::fs::remove_file(removal_mark(config, id));
        return Err(error);
    }
    // Installed again, it asks again.
    module_access::take(config, id)?;
    crate::module_uses::forget(config, id)?;
    crate::module_commands::forget(config, id)?;
    // A running helper or model keeps the files until it has ended.
    let _ = remove_files(config, id);
    Ok(())
}

/// The manifest of an installed module's own files.
fn installed_manifest(config: &Path, id: &str, installed: &Installed) -> Option<Manifest> {
    if installed.location.is_some() {
        return None;
    }
    let file = files_dir(config)
        .join(id)
        .join(&installed.version)
        .join("module.json");
    let manifest: Manifest = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    (manifest.validate().is_ok() && manifest.id == *id).then_some(manifest)
}

/// Installed modules that need full access and don't have it. They do
/// nothing until the person here allows them.
fn waiting(config: &Path, state: &State, manifests: &BTreeMap<String, Manifest>) -> Vec<Manifest> {
    state
        .modules
        .iter()
        .filter(|(id, _)| !manifests.contains_key(*id))
        .filter_map(|(id, installed)| installed_manifest(config, id, installed))
        .filter(|manifest| !manifest.is_ui())
        .collect()
}

/// Run a module command against `modules.json` beside `config`. Only module
/// state changes: the config file and its permissions are never touched.
/// The bundled manifests, each replaced by the installed archive's own
/// `module.json` where one is installed (it may declare APIs).
pub fn known_manifests(config: &Path, state: &State) -> BTreeMap<String, Manifest> {
    let mut manifests = catalogue();
    // A module this eef node does not know is used if it runs in the sandbox
    // or has full access, or while the bypass is on; its files stay when that
    // is turned off.
    let bypass = crate::bypass::enabled(config);
    for (id, installed) in &state.modules {
        if let Some(manifest) = installed_manifest(config, id, installed)
            && manifests.get(id).map_or_else(
                || {
                    bypass
                        || manifest.level() == Some(Level::Sandboxed)
                        || (!manifest.is_ui() && module_access::given(config, id))
                },
                |known| known.kind == manifest.kind,
            )
        {
            manifests.insert(id.clone(), manifest);
        }
    }
    manifests
}

fn access_changed(module: &str, changed: bool) -> serde_json::Value {
    serde_json::json!({"schema_version":1,"report_type":"module_access","success":true,
        "module":module,"applied":changed,
        "note":"A module's program follows within a few seconds, and so does a Python plugin."})
}

pub fn execute(config: &Path, action: &Action, origin: Origin) -> Result<serde_json::Value> {
    let path = State::path_for(config);
    let mut state = State::load(&path)?;
    let manifests = known_manifests(config, &state);
    let mut changed = false;
    match action {
        Action::Available {} => return crate::module_index::available(config),
        Action::SuggestLlama {} => {
            let gpus = crate::gpu_sensors::Sampler::default().sample();
            let mut report = suggest_llama_build(gpus.as_ref());
            report["in_use"] = serde_json::json!(installed_llama_server(config).map(|s| s.module));
            return Ok(report);
        }
        Action::Services {} => return Ok(crate::module_services::report(config)),
        Action::Permit { module, what, off } => {
            if origin != Origin::Local {
                bail!("what a module may use is decided only by the person at this PC")
            }
            ensure!(
                *off || manifests
                    .get(module)
                    .is_some_and(|m| m.permissions.contains(what)),
                "{module} is not installed or does not ask for {what}"
            );
            let changed = crate::module_uses::set(config, module, what, !off)?;
            return Ok(access_changed(module, changed));
        }
        Action::Commands {} => {
            let mut report = serde_json::json!(crate::module_commands::current(config));
            report["schema_version"] = serde_json::json!(1);
            report["report_type"] = serde_json::json!("module_commands");
            return Ok(report);
        }
        Action::Command {
            module,
            command,
            choice,
        } => {
            if origin != Origin::Local {
                bail!("what a module may do here is decided only by the person at this PC")
            }
            let changed = crate::module_commands::set(config, module, command, *choice)?;
            return Ok(
                serde_json::json!({"schema_version":1,"report_type":"module_command",
                "success":true,"module":module,"command":command,"choice":choice,
                "applied":changed}),
            );
        }
        Action::ServiceSettings { id, file } => {
            if origin != Origin::Local {
                bail!("a module helper's settings are given only at this PC")
            }
            ensure!(
                manifests.get(id).is_some_and(|m| m.service.is_some()),
                "{id} has no helper program"
            );
            let bytes = std::fs::read(file)?;
            ensure!(
                bytes.len() <= crate::module_services::MAX_SETTINGS_BYTES,
                "service settings are at most {} bytes",
                crate::module_services::MAX_SETTINGS_BYTES
            );
            let settings: serde_json::Value = serde_json::from_slice(&bytes)?;
            crate::module_services::set_settings(config, id, &settings)?;
            return Ok(
                serde_json::json!({"schema_version":1,"module_id":id,"changed":true,
                "note":"The helper restarts with these settings within a few seconds."}),
            );
        }
        Action::Apis {} => {
            let enabled = state
                .modules
                .iter()
                .filter(|(_, m)| m.enabled)
                .filter_map(|(id, _)| manifests.get(id))
                .map(|m| (m.id.as_str(), m.apis.as_slice()));
            return Ok(
                serde_json::json!({"schema_version":1,"report_type":"module_apis",
                "apis":crate::module_apis::registry(enabled),
                "note":"Offering an API grants nothing; calls still need permissions and grants."}),
            );
        }
        Action::Update { .. } => {
            bail!("a module is brought up to date by the running eef node or eefn modules update")
        }
        Action::Get { .. } => {
            bail!(if origin == Origin::Local {
                "downloading a module runs in eefn modules get on this PC"
            } else {
                "modules are installed only by the person at this PC"
            })
        }
        Action::AddIndex { file } | Action::RemoveIndex { file } => {
            if origin != Origin::Local {
                bail!("module indexes are added only by the person at this PC")
            }
            if let Action::AddIndex { .. } = action {
                let loaded = crate::module_index::add_source(config, file)?;
                return Ok(
                    serde_json::json!({"schema_version":1,"report_type":"module_index",
                    "added":loaded.path,"name":loaded.body.name,"trust":loaded.trust,
                    "modules":loaded.body.modules.len()}),
                );
            }
            let removed = crate::module_index::remove_source(config, file)?;
            return Ok(
                serde_json::json!({"schema_version":1,"report_type":"module_index",
                "removed":removed}),
            );
        }
        _ => {}
    }
    if let Action::Allow {
        module,
        full_access,
    } = action
    {
        if origin != Origin::Local {
            bail!("full access is given only by the person at this PC")
        }
        let waiting = waiting(config, &state, &manifests)
            .into_iter()
            .find(|manifest| manifest.id == *module);
        if let Some(manifest) = waiting {
            if !module_access::typed(module, full_access.as_deref())? {
                let version = Some(manifest.version.as_str());
                return Ok(module_access::question(
                    module,
                    version,
                    &manifest.description,
                ));
            }
            module_access::give(config, module, &manifest.version)?;
        } else {
            ensure!(
                module.to_ascii_lowercase().ends_with(".py"),
                "{module} is not an installed module that needs full access, nor a Python plugin"
            );
            let plugin = config.parent().unwrap_or(Path::new(".")).join(module);
            let name = plugin
                .file_name()
                .context("not a plugin file")?
                .to_string_lossy()
                .into_owned();
            if !module_access::typed(&name, full_access.as_deref())? {
                return Ok(module_access::question(&name, None, module));
            }
            module_access::give_plugin(config, &plugin)?;
        }
        return Ok(access_changed(module, true));
    }
    if let Action::Disallow { module } = action {
        if origin != Origin::Local {
            bail!("full access is changed only by the person at this PC")
        }
        let plugin = config.parent().unwrap_or(Path::new(".")).join(module);
        let had =
            module_access::take(config, module)? | module_access::take_plugin(config, &plugin)?;
        return Ok(access_changed(module, had));
    }
    if let Action::Install {
        archive,
        sha256,
        full_access,
    } = action
    {
        if origin != Origin::Local {
            bail!("modules are installed only by the person at this PC")
        }
        let outcome = install(
            config,
            &mut state,
            &manifests,
            archive,
            sha256.as_deref(),
            &Pins::current(),
            crate::bypass::enabled(config),
            full_access.as_deref(),
        )?;
        if let Outcome::NeedsFullAccess(manifest) = outcome {
            let version = Some(manifest.version.as_str());
            return Ok(module_access::question(
                &manifest.id,
                version,
                &manifest.description,
            ));
        }
        state.save(&path)?;
        changed = true;
    }
    if let Action::Uninstall { id } = action {
        if origin != Origin::Local {
            bail!("modules are uninstalled only by the person at this PC")
        }
        uninstall(config, &mut state, &manifests, id)?;
        changed = true;
    }
    if let Action::Enable { id } | Action::Disable { id } = action {
        match origin {
            Origin::Local | Origin::Remote(RemoteMode::Always) => {}
            Origin::Remote(RemoteMode::Prompt) => {
                return Ok(
                    serde_json::json!({"schema_version":1,"report_type":"node_modules",
                    "success":false,"applied":false,"prompt_required":true,"module":id,
                    "note":"The person at this PC must accept this change on its screen."}),
                );
            }
            Origin::Remote(RemoteMode::Disabled) => bail!(
                "remote module changes are disabled on this eef node; the owner can allow them locally"
            ),
        }
        if waiting(config, &state, &manifests)
            .iter()
            .any(|m| m.id == *id)
        {
            bail!(
                "{id} needs full access to this PC first; the person there can allow it with: eefn modules allow {id}"
            )
        }
        let manifest = manifests
            .get(id)
            .with_context(|| format!("unknown module {id}"))?;
        let enable = matches!(action, Action::Enable { .. });
        if enable && !manifest.supports(crate::VERSION) {
            bail!("module {id} needs eef {} or newer", manifest.min_engine)
        }
        if enable {
            // Enabling a known bundled module records it as installed.
            state.modules.entry(id.clone()).or_insert(Installed {
                version: manifest.version.clone(),
                kind: manifest.kind,
                enabled: false,
                location: None,
            });
        }
        changed = state.set_enabled(id, enable, &manifests)?;
        if changed {
            state.save(&path)?;
        }
    }
    let manifests = known_manifests(config, &state);
    let waiting = waiting(config, &state, &manifests);
    // Only the list shows them; a broken index is told by `available`.
    let newer = match action {
        Action::List {} => crate::module_index::newer(config).unwrap_or_default(),
        _ => Vec::new(),
    };
    let modules = manifests
        .values()
        .map(|manifest| (manifest, false))
        .chain(waiting.iter().map(|manifest| (manifest, true)))
        .map(|(manifest, waiting)| {
            let installed = state.modules.get(&manifest.id);
            let newer = newer.iter().find(|entry| entry.id == manifest.id);
            serde_json::json!({"version":installed.map(|m| &m.version),
                "update":newer.map(|entry| serde_json::json!({"version":entry.version,"size_bytes":entry.size_bytes})),
                "level":manifest.level(),"needs_full_access":waiting,
                "id":manifest.id,"kind":manifest.kind,"description":manifest.description,
                "requires":manifest.requires,"capabilities":manifest.capabilities,
                "permissions":manifest.permissions,
                "permitted":crate::module_uses::given(config, &manifest.id),"installed":installed.is_some(),
                "removable":installed.is_some_and(|m| m.location.is_none())
                    && files_dir(config).join(&manifest.id).is_dir(),
                "enabled":!waiting && installed.is_some_and(|m| m.enabled)})
        })
        .collect::<Vec<_>>();
    Ok(
        serde_json::json!({"schema_version":1,"report_type":"node_modules","success":true,
        "applied":changed,"modules":modules,
        "note":"Enabling a module grants nothing: feature permissions and coordinator grants still decide every call."}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest(id: &str, requires: &[&str]) -> Manifest {
        serde_json::from_value(json!({"schema_version":1,"id":id,"version":"0.5.0",
            "kind":"capabilities","min_engine":"0.5.0","requires":requires,
            "capabilities":["camera"],"permissions":["media.camera"]}))
        .unwrap()
    }

    #[test]
    fn manifests_are_checked() {
        manifest("eef.media", &["eef.python"]).validate().unwrap();
        let dashboard: Manifest = serde_json::from_value(json!({"schema_version":1,
            "id":"someone.dark-dashboard","version":"1.2.3-beta","kind":"ui.dashboard",
            "min_engine":"0.5.0"}))
        .unwrap();
        dashboard.validate().unwrap();
        assert!(dashboard.supports("0.5.0-alpha.2") && dashboard.supports("0.6.0"));
        assert!(!dashboard.supports("0.4.1"));
        for bad in [
            "Acme.media",
            "media",
            "eef.",
            ".media",
            "eef..x",
            "eef.media-",
        ] {
            assert!(manifest(bad, &[]).validate().is_err(), "{bad}");
        }
        let mut wrong = manifest("eef.media", &["eef.media"]);
        assert!(wrong.validate().is_err(), "a module cannot require itself");
        wrong.requires.clear();
        wrong.version = "five".into();
        assert!(wrong.validate().is_err());
        let mut ui = dashboard.clone();
        ui.capabilities = vec!["process.exec".into()];
        assert!(ui.validate().is_err(), "UI modules advertise nothing");
        assert!(
            serde_json::from_value::<Manifest>(json!({"schema_version":1,"id":"eef.x",
                "version":"0.5.0","kind":"capabilities","min_engine":"0.5.0","grants":["all"]}))
            .is_err(),
            "unknown fields are refused"
        );
    }

    #[test]
    fn enabling_follows_requirements() {
        let manifests = [
            ("eef.python".to_owned(), manifest("eef.python", &[])),
            (
                "eef.media".to_owned(),
                manifest("eef.media", &["eef.python"]),
            ),
        ]
        .into();
        let installed = |enabled| Installed {
            version: "0.5.0".into(),
            kind: Kind::Capabilities,
            enabled,
            location: None,
        };
        let mut state = State::default();
        state.modules.insert("eef.python".into(), installed(false));
        state.modules.insert("eef.media".into(), installed(false));
        assert!(state.set_enabled("eef.media", true, &manifests).is_err());
        assert!(state.set_enabled("eef.python", true, &manifests).unwrap());
        assert!(state.set_enabled("eef.media", true, &manifests).unwrap());
        assert!(!state.set_enabled("eef.media", true, &manifests).unwrap());
        assert!(state.set_enabled("eef.python", false, &manifests).is_err());
        assert!(state.set_enabled("eef.media", false, &manifests).unwrap());
        assert!(state.set_enabled("eef.python", false, &manifests).unwrap());
        assert!(state.set_enabled("eef.camera", true, &manifests).is_err());
    }

    #[test]
    fn enabling_a_module_whose_api_clashes_is_refused() {
        let with_api = |id: &str, version: &str| {
            let mut m = manifest(id, &[]);
            m.apis = vec![
                serde_json::from_value(json!({"name":"someone.forecast","version":version,
                    "operations":[{"name":"get"}]}))
                .unwrap(),
            ];
            m.validate().unwrap();
            m
        };
        let manifests: BTreeMap<String, Manifest> = [
            (
                "someone.weather".to_owned(),
                with_api("someone.weather", "1.0"),
            ),
            (
                "someone.weather-fork".to_owned(),
                with_api("someone.weather-fork", "1.2"),
            ),
            (
                "someone.weather-next".to_owned(),
                with_api("someone.weather-next", "2.0"),
            ),
        ]
        .into();
        let mut state = State::default();
        for id in manifests.keys() {
            state.modules.insert(
                id.clone(),
                Installed {
                    version: "0.5.0".into(),
                    kind: Kind::Capabilities,
                    enabled: false,
                    location: None,
                },
            );
        }
        assert!(
            state
                .set_enabled("someone.weather", true, &manifests)
                .unwrap()
        );
        let error = state
            .set_enabled("someone.weather-fork", true, &manifests)
            .unwrap_err()
            .to_string();
        assert!(error.contains("someone.weather already offers"), "{error}");
        assert!(
            state
                .set_enabled("someone.weather-next", true, &manifests)
                .unwrap()
        );
        assert!(
            state
                .set_enabled("someone.weather", false, &manifests)
                .unwrap()
        );
        assert!(
            state
                .set_enabled("someone.weather-fork", true, &manifests)
                .unwrap()
        );
        let mut bad = manifest("someone.weather", &[]);
        bad.apis = vec![
            serde_json::from_value(json!({"name":"eef.forecast","version":"1",
                "operations":[{"name":"get"}]}))
            .unwrap(),
        ];
        assert!(bad.validate().is_err(), "not its namespace");
    }

    #[test]
    fn state_file_round_trips_and_refuses_newer_versions() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let path = State::path_for(&config);
        assert_eq!(path, dir.path().join("modules.json"));
        assert_eq!(State::load(&path).unwrap(), State::default());
        let mut state = State::default();
        state.modules.insert(
            "eef.python".into(),
            Installed {
                version: "0.5.0".into(),
                kind: Kind::Runtime,
                enabled: true,
                location: None,
            },
        );
        state.save(&path).unwrap();
        assert_eq!(State::load(&path).unwrap(), state);
        std::fs::write(&path, br#"{"schema_version":2,"modules":{}}"#).unwrap();
        assert!(State::load(&path).is_err());
        std::fs::write(&path, b"not json").unwrap();
        assert!(State::load(&path).is_err());
    }

    #[test]
    fn the_heartbeat_reports_only_enabled_modules() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        assert_eq!(enabled_ids(&config), Some(Vec::new()));
        let mut state = State::default();
        for (id, enabled) in [
            ("eef.python", true),
            ("eef.media", false),
            ("eef.chat", true),
        ] {
            let kind = Kind::Capabilities;
            let version = "0.5.0".into();
            let installed = Installed {
                version,
                kind,
                enabled,
                location: None,
            };
            state.modules.insert(id.into(), installed);
        }
        state.save(&State::path_for(&config)).unwrap();
        let ids = enabled_ids(&config).unwrap();
        assert_eq!(ids, ["eef.chat", "eef.python"]);
        assert_eq!(ids_from_value(&serde_json::json!(ids)), Some(ids));
        std::fs::write(State::path_for(&config), b"not json").unwrap();
        assert_eq!(enabled_ids(&config), None);
        for bad in [
            serde_json::json!("eef.chat"),
            serde_json::json!(["Not An Id"]),
            serde_json::json!([1]),
            serde_json::json!(vec!["eef.chat"; 65]),
        ] {
            assert_eq!(ids_from_value(&bad), None, "{bad}");
        }
    }

    #[test]
    fn local_commands_change_module_state_but_never_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let original = br#"{"permissions":{"media":{"camera":false,"microphone":false}}}"#;
        std::fs::write(&config, original).unwrap();
        let enable = |id: &str| Action::Enable { id: id.into() };
        assert!(execute(&config, &enable("eef.media"), Origin::Local).is_err());
        let report = execute(&config, &enable("eef.python"), Origin::Local).unwrap();
        assert_eq!(report["applied"], true);
        let report = execute(&config, &enable("eef.media"), Origin::Local).unwrap();
        assert_eq!(report["applied"], true);
        let media = report["modules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == "eef.media")
            .unwrap();
        assert_eq!(media["enabled"], true);
        assert_eq!(
            std::fs::read(&config).unwrap(),
            original,
            "config untouched"
        );
        let disable = Action::Disable {
            id: "eef.media".into(),
        };
        assert_eq!(
            execute(&config, &disable, Origin::Local).unwrap()["applied"],
            true
        );
        assert!(execute(&config, &enable("eef.unknown"), Origin::Local).is_err());
        assert_eq!(
            std::fs::read(&config).unwrap(),
            original,
            "config untouched"
        );
    }

    #[test]
    fn remote_commands_follow_the_remote_settings_mode() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let enable = Action::Enable {
            id: "eef.python".into(),
        };
        let path = State::path_for(&config);
        assert_eq!(RemoteMode::default(), RemoteMode::Disabled);
        assert!(execute(&config, &enable, Origin::Remote(RemoteMode::Disabled)).is_err());
        assert!(!path.exists(), "a refused change writes nothing");
        let prompt = execute(&config, &enable, Origin::Remote(RemoteMode::Prompt)).unwrap();
        assert_eq!(prompt["prompt_required"], true);
        assert_eq!(prompt["applied"], false);
        assert!(!path.exists(), "a prompt applies nothing by itself");
        let always = execute(&config, &enable, Origin::Remote(RemoteMode::Always)).unwrap();
        assert_eq!(always["applied"], true);
        // Listing is reading, allowed in any mode.
        let listed = execute(
            &config,
            &Action::List {},
            Origin::Remote(RemoteMode::Disabled),
        );
        assert_eq!(listed.unwrap()["applied"], false);
    }

    #[test]
    fn an_upgrade_keeps_the_earlier_bundled_python_as_the_module() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let empty = dir.path().join("versions/0.5.0/python");
        let kept = dir.path().join("python");
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::create_dir_all(python_in(&kept).parent().unwrap()).unwrap();
        std::fs::write(python_in(&kept), b"fixture interpreter").unwrap();
        // Core-only fresh install: nothing to keep, nothing written.
        assert_eq!(
            keep_earlier_python(&config, &[empty.clone()]).unwrap(),
            None
        );
        assert!(!State::path_for(&config).exists());
        assert_eq!(installed_python(&config), None);
        // Upgrade: the earlier runtime is recorded where it is, enabled.
        let roots = [empty, kept.clone()];
        assert_eq!(
            keep_earlier_python(&config, &roots).unwrap(),
            Some(kept.clone())
        );
        let state = State::load(&State::path_for(&config)).unwrap();
        let module = &state.modules["eef.python"];
        assert!(module.enabled);
        assert_eq!(module.location.as_deref(), Some(kept.as_path()));
        assert_eq!(installed_python(&config), Some(python_in(&kept)));
        assert!(python_in(&kept).is_file(), "nothing moved or deleted");
        // A later owner choice is kept: disabled stays disabled.
        execute(
            &config,
            &Action::Disable {
                id: "eef.python".into(),
            },
            Origin::Local,
        )
        .unwrap();
        assert_eq!(keep_earlier_python(&config, &roots).unwrap(), None);
        assert_eq!(installed_python(&config), None);
    }

    #[test]
    fn chat_starts_on_and_stays_off_once_turned_off() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        assert!(!crate::chat::enabled(&config));
        assert!(start_with_chat(&config).unwrap());
        assert!(crate::chat::enabled(&config));
        assert!(!start_with_chat(&config).unwrap());
        let path = State::path_for(&config);
        let mut state = State::load(&path).unwrap();
        state.modules.get_mut("eef.chat").unwrap().enabled = false;
        state.save(&path).unwrap();
        assert!(!start_with_chat(&config).unwrap());
        assert!(!crate::chat::enabled(&config));
    }
    #[test]
    fn llama_server_comes_from_an_enabled_llamacpp_module() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        assert_eq!(installed_llama_server(&config), None);
        let root = files_dir(&config).join("eef.llamacpp").join("0.10621.0");
        std::fs::create_dir_all(&root).unwrap();
        let server = root.join(if cfg!(windows) {
            "llama-server.exe"
        } else {
            "llama-server"
        });
        std::fs::write(&server, b"fixture").unwrap();
        let mut state = State::default();
        state.modules.insert(
            "eef.llamacpp".into(),
            Installed {
                version: "0.10621.0".into(),
                kind: Kind::Runtime,
                enabled: true,
                location: None,
            },
        );
        state.save(&State::path_for(&config)).unwrap();
        assert_eq!(
            installed_llama_server(&config).map(|s| s.binary),
            Some(server)
        );
        // A CUDA build without its runtime module does not count; with it,
        // it wins and its libraries are found.
        let name = if cfg!(windows) {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        for id in ["eef.llamacpp-cuda", "eef.cuda-runtime"] {
            let root = files_dir(&config).join(id).join("0.10621.0");
            std::fs::create_dir_all(&root).unwrap();
            if id == "eef.llamacpp-cuda" {
                std::fs::write(root.join(name), b"fixture").unwrap();
            }
        }
        let installed = |enabled| Installed {
            version: "0.10621.0".into(),
            kind: Kind::Runtime,
            enabled,
            location: None,
        };
        state
            .modules
            .insert("eef.llamacpp-cuda".into(), installed(true));
        state.save(&State::path_for(&config)).unwrap();
        assert_eq!(
            installed_llama_server(&config).unwrap().module,
            "eef.llamacpp"
        );
        state
            .modules
            .insert("eef.cuda-runtime".into(), installed(true));
        state.save(&State::path_for(&config)).unwrap();
        let cuda = installed_llama_server(&config).unwrap();
        assert!(cuda.is_gpu());
        assert_eq!(
            cuda.library_dirs,
            vec![
                files_dir(&config)
                    .join("eef.cuda-runtime")
                    .join("0.10621.0")
            ]
        );
        state.modules.clear();
        state.save(&State::path_for(&config)).unwrap();
        assert_eq!(installed_llama_server(&config), None);
    }

    #[test]
    fn the_suggested_llama_build_follows_the_graphics_card() {
        let card = |cuda: Option<&str>| crate::gpu_sensors::Gpus {
            schema_version: 1,
            cuda_driver: cuda.map(str::to_owned),
            cuda_toolkit: None,
            driver_version: None,
            gpus: vec![crate::gpu_sensors::Gpu {
                name: "card".into(),
                util_percent: None,
                vram_used_mb: None,
                vram_total_mb: None,
                temp_c: None,
                power_w: None,
                compute_capability: None,
            }],
        };
        assert_eq!(
            suggest_llama_build(Some(&card(Some("12.6"))))["suggested"],
            serde_json::json!(["eef.llamacpp-cuda", "eef.cuda-runtime"])
        );
        assert_eq!(
            suggest_llama_build(Some(&card(Some("11.8"))))["suggested"],
            serde_json::json!(["eef.llamacpp-vulkan"])
        );
        assert_eq!(
            suggest_llama_build(None)["suggested"],
            serde_json::json!([])
        );
    }

    #[test]
    fn startup_permits_follow_module_state_and_requirements() {
        let manifests = catalogue();
        // No modules.json: everything bundled works as in 0.4.
        let none = State::default();
        for id in ["eef.python", "eef.media", "eef.input"] {
            assert!(none.permits(id, &manifests), "{id}");
        }
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let run = |action| execute(&config, &action, Origin::Local).unwrap();
        run(Action::Enable {
            id: "eef.python".into(),
        });
        run(Action::Enable {
            id: "eef.media".into(),
        });
        let state = State::load(&State::path_for(&config)).unwrap();
        assert!(state.permits("eef.media", &manifests));
        assert!(state.permits("eef.input", &manifests), "no record");
        run(Action::Disable {
            id: "eef.media".into(),
        });
        run(Action::Disable {
            id: "eef.python".into(),
        });
        let state = State::load(&State::path_for(&config)).unwrap();
        assert!(!state.permits("eef.python", &manifests));
        assert!(!state.permits("eef.media", &manifests));
        // Input has no record of its own but needs the disabled runtime.
        assert!(!state.permits("eef.input", &manifests));
    }

    fn archive(manifest: serde_json::Value, extra: &[(&str, &str)]) -> (Vec<u8>, String) {
        use sha2::Digest;
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("module.json", options).unwrap();
        zip.write_all(manifest.to_string().as_bytes()).unwrap();
        for (name, text) in extra {
            zip.start_file(*name, options).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let sha = format!("{:x}", sha2::Sha256::digest(&bytes));
        (bytes, sha)
    }

    #[test]
    fn modules_install_only_from_a_matching_local_archive() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let python = json!({"schema_version":1,"id":"eef.python","version":"3.11.9",
            "kind":"runtime","description":"Python","min_engine":"0.4.0"});
        let (bytes, sha) = archive(python.clone(), &[("python/python.exe", "x")]);
        let file = dir.path().join("eef.python.zip");
        std::fs::write(&file, &bytes).unwrap();
        let name = std::cell::Cell::new("eef.python");
        let install = |sha: &str, origin| {
            execute(
                &config,
                &Action::Install {
                    archive: file.clone(),
                    sha256: Some(sha.into()),
                    full_access: Some(name.get().into()),
                },
                origin,
            )
        };
        // Wrong hash, or asked from another PC: nothing happens.
        let wrong = "0".repeat(64);
        assert!(install(&wrong, Origin::Local).is_err());
        assert!(install(&sha, Origin::Remote(RemoteMode::Always)).is_err());
        assert!(!files_dir(&config).join("eef.python").exists());
        assert!(!State::path_for(&config).exists());
        // Right hash, locally: files in place, recorded and enabled.
        let report = install(&sha.to_uppercase(), Origin::Local).unwrap();
        assert_eq!(report["applied"], true);
        let placed = files_dir(&config).join("eef.python").join("3.11.9");
        assert_eq!(
            std::fs::read_to_string(placed.join("python/python.exe")).unwrap(),
            "x"
        );
        let state = State::load(&State::path_for(&config)).unwrap();
        assert!(state.modules["eef.python"].enabled);
        assert!(install(&sha, Origin::Local).is_err(), "already installed");
        // Its interpreter is found once the file for this platform exists.
        let interpreter = if cfg!(windows) {
            placed.join("python/python.exe")
        } else {
            let path = placed.join("python/bin/python3");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "x").unwrap();
            path
        };
        assert_eq!(installed_python(&config), Some(interpreter));
        // No staging folder is left behind.
        let hidden = std::fs::read_dir(files_dir(&config))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
            .count();
        assert_eq!(hidden, 0);
        // Unknown module, or a manifest of another kind, is refused.
        for manifest in [
            json!({"schema_version":1,"id":"someone.thing","version":"1.0.0",
                "kind":"runtime","description":"x","min_engine":"0.4.0"}),
            json!({"schema_version":1,"id":"eef.media","version":"1.0.0",
                "kind":"runtime","description":"x","min_engine":"0.4.0"}),
        ] {
            let (bytes, sha) = archive(manifest, &[]);
            std::fs::write(&file, &bytes).unwrap();
            assert!(install(&sha, Origin::Local).is_err());
        }
        // A media module installed while Python is disabled stays disabled.
        execute(
            &config,
            &Action::Disable {
                id: "eef.python".into(),
            },
            Origin::Local,
        )
        .unwrap();
        let media = json!({"schema_version":1,"id":"eef.media","version":"1.0.0",
            "kind":"capabilities","description":"media","min_engine":"0.4.0",
            "requires":["eef.python"]});
        let (bytes, sha) = archive(media, &[]);
        std::fs::write(&file, &bytes).unwrap();
        name.set("eef.media");
        install(&sha, Origin::Local).unwrap();
        let state = State::load(&State::path_for(&config)).unwrap();
        assert!(!state.modules["eef.media"].enabled);
        assert_eq!(
            installed_python(&config),
            None,
            "disabled runtime is not used"
        );
    }

    #[test]
    fn a_pinned_archive_installs_without_a_given_hash() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let manifests = catalogue();
        let python = json!({"schema_version":1,"id":"eef.python","version":"3.11.9",
            "kind":"runtime","description":"Python","min_engine":"0.4.0"});
        let (bytes, sha) = archive(python, &[("python/python.exe", "x")]);
        let file = dir.path().join("eef.python.zip");
        std::fs::write(&file, &bytes).unwrap();
        let pin = |id: &str, version: &str| Pins {
            schema_version: PINS_SCHEMA,
            modules: [(
                id.to_owned(),
                Pin {
                    version: version.into(),
                    sha256: sha.to_uppercase(),
                    offer: false,
                },
            )]
            .into(),
        };
        let mut state = State::default();
        // No pins and no hash: refused.
        assert!(
            install(
                &config,
                &mut state,
                &manifests,
                &file,
                None,
                &Pins::default(),
                false,
                None,
            )
            .is_err()
        );
        // A pin naming another module or version for these bytes: refused.
        for wrong in [pin("eef.media", "3.11.9"), pin("eef.python", "3.12.0")] {
            assert!(
                install(
                    &config, &mut state, &manifests, &file, None, &wrong, false, None
                )
                .is_err()
            );
        }
        assert!(state.modules.is_empty());
        let installed = install(
            &config,
            &mut state,
            &manifests,
            &file,
            None,
            &pin("eef.python", "3.11.9"),
            false,
            None,
        )
        .unwrap();
        assert_eq!(
            installed,
            Outcome::Installed("eef.python".into(), "3.11.9".into())
        );
        // Pins load from their file and refuse an unknown schema.
        let path = dir.path().join("module-pins.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&pin("eef.python", "3.11.9")).unwrap(),
        )
        .unwrap();
        assert_eq!(Pins::load(&path).unwrap(), pin("eef.python", "3.11.9"));
        std::fs::write(&path, r#"{"schema_version":2,"modules":{}}"#).unwrap();
        assert!(Pins::load(&path).is_err());
    }

    #[test]
    fn a_shipped_module_is_on_from_the_start_and_stays_off_once_turned_off() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("node").join("config.json");
        let archives = dir.path().join("shipped-modules");
        for folder in [config.parent().unwrap(), &archives] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let id = crate::connect_helper::MODULE;
        // What an installer with this version of the helper brings.
        let ship = |version: &str| {
            let (bytes, sha256) = archive(
                serde_json::json!({"schema_version":1,"id":id,"version":version,"kind":"runtime",
                    "description":"Connects","min_engine":"0.5.0",
                    "service":{"command":"bin/helper.exe","endpoint":true}}),
                &[("bin/helper.exe", version)],
            );
            std::fs::write(archives.join(format!("{id}-module.zip")), bytes).unwrap();
            let pin = Pin {
                version: version.into(),
                sha256,
                offer: false,
            };
            Pins {
                schema_version: PINS_SCHEMA,
                modules: [(id.to_owned(), pin)].into(),
            }
        };
        let recorded = || {
            let state = State::load(&State::path_for(&config)).unwrap();
            let module = state.modules.get(id)?;
            Some((module.version.clone(), module.enabled))
        };
        let running = || crate::module_services::wanted(&config).contains_key(id);

        let first = ship("0.2.0");
        // A swapped archive is refused, and nothing is recorded.
        let mut wrong = first.clone();
        wrong.modules.get_mut(id).unwrap().sha256 = "0".repeat(64);
        assert!(add_shipped(&config, &archives, &wrong).is_err());
        assert_eq!(recorded(), None);
        // On from the start, without a question.
        assert_eq!(
            add_shipped(&config, &archives, &first).unwrap(),
            ["eef.connect 0.2.0"]
        );
        assert_eq!(recorded(), Some(("0.2.0".into(), true)));
        assert!(running());
        assert!(add_shipped(&config, &archives, &first).unwrap().is_empty());

        // An update replaces it, and the version before it goes.
        add_shipped(&config, &archives, &ship("0.3.0")).unwrap();
        assert_eq!(recorded(), Some(("0.3.0".into(), true)));
        assert!(!files_dir(&config).join(id).join("0.2.0").exists());

        // Turned off, it stays off through a restart and an update.
        let off = Action::Disable { id: id.into() };
        execute(&config, &off, Origin::Local).unwrap();
        add_shipped(&config, &archives, &ship("0.3.0")).unwrap();
        assert_eq!(recorded(), Some(("0.3.0".into(), false)));
        add_shipped(&config, &archives, &ship("0.4.0")).unwrap();
        assert_eq!(recorded(), Some(("0.4.0".into(), false)));
        assert!(!running());

        // Going back to an older eef node changes nothing.
        assert!(
            add_shipped(&config, &archives, &ship("0.3.0"))
                .unwrap()
                .is_empty()
        );
        assert_eq!(recorded(), Some(("0.4.0".into(), false)));

        // A module the owner took out stays out.
        State::default().save(&State::path_for(&config)).unwrap();
        add_shipped(&config, &archives, &ship("0.5.0")).unwrap();
        assert_eq!(recorded(), None);
    }

    #[test]
    fn an_offered_module_waits_until_it_is_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let (config, id) = (dir.path().join("config.json"), "someone.memory");
        let ship = |version: &str| {
            let (bytes, sha256) = archive(
                serde_json::json!({"schema_version":1,"id":id,"version":version,"kind":"runtime",
                    "description":"Remembers","min_engine":"0.5.0","level":"sandboxed",
                    "service":{"command":"bin/helper.exe"}}),
                &[("bin/helper.exe", version)],
            );
            std::fs::write(dir.path().join(format!("{id}-module.zip")), bytes).unwrap();
            let pin = Pin {
                version: version.into(),
                sha256,
                offer: true,
            };
            Pins {
                schema_version: PINS_SCHEMA,
                modules: [(id.to_owned(), pin)].into(),
            }
        };
        let version = || {
            let state = State::load(&State::path_for(&config)).unwrap();
            state.modules.get(id).map(|module| module.version.clone())
        };
        let first = ship("1.0.0");
        assert!(add_shipped(&config, dir.path(), &first).unwrap().is_empty());
        assert_eq!(version(), None);
        // Not one whose archive is another than the pinned one.
        let mut wrong = first.clone();
        wrong.modules.get_mut(id).unwrap().sha256 = "0".repeat(64);
        assert!(offered(dir.path(), &wrong).is_empty());
        let offers = offered(dir.path(), &first);
        assert_eq!(offers[0].0.description, "Remembers");
        let mut state = State::default();
        let known = known_manifests(&config, &state);
        install(
            &config,
            &mut state,
            &known,
            &offers[0].2,
            None,
            &first,
            false,
            None,
        )
        .unwrap();
        state.save(&State::path_for(&config)).unwrap();
        // Once there, it is updated like any other.
        add_shipped(&config, dir.path(), &ship("1.1.0")).unwrap();
        assert_eq!(version().as_deref(), Some("1.1.0"));
        State::default().save(&State::path_for(&config)).unwrap();
        add_shipped(&config, dir.path(), &ship("1.2.0")).unwrap();
        assert_eq!(version(), None);
    }

    #[test]
    fn a_shipped_module_gives_files_to_a_record_without_any() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let id = crate::connect_helper::MODULE;
        let on = Action::Enable { id: id.into() };
        execute(&config, &on, Origin::Local).unwrap();
        assert!(!crate::module_services::wanted(&config).contains_key(id));
        let (bytes, sha256) = archive(
            serde_json::json!({"schema_version":1,"id":id,"version":"0.2.0","kind":"runtime",
                "description":"Connects","min_engine":"0.5.0","service":{"command":"bin/helper.exe"}}),
            &[("bin/helper.exe", "x")],
        );
        std::fs::write(dir.path().join(format!("{id}-module.zip")), bytes).unwrap();
        let pin = Pin {
            version: "0.2.0".into(),
            sha256,
            offer: false,
        };
        let pins = Pins {
            schema_version: PINS_SCHEMA,
            modules: [(id.to_owned(), pin)].into(),
        };
        add_shipped(&config, dir.path(), &pins).unwrap();
        assert!(crate::module_services::wanted(&config).contains_key(id));
    }

    #[test]
    fn an_uninstalled_module_leaves_no_files_and_can_come_back() {
        let pc = Weather::new();
        pc.install("1.0.0", Some("sandboxed"), true, None).unwrap();
        let folder = files_dir(&pc.config).join("someone.weather");
        assert_eq!(pc.listed()["removable"], true);
        let out = Action::Uninstall {
            id: "someone.weather".into(),
        };
        let remote = Origin::Remote(RemoteMode::Always);
        assert!(execute(&pc.config, &out, remote).is_err());
        assert!(folder.is_dir());
        execute(&pc.config, &out, Origin::Local).unwrap();
        assert!(!folder.exists());
        assert!(pc.listed().is_null());
        assert_eq!(pc.sandboxed(), None);
        assert!(execute(&pc.config, &out, Origin::Local).is_err());
        assert!(!removal_mark(&pc.config, "someone.weather").exists());
        pc.install("1.0.0", Some("sandboxed"), true, None).unwrap();
        assert_eq!(pc.sandboxed(), Some(true));
        // Never deletes the files of a module that is there.
        std::fs::write(removal_mark(&pc.config, "someone.weather"), b"").unwrap();
        finish_removals(&pc.config);
        assert!(folder.is_dir());
    }

    #[test]
    fn files_still_in_use_go_later_and_what_came_with_eefn_stays() {
        let pc = Weather::new();
        pc.install("1.0.0", Some("sandboxed"), true, None).unwrap();
        let mut state = State::load(&State::path_for(&pc.config)).unwrap();
        state.modules.remove("someone.weather");
        state.save(&State::path_for(&pc.config)).unwrap();
        // As left by an uninstall whose helper was still ending.
        std::fs::write(removal_mark(&pc.config, "someone.weather"), b"").unwrap();
        finish_removals(&pc.config);
        assert!(!files_dir(&pc.config).join("someone.weather").exists());
        let id = "eef.python".to_owned();
        execute(
            &pc.config,
            &Action::Enable { id: id.clone() },
            Origin::Local,
        )
        .unwrap();
        let refused = execute(&pc.config, &Action::Uninstall { id }, Origin::Local).unwrap_err();
        assert!(refused.to_string().contains("disable it instead"));
    }

    /// A PC and a way to install one version of someone.weather on it.
    struct Weather {
        dir: tempfile::TempDir,
        config: PathBuf,
    }
    impl Weather {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let config = dir.path().join("config.json");
            Self { dir, config }
        }
        fn install(
            &self,
            version: &str,
            level: Option<&str>,
            hash: bool,
            full_access: Option<&str>,
        ) -> Result<serde_json::Value> {
            let mut manifest = json!({"schema_version":1,"id":"someone.weather",
                "version":version,"kind":"capabilities","min_engine":"0.4.0",
                "service":{"command":"bin/helper"}});
            if let Some(level) = level {
                manifest["level"] = json!(level);
            }
            let (bytes, sha) = archive(manifest, &[("bin/helper", "x")]);
            let file = self.dir.path().join("weather.zip");
            std::fs::write(&file, &bytes).unwrap();
            let install = Action::Install {
                archive: file,
                sha256: hash.then_some(sha),
                full_access: full_access.map(String::from),
            };
            execute(&self.config, &install, Origin::Local)
        }
        /// How its helper runs, if it does.
        fn sandboxed(&self) -> Option<bool> {
            crate::module_services::wanted(&self.config)
                .get("someone.weather")
                .map(|wanted| wanted.sandboxed)
        }
        fn version(&self) -> String {
            let state = State::load(&State::path_for(&self.config)).unwrap();
            state.modules["someone.weather"].version.clone()
        }
        fn listed(&self) -> serde_json::Value {
            execute(&self.config, &Action::List {}, Origin::Local).unwrap()["modules"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["id"] == "someone.weather")
                .cloned()
                .unwrap_or_default()
        }
    }

    #[test]
    fn a_module_uses_models_only_after_a_yes_at_this_pc() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let manifest = json!({"schema_version":1,"id":"someone.helper","version":"1.0.0",
            "kind":"capabilities","min_engine":"0.4.0","level":"sandboxed",
            "permissions":["models"],"service":{"command":"bin/helper","link":true}});
        let (bytes, sha) = archive(manifest, &[("bin/helper", "x")]);
        let file = dir.path().join("helper.zip");
        std::fs::write(&file, &bytes).unwrap();
        let install = Action::Install {
            archive: file,
            sha256: Some(sha),
            full_access: None,
        };
        let permit = |what: &str, off: bool| Action::Permit {
            module: "someone.helper".into(),
            what: what.into(),
            off,
        };
        let given = || crate::module_uses::given(&config, "someone.helper").len();
        assert!(execute(&config, &permit("models", false), Origin::Local).is_err());
        execute(&config, &install, Origin::Local).unwrap();
        assert_eq!(given(), 0, "installing it gives nothing");
        assert!(execute(&config, &permit("camera", false), Origin::Local).is_err());
        assert!(
            execute(
                &config,
                &permit("models", false),
                Origin::Remote(RemoteMode::default())
            )
            .is_err()
        );
        execute(&config, &permit("models", false), Origin::Local).unwrap();
        assert_eq!(given(), 1);
        execute(&config, &permit("models", true), Origin::Local).unwrap();
        assert_eq!(given(), 0);
        execute(&config, &permit("models", false), Origin::Local).unwrap();
        let uninstall = Action::Uninstall {
            id: "someone.helper".into(),
        };
        execute(&config, &uninstall, Origin::Local).unwrap();
        assert_eq!(given(), 0, "installed again, it asks again");
    }

    #[test]
    fn full_access_needs_the_typed_name() {
        for level in [None, Some("full_access")] {
            let pc = Weather::new();
            let asked = pc.install("1.0.0", level, true, None).unwrap();
            assert_eq!(asked["success"], false);
            assert_eq!(asked["needs_full_access"]["name"], "someone.weather");
            assert_eq!(
                asked["needs_full_access"]["warning"],
                module_access::WARNING
            );
            assert!(pc.install("1.0.0", level, true, Some("yes")).is_err());
            assert!(!files_dir(&pc.config).join("someone.weather").exists());
            assert_eq!(pc.sandboxed(), None);
            let name = Some("someone.weather");
            assert!(
                pc.install("1.0.0", level, false, name).is_err(),
                "still needs its SHA-256"
            );
            pc.install("1.0.0", level, true, name).unwrap();
            assert_eq!(pc.sandboxed(), Some(false));
            assert_eq!(pc.listed()["level"], "full_access");
            // Its updates don't ask again.
            pc.install("1.1.0", level, true, None).unwrap();
            assert_eq!(pc.version(), "1.1.0");
        }
    }

    #[test]
    fn a_sandboxed_module_installs_without_the_question() {
        let pc = Weather::new();
        assert!(pc.install("1.0.0", Some("sandboxed"), false, None).is_err());
        pc.install("1.0.0", Some("sandboxed"), true, None).unwrap();
        assert_eq!(pc.sandboxed(), Some(true));
        assert_eq!(pc.listed()["level"], "sandboxed");
        // An update that wants more asks, and the old version keeps running.
        let asked = pc.install("2.0.0", None, true, None).unwrap();
        assert!(asked["needs_full_access"].is_object());
        assert_eq!((pc.version(), pc.sandboxed()), ("1.0.0".into(), Some(true)));
        let name = Some("someone.weather");
        pc.install("2.0.0", None, true, name).unwrap();
        assert_eq!(pc.sandboxed(), Some(false));
        // Back in the sandbox, it has to ask once more to leave.
        pc.install("3.0.0", Some("sandboxed"), true, None).unwrap();
        assert_eq!(pc.sandboxed(), Some(true));
        let asked = pc.install("4.0.0", None, true, None).unwrap();
        assert!(asked["needs_full_access"].is_object());
    }

    #[test]
    fn a_module_eef_knows_does_not_choose_the_sandbox_itself() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let (bytes, sha) = archive(
            json!({"schema_version":1,"id":"eef.llamacpp","version":"9.0.0",
                "kind":"runtime","min_engine":"0.4.0","level":"sandboxed"}),
            &[("llama-server", "x")],
        );
        let file = dir.path().join("llama.zip");
        std::fs::write(&file, bytes).unwrap();
        let install = Action::Install {
            archive: file,
            sha256: Some(sha),
            full_access: None,
        };
        let asked = execute(&config, &install, Origin::Local).unwrap();
        assert!(asked["needs_full_access"].is_object());
    }

    #[test]
    fn the_bypass_skips_the_question_only_while_it_is_on() {
        let pc = Weather::new();
        crate::bypass::set(&pc.config, true, 1).unwrap();
        pc.install("1.0.0", None, false, None).unwrap();
        assert_eq!(pc.sandboxed(), Some(false));
        // Off again: its files stay and it waits for the typed name.
        crate::bypass::set(&pc.config, false, 2).unwrap();
        assert_eq!(pc.sandboxed(), None);
        assert_eq!(pc.listed()["needs_full_access"], true);
        assert_eq!(pc.listed()["enabled"], false);
        let enable = Action::Enable {
            id: "someone.weather".into(),
        };
        assert!(execute(&pc.config, &enable, Origin::Local).is_err());
        let allow = |name: Option<&str>, origin| {
            let allow = Action::Allow {
                module: "someone.weather".into(),
                full_access: name.map(String::from),
            };
            execute(&pc.config, &allow, origin)
        };
        let name = Some("someone.weather");
        assert!(allow(name, Origin::Remote(RemoteMode::Always)).is_err());
        assert!(allow(None, Origin::Local).unwrap()["needs_full_access"].is_object());
        assert_eq!(pc.sandboxed(), None);
        assert_eq!(allow(name, Origin::Local).unwrap()["applied"], true);
        assert_eq!(pc.sandboxed(), Some(false));
        assert_eq!(pc.listed()["needs_full_access"], false);
        let disallow = Action::Disallow {
            module: "someone.weather".into(),
        };
        assert!(execute(&pc.config, &disallow, Origin::Remote(RemoteMode::Always)).is_err());
        execute(&pc.config, &disallow, Origin::Local).unwrap();
        assert_eq!(pc.sandboxed(), None);
        // A sandboxed module stays in the sandbox under the bypass.
        crate::bypass::set(&pc.config, true, 3).unwrap();
        pc.install("2.0.0", Some("sandboxed"), false, None).unwrap();
        assert_eq!(pc.sandboxed(), Some(true));
        crate::bypass::set(&pc.config, false, 4).unwrap();
        assert_eq!(pc.sandboxed(), Some(true));
    }

    #[test]
    fn a_sandboxed_module_offers_no_endpoint() {
        let mut sandboxed = manifest("someone.x", &[]);
        sandboxed.level = Some(Level::Sandboxed);
        sandboxed.service =
            Some(serde_json::from_value(json!({"command":"helper.exe","endpoint":true})).unwrap());
        assert!(sandboxed.validate().is_err());
        sandboxed.level = None;
        sandboxed.validate().unwrap();
        assert_eq!(sandboxed.level(), Some(Level::FullAccess));
    }

    #[test]
    fn the_catalogue_is_valid() {
        for manifest in catalogue().values() {
            manifest.validate().unwrap();
        }
    }
}
