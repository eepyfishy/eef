use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::model_server::ModelServer;
use crate::python::{PythonPlugin, PythonRuntime};
use crate::updater;

/// The most a speed test sends in one message; far below what a line may hold.
pub const MAX_FILLER: usize = 4 * 1024 * 1024;

/// Text for a speed test. It is encrypted on the way, so nothing can shrink it.
pub fn filler(bytes: usize) -> String {
    "0".repeat(bytes)
}

pub const CAPABILITIES: &[&str] = &[
    "system.ping",
    "system.info",
    "node.update",
    "notify.show",
    "node.busy",
];

const MODEL_CAPABILITIES: &[&str] = &["llm.infer", "vlm.analyze"];
#[path = "engine_vision.rs"]
pub(crate) mod vision;
const POLICY_CAPABILITIES: &[&str] = &[
    "filesystem",
    "process.exec",
    "application.control",
    "launch_application",
    "http.request",
    "stt.transcribe",
    "network.wol",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NodePolicy {
    /// Explicit feature-wide grants. Empty on upgrade: legacy scopes stay limited.
    #[serde(default)]
    pub full_access: Vec<String>,
    #[serde(default)]
    pub remote_updates: bool,
    /// Opt-in serving of source-bound interpreter grants, not tool approval.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interpreter_sharing: bool,
    #[serde(default, skip_serializing_if = "crate::interpreter_serving::zero")]
    pub interpreter_sharing_revision: u64,
    #[serde(default)]
    pub filesystem: FilesystemPolicy,
    #[serde(default)]
    pub process: ProcessPolicy,
    #[serde(default)]
    pub applications: ApplicationPolicy,
    #[serde(default)]
    pub http: HttpPolicy,
    #[serde(default)]
    pub stt: SttPolicy,
    #[serde(default)]
    pub wake_on_lan: WakeOnLanPolicy,
    #[serde(default)]
    pub media: MediaPolicy,
    #[serde(default)]
    pub peer_transfers: crate::peer::admission::Policy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FilesystemPolicy {
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub write: bool,
    #[serde(default)]
    pub roots: Vec<PathBuf>,
    #[serde(default = "default_file_bytes")]
    pub max_read_bytes: usize,
    #[serde(default = "default_file_bytes")]
    pub max_write_bytes: usize,
    #[serde(default = "default_list_entries")]
    pub max_list_entries: usize,
}

impl Default for FilesystemPolicy {
    fn default() -> Self {
        Self {
            read: false,
            write: false,
            roots: Vec::new(),
            max_read_bytes: default_file_bytes(),
            max_write_bytes: default_file_bytes(),
            max_list_entries: default_list_entries(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessPolicy {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub allowed_executables: Vec<String>,
    #[serde(default = "default_process_timeout")]
    pub max_seconds: u64,
    #[serde(default = "default_output_bytes")]
    pub max_output_bytes: usize,
}

impl Default for ProcessPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            allowed_executables: Vec::new(),
            max_seconds: default_process_timeout(),
            max_output_bytes: default_output_bytes(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ApplicationPolicy {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub allowed: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HttpPolicy {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    #[serde(default = "default_http_methods")]
    pub methods: Vec<String>,
    #[serde(default)]
    pub allow_private_networks: bool,
    #[serde(default = "default_http_response_bytes")]
    pub max_response_bytes: usize,
}

impl Default for HttpPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            allowed_hosts: Vec::new(),
            methods: default_http_methods(),
            allow_private_networks: false,
            max_response_bytes: default_http_response_bytes(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SttPolicy {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub api_key_env: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WakeOnLanPolicy {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub allowed_macs: Vec<String>,
    #[serde(default)]
    pub broadcast_addresses: Vec<Ipv4Addr>,
    #[serde(default)]
    pub ports: Vec<u16>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaPolicy {
    #[serde(default)]
    pub microphone: bool,
    #[serde(default)]
    pub audio_output: bool,
    #[serde(default)]
    pub tts: bool,
    #[serde(default)]
    pub camera: bool,
    #[serde(default)]
    pub screen_capture: bool,
    #[serde(default)]
    pub input_control: bool,
}

impl NodePolicy {
    fn unrestricted(&self, feature: &str) -> bool {
        self.full_access.iter().any(|grant| grant == feature)
    }

    pub fn validate(self) -> Result<Self> {
        normalize_policy(self)
    }
}

const fn default_process_timeout() -> u64 {
    30
}

const fn default_file_bytes() -> usize {
    4 * 1024 * 1024
}

const fn default_list_entries() -> usize {
    10_000
}

const fn default_output_bytes() -> usize {
    1024 * 1024
}

fn default_http_methods() -> Vec<String> {
    vec!["GET".into()]
}

const fn default_http_response_bytes() -> usize {
    4 * 1024 * 1024
}

enum ProcessCollection {
    Completed(std::process::ExitStatus, (Vec<u8>, bool), (Vec<u8>, bool)),
    Stopped(Value),
}

#[cfg(test)]
mod dispatch_frame_tests {
    use super::*;
    #[test]
    fn common_dispatch_future_has_heap_boundary_before_capability_selection() {
        let directory = tempfile::tempdir().unwrap();
        let engine = NodeEngine::new(false, vec![], directory.path().into()).unwrap();
        // Construct only. No future is polled, work authorized or child started.
        let direct = engine.execute_with_execution_control(
            "system.ping",
            "run",
            json!({}),
            None,
            None,
            None,
        );
        let wrapper =
            engine.execute_with_python_output_limit("system.ping", "run", json!({}), None, None);
        let process = engine.process_exec("run", json!({}), None, None);
        let expected = std::mem::size_of::<
            std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send>>,
        >();
        let sizes = json!({"dispatch_bytes":std::mem::size_of_val(&direct),"wrapper_bytes":std::mem::size_of_val(&wrapper),"process_bytes":std::mem::size_of_val(&process),"boxed_pointer_bytes":expected});
        println!("DISPATCH_FUTURE_STORAGE {sizes}");
        assert_eq!(
            std::mem::size_of_val(&direct),
            expected,
            "unselected provider state must not be embedded in dispatcher callers"
        );
        assert_eq!(
            std::mem::size_of_val(&wrapper),
            expected,
            "budget forwarding must preserve the same boxed future boundary"
        );
    }
}

pub(crate) struct ModelRequestPermit {
    slot: Option<tokio::sync::OwnedSemaphorePermit>,
    changes: tokio::sync::watch::Sender<()>,
}
impl Drop for ModelRequestPermit {
    fn drop(&mut self) {
        // Publish only after capacity is actually released. The watch is a
        // coalesced placement hint, never a request queue or lease authority.
        drop(self.slot.take());
        self.changes.send_replace(());
    }
}

/// What an eef node runs with Python: the interpreter and the plugins. Work
/// keeps the one it started with, so modules can change while it runs.
#[derive(Clone, Default)]
pub struct PythonSide {
    runtime: Option<Arc<PythonRuntime>>,
    check_runtime: Option<Arc<PythonRuntime>>,
    plugins: HashMap<String, PythonPlugin>,
    /// How to run the plugins that stay in the sandbox, by capability.
    sandboxed: HashMap<String, Arc<PythonRuntime>>,
    /// Outside the sandbox only because the bypass was on.
    only_in_bypass: std::collections::HashSet<String>,
}

impl PythonSide {
    pub fn set_runtime(&mut self, runtime: Arc<PythonRuntime>) {
        self.runtime = Some(runtime);
    }
    pub fn set_check_runtime(&mut self, runtime: Arc<PythonRuntime>) {
        self.check_runtime = Some(runtime);
    }

    /// Load a plugin the person listed in the settings. It runs in the
    /// sandbox unless they gave it full access or the bypass is on.
    pub async fn add_custom_plugin(
        &mut self,
        runtime: Arc<PythonRuntime>,
        path: PathBuf,
        config: &Path,
        bypass: bool,
    ) -> Result<()> {
        let given = !crate::module_sandbox::available()
            || crate::module_access::plugin_given(config, &path);
        if given || bypass {
            let capability = self.add_plugin(runtime, path).await?;
            if !given {
                self.only_in_bypass.insert(capability);
            }
            return Ok(());
        }
        let module = plugin_module(&path);
        let folder = crate::module_services::files_dir(config, &module);
        let sandboxed = Arc::new(runtime.in_sandbox(&module, &path, &folder)?);
        let plugin = self.new_plugin(&sandboxed, path).await?;
        self.sandboxed.insert(plugin.capability.clone(), sandboxed);
        self.plugins.insert(plugin.capability.clone(), plugin);
        self.runtime = Some(runtime);
        Ok(())
    }

    /// Returns the capability it adds.
    pub async fn add_plugin(
        &mut self,
        runtime: Arc<PythonRuntime>,
        path: PathBuf,
    ) -> Result<String> {
        let plugin = self.new_plugin(&runtime, path).await?;
        let capability = plugin.capability.clone();
        self.plugins.insert(capability.clone(), plugin);
        self.runtime = Some(runtime);
        Ok(capability)
    }

    async fn new_plugin(&self, runtime: &PythonRuntime, path: PathBuf) -> Result<PythonPlugin> {
        let plugin = runtime.inspect(path).await?;
        if self.plugins.contains_key(&plugin.capability)
            || plugin.capability == "node.configure"
            || CAPABILITIES.contains(&plugin.capability.as_str())
            || MODEL_CAPABILITIES.contains(&plugin.capability.as_str())
            || POLICY_CAPABILITIES.contains(&plugin.capability.as_str())
        {
            bail!("duplicate capability '{}'", plugin.capability);
        }
        Ok(plugin)
    }
}

/// What the person at this PC allows, and the same with the bypass on.
struct Policies {
    own: NodePolicy,
    open: NodePolicy,
}

impl Policies {
    fn new(policy: NodePolicy) -> Result<RwLock<Arc<Self>>> {
        let own = normalize_policy(policy)?;
        Ok(RwLock::new(Arc::new(Self {
            open: crate::bypass::open(&own),
            own,
        })))
    }
}

/// The permissions as they are at this moment.
pub(crate) struct Allowed {
    policies: Arc<Policies>,
    open: bool,
}

impl std::ops::Deref for Allowed {
    type Target = NodePolicy;

    fn deref(&self) -> &NodePolicy {
        if self.open {
            &self.policies.open
        } else {
            &self.policies.own
        }
    }
}

pub struct NodeEngine {
    /// Replaced as a whole when the person changes a permission (`permit`).
    policies: RwLock<Arc<Policies>>,
    pub model_server: Option<Arc<ModelServer>>,
    /// Replaced as a whole when modules change (`replace_python`).
    python: RwLock<Arc<PythonSide>>,
    /// The llama-server in use, when a module changed it after the start.
    llama_binary: RwLock<Option<PathBuf>>,
    install_dir: PathBuf,
    update_manifest: Option<String>,
    current_version: String,
    http: reqwest::Client,
    ollama_url: String,
    ollama_models: HashMap<String, crate::model_metadata::ModelMetadata>,
    ollama_keep_alive_seconds: Option<i64>,
    ollama_context_tokens: Option<u32>,
    thinking_mode: crate::model_lifecycle_policy::ThinkingMode,
    interpreter_sampling: crate::interpreter_sampling::InterpreterSampling,
    model_request_limit: Option<u32>,
    model_request_slots: Option<Arc<tokio::sync::Semaphore>>,
    model_request_changes: tokio::sync::watch::Sender<()>,
    service: Option<Arc<crate::NodeService>>,
    resource_owner: String,
    resources: Vec<crate::context::Resource>,
    granted_model_config: Option<Value>,
    pipeline_enabled: bool,
    peer_admission_enabled: bool,
    peer_receive_address: Option<Option<std::net::SocketAddr>>,
    peer_slots: Arc<tokio::sync::Semaphore>,
    microphone_pool: crate::capture_ownership::Pool,
    camera_pool: crate::capture_ownership::Pool,
}

impl NodeEngine {
    pub(crate) fn source_service(&self) -> Option<Arc<crate::NodeService>> {
        self.service.clone()
    }
    pub(crate) fn prepare_workload(
        &self,
        runtime: &str,
        definition: crate::workload_leases::definition::Definition,
    ) -> Result<(
        crate::workload_leases::Policy,
        crate::workload_policy::Permit,
        crate::workload_runtime::PreparedMicrophone,
    )> {
        let service = self
            .service
            .as_ref()
            .context("Node workload service unavailable")?;
        let (policy, permit) = service.workload_policy_permit(runtime, &definition)?;
        let source = match definition.source.source_kind() {
            crate::workload_leases::definition::SourceKind::MicrophoneEnergy => {
                service.prepare_microphone(runtime, definition)?
            }
            crate::workload_leases::definition::SourceKind::CameraMotion => {
                service.prepare_camera(runtime, definition)?
            }
            crate::workload_leases::definition::SourceKind::CameraVision => {
                service.prepare_vision(runtime, definition)?
            }
        };
        Ok((policy, permit, source))
    }

    pub fn new(
        allow_write: bool,
        allowed_roots: Vec<PathBuf>,
        install_dir: PathBuf,
    ) -> Result<Self> {
        let policy = NodePolicy {
            filesystem: FilesystemPolicy {
                read: !allowed_roots.is_empty(),
                write: allow_write && !allowed_roots.is_empty(),
                roots: allowed_roots,
                ..FilesystemPolicy::default()
            },
            ..NodePolicy::default()
        };
        let current_version = std::fs::read_to_string(install_dir.join("current.txt"))
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| crate::VERSION.into());
        Ok(Self {
            policies: Policies::new(policy)?,
            model_server: None,
            python: Default::default(),
            llama_binary: Default::default(),
            install_dir,
            update_manifest: None,
            current_version,
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            ollama_url: String::new(),
            ollama_models: HashMap::new(),
            ollama_keep_alive_seconds: None,
            ollama_context_tokens: None,
            thinking_mode: Default::default(),
            interpreter_sampling: Default::default(),
            model_request_limit: None,
            model_request_slots: None,
            model_request_changes: tokio::sync::watch::channel(()).0,
            service: None,
            granted_model_config: None,
            pipeline_enabled: false,
            peer_admission_enabled: false,
            peer_receive_address: None,
            peer_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            microphone_pool: Default::default(),
            camera_pool: crate::capture_ownership::Pool::camera(),
            resource_owner: String::new(),
            resources: Vec::new(),
        })
    }

    pub fn with_policy(mut self, policy: NodePolicy) -> Result<Self> {
        self.policies = Policies::new(policy)?;
        self.peer_slots = Arc::new(tokio::sync::Semaphore::new(usize::from(
            self.applied_permissions().peer_transfers.max_sessions,
        )));
        Ok(self)
    }

    /// Changed permissions count from the next check on. Work that already runs
    /// goes on. What is set up once at the start, transfers between nodes and
    /// sharing the interpreter, stays as it is until eefn starts again.
    pub(crate) fn permit(&self, mut policy: NodePolicy) -> Result<()> {
        let now = self.applied_permissions();
        policy.peer_transfers = now.peer_transfers.clone();
        policy.interpreter_sharing = now.interpreter_sharing;
        policy.interpreter_sharing_revision = now.interpreter_sharing_revision;
        let next = Policies::new(policy)?.into_inner();
        let next = next.unwrap_or_else(|poison| poison.into_inner());
        *self
            .policies
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = next;
        Ok(())
    }

    /// Which of microphone, camera and the like are allowed now.
    pub fn media_permissions(&self) -> MediaPolicy {
        self.applied_permissions().media.clone()
    }

    /// Applied opt-in metadata only; current local checks still gate every grant.
    pub(crate) fn interpreter_service_advertisement(
        &self,
    ) -> Option<crate::interpreter_service::Advertisement> {
        let policy = self.applied_permissions();
        policy
            .interpreter_sharing
            .then_some(crate::interpreter_service::Advertisement {
                schema_version: 1,
                permission_revision: policy.interpreter_sharing_revision,
            })
    }

    /// Experimental library admission only, not an advertised app capability.
    /// App startup does not enable this until paired jobs, delivery and socket
    /// admission are wired together.
    pub fn with_peer_admission(mut self) -> Self {
        self.peer_admission_enabled = true;
        self
    }
    pub(crate) fn peer_slot(&self) -> Result<tokio::sync::OwnedSemaphorePermit> {
        if !self.peer_admission_enabled || !self.applied_permissions().peer_transfers.enabled {
            bail!("Peer grant runtime is unavailable")
        }
        self.peer_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| anyhow::anyhow!("Node peer session capacity is full"))
    }
    pub(crate) fn peer_runtime_enabled(&self) -> bool {
        self.peer_admission_enabled && self.applied_permissions().peer_transfers.enabled
    }
    pub fn with_peer_receive_address(
        mut self,
        address: Option<std::net::SocketAddr>,
    ) -> Result<Self> {
        if let Some(address) = address {
            crate::peer::plan::validate_address(address)?;
        }
        self.peer_receive_address = Some(address);
        Ok(self)
    }
    pub(crate) fn peer_receive_address(&self) -> Option<Option<std::net::SocketAddr>> {
        self.peer_receive_address
    }

    /// The bypass switch of this PC (crate::bypass), read when it is asked for:
    /// turning it off counts for the very next check.
    pub(crate) fn bypassed(&self) -> bool {
        self.service
            .as_ref()
            .is_some_and(|service| crate::bypass::enabled(&service.config_path))
    }
    /// What this eef node allows now. `applied_permissions` stays the owner's
    /// own settings, whatever the bypass switch says.
    fn policy(&self) -> Allowed {
        Allowed {
            open: self.bypassed(),
            ..self.applied_permissions()
        }
    }
    pub(crate) fn applied_permissions(&self) -> Allowed {
        let policies = self
            .policies
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        Allowed {
            policies: policies.clone(),
            open: false,
        }
    }
    #[cfg(test)]
    pub(crate) fn change_policy(&self, change: impl FnOnce(&mut NodePolicy)) {
        let mut policy = self.applied_permissions().clone();
        change(&mut policy);
        self.permit(policy).unwrap();
    }
    pub(crate) fn applied_resources(&self) -> &[crate::context::Resource] {
        &self.resources
    }
    pub fn python_configured(&self) -> bool {
        self.python_side().runtime.is_some()
    }
    /// Retain the configured interpreter independently of optional plugin loads.
    /// This grants no feature permission and imports or starts no source.
    pub fn with_python_runtime(self, runtime: Arc<PythonRuntime>) -> Self {
        let mut side = (*self.python_side()).clone();
        side.set_runtime(runtime);
        self.replace_python(side);
        self
    }
    /// Retain the applied selection for explicit health checks before permission
    /// is enabled. This does not launch Python or register a media capability.
    pub fn with_python_check_runtime(self, runtime: Arc<PythonRuntime>) -> Self {
        let mut side = (*self.python_side()).clone();
        side.set_check_runtime(runtime);
        self.replace_python(side);
        self
    }
    pub(crate) fn camera_check_runtime(
        &self,
        node: &str,
        pool: &crate::capture_ownership::Pool,
    ) -> Result<Arc<PythonRuntime>> {
        if self.resource_owner != node || !self.camera_pool.same(pool) {
            bail!("Camera check does not share this node's source ownership")
        }
        let side = self.python_side();
        side.check_runtime
            .clone()
            .or_else(|| side.runtime.clone())
            .context("Python check selection is unavailable")
    }
    pub(crate) fn microphone_runtime(
        &self,
        node: &str,
        pool: &crate::capture_ownership::Pool,
    ) -> Result<Arc<PythonRuntime>> {
        if self.resource_owner != node || !self.microphone_pool.same(pool) {
            bail!("Microphone runtime does not share this node's source ownership")
        }
        self.python_side()
            .runtime
            .clone()
            .context("Python runtime is unavailable")
    }
    /// Camera preparation must share the same owner and pool as one-shot capture.
    /// This supplies no permission, workload admission or device readiness claim.
    #[allow(dead_code)]
    pub(crate) fn camera_runtime(
        &self,
        node: &str,
        pool: &crate::capture_ownership::Pool,
    ) -> Result<Arc<PythonRuntime>> {
        if self.resource_owner != node || !self.camera_pool.same(pool) {
            bail!("Camera runtime does not share this node's source ownership")
        }
        self.python_side()
            .runtime
            .clone()
            .context("Python runtime is unavailable")
    }
    /// Mouse and keyboard control from other PCs follows this PC's mode for
    /// disruptive actions: Prompt (the default) needs a session the person
    /// here accepted, asked for on the first action; Always needs none;
    /// Disabled refuses. The media switch above still has to be on.
    async fn input_control_gate(&self) -> Result<()> {
        // Without a node service (local tools and tests) only the switch decides.
        let Some(service) = self.service.as_ref() else {
            return Ok(());
        };
        let config = service.read_config().unwrap_or(Value::Null);
        if self.bypassed() {
            return Ok(());
        }
        match crate::disruptive::mode(&config) {
            crate::disruptive::Mode::Always => Ok(()),
            crate::disruptive::Mode::Disabled => Err(crate::disruptive::InputRefused::Off.into()),
            crate::disruptive::Mode::Prompt => {
                if crate::disruptive::input_session_until(
                    &service.config_path,
                    crate::notifications::now_ms(),
                )
                .is_some()
                {
                    return Ok(());
                }
                let asked = service
                    .remote(
                        crate::disruptive::INPUT_SESSION,
                        json!({"minutes":10,"reason":"a job asked to control the mouse and keyboard"}),
                    )
                    .await?;
                let request = asked["request_id"].as_str().unwrap_or("unknown");
                Err(crate::disruptive::InputRefused::Asked(request.into()).into())
            }
        }
    }

    fn media_allowed(&self, capability: &str) -> bool {
        match capability {
            "audio.capture" => self.policy().media.microphone,
            "audio.play" => self.policy().media.audio_output,
            "tts.speak" => self.policy().media.tts,
            "camera.capture" => self.policy().media.camera,
            "screen.capture" => self.policy().media.screen_capture,
            "input.control" => self.policy().media.input_control,
            _ => true,
        }
    }

    pub fn with_resources(
        mut self,
        owner: String,
        metadata: crate::context::NodeMetadata,
    ) -> Result<Self> {
        metadata.validate()?;
        self.resource_owner = owner;
        self.resources = metadata.resources;
        Ok(self)
    }
    pub fn with_service(mut self, service: Arc<crate::NodeService>) -> Self {
        self.microphone_pool = service.microphone_pool.clone();
        self.camera_pool = service.camera_pool.clone();
        self.granted_model_config = service.read_config().ok().map(|c| c["models"].clone());
        self.service = Some(service);
        self
    }

    /// Compatibility alias; the owned object is a runtime service, not a UI.
    pub fn with_dashboard(self, service: Arc<crate::NodeService>) -> Self {
        self.with_service(service)
    }

    pub fn with_model_server(mut self, server: Arc<ModelServer>) -> Self {
        self.model_server = Some(server);
        self
    }
    /// The compiler/public command integration must opt in explicitly. A config
    /// value, model output, or plugin name cannot enable compound authority.
    pub fn with_pipeline_runtime(mut self) -> Self {
        self.pipeline_enabled = true;
        self
    }
    pub(crate) fn record_pipeline_progress(&self, g: &crate::grants::ExecutionGrant, value: Value) {
        if let Some(service) = &self.service {
            let mut live = service.live.lock().unwrap();
            if live["last_workload"]["grant_id"] == json!(g.grant_id) {
                live["last_workload"]["pipeline"] = value;
            }
        }
    }

    pub fn with_update_manifest(mut self, manifest: Option<String>) -> Self {
        self.update_manifest = manifest;
        self
    }

    /// Applied owner preference for shared backend requests, not a background
    /// unload loop or permission to stop other applications' model service.
    pub fn with_ollama_residency(
        self,
        policy: &crate::model_lifecycle_policy::ModelLifecyclePolicy,
    ) -> Result<Self> {
        self.with_model_request_preferences(policy)
    }
    /// Snapshot owner request preferences and the local exchange ceiling.
    /// Saving policy does not mutate this runtime.
    pub fn with_model_request_preferences(
        mut self,
        policy: &crate::model_lifecycle_policy::ModelLifecyclePolicy,
    ) -> Result<Self> {
        policy.validate()?;
        self.ollama_keep_alive_seconds = policy.ollama_keep_alive_seconds;
        self.ollama_context_tokens = policy.ollama_context_tokens;
        self.thinking_mode = policy.thinking_mode;
        self.interpreter_sampling = policy.interpreter_sampling.clone();
        self.model_request_limit = policy.max_in_flight_requests;
        self.model_request_slots = policy
            .max_in_flight_requests
            .map(|n| Arc::new(tokio::sync::Semaphore::new(n as usize)));
        Ok(self)
    }
    pub(crate) fn applied_model_request_limit(&self) -> Option<u32> {
        self.model_request_limit
    }
    pub(crate) fn model_request_admission(
        &self,
    ) -> Option<crate::model_lifecycle_policy::RequestAdmission> {
        let limit = self.model_request_limit?;
        let available =
            u32::try_from(self.model_request_slots.as_ref()?.available_permits()).ok()?;
        Some(crate::model_lifecycle_policy::RequestAdmission {
            schema_version: 1,
            limit,
            in_flight: limit.checked_sub(available)?,
            available,
            queueing: false,
            provider_execution_observed: false,
        })
    }
    pub(crate) fn reserve_model_request(&self) -> Result<Option<ModelRequestPermit>> {
        self.model_request_slots
            .as_ref()
            .map(|slots| {
                let slot = slots.clone().try_acquire_owned().map_err(|_| {
                    anyhow::anyhow!(
                        "model_request_capacity_busy: no model exchange started; no queued retry"
                    )
                })?;
                self.model_request_changes.send_replace(());
                Ok(ModelRequestPermit {
                    slot: Some(slot),
                    changes: self.model_request_changes.clone(),
                })
            })
            .transpose()
    }
    pub(crate) fn subscribe_model_requests(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        self.model_request_slots
            .as_ref()
            .map(|_| self.model_request_changes.subscribe())
    }
    pub(crate) fn applied_thinking_mode(&self) -> crate::model_lifecycle_policy::ThinkingMode {
        self.thinking_mode
    }
    pub(crate) fn applied_interpreter_sampling(
        &self,
    ) -> &crate::interpreter_sampling::InterpreterSampling {
        &self.interpreter_sampling
    }
    pub(crate) fn applied_ollama_keep_alive_seconds(&self) -> Option<i64> {
        self.ollama_keep_alive_seconds
    }
    pub(crate) fn applied_ollama_context_tokens(&self) -> Option<u32> {
        self.ollama_context_tokens
    }

    pub fn with_ollama(
        mut self,
        url: String,
        models: impl IntoIterator<Item = crate::SelectedModel>,
    ) -> Result<Self> {
        self.ollama_url = url;
        for model in models {
            model.validate()?;
            self.ollama_models
                .insert(model.model_id.clone(), model.selection_metadata()?);
        }
        Ok(self)
    }

    pub async fn add_python_plugin(
        &mut self,
        runtime: Arc<PythonRuntime>,
        path: PathBuf,
    ) -> Result<()> {
        let mut side = (*self.python_side()).clone();
        side.add_plugin(runtime, path).await?;
        self.replace_python(side);
        Ok(())
    }

    fn python_side(&self) -> Arc<PythonSide> {
        self.python.read().expect("Python side").clone()
    }
    /// Use another interpreter and other plugins from the next request on.
    pub fn replace_python(&self, side: PythonSide) {
        *self.python.write().expect("Python side") = Arc::new(side);
    }
    /// Use another llama-server for the models loaded from now on.
    pub fn use_llama(&self, binary: PathBuf, library_dirs: Vec<PathBuf>) {
        if let Some(server) = &self.model_server {
            server.use_program(binary.clone(), library_dirs);
        }
        *self.llama_binary.write().expect("llama-server") = Some(binary);
    }
    pub(crate) fn llama_binary(&self) -> Option<PathBuf> {
        self.llama_binary.read().expect("llama-server").clone()
    }
    #[cfg(test)]
    pub(crate) fn insert_plugin(&self, plugin: PythonPlugin) {
        let mut side = (*self.python_side()).clone();
        side.plugins.insert(plugin.capability.clone(), plugin);
        self.replace_python(side);
    }

    pub fn capabilities(&self) -> Vec<String> {
        let mut values = CAPABILITIES
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>();
        if self.pipeline_enabled {
            values.push("pipeline.run".into());
            values.push(crate::conditional_pipeline::CAPABILITY.into());
        }
        if self.service.is_some() {
            values.push("node.configure".into());
        }
        if self.policy().filesystem.read || self.policy().filesystem.write {
            values.push("filesystem".into());
        }
        if self.policy().process.enabled {
            values.push("process.exec".into());
        }
        if self.policy().applications.enabled {
            values.push("application.control".into());
            values.push("launch_application".into());
        }
        if self.policy().http.enabled {
            values.push("http.request".into());
        }
        if self.policy().stt.enabled {
            values.push("stt.transcribe".into());
        }
        if self.policy().wake_on_lan.enabled {
            values.push("network.wol".into());
        }
        values.extend(
            self.python_side()
                .plugins
                .keys()
                .filter(|cap| self.media_allowed(cap))
                .cloned(),
        );
        let has_text = self
            .ollama_models
            .values()
            .any(|value| value.supports("llm.infer"))
            || self.model_server.as_ref().is_some_and(|server| {
                server.slots.iter().any(|slot| {
                    server.can_infer(Some(&slot.model_id))
                        && slot
                            .selection_metadata()
                            .is_ok_and(|m| m.supports("llm.infer"))
                })
            });
        let has_vlm = self
            .ollama_models
            .values()
            .any(|value| value.supports("vlm.analyze"))
            || self.model_server.as_ref().is_some_and(|server| {
                server.slots.iter().any(|slot| {
                    server.can_infer(Some(&slot.model_id))
                        && slot
                            .selection_metadata()
                            .is_ok_and(|m| m.supports("vlm.analyze"))
                })
            });
        if has_text {
            values.push("llm.infer".into());
        }
        if has_vlm {
            values.push("vlm.analyze".into());
        }
        values.sort();
        values
    }

    pub fn python_plugins(&self) -> Vec<PythonPlugin> {
        self.python_side().plugins.values().cloned().collect()
    }

    /// Grants never widen applied node policy. Changed relevant saved scopes fail
    /// closed until restart, and revocation is checked before/pending execution.
    pub(crate) fn check_grant_policy(&self, g: &crate::grants::ExecutionGrant) -> Result<()> {
        self.check_parent_policy(g, false)
    }
    pub(crate) fn check_grant_admission(&self, g: &crate::grants::ExecutionGrant) -> Result<()> {
        self.check_parent_policy(g, true)
    }
    fn check_parent_policy(
        &self,
        g: &crate::grants::ExecutionGrant,
        admission: bool,
    ) -> Result<()> {
        if g.capability == "peer.transfer" {
            let (role, definition) = crate::peer::admission::Definition::from_grant(g)?;
            self.policy().peer_transfers.permits(&definition)?;
            self.check_operation_policy(
                crate::grants::OperationShape {
                    capability: &g.capability,
                    action: &g.action,
                    params: &g.params,
                    resource_id: g.resource_id.as_deref(),
                    model_id: None,
                    backend: None,
                    model_role: None,
                },
                &g.limits,
                admission,
            )?;
            if let Some(audio) = &definition.audio {
                if role == crate::peer::scope::Role::Destination {
                    if let (Some(applied), Some(service)) =
                        (self.peer_receive_address, &self.service)
                    {
                        service.inspect_grant_configuration(|saved| {
                            let address: Option<std::net::SocketAddr> = serde_json::from_value(
                                saved
                                    .get("peer_destination_address")
                                    .cloned()
                                    .unwrap_or(Value::Null),
                            )?;
                            if address != applied {
                                bail!("Saved peer receive route changed; restart or stop required")
                            }
                            Ok(())
                        })?;
                    }
                }
                let (cap, action, params) = audio.operation(role);
                self.check_operation_policy(
                    crate::grants::OperationShape {
                        capability: cap,
                        action,
                        params: &params,
                        resource_id: Some(audio.resource(role)),
                        model_id: None,
                        backend: None,
                        model_role: None,
                    },
                    &g.limits,
                    admission,
                )?;
                let resource = self
                    .resources
                    .iter()
                    .find(|r| {
                        crate::context::resource_id(&self.resource_owner, &r.id)
                            == audio.resource(role)
                    })
                    .context("Finite audio resource unavailable")?;
                if resource
                    .parameters
                    .keys()
                    .any(|key| role == crate::peer::scope::Role::Destination || key != "device")
                {
                    bail!(
                        "Finite audio binding supports microphone device selection and default output only"
                    )
                }
            }
            return Ok(());
        }
        if crate::pipeline::is_compound(&g.capability) {
            if !self.pipeline_enabled {
                bail!("Pipeline compiler/runtime integration is not enabled")
            }
            let definition = crate::pipeline::graph_from_grant(g)?;
            for step in &definition.steps {
                let params = step.bound_params()?;
                self.check_operation_policy(step.operation(&params), &g.limits, admission)?;
            }
            Ok(())
        } else {
            self.check_operation_policy(
                crate::grants::OperationShape {
                    capability: &g.capability,
                    action: &g.action,
                    params: &g.params,
                    resource_id: g.resource_id.as_deref(),
                    model_id: g.model_id.as_deref(),
                    backend: g.backend.as_deref(),
                    model_role: g.model_role.as_deref(),
                },
                &g.limits,
                true,
            )
        }
    }
    /// Applied/current local operation intersection, not separate child grants.
    pub(crate) fn check_operation_policy(
        &self,
        g: crate::grants::OperationShape<'_>,
        granted_limits: &crate::grants::GrantLimits,
        require_ready: bool,
    ) -> Result<()> {
        let model_operation = matches!(g.capability, "llm.infer" | "vlm.analyze");
        let interpreter_task = g.params.get("interpreter_task").is_some();
        if interpreter_task
            && (!self.policy().interpreter_sharing
                || g.params["permission_revision"].as_u64()
                    != Some(self.policy().interpreter_sharing_revision))
        {
            bail!("Interpreter sharing is disabled on this node")
        }
        if !self.media_allowed(g.capability) {
            bail!("Local media permission is disabled")
        }
        if g.capability == "filesystem"
            && if g.action == "write" {
                !self.policy().filesystem.write
            } else {
                !self.policy().filesystem.read
            }
        {
            bail!("Granted filesystem action is not enabled on this node")
        }
        if (require_ready || !model_operation)
            && !self.capabilities().iter().any(|c| c == g.capability)
            && !(g.capability == "peer.transfer"
                && self.peer_admission_enabled
                && self.policy().peer_transfers.enabled)
        {
            bail!("Granted capability is not enabled on this node")
        }
        let section = match g.capability {
            "system.info" | "system.ping" => None,
            // Shown under this PC's own notification settings (and off switch).
            "notify.show" => None,
            // Sets or clears this PC's busy override; the person here can
            // always see and clear it.
            "node.busy" => None,
            "filesystem" => Some("filesystem"),
            "process.exec" => Some("process"),
            "application.control" => Some("applications"),
            "http.request" => Some("http"),
            "stt.transcribe" => Some("stt"),
            "network.wol" => Some("wake_on_lan"),
            "peer.transfer" => Some("peer_transfers"),
            "audio.capture" | "audio.play" | "tts.speak" | "camera.capture" | "screen.capture"
            | "input.control" => Some("media"),
            "llm.infer" | "vlm.analyze" => Some("models"),
            _ => bail!("Capability has no supported grant enforcement contract"),
        };
        if let Some(service) = &self.service {
            service.inspect_grant_configuration(|config| {
                let limits: crate::grants::GrantPolicy = serde_json::from_value(
                    config.get("grants").cloned().unwrap_or_else(|| json!({})),
                )?;
                limits.validate()?;
                if granted_limits.max_execution_ms > limits.duration_limit(g.capability, g.params)
                    || granted_limits.max_result_bytes > limits.max_result_bytes
                {
                    bail!("Saved node grant limits were reduced")
                }
                if section == Some("models") {
                    if interpreter_task {
                        let current: NodePolicy = serde_json::from_value(
                            config
                                .get("permissions")
                                .cloned()
                                .unwrap_or_else(|| json!({})),
                        )?;
                        if !current.interpreter_sharing
                            || current.interpreter_sharing_revision
                                != self.policy().interpreter_sharing_revision
                        {
                            bail!("Interpreter sharing was revoked")
                        }
                    }
                    if self.granted_model_config.as_ref() != Some(&config["models"]) {
                        bail!("Model selection changed; restart/replan required")
                    }
                } else if let Some(section) = section {
                    let current: NodePolicy = serde_json::from_value(
                        config
                            .get("permissions")
                            .cloned()
                            .unwrap_or_else(|| json!({})),
                    )?;
                    let current = normalize_policy(current)?;
                    if !self.bypassed()
                        && grant_policy_scope(
                            &self.applied_permissions(),
                            g.capability,
                            g.action,
                            section,
                        ) != grant_policy_scope(&current, g.capability, g.action, section)
                    {
                        bail!("Relevant local permissions changed; restart/replan required")
                    }
                }
                if g.resource_id.is_some() {
                    let latest: crate::context::NodeMetadata = serde_json::from_value(
                        config.get("metadata").cloned().unwrap_or_else(|| json!({})),
                    )?;
                    if json!(latest.resources) != json!(self.resources) {
                        bail!("Local resource bindings changed; restart/replan required")
                    }
                }
                Ok(())
            })?;
        }
        if let Some(model) = g.model_id {
            let metadata = if g.backend == Some("ollama") {
                self.ollama_models
                    .get(model)
                    .context("Granted Ollama model is not selected")?
                    .clone()
            } else {
                let server = self
                    .model_server
                    .as_ref()
                    .context("Granted local model is not configured")?;
                if require_ready && !server.can_infer(Some(model)) {
                    bail!("Granted local model is not ready")
                }
                server
                    .slot(Some(model))
                    .context("Granted local model is not selected")?
                    .selection_metadata()?
            };
            if !metadata.supports(g.capability)
                || !metadata.routable()
                || g.model_role.is_some_and(|role| {
                    metadata
                        .roles
                        .as_ref()
                        .is_none_or(|r| !r.iter().any(|r| r == role))
                })
            {
                bail!("Granted model capability/role is not enabled")
            }
        }
        if let Some(id) = g.resource_id {
            if !self.resources.iter().any(|r| {
                crate::context::resource_id(&self.resource_owner, &r.id) == id
                    && r.available
                    && r.capability == g.capability
            }) {
                bail!(
                    "Granted physical resource is missing, unavailable or bound to another operation"
                )
            }
        }
        Ok(())
    }

    pub async fn execute(&self, capability: &str, action: &str, params: Value) -> Result<Value> {
        self.execute_with_python_output_limit(capability, action, params, None, None)
            .await
    }

    /// Internal data/time-budget intersection, not another execution authority.
    /// Ordinary grants and finite stages retain all existing policy checks.
    pub(crate) fn execute_with_python_output_limit<'a>(
        &'a self,
        capability: &'a str,
        action: &'a str,
        params: Value,
        python_output_limit: Option<usize>,
        execution_deadline: Option<tokio::time::Instant>,
    ) -> impl std::future::Future<Output = Result<Value>> + Send + 'a {
        self.execute_with_execution_control(
            capability,
            action,
            params,
            python_output_limit,
            execution_deadline,
            None,
        )
    }

    /// Only the accepted-grant driver supplies this private cancellation input.
    pub(crate) fn execute_with_execution_control<'a>(
        &'a self,
        capability: &'a str,
        action: &'a str,
        params: Value,
        python_output_limit: Option<usize>,
        execution_deadline: Option<tokio::time::Instant>,
        process_stop: Option<crate::process_stop::Control>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send + 'a>> {
        // Keep unselected providers' state out of callers' stack frames. The
        // boundary precedes capability selection and preserves every check.
        Box::pin(self.execute_with_execution_control_inner(
            capability,
            action,
            params,
            python_output_limit,
            execution_deadline,
            process_stop,
        ))
    }

    async fn execute_with_execution_control_inner(
        &self,
        capability: &str,
        action: &str,
        mut params: Value,
        python_output_limit: Option<usize>,
        execution_deadline: Option<tokio::time::Instant>,
        process_stop: Option<crate::process_stop::Control>,
    ) -> Result<Value> {
        if !self.media_allowed(capability) {
            bail!("Local media permission is disabled")
        }
        if capability == "input.control" {
            self.input_control_gate().await?;
        }
        if crate::pipeline::is_compound(capability) || capability == "peer.transfer" {
            return Err(crate::execution_boundary::ExecutionGrantRequired.into());
        }
        if let Some(id) = params.get("resource_id") {
            let id = id.as_str().context("resource_id must be a string")?;
            let resource = self
                .resources
                .iter()
                .find(|resource| {
                    crate::context::resource_id(&self.resource_owner, &resource.id) == id
                })
                .context("resource does not belong to this node")?;
            if !resource.available || resource.capability != capability {
                bail!("resource is unavailable for this capability")
            }
            let object = params
                .as_object_mut()
                .context("resource parameters must be an object")?;
            object.remove("resource_id");
            // Local adapter bindings cannot be redirected by request parameters.
            object.extend(resource.parameters.clone());
        }
        match capability {
            "node.configure" => {
                self.service
                    .as_ref()
                    .context("Device management is unavailable")?
                    .remote(action, params)
                    .await
            }
            "system.ping" => {
                let mut pong = json!({
                    "pong": true,
                    "time": SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64(),
                    "runtime": "rust",
                    "version": crate::VERSION,
                });
                // For a speed test the coordinator asks for filler back.
                if let Some(bytes) = params["reply_bytes"].as_u64() {
                    if bytes > MAX_FILLER as u64 {
                        bail!("a speed test sends at most {MAX_FILLER} bytes")
                    }
                    pong["filler"] = json!(filler(bytes as usize));
                }
                Ok(pong)
            }
            "system.info" => self.system_info(action).await,
            "notify.show" => self.notify_show(action, params),
            "node.busy" => crate::local_activity::granted(
                &self
                    .service
                    .as_ref()
                    .context("Busy overrides are unavailable")?
                    .config_path,
                action,
                params,
            ),
            "filesystem" => self.filesystem(action, params).await,
            "process.exec" => {
                self.process_exec(action, params, execution_deadline, process_stop)
                    .await
            }
            "application.control" | "launch_application" => {
                self.application_control(action, params).await
            }
            "http.request" => self.http_request(action, params).await,
            "stt.transcribe" => self.stt_transcribe(action, params).await,
            "network.wol" => self.wake_on_lan(action, params).await,
            "llm.infer" | "vlm.analyze" => self.infer(capability, params).await,
            "node.update" => self.node_update(action, params).await,
            other => {
                if let Some(service) = &self.service {
                    crate::media_devices::choose(&service.config_path, other, action, &mut params)?;
                }
                let side = self.python_side();
                let plugin = side
                    .plugins
                    .get(other)
                    .with_context(|| format!("unknown capability '{other}'"))?;
                if side.only_in_bypass.contains(other) && !self.bypassed() {
                    bail!("'{other}' is being moved back to the sandbox; try again in a moment")
                }
                let runtime = side
                    .sandboxed
                    .get(other)
                    .filter(|_| !self.bypassed())
                    .or(side.runtime.as_ref())
                    .context("Python runtime is unavailable")?;
                #[cfg(windows)]
                let reservation = match other {
                    "audio.capture" => Some(self.microphone_pool.reserve()?),
                    "camera.capture" => Some(self.camera_pool.reserve()?),
                    _ => None,
                };
                #[cfg(not(windows))]
                let reservation = None;
                runtime
                    .invoke_with_capture_reservation(
                        plugin,
                        action,
                        params,
                        python_output_limit.unwrap_or(runtime.limits().max_stdout_bytes),
                        execution_deadline,
                        reservation,
                        process_stop,
                    )
                    .await
            }
        }
    }

    async fn filesystem(&self, action: &str, params: Value) -> Result<Value> {
        let raw = params.get("path").and_then(Value::as_str).unwrap_or("");
        if raw.is_empty() {
            bail!("filesystem requires 'path'")
        }
        let feature = match action {
            "read" | "list" => "filesystem.read",
            "write" | "mkdir" => "filesystem.write",
            _ => bail!("unknown filesystem action '{action}'"),
        };
        let path = self.resolve(raw, self.policy().unrestricted(feature))?;
        match action {
            "read" => {
                if !self.policy().filesystem.read {
                    bail!("filesystem.read is not enabled on this node")
                }
                let bytes =
                    read_bounded_file(&path, self.policy().filesystem.max_read_bytes).await?;
                let content = String::from_utf8(bytes)
                    .context("filesystem.read supports UTF-8 text files only")?;
                Ok(json!({"path": path, "content": content}))
            }
            "list" => {
                if !self.policy().filesystem.read {
                    bail!("filesystem.list is not enabled on this node")
                }
                let newest = match params.get("newest") {
                    None | Some(Value::Null) => None,
                    Some(count) => Some(
                        count
                            .as_u64()
                            .and_then(|count| usize::try_from(count).ok())
                            .filter(|count| *count > 0)
                            .context("newest is how many entries to name, from 1")?,
                    ),
                };
                let private = self.private_folders()?;
                let mut directory = tokio::fs::read_dir(&path).await?;
                let mut entries = Vec::new();
                let mut dated = Vec::new();
                let mut truncated = false;
                while let Some(entry) = directory.next_entry().await? {
                    if entries.len() >= self.policy().filesystem.max_list_entries {
                        truncated = true;
                        break;
                    }
                    // Not even their names. A plain file here is not in one.
                    if let Some(private) = &private
                        && !entry.file_type().await.is_ok_and(|kind| kind.is_file())
                        && private.covers(&entry.path())
                    {
                        continue;
                    }
                    let name = entry.path().to_string_lossy().into_owned();
                    if newest.is_some() {
                        let changed = entry.metadata().await.ok();
                        let changed = changed.and_then(|data| data.modified().ok());
                        let changed = changed
                            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                            .map_or(0, |since| since.as_millis() as u64);
                        dated.push((std::cmp::Reverse(changed), name));
                    } else {
                        entries.push(name);
                    }
                }
                if let Some(newest) = newest {
                    dated.sort();
                    truncated |= dated.len() > newest;
                    dated.truncate(newest);
                    let (times, names): (Vec<_>, Vec<_>) = dated
                        .into_iter()
                        .map(|(changed, name)| (changed.0, name))
                        .unzip();
                    return Ok(json!({"path": path, "entries": names, "modified_ms": times,
                        "truncated": truncated}));
                }
                entries.sort();
                Ok(json!({"path": path, "entries": entries, "truncated": truncated}))
            }
            "write" => {
                if !self.policy().filesystem.write {
                    bail!("filesystem.write is not enabled on this node")
                }
                let content = params.get("content").and_then(Value::as_str).unwrap_or("");
                if self
                    .service
                    .as_ref()
                    .is_some_and(|service| is_personal_choice(&path, &service.config_path))
                {
                    bail!(
                        "what the person at this PC decided is changed only there, not through files"
                    )
                }
                if content.len() > self.policy().filesystem.max_write_bytes {
                    bail!("filesystem.write content exceeds the configured byte limit")
                }
                if let Some(parent) = path.parent() {
                    tokio::fs::create_dir_all(parent).await?
                }
                tokio::fs::write(&path, content).await?;
                Ok(json!({"path": path, "written": true}))
            }
            "mkdir" => {
                if !self.policy().filesystem.write {
                    bail!("filesystem.mkdir is not enabled on this node")
                }
                tokio::fs::create_dir_all(&path).await?;
                Ok(json!({"path": path, "created": true}))
            }
            _ => bail!("unknown filesystem action '{action}'"),
        }
    }

    /// Whether the person here lets eef use this kind of device now.
    pub(crate) fn allows_media(&self, capability: &str) -> bool {
        self.media_allowed(capability)
    }

    /// The folders the person here keeps private, as they are now.
    fn private_folders(&self) -> Result<Option<crate::private_folders::List>> {
        self.service
            .as_ref()
            .map(|service| crate::private_folders::current(&service.config_path))
            .transpose()
    }

    fn resolve(&self, raw: &str, full_access: bool) -> Result<PathBuf> {
        let path = normalize_path(Path::new(raw))?;
        // Before everything else, also with the bypass on.
        if let Some(private) = self.private_folders()? {
            private.check(&path)?;
        }
        if full_access {
            return Ok(path);
        }
        if self.policy().filesystem.roots.is_empty() {
            bail!("filesystem access requires at least one allowed root")
        }
        if !path_is_scoped(&path, &self.policy().filesystem.roots)? {
            bail!("path '{}' outside allowed roots", path.display());
        }
        Ok(path)
    }

    async fn application_control(&self, action: &str, params: Value) -> Result<Value> {
        if !self.policy().applications.enabled {
            bail!("application control is not enabled on this node")
        }
        if action == "list" && !params["top"].is_null() {
            let top = params["top"]
                .as_u64()
                .filter(|top| (1..=50).contains(top))
                .context("'top' is from 1 to 50")? as usize;
            let all = self.policy().unrestricted("application.control");
            let allowed = self.policy().applications.allowed.clone();
            return tokio::task::spawn_blocking(move || {
                crate::program_usage::report(top, |executable| {
                    all || is_allowed_program(executable, &allowed)
                })
            })
            .await?;
        }
        if action == "list" {
            let system = sysinfo::System::new_all();
            let mut processes = system
                .processes()
                .iter()
                .filter_map(|(pid, process)| {
                    let name = process.name().to_string_lossy().into_owned();
                    let executable = process.exe()?.to_string_lossy().into_owned();
                    (self.policy().unrestricted("application.control")
                        || is_allowed_program(&executable, &self.policy().applications.allowed))
                    .then(|| json!({"pid": pid.as_u32(), "name": name, "executable": executable}))
                })
                .collect::<Vec<_>>();
            processes.sort_by_key(|value| value["pid"].as_u64().unwrap_or(0));
            return Ok(json!({"processes": processes}));
        }
        let application = params
            .get("application")
            .or_else(|| params.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if application.is_empty() {
            bail!("application control requires 'application'")
        }
        if !self.policy().unrestricted("application.control")
            && !is_allowed_program(application, &self.policy().applications.allowed)
        {
            bail!("application '{application}' is not in the node allowlist")
        }
        if action == "terminate" {
            let pid = params
                .get("pid")
                .and_then(Value::as_u64)
                .and_then(|value| u32::try_from(value).ok())
                .context("terminate requires a valid pid")?;
            let system = sysinfo::System::new_all();
            let process = system
                .process(sysinfo::Pid::from_u32(pid))
                .context("process is not running")?;
            let running = process.exe().context("process executable is unavailable")?;
            if !running.to_string_lossy().eq_ignore_ascii_case(application) {
                bail!("pid {pid} does not belong to '{application}'")
            }
            return Ok(json!({"pid": pid, "terminated": process.kill()}));
        }
        if action != "launch" {
            bail!("unknown application control action '{action}'")
        }
        let mut command = Command::new(application);
        if let Some(args) = params.get("args") {
            command.args(validated_arguments(args)?);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(false);
        let child = command
            .spawn()
            .with_context(|| format!("could not launch '{application}'"))?;
        Ok(json!({"launched": application, "pid": child.id()}))
    }

    /// The coordinator has something new for node chat (crate::chat).
    pub(crate) fn chat_wake(&self) {
        if let Some(service) = &self.service {
            service.chat.wake();
        }
    }

    /// A module's shared store may have news on another PC.
    pub(crate) fn store_wake(&self) {
        if let Some(service) = &self.service {
            service.stores.wake();
        }
    }

    /// Another PC asks for what it lacks of a shared store.
    pub(crate) fn store_want(&self, want: crate::store_sync::Want) {
        if let Some(service) = &self.service {
            service.stores.want(want);
        }
    }

    /// Another node asks the model here (crate::model_lending).
    pub(crate) fn lend_want(&self, want: crate::model_lending::Want) {
        if let Some(service) = &self.service {
            service.lending.want(want);
        }
    }

    /// The answer of another node's model.
    pub(crate) fn lend_given(&self, answer: crate::model_lending::Passed) {
        if let Some(service) = &self.service {
            service.lending.given(answer);
        }
    }

    /// Another PC asks for a piece of a file this PC sent in chat.
    pub(crate) fn chat_want(&self, want: crate::chat::Want) {
        if let Some(service) = &self.service {
            service.chat.want(want);
        }
    }

    /// A notice from another PC, under an execution grant for notify.show.
    /// It is kept and shown like a local one, under this PC's settings; the
    /// sender is the coordinator that granted it, never a request field.
    fn notify_show(&self, action: &str, params: Value) -> Result<Value> {
        if action != "show" {
            bail!("notify.show supports only show")
        }
        let show: crate::notifications::RemoteNotice =
            serde_json::from_value(params).context("invalid notice")?;
        let service = self
            .service
            .as_ref()
            .context("Notifications are unavailable")?;
        let report = crate::notifications::execute(
            &service.config_path,
            &show.action(),
            "coordinator",
            crate::modules::Origin::Local,
        )?;
        Ok(json!({"notification_id":report["notice"]["id"],"state":report["notice"]["state"]}))
    }

    async fn system_info(&self, action: &str) -> Result<Value> {
        if !matches!(action, "get" | "read" | "run") {
            bail!("unknown system.info action '{action}'")
        }
        crate::client::system_snapshot().await
    }

    async fn process_exec(
        &self,
        action: &str,
        params: Value,
        execution_deadline: Option<tokio::time::Instant>,
        mut process_stop: Option<crate::process_stop::Control>,
    ) -> Result<Value> {
        if process_stop
            .as_ref()
            .is_some_and(|control| *control.0.borrow())
        {
            bail!("Granted process stopped before launch")
        }
        if action != "run" || !self.policy().process.enabled {
            bail!("process.exec is not enabled for this action")
        }
        let program = params
            .get("program")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .context("process.exec requires 'program'")?;
        if !self.policy().unrestricted("process.exec")
            && !is_allowed_program(program, &self.policy().process.allowed_executables)
        {
            bail!("program '{program}' is not in the node allowlist")
        }
        let seconds = params
            .get("timeout_seconds")
            .and_then(Value::as_u64)
            .unwrap_or(self.policy().process.max_seconds)
            .clamp(1, self.policy().process.max_seconds);
        let local_deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
        let deadline =
            crate::process_lifetime::intersect_deadline(local_deadline, execution_deadline);
        let mut command = Command::new(program);
        if let Some(arguments) = params.get("args") {
            command.args(validated_arguments(arguments)?);
        }
        if let Some(raw) = params.get("cwd").and_then(Value::as_str) {
            command.current_dir(self.resolve(raw, self.policy().unrestricted("process.exec"))?);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let (mut child, tree) = crate::process_lifetime::spawn_with_job_memory_limit_before(
            &mut command,
            None,
            deadline,
        )
        .with_context(|| format!("could not start allowed program '{program}'"))?;
        let stdout = child.stdout.take().context("process stdout unavailable")?;
        let stderr = child.stderr.take().context("process stderr unavailable")?;
        let limit = self.policy().process.max_output_bytes;
        // Readers belong to this future rather than detached Tokio tasks. The
        // timeout covers root wait AND pipe collection; cancellation drops both
        // readers, the root child and the Windows tree lifetime handle.
        let collected = tokio::time::timeout_at(deadline, async {
            let wait = async {
                let result = child.wait().await;
                // A completed bounded command cannot leave a persistent child
                // holding its output pipes. Keep ownership until a bounded OS
                // observation; no new timeout/lease or PID-based termination.
                #[cfg(windows)]
                tree.terminate_and_observe_until(deadline).await?;
                result.map_err(anyhow::Error::from)
            };
            tokio::select! {
                biased;
                _ = async {
                    if let Some(control) = &mut process_stop {
                        control.requested().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    #[cfg(windows)]
                    {
                        // Keep the exact owned handle alive across cancellation
                        // of pipe/root waits. Close/drop alone is not exit proof.
                        tree.terminate_and_observe_until(deadline).await?;
                        let status = child.wait().await?;
                        let observation = crate::process_stop::Observation::observed();
                        observation.validate()?;
                        Ok::<_, anyhow::Error>(ProcessCollection::Stopped(json!({
                            "success":false,"exit_code":status.code(),
                            "stdout":"","stderr":"","truncated":true,
                            "output_discarded_for_stop":true,
                            "process_stop_observation":observation,
                        })))
                    }
                    #[cfg(not(windows))]
                    { bail!("Owned process stop observation unsupported") }
                },
                collected = async {
                    let (status, stdout, stderr) = tokio::join!(
                        wait,
                        read_limited(stdout, limit),
                        read_limited(stderr, limit)
                    );
                    Ok::<_, anyhow::Error>(ProcessCollection::Completed(status?, stdout?, stderr?))
                } => collected,
            }
        })
        .await;
        let (status, (stdout, stdout_truncated), (stderr, stderr_truncated)) = match collected {
            Ok(Ok(ProcessCollection::Stopped(stopped))) => return Ok(stopped),
            Ok(Ok(ProcessCollection::Completed(status, stdout, stderr))) => {
                (status, stdout, stderr)
            }
            Ok(Err(error)) => return Err(error),
            Err(_) => {
                drop(tree);
                let _ = child.kill().await;
                let _ = child.wait().await;
                bail!("allowed process exceeded the {seconds}-second timeout")
            }
        };
        Ok(json!({
            "success": status.success(),
            "exit_code": status.code(),
            "stdout": String::from_utf8_lossy(&stdout),
            "stderr": String::from_utf8_lossy(&stderr),
            "truncated": stdout_truncated || stderr_truncated,
            "process_tree": {
                "mode": if cfg!(windows) {"windows_owned_job"} else {"root_child_only"},
                "empty_observed": if cfg!(windows) {Some(true)} else {None::<bool>},
                "external_effects_stop_confirmed": false,
            },
        }))
    }

    async fn http_request(&self, action: &str, params: Value) -> Result<Value> {
        if action != "send" || !self.policy().http.enabled {
            bail!("http.request is not enabled for this action")
        }
        let raw_url = params
            .get("url")
            .and_then(Value::as_str)
            .context("http.request requires 'url'")?;
        let url = reqwest::Url::parse(raw_url)?;
        if !matches!(url.scheme(), "http" | "https") {
            bail!("only HTTP and HTTPS URLs are supported")
        }
        let host = url.host_str().context("URL has no host")?;
        if !self.policy().unrestricted("http.request")
            && !host_is_allowed(host, &self.policy().http.allowed_hosts)
        {
            bail!("HTTP host '{host}' is not in the node allowlist")
        }
        let (request_client, may_be_this_pc) = restricted_http_client(
            &url,
            self.policy().http.allow_private_networks || self.policy().unrestricted("http.request"),
        )
        .await?;
        let method = params
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("GET")
            .to_ascii_uppercase();
        if !self.policy().unrestricted("http.request")
            && !self
                .policy()
                .http
                .methods
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(&method))
        {
            bail!("HTTP method '{method}' is not in the node allowlist")
        }
        let mut request = request_client.request(method.parse()?, url);
        if may_be_this_pc {
            request = request.header(crate::setup::GRANTED_REQUEST_HEADER, "1");
        }
        if let Some(headers) = params.get("headers").and_then(Value::as_object) {
            for (name, value) in headers {
                if matches!(
                    name.to_ascii_lowercase().as_str(),
                    "host" | "content-length" | crate::setup::GRANTED_REQUEST_HEADER
                ) {
                    bail!("the '{name}' header is managed by the HTTP client")
                }
                request = request.header(
                    name,
                    value.as_str().context("header values must be strings")?,
                );
            }
        }
        if let Some(body) = params.get("body") {
            request = if let Some(text) = body.as_str() {
                request.body(text.to_owned())
            } else {
                request.json(body)
            };
        }
        let response = request
            .timeout(Duration::from_secs(
                params
                    .get("timeout_seconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(30)
                    .clamp(1, 120),
            ))
            .send()
            .await?;
        let status = response.status();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let (body, truncated) =
            collect_response(response, self.policy().http.max_response_bytes).await?;
        Ok(json!({
            "status": status.as_u16(),
            "success": status.is_success(),
            "content_type": content_type,
            "body": String::from_utf8_lossy(&body),
            "truncated": truncated,
            "redirect_followed": false,
        }))
    }

    async fn stt_transcribe(&self, action: &str, params: Value) -> Result<Value> {
        if !matches!(action, "run" | "transcribe") || !self.policy().stt.enabled {
            bail!("stt.transcribe is not enabled for this action")
        }
        let audio = if let Some(encoded) = params.get("audio_base64").and_then(Value::as_str) {
            base64::engine::general_purpose::STANDARD.decode(encoded)?
        } else if let Some(path) = params.get("audio_path").and_then(Value::as_str) {
            if !self.policy().filesystem.read {
                bail!("reading a speech audio file requires Read files permission")
            }
            read_bounded_file(
                &self.resolve(path, self.policy().unrestricted("filesystem.read"))?,
                25 * 1024 * 1024,
            )
            .await?
        } else {
            bail!("stt.transcribe requires audio_base64 or audio_path")
        };
        if audio.is_empty() || audio.len() > 25 * 1024 * 1024 {
            bail!("STT audio must be between 1 byte and 25 MB")
        }
        let endpoint = reqwest::Url::parse(&self.policy().stt.endpoint)?;
        if !matches!(endpoint.scheme(), "http" | "https") {
            bail!("STT endpoint must use HTTP or HTTPS")
        }
        let filename = params
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or("audio.wav");
        let part = reqwest::multipart::Part::bytes(audio)
            .file_name(filename.to_owned())
            .mime_str("application/octet-stream")?;
        let form = reqwest::multipart::Form::new()
            .text("model", self.policy().stt.model.clone())
            .part("file", part);
        let mut request = self.http.post(endpoint).multipart(form);
        if !self.policy().stt.api_key_env.is_empty() {
            let token = std::env::var(&self.policy().stt.api_key_env)
                .with_context(|| format!("{} is not set", self.policy().stt.api_key_env))?;
            request = request.bearer_auth(token);
        }
        let response = request
            .timeout(Duration::from_secs(180))
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?;
        Ok(json!({
            "text": response.get("text").and_then(Value::as_str).unwrap_or(""),
            "provider_response": response,
        }))
    }

    async fn wake_on_lan(&self, action: &str, params: Value) -> Result<Value> {
        if !matches!(action, "send" | "wake") || !self.policy().wake_on_lan.enabled {
            bail!("network.wol is not enabled for this action")
        }
        let raw_mac = params
            .get("mac")
            .and_then(Value::as_str)
            .context("network.wol requires 'mac'")?;
        let mac = parse_mac(raw_mac)?;
        let allowed_mac = self
            .policy()
            .wake_on_lan
            .allowed_macs
            .iter()
            .filter_map(|value| parse_mac(value).ok())
            .any(|allowed| allowed == mac);
        if !self.policy().unrestricted("network.wol") && !allowed_mac {
            bail!("MAC address is not in the Wake-on-LAN allowlist")
        }
        let broadcast = params
            .get("broadcast")
            .and_then(Value::as_str)
            .context("network.wol requires 'broadcast'")?
            .parse::<Ipv4Addr>()?;
        if !self.policy().unrestricted("network.wol")
            && !self
                .policy()
                .wake_on_lan
                .broadcast_addresses
                .contains(&broadcast)
        {
            bail!("broadcast address is not in the Wake-on-LAN allowlist")
        }
        let port = params
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|value| u16::try_from(value).ok())
            .context("network.wol requires a valid 'port'")?;
        if port == 0 {
            bail!("Wake-on-LAN port zero is invalid")
        }
        if !self.policy().unrestricted("network.wol")
            && !self.policy().wake_on_lan.ports.contains(&port)
        {
            bail!("UDP port is not in the Wake-on-LAN allowlist")
        }
        let packet = wol_packet(mac);
        let socket = tokio::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
        socket.set_broadcast(true)?;
        let sent = socket.send_to(&packet, (broadcast, port)).await?;
        Ok(json!({
            "sent": sent == packet.len(),
            "bytes": sent,
            "mac": format_mac(mac),
            "broadcast": broadcast,
            "port": port,
        }))
    }

    /// A model on this PC that can answer text now, one in memory first.
    pub(crate) fn text_model(&self) -> Option<(String, &'static str)> {
        if let Some(server) = &self.model_server {
            let can = |slot: &&crate::ModelSlot| {
                server.can_infer(Some(&slot.model_id))
                    && slot
                        .selection_metadata()
                        .is_ok_and(|m| m.supports("llm.infer"))
            };
            let ready = |slot: &&crate::ModelSlot| server.model_ready(Some(&slot.model_id));
            let slots = || server.slots.iter().filter(can);
            if let Some(slot) = slots().find(ready).or_else(|| slots().next()) {
                return Some((slot.model_id.clone(), "llamacpp"));
            }
        }
        self.ollama_models
            .iter()
            .filter(|(_, metadata)| metadata.supports("llm.infer"))
            .map(|(model, _)| model)
            .min()
            .map(|model| (model.clone(), "ollama"))
    }

    /// A model on this PC that takes more than words: the one in memory first.
    /// Only llama.cpp, which also takes sound.
    pub(crate) fn seeing_model(&self) -> Option<(String, &'static str)> {
        let server = self.model_server.as_ref()?;
        let can = |slot: &&crate::ModelSlot| {
            server.can_infer(Some(&slot.model_id))
                && slot
                    .selection_metadata()
                    .is_ok_and(|m| m.supports("vlm.analyze"))
        };
        let ready = |slot: &&crate::ModelSlot| server.model_ready(Some(&slot.model_id));
        let slots = || server.slots.iter().filter(can);
        let slot = slots().find(ready).or_else(|| slots().next())?;
        Some((slot.model_id.clone(), "llamacpp"))
    }

    async fn infer(&self, capability: &str, params: Value) -> Result<Value> {
        if params.get("interpreter_task").is_some() {
            return Err(crate::execution_boundary::ExecutionGrantRequired.into());
        }
        self.infer_with_schema(capability, params, None, None).await
    }

    /// The schema is internally generated, not a public caller-supplied payload.
    pub(crate) async fn infer_with_schema(
        &self,
        capability: &str,
        params: Value,
        schema: Option<Value>,
        interpreter_sampling: Option<&crate::interpreter_sampling::InterpreterSampling>,
    ) -> Result<Value> {
        let backend = params
            .get("backend")
            .map(|value| {
                value
                    .as_str()
                    .filter(|backend| matches!(*backend, "ollama" | "llamacpp"))
                    .context("backend must be ollama or llamacpp")
            })
            .transpose()?;
        let model = params
            .get("model")
            .and_then(Value::as_str)
            .filter(|model| !model.is_empty())
            .context("model is required and must be selected in the node configuration")?;
        if let Some(server) = &self.model_server
            && server.slot(Some(model)).is_some()
            && backend != Some("ollama")
        {
            if !server
                .slot(Some(model))
                .unwrap()
                .selection_metadata()?
                .supports(capability)
            {
                bail!("This capability is not enabled for the selected local model")
            }
            return self
                .llamacpp(
                    server,
                    capability == "vlm.analyze",
                    &params,
                    schema,
                    interpreter_sampling,
                )
                .await;
        }
        if backend == Some("llamacpp") {
            bail!("model is not selected on the requested llama.cpp backend")
        }
        let metadata = self
            .ollama_models
            .get(model)
            .with_context(|| format!("model '{model}' is not selected on this node"))?;
        if !metadata.supports(capability) {
            bail!("This capability is not enabled for the selected Ollama model")
        }
        self.ollama(&params, schema, interpreter_sampling).await
    }

    pub(crate) async fn preview_interpretation(
        &self,
        text: &str,
        capabilities: &[String],
        budget: crate::inference_budget::InferenceBudget,
    ) -> std::result::Result<Value, &'static str> {
        let messages = crate::interpretation::messages(text, capabilities)
            .map_err(|_| "invalid_interpreter_context")?;
        self.interpretation_response(text, capabilities, messages, budget)
            .await
    }

    pub(crate) async fn resolve_interpretation(
        &self,
        draft: &crate::request_drafts::DraftRecord,
        capabilities: &[String],
        budget: crate::inference_budget::InferenceBudget,
    ) -> std::result::Result<Value, &'static str> {
        let messages = crate::interpretation::clarification_messages(draft, capabilities)
            .map_err(|_| "invalid_clarification_context")?;
        self.interpretation_response(&draft.original_text, capabilities, messages, budget)
            .await
    }

    async fn interpretation_response(
        &self,
        text: &str,
        capabilities: &[String],
        messages: Value,
        budget: crate::inference_budget::InferenceBudget,
    ) -> std::result::Result<Value, &'static str> {
        let schema = crate::interpretation::output_schema(capabilities)
            .map_err(|_| "invalid_interpreter_context")?;
        let response = self
            .selected_interpreter_response(
                messages,
                crate::interpretation::MAX_OUTPUT_TOKENS,
                Some(schema),
                budget,
            )
            .await?;
        let output = response["output"]
            .as_str()
            .ok_or("interpretation_invalid")?;
        let interpretation = crate::interpretation::validate(text, output.as_bytes(), capabilities)
            .map_err(crate::interpretation::rejection_engine_code)?;
        Ok(json!({"model":response["model"],"interpretation":interpretation}))
    }

    /// Produce only a bounded untrusted method/clarification candidate. Callers
    /// still need runtime invalidation, fresh context and atomic eef checkpointing.
    pub async fn prepare_method_candidate(
        &self,
        job: &str,
        revision: u64,
        draft: &crate::request_drafts::DraftRecord,
        capabilities: &[String],
    ) -> std::result::Result<crate::request_preparation::PreparedMethod, &'static str> {
        self.prepare_method_candidate_with_budget(
            job,
            revision,
            draft,
            capabilities,
            crate::inference_budget::InferenceBudget::new(None).expect("default inference budget"),
        )
        .await
    }

    pub(crate) async fn prepare_method_candidate_with_budget(
        &self,
        job: &str,
        revision: u64,
        draft: &crate::request_drafts::DraftRecord,
        capabilities: &[String],
        budget: crate::inference_budget::InferenceBudget,
    ) -> std::result::Result<crate::request_preparation::PreparedMethod, &'static str> {
        crate::request_drafts::validate_id(job).map_err(|_| "invalid_preparation_source")?;
        if revision == 0
            || revision == u64::MAX
            || revision < (draft.proposals.len() + draft.answers.len()) as u64
        {
            return Err("invalid_preparation_source");
        }
        let messages = crate::request_preparation::messages(draft, capabilities)
            .map_err(|_| "invalid_preparation_context")?;
        let schema = crate::request_preparation::output_schema(draft, capabilities)
            .map_err(|_| "invalid_preparation_context")?;
        let response = self
            .selected_interpreter_response(
                messages,
                crate::request_preparation::MAX_OUTPUT_TOKENS,
                Some(schema),
                budget,
            )
            .await?;
        crate::request_preparation::PreparedMethod::from_selected(
            job,
            revision,
            draft,
            capabilities,
            response["output"]
                .as_str()
                .ok_or("interpretation_invalid")?
                .as_bytes(),
            response["model"]["backend"]
                .as_str()
                .ok_or("interpretation_invalid")?,
            response["model"]["model_id"]
                .as_str()
                .ok_or("interpretation_invalid")?,
        )
        .map_err(|_| "method_proposal_invalid")
    }

    /// The same applied candidates used by interpretation; no inference/probe/load.
    pub(crate) fn interpreter_candidates(&self) -> Vec<(&'static str, String)> {
        let has_role = |metadata: &crate::model_metadata::ModelMetadata| {
            metadata.supports("llm.infer")
                && metadata
                    .roles
                    .as_ref()
                    .is_some_and(|roles| roles.iter().any(|role| role == "request_interpreter"))
        };
        let mut candidates = self
            .ollama_models
            .iter()
            .filter(|(_, metadata)| has_role(metadata))
            .map(|(id, _)| ("ollama", id.clone()))
            .collect::<Vec<_>>();
        if let Some(server) = &self.model_server {
            for slot in &server.slots {
                if slot
                    .selection_metadata()
                    .is_ok_and(|metadata| has_role(&metadata))
                {
                    candidates.push(("llamacpp", slot.model_id.clone()));
                }
            }
        }
        candidates.sort();
        candidates
    }

    async fn selected_interpreter_response(
        &self,
        messages: Value,
        max_tokens: u64,
        schema: Option<Value>,
        budget: crate::inference_budget::InferenceBudget,
    ) -> std::result::Result<Value, &'static str> {
        let candidates = self.interpreter_candidates();
        if candidates.is_empty() {
            return Err("interpreter_unavailable");
        }
        if candidates.len() != 1 {
            return Err("interpreter_ambiguous");
        }
        let (backend, model) = &candidates[0];
        let response = self
            .infer_with_schema(
                "llm.infer",
                json!({"backend":backend,"model":model,"messages":messages,
            "temperature":0,"max_tokens":max_tokens,"timeout":budget.backend_seconds()}),
                schema,
                Some(&self.interpreter_sampling),
            )
            .await
            .map_err(|_| "interpreter_backend_failed")?;
        if response["completion_complete"] != true {
            return Err(
                serde_json::from_value::<crate::model_response::IncompleteReason>(
                    response["completion_reason"].clone(),
                )
                .ok()
                .map(crate::model_response::IncompleteReason::engine_code)
                .unwrap_or("interpretation_incomplete"),
            );
        }
        let output = response["content"]
            .as_str()
            .ok_or("interpretation_invalid")?;
        if output.len() > crate::interpretation::MAX_PROPOSAL_BYTES {
            return Err(crate::interpretation::RejectionReason::OutputTooLarge.engine_code());
        }
        Ok(json!({"model":{"backend":backend,"model_id":model},"output":output}))
    }

    /// Whether the model should think first: this PC's own setting, or else what
    /// the request asks for with `"thinking": true` or `false`.
    fn thinking(&self, params: &Value) -> Option<bool> {
        self.thinking_mode
            .hint()
            .or_else(|| params.get("thinking").and_then(Value::as_bool))
    }

    fn ollama_payload(&self, params: &Value, schema: Option<Value>) -> Result<Value> {
        let model = params
            .get("model")
            .and_then(Value::as_str)
            .context("model is required")?;
        let mut messages = params.get("messages").cloned().unwrap_or_else(|| json!([
            {"role": "user", "content": params.get("prompt").and_then(Value::as_str).unwrap_or("")}
        ]));
        if let (Some(images), Some(last)) = (
            params.get("images"),
            messages.as_array_mut().and_then(|items| items.last_mut()),
        ) && let Some(last) = last.as_object_mut()
        {
            last.insert("images".into(), images.clone());
        }
        let mut payload = json!({"model": model, "messages": messages, "stream": false,
            "options": {"temperature": params.get("temperature").and_then(Value::as_f64).unwrap_or(0.7),
                "num_predict": params.get("max_tokens").and_then(Value::as_u64).unwrap_or(1024)}});
        if let Some(seconds) = self.ollama_keep_alive_seconds {
            payload["keep_alive"] = json!(seconds);
        }
        if let Some(tokens) = self.ollama_context_tokens {
            payload["options"]["num_ctx"] = json!(tokens);
        }
        if let Some(enabled) = self.thinking(params) {
            payload["think"] = json!(enabled);
        }
        if let Some(schema) = schema {
            payload["format"] = schema;
        }
        Ok(payload)
    }

    pub(crate) fn can_prepare_ollama(&self, model: &str) -> bool {
        !self.ollama_url.is_empty()
            && self.ollama_models.get(model).is_some_and(|metadata| {
                metadata.supports("llm.infer") || metadata.supports("vlm.analyze")
            })
    }

    pub(crate) fn supports_ollama_preparation(&self) -> bool {
        self.ollama_models
            .keys()
            .any(|model| self.can_prepare_ollama(model))
    }

    /// Ask Ollama to drop an applied model from memory now (keep_alive 0, no
    /// prompt). Ollama lets requests already running finish first. Nothing
    /// from user or model input is sent.
    pub(crate) async fn release_ollama_checked(
        &self,
        model: &str,
        authorized: impl Fn() -> Result<()>,
    ) -> Result<()> {
        if !self.can_prepare_ollama(model) {
            bail!("Applied Ollama release selection unavailable")
        }
        authorized()?;
        let response = self
            .http
            .post(format!("{}/api/generate", self.ollama_url))
            .json(&json!({"model": model, "keep_alive": 0, "stream": false}))
            .send()
            .await?
            .error_for_status()?;
        let result = crate::model_manager::bounded_json(response).await?;
        if result.get("error").is_some_and(|v| !v.is_null())
            || result["done"] != true
            || result["response"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
        {
            bail!("Ollama did not confirm the release")
        }
        authorized()?;
        Ok(())
    }

    /// Empty-message preload only. Provider reports do not establish exclusive
    /// ownership, a memory quota, future residency or successful interpretation.
    pub(crate) async fn prepare_ollama_checked(
        &self,
        model: &str,
        digest: Option<&str>,
        authorized: impl Fn() -> Result<()>,
    ) -> Result<crate::model_lifecycle::OllamaPreparationObservation> {
        use crate::model_lifecycle::{OllamaPreparationObservation, valid_provider_digest};
        if !self.can_prepare_ollama(model)
            || digest.is_some_and(|d| !valid_provider_digest(d))
            || self.ollama_keep_alive_seconds == Some(0)
        {
            bail!("Applied Ollama preparation selection/retention unavailable")
        }
        let _request_slot = self.reserve_model_request()?;
        let inspect = async || -> Result<Value> {
            authorized()?;
            let response = self
                .http
                .get(format!("{}/api/tags", self.ollama_url))
                .timeout(Duration::from_secs(5))
                .send()
                .await?
                .error_for_status()?;
            crate::model_manager::bounded_json(response).await
        };
        let check_tag = |tags: &Value, digest: &str| -> Result<()> {
            let matches: Vec<_> = tags["models"]
                .as_array()
                .context("Invalid installed model report")?
                .iter()
                .filter(|item| item["name"].as_str() == Some(model))
                .collect();
            if matches.len() != 1
                || matches[0]["digest"].as_str() != Some(digest)
                || !matches[0]["size"].as_u64().is_some_and(|size| size > 0)
                || ["remote_host", "remote_model"].iter().any(|key| {
                    matches[0]
                        .get(*key)
                        .is_some_and(|v| !v.is_null() && v != "")
                })
            {
                bail!("Installed local Ollama identity changed or unavailable")
            }
            Ok(())
        };
        let tags = inspect().await?;
        // Without a digest from the caller, the one model installed under
        // this name is the one prepared; its digest is then held fixed.
        let resolved = match digest {
            Some(digest) => digest.to_owned(),
            None => {
                let named: Vec<_> = tags["models"]
                    .as_array()
                    .context("Invalid installed model report")?
                    .iter()
                    .filter(|item| item["name"].as_str() == Some(model))
                    .collect();
                match named.as_slice() {
                    [one] => one["digest"]
                        .as_str()
                        .filter(|d| valid_provider_digest(d))
                        .context("Installed Ollama model has no exact digest")?
                        .to_owned(),
                    _ => bail!("Installed local Ollama identity changed or unavailable"),
                }
            }
        };
        let digest = resolved.as_str();
        check_tag(&tags, digest)?;
        // Nothing from user/model input is included. No prompt, template, tools,
        // system message, thinking or sampling option can turn this into inference.
        let mut payload = json!({"model":model,"messages":[],"stream":false});
        if let Some(context) = self.ollama_context_tokens {
            payload["options"]["num_ctx"] = json!(context);
        }
        if let Some(retention) = self.ollama_keep_alive_seconds {
            payload["keep_alive"] = json!(retention);
        }
        authorized()?;
        let response = self
            .http
            .post(format!("{}/api/chat", self.ollama_url))
            .json(&payload)
            .send()
            .await?
            .error_for_status()?;
        let result = crate::model_manager::bounded_json(response).await?;
        if result.get("error").is_some_and(|v| !v.is_null())
            || result["done"] != true
            || result["done_reason"] != "load"
            || ["content", "thinking"].iter().any(|key| {
                result["message"]
                    .get(*key)
                    .is_some_and(|v| v != "" && !v.is_null())
            })
            || result["message"]
                .get("tool_calls")
                .is_some_and(|v| !v.is_null() && v != &json!([]))
        {
            bail!("Ollama did not confirm empty-request preparation")
        }
        check_tag(&inspect().await?, digest)?;
        authorized()?;
        let response = self
            .http
            .get(format!("{}/api/ps", self.ollama_url))
            .timeout(Duration::from_secs(5))
            .send()
            .await?
            .error_for_status()?;
        let residency = crate::model_manager::bounded_json(response).await?;
        let matches: Vec<_> = residency["models"]
            .as_array()
            .context("Invalid residency report")?
            .iter()
            .filter(|item| item["digest"].as_str() == Some(digest))
            .collect();
        if matches.len() != 1 {
            bail!("Prepared model is not uniquely reported resident")
        }
        let context = match matches[0].get("context_length") {
            None | Some(Value::Null) => None,
            Some(value) => Some(u32::try_from(
                value
                    .as_u64()
                    .filter(|v| *v > 0)
                    .context("Invalid context report")?,
            )?),
        };
        if self
            .ollama_context_tokens
            .zip(context)
            .is_some_and(|(wanted, reported)| wanted != reported)
        {
            bail!("Provider reports a different prepared context")
        }
        authorized()?;
        Ok(OllamaPreparationObservation {
            provider_reported_digest: digest.into(),
            observed_context_tokens: context,
        })
    }

    async fn ollama(
        &self,
        params: &Value,
        schema: Option<Value>,
        sampling: Option<&crate::interpreter_sampling::InterpreterSampling>,
    ) -> Result<Value> {
        let _request_slot = self.reserve_model_request()?;
        // A part that asked for live output (and only an ordinary call, never
        // a structured or interpreter one) streams, so its text can be sent
        // on while it is written; the result is the same whole answer.
        let live = crate::live_output::current().filter(|_| schema.is_none() && sampling.is_none());
        let mut payload = self.ollama_payload(params, schema)?;
        if let Some(sampling) = sampling {
            Self::apply_interpreter_sampling(&mut payload, sampling, true);
        }
        if live.is_some() {
            payload["stream"] = json!(true);
        }
        let response = self
            .http
            .post(format!("{}/api/chat", self.ollama_url))
            .timeout(Duration::from_secs(
                params.get("timeout").and_then(Value::as_u64).unwrap_or(60),
            ))
            .json(&crate::generation_payload::Payload(&payload))
            .send()
            .await?
            .error_for_status()?;
        match live {
            Some(sink) => crate::model_response::ollama_stream(response, &sink).await,
            None => {
                crate::model_response::chat(response, crate::model_selection::Backend::Ollama).await
            }
        }
    }

    async fn llamacpp(
        &self,
        server: &ModelServer,
        vision: bool,
        params: &Value,
        schema: Option<Value>,
        sampling: Option<&crate::interpreter_sampling::InterpreterSampling>,
    ) -> Result<Value> {
        let _request_slot = self.reserve_model_request()?;
        let model = params.get("model").and_then(Value::as_str);
        let model_pin = match server.pin(model) {
            Ok(pin) => pin,
            Err(_) => {
                self.service
                    .as_ref()
                    .context("selected model not ready")?
                    .acquire_demand_model(server, model.context("explicit demand model required")?)
                    .await?
            }
        };
        let base = server
            .base_url(model)
            .context("no llama.cpp model configured")?;
        let mut payload = self.llamacpp_payload(params, schema);
        if let Some(sampling) = sampling {
            Self::apply_interpreter_sampling(&mut payload, sampling, false);
        }
        let started = std::time::Instant::now();
        let timeout =
            Duration::from_secs(params.get("timeout").and_then(Value::as_u64).unwrap_or(60));
        let strict = crate::strict_answer::ask(&self.http, &base, &payload, timeout).await?;
        let response = match strict {
            Some(response) => response,
            None => {
                let response = self
                    .http
                    .post(format!("{base}/v1/chat/completions"))
                    .timeout(timeout)
                    .json(&crate::generation_payload::Payload(&payload))
                    .send()
                    .await?
                    .error_for_status()?;
                crate::model_manager::bounded_json(response).await?
            }
        };
        let result =
            crate::model_response::normalize(&response, crate::model_selection::Backend::Llamacpp)?;
        if let Some(max_tokens) = payload["max_tokens"].as_u64() {
            model_pin.observe_decode(vision, &response, &result, max_tokens, started.elapsed());
        }
        Ok(result)
    }

    fn llamacpp_payload(&self, params: &Value, schema: Option<Value>) -> Value {
        let extra = |name: &str| {
            let given = params
                .get(name)
                .and_then(Value::as_array)
                .into_iter()
                .flatten();
            given.filter_map(Value::as_str)
        };
        let shown = extra("images")
            .map(|image| json!({"type": "image_url", "image_url": {"url": ensure_data_url(image)}}))
            .chain(extra("sounds").map(
                |sound| json!({"type": "input_audio", "input_audio": {"data": sound, "format": "wav"}}),
            ))
            .collect::<Vec<_>>();
        let raw_messages = params.get("messages").and_then(Value::as_array).cloned().unwrap_or_else(|| vec![json!({
            "role": "user", "content": params.get("prompt").and_then(Value::as_str).unwrap_or("")
        })]);
        let mut messages = raw_messages;
        // They belong to the newest question, not to every earlier one.
        let newest = messages
            .iter_mut()
            .rfind(|message| message.get("role").and_then(Value::as_str) == Some("user"));
        if let Some(message) =
            newest.filter(|_| params.get("images").is_some() || !shown.is_empty())
        {
            let text = message.get("content").and_then(Value::as_str).unwrap_or("");
            let mut parts = vec![json!({"type": "text", "text": text})];
            parts.extend(shown);
            message["content"] = Value::Array(parts);
        }
        let mut payload = json!({"messages": messages,
            "temperature": params.get("temperature").and_then(Value::as_f64).unwrap_or(0.7),
            "max_tokens": params.get("max_tokens").and_then(Value::as_u64).unwrap_or(1024),"stream":false});
        if let Some(schema) = schema {
            payload["response_format"] = json!({"type":"json_object","schema":schema});
        }
        if let Some(enabled) = self.thinking(params) {
            payload["chat_template_kwargs"] = json!({"enable_thinking":enabled});
            if !enabled {
                payload["reasoning_effort"] = json!("none");
            }
        }
        payload
    }

    fn apply_interpreter_sampling(
        payload: &mut Value,
        sampling: &crate::interpreter_sampling::InterpreterSampling,
        ollama: bool,
    ) {
        let destination = if ollama {
            payload["options"].as_object_mut().unwrap()
        } else {
            payload.as_object_mut().unwrap()
        };
        destination.extend(sampling.options().as_object().unwrap().clone());
    }

    async fn node_update(&self, action: &str, params: Value) -> Result<Value> {
        if action == "status" {
            let id = match params.get("operation_id") {
                None | Some(Value::Null) => None,
                Some(Value::String(id)) => Some(id.as_str()),
                _ => bail!("repair operation_id must be a UUID string"),
            };
            if let Some(id) = id {
                crate::package_repair::validate_operation_id(id)?;
            }
            let receipts = crate::package_repair::receipt_status(&self.install_dir, "eefn", id);
            let mut report = json!({"schema_version":1,"report_type":"update_status","success":true,
                "current_version":crate::VERSION,"installed_version":null,"bundle_selection":null,
                "restart_required":null,"selection_error":false,"repair_receipts":receipts});
            let selection = (|| -> Result<()> {
                let selected = updater::installed_version(&self.install_dir)?;
                report["installed_version"] = json!(selected);
                report["bundle_selection"] = json!(
                    selected
                        .as_deref()
                        .map(|v| crate::bundle_selection::read(&self.install_dir, v))
                        .transpose()?
                        .flatten()
                );
                report["restart_required"] = json!(updater::restart_required(
                    &self.install_dir,
                    crate::VERSION,
                    "eefn"
                )?);
                Ok(())
            })();
            if selection.is_err() {
                report["success"] = json!(false);
                report["selection_error"] = json!(true);
            }
            return Ok(report);
        }
        if matches!(action, "apply" | "apply_explicit" | "repair_explicit")
            && !self.policy().remote_updates
        {
            bail!("remote updates are not allowed; approve updates in the local node app")
        }
        if matches!(action, "apply_explicit" | "repair_explicit") {
            let request: updater::ExplicitUpdate = serde_json::from_value(params)?;
            request.validate()?;
            let service = self
                .service
                .as_ref()
                .context("explicit update service unavailable")?;
            if request.expected_node_id != service.node_id {
                bail!("explicit update targets a different node")
            }
            let applied = if action == "repair_explicit" {
                crate::package_repair::apply_for(
                    &crate::package_repair::RepairRequest::from(&request),
                    &self.install_dir,
                    crate::VERSION,
                    &std::env::current_exe()?,
                    "eefn",
                    Duration::from_secs(120),
                    || service.require_remote_update_permission(),
                )
                .await?
            } else {
                updater::apply_explicit_for(
                    &request,
                    &self.install_dir,
                    crate::VERSION,
                    Duration::from_secs(120),
                    "eefn",
                    || service.require_remote_update_permission(),
                )
                .await?
            };
            service.record_staged_update(&applied);
            return Ok(
                json!({"schema_version":1,"report_type":if action == "repair_explicit" {"explicit_repair"} else {"explicit_update"},
                "success":true,"node_id":service.node_id,"request_id":request.request_id,
                "applied":applied,"automatic_policy_changed":false}),
            );
        }
        // Dev mode is this PC's own choice (crate::dev_mode); a request can't
        // turn it on, only find it on.
        let dev_mode = self
            .service
            .as_ref()
            .is_some_and(|service| service.dev_mode());
        let manifest = self.update_manifest.as_deref();
        if manifest.is_none() && !dev_mode {
            bail!("no owner-selected update feed configured")
        }
        if params
            .get("manifest_url")
            .is_some_and(|value| value.as_str() != manifest)
        {
            bail!("a remote request cannot replace the owner-selected update feed")
        }
        match action {
            "check" => Ok(serde_json::to_value(
                updater::check_followed(
                    manifest,
                    "eefn",
                    &self.current_version,
                    Duration::from_secs(30),
                    dev_mode,
                )
                .await?,
            )?),
            "apply" => {
                let service = self
                    .service
                    .as_ref()
                    .context("remote update service unavailable")?;
                let applied = updater::apply_followed(
                    manifest,
                    &self.install_dir,
                    Duration::from_secs(120),
                    "eefn",
                    &self.current_version,
                    None,
                    || service.dev_mode(),
                    || service.require_remote_update_permission(),
                )
                .await?;
                service.record_staged_update(&applied);
                Ok(serde_json::to_value(applied)?)
            }
            _ => bail!("unknown node.update action '{action}'"),
        }
    }
}

/// The sandbox's name for a plugin file.
fn plugin_module(path: &Path) -> String {
    use sha2::Digest;
    let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let digest = sha2::Sha256::digest(path.to_string_lossy().as_bytes());
    format!("plugin.p{}", &format!("{digest:x}")[..24])
}

/// The files that hold what only the person at this PC decides: the bypass
/// (crate::bypass), which modules have full access (crate::module_access),
/// what modules may use and do (crate::module_uses, crate::module_commands),
/// private folders (crate::private_folders) and dev mode (crate::dev_mode).
/// The coordinator's own list of what modules may do has the same name, so
/// that name is closed in every folder.
fn is_personal_choice(path: &Path, config: &Path) -> bool {
    // Also `bypass.json::$DATA` and trailing dots, which Windows opens as
    // the same file.
    let named = |path: &Path| {
        path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy().to_ascii_lowercase();
            [
                crate::bypass::FILE,
                crate::module_access::FILE,
                crate::dev_mode::FILE,
                crate::private_folders::FILE,
                crate::media_devices::FILE,
                crate::model_lending::FILE,
                crate::memory_backup::KEY_FILE,
                crate::module_commands::FILE,
                crate::module_uses::FILE,
            ]
            .iter()
            .any(|file| name.starts_with(file))
        })
    };
    let folder = |path: &Path| path.parent().and_then(|parent| parent.canonicalize().ok());
    let here = folder(config);
    let is = |path: &Path| named(path) && here.is_some() && folder(path) == here;
    // An existing file also by its real name and place: a Windows short name
    // (MODULE~1.JSO) or a link to one of them is the same file.
    let list = |path: &Path| {
        path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy().to_ascii_lowercase();
            name.starts_with(crate::module_commands::FILE)
        })
    };
    let closed = |path: &Path| is(path) || list(path);
    closed(path) || path.canonicalize().is_ok_and(|real| closed(&real))
}

