use super::*;
use crate::node_trust::Trust;
use std::sync::Arc;

struct Fixture {
    runtime: Arc<crate::Runtime>,
    dir: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    // Saving a credential checks the whole config, which needs a real port.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .unwrap()
        .port();
    let config = json!({
        "node":{"psk":"isolated-shared-secret","host":"127.0.0.1","port":port},
        "coordinator":{"id":"the-coordinator"},
        "update":{"policy":"off"},"python":{"plugins":[]},
        "firmware":{"repository":dir.path().join("firmware")}
    });
    std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    let runtime = open(dir.path()).await;
    Fixture { runtime, dir }
}
async fn open(dir: &std::path::Path) -> Arc<crate::Runtime> {
    let config = crate::config::Config::load(Some(&dir.join("config.json"))).unwrap();
    crate::Runtime::initialize(config, dir.join("eef.db"), false)
        .await
        .unwrap()
}
impl Fixture {
    async fn run(&self, command: Value) -> Result<Value> {
        let request = json!({"schema_version":1,"expected_runtime_id":self.runtime.instance_id,"command":command});
        self.runtime
            .invite_command(serde_json::from_value(request)?)
            .await
    }
    async fn create(&self, extra: Value) -> (String, Invitation) {
        let mut command = json!({"operation":"create"});
        for (key, value) in extra.as_object().unwrap() {
            command[key] = value.clone();
        }
        let report = self.run(command).await.unwrap();
        let code = report["code"].as_str().unwrap();
        let invitation = Invitation::parse(code).unwrap();
        assert!(!report["invites"].to_string().contains(&invitation.secret));
        (invitation.invite_id.clone(), invitation)
    }
    async fn credentials(&self, command: Value) -> Result<Value> {
        let request = json!({"schema_version":1,"expected_runtime_id":self.runtime.instance_id,"command":command});
        self.runtime
            .credential_command(serde_json::from_value(request)?)
            .await
    }
    fn trust(&self, node: &str) -> Trust {
        self.runtime.registry.node_trust().trust(node)
    }
    fn applied(&self, node: &str) -> Option<Option<String>> {
        let policy = self.runtime.node_server.authentication_policy();
        policy.credentials.get(node).cloned()
    }
}
fn request(invitation: &Invitation, node: &str) -> JoinRequest {
    JoinRequest {
        schema_version: 1,
        secret: invitation.secret.clone(),
        node_id: node.into(),
        credential: eefn::authentication::generate_credential(),
        connect_key: None,
    }
}

#[tokio::test]
async fn an_invite_adds_one_borrowed_node_over_the_wire_without_a_restart() {
    let f = fixture().await;
    let (id, invitation) = f.create(json!({})).await;
    assert_eq!(
        invitation.addresses,
        [format!("127.0.0.1:{}", f.runtime.node_server.port())]
    );
    let first = request(&invitation, "friend");
    eefn::invites::redeem(&invitation, &first).await.unwrap();
    assert_eq!(f.applied("friend"), Some(Some(first.credential.clone())));
    assert_eq!(f.trust("friend"), Trust::Borrowed);
    assert_eq!(f.trust("old-shared-key-node"), Trust::OwnerControlled);
    assert!(
        !f.runtime
            .pending_restart
            .load(std::sync::atomic::Ordering::Relaxed)
    );

    // A lost reply may be retried; nobody else can use the code again.
    eefn::invites::redeem(&invitation, &first).await.unwrap();
    for node in ["friend", "thief"] {
        let refused = f
            .runtime
            .redeem_invite(&id, &request(&invitation, node))
            .await;
        assert_eq!(refused, Err(Refusal::AlreadyUsed));
    }
    assert_eq!(f.applied("friend"), Some(Some(first.credential.clone())));
    assert_eq!(f.applied("thief"), None);

    // A retry never brings back a removed eef node.
    f.credentials(json!({"operation":"revoke","node":"friend"}))
        .await
        .unwrap();
    assert_eq!(
        f.runtime.redeem_invite(&id, &first).await,
        Err(Refusal::AlreadyUsed)
    );
    assert_eq!(f.applied("friend"), Some(None));

    f.runtime.shutdown().await;
    drop(f.runtime);
    let runtime = open(f.dir.path()).await;
    let policy = runtime.node_server.authentication_policy();
    assert_eq!(policy.credentials.get("friend"), Some(&None));
    assert_eq!(
        runtime.redeem_invite(&id, &first).await,
        Err(Refusal::AlreadyUsed)
    );
    runtime.shutdown().await;
}

