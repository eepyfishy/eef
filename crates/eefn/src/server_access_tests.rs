//! Who may sign in, changed while the gateway runs.
use super::*;
use crate::authentication::AuthenticationPolicy;
use std::collections::BTreeMap;

const SHARED: &str = "shared-network-secret";
const WAIT: Duration = Duration::from_secs(5);

type Wire = (
    BufReader<tokio::io::ReadHalf<crate::tls::NodeStream>>,
    tokio::io::WriteHalf<crate::tls::NodeStream>,
    NodeCrypto,
);

fn policy(
    identity: &crate::tls::CoordinatorIdentity,
    nodes: &[(&str, Option<char>)],
) -> AuthenticationPolicy {
    AuthenticationPolicy {
        allow_legacy: true,
        legacy_this_pc_only: false,
        tls: Some(identity.clone()),
        credentials: nodes
            .iter()
            .map(|(id, key)| (id.to_string(), key.map(|c| c.to_string().repeat(64))))
            .collect::<BTreeMap<_, _>>(),
    }
}

/// Sign in with a node credential, or with the network-wide key.
async fn sign_in(
    address: SocketAddr,
    certificate: &str,
    node: &str,
    credential: Option<char>,
    epoch: Option<u64>,
) -> Option<Wire> {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let (stream, secret): (crate::tls::NodeStream, String) = match credential {
        Some(key) => {
            crate::authentication::write_selector(&mut stream, node)
                .await
                .unwrap();
            let config = crate::tls::client_config(certificate).unwrap();
            let stream = crate::tls::connect(stream, certificate, config)
                .await
                .ok()?;
            (stream, key.to_string().repeat(64))
        }
        None => (Box::new(stream), SHARED.into()),
    };
    let crypto = NodeCrypto::new(secret).unwrap();
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let mut auth = crate::protocol::build_auth(&crypto, node, crate::VERSION);
    if let Some(epoch) = epoch {
        auth["coordinator_epoch_seen"] = json!(epoch);
    }
    write_message(&crypto, &mut writer, &auth).await.ok()?;
    let reply = timeout(WAIT, read_message(&crypto, &mut reader))
        .await
        .unwrap();
    reply.ok().flatten().filter(|r| r["type"] == "ok")?;
    Some((reader, writer, crypto))
}

async fn listed(server: &NodeServer) -> Vec<String> {
    let mut ids = server
        .connected_nodes()
        .await
        .into_keys()
        .collect::<Vec<_>>();
    ids.sort();
    ids
}
async fn ended(wire: &mut Wire) -> bool {
    let read = timeout(WAIT, read_message(&wire.2, &mut wire.0)).await;
    !matches!(read.unwrap(), Ok(Some(_)))
}

async fn started(policy: AuthenticationPolicy) -> (NodeServer, SocketAddr) {
    let server = NodeServer::with_authentication(SHARED, "127.0.0.1", 0, policy).unwrap();
    server.start().await.unwrap();
    let address = SocketAddr::from(([127, 0, 0, 1], server.port()));
    (server, address)
}

#[tokio::test]
async fn removing_and_replacing_credentials_ends_only_those_sessions() {
    let identity = crate::tls::CoordinatorIdentity::generate().unwrap();
    let cert = identity.certificate.clone();
    let nodes = [
        ("kept", Some('a')),
        ("removed", Some('b')),
        ("replaced", Some('c')),
    ];
    let (server, at) = started(policy(&identity, &nodes)).await;
    let _kept = sign_in(at, &cert, "kept", Some('a'), None).await.unwrap();
    let mut removed = sign_in(at, &cert, "removed", Some('b'), None)
        .await
        .unwrap();
    let mut replaced = sign_in(at, &cert, "replaced", Some('c'), None)
        .await
        .unwrap();
    let _shared = sign_in(at, &cert, "shared", None, None).await.unwrap();
    let mut claimed = sign_in(at, &cert, "claimed", None, None).await.unwrap();

    let nodes = [
        ("kept", Some('a')),
        ("removed", None),
        ("replaced", Some('d')),
        ("claimed", Some('e')),
    ];
    let mut now_ended = server
        .apply_authentication(policy(&identity, &nodes))
        .await
        .unwrap();
    now_ended.sort();
    assert_eq!(now_ended, ["claimed", "removed", "replaced"]);
    assert_eq!(listed(&server).await, ["kept", "shared"]);
    for wire in [&mut removed, &mut replaced, &mut claimed] {
        assert!(ended(wire).await);
    }
    assert!(
        sign_in(at, &cert, "removed", Some('b'), None)
            .await
            .is_none()
    );
    assert!(sign_in(at, &cert, "removed", None, None).await.is_none());
    assert!(
        sign_in(at, &cert, "replaced", Some('c'), None)
            .await
            .is_none()
    );
    let _new = sign_in(at, &cert, "replaced", Some('d'), None)
        .await
        .unwrap();

    let mut closed = policy(&identity, &nodes);
    closed.allow_legacy = false;
    assert_eq!(
        server.apply_authentication(closed.clone()).await.unwrap(),
        ["shared"]
    );
    assert!(sign_in(at, &cert, "shared", None, None).await.is_none());
    // The shared key is read at start, so it cannot come back while running.
    closed.allow_legacy = true;
    server.apply_authentication(closed).await.unwrap();
    assert!(!server.authentication_policy().allow_legacy);
    server.stop().await;
}