fn grant_policy_scope(policy: &NodePolicy, capability: &str, action: &str, section: &str) -> Value {
    let p = json!(policy);
    let full = if capability == "filesystem" {
        format!(
            "filesystem.{}",
            if action == "write" { "write" } else { "read" }
        )
    } else {
        capability.to_owned()
    };
    let scope = match (section, action) {
        ("filesystem", "write") => {
            json!({"enabled":policy.filesystem.write,"roots":policy.filesystem.roots,"max_bytes":policy.filesystem.max_write_bytes})
        }
        ("filesystem", _) => {
            json!({"enabled":policy.filesystem.read,"roots":policy.filesystem.roots,"max_bytes":policy.filesystem.max_read_bytes,"max_entries":policy.filesystem.max_list_entries})
        }
        ("media", _) => p["media"][match capability {
            "audio.capture" => "microphone",
            "audio.play" => "audio_output",
            "tts.speak" => "tts",
            "camera.capture" => "camera",
            "screen.capture" => "screen_capture",
            _ => "input_control",
        }]
        .clone(),
        _ => p[section].clone(),
    };
    json!({"scope":scope,"full_access":policy.unrestricted(&full)})
}
fn normalize_policy(mut policy: NodePolicy) -> Result<NodePolicy> {
    policy.peer_transfers.validate()?;
    let scoped_filesystem = (policy.filesystem.read && !policy.unrestricted("filesystem.read"))
        || (policy.filesystem.write && !policy.unrestricted("filesystem.write"));
    if scoped_filesystem {
        policy.filesystem.roots = policy
            .filesystem
            .roots
            .into_iter()
            .map(|root| {
                let normalized = normalize_path(&root)?;
                normalized.canonicalize().with_context(|| {
                    format!(
                        "filesystem root '{}' must already exist",
                        normalized.display()
                    )
                })
            })
            .collect::<Result<Vec<_>>>()?;
        if policy.filesystem.roots.is_empty() {
            bail!("filesystem permissions require at least one explicit root")
        }
    }
    policy.filesystem.max_read_bytes = policy
        .filesystem
        .max_read_bytes
        .clamp(1_024, 64 * 1024 * 1024);
    policy.filesystem.max_write_bytes = policy
        .filesystem
        .max_write_bytes
        .clamp(1_024, 64 * 1024 * 1024);
    policy.filesystem.max_list_entries = policy.filesystem.max_list_entries.clamp(1, 100_000);
    if policy.process.enabled
        && !policy.unrestricted("process.exec")
        && policy.process.allowed_executables.is_empty()
    {
        bail!("process execution requires a non-empty executable allowlist")
    }
    if policy.process.enabled && !policy.unrestricted("process.exec") {
        for executable in &policy.process.allowed_executables {
            let path = Path::new(executable);
            if !path.is_absolute() || !path.is_file() {
                bail!(
                    "allowed process executable '{}' must be an existing absolute file",
                    path.display()
                )
            }
        }
    }
    policy.process.max_seconds = policy.process.max_seconds.clamp(1, 3_600);
    policy.process.max_output_bytes = policy
        .process
        .max_output_bytes
        .clamp(1_024, 16 * 1024 * 1024);
    if policy.applications.enabled
        && !policy.unrestricted("application.control")
        && policy.applications.allowed.is_empty()
    {
        bail!("application control requires a non-empty application allowlist")
    }
    if policy.applications.enabled && !policy.unrestricted("application.control") {
        for executable in &policy.applications.allowed {
            let path = Path::new(executable);
            if !path.is_absolute() || !path.is_file() {
                bail!(
                    "allowed application '{}' must be an existing absolute file",
                    path.display()
                )
            }
        }
    }
    if policy.http.enabled
        && !policy.unrestricted("http.request")
        && policy.http.allowed_hosts.is_empty()
    {
        bail!("HTTP requests require a non-empty host allowlist")
    }
    policy.http.max_response_bytes = policy
        .http
        .max_response_bytes
        .clamp(1_024, 32 * 1024 * 1024);
    if policy.http.methods.is_empty() {
        policy.http.methods = default_http_methods();
    }
    if policy.stt.enabled
        && (policy.stt.endpoint.trim().is_empty() || policy.stt.model.trim().is_empty())
    {
        bail!("STT requires both an endpoint and an owner-selected model")
    }
    if policy.wake_on_lan.enabled && !policy.unrestricted("network.wol") {
        if policy.wake_on_lan.allowed_macs.is_empty()
            || policy.wake_on_lan.broadcast_addresses.is_empty()
            || policy.wake_on_lan.ports.is_empty()
        {
            bail!("Wake-on-LAN requires MAC, broadcast address, and port allowlists")
        }
        for mac in &policy.wake_on_lan.allowed_macs {
            parse_mac(mac).with_context(|| format!("invalid Wake-on-LAN MAC '{mac}'"))?;
        }
        if policy.wake_on_lan.ports.contains(&0) {
            bail!("Wake-on-LAN port zero is invalid")
        }
    }
    Ok(policy)
}

