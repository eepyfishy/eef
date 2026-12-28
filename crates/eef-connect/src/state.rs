//! What the helper remembers: its own key and the PCs it may talk to.

use crate::{
    protect,
    record::{MAX_ADDRESSES, Role},
};
use anyhow::{Context, Result, bail};
use hkdf::Hkdf;
use iroh::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{
    fs,
    io::Write,
    net::{SocketAddr, SocketAddrV4},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const MAX_PEERS: usize = 256;

/// Whether traffic may pass through a relay. Off unless the owner asks.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relay {
    #[default]
    Off,
    /// iroh's free relays, meant for testing and hobby use.
    Public,
    Custom(String),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    pub name: String,
    /// The part this PC plays towards the peer.
    pub role: Role,
    pub secret: [u8; 32],
    /// Unset on a host until the invited PC has joined.
    pub id: Option<EndpointId>,
    /// Set until eef confirms its own pairing. A PC that joined but was never
    /// confirmed is dropped at this time.
    pub expires_ms: Option<u64>,
    /// Where the PC was last reached, or said it could be, newest first. An
    /// invite brings the first ones. Tried before any lookup has finished.
    #[serde(default)]
    pub hints: Vec<SocketAddr>,
    /// Loopback port a guest offers to eefn.
    #[serde(default)]
    pub listen: Option<SocketAddr>,
}

impl Peer {
    pub fn usable(&self, now_ms: u64) -> bool {
        self.expires_ms.is_none_or(|expires| now_ms < expires)
    }

    /// Proves to the host that `guest` holds the invite, for this pair only.
    pub fn join_proof(&self, host: &EndpointId, guest: &EndpointId) -> [u8; 32] {
        let salt = [host.as_bytes().as_slice(), guest.as_bytes()].concat();
        let mut proof = [0; 32];
        Hkdf::<Sha256>::new(Some(&salt), &self.secret)
            .expand(b"eef-connect join proof v1", &mut proof)
            .expect("32 bytes is a valid HKDF length");
        proof
    }
}

/// Below the ports Windows hands out to programs that ask for any.
pub fn new_port() -> u16 {
    rand::random_range(20_000..49_000)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub version: u32,
    pub key: [u8; 32],
    /// Kept between runs so a router keeps recognising the traffic.
    pub port: u16,
    #[serde(default)]
    pub relay: Relay,
    /// Port on this PC a host passes traffic to: eef's connect listener.
    #[serde(default)]
    pub target: Option<SocketAddr>,
    #[serde(default)]
    pub peers: Vec<Peer>,
    /// The coordinator moved to another PC, whose helper has this key now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
}

impl State {
    pub fn new() -> Self {
        Self {
            version: 1,
            key: SecretKey::generate().to_bytes(),
            port: new_port(),
            relay: Relay::Off,
            target: None,
            peers: Vec::new(),
            paused: false,
        }
    }

    pub fn secret_key(&self) -> SecretKey {
        SecretKey::from_bytes(&self.key)
    }

    pub fn add(&mut self, peer: Peer) -> Result<()> {
        if peer.name.is_empty() || peer.name.len() > 128 || peer.name.chars().any(char::is_control)
        {
            bail!("a peer needs a name of 1 to 128 plain characters");
        }
        if self.peers.iter().any(|known| known.name == peer.name) {
            bail!("a peer named {} already exists", peer.name);
        }
        if self.peers.iter().any(|known| known.secret == peer.secret) {
            bail!("this invite is already in use");
        }
        if self.peers.len() >= MAX_PEERS {
            bail!("too many peers");
        }
        if peer.role == Role::Guest && peer.id.is_none() {
            bail!("a guest must know which host it joins");
        }
        if peer.listen.is_some_and(|listen| !listen.ip().is_loopback()) {
            bail!("the helper only listens on this PC");
        }
        if peer
            .listen
            .is_some_and(|listen| self.peers.iter().any(|known| known.listen == Some(listen)))
        {
            bail!("another peer already uses that port");
        }
        self.peers.push(peer);
        Ok(())
    }

    /// Ties a waiting invite to the first PC that proves it holds it.
    /// Returns the peer's name, or `None` when nothing matches.
    pub fn claim(&mut self, name: &str, id: EndpointId, now_ms: u64) -> Option<String> {
        if id == self.secret_key().public() {
            return None;
        }
        let peer = self
            .peers
            .iter_mut()
            .find(|peer| peer.name == name && peer.role == Role::Host && peer.id.is_none())?;
        if !peer.usable(now_ms) {
            return None;
        }
        peer.id = Some(id);
        Some(peer.name.clone())
    }

