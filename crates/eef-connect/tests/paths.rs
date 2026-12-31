//! Runs real helpers on this PC against a private lookup network.

use eef_connect::{
    check,
    engine::{Engine, Event, Options},
    lookup::Lookup,
    now_ms,
    record::Role,
    state::{Peer, State, Store},
};
use iroh::EndpointId;
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc::UnboundedReceiver,
};

fn network() -> (mainline::Testnet, Lookup) {
    let network = mainline::Testnet::builder(6).build().unwrap();
    let lookup = Lookup {
        bootstrap: network.bootstrap.clone(),
    };
    (network, lookup)
}

fn memory() -> Store {
    Store::Memory(Arc::new(Mutex::new(State::new())))
}

fn id(store: &Store) -> EndpointId {
    store.load().unwrap().secret_key().public()
}

fn invite(host: &Store, name: &str, secret: [u8; 32], life_ms: u64) {
    host.change(|state| {
        state.add(Peer {
            name: name.into(),
            role: Role::Host,
            secret,
            id: None,
            expires_ms: Some(now_ms() + life_ms),
            hints: vec![],
            listen: None,
        })
    })
    .unwrap();
}

fn accept_invite(
    guest: &Store,
    host: EndpointId,
    secret: [u8; 32],
    listen: SocketAddr,
    hints: Vec<SocketAddr>,
) {
    guest
        .change(|state| {
            state.add(Peer {
                name: "coordinator".into(),
                role: Role::Guest,
                secret,
                id: Some(host),
                expires_ms: Some(now_ms() + 60_000),
                hints,
                listen: Some(listen),
            })
        })
        .unwrap();
}

async fn free_port() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
}

async fn echo() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut read, mut write) = stream.split();
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    address
}

async fn start(
    store: &Store,
    target: Option<SocketAddr>,
    lookup: &Lookup,
) -> (Engine, UnboundedReceiver<Event>) {
    Engine::start(Options {
        store: store.clone(),
        target,
        lookup: lookup.clone(),
        measure: false,
        from: None,
    })
    .await
    .unwrap()
}