fn parse_mac(value: &str) -> Result<[u8; 6]> {
    let compact = value.replace([':', '-', '.'], "");
    if compact.len() != 12
        || !compact
            .chars()
            .all(|character| character.is_ascii_hexdigit())
    {
        bail!("MAC address must contain exactly 12 hexadecimal digits")
    }
    let bytes = hex::decode(compact)?;
    Ok(bytes.try_into().expect("validated MAC length"))
}

fn format_mac(mac: [u8; 6]) -> String {
    mac.iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn wol_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut packet = [0_u8; 102];
    packet[..6].fill(0xff);
    for chunk in packet[6..].as_chunks_mut::<6>().0 {
        chunk.copy_from_slice(&mac);
    }
    packet
}

fn is_allowed_program(program: &str, allowlist: &[String]) -> bool {
    allowlist.iter().any(|allowed| {
        allowed.eq_ignore_ascii_case(program)
            || Path::new(allowed)
                .canonicalize()
                .ok()
                .zip(Path::new(program).canonicalize().ok())
                .is_some_and(|(allowed, program)| {
                    allowed
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&program.to_string_lossy())
                })
    })
}

pub(crate) fn validated_arguments(value: &Value) -> Result<Vec<String>> {
    let arguments = value
        .as_array()
        .context("args must be an array of strings")?;
    if arguments.len() > 128 {
        bail!("args exceeds 128 entries")
    }
    let mut total = 0_usize;
    arguments
        .iter()
        .map(|value| {
            let argument = value.as_str().context("args must contain only strings")?;
            total = total.saturating_add(argument.len());
            if argument.len() > 8_192 || total > 65_536 {
                bail!("process arguments exceed the configured safety limit")
            }
            Ok(argument.to_owned())
        })
        .collect()
}