    /// Whether this PC already has a place of its own from an invite for
    /// several, named after that invite (`<invite>-<n>`).
    pub fn own_place(&self, invite: &str, id: EndpointId) -> Option<&str> {
        self.peers
            .iter()
            .filter(|peer| peer.role == Role::Host && peer.id == Some(id))
            .map(|peer| peer.name.as_str())
            .find(|name| {
                name.strip_prefix(invite)
                    .is_some_and(|rest| rest.starts_with('-'))
            })
    }

    /// Frees invites whose place is held by a PC that is connected through a
    /// place of its own. It took the invite's again while it did not know its
    /// new secret yet. Returns whether anything changed.
    pub fn release_moved(&mut self, live: impl Fn(&str) -> bool) -> bool {
        let moved: Vec<String> = self
            .peers
            .iter()
            .filter(|peer| peer.role == Role::Host && peer.expires_ms.is_some())
            .filter(|peer| {
                peer.id
                    .and_then(|id| self.own_place(&peer.name, id))
                    .is_some_and(&live)
            })
            .map(|peer| peer.name.clone())
            .collect();
        for peer in &mut self.peers {
            if moved.contains(&peer.name) {
                peer.id = None;
                peer.hints.clear();
            }
        }
        !moved.is_empty()
    }

    /// Puts addresses a known PC was reached at, or named, before the older
    /// ones. Returns whether anything changed.
    pub fn remember(&mut self, name: &str, id: EndpointId, addresses: &[SocketAddr]) -> bool {
        let Some(peer) = self
            .peers
            .iter_mut()
            .find(|peer| peer.name == name && peer.id == Some(id))
        else {
            return false;
        };
        let mut kept: Vec<SocketAddr> = Vec::new();
        for address in addresses.iter().chain(&peer.hints) {
            if kept.len() < MAX_ADDRESSES && !kept.contains(address) {
                kept.push(*address);
            }
        }
        let changed = kept != peer.hints;
        peer.hints = kept;
        changed
    }

    /// Keeps a PC for good once eef has accepted it. eef learns the PC's key
    /// inside its own pinned connection, so `id` outranks whoever came first,
    /// and an invite used in its last second still counts.
    pub fn confirm(&mut self, name: &str, id: Option<EndpointId>, now_ms: u64) -> Result<()> {
        let peer = self
            .peers
            .iter_mut()
            .find(|peer| peer.name == name && (id.is_some() || peer.usable(now_ms)))
            .with_context(|| format!("no PC named {name}"))?;
        peer.id = id.or(peer.id);
        if peer.id.is_none() {
            bail!("{name} has not joined yet");
        }
        peer.expires_ms = None;
        Ok(())
    }

    /// Gives a confirmed pairing a name and secret of its own, so that an
    /// invite for several PCs can wait for the next one. Both sides learn the
    /// new secret inside eef's own pinned connection.
    pub fn rekey(&mut self, name: &str, new_name: &str, secret: [u8; 32]) -> Result<()> {
        let mut peer = self
            .peers
            .iter()
            .find(|peer| peer.name == name && peer.expires_ms.is_none())
            .cloned()
            .with_context(|| format!("no confirmed PC named {name}"))?;
        peer.name = new_name.into();
        peer.secret = secret;
        let before = self.peers.clone();
        self.peers.retain(|known| known.name != name);
        if let Err(error) = self.add(peer) {
            self.peers = before;
            return Err(error);
        }
        Ok(())
    }
}

/// What makes this helper the one that the PCs of a coordinator look for. It
/// moves with the coordinator (docs/COORDINATOR-TRANSFER.md) and is secret.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Moved {
    pub version: u32,
    key: [u8; 32],
    relay: Relay,
    /// The PCs that joined, without open invites.
    peers: Vec<Peer>,
}

impl State {
    pub fn moved(&self) -> Moved {
        let joined = |peer: &&Peer| {
            peer.role == Role::Host && peer.id.is_some() && peer.expires_ms.is_none()
        };
        Moved {
            version: 1,
            key: self.key,
            relay: self.relay.clone(),
            peers: self.peers.iter().filter(joined).cloned().collect(),
        }
    }

