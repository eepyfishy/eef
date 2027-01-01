use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use eefn::firmware::FirmwareConfig;
use eefn::{NodeEvent, NodeServer};
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::adapters::AdapterManager;
use crate::assistant::{ResponseEngine, ResponseRule};
use crate::brain::Brain;
use crate::capability::{CapabilityProvider, CapabilityRegistry, NodeSpecs};
use crate::config::Config;
use crate::event::EventBus;
use crate::firmware::FirmwareService;
use crate::memory::{IdentityMemory, MutableMemory, WorkingMemory};
use crate::model::{LlmService, ModelRegistry};
use crate::task::{Dispatcher, TaskEngine};
use crate::update::{UpdatePolicy, UpdateService};
use crate::world::WorldState;

#[path = "interpreter_broker.rs"]
mod interpreter_broker;
#[path = "interpreter_recovery_command.rs"]
mod interpreter_recovery_command;

pub(crate) fn origin_submission_reply(id: &str, result: Result<Value>) -> Option<Value> {
    match result {
        Ok(data) => Some(json!({"type":"submission_result","id":id,"success":true,"data":data})),
        // Legacy input clients can interpret negative results as definite
        // refusals. Silence retains their existing bounded uncertain outcome;
        // never send a false refusal for a native write that may have committed.
        Err(error)
            if error.is::<crate::jobs::InputAdmissionUnconfirmed>()
                || error.is::<crate::jobs::AuthoringUnconfirmed>()
                || error.is::<crate::jobs::InterpretationUnconfirmed>()
                || error.is::<crate::jobs::AbandonmentUnconfirmed>()
                || error.is::<crate::jobs::RecoveryUnconfirmed>()
                || error.is::<crate::task::LegacyAdmissionUnconfirmed>() =>
        {
            None
        }
        Err(error) => Some(json!({"type":"submission_result","id":id,"success":false,
            "error":error.to_string(),"error_type":"SubmissionError"})),
    }
}

pub struct Runtime {
    /// Live model state pushed by nodes that received the offer.
    model_states: std::sync::Mutex<eefn::model_state::Tracker>,
    pub config: Config,
    pub bus: EventBus,
    pub identity: IdentityMemory,
    pub memory: Arc<MutableMemory>,
    pub working: Arc<Mutex<WorkingMemory>>,
    pub world: Arc<WorldState>,
    pub registry: CapabilityRegistry,
    pub adapters: AdapterManager,
    pub model_registry: ModelRegistry,
    pub llm: Arc<LlmService>,
    pub engine: Arc<TaskEngine>,
    pub node_server: NodeServer,
    pub dispatcher: Arc<Dispatcher>,
    pub firmware: FirmwareService,
    pub assistant: Arc<ResponseEngine>,
    pub brain: Arc<Brain>,
    pub update: Arc<UpdateService>,
    pub coordinator_id: String,
    pub coordinator_priority: i32,
    discovery: crate::discovery::DiscoveryPolicy,
    pub(crate) instance_id: String,
    pub(crate) automation_timers: Arc<crate::automation_timer::TimerManager>,
    pub restart: Arc<tokio::sync::Notify>,
    pub pending_restart: AtomicBool,
    /// Installed dashboard modules (`data/ui-modules`), served at /app/<id>/.
    pub ui_modules: PathBuf,
    /// Node chat: sealed messages on their way (docs/CHAT.md).
    chat: Arc<crate::chat::Relay>,
    stores: crate::store_relay::StoreRelay,
    lending: crate::lend_relay::LendRelay,
    /// The network's default notice sound (crate::network_sound).
    pub network_sound: Arc<crate::network_sound::Store>,
    /// Node groups and presets (crate::node_groups).
    pub node_groups: Arc<crate::node_groups::Store>,
    /// The owner's display names for eef nodes (crate::node_names).
    pub node_names: Arc<crate::node_names::Store>,
    /// What each eef node may do to the network (crate::roles).
    pub roles: Arc<crate::roles::Store>,
    /// What each node's modules may ask of others (crate::module_commands).
    pub module_commands: Arc<crate::module_commands::Commands>,
    /// Data used by each eef node, and how fast it is (crate::traffic).
    pub traffic: Arc<crate::traffic::Store>,
    /// What offline nodes last said (crate::last_seen).
    last_seen: crate::last_seen::Store,
    speed_test: tokio::sync::Mutex<()>,
    /// Hardware ratings and tiers (crate::node_ratings).
    pub node_ratings: Arc<crate::node_ratings::Store>,
    /// What each PC's modules offer, as that PC last told it.
    pub module_offers:
        std::sync::RwLock<std::collections::BTreeMap<String, Vec<eefn::module_offers::Offer>>>,
    /// Tokens the dashboard holds for module pages (crate::module_tokens).
    pub module_tokens: crate::module_tokens::Tokens,
    pub epoch: Arc<crate::takeover::Epoch>,
    /// The main coordinator this backup keeps the setup of.
    pub(crate) follow: crate::follow_main::Follow,
    /// The backups of this one, if it is the main.
    pub(crate) backups: crate::backups::Backups,
    pub(crate) transfer: crate::transfer::Transfer,
    /// Set when this coordinator's API is served (crate::main_view).
    pub(crate) show: std::sync::OnceLock<crate::main_view::Show>,
    initialized: AtomicBool,
    node_event_loss_count: AtomicU64,
    node_state_reconciliation_count: AtomicU64,
    background: AsyncMutex<Vec<JoinHandle<()>>>,
    submissions: AsyncMutex<tokio::task::JoinSet<()>>,
    pub(crate) model_verification: AsyncMutex<()>,
    /// Held from saving sign-in changes until they are in force.
    pub(crate) credential_changes: AsyncMutex<()>,
    pub(crate) setup_model_checks: Arc<crate::setup_model_check::Manager>,
}

impl Runtime {
    /// Node chat from an eef node (docs/CHAT.md). Only over its own
    /// credential: anyone with the shared network key could use its name.
    async fn chat_submission(
        &self,
        kind: &str,
        node: &str,
        credential_transport: bool,
        payload: Value,
    ) -> Result<Value> {
        let policy = self.node_server.authentication_policy();
        let trusted = |id: &str| matches!(policy.credentials.get(id), Some(Some(_)));
        let network = policy
            .tls
            .as_ref()
            .map(|tls| tls.fingerprint())
            .transpose()?;
        let (true, Some(network)) = (credential_transport && trusted(node), network) else {
            bail!("pair this eef node again to use chat")
        };
        let malformed = |_| anyhow::anyhow!("Invalid chat request");
        let (value, wake) = match kind {
            eefn::chat::SYNC => {
                let request = serde_json::from_value(payload).map_err(malformed)?;
                let synced = self.chat.sync(node, &network, request)?;
                let trust = self.registry.node_trust();
                let connected = self.node_server.connected_nodes().await;
                let world = self.world.summary().await;
                let name = |id: &str| {
                    let devices = world["devices"].as_array().into_iter().flatten();
                    devices
                        .filter(|device| device["node_id"] == id)
                        .find_map(|device| device["name"].as_str())
                        .unwrap_or(id)
                        .to_owned()
                };
                let people = self
                    .chat
                    .cards()
                    .into_iter()
                    .filter(|(id, _)| trusted(id))
                    .map(|(id, card)| eefn::chat::Person {
                        name: name(&id),
                        online: connected.contains_key(&id),
                        borrowed: trust.trust(&id) == crate::node_trust::Trust::Borrowed,
                        node_id: id,
                        card,
                    })
                    .collect();
                let reply = eefn::chat::SyncReply {
                    people,
                    messages: synced.messages,
                    more: synced.more,
                    waiting: synced.waiting,
                    refused: synced.refused,
                };
                (json!(reply), synced.wake.into_iter().collect())
            }
            eefn::chat::SEND => {
                let envelope = serde_json::from_value(payload).map_err(malformed)?;
                let (reply, wake) =
                    self.chat
                        .send(node, envelope, eefn::notifications::now_ms())?;
                (json!(reply), wake)
            }
            eefn::chat::FETCH => {
                let want: eefn::chat::Want = serde_json::from_value(payload).map_err(malformed)?;
                let push = json!({"type":eefn::chat::WANT,"want":{
                    "node":node,"file":want.file,"piece":want.piece}});
                let sender = want.node.clone();
                let answer = match self.chat.fetch(node, want)? {
                    // A removed PC does not come back, so nobody waits for it.
                    _ if !trusted(&sender) => eefn::chat::Fetched::Gone,
                    Some(fetching)
                        if self.node_server.send_to_node(&sender, push).await.is_ok() =>
                    {
                        fetching.answer().await
                    }
                    _ => eefn::chat::Fetched::Offline,
                };
                (json!(answer), vec![])
            }
            eefn::chat::PIECE => {
                let piece = serde_json::from_value(payload).map_err(malformed)?;
                self.chat.give(node, piece);
                (json!({"success":true}), vec![])
            }
            eefn::chat::DROP => {
                self.chat
                    .drop_message(node, payload["id"].as_str().unwrap_or_default())?;
                (json!({"success":true}), vec![])
            }
            _ => bail!("Invalid chat request"),
        };
        for node in wake {
            self.chat_wake(&node).await;
        }
        Ok(value)
    }

    /// Shared stores of modules (docs/SHARED-STORE.md), only between the
    /// owner's own eef nodes and only over their own credentials.
    async fn store_submission(
        &self,
        kind: &str,
        node: &str,
        credential_transport: bool,
        payload: Value,
    ) -> Result<Value> {
        let policy = self.node_server.authentication_policy();
        let trust = self.registry.node_trust();
        let own = |id: &str| {
            matches!(policy.credentials.get(id), Some(Some(_)))
                && trust.trust(id) == crate::node_trust::Trust::OwnerControlled
        };
        let network = policy
            .tls
            .as_ref()
            .map(|tls| tls.fingerprint())
            .transpose()?;
        let (true, Some(network)) = (credential_transport && own(node), network) else {
            self.stores.forget(node);
            bail!("shared stores are only for the owner's own eef nodes")
        };
        let malformed = |_| anyhow::anyhow!("Invalid shared store request");
        match kind {
            eefn::store_sync::SYNC => {
                let request = serde_json::from_value(payload).map_err(malformed)?;
                let connected = self.node_server.connected_nodes().await;
                let present = |id: &str| own(id) && connected.contains_key(id);
                let (reply, wake) = self.stores.sync(node, &network, request, present)?;
                for node in wake {
                    self.store_wake(&node).await;
                }
                Ok(json!(reply))
            }
            eefn::store_sync::ASK => {
                let question: eefn::store_sync::Passed =
                    serde_json::from_value(payload).map_err(malformed)?;
                let of = question.node.clone();
                if !own(&of) {
                    bail!("shared stores are only for the owner's own eef nodes")
                }
                let (want, asked) = self.stores.ask(node, question)?;
                let push = json!({"type":eefn::store_sync::WANT,"want":want});
                let answer = match self.node_server.send_to_node(&of, push).await {
                    Ok(_) => asked.answer().await,
                    Err(_) => None,
                };
                Ok(json!(answer))
            }
            eefn::store_sync::GIVE => {
                let answer = serde_json::from_value(payload).map_err(malformed)?;
                self.stores.give(node, answer);
                Ok(json!({"success":true}))
            }
            _ => bail!("Invalid shared store request"),
        }
    }

    /// One node asks another's model (docs/MODEL-LENDING.md). Whether it may
    /// is for the person at the other one to say; here only who is who.
    async fn lend_submission(
        &self,
        kind: &str,
        node: &str,
        credential_transport: bool,
        payload: Value,
    ) -> Result<Value> {
        let policy = self.node_server.authentication_policy();
        let own = matches!(policy.credentials.get(node), Some(Some(_)));
        let network = policy
            .tls
            .as_ref()
            .map(|tls| tls.fingerprint())
            .transpose()?;
        let (true, Some(network)) = (credential_transport && own, network) else {
            bail!("asking another node's model needs a credential of its own")
        };
        let malformed = |_| anyhow::anyhow!("Invalid question to another node's model");
        let trust = self.registry.node_trust();
        let owners = |id: &str| {
            matches!(policy.credentials.get(id), Some(Some(_)))
                && trust.trust(id) == crate::node_trust::Trust::OwnerControlled
        };
        let says = crate::lend_relay::Says {
            choice: self.roles.may_ask_models(node),
            own: &owners,
        };
        match kind {
            eefn::model_lending::LOOK => {
                let look: eefn::model_lending::Look =
                    serde_json::from_value(payload).map_err(malformed)?;
                let invites = look.invites.clone();
                let connected = self.node_server.connected_nodes().await;
                let present = |id: &str| connected.contains_key(id);
                let mut found = self.lending.look(node, &network, look, present, &says)?;
                if !invites.is_empty() {
                    let all = self.engine.store.invite_list(eefn::protocol::now_ms())?;
                    // Only one PC joins with an invite that lends a model.
                    let used = all.into_iter().filter(|i| invites.contains(&i.invite_id));
                    found.joined = used
                        .filter_map(|i| Some((i.invite_id, i.used_by?)))
                        .collect();
                }
                Ok(json!(found))
            }
            eefn::model_lending::ASK => {
                let want = serde_json::from_value(payload).map_err(malformed)?;
                let (of, want) = self.lending.ask(node, &network, want, &says)?;
                let id = want.question.id.clone();
                let push = json!({"type":eefn::model_lending::WANT,"want":want});
                if self.node_server.send_to_node(&of, push).await.is_err() {
                    self.lending.drop_ask(node, &id);
                    bail!("the PC with the model is not connected")
                }
                Ok(json!({"success":true}))
            }
            eefn::model_lending::GIVE => {
                let answer = serde_json::from_value(payload).map_err(malformed)?;
                if let Some((to, answer)) = self.lending.give(node, answer) {
                    let push = json!({"type":eefn::model_lending::GIVEN,"answer":answer});
                    let _ = self.node_server.send_to_node(&to, push).await;
                }
                Ok(json!({"success":true}))
            }
            _ => bail!("Invalid question to another node's model"),
        }
    }

    async fn store_wake(&self, node: &str) {
        let _ = self
            .node_server
            .send_to_node(node, json!({"type":eefn::store_sync::WAKE}))
            .await;
    }

    /// Someone came back: it and the others compare what they hold.
    async fn store_wake_all(&self) {
        for node in self.stores.keepers() {
            self.store_wake(&node).await;
        }
    }

    /// Someone came or went: everyone in chat sees it.
    async fn chat_wake_all(&self) {
        for node in self.chat.cards().into_keys() {
            self.chat_wake(&node).await;
        }
    }

    /// Tell one eef node to ask again. A lost wake costs a minute at most.
    async fn chat_wake(&self, node: &str) {
        let _ = self
            .node_server
            .send_to_node(node, json!({"type":eefn::chat::WAKE}))
            .await;
    }

    /// Bring one eef node's copy of the network sound in line with ours.
    /// Older eef nodes do not know it; that is not an error worth more.
    pub async fn share_network_sound(&self, node: &str) -> anyhow::Result<Value> {
        let network = self.network_sound.load()?;
        // Without a network sound, connecting eef nodes are not asked at all;
        // clearing it tells the connected ones (set_network_sound).
        if network.is_none() {
            return Ok(json!({"node_id":node,"changed":false}));
        }
        let held = self
            .node_server
            .invoke_remote(
                node,
                "node.configure",
                "network_sound",
                json!({"show":{}}),
                std::time::Duration::from_secs(5),
            )
            .await?;
        let Some(command) = crate::network_sound::update_for(held.get("held"), network.as_ref())
        else {
            return Ok(json!({"node_id":node,"changed":false}));
        };
        let result = self
            .node_server
            .invoke_remote(
                node,
                "node.configure",
                "network_sound",
                serde_json::to_value(&command)?,
                std::time::Duration::from_secs(20),
            )
            .await?;
        Ok(json!({"node_id":node,"changed":result["changed"]}))
    }