fn path_is_scoped(path: &Path, roots: &[PathBuf]) -> Result<bool> {
    let mut existing = path;
    while !existing.exists() {
        existing = existing.parent().context("path has no existing parent")?;
    }
    let resolved = existing.canonicalize()?;
    Ok(roots.iter().any(|root| resolved.starts_with(root)))
}

fn host_is_allowed(host: &str, allowlist: &[String]) -> bool {
    allowlist.iter().any(|allowed| {
        let allowed = allowed.trim().to_ascii_lowercase();
        let host = host.to_ascii_lowercase();
        allowed == host
            || allowed
                .strip_prefix("*.")
                .is_some_and(|suffix| host.ends_with(&format!(".{suffix}")))
    })
}

/// The client for one granted request, and whether it may reach this PC.
async fn restricted_http_client(
    url: &reqwest::Url,
    allow_private: bool,
) -> Result<(reqwest::Client, bool)> {
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    let host = url.host_str().context("URL has no host")?;
    let port = url.port_or_known_default().context("URL has no port")?;
    // URLs spell IPv6 addresses in brackets; the resolver does not take them.
    let name = host.trim_matches(['[', ']']);
    if allow_private {
        let found: Vec<_> = tokio::net::lookup_host((name, port))
            .await
            .map(Iterator::collect)
            .unwrap_or_default();
        // A name only a proxy can resolve is still sent, marked as local.
        if found.is_empty() {
            return Ok((client.build()?, true));
        }
        // Pinned, so a second lookup cannot answer differently. All of them,
        // since `localhost` may name ::1 first for a server on 127.0.0.1.
        let this_pc = found.iter().any(|address| {
            let ip = address.ip().to_canonical();
            ip.is_loopback() || ip.is_unspecified()
        });
        return Ok((client.resolve_to_addrs(host, &found).build()?, this_pc));
    }
    let found: Vec<_> = tokio::net::lookup_host((name, port)).await?.collect();
    if found.is_empty() {
        bail!("HTTP target did not resolve")
    }
    if found.iter().any(|address| is_non_public(address.ip())) {
        bail!("HTTP target resolves to a private or non-routable address")
    }
    Ok((client.resolve_to_addrs(host, &found).build()?, false))
}

