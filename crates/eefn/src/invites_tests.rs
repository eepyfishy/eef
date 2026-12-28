use super::*;
use std::sync::{Arc, Mutex};

const NODE: &str = "joining-node";

fn invitation(identity: &crate::tls::CoordinatorIdentity, port: u16) -> Invitation {
    Invitation {
        schema_version: SCHEMA_VERSION,
        invite_id: uuid::Uuid::new_v4().to_string(),
        secret: generate_secret(),
        addresses: vec![format!("127.0.0.1:{port}")],
        coordinator_certificate: identity.certificate.clone(),
        expires_ms: 1,
        node_id: None,
        connect: None,
        model_from: None,
        max_uses: None,
    }
}

/// Records requests and gives the answers it was told to.
struct Desk {
    seen: Mutex<Vec<(String, JoinRequest)>>,
    answer: Result<(), Refusal>,
}
impl Authority for Desk {
    fn redeem(
        &self,
        invite_id: String,
        request: JoinRequest,
    ) -> BoxFuture<'static, Result<(), Refusal>> {
        self.seen.lock().unwrap().push((invite_id, request));
        Box::pin(std::future::ready(self.answer))
    }
}

async fn gateway(
    answer: Result<(), Refusal>,
) -> (
    crate::NodeServer,
    crate::tls::CoordinatorIdentity,
    Arc<Desk>,
) {
    let identity = crate::tls::CoordinatorIdentity::generate().unwrap();
    let policy = crate::authentication::AuthenticationPolicy {
        allow_legacy: false,
        legacy_this_pc_only: false,
        tls: Some(identity.clone()),
        ..Default::default()
    };
    let server = crate::NodeServer::with_authentication("", "127.0.0.1", 0, policy).unwrap();
    let desk = Arc::new(Desk {
        seen: Default::default(),
        answer,
    });
    server.set_invite_authority(desk.clone());
    server.start().await.unwrap();
    (server, identity, desk)
}

fn service(dir: &Path) -> Arc<crate::NodeService> {
    let service = crate::NodeService::new(dir.join("node.json"), NODE.into());
    service
        .save_config(
            json!({"node_id":NODE,"psk":"shared-network-secret","endpoints":["127.0.0.1:1"],
            "permissions":{"remote_updates":false},"custom":42}),
        )
        .unwrap();
    service
}

fn command(invitation: &Invitation, replace: bool) -> JoinCommand {
    JoinCommand {
        schema_version: 1,
        expected_node_id: NODE.into(),
        code: invitation.encode().unwrap(),
        replace,
        ask_model: false,
        backup: false,
    }
}

#[test]
fn codes_round_trip_survive_chat_formatting_and_reject_changes() {
    let identity = crate::tls::CoordinatorIdentity::generate().unwrap();
    let mut invite = invitation(&identity, 51335);
    invite.connect = Some(json!({"version":1}));
    let code = invite.encode().unwrap();
    assert!(looks_like_invite(&code));
    let wrapped = code
        .as_bytes()
        .chunks(60)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join("\r\n ");
    assert!(Invitation::parse(&wrapped).unwrap() == invite);
    assert!(Invitation::parse(&code[..code.len() - 8]).is_err());
    assert!(!format!("{invite:?}").contains(&invite.secret));

    let error = crate::credential_pairing::Invitation::parse(&code, NODE).unwrap_err();
    assert!(error.to_string().contains("connection join"));

    let good = serde_json::to_value(&invite).unwrap();
    for (field, value) in [
        ("schema_version", json!(4)),
        ("invite_id", json!(uuid::Uuid::nil().to_string())),
        ("secret", json!("A".repeat(64))),
        ("addresses", json!([])),
        ("addresses", json!(["127.0.0.1"])),
        ("addresses", json!(["127.0.0.1:1", "127.0.0.1:1"])),
        ("coordinator_certificate", json!("AAAA")),
        ("node_id", json!("*")),
        ("connect", json!({"x":"y".repeat(MAX_CONNECT_BYTES)})),
        ("permissions", json!(true)),
    ] {
        let mut bad = good.clone();
        bad[field] = value;
        let code = STANDARD.encode(serde_json::to_vec(&bad).unwrap());
        assert!(Invitation::parse(&code).is_err(), "{field}");
    }
}

#[test]
fn the_join_key_is_not_the_secret_or_its_stored_hash() {
    let secret = "00".repeat(32);
    let key = hex::encode(join_key(&secret).unwrap());
    assert_eq!(key, hex::encode(join_key(&secret).unwrap()));
    assert_ne!(key, secret);
    assert_ne!(key, secret_sha256(&secret));
    assert!(join_key("short").is_err());
}