    /// Become that helper. The way this PC took to its coordinator goes: that
    /// coordinator is here now.
    pub fn take_over(&mut self, moved: Moved) -> Result<()> {
        if moved.version != 1 {
            bail!("this was written by a newer helper");
        }
        let mut new = Self {
            key: moved.key,
            relay: moved.relay,
            ..Self::new()
        };
        for peer in moved.peers {
            if peer.role != Role::Host || peer.id.is_none() || peer.expires_ms.is_some() {
                bail!("only PCs that joined can move");
            }
            new.add(Peer {
                listen: None,
                ..peer
            })?;
        }
        *self = new;
        Ok(())
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

/// Where the state lives. A connection check keeps it in memory only.
#[derive(Clone)]
pub enum Store {
    Memory(Arc<Mutex<State>>),
    Folder(PathBuf),
}

impl Store {
    pub fn load(&self) -> Result<State> {
        match self {
            Self::Memory(state) => Ok(state.lock().unwrap().clone()),
            Self::Folder(folder) => {
                let _lock = lock(folder)?;
                read(folder)
            }
        }
    }

    /// Changes the state under a lock shared with other helper commands.
    pub fn change<T>(&self, edit: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        match self {
            Self::Memory(state) => edit(&mut state.lock().unwrap()),
            Self::Folder(folder) => {
                let _lock = lock(folder)?;
                let mut state = read(folder)?;
                let result = edit(&mut state)?;
                write(folder, &state)?;
                Ok(result)
            }
        }
    }
}

impl Store {
    /// eef's port on this PC, while a running eef holds it. The port of an eef
    /// that ended may belong to any other program by now.
    pub fn target(&self) -> Result<Option<SocketAddr>> {
        let state = self.load()?;
        let Self::Folder(folder) = self else {
            return Ok(state.target);
        };
        let file = match fs::File::open(folder.join("target.lock")) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            file => file.context("could not see whether eef is running")?,
        };
        match file.try_lock_shared() {
            Err(fs::TryLockError::WouldBlock) => Ok(state.target),
            Err(fs::TryLockError::Error(error)) => {
                Err(error).context("could not see whether eef is running")
            }
            Ok(()) => Ok(None),
        }
    }

    /// The public address this PC's port had when it was last asked for. In a
    /// file of its own, so that an older helper can still read the state.
    pub fn public_address(&self) -> Option<SocketAddrV4> {
        let Self::Folder(folder) = self else {
            return None;
        };
        let sealed = fs::read(folder.join("address.bin")).ok()?;
        serde_json::from_slice(&protect::open(&sealed).ok()?).ok()
    }

    /// Losing this only costs the next start a few seconds.
    pub fn keep_public_address(&self, address: Option<SocketAddrV4>) {
        let Self::Folder(folder) = self else {
            return;
        };
        if self.public_address() == address {
            return;
        }
        let path = folder.join("address.bin");
        let saved = address.is_some_and(|address| {
            serde_json::to_vec(&address)
                .map_err(Into::into)
                .and_then(|plain| protect::seal(&plain))
                .and_then(|sealed| Ok(private(path.clone())?.write_all(&sealed)?))
                .is_ok()
        });
        if !saved {
            let _ = fs::remove_file(path);
        }
    }

    /// Tells eefn which local port leads to its coordinator, once eef has
    /// confirmed the pairing. Without a confirmed coordinator the file goes.
    pub fn offer_endpoint(&self, state: &State) -> Result<()> {
        let Self::Folder(folder) = self else {
            return Ok(());
        };
        let path = folder.join("endpoint.json");
        let address = state
            .peers
            .iter()
            .filter(|peer| peer.role == Role::Guest && peer.expires_ms.is_none())
            .find_map(|peer| peer.listen);
        let Some(address) = address else {
            return match fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Err(error).context("could not withdraw the endpoint")
                }
                _ => Ok(()),
            };
        };
        let wanted = serde_json::to_vec(&serde_json::json!({ "address": address }))?;
        if fs::read(&path).is_ok_and(|current| current == wanted) {
            return Ok(());
        }
        let draft = folder.join("endpoint.new");
        fs::write(&draft, wanted)?;
        fs::rename(draft, path).context("could not offer the endpoint")
    }
}

fn lock(folder: &Path) -> Result<fs::File> {
    fs::create_dir_all(folder)?;
    let file = private(folder.join("state.lock"))?;
    file.lock().context("could not lock the helper's state")?;
    Ok(file)
}

fn private(path: PathBuf) -> Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(&path)
        .with_context(|| format!("could not open {}", path.display()))
}

fn read(folder: &Path) -> Result<State> {
    match fs::read(folder.join("state.bin")) {
        Ok(bytes) => {
            let state: State = serde_json::from_slice(&protect::open(&bytes)?)
                .context("the helper's state is damaged")?;
            if state.version != 1 {
                bail!("the helper's state was written by a newer version");
            }
            Ok(state)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let state = State::new();
            write(folder, &state)?;
            Ok(state)
        }
        Err(error) => Err(error).context("could not read the helper's state"),
    }
}