fn is_non_public(address: IpAddr) -> bool {
    // An IPv4 address written as IPv6 is judged as the IPv4 address it is.
    match address.to_canonical() {
        IpAddr::V4(address) => {
            let [first, second, third, _] = address.octets();
            address.is_private()
                || address.is_loopback()
                || address.is_link_local()
                || address.is_unspecified()
                || address.is_multicast()
                || address == Ipv4Addr::BROADCAST
                || (first == 100 && (64..=127).contains(&second))
                || first == 0
                || first >= 240
                || (first == 198 && (18..=19).contains(&second))
                || (first == 192 && second == 0 && third == 0)
        }
        IpAddr::V6(address) => {
            // NAT64 and 6to4 addresses carry an IPv4 address inside.
            let [a, b, c, d, e, f, g, h] = address.segments();
            let inside = match (a, b) {
                (0x64, 0xff9b) if [c, d, e, f] == [0; 4] => Some((g, h)),
                (0x2002, _) => Some((b, c)),
                (0, 0) if [c, d, e, f] == [0; 4] => Some((g, h)),
                _ => None,
            };
            if let Some((high, low)) = inside {
                let [w, x] = high.to_be_bytes();
                let [y, z] = low.to_be_bytes();
                return is_non_public(Ipv4Addr::new(w, x, y, z).into());
            }
            address.is_loopback()
                || address.is_unspecified()
                || address.is_unique_local()
                || address.is_unicast_link_local()
                || address.is_multicast()
                || address == Ipv6Addr::LOCALHOST
        }
    }
}