    /// Tell the PCs in the node group `owner` that another PC was asked
    /// something (docs/OWNER-CONTROL.md). Opt-in: without that group nobody
    /// is told. Best effort, in the background.
    async fn alert_owner(&self, asked: &str, status: &eefn::remote_requests::Status) {
        let Ok(groups) = self.node_groups.load() else {
            return;
        };
        let Some(owner) = groups.groups.iter().find(|group| group.id == "owner") else {
            return;
        };
        let connected = self.node_server.connected_nodes().await;
        let alert = eefn::remote_requests::OwnerAlert {
            node_id: asked.to_owned(),
            request_id: status.request_id.clone(),
            summary: status.summary.clone(),
        };
        if alert.validate().is_err() {
            return;
        }
        for node in owner
            .members
            .iter()
            .filter(|node| node.as_str() != asked && connected.contains_key(node.as_str()))
        {
            let server = self.node_server.clone();
            let node = node.clone();
            let params = serde_json::to_value(&alert).unwrap_or_default();
            tokio::spawn(async move {
                if let Err(error) = server
                    .invoke_remote(
                        &node,
                        "node.configure",
                        "owner_alert",
                        params,
                        std::time::Duration::from_secs(15),
                    )
                    .await
                {
                    tracing::debug!(%error, %node, "owner alert not shown");
                }
            });
        }
    }

    /// Send eef nodes their resolved presets (network defaults, their groups,
    /// their own override) as ordinary node.configure requests: each PC's
    /// remote settings mode decides, and Prompt asks the person there.
    pub async fn apply_node_groups(&self, only: Option<&str>) -> anyhow::Result<Value> {
        let groups = self.node_groups.load()?;
        let connected = self.node_server.connected_nodes().await;
        let mut nodes: Vec<String> = match only {
            Some(node) => vec![node.to_owned()],
            None => connected.keys().cloned().collect(),
        };
        nodes.sort();
        let mut results = Vec::new();
        for node in nodes {
            let preset = groups.resolve(&node);
            let mut requests = Vec::new();
            for (action, params) in preset.commands()? {
                let outcome = if connected.contains_key(&node) {
                    match self
                        .node_server
                        .invoke_remote(
                            &node,
                            "node.configure",
                            action,
                            params,
                            std::time::Duration::from_secs(15),
                        )
                        .await
                    {
                        Ok(reply)
                            if reply["prompt_required"] == true
                                || reply["data"]["prompt_required"] == true =>
                        {
                            json!("asked the person there")
                        }
                        Ok(reply) if reply["success"] == false => {
                            json!(reply["error"].as_str().unwrap_or("refused"))
                        }
                        Ok(_) => json!("applied"),
                        Err(error) => json!(format!("{error:#}")),
                    }
                } else {
                    json!("not connected")
                };
                requests.push(json!({"action":action,"outcome":outcome}));
            }
            results.push(json!({"node_id":node,"requests":requests}));
        }
        self.bus
            .publish("network.groups_applied", json!({"nodes":results.len()}))
            .await;
        Ok(json!({"schema_version":1,"report_type":"node_groups_applied","nodes":results}))
    }

    /// Set or clear the network sound and share it with every connected eef node.
    pub async fn set_network_sound(
        &self,
        sound: Option<eefn::network_sound::Sound>,
    ) -> anyhow::Result<Value> {
        self.network_sound.save(sound.as_ref())?;
        let mut nodes = Vec::new();
        for node in self.node_server.connected_nodes().await.into_keys() {
            let shared = if sound.is_some() {
                self.share_network_sound(&node).await
            } else {
                self.node_server
                    .invoke_remote(
                        &node,
                        "node.configure",
                        "network_sound",
                        serde_json::to_value(eefn::network_sound::Command::Clear {})?,
                        std::time::Duration::from_secs(10),
                    )
                    .await
                    .map(|result| json!({"node_id":node,"changed":result["changed"]}))
            };
            nodes.push(match shared {
                Ok(value) => value,
                Err(error) => json!({"node_id":node,"error":format!("{error:#}")}),
            });
        }
        self.bus
            .publish(
                "network.sound",
                json!({"sound":crate::network_sound::view(sound.as_ref())}),
            )
            .await;
        Ok(
            json!({"schema_version":1,"sound":crate::network_sound::view(sound.as_ref()),
            "nodes":nodes}),
        )
    }
}

impl Runtime {
    /// Public correlation metadata, not authentication or leadership authority.
    pub fn runtime_id(&self) -> &str {
        &self.instance_id
    }

    pub(crate) fn node_freshness_seconds(&self) -> u64 {
        self.discovery.freshness_seconds
    }

    pub async fn initialize(
        config: Config,
        db_path: impl AsRef<Path>,
        start_brain: bool,
    ) -> Result<Arc<Self>> {
        let discovery = crate::discovery::DiscoveryPolicy::parse(config.get("discovery"))?;
        let psk = std::env::var("EEF_NODE_PSK")
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| config.string("node.psk", ""));
        let host = config.string("node.host", "0.0.0.0");
        let port = u16::try_from(config.u64("node.port", eefn::DEFAULT_PORT.into()))
            .context("node.port exceeds 65535")?;
        let authentication =
            eefn::authentication::AuthenticationPolicy::parse(config.get("node.authentication"))?;
        if authentication.allow_legacy {
            validate_secret(&psk)?;
        }
        // Nodes with their own credential; revoked ones included, so a later
        // re-provisioning never makes them owner-controlled by accident.
        let credentialed = authentication
            .credentials
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        let removed_nodes = authentication
            .credentials
            .iter()
            .filter(|(_, credential)| credential.is_none())
            .map(|(node, _)| node.clone())
            .collect();
        let node_server = NodeServer::with_authentication(&psk, host, port, authentication)?;
        let instance_id = node_server.runtime_id().to_owned();

        let identity = IdentityMemory::new(config.clone());
        let memory = MutableMemory::open(
            db_path.as_ref(),
            config.u64("memory.max_conversation", 200) as usize,
        )?;
        let working = Arc::new(Mutex::new(WorkingMemory::new(
            config.u64("memory.max_working_items", 100) as usize,
        )));
        let world = WorldState::new();
        let jobs = crate::jobs::JobStore::open(
            db_path.as_ref(),
            config.u64("jobs.max_count", 500) as usize,
            config.u64("jobs.max_bytes", 64 * 1024 * 1024) as usize,
        )?;
        // Beside the job journal, which has just confirmed the database exists.
        let events_path = {
            let database = db_path.as_ref().canonicalize()?;
            database.with_file_name(format!(
                "{}.events.sqlite",
                database.file_name().unwrap_or_default().to_string_lossy()
            ))
        };
        let event_log = Arc::new(crate::event_log::EventLog::open(
            &events_path,
            config.u64("events.max_count", crate::event_log::DEFAULT_MAX_EVENTS),
        )?);
        let bus = EventBus::new(config.u64("logging.history", 500) as usize).with_log(event_log);
        forward_job_changes(jobs.job_changes(), bus.clone());
        let trust = crate::node_trust::NodeTrust::enforced(
            jobs.node_trust_start(&credentialed, eefn::protocol::now_ms())?,
            credentialed,
        );
        // Graph jobs left running by an earlier start are interrupted, never resumed.
        let interrupted = jobs.graph_interrupt_unfinished(eefn::protocol::now_ms())?;
        if !interrupted.is_empty() {
            tracing::warn!(
                graphs = interrupted.len(),
                "Interrupted job graphs left running by an earlier start; they are not resumed"
            );
        }
        let registry = CapabilityRegistry::with_policy(
            crate::scheduling::SchedulingPolicy::parse(config.get("scheduling"))?,
        )?
        .with_trust(trust.clone());
        let policy = Value::Object(config.object("capability_policy"));
        let adapters = AdapterManager::new(registry.clone(), policy);
        let coordinator_id = config.string("coordinator.id", "").trim().to_owned();
        let coordinator_id = if coordinator_id.is_empty() {
            default_coordinator_id()
        } else {
            coordinator_id
        };
        let coordinator_priority = i32::try_from(config.u64("coordinator.priority", 100))
            .context("coordinator.priority exceeds the supported range")?;

        let model_registry = ModelRegistry::with_trust(trust);
        let tiers = model_tiers(&config);
        let llm = LlmService::new(
            model_registry.clone(),
            tiers,
            node_server.clone(),
            bus.clone(),
        );
        let engine = TaskEngine::with_store(bus.clone(), jobs);
        let dispatcher = Dispatcher::new(
            registry.clone(),
            adapters.clone(),
            llm.clone(),
            node_server.clone(),
        );
        engine.set_executor(dispatcher.clone());
        if !engine.has_executor() {
            bail!("task engine executor must be wired")
        }

