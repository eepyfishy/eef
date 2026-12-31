use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::BufReader;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, RwLock, broadcast, mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;
use tracing::{info, warn};
use uuid::Uuid;

use crate::NodeCrypto;
use crate::protocol::{PROTOCOL_VERSION, now_ms, read_message, write_message};

#[cfg(test)]
#[path = "server_access_tests.rs"]
mod access_tests;
#[path = "server_gate.rs"]
mod gate;
#[cfg(test)]
#[path = "server_interpreter_tests.rs"]
mod interpreter_routing_tests;
use gate::Entry;
#[path = "server_report_queue.rs"]
mod report_queue;
#[path = "server_report_workers.rs"]
mod report_workers;
#[path = "server_workloads.rs"]
mod workloads;
pub use workloads::{WorkloadFrame, WorkloadLink, WorkloadPeer};

pub const DEFAULT_PORT: u16 = 51335;
const AUTH_TIMEOUT: Duration = Duration::from_secs(15);
/// Pause after a failed accept, so a lasting failure does not spin.
const ACCEPT_RETRY: Duration = Duration::from_millis(200);
const AUTH_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;
const MAX_AUTH_NONCES: usize = 8192;
// Internal safety cap, not a work queue: excess report saves fail uncertain.
const MAX_REPORT_WORKERS: usize = 64;
const MAX_SESSION_REPORTS: usize = 64;
const MAX_QUEUED_REPORT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Error)]
#[error("node '{0}' is not connected")]
pub struct NodeOfflineError(pub String);

#[derive(Debug, Error)]
#[error("node '{0}' outbound queue is full; response was not queued")]
pub struct NodeQueueFullError(pub String);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConnectionInfo {
    pub node_id: String,
    pub source_ip: String,
    pub source_port: u16,
    pub connected_since_ms: u64,
}

fn way(source_ip: &str) -> Option<&'static str> {
    let address = source_ip.parse::<std::net::IpAddr>().ok()?.to_canonical();
    Some(match address {
        ip if ip.is_loopback() => "this_pc",
        std::net::IpAddr::V4(ip) => match ip.octets() {
            [26, ..] => "radmin",
            [100, 64..=127, ..] => "tailscale",
            _ if ip.is_private() || ip.is_link_local() => "local_network",
            _ => "internet",
        },
        std::net::IpAddr::V6(ip) if ip.is_unique_local() || ip.is_unicast_link_local() => {
            "local_network"
        }
        std::net::IpAddr::V6(_) => "internet",
    })
}

/// One live gateway snapshot, without node identities or addresses.
/// Registration here means wire validation, not scheduler/provider readiness.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ConnectionCounts {
    pub connected_node_count: usize,
    pub registered_node_count: usize,
    pub registration_pending_node_count: usize,
}

/// Latest accepted state for a live registered session. Internal reconciliation
/// data, never a request journal or execution permission. No adapter bindings.
#[derive(Clone, Debug)]
pub struct NodeStateSnapshot {
    pub registration: Value,
    pub heartbeat: Option<Value>,
    pub heartbeat_received_at: Option<Instant>,
}

#[derive(Clone, Debug)]
pub enum NodeEvent {
    Registered(Value),
    Heartbeat(Value),
    Submission(Value),
    Down(String),
    GrantAccepted(Value),
}

/// An eef node that refuses this coordinator tries again within this time: its
/// longest wait, and the checks of a few addresses of its main.
const STILL_TRYING_MS: u64 = 30_000;

#[derive(Clone)]
pub struct NodeServer {
    inner: Arc<Inner>,
}

struct Inner {
    runtime_id: String,
    /// This coordinator's id and epoch, sent to each eef node at session
    /// start (crate::coordinator_epoch). None sends nothing, like 0.4.
    epoch: std::sync::Mutex<Option<(String, u64)>>,
    /// The highest epoch any eef node said it holds.
    epoch_seen: std::sync::atomic::AtomicU64,
    /// Which of several backups goes first; the higher one.
    priority: std::sync::atomic::AtomicI32,
    stands_in: std::sync::atomic::AtomicBool,
    /// Where the main is, while this backup passes eef nodes on to it.
    pass_on: std::sync::RwLock<Option<String>>,
    passing: Arc<tokio::sync::Semaphore>,
    /// eef nodes that hold a higher epoch and so refuse this coordinator, but
    /// go on trying it: when that began and when it was last seen.
    refusing: std::sync::Mutex<HashMap<String, (u64, u64)>>,
    host: String,
    port: AtomicU16,
    /// The network-wide key given at start. Which sessions it may open is
    /// decided by the applied policy, not by this field.
    crypto: Option<NodeCrypto>,
    /// The applied sign-in policy; replaced as a whole while running.
    authentication: std::sync::RwLock<Arc<Applied>>,
    /// Redeems one-use invites (crate::invites). None refuses them all.
    invites: std::sync::RwLock<Option<Arc<dyn crate::invites::Authority>>>,
    /// Whether an eef node's report of a coordinator epoch counts.
    epoch_reporters: std::sync::RwLock<Option<EpochReporters>>,
    /// This same coordinator runs on another PC now.
    moved_elsewhere: std::sync::atomic::AtomicBool,
    waiting: gate::Waiting,
    connect_task: Mutex<Option<(SocketAddr, GatewayTask)>>,
    connections: RwLock<HashMap<String, Connection>>,
    routes: RwLock<HashMap<String, ConnectionInfo>>,
    pending: Mutex<HashMap<String, Pending>>,
    workloads: Arc<workloads::Registry>,
    report_workers: Arc<report_workers::ReportWorkers>,
    report_bytes: Arc<tokio::sync::Semaphore>,
    traffic: crate::traffic::Meter,
    nonces: Mutex<HashMap<(String, String), Instant>>,
    events: broadcast::Sender<NodeEvent>,
    accept_task: Mutex<Option<GatewayTask>>,
    active_ids: std::sync::Mutex<HashSet<String>>,
    /// Live text of running model parts that asked for it, by grant.
    live: std::sync::Mutex<HashMap<String, LiveText>>,
}

type EpochReporters = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// A sign-in policy with the TLS settings made from it.
struct Applied {
    policy: crate::authentication::AuthenticationPolicy,
    tls_config: Option<Arc<tokio_rustls::rustls::ServerConfig>>,
}
impl Applied {
    fn new(policy: crate::authentication::AuthenticationPolicy) -> Result<Arc<Self>> {
        policy.validate()?;
        let tls_config = policy
            .tls
            .as_ref()
            .map(|identity| identity.server_config())
            .transpose()?;
        Ok(Arc::new(Self { policy, tls_config }))
    }
    /// The session may continue: `credential` is the node credential it signed
    /// in with, or None for the network-wide key.
    fn permits(&self, node_id: &str, credential: Option<&str>) -> bool {
        match (credential, self.policy.credentials.get(node_id)) {
            (Some(used), Some(Some(current))) => used.eq_ignore_ascii_case(current),
            (Some(_), _) => false,
            (None, entry) => self.policy.allow_legacy && entry.is_none(),
        }
    }
}
impl Inner {
    fn authentication(&self) -> Arc<Applied> {
        self.authentication
            .read()
            .expect("authentication policy")
            .clone()
    }
}

/// Text a running model part has written so far (a preview; the final
/// report is the whole answer).
struct LiveText {
    text: String,
    sequence: u64,
    updated: Instant,
}
/// Parts whose live text is kept at once; the oldest is dropped first.
const MAX_LIVE_PARTS: usize = 64;

struct GatewayTask {
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}
impl GatewayTask {
    /// Safe to call again if an earlier call was cancelled.
    async fn finish(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(handle) = self.task.as_mut() {
            let _ = handle.await;
        }
        self.task = None;
    }
}

// Reserve identity atomically through authentication and connection cleanup.
// Two concurrent handshakes must never replace each other's routing entry.
struct IdentityLease {
    inner: Arc<Inner>,
    node_id: String,
}
impl Drop for IdentityLease {
    fn drop(&mut self) {
        self.inner
            .active_ids
            .lock()
            .expect("active identities")
            .remove(&self.node_id);
    }
}

#[derive(Clone)]
struct Connection {
    credential_transport: bool,
    /// It came in through the connect helper's port.
    through_helper: bool,
    /// Ends the session when its sign-in is no longer allowed.
    close: Arc<tokio::sync::Notify>,
    session_id: Uuid,
    info: ConnectionInfo,
    sender: mpsc::Sender<Value>,
    advertisement: Option<crate::network::PeerRecord>,
    state: Option<NodeStateSnapshot>,
    last_seen: Instant,
}
struct PinnedControlBinding {
    session_id: Uuid,
    runtime_id: String,
}

struct Pending {
    observer: Option<Arc<dyn crate::grants::GrantObserver>>,
    grant: Option<crate::grants::ExecutionGrant>,
    acknowledged: bool,
    checkpoint: Option<Uuid>,
    lease_deadline: Option<Instant>,
    lease_probe_id: Option<String>,
    node_id: String,
    session_id: Uuid,
    sender: oneshot::Sender<Value>,
}

enum ReportClass {
    Ignore,
    Control,
    Grant,
}

// Command callers may stop waiting before the inner response timeout. Always
// release their correlation entry, including cancellation during a queued send.
struct PendingCleanup {
    inner: Arc<Inner>,
    request_id: String,
}
impl Drop for PendingCleanup {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.inner.pending.try_lock() {
            pending.remove(&self.request_id);
            return;
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let inner = self.inner.clone();
            let id = self.request_id.clone();
            runtime.spawn(async move {
                inner.pending.lock().await.remove(&id);
            });
        }
    }
}

/// How long to wait for this PC to have the address.
const ADDRESS_WAIT: Duration = Duration::from_secs(600);

