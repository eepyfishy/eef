//! Keeps an encrypted path open to every known PC.
//!
//! Without a relay nobody can coordinate the two sides, so both dial each
//! other from one fixed UDP port. Each side's own packets open its router and
//! firewall for the other's, which needs no forwarded port.

use crate::{
    lookup::{Client, Lookup},
    now_ms,
    record::{MAX_ADDRESSES, Record, Role},
    state::{Peer, Relay, State, Store, new_port},
};
use anyhow::{Context, Result, bail};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, TransportAddr,
    endpoint::{BindOpts, Connection, Incoming, RecvStream, SendStream, presets},
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Notify, Semaphore, mpsc},
    task::{AbortHandle, JoinSet},
};

const ALPN: &[u8] = b"eef-connect/1";
const STEP: Duration = Duration::from_secs(5);
/// How long the first question about the own public address may hold up the
/// start. Without internet, PCs on the same network should still connect soon.
const FIRST_LOOK: Duration = Duration::from_secs(8);
/// The first wait before looking for a missing PC again. It grows from here.
const LOOK_AGAIN: Duration = Duration::from_secs(1);
const KEEP_CLIENT: Duration = Duration::from_secs(15);
/// Some routers close a way for good if a packet from outside comes before one
/// from inside, until about 30 seconds passed without any. So after this many
/// tries PCs stop dialing at will: in each round both are quiet, then one goes
/// first and the other follows. Who goes first changes every round, except while
/// a PC joins: it was first already, since the host only learns of it later.
const FREE_TRIES: u32 = 2;
const ROUND: Duration = Duration::from_secs(65);
const QUIET: Duration = Duration::from_secs(40);
const HEAD_START: Duration = Duration::from_secs(10);
const PUBLISH_EVERY: Duration = Duration::from_secs(30 * 60);
/// eef cannot tell PCs apart behind the helper, so each gets its own limit.
const TUNNELS_PER_PEER: usize = 8;
const PATHS_PER_PEER: usize = 4;
const HANDSHAKES: usize = 32;

const OPEN_TUNNEL: u8 = 1;
const JOIN: u8 = 2;
pub(crate) const MEASURE: u8 = 3;
/// Names the sender's current addresses, so that the next connection needs no
/// lookup.
const ANNOUNCE: u8 = 4;
const MAX_ANNOUNCE: usize = 2048;
const ANNOUNCE_EVERY: Duration = Duration::from_secs(10);
pub(crate) const MAX_MEASURE: u32 = 16 << 20;

const CLOSE_REMOVED: u32 = 1;
const CLOSE_UNKNOWN: u32 = 2;
const CLOSE_SPARE: u32 = 3;

/// How the current path runs. Never names an address.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PathKind {
    Local,
    DirectIpv4,
    DirectIpv6,
    Relay,
    Unknown,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Ready {
        id: String,
        lookup: bool,
        port_kept: Option<bool>,
    },
    Joined {
        peer: String,
        id: String,
    },
    Connected {
        peer: String,
        path: PathKind,
        after_ms: u64,
    },
    PathChanged {
        peer: String,
        path: PathKind,
    },
    /// Why the last try found no way, once per reason. `addresses` counts what
    /// the other PC named; the addresses themselves are never logged.
    Unreachable {
        peer: String,
        addresses: usize,
        detail: String,
    },
    Disconnected {
        peer: String,
    },
    Removed {
        peer: String,
    },
    /// `local_port` is what eef sees, so its logs can name the real PC.
    TunnelOpened {
        peer: String,
        local_port: u16,
    },
    Refused {
        reason: &'static str,
    },
    Problem {
        detail: String,
    },
}

pub struct Options {
    pub store: Store,
    /// The only place a host passes traffic to. Always on this PC.
    pub target: Option<SocketAddr>,
    pub lookup: Lookup,
    /// Answers speed measurements. Only the connection check turns this on.
    pub measure: bool,
    /// Only this address of this PC is used. For the check, to test without a VPN.
    pub from: Option<Ipv4Addr>,
}

type Places = Option<(EndpointId, Vec<SocketAddr>, Option<String>)>;

struct Shared {
    options: Options,
    endpoint: Endpoint,
    relay: Relay,
    port: u16,
    paths: Mutex<HashMap<String, Vec<Connection>>>,
    found: Mutex<HashMap<String, Record>>,
    /// Records that already took an invite's place, by invite and PC. They stay
    /// in the lookup network for hours, and must not take it again.
    counted: Mutex<HashMap<(String, EndpointId), u64>>,
    tunnels: Mutex<HashMap<String, Arc<Semaphore>>>,
    mapped: Mutex<Option<SocketAddrV4>>,
    handshakes: Semaphore,
    look_now: Notify,
    /// A PC's address record changed.
    learned: Notify,
    /// When each PC last announced its addresses.
    announced: Mutex<HashMap<String, Instant>>,
    events: mpsc::UnboundedSender<Event>,
}

pub struct Engine {
    shared: Arc<Shared>,
    _tasks: JoinSet<()>,
}

/// Whether an invite is open or a PC is paired. Keeps the endpoint offered to
/// eefn in step, also while the helper sleeps.
fn used(store: &Store) -> Result<bool> {
    let state = store.load()?;
    store.offer_endpoint(&state)?;
    Ok(!state.paused && state.peers.iter().any(|peer| peer.usable(now_ms())))
}