#[tokio::test]
async fn only_the_secret_holder_learns_why_an_invite_is_refused() {
    let f = fixture().await;
    let (id, invitation) = f.create(json!({})).await;
    let good = request(&invitation, "friend");
    let mut guess = good.clone();
    guess.secret = eefn::invites::generate_secret();
    let unknown = uuid::Uuid::new_v4().to_string();
    let refused = Err(Refusal::NotAccepted);
    assert_eq!(f.runtime.redeem_invite(&id, &guess).await, refused);
    assert_eq!(f.runtime.redeem_invite(&unknown, &good).await, refused);
    f.run(json!({"operation":"cancel","id":id})).await.unwrap();
    assert_eq!(f.runtime.redeem_invite(&id, &guess).await, refused);
    assert_eq!(
        f.runtime.redeem_invite(&id, &good).await,
        Err(Refusal::Cancelled)
    );
    assert_eq!(f.applied("friend"), None);
    f.runtime.shutdown().await;
}

#[tokio::test]
async fn invites_never_take_over_a_node_the_network_knows() {
    let f = fixture().await;
    f.credentials(
        json!({"operation":"provision","node":"laptop","rotate":false,"address":"127.0.0.1:1"}),
    )
    .await
    .unwrap();
    f.credentials(json!({"operation":"revoke","node":"removed"}))
        .await
        .unwrap();
    f.runtime
        .registry
        .node_trust()
        .record("marked", Trust::OwnerControlled);
    let before = f.applied("laptop");
    let (id, invitation) = f.create(json!({})).await;
    for node in ["laptop", "removed", "marked", "the-coordinator"] {
        let refused = f
            .runtime
            .redeem_invite(&id, &request(&invitation, node))
            .await;
        assert_eq!(refused, Err(Refusal::NodeIdKnown), "{node}");
    }
    assert_eq!(f.applied("laptop"), before);
    // The refusals did not use it up.
    let friend = request(&invitation, "friend");
    f.runtime.redeem_invite(&id, &friend).await.unwrap();

    // Bound to one eef node, and an old one only when the owner says so.
    assert!(
        f.run(json!({"operation":"create","node":"removed"}))
            .await
            .is_err()
    );
    let (id, invitation) = f.create(json!({"node":"removed","rejoin":true})).await;
    assert_eq!(
        f.runtime
            .redeem_invite(&id, &request(&invitation, "other"))
            .await,
        Err(Refusal::OtherNode)
    );
    let back = request(&invitation, "removed");
    f.runtime.redeem_invite(&id, &back).await.unwrap();
    assert_eq!(f.applied("removed"), Some(Some(back.credential)));

    let (id, invitation) = f.create(json!({"node":"mine","owned":true})).await;
    f.runtime
        .redeem_invite(&id, &request(&invitation, "mine"))
        .await
        .unwrap();
    assert_eq!(f.trust("mine"), Trust::OwnerControlled);
    f.runtime.shutdown().await;
}

#[tokio::test]
async fn many_at_once_use_an_invite_once() {
    let f = fixture().await;
    let (id, invitation) = f.create(json!({})).await;
    let tries = (0..16).map(|n| {
        let (runtime, id) = (f.runtime.clone(), id.clone());
        let request = request(&invitation, &format!("racer-{n}"));
        tokio::spawn(async move { runtime.redeem_invite(&id, &request).await })
    });
    let results = futures_util::future::join_all(tries).await;
    let joined = results.iter().filter(|r| matches!(r, Ok(Ok(())))).count();
    assert_eq!(joined, 1);
    let policy = f.runtime.node_server.authentication_policy();
    assert_eq!(policy.credentials.len(), 1);
    f.runtime.shutdown().await;
}