#[tokio::test]
async fn joining_saves_a_credential_this_node_made_and_keeps_everything_else() {
    let (server, identity, desk) = gateway(Ok(())).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path());
    let mut invite = invitation(&identity, server.port());
    // The first address does not answer; the second becomes the preferred one.
    invite.addresses.insert(0, "127.0.0.1:9".into());
    crate::coordinator_epoch::admit(&service.config_path, Some("old-network"), 7, false).unwrap();
    let report = service.join_command(command(&invite, false)).await.unwrap();
    assert_eq!(report["success"], true);
    assert_eq!(
        crate::coordinator_epoch::load(&service.config_path)
            .unwrap()
            .epoch,
        0
    );

    let (id, request) = desk.seen.lock().unwrap()[0].clone();
    assert_eq!(
        (id, &request.secret),
        (invite.invite_id.clone(), &invite.secret)
    );
    let config = service.read_config().unwrap();
    assert_eq!(config["psk"], request.credential);
    assert_ne!(request.credential, invite.secret);
    assert_eq!(config["auth_mode"], "node_credential");
    assert_eq!(config["endpoints"][0]["address"], invite.addresses[1]);
    assert_eq!(config["endpoints"][1]["address"], invite.addresses[0]);
    assert_eq!(config["custom"], 42);
    assert_eq!(config["permissions"]["remote_updates"], false);
    assert!(!pending_path(&service.config_path).exists());
    let report = report.to_string();
    assert!(!report.contains(&invite.secret) && !report.contains(&request.credential));

    let again = service.join_command(command(&invite, false)).await;
    assert!(again.unwrap_err().to_string().contains("--replace"));
    assert_eq!(
        desk.seen.lock().unwrap().len(),
        1,
        "refused before any contact"
    );
    server.stop().await;
}

#[tokio::test]
async fn an_invite_can_add_a_backup_and_the_main_stays() {
    let (main_server, main, _) = gateway(Ok(())).await;
    let (server, identity, desk) = gateway(Ok(())).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path());
    let invite = invitation(&identity, server.port());
    let backup = |invite: &Invitation| JoinCommand {
        backup: true,
        ..command(invite, false)
    };
    // Without a main there is nothing to back up, and the invite stays unused.
    let error = service.join_command(backup(&invite)).await.unwrap_err();
    assert!(error.to_string().contains("main coordinator first"));
    let main = invitation(&main, main_server.port());
    service.join_command(command(&main, false)).await.unwrap();
    let error = service.join_command(backup(&main)).await.unwrap_err();
    assert!(error.to_string().contains("not from a backup"));
    let replaces = JoinCommand {
        backup: true,
        ..command(&invite, true)
    };
    assert!(service.join_command(replaces).await.is_err());
    assert!(desk.seen.lock().unwrap().is_empty());

    let before = service.read_config().unwrap();
    let report = service.join_command(backup(&invite)).await.unwrap();
    assert_eq!(report["backup"], true);
    assert_eq!(service.read_config().unwrap(), before);
    let saved = crate::backup::load(&service.config_path, &before).unwrap();
    let offered = desk.seen.lock().unwrap()[0].1.credential.clone();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].psk, offered);
    assert_eq!(saved[0].address, invite.addresses[0]);
    assert!(!report.to_string().contains(&offered));
    assert!(!pending_path(&service.config_path).exists());
    server.stop().await;
    main_server.stop().await;
}

#[tokio::test]
async fn a_refusal_changes_nothing_and_a_retry_offers_the_same_credential() {
    let (server, identity, desk) = gateway(Err(Refusal::Expired)).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path());
    let before = service.read_config().unwrap();
    let invite = invitation(&identity, server.port());
    for _ in 0..2 {
        let error = service.join_command(command(&invite, false)).await;
        assert_eq!(error.unwrap_err().to_string(), Refusal::Expired.to_string());
    }
    assert_eq!(service.read_config().unwrap(), before);
    let seen = desk.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "a refusal is final for one attempt");
    assert_eq!(seen[0].1, seen[1].1);
    let other = Invitation {
        node_id: Some("someone-else".into()),
        ..invite
    };
    assert!(service.join_command(command(&other, false)).await.is_err());
    assert_eq!(desk.seen.lock().unwrap().len(), 2);
    server.stop().await;
}

#[tokio::test]
async fn the_secret_is_not_sent_to_another_coordinator() {
    let (server, _, desk) = gateway(Ok(())).await;
    let other = crate::tls::CoordinatorIdentity::generate().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path());
    let invite = invitation(&other, server.port());
    assert!(service.join_command(command(&invite, false)).await.is_err());
    assert!(desk.seen.lock().unwrap().is_empty());
    assert_eq!(
        service.read_config().unwrap()["psk"],
        "shared-network-secret"
    );
    server.stop().await;
}

#[test]
fn the_same_invite_again_leaves_a_working_pairing_alone() {
    let place = |name: &str, expires_ms| crate::connect_helper::Place {
        name: name.into(),
        role: "guest".into(),
        id: None,
        expires_ms,
    };
    assert_eq!(free_name("one", &[]), "one");
    assert_eq!(free_name("one", &[place("two", None)]), "one");
    // An unfinished try starts over under its name.
    assert_eq!(free_name("one", &[place("one", Some(5))]), "one");
    assert_eq!(free_name("one", &[place("one", None)]), "one-again");
    // After that one was accepted, the first name is free.
    assert_eq!(free_name("one", &[place("one-again", None)]), "one");
}