/// Listen, also at the address of a VPN that is not up yet after the PC
/// started. Any other failure is told at once.
async fn bind_when_there(host: &str, port: u16) -> std::io::Result<TcpListener> {
    let started = std::time::Instant::now();
    loop {
        match TcpListener::bind((host, port)).await {
            Err(error)
                if error.kind() == std::io::ErrorKind::AddrNotAvailable
                    && started.elapsed() < ADDRESS_WAIT =>
            {
                warn!("this PC does not have the address for eef nodes yet; waiting for it");
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            done => return done,
        }
    }
}

impl NodeServer {
    pub fn new(psk: &str, host: impl Into<String>, port: u16) -> Result<Self> {
        Self::with_authentication(psk, host, port, Default::default())
    }

    pub fn with_authentication(
        psk: &str,
        host: impl Into<String>,
        port: u16,
        authentication: crate::authentication::AuthenticationPolicy,
    ) -> Result<Self> {
        authentication.validate_legacy_key(psk)?;
        let (events, _) = broadcast::channel(256);
        Ok(Self {
            inner: Arc::new(Inner {
                runtime_id: Uuid::new_v4().to_string(),
                epoch: std::sync::Mutex::new(None),
                epoch_seen: std::sync::atomic::AtomicU64::new(0),
                priority: std::sync::atomic::AtomicI32::new(crate::backup::PRIORITY),
                stands_in: std::sync::atomic::AtomicBool::new(true),
                pass_on: std::sync::RwLock::new(None),
                passing: Arc::new(tokio::sync::Semaphore::new(crate::pass_on::MAX_AT_ONCE)),
                refusing: std::sync::Mutex::default(),
                host: host.into(),
                port: AtomicU16::new(port),
                crypto: if authentication.allow_legacy {
                    Some(NodeCrypto::new(psk)?)
                } else {
                    None
                },
                authentication: std::sync::RwLock::new(Applied::new(authentication)?),
                invites: std::sync::RwLock::new(None),
                epoch_reporters: std::sync::RwLock::new(None),
                moved_elsewhere: std::sync::atomic::AtomicBool::new(false),
                waiting: gate::Waiting::default(),
                connect_task: Mutex::new(None),
                connections: RwLock::new(HashMap::new()),
                routes: RwLock::new(HashMap::new()),
                pending: Mutex::new(HashMap::new()),
                workloads: Arc::default(),
                report_workers: report_workers::ReportWorkers::new(MAX_REPORT_WORKERS),
                report_bytes: Arc::new(tokio::sync::Semaphore::new(MAX_QUEUED_REPORT_BYTES)),
                traffic: Default::default(),
                nonces: Mutex::new(HashMap::new()),
                events,
                accept_task: Mutex::new(None),
                active_ids: std::sync::Mutex::new(HashSet::new()),
                live: std::sync::Mutex::new(HashMap::new()),
            }),
        })
    }

    pub fn port(&self) -> u16 {
        self.inner.port.load(Ordering::Relaxed)
    }
    /// Fresh process authority epoch, shared with its coordinator runtime.
    pub fn runtime_id(&self) -> &str {
        &self.inner.runtime_id
    }
    /// Offer this coordinator's id and epoch to eef nodes from now on.
    pub fn set_coordinator_epoch(&self, coordinator_id: &str, epoch: u64) {
        *self.inner.epoch.lock().expect("epoch") = Some((coordinator_id.into(), epoch));
        self.inner.moved_elsewhere.store(false, Ordering::Relaxed);
    }
    /// A node that may say so knows this coordinator, by its id, at a higher
    /// epoch than here: it moved to another PC.
    pub fn moved_elsewhere(&self) -> bool {
        self.inner.moved_elsewhere.load(Ordering::Relaxed)
    }
    /// Off for a backup that its main does not want: it takes no eef node.
    pub fn set_stands_in(&self, on: bool) {
        self.inner.stands_in.store(on, Ordering::Relaxed);
    }
    /// Pass eef nodes that ask for it on to the main at this address, or none.
    pub fn set_pass_on(&self, main: Option<String>) {
        *self.inner.pass_on.write().expect("pass on") = main;
    }
    fn passes_on_to(&self) -> Option<String> {
        self.inner.pass_on.read().expect("pass on").clone()
    }
    pub fn set_coordinator_priority(&self, priority: i32) {
        self.inner.priority.store(priority, Ordering::Relaxed);
    }
    /// Tell every connected eef node this coordinator's current epoch, so
    /// each records it at once rather than at its next session.
    pub async fn announce_coordinator_epoch(&self) -> usize {
        let Some((id, epoch)) = self.coordinator_epoch() else {
            return 0;
        };
        let frame = json!({"type":"coordinator_epoch","coordinator_id":id,"epoch":epoch});
        self.inner
            .connections
            .read()
            .await
            .values()
            .filter(|connection| connection.sender.try_send(frame.clone()).is_ok())
            .count()
    }
    /// Tell every connected eef node that this coordinator stops or restarts,
    /// so that nobody takes it for a fault.
    pub async fn announce_leaving(&self) {
        let frame = json!({"type":crate::leaving::COORDINATOR});
        for connection in self.inner.connections.read().await.values() {
            let _ = connection.sender.try_send(frame.clone());
        }
    }
    pub fn coordinator_epoch(&self) -> Option<(String, u64)> {
        self.inner.epoch.lock().expect("epoch").clone()
    }
    /// The highest coordinator epoch eef nodes reported holding: above this
    /// coordinator's own, another coordinator took over.
    pub fn coordinator_epoch_seen(&self) -> u64 {
        self.inner.epoch_seen.load(Ordering::Relaxed)
    }
    /// Another way to learn it: a backup hears the main's with its setup.
    pub fn note_coordinator_epoch(&self, epoch: u64) {
        if epoch <= crate::coordinator_epoch::MAX_EPOCH {
            self.inner.epoch_seen.fetch_max(epoch, Ordering::Relaxed);
        }
    }
    /// The sign-in policy in force now.
    pub fn authentication_policy(&self) -> crate::authentication::AuthenticationPolicy {
        self.inner.authentication().policy.clone()
    }
    /// Put a saved sign-in policy in force without a restart and end every
    /// session it no longer allows; returns their node ids. The network-wide
    /// key cannot be turned on or opened to other PCs here, only at start.
    pub async fn apply_authentication(
        &self,
        mut policy: crate::authentication::AuthenticationPolicy,
    ) -> Result<Vec<String>> {
        let current = self.inner.authentication();
        policy.allow_legacy &= current.policy.allow_legacy;
        // Its own eef node signs in again by itself.
        let narrower = policy.legacy_this_pc_only && !current.policy.legacy_this_pc_only;
        policy.legacy_this_pc_only |= current.policy.legacy_this_pc_only;
        let applied = Applied::new(policy)?;
        let previous = std::mem::replace(
            &mut *self
                .inner
                .authentication
                .write()
                .expect("authentication policy"),
            applied.clone(),
        );
        // A handshake in progress checks the policy again once it is listed
        // here, so it either sees this policy or is found below.
        let mut connections = self.inner.connections.write().await;
        let ended = connections
            .iter()
            .filter(|(id, connection)| {
                let used = connection
                    .credential_transport
                    .then(|| previous.policy.credentials.get(*id).cloned().flatten());
                match used {
                    Some(Some(used)) => !applied.permits(id, Some(&used)),
                    Some(None) => true,
                    None => narrower || !applied.permits(id, None),
                }
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in &ended {
            if let Some(connection) = connections.remove(id) {
                connection.close.notify_one();
            }
        }
        Ok(ended)
    }
    pub fn set_invite_authority(&self, authority: Arc<dyn crate::invites::Authority>) {
        *self.inner.invites.write().expect("invite authority") = Some(authority);
    }
    /// Count coordinator epochs only from eef nodes this accepts. Without it
    /// every signed-in eef node counts.
    pub fn set_epoch_reporters(&self, accepts: impl Fn(&str) -> bool + Send + Sync + 'static) {
        *self.inner.epoch_reporters.write().expect("epoch reporters") = Some(Arc::new(accepts));
    }
    pub fn subscribe(&self) -> broadcast::Receiver<NodeEvent> {
        self.inner.events.subscribe()
    }

    pub async fn start(&self) -> Result<()> {
        let mut task = self.inner.accept_task.lock().await;
        if let Some(gateway) = task.as_ref() {
            if gateway.stop.is_none() {
                bail!("node gateway is stopping; finish stop before restarting")
            }
            return Ok(());
        }
        let listener = bind_when_there(&self.inner.host, self.port())
            .await
            .with_context(|| format!("bind node gateway {}:{}", self.inner.host, self.port()))?;
        self.inner
            .port
            .store(listener.local_addr()?.port(), Ordering::Relaxed);
        self.inner.report_workers.open()?;
        info!(host = %self.inner.host, port = self.port(), "node gateway listening");
        *task = Some(self.accept_from(listener, Entry::Network));
        Ok(())
    }

    /// Open a second, loopback-only port for a helper that carries eef node
    /// connections from elsewhere, and return its address. Connections there
    /// come from this PC's own address whoever sent them, so they never may
    /// use the network-wide key and have their own waiting limit.
    pub async fn start_connect_listener(&self) -> Result<SocketAddr> {
        let gateway = self.inner.accept_task.lock().await;
        if gateway.as_ref().is_none_or(|task| task.stop.is_none()) {
            bail!("node gateway is not running")
        }
        let mut task = self.inner.connect_task.lock().await;
        if let Some((address, _)) = task.as_ref() {
            return Ok(*address);
        }
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .context("bind the connect helper's port")?;
        let address = listener.local_addr()?;
        *task = Some((address, self.accept_from(listener, Entry::Helper)));
        Ok(address)
    }

    /// Stop the helper's port and end the sessions that came through it.
    pub async fn stop_connect_listener(&self) {
        let mut task = self.inner.connect_task.lock().await;
        if let Some((_, gateway)) = task.as_mut() {
            gateway.finish().await;
        }
        *task = None;
        // Those sessions were cut off, so they could not sign themselves off.
        let mut ended = Vec::new();
        self.inner.connections.write().await.retain(|id, known| {
            if known.through_helper {
                ended.push((id.clone(), known.session_id));
            }
            !known.through_helper
        });
        for (id, session) in ended {
            self.fail_pending_for(&id, session).await;
            let _ = self.inner.events.send(NodeEvent::Down(id));
        }
    }

    fn accept_from(&self, listener: TcpListener, entry: Entry) -> GatewayTask {
        let server = self.clone();
        let (stop, mut stopped) = oneshot::channel();
        let handle = tokio::spawn(async move {
            let mut sessions = JoinSet::new();
            let mut failures = 0u32;
            loop {
                tokio::select! {
                    biased;
                    _ = &mut stopped => break,
                    _ = sessions.join_next(), if !sessions.is_empty() => {},
                    accepted = listener.accept() => match accepted {
                        Ok((stream, peer)) => {
                            failures = 0;
                            let Some(turn) = server.inner.waiting.enter(entry, peer.ip()) else {
                                tracing::debug!(%peer, "too many connections waiting to sign in");
                                continue;
                            };
                            // As on the eef node's side: no waiting to send.
                            let _ = stream.set_nodelay(true);
                            let server = server.clone();
                            sessions.spawn(async move {
                                if let Err(error) = server.handle_connection(stream, peer, entry, turn).await {
                                    warn!(%peer, %error, "node connection ended");
                                }
                            });
                        }
                        Err(error) => {
                            // One failed accept (an aborted connection, or no
                            // free handles for a moment) must not end the port.
                            if failures.is_power_of_two() || failures == 0 {
                                warn!(%error, "node accept failed; still listening");
                            }
                            failures = failures.saturating_add(1);
                            tokio::select! {
                                biased;
                                _ = &mut stopped => break,
                                _ = tokio::time::sleep(ACCEPT_RETRY) => {}
                            }
                        }
                    }
                };
            }
            drop(listener);
            // Own and await every session, including incomplete authentication.
            // Aborting a handler drops both socket halves and its identity lease.
            sessions.shutdown().await;
        });
        GatewayTask {
            stop: Some(stop),
            task: Some(handle),
        }
    }

    pub async fn stop(&self) {
        // Serialize stop/cleanup with start. Retain the handle if this future is
        // cancelled so a subsequent stop can still await the same generation.
        let mut gateway = self.inner.accept_task.lock().await;
        self.inner.workloads.close_all();
        self.inner.report_workers.close();
        if let Some(task) = gateway.as_mut() {
            task.finish().await;
        }
        self.stop_connect_listener().await;
        // A cancelled session/waiter does not cancel its blocking journal save.
        // Retain ownership through stop, including queued callbacks.
        self.inner.report_workers.drain().await;
        let disconnected = self
            .inner
            .connections
            .write()
            .await
            .drain()
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        // An offer may have held routing read ownership when stop began. Once
        // routing is drained no such registration can append after this clear.
        self.inner.workloads.close_all();
        for id in disconnected {
            let _ = self.inner.events.send(NodeEvent::Down(id));
        }
        let mut pending = self.inner.pending.lock().await;
        for (id, request) in pending.drain() {
            let _ = request.sender.send(json!({"type": "response", "id": id, "success": false, "error": "node gateway stopped"}));
        }
        *gateway = None;
    }

    /// How long, in milliseconds, each eef node has had no other coordinator:
    /// it is connected here, or it refuses this one for its epoch and still
    /// keeps trying it. An eef node tries a backup only while its main fails.
    pub async fn without_main_ms(&self) -> HashMap<String, u64> {
        let now = now_ms();
        let mut held: HashMap<String, u64> = {
            let refusing = self.inner.refusing.lock().expect("refusing eef nodes");
            let trying = refusing
                .iter()
                .filter(|(_, (_, last))| now.saturating_sub(*last) <= STILL_TRYING_MS);
            // Only what was seen: it may have found its main since.
            trying
                .map(|(id, (since, last))| (id.clone(), last.saturating_sub(*since)))
                .collect()
        };
        for (id, info) in self.connected_nodes().await {
            let connected = now.saturating_sub(info.connected_since_ms);
            let held = held.entry(id).or_default();
            *held = connected.max(*held);
        }
        held
    }

    fn note_refusing(&self, node_id: &str) {
        let now = now_ms();
        let mut refusing = self.inner.refusing.lock().expect("refusing eef nodes");
        let entry = refusing.entry(node_id.into()).or_insert((now, now));
        if now.saturating_sub(entry.1) > STILL_TRYING_MS {
            entry.0 = now;
        }
        entry.1 = now;
    }

    pub async fn connected_nodes(&self) -> HashMap<String, ConnectionInfo> {
        self.inner
            .connections
            .read()
            .await
            .iter()
            .map(|(id, connection)| (id.clone(), connection.info.clone()))
            .collect()
    }

    /// What was sent and received since this was last asked.
    pub fn take_traffic(&self) -> crate::traffic::Counts {
        self.inner.traffic.take()
    }

    /// How an eef node is connected, without its address: `this_pc`,
    /// `connect_helper`, `local_network`, `radmin`, `tailscale` or `internet`.
    pub async fn way(&self, node_id: &str) -> Option<&'static str> {
        let connections = self.inner.connections.read().await;
        let connection = connections.get(node_id)?;
        if connection.through_helper {
            return Some("connect_helper");
        }
        way(&connection.info.source_ip)
    }

    pub async fn registered_nodes(&self) -> HashMap<String, ConnectionInfo> {
        self.inner.routes.read().await.clone()
    }

    pub async fn connection_counts(&self) -> ConnectionCounts {
        let connections = self.inner.connections.read().await;
        let registered = connections
            .values()
            .filter(|connection| connection.advertisement.is_some())
            .count();
        ConnectionCounts {
            connected_node_count: connections.len(),
            registered_node_count: registered,
            registration_pending_node_count: connections.len() - registered,
        }
    }

    pub async fn node_state(&self, node_id: &str) -> Option<NodeStateSnapshot> {
        self.inner
            .connections
            .read()
            .await
            .get(node_id)?
            .state
            .clone()
    }

    /// Heartbeats need only metrics, without cloning/revalidating all models.
    pub async fn node_heartbeat(&self, node_id: &str) -> Option<Value> {
        self.timed_node_heartbeat(node_id)
            .await
            .map(|(heartbeat, _)| heartbeat)
    }

    /// Return the gateway's monotonic arrival time with the exact sample.
    pub async fn timed_node_heartbeat(&self, node_id: &str) -> Option<(Value, Instant)> {
        let connections = self.inner.connections.read().await;
        let state = connections.get(node_id)?.state.as_ref()?;
        state.heartbeat.clone().zip(state.heartbeat_received_at)
    }

    pub async fn node_states(&self) -> std::collections::BTreeMap<String, NodeStateSnapshot> {
        self.inner
            .connections
            .read()
            .await
            .iter()
            .filter_map(|(id, connection)| Some((id.clone(), connection.state.clone()?)))
            .collect()
    }

    /// Returns only explicitly selected IDs; callers must authorize them first.
    /// Uses live connections, never the unbounded historical route list.
    pub async fn peer_records(
        &self,
        ids: &std::collections::BTreeSet<String>,
    ) -> Result<Vec<(crate::network::PeerRecord, Duration)>> {
        if ids.len() > 257 {
            bail!("peer selection exceeds bounds")
        }
        let connections = self.inner.connections.read().await;
        Ok(ids
            .iter()
            .filter_map(|id| {
                let connection = connections.get(id)?;
                Some((
                    connection.advertisement.clone()?,
                    connection.last_seen.elapsed(),
                ))
            })
            .collect())
    }

    pub async fn invoke_remote(
        &self,
        node_id: &str,
        capability: &str,
        action: &str,
        params: Value,
        wait: Duration,
    ) -> Result<Value> {
        self.invoke_remote_with_context(node_id, capability, action, params, wait, None)
            .await
    }

    pub async fn invoke_remote_with_context(
        &self,
        node_id: &str,
        capability: &str,
        action: &str,
        params: Value,
        wait: Duration,
        context: Option<&crate::context::RequestContext>,
    ) -> Result<Value> {
        crate::execution_boundary::require_control(capability)?;
        self.invoke_message(node_id,json!({"type":"request","capability":capability,"action":action,"params":params,"request_context":context}),wait,None,None,None).await
    }

    /// Camera setup carries private bindings: pin the exact authenticated route
    /// before sending any parameters. This grants no execution or source access.
    pub async fn invoke_camera_setup(
        &self,
        request: crate::camera_setup::Request,
    ) -> Result<Value> {
        request.validate()?;
        let binding = {
            let connections = self.inner.connections.read().await;
            let connection = connections
                .get(&request.expected_node_id)
                .context("Camera node unavailable")?;
            Self::check_pinned_control(connection, &request.expected_runtime_id)?;
            PinnedControlBinding {
                session_id: connection.session_id,
                runtime_id: request.expected_runtime_id.clone(),
            }
        };
        let action = if matches!(request.command, crate::camera_setup::Command::Show) {
            "camera_setup_status"
        } else {
            "camera_setup"
        };
        self.invoke_message_with_pinned_control(&request.expected_node_id,
            json!({"type":"request","capability":"node.configure","action":action,"params":request}),
            Duration::from_secs(10),None,None,None,Some(binding)).await
    }
    /// The dependency probe uses the same authenticated route fence as setup.
    pub async fn invoke_camera_check(
        &self,
        request: crate::camera_check::Request,
    ) -> Result<Value> {
        request.validate()?;
        let binding = {
            let connections = self.inner.connections.read().await;
            let connection = connections
                .get(&request.expected_node_id)
                .context("Camera node unavailable")?;
            Self::check_pinned_control(connection, &request.expected_runtime_id)?;
            PinnedControlBinding {
                session_id: connection.session_id,
                runtime_id: request.expected_runtime_id.clone(),
            }
        };
        self.invoke_message_with_pinned_control(&request.expected_node_id,
            json!({"type":"request","capability":"node.configure","action":"camera_check","params":request}),
            Duration::from_secs(request.settings.timeout_seconds + 4), None, None, None, Some(binding)).await
    }
    fn check_pinned_control(connection: &Connection, runtime: &str) -> Result<()> {
        if !connection.credential_transport {
            bail!("This control requires an independently authenticated pinned connection");
        }
        let state = connection
            .state
            .as_ref()
            .context("Pinned node registration unavailable")?;
        let offer: crate::registration::Offer =
            serde_json::from_value(state.registration["registration_receipt"].clone())?;
        offer.validate()?;
        if offer.runtime_id != runtime {
            bail!("Pinned node runtime changed; inspect before deciding what to do");
        }
        Ok(())
    }

    /// Passive source inspection uses the exact session and runtime selected
    /// before the read. A reconnect cannot receive the old request.
    pub(crate) async fn inspect_workload_sources<T: serde::de::DeserializeOwned>(
        &self,
        node: &str,
        freshness_seconds: u64,
        kind: crate::workload_leases::definition::SourceKind,
        validate: impl FnOnce(&T, &crate::workload_sources::Request) -> Result<()>,
    ) -> Result<T> {
        use crate::workload_leases::definition::SourceKind;
        use crate::workload_sources::SourceInspectionFailure as Failure;
        ensure!(
            (1..=60).contains(&freshness_seconds),
            "Invalid source freshness bound"
        );
        let (request, binding, before) = {
            let connections = self.inner.connections.read().await;
            let c = connections
                .get(node)
                .context(Failure::RegistrationUnavailable)?;
            let before = self
                .grant_session_info(node, c)
                .context(Failure::RegistrationUnavailable)?;
            ensure!(c.advertisement.is_some(), Failure::RegistrationUnavailable);
            ensure!(
                c.last_seen.elapsed() <= Duration::from_secs(freshness_seconds),
                Failure::StaleRegistration
            );
            let state = c.state.as_ref().context(Failure::RegistrationUnavailable)?;
            let offer: crate::registration::Offer =
                serde_json::from_value(state.registration["registration_receipt"].clone())
                    .context(Failure::RegistrationUnavailable)?;
            offer.validate().context(Failure::RegistrationUnavailable)?;
            let binding = PinnedControlBinding {
                session_id: c.session_id,
                runtime_id: offer.runtime_id.clone(),
            };
            let request = crate::workload_sources::Request {
                schema_version: 2,
                expected_node_id: node.into(),
                expected_runtime_id: offer.runtime_id,
            };
            (request, binding, before)
        };
        let action = match kind {
            SourceKind::MicrophoneEnergy => "workload_sources",
            SourceKind::CameraMotion => "camera_workload_sources",
            SourceKind::CameraVision => "vision_workload_sources",
        };
        crate::execution_boundary::require_control("node.configure")?;
        let response = self.invoke_message_with_pinned_control(node,
            json!({"type":"request","capability":"node.configure","action":action,"params":request,"request_context":null}),
            Duration::from_secs(5), None, None, None, Some(binding)).await
            .context(Failure::ExchangeUnconfirmed)?;
        if response["success"] != true {
            bail!(if response["error_type"] == "NodeBusy" {
                Failure::NodeBusy
            } else {
                Failure::NodeRefused
            });
        }
        let report: T =
            serde_json::from_value(response["data"].clone()).context(Failure::InvalidReport)?;
        validate(&report, &request).context(Failure::InvalidReport)?;
        let connections = self.inner.connections.read().await;
        let c = connections.get(node).context(Failure::SessionChanged)?;
        ensure!(
            self.grant_session_info(node, c)
                .context(Failure::SessionChanged)?
                == before,
            Failure::SessionChanged
        );
        Self::check_pinned_control(c, &request.expected_runtime_id)
            .context(Failure::SessionChanged)?;
        Ok(report)
    }

    /// Issuer/session selection only, never an execution approval. The caller
    /// must persist its reviewed approval and exact issuance before dispatch.
    pub async fn grant_session(&self, node_id: &str) -> Result<Value> {
        let connections = self.inner.connections.read().await;
        let c = connections
            .get(node_id)
            .context("Grant node is not connected")?;
        self.grant_session_info(node_id, c)
    }

    fn grant_session_info(&self, node_id: &str, c: &Connection) -> Result<Value> {
        self.check_grant_connection(c)?;
        self.check_lease_connection(c)?;
        let issuer = self
            .inner
            .authentication()
            .policy
            .tls
            .as_ref()
            .context("Grant issuer TLS unavailable")?
            .fingerprint()?;
        Ok(
            json!({"issuer_id":issuer,"session_id":c.session_id.to_string(),"executor_node":node_id,
            "limits":c.state.as_ref().unwrap().registration["execution_grants"]["limits"],"timing_mode":crate::grant_time::MODE}),
        )
    }
    /// Fresh independently authenticated registration for interpretation routing.
    /// Callers must apply disclosure and service policy, then separately reserve
    /// authority and recheck the exact connection before dispatch.
    pub async fn interpreter_session(
        &self,
        node_id: &str,
        freshness_seconds: u64,
    ) -> Result<crate::interpreter_service::Session> {
        crate::network::validate_remote_node_id(node_id)?;
        if !(1..=300).contains(&freshness_seconds) {
            bail!("Invalid interpreter registration freshness")
        }
        let connections = self.inner.connections.read().await;
        self.interpreter_session_locked(&connections, node_id, freshness_seconds)
    }
    /// Run a bounded synchronous checkpoint while both registrations remain
    /// pinned. The callback must perform no network I/O or model work. These
    /// observations still require the caller's policy and source checks.
    pub async fn with_interpreter_sessions<T>(
        &self,
        origin: &str,
        provider: &str,
        freshness_seconds: u64,
        checkpoint: impl FnOnce(
            crate::interpreter_service::Session,
            crate::interpreter_service::Session,
        ) -> Result<T>,
    ) -> Result<T> {
        crate::network::validate_remote_node_id(origin)?;
        crate::network::validate_remote_node_id(provider)?;
        if !(1..=300).contains(&freshness_seconds) {
            bail!("Invalid interpreter registration freshness")
        }
        let connections = self.inner.connections.read().await;
        let origin = self.interpreter_session_locked(&connections, origin, freshness_seconds)?;
        let provider =
            self.interpreter_session_locked(&connections, provider, freshness_seconds)?;
        checkpoint(origin, provider)
    }
    /// Like [`Self::with_interpreter_sessions`], but the checkpoint is awaited
    /// while both registrations remain pinned, so the caller can wait for a
    /// bounded native journal write without blocking an async worker. The
    /// checkpoint must bound its own wait; the pin lasts until it returns.
    pub async fn with_interpreter_sessions_async<T, F, Fut>(
        &self,
        origin: &str,
        provider: &str,
        freshness_seconds: u64,
        checkpoint: F,
    ) -> Result<T>
    where
        F: FnOnce(crate::interpreter_service::Session, crate::interpreter_service::Session) -> Fut,
        Fut: std::future::Future<Output = Result<T>>,
    {
        crate::network::validate_remote_node_id(origin)?;
        crate::network::validate_remote_node_id(provider)?;
        if !(1..=300).contains(&freshness_seconds) {
            bail!("Invalid interpreter registration freshness")
        }
        let connections = self.inner.connections.read().await;
        let origin = self.interpreter_session_locked(&connections, origin, freshness_seconds)?;
        let provider =
            self.interpreter_session_locked(&connections, provider, freshness_seconds)?;
        checkpoint(origin, provider).await
    }
    fn interpreter_session_locked(
        &self,
        connections: &HashMap<String, Connection>,
        node_id: &str,
        freshness_seconds: u64,
    ) -> Result<crate::interpreter_service::Session> {
        let c = connections
            .get(node_id)
            .context("Interpreter node is not connected")?;
        self.check_grant_connection(c)?;
        self.check_lease_connection(c)?;
        if c.session_id.is_nil() || c.last_seen.elapsed() >= Duration::from_secs(freshness_seconds)
        {
            bail!("Interpreter connection is stale or unbound")
        }
        let state = c
            .state
            .as_ref()
            .context("Interpreter registration unavailable")?;
        let offer: crate::registration::Offer =
            serde_json::from_value(state.registration["registration_receipt"].clone())?;
        offer.validate()?;
        let record = c
            .advertisement
            .as_ref()
            .context("Interpreter model registration unavailable")?;
        if record.node_id != node_id {
            bail!("Interpreter registration identity changed")
        }
        let limits: crate::grants::GrantPolicy =
            serde_json::from_value(state.registration["execution_grants"]["limits"].clone())?;
        limits.validate()?;
        let serving: Option<crate::interpreter_service::Advertisement> = state
            .registration
            .get("interpreter_service")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()?;
        if let Some(serving) = &serving {
            serving.validate()?;
        }
        let task_support: Option<crate::interpreter_service::TaskSupport> = state
            .registration
            .get("interpreter_task_support")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()?;
        if let Some(support) = &task_support {
            support.validate()?;
            if serving.is_none() {
                bail!("Interpreter task support requires serving permission")
            }
        }
        let issuer = self
            .inner
            .authentication()
            .policy
            .tls
            .as_ref()
            .context("Interpreter issuer unavailable")?
            .fingerprint()?;
        Ok(crate::interpreter_service::Session {
            fresh_until: c
                .last_seen
                .checked_add(Duration::from_secs(freshness_seconds))
                .context("Interpreter freshness overflow")?,
            node_id: node_id.into(),
            runtime_id: offer.runtime_id,
            session_id: c.session_id.to_string(),
            issuer_id: issuer,
            limits,
            serving,
            task_support,
            models: record.models.clone(),
        })
    }
    pub async fn peer_grant_session(&self, node_id: &str) -> Result<Value> {
        let mut session = self.grant_session(node_id).await?;
        let connections = self.inner.connections.read().await;
        let c = connections
            .get(node_id)
            .context("Peer control connection unavailable")?;
        if session["session_id"] != c.session_id.to_string() {
            bail!("Peer control session changed")
        }
        let state = c.state.as_ref().context("Peer registration unavailable")?;
        let support: crate::peer::plan::Advertisement =
            serde_json::from_value(state.registration["peer_transfer"].clone())?;
        support.validate()?;
        let offer: crate::registration::Offer =
            serde_json::from_value(state.registration["registration_receipt"].clone())?;
        offer.validate()?;
        if support.runtime_generation != offer.runtime_id
            || !state.registration["capabilities"]
                .as_array()
                .is_some_and(|v| v.iter().any(|v| v == "peer.transfer"))
        {
            bail!("Peer runtime/capability changed")
        }
        session["runtime_generation"] = json!(support.runtime_generation);
        session["destination_address"] = json!(support.destination_address);
        session["finite_transport"] = json!(support.finite_transport);
        session["finite_audio"] = json!(support.finite_audio);
        Ok(session)
    }
    /// A bounded current registration snapshot, not private bindings or authority.
    /// Callers must apply directional disclosure before selecting the node.
    pub async fn audio_authoring_resources(
        &self,
        node_id: &str,
        freshness_seconds: u64,
    ) -> Result<crate::audio_submission::EndpointResources> {
        use crate::audio_submission::{EndpointResources, ResourceChoice};
        if !(1..=300).contains(&freshness_seconds) {
            bail!("Invalid audio registration freshness")
        }
        let session = self.peer_grant_session(node_id).await?;
        let connections = self.inner.connections.read().await;
        let connection = connections
            .get(node_id)
            .context("Audio endpoint is unavailable")?;
        if session["session_id"] != connection.session_id.to_string()
            || connection.last_seen.elapsed() >= Duration::from_secs(freshness_seconds)
        {
            bail!("Audio endpoint registration changed or is stale")
        }
        let state = connection
            .state
            .as_ref()
            .context("Audio registration unavailable")?;
        let metadata: crate::context::NodeMetadata =
            serde_json::from_value(state.registration["metadata"].clone())?;
        metadata.validate()?;
        let snapshot = EndpointResources {
            node_id: node_id.into(),
            finite_audio: session["finite_audio"] == true,
            can_receive: session["destination_address"]
                .as_str()
                .and_then(|v| v.parse::<SocketAddr>().ok())
                .is_some_and(|v| crate::peer::plan::validate_address(v).is_ok()),
            resources: metadata
                .resources
                .iter()
                .filter(|r| {
                    ["peer.transfer", "audio.capture", "audio.play"]
                        .contains(&r.capability.as_str())
                })
                .map(|r| ResourceChoice {
                    id: crate::context::resource_id(node_id, &r.id),
                    capability: r.capability.clone(),
                    available: r.available,
                })
                .collect(),
        };
        snapshot.validate()?;
        Ok(snapshot)
    }
    fn check_grant_connection(&self, c: &Connection) -> Result<()> {
        if !c.credential_transport
            || c.state.as_ref().is_none_or(|s| {
                s.registration["execution_grants"]["schema_version"] != 1
                    || s.registration["execution_grants"]["available"] != true
            })
        {
            bail!(
                "Node requires an independent credential, pinned TLS and available grant receipt journal"
            )
        }
        Ok(())
    }
    fn check_lease_connection(&self, c: &Connection) -> Result<()> {
        if c.state.as_ref().is_none_or(|s| {
            s.registration["execution_grants"]["timing_mode"] != crate::grant_time::MODE
        }) {
            bail!("Node requires fresh issuer lease challenges; no wall-clock fallback")
        }
        Ok(())
    }
    pub async fn invoke_grant(
        &self,
        grant: crate::grants::ExecutionGrant,
        wait: Duration,
    ) -> Result<Value> {
        grant.validate()?;
        let node = grant.executor_node.clone();
        self.invoke_message(
            &node,
            json!({"type":"execute_grant","grant":grant}),
            wait,
            Some(grant),
            None,
            None,
        )
        .await
    }
    pub async fn invoke_grant_observed(
        &self,
        grant: crate::grants::ExecutionGrant,
        wait: Duration,
        observer: Arc<dyn crate::grants::GrantObserver>,
        lease_deadline: Instant,
    ) -> Result<Value> {
        self.invoke_grant_asked(grant, None, wait, observer, lease_deadline)
            .await
    }
    /// The same for work a module asked for. `asked` goes only to a node that
    /// reports its module commands; an older one would refuse the message.
    pub async fn invoke_grant_asked(
        &self,
        grant: crate::grants::ExecutionGrant,
        asked: Option<crate::module_commands::AskedBy>,
        wait: Duration,
        observer: Arc<dyn crate::grants::GrantObserver>,
        lease_deadline: Instant,
    ) -> Result<Value> {
        grant.validate()?;
        let node = grant.executor_node.clone();
        let mut message = json!({"type":"execute_grant","grant":grant});
        if let Some(asked) = asked {
            message["asked"] = json!(asked);
        }
        self.invoke_message(
            &node,
            message,
            wait,
            Some(grant),
            Some(observer),
            Some(lease_deadline),
        )
        .await
    }
    pub async fn invoke_peer_grant_observed(
        &self,
        grant: crate::grants::ExecutionGrant,
        scope: crate::peer::scope::Scope,
        material: crate::peer::SealedMaterial,
        wait: Duration,
        observer: Arc<dyn crate::grants::GrantObserver>,
        lease_deadline: Instant,
    ) -> Result<Value> {
        grant.validate()?;
        let (role, _) = crate::peer::admission::Definition::from_grant(&grant)?;
        if !scope.valid_at(now_ms()) {
            bail!("Peer scope is no longer current")
        }
        let party = scope.party(role);
        if party.grant_id != grant.grant_id
            || party.grant_sha256 != crate::grants::definition_digest(&json!(grant))?
            || party.node_id != grant.executor_node
            || material.role != role
        {
            bail!("Peer delivery grant differs")
        }
        crate::peer::verify_envelope(
            &scope,
            &material,
            &self
                .inner
                .authentication()
                .policy
                .tls
                .as_ref()
                .context("No peer issuer")?
                .certificate,
        )?;
        let node = grant.executor_node.clone();
        self.invoke_message(&node,json!({"type":"execute_peer_grant","grant":grant,"peer":{"scope":scope,"material":material}}),
            wait,Some(grant),Some(observer),Some(lease_deadline)).await
    }
    /// Read the current authenticated executor's journal for a previously issued grant.
    /// Deliver one exact stop intent, never execution, lease renewal or a PID kill.
    pub async fn stop_grant(
        &self,
        grant: &crate::grants::ExecutionGrant,
    ) -> Result<crate::grants::stop::Report> {
        self.stop_scope(crate::grants::stop::Scope::from_grant(grant)?)
            .await
    }
    /// Stop only this schema-two definition on its original authenticated session.
    /// This does not synthesize a v1 grant, renew a lease or prove source exit.
    pub async fn stop_workload(
        &self,
        definition: &crate::workload_leases::definition::Definition,
    ) -> Result<crate::grants::stop::Report> {
        self.stop_scope(definition.scope()?).await
    }
    async fn stop_scope(
        &self,
        scope: crate::grants::stop::Scope,
    ) -> Result<crate::grants::stop::Report> {
        scope.validate()?;
        let response = self.invoke_message(&scope.executor_node,
            json!({"type":"stop_grant","scope":scope,"expected_node_id":scope.executor_node,"expected_issuer_id":scope.issuer_id}),
            Duration::from_secs(5),None,None,None).await?;
        if response["success"] != true {
            bail!("Stop intent unconfirmed; effects remain unknown")
        }
        let report: crate::grants::stop::Report = serde_json::from_value(response["data"].clone())?;
        if !report.confirms_scope(&scope) {
            bail!("Stop receipt differs from exact grant")
        }
        Ok(report)
    }
    /// Read historical stop intent, including after reconnect. Never signals work.
    pub async fn inspect_grant_stop(
        &self,
        grant: &crate::grants::ExecutionGrant,
    ) -> Result<crate::grants::stop::inspection::Inspection> {
        self.inspect_retained_stop_scope(crate::grants::stop::Scope::from_grant(grant)?)
            .await
    }

    /// Read historical stop evidence for the complete original grant scope.
    pub async fn inspect_retained_stop_scope(
        &self,
        scope: crate::grants::stop::Scope,
    ) -> Result<crate::grants::stop::inspection::Inspection> {
        scope.validate()?;
        let response=self.invoke_message(&scope.executor_node,
            json!({"type":"inspect_grant_stop","scope":scope,"expected_node_id":scope.executor_node,"expected_issuer_id":scope.issuer_id}),
            Duration::from_secs(10),None,None,None).await?;
        if response["success"] != true {
            bail!("Stop inspection unavailable; no fallback or signal")
        }
        let result: crate::grants::stop::inspection::Inspection =
            serde_json::from_value(response["data"].clone())?;
        if !result.confirms(&scope) {
            bail!("Retained stop inspection scope differs")
        }
        Ok(result)
    }

    /// Read only the exit evidence for the original continuous workload.
    pub async fn inspect_workload_stop_exit(
        &self,
        scope: &crate::grants::stop::Scope,
    ) -> Result<crate::workload_stop_exit::Report> {
        scope.validate()?;
        let response = self.invoke_message(&scope.executor_node,
            json!({"type":crate::workload_stop_exit::KIND, "scope":scope, "expected_node_id":scope.executor_node,"expected_issuer_id":scope.issuer_id}),
            Duration::from_secs(5), None, None, None).await?;
        ensure!(
            response["success"] == true,
            "Continuous stop exit evidence unavailable"
        );
        let report: crate::workload_stop_exit::Report =
            serde_json::from_value(response["data"].clone())?;
        report.validate(scope)?;
        Ok(report)
    }
    /// Older sessions/issuers and missing or mismatched receipts never imply effects did not occur.
    pub async fn inspect_grant_receipt(
        &self,
        grant: &crate::grants::ExecutionGrant,
    ) -> Result<crate::request_receipt::ConsumedReceipt> {
        grant.validate()?;
        let response = self.invoke_message(&grant.executor_node,
            json!({"type":"grant_receipt","grant_id":grant.grant_id,"expected_node_id":grant.executor_node,"expected_issuer_id":grant.issuer_id}),
            Duration::from_secs(10), None, None, None).await?;
        if response["success"] != true {
            bail!("Consumed receipt unavailable; effects remain unresolved")
        }
        let receipt: crate::request_receipt::ConsumedReceipt =
            serde_json::from_value(response["data"].clone())?;
        if !receipt.confirms(grant) {
            bail!("Receipt does not match the exact issued grant")
        }
        Ok(receipt)
    }
    /// Explicit output evidence read, never execution/reconciliation or lease renewal.
    pub async fn inspect_grant_result(
        &self,
        grant: &crate::grants::ExecutionGrant,
    ) -> Result<crate::request_result::RetainedResult> {
        grant.validate()?;
        let response = self.invoke_message(&grant.executor_node,
            json!({"type":"grant_result","grant_id":grant.grant_id,"expected_node_id":grant.executor_node,
                "expected_issuer_id":grant.issuer_id,"expected_grant_sha256":crate::grants::definition_digest(&json!(grant))?}),
            Duration::from_secs(10),None,None,None).await?;
        if response["success"] != true {
            bail!("Retained result unavailable; no execution or fallback")
        }
        let result: crate::request_result::RetainedResult =
            serde_json::from_value(response["data"].clone())?;
        result.validate()?;
        if !result.confirms(grant) {
            bail!("Retained result does not match exact issuance")
        }
        Ok(result)
    }
    /// Historical evidence, independently correlated to the current pinned node
    /// session. Never restores the session stored in the original definition.
    pub async fn inspect_workload_receipt(
        &self,
        definition: &crate::workload_leases::definition::Definition,
    ) -> Result<crate::grants::workload::Receipt> {
        let scope = definition.scope()?;
        let response = self.invoke_message(&definition.executor_node,
            json!({"type":"workload_receipt","scope":scope,"expected_node_id":definition.executor_node,"expected_issuer_id":definition.issuer_id}),
            Duration::from_secs(10), None, None, None).await?;
        if response["success"] != true {
            bail!("Workload evidence unavailable; no ordinary grant fallback")
        }
        let receipt: crate::grants::workload::Receipt =
            serde_json::from_value(response["data"].clone())?;
        receipt.validate()?;
        if receipt.definition != *definition {
            bail!("Workload evidence differs from exact issued definition")
        }
        Ok(receipt)
    }
    pub(crate) async fn invoke_message(
        &self,
        node_id: &str,
        message: Value,
        wait: Duration,
        grant: Option<crate::grants::ExecutionGrant>,
        observer: Option<Arc<dyn crate::grants::GrantObserver>>,
        lease_deadline: Option<Instant>,
    ) -> Result<Value> {
        self.invoke_message_with_pinned_control(
            node_id,
            message,
            wait,
            grant,
            observer,
            lease_deadline,
            None,
        )
        .await
    }
    #[allow(clippy::too_many_arguments)]
    async fn invoke_message_with_pinned_control(
        &self,
        node_id: &str,
        mut message: Value,
        wait: Duration,
        grant: Option<crate::grants::ExecutionGrant>,
        observer: Option<Arc<dyn crate::grants::GrantObserver>>,
        lease_deadline: Option<Instant>,
        pinned: Option<PinnedControlBinding>,
    ) -> Result<Value> {
        // Start before routing/queue waits. The reviewed driver also supplies
        // its mint-time monotonic deadline, before durable issuance journal I/O.
        let lease_deadline = if let Some(g) = &grant {
            let started = Instant::now();
            let now = now_ms();
            if now < g.issued_at_ms || now >= g.expires_at_ms {
                bail!("Issuer grant clock or expiry invalid")
            }
            let local = started
                + Duration::from_millis(g.limits.max_execution_ms.min(g.expires_at_ms - now));
            let deadline = lease_deadline.unwrap_or(local).min(local);
            if deadline <= Instant::now() {
                bail!("Issued monotonic lease already expired")
            }
            Some(deadline)
        } else {
            None
        };
        // Hold the routing read guard until the waiter is registered. Session
        // cleanup removes the route before draining that session's waiters.
        let connections = self.inner.connections.read().await;
        let connection = connections
            .get(node_id)
            .cloned()
            .ok_or_else(|| NodeOfflineError(node_id.into()))?;
        if let Some(binding) = &pinned {
            Self::check_pinned_control(&connection, &binding.runtime_id)?;
            if connection.session_id != binding.session_id {
                bail!("Pinned node session changed before dispatch");
            }
        }
        if message["type"] == "grant_receipt"
            || message["type"] == "grant_result"
            || message["type"] == "stop_grant"
            || message["type"] == "inspect_grant_stop"
            || message["type"] == "workload_receipt"
            || message["type"] == "workload_analyses"
            || message["type"] == crate::workload_stop_exit::KIND
        {
            self.check_grant_connection(&connection)?;
            if message["type"] == "workload_analyses" {
                let support: crate::vision_result_inspection::Advertisement =
                    serde_json::from_value(
                        connection
                            .state
                            .as_ref()
                            .context("Vision result inspection registration unavailable")?
                            .registration["workload_vision_results"]
                            .clone(),
                    )?;
                support.validate()?;
                if !support.available {
                    bail!("Node does not advertise retained vision reads; no fallback");
                }
                let mut wire = message.clone();
                wire.as_object_mut().unwrap().remove("expected_node_id");
                wire.as_object_mut().unwrap().remove("expected_issuer_id");
                // invoke_message fills correlation below; validate it before
                // any send without trusting the historical session as current.
                wire["id"] = json!(uuid::Uuid::new_v4().simple().to_string());
                let wire: crate::vision_result_inspection::WireRequest =
                    serde_json::from_value(wire)?;
                let issuer = self
                    .inner
                    .authentication()
                    .policy
                    .tls
                    .as_ref()
                    .context("Vision issuer unavailable")?
                    .fingerprint()?;
                wire.validate(&issuer, node_id)?;
            }
            if message["type"] == "workload_receipt"
                || message["type"] == crate::workload_stop_exit::KIND
            {
                let registration = &connection
                    .state
                    .as_ref()
                    .context("Workload inspection registration unavailable")?
                    .registration;
                if message["type"] == crate::workload_stop_exit::KIND {
                    let support = registration
                        .get(crate::workload_stop_exit::REGISTRATION_FIELD)
                        .context(crate::workload_stop_exit::Unsupported)?;
                    let support: crate::workload_stop_exit::Advertisement =
                        serde_json::from_value(support.clone())?;
                    support.validate()?;
                    ensure!(support.available, crate::workload_stop_exit::Unsupported);
                } else {
                    let support: crate::workload_inspection::Advertisement =
                        serde_json::from_value(registration["workload_receipts"].clone())?;
                    support.validate()?;
                    ensure!(
                        support.available,
                        "Node does not advertise workload inspection; no fallback"
                    );
                }
                let scope: crate::grants::stop::Scope =
                    serde_json::from_value(message["scope"].clone())?;
                scope.validate()?;
                if message["expected_issuer_id"] != scope.issuer_id
                    || scope.executor_node != node_id
                {
                    bail!("Workload inspection scope differs from issuer/node")
                }
            }
            if message["type"] == "inspect_grant_stop" {
                let support: crate::grants::stop::inspection::Advertisement =
                    serde_json::from_value(
                        connection
                            .state
                            .as_ref()
                            .context("Stop inspection registration unavailable")?
                            .registration["grant_stop_read"]
                            .clone(),
                    )?;
                support.validate()?;
                if !support.available {
                    bail!("Node does not advertise read-only stop inspection; no fallback")
                }
                let scope: crate::grants::stop::Scope =
                    serde_json::from_value(message["scope"].clone())?;
                scope.validate()?;
                let issuer = self
                    .inner
                    .authentication()
                    .policy
                    .tls
                    .as_ref()
                    .context("Stop inspection issuer unavailable")?
                    .fingerprint()?;
                if scope.issuer_id != issuer || scope.executor_node != node_id {
                    bail!("Stop inspection issuer/node differs")
                }
            }
            if message["type"] == "stop_grant" {
                let support: crate::grants::stop::Advertisement = serde_json::from_value(
                    connection
                        .state
                        .as_ref()
                        .context("Stop registration unavailable")?
                        .registration["grant_stop"]
                        .clone(),
                )?;
                support.validate()?;
                if !support.available {
                    bail!("Node does not advertise stop requests; no fallback")
                }
                let g: crate::grants::stop::Scope =
                    serde_json::from_value(message["scope"].clone())?;
                g.validate()?;
                let issuer = self
                    .inner
                    .authentication()
                    .policy
                    .tls
                    .as_ref()
                    .context("Stop issuer unavailable")?
                    .fingerprint()?;
                if !g.matches_session(&issuer, &connection.session_id.to_string(), node_id) {
                    bail!("Original stop session changed; no retargeting")
                }
            }
            if message["type"] == "grant_result" {
                let support: crate::grants::GrantAdvertisement = serde_json::from_value(
                    connection
                        .state
                        .as_ref()
                        .context("Result registration unavailable")?
                        .registration["execution_grants"]
                        .clone(),
                )?;
                support.validate()?;
                if !support.retained_results {
                    bail!("Executor does not advertise retained results; no fallback")
                }
            }
            let issuer = self
                .inner
                .authentication()
                .policy
                .tls
                .as_ref()
                .context("Receipt issuer unavailable")?
                .fingerprint()?;
            if message["expected_issuer_id"] != issuer || message["expected_node_id"] != node_id {
                bail!("Receipt issuer or node changed; use local owner inspection")
            }
            if message["type"] == "stop_grant"
                || message["type"] == "inspect_grant_stop"
                || message["type"] == "workload_receipt"
                || message["type"] == "workload_analyses"
                || message["type"] == crate::workload_stop_exit::KIND
            {
                message.as_object_mut().unwrap().remove("expected_node_id");
                message
                    .as_object_mut()
                    .unwrap()
                    .remove("expected_issuer_id");
            }
        }
        if let Some(g) = &grant {
            self.check_grant_connection(&connection)?;
            self.check_lease_connection(&connection)?;
            let issuer = self
                .inner
                .authentication()
                .policy
                .tls
                .as_ref()
                .context("Grant issuer unavailable")?
                .fingerprint()?;
            if !g.matches_session(&issuer, &connection.session_id.to_string(), node_id) {
                bail!("Grant issuer/session changed before dispatch")
            }
            if message["type"] == "execute_peer_grant" {
                let r = &connection
                    .state
                    .as_ref()
                    .context("Peer registration unavailable")?
                    .registration;
                let support: crate::peer::plan::Advertisement =
                    serde_json::from_value(r["peer_transfer"].clone())?;
                support.validate()?;
                let (role, definition) = crate::peer::admission::Definition::from_grant(g)?;
                if if definition.audio.is_some() {
                    !support.finite_audio
                } else {
                    !support.finite_transport
                } {
                    bail!("Peer content support changed before dispatch")
                }
                let key = if role == crate::peer::scope::Role::Source {
                    "source"
                } else {
                    "destination"
                };
                if message["peer"]["scope"][key]["runtime_generation"] != support.runtime_generation
                    || (role == crate::peer::scope::Role::Destination
                        && message["peer"]["scope"]["destination_address"]
                            != json!(support.destination_address))
                {
                    bail!("Peer generation or route changed before dispatch")
                }
            }
        }
        let request_id = Uuid::new_v4().simple().to_string();
        let (sender, receiver) = oneshot::channel();
        self.inner.pending.lock().await.insert(
            request_id.clone(),
            Pending {
                observer,
                grant,
                acknowledged: false,
                checkpoint: None,
                lease_deadline,
                lease_probe_id: None,
                node_id: node_id.into(),
                session_id: connection.session_id,
                sender,
            },
        );
        drop(connections);
        let _cleanup = PendingCleanup {
            inner: self.inner.clone(),
            request_id: request_id.clone(),
        };
        message["id"] = json!(request_id);
        // The same budget covers a saturated outbound queue and the reply.
        match timeout(wait, async {
            connection
                .sender
                .send(message)
                .await
                .map_err(|_| NodeOfflineError(node_id.into()))?;
            receiver
                .await
                .with_context(|| format!("node '{node_id}' disconnected before responding"))
        })
        .await
        {
            Ok(result) => result,
            Err(_) => {
                bail!(
                    "node '{node_id}' did not answer within {}s",
                    wait.as_secs_f64()
                )
            }
        }
    }

    /// Best-effort response admission, not delivery acknowledgement. Never wait
    /// behind a saturated node: this is also called by the shared event listener.
    pub async fn send_to_node(&self, node_id: &str, message: Value) -> Result<()> {
        let connection = self
            .inner
            .connections
            .read()
            .await
            .get(node_id)
            .cloned()
            .ok_or_else(|| NodeOfflineError(node_id.into()))?;
        connection
            .sender
            .try_send(message)
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => NodeQueueFullError(node_id.into()).into(),
                mpsc::error::TrySendError::Closed(_) => NodeOfflineError(node_id.into()).into(),
            })
    }

    /// Reply only to the authenticated session that originally submitted input.
    /// A reconnect with the same node ID is not the same response destination.
    pub async fn send_submission_reply(&self, submission: &Value, response: Value) -> Result<()> {
        if submission["type"] != "submit"
            || response["type"] != "submission_result"
            || submission["id"]
                .as_str()
                .is_none_or(|id| id.is_empty() || id.len() > 128)
            || response["id"] != submission["id"]
        {
            bail!("Submission reply does not match its input")
        }
        let node_id = submission["node_id"]
            .as_str()
            .context("Missing submission origin")?;
        let session_id = submission["gateway_session_id"]
            .as_str()
            .context("Missing gateway session")?;
        let parsed = Uuid::parse_str(session_id)?;
        if parsed.is_nil() || parsed.to_string() != session_id {
            bail!("Invalid gateway session")
        }
        let session_id = parsed;
        let connections = self.inner.connections.read().await;
        let connection = connections
            .get(node_id)
            .filter(|c| c.session_id == session_id)
            .ok_or_else(|| NodeOfflineError(node_id.into()))?;
        connection
            .sender
            .try_send(response)
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => NodeQueueFullError(node_id.into()).into(),
                mpsc::error::TrySendError::Closed(_) => NodeOfflineError(node_id.into()).into(),
            })
    }

    async fn handle_connection(
        &self,
        stream: TcpStream,
        peer: SocketAddr,
        entry: Entry,
        turn: gate::Turn,
    ) -> Result<()> {
        let applied = self.inner.authentication();
        let mut reader = BufReader::new(stream);
        // The selector is untrusted and public. It chooses an exact key only;
        // it never reserves an identity or permits fallback to the network key.
        let first = timeout(
            AUTH_TIMEOUT,
            crate::protocol::read_wire_line(&mut reader, 8192),
        )
        .await
        .context("auth timed out")??
        .context("connection closed before auth")?;
        let (crypto, selected, stream, initial_auth) = if first.first() == Some(&b'{') {
            if first.len() > 1024 {
                bail!("credential selector exceeds bounds")
            }
            if let Some(invite_id) = crate::invites::selected(&first)? {
                return self.redeem_invite(reader, &applied, &invite_id).await;
            }
            let selector: crate::authentication::CredentialSelector =
                serde_json::from_slice(&first)
                    .map_err(|_| anyhow::anyhow!("invalid credential selector"))?;
            if selector.r#type != "node_credential" || selector.schema_version != 2 {
                bail!("invalid credential selector")
            }
            crate::network::validate_remote_node_id(&selector.node_id)?;
            let secret = applied
                .policy
                .credentials
                .get(&selector.node_id)
                .and_then(Option::as_ref)
                .context("node credential unavailable")?;
            let crypto = NodeCrypto::new(secret)?;
            let config = applied
                .tls_config
                .as_ref()
                .context("credential TLS identity unavailable; owner provisioning required")?;
            // Keep the buffered reader: selector and TLS ClientHello may arrive
            // together, and dropping prefetched bytes would break the upgrade.
            let stream = timeout(AUTH_TIMEOUT, crate::tls::accept(reader, config.clone()))
                .await
                .context("credential TLS timed out")??;
            (
                crypto,
                Some((selector.node_id, secret.clone())),
                stream,
                None,
            )
        } else {
            if entry == Entry::Helper {
                bail!("the network-wide key is not accepted from the connect helper")
            }
            if !applied.policy.allow_legacy {
                bail!("legacy authentication disabled")
            }
            if !applied.policy.takes_legacy_from(peer.ip()) {
                bail!("the network-wide key is accepted only from this PC")
            }
            let crypto = self
                .inner
                .crypto
                .as_ref()
                .context("Legacy authentication key unavailable")?;
            (
                crypto.clone(),
                None,
                Box::new(reader) as crate::tls::NodeStream,
                Some(crate::protocol::decode_line(crypto, &first)?),
            )
        };
        let (reader, mut writer) = tokio::io::split(stream);
        let mut reader = BufReader::new(reader);
        let mut auth = if let Some(auth) = initial_auth {
            auth
        } else {
            timeout(AUTH_TIMEOUT, read_message(&crypto, &mut reader))
                .await
                .context("credential auth timed out")??
                .context("connection closed before credential auth")?
        };
        // A bounded, encrypted service probe does not register or replace a node.
        if auth["type"] == "probe" {
            let nonce = auth["nonce"]
                .as_str()
                .filter(|s| s.len() == 32)
                .context("invalid probe challenge")?;
            timeout(
                Duration::from_secs(5),
                write_message(
                    &crypto,
                    &mut writer,
                    &json!({"type":"pong","nonce":nonce,"protocol":PROTOCOL_VERSION}),
                ),
            )
            .await
            .context("probe reply timed out")??;
            auth = timeout(AUTH_TIMEOUT, read_message(&crypto, &mut reader))
                .await
                .context("auth after probe timed out")??
                .context("connection closed after probe")?;
        }
        let verification = async {
            let claimed = auth["node_id"].as_str().context("auth failed")?;
            // Validate before consulting credentials/tombstones, and verify the
            // same exact ID below. Trimming only after the lookup permits
            // whitespace aliases to bypass protected/revoked legacy policy.
            crate::network::validate_remote_node_id(claimed)?;
            match selected.as_ref() {
                Some((id, _)) if id != claimed => bail!("credential identity mismatch"),
                None if applied.policy.credentials.contains_key(claimed) => {
                    bail!("identity requires its node credential")
                }
                _ => {}
            }
            self.verify_auth_with(&crypto, &auth).await
        }
        .await;
        let node_id = match verification {
            Ok(node_id) => node_id,
            Err(error) => {
                let _ = write_message(
                    &crypto,
                    &mut writer,
                    &json!({"type": "denied", "error": error.to_string()}),
                )
                .await;
                return Err(error);
            }
        };
        let reports_epoch = {
            let reporters = self.inner.epoch_reporters.read().expect("epoch reporters");
            reporters
                .as_ref()
                .is_none_or(|accepts| accepts(node_id.as_str()))
        };
        let seen = auth["coordinator_epoch_seen"]
            .as_u64()
            .filter(|seen| reports_epoch && *seen <= crate::coordinator_epoch::MAX_EPOCH);
        if let Some(seen) = seen {
            self.inner.epoch_seen.fetch_max(seen, Ordering::Relaxed);
            if let Some((id, own)) = self.coordinator_epoch()
                && seen > own
                && auth["coordinator_id_seen"].as_str() == Some(id.as_str())
            {
                self.inner.moved_elsewhere.store(true, Ordering::Relaxed);
            }
        }
        // Also from a backup that may not stand in: this uses only the main.
        if auth["pass_on"] == true {
            let ready = async {
                ensure!(selected.is_some(), "this needs a sign-in of its own");
                let main = self
                    .passes_on_to()
                    .context("this coordinator passes nobody on")?;
                let place = self
                    .inner
                    .passing
                    .clone()
                    .try_acquire_owned()
                    .context("too many eef nodes are passed on now")?;
                anyhow::Ok((crate::pass_on::reach(&main).await?, place, main))
            }
            .await;
            let (there, _place, main) = match ready {
                Ok(ready) => ready,
                Err(error) => {
                    let denied = json!({"type": "denied", "error": format!("{error}")});
                    write_message(&crypto, &mut writer, &denied).await?;
                    return Err(error);
                }
            };
            let answer = json!({"type": "ok", "protocol": PROTOCOL_VERSION, "passes_on": true});
            write_message(&crypto, &mut writer, &answer).await?;
            drop(turn);
            let secret = selected.as_ref().map(|(_, secret)| secret.as_str());
            return crate::pass_on::carry(tokio::io::join(reader, writer), there, || {
                self.passes_on_to().as_ref() == Some(&main)
                    && self.inner.authentication().permits(&node_id, secret)
            })
            .await;
        }
        if !self.inner.stands_in.load(Ordering::Relaxed) {
            let error = "the main coordinator does not use this one as a backup";
            write_message(
                &crypto,
                &mut writer,
                &json!({"type": "denied", "error": error}),
            )
            .await?;
            bail!(error);
        }
        if auth["check"] == true {
            // Its old session may not have ended here yet, such as after its PC
            // changed networks. It would be refused, so it stays where it is.
            let held = self
                .inner
                .active_ids
                .lock()
                .expect("active identities")
                .contains(&node_id);
            if held {
                let denied =
                    json!({"type": "denied", "error": "an older connection has not ended yet"});
                return write_message(&crypto, &mut writer, &denied).await;
            }
            // It asks whether this main can be used again, or this backup and in
            // which order.
            let mut answer = json!({"type":"ok","protocol":PROTOCOL_VERSION,
                "coordinator_priority":self.inner.priority.load(Ordering::Relaxed)});
            if let Some((id, epoch)) = self.coordinator_epoch() {
                answer["coordinator_id"] = json!(id);
                answer["coordinator_epoch"] = json!(epoch);
            }
            return write_message(&crypto, &mut writer, &answer).await;
        }
        if let (Some(seen), Some((_, own))) = (seen, self.coordinator_epoch())
            && seen > own
        {
            self.note_refusing(&node_id);
        }
        let reserved = self
            .inner
            .active_ids
            .lock()
            .expect("active identities")
            .insert(node_id.clone());
        if !reserved {
            let denied = json!({"type": "denied", "error": "duplicate node id already connected"});
            write_message(&crypto, &mut writer, &denied).await?;
            bail!("duplicate node id '{node_id}'");
        }
        let _identity = IdentityLease {
            inner: self.inner.clone(),
            node_id: node_id.clone(),
        };
        let session_id = Uuid::new_v4();
        let mut accepted = json!({"type": "ok", "protocol": PROTOCOL_VERSION,"grant_session_id":session_id.to_string(),
            "coordinator_runtime_id":self.inner.runtime_id,
            "model_admission_updates":{"schema_version":1},
            "model_state_updates":{"schema_version":1},
            "registration_receipts":{"schema_version":1}});
        if let Some((id, epoch)) = self.coordinator_epoch() {
            accepted["coordinator_id"] = json!(id);
            accepted["coordinator_epoch"] = json!(epoch);
        }
        write_message(&crypto, &mut writer, &accepted).await?;
        drop(turn);

        let close = Arc::new(tokio::sync::Notify::new());
        let (send, mut receive) = mpsc::channel::<Value>(64);
        let info = ConnectionInfo {
            node_id: node_id.clone(),
            source_ip: peer.ip().to_string(),
            source_port: peer.port(),
            connected_since_ms: now_ms(),
        };
        self.inner
            .routes
            .write()
            .await
            .insert(node_id.clone(), info.clone());
        self.inner.connections.write().await.insert(
            node_id.clone(),
            Connection {
                credential_transport: selected.is_some(),
                through_helper: entry == Entry::Helper,
                close: close.clone(),
                session_id,
                info,
                sender: send,
                advertisement: None,
                state: None,
                last_seen: Instant::now(),
            },
        );

        // The policy may have changed since this handshake read it.
        let secret = selected.as_ref().map(|(_, secret)| secret.as_str());
        if !self.inner.authentication().permits(&node_id, secret) {
            close.notify_one();
        }
        // Neither direction is detached: shutdown/cancellation of this session
        // must release both halves, including a stalled outbound write.
        let result = tokio::select! {
            biased;
            _ = close.notified() => Err(anyhow::anyhow!("this eef node's sign-in was removed or replaced")),
            result = self.serve_session(&node_id, session_id, &crypto, &mut reader) => result,
            result = async {
                use tokio::io::AsyncWriteExt;
                while let Some(message) = receive.recv().await {
                    let line = crate::protocol::encode_line(&crypto, &message)?;
                    writer.write_all(&line).await?;
                    writer.flush().await?;
                    self.inner.traffic.sent(&node_id, &message, line.len());
                }
                Ok(())
            } => result,
        };
        self.inner.connections.write().await.remove(&node_id);
        self.fail_pending_for(&node_id, session_id).await;
        let _ = self.inner.events.send(NodeEvent::Down(node_id));
        result
    }

    /// Answer one invite over the pinned TLS identity, then close. Joining
    /// never becomes a session: the eef node signs in with the credential it
    /// made, on a new connection.
    async fn redeem_invite(
        &self,
        reader: BufReader<TcpStream>,
        applied: &Applied,
        invite_id: &str,
    ) -> Result<()> {
        use tokio::io::AsyncWriteExt;
        let authority = self
            .inner
            .invites
            .read()
            .expect("invite authority")
            .clone()
            .context("invites are not available")?;
        let config = applied
            .tls_config
            .clone()
            .context("invites are not available")?;
        let stream = timeout(AUTH_TIMEOUT, crate::tls::accept(reader, config))
            .await
            .context("invite TLS timed out")??;
        let (reader, mut writer) = tokio::io::split(stream);
        let mut reader = BufReader::new(reader);
        let line = timeout(
            AUTH_TIMEOUT,
            crate::protocol::read_wire_line(&mut reader, crate::invites::MAX_REQUEST_BYTES),
        )
        .await
        .context("invite request timed out")??
        .context("connection closed before the invite request")?;
        let answer = match crate::invites::JoinRequest::parse(&line) {
            Ok(request) => authority.redeem(invite_id.to_owned(), request).await,
            Err(_) => Err(crate::invites::Refusal::NotAccepted),
        };
        let mut bytes = serde_json::to_vec(&crate::invites::Answer::from(&answer))?;
        bytes.push(b'\n');
        timeout(AUTH_TIMEOUT, async {
            writer.write_all(&bytes).await?;
            writer.shutdown().await
        })
        .await
        .context("invite answer timed out")??;
        if let Err(refusal) = answer {
            bail!("invite refused: {refusal}")
        }
        Ok(())
    }

    #[cfg(test)]
    async fn serve<R>(&self, node_id: &str, crypto: &NodeCrypto, reader: &mut R) -> Result<()>
    where
        R: tokio::io::AsyncBufRead + Unpin,
    {
        self.serve_session(node_id, Uuid::nil(), crypto, reader)
            .await
    }

    async fn serve_session<R>(
        &self,
        authenticated_id: &str,
        session_id: Uuid,
        crypto: &NodeCrypto,
        reader: &mut R,
    ) -> Result<()>
    where
        R: tokio::io::AsyncBufRead + Unpin,
    {
        let (queue, mut reports) =
            report_queue::Queue::new(MAX_SESSION_REPORTS, self.inner.report_bytes.clone());
        // These futures stay owned by this session. Do not select/cancel an
        // individual read_message: its partially read frame must stay intact.
        let mut frames =
            Box::pin(self.read_session_frames(authenticated_id, session_id, crypto, reader, queue));
        let mut persistence = Box::pin(async {
            while let Some(envelope) = reports.recv().await {
                let (message, _bytes) = envelope.into_parts();
                if message["type"] == "grant_ack" {
                    self.resolve_grant_ack(authenticated_id, session_id, message)
                        .await;
                } else {
                    self.resolve_response(authenticated_id, session_id, message)
                        .await;
                }
                // The byte permit includes this active envelope through save.
            }
            Ok(())
        });
        tokio::select! {
            result = &mut frames => {
                drop(frames); // close the sender before draining an orderly EOF
                result?;
                persistence.await
            }
            result = &mut persistence => result,
        }
    }

    /// Keep a live-output frame, only for a grant this eef node is running
    /// now, on this session, that asked for live output. Anything else is
    /// dropped without ending the session.
    async fn record_live_output(&self, node: &str, session: Uuid, message: &Value) {
        let Some((id, grant_id, sequence, text)) = crate::live_output::frame(message) else {
            return;
        };
        let allowed = self.inner.pending.lock().await.get(id).is_some_and(|p| {
            p.node_id == node
                && p.session_id == session
                && p.grant.as_ref().is_some_and(|g| {
                    g.grant_id == grant_id && crate::live_output::wanted(&g.capability, &g.params)
                })
        });
        if !allowed {
            return;
        }
        let mut live = self.inner.live.lock().expect("live output");
        if live.len() >= MAX_LIVE_PARTS
            && !live.contains_key(grant_id)
            && let Some(oldest) = live
                .iter()
                .min_by_key(|(_, entry)| entry.updated)
                .map(|(key, _)| key.clone())
        {
            live.remove(&oldest);
        }
        let entry = live.entry(grant_id.to_owned()).or_insert_with(|| LiveText {
            text: String::new(),
            sequence: 0,
            updated: Instant::now(),
        });
        if sequence <= entry.sequence {
            return;
        }
        let room = crate::live_output::MAX_PART_BYTES.saturating_sub(entry.text.len());
        entry.text.push_str(crate::live_output::clip(text, room));
        entry.sequence = sequence;
        entry.updated = Instant::now();
    }

    /// What a running (or just finished) model part has written so far.
    pub fn live_output(&self, grant_id: &str) -> Option<String> {
        self.inner
            .live
            .lock()
            .ok()?
            .get(grant_id)
            .map(|entry| entry.text.clone())
    }

    async fn classify_report(&self, node: &str, session: Uuid, message: &Value) -> ReportClass {
        let Some(id) = message["id"].as_str() else {
            return ReportClass::Ignore;
        };
        let pending = self.inner.pending.lock().await;
        let Some(p) = pending
            .get(id)
            .filter(|p| p.node_id == node && p.session_id == session)
        else {
            return ReportClass::Ignore;
        };
        let Some(grant) = p.grant.clone() else {
            return if message["type"] == "response" {
                ReportClass::Control
            } else {
                ReportClass::Ignore
            };
        };
        drop(pending);
        let Ok(report) =
            serde_json::from_value::<crate::grants::GrantReport>(message["grant"].clone())
        else {
            return ReportClass::Ignore;
        };
        let kind_valid = if message["type"] == "grant_ack" {
            report.state == crate::grants::ReceiptState::Accepted
        } else {
            report.state != crate::grants::ReceiptState::Accepted
                && message["success"] == json!(report.success)
        };
        if kind_valid && report.confirms(&grant) {
            ReportClass::Grant
        } else {
            ReportClass::Ignore
        }
    }

    async fn read_session_frames<R>(
        &self,
        authenticated_id: &str,
        session_id: Uuid,
        crypto: &NodeCrypto,
        reader: &mut R,
        reports: report_queue::Queue,
    ) -> Result<()>
    where
        R: tokio::io::AsyncBufRead + Unpin,
    {
        let mut metadata = crate::context::NodeMetadata::default();
        let mut interpretation_capabilities = Vec::<String>::new();
        let mut registered = false;
        let mut receipt_offer: Option<crate::registration::Offer> = None;
        while let Some(line) =
            crate::protocol::read_wire_line(reader, crate::protocol::MAX_WIRE_LINE).await?
        {
            let mut message = crate::protocol::decode_line(crypto, &line)?;
            let traffic = &self.inner.traffic;
            traffic.received(authenticated_id, &message, line.len());
            drop(line);
            match message.get("type").and_then(Value::as_str) {
                Some("register") => {
                    require_node_id(&message, authenticated_id)?;
                    let offered = message
                        .get("registration_receipt")
                        .map(|value| {
                            serde_json::from_value::<crate::registration::Offer>(value.clone())
                        })
                        .transpose()
                        .context("invalid registration receipt offer")?;
                    if let Some(offer) = &offered {
                        offer.validate()?;
                    }
                    if registered && offered != receipt_offer {
                        bail!("registration receipt context changed within a session")
                    }
                    metadata = serde_json::from_value(
                        message
                            .get("metadata")
                            .cloned()
                            .unwrap_or_else(|| json!({})),
                    )?;
                    metadata.validate()?;
                    let network: crate::network::NetworkAdvertisement = serde_json::from_value(
                        message.get("network").cloned().unwrap_or_else(|| json!({})),
                    )?;
                    network.validate()?;
                    message["network"] = json!(network);
                    let capabilities: Vec<String> = serde_json::from_value(
                        message
                            .get("capabilities")
                            .cloned()
                            .unwrap_or_else(|| json!([])),
                    )?;
                    metadata = metadata.advertised(&capabilities);
                    message["metadata"] = json!(metadata);
                    // Optional live model state: an invalid snapshot is dropped,
                    // never trusted, and never ends the session.
                    if let Some(Err(error)) =
                        crate::model_state::Snapshot::from_registration(&message)
                    {
                        tracing::warn!(
                            node_id = authenticated_id,
                            "dropping invalid model state: {error:#}"
                        );
                        if let Some(fields) = message.as_object_mut() {
                            fields.remove(crate::model_state::REGISTRATION_FIELD);
                        }
                    }
                    if let Some(advertisement) = message.get("execution_grants") {
                        let a: crate::grants::GrantAdvertisement =
                            serde_json::from_value(advertisement.clone())?;
                        a.validate()?;
                    }
                    if let Some(value) = message.get("interpreter_service") {
                        let serving: crate::interpreter_service::Advertisement =
                            serde_json::from_value(value.clone())?;
                        serving.validate()?;
                        let connections = self.inner.connections.read().await;
                        if offered.is_none()
                            || message["execution_grants"]["available"] != true
                            || message["execution_grants"]["timing_mode"] != crate::grant_time::MODE
                            || !connections.get(authenticated_id).is_some_and(|c| {
                                c.session_id == session_id && c.credential_transport
                            })
                        {
                            bail!(
                                "Interpreter service requires private registered runtime and lease support"
                            )
                        }
                    }
                    if let Some(value) = message.get("interpreter_task_support") {
                        let support: crate::interpreter_service::TaskSupport =
                            serde_json::from_value(value.clone())?;
                        support.validate()?;
                        if message.get("interpreter_service").is_none() {
                            bail!("Interpreter task support requires serving permission")
                        }
                    }
                    if let Some(value) = message.get("grant_stop") {
                        let a: crate::grants::stop::Advertisement =
                            serde_json::from_value(value.clone())?;
                        a.validate()?;
                        if a.available && message["execution_grants"]["available"] != true {
                            bail!("Stop support requires grant support")
                        }
                    }
                    if let Some(value) = message.get("grant_stop_read") {
                        let a: crate::grants::stop::inspection::Advertisement =
                            serde_json::from_value(value.clone())?;
                        a.validate()?;
                        if a.available && message["execution_grants"]["available"] != true {
                            bail!("Stop inspection requires grant support")
                        }
                    }
                    if let Some(value) = message.get(crate::workload_stop_exit::REGISTRATION_FIELD)
                    {
                        let support: crate::workload_stop_exit::Advertisement =
                            serde_json::from_value(value.clone())?;
                        support.validate()?;
                        ensure!(
                            !support.available || message["execution_grants"]["available"] == true,
                            "Continuous stop exit inspection requires grant support"
                        );
                    }
                    let advertisement = crate::network::PeerRecord::from_registration(&message)?;
                    if let Some(value) = message.get("workload_receipts") {
                        let support: crate::workload_inspection::Advertisement =
                            serde_json::from_value(value.clone())?;
                        support.validate()?;
                        if support.available && message["execution_grants"]["available"] != true {
                            bail!("Workload inspection requires a grant receipt journal")
                        }
                    }
                    if let Some(value) = message.get("workload_vision_results") {
                        let support: crate::vision_result_inspection::Advertisement =
                            serde_json::from_value(value.clone())?;
                        support.validate()?;
                        if support.available && message["execution_grants"]["available"] != true {
                            bail!("Vision result inspection requires a grant receipt journal");
                        }
                    }
                    if let Some(value) = message.get("workload_execution") {
                        let support: crate::workload_network::Advertisement =
                            serde_json::from_value(value.clone())?;
                        support.validate()?;
                        if support.available
                            && (offered
                                .as_ref()
                                .is_none_or(|o| Some(&o.runtime_id) != support.runtime_id.as_ref())
                                || !capabilities
                                    .iter()
                                    .any(|c| c == crate::workload_leases::definition::CAPABILITY))
                        {
                            bail!("Workload support lacks its exact registered runtime/capability")
                        }
                    }
                    if let Some(value) = message.get("workload_vision_execution") {
                        let support: crate::workload_vision_network::Advertisement =
                            serde_json::from_value(value.clone())?;
                        support.validate_registration(&message)?;
                        if support.available {
                            ensure!(
                                offered.as_ref().is_some_and(
                                    |o| Some(&o.runtime_id) == support.runtime_id.as_ref()
                                ) && capabilities
                                    .iter()
                                    .any(|c| c == crate::workload_leases::definition::CAPABILITY)
                                    && message["execution_grants"]["available"] == true
                                    && message["workload_vision_results"]["available"] == true
                                    && message["grant_stop"]["available"] == true,
                                "Vision support lacks its runtime, journal, stop or result protocol"
                            );
                        }
                    }
                    if let Some(value) = message.get("peer_transfer") {
                        let support: crate::peer::plan::Advertisement =
                            serde_json::from_value(value.clone())?;
                        support.validate()?;
                        if offered
                            .as_ref()
                            .is_none_or(|o| o.runtime_id != support.runtime_generation)
                            || !capabilities.iter().any(|c| c == "peer.transfer")
                        {
                            bail!("Peer support lacks its exact registration generation")
                        }
                    }
                    let acknowledgement = offered
                        .as_ref()
                        .map(|offer| {
                            crate::registration::Receipt::new(
                                authenticated_id,
                                offer,
                                &session_id.to_string(),
                            )
                        })
                        .transpose()?;
                    if acknowledgement.is_some()
                        && !self
                            .inner
                            .connections
                            .read()
                            .await
                            .get(authenticated_id)
                            .is_some_and(|connection| connection.session_id == session_id)
                    {
                        bail!("registration session retired before acknowledgement")
                    }
                    interpretation_capabilities = capabilities;
                    let received_at_ms = now_ms();
                    message["gateway_received_ms"] = json!(received_at_ms);
                    if let Some(connection) = self
                        .inner
                        .connections
                        .write()
                        .await
                        .get_mut(authenticated_id)
                        .filter(|connection| connection.session_id == session_id)
                    {
                        connection.advertisement = Some(advertisement);
                        connection.state = Some(NodeStateSnapshot {
                            registration: state_fields(
                                &message,
                                &[
                                    "node_id",
                                    "name",
                                    "version",
                                    "specs",
                                    "capabilities",
                                    "models",
                                    "model_request_admission",
                                    "metadata",
                                    "network",
                                    "execution_grants",
                                    "interpreter_service",
                                    "interpreter_task_support",
                                    "registration_receipt",
                                    "peer_transfer",
                                    "grant_stop",
                                    "grant_stop_read",
                                    "workload_receipts",
                                    crate::workload_stop_exit::REGISTRATION_FIELD,
                                    "workload_vision_results",
                                    "workload_execution",
                                    "workload_vision_execution",
                                    crate::model_state::REGISTRATION_FIELD,
                                ],
                                received_at_ms,
                            ),
                            // Old specs/metrics must not overwrite a refreshed
                            // registration until this generation has a heartbeat.
                            heartbeat: None,
                            heartbeat_received_at: None,
                        });
                        connection.last_seen = Instant::now();
                    }
                    // Derived from this socket, never trusted from wire input.
                    message["gateway_registration_refresh"] = json!(registered);
                    registered = true;
                    receipt_offer = offered;
                    message["node_id"] = Value::String(authenticated_id.into());
                    let _ = self.inner.events.send(NodeEvent::Registered(message));
                    if let Some(acknowledgement) = acknowledgement {
                        let connections = self.inner.connections.read().await;
                        let connection = connections
                            .get(authenticated_id)
                            .filter(|connection| connection.session_id == session_id)
                            .context("registration session retired before acknowledgement")?;
                        connection
                            .sender
                            .try_send(json!(acknowledgement))
                            .context("registration acknowledgement queue unavailable")?;
                    }
                }
                Some("heartbeat") => {
                    require_node_id(&message, authenticated_id)?;
                    if !registered {
                        bail!("register before sending heartbeats")
                    }
                    let received_at_ms = now_ms();
                    let received_at = Instant::now();
                    message["gateway_received_ms"] = json!(received_at_ms);
                    if let Some(raw) = message.get("memory_availability")
                        && crate::protocol::MemoryAvailability::from_value(raw).is_none()
                    {
                        message
                            .as_object_mut()
                            .expect("heartbeat object")
                            .remove("memory_availability");
                    }
                    if let Some(raw) = message.get("local_activity")
                        && crate::local_activity::LocalActivity::from_value(raw).is_none()
                    {
                        message
                            .as_object_mut()
                            .expect("heartbeat object")
                            .remove("local_activity");
                    }
                    if let Some(raw) = message.get("local_usage")
                        && crate::local_activity::Usage::from_value(raw).is_none()
                    {
                        message
                            .as_object_mut()
                            .expect("heartbeat object")
                            .remove("local_usage");
                    }
                    if let Some(raw) = message.get("displays")
                        && crate::displays::from_value(raw).is_none()
                    {
                        message
                            .as_object_mut()
                            .expect("heartbeat object")
                            .remove("displays");
                    }
                    if let Some(raw) = message.get("disks")
                        && crate::disks::from_value(raw).is_none()
                    {
                        message
                            .as_object_mut()
                            .expect("heartbeat object")
                            .remove("disks");
                    }
                    if let Some(raw) = message.get("gpus")
                        && crate::gpu_sensors::from_value(raw).is_none()
                    {
                        message
                            .as_object_mut()
                            .expect("heartbeat object")
                            .remove("gpus");
                    }
                    if let Some(raw) = message.get("backends")
                        && crate::backends::from_value(raw).is_none()
                    {
                        message
                            .as_object_mut()
                            .expect("heartbeat object")
                            .remove("backends");
                    }
                    if let Some(raw) = message.get("modules")
                        && crate::modules::ids_from_value(raw).is_none()
                    {
                        message
                            .as_object_mut()
                            .expect("heartbeat object")
                            .remove("modules");
                    }
                    // Plain values: a wrong type is dropped here, and the
                    // coordinator checks the version's text.
                    if message.get("bypass").is_some_and(|v| !v.is_boolean()) {
                        message
                            .as_object_mut()
                            .expect("heartbeat object")
                            .remove("bypass");
                    }
                    if message
                        .get("eefn_version")
                        .is_some_and(|v| v.as_str().is_none_or(|v| v.len() > 64))
                    {
                        message
                            .as_object_mut()
                            .expect("heartbeat object")
                            .remove("eefn_version");
                    }
                    // What does not read as a list stays, as one that closes all.
                    if let Some(list) = message.get("module_commands") {
                        message["module_commands"] =
                            json!(crate::module_commands::Report::from_value(list));
                    }
                    if message
                        .get("adapters")
                        .is_some_and(|v| crate::adapters::from_value(v).is_none())
                    {
                        message
                            .as_object_mut()
                            .expect("heartbeat object")
                            .remove("adapters");
                    }
                    if message
                        .get("module_offers")
                        .is_some_and(|v| crate::module_offers::from_value(v).is_none())
                    {
                        message
                            .as_object_mut()
                            .expect("heartbeat object")
                            .remove("module_offers");
                    }
                    if let Some(connection) = self
                        .inner
                        .connections
                        .write()
                        .await
                        .get_mut(authenticated_id)
                        .filter(|connection| connection.session_id == session_id)
                    {
                        connection.last_seen = Instant::now();
                        if let Some(state) = &mut connection.state {
                            // Told once and when they change, so they stay.
                            if message.get("module_offers").is_none()
                                && let Some(told) = state
                                    .heartbeat
                                    .as_ref()
                                    .and_then(|last| last.get("module_offers"))
                            {
                                message["module_offers"] = told.clone();
                            }
                            state.heartbeat = Some(state_fields(
                                &message,
                                &[
                                    "node_id",
                                    "load",
                                    "latency_ms",
                                    "specs",
                                    "memory_availability",
                                    "local_activity",
                                    // Kept so the coordinator's reads of the stored
                                    // heartbeat see the monitors too.
                                    "displays",
                                    "disks",
                                    "local_usage",
                                    "gpus",
                                    "adapters",
                                    "backends",
                                    "modules",
                                    "bypass",
                                    "eefn_version",
                                    "module_commands",
                                    "module_offers",
                                ],
                                received_at_ms,
                            ));
                            state.heartbeat_received_at = Some(received_at);
                        }
                    }
                    message["node_id"] = Value::String(authenticated_id.into());
                    let _ = self.inner.events.send(NodeEvent::Heartbeat(message));
                }
                Some("submit") => {
                    require_node_id(&message, authenticated_id)?;
                    if !registered {
                        bail!("register before submitting work")
                    }
                    let id = message["id"]
                        .as_str()
                        .context("submission requires an id")?;
                    let request_id =
                        match message.get("operation_id").filter(|value| !value.is_null()) {
                            Some(value) => {
                                let id = value
                                    .as_str()
                                    .context("operation ID must be a UUID string")?;
                                crate::job_commands::validate_operation_id(id)?;
                                id
                            }
                            None => id,
                        };
                    let origin = crate::context::RequestContext::new(
                        request_id.into(),
                        authenticated_id.into(),
                        metadata.area.clone(),
                    )?;
                    message["request_context"] = json!(origin);
                    // Overwrite caller-supplied context with the same accepted
                    // registration snapshot as this session's origin area.
                    message["interpretation_capabilities"] = json!(interpretation_capabilities);
                    message["node_id"] = Value::String(authenticated_id.into());
                    message["gateway_session_id"] = json!(session_id.to_string());
                    // Principal signatures are accepted only over the eef
                    // node's own pinned-TLS session; never trust the caller's claim.
                    let credential_transport = self
                        .inner
                        .connections
                        .read()
                        .await
                        .get(authenticated_id)
                        .is_some_and(|c| c.session_id == session_id && c.credential_transport);
                    message["credential_transport"] = json!(credential_transport);
                    let _ = self.inner.events.send(NodeEvent::Submission(message));
                }
                Some("grant_lease_probe") => {
                    if !registered {
                        bail!("register before requesting a grant lease")
                    }
                    self.reply_grant_lease(authenticated_id, session_id, message)
                        .await?;
                }
                Some(
                    "workload_probe" | "workload_ack" | "workload_event" | "workload_complete"
                    | "workload_rejected",
                ) => {
                    if !registered {
                        bail!("register before workload control")
                    }
                    self.inner
                        .workloads
                        .route(authenticated_id, session_id, message)?;
                }
                Some("grant_ack" | "response") => {
                    match self
                        .classify_report(authenticated_id, session_id, &message)
                        .await
                    {
                        ReportClass::Ignore => {}
                        ReportClass::Control => {
                            self.resolve_response(authenticated_id, session_id, message)
                                .await
                        }
                        ReportClass::Grant => {
                            reports.try_send(message)?;
                            tokio::task::yield_now().await;
                        }
                    }
                }
                Some("announce") => {}
                Some(crate::live_output::KIND) => {
                    if registered {
                        self.record_live_output(authenticated_id, session_id, &message)
                            .await;
                    }
                }
                Some(kind) => warn!(
                    node_id = authenticated_id,
                    kind, "ignored unknown node message"
                ),
                None => warn!(node_id = authenticated_id, "ignored message without type"),
            }
        }
        Ok(())
    }

    async fn verify_auth_with(&self, crypto: &NodeCrypto, auth: &Value) -> Result<String> {
        if auth.get("type").and_then(Value::as_str) != Some("auth") {
            bail!("auth failed")
        }
        if auth.get("protocol").and_then(Value::as_u64) != Some(PROTOCOL_VERSION) {
            bail!("unsupported protocol")
        }
        let text = |key| auth.get(key).and_then(Value::as_str).context("auth failed");
        let node_id = text("node_id")?;
        crate::network::validate_remote_node_id(node_id)?;
        let version = text("version")?;
        let nonce = text("nonce")?;
        let timestamp = text("timestamp")?;
        let signature = text("signature")?;
        if version.len() > 128
            || nonce.is_empty()
            || nonce.len() > 128
            || nonce.chars().any(char::is_control)
            || timestamp.len() > 20
            || signature.len() > 128
        {
            bail!("invalid node id")
        }
        let timestamp_ms: i64 = timestamp.parse().context("invalid auth timestamp")?;
        let local_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        if local_ms.abs_diff(timestamp_ms) > AUTH_CLOCK_SKEW_MS as u64 {
            bail!("the clocks of this PC and the coordinator are more than 5 minutes apart")
        }
        let raw = format!("{nonce}|{node_id}|{version}|{timestamp}");
        if !crypto.verify(raw.as_bytes(), signature) {
            bail!("auth failed")
        }
        let mut nonces = self.inner.nonces.lock().await;
        nonces.retain(|_, seen| seen.elapsed() < Duration::from_secs(10 * 60));
        let receipt = (node_id.to_owned(), nonce.to_owned());
        if nonces.contains_key(&receipt) {
            bail!("replayed auth")
        }
        if nonces.len() >= MAX_AUTH_NONCES {
            bail!("authentication replay cache at capacity")
        }
        nonces.insert(receipt, Instant::now());
        Ok(node_id.into())
    }

    async fn reply_grant_lease(&self, node: &str, session: Uuid, message: Value) -> Result<()> {
        let query: crate::grant_time::LeaseQuery = serde_json::from_value(message)?;
        query.validate()?;
        if query.node_id != node || query.session_id != session.to_string() {
            bail!("Lease query identity changed")
        }
        let connections = self.inner.connections.read().await;
        let connection = connections
            .get(node)
            .filter(|c| c.session_id == session)
            .context("Lease session retired")?;
        self.check_grant_connection(connection)?;
        self.check_lease_connection(connection)?;
        let mut pending = self.inner.pending.lock().await;
        let request = pending
            .get_mut(&query.request_id)
            .context("Lease issuance no longer pending")?;
        if request.node_id != node
            || request.session_id != session
            || request.acknowledged
            || request.checkpoint.is_some()
            || request.lease_probe_id.is_some()
            || !request.grant.as_ref().is_some_and(|g| query.confirms(g))
        {
            bail!("Lease query mismatched or already used")
        }
        let deadline = request
            .lease_deadline
            .context("Pending request has no issued lease")?;
        let remaining_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(crate::grants::MAX_MODEL_DURATION_MS as u128) as u64;
        let reply = crate::grant_time::LeaseReply::new(&query, remaining_ms);
        // One proof only, never renewal. Queue residence is included in the
        // node's complete measured round trip and cannot extend this deadline.
        request.lease_probe_id = Some(query.id.clone());
        connection
            .sender
            .try_send(json!(reply))
            .context("Lease reply queue unavailable")?;
        Ok(())
    }
    async fn resolve_response(&self, authenticated_id: &str, session_id: Uuid, message: Value) {
        let Some(id) = message.get("id").and_then(Value::as_str).map(str::to_owned) else {
            return;
        };
        let mut requests = self.inner.pending.lock().await;
        if !requests.get(&id).is_some_and(|pending| {
            pending.node_id == authenticated_id
                && pending.session_id == session_id
                && pending.checkpoint.is_none()
                && pending.grant.as_ref().is_none_or(|g| {
                    serde_json::from_value::<crate::grants::GrantReport>(message["grant"].clone())
                        .is_ok_and(|r| {
                            r.confirms(g)
                                && r.state != crate::grants::ReceiptState::Accepted
                                && message["success"] == json!(r.success)
                                && if r.state == crate::grants::ReceiptState::Rejected {
                                    !pending.acknowledged
                                } else {
                                    pending.acknowledged
                                        // A consumed destination may fail to bind
                                        // before readiness. This is uncertainty,
                                        // never rejection or permission to send.
                                        || (r.state == crate::grants::ReceiptState::Unknown
                                            && g.capability == "peer.transfer"
                                            && pending.lease_probe_id.is_some())
                                }
                        })
                })
        }) {
            return;
        }
        if let Some(pending) = requests.remove(&id) {
            drop(requests);
            if let Some(observer) = &pending.observer {
                let report =
                    serde_json::from_value::<crate::grants::GrantReport>(message["grant"].clone())
                        .expect("validated grant report");
                let saved = self
                    .inner
                    .report_workers
                    .record(observer.clone(), report)
                    .await;
                if saved.is_err() || self.inner.report_workers.is_closing() {
                    let _ = pending.sender.send(json!({"success":false,"error_type":"GrantJournalError","error":"Grant completion checkpoint failed; effects may have happened"}));
                    return;
                }
                // Keep the successful checkpoint owned through delivery.
                let _owned = saved.expect("successful report checkpoint");
                let _ = pending.sender.send(message);
                return;
            }
            let _ = pending.sender.send(message);
        }
    }
    async fn resolve_grant_ack(&self, node: &str, session: Uuid, message: Value) {
        let Some(id) = message["id"].as_str().map(str::to_owned) else {
            return;
        };
        let mut pending = self.inner.pending.lock().await;
        let Some(p) = pending.get_mut(&id).filter(|p| {
            p.node_id == node
                && p.session_id == session
                && !p.acknowledged
                && p.checkpoint.is_none()
        }) else {
            return;
        };
        let Some(g) = &p.grant else { return };
        let Ok(r) = serde_json::from_value::<crate::grants::GrantReport>(message["grant"].clone())
        else {
            return;
        };
        if r.state == crate::grants::ReceiptState::Accepted
            && r.confirms(g)
            && p.lease_probe_id.is_some()
            && p.lease_deadline
                .is_some_and(|deadline| Instant::now() < deadline)
        {
            let checkpoint = Uuid::new_v4();
            p.checkpoint = Some(checkpoint);
            let observer = p.observer.clone();
            drop(pending);
            let saved = match observer {
                Some(observer) => self
                    .inner
                    .report_workers
                    .record(observer, r.clone())
                    .await
                    .map(Some),
                None => Ok(None),
            };
            let mut pending = self.inner.pending.lock().await;
            let Some(p) = pending.get_mut(&id).filter(|p| {
                p.node_id == node
                    && p.session_id == session
                    && p.checkpoint == Some(checkpoint)
                    && !p.acknowledged
                    && p.grant.as_ref().is_some_and(|g| r.confirms(g))
            }) else {
                // Timeout/disconnect/replacement won; never restore correlation.
                return;
            };
            if saved.is_err() || self.inner.report_workers.is_closing() {
                if let Some(p) = pending.remove(&id) {
                    let _ = p.sender.send(json!({"success":false,"error_type":"GrantJournalError","error":"Grant acceptance checkpoint failed; effects may have happened"}));
                }
                return;
            }
            p.checkpoint = None;
            p.acknowledged = true;
            let _ = self.inner.events.send(NodeEvent::GrantAccepted(json!(r)));
        }
    }

    async fn fail_pending_for(&self, node_id: &str, session_id: Uuid) {
        self.inner.workloads.disconnect(node_id, session_id);
        let mut pending = self.inner.pending.lock().await;
        let ids = pending
            .iter()
            .filter(|(_, request)| request.node_id == node_id && request.session_id == session_id)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in ids {
            if let Some(request) = pending.remove(&id) {
                let _ = request.sender.send(json!({"type": "response", "id": id, "success": false, "error": "node disconnected"}));
            }
        }
    }
}