/// Returns once a PC may connect. Until then the helper opens no port and asks
/// nobody anything.
pub async fn wait_until_used(store: &Store) -> Result<()> {
    while !used(store)? {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    Ok(())
}

/// Returns once no PC has been allowed to connect for `quiet`.
pub async fn wait_until_unused(store: &Store, quiet: Duration) {
    let mut since = Instant::now();
    loop {
        // A state that can't be read now is no reason to drop anyone.
        if used(store).unwrap_or(true) {
            since = Instant::now();
        } else if since.elapsed() >= quiet {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Returns once this helper has another key, because its coordinator moved
/// here, or is paused, because it moved away.
pub async fn wait_until_moved(store: &Store) -> Result<()> {
    let key = store.load()?.key;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if store
            .load()
            .is_ok_and(|state| state.key != key || state.paused)
        {
            return Ok(());
        }
    }
}

impl Engine {
    pub async fn start(options: Options) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        if options
            .target
            .is_some_and(|target| !target.ip().is_loopback())
        {
            bail!("the helper only passes traffic to a port on this PC");
        }
        let mut state = options.store.load()?;
        // The first question needs iroh's port and must give it back. A second
        // client gets ready meanwhile, so that looking up can start at once.
        let mut ready = JoinSet::new();
        if state.peers.iter().any(|peer| peer.usable(now_ms())) {
            let lookup = options.lookup.clone();
            ready.spawn(async move { lookup.client(0).await });
        }
        // With a saved address to dial, and a router known to keep this port,
        // nothing has to be asked first.
        let mut saved = options.store.public_address().filter(|address| {
            address.port() == state.port
                && state.peers.iter().any(|peer| {
                    peer.usable(now_ms()) && peer.id.is_some() && !peer.hints.is_empty()
                })
        });
        let mut tries = 0;
        let (mapped, endpoint) = loop {
            // Asking from the port iroh is about to use shows the address other
            // PCs must dial, even where the router picks a different port.
            let first = options.lookup.client(state.port);
            let mapped = match saved.take() {
                Some(address) => Some(address),
                None => match tokio::time::timeout(FIRST_LOOK, first).await {
                    Ok(Ok(client)) => client.public_address().await,
                    _ => None,
                },
            };
            match bind(&state, options.from).await {
                Ok(endpoint) => break (mapped, endpoint),
                Err(error) if tries == 3 => return Err(error),
                // Another program has the port, or Windows set it aside.
                Err(_) => {
                    tries += 1;
                    state.port = new_port();
                    options.store.change(|saved| {
                        saved.port = state.port;
                        Ok(())
                    })?;
                }
            }
        };
        if let Some(address) = mapped {
            options.store.keep_public_address(Some(address));
            endpoint.add_external_addr(address.into()).await;
        }
        let (events, receiver) = mpsc::unbounded_channel();
        let _ = events.send(Event::Ready {
            id: endpoint.id().to_string(),
            lookup: mapped.is_some(),
            port_kept: mapped.map(|address| address.port() == state.port),
        });
        let shared = Arc::new(Shared {
            options,
            endpoint,
            relay: state.relay,
            port: state.port,
            paths: Mutex::default(),
            found: Mutex::default(),
            counted: Mutex::default(),
            tunnels: Mutex::default(),
            mapped: Mutex::new(mapped),
            handshakes: Semaphore::new(HANDSHAKES),
            look_now: Notify::new(),
            learned: Notify::new(),
            announced: Mutex::default(),
            events,
        });
        let mut tasks = JoinSet::new();
        tasks.spawn(accept(shared.clone()));
        tasks.spawn(supervise(shared.clone()));
        tasks.spawn(look(shared.clone(), ready));
        Ok((
            Self {
                shared,
                _tasks: tasks,
            },
            receiver,
        ))
    }

    pub fn id(&self) -> EndpointId {
        self.shared.endpoint.id()
    }

    /// Addresses worth putting in an invite.
    pub fn addresses(&self) -> Vec<SocketAddr> {
        self.shared.addresses()
    }

    pub(crate) fn connection(&self, peer: &str) -> Option<Connection> {
        self.shared.live(peer)
    }

    pub async fn stop(self) {
        self.shared.endpoint.close().await;
    }
}

async fn bind(state: &State, from: Option<Ipv4Addr>) -> Result<Endpoint> {
    let relay = match &state.relay {
        Relay::Off => RelayMode::Disabled,
        Relay::Public => RelayMode::Default,
        Relay::Custom(url) => RelayMode::custom([url.parse::<RelayUrl>()?]),
    };
    let mut last = None;
    // The lookup client may need a moment to let go of the port.
    for _ in 0..20 {
        let mut builder = Endpoint::builder(presets::Minimal)
            .secret_key(state.secret_key())
            .alpns(vec![ALPN.to_vec()])
            .relay_mode(relay.clone())
            .clear_ip_transports()
            .bind_addr(SocketAddr::from((
                from.unwrap_or(Ipv4Addr::UNSPECIFIED),
                state.port,
            )))?;
        if from.is_none() {
            builder = builder.bind_addr_with_opts(
                SocketAddr::from((Ipv6Addr::UNSPECIFIED, state.port)),
                BindOpts::default().set_is_required(false),
            )?;
        }
        match builder.bind().await {
            Ok(endpoint) => return Ok(endpoint),
            Err(error) => last = Some(error),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(anyhow::anyhow!(
        "could not open the helper's UDP port: {}",
        last.expect("at least one attempt")
    ))
}

pub fn path_kind(connection: &Connection) -> PathKind {
    connection
        .paths()
        .iter()
        .find(|path| path.is_selected())
        .map_or(PathKind::Unknown, |path| match path.remote_addr() {
            TransportAddr::Relay(_) => PathKind::Relay,
            TransportAddr::Ip(address) => match address.ip().to_canonical() {
                IpAddr::V4(ip) if ip.is_private() || ip.is_loopback() || ip.is_link_local() => {
                    PathKind::Local
                }
                IpAddr::V4(_) => PathKind::DirectIpv4,
                IpAddr::V6(ip) if is_global_v6(&ip) => PathKind::DirectIpv6,
                IpAddr::V6(_) => PathKind::Local,
            },
            _ => PathKind::Unknown,
        })
}

/// The address the other PC is reached at now, unless that is a relay.
fn direct_address(connection: &Connection) -> Option<SocketAddr> {
    let paths = connection.paths();
    match paths.iter().find(|path| path.is_selected())?.remote_addr() {
        TransportAddr::Ip(address) => {
            Some(SocketAddr::new(address.ip().to_canonical(), address.port()))
        }
        _ => None,
    }
}

/// The other PC names these addresses, so it must not be able to point this
/// one at its own services or at a whole network.
fn dialable(address: &SocketAddr) -> bool {
    let ip = address.ip().to_canonical();
    let special = match ip {
        IpAddr::V4(ip) => ip.is_link_local() || ip.is_broadcast() || ip.octets()[0] == 0,
        IpAddr::V6(ip) => ip.is_unicast_link_local(),
    };
    address.port() >= 1024
        && !special
        && !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
}

fn is_global_v6(ip: &Ipv6Addr) -> bool {
    ip.segments()[0] & 0xe000 == 0x2000
}

impl Shared {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn live(&self, peer: &str) -> Option<Connection> {
        let mut paths = self.paths.lock().unwrap();
        let list = paths.get_mut(peer)?;
        list.retain(|connection| connection.close_reason().is_none());
        list.last().cloned()
    }

    fn addresses(&self) -> Vec<SocketAddr> {
        let own: Vec<SocketAddr> = self.endpoint.addr().ip_addrs().copied().collect();
        choose_addresses(&own, *self.mapped.lock().unwrap())
    }

    /// Addresses to dial. A relay is used only if this PC's owner allowed it.
    fn dial_target(&self, id: EndpointId, peer: &Peer) -> Option<EndpointAddr> {
        let found = self.found.lock().unwrap().get(&peer.name).cloned();
        let mut addresses: HashSet<SocketAddr> = peer.hints.iter().copied().collect();
        let mut target = EndpointAddr::new(id);
        if let Some(record) = found.filter(|record| record.id == id) {
            addresses.extend(record.addresses);
            if let Some(url) = record
                .relay
                .and_then(|relay| relay.parse::<RelayUrl>().ok())
                && relay_allowed(&self.relay, &url)
            {
                target = target.with_relay_url(url);
            }
        }
        for address in addresses.into_iter().filter(dialable) {
            target = target.with_ip_addr(address);
        }
        (!target.is_empty()).then_some(target)
    }

    /// Saves where a PC can be reached, for the next start.
    fn remember(&self, name: &str, id: EndpointId, addresses: &[SocketAddr]) {
        let good: Vec<SocketAddr> = addresses.iter().copied().filter(dialable).collect();
        // Look first: most of the time there is nothing to write.
        let news = |state: &mut State| state.remember(name, id, &good);
        if self
            .options
            .store
            .load()
            .is_ok_and(|mut state| news(&mut state))
            && let Err(error) = self.options.store.change(|state| Ok(news(state)))
        {
            self.emit(Event::Problem {
                detail: format!("{error:#}"),
            });
        }
    }

    /// Where a PC's record says it can be reached.
    fn places(&self, name: &str) -> Places {
        let found = self.found.lock().unwrap();
        found
            .get(name)
            .map(|record| (record.id, record.addresses.clone(), record.relay.clone()))
    }

    /// Returns once a PC's record names other places than `tried`.
    async fn moved_from(&self, name: &str, tried: &Places) {
        loop {
            let mut change = std::pin::pin!(self.learned.notified());
            // Listen first, so that no change falls between the two.
            change.as_mut().enable();
            if self.places(name) != *tried {
                return;
            }
            change.await;
        }
    }

    fn peer(&self, name: &str) -> Option<Peer> {
        self.options
            .store
            .load()
            .ok()?
            .peers
            .into_iter()
            .find(|peer| peer.name == name)
    }

    fn claim(&self, name: &str, id: EndpointId) -> bool {
        let claimed = self
            .options
            .store
            .change(|state| Ok(state.claim(name, id, now_ms())));
        if let Ok(Some(peer)) = &claimed {
            self.emit(Event::Joined {
                peer: peer.clone(),
                id: id.to_string(),
            });
        }
        matches!(claimed, Ok(Some(_)))
    }
}

fn relay_allowed(own: &Relay, url: &RelayUrl) -> bool {
    match own {
        Relay::Off => false,
        Relay::Public => url
            .host_str()
            .is_some_and(|host| host.trim_end_matches('.').ends_with(".relay.n0.iroh.link")),
        Relay::Custom(allowed) => allowed
            .parse::<RelayUrl>()
            .is_ok_and(|allowed| allowed == *url),
    }
}

/// Best first: IPv6 needs no address translation, then the public IPv4
/// address, then addresses that only work on the same home network.
fn choose_addresses(own: &[SocketAddr], mapped: Option<SocketAddrV4>) -> Vec<SocketAddr> {
    let v6 = own
        .iter()
        .filter(|address| matches!(address.ip(), IpAddr::V6(ip) if is_global_v6(&ip)))
        .take(4);
    let v4 = own
        .iter()
        .filter(|address| matches!(address.ip(), IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local()));
    let mut chosen = Vec::new();
    for address in v6
        .copied()
        .chain(mapped.map(SocketAddr::from))
        .chain(v4.copied())
    {
        if !chosen.contains(&address) && chosen.len() < MAX_ADDRESSES {
            chosen.push(address);
        }
    }
    chosen
}

/// Starts and stops one task per known PC as the state changes.
async fn supervise(shared: Arc<Shared>) {
    let mut running: HashMap<String, ([u8; 32], AbortHandle)> = HashMap::new();
    let mut tasks = JoinSet::new();
    loop {
        match shared.options.store.load() {
            Ok(mut state) => {
                let live = |name: &str| shared.live(name).is_some();
                if state.release_moved(live)
                    && let Err(error) = shared
                        .options
                        .store
                        .change(|state| Ok(state.release_moved(live)))
                {
                    shared.emit(Event::Problem {
                        detail: format!("{error:#}"),
                    });
                }
                if let Err(error) = shared.options.store.offer_endpoint(&state) {
                    shared.emit(Event::Problem {
                        detail: format!("{error:#}"),
                    });
                }
                let now = now_ms();
                let wanted: HashMap<_, _> = state
                    .peers
                    .into_iter()
                    .filter(|peer| peer.usable(now))
                    .map(|peer| (peer.name.clone(), peer))
                    .collect();
                running.retain(|name, (secret, task)| {
                    if wanted.get(name).is_some_and(|peer| peer.secret == *secret) {
                        return true;
                    }
                    task.abort();
                    for connection in shared
                        .paths
                        .lock()
                        .unwrap()
                        .remove(name)
                        .unwrap_or_default()
                    {
                        connection.close(CLOSE_REMOVED.into(), b"removed");
                    }
                    shared.found.lock().unwrap().remove(name);
                    shared.tunnels.lock().unwrap().remove(name);
                    shared.emit(Event::Removed { peer: name.clone() });
                    false
                });
                // eef may have confirmed another PC than the one that came first.
                for (name, peer) in &wanted {
                    let paths = shared.paths.lock().unwrap();
                    for connection in paths.get(name).into_iter().flatten() {
                        if peer.id != Some(connection.remote_id()) {
                            connection.close(CLOSE_REMOVED.into(), b"removed");
                        }
                    }
                }
                for (name, peer) in wanted {
                    if !running.contains_key(&name) {
                        let task = tasks.spawn(keep(shared.clone(), peer.clone()));
                        running.insert(name, (peer.secret, task));
                        shared.look_now.notify_one();
                    }
                }
            }
            Err(error) => shared.emit(Event::Problem {
                detail: format!("{error:#}"),
            }),
        }
        while tasks.try_join_next().is_some() {}
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// How long this side may dial now, or how long it has to wait. Goes by the
/// clock, since the PCs cannot reach each other yet. The clocks may be up to
/// ten seconds apart; two real PCs were six.
fn turn(role: Role, joining: bool, now_ms: u64) -> std::result::Result<Duration, Duration> {
    let round = ROUND.as_millis() as u64;
    let host_first = joining || (now_ms / round).is_multiple_of(2);
    let at = Duration::from_millis(now_ms % round);
    let from = if (role == Role::Host) == host_first {
        QUIET
    } else {
        QUIET + HEAD_START
    };
    let left = ROUND - at;
    if at < from {
        Err(from - at)
    } else if left < Duration::from_secs(1) {
        Err(left)
    } else {
        Ok(left)
    }
}

/// Whether the way leads through a router that may need taking turns. A relay
/// lets iroh find the way itself.
fn needs_turns(target: &EndpointAddr) -> bool {
    target.relay_urls().next().is_none()
        && target
            .ip_addrs()
            .any(|address| match address.ip().to_canonical() {
                IpAddr::V4(ip) => !ip.is_private() && !ip.is_loopback() && !ip.is_link_local(),
                IpAddr::V6(_) => false,
            })
}

/// Dials one PC until a path exists, then watches it.
async fn keep(shared: Arc<Shared>, peer: Peer) {
    let mut children = JoinSet::new();
    if let Some(listen) = peer.listen {
        children.spawn(offer(shared.clone(), peer.name.clone(), listen));
    }
    let mut started = Instant::now();
    let mut pause = Duration::from_millis(500);
    let mut shown: Option<PathKind> = None;
    let mut told = String::new();
    let mut failed_tries = 0;
    // The connection, the addresses named on it, and when.
    let mut named: Option<(usize, Vec<SocketAddr>, Instant)> = None;
    loop {
        if let Some(connection) = shared.live(&peer.name) {
            let kind = path_kind(&connection);
            match shown {
                None => shared.emit(Event::Connected {
                    peer: peer.name.clone(),
                    path: kind,
                    after_ms: started.elapsed().as_millis() as u64,
                }),
                Some(old) if old != kind && kind != PathKind::Unknown => {
                    shared.emit(Event::PathChanged {
                        peer: peer.name.clone(),
                        path: kind,
                    });
                }
                _ => {}
            }
            if kind != PathKind::Unknown || shown.is_none() {
                shown = Some(kind);
            }
            let (this, addresses) = (connection.stable_id(), shared.addresses());
            let due = named.as_ref().is_none_or(|(on, sent, when)| {
                *on != this || *sent != addresses && when.elapsed() > ANNOUNCE_EVERY
            });
            if due {
                if let Some(address) = direct_address(&connection) {
                    shared.remember(&peer.name, connection.remote_id(), &[address]);
                }
                // An older helper refuses this, which does no harm.
                let _ = tokio::time::timeout(STEP, announce(&connection, &addresses)).await;
                named = Some((this, addresses, Instant::now()));
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), connection.closed()).await;
            continue;
        }
        if shown.take().is_some() {
            shared.emit(Event::Disconnected {
                peer: peer.name.clone(),
            });
            started = Instant::now();
            pause = Duration::from_millis(500);
            failed_tries = 0;
            shared.look_now.notify_one();
        }
        let tried = shared.places(&peer.name);
        // A host learns the guest's key only when the invite is used.
        let known = shared.peer(&peer.name);
        let id = known.as_ref().and_then(|known| known.id);
        // An invite runs out; a PC that joined does not.
        let joining = known
            .as_ref()
            .is_some_and(|known| known.expires_ms.is_some());
        let target = known.and_then(|known| shared.dial_target(id?, &known));
        if let Some(target) = target {
            let mut limit = STEP;
            if failed_tries >= FREE_TRIES && needs_turns(&target) {
                match turn(peer.role, joining, now_ms()) {
                    Ok(left) => limit = limit.min(left),
                    Err(wait) => {
                        // The other side may still come in, or name new addresses.
                        tokio::select! {
                            () = tokio::time::sleep(wait.min(Duration::from_secs(1))) => {}
                            () = shared.moved_from(&peer.name, &tried) => failed_tries = 0,
                        }
                        continue;
                    }
                }
                pause = Duration::from_millis(500);
            }
            let addresses = target.ip_addrs().count();
            let dial = tokio::time::timeout(limit, shared.endpoint.connect(target, ALPN));
            let dialed = tokio::select! {
                dialed = dial => dialed,
                // The addresses being tried are out of date: use the new ones.
                () = shared.moved_from(&peer.name, &tried) => {
                    pause = Duration::from_millis(500);
                    failed_tries = 0;
                    continue;
                }
            };
            match dialed {
                Ok(Ok(connection)) => {
                    // The other side may have come in meanwhile.
                    if shared.live(&peer.name).is_some() {
                        connection.close(CLOSE_SPARE.into(), b"spare");
                    } else {
                        serve(&shared, peer.name.clone(), peer.role, connection.clone());
                        if peer.role == Role::Guest
                            && let Err(error) = join(&shared, &peer, &connection).await
                        {
                            connection.close(CLOSE_UNKNOWN.into(), b"not joined");
                            shared.emit(Event::Problem {
                                detail: format!("could not join: {error:#}"),
                            });
                        }
                    }
                }
                failed => {
                    failed_tries += 1;
                    let detail = match failed {
                        Ok(Err(error)) => without_addresses(&format!("{error:#}")),
                        _ => "no answer".into(),
                    };
                    if detail != told {
                        shared.emit(Event::Unreachable {
                            peer: peer.name.clone(),
                            addresses,
                            detail: detail.clone(),
                        });
                        told = detail;
                    }
                    pause = (pause * 3 / 2).min(Duration::from_secs(15));
                }
            }
        } else if id.is_some() && shared.found.lock().unwrap().contains_key(&peer.name) {
            // Without this it would look like silence.
            let detail = "the other PC named no usable address";
            if told != detail {
                shared.emit(Event::Unreachable {
                    peer: peer.name.clone(),
                    addresses: 0,
                    detail: detail.into(),
                });
                told = detail.into();
            }
        }
        tokio::select! {
            () = tokio::time::sleep(pause) => {}
            () = shared.moved_from(&peer.name, &tried) => {
                pause = Duration::from_millis(500);
                failed_tries = 0;
            }
        }
    }
}

/// Drops the words of a message that hold an address or a key.
fn without_addresses(text: &str) -> String {
    text.split_whitespace()
        .map(|word| {
            let address = word.bytes().filter(|b| b":.".contains(b)).count() > 1
                && word.bytes().any(|b| b.is_ascii_digit());
            if address || word.len() > 40 {
                "..."
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Shows the invite's proof. A host that already knows this PC just agrees.
async fn join(shared: &Shared, peer: &Peer, connection: &Connection) -> Result<()> {
    let (mut send, mut receive) = tokio::time::timeout(STEP, connection.open_bi()).await??;
    send.write_all(&[JOIN]).await?;
    send.write_all(&peer.join_proof(&connection.remote_id(), &shared.endpoint.id()))
        .await?;
    send.finish()?;
    let answer = tokio::time::timeout(STEP, receive.read_to_end(8)).await??;
    if answer != b"ok" {
        bail!("the invite was refused");
    }
    Ok(())
}

async fn announce(connection: &Connection, addresses: &[SocketAddr]) -> Result<()> {
    let (mut send, _receive) = connection.open_bi().await?;
    send.write_all(&[ANNOUNCE]).await?;
    send.write_all(&serde_json::to_vec(addresses)?).await?;
    send.finish()?;
    let _ = send.stopped().await;
    Ok(())
}

async fn accept(shared: Arc<Shared>) {
    let mut tasks = JoinSet::new();
    while let Some(incoming) = shared.endpoint.accept().await {
        while tasks.try_join_next().is_some() {}
        if tasks.len() >= HANDSHAKES {
            incoming.ignore();
            continue;
        }
        if tasks.len() >= HANDSHAKES / 4 && !incoming.remote_addr_validated() {
            // Under load, make senders prove they own their address first.
            let _ = incoming.retry();
            continue;
        }
        let shared = shared.clone();
        tasks.spawn(async move {
            let Ok(_permit) = shared.handshakes.acquire().await else {
                return;
            };
            let _ = tokio::time::timeout(STEP * 2, admit(&shared, incoming)).await;
        });
    }
}

/// Lets in known PCs, and one new PC per open invite.
async fn admit(shared: &Arc<Shared>, incoming: Incoming) -> Result<()> {
    let connection = incoming.await?;
    let id = connection.remote_id();
    let peers: Vec<Peer> = shared
        .options
        .store
        .load()?
        .peers
        .into_iter()
        .filter(|peer| peer.usable(now_ms()))
        .collect();
    // A host dials the PCs that joined it. The newest place wins.
    if let Some(peer) = peers
        .iter()
        .rev()
        .find(|peer| peer.role == Role::Guest && peer.id == Some(id))
    {
        // The host may still be dialing for this PC's old place, so a new
        // place counts only once the host agrees to its proof.
        if peer.expires_ms.is_some()
            && let Err(error) = join(shared, peer, &connection).await
        {
            connection.close(CLOSE_UNKNOWN.into(), b"another place");
            return Err(error);
        }
        serve(shared, peer.name.clone(), peer.role, connection);
        return Ok(());
    }
    // A guest shows which invite it holds, since one PC may hold a new invite
    // while its old place still exists.
    let waiting: Vec<_> = peers
        .iter()
        .filter(|peer| peer.role == Role::Host && peer.id.is_none_or(|known| known == id))
        .collect();
    if waiting.is_empty() {
        connection.close(CLOSE_UNKNOWN.into(), b"unknown");
        shared.emit(Event::Refused {
            reason: "unknown PC",
        });
        return Ok(());
    }
    let (mut send, mut receive) = connection.accept_bi().await?;
    let message = receive.read_to_end(33).await?;
    let host = shared.endpoint.id();
    let name = message
        .split_first()
        .filter(|(kind, _)| **kind == JOIN)
        .and_then(|(_, proof)| {
            waiting
                .iter()
                .find(|peer| same(proof, &peer.join_proof(&host, &id)))
        })
        .filter(|peer| peer.id == Some(id) || shared.claim(&peer.name, id))
        .map(|peer| peer.name.clone());
    match name {
        Some(name) => {
            send.write_all(b"ok").await?;
            send.finish()?;
            serve(shared, name, Role::Host, connection);
        }
        None => {
            connection.close(CLOSE_UNKNOWN.into(), b"unknown");
            shared.emit(Event::Refused {
                reason: "wrong invite",
            });
        }
    }
    Ok(())
}

fn same(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len() && left.iter().zip(right).fold(0, |sum, (a, b)| sum | (a ^ b)) == 0
}

/// Whether the state still allows this PC under this name.
fn allowed(shared: &Shared, name: &str, id: EndpointId) -> bool {
    shared
        .peer(name)
        .is_some_and(|peer| peer.id == Some(id) && peer.usable(now_ms()))
}

/// Registers a path and answers what the peer opens on it.
fn serve(shared: &Arc<Shared>, name: String, role: Role, connection: Connection) {
    {
        let mut paths = shared.paths.lock().unwrap();
        let list = paths.entry(name.clone()).or_default();
        list.retain(|known| known.close_reason().is_none());
        while list.len() >= PATHS_PER_PEER {
            list.remove(0).close(CLOSE_SPARE.into(), b"spare");
        }
        list.push(connection.clone());
    }
    // The PC may have been removed since the caller looked. Checking after
    // registering leaves no gap: a later removal finds this path in the list.
    if !allowed(shared, &name, connection.remote_id()) {
        connection.close(CLOSE_REMOVED.into(), b"removed");
        return;
    }
    let shared = shared.clone();
    tokio::spawn(async move {
        let mut tasks = JoinSet::new();
        while let Ok((send, receive)) = connection.accept_bi().await {
            while tasks.try_join_next().is_some() {}
            let limit = shared
                .tunnels
                .lock()
                .unwrap()
                .entry(name.clone())
                .or_insert_with(|| Arc::new(Semaphore::new(TUNNELS_PER_PEER)))
                .clone();
            let Ok(permit) = limit.try_acquire_owned() else {
                shared.emit(Event::Refused {
                    reason: "too many connections from one PC",
                });
                continue;
            };
            let (shared, name, connection) = (shared.clone(), name.clone(), connection.clone());
            tasks.spawn(async move {
                let _permit = permit;
                if let Err(error) = answer(&shared, &name, role, &connection, send, receive).await
                    && connection.close_reason().is_none()
                {
                    shared.emit(Event::Problem {
                        detail: without_addresses(&format!("{error:#}")),
                    });
                }
            });
        }
    });
}

async fn answer(
    shared: &Shared,
    name: &str,
    role: Role,
    connection: &Connection,
    mut send: SendStream,
    mut receive: RecvStream,
) -> Result<()> {
    match tokio::time::timeout(STEP, receive.read_u8()).await?? {
        OPEN_TUNNEL if role == Role::Host => {
            let target = match shared.options.target {
                Some(target) => target,
                None => shared
                    .options
                    .store
                    .target()?
                    .context("eef is not running")?,
            };
            let local = TcpStream::connect(target).await?;
            shared.emit(Event::TunnelOpened {
                peer: name.into(),
                local_port: local.local_addr()?.port(),
            });
            carry(local, send, receive).await
        }
        JOIN if role == Role::Host => {
            let proof = tokio::time::timeout(STEP, receive.read_to_end(32)).await??;
            let peer = shared.peer(name).context("removed")?;
            let good = same(
                &proof,
                &peer.join_proof(&shared.endpoint.id(), &connection.remote_id()),
            );
            send.write_all(if good { b"ok" } else { b"no" }).await?;
            send.finish()?;
            Ok(())
        }
        ANNOUNCE => {
            let body = tokio::time::timeout(STEP, receive.read_to_end(MAX_ANNOUNCE)).await??;
            let addresses: Vec<SocketAddr> = serde_json::from_slice(&body)?;
            if addresses.len() > MAX_ADDRESSES {
                bail!("too many addresses");
            }
            // Each one may write to the disk, so a PC cannot send them at will.
            let soon = {
                let mut announced = shared.announced.lock().unwrap();
                let soon = announced
                    .get(name)
                    .is_some_and(|last| last.elapsed() < ANNOUNCE_EVERY / 4);
                if !soon {
                    announced.insert(name.into(), Instant::now());
                }
                soon
            };
            if !soon {
                shared.remember(name, connection.remote_id(), &addresses);
            }
            Ok(())
        }
        MEASURE if shared.options.measure => {
            let (upload, download) = (receive.read_u32().await?, receive.read_u32().await?);
            if upload > MAX_MEASURE || download > MAX_MEASURE {
                bail!("measurement too large");
            }
            tokio::io::copy(
                &mut (&mut receive).take(upload.into()),
                &mut tokio::io::sink(),
            )
            .await?;
            tokio::io::copy(
                &mut tokio::io::repeat(0x5a).take(download.into()),
                &mut send,
            )
            .await?;
            send.finish()?;
            let _ = send.stopped().await;
            Ok(())
        }
        _ => bail!("not allowed"),
    }
}

async fn carry(mut local: TcpStream, send: SendStream, receive: RecvStream) -> Result<()> {
    local.set_nodelay(true)?;
    let mut remote = tokio::io::join(receive, send);
    tokio::io::copy_bidirectional_with_sizes(&mut local, &mut remote, 64 << 10, 64 << 10).await?;
    Ok(())
}

/// Offers the host's node port on this PC's loopback address.
async fn offer(shared: Arc<Shared>, name: String, listen: SocketAddr) {
    let mut tries = 0;
    let listener = loop {
        match TcpListener::bind(listen).await {
            Ok(listener) => break listener,
            // The place this one replaces lets go of the port in a moment.
            Err(_) if tries < 10 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(error) => {
                shared.emit(Event::Problem {
                    detail: format!("port {} is busy: {error}", listen.port()),
                });
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    };
    let mut tasks = JoinSet::new();
    loop {
        let Ok((local, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        while tasks.try_join_next().is_some() {}
        // Without a path, closing at once lets eefn move on to its next address.
        let Some(connection) = shared.live(&name) else {
            continue;
        };
        if tasks.len() >= TUNNELS_PER_PEER {
            continue;
        }
        tasks.spawn(async move {
            let opened: Result<()> = async {
                let (mut send, receive) =
                    tokio::time::timeout(STEP, connection.open_bi()).await??;
                send.write_u8(OPEN_TUNNEL).await?;
                carry(local, send, receive).await
            }
            .await;
            let _ = opened;
        });
    }
}

/// Publishes this PC's address and looks up PCs that have no path yet.
async fn look(shared: Arc<Shared>, mut ready: JoinSet<Result<Client>>) {
    // By secret: a pairing that got one of its own is published anew.
    let mut published: HashMap<[u8; 32], (Instant, Vec<SocketAddr>)> = HashMap::new();
    let mut pause = LOOK_AGAIN;
    // Joining the lookup network takes seconds, so while a PC is missing the
    // client stays for the first, frequent rounds.
    let mut kept: Option<Client> = None;
    loop {
        let peers: Vec<Peer> = shared
            .options
            .store
            .load()
            .map(|state| {
                state
                    .peers
                    .into_iter()
                    .filter(|peer| peer.usable(now_ms()))
                    .collect()
            })
            .unwrap_or_default();
        published.retain(|secret, _| peers.iter().any(|peer| peer.secret == *secret));
        let missing = peers.iter().any(|peer| shared.live(&peer.name).is_none());
        let due = |peer: &Peer,
                   published: &HashMap<[u8; 32], (Instant, Vec<SocketAddr>)>,
                   now: &[SocketAddr]| {
            published
                .get(&peer.secret)
                .is_none_or(|(when, addresses)| when.elapsed() > PUBLISH_EVERY || addresses != now)
        };
        let current = shared.addresses();
        if missing || peers.iter().any(|peer| due(peer, &published, &current)) {
            let client = match (kept.take(), ready.join_next().await) {
                (Some(client), _) => Ok(client),
                (None, Some(client)) => client.unwrap_or_else(|error| Err(error.into())),
                (None, None) => shared.options.lookup.client(0).await,
            };
            match client {
                Ok(client) => {
                    let seen = client.public_address().await;
                    if let Some(seen) = seen {
                        moved(&shared, seen).await;
                    }
                    let addresses = shared.addresses();
                    let relay = shared
                        .endpoint
                        .addr()
                        .relay_urls()
                        .next()
                        .map(ToString::to_string);
                    for peer in &peers {
                        // Both take seconds, so they run side by side.
                        let publish = async {
                            if !due(peer, &published, &addresses) {
                                return None;
                            }
                            let record = Record {
                                id: shared.endpoint.id(),
                                written_ms: now_ms(),
                                addresses: addresses.clone(),
                                relay: relay.clone(),
                            };
                            let key = shared.endpoint.secret_key();
                            Some(client.publish(&peer.secret, peer.role, key, &record).await)
                        };
                        let find = async {
                            if shared.live(&peer.name).is_none() {
                                let found = |record| learned(&shared, peer, record);
                                client.find(&peer.secret, peer.role.other(), found).await;
                            }
                        };
                        let (sent, ()) = tokio::join!(publish, find);
                        match sent {
                            Some(Ok(())) => {
                                published.insert(peer.secret, (Instant::now(), addresses.clone()));
                            }
                            Some(Err(error)) => shared.emit(Event::Problem {
                                detail: format!("{error:#}"),
                            }),
                            None => {}
                        }
                    }
                    // One that nobody answered would not get better.
                    kept = (missing && seen.is_some() && pause < KEEP_CLIENT).then_some(client);
                }
                Err(error) => shared.emit(Event::Problem {
                    detail: format!("{error:#}"),
                }),
            }
        }
        // A PC that uses an invite gives up after three minutes, so while one is
        // open, for however long, it is looked for more often than that.
        let invited = peers
            .iter()
            .any(|peer| peer.role == Role::Host && peer.id.is_none());
        let rarest = Duration::from_secs(if invited { 60 } else { 300 });
        let wait = if missing {
            pause.min(rarest)
        } else {
            Duration::from_secs(60)
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => pause = (pause * 3 / 2).min(rarest),
            () = shared.look_now.notified() => pause = LOOK_AGAIN,
        }
    }
}

/// Only an invited PC can write this record, so it also counts as joining, but
/// only once: after an invite for several PCs, the old one is still around.
fn learned(shared: &Shared, peer: &Peer, record: Record) {
    let known = shared.peer(&peer.name).and_then(|known| known.id);
    let accepted = match known {
        Some(id) => id == record.id,
        None => {
            peer.role == Role::Host
                && unused(shared, peer, &record)
                && shared.claim(&peer.name, record.id)
        }
    };
    let mut found = shared.found.lock().unwrap();
    // The lookup network may hand back an older record, but never undo a newer one.
    let newer = found
        .get(&peer.name)
        .is_none_or(|known| known.id != record.id || known.written_ms < record.written_ms);
    if accepted && newer {
        found.insert(peer.name.clone(), record.clone());
        drop(found);
        shared.remember(&peer.name, record.id, &record.addresses);
        shared.learned.notify_waiters();
    }
}

/// Whether this record may still take the place of an open invite.
fn unused(shared: &Shared, peer: &Peer, record: &Record) -> bool {
    let has_own = shared
        .options
        .store
        .load()
        .is_ok_and(|state| state.own_place(&peer.name, record.id).is_some());
    let mut counted = shared.counted.lock().unwrap();
    // Not cleared with the invite: eef takes its place away and adds it anew.
    if counted.len() > 4096 {
        counted.clear();
    }
    let last = counted.entry((peer.name.clone(), record.id)).or_default();
    let new = *last < record.written_ms;
    *last = record.written_ms.max(*last);
    new && !has_own
}

/// Follows a changed public address after a reconnect at the provider.
async fn moved(shared: &Shared, seen: SocketAddrV4) {
    let old = *shared.mapped.lock().unwrap();
    if old.is_some_and(|old| old.ip() == seen.ip()) {
        return;
    }
    // The router's choice for iroh's own port is unknown now; most keep it.
    // The next start asks again.
    shared.options.store.keep_public_address(None);
    let new = SocketAddrV4::new(*seen.ip(), shared.port);
    *shared.mapped.lock().unwrap() = Some(new);
    if let Some(old) = old {
        shared.endpoint.remove_external_addr(&old.into()).await;
    }
    shared.endpoint.add_external_addr(new.into()).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_side_goes_first_after_both_were_quiet() {
        let round = ROUND.as_millis() as u64;
        for start in [0, round] {
            let begins = |role| {
                (0..round)
                    .find(|at| turn(role, false, start + at).is_ok())
                    .unwrap()
            };
            let (host, guest) = (begins(Role::Host), begins(Role::Guest));
            // Quiet for 30 seconds, and in the right order, with clocks ten apart.
            assert!(host.min(guest) >= 40_000);
            assert_eq!(host.abs_diff(guest), HEAD_START.as_millis() as u64);
            assert_eq!(host < guest, start == 0);
            // Nothing is sent once the round is over.
            let left = turn(Role::Host, false, start + 60_000).unwrap();
            assert_eq!(left, Duration::from_secs(5));
            assert!(turn(Role::Guest, false, start + round - 1).is_err());
            // While joining, the host is first in every round.
            assert!(turn(Role::Host, true, start + 40_000).is_ok());
            assert!(turn(Role::Guest, true, start + 40_000).is_err());
        }
    }

    #[test]
    fn only_ways_through_a_router_take_turns() {
        let id = State::new().secret_key().public();
        let to = |text: &str| EndpointAddr::new(id).with_ip_addr(text.parse().unwrap());
        assert!(needs_turns(&to("203.0.113.5:9999")));
        assert!(!needs_turns(&to("192.168.1.5:9999")));
        assert!(!needs_turns(&to("[2001:db8::1]:9999")));
        let relayed =
            to("203.0.113.5:9999").with_relay_url("https://relay.example.com".parse().unwrap());
        assert!(!needs_turns(&relayed));
    }

    #[tokio::test]
    async fn the_helper_sleeps_until_a_pc_may_connect() {
        let store = Store::Memory(Arc::new(std::sync::Mutex::new(State::new())));
        let soon = Duration::from_millis(1500);
        let wait = || tokio::time::timeout(soon, wait_until_used(&store));
        assert!(wait().await.is_err(), "nobody may connect");
        let peer = |name: &str, expires_ms| crate::state::Peer {
            name: name.into(),
            role: Role::Host,
            secret: rand::random(),
            id: None,
            expires_ms: Some(expires_ms),
            hints: vec![],
            listen: None,
        };
        let add = |peer| store.change(|state| state.add(peer)).unwrap();
        add(peer("late", 1));
        assert!(wait().await.is_err(), "the invite is over");
        add(peer("open", now_ms() + 60_000));
        wait().await.unwrap().unwrap();
        let unused = tokio::time::timeout(soon, wait_until_unused(&store, soon / 2));
        assert!(unused.await.is_err(), "an invite is open");
    }

    #[test]
    fn addresses_are_ordered_and_limited() {
        let own: Vec<SocketAddr> = [
            "192.168.1.2:9",
            "[fe80::1]:9",
            "[2001:db8::1]:9",
            "127.0.0.1:9",
            "[fd00::1]:9",
        ]
        .iter()
        .map(|text| text.parse().unwrap())
        .collect();
        let chosen = choose_addresses(&own, Some("203.0.113.5:9".parse().unwrap()));
        let expected: Vec<SocketAddr> = ["[2001:db8::1]:9", "203.0.113.5:9", "192.168.1.2:9"]
            .iter()
            .map(|text| text.parse().unwrap())
            .collect();
        assert_eq!(chosen, expected);
        let many: Vec<SocketAddr> = (1..60)
            .map(|n| SocketAddr::from(([10, 0, 0, n], 9)))
            .collect();
        assert_eq!(choose_addresses(&many, None).len(), MAX_ADDRESSES);
    }

    #[test]
    fn messages_keep_no_addresses() {
        let text = "dial 192.0.2.7:5000 or [2001:db8::1]:9 failed: timed out";
        assert_eq!(without_addresses(text), "dial ... or ... failed: timed out");
    }

    #[test]
    fn a_relay_needs_this_owners_permission() {
        let public: RelayUrl = "https://aps1-1.relay.n0.iroh.link.".parse().unwrap();
        let other: RelayUrl = "https://relay.example".parse().unwrap();
        let fake: RelayUrl = "https://relay.n0.iroh.link.example".parse().unwrap();
        assert!(!relay_allowed(&Relay::Off, &public));
        assert!(relay_allowed(&Relay::Public, &public));
        assert!(!relay_allowed(&Relay::Public, &other) && !relay_allowed(&Relay::Public, &fake));
        assert!(relay_allowed(
            &Relay::Custom("https://relay.example".into()),
            &other
        ));
        assert!(!relay_allowed(
            &Relay::Custom("https://relay.example".into()),
            &public
        ));
    }

    #[test]
    fn addresses_that_point_back_at_this_pc_are_not_dialed() {
        for bad in [
            "127.0.0.1:5000",
            "0.0.0.0:5000",
            "0.1.2.3:5000",
            "224.0.0.1:5000",
            "255.255.255.255:5000",
            "169.254.1.1:5000",
            "192.168.1.1:53",
            "[::1]:5000",
            "[::]:5000",
            "[ff02::1]:5000",
            "[fe80::1]:5000",
            "[::ffff:127.0.0.1]:5000",
        ] {
            assert!(!dialable(&bad.parse().unwrap()), "{bad}");
        }
        for good in ["192.168.1.2:5000", "203.0.113.5:5000", "[2001:db8::1]:5000"] {
            assert!(dialable(&good.parse().unwrap()), "{good}");
        }
    }

    #[tokio::test]
    async fn a_pc_removed_while_connecting_is_not_kept() {
        let store = Store::Memory(Arc::new(Mutex::new(State::new())));
        // An unreachable lookup network makes the engine start without one.
        let lookup = Lookup {
            bootstrap: vec!["127.0.0.1:1".into()],
        };
        let (engine, _events) = Engine::start(Options {
            store,
            target: None,
            lookup,
            measure: false,
            from: None,
        })
        .await
        .unwrap();
        let other = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .unwrap();
        let mut address = EndpointAddr::new(other.id());
        for own in other.addr().ip_addrs() {
            address = address.with_ip_addr(*own);
        }
        let accepting = other.clone();
        let far = tokio::spawn(async move {
            accepting
                .accept()
                .await
                .unwrap()
                .await
                .unwrap()
                .closed()
                .await
        });
        let connection = engine.shared.endpoint.connect(address, ALPN).await.unwrap();
        serve(
            &engine.shared,
            "gone".into(),
            Role::Host,
            connection.clone(),
        );
        assert!(connection.close_reason().is_some());
        assert!(engine.shared.live("gone").is_none());
        tokio::time::timeout(Duration::from_secs(5), far)
            .await
            .unwrap()
            .unwrap();
    }
}