#[tokio::test]
async fn connect_settings_give_the_helper_a_key_only_while_the_invite_is_open() {
    let f = fixture().await;
    let (_, _) = f.create(json!({})).await;
    let connect = json!({"version":1,"key":"abc"});
    let (id, invitation) = f.create(json!({"connect":connect})).await;
    assert_eq!(invitation.connect, Some(connect));
    let key = eefn::invites::join_key(&invitation.secret)
        .unwrap()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(f.runtime.invite_join_keys().unwrap(), [(id.clone(), key)]);
    let mut joining = request(&invitation, "friend");
    joining.connect_key = Some("ab".repeat(32));
    f.runtime.redeem_invite(&id, &joining).await.unwrap();
    assert!(f.runtime.invite_join_keys().unwrap().is_empty());
    let take = |keep: Option<&str>| {
        f.runtime
            .engine
            .store
            .invite_take_connect_keys("friend", keep)
            .unwrap()
    };
    assert_eq!(take(Some(&id)), []);
    assert_eq!(take(None), [(id.clone(), "ab".repeat(32))]);
    assert_eq!(take(None), []);
    f.runtime.shutdown().await;
}

fn stored(id: &str, now: u64) -> Invite {
    Invite {
        invite_id: id.into(),
        label: None,
        node_id: None,
        owned: false,
        rejoin: false,
        created_ms: now,
        expires_ms: now + 300_000,
        state: State::Open,
        used_by: None,
        used_ms: None,
        connect_key: None,
    }
}

#[test]
fn invites_expire_on_time_and_open_ones_are_bounded() {
    let store = crate::jobs::JobStore::in_memory().unwrap();
    let secret = eefn::invites::generate_secret();
    let hash = eefn::invites::secret_sha256(&secret);
    let ids = (0..=MAX_OPEN)
        .map(|_| uuid::Uuid::new_v4().to_string())
        .collect::<Vec<_>>();
    for id in &ids[..MAX_OPEN] {
        store
            .invite_create(&stored(id, 1_000), &hash, None, 1_000)
            .unwrap();
    }
    let extra = stored(&ids[MAX_OPEN], 1_000);
    assert!(store.invite_create(&extra, &hash, None, 1_000).is_err());
    let request = JoinRequest {
        schema_version: 1,
        secret,
        node_id: "friend".into(),
        credential: eefn::authentication::generate_credential(),
        connect_key: None,
    };
    let use_at = |id: &str, now| store.invite_use(id, &request, now, |_| Ok(())).unwrap();
    assert_eq!(use_at(&ids[0], 301_000), Err(Refusal::Expired));
    assert!(use_at(&ids[0], 300_999).is_ok());
    let list = store.invite_list(301_000).unwrap();
    assert!(list.iter().any(|i| i.state == State::Used));
    assert!(list.iter().any(|i| i.state == State::Expired));
    let later = stored(&ids[MAX_OPEN], 301_000);
    store.invite_create(&later, &hash, None, 301_000).unwrap();
}

#[test]
fn create_options_are_checked() {
    let create = |extra: Value| {
        let mut command = json!({"operation":"create"});
        for (key, value) in extra.as_object().unwrap() {
            command[key] = value.clone();
        }
        let command: InvitesCommand = serde_json::from_value(command)?;
        command.validate()
    };
    assert!(create(json!({})).is_ok());
    for bad in [
        json!({"minutes":4}),
        json!({"minutes":MAX_MINUTES + 1}),
        json!({"addresses":["no-port"]}),
        json!({"owned":true}),
        json!({"rejoin":true}),
        json!({"node":"*"}),
        json!({"label":""}),
        json!({"trust":"owner_controlled"}),
    ] {
        assert!(create(bad.clone()).is_err(), "{bad}");
    }
}