        let firmware_defaults = FirmwareConfig {
            ssid: config.string("firmware.ssid", ""),
            wifi_pass: config.string("firmware.wifi_pass", ""),
            host: config.string("firmware.host", "127.0.0.1"),
            port,
            node_id: "esp-01".into(),
            node_name: "esp-01".into(),
            psk: psk.clone(),
        };
        let firmware_repository =
            firmware_repository(&config, &eefn::runtime_layout::RuntimeLayout::current()?);
        let layout = eefn::runtime_layout::RuntimeLayout::current()?;
        let ui_modules = layout.default_data_directory(
            config.source().unwrap_or_else(|| Path::new("")),
            Path::new("config/default_identity.yaml"),
            Path::new("data/ui-modules"),
        );
        let credentials = &node_server.authentication_policy().credentials;
        let chat = Arc::new(crate::chat::Relay::open(
            layout.default_data_directory(
                config.source().unwrap_or_else(|| Path::new("")),
                Path::new("config/default_identity.yaml"),
                Path::new("data/chat-relay.json"),
            ),
            |node| matches!(credentials.get(node), Some(Some(_))),
            eefn::notifications::now_ms(),
        ));
        let network_sound = Arc::new(crate::network_sound::Store::new(
            layout.default_data_directory(
                config.source().unwrap_or_else(|| Path::new("")),
                Path::new("config/default_identity.yaml"),
                Path::new("data/network-sound.json"),
            ),
        ));
        let node_groups = Arc::new(crate::node_groups::Store::new(
            layout.default_data_directory(
                config.source().unwrap_or_else(|| Path::new("")),
                Path::new("config/default_identity.yaml"),
                Path::new("data/node-groups.json"),
            ),
        ));
        let node_names = Arc::new(crate::node_names::Store::new(
            layout.default_data_directory(
                config.source().unwrap_or_else(|| Path::new("")),
                Path::new("config/default_identity.yaml"),
                Path::new("data/node-names.json"),
            ),
        ));
        let roles = Arc::new(crate::roles::Store::new(
            layout.default_data_directory(
                config.source().unwrap_or_else(|| Path::new("")),
                Path::new("config/default_identity.yaml"),
                Path::new("data/roles.json"),
            ),
            node_groups.clone(),
        ));
        let module_commands = Arc::new(crate::module_commands::Commands::new(
            layout.default_data_directory(
                config.source().unwrap_or_else(|| Path::new("")),
                Path::new("config/default_identity.yaml"),
                Path::new("data/module-commands.json"),
            ),
            node_groups.clone(),
            registry.node_trust().clone(),
        ));
        let last_seen = crate::last_seen::Store::new(
            layout.default_data_directory(
                config.source().unwrap_or_else(|| Path::new("")),
                Path::new("config/default_identity.yaml"),
                Path::new("data/last-seen.json"),
            ),
            removed_nodes,
        );
        let traffic = Arc::new(crate::traffic::Store::new(layout.default_data_directory(
            config.source().unwrap_or_else(|| Path::new("")),
            Path::new("config/default_identity.yaml"),
            Path::new("data/traffic.json"),
        )));
        let node_ratings = Arc::new(crate::node_ratings::Store::new(
            layout.default_data_directory(
                config.source().unwrap_or_else(|| Path::new("")),
                Path::new("config/default_identity.yaml"),
                Path::new("data/node-ratings.json"),
            ),
        ));
        // Backup coordinator: the epoch eef nodes fence on (crate::takeover).
        let epoch = Arc::new(crate::takeover::Epoch::new(layout.default_data_directory(
            config.source().unwrap_or_else(|| Path::new("")),
            Path::new("config/default_identity.yaml"),
            Path::new("data/coordinator-epoch.json"),
        )));
        node_server.set_coordinator_epoch(&coordinator_id, epoch.load()?.epoch);
        node_server.set_coordinator_priority(coordinator_priority);
        // Add shipped dashboards (eef.dashboard) as ordinary module folders.
        // A failure leaves dashboards as they were; /app/recovery still works.
        match crate::ui_modules::seed(&ui_modules, &layout.bundled_modules()) {
            Ok(added) if !added.is_empty() => {
                tracing::info!(modules = ?added, "Added shipped dashboard modules")
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "Shipped dashboard modules were not added"),
        }
        let firmware =
            FirmwareService::open(firmware_repository, node_server.clone(), firmware_defaults)?;
        let assistant =
            ResponseEngine::new(bus.clone(), world.clone(), llm.clone(), dispatcher.clone());
        for rule in default_rules() {
            assistant.add_rule(rule)?;
        }
        for raw in config
            .get("assistant.rules")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            assistant
                .add_rule(serde_json::from_value(raw.clone()).context("invalid assistant rule")?)?;
        }
        let brain = Brain::new(
            bus.clone(),
            world.clone(),
            identity.clone(),
            memory.clone(),
            engine.clone(),
            llm.clone(),
            assistant.clone(),
            Duration::from_millis(config.u64("brain.tick_ms", 2_000).max(100)),
        );
        let update = UpdateService::new(
            config
                .get("update.manifest_url")
                .and_then(Value::as_str)
                .map(str::to_owned),
            UpdatePolicy::parse(&config.string("update.policy", "prompt"))?,
            Duration::from_secs(config.u64("update.check_interval_seconds", 21_600)),
            eefn::updater::installation_root(eefn::one_place::own_executable()?)?,
            config.source().map(Path::to_path_buf),
        );

        let runtime = Arc::new(Self {
            model_states: Default::default(),
            automation_timers: crate::automation_timer::TimerManager::new(&config)?,
            setup_model_checks: crate::setup_model_check::Manager::new(&config)?,
            config,
            bus,
            identity,
            memory,
            working,
            world,
            registry,
            adapters,
            model_registry,
            llm,
            engine,
            node_server,
            dispatcher,
            firmware,
            assistant,
            brain,
            update,
            follow: crate::follow_main::Follow::new(
                epoch.path().with_file_name("follow-main.json"),
            ),
            backups: crate::backups::Backups::new(epoch.path().with_file_name("backups.json")),
            show: std::sync::OnceLock::new(),
            transfer: crate::transfer::Transfer::new(
                epoch.path().parent().unwrap_or(Path::new("")).to_owned(),
            ),
            coordinator_id,
            coordinator_priority,
            discovery,
            restart: Arc::new(tokio::sync::Notify::new()),
            pending_restart: AtomicBool::new(false),
            ui_modules,
            chat,
            stores: Default::default(),
            lending: Default::default(),
            network_sound,
            node_groups,
            node_names,
            roles,
            module_commands,
            traffic,
            last_seen,
            speed_test: Default::default(),
            node_ratings,
            module_offers: Default::default(),
            module_tokens: Default::default(),
            epoch,
            initialized: AtomicBool::new(false),
            node_event_loss_count: AtomicU64::new(0),
            node_state_reconciliation_count: AtomicU64::new(0),
            background: AsyncMutex::new(Vec::new()),
            instance_id,
            submissions: AsyncMutex::new(tokio::task::JoinSet::new()),
            model_verification: AsyncMutex::new(()),
            credential_changes: AsyncMutex::new(()),
        });
        runtime
            .node_server
            .set_invite_authority(crate::invites::authority(&runtime));
        // A borrowed PC cannot make this coordinator look replaced.
        let trust = runtime.registry.node_trust().clone();
        runtime.node_server.set_epoch_reporters(move |node| {
            trust.trust(node) == crate::node_trust::Trust::OwnerControlled
        });
        runtime.start(start_brain).await?;
        Ok(runtime)
    }

    pub async fn model_inventory(
        &self,
        query: crate::model_inventory::InventoryQuery,
    ) -> Result<Value> {
        crate::model_inventory::list(&self.node_server, self.discovery.freshness_seconds, query)
            .await
    }

    pub async fn model_route_preview(&self, query: crate::model::RouteQuery) -> Result<Value> {
        let request = query.request()?;
        let connected = self.node_server.connected_nodes().await;
        if query
            .node_id
            .as_ref()
            .is_some_and(|id| !connected.contains_key(id))
        {
            bail!("node is not connected")
        }
        let mut report = self.model_registry.preview(
            &request,
            |node_id| connected.contains_key(node_id),
            query.limit,
            query.output_token_budget,
        );
        report["schema_version"] = json!(1);
        report["success"] = json!(true);
        report["report_type"] = json!("model_route_preview");
        report["runtime_id"] = json!(self.instance_id);
        report["capability"] = json!(query.capability);
        report["role"] = json!(query.role);
        report["execution_authorized"] = json!(false);
        report["note"] = json!(
            "Current connected registry candidates in placement order. Cold-model memory and owned duration hints are advisory. Duration covers only startup and estimated decoding for the requested budget. Managed-exchange gate counts describe node admission snapshots. Missing observations remain unknown. This read starts no work and reserves no resources."
        );
        Ok(report)
    }

    pub async fn interpreter_route_preview(
        &self,
        request: crate::interpreter_routing::Request,
    ) -> Result<Value> {
        crate::interpreter_routing::resolve(self, &self.discovery, request).await
    }

    pub fn request_restart(&self) -> Value {
        let restart = self.restart.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            restart.notify_one();
        });
        json!({"schema_version":1,"success":true,"restarting":true,
            "runtime_id":self.instance_id,"restart_requested":true,
            "note":"Restart requested, not completion. Verify a new runtime ID and node reconnection."})
    }

    pub fn discovery_command(&self, request: crate::discovery::DiscoveryRequest) -> Result<Value> {
        if request.schema_version != 1 || request.expected_runtime_id != self.instance_id {
            bail!(
                "command schema or coordinator runtime does not match; inspect current state and retry explicitly"
            )
        }
        let mut result =
            crate::discovery::command(&self.config, &self.discovery, &request.command)?;
        if result["changed"] == true {
            self.pending_restart.store(true, Ordering::Relaxed);
        }
        result["runtime_id"] = json!(self.instance_id);
        Ok(result)
    }

    pub fn discovery_status(&self) -> Result<Value> {
        self.discovery_command(crate::discovery::DiscoveryRequest {
            schema_version: 1,
            expected_runtime_id: self.instance_id.clone(),
            command: crate::discovery::DiscoveryCommand::Show,
        })
    }

    /// Change who may sign in. Takes effect at once: a removed or replaced
    /// eef node's session ends here. Only turning the network-wide key back on
    /// waits for a restart.
    pub async fn credential_command(
        &self,
        request: crate::credentials::CredentialRequest,
    ) -> Result<Value> {
        use crate::credentials::CredentialCommand;
        if request.schema_version != 1 || request.expected_runtime_id != self.instance_id {
            bail!("credential command schema or runtime does not match")
        }
        let _changing = self.credential_changes.lock().await;
        let mut result = crate::credentials::command(
            &self.config,
            &self.node_server.authentication_policy(),
            &request.command,
        )?;
        if result["changed"] == true {
            let saved = self.config.edit_for_restart(|value| {
                let policy = eefn::authentication::AuthenticationPolicy::parse(
                    value.pointer("/node/authentication"),
                )?;
                Ok((policy, false))
            })?;
            self.apply_saved_credentials(&saved).await?;
            let applied = self.node_server.authentication_policy();
            result["applied_policy"] = applied.summary();
            result["restart_required"] = json!(applied != saved);
            if applied != saved {
                self.pending_restart.store(true, Ordering::Relaxed);
            }
            if let CredentialCommand::Revoke { node } | CredentialCommand::Provision { node, .. } =
                &request.command
            {
                let removed = matches!(request.command, CredentialCommand::Revoke { .. });
                self.credential_replaced(node, None, removed).await?;
            }
        }
        result["runtime_id"] = json!(self.instance_id);
        Ok(result)
    }

    /// Tell clients that an eef node's credential was removed or replaced, and
    /// which invites' connect keys no longer belong to it.
    pub(crate) async fn credential_replaced(
        &self,
        node: &str,
        keep: Option<&str>,
        removed: bool,
    ) -> Result<()> {
        if removed {
            self.engine.store.invite_cancel_joined(node)?;
        }
        // Nothing more is sealed to it, and what waits for it goes.
        self.stores.forget(node);
        self.lending.forget(node);
        for other in self.chat.forget(node)? {
            self.chat_wake(&other).await;
        }
        let connect: Vec<Value> = self
            .engine
            .store
            .invite_take_connect_keys(node, keep)?
            .into_iter()
            .map(|(invite_id, key)| json!({"invite_id":invite_id,"connect_key":key}))
            .collect();
        self.bus
            .publish(
                "node.credential_replaced",
                json!({"node_id":node,"connect":connect,"removed":removed}),
            )
            .await;
        Ok(())
    }

    pub fn credential_status(&self) -> Result<Value> {
        let mut result = crate::credentials::command(
            &self.config,
            &self.node_server.authentication_policy(),
            &crate::credentials::CredentialCommand::Show,
        )?;
        result["runtime_id"] = json!(self.instance_id);
        Ok(result)
    }

    pub fn scheduling_command(
        &self,
        request: crate::scheduling::SchedulingRequest,
    ) -> Result<Value> {
        if request.schema_version != 1 || request.expected_runtime_id != self.instance_id {
            bail!("scheduling command schema or runtime does not match")
        }
        let mut result = crate::scheduling::command(
            &self.config,
            self.registry.scheduling_policy(),
            &request.command,
        )?;
        if result["changed"] == true {
            self.pending_restart.store(true, Ordering::Relaxed);
        }
        result["runtime_id"] = json!(self.instance_id);
        result["admission"] = self.registry.admission_snapshot();
        Ok(result)
    }

    /// Local owner node trust. Placement only: grants and node records are unchanged.
    pub async fn nodes_command(&self, request: crate::node_trust::NodesRequest) -> Result<Value> {
        use crate::node_trust::{NodesCommand, Reason, Trust};
        if request.schema_version != 1 || request.expected_runtime_id != self.instance_id {
            bail!("node trust command schema or runtime does not match")
        }
        request.command.validate()?;
        let changed = match &request.command {
            NodesCommand::Show {} => false,
            NodesCommand::Rename { .. }
            | NodesCommand::ClearName { .. }
            | NodesCommand::Rating { .. } => {
                bail!("names and ratings have their own routes")
            }
            NodesCommand::Trust { node, owned, .. } => {
                let trust = if *owned {
                    Trust::OwnerControlled
                } else {
                    Trust::Borrowed
                };
                let change = self.engine.store.node_trust_set(
                    node,
                    trust,
                    Reason::OwnerCommand,
                    eefn::protocol::now_ms(),
                )?;
                self.registry.node_trust().record(node, trust);
                change.is_some()
            }
        };
        let connected = self
            .node_server
            .connected_nodes()
            .await
            .into_keys()
            .collect::<std::collections::BTreeSet<_>>();
        let mut report = crate::node_trust::report(
            &self.instance_id,
            self.registry.node_trust(),
            &connected,
            &self.engine.store.node_trust_changes(50)?,
            changed,
        );
        let today = eefn::notifications::local_date();
        for node in report["nodes"].as_array_mut().into_iter().flatten() {
            let Some(id) = node["node_id"].as_str().map(str::to_owned) else {
                continue;
            };
            node["way"] = json!(self.node_server.way(&id).await);
            node["traffic"] = self.traffic.view(&id, &today);
        }
        Ok(report)
    }

    async fn keep_last_seen(&self) {
        let trust = self.registry.node_trust();
        let nodes = self.world.nodes().await;
        if let Err(error) = self
            .last_seen
            .save(&nodes, &trust.credentialed(), |node| trust.history(node))
        {
            warn!(%error, "what nodes last said could not be saved");
        }
    }

    /// Measure the connection to an eef node now (crate::speed_test).
    pub async fn node_speed(&self, node_id: &str) -> Result<Value> {
        let speed = self
            .measure_speed(node_id, crate::speed_test::MAX_BYTES)
            .await?;
        Ok(
            json!({"schema_version":1,"success":true,"report_type":"node_speed",
            "node_id":node_id,"speed":speed}),
        )
    }

    async fn measure_speed(&self, node_id: &str, most: usize) -> Result<crate::traffic::Speed> {
        let Ok(_only) = self.speed_test.try_lock() else {
            bail!("Another speed test is running. Try again in a moment.")
        };
        let speed = crate::speed_test::run(&self.node_server, node_id, most).await?;
        self.traffic.set_speed(node_id, speed.clone());
        Ok(speed)
    }

    /// The first eef node that connects in a way that was never measured. Not
    /// one that just came, or whose person is busy, such as in a game.
    async fn unmeasured_node(
        &self,
        tried: &mut std::collections::BTreeSet<(String, u64)>,
    ) -> Option<String> {
        let ready = eefn::protocol::now_ms().saturating_sub(60_000);
        for (id, info) in self.node_server.registered_nodes().await {
            let Some(way) = self.node_server.way(&id).await else {
                continue;
            };
            if way != "this_pc"
                && info.connected_since_ms < ready
                && !self.traffic.measured(&id, way)
                && self.registry.node_trust().busy_reasons(&id).is_empty()
                && tried.insert((id.clone(), info.connected_since_ms))
            {
                return Some(id);
            }
        }
        None
    }

    /// Start a proposed graph. `by_list` is for a module's job that the lists
    /// allow without a person (crate::module_commands).
    async fn approve_graph(&self, graph: &str, by_list: bool) -> Result<()> {
        use crate::job_graph::GraphStatus;
        let store = &self.engine.store;
        let now = eefn::protocol::now_ms();
        let freshness = self.registry.scheduling_policy().freshness_seconds;
        let record = store.graph_read(graph)?.context("Unknown job graph")?;
        if record.status != GraphStatus::Proposed {
            bail!("Only a proposed job graph can be approved; nothing was approved")
        }
        // Every part's eef node must be able to take it when approved.
        for part in &record.spec.parts {
            crate::request_planning::live_peer(
                &self.node_server,
                &part.node_id,
                &part.capability,
                freshness,
            )
            .await
            .with_context(|| {
                format!(
                    "Part '{}' cannot be placed on its eef node now; nothing was approved",
                    part.part_id
                )
            })?;
        }
        store.graph_by_list(graph, by_list)?;
        store.graph_approve(graph, &uuid::Uuid::new_v4().to_string(), now)?;
        let driver = crate::job_graph_driver::GraphDriver {
            store: store.clone(),
            server: self.node_server.clone(),
            registry: self.registry.clone(),
            runtime_id: self.instance_id.clone(),
            commands: self.module_commands.clone(),
        };
        let graph_id = graph.to_owned();
        let task = tokio::spawn(async move {
            match driver.run(graph_id.clone()).await {
                Ok(status) => tracing::info!(%graph_id, ?status, "Job graph finished"),
                Err(error) => tracing::warn!(%graph_id, %error, "Job graph driver stopped"),
            }
        });
        self.background.lock().await.push(task);
        Ok(())
    }

    /// The commands of each connected node, and the modules that ask for work
    /// with the nodes they are on.
    pub async fn module_commands_now(
        &self,
    ) -> Result<(
        BTreeMap<String, BTreeSet<String>>,
        BTreeMap<String, BTreeSet<String>>,
    )> {
        let connected = self
            .node_server
            .registered_nodes()
            .await
            .into_keys()
            .collect();
        let nodes = self
            .node_server
            .peer_records(&connected)
            .await?
            .into_iter()
            .map(|(peer, _)| {
                let commands = eefn::module_commands::names(&peer.capabilities);
                (peer.node_id, commands)
            })
            .collect();
        let mut modules = BTreeMap::<String, BTreeSet<String>>::new();
        let offers = self.module_offers.read().unwrap_or_else(|p| p.into_inner());
        for (node, offers) in offers.iter() {
            for offer in offers {
                if offer
                    .permissions
                    .iter()
                    .any(|p| p == eefn::module_uses::JOBS)
                {
                    let on = modules.entry(offer.id.clone()).or_default();
                    on.insert(node.clone());
                }
            }
        }
        Ok((nodes, modules))
    }

    /// Local owner multi-PC job graph commands: review, one approval, withdrawal.
    pub async fn graphs_command(&self, request: crate::job_graph::GraphsRequest) -> Result<Value> {
        use crate::job_graph::{GraphStatus, GraphsCommand as C, Placement};
        if request.schema_version != 1 || request.expected_runtime_id != self.instance_id {
            bail!("job graph command schema or runtime does not match")
        }
        request.command.validate()?;
        let store = &self.engine.store;
        let now = eefn::protocol::now_ms();
        let freshness = self.registry.scheduling_policy().freshness_seconds;
        let mut stop_deliveries = Vec::new();
        let changed = match &request.command {
            C::Show { .. } | C::Output { .. } => false,
            C::Propose { graph, spec, .. } => {
                store.graph_propose(graph, spec, now)?;
                true
            }
            C::Approve { graph } => {
                self.approve_graph(graph, false).await?;
                true
            }
            C::Withdraw { graph } => {
                store.graph_withdraw(graph)?;
                true
            }
            C::Stop { graph } => {
                let (first, _, running) = store.graph_stop(graph, now)?;
                // One exact stop intent per running attempt, sent at once.
                let mut sends = tokio::task::JoinSet::new();
                for (part_id, grant) in running {
                    let server = self.node_server.clone();
                    sends.spawn(async move {
                        let receipt = server.stop_grant(&grant).await;
                        (part_id, grant, receipt)
                    });
                }
                while let Some(sent) = sends.join_next().await {
                    let (part_id, grant, receipt) = sent?;
                    let receipt = receipt
                        .inspect_err(|error| {
                            tracing::warn!(graph_id = %graph, %part_id, %error,
                                "Job graph part Stop unconfirmed; its effects remain unknown");
                        })
                        .ok();
                    store.graph_attempt_stop(
                        graph,
                        &grant.grant_id,
                        receipt.as_ref(),
                        eefn::protocol::now_ms(),
                    )?;
                    stop_deliveries.push(json!({"part_id":part_id,"attempt":grant.attempt,
                        "stop_confirmed":receipt.is_some(),
                        "cancellation_signalled":receipt.as_ref().map(|r| r.cancellation_signalled)}));
                }
                first
            }
        };
        let graphs = match &request.command {
            C::Show { graph: None } => store.graph_list(50)?,
            C::Show { graph: Some(graph) }
            | C::Propose { graph, .. }
            | C::Approve { graph }
            | C::Output { graph, .. }
            | C::Stop { graph } => {
                vec![store.graph_read(graph)?.context("Unknown job graph")?]
            }
            C::Withdraw { .. } => Vec::new(),
        };
        let trust = self.registry.node_trust();
        let mut placement = BTreeMap::new();
        for graph in graphs.iter().filter(|g| g.status == GraphStatus::Proposed) {
            for part in &graph.spec.parts {
                let available = crate::request_planning::live_peer(
                    &self.node_server,
                    &part.node_id,
                    &part.capability,
                    freshness,
                )
                .await
                .is_ok();
                placement.insert(
                    (graph.graph_id.clone(), part.part_id.clone()),
                    Placement {
                        available,
                        trust: trust.effective(&part.node_id).0,
                    },
                );
            }
        }
        let mut timelines = BTreeMap::new();
        for graph in &graphs {
            let timeline = self.engine.store.graph_timeline(&graph.graph_id)?;
            timelines.insert(graph.graph_id.clone(), timeline);
        }
        let mut report =
            crate::job_graph::report(&self.instance_id, &graphs, &placement, &timelines, changed);
        if matches!(request.command, C::Stop { .. }) {
            report["stop_deliveries"] = json!(stop_deliveries);
        }
        if let C::Output { graph, part } = &request.command {
            let attempts = graphs
                .first()
                .and_then(|g| g.parts.get(part))
                .context("Unknown graph part")?
                .attempts;
            let saved = if attempts == 0 {
                None
            } else {
                store.graph_part_report(graph, part, attempts)?
            };
            // A model part that asked for live output shows what it has
            // written so far, before its report arrives.
            let live = if attempts == 0 {
                None
            } else {
                store
                    .graph_part_grant(graph, part, attempts)?
                    .and_then(|grant| self.node_server.live_output(&grant))
            };
            report["output"] = json!({"part_id":part,"attempt":attempts,
                "success":saved.as_ref().map(|r| r["success"].clone()),
                "data":saved.as_ref().map(|r| r["data"].clone()),
                "error_code":saved.as_ref().map(|r| r["error_code"].clone()),
                "live_text":live});
        }
        Ok(report)
    }

    /// Owner-only standing grant commands from the local loopback API.
    pub async fn standing_grants_command(
        &self,
        request: crate::standing_grants::StandingGrantsRequest,
    ) -> Result<Value> {
        use crate::standing_grants::{StandingGrant, StandingGrantsCommand as C};
        if request.schema_version != 1 || request.expected_runtime_id != self.instance_id {
            bail!("standing grant command schema or runtime does not match")
        }
        request.command.validate()?;
        let store = &self.engine.store;
        let now = eefn::protocol::now_ms();
        let changed = match &request.command {
            C::Show {} => false,
            C::Add {
                principal,
                class,
                node,
                hours,
                max_runs,
            } => {
                if store
                    .principal_get(principal)?
                    .is_none_or(|p| p.state == crate::principals::State::Revoked)
                {
                    bail!("Standing grants need an existing, unrevoked principal")
                }
                store.standing_grant_add(&StandingGrant {
                    grant_id: uuid::Uuid::new_v4().to_string(),
                    principal_id: principal.clone(),
                    class: *class,
                    node_id: node.clone(),
                    created_ms: now,
                    expires_ms: now + hours * 3_600_000,
                    max_runs: *max_runs,
                    runs: 0,
                    revoked_ms: None,
                })?;
                true
            }
            C::Revoke { id } => store.grant_revoke(id, now)?,
            C::Auto { enable, .. } => {
                let (settings, _) = store.standing_grants()?;
                let safe = settings.safe.into_iter().collect::<Vec<_>>();
                store.auto_grant_settings_set(*enable, &safe, now)?
            }
            C::SafeList { classes, .. } => {
                let (settings, _) = store.standing_grants()?;
                store.auto_grant_settings_set(settings.enabled, classes, now)?
            }
        };
        // Withdraw the approval of every plan whose auto-grant stopped holding
        // and that has not started, by cancelling it like the owner's Stop.
        let mut withdrawn = Vec::new();
        if changed {
            let unheld = store.auto_grant_unheld_plans(now)?;
            withdrawn = self.withdraw_unstarted(unheld).await;
        }
        if changed {
            self.bus
                .publish(
                    "grant.changed",
                    json!({"command":request.command,"changed_ms":now}),
                )
                .await;
        }
        let (settings, grants) = store.standing_grants()?;
        let mut report = crate::standing_grants::report(
            &self.instance_id,
            &settings,
            &grants,
            &store.auto_grants_recent(50)?,
            now,
        );
        report["changed"] = json!(changed);
        report["withdrawn_plans"] = json!(withdrawn);
        Ok(report)
    }

    /// Cancel these auto-granted plans unless they have started, like the
    /// owner's Stop; returns the cancelled ones.
    async fn withdraw_unstarted(&self, plans: Vec<String>) -> Vec<String> {
        let mut withdrawn = Vec::new();
        for plan_id in plans {
            let Ok(plan) = self.engine.store.get(&plan_id) else {
                continue;
            };
            if plan.execution.is_some() || plan.status != crate::task::PlanStatus::Approved {
                continue;
            }
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            match self.engine.cancel_before(&plan_id, None, deadline).await {
                Ok(_) => withdrawn.push(plan_id),
                Err(error) => tracing::warn!(
                    plan_id,
                    %error,
                    "Could not withdraw an auto-granted plan; execution still refuses it"
                ),
            }
        }
        withdrawn
    }

    /// The network's log in words (crate::network_log).
    pub async fn network_log(&self, query: crate::network_log::Query) -> Result<Value> {
        let log = self
            .bus
            .log()
            .cloned()
            .context("this coordinator keeps no log")?;
        let world = self.world.summary().await;
        let devices = world["devices"].as_array().into_iter().flatten();
        let named = devices.filter_map(|device| {
            let text = |field: &str| device[field].as_str().map(str::to_owned);
            Some((text("node_id")?, text("name")?))
        });
        let roles = self.roles.load()?.roles.into_iter();
        let names = crate::network_log::Names {
            nodes: named.collect(),
            roles: roles.map(|role| (role.id, role.name)).collect(),
        };
        tokio::task::spawn_blocking(move || crate::network_log::read(&log, &query, &names)).await?
    }

    /// Change the roles (crate::roles). Work a role had approved and that has
    /// not started is cancelled when the PC that asked lost that yes.
    pub async fn change_roles(&self, change: &crate::roles::Change) -> Result<Vec<String>> {
        if let crate::roles::Change::Delete { id } = change {
            self.engine.store.invite_forget_role(id)?;
        }
        self.roles.change(change)?;
        self.bus.publish("roles.changed", json!(change)).await;
        self.withdraw_without_a_yes().await
    }

    /// Change the node groups (crate::node_groups). A group can say what its
    /// PCs may do, so leaving one can lose a yes like losing a role.
    pub async fn change_node_groups(
        &self,
        change: &crate::node_groups::Change,
    ) -> Result<(crate::node_groups::Groups, Vec<String>)> {
        use crate::node_groups::Change as C;
        if let C::Delete { id } = change {
            self.roles.forget_group(id)?;
            self.module_commands.forget_group(id)?;
        }
        let groups = self.node_groups.change(change)?;
        let withdrawn = match change {
            C::Delete { .. } | C::Add { .. } | C::Remove { .. } => {
                self.withdraw_without_a_yes().await?
            }
            _ => Vec::new(),
        };
        Ok((groups, withdrawn))
    }

    pub(crate) async fn withdraw_without_a_yes(&self) -> Result<Vec<String>> {
        let unheld = self
            .engine
            .store
            .role_granted_plans(eefn::protocol::now_ms())?
            .into_iter()
            .filter(|(_, node)| self.roles.allows_work(node).is_none())
            .map(|(plan, _)| plan)
            .collect();
        Ok(self.withdraw_unstarted(unheld).await)
    }

    /// Why a plan may not run for a principal limited to PCs whose own bypass
    /// switch is on; None when every part's PC says it is on right now.
    pub(crate) fn bypass_refusal(&self, plan: &crate::task::Plan) -> Option<String> {
        let trust = self.registry.node_trust();
        let Some(planning) = plan.planning.as_ref().filter(|p| !p.bindings.is_empty()) else {
            return Some("This principal's plan names no PC".into());
        };
        let off = |node: &&str| trust.bypass(node) != Some(true);
        let node = planning
            .bindings
            .iter()
            .map(|binding| binding.node_id.as_str())
            .find(off)?;
        Some(format!(
            "This principal may use only PCs whose bypass is on, and {node} does not say so"
        ))
    }

    /// What a principal limited to bypassed PCs may send: requests for exact
    /// PCs, and starting one. Anything else is refused before it is read.
    async fn limited_principal_check(&self, kind: &str, payload: &Value) -> Result<()> {
        match kind {
            "requests.concrete" => Ok(()),
            "requests.execute" => {
                let id = payload["id"].as_str().context("Request ID missing")?;
                match self.bypass_refusal(&self.engine.store.get(id)?) {
                    Some(reason) => bail!("{reason}; nothing was started"),
                    None => Ok(()),
                }
            }
            _ => bail!("This principal may only send requests.concrete and requests.execute"),
        }
    }

    /// After a limited principal's request saved a plan: remember the limit,
    /// and cancel the plan at once when a PC's bypass is not on.
    async fn limit_plan(&self, reply: &Value) -> Result<()> {
        let id = reply["plan"]["id"]
            .as_str()
            .context("No saved plan in the reply")?;
        let refusal = match self.engine.store.principal_plan_needs_bypass(id) {
            Ok(()) => self.bypass_refusal(&self.engine.store.get(id)?),
            Err(error) => Some(format!("The limit was not saved: {error}")),
        };
        let Some(reason) = refusal else {
            return Ok(());
        };
        if self.engine.store.get(id)?.execution.is_none() {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            self.engine.cancel_before(id, None, deadline).await?;
        }
        bail!("{reason}; the request was cancelled")
    }

    /// After a request saved a plan: approve that one plan when a role of the
    /// eef node allows work, or when a principal signed it and a standing
    /// grant or the enabled safe list covers every part. Any doubt
    /// leaves the plan waiting for the owner. The journal entry is written
    /// before the approval, so an approval never stands without it.
    async fn consider_auto_grant(
        &self,
        accepted: Option<&crate::principals::Accepted>,
        node_id: &str,
        reply: &Value,
    ) -> Value {
        self.auto_grant(accepted, node_id, reply)
            .await
            .unwrap_or_else(
                |error| json!({"granted":false,"reason":format!("Not auto-granted: {error}")}),
            )
    }

    async fn auto_grant(
        &self,
        accepted: Option<&crate::principals::Accepted>,
        node_id: &str,
        reply: &Value,
    ) -> Result<Value> {
        use crate::standing_grants::{AutoGrant, Decision, Part};
        {
            let plan_id = reply["plan"]["id"]
                .as_str()
                .context("No saved plan in the reply")?;
            let plan = self.engine.store.get(plan_id)?;
            if plan.status != crate::task::PlanStatus::AwaitingApproval || plan.approval.is_some() {
                return Ok(
                    json!({"granted":false,"reason":"The plan is not waiting for approval"}),
                );
            }
            let planning = plan
                .planning
                .as_ref()
                .context("The plan has no compiled source")?;
            if plan.tasks.len() != planning.bindings.len() {
                bail!("A part of the plan names no PC")
            }
            let trust = self.registry.node_trust();
            let parts = plan
                .tasks
                .iter()
                .zip(&planning.bindings)
                .map(|(task, binding)| Part {
                    capability: task.capability.clone(),
                    node_id: binding.node_id.clone(),
                    owner_controlled: trust.is_enforced()
                        && trust.effective(&binding.node_id)
                            == (
                                crate::node_trust::Trust::OwnerControlled,
                                crate::node_trust::Source::Recorded,
                            ),
                })
                .collect::<Vec<_>>();
            let now = eefn::protocol::now_ms();
            let principal = accepted.map_or("", |accepted| accepted.principal_id.as_str());
            let decision = if let Some(role) = self.roles.allows_work(node_id) {
                crate::standing_grants::decide_by_role(node_id, &role, &parts, now)
            } else if accepted.is_some() {
                let (settings, grants) = self.engine.store.standing_grants()?;
                crate::standing_grants::decide(principal, &parts, &grants, &settings, now)
            } else {
                Decision::Ask("No role allows it".into())
            };
            let (basis, classes, expires_ms) = match decision {
                Decision::Ask(reason) => return Ok(json!({"granted":false,"reason":reason})),
                Decision::Grant {
                    basis,
                    classes,
                    expires_ms,
                } => (basis, classes, expires_ms),
            };
            let valid_for_ms = expires_ms.saturating_sub(now);
            if valid_for_ms < crate::standing_grants::AUTO_MAX_EXECUTION_MS {
                return Ok(
                    json!({"granted":false,"reason":"The grant expires too soon to run anything"}),
                );
            }
            let record = AutoGrant {
                auto_grant_id: uuid::Uuid::new_v4().to_string(),
                principal_id: principal.into(),
                plan_id: plan_id.into(),
                basis,
                classes,
                approval_operation_id: uuid::Uuid::new_v4().to_string(),
                granted_ms: now,
                expires_ms: now + valid_for_ms,
                revoked_ms: None,
            };
            self.engine.store.auto_grant_record(&record)?;
            let approve = crate::request_planning::PlanningCommand::Approve {
                id: plan.plan_id.clone(),
                expected_revision: plan.revision,
                operation_id: record.approval_operation_id.clone(),
                plan_sha256: planning.plan_sha256.clone(),
                valid_for_ms,
                limits: eefn::grants::GrantLimits {
                    max_execution_ms: crate::standing_grants::AUTO_MAX_EXECUTION_MS,
                    max_result_bytes: crate::standing_grants::AUTO_MAX_RESULT_BYTES,
                },
            };
            if let Err(error) = self
                .planning_command(crate::request_planning::PlanningRequest {
                    schema_version: 1,
                    expected_runtime_id: self.instance_id.clone(),
                    command: approve,
                })
                .await
            {
                // A left-over row only ever refuses execution, never allows it.
                let _ = self.engine.store.auto_grant_withdraw(&record.auto_grant_id);
                return Err(error);
            }
            let approved = self.engine.store.get(plan_id)?;
            let approval = approved
                .approval
                .as_ref()
                .filter(|a| a.operation_id == record.approval_operation_id)
                .context("Approval was not retained")?;
            self.bus.publish("grant.auto", json!(record)).await;
            Ok(json!({"granted":true,"auto_grant":record,
                "approval_sha256":approval.approval_sha256,"revision":approved.revision}))
        }
    }

    /// Owner-only principal commands from the local loopback API.
    pub fn principals_command(
        &self,
        request: crate::principals::PrincipalsRequest,
    ) -> Result<Value> {
        if request.schema_version != 1 || request.expected_runtime_id != self.instance_id {
            bail!("principal command schema or runtime does not match")
        }
        crate::principals::command(
            &self.engine.store,
            &self.instance_id,
            &request.command,
            eefn::protocol::now_ms(),
        )
    }

    pub fn scheduling_status(&self) -> Result<Value> {
        self.scheduling_command(crate::scheduling::SchedulingRequest {
            schema_version: 1,
            expected_runtime_id: self.instance_id.clone(),
            command: crate::scheduling::SchedulingCommand::Show {},
        })
    }

    pub fn save_configuration(&self, mut value: Value) -> Result<()> {
        if !value.is_object() || !value["node"].is_object() {
            bail!("configuration and node settings must be objects")
        }
        self.config.edit_for_restart(|saved| {
            // Scheduling policy is owned by its typed commands too; stale
            // generic settings clients must not drop or rewrite applied limits.
            if let Some(policy) = saved.get("scheduling") {
                value["scheduling"] = policy.clone();
            } else {
                value
                    .as_object_mut()
                    .expect("validated object")
                    .remove("scheduling");
            }
            // Dedicated owner commands own authentication changes. Generic
            // settings saves must not provision/revoke/drop node credentials.
            if let Some(policy) = saved.pointer("/node/authentication") {
                value["node"]["authentication"] = policy.clone();
            } else if let Some(node) = value.get_mut("node").and_then(Value::as_object_mut) {
                node.remove("authentication");
            }
            if value.pointer("/node/psk").and_then(Value::as_str)
                == Some("__KEEP_EXISTING_SECRET__")
            {
                value["node"]["psk"] = saved["node"]["psk"].clone();
            }
            *saved = value;
            Ok(((), true))
        })?;
        self.pending_restart.store(true, Ordering::Relaxed);
        Ok(())
    }

    async fn start(self: &Arc<Self>, start_brain: bool) -> Result<()> {
        let mut background = self.background.lock().await;
        match self.node_names.load() {
            Ok(names) => self.world.set_display_names(names.names).await,
            Err(error) => tracing::warn!(%error, "eef node display names could not be read"),
        }
        match self
            .last_seen
            .load(&self.registry.node_trust().credentialed())
        {
            Ok(nodes) => {
                let mut listed = Vec::new();
                for (id, seen) in nodes {
                    self.registry
                        .node_trust()
                        .restore_history(&id, seen.history);
                    listed.push(seen.node);
                }
                self.world.restore(listed).await;
            }
            Err(error) => tracing::warn!(%error, "what nodes last said could not be read"),
        }
        self.sync_tiers();
        background.push(self.world.start(&self.bus));
        background.push(self.assistant.start_event_listener());
        background.push(self.start_node_event_listener());
        let chat = self.chat.clone();
        background.push(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(600));
            loop {
                ticker.tick().await;
                chat.expire(eefn::notifications::now_ms());
            }
        }));
        // Answer coordinator discovery on the local network, only when the
        // owner turned it on (docs/LAN-DISCOVERY.md).
        if self.config.bool("lan_discovery.enabled", false) {
            let answer = eefn::lan_discovery::Answer {
                schema_version: 1,
                coordinator_id: self.coordinator_id.clone(),
                name: eefn::setup::hostname().chars().take(64).collect(),
                node_port: self.node_server.port(),
            };
            background.push(tokio::spawn(async move {
                if let Err(error) = eefn::lan_discovery::serve(answer).await {
                    tracing::warn!(%error, "local network discovery stopped");
                }
            }));
        }
        if let Some(task) = self.update.start(self.bus.clone()) {
            background.push(task);
        }
        drop(background);
        self.node_server.start().await?;
        if start_brain {
            self.brain.start().await;
        }
        self.initialized.store(true, Ordering::SeqCst);
        self.background
            .lock()
            .await
            .push(self.automation_timers.start(self.clone())?);
        self.background.lock().await.push(self.start_link_monitor());
        self.background.lock().await.push(self.start_following());
        self.background.lock().await.push(self.start_transfer());
        self.background
            .lock()
            .await
            .push(crate::connect::start(self));
        if self.config.bool("coordinator.auto_takeover.enabled", false) {
            self.background
                .lock()
                .await
                .push(self.start_auto_takeover());
        }
        self.bus
            .publish(
                "runtime.started",
                json!({"version": crate::VERSION, "node_port": self.node_server.port()}),
            )
            .await;
        info!(capabilities = ?self.registry.all_capabilities(), "eef runtime initialized");
        Ok(())
    }

    /// Backup coordinator: take over by itself when a majority of the owner's
    /// named witnesses agree (crate::takeover::should_take_over).
    fn start_auto_takeover(self: &Arc<Self>) -> JoinHandle<()> {
        let runtime = Arc::downgrade(self);
        let witnesses = self.config.strings("coordinator.auto_takeover.witnesses");
        let delay_ms = self
            .config
            .u64("coordinator.auto_takeover.delay_seconds", 60)
            .clamp(10, 3600)
            * 1000;
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(5));
            loop {
                ticker.tick().await;
                let Some(runtime) = runtime.upgrade() else {
                    break;
                };
                let held = runtime.node_server.without_main_ms().await;
                let Ok(own) = runtime.epoch.load() else {
                    continue;
                };
                let seen = runtime.node_server.coordinator_epoch_seen();
                let now = eefn::notifications::now_ms();
                if !crate::takeover::should_take_over(&witnesses, &held, own.epoch, seen, delay_ms)
                {
                    continue;
                }
                match runtime.epoch.take_over(own.epoch, seen, now) {
                    Ok(record) => {
                        runtime
                            .node_server
                            .set_coordinator_epoch(&runtime.coordinator_id, record.epoch);
                        let told = runtime.node_server.announce_coordinator_epoch().await;
                        warn!(
                            epoch = record.epoch,
                            told, "took over as the active coordinator"
                        );
                        runtime
                            .bus
                            .publish(
                                "coordinator.takeover",
                                json!({"coordinator_id":runtime.coordinator_id,
                                    "epoch":record.epoch,"automatic":true}),
                            )
                            .await;
                    }
                    Err(error) => warn!(%error, "automatic takeover failed"),
                }
            }
        })
    }

    /// Ping each registered eef node every link_quality::INTERVAL and keep the
    /// results for the node report, the dashboard and placement.
    fn start_link_monitor(self: &Arc<Self>) -> JoinHandle<()> {
        let runtime = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(crate::link_quality::INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut counted = std::time::Instant::now();
            let mut rounds = 0_u32;
            // Once per connection, also when the eef node is too old to answer.
            let mut tried = std::collections::BTreeSet::new();
            loop {
                ticker.tick().await;
                let Some(runtime) = runtime.upgrade() else {
                    break;
                };
                runtime.traffic.add(
                    &eefn::notifications::local_date(),
                    runtime.node_server.take_traffic(),
                    counted.elapsed(),
                );
                counted = std::time::Instant::now();
                rounds = rounds.wrapping_add(1);
                if rounds.is_multiple_of(6)
                    && let Err(error) = runtime.traffic.save()
                {
                    warn!(%error, "data use could not be saved");
                }
                if rounds.is_multiple_of(6) {
                    runtime.keep_last_seen().await;
                }
                if let Some(node) = runtime.unmeasured_node(&mut tried).await {
                    let runtime = runtime.clone();
                    tokio::spawn(async move {
                        let most = crate::speed_test::SMALL_BYTES;
                        if let Err(error) = runtime.measure_speed(&node, most).await {
                            tracing::debug!(%error, %node, "speed not measured");
                        }
                    });
                }
                let nodes = runtime
                    .node_server
                    .registered_nodes()
                    .await
                    .into_keys()
                    .collect::<std::collections::BTreeSet<_>>();
                let trust = runtime.registry.node_trust().clone();
                trust.retain_links(&nodes);
                let pings = nodes.iter().map(|node| {
                    let server = &runtime.node_server;
                    async move {
                        let started = std::time::Instant::now();
                        let answer = server
                            .invoke_remote(
                                node,
                                "system.ping",
                                "run",
                                json!({}),
                                crate::link_quality::TIMEOUT,
                            )
                            .await;
                        let answered = answer.is_ok_and(|value| value["success"] == true);
                        (
                            node,
                            answered.then(|| started.elapsed().as_secs_f64() * 1000.0),
                        )
                    }
                });
                for (node, rtt_ms) in futures_util::future::join_all(pings).await {
                    trust.record_ping(node, rtt_ms);
                }
            }
        })
    }

    fn start_node_event_listener(self: &Arc<Self>) -> JoinHandle<()> {
        self.node_event_listener(self.node_server.subscribe())
    }

    fn node_event_listener(
        self: &Arc<Self>,
        mut events: tokio::sync::broadcast::Receiver<NodeEvent>,
    ) -> JoinHandle<()> {
        let runtime = self.clone();
        tokio::spawn(async move {
            runtime.reconcile_node_states().await;
            loop {
                match events.recv().await {
                    Ok(NodeEvent::Registered(message)) => {
                        if let Some(id) = message["node_id"].as_str()
                            && message["gateway_registration_refresh"] != json!(true)
                        {
                            runtime.chat_wake_all().await;
                            runtime.store_wake_all().await;
                            let runtime = runtime.clone();
                            let id = id.to_owned();
                            tokio::spawn(async move {
                                if let Err(error) = runtime.share_network_sound(&id).await {
                                    tracing::debug!(%error, node = %id, "network sound not shared");
                                }
                                // Presets on connect, only when the owner turned it on.
                                let apply = runtime
                                    .node_groups
                                    .load()
                                    .is_ok_and(|groups| groups.apply_on_connect);
                                if apply {
                                    if let Err(error) = runtime.apply_node_groups(Some(&id)).await {
                                        tracing::debug!(%error, node = %id, "presets not applied");
                                    }
                                }
                            });
                        }
                        if let Some(id) = message["node_id"].as_str() {
                            // Same-session metadata/capacity refreshes update
                            // observers, not connection-triggered automation.
                            runtime
                                .sync_node_state(
                                    id,
                                    message["gateway_registration_refresh"] != json!(true),
                                )
                                .await;
                        }
                    }
                    Ok(NodeEvent::Heartbeat(message)) => {
                        if let Some(id) = message["node_id"].as_str() {
                            if let Some((heartbeat, received)) =
                                runtime.node_server.timed_node_heartbeat(id).await
                            {
                                runtime
                                    .on_node_heartbeat(heartbeat, Some(received), true)
                                    .await;
                            }
                        }
                    }
                    Ok(NodeEvent::Submission(message)) => {
                        let mut submissions = runtime.submissions.lock().await;
                        while submissions.try_join_next().is_some() {}
                        if submissions.len() >= 128 {
                            let _=runtime.node_server.send_submission_reply(&message,json!({"type":"submission_result","id":message["id"],"success":false,"error":"Network is busy. This request was not started."})).await;
                            continue;
                        }
                        let worker = runtime.clone();
                        submissions.spawn(async move { worker.on_node_submission(message).await });
                    }
                    Ok(NodeEvent::Down(node_id)) => {
                        runtime.sync_node_state(&node_id, true).await;
                        runtime.chat_wake_all().await;
                    }
                    Ok(NodeEvent::GrantAccepted(_)) => {} // Direct durable observers own grant checkpoints; this broadcast is informational only.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                        let _ = runtime.node_event_loss_count.fetch_update(
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                            |value| Some(value.saturating_add(count)),
                        );
                        warn!(
                            count,
                            "node event listener lagged; reconciling live state without replaying submissions"
                        );
                        runtime.reconcile_node_states().await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }

    async fn sync_node_state(&self, node_id: &str, publish_registration: bool) {
        match self.node_server.node_state(node_id).await {
            Some(snapshot) => self.apply_node_state(snapshot, publish_registration).await,
            None => self.on_node_down(node_id, publish_registration).await,
        }
    }

    async fn apply_node_state(
        &self,
        snapshot: eefn::server::NodeStateSnapshot,
        publish_registration: bool,
    ) {
        if snapshot.heartbeat.is_none()
            && let Some(node_id) = snapshot.registration["node_id"].as_str()
        {
            self.model_registry.clear_memory(node_id);
        }
        self.on_node_register(snapshot.registration, publish_registration)
            .await;
        if let Some(heartbeat) = snapshot.heartbeat {
            self.on_node_heartbeat(
                heartbeat,
                snapshot.heartbeat_received_at,
                publish_registration,
            )
            .await;
        }
    }

    async fn reconcile_node_states(&self) {
        let snapshots = self.node_server.node_states().await;
        let mut known = self
            .registry
            .all_providers()
            .into_iter()
            .map(|p| p.node_id)
            .chain(self.model_registry.node_ids())
            .collect::<std::collections::BTreeSet<_>>();
        known.remove("local");
        for node_id in known.into_iter().filter(|id| !snapshots.contains_key(id)) {
            // Consult live state again: a reconnect may have happened while
            // prior observer updates yielded. Old events cannot undo new state.
            self.sync_node_state(&node_id, false).await;
        }
        for node_id in snapshots.keys() {
            self.sync_node_state(node_id, false).await;
        }
        let _ = self.node_state_reconciliation_count.fetch_update(
            Ordering::Relaxed,
            Ordering::Relaxed,
            |value| Some(value.saturating_add(1)),
        );
        self.bus
            .publish(
                "node.state_reconciled",
                json!({"registered_node_count":snapshots.len(),
            "submissions_replayed":false}),
            )
            .await;
    }

    async fn on_node_register(&self, message: Value, publish_registration: bool) {
        let Some(node_id) = message
            .get("node_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        let name = message
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(node_id);
        let specs = node_specs(message.get("specs"));
        let capabilities = message
            .get("capabilities")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut providers = Vec::new();
        for value in &capabilities {
            let Some(capability) = value.as_str() else {
                continue;
            };
            providers.push(CapabilityProvider {
                capability: capability.into(),
                action: "*".into(),
                node_id: node_id.into(),
                node_name: name.into(),
                version: message
                    .get("version")
                    .and_then(Value::as_str)
                    .unwrap_or("1.0")
                    .into(),
                properties: json!({"area":message.pointer("/metadata/area"),"resources":message.pointer("/metadata/resources")}),
                node_specs: specs.clone(),
                load: 0.0,
                latency_ms: 0.0,
                priority: 0,
                healthy: true,
                in_flight: 0,
                max_concurrent: 0,
                last_heartbeat_ms: message["gateway_received_ms"].as_u64().unwrap_or(0),
            });
        }
        self.registry.refresh_node(node_id, providers);
        let models = message
            .get("models")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if let Err(error) = self.model_registry.register_snapshot(
            node_id,
            models,
            message.get("model_request_admission"),
        ) {
            warn!(%error, "invalid registered model snapshot");
        }
        self.publish_or_observe_node(
                    "node.connected",
                    json!({"node_id": node_id, "name": name, "capabilities": capabilities,"specs":message.get("specs"),"models":message.get("models"),"metadata":message.get("metadata"),"network":message.get("network")}),
                    publish_registration,
                )
                .await;
        self.on_model_state(node_id, &message, publish_registration)
            .await;
    }

    /// Record a node's live model state and publish `model.state` when it
    /// changed. Snapshots older than the last one of the session are ignored.
    async fn on_model_state(&self, node_id: &str, message: &Value, publish: bool) {
        let snapshot = match eefn::model_state::Snapshot::from_registration(message) {
            None => return,
            Some(Ok(snapshot)) => snapshot,
            Some(Err(error)) => {
                warn!(%error, node_id, "invalid model state ignored");
                return;
            }
        };
        // The gateway marks refreshes on the same session; anything else
        // (a new session or a state repair) starts a new sequence.
        let new_session = message["gateway_registration_refresh"] != true;
        let outcome =
            self.model_states
                .lock()
                .expect("model states")
                .apply(node_id, &snapshot, new_session);
        if publish && outcome == eefn::model_state::Outcome::Changed {
            self.bus
                .publish(
                    "model.state",
                    json!({"node_id":node_id,"seq":snapshot.seq,"models":snapshot.models}),
                )
                .await;
        }
    }

    /// A client's tier change, carried by an eef node. Counted as the
    /// client's only with a principal signature and an active
    /// `node_rating` standing grant; never as the owner's.
    async fn client_rating(
        &self,
        accepted: Option<crate::principals::Accepted>,
        payload: &Value,
    ) -> Result<Value> {
        use crate::node_ratings::{Caller, Change};
        let Some(accepted) = accepted else {
            bail!("A tier change needs a principal signature")
        };
        let change: Change = serde_json::from_value(payload.clone())?;
        let node = match &change {
            Change::Set { node_id, .. } | Change::Clear { node_id } => node_id,
            Change::Policy(_) => bail!("only the owner changes the rating policy"),
        };
        let now = eefn::protocol::now_ms();
        let (_, grants) = self.engine.store.standing_grants()?;
        if !crate::node_ratings::granted(&grants, &accepted.principal_id, node, now) {
            bail!(
                "{} has no node_rating grant for {node}",
                accepted.principal_id
            )
        }
        let caller = Caller::Client {
            principal_id: accepted.principal_id.clone(),
        };
        let saved = self.node_ratings.change(&change, &caller, now)?;
        self.sync_tiers();
        let event = json!({"change": change, "by": accepted.principal_id});
        self.bus.publish("node.rating_changed", event).await;
        Ok(json!({"schema_version": 1, "override": saved.overrides.get(node)}))
    }

    /// Give placement the effective tiers (crate::node_ratings).
    pub fn sync_tiers(&self) {
        let ranks = self
            .node_ratings
            .tiers()
            .into_iter()
            .map(|(id, tier)| (id, crate::node_ratings::rank(Some(tier))))
            .collect();
        self.registry.node_trust().set_tier_ranks(ranks);
    }

    async fn publish_or_observe_node(&self, topic: &str, data: Value, publish: bool) {
        if publish {
            self.bus.publish(topic, data).await;
        } else {
            // State repair must not replay connection/metric triggers into
            // automation. Update the observer directly without a bus callback.
            self.world
                .apply(crate::event::Event {
                    topic: topic.into(),
                    data,
                    timestamp_ms: eefn::protocol::now_ms(),
                })
                .await;
        }
    }

    async fn on_node_heartbeat(&self, message: Value, received: Option<Instant>, publish: bool) {
        let Some(node_id) = message
            .get("node_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        let load = message.get("load").cloned().unwrap_or_else(|| json!({}));
        let combined = load
            .get("cpu")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .max(load.get("ram").and_then(Value::as_f64).unwrap_or(0.0));
        let collection_ms = message
            .get("latency_ms")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let specs = message.get("specs").map(|value| node_specs(Some(value)));
        self.registry.update_metrics_at(
            node_id,
            combined,
            collection_ms,
            specs,
            message["gateway_received_ms"].as_u64().unwrap_or(0),
        );
        let memory = received
            .zip(
                message
                    .get("memory_availability")
                    .and_then(eefn::protocol::MemoryAvailability::from_value),
            )
            .map(|(received, sample)| {
                (
                    sample.available_bytes,
                    received + Duration::from_secs(self.node_freshness_seconds()),
                )
            });
        self.model_registry
            .update_heartbeat(node_id, combined, memory);
        // A node that sends no activity (0.4 nodes) is never treated as busy.
        let activity = message
            .get("local_activity")
            .and_then(eefn::local_activity::LocalActivity::from_value)
            .unwrap_or_else(eefn::local_activity::LocalActivity::idle);
        self.registry.node_trust().set_displays(
            node_id,
            message.get("displays").and_then(eefn::displays::from_value),
        );
        self.registry
            .node_trust()
            .set_bypass(node_id, message["bypass"].as_bool());
        self.registry.node_trust().set_cuda(
            node_id,
            message
                .get("gpus")
                .and_then(eefn::gpu_sensors::from_value)
                .and_then(|gpus| gpus.cuda_driver),
        );
        self.module_commands
            .heard(node_id, message.get("module_commands"));
        if let Some(offers) = message
            .get("module_offers")
            .and_then(eefn::module_offers::from_value)
        {
            self.module_offers
                .write()
                .unwrap_or_else(|p| p.into_inner())
                .insert(node_id.to_string(), offers);
        }
        let hardware = crate::node_ratings::Hardware::from_heartbeat(&message);
        if let Some(tier) = self.node_ratings.observe(node_id, hardware) {
            self.sync_tiers();
            let data = json!({"node_id": node_id, "auto_tier": tier, "source": "eef"});
            self.publish_or_observe_node("node.rating_changed", data, publish)
                .await;
        }
        if self.registry.node_trust().set_activity(node_id, &activity) {
            self.publish_or_observe_node(
                "node.local_activity",
                json!({"node_id": node_id, "busy": activity.busy, "reasons": activity.reasons}),
                publish,
            )
            .await;
        }
        let now = eefn::protocol::now_ms();
        let telemetry = crate::world::heartbeat_telemetry(&message, now);
        let percent = |v: Option<f64>| {
            v.filter(|v| v.is_finite())
                .map(|v| (v * 10.0).round() / 10.0)
        };
        let ram = telemetry["ram_used_bytes"]
            .as_f64()
            .zip(telemetry["ram_total_bytes"].as_f64().filter(|t| *t > 0.0))
            .map(|(used, total)| used * 100.0 / total);
        self.registry.node_trust().record_usage(
            node_id,
            (
                now,
                percent(telemetry["cpu"].as_f64().map(|c| c * 100.0)),
                percent(ram),
                percent(
                    telemetry["gpus"]["gpus"][0]["util_percent"]
                        .as_f64()
                        .or_else(|| telemetry["local_usage"]["gpu_percent"].as_f64()),
                ),
                percent(telemetry["gpus"]["gpus"][0]["temp_c"].as_f64()),
            ),
        );
        self.publish_or_observe_node(
            "node.updated",
            json!({"node_id": node_id, "load": combined, "latency_ms": collection_ms,
                "telemetry": telemetry}),
            publish,
        )
        .await;
    }

    async fn on_node_down(&self, node_id: &str, publish: bool) {
        self.registry.node_trust().clear_activity(node_id);
        self.model_states
            .lock()
            .expect("model states")
            .remove(node_id);
        self.registry.unregister_node(node_id);
        self.model_registry.remove_node(node_id);
        self.publish_or_observe_node("node.disconnected", json!({"node_id": node_id}), publish)
            .await;
    }

    pub(crate) async fn disclosed_interpretation_capabilities(
        &self,
        origin: &str,
    ) -> Result<Vec<String>> {
        self.discovery
            .interpretation_capabilities(origin, &self.node_server)
            .await
    }
    pub(crate) async fn interpreter_participant_context(
        &self,
        origin: &str,
        provider: &str,
    ) -> Result<(Vec<String>, u64)> {
        let disclosed = self
            .discovery
            .planning_nodes(origin, &self.node_server)
            .await?;
        if !disclosed.contains(provider) {
            bail!("Interpreter provider is outside directional disclosure")
        }
        Ok((
            self.discovery
                .interpretation_capabilities(origin, &self.node_server)
                .await?,
            self.discovery.freshness_seconds,
        ))
    }
    pub(crate) async fn disclosed_planning_nodes(
        &self,
        origin: &str,
    ) -> Result<std::collections::BTreeSet<String>> {
        self.discovery
            .planning_nodes(origin, &self.node_server)
            .await
    }

    pub(crate) async fn disclosed_audio_endpoint(
        &self,
        origin: &str,
        node: &str,
    ) -> Result<eefn::audio_submission::EndpointResources> {
        if !self.disclosed_planning_nodes(origin).await?.contains(node) {
            anyhow::bail!("Audio node unavailable or not authorized")
        }
        self.node_server
            .audio_authoring_resources(node, self.discovery.freshness_seconds)
            .await
    }

    async fn on_node_submission(&self, message: Value) {
        let Some(node_id) = message
            .get("node_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return;
        };
        let Some(id) = message.get("id").and_then(Value::as_str).map(str::to_owned) else {
            return;
        };
        let context: eefn::context::RequestContext =
            match serde_json::from_value(message["request_context"].clone()) {
                Ok(context) => context,
                Err(error) => {
                    warn!(%error,"submission missing authenticated origin");
                    return;
                }
            };
        let kind = message
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("message");
        // Who chats when is nobody else's to see, and a file or a shared store
        // is many of these.
        // Nor who asks whose model when.
        if !kind.starts_with("chat.")
            && !kind.starts_with("store.")
            && !kind.starts_with("lend.")
            && kind != eefn::backup_setup::SETUP
            && kind != eefn::backup_setup::VIEW
            && kind != eefn::backup_setup::HANDOVER
            && kind != eefn::submission::LOG
            && kind != eefn::leaving::LEAVING
            && kind != eefn::module_link::NODES
        {
            self.bus
                .publish(
                    "node.submission",
                    json!({"node_id": node_id, "id": id, "kind": message.get("kind"),"request_context":context}),
                )
                .await;
        }
        // A principal signature is checked before anything else; a refused
        // one stops the submission. It adds who asked, never permission.
        let credential_transport = message["credential_transport"] == true;
        let principal = crate::principals::verify_submission(
            &self.engine.store,
            &message,
            &node_id,
            credential_transport,
            eefn::protocol::now_ms(),
        );
        // A signature cannot do more than the roles of the PC it comes from.
        let principal = self
            .roles
            .check(&node_id, kind, &message["payload"])
            .and(principal);
        let limited = match &principal {
            Ok(Some(accepted)) => self
                .engine
                .store
                .principal_get(&accepted.principal_id)
                .map(|p| p.is_none_or(|p| p.needs_bypass)),
            _ => Ok(false),
        };
        let result = match (kind, principal) {
            (_, Err(error)) => Err(error),
            (eefn::principal::ENROLL_KIND, Ok(Some(_))) => Err(anyhow::anyhow!(
                "Principal enrollment is never signed by a principal"
            )),
            (crate::node_ratings::SUBMISSION_KIND, Ok(accepted))
                if matches!(limited, Ok(false)) =>
            {
                self.client_rating(accepted, &message["payload"]).await
            }
            (_, Ok(accepted)) => {
                if let Some(accepted) = &accepted {
                    self.bus.publish("principal.request", json!(accepted)).await;
                }
                let allowed = match &limited {
                    Ok(true) => {
                        self.limited_principal_check(kind, &message["payload"])
                            .await
                    }
                    Ok(false) => Ok(()),
                    Err(error) => Err(anyhow::anyhow!("Principal not read: {error}")),
                };
                // Boxed: these futures are large, and inlining them grows every
                // caller's state machine.
                let mut result = match allowed {
                    Ok(()) => {
                        Box::pin(self.submission_result(
                            kind,
                            &message,
                            &node_id,
                            &context,
                            credential_transport,
                        ))
                        .await
                    }
                    Err(error) => Err(error),
                };
                if matches!(limited, Ok(true))
                    && kind == "requests.concrete"
                    && let Ok(value) = &result
                    && let Err(error) = Box::pin(self.limit_plan(value)).await
                {
                    result = Err(error);
                }
                match (result, &accepted) {
                    (Ok(mut value), Some(accepted)) if kind == "requests.concrete" => {
                        value["auto_grant"] =
                            Box::pin(self.consider_auto_grant(Some(accepted), &node_id, &value))
                                .await;
                        Ok(value)
                    }
                    // The reply keeps its exact shape; the plan shows the yes.
                    (Ok(value), accepted)
                        if matches!(
                            kind,
                            "requests.concrete"
                                | "requests.camera"
                                | "requests.microphone"
                                | "requests.audio"
                        ) && self.roles.allows_work(&node_id).is_some() =>
                    {
                        let outcome =
                            Box::pin(self.consider_auto_grant(accepted.as_ref(), &node_id, &value))
                                .await;
                        if outcome["granted"] != true {
                            tracing::debug!(%node_id, reason = %outcome["reason"], "a role did not approve a plan");
                        }
                        Ok(value)
                    }
                    (result, _) => result,
                }
            }
        };
        let Some(response) = origin_submission_reply(&id, result) else {
            warn!(%node_id, %id, "Request persistence outcome unconfirmed; origin must inspect its original receipt; no refusal or replay sent");
            return;
        };
        if let Err(error) = self
            .node_server
            .send_submission_reply(&message, response)
            .await
        {
            warn!(%node_id, %error, "could not return submission result to originating node");
        }
    }

    async fn submission_result(
        &self,
        kind: &str,
        message: &Value,
        node_id: &str,
        context: &eefn::context::RequestContext,
        credential_transport: bool,
    ) -> Result<Value> {
        let context = context.clone();
        match kind {
            eefn::principal::ENROLL_KIND => crate::principals::enroll(
                &self.engine.store,
                node_id,
                credential_transport,
                &message["payload"],
                eefn::protocol::now_ms(),
            ),
            "automations.command" => {
                match serde_json::from_value::<eefn::automation::AutomationCommand>(
                    message["payload"].clone(),
                ) {
                    Ok(command)
                        if command
                            .receipt()
                            .is_none_or(|id| id == context.request_id()) =>
                    {
                        self.engine
                            .store
                            .automation_command(command, Some(context.origin_node()))
                    }
                    _ => Err(anyhow::anyhow!(
                        "Invalid automation command or receipt; no timer or execution"
                    )),
                }
            }
            "message" => Err(anyhow::anyhow!(
                "Legacy message execution is retired. Interpret through the running node and save a reviewed request; no keyword, model or workload fallback."
            )),
            "requests.intent" => {
                crate::request_intent::save_bounded(
                    &self.engine,
                    message["payload"].clone(),
                    &context,
                )
                .await
            }
            "requests.interpreter" => {
                match serde_json::from_value::<eefn::interpreter_command::WireRequest>(
                    message["payload"].clone(),
                ) {
                    Ok(request) => {
                        self.origin_interpreter_command(
                            request,
                            &context,
                            message["gateway_session_id"].as_str().unwrap_or(""),
                        )
                        .await
                    }
                    Err(_) => Err(anyhow::anyhow!(
                        "Invalid reference-only interpreter command"
                    )),
                }
            }
            "requests.interpreter_recovery" => {
                match serde_json::from_value::<eefn::interpreter_recovery_command::WireRequest>(
                    message["payload"].clone(),
                ) {
                    Ok(request) => {
                        self.origin_interpreter_recovery_command(
                            request,
                            &context,
                            message["gateway_session_id"].as_str().unwrap_or(""),
                        )
                        .await
                    }
                    Err(_) => Err(anyhow::anyhow!(
                        "Invalid reference-only interpreter recovery command"
                    )),
                }
            }
            "requests.interpretation_claim" => {
                crate::request_interpretation::claim_command_before(
                    &self.engine,
                    message["payload"].clone(),
                    &context,
                    crate::request_submission::journal_deadline(),
                )
                .await
            }
            "requests.interpretation_promote" => {
                match self
                    .discovery
                    .interpretation_capabilities(context.origin_node(), &self.node_server)
                    .await
                {
                    // The journal phase gets its own bound after disclosure is
                    // observed; currency is rechecked under the journal.
                    Ok(capabilities) => {
                        crate::request_interpretation::promote_command_before(
                            &self.engine,
                            message["payload"].clone(),
                            &context,
                            capabilities,
                            crate::request_submission::journal_deadline(),
                        )
                        .await
                    }
                    Err(error) => Err(error),
                }
            }
            "requests.review" => {
                match self
                    .discovery
                    .interpretation_capabilities(context.origin_node(), &self.node_server)
                    .await
                {
                    Ok(capabilities) => crate::request_review::review(
                        message["payload"].clone(),
                        &context,
                        &capabilities,
                    ),
                    Err(error) => Err(error),
                }
            }
            "requests.draft_get" => {
                self.engine
                    .inspect_request_draft(message["payload"].clone(), context)
                    .await
            }
            "requests.open"
            | "requests.draft_answer"
            | "requests.draft_revise"
            | "requests.draft_resolve" => {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                // Answers do not need currently available executors.
                // Only a new/revised proposal needs a fresh network vocabulary.
                let capabilities = if matches!(
                    kind,
                    "requests.open" | "requests.draft_revise" | "requests.draft_resolve"
                ) {
                    tokio::time::timeout_at(
                        deadline,
                        self.discovery
                            .interpretation_capabilities(context.origin_node(), &self.node_server),
                    )
                    .await
                    .unwrap_or_else(|_| {
                        Err(anyhow::anyhow!(
                            "Review vocabulary deadline elapsed; no review write admitted"
                        ))
                    })
                } else {
                    Ok(Vec::new())
                };
                match capabilities {
                    Ok(capabilities) => {
                        self.engine
                            .mutate_request_draft_before(
                                kind,
                                message["payload"].clone(),
                                context,
                                capabilities,
                                deadline,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                }
            }
            "requests.capabilities" => {
                #[derive(serde::Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Empty {}
                match serde_json::from_value::<Empty>(message["payload"].clone()) {
                    Ok(_) => self
                        .discovery
                        .interpretation_capabilities(context.origin_node(), &self.node_server)
                        .await
                        .map(|capabilities| {
                            json!(eefn::interpretation::CapabilityContext {
                                schema_version: 1,
                                report_type: "coordinator_interpretation_context".into(),
                                request_context: context.clone(),
                                capabilities,
                                freshness_seconds: self.discovery.freshness_seconds,
                                execution_authorized: false,
                                direct_access_authorized: false,
                            })
                        }),
                    Err(_) => Err(anyhow::anyhow!("Invalid interpretation context query")),
                }
            }
            "requests.planning" => {
                match serde_json::from_value::<eefn::request_planning::PlanningCommand>(
                    message["payload"].clone(),
                ) {
                    Ok(command) => self.origin_planning_command(command, &context).await,
                    Err(_) => Err(anyhow::anyhow!(
                        "Invalid origin planning command; approval is not available"
                    )),
                }
            }
            "requests.preparation_checkpoint" => {
                match serde_json::from_value::<eefn::request_preparation::PreparationCheckpoint>(
                    message["payload"].clone(),
                ) {
                    Ok(checkpoint) => {
                        self.origin_preparation_checkpoint(checkpoint, &context)
                            .await
                    }
                    Err(_) => Err(anyhow::anyhow!(
                        "Invalid source-bound preparation checkpoint"
                    )),
                }
            }
            "requests.camera" => {
                match serde_json::from_value::<eefn::camera_submission::CameraInput>(
                    message["payload"].clone(),
                ) {
                    Ok(input) => self.origin_camera_request(input, &context).await,
                    Err(_) => Err(anyhow::anyhow!("Invalid typed camera source")),
                }
            }
            "requests.microphone" => match serde_json::from_value::<
                eefn::microphone_submission::MicrophoneInput,
            >(message["payload"].clone())
            {
                Ok(input) => self.origin_microphone_request(input, &context).await,
                Err(_) => Err(anyhow::anyhow!("Invalid typed microphone source")),
            },
            "requests.audio" => match serde_json::from_value::<eefn::audio_submission::AudioInput>(
                message["payload"].clone(),
            ) {
                Ok(input) => self.origin_audio_request(input, &context).await,
                Err(_) => Err(anyhow::anyhow!("Invalid typed audio source")),
            },
            "requests.concrete" => {
                match serde_json::from_value::<eefn::request_submission::ConcreteInput>(
                    message["payload"].clone(),
                ) {
                    Ok(input) => self.origin_concrete_request(input, &context).await,
                    Err(_) => Err(anyhow::anyhow!("Invalid caller-supplied concrete request")),
                }
            }
            // An answer to a notice this coordinator sent (`eef notify`),
            // kept in the event log as node.notice_answered.
            "notices.answer" => {
                let answer: eefn::notifications::Answer =
                    serde_json::from_value(message["payload"].clone())
                        .context("Invalid notice answer")?;
                answer.validate()?;
                self.bus
                    .publish(
                        "node.notice_answered",
                        json!({"node_id":node_id,"notice_id":answer.notice_id,
                            "title":answer.title,"choice":answer.reply.choice,
                            "text":answer.reply.text,"at_ms":answer.reply.at_ms}),
                    )
                    .await;
                Ok(json!({"schema_version":1,"received":true}))
            }
            // Where a request this coordinator sent stands at the eef node
            // that asked its person (docs/REMOTE-SETTINGS.md).
            "remote.status" => {
                let status: eefn::remote_requests::Status =
                    serde_json::from_value(message["payload"].clone())
                        .context("Invalid request status")?;
                status.validate()?;
                self.bus
                    .publish(
                        "node.remote_request",
                        json!({"node_id":node_id,"request_id":status.request_id,
                            "action":status.action,"summary":status.summary,
                            "state":status.state,"applied":status.applied,
                            "error":status.error,"at_ms":status.at_ms}),
                    )
                    .await;
                if status.state == "asked" {
                    self.alert_owner(node_id, &status).await;
                }
                Ok(json!({"schema_version":1,"received":true}))
            }
            // Shown until it is back, or until the time has passed and it is still here.
            eefn::leaving::LEAVING => {
                let leaving: eefn::leaving::Leaving =
                    serde_json::from_value(message["payload"].clone())?;
                leaving.validate()?;
                if !self.world.leaves(node_id, &leaving).await {
                    self.bus
                        .publish(
                            eefn::leaving::LEAVING,
                            json!({"node_id": node_id, "why": leaving.why, "in_s": leaving.in_s}),
                        )
                        .await;
                }
                Ok(json!({"schema_version":1,"received":true}))
            }
            // For a module that may know it, on one of the owner's own nodes.
            eefn::module_link::NODES => {
                let policy = self.node_server.authentication_policy();
                let trust = self.registry.node_trust();
                let own = |id: &str| {
                    matches!(policy.credentials.get(id), Some(Some(_)))
                        && trust.trust(id) == crate::node_trust::Trust::OwnerControlled
                };
                if !credential_transport || !own(node_id) {
                    bail!("only the owner's own eef nodes see how the nodes are")
                }
                Ok(crate::node_status::shown(&self.world.summary().await, own))
            }
            // Asked for by the page of a node, so a role that says no is an
            // answer and no error.
            eefn::submission::LOG => {
                if !credential_transport {
                    bail!("only an eef node with its own key can read the log")
                }
                if !self.roles.may_read_log(node_id)? {
                    return Ok(json!({"schema_version": 1, "allowed": false}));
                }
                self.network_log(serde_json::from_value(message["payload"].clone())?)
                    .await
            }
            // What a module there asks for. The lists decide whether it is
            // refused, waits for the owner or starts.
            eefn::module_work::WORK => {
                let policy = self.node_server.authentication_policy();
                let known = matches!(policy.credentials.get(node_id), Some(Some(_)));
                if !credential_transport || !known {
                    bail!(crate::module_commands::NO)
                }
                let ask = serde_json::from_value(message["payload"].clone())
                    .map_err(|_| anyhow::anyhow!("Invalid request for work"))?;
                let now = eefn::protocol::now_ms();
                let (nodes, _) = self.module_commands_now().await?;
                let lists = &self.module_commands;
                let (answer, start) = crate::module_work::answer(
                    &self.engine.store,
                    node_id,
                    ask,
                    lists,
                    &nodes,
                    now,
                )?;
                if let Some(graph) = start {
                    // When it cannot start now, it waits for the owner.
                    if let Err(error) = self.approve_graph(&graph, true).await {
                        tracing::info!(%graph, %error, "a module's job waits for the owner");
                    }
                }
                Ok(answer)
            }
            kind if kind.starts_with("lend.") => {
                self.lend_submission(
                    kind,
                    node_id,
                    credential_transport,
                    message["payload"].clone(),
                )
                .await
            }
            eefn::backup_setup::SETUP => {
                self.backup_setup(node_id, credential_transport, &message["payload"])
            }
            eefn::backup_setup::HANDOVER => {
                self.handover_submission(node_id, credential_transport, &message["payload"])
                    .await
            }
            eefn::backup_setup::VIEW => {
                self.backup_view(node_id, credential_transport, &message["payload"])
                    .await
            }
            kind if kind.starts_with("store.") => {
                self.store_submission(
                    kind,
                    node_id,
                    credential_transport,
                    message["payload"].clone(),
                )
                .await
            }
            kind if kind.starts_with("chat.") => {
                self.chat_submission(
                    kind,
                    node_id,
                    credential_transport,
                    message["payload"].clone(),
                )
                .await
            }
            "network.peers" => {
                self.discovery
                    .view(
                        context.origin_node(),
                        message["payload"].clone(),
                        &self.node_server,
                    )
                    .await
            }
            "requests.abandon" => {
                match serde_json::from_value::<eefn::request_abandon::AbandonCommand>(
                    message["payload"].clone(),
                ) {
                    Ok(command) if command.operation_id == context.request_id() => {
                        self.abandon_request(command, Some(context.origin_node()))
                            .await
                    }
                    _ => Err(anyhow::anyhow!(
                        "Abandonment receipt does not match authenticated origin"
                    )),
                }
            }
            "requests.stop_receipt" => {
                match serde_json::from_value::<eefn::request_stop_receipt::Command>(
                    message["payload"].clone(),
                ) {
                    Ok(command) => {
                        self.inspect_request_stop_receipt(command, Some(context.origin_node()))
                            .await
                    }
                    Err(_) => Err(anyhow::anyhow!("Invalid stop inspection command")),
                }
            }
            "requests.receipt" => {
                match serde_json::from_value::<eefn::request_receipt::ReceiptCommand>(
                    message["payload"].clone(),
                ) {
                    Ok(command) => {
                        self.inspect_request_receipt(command, Some(context.origin_node()))
                            .await
                    }
                    Err(_) => Err(anyhow::anyhow!("Invalid receipt query")),
                }
            }
            "requests.stored_result" => {
                match serde_json::from_value::<eefn::request_stored_result::Command>(
                    message["payload"].clone(),
                ) {
                    Ok(command) => {
                        self.inspect_stored_result(command, Some(context.origin_node()))
                            .await
                    }
                    Err(_) => Err(anyhow::anyhow!("Invalid stored result query")),
                }
            }
            "requests.result" => {
                match serde_json::from_value::<eefn::request_result::ResultCommand>(
                    message["payload"].clone(),
                ) {
                    Ok(command) => {
                        self.inspect_request_result(command, Some(context.origin_node()))
                            .await
                    }
                    Err(_) => Err(anyhow::anyhow!("Invalid retained result query")),
                }
            }
            "requests.recover_result" => {
                match serde_json::from_value::<eefn::request_recovery::RecoverCommand>(
                    message["payload"].clone(),
                ) {
                    Ok(command) if command.operation_id == context.request_id() => {
                        self.recover_request(command, Some(context.origin_node()))
                            .await
                    }
                    _ => Err(anyhow::anyhow!(
                        "Recovery receipt does not match authenticated origin"
                    )),
                }
            }
            "requests.execute" => {
                match serde_json::from_value::<eefn::request_execution::ExecuteCommand>(
                    message["payload"].clone(),
                ) {
                    Ok(command) if command.operation_id == context.request_id() => {
                        self.execute_reviewed(command, Some(context.origin_node()))
                            .await
                    }
                    _ => Err(anyhow::anyhow!(
                        "Execution receipt does not match authenticated origin context"
                    )),
                }
            }
            "jobs.stop_status" => {
                match serde_json::from_value::<eefn::process_stop_status::Command>(
                    message["payload"].clone(),
                ) {
                    Ok(command) => {
                        self.inspect_process_stop_status(command, Some(context.origin_node()))
                            .await
                    }
                    Err(_) => Err(anyhow::anyhow!("Invalid stop status command")),
                }
            }
            "jobs.stop" => match message["payload"]["id"].as_str() {
                Some(id) => {
                    self.engine
                        .stop_job_request(id, Some(context.origin_node()))
                        .await
                }
                None => Err(anyhow::anyhow!("Job ID is required")),
            },
            kind @ ("jobs.pause" | "jobs.remove") => match message["payload"]["id"].as_str() {
                Some(id) => {
                    self.engine
                        .control_history_job_request(kind, id, Some(context.origin_node()))
                        .await
                }
                None => Err(anyhow::anyhow!("Job ID is required")),
            },
            kind @ ("jobs.list" | "jobs.find" | "jobs.get" | "jobs.output") => {
                self.engine
                    .inspect_job_request(kind, message["payload"].clone(), Some(context))
                    .await
            }
            kind if kind.starts_with("jobs.") => {
                self.engine
                    .job_request(kind, message["payload"].clone(), Some(context))
            }
            kind => Err(anyhow::anyhow!("unsupported submission kind '{kind}'")),
        }
    }

    pub async fn handle_message(&self, _message: &str) -> Result<String> {
        anyhow::bail!(
            "Submit input through the running node. Coordinator chat has no authenticated origin and cannot plan or execute work."
        )
    }

    pub async fn diagnostics(&self) -> Value {
        let connections = self.node_server.connection_counts().await;
        let world_event_loss_count = self.world.event_loss_count().await;
        let (remote_providers, healthy_remote_providers) = self.registry.remote_provider_counts();
        json!({"schema_version":1,"success":true,"report_type":"coordinator_diagnostics",
            "version":crate::VERSION,"runtime_id":self.instance_id,
            "os":std::env::consts::OS,"architecture":std::env::consts::ARCH,
            "connected_node_count":connections.connected_node_count,
            "registered_node_count":connections.registered_node_count,
            "registration_pending_node_count":connections.registration_pending_node_count,
            "node_event_loss_count":self.node_event_loss_count.load(Ordering::Relaxed),
            "node_state_reconciliation_count":self.node_state_reconciliation_count.load(Ordering::Relaxed),
            "assistant_event_loss_count":self.assistant.event_loss_count(),
            "world_event_loss_count":world_event_loss_count,
            "world_state_may_be_stale":world_event_loss_count > 0,
            "world_rules_suspended":world_event_loss_count > 0,
            "node_state_recovery_note":"Reconciliation restores live registration/metrics after missed gateway events. Lost submissions are not replayed; these counters do not confirm work completion.",
            "remote_provider_count":remote_providers,
            "healthy_remote_provider_count":healthy_remote_providers,
            "readiness_note":"Gateway, provider and model counts are separate snapshots, not a readiness guarantee. Connected means authenticated; registered means the gateway accepted registration. Check the required capability, model and permissions before work; execution can still fail.",
            "model_count":self.model_registry.list().len(),
            "initialized":self.initialized.load(Ordering::Relaxed),
            "pending_restart":self.pending_restart.load(Ordering::Relaxed),
            "privacy":"Runtime ID included for correlation; no automatic upload."})
    }

    /// Explicit owner-requested ping only. Never runs shell, models or device I/O.
    pub async fn diagnostic_probe(&self, node_id: &str, samples: usize) -> Result<Value> {
        eefn::network::validate_node_id(node_id)?;
        if !(1..=10).contains(&samples) {
            bail!("diagnostic samples must be 1-10")
        }
        if !self
            .node_server
            .connected_nodes()
            .await
            .contains_key(node_id)
        {
            bail!("node is not connected")
        }
        let mut results = Vec::new();
        for _ in 0..samples {
            let started = std::time::Instant::now();
            let response = self
                .node_server
                .invoke_remote(
                    node_id,
                    "system.ping",
                    "run",
                    json!({}),
                    Duration::from_secs(2),
                )
                .await;
            let valid = response.as_ref().is_ok_and(|v| {
                v["success"] == true && v.pointer("/data/pong") == Some(&json!(true))
            });
            let version = response
                .as_ref()
                .ok()
                .and_then(|v| v.pointer("/data/version"))
                .and_then(Value::as_str)
                .filter(|s| {
                    s.len() <= 64
                        && s.bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b".-+".contains(&c))
                });
            results.push(json!({"success":valid,"round_trip_ms":started.elapsed().as_secs_f64()*1000.0,
                "node_version":version,"matches_coordinator_version":version==Some(crate::VERSION)}));
        }
        let passed = results.iter().filter(|v| v["success"] == true).count();
        Ok(
            json!({"schema_version":1,"success":passed==samples,"report_type":"node_ping_probe",
            "coordinator_version":crate::VERSION,"coordinator_runtime_id":self.instance_id,
            "node_id":node_id,"samples":results,"passed":passed,"failed":samples-passed,
            "scope":"Authenticated system.ping only; no inference or filesystem/device test."}),
        )
    }

    /// Windows Firewall keeps other PCs out, though eef is open to them.
    fn firewall_blocks(&self) -> bool {
        let host = self.config.string("node.host", "0.0.0.0");
        let only_here = host == "localhost"
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        !only_here && eefn::firewall::blocks_this_program()
    }

    pub async fn summary(&self) -> Value {
        let connected_nodes = self.node_server.connected_nodes().await.len();
        let update = self.update.state().await;
        json!({
            "pending_restart": self.pending_restart.load(Ordering::Relaxed) || update.restart_required,
            "update": update,
            "name": self.identity.name(), "version": crate::VERSION,
            "runtime": "rust", "runtime_id": self.instance_id, "python_plugins": self.config.strings("python.plugins"),
            "initialized": self.initialized.load(Ordering::Relaxed), "brain_alive": self.brain.alive(),
            "adapters": self.adapters.capabilities(), "capabilities": self.registry.all_capabilities(),
            "models": self.model_registry.list(), "tiers": model_tiers(&self.config), "world": self.world.summary().await,
            "operational": connected_nodes > 0,
            "running_by_node": self.registry.in_flight_by_node(),
            "coordinator": {
                "id": self.coordinator_id,
                "priority": self.coordinator_priority,
                "state": if connected_nodes > 0 { "active" } else { "waiting_for_node" },
                "connected_nodes": connected_nodes,
                "pc": eefn::setup::hostname(),
                "firewall_blocks": self.firewall_blocks(),
                "offered": self.transfer.handover.offered(),
                "epoch": self.node_server.coordinator_epoch().map(|(_, epoch)| epoch),
                "epoch_seen": self.node_server.coordinator_epoch_seen(),
                "follows": self.follow.load().ok().flatten().map(|main| main.coordinator_id),
            },
        })
    }

    pub async fn shutdown(&self) {
        if !self.initialized.swap(false, Ordering::SeqCst) {
            return;
        }
        self.node_server.announce_leaving().await;
        // Reject new engine work before yielding to the timer drain. Keeping
        // the async executor responsive must not open a shutdown-admission gap.
        self.engine.begin_shutdown();
        if let Err(error) = self
            .automation_timers
            .close_before(
                self.engine.store.clone(),
                tokio::time::Instant::now() + Duration::from_secs(5),
            )
            .await
        {
            warn!(%error,"Schedule shutdown checkpoint failed; no cancellation proof");
        }
        self.brain.stop().await;
        self.keep_last_seen().await;
        self.traffic.add(
            &eefn::notifications::local_date(),
            self.node_server.take_traffic(),
            crate::link_quality::INTERVAL,
        );
        if let Err(error) = self.traffic.save() {
            warn!(%error, "data use could not be saved");
        }
        self.setup_model_checks.close().await;
        for task in self.background.lock().await.drain(..) {
            task.abort();
            let _ = task.await;
        }
        self.submissions.lock().await.shutdown().await;
        // Checkpoint in-flight jobs as interrupted before closing their transport.
        // Otherwise gateway shutdown can win the race and persist "failed" for
        // a remote action whose real outcome is unknown (and may still finish).
        self.engine.shutdown().await;
        self.node_server.stop().await;
        self.adapters.shutdown().await;
        self.bus.publish("runtime.stopped", json!({})).await;
    }
    /// Consuming process-lifecycle boundary after HTTP draining. Shutdown closes
    /// admission, but detached final drops may still own the old journal lease.
    /// Do not initialize another runtime until that exact ownership has retired.
    pub async fn retire(self: Arc<Self>, budget: Duration) -> Result<()> {
        self.shutdown().await;
        let journal = self.engine.store.retirement();
        drop(self);
        journal.wait(budget).await
    }
}

pub(crate) fn validate_secret(psk: &str) -> Result<()> {
    if psk.len() < 12 || psk.eq_ignore_ascii_case("change-me-eef") || psk.contains("CHANGE_ME") {
        bail!("set EEF_NODE_PSK to a non-placeholder secret of at least 12 characters")
    }
    Ok(())
}

/// Publish committed job changes as `job.updated` / `job.removed`, and
/// approval changes as `approval.recorded` / `approval.cleared`. Payloads carry
/// identity and state only. Missed changes are announced so clients reread.
fn forward_job_changes(
    mut changes: tokio::sync::broadcast::Receiver<crate::jobs::JobChange>,
    bus: EventBus,
) {
    tokio::spawn(async move {
        loop {
            match changes.recv().await {
                Ok(change) => {
                    let topic = if change.removed {
                        "job.removed"
                    } else {
                        "job.updated"
                    };
                    let approval = change.approval_changed.then(|| {
                        (
                            if change.approval_sha256.is_some() {
                                "approval.recorded"
                            } else {
                                "approval.cleared"
                            },
                            json!({"job_id":change.job_id,"revision":change.revision,
                                "approval_sha256":change.approval_sha256}),
                        )
                    });
                    bus.publish(topic, json!(change)).await;
                    if let Some((topic, data)) = approval {
                        bus.publish(topic, data).await;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                    bus.publish(
                        "job.changes_missed",
                        json!({"missed":missed,
                        "note":"Some job changes were not published; read the job list again."}),
                    )
                    .await;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

fn firmware_repository(config: &Config, layout: &eefn::runtime_layout::RuntimeLayout) -> PathBuf {
    let path = PathBuf::from(config.string("firmware.repository", "data/firmware"));
    if path == Path::new("data/firmware") {
        layout.default_data_directory(
            config.source().unwrap_or_else(|| Path::new("")),
            Path::new("config/default_identity.yaml"),
            &path,
        )
    } else {
        path
    }
}

pub(crate) fn model_tiers(config: &Config) -> BTreeMap<String, Vec<String>> {
    config
        .object("models.tiers")
        .into_iter()
        .map(|(tier, values)| {
            let models = values
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            (tier, models)
        })
        .collect()
}

fn node_specs(value: Option<&Value>) -> NodeSpecs {
    value
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

fn default_coordinator_id() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "host".into());
    format!("eef-{}", host.to_lowercase())
}

fn default_rules() -> Vec<ResponseRule> {
    vec![
        ResponseRule::text(
            "greeting",
            "hello",
            "Hi! I'm eef — I'm running and watching.",
            10.0,
        ),
        ResponseRule::text(
            "acknowledge_remember",
            "remember",
            "Got it — I've written that to memory.",
            5.0,
        ),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn submission_replies_never_turn_uncertain_input_into_a_definite_refusal() {
        for error in [
            anyhow::Error::from(crate::jobs::InputAdmissionUnconfirmed),
            anyhow::Error::from(crate::jobs::InputAdmissionUnconfirmed)
                .context("observation ended"),
            anyhow::Error::from(crate::jobs::AuthoringUnconfirmed),
            anyhow::Error::from(crate::jobs::AuthoringUnconfirmed).context("observation ended"),
            anyhow::Error::from(crate::jobs::InterpretationUnconfirmed),
            anyhow::Error::from(crate::jobs::InterpretationUnconfirmed)
                .context("observation ended"),
            anyhow::Error::from(crate::jobs::AbandonmentUnconfirmed),
            anyhow::Error::from(crate::jobs::AbandonmentUnconfirmed).context("disk full"),
            anyhow::Error::from(crate::jobs::RecoveryUnconfirmed).context("disk full"),
            anyhow::Error::from(crate::task::LegacyAdmissionUnconfirmed).context("disk full"),
        ] {
            assert!(super::origin_submission_reply("receipt", Err(error)).is_none());
        }
        let refused =
            super::origin_submission_reply("receipt", Err(anyhow::anyhow!("No write admitted")))
                .unwrap();
        assert_eq!(
            refused,
            serde_json::json!({"type":"submission_result","id":"receipt",
            "success":false,"error":"No write admitted","error_type":"SubmissionError"})
        );
        let saved = serde_json::json!({"schema_version":1,"persisted":true});
        assert_eq!(
            super::origin_submission_reply("receipt", Ok(saved.clone())).unwrap(),
            serde_json::json!({"type":"submission_result","id":"receipt","success":true,"data":saved})
        );
    }

    #[test]
    fn managed_stock_firmware_setting_uses_installation_but_custom_paths_are_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("installation");
        std::fs::create_dir_all(root.join("config")).unwrap();
        let executable = root.join("eef.exe");
        std::fs::write(&executable, b"fixture, never execute").unwrap();
        std::fs::write(root.join("bundle.json"), b"{}").unwrap();
        let layout = eefn::runtime_layout::RuntimeLayout::from_executable(executable).unwrap();
        let path = root.join("config/default_identity.yaml");
        std::fs::write(&path, b"{}").unwrap();
        let config = crate::config::Config::load(Some(&path)).unwrap();
        assert_eq!(
            super::firmware_repository(&config, &layout),
            root.canonicalize().unwrap().join("data/firmware")
        );
        std::fs::write(&path, b"firmware:\n  repository: owner/firmware\n").unwrap();
        let custom = crate::config::Config::load(Some(&path)).unwrap();
        assert_eq!(
            super::firmware_repository(&custom, &layout),
            std::path::Path::new("owner/firmware")
        );
        let external = dir.path().join("owner.yaml");
        std::fs::write(&external, b"{}").unwrap();
        let custom = crate::config::Config::load(Some(&external)).unwrap();
        assert_eq!(
            super::firmware_repository(&custom, &layout),
            std::path::Path::new("data/firmware")
        );
    }
    use super::*;
    #[tokio::test]
    async fn consumed_runtime_retirement_waits_for_independent_store_clones() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let database = dir.path().join("memory.db");
        std::fs::write(&config, serde_json::to_vec(&json!({
            "node":{"psk":"","host":"127.0.0.1","port":0,"authentication":{"allow_legacy":false}},
            "update":{"policy":"off"},"python":{"plugins":[]},"firmware":{"repository":dir.path().join("firmware")}
        })).unwrap()).unwrap();
        let runtime = Runtime::initialize(Config::load(Some(&config)).unwrap(), &database, false)
            .await
            .unwrap();
        let held = runtime.engine.store.clone();
        let weak = Arc::downgrade(&runtime);
        let retire = tokio::spawn(runtime.retire(Duration::from_secs(3)));
        tokio::time::timeout(Duration::from_secs(2), async {
            while weak.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(
            !retire.is_finished(),
            "runtime drop alone is not database retirement"
        );
        assert!(crate::jobs::JobStore::open(&database, 500, 64 * 1024 * 1024).is_err());
        drop(held);
        retire.await.unwrap().unwrap();
        let replacement =
            Runtime::initialize(Config::load(Some(&config)).unwrap(), &database, false)
                .await
                .unwrap();
        replacement.retire(Duration::from_secs(3)).await.unwrap();
    }
    use eefn::{
        NodeCrypto,
        protocol::{build_auth, read_message, write_message},
    };
    use tokio::{
        io::BufReader,
        net::{
            TcpStream,
            tcp::{OwnedReadHalf, OwnedWriteHalf},
        },
        time::timeout,
    };

    async fn connect(
        runtime: &Runtime,
        crypto: &NodeCrypto,
        id: &str,
    ) -> (BufReader<OwnedReadHalf>, OwnedWriteHalf) {
        let stream = TcpStream::connect(("127.0.0.1", runtime.node_server.port()))
            .await
            .unwrap();
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        write_message(crypto, &mut writer, &build_auth(crypto, id, eefn::VERSION))
            .await
            .unwrap();
        assert_eq!(
            timeout(Duration::from_secs(5), read_message(crypto, &mut reader))
                .await
                .unwrap()
                .unwrap()
                .unwrap()["type"],
            "ok"
        );
        (reader, writer)
    }
    async fn wait_event(
        events: &mut tokio::sync::broadcast::Receiver<NodeEvent>,
        matches: impl Fn(&NodeEvent) -> bool,
    ) {
        timeout(Duration::from_secs(5), async {
            loop {
                match events.recv().await {
                    Ok(event) if matches(&event) => break,
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(error) => panic!("{error}"),
                }
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn credential_only_runtime_initializes_without_legacy_secret_or_implicit_identity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, serde_json::to_vec(&json!({
            "node":{"psk":"","host":"127.0.0.1","port":0,"authentication":{"allow_legacy":false}},
            "update":{"policy":"off"},"python":{"plugins":[]},"firmware":{"repository":dir.path().join("firmware")}
        })).unwrap()).unwrap();
        let before = std::fs::read(&path).unwrap();
        let runtime = Runtime::initialize(
            Config::load(Some(&path)).unwrap(),
            dir.path().join("memory.db"),
            false,
        )
        .await
        .unwrap();
        let policy = runtime.node_server.authentication_policy();
        assert!(!policy.allow_legacy);
        assert!(policy.credentials.is_empty());
        assert!(policy.tls.is_none());
        assert_eq!(runtime.config.string("node.psk", "missing"), "");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "no dummy key, TLS identity or credentials may be generated by this change"
        );
        runtime.shutdown().await;
        for invalid in ["", "short", "change-me-eef", "prefix_CHANGE_ME_suffix"] {
            assert!(validate_secret(invalid).is_err());
        }
        assert!(validate_secret("fixture-legacy-secret").is_ok());
    }
    #[tokio::test]
    async fn cached_state_reconciliation_does_not_renew_scheduler_freshness() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&json!({
                "node":{"psk":"isolated-test-secret","host":"127.0.0.1","port":0},
                "update":{"policy":"off"},"python":{"plugins":[]},
                "firmware":{"repository":dir.path().join("firmware")}
            }))
            .unwrap(),
        )
        .unwrap();
        let runtime = Runtime::initialize(
            Config::load(Some(&path)).unwrap(),
            dir.path().join("memory.db"),
            false,
        )
        .await
        .unwrap();
        let received = eefn::protocol::now_ms() - 60_000;
        let snapshot = eefn::server::NodeStateSnapshot {
            registration: json!({"node_id":"fixture","name":"Fixture","capabilities":["system.info"],
                "gateway_received_ms":received}),
            heartbeat: Some(json!({"node_id":"fixture","gateway_received_ms":received+1,
                "load":{"cpu":0.3},"latency_ms":5})),
            heartbeat_received_at: None,
        };
        for _ in 0..3 {
            runtime.apply_node_state(snapshot.clone(), false).await;
        }
        let provider = runtime.registry.find("system.info", "run")[0].clone();
        assert_eq!(provider.last_heartbeat_ms, received + 1);
        assert!(
            runtime
                .registry
                .find_best("system.info", "run", &json!({}))
                .is_none()
        );
        assert!(
            runtime
                .registry
                .reserve_best_with_context("system.info", "run", &json!({}), None)
                .is_none()
        );
        runtime
            .on_node_heartbeat(
                json!({"node_id":"fixture","gateway_received_ms":eefn::protocol::now_ms()}),
                None,
                false,
            )
            .await;
        assert!(
            runtime
                .registry
                .find_best("system.info", "run", &json!({}))
                .is_some()
        );
        assert!(runtime.engine.list_plans().unwrap().is_empty());
        runtime.shutdown().await;
    }
    #[tokio::test]
    async fn lagged_gateway_events_recover_live_providers_models_and_metrics_without_replay() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.json");
        let config = json!({"node":{"psk":"isolated-test-secret","host":"127.0.0.1","port":0},
            "update":{"policy":"off"},"python":{"plugins":[]},
            "firmware":{"repository":dir.path().join("firmware")}});
        std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        let config = Config::load(Some(&config_path)).unwrap();
        let secret = std::env::var("EEF_NODE_PSK")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "isolated-test-secret".into());
        let crypto = NodeCrypto::new(secret).unwrap();
        let runtime = Runtime::initialize(config, dir.path().join("memory.db"), false)
            .await
            .unwrap();
        let mut observer = runtime.node_server.subscribe();
        let (a_reader, mut a_writer) = connect(&runtime, &crypto, "node-a").await;
        write_message(
            &crypto,
            &mut a_writer,
            &json!({"type":"register","node_id":"node-a","capabilities":["system.info"],
            "models":[{"model_id":"old-model","modality":"text","backend":"ollama"}]}),
        )
        .await
        .unwrap();
        wait_event(
            &mut observer,
            |e| matches!(e, NodeEvent::Registered(v) if v["node_id"] == "node-a"),
        )
        .await;
        timeout(Duration::from_secs(5), async {
            while !runtime
                .registry
                .all_providers()
                .iter()
                .any(|p| p.node_id == "node-a")
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let listener = runtime.background.lock().await.remove(2);
        listener.abort();
        let _ = listener.await;
        let queued = runtime.node_server.subscribe();
        runtime.registry.register(CapabilityProvider::local(
            "fixture.local",
            "read",
            json!({}),
        ));
        runtime
            .model_registry
            .update_metrics("metrics-only-disconnected", 0.4, 12.0);
        let (mut b_reader, mut b_writer) = connect(&runtime, &crypto, "node-b").await;
        write_message(
            &crypto,
            &mut b_writer,
            &json!({"type":"register","node_id":"node-b","capabilities":["system.info"],
            "models":[{"model_id":"new-model","modality":"text","backend":"ollama"}]}),
        )
        .await
        .unwrap();
        wait_event(
            &mut observer,
            |e| matches!(e, NodeEvent::Registered(v) if v["node_id"] == "node-b"),
        )
        .await;
        drop(a_reader);
        drop(a_writer);
        wait_event(
            &mut observer,
            |e| matches!(e, NodeEvent::Down(id) if id == "node-a"),
        )
        .await;
        // These submissions are deliberately lost, and must never be recovered
        // from state snapshots. No command execution or automatic replay.
        write_message(&crypto, &mut b_writer, &json!({"type":"submit","node_id":"node-b","id":"lost-request","kind":"jobs.list","payload":{}})).await.unwrap();
        for sequence in 0..300 {
            write_message(
                &crypto,
                &mut b_writer,
                &json!({"type":"heartbeat","node_id":"node-b","sequence":sequence,
                "load":{"cpu":0.73,"ram":0.21},"latency_ms":9}),
            )
            .await
            .unwrap();
        }
        wait_event(
            &mut observer,
            |e| matches!(e, NodeEvent::Heartbeat(v) if v["sequence"] == 299),
        )
        .await;
        let reconciliations_before = runtime
            .bus
            .history(500)
            .await
            .iter()
            .filter(|event| event.topic == "node.state_reconciled")
            .count();
        let listener = runtime.node_event_listener(queued);
        runtime.background.lock().await.push(listener);
        let recovered = timeout(Duration::from_secs(3), async {
            loop {
                let providers = runtime.registry.all_providers();
                let models = runtime.model_registry.list();
                if !providers.iter().any(|p| p.node_id == "node-a")
                    && providers
                        .iter()
                        .any(|p| p.node_id == "node-b" && p.load == 0.73 && p.latency_ms == 9.0)
                    && !models.iter().any(|m| m.node_id == "node-a")
                    && models
                        .iter()
                        .any(|m| m.node_id == "node-b" && m.model_id == "new-model")
                    && !runtime
                        .model_registry
                        .node_ids()
                        .contains("metrics-only-disconnected")
                    && runtime
                        .bus
                        .history(500)
                        .await
                        .iter()
                        .filter(|event| event.topic == "node.state_reconciled")
                        .count()
                        >= reconciliations_before + 2
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        let world = runtime.world.summary().await;
        assert!(
            world["devices"]
                .as_array()
                .unwrap()
                .iter()
                .any(|node| node["node_id"] == "node-a" && node["connected"] == false)
        );
        assert!(
            world["devices"]
                .as_array()
                .unwrap()
                .iter()
                .any(|node| node["node_id"] == "node-b" && node["connected"] == true)
        );
        assert!(
            !runtime
                .bus
                .history(500)
                .await
                .iter()
                .any(|event| event.topic == "node.connected" && event.data["node_id"] == "node-b"),
            "repair replayed a connection trigger"
        );
        assert!(
            runtime
                .registry
                .all_providers()
                .iter()
                .any(|p| p.node_id == "local" && p.capability == "fixture.local")
        );
        let mut provider = runtime
            .registry
            .all_providers()
            .into_iter()
            .find(|p| p.node_id == "node-b")
            .unwrap();
        provider.in_flight = 2;
        provider.max_concurrent = 4;
        provider.priority = 7;
        runtime.registry.register(provider);
        // An obsolete disconnect signal consults current state, rather than
        // deleting a newly registered session. Scheduler-owned counts survive.
        runtime.sync_node_state("node-b", true).await;
        let provider = runtime
            .registry
            .all_providers()
            .into_iter()
            .find(|p| p.node_id == "node-b")
            .unwrap();
        assert_eq!(
            (
                provider.in_flight,
                provider.max_concurrent,
                provider.priority
            ),
            (2, 4, 7)
        );
        let replay = timeout(
            Duration::from_millis(50),
            read_message(&crypto, &mut b_reader),
        )
        .await;
        drop(b_reader);
        drop(b_writer);
        runtime.shutdown().await;
        assert!(
            recovered.is_ok(),
            "event loss left stale/missing scheduler state"
        );
        assert!(runtime.node_event_loss_count.load(Ordering::Relaxed) > 0);
        assert!(
            runtime
                .node_state_reconciliation_count
                .load(Ordering::Relaxed)
                >= 3
        );
        assert!(
            replay.is_err(),
            "lost submission was automatically replayed"
        );
    }
}