async fn until(
    events: &mut UnboundedReceiver<Event>,
    seconds: u64,
    wanted: impl Fn(&Event) -> bool,
) -> bool {
    tokio::time::timeout(Duration::from_secs(seconds), async {
        while let Some(event) = events.recv().await {
            if wanted(&event) {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false)
}

fn connected(event: &Event) -> bool {
    matches!(event, Event::Connected { .. })
}

async fn round_trip(address: SocketAddr) -> std::io::Result<Vec<u8>> {
    let mut stream = TcpStream::connect(address).await?;
    stream.write_all(b"hello").await?;
    stream.shutdown().await?;
    let mut answer = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut answer)).await??;
    Ok(answer)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pc_joins_without_any_address_and_is_cut_off_when_removed() {
    let (_network, lookup) = network();
    let (host, guest) = (memory(), memory());
    let (secret, listen) = (rand::random(), free_port().await);
    invite(&host, "laptop", secret, 60_000);
    accept_invite(&guest, id(&host), secret, listen, vec![]);
    let (_host, mut host_events) = start(&host, Some(echo().await), &lookup).await;
    let (_guest, mut guest_events) = start(&guest, None, &lookup).await;
    assert!(until(&mut guest_events, 60, connected).await);
    assert_eq!(round_trip(listen).await.unwrap(), b"hello");
    assert!(
        until(
            &mut host_events,
            5,
            |event| matches!(event, Event::TunnelOpened { peer, .. } if peer == "laptop")
        )
        .await
    );
    assert_eq!(host.load().unwrap().peers[0].id, Some(id(&guest)));
    // Joining alone does not outlast the invite; eef confirms each side.
    assert!(host.load().unwrap().peers[0].expires_ms.is_some());
    host.change(|state| state.confirm("laptop", None, now_ms()))
        .unwrap();
    guest
        .change(|state| state.confirm("coordinator", None, now_ms()))
        .unwrap();

    // An open connection ends too, and the PC cannot come back.
    let mut open = TcpStream::connect(listen).await.unwrap();
    open.write_all(b"x").await.unwrap();
    open.read_u8().await.unwrap();
    host.change(|state| {
        state.peers.clear();
        Ok(())
    })
    .unwrap();
    assert!(
        until(&mut host_events, 5, |event| matches!(
            event,
            Event::Removed { .. }
        ))
        .await
    );
    let ended = tokio::time::timeout(Duration::from_secs(5), open.read_u8())
        .await
        .unwrap();
    assert!(ended.is_err());
    assert!(!until(&mut guest_events, 8, connected).await);
    assert!(
        round_trip(listen)
            .await
            .map_or(true, |answer| answer.is_empty())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_reused_and_expired_invites_are_refused() {
    let (_network, lookup) = network();
    let host = memory();
    let (good, old): ([u8; 32], [u8; 32]) = (rand::random(), rand::random());
    invite(&host, "laptop", good, 60_000);
    invite(&host, "late", old, 0);
    let (host_engine, _host_events) = start(&host, Some(echo().await), &lookup).await;
    let hints = host_engine.addresses();
    let mut late = Vec::new();
    for secret in [rand::random(), old] {
        let stranger = memory();
        accept_invite(
            &stranger,
            id(&host),
            secret,
            free_port().await,
            hints.clone(),
        );
        late.push(start(&stranger, None, &lookup).await);
    }
    let first = memory();
    accept_invite(&first, id(&host), good, free_port().await, hints.clone());
    let (_first, mut first_events) = start(&first, None, &lookup).await;
    assert!(until(&mut first_events, 60, connected).await);
    let second = memory();
    let second_listen = free_port().await;
    accept_invite(&second, id(&host), good, second_listen, hints);
    late.push(start(&second, None, &lookup).await);
    tokio::time::sleep(Duration::from_secs(10)).await;
    let peers = host.load().unwrap().peers;
    let known: Vec<_> = peers.iter().filter_map(|peer| peer.id).collect();
    assert_eq!(known, [id(&first)]);
    assert!(
        round_trip(second_listen)
            .await
            .map_or(true, |answer| answer.is_empty())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_found_address_replaces_a_dead_one_at_once() {
    let (_network, lookup) = network();
    let (host, guest) = (memory(), memory());
    let secret = rand::random();
    invite(&host, "laptop", secret, 60_000);
    // Nobody answers here (an address for documentation only).
    let dead = "203.0.113.1:5000".parse().unwrap();
    accept_invite(&guest, id(&host), secret, free_port().await, vec![dead]);
    let (_host, _host_events) = start(&host, Some(echo().await), &lookup).await;
    let (_guest, mut guest_events) = start(&guest, None, &lookup).await;
    let mut took = None;
    tokio::time::timeout(Duration::from_secs(60), async {
        while let Some(event) = guest_events.recv().await {
            if let Event::Connected { after_ms, .. } = event {
                took = Some(after_ms);
                break;
            }
        }
    })
    .await
    .unwrap();
    // One attempt at a dead address alone lasts 5 seconds.
    assert!(took.unwrap() < 4_500, "{took:?} ms");
}

#[tokio::test(flavor = "multi_thread")]
async fn saved_addresses_are_enough_after_both_restart() {
    let (_network, lookup) = network();
    let (host, guest) = (memory(), memory());
    let secret = rand::random();
    invite(&host, "laptop", secret, 300_000);
    accept_invite(&guest, id(&host), secret, free_port().await, vec![]);
    let (host_engine, _host_events) = start(&host, Some(echo().await), &lookup).await;
    let (guest_engine, mut guest_events) = start(&guest, None, &lookup).await;
    assert!(until(&mut guest_events, 60, connected).await);
    // Each side names its addresses to the other on the open connection.
    let knows = |store: &Store, engine: &Engine| {
        let hints = store.load().unwrap().peers[0].hints.clone();
        let own = engine.addresses();
        // On this private lookup network the public address is this PC itself.
        let mut own = own.iter().filter(|address| !address.ip().is_loopback());
        !hints.is_empty() && own.all(|address| hints.contains(address))
    };
    for _ in 0..100 {
        if knows(&host, &guest_engine) && knows(&guest, &host_engine) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(knows(&host, &guest_engine) && knows(&guest, &host_engine));
    host_engine.stop().await;
    guest_engine.stop().await;

    let nobody = Lookup {
        bootstrap: vec!["127.0.0.1:1".into()],
    };
    guest
        .change(|state| {
            state.peers[0].expires_ms = None;
            Ok(())
        })
        .unwrap();
    let (_host, _host_events) = start(&host, Some(echo().await), &nobody).await;
    let (_guest, mut guest_events) = start(&guest, None, &nobody).await;
    assert!(until(&mut guest_events, 30, connected).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_asks_nothing_when_the_last_addresses_are_known() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::Folder(folder.path().into());
    let nobody = Lookup {
        bootstrap: vec!["127.0.0.1:1".into()],
    };
    let host = State::new().secret_key().public();
    let hint = "192.0.2.1:5000".parse().unwrap();
    accept_invite(&store, host, rand::random(), free_port().await, vec![hint]);
    let port = store.load().unwrap().port;
    // `port_kept` is only known here from what was saved.
    for (saved, expected) in [(port, Some(true)), (port + 1, None)] {
        store.keep_public_address(Some(format!("203.0.113.9:{saved}").parse().unwrap()));
        let (engine, mut events) = start(&store, None, &nobody).await;
        let Some(Event::Ready { port_kept, .. }) = events.recv().await else {
            panic!("the first event says it is ready");
        };
        assert_eq!(port_kept, expected);
        engine.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pc_starts_soon_without_a_lookup_network() {
    let lookup = Lookup {
        bootstrap: vec!["127.0.0.1:1".into()],
    };
    let (host, guest) = (memory(), memory());
    let secret = rand::random();
    invite(&host, "laptop", secret, 120_000);
    let began = std::time::Instant::now();
    let (engine, _host_events) = start(&host, Some(echo().await), &lookup).await;
    assert!(began.elapsed() < Duration::from_secs(20));
    let hints = engine.addresses();
    accept_invite(&guest, id(&host), secret, free_port().await, hints);
    let (_guest, mut guest_events) = start(&guest, None, &lookup).await;
    // The addresses in the invite are enough on the same network.
    assert!(until(&mut guest_events, 20, connected).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_helper_reconnects_by_itself() {
    let (_network, lookup) = network();
    let (host, guest) = (memory(), memory());
    let (secret, listen, target) = (rand::random(), free_port().await, echo().await);
    invite(&host, "laptop", secret, 60_000);
    accept_invite(&guest, id(&host), secret, listen, vec![]);
    let (host_engine, _host_events) = start(&host, Some(target), &lookup).await;
    let (_guest, mut guest_events) = start(&guest, None, &lookup).await;
    assert!(until(&mut guest_events, 60, connected).await);
    host_engine.stop().await;
    assert!(
        until(&mut guest_events, 40, |event| matches!(
            event,
            Event::Disconnected { .. }
        ))
        .await
    );
    let (_host, _events) = start(&host, Some(target), &lookup).await;
    assert!(until(&mut guest_events, 60, connected).await);
    assert_eq!(round_trip(listen).await.unwrap(), b"hello");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_measures_and_gives_no_access() {
    let (_network, lookup) = network();
    let (send, receive) = tokio::sync::oneshot::channel();
    let host = tokio::spawn({
        let lookup = lookup.clone();
        async move {
            check::host(false, None, lookup, |code| {
                send.send(code.to_owned()).unwrap()
            })
            .await
        }
    });
    let code = receive.await.unwrap();
    let outcome = check::guest(&code, false, None, lookup, Duration::from_secs(60))
        .await
        .unwrap();
    assert!(outcome.download_mbit > 1.0 && outcome.upload_mbit > 1.0);
    tokio::time::timeout(Duration::from_secs(40), host)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unconfirmed_pc_loses_its_path_when_the_invite_ends() {
    let (_network, lookup) = network();
    let (host, guest) = (memory(), memory());
    let (secret, listen) = (rand::random(), free_port().await);
    invite(&host, "laptop", secret, 25_000);
    accept_invite(&guest, id(&host), secret, listen, vec![]);
    let (_host, mut host_events) = start(&host, Some(echo().await), &lookup).await;
    let (_guest, mut guest_events) = start(&guest, None, &lookup).await;
    assert!(until(&mut guest_events, 24, connected).await);
    assert_eq!(round_trip(listen).await.unwrap(), b"hello");
    assert!(
        until(&mut host_events, 27, |event| matches!(
            event,
            Event::Removed { .. }
        ))
        .await
    );
    assert!(
        until(&mut guest_events, 5, |event| matches!(
            event,
            Event::Disconnected { .. }
        ))
        .await
    );
    assert!(
        round_trip(listen)
            .await
            .map_or(true, |answer| answer.is_empty())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pc_can_take_a_new_invite_while_its_old_place_exists() {
    let (_network, lookup) = network();
    let (host, guest) = (memory(), memory());
    host.change(|state| {
        state.target = Some("127.0.0.1:9".parse().unwrap());
        Ok(())
    })
    .unwrap();
    let (first, second): ([u8; 32], [u8; 32]) = (rand::random(), rand::random());
    invite(&host, "first", first, 90_000);
    accept_invite(&guest, id(&host), first, free_port().await, vec![]);
    let (_host, mut host_events) = start(&host, None, &lookup).await;
    let (_guest, mut guest_events) = start(&guest, None, &lookup).await;
    assert!(until(&mut guest_events, 40, connected).await);
    // eef's port may change while the helper runs.
    let target = echo().await;
    host.change(|state| {
        state.target = Some(target);
        Ok(())
    })
    .unwrap();
    invite(&host, "second", second, 90_000);
    guest
        .change(|state| {
            state.peers.clear();
            Ok(())
        })
        .unwrap();
    let listen = free_port().await;
    accept_invite(&guest, id(&host), second, listen, vec![]);
    assert!(
        until(
            &mut host_events,
            40,
            |event| matches!(event, Event::Joined { peer, .. } if peer == "second")
        )
        .await
    );
    host.change(|state| {
        state.peers.retain(|peer| peer.name == "second");
        state.confirm("second", Some(id(&guest)), now_ms())
    })
    .unwrap();
    let mut answer = Vec::new();
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        answer = round_trip(listen).await.unwrap_or_default();
        if !answer.is_empty() {
            break;
        }
    }
    assert_eq!(answer, b"hello");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_moves_on_from_a_port_another_program_has() {
    let (_network, lookup) = network();
    let store = memory();
    let taken = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    store
        .change(|state| {
            state.port = port;
            Ok(())
        })
        .unwrap();
    let (_engine, _events) = start(&store, None, &lookup).await;
    assert_ne!(store.load().unwrap().port, port);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invite_for_several_lets_in_the_next_pc_soon() {
    let (_network, lookup) = network();
    let (host, first, second) = (memory(), memory(), memory());
    let (shared, own): ([u8; 32], [u8; 32]) = (rand::random(), rand::random());
    invite(&host, "invite", shared, 120_000);
    let (_host, mut at_host) = start(&host, Some(echo().await), &lookup).await;
    accept_invite(&first, id(&host), shared, free_port().await, vec![]);
    let (_first, mut at_first) = start(&first, None, &lookup).await;
    assert!(until(&mut at_first, 40, connected).await);
    // eef moves the first PC to a place of its own before that PC knows. It
    // comes back with the old secret, and its record is still in the network.
    host.change(|state| {
        state.confirm("invite", Some(id(&first)), now_ms())?;
        state.rekey("invite", "invite-1", own)
    })
    .unwrap();
    invite(&host, "invite", shared, 120_000);
    tokio::time::sleep(Duration::from_secs(4)).await;
    first
        .change(|state| {
            state.confirm("coordinator", None, now_ms())?;
            state.rekey("coordinator", "coordinator", own)
        })
        .unwrap();
    assert!(
        until(
            &mut at_host,
            40,
            |event| matches!(event, Event::Connected { peer, .. } if peer == "invite-1")
        )
        .await
    );
    accept_invite(&second, id(&host), shared, free_port().await, vec![]);
    let (_second, mut at_second) = start(&second, None, &lookup).await;
    assert!(until(&mut at_second, 40, connected).await);
    let places = host.load().unwrap().peers;
    let holder = |name: &str| places.iter().find(|peer| peer.name == name).unwrap().id;
    assert_eq!(holder("invite-1"), Some(id(&first)));
    assert_eq!(holder("invite"), Some(id(&second)));
}