#[tokio::test]
async fn a_sign_in_that_overlaps_a_removal_does_not_survive_it() {
    let identity = crate::tls::CoordinatorIdentity::generate().unwrap();
    let cert = identity.certificate.clone();
    let nodes = [("a", Some('a'))];
    let (server, at) = started(policy(&identity, &nodes)).await;
    for round in 0..20 {
        server
            .apply_authentication(policy(&identity, &nodes))
            .await
            .unwrap();
        let signing = tokio::spawn({
            let cert = cert.clone();
            async move { sign_in(at, &cert, "a", Some('a'), None).await }
        });
        tokio::time::sleep(Duration::from_millis(round)).await;
        server
            .apply_authentication(policy(&identity, &[("a", None)]))
            .await
            .unwrap();
        if let Some(mut wire) = signing.await.unwrap() {
            assert!(ended(&mut wire).await);
        }
        timeout(WAIT, async {
            while !server.inner.active_ids.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(listed(&server).await.is_empty());
    }
    server.stop().await;
}

/// This PC's own address on a network, if it has one: a connection to it
/// arrives from that address instead of from 127.0.0.1.
fn network_address() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip()).filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
}

#[tokio::test]
async fn the_shared_key_can_be_kept_to_this_pc() {
    let identity = crate::tls::CoordinatorIdentity::generate().unwrap();
    let cert = identity.certificate.clone();
    let open = policy(&identity, &[("a", Some('a'))]);
    for (from, limited, taken) in [
        ("127.0.0.1", true, true),
        ("::ffff:127.0.0.1", true, true),
        ("192.168.1.5", true, false),
        ("::ffff:192.168.1.5", true, false),
        ("192.168.1.5", false, true),
    ] {
        let mut policy = open.clone();
        policy.legacy_this_pc_only = limited;
        assert_eq!(
            policy.takes_legacy_from(from.parse().unwrap()),
            taken,
            "{from}"
        );
        assert!(crate::authentication::valid_summary(&policy.summary()));
    }
    let server = NodeServer::with_authentication(SHARED, "0.0.0.0", 0, open.clone()).unwrap();
    server.start().await.unwrap();
    let at = |ip: std::net::IpAddr| SocketAddr::new(ip, server.port());
    let here = at([127, 0, 0, 1].into());
    let network = network_address().map(at);
    let mut earlier = sign_in(network.unwrap_or(here), &cert, "earlier", None, None)
        .await
        .unwrap();
    let mut limited = open.clone();
    limited.legacy_this_pc_only = true;
    assert_eq!(
        server.apply_authentication(limited).await.unwrap(),
        ["earlier"]
    );
    assert!(ended(&mut earlier).await);
    let _own = sign_in(here, &cert, "own", None, None).await.unwrap();
    if let Some(network) = network {
        assert!(sign_in(network, &cert, "other", None, None).await.is_none());
        assert!(
            sign_in(network, &cert, "a", Some('a'), None)
                .await
                .is_some(),
            "node credentials still count"
        );
    }
    // Opening it again waits for the next start.
    assert!(server.apply_authentication(open).await.unwrap().is_empty());
    assert!(server.authentication_policy().legacy_this_pc_only);
    server.stop().await;
}