fn write(folder: &Path, state: &State) -> Result<()> {
    let sealed = protect::seal(&serde_json::to_vec(state)?)?;
    let draft = folder.join("state.new");
    let mut file = private(draft.clone())?;
    file.write_all(&sealed)?;
    file.sync_all()?;
    drop(file);
    fs::rename(draft, folder.join("state.bin")).context("could not save the helper's state")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waiting(name: &str) -> Peer {
        Peer {
            name: name.into(),
            role: Role::Host,
            secret: rand::random(),
            id: None,
            expires_ms: Some(100),
            hints: vec![],
            listen: None,
        }
    }

    #[test]
    fn a_coordinators_helper_moves_with_the_pcs_that_joined() {
        let mut main = State::new();
        main.add(waiting("joined")).unwrap();
        main.add(waiting("open")).unwrap();
        let pc = SecretKey::generate().public();
        main.confirm("joined", Some(pc), 1).unwrap();
        let text = serde_json::to_vec(&main.moved()).unwrap();
        // The other PC was a guest of the main until now.
        let mut other = State::new();
        other
            .add(Peer {
                role: Role::Guest,
                id: Some(main.secret_key().public()),
                expires_ms: None,
                ..waiting("coordinator")
            })
            .unwrap();
        other
            .take_over(serde_json::from_slice(&text).unwrap())
            .unwrap();
        assert_eq!(other.secret_key().public(), main.secret_key().public());
        let names: Vec<_> = other.peers.iter().map(|peer| &peer.name).collect();
        assert_eq!(names, ["joined"]);
        assert_eq!(other.peers[0].id, Some(pc));
        assert_eq!(other.peers[0].secret, main.peers[0].secret);
        // Something else changes nothing.
        let mut wrong = main.moved();
        wrong.peers[0].id = None;
        let before = other.key;
        assert!(other.take_over(wrong).is_err());
        assert_eq!(other.key, before);
    }

    #[test]
    fn an_invite_works_once_and_only_before_it_expires() {
        let mut state = State::new();
        state.add(waiting("a")).unwrap();
        state.add(waiting("b")).unwrap();
        let (first, second) = (
            SecretKey::generate().public(),
            SecretKey::generate().public(),
        );
        assert!(state.claim("a", first, 100).is_none());
        assert_eq!(state.claim("a", first, 99).as_deref(), Some("a"));
        assert!(state.claim("a", second, 99).is_none());
        // eef's word outranks whoever used a stolen invite first.
        state.confirm("a", Some(second), 99).unwrap();
        assert_eq!(state.peers[0].id, Some(second));
    }

    #[test]
    fn a_pairing_with_a_secret_of_its_own_frees_the_invite() {
        let mut state = State::new();
        let invite = waiting("invite");
        let id = SecretKey::generate().public();
        state.add(invite.clone()).unwrap();
        state.claim("invite", id, 1).unwrap();
        assert!(state.rekey("invite", "invite-1", [7; 32]).is_err());
        state.confirm("invite", Some(id), 1).unwrap();
        state.remember("invite", id, &["192.0.2.1:5000".parse().unwrap()]);
        state.rekey("invite", "invite-1", [7; 32]).unwrap();
        assert_eq!(state.peers[0].hints.len(), 1, "it is still found at once");
        // The same invite waits for the next PC, with its own secret again.
        state.add(invite).unwrap();
        let next = SecretKey::generate().public();
        assert_eq!(state.claim("invite", next, 1).as_deref(), Some("invite"));
        state.confirm("invite", None, 1).unwrap();
        // A name or secret that is taken changes nothing.
        assert!(state.rekey("invite", "invite-1", [8; 32]).is_err());
        assert!(state.rekey("invite", "invite-2", [7; 32]).is_err());
        assert_eq!(state.peers.len(), 2);
        assert_eq!(state.peers[1].id, Some(next));
        // The joining side keeps its name.
        state.rekey("invite", "invite", [9; 32]).unwrap();
        assert_eq!(state.peers[1].secret, [9; 32]);
    }

    #[test]
    fn a_joined_pc_is_dropped_unless_confirmed_in_time() {
        let mut state = State::new();
        state.add(waiting("a")).unwrap();
        assert!(state.confirm("a", None, 1).is_err(), "nobody has joined");
        state.claim("a", SecretKey::generate().public(), 1).unwrap();
        assert!(!state.peers[0].usable(100));
        assert!(state.confirm("a", None, 100).is_err(), "too late");
        state.confirm("a", None, 99).unwrap();
        assert!(state.peers[0].usable(u64::MAX));
        // eef accepted a PC in the invite's last second.
        state.add(waiting("b")).unwrap();
        let id = SecretKey::generate().public();
        state.confirm("b", Some(id), 101).unwrap();
        assert_eq!(state.peers[1].id, Some(id));
    }

    #[test]
    fn the_newest_addresses_come_first_and_old_ones_age_out() {
        let mut state = State::new();
        let id = SecretKey::generate().public();
        let at = |port: u16| SocketAddr::from(([192, 0, 2, 1], port));
        state.add(waiting("a")).unwrap();
        assert!(!state.remember("a", id, &[at(1)]), "it has not joined");
        state.claim("a", id, 1).unwrap();
        assert!(!state.remember("a", SecretKey::generate().public(), &[at(1)]));
        assert!(state.remember("a", id, &[at(1), at(2)]));
        assert!(!state.remember("a", id, &[at(1), at(2)]));
        assert!(state.remember("a", id, &[at(2)]));
        assert_eq!(state.peers[0].hints, [at(2), at(1)]);
        let many: Vec<_> = (10..40).map(at).collect();
        state.remember("a", id, &many);
        assert_eq!(state.peers[0].hints, many[..MAX_ADDRESSES]);
    }

    #[test]
    fn the_public_address_is_kept_and_damage_is_harmless() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::Folder(folder.path().into());
        let address: SocketAddrV4 = "192.0.2.1:5000".parse().unwrap();
        assert_eq!(store.public_address(), None);
        store.keep_public_address(Some(address));
        assert_eq!(store.public_address(), Some(address));
        fs::write(folder.path().join("address.bin"), b"damaged").unwrap();
        assert_eq!(store.public_address(), None);
        store.keep_public_address(Some(address));
        store.keep_public_address(None);
        assert!(!folder.path().join("address.bin").exists());
    }

    #[test]
    fn a_port_counts_only_while_eef_holds_it() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::Folder(folder.path().into());
        let address: SocketAddr = "127.0.0.1:9".parse().unwrap();
        store
            .change(|state| {
                state.target = Some(address);
                Ok(())
            })
            .unwrap();
        assert_eq!(store.target().unwrap(), None, "eef never ran");
        let held = private(folder.path().join("target.lock")).unwrap();
        held.lock().unwrap();
        assert_eq!(store.target().unwrap(), Some(address));
        drop(held);
        assert_eq!(store.target().unwrap(), None, "eef ended");
    }

    #[test]
    fn a_proof_is_bound_to_both_pcs() {
        let peer = waiting("a");
        let ids: Vec<_> = (0..3).map(|_| SecretKey::generate().public()).collect();
        assert_ne!(
            peer.join_proof(&ids[0], &ids[1]),
            peer.join_proof(&ids[0], &ids[2])
        );
        assert_ne!(
            peer.join_proof(&ids[0], &ids[1]),
            peer.join_proof(&ids[1], &ids[0])
        );
    }

    #[test]
    fn saved_state_is_private_and_kept() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::Folder(folder.path().into());
        let key = store.load().unwrap().key;
        store.change(|state| state.add(waiting("a"))).unwrap();
        assert!(store.change(|state| state.add(waiting("a"))).is_err());
        let state = store.load().unwrap();
        assert_eq!((state.key, state.peers.len()), (key, 1));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(folder.path().join("state.bin"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn the_endpoint_is_offered_only_while_a_coordinator_is_confirmed() {
        let folder = tempfile::tempdir().unwrap();
        let (store, file) = (
            Store::Folder(folder.path().into()),
            folder.path().join("endpoint.json"),
        );
        let mut state = store.load().unwrap();
        let mut peer = waiting("coordinator");
        peer.role = Role::Guest;
        peer.id = Some(SecretKey::generate().public());
        peer.listen = Some("127.0.0.1:51390".parse().unwrap());
        state.add(peer).unwrap();
        store.offer_endpoint(&state).unwrap();
        assert!(!file.exists(), "not confirmed yet");
        state.confirm("coordinator", None, 1).unwrap();
        store.offer_endpoint(&state).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            r#"{"address":"127.0.0.1:51390"}"#
        );
        state.peers.clear();
        store.offer_endpoint(&state).unwrap();
        assert!(!file.exists());
    }

    #[test]
    fn only_loopback_ports_are_offered() {
        let mut state = State::new();
        let mut peer = waiting("a");
        peer.listen = Some("0.0.0.0:9000".parse().unwrap());
        assert!(state.add(peer).is_err());
    }
}