fn state_fields(message: &Value, fields: &[&str], received_at_ms: u64) -> Value {
    let mut snapshot = serde_json::Map::new();
    for field in fields {
        if let Some(value) = message.get(*field) {
            snapshot.insert((*field).into(), value.clone());
        }
    }
    // Gateway receipt time, never a node-authored timestamp. Reconciliation
    // must preserve original freshness instead of making cached state new.
    snapshot.insert("gateway_received_ms".into(), json!(received_at_ms));
    Value::Object(snapshot)
}

fn require_node_id(message: &Value, authenticated_id: &str) -> Result<()> {
    if message.get("node_id").and_then(Value::as_str) != Some(authenticated_id) {
        bail!("node id does not match authenticated connection")
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_legacy_transport_has_no_key_and_does_not_require_a_dummy_secret() {
        let policy = crate::authentication::AuthenticationPolicy {
            allow_legacy: false,
            legacy_this_pc_only: false,
            ..Default::default()
        };
        for unused in ["", "CHANGE_ME", "short"] {
            let server =
                NodeServer::with_authentication(unused, "127.0.0.1", 0, policy.clone()).unwrap();
            assert!(server.inner.crypto.is_none());
        }
        assert!(NodeServer::new("", "127.0.0.1", 0).is_err());
        let mut invalid = policy;
        invalid
            .credentials
            .insert("owner".into(), Some("weak".into()));
        assert!(
            NodeServer::with_authentication("", "127.0.0.1", 0, invalid).is_err(),
            "disabled legacy is not a credential validation bypass"
        );
    }

    #[tokio::test]
    async fn a_check_says_no_while_an_older_session_is_held() {
        let server =
            NodeServer::with_authentication("test-only-secret", "127.0.0.1", 0, Default::default())
                .unwrap();
        server.start().await.unwrap();
        server.set_coordinator_epoch("main", 2);
        server.set_coordinator_priority(7);
        for held in [false, true, false] {
            if held {
                let mut active = server.inner.active_ids.lock().unwrap();
                active.insert("laptop".into());
            }
            let stream = TcpStream::connect(("127.0.0.1", server.port()))
                .await
                .unwrap();
            let (reader, mut writer) = stream.into_split();
            let mut reader = BufReader::new(reader);
            let crypto = NodeCrypto::new("test-only-secret").unwrap();
            let mut auth = crate::protocol::build_auth(&crypto, "laptop", crate::VERSION);
            auth["check"] = json!(true);
            write_message(&crypto, &mut writer, &auth).await.unwrap();
            let reply = timeout(Duration::from_secs(3), read_message(&crypto, &mut reader))
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(reply["type"], if held { "denied" } else { "ok" });
            if !held {
                assert_eq!(reply["coordinator_epoch"], 2);
                assert_eq!(reply["coordinator_priority"], 7);
            }
            // A check never takes or frees the place of a session.
            let was = server.inner.active_ids.lock().unwrap().remove("laptop");
            assert_eq!(was, held);
        }
        server.stop().await;
    }

    #[tokio::test]
    async fn legacy_auth_rejects_identity_aliases_before_policy_and_replay_receipts() {
        let policy = crate::authentication::AuthenticationPolicy {
            credentials: std::collections::BTreeMap::from([
                ("protected".into(), Some("a".repeat(64))),
                ("revoked".into(), None),
            ]),
            ..Default::default()
        };
        let server =
            NodeServer::with_authentication("legacy-secret", "127.0.0.1", 0, policy).unwrap();
        server.start().await.unwrap();
        for (signed, claimed) in [
            ("protected", " protected"),
            ("protected", "protected "),
            ("revoked", " revoked "),
            ("revoked", "\u{2003}revoked\u{2003}"),
            ("local", "local"),
            ("*", "*"),
            ("bad\0id", "bad\0id"),
        ] {
            let stream = TcpStream::connect(("127.0.0.1", server.port()))
                .await
                .unwrap();
            let (reader, mut writer) = stream.into_split();
            let mut reader = BufReader::new(reader);
            let crypto = NodeCrypto::new("legacy-secret").unwrap();
            let mut auth = crate::protocol::build_auth(&crypto, signed, crate::VERSION);
            // Keep the signature over the canonical ID. The previous server
            // consulted policy before trimming, then verified the trimmed ID.
            auth["node_id"] = json!(claimed);
            write_message(&crypto, &mut writer, &auth).await.unwrap();
            let response = timeout(Duration::from_secs(3), read_message(&crypto, &mut reader))
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(response["type"], "denied", "claimed={claimed:?}");
            assert_eq!(
                server.connection_counts().await,
                ConnectionCounts::default()
            );
            assert!(server.inner.active_ids.lock().unwrap().is_empty());
            assert!(server.inner.nonces.lock().await.is_empty());
        }
        server.stop().await;
    }

    #[tokio::test]
    async fn credential_transport_refuses_plaintext_downgrade_and_retires_partial_tls() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let key = "a".repeat(64);
        let identity = crate::tls::CoordinatorIdentity::generate().unwrap();
        let policy = crate::authentication::AuthenticationPolicy {
            credentials: std::collections::BTreeMap::from([("a".into(), Some(key.clone()))]),
            tls: Some(identity),
            ..Default::default()
        };
        let server =
            NodeServer::with_authentication("legacy-secret", "127.0.0.1", 0, policy).unwrap();
        server.start().await.unwrap();
        for version in [1, 2] {
            let mut stream = TcpStream::connect(("127.0.0.1", server.port()))
                .await
                .unwrap();
            let line = format!(
                "{{\"type\":\"node_credential\",\"schema_version\":{version},\"node_id\":\"a\"}}\n"
            );
            stream.write_all(line.as_bytes()).await.unwrap();
            // Static-key framing must not be accepted outside TLS, even though
            // the correct independent secret can authenticate that inner frame.
            let crypto = NodeCrypto::new(&key).unwrap();
            let _ = write_message(
                &crypto,
                &mut stream,
                &crate::protocol::build_auth(&crypto, "a", crate::VERSION),
            )
            .await;
            let mut response = Vec::new();
            let _ = timeout(Duration::from_secs(3), stream.read_to_end(&mut response))
                .await
                .unwrap();
            assert_eq!(
                server.connection_counts().await,
                ConnectionCounts::default()
            );
            assert!(server.inner.nonces.lock().await.is_empty());
        }
        let mut stream = TcpStream::connect(("127.0.0.1", server.port()))
            .await
            .unwrap();
        crate::authentication::write_selector(&mut stream, "a")
            .await
            .unwrap();
        // Shutdown owns a TLS handshake too; no detached task/identity may linger.
        timeout(Duration::from_secs(3), server.stop())
            .await
            .unwrap();
        let mut response = Vec::new();
        let _ = timeout(Duration::from_secs(3), stream.read_to_end(&mut response))
            .await
            .unwrap();
        assert!(server.inner.active_ids.lock().unwrap().is_empty());
        assert_eq!(
            server.connection_counts().await,
            ConnectionCounts::default()
        );
    }

    #[tokio::test]
    async fn independent_keys_enforce_identity_and_never_downgrade() {
        let key_a = "a".repeat(64);
        let key_b = "b".repeat(64);
        for (selector, claimed, secret, allow_legacy, accepted) in [
            (Some("a"), "a", key_a.as_str(), true, true),
            (Some("b"), "b", key_b.as_str(), false, true),
            (Some("b"), "b", key_a.as_str(), true, false),
            (Some("a"), "b", key_a.as_str(), true, false),
            (Some("a"), "a", "legacy-secret", true, false),
            (Some("revoked"), "revoked", key_a.as_str(), true, false),
            (Some("unknown"), "unknown", key_a.as_str(), true, false),
            (None, "a", "legacy-secret", true, false),
            (None, "revoked", "legacy-secret", true, false),
            (None, "old-node", "legacy-secret", true, true),
            (None, "old-node", "legacy-secret", false, false),
        ] {
            let identity = crate::tls::CoordinatorIdentity::generate().unwrap();
            let policy = crate::authentication::AuthenticationPolicy {
                allow_legacy,
                legacy_this_pc_only: false,
                tls: Some(identity.clone()),
                credentials: std::collections::BTreeMap::from([
                    ("a".into(), Some(key_a.clone())),
                    ("b".into(), Some(key_b.clone())),
                    ("revoked".into(), None),
                ]),
            };
            let server =
                NodeServer::with_authentication("legacy-secret", "127.0.0.1", 0, policy).unwrap();
            let mut events = server.subscribe();
            server.start().await.unwrap();
            let mut stream = TcpStream::connect(("127.0.0.1", server.port()))
                .await
                .unwrap();
            let stream: crate::tls::NodeStream = if let Some(id) = selector {
                crate::authentication::write_selector(&mut stream, id)
                    .await
                    .unwrap();
                let secured = crate::tls::connect(
                    stream,
                    &identity.certificate,
                    crate::tls::client_config(&identity.certificate).unwrap(),
                )
                .await;
                if matches!(id, "unknown" | "revoked") {
                    assert!(secured.is_err());
                    assert_eq!(
                        server.connection_counts().await,
                        ConnectionCounts::default()
                    );
                    assert!(server.inner.nonces.lock().await.is_empty());
                    server.stop().await;
                    continue;
                }
                secured.unwrap()
            } else {
                Box::new(stream)
            };
            let (reader, mut writer) = tokio::io::split(stream);
            let mut reader = BufReader::new(reader);
            let crypto = NodeCrypto::new(secret).unwrap();
            // Send auth without a probe to exercise both supported entry paths.
            let _ = write_message(
                &crypto,
                &mut writer,
                &crate::protocol::build_auth(&crypto, claimed, crate::VERSION),
            )
            .await;
            let reply = timeout(Duration::from_secs(3), read_message(&crypto, &mut reader))
                .await
                .unwrap();
            let ok = reply.ok().flatten().is_some_and(|v| v["type"] == "ok");
            assert_eq!(
                ok, accepted,
                "selector={selector:?} claimed={claimed} legacy={allow_legacy}"
            );
            if !accepted {
                assert_eq!(
                    server.connection_counts().await,
                    ConnectionCounts::default()
                );
                assert!(
                    server.inner.nonces.lock().await.is_empty(),
                    "unauthorized identity must not poison the replay cache"
                );
            } else {
                write_message(
                    &crypto,
                    &mut writer,
                    &json!({"type":"register","node_id":claimed}),
                )
                .await
                .unwrap();
                assert!(matches!(
                    timeout(Duration::from_secs(3), events.recv())
                        .await
                        .unwrap()
                        .unwrap(),
                    NodeEvent::Registered(_)
                ));
                // Exercise the selected key in both directions after authentication.
                server
                    .send_to_node(claimed, json!({"type":"test","private":"pair-only"}))
                    .await
                    .unwrap();
                assert_eq!(
                    read_message(&crypto, &mut reader).await.unwrap().unwrap()["private"],
                    "pair-only"
                );
            }
            server.stop().await;
            assert!(server.inner.active_ids.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn extreme_auth_timestamps_fail_closed_without_panicking() {
        let server = NodeServer::new("legacy-secret", "127.0.0.1", 0).unwrap();
        for timestamp in [i64::MIN, i64::MAX] {
            let mut auth = crate::protocol::build_auth(
                server.inner.crypto.as_ref().unwrap(),
                "a",
                crate::VERSION,
            );
            auth["timestamp"] = json!(timestamp.to_string());
            assert!(
                server
                    .verify_auth_with(server.inner.crypto.as_ref().unwrap(), &auth)
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn bounded_legacy_timestamp_nonces_remain_compatible() {
        let server = NodeServer::new("legacy-secret", "127.0.0.1", 0).unwrap();
        let mut auth =
            crate::protocol::build_auth(server.inner.crypto.as_ref().unwrap(), "old-node", "0.3.2");
        auth["nonce"] = json!(crate::protocol::now_ms().to_string());
        let raw = format!(
            "{}|old-node|0.3.2|{}",
            auth["nonce"].as_str().unwrap(),
            auth["timestamp"].as_str().unwrap()
        );
        auth["signature"] = json!(server.inner.crypto.as_ref().unwrap().sign(raw.as_bytes()));
        assert_eq!(
            server
                .verify_auth_with(server.inner.crypto.as_ref().unwrap(), &auth)
                .await
                .unwrap(),
            "old-node"
        );
        assert!(
            server
                .verify_auth_with(server.inner.crypto.as_ref().unwrap(), &auth)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn exact_identity_nonce_pairs_cannot_collide_through_delimiters() {
        let server = NodeServer::new("legacy-secret", "127.0.0.1", 0).unwrap();
        for (id, nonce) in [("a:b", "c"), ("a", "b:c")] {
            let mut auth = crate::protocol::build_auth(
                server.inner.crypto.as_ref().unwrap(),
                id,
                crate::VERSION,
            );
            auth["nonce"] = json!(nonce);
            let raw = format!(
                "{nonce}|{id}|{}|{}",
                crate::VERSION,
                auth["timestamp"].as_str().unwrap()
            );
            auth["signature"] = json!(server.inner.crypto.as_ref().unwrap().sign(raw.as_bytes()));
            assert_eq!(
                server
                    .verify_auth_with(server.inner.crypto.as_ref().unwrap(), &auth)
                    .await
                    .unwrap(),
                id
            );
            assert!(
                server
                    .verify_auth_with(server.inner.crypto.as_ref().unwrap(), &auth)
                    .await
                    .is_err()
            );
        }
        assert_eq!(server.inner.nonces.lock().await.len(), 2);
    }

    #[tokio::test]
    async fn authentication_replay_cache_is_bounded_and_rejections_do_not_extend_receipts() {
        let server = NodeServer::new("legacy-secret", "127.0.0.1", 0).unwrap();
        let auth =
            crate::protocol::build_auth(server.inner.crypto.as_ref().unwrap(), "a", crate::VERSION);
        server
            .verify_auth_with(server.inner.crypto.as_ref().unwrap(), &auth)
            .await
            .unwrap();
        let original = server.inner.nonces.lock().await.clone();
        assert!(
            server
                .verify_auth_with(server.inner.crypto.as_ref().unwrap(), &auth)
                .await
                .is_err()
        );
        assert_eq!(*server.inner.nonces.lock().await, original);
        {
            let mut cache = server.inner.nonces.lock().await;
            for n in 1..MAX_AUTH_NONCES {
                cache.insert(("fixture".into(), n.to_string()), Instant::now());
            }
        }
        let fresh =
            crate::protocol::build_auth(server.inner.crypto.as_ref().unwrap(), "a", crate::VERSION);
        assert!(
            server
                .verify_auth_with(server.inner.crypto.as_ref().unwrap(), &fresh)
                .await
                .is_err()
        );
        assert_eq!(server.inner.nonces.lock().await.len(), MAX_AUTH_NONCES);
        server
            .inner
            .nonces
            .lock()
            .await
            .values_mut()
            .for_each(|seen| *seen = Instant::now() - Duration::from_secs(601));
        server
            .verify_auth_with(server.inner.crypto.as_ref().unwrap(), &fresh)
            .await
            .unwrap();
        assert_eq!(server.inner.nonces.lock().await.len(), 1);
    }

    impl NodeServer {
        fn turn(&self) -> gate::Turn {
            let ip = std::net::Ipv4Addr::LOCALHOST.into();
            self.inner.waiting.enter(Entry::Network, ip).unwrap()
        }
    }

    #[tokio::test]
    async fn connection_counts_distinguish_auth_registration_and_disconnect() {
        for valid in [true, false] {
            let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let stream = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (accepted, peer) = listener.accept().await.unwrap();
            let handler = server.clone();
            let task = tokio::spawn(async move {
                handler
                    .handle_connection(accepted, peer, Entry::Network, handler.turn())
                    .await
            });
            let (reader, mut writer) = stream.into_split();
            let mut reader = BufReader::new(reader);
            let mut events = server.subscribe();
            let crypto = server.inner.crypto.as_ref().unwrap();
            assert_eq!(
                server.connection_counts().await,
                ConnectionCounts::default()
            );
            write_message(
                crypto,
                &mut writer,
                &crate::protocol::build_auth(crypto, "fixture", crate::VERSION),
            )
            .await
            .unwrap();
            let reply = timeout(Duration::from_secs(5), read_message(crypto, &mut reader))
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(reply["type"], "ok");
            timeout(Duration::from_secs(5), async {
                while server.connection_counts().await.connected_node_count == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(
                server.connection_counts().await,
                ConnectionCounts {
                    connected_node_count: 1,
                    registered_node_count: 0,
                    registration_pending_node_count: 1,
                }
            );
            let registration = if valid {
                json!({"type":"register","node_id":"fixture","capabilities":[]})
            } else {
                json!({"type":"register","node_id":"fixture","network":{"advertised_address":"http://invalid/path"}})
            };
            write_message(crypto, &mut writer, &registration)
                .await
                .unwrap();
            if valid {
                for refresh in [false, true] {
                    if refresh {
                        write_message(crypto, &mut writer, &registration)
                            .await
                            .unwrap();
                    }
                    assert!(matches!(
                        timeout(Duration::from_secs(5), events.recv())
                            .await
                            .unwrap()
                            .unwrap(),
                        NodeEvent::Registered(_)
                    ));
                    // Even a node advertising no capabilities is registered, not work-ready.
                    assert_eq!(
                        server.connection_counts().await,
                        ConnectionCounts {
                            connected_node_count: 1,
                            registered_node_count: 1,
                            registration_pending_node_count: 0,
                        }
                    );
                }
            }
            drop(writer);
            drop(reader);
            let result = timeout(Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(result.is_ok(), valid);
            assert!(matches!(
                timeout(Duration::from_secs(5), events.recv())
                    .await
                    .unwrap()
                    .unwrap(),
                NodeEvent::Down(_)
            ));
            assert_eq!(
                server.registered_nodes().await.len(),
                1,
                "historical routes survive disconnect"
            );
            assert_eq!(
                server.connection_counts().await,
                ConnectionCounts::default()
            );
            assert_eq!(
                serde_json::to_value(server.connection_counts().await).unwrap(),
                json!({
                    "connected_node_count":0,"registered_node_count":0,"registration_pending_node_count":0
                }),
                "no addresses or node identities in diagnostic counts"
            );
        }
    }
    #[tokio::test]
    async fn optional_registration_receipts_are_session_bound_and_refresh_context_is_immutable() {
        for change_context in [false, true] {
            let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let stream = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (accepted, peer) = listener.accept().await.unwrap();
            let handler = server.clone();
            let task = tokio::spawn(async move {
                handler
                    .handle_connection(accepted, peer, Entry::Network, handler.turn())
                    .await
            });
            let (reader, mut writer) = stream.into_split();
            let mut reader = BufReader::new(reader);
            let crypto = server.inner.crypto.as_ref().unwrap();
            write_message(
                crypto,
                &mut writer,
                &crate::protocol::build_auth(crypto, "stable", crate::VERSION),
            )
            .await
            .unwrap();
            let authenticated = timeout(Duration::from_secs(5), read_message(crypto, &mut reader))
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let runtime = Uuid::new_v4().to_string();
            let offer = crate::registration::Offer::new(&runtime).unwrap();
            let mut registration_events = server.subscribe();
            let registration = json!({"type":"register","node_id":"stable","registration_receipt":offer,"gateway_registration_refresh":true});
            write_message(crypto, &mut writer, &registration)
                .await
                .unwrap();
            let ack = timeout(Duration::from_secs(5), read_message(crypto, &mut reader))
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let ack: crate::registration::Receipt = serde_json::from_value(ack).unwrap();
            ack.validate(
                "stable",
                &offer,
                authenticated["grant_session_id"].as_str().unwrap(),
            )
            .unwrap();
            assert_eq!(server.connection_counts().await.registered_node_count, 1);
            let NodeEvent::Registered(first) = registration_events.recv().await.unwrap() else {
                panic!("Missing first registration")
            };
            assert_eq!(first["gateway_registration_refresh"], false);
            let mut refreshed = registration;
            refreshed["gateway_registration_refresh"] = json!(false);
            if change_context {
                refreshed["registration_receipt"] =
                    json!(crate::registration::Offer::new(&runtime).unwrap());
            }
            write_message(crypto, &mut writer, &refreshed)
                .await
                .unwrap();
            if change_context {
                assert!(
                    timeout(Duration::from_secs(5), task)
                        .await
                        .unwrap()
                        .unwrap()
                        .is_err()
                );
                assert_eq!(server.connection_counts().await.connected_node_count, 0);
            } else {
                let refreshed = timeout(Duration::from_secs(5), read_message(crypto, &mut reader))
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                let refreshed: crate::registration::Receipt =
                    serde_json::from_value(refreshed).unwrap();
                let NodeEvent::Registered(update) = registration_events.recv().await.unwrap()
                else {
                    panic!("Missing registration refresh")
                };
                assert_eq!(update["gateway_registration_refresh"], true);
                refreshed
                    .validate(
                        "stable",
                        &offer,
                        authenticated["grant_session_id"].as_str().unwrap(),
                    )
                    .unwrap();
                drop(writer);
                drop(reader);
                timeout(Duration::from_secs(5), task)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
            }
        }
    }

    #[tokio::test]
    async fn gateway_stop_clears_live_diagnostic_counts() {
        let (server, _receiver) = queued_test_server().await;
        assert_eq!(
            server
                .connection_counts()
                .await
                .registration_pending_node_count,
            1
        );
        server.stop().await;
        assert_eq!(
            server.connection_counts().await,
            ConnectionCounts::default()
        );
    }

    #[tokio::test]
    async fn gateway_stop_retires_sessions_before_restarting_same_identity() {
        let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
        let mut events = server.subscribe();
        for _ in 0..2 {
            server.start().await.unwrap();
            let stream = TcpStream::connect(("127.0.0.1", server.port()))
                .await
                .unwrap();
            let (reader, mut writer) = stream.into_split();
            let mut reader = BufReader::new(reader);
            let crypto = server.inner.crypto.as_ref().unwrap();
            write_message(
                crypto,
                &mut writer,
                &crate::protocol::build_auth(crypto, "fixture", crate::VERSION),
            )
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
            write_message(
                crypto,
                &mut writer,
                &json!({"type":"register","node_id":"fixture"}),
            )
            .await
            .unwrap();
            assert!(matches!(
                timeout(Duration::from_secs(5), events.recv())
                    .await
                    .unwrap()
                    .unwrap(),
                NodeEvent::Registered(_)
            ));
            let caller = server.clone();
            let pending = tokio::spawn(async move {
                caller
                    .invoke_remote(
                        "fixture",
                        "system.ping",
                        "run",
                        json!({}),
                        Duration::from_secs(30),
                    )
                    .await
            });
            // Reading the request proves a waiter is present; deliberately do not reply.
            assert_eq!(
                timeout(Duration::from_secs(5), read_message(crypto, &mut reader))
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap()["type"],
                "request"
            );
            timeout(Duration::from_secs(5), server.stop())
                .await
                .unwrap();
            assert!(
                server.inner.active_ids.lock().unwrap().is_empty(),
                "Stop must await old session identity leases"
            );
            assert_eq!(
                server.connection_counts().await,
                ConnectionCounts::default()
            );
            let response = timeout(Duration::from_secs(5), pending)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(response["success"], false);
            assert!(server.inner.pending.lock().await.is_empty());
            assert!(matches!(
                timeout(Duration::from_secs(5), events.recv())
                    .await
                    .unwrap()
                    .unwrap(),
                NodeEvent::Down(_)
            ));
            assert!(
                timeout(Duration::from_secs(5), read_message(crypto, &mut reader))
                    .await
                    .unwrap()
                    .unwrap()
                    .is_none()
            );
            drop(writer);
            drop(reader);
        }
    }

    #[tokio::test]
    async fn gateway_stop_closes_probe_sessions_waiting_for_auth() {
        let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
        server.start().await.unwrap();
        let stream = TcpStream::connect(("127.0.0.1", server.port()))
            .await
            .unwrap();
        let (reader, mut writer) = stream.into_split();
        let mut reader = BufReader::new(reader);
        let crypto = server.inner.crypto.as_ref().unwrap();
        write_message(
            crypto,
            &mut writer,
            &json!({"type":"probe","nonce":"0123456789abcdef0123456789abcdef"}),
        )
        .await
        .unwrap();
        assert_eq!(
            timeout(Duration::from_secs(5), read_message(crypto, &mut reader))
                .await
                .unwrap()
                .unwrap()
                .unwrap()["type"],
            "pong"
        );
        timeout(Duration::from_secs(5), server.stop())
            .await
            .unwrap();
        assert!(
            timeout(Duration::from_secs(1), read_message(crypto, &mut reader))
                .await
                .expect("Stopped gateway must close unauthenticated sessions")
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn cancelled_gateway_stop_can_finish_before_starting_new_generation() {
        let (server, _receiver) = queued_test_server().await;
        server.start().await.unwrap();
        // Hold cleanup at a known boundary after the accept task has exited.
        let pending = server.inner.pending.lock().await;
        let mut events = server.subscribe();
        let stopping = server.clone();
        let task = tokio::spawn(async move { stopping.stop().await });
        assert!(matches!(
            timeout(Duration::from_secs(5), events.recv())
                .await
                .unwrap()
                .unwrap(),
            NodeEvent::Down(_)
        ));
        task.abort();
        let _ = task.await;
        assert!(
            server
                .inner
                .accept_task
                .lock()
                .await
                .as_ref()
                .unwrap()
                .task
                .is_none()
        );
        drop(pending);
        assert!(
            server
                .start()
                .await
                .unwrap_err()
                .to_string()
                .contains("stopping")
        );
        timeout(Duration::from_secs(5), server.stop())
            .await
            .unwrap();
        server.start().await.unwrap();
        server.stop().await;
    }

    #[tokio::test]
    async fn peer_records_use_current_connections_and_monotonic_heartbeat_age() {
        let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
        let (sender, _receiver) = mpsc::channel(1);
        let info = ConnectionInfo {
            node_id: "node-a".into(),
            source_ip: "private-source".into(),
            source_port: 50000,
            connected_since_ms: 0,
        };
        server.inner.connections.write().await.insert(
            "node-a".into(),
            Connection {
                session_id: Uuid::nil(),
                credential_transport: false,
                through_helper: false,
                close: Default::default(),
                info: info.clone(),
                sender,
                advertisement: None,
                state: None,
                last_seen: Instant::now() - Duration::from_secs(90),
            },
        );
        let ids = std::collections::BTreeSet::from(["node-a".into()]);
        assert!(server.peer_records(&ids).await.unwrap().is_empty());
        let mut wire = Vec::new();
        write_message(server.inner.crypto.as_ref().unwrap(),&mut wire,&json!({"type":"register","node_id":"node-a","network":{"advertised_address":"26.1.2.3"}})).await.unwrap();
        write_message(server.inner.crypto.as_ref().unwrap(),&mut wire,&json!({"type":"heartbeat","node_id":"node-a","network":{"advertised_address":"attacker"}})).await.unwrap();
        server
            .serve(
                "node-a",
                server.inner.crypto.as_ref().unwrap(),
                &mut BufReader::new(wire.as_slice()),
            )
            .await
            .unwrap();
        let records = server.peer_records(&ids).await.unwrap();
        assert_eq!(
            records[0].0.network.advertised_address.as_deref(),
            Some("26.1.2.3")
        );
        assert!(records[0].1 < Duration::from_secs(10));
        server.inner.connections.write().await.remove("node-a");
        server
            .inner
            .routes
            .write()
            .await
            .insert("node-a".into(), info);
        assert!(server.peer_records(&ids).await.unwrap().is_empty());
        let mut wire = Vec::new();
        write_message(
            server.inner.crypto.as_ref().unwrap(),
            &mut wire,
            &json!({"type":"heartbeat","node_id":"node-a"}),
        )
        .await
        .unwrap();
        assert!(
            server
                .serve(
                    "node-a",
                    server.inner.crypto.as_ref().unwrap(),
                    &mut BufReader::new(wire.as_slice())
                )
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn registration_keeps_advertisements_distinct_and_rejects_invalid_metadata() {
        let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
        let mut events = server.subscribe();
        for (network, accepted) in [
            (
                json!({"advertised_address":"26.1.2.3","coordinator":{"coordinator_id":"eef-owner","address":"26.1.2.3:51335","state":"standby"}}),
                true,
            ),
            (json!({"advertised_address":"http://arbitrary/path"}), false),
            (
                json!({"coordinator":{"coordinator_id":"eef-owner","address":"26.1.2.3"}}),
                false,
            ),
        ] {
            let message =
                json!({"type":"register","node_id":"stable","name":"Laptop","network":network});
            let mut wire = Vec::new();
            write_message(server.inner.crypto.as_ref().unwrap(), &mut wire, &message)
                .await
                .unwrap();
            let result = server
                .serve(
                    "stable",
                    server.inner.crypto.as_ref().unwrap(),
                    &mut BufReader::new(wire.as_slice()),
                )
                .await;
            assert_eq!(result.is_ok(), accepted);
            if accepted {
                let NodeEvent::Registered(actual) = events.recv().await.unwrap() else {
                    panic!()
                };
                assert_eq!(actual["network"], network);
                assert_eq!(actual["node_id"], "stable");
            } else {
                assert!(events.try_recv().is_err());
            }
        }
    }

    #[tokio::test]
    async fn gateway_stamps_origin_and_snapshots_area_without_leaking_bindings() {
        let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
        let mut events = server.subscribe();
        let operation_id = uuid::Uuid::new_v4().to_string();
        let messages = [
            json!({"type":"register","node_id":"owner","capabilities":["camera.capture"],"metadata":{"area":["Home","Office"],"resources":[{"id":"camera","capability":"camera.capture","parameters":{"password":"private"}}]}}),
            json!({"type":"submit","node_id":"owner","id":"one","gateway_session_id":"forged","interpretation_capabilities":["shell.admin"],"request_context":{"origin_node":"forged","origin_area":["Other"]}}),
            json!({"type":"register","node_id":"owner"}),
            json!({"type":"submit","node_id":"owner","id":"two","operation_id":operation_id,"interpretation_capabilities":["shell.admin"],"request_context":{"origin_node":"forged"}}),
        ];
        let mut wire = Vec::new();
        for message in messages {
            write_message(server.inner.crypto.as_ref().unwrap(), &mut wire, &message)
                .await
                .unwrap();
        }
        server
            .serve(
                "owner",
                server.inner.crypto.as_ref().unwrap(),
                &mut BufReader::new(wire.as_slice()),
            )
            .await
            .unwrap();
        let NodeEvent::Registered(registration) = events.recv().await.unwrap() else {
            panic!()
        };
        assert!(!registration.to_string().contains("private"));
        let NodeEvent::Submission(first) = events.recv().await.unwrap() else {
            panic!()
        };
        assert_eq!(
            first["gateway_session_id"],
            Uuid::nil().to_string(),
            "the gateway replaces caller-authored routing generations"
        );
        assert_eq!(
            first["request_context"],
            json!({"request_id":"one","origin_node":"owner","origin_area":["Home","Office"]})
        );
        assert_eq!(
            first["interpretation_capabilities"],
            json!(["camera.capture"])
        );
        let NodeEvent::Registered(legacy) = events.recv().await.unwrap() else {
            panic!()
        };
        assert_eq!(legacy["metadata"]["area"], json!([]));
        assert!(legacy["network"]["advertised_address"].is_null());
        let NodeEvent::Submission(second) = events.recv().await.unwrap() else {
            panic!()
        };
        assert_eq!(second["request_context"]["origin_area"], json!([]));
        assert_eq!(second["interpretation_capabilities"], json!([]));
        assert_eq!(second["request_context"]["request_id"], operation_id);
        assert_eq!(second["request_context"]["origin_node"], "owner");
        assert_eq!(
            second["id"], "two",
            "reply routing retains the transport ID"
        );
        assert_eq!(
            first["request_context"]["origin_area"],
            json!(["Home", "Office"])
        );
        for invalid in [
            json!({"type":"submit","node_id":"owner","id":"early"}),
            json!({"type":"register","node_id":"forged"}),
        ] {
            let mut wire = Vec::new();
            write_message(server.inner.crypto.as_ref().unwrap(), &mut wire, &invalid)
                .await
                .unwrap();
            assert!(
                server
                    .serve(
                        "owner",
                        server.inner.crypto.as_ref().unwrap(),
                        &mut BufReader::new(wire.as_slice())
                    )
                    .await
                    .is_err()
            );
        }
        for invalid in [json!("bad"), json!(42), json!({"origin_node":"forged"})] {
            let mut wire = Vec::new();
            for message in [
                json!({"type":"register","node_id":"owner"}),
                json!({"type":"submit","node_id":"owner","id":"three","operation_id":invalid}),
            ] {
                write_message(server.inner.crypto.as_ref().unwrap(), &mut wire, &message)
                    .await
                    .unwrap();
            }
            assert!(
                server
                    .serve(
                        "owner",
                        server.inner.crypto.as_ref().unwrap(),
                        &mut BufReader::new(wire.as_slice())
                    )
                    .await
                    .is_err()
            );
        }
    }
    #[tokio::test]
    async fn a_different_node_cannot_complete_another_nodes_request() {
        let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
        let (sender, mut receiver) = oneshot::channel();
        server.inner.pending.lock().await.insert(
            "request".into(),
            Pending {
                node_id: "owner".into(),
                observer: None,
                grant: None,
                acknowledged: false,
                checkpoint: None,
                lease_deadline: None,
                lease_probe_id: None,
                session_id: Uuid::nil(),
                sender,
            },
        );
        let response = json!({"type":"response","id":"request","success":true});
        server
            .resolve_response("other", Uuid::nil(), response.clone())
            .await;
        assert!(matches!(
            receiver.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(server.inner.pending.lock().await.contains_key("request"));
        server
            .resolve_response("owner", Uuid::nil(), response.clone())
            .await;
        assert_eq!(receiver.await.unwrap(), response);
    }
    #[tokio::test]
    async fn grants_require_exact_durable_ack_before_correlated_completion() {
        use crate::grants::{GrantReport, ReceiptState};
        let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
        let mut events = server.subscribe();
        let g = crate::grants::tests::grant();
        let session = Uuid::parse_str(&g.session_id).unwrap();
        let (sender, mut receiver) = oneshot::channel();
        server.inner.pending.lock().await.insert(
            "wire-id".into(),
            Pending {
                node_id: "owner".into(),
                observer: None,
                session_id: session,
                grant: Some(g.clone()),
                acknowledged: false,
                checkpoint: None,
                lease_deadline: Some(Instant::now() + Duration::from_secs(10)),
                lease_probe_id: Some(Uuid::new_v4().to_string()),
                sender,
            },
        );
        let complete = json!({"type":"response","id":"wire-id","success":true,"grant":GrantReport::new(&g,ReceiptState::Completed,json!({"ok":true}),None)});
        server
            .resolve_response("owner", session, complete.clone())
            .await;
        assert!(receiver.try_recv().is_err());
        // Peer pre-readiness uncertainty must not relax ordinary lifecycle.
        let unknown = json!({"type":"response","id":"wire-id","success":false,
            "grant":GrantReport::new(&g,ReceiptState::Unknown,Value::Null,Some("unconfirmed"))});
        server.resolve_response("owner", session, unknown).await;
        assert!(receiver.try_recv().is_err());
        let ack = json!({"type":"grant_ack","id":"wire-id","grant":GrantReport::new(&g,ReceiptState::Accepted,Value::Null,None)});
        server
            .resolve_grant_ack("other", session, ack.clone())
            .await;
        server
            .resolve_grant_ack("owner", Uuid::new_v4(), ack.clone())
            .await;
        let mut forged = ack.clone();
        forged["grant"]["persisted"] = json!(false);
        server.resolve_grant_ack("owner", session, forged).await;
        assert!(!server.inner.pending.lock().await["wire-id"].acknowledged);
        assert!(events.try_recv().is_err());
        server
            .resolve_grant_ack("owner", session, ack.clone())
            .await;
        assert!(matches!(
            events.try_recv().unwrap(),
            NodeEvent::GrantAccepted(_)
        ));
        server.resolve_grant_ack("owner", session, ack).await;
        assert!(events.try_recv().is_err());
        server
            .resolve_response(
                "owner",
                session,
                json!({"type":"response","id":"wire-id","success":true}),
            )
            .await;
        let rejected = json!({"type":"response","id":"wire-id","success":false,"grant":GrantReport::new(&g,ReceiptState::Rejected,Value::Null,Some("rejected"))});
        server.resolve_response("owner", session, rejected).await;
        assert!(receiver.try_recv().is_err());
        let mut bad = complete.clone();
        bad["grant"]["plan_sha256"] = json!("c".repeat(64));
        server.resolve_response("owner", session, bad).await;
        let mut bad = complete.clone();
        bad["grant"]["persisted"] = json!(false);
        server.resolve_response("owner", session, bad).await;
        assert!(receiver.try_recv().is_err());
        server
            .resolve_response("owner", session, complete.clone())
            .await;
        assert_eq!(receiver.await.unwrap(), complete);
    }
    #[tokio::test]
    async fn legacy_routes_cannot_send_a_grant_or_downgrade_it_into_rpc() {
        let (server, mut queue) = queued_test_server().await;
        for capability in [
            "llm.infer",
            "vlm.analyze",
            "filesystem",
            "http.request",
            "system.info",
            "fixture.work",
        ] {
            assert!(
                server
                    .invoke_remote(
                        "owner",
                        capability,
                        "run",
                        json!({}),
                        Duration::from_millis(10)
                    )
                    .await
                    .unwrap_err()
                    .is::<crate::execution_boundary::ExecutionGrantRequired>()
            );
        }
        assert!(server.grant_session("owner").await.is_err());
        assert!(
            server
                .invoke_grant(crate::grants::tests::grant(), Duration::from_millis(10))
                .await
                .is_err()
        );
        assert!(queue.try_recv().is_err());
        assert!(server.inner.pending.lock().await.is_empty());
    }

    #[tokio::test]
    async fn node_rejects_forged_ordinary_work_even_when_feature_is_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("ordinary-must-not-write.txt");
        let policy: crate::NodePolicy = serde_json::from_value(json!({
            "filesystem":{"write":true},"full_access":["filesystem.write"]
        }))
        .unwrap();
        let engine = Arc::new(
            crate::NodeEngine::new(false, vec![], dir.path().into())
                .unwrap()
                .with_policy(policy)
                .unwrap(),
        );
        let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
        server.start().await.unwrap();
        let client = crate::NodeClient::new(serde_json::from_value(json!({
            "endpoints":[format!("127.0.0.1:{}",server.port())],"node_id":"boundary-node","psk":"test-secret"
        })).unwrap(), engine).unwrap();
        let running = tokio::spawn(async move { client.connect_once().await });
        timeout(Duration::from_secs(5), async {
            loop {
                if server
                    .registered_nodes()
                    .await
                    .contains_key("boundary-node")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // Deliberately bypass the sending API's guard to simulate an older or
        // malicious authenticated coordinator. The receiving node must fence it.
        for (capability, action, params) in [
            (
                "filesystem",
                "write",
                json!({"path":out,"content":"forged"}),
            ),
            ("llm.infer", "run", json!({"prompt":"must not run"})),
        ] {
            let response = server
                .invoke_message(
                    "boundary-node",
                    json!({"type":"request",
                "capability":capability,"action":action,"params":params}),
                    Duration::from_secs(3),
                    None,
                    None,
                    None,
                )
                .await
                .unwrap();
            assert_eq!(response["success"], false);
            assert_eq!(response["not_started"], true);
            assert_eq!(response["error_code"], "execution_grant_required");
        }
        assert!(!out.exists());
        assert_eq!(
            server
                .invoke_remote(
                    "boundary-node",
                    "system.ping",
                    "run",
                    json!({}),
                    Duration::from_secs(3)
                )
                .await
                .unwrap()["success"],
            true
        );
        server.stop().await;
        running.abort();
        let _ = running.await;
    }
    #[tokio::test]
    async fn durable_observer_failures_never_confirm_ack_or_completion_via_broadcast() {
        use crate::grants::{GrantObserver, GrantReport, ReceiptState};
        struct Observer {
            fail: ReceiptState,
            saved: std::sync::Mutex<Vec<ReceiptState>>,
        }
        impl GrantObserver for Observer {
            fn record(&self, r: &GrantReport) -> Result<()> {
                if r.state == self.fail {
                    bail!("test storage is full")
                }
                self.saved.lock().unwrap().push(r.state);
                Ok(())
            }
        }
        for fail in [ReceiptState::Accepted, ReceiptState::Completed] {
            let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
            let mut events = server.subscribe();
            let g = crate::grants::tests::grant();
            let session = Uuid::parse_str(&g.session_id).unwrap();
            let observer = Arc::new(Observer {
                fail,
                saved: std::sync::Mutex::new(vec![]),
            });
            let (sender, mut receiver) = oneshot::channel();
            server.inner.pending.lock().await.insert(
                "wire".into(),
                Pending {
                    observer: Some(observer.clone()),
                    grant: Some(g.clone()),
                    acknowledged: false,
                    checkpoint: None,
                    lease_deadline: Some(Instant::now() + Duration::from_secs(10)),
                    lease_probe_id: Some(Uuid::new_v4().to_string()),
                    node_id: "owner".into(),
                    session_id: session,
                    sender,
                },
            );
            let ack = json!({"type":"grant_ack","id":"wire","grant":GrantReport::new(&g,ReceiptState::Accepted,Value::Null,None)});
            server.resolve_grant_ack("owner", session, ack).await;
            if fail == ReceiptState::Completed {
                assert!(events.try_recv().is_ok());
                assert!(receiver.try_recv().is_err());
                server
                    .resolve_response(
                        "owner",
                        session,
                        json!({"type":"response","id":"wire","success":true,
                    "grant":GrantReport::new(&g,ReceiptState::Completed,json!({"ok":true}),None)}),
                    )
                    .await;
                assert_eq!(
                    *observer.saved.lock().unwrap(),
                    vec![ReceiptState::Accepted]
                );
            } else {
                assert!(events.try_recv().is_err());
                assert!(observer.saved.lock().unwrap().is_empty());
            }
            let value = receiver.await.unwrap();
            assert_eq!(value["success"], false);
            assert_eq!(value["error_type"], "GrantJournalError");
            assert!(!server.inner.pending.lock().await.contains_key("wire"));
        }
    }
    #[tokio::test]
    async fn observer_checkpoints_reports_before_the_waiter_is_confirmed_without_event_listeners() {
        use crate::grants::{GrantObserver, GrantReport, ReceiptState};
        struct Observer(std::sync::Mutex<Vec<ReceiptState>>);
        impl GrantObserver for Observer {
            fn record(&self, r: &GrantReport) -> Result<()> {
                self.0.lock().unwrap().push(r.state);
                Ok(())
            }
        }
        let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
        let g = crate::grants::tests::grant();
        let session = Uuid::parse_str(&g.session_id).unwrap();
        let observer = Arc::new(Observer(std::sync::Mutex::new(vec![])));
        let (sender, receiver) = oneshot::channel();
        server.inner.pending.lock().await.insert(
            "wire".into(),
            Pending {
                observer: Some(observer.clone()),
                grant: Some(g.clone()),
                acknowledged: false,
                checkpoint: None,
                lease_deadline: Some(Instant::now() + Duration::from_secs(10)),
                lease_probe_id: Some(Uuid::new_v4().to_string()),
                node_id: "owner".into(),
                session_id: session,
                sender,
            },
        );
        let ack = json!({"type":"grant_ack","id":"wire","grant":GrantReport::new(&g,ReceiptState::Accepted,Value::Null,None)});
        server
            .resolve_grant_ack("owner", session, ack.clone())
            .await;
        server.resolve_grant_ack("owner", session, ack).await;
        assert_eq!(*observer.0.lock().unwrap(), vec![ReceiptState::Accepted]);
        let reply = json!({"type":"response","id":"wire","success":true,"grant":GrantReport::new(&g,ReceiptState::Completed,json!({"ok":true}),None)});
        server
            .resolve_response("owner", session, reply.clone())
            .await;
        assert_eq!(receiver.await.unwrap(), reply);
        assert_eq!(
            *observer.0.lock().unwrap(),
            vec![ReceiptState::Accepted, ReceiptState::Completed]
        );
    }

    struct HeldReportObserver {
        hold_state: crate::grants::ReceiptState,
        started: std::sync::Mutex<Option<oneshot::Sender<()>>>,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
        saved: std::sync::Mutex<Vec<crate::grants::ReceiptState>>,
    }
    impl crate::grants::GrantObserver for HeldReportObserver {
        fn record(&self, report: &crate::grants::GrantReport) -> Result<()> {
            if report.state == self.hold_state {
                self.started
                    .lock()
                    .unwrap()
                    .take()
                    .unwrap()
                    .send(())
                    .unwrap();
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))?;
            }
            self.saved.lock().unwrap().push(report.state);
            Ok(())
        }
    }
    async fn held_report_fixture(
        state: crate::grants::ReceiptState,
    ) -> (
        NodeServer,
        crate::grants::ExecutionGrant,
        Uuid,
        Arc<HeldReportObserver>,
        oneshot::Receiver<()>,
        std::sync::mpsc::Sender<()>,
        oneshot::Receiver<Value>,
    ) {
        let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
        let grant = crate::grants::tests::grant();
        let session = Uuid::parse_str(&grant.session_id).unwrap();
        let (started, ready) = oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let observer = Arc::new(HeldReportObserver {
            hold_state: state,
            started: std::sync::Mutex::new(Some(started)),
            release: std::sync::Mutex::new(held),
            saved: std::sync::Mutex::new(vec![]),
        });
        let (sender, receiver) = oneshot::channel();
        server.inner.pending.lock().await.insert(
            "held".into(),
            Pending {
                observer: Some(observer.clone()),
                grant: Some(grant.clone()),
                acknowledged: false,
                checkpoint: None,
                lease_deadline: Some(Instant::now() + Duration::from_secs(10)),
                lease_probe_id: Some(Uuid::new_v4().to_string()),
                node_id: "owner".into(),
                session_id: session,
                sender,
            },
        );
        (server, grant, session, observer, ready, release, receiver)
    }
    fn held_ack(grant: &crate::grants::ExecutionGrant) -> Value {
        json!({"type":"grant_ack","id":"held","grant":crate::grants::GrantReport::new(grant,crate::grants::ReceiptState::Accepted,Value::Null,None)})
    }
    fn held_completion(grant: &crate::grants::ExecutionGrant) -> Value {
        json!({"type":"response","id":"held","success":true,"grant":crate::grants::GrantReport::new(grant,crate::grants::ReceiptState::Completed,json!({"ok":true}),None)})
    }
    async fn unrelated_reply_during_checkpoint(server: &NodeServer) {
        let (sender, receiver) = oneshot::channel();
        tokio::time::timeout(Duration::from_secs(1), async {
            server.inner.pending.lock().await.insert(
                "unrelated".into(),
                Pending {
                    observer: None,
                    grant: None,
                    acknowledged: false,
                    checkpoint: None,
                    lease_deadline: None,
                    lease_probe_id: None,
                    node_id: "other".into(),
                    session_id: Uuid::nil(),
                    sender,
                },
            );
            server
                .resolve_response(
                    "other",
                    Uuid::nil(),
                    json!({"id":"unrelated","success":true}),
                )
                .await;
            assert_eq!(receiver.await.unwrap()["success"], true);
        })
        .await
        .expect("checkpoint must not hold shared correlation lock");
    }
    async fn framed_report_session(
        server: &NodeServer,
        session: Uuid,
    ) -> (tokio::io::DuplexStream, JoinHandle<Result<()>>) {
        let (sender, _outbound) = mpsc::channel(1);
        server.inner.connections.write().await.insert(
            "owner".into(),
            Connection {
                credential_transport: true,
                through_helper: false,
                close: Default::default(),
                session_id: session,
                info: ConnectionInfo {
                    node_id: "owner".into(),
                    source_ip: "127.0.0.1".into(),
                    source_port: 1,
                    connected_since_ms: now_ms(),
                },
                sender,
                advertisement: None,
                state: None,
                last_seen: Instant::now(),
            },
        );
        let (wire, reader) = tokio::io::duplex(64 * 1024);
        let handler = server.clone();
        let crypto = server.inner.crypto.as_ref().unwrap().clone();
        let task = tokio::spawn(async move {
            // Exercise the inner framed session with a known authenticated ID.
            // Full credential/TLS handshakes are covered by the gateway tests.
            let result = handler
                .serve_session("owner", session, &crypto, &mut BufReader::new(reader))
                .await;
            handler.inner.connections.write().await.remove("owner");
            handler.fail_pending_for("owner", session).await;
            result
        });
        (wire, task)
    }
    async fn next_heartbeat(events: &mut broadcast::Receiver<NodeEvent>) {
        timeout(Duration::from_secs(1), async {
            loop {
                if matches!(events.recv().await.unwrap(), NodeEvent::Heartbeat(_)) {
                    return;
                }
            }
        })
        .await
        .expect("heartbeat must not wait for report storage");
    }
    #[tokio::test(flavor = "current_thread")]
    async fn framed_heartbeat_and_control_bypass_held_save_without_losing_partial_frames_or_order()
    {
        use crate::grants::ReceiptState;
        use tokio::io::AsyncWriteExt;
        let (server, grant, session, observer, ready, release, mut receiver) =
            held_report_fixture(ReceiptState::Accepted).await;
        let mut events = server.subscribe();
        let (mut wire, task) = framed_report_session(&server, session).await;
        let crypto = server.inner.crypto.as_ref().unwrap();
        write_message(
            crypto,
            &mut wire,
            &json!({"type":"register","node_id":"owner"}),
        )
        .await
        .unwrap();
        write_message(crypto, &mut wire, &held_ack(&grant))
            .await
            .unwrap();
        ready.await.unwrap();
        // Completion can be received before ACK storage finishes, but cannot
        // pass the FIFO consumer or its durable acceptance check.
        write_message(crypto, &mut wire, &held_completion(&grant))
            .await
            .unwrap();
        write_message(
            crypto,
            &mut wire,
            &json!({"type":"heartbeat","node_id":"owner","load":{"sample":1}}),
        )
        .await
        .unwrap();
        next_heartbeat(&mut events).await;
        assert_eq!(
            server.node_heartbeat("owner").await.unwrap()["load"]["sample"],
            1
        );
        assert!(receiver.try_recv().is_err());
        assert!(observer.saved.lock().unwrap().is_empty());
        let (sender, control) = oneshot::channel();
        server.inner.pending.lock().await.insert(
            "control".into(),
            Pending {
                observer: None,
                grant: None,
                acknowledged: false,
                checkpoint: None,
                lease_deadline: None,
                lease_probe_id: None,
                node_id: "owner".into(),
                session_id: session,
                sender,
            },
        );
        write_message(
            crypto,
            &mut wire,
            &json!({"type":"response","id":"control","success":true,"data":{"pong":true}}),
        )
        .await
        .unwrap();
        assert_eq!(
            timeout(Duration::from_secs(1), control)
                .await
                .unwrap()
                .unwrap()["data"]["pong"],
            true
        );
        // Finish the save while another encrypted frame is only half read.
        let frame = crate::protocol::encode_line(
            crypto,
            &json!({"type":"heartbeat","node_id":"owner","load":{"sample":2}}),
        )
        .unwrap();
        let split = frame.len() / 2;
        wire.write_all(&frame[..split]).await.unwrap();
        release.send(()).unwrap();
        assert_eq!(
            timeout(Duration::from_secs(2), receiver)
                .await
                .unwrap()
                .unwrap(),
            held_completion(&grant)
        );
        wire.write_all(&frame[split..]).await.unwrap();
        next_heartbeat(&mut events).await;
        assert_eq!(
            server.node_heartbeat("owner").await.unwrap()["load"]["sample"],
            2
        );
        assert_eq!(
            *observer.saved.lock().unwrap(),
            vec![ReceiptState::Accepted, ReceiptState::Completed]
        );
        wire.shutdown().await.unwrap();
        timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            server.inner.report_bytes.available_permits(),
            MAX_QUEUED_REPORT_BYTES
        );
        server.stop().await;
    }
    #[tokio::test(flavor = "current_thread")]
    async fn malformed_frame_retires_session_but_started_save_and_result_token_are_still_owned() {
        use crate::grants::ReceiptState;
        use tokio::io::AsyncWriteExt;
        let (server, grant, session, observer, ready, release, receiver) =
            held_report_fixture(ReceiptState::Accepted).await;
        let mut events = server.subscribe();
        let (mut wire, task) = framed_report_session(&server, session).await;
        let crypto = server.inner.crypto.as_ref().unwrap();
        write_message(
            crypto,
            &mut wire,
            &json!({"type":"register","node_id":"owner"}),
        )
        .await
        .unwrap();
        write_message(crypto, &mut wire, &held_ack(&grant))
            .await
            .unwrap();
        ready.await.unwrap();
        wire.write_all(b"invalid-encrypted-frame\n").await.unwrap();
        assert!(
            timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        assert_eq!(receiver.await.unwrap()["success"], false);
        assert!(server.inner.pending.lock().await.is_empty());
        assert_eq!(server.inner.report_workers.active_count(), 1);
        assert_eq!(
            server.inner.report_bytes.available_permits(),
            MAX_QUEUED_REPORT_BYTES
        );
        // No gateway close here: the cancelled consumer's successfully saved
        // output token must be discarded by its dropped blocking JoinHandle.
        release.send(()).unwrap();
        timeout(Duration::from_secs(2), server.inner.report_workers.drain())
            .await
            .unwrap();
        assert_eq!(server.inner.report_workers.active_count(), 0);
        assert_eq!(
            *observer.saved.lock().unwrap(),
            vec![ReceiptState::Accepted]
        );
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, NodeEvent::GrantAccepted(_)));
        }
        server.stop().await;
    }
    #[tokio::test(flavor = "current_thread")]
    async fn framed_byte_pressure_retires_session_uncertain_without_forgetting_active_save() {
        use crate::grants::ReceiptState;
        let (mut server, grant, session, observer, ready, release, receiver) =
            held_report_fixture(ReceiptState::Accepted).await;
        let ack = held_ack(&grant);
        let allowance = serde_json::to_vec(&ack).unwrap().len();
        // Private fault injection: permit exactly the one held ACK envelope.
        Arc::get_mut(&mut server.inner).unwrap().report_bytes =
            Arc::new(tokio::sync::Semaphore::new(allowance));
        let mut events = server.subscribe();
        let (mut wire, task) = framed_report_session(&server, session).await;
        let crypto = server.inner.crypto.as_ref().unwrap();
        write_message(
            crypto,
            &mut wire,
            &json!({"type":"register","node_id":"owner"}),
        )
        .await
        .unwrap();
        write_message(crypto, &mut wire, &ack).await.unwrap();
        ready.await.unwrap();
        assert_eq!(server.inner.report_bytes.available_permits(), 0);
        write_message(
            crypto,
            &mut wire,
            &json!({"type":"heartbeat","node_id":"owner"}),
        )
        .await
        .unwrap();
        next_heartbeat(&mut events).await;
        write_message(crypto, &mut wire, &held_completion(&grant))
            .await
            .unwrap();
        let error = timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("byte allowance"));
        assert_eq!(receiver.await.unwrap()["success"], false);
        assert!(server.inner.pending.lock().await.is_empty());
        assert_eq!(server.inner.report_bytes.available_permits(), allowance);
        assert_eq!(server.inner.report_workers.active_count(), 1);
        release.send(()).unwrap();
        timeout(Duration::from_secs(2), server.inner.report_workers.drain())
            .await
            .unwrap();
        assert_eq!(server.inner.report_workers.active_count(), 0);
        assert_eq!(
            *observer.saved.lock().unwrap(),
            vec![ReceiptState::Accepted]
        );
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, NodeEvent::GrantAccepted(_)));
        }
        server.stop().await;
    }
    #[tokio::test]
    async fn report_queue_intake_requires_exact_correlation_and_is_not_acknowledgement_authority() {
        use crate::grants::ReceiptState;
        let (server, grant, session, _, _, _, _) =
            held_report_fixture(ReceiptState::Accepted).await;
        let ack = held_ack(&grant);
        assert!(matches!(
            server.classify_report("owner", session, &ack).await,
            ReportClass::Grant
        ));
        assert!(matches!(
            server.classify_report("other", session, &ack).await,
            ReportClass::Ignore
        ));
        assert!(matches!(
            server.classify_report("owner", Uuid::new_v4(), &ack).await,
            ReportClass::Ignore
        ));
        let mut bad = ack.clone();
        bad["grant"]["persisted"] = json!(false);
        assert!(matches!(
            server.classify_report("owner", session, &bad).await,
            ReportClass::Ignore
        ));
        let mut bad = held_completion(&grant);
        bad["success"] = json!(false);
        assert!(matches!(
            server.classify_report("owner", session, &bad).await,
            ReportClass::Ignore
        ));
        assert!(matches!(
            server
                .classify_report("owner", session, &held_completion(&grant))
                .await,
            ReportClass::Grant
        ));
        assert!(!server.inner.pending.lock().await["held"].acknowledged);
        assert_eq!(
            server.inner.report_bytes.available_permits(),
            MAX_QUEUED_REPORT_BYTES
        );
        server.stop().await;
    }
    #[tokio::test(flavor = "current_thread")]
    async fn held_ack_keeps_executor_and_registry_available_without_premature_confirmation() {
        use crate::grants::ReceiptState;
        let (server, grant, session, observer, ready, release, mut receiver) =
            held_report_fixture(ReceiptState::Accepted).await;
        let mut events = server.subscribe();
        let worker = server.clone();
        let deadline = server.inner.pending.lock().await["held"].lease_deadline;
        let ack = held_ack(&grant);
        let saving = ack.clone();
        let task =
            tokio::spawn(async move { worker.resolve_grant_ack("owner", session, saving).await });
        ready.await.unwrap();
        unrelated_reply_during_checkpoint(&server).await;
        {
            let pending = server.inner.pending.lock().await;
            assert!(pending["held"].checkpoint.is_some());
            assert!(!pending["held"].acknowledged);
        }
        server.resolve_grant_ack("owner", session, ack).await;
        server
            .resolve_response("owner", session, held_completion(&grant))
            .await;
        assert!(observer.saved.lock().unwrap().is_empty());
        assert!(events.try_recv().is_err());
        assert!(receiver.try_recv().is_err());
        release.send(()).unwrap();
        task.await.unwrap();
        assert!(server.inner.pending.lock().await["held"].acknowledged);
        assert_eq!(
            server.inner.pending.lock().await["held"].lease_deadline,
            deadline
        );
        assert!(matches!(
            events.try_recv().unwrap(),
            NodeEvent::GrantAccepted(_)
        ));
        server
            .resolve_response("owner", session, held_completion(&grant))
            .await;
        assert_eq!(receiver.await.unwrap(), held_completion(&grant));
        assert_eq!(
            *observer.saved.lock().unwrap(),
            vec![ReceiptState::Accepted, ReceiptState::Completed]
        );
    }
    #[tokio::test(flavor = "current_thread")]
    async fn held_completion_keeps_registry_available_and_reply_waits_for_durable_save() {
        use crate::grants::ReceiptState;
        let (server, grant, session, observer, ready, release, mut receiver) =
            held_report_fixture(ReceiptState::Completed).await;
        server
            .resolve_grant_ack("owner", session, held_ack(&grant))
            .await;
        let worker = server.clone();
        let completion = held_completion(&grant);
        let expected = completion.clone();
        let task =
            tokio::spawn(
                async move { worker.resolve_response("owner", session, completion).await },
            );
        ready.await.unwrap();
        unrelated_reply_during_checkpoint(&server).await;
        assert!(!server.inner.pending.lock().await.contains_key("held"));
        assert!(receiver.try_recv().is_err());
        assert_eq!(
            *observer.saved.lock().unwrap(),
            vec![ReceiptState::Accepted]
        );
        release.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(receiver.await.unwrap(), expected);
        assert_eq!(
            *observer.saved.lock().unwrap(),
            vec![ReceiptState::Accepted, ReceiptState::Completed]
        );
    }
    #[tokio::test(flavor = "current_thread")]
    async fn disconnect_and_replacement_cannot_resurrect_late_durable_ack() {
        use crate::grants::ReceiptState;
        for replace in [false, true] {
            let (server, grant, session, observer, ready, release, receiver) =
                held_report_fixture(ReceiptState::Accepted).await;
            let mut events = server.subscribe();
            let worker = server.clone();
            let ack = held_ack(&grant);
            let task =
                tokio::spawn(async move { worker.resolve_grant_ack("owner", session, ack).await });
            ready.await.unwrap();
            server.fail_pending_for("owner", session).await;
            assert_eq!(receiver.await.unwrap()["success"], false);
            let (sender, mut replacement) = oneshot::channel();
            if replace {
                server.inner.pending.lock().await.insert(
                    "held".into(),
                    Pending {
                        observer: None,
                        grant: Some(grant.clone()),
                        acknowledged: false,
                        checkpoint: Some(Uuid::new_v4()),
                        lease_deadline: None,
                        lease_probe_id: None,
                        node_id: "owner".into(),
                        session_id: session,
                        sender,
                    },
                );
            }
            release.send(()).unwrap();
            task.await.unwrap();
            assert_eq!(
                *observer.saved.lock().unwrap(),
                vec![ReceiptState::Accepted]
            );
            assert!(events.try_recv().is_err());
            if replace {
                assert!(!server.inner.pending.lock().await["held"].acknowledged);
                assert!(replacement.try_recv().is_err());
            } else {
                assert!(!server.inner.pending.lock().await.contains_key("held"));
            }
            server.stop().await;
        }
    }
    #[tokio::test(flavor = "current_thread")]
    async fn cancelled_session_and_stop_keep_started_save_owned_until_it_finishes() {
        use crate::grants::ReceiptState;
        let (server, grant, session, observer, ready, release, receiver) =
            held_report_fixture(ReceiptState::Accepted).await;
        let mut events = server.subscribe();
        let worker = server.clone();
        let ack = held_ack(&grant);
        let task =
            tokio::spawn(async move { worker.resolve_grant_ack("owner", session, ack).await });
        ready.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let stopping = server.clone();
        let stopped = tokio::spawn(async move { stopping.stop().await });
        tokio::time::timeout(Duration::from_secs(1), async {
            while !server.inner.report_workers.is_closing() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(server.inner.report_workers.active_count(), 1);
        assert!(!stopped.is_finished());
        stopped.abort();
        assert!(stopped.await.unwrap_err().is_cancelled());
        assert_eq!(server.inner.report_workers.active_count(), 1);
        let stopping = server.clone();
        let stopped = tokio::spawn(async move { stopping.stop().await });
        tokio::task::yield_now().await;
        assert!(!stopped.is_finished());
        release.send(()).unwrap();
        stopped.await.unwrap();
        assert_eq!(server.inner.report_workers.active_count(), 0);
        assert_eq!(
            *observer.saved.lock().unwrap(),
            vec![ReceiptState::Accepted]
        );
        assert_eq!(receiver.await.unwrap()["success"], false);
        assert!(events.try_recv().is_err());
        assert!(server.inner.pending.lock().await.is_empty());
        server.start().await.unwrap();
        server.stop().await;
    }

    async fn queued_test_server() -> (NodeServer, mpsc::Receiver<Value>) {
        let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
        let (sender, receiver) = mpsc::channel(1);
        server.inner.connections.write().await.insert(
            "owner".into(),
            Connection {
                session_id: Uuid::nil(),
                credential_transport: false,
                through_helper: false,
                close: Default::default(),
                info: ConnectionInfo {
                    node_id: "owner".into(),
                    source_ip: "127.0.0.1".into(),
                    source_port: 1,
                    connected_since_ms: 0,
                },
                sender,
                advertisement: None,
                state: None,
                last_seen: Instant::now(),
            },
        );
        (server, receiver)
    }

    #[tokio::test]
    async fn passive_source_requests_cannot_dispatch_to_a_replacement_connection() {
        let (server, mut queue) = queued_test_server().await;
        let runtime = Uuid::new_v4().to_string();
        let selected = Uuid::new_v4();
        {
            let mut connections = server.inner.connections.write().await;
            let replacement = connections.get_mut("owner").unwrap();
            replacement.session_id = Uuid::new_v4();
            replacement.credential_transport = true;
            replacement.state = Some(NodeStateSnapshot {
                registration: json!({"registration_receipt":crate::registration::Offer::new(&runtime).unwrap()}),
                heartbeat: None,
                heartbeat_received_at: None,
            });
        }
        for action in [
            "workload_sources",
            "camera_workload_sources",
            "vision_workload_sources",
        ] {
            let binding = PinnedControlBinding {
                session_id: selected,
                runtime_id: runtime.clone(),
            };
            let result = server
                .invoke_message_with_pinned_control(
                    "owner",
                    json!({"type":"request","capability":"node.configure","action":action}),
                    Duration::from_secs(1),
                    None,
                    None,
                    None,
                    Some(binding),
                )
                .await;
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("session changed before dispatch")
            );
            assert!(queue.try_recv().is_err());
            assert!(server.inner.pending.lock().await.is_empty());
        }
    }

    #[tokio::test]
    async fn fresh_lease_queries_require_live_exact_issuance_and_never_renew_or_accept_unproved_ack()
     {
        use crate::grant_time::{LeaseQuery, LeaseReply};
        let (server, mut queue) = queued_test_server().await;
        let g = crate::grants::tests::grant();
        let session = Uuid::parse_str(&g.session_id).unwrap();
        {
            let mut connections = server.inner.connections.write().await;
            let c = connections.get_mut("owner").unwrap();
            c.session_id = session;
            c.credential_transport = true;
            c.state = Some(NodeStateSnapshot {
                registration: json!({"execution_grants":{"schema_version":1,"available":true,"timing_mode":crate::grant_time::MODE}}),
                heartbeat: None,
                heartbeat_received_at: None,
            });
        }
        let wire = Uuid::new_v4().simple().to_string();
        let (sender, _receiver) = oneshot::channel();
        let deadline = Instant::now() + Duration::from_secs(1);
        server.inner.pending.lock().await.insert(
            wire.clone(),
            Pending {
                observer: None,
                grant: Some(g.clone()),
                acknowledged: false,
                checkpoint: None,
                lease_deadline: Some(deadline),
                lease_probe_id: None,
                node_id: "owner".into(),
                session_id: session,
                sender,
            },
        );
        let q = LeaseQuery {
            kind: "grant_lease_probe".into(),
            schema_version: 1,
            id: Uuid::new_v4().to_string(),
            request_id: wire.clone(),
            node_id: "owner".into(),
            session_id: g.session_id.clone(),
            grant_id: g.grant_id.clone(),
            grant_sha256: crate::grants::definition_digest(&json!(g)).unwrap(),
        };
        let ack = json!({"type":"grant_ack","id":wire,"grant":crate::grants::GrantReport::new(&g,crate::grants::ReceiptState::Accepted,Value::Null,None)});
        server
            .resolve_grant_ack("owner", session, ack.clone())
            .await;
        assert!(!server.inner.pending.lock().await[&wire].acknowledged);
        for key in [
            "node_id",
            "session_id",
            "grant_id",
            "grant_sha256",
            "request_id",
        ] {
            let mut bad = json!(q);
            bad[key] = json!("other");
            assert!(
                server
                    .reply_grant_lease("owner", session, bad)
                    .await
                    .is_err()
            );
            assert!(queue.try_recv().is_err());
            assert!(
                server.inner.pending.lock().await[&wire]
                    .lease_probe_id
                    .is_none()
            );
        }
        let mut extra = json!(q);
        extra["extend_ms"] = json!(30000);
        assert!(
            server
                .reply_grant_lease("owner", session, extra)
                .await
                .is_err()
        );
        server
            .reply_grant_lease("owner", session, json!(q))
            .await
            .unwrap();
        let reply: LeaseReply = serde_json::from_value(queue.recv().await.unwrap()).unwrap();
        assert!(reply.remaining_ms > 0 && reply.remaining_ms <= 1000);
        assert_eq!(reply.grant_sha256, q.grant_sha256);
        assert_eq!(
            server.inner.pending.lock().await[&wire].lease_deadline,
            Some(deadline)
        );
        assert!(
            server
                .reply_grant_lease("owner", session, json!(q))
                .await
                .is_err()
        );
        let mut renewal = q.clone();
        renewal.id = Uuid::new_v4().to_string();
        assert!(
            server
                .reply_grant_lease("owner", session, json!(renewal))
                .await
                .is_err()
        );
        assert!(queue.try_recv().is_err());
        server
            .resolve_grant_ack("owner", session, ack.clone())
            .await;
        assert!(server.inner.pending.lock().await[&wire].acknowledged);
        {
            let mut pending = server.inner.pending.lock().await;
            let p = pending.get_mut(&wire).unwrap();
            p.lease_deadline = Some(Instant::now() - Duration::from_secs(1));
            p.lease_probe_id = None;
            p.acknowledged = false;
        }
        server
            .reply_grant_lease("owner", session, json!(renewal))
            .await
            .unwrap();
        assert_eq!(queue.recv().await.unwrap()["remaining_ms"], 0);
        server.resolve_grant_ack("owner", session, ack).await;
        assert!(!server.inner.pending.lock().await[&wire].acknowledged);
        server
            .inner
            .connections
            .write()
            .await
            .get_mut("owner")
            .unwrap()
            .session_id = Uuid::new_v4();
        assert!(
            server
                .reply_grant_lease("owner", session, json!(q))
                .await
                .is_err()
        );
        let mut connections = server.inner.connections.write().await;
        let c = connections.get_mut("owner").unwrap();
        c.state.as_mut().unwrap().registration["execution_grants"]
            .as_object_mut()
            .unwrap()
            .remove("timing_mode");
        assert!(server.check_lease_connection(c).is_err());
    }

    #[tokio::test]
    async fn reconciliation_snapshots_are_live_sanitized_latest_and_independent() {
        let (server, _receiver) = queued_test_server().await;
        assert!(
            server.node_states().await.is_empty(),
            "unregistered sessions are excluded"
        );
        assert!(server.node_state("owner").await.is_none());
        let memory = json!({"schema_version":1,"total_bytes":8192,"available_bytes":4096});
        let activity = json!({"schema_version":1,"busy":true,"reasons":["fullscreen_app"]});
        let displays = json!([{"bounds":{"x":0,"y":0,"width":1920,"height":1080},
            "work_area":{"x":0,"y":0,"width":1920,"height":1032},
            "scale_percent":125,"refresh_hz":144,"primary":true}]);
        let commands = json!({"closed":false,"modules":{"someone.helper":{"system.info":"allow"}}});
        let adapters = json!([{"name":"AMD Radeon","vendor_id":4098,"vram_mb":8192}]);
        let offers = json!([{"id":"someone.helper","version":"1.0.0","kind":"capabilities",
            "description":"","capabilities":[],"permissions":["jobs"],"apis":[]}]);
        let mut wire = Vec::new();
        for value in [
            json!({"type":"register","node_id":"owner","capabilities":["system.info"],"name":"First","psk":"PRIVATE-PSK","gateway_received_ms":1,
                "metadata":{"resources":[{"id":"info","capability":"system.info","parameters":{"password":"PRIVATE-BINDING"}}]}}),
            json!({"type":"heartbeat","node_id":"owner","load":{"cpu":0.1},"latency_ms":8,"module_offers":offers}),
            json!({"type":"heartbeat","node_id":"owner","load":{"cpu":0.2},"latency_ms":8,"module_commands":commands,"adapters":adapters,"command":"PRIVATE-COMMAND","gateway_received_ms":u64::MAX,"memory_availability":memory,"local_activity":activity,"displays":displays,"bypass":true,"eefn_version":"0.5.0"}),
        ] {
            write_message(server.inner.crypto.as_ref().unwrap(), &mut wire, &value)
                .await
                .unwrap();
        }
        server
            .serve(
                "owner",
                server.inner.crypto.as_ref().unwrap(),
                &mut BufReader::new(wire.as_slice()),
            )
            .await
            .unwrap();
        let old = server.node_state("owner").await.unwrap();
        assert_eq!(old.registration["name"], "First");
        assert_eq!(old.heartbeat.as_ref().unwrap()["load"]["cpu"], 0.2);
        let (observed, received_at) = server.timed_node_heartbeat("owner").await.unwrap();
        assert_eq!(received_at, old.heartbeat_received_at.unwrap());
        assert!(received_at <= Instant::now());
        assert_eq!(observed["memory_availability"], memory);
        assert_eq!(observed["local_activity"], activity);
        assert_eq!(
            observed["displays"], displays,
            "the coordinator reads monitors from here"
        );
        assert_eq!(observed["bypass"], true);
        assert_eq!(observed["eefn_version"], "0.5.0");
        assert_eq!(observed["module_commands"], commands);
        assert_eq!(observed["adapters"], adapters);
        assert_eq!(
            observed["module_offers"], offers,
            "told once, they stay for this session"
        );
        let registration_time = old.registration["gateway_received_ms"].as_u64().unwrap();
        let heartbeat_time = old.heartbeat.as_ref().unwrap()["gateway_received_ms"]
            .as_u64()
            .unwrap();
        assert!(registration_time > 1);
        assert!(heartbeat_time >= registration_time && heartbeat_time <= now_ms());
        assert!(!format!("{old:?}").contains("PRIVATE"));
        let mut wire = Vec::new();
        for value in [
            json!({"type":"register","node_id":"owner","capabilities":[],"name":"Second"}),
            json!({"type":"heartbeat","node_id":"owner","load":{"cpu":0.8},"latency_ms":3,"memory_availability":{"schema_version":1,"total_bytes":8192,"available_bytes":8193},
                "local_activity":{"schema_version":1,"busy":true,"reasons":[],"app":"game.exe"},
                "displays":[{"bounds":{"x":0,"y":0,"width":0,"height":0}}],"bypass":"yes","eefn_version":5,
                "module_commands":{"modules":{"someone.helper":{"system.info":"always"}}},"module_offers":"all","adapters":"none"}),
        ] {
            write_message(server.inner.crypto.as_ref().unwrap(), &mut wire, &value)
                .await
                .unwrap();
        }
        server
            .serve(
                "owner",
                server.inner.crypto.as_ref().unwrap(),
                &mut BufReader::new(wire.as_slice()),
            )
            .await
            .unwrap();
        let latest = server.node_states().await.remove("owner").unwrap();
        assert_eq!(latest.registration["name"], "Second");
        assert_eq!(latest.registration["capabilities"], json!([]));
        assert_eq!(old.registration["gateway_received_ms"], registration_time);
        assert_eq!(
            old.heartbeat.as_ref().unwrap()["gateway_received_ms"],
            heartbeat_time
        );
        assert!(latest.heartbeat_received_at.unwrap() >= received_at);
        let latest_heartbeat = latest.heartbeat.unwrap();
        assert_eq!(latest_heartbeat["load"]["cpu"], 0.8);
        assert!(latest_heartbeat.get("memory_availability").is_none());
        assert!(
            latest_heartbeat.get("local_activity").is_none(),
            "an invalid activity report is dropped, never stored"
        );
        assert!(latest_heartbeat.get("displays").is_none());
        assert!(latest_heartbeat.get("bypass").is_none());
        assert!(latest_heartbeat.get("eefn_version").is_none());
        assert_eq!(
            latest_heartbeat["module_commands"],
            json!({"closed":true,"modules":{}}),
            "a list that cannot be read closes all"
        );
        assert!(latest_heartbeat.get("module_offers").is_none());
        assert!(latest_heartbeat.get("adapters").is_none());
        assert_eq!(
            old.registration["name"], "First",
            "previous snapshots never mutate"
        );
        assert_eq!(old.heartbeat.unwrap()["load"]["cpu"], 0.2);
        server.inner.connections.write().await.remove("owner");
        assert!(server.node_state("owner").await.is_none());
        assert!(
            server.node_states().await.is_empty(),
            "historical routes are excluded"
        );
    }

    #[tokio::test]
    async fn cancelled_remote_wait_removes_pending_correlation() {
        let (server, mut receiver) = queued_test_server().await;
        let caller = server.clone();
        let task = tokio::spawn(async move {
            caller
                .invoke_remote(
                    "owner",
                    "system.ping",
                    "run",
                    json!({}),
                    Duration::from_secs(30),
                )
                .await
        });
        receiver.recv().await.unwrap();
        assert_eq!(server.inner.pending.lock().await.len(), 1);
        task.abort();
        let _ = task.await;
        assert!(server.inner.pending.lock().await.is_empty());
    }

    #[tokio::test]
    async fn same_identity_different_session_cannot_confirm_or_fail_an_old_waiter() {
        let (server, mut receiver) = queued_test_server().await;
        let old = Uuid::new_v4();
        let new = Uuid::new_v4();
        server
            .inner
            .connections
            .write()
            .await
            .get_mut("owner")
            .unwrap()
            .session_id = old;
        let caller = server.clone();
        let task = tokio::spawn(async move {
            caller
                .invoke_remote(
                    "owner",
                    "system.ping",
                    "run",
                    json!({}),
                    Duration::from_secs(3),
                )
                .await
        });
        let request = receiver.recv().await.unwrap();
        let id = request["id"].as_str().unwrap();
        let response = json!({"type":"response","id":id,"success":true});
        server
            .resolve_response("owner", new, response.clone())
            .await;
        server.fail_pending_for("owner", new).await;
        assert!(!task.is_finished());
        assert_eq!(server.inner.pending.lock().await[id].session_id, old);
        server
            .resolve_response("owner", old, response.clone())
            .await;
        assert_eq!(task.await.unwrap().unwrap(), response);
        assert!(server.inner.pending.lock().await.is_empty());
    }

    #[tokio::test]
    async fn real_reconnect_cannot_receive_a_previous_submissions_reply_even_with_reused_wire_id() {
        let server = NodeServer::new("test-secret", "127.0.0.1", 0).unwrap();
        server.start().await.unwrap();
        let mut events = server.subscribe();
        let mut previous: Option<Value> = None;
        for n in 0..2 {
            let stream = TcpStream::connect(("127.0.0.1", server.port()))
                .await
                .unwrap();
            let (reader, mut writer) = stream.into_split();
            let mut reader = BufReader::new(reader);
            write_message(
                server.inner.crypto.as_ref().unwrap(),
                &mut writer,
                &crate::protocol::build_auth(
                    server.inner.crypto.as_ref().unwrap(),
                    "owner",
                    crate::VERSION,
                ),
            )
            .await
            .unwrap();
            let reply = timeout(
                Duration::from_secs(3),
                read_message(server.inner.crypto.as_ref().unwrap(), &mut reader),
            )
            .await
            .unwrap()
            .unwrap()
            .unwrap();
            assert_eq!(reply["type"], "ok");
            write_message(
                server.inner.crypto.as_ref().unwrap(),
                &mut writer,
                &json!({"type":"register","node_id":"owner"}),
            )
            .await
            .unwrap();
            write_message(
                server.inner.crypto.as_ref().unwrap(),
                &mut writer,
                &json!({"type":"submit","node_id":"owner","id":"reused-wire-id","kind":"jobs.list",
                "payload":{},"gateway_session_id":"forged"}),
            )
            .await
            .unwrap();
            let current = timeout(Duration::from_secs(3), async {
                loop {
                    if let NodeEvent::Submission(value) = events.recv().await.unwrap() {
                        break value;
                    }
                }
            })
            .await
            .unwrap();
            let session = current["gateway_session_id"].as_str().unwrap();
            assert!(!Uuid::parse_str(session).unwrap().is_nil());
            if let Some(old) = &previous {
                assert_ne!(old["gateway_session_id"], current["gateway_session_id"]);
                assert!(server.send_submission_reply(old,json!({"type":"submission_result","id":"reused-wire-id","success":true,"data":"STALE"})).await.is_err());
            }
            server.send_submission_reply(&current,json!({"type":"submission_result","id":"reused-wire-id","success":true,"data":n})).await.unwrap();
            let reply = timeout(
                Duration::from_secs(3),
                read_message(server.inner.crypto.as_ref().unwrap(), &mut reader),
            )
            .await
            .unwrap()
            .unwrap()
            .unwrap();
            assert_eq!(
                reply["data"], n,
                "no stale reply is routed to the replacement connection"
            );
            previous = Some(current);
            drop(reader);
            drop(writer);
            timeout(Duration::from_secs(3), async {
                loop {
                    if matches!(events.recv().await.unwrap(), NodeEvent::Down(_)) {
                        break;
                    }
                }
            })
            .await
            .unwrap();
            timeout(Duration::from_secs(3), async {
                while server.inner.active_ids.lock().unwrap().contains("owner") {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
        server.stop().await;
    }
    #[tokio::test]
    async fn old_cleanup_does_not_remove_replacement_waiters_or_deliver_old_submission_reply() {
        let (server, mut queue) = queued_test_server().await;
        let old = Uuid::new_v4();
        let current = Uuid::new_v4();
        server
            .inner
            .connections
            .write()
            .await
            .get_mut("owner")
            .unwrap()
            .session_id = current;
        let caller = server.clone();
        let task = tokio::spawn(async move {
            caller
                .invoke_remote(
                    "owner",
                    "system.ping",
                    "run",
                    json!({}),
                    Duration::from_secs(3),
                )
                .await
        });
        let request = queue.recv().await.unwrap();
        server.fail_pending_for("owner", old).await;
        assert!(!task.is_finished());
        let source = json!({"type":"submit","id":"old-reply","node_id":"owner","gateway_session_id":old.to_string()});
        let response = json!({"type":"submission_result","id":"old-reply"});
        assert!(
            server
                .send_submission_reply(&source, response.clone())
                .await
                .is_err()
        );
        assert!(queue.try_recv().is_err());
        for source in [
            json!({"type":"submit","id":"old-reply","node_id":"owner"}),
            json!({"type":"submit","id":"old-reply","node_id":"owner","gateway_session_id":"forged"}),
            json!({"type":"submit","id":"old-reply","node_id":"owner","gateway_session_id":Uuid::nil().to_string()}),
            json!({"type":"submit","id":"different","node_id":"owner","gateway_session_id":current.to_string()}),
        ] {
            assert!(
                server
                    .send_submission_reply(&source, response.clone())
                    .await
                    .is_err()
            );
            assert!(queue.try_recv().is_err());
        }
        server
            .send_submission_reply(
                &json!({"type":"submit","id":"old-reply","node_id":"owner","gateway_session_id":current.to_string()}),
                response.clone(),
            )
            .await
            .unwrap();
        assert_eq!(queue.recv().await.unwrap(), response);
        server.fail_pending_for("owner", current).await;
        let failed = task.await.unwrap().unwrap();
        assert_eq!(failed["id"], request["id"]);
        assert_eq!(failed["success"], false);
        assert!(server.inner.pending.lock().await.is_empty());
    }

    #[tokio::test]
    async fn waiter_registration_cannot_run_after_its_session_cleanup_has_drained() {
        let (server, _queue) = queued_test_server().await;
        let generation = Uuid::new_v4();
        server
            .inner
            .connections
            .write()
            .await
            .get_mut("owner")
            .unwrap()
            .session_id = generation;
        let pending = server.inner.pending.lock().await;
        let caller = server.clone();
        let task = tokio::spawn(async move {
            caller
                .invoke_remote(
                    "owner",
                    "system.ping",
                    "run",
                    json!({}),
                    Duration::from_secs(3),
                )
                .await
        });
        timeout(Duration::from_secs(3), async {
            loop {
                if server.inner.connections.try_write().is_err() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let retired = server.clone();
        let cleanup = tokio::spawn(async move {
            retired.inner.connections.write().await.remove("owner");
            retired.fail_pending_for("owner", generation).await;
        });
        tokio::task::yield_now().await;
        assert!(!cleanup.is_finished());
        drop(pending);
        timeout(Duration::from_secs(3), cleanup)
            .await
            .unwrap()
            .unwrap();
        let result = timeout(Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap();
        assert!(result.is_err() || result.unwrap()["success"] == false);
        assert!(server.inner.pending.lock().await.is_empty());
    }

    #[tokio::test]
    async fn outbound_queue_wait_is_bounded_and_does_not_leave_pending_requests() {
        let (server, _receiver) = queued_test_server().await;
        server.inner.connections.read().await["owner"]
            .sender
            .send(json!({"queued":true}))
            .await
            .unwrap();
        let result = timeout(
            Duration::from_secs(1),
            server.invoke_remote(
                "owner",
                "system.ping",
                "run",
                json!({}),
                Duration::from_millis(20),
            ),
        )
        .await;
        assert!(
            result
                .expect("outbound queue must honor command deadline")
                .is_err()
        );
        assert!(server.inner.pending.lock().await.is_empty());
    }

    #[tokio::test]
    async fn submission_replies_fail_promptly_when_queue_is_full_without_late_delivery() {
        let (server, mut receiver) = queued_test_server().await;
        server
            .send_to_node("owner", json!({"id":"first"}))
            .await
            .unwrap();
        let result = timeout(
            Duration::from_millis(200),
            server.send_to_node("owner", json!({"id":"rejected"})),
        )
        .await
        .expect("A full response queue must not stall coordinator event processing");
        assert!(result.unwrap_err().to_string().contains("queue is full"));
        assert_eq!(receiver.recv().await.unwrap()["id"], "first");
        assert!(
            receiver.try_recv().is_err(),
            "rejected replies must not appear later"
        );
        server
            .send_to_node("owner", json!({"id":"next"}))
            .await
            .unwrap();
        assert_eq!(receiver.recv().await.unwrap()["id"], "next");
        drop(receiver);
        assert!(
            server
                .send_to_node("owner", json!({}))
                .await
                .unwrap_err()
                .downcast_ref::<NodeOfflineError>()
                .is_some()
        );
        assert!(
            server
                .send_to_node("absent", json!({}))
                .await
                .unwrap_err()
                .downcast_ref::<NodeOfflineError>()
                .is_some()
        );
        assert!(server.inner.pending.lock().await.is_empty());
    }
}