async fn read_limited<R>(reader: R, limit: usize) -> Result<(Vec<u8>, bool)>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut bytes = Vec::with_capacity(limit.min(64 * 1024));
    reader
        .take(u64::try_from(limit)? + 1)
        .read_to_end(&mut bytes)
        .await?;
    let truncated = bytes.len() > limit;
    bytes.truncate(limit);
    Ok((bytes, truncated))
}

async fn read_bounded_file(path: &Path, limit: usize) -> Result<Vec<u8>> {
    if tokio::fs::metadata(path).await?.len() > u64::try_from(limit)? {
        bail!("file exceeds the configured byte limit")
    }
    Ok(tokio::fs::read(path).await?)
}

async fn collect_response(response: reqwest::Response, limit: usize) -> Result<(Vec<u8>, bool)> {
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::with_capacity(limit.min(64 * 1024));
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        let remaining = limit.saturating_sub(bytes.len());
        if chunk.len() > remaining {
            bytes.extend_from_slice(&chunk[..remaining]);
            return Ok((bytes, true));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((bytes, false))
}

fn ensure_data_url(image: &str) -> String {
    if image.starts_with("data:image")
        || image.starts_with("http://")
        || image.starts_with("https://")
        || image.starts_with("file://")
    {
        image.into()
    } else {
        format!("data:image/jpeg;base64,{image}")
    }
}

fn normalize_path(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str())
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    bail!("path escapes filesystem root")
                }
            }
        }
    }
    Ok(normalized)
}