#[tokio::test]
async fn the_helper_port_never_accepts_the_shared_key() {
    let identity = crate::tls::CoordinatorIdentity::generate().unwrap();
    let cert = identity.certificate.clone();
    let server = NodeServer::with_authentication(
        SHARED,
        "127.0.0.1",
        0,
        policy(&identity, &[("a", Some('a'))]),
    )
    .unwrap();
    assert!(
        server.start_connect_listener().await.is_err(),
        "needs the node port first"
    );
    server.start().await.unwrap();
    let helper = server.start_connect_listener().await.unwrap();
    assert!(helper.ip().is_loopback() && helper.port() != server.port());
    assert_eq!(server.start_connect_listener().await.unwrap(), helper);
    assert!(sign_in(helper, &cert, "old", None, None).await.is_none());
    let mut wire = sign_in(helper, &cert, "a", Some('a'), None).await.unwrap();
    assert_eq!(server.connection_counts().await.connected_node_count, 1);
    server.stop_connect_listener().await;
    assert!(ended(&mut wire).await);
    assert_eq!(server.connection_counts().await.connected_node_count, 0);
    assert!(TcpStream::connect(helper).await.is_err());
    server.stop().await;
}

#[tokio::test]
async fn only_accepted_nodes_report_another_coordinators_epoch() {
    let identity = crate::tls::CoordinatorIdentity::generate().unwrap();
    let cert = identity.certificate.clone();
    let nodes = [("mine", Some('a')), ("borrowed", Some('b'))];
    let (server, at) = started(policy(&identity, &nodes)).await;
    server.set_epoch_reporters(|node| node == "mine");
    let _b = sign_in(at, &cert, "borrowed", Some('b'), Some(900))
        .await
        .unwrap();
    assert_eq!(server.coordinator_epoch_seen(), 0);
    let _a = sign_in(at, &cert, "mine", Some('a'), Some(3))
        .await
        .unwrap();
    assert_eq!(server.coordinator_epoch_seen(), 3);
    server.stop().await;
}

#[tokio::test]
async fn waiting_connections_are_bounded_and_the_port_keeps_answering() {
    let identity = crate::tls::CoordinatorIdentity::generate().unwrap();
    let cert = identity.certificate.clone();
    let (server, at) = started(policy(&identity, &[("a", Some('a'))])).await;
    let mut idle = Vec::new();
    for _ in 0..300 {
        idle.push(TcpStream::connect(at).await.unwrap());
    }
    // Those over the limit are closed at once, without waiting for sign-in.
    use tokio::io::AsyncReadExt;
    let mut last = idle.pop().unwrap();
    let closed = timeout(Duration::from_secs(2), last.read(&mut [0; 1])).await;
    assert!(!matches!(closed.unwrap(), Ok(1..)));
    drop((idle, last));
    timeout(WAIT, async {
        while sign_in(at, &cert, "a", Some('a'), None).await.is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    server.stop().await;
}

/// An eef node that uses a backup asks its main for the epoch, and one that
/// refuses the backup still counts as a witness.
#[tokio::test]
async fn a_check_is_no_session_and_a_refusing_node_still_counts() {
    let identity = crate::tls::CoordinatorIdentity::generate().unwrap();
    let (server, at) = started(policy(&identity, &[("a", Some('a'))])).await;
    server.set_coordinator_epoch("main", 1);
    let mut events = server.subscribe();
    let crypto = NodeCrypto::new(SHARED).unwrap();
    for (key, answered) in [(SHARED, true), ("not-the-network-secret", false)] {
        let mut stream = TcpStream::connect(at).await.unwrap();
        let theirs = NodeCrypto::new(key).unwrap();
        let mut auth = crate::protocol::build_auth(&theirs, "old", crate::VERSION);
        auth["check"] = json!(true);
        auth["coordinator_epoch_seen"] = json!(2);
        write_message(&theirs, &mut stream, &auth).await.unwrap();
        let mut reader = BufReader::new(stream);
        let reply = timeout(WAIT, read_message(&crypto, &mut reader)).await;
        let reply = reply.unwrap().ok().flatten();
        assert_eq!(reply.is_some_and(|r| r["coordinator_epoch"] == 1), answered);
        if answered {
            let next = timeout(WAIT, read_message(&crypto, &mut reader)).await;
            assert!(!matches!(next.unwrap(), Ok(Some(_))), "it ends there");
        }
    }
    assert_eq!(server.coordinator_epoch_seen(), 2);
    assert!(server.connected_nodes().await.is_empty());
    assert!(server.without_main_ms().await.is_empty());
    assert!(events.try_recv().is_err(), "no eef node came or went");

    // This one holds epoch 2, so it leaves, and tries again a little later.
    for _ in 0..2 {
        let wire = sign_in(at, &identity.certificate, "a", Some('a'), Some(2)).await;
        drop(wire.unwrap());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let held = server.without_main_ms().await;
    assert!(held["a"] >= 50, "{held:?}");
    server.stop().await;
}