#[cfg(test)]
#[path = "camera_ownership_tests.rs"]
mod camera_ownership_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn personal_choices_are_found_by_their_real_name_and_place() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("node.json");
        std::fs::write(&config, b"{}").unwrap();
        let mode = crate::dev_mode::path(&config);
        assert!(super::is_personal_choice(&mode, &config));
        assert!(super::is_personal_choice(
            &dir.path().join("BYPASS.JSON"),
            &config
        ));
        let elsewhere = tempfile::tempdir().unwrap();
        assert!(!super::is_personal_choice(
            &elsewhere.path().join(crate::dev_mode::FILE),
            &config
        ));
        let other = dir.path().join("other.json");
        assert!(!super::is_personal_choice(&other, &config));
        // Another name for an existing one is the same file.
        std::fs::write(&mode, b"{}").unwrap();
        #[cfg(unix)]
        {
            let link = elsewhere.path().join("link.json");
            std::os::unix::fs::symlink(&mode, &link).unwrap();
            assert!(super::is_personal_choice(&link, &config));
            let parent = elsewhere.path().join("here");
            std::os::unix::fs::symlink(dir.path(), &parent).unwrap();
            assert!(super::is_personal_choice(
                &parent.join(crate::dev_mode::FILE),
                &config
            ));
        }
    }

    use super::*;

    #[tokio::test]
    async fn resource_bindings_are_owner_selected_and_never_grant_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.txt");
        std::fs::write(&path, "owner binding").unwrap();
        let metadata:crate::context::NodeMetadata=serde_json::from_value(json!({"resources":[{"id":"file","capability":"filesystem","parameters":{"path":path}},{"id":"disabled","capability":"filesystem","available":false}]})).unwrap();
        let engine = NodeEngine::new(true, vec![dir.path().into()], dir.path().into())
            .unwrap()
            .with_resources("owner".into(), metadata.clone())
            .unwrap();
        let result = engine
            .execute(
                "filesystem",
                "read",
                json!({"resource_id":"owner::file","path":"wrong"}),
            )
            .await
            .unwrap();
        assert_eq!(result["content"], "owner binding");
        for id in ["other::file", "owner::disabled", "owner::missing"] {
            assert!(
                engine
                    .execute("filesystem", "read", json!({"resource_id":id}))
                    .await
                    .is_err()
            );
        }
        assert!(
            engine
                .execute("system.info", "run", json!({"resource_id":"owner::file"}))
                .await
                .is_err()
        );
        let denied = NodeEngine::new(false, vec![dir.path().into()], dir.path().into())
            .unwrap()
            .with_policy(NodePolicy::default())
            .unwrap()
            .with_resources("owner".into(), metadata)
            .unwrap();
        assert!(
            denied
                .execute("filesystem", "read", json!({"resource_id":"owner::file"}))
                .await
                .is_err()
        );
    }

    #[test]
    fn feature_grants_are_explicit_and_legacy_policies_do_not_widen() {
        let legacy: NodePolicy = serde_json::from_value(
            json!({"http":{"enabled":true,"allowed_hosts":["example.com"]}}),
        )
        .unwrap();
        assert!(!legacy.unrestricted("http.request"));
        assert!(!legacy.remote_updates);
        assert!(legacy.validate().is_ok());
        let broad: NodePolicy = serde_json::from_value(json!({
            "full_access":["filesystem.read","filesystem.write","process.exec","application.control","http.request","network.wol"],
            "filesystem":{"read":true,"write":true},"process":{"enabled":true},
            "applications":{"enabled":true},"http":{"enabled":true},"wake_on_lan":{"enabled":true}
        })).unwrap();
        assert!(broad.validate().is_ok());
    }

    #[tokio::test]
    async fn full_file_read_never_grants_write_or_bypasses_disabled_switch() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("fixture.txt");
        std::fs::write(&path, "fixture").unwrap();
        let mut policy = NodePolicy::default();
        policy.filesystem.roots = vec![dir.path().into()];
        policy.filesystem.read = true;
        policy.filesystem.write = true;
        policy.full_access = vec!["filesystem.read".into()];
        let engine = NodeEngine::new(false, vec![], dir.path().into())
            .unwrap()
            .with_policy(policy.clone())
            .unwrap();
        assert_eq!(
            engine
                .filesystem("read", json!({"path":path}))
                .await
                .unwrap()["content"],
            "fixture"
        );
        assert!(
            engine
                .filesystem("write", json!({"path":path,"content":"changed"}))
                .await
                .is_err()
        );
        policy.filesystem.read = false;
        let engine = NodeEngine::new(false, vec![], dir.path().into())
            .unwrap()
            .with_policy(policy)
            .unwrap();
        assert!(
            engine
                .filesystem("read", json!({"path":path}))
                .await
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), "fixture");
    }

    #[tokio::test]
    async fn bypass_opens_every_feature_until_the_moment_it_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let path = home.join("node.json");
        let service = crate::NodeService::new(path.clone(), "fixture-node".into());
        let engine = NodeEngine::new(false, vec![], home.clone())
            .unwrap()
            .with_policy(NodePolicy::default())
            .unwrap()
            .with_service(service.clone());
        let write = |name: &str| {
            let file = json!({"path":home.join(name),"content":"x"});
            engine.execute("filesystem", "write", file)
        };
        let offered = |capability: &str| engine.capabilities().iter().any(|c| c == capability);
        assert!(write("a.txt").await.is_err());
        assert!(!offered("process.exec"));
        service.set_bypass(true).unwrap();
        write("a.txt").await.unwrap();
        assert!(offered("process.exec") && offered("http.request"));
        assert!(engine.media_allowed("camera.capture"));
        engine.input_control_gate().await.unwrap();
        // What the owner saved is still what the settings show.
        assert!(!engine.applied_permissions().filesystem.write);
        service.set_bypass(false).unwrap();
        assert!(write("a.txt").await.is_err());
        assert!(!offered("process.exec"));
        assert!(!engine.media_allowed("camera.capture"));
        let refused = engine.input_control_gate().await.unwrap_err();
        let refused = refused
            .downcast_ref::<crate::disruptive::InputRefused>()
            .unwrap();
        assert_eq!(refused.code(), "input_control_asked_nothing_done");
        // A granted write to every folder cannot turn it on.
        let mut open = NodePolicy::default();
        open.filesystem.write = true;
        open.full_access = vec!["filesystem.write".into()];
        let engine = NodeEngine::new(false, vec![], home.clone())
            .unwrap()
            .with_policy(open)
            .unwrap()
            .with_service(service);
        for name in [
            "bypass.json",
            "BYPASS.json",
            "bypass.json::$DATA",
            "module-access.json",
            "module-commands.json",
            "module-uses.json",
            "private-folders.json",
            "media-devices.json",
            "model-lending.json",
            "elsewhere/module-commands.json",
        ] {
            let file = json!({"path":home.join(name),"content":"x"});
            assert!(engine.execute("filesystem", "write", file).await.is_err());
        }
        assert!(!home.join("bypass.json").exists());
    }

    #[tokio::test]
    async fn private_folders_stay_closed_with_every_file_open() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let config = home.join("node.json");
        std::fs::create_dir(home.join("diary")).unwrap();
        std::fs::write(home.join("diary/today.txt"), "mine").unwrap();
        std::fs::write(home.join("open.txt"), "x").unwrap();
        let service = crate::NodeService::new(config.clone(), "fixture-node".into());
        let engine = NodeEngine::new(false, vec![], home.clone())
            .unwrap()
            .with_policy(NodePolicy::default())
            .unwrap()
            .with_service(service.clone());
        service.set_bypass(true).unwrap();
        let ask = |action: &'static str, name: &str| {
            engine.execute(
                "filesystem",
                action,
                json!({"path":home.join(name),"content":"x"}),
            )
        };
        assert_eq!(
            ask("read", "diary/today.txt").await.unwrap()["content"],
            "mine"
        );
        let folder = home.join("diary");
        let private = crate::private_folders::Action::Add {
            folder: folder.clone(),
        };
        crate::private_folders::change(&config, &private, 1).unwrap();
        for (action, name) in [
            ("read", "diary/today.txt"),
            ("read", "open/../diary/today.txt"),
            ("list", "diary"),
            ("write", "diary/new.txt"),
            ("mkdir", "diary/new"),
        ] {
            let refused = ask(action, name).await.unwrap_err();
            assert!(refused.to_string().contains(crate::private_folders::NO));
            let known = refused.downcast_ref::<crate::private_folders::Refused>();
            assert!(known.is_some(), "a job's report can say why");
        }
        let seen = ask("list", ".").await.unwrap()["entries"].to_string();
        assert!(
            seen.contains("open.txt") && !seen.contains("diary"),
            "{seen}"
        );
        // The newest first, and how many of them.
        let now = std::time::SystemTime::now();
        for (name, days) in [("old.txt", 9), ("new.txt", 0), ("older.txt", 20)] {
            let file = std::fs::File::create(home.join(name)).unwrap();
            let at = now + Duration::from_secs(60) - Duration::from_secs(days * 86_400);
            file.set_modified(at).unwrap();
        }
        let newest = |count: Value| {
            let params = json!({"path": home, "newest": count});
            engine.execute("filesystem", "list", params)
        };
        let seen = newest(json!(1)).await.unwrap();
        assert!(seen["entries"][0].as_str().unwrap().ends_with("new.txt"));
        assert!(seen["modified_ms"][0].as_u64().unwrap() > 1_600_000_000_000);
        assert_eq!(seen["entries"].as_array().unwrap().len(), 1);
        assert_eq!(seen["truncated"], true);
        let seen = newest(json!(100)).await.unwrap();
        assert_eq!(seen["truncated"], false);
        assert!(!seen["entries"].to_string().contains("diary"));
        assert!(newest(json!(0)).await.is_err() && newest(json!("all")).await.is_err());
        let public = crate::private_folders::Action::Remove { folder };
        crate::private_folders::change(&config, &public, 2).unwrap();
        ask("read", "diary/today.txt").await.unwrap();
        // A list that cannot be read closes every file.
        std::fs::write(home.join(crate::private_folders::FILE), "{").unwrap();
        assert!(ask("read", "open.txt").await.is_err());
    }

    #[tokio::test]
    async fn explicit_update_checks_applied_and_current_grant_and_exact_target() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.json");
        let service = crate::NodeService::new(path.clone(), "fixture-node".into());
        let engine = NodeEngine::new(false, vec![], dir.path().into())
            .unwrap()
            .with_service(service);
        let mut request = json!({"schema_version":1,"expected_node_id":"fixture-node",
            "request_id":uuid::Uuid::new_v4().to_string(),"version":"99.0.0-alpha.1",
            "url":"https://example.invalid/never-downloaded","sha256":"a".repeat(64),
            "size_bytes":100,"allow_prerelease":true});
        assert!(
            engine
                .node_update("apply_explicit", request.clone())
                .await
                .unwrap_err()
                .to_string()
                .contains("not allowed")
        );
        engine.change_policy(|policy| policy.remote_updates = true);
        request["expected_node_id"] = json!("another-node");
        assert!(
            engine
                .node_update("apply_explicit", request.clone())
                .await
                .unwrap_err()
                .to_string()
                .contains("different node")
        );
        request["expected_node_id"] = json!("fixture-node");
        // Applied grant is still true, but the owner has revoked it on disk.
        std::fs::write(&path, br#"{"permissions":{"remote_updates":false}}"#).unwrap();
        assert!(
            engine
                .node_update("apply_explicit", request.clone())
                .await
                .unwrap_err()
                .to_string()
                .contains("not allowed")
        );
        std::fs::write(&path, "broken configuration").unwrap();
        assert!(engine.node_update("apply_explicit", request).await.is_err());
        assert!(!dir.path().join("versions").exists());
        std::fs::write(dir.path().join("current.txt"), "99.0.0-alpha.1\n").unwrap();
        let status = engine.node_update("status", json!({})).await.unwrap();
        assert_eq!(status["installed_version"], "99.0.0-alpha.1");
        assert_eq!(status["restart_required"], true);
        std::fs::write(dir.path().join("current.txt"), "../invalid").unwrap();
        let damaged = engine.node_update("status", json!({})).await.unwrap();
        assert_eq!(damaged["success"], false);
        assert_eq!(damaged["selection_error"], true);
        assert_eq!(damaged["restart_required"], Value::Null);
        assert_eq!(damaged["repair_receipts"]["available"], true);
        assert!(
            engine
                .node_update("status", json!({"operation_id":17}))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn explicit_repair_checks_applied_current_grants_and_exact_target_before_io() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.json");
        let service = crate::NodeService::new(path.clone(), "fixture-node".into());
        let engine = NodeEngine::new(false, vec![], dir.path().into())
            .unwrap()
            .with_service(service);
        let mut request = json!({"schema_version":1,"expected_node_id":"fixture-node",
            "request_id":uuid::Uuid::new_v4().to_string(),"version":crate::VERSION,
            "url":"https://example.invalid/never-downloaded","sha256":"a".repeat(64),
            "size_bytes":100,"allow_prerelease":true});
        assert!(
            engine
                .node_update("repair_explicit", request.clone())
                .await
                .unwrap_err()
                .to_string()
                .contains("not allowed")
        );
        engine.change_policy(|policy| policy.remote_updates = true);
        request["expected_node_id"] = json!("other-node");
        assert!(
            engine
                .node_update("repair_explicit", request.clone())
                .await
                .unwrap_err()
                .to_string()
                .contains("different node")
        );
        request["expected_node_id"] = json!("fixture-node");
        std::fs::write(&path, br#"{"permissions":{"remote_updates":false}}"#).unwrap();
        assert!(
            engine
                .node_update("repair_explicit", request.clone())
                .await
                .unwrap_err()
                .to_string()
                .contains("not allowed")
        );
        std::fs::write(&path, "broken configuration").unwrap();
        assert!(
            engine
                .node_update("repair_explicit", request)
                .await
                .is_err()
        );
        assert!(!dir.path().join("versions").exists());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "broken configuration"
        );
    }

    #[tokio::test]
    async fn feed_apply_requires_current_saved_permission_and_service_before_io() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = NodeEngine::new(false, vec![], dir.path().into())
            .unwrap()
            .with_update_manifest(Some(
                dir.path().join("absent-feed.json").to_str().unwrap().into(),
            ));
        engine.change_policy(|policy| policy.remote_updates = true);
        let error = engine.node_update("apply", json!({})).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("remote update service unavailable"),
            "{error:#}"
        );
        let path = dir.path().join("node.json");
        let service = crate::NodeService::new(path.clone(), "feed-fixture".into());
        engine = engine.with_service(service);
        for config in [
            br#"{"permissions":{"remote_updates":false}}"#.as_slice(),
            b"{}".as_slice(),
        ] {
            std::fs::write(&path, config).unwrap();
            let error = engine.node_update("apply", json!({})).await.unwrap_err();
            assert!(error.to_string().contains("not allowed"), "{error:#}");
            assert_eq!(std::fs::read(&path).unwrap(), config);
        }
        std::fs::write(&path, b"damaged configuration").unwrap();
        assert!(engine.node_update("apply", json!({})).await.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"damaged configuration");
        assert!(!dir.path().join(".update.lock").exists());
        assert!(!dir.path().join("versions").exists());
    }

    #[tokio::test]
    async fn remote_update_requires_grant_and_cannot_choose_feed() {
        let dir = tempfile::tempdir().unwrap();
        let engine = NodeEngine::new(false, vec![], dir.path().into())
            .unwrap()
            .with_update_manifest(Some("https://example.invalid/owner-feed.json".into()));
        assert!(
            engine
                .node_update("apply", json!({}))
                .await
                .unwrap_err()
                .to_string()
                .contains("not allowed")
        );
        engine.change_policy(|policy| policy.remote_updates = true);
        assert!(
            engine
                .node_update(
                    "apply",
                    json!({"manifest_url":"https://example.invalid/other.json"})
                )
                .await
                .unwrap_err()
                .to_string()
                .contains("cannot replace")
        );
    }

    #[tokio::test]
    async fn filesystem_is_permission_gated_and_rooted() {
        let dir = tempfile::tempdir().unwrap();
        let denied = NodeEngine::new(false, vec![dir.path().into()], dir.path().into()).unwrap();
        assert!(
            denied
                .execute(
                    "filesystem",
                    "write",
                    json!({"path": dir.path().join("x"), "content": "a"})
                )
                .await
                .is_err()
        );
        let allowed = NodeEngine::new(true, vec![dir.path().into()], dir.path().into()).unwrap();
        allowed
            .execute(
                "filesystem",
                "write",
                json!({"path": dir.path().join("x"), "content": "a"}),
            )
            .await
            .unwrap();
        let read = allowed
            .execute("filesystem", "read", json!({"path": dir.path().join("x")}))
            .await
            .unwrap();
        assert_eq!(read["content"], "a");
        assert!(
            allowed
                .execute(
                    "filesystem",
                    "read",
                    json!({"path": dir.path().join("../outside")})
                )
                .await
                .is_err()
        );
        assert!(!allowed.capabilities().contains(&"llm.infer".to_owned()));
        assert!(!allowed.capabilities().contains(&"vlm.analyze".to_owned()));
    }

    #[tokio::test]
    async fn explicit_model_backend_cannot_silently_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let engine = NodeEngine::new(false, vec![], dir.path().into()).unwrap();
        for backend in [json!("future"), json!(null), json!(1)] {
            let error = engine
                .infer("llm.infer", json!({"model":"m","backend":backend}))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("backend must be"));
        }
        let error = engine
            .infer("llm.infer", json!({"model":"m","backend":"llamacpp"}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("requested llama.cpp backend"));
    }

    #[tokio::test]
    async fn model_capability_restrictions_are_enforced_without_calling_backend() {
        let dir = tempfile::tempdir().unwrap();
        let selected:crate::SelectedModel=serde_json::from_value(json!({"model_id":"m","modality":"vlm","selection":{"capabilities":["llm.infer"],"roles":["request_interpreter"]}})).unwrap();
        let engine = NodeEngine::new(false, vec![], dir.path().into())
            .unwrap()
            .with_ollama("http://127.0.0.1:1".into(), [selected])
            .unwrap();
        assert!(engine.capabilities().contains(&"llm.infer".to_owned()));
        assert!(!engine.capabilities().contains(&"vlm.analyze".to_owned()));
        let error = engine
            .infer("vlm.analyze", json!({"model":"m","backend":"ollama"}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not enabled"));
    }

    #[test]
    fn ollama_residency_is_applied_owner_preference_not_request_override() {
        let directory = tempfile::tempdir().unwrap();
        for seconds in [None, Some(-1), Some(0), Some(120), Some(86400)] {
            let policy = crate::model_lifecycle_policy::ModelLifecyclePolicy {
                ollama_keep_alive_seconds: seconds,
                ..Default::default()
            };
            let engine = NodeEngine::new(false, vec![], directory.path().into())
                .unwrap()
                .with_ollama_residency(&policy)
                .unwrap();
            let schema = json!({"type":"object"});
            let payload = engine.ollama_payload(&json!({"model":"selected","prompt":"owner approved prompt",
                "images":["synthetic"],"keep_alive":999999,"ollama_keep_alive_seconds":999999,"max_tokens":16}),Some(schema.clone())).unwrap();
            assert_eq!(
                payload.get("keep_alive"),
                seconds.map(|v| json!(v)).as_ref()
            );
            assert_eq!(payload["model"], "selected");
            assert_eq!(payload["messages"][0]["content"], "owner approved prompt");
            assert_eq!(payload["messages"][0]["images"], json!(["synthetic"]));
            assert_eq!(payload["format"], schema);
            assert_eq!(payload["options"]["num_predict"], 16);
            assert_eq!(payload["stream"], false);
        }
    }
    #[test]
    fn a_request_chooses_thinking_only_where_the_owner_left_it_open() {
        use crate::model_lifecycle_policy::{ModelLifecyclePolicy, ThinkingMode};
        let directory = tempfile::tempdir().unwrap();
        for (mode, asked, expected) in [
            (ThinkingMode::Inherit, json!(null), None),
            (ThinkingMode::Inherit, json!("yes"), None),
            (ThinkingMode::Inherit, json!(false), Some(false)),
            (ThinkingMode::Inherit, json!(true), Some(true)),
            (ThinkingMode::Disabled, json!(true), Some(false)),
            (ThinkingMode::Enabled, json!(false), Some(true)),
        ] {
            let engine = NodeEngine::new(false, vec![], directory.path().into())
                .unwrap()
                .with_model_request_preferences(&ModelLifecyclePolicy {
                    thinking_mode: mode,
                    ..Default::default()
                })
                .unwrap();
            let params = json!({"model":"selected","prompt":"hello","thinking":asked});
            assert_eq!(
                engine.ollama_payload(&params, None).unwrap()["think"],
                json!(expected)
            );
            let llama = engine.llamacpp_payload(&params, None);
            assert_eq!(
                llama["chat_template_kwargs"]["enable_thinking"],
                json!(expected)
            );
            assert_eq!(
                llama.get("reasoning_effort").is_some(),
                expected == Some(false)
            );
        }
    }
    #[test]
    fn ollama_context_is_only_applied_owner_preference_and_not_a_llamacpp_option() {
        let directory = tempfile::tempdir().unwrap();
        for tokens in [None, Some(512), Some(4096), Some(1_048_576)] {
            let policy = crate::model_lifecycle_policy::ModelLifecyclePolicy {
                ollama_context_tokens: tokens,
                ..Default::default()
            };
            let engine = NodeEngine::new(false, vec![], directory.path().into())
                .unwrap()
                .with_model_request_preferences(&policy)
                .unwrap();
            let params = json!({"model":"selected","prompt":"unchanged","max_tokens":24,"num_ctx":999999,
                "ollama_context_tokens":999999,"options":{"num_ctx":999999}});
            let payload = engine.ollama_payload(&params, None).unwrap();
            assert_eq!(
                payload["options"].get("num_ctx"),
                tokens.map(|value| json!(value)).as_ref()
            );
            assert_eq!(payload["options"]["num_predict"], 24);
            assert_eq!(payload["messages"][0]["content"], "unchanged");
            let llama = engine.llamacpp_payload(&params, None);
            assert!(llama.get("num_ctx").is_none());
            assert!(llama.get("ollama_context_tokens").is_none());
            assert_eq!(engine.applied_ollama_context_tokens(), tokens);
        }
    }

    #[test]
    fn interpreter_sampling_payloads_preserve_default_and_request_bounds() {
        use crate::interpreter_sampling::InterpreterSampling;
        let directory = tempfile::tempdir().unwrap();
        let engine = NodeEngine::new(false, vec![], directory.path().into()).unwrap();
        let params = json!({"model":"selected","prompt":"unchanged request","max_tokens":512,"temperature":0});
        let schema = json!({"type":"object"});
        for ollama in [false, true] {
            let old = if ollama {
                engine
                    .ollama_payload(&params, Some(schema.clone()))
                    .unwrap()
            } else {
                engine.llamacpp_payload(&params, Some(schema.clone()))
            };
            let mut default = old.clone();
            NodeEngine::apply_interpreter_sampling(
                &mut default,
                &InterpreterSampling::default(),
                ollama,
            );
            assert_eq!(default, old, "Legacy deterministic payload is unchanged");
            let chosen = InterpreterSampling {
                temperature_milli: 1000,
                top_p_milli: Some(1000),
                top_k: Some(20),
                min_p_milli: Some(0),
                presence_penalty_milli: Some(2000),
                repeat_penalty_milli: Some(1000),
                seed: Some(42),
            };
            chosen.validate().unwrap();
            let mut payload = old.clone();
            NodeEngine::apply_interpreter_sampling(&mut payload, &chosen, ollama);
            let options = if ollama {
                &payload["options"]
            } else {
                &payload
            };
            for (key, value) in chosen.options().as_object().unwrap() {
                assert_eq!(&options[key], value);
            }
            assert_eq!(payload["messages"], old["messages"]);
            if ollama {
                assert_eq!(payload["options"]["num_predict"], 512);
                assert_eq!(payload["format"], schema);
            } else {
                assert_eq!(payload["max_tokens"], 512);
                assert_eq!(payload["response_format"], old["response_format"]);
            }
            assert_eq!(payload["stream"], false);
        }
    }
    #[tokio::test]
    async fn applied_sampling_reaches_interpreter_but_not_ordinary_inference() {
        use crate::interpreter_sampling::InterpreterSampling;
        let (send, mut receive) = tokio::sync::mpsc::channel(1);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app=axum::Router::new().route("/api/chat",axum::routing::post(move |axum::Json(body):axum::Json<Value>| {
            let send=send.clone();async move {send.send(body).await.unwrap();
                axum::Json(json!({"message":{"content":"synthetic completion"},"done":true,"done_reason":"stop"}))}
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let directory = tempfile::tempdir().unwrap();
        let selected: crate::SelectedModel =
            serde_json::from_value(json!({"model_id":"selected","modality":"text",
            "selection":{"roles":["request_interpreter"]}}))
            .unwrap();
        let sampling = InterpreterSampling {
            temperature_milli: 1000,
            top_p_milli: Some(1000),
            top_k: Some(20),
            min_p_milli: Some(0),
            presence_penalty_milli: Some(2000),
            repeat_penalty_milli: Some(1000),
            seed: Some(42),
        };
        let policy = crate::model_lifecycle_policy::ModelLifecyclePolicy {
            interpreter_sampling: sampling.clone(),
            ..Default::default()
        };
        let engine = NodeEngine::new(false, vec![], directory.path().into())
            .unwrap()
            .with_model_request_preferences(&policy)
            .unwrap()
            .with_ollama(format!("http://{address}"), [selected])
            .unwrap();
        let messages =
            crate::interpretation::messages("Check this node.", &["system.info".into()]).unwrap();
        let schema = json!({"type":"object"});
        engine
            .selected_interpreter_response(
                messages.clone(),
                512,
                Some(schema.clone()),
                crate::inference_budget::InferenceBudget::new(None).unwrap(),
            )
            .await
            .unwrap();
        let actual = receive.recv().await.unwrap();
        assert_eq!(actual["messages"], messages);
        assert_eq!(actual["format"], schema);
        assert_eq!(actual["options"]["num_predict"], 512);
        for (key, value) in sampling.options().as_object().unwrap() {
            assert_eq!(&actual["options"][key], value);
        }
        engine.infer("llm.infer",json!({"model":"selected","backend":"ollama","prompt":"ordinary reviewed input",
            "temperature":0.25,"max_tokens":16,"interpreter_sampling":{"temperature_milli":0},"top_k":999,"seed":999})).await.unwrap();
        let ordinary = receive.recv().await.unwrap();
        assert_eq!(
            ordinary["options"],
            json!({"temperature":0.25,"num_predict":16})
        );
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
    }
    #[test]
    fn what_a_model_is_shown_goes_with_the_newest_question_only() {
        let dir = tempfile::tempdir().unwrap();
        let engine = NodeEngine::new(false, vec![], dir.path().into()).unwrap();
        let said = json!([{"role":"system","content":"s"},{"role":"user","content":"one"},
            {"role":"assistant","content":"two"},{"role":"user","content":"three"}]);
        let sent = |params: Value| engine.llamacpp_payload(&params, None)["messages"].clone();
        assert_eq!(sent(json!({"messages": said})), said);
        let heard = sent(json!({"messages": said, "sounds": ["d2F2"]}));
        let seen = sent(json!({"messages": said, "images": ["aW1n"]}));
        for messages in [&heard, &seen] {
            assert_eq!(messages[1]["content"], "one");
            assert_eq!(messages[3]["content"][0]["text"], "three");
        }
        let sound = &heard[3]["content"][1];
        assert_eq!(sound["type"], "input_audio");
        assert_eq!(
            sound["input_audio"],
            json!({"data": "d2F2", "format": "wav"})
        );
        assert_eq!(seen[3]["content"][1]["type"], "image_url");
    }

    #[test]
    fn thinking_hints_come_only_from_applied_owner_policy_for_both_backends() {
        use crate::model_lifecycle_policy::{ModelLifecyclePolicy, ThinkingMode};
        let directory = tempfile::tempdir().unwrap();
        let schema = json!({"type":"object","properties":{"answer":{"type":"string"}}});
        for mode in [
            ThinkingMode::Inherit,
            ThinkingMode::Disabled,
            ThinkingMode::Enabled,
        ] {
            let policy = ModelLifecyclePolicy {
                thinking_mode: mode,
                ..Default::default()
            };
            let engine = NodeEngine::new(false, vec![], directory.path().into())
                .unwrap()
                .with_model_request_preferences(&policy)
                .unwrap();
            let hostile = json!({"model":"arbitrary-model-not-matched-by-name","messages":[
                {"role":"system","content":"unchanged system"},{"role":"user","content":"unchanged input"}],
                "temperature":0,"max_tokens":24,"thinking_mode":"enabled","think":true,
                "chat_template_kwargs":{"enable_thinking":true},"reasoning_effort":"high","reasoning_format":"none"});
            for output_schema in [None, Some(schema.clone())] {
                let ollama = engine
                    .ollama_payload(&hostile, output_schema.clone())
                    .unwrap();
                let llama = engine.llamacpp_payload(&hostile, output_schema.clone());
                assert_eq!(ollama.get("think"), mode.hint().map(|v| json!(v)).as_ref());
                assert_eq!(
                    llama.get("chat_template_kwargs"),
                    mode.hint().map(|v| json!({"enable_thinking":v})).as_ref()
                );
                assert_eq!(
                    llama.get("reasoning_effort"),
                    (mode == ThinkingMode::Disabled)
                        .then(|| json!("none"))
                        .as_ref()
                );
                assert!(llama.get("reasoning_format").is_none());
                assert_eq!(ollama["messages"], hostile["messages"]);
                assert_eq!(llama["messages"], hostile["messages"]);
                assert_eq!(ollama["options"]["num_predict"], 24);
                assert_eq!(llama["max_tokens"], 24);
                assert_eq!(ollama.get("format"), output_schema.as_ref());
                assert_eq!(
                    llama.get("response_format"),
                    output_schema
                        .map(|s| json!({"type":"json_object","schema":s}))
                        .as_ref()
                );
                assert_eq!(engine.applied_thinking_mode(), mode);
            }
        }
    }
    #[tokio::test]
    async fn ollama_thinking_hint_reaches_backend_and_reasoning_is_not_final_content() {
        use crate::model_lifecycle_policy::{ModelLifecyclePolicy, ThinkingMode};
        let (send, mut receive) = tokio::sync::mpsc::channel(1);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = axum::Router::new().route(
            "/api/chat",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let send = send.clone();
                async move {
                    send.send(body).await.unwrap();
                    axum::Json(
                        json!({"message":{"content":"final answer","thinking":"private reasoning"},
                        "done":true,"done_reason":"stop"}),
                    )
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let directory = tempfile::tempdir().unwrap();
        for mode in [
            ThinkingMode::Inherit,
            ThinkingMode::Disabled,
            ThinkingMode::Enabled,
        ] {
            let selected: crate::SelectedModel =
                serde_json::from_value(json!({"model_id":"selected","modality":"text"})).unwrap();
            let policy = ModelLifecyclePolicy {
                thinking_mode: mode,
                ..Default::default()
            };
            let engine = NodeEngine::new(false, vec![], directory.path().into())
                .unwrap()
                .with_model_request_preferences(&policy)
                .unwrap()
                .with_ollama(format!("http://{address}"), [selected])
                .unwrap();
            let reply = engine
                .infer(
                    "llm.infer",
                    json!({"backend":"ollama","model":"selected",
                "prompt":"public request","max_tokens":24,"think":true,"thinking_mode":"enabled"}),
                )
                .await
                .unwrap();
            let received = receive.recv().await.unwrap();
            assert_eq!(
                received.get("think"),
                mode.hint().map(|v| json!(v)).as_ref()
            );
            assert_eq!(received["options"]["num_predict"], 24);
            assert_eq!(reply["content"], "final answer");
            assert_eq!(reply["completion_complete"], true);
            assert!(!reply.to_string().contains("private reasoning"));
        }
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
    }
    #[test]
    fn invalid_ollama_owner_preference_never_creates_an_applied_engine() {
        let directory = tempfile::tempdir().unwrap();
        for seconds in [-2, 86401, i64::MIN, i64::MAX] {
            let policy = crate::model_lifecycle_policy::ModelLifecyclePolicy {
                ollama_keep_alive_seconds: Some(seconds),
                ..Default::default()
            };
            assert!(
                NodeEngine::new(false, vec![], directory.path().into())
                    .unwrap()
                    .with_ollama_residency(&policy)
                    .is_err()
            );
        }
    }

    #[test]
    fn privileged_capabilities_are_default_deny() {
        let dir = tempfile::tempdir().unwrap();
        let engine = NodeEngine::new(false, vec![], dir.path().into()).unwrap();
        let capabilities = engine.capabilities();
        for capability in [
            "filesystem",
            "process.exec",
            "application.control",
            "http.request",
            "stt.transcribe",
            "network.wol",
        ] {
            assert!(!capabilities.contains(&capability.to_owned()));
        }
        assert!(capabilities.contains(&"system.info".to_owned()));
    }

    #[test]
    fn process_policy_requires_exact_existing_absolute_files() {
        let dir = tempfile::tempdir().unwrap();
        let relative = NodePolicy {
            process: ProcessPolicy {
                enabled: true,
                allowed_executables: vec!["cmd.exe".into()],
                ..ProcessPolicy::default()
            },
            ..NodePolicy::default()
        };
        assert!(
            NodeEngine::new(false, vec![], dir.path().into())
                .unwrap()
                .with_policy(relative)
                .is_err()
        );
    }

    #[test]
    fn http_host_allowlist_is_exact_or_explicit_wildcard() {
        let hosts = vec!["api.example.com".into(), "*.services.example".into()];
        assert!(host_is_allowed("api.example.com", &hosts));
        assert!(host_is_allowed("one.services.example", &hosts));
        assert!(!host_is_allowed("example.com", &hosts));
        assert!(!host_is_allowed("services.example", &hosts));
        assert!(!host_is_allowed("api.example.com.attacker.test", &hosts));
    }

    #[tokio::test]
    async fn a_granted_request_cannot_use_the_owner_controls_on_this_pc() {
        use axum::{Router, middleware, routing::get};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let guarded = Router::new()
            .route("/owner", get(|| async { "changed" }))
            .layer(middleware::from_fn(crate::setup::local_ui_guard))
            .route("/other", get(|| async { "answered" }))
            .into_make_service_with_connect_info::<std::net::SocketAddr>();
        let server = tokio::spawn(async move { axum::serve(listener, guarded).await.unwrap() });
        let owner = reqwest::Client::new();
        let answer = owner.get(format!("http://127.0.0.1:{port}/owner")).send();
        assert_eq!(answer.await.unwrap().status(), 200);
        let policy = NodePolicy {
            http: HttpPolicy {
                enabled: true,
                allowed_hosts: ["127.0.0.1", "localhost"].map(String::from).to_vec(),
                allow_private_networks: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let engine = NodeEngine::new(false, Vec::new(), std::env::temp_dir())
            .unwrap()
            .with_policy(policy)
            .unwrap();
        for host in ["127.0.0.1", "localhost"] {
            let send = |path: &str, headers: Value| {
                let url = format!("http://{host}:{port}/{path}");
                engine.http_request("send", json!({"url":url,"headers":headers}))
            };
            let refused = send("owner", json!({})).await.unwrap();
            assert_eq!(refused["status"], 403, "{host}: {refused}");
            assert_eq!(send("other", json!({})).await.unwrap()["status"], 200);
            let name = crate::setup::GRANTED_REQUEST_HEADER.to_uppercase();
            assert!(send("owner", json!({name:""})).await.is_err());
        }
        server.abort();
    }

    #[test]
    fn private_and_non_routable_addresses_are_detected() {
        for address in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.2.3",
            "100.64.0.1",
            "::1",
            "fe80::1",
            "fc00::1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.1.2",
            "::7f00:1",
            "64:ff9b::a00:1",
            "2002:7f00:1::",
            "198.18.0.1",
            "240.0.0.1",
        ] {
            assert!(is_non_public(address.parse().unwrap()), "{address}");
        }
        assert!(!is_non_public("2606:4700:4700::1111".parse().unwrap()));
        assert!(!is_non_public("64:ff9b::101:101".parse().unwrap()));
        assert!(!is_non_public("1.1.1.1".parse().unwrap()));
    }

    #[test]
    fn wake_on_lan_packet_and_mac_formats_are_validated() {
        let mac = parse_mac("01:23:45:67:89:ab").unwrap();
        assert_eq!(mac, [1, 0x23, 0x45, 0x67, 0x89, 0xab]);
        assert_eq!(parse_mac("01-23-45-67-89-AB").unwrap(), mac);
        assert!(parse_mac("01:23:45").is_err());
        let packet = wol_packet(mac);
        assert_eq!(&packet[..6], &[0xff; 6]);
        assert!(
            packet[6..]
                .as_chunks::<6>()
                .0
                .iter()
                .all(|chunk| *chunk == mac)
        );
    }

    #[tokio::test]
    async fn installed_media_plugins_cannot_bypass_disabled_feature_switches() {
        let dir = tempfile::tempdir().unwrap();
        let engine = NodeEngine::new(false, vec![], dir.path().into()).unwrap();
        for (cap, action) in [
            ("audio.capture", "record"),
            ("audio.play", "play"),
            ("camera.capture", "capture"),
            ("screen.capture", "capture"),
            ("tts.speak", "speak"),
            ("input.control", "click"),
        ] {
            engine.insert_plugin(PythonPlugin {
                path: dir.path().join("never-started.py"),
                capability: cap.into(),
                actions: vec![action.into()],
                params: json!({}),
            });
            assert!(!engine.capabilities().contains(&cap.to_owned()));
            let error = engine.execute(cap, action, json!({})).await.unwrap_err();
            assert!(error.to_string().contains("Local media permission"));
        }
        engine.change_policy(|policy| policy.media.microphone = true);
        assert!(engine.capabilities().contains(&"audio.capture".into()));
        assert!(!engine.capabilities().contains(&"audio.play".into()));
    }
}

#[cfg(test)]
#[path = "engine_update_status_tests.rs"]
mod update_status_tests;
