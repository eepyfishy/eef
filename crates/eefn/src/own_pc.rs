//! The coordinator's own PC gets a credential of its own (docs/INVITES.md).
//!
//! eefn finds eef on the same PC and signs in with the network-wide key. That
//! key is not enough for jobs, notices or chat, which need to know for sure
//! which eef node they talk to. So eefn asks that coordinator for an invite in
//! its own name and joins with it, like any other PC, but without anyone
//! copying a code. Nothing new is trusted: whoever can read the key can also
//! ask the coordinator on this PC for an invite.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::time::Duration;

/// The connection comes first; joining restarts eefn's runtime once.
const FIRST_TRY: Duration = Duration::from_secs(10);
/// Tries for each start of eefn, each after twice the wait.
const TRIES: u32 = 5;

/// The coordinator on this PC: where eef nodes connect, and its owner's API.
struct Here {
    gateway: SocketAddr,
    api: SocketAddr,
}

/// That coordinator, if this eef node paired itself with it by the
/// network-wide key and nothing says that it should not be there.
fn coordinator_here(config: &Value, local: &Value) -> Option<Here> {
    let paired_by_itself = config["auth_mode"] != "node_credential"
        && config["auto_local"] != false
        && config["local_pairing"] == true
        && config["connection_enabled"] != false;
    let address = local["address"].as_str()?;
    let gateway: SocketAddr = address.parse().ok()?;
    let port = u16::try_from(local["dashboard_port"].as_u64()?).ok()?;
    (paired_by_itself && gateway.ip().is_loopback() && config["endpoints"][0]["address"] == address)
        .then(|| Here {
            gateway,
            api: SocketAddr::from(([127, 0, 0, 1], port)),
        })
}

/// Another account on this PC could hold a port that eef used before.
fn same_account(address: SocketAddr) -> bool {
    crate::local_peer::listening(address).is_some_and(|program| program.same_user)
}

/// What eef wrote for this account: the certificate that it shows to eef
/// nodes. An older eef writes nothing about it, a new one null at first.
fn published_certificate() -> Option<Value> {
    crate::setup::local_connection()?
        .get("certificate")
        .cloned()
}

/// Whether the coordinator that this eef node is connected to runs here, in
/// this account: then the person at this PC is the one who sets the roles.
pub(crate) fn runs_the_network(config: &std::path::Path) -> bool {
    let read = || -> Option<bool> {
        let config: Value = serde_json::from_slice(&std::fs::read(config).ok()?).ok()?;
        let used: SocketAddr = config["endpoints"][0]["address"].as_str()?.parse().ok()?;
        let path = crate::local_commands::owner_coordinator_path()?;
        let here = crate::local_commands::read_owner_coordinator(&path).ok()??;
        Some(
            config["auth_mode"] == "node_credential"
                && used == here.node_address
                && same_account(here.owner_address)
                && same_account(here.node_address),
        )
    };
    read().unwrap_or(false)
}

/// The owner's invites at the coordinator on this PC.
pub(crate) struct Desk {
    api: SocketAddr,
}

impl Desk {
    /// Only one that runs in this account.
    pub(crate) fn here() -> Result<Self> {
        let local = crate::setup::local_connection();
        let port = local
            .and_then(|local| u16::try_from(local["dashboard_port"].as_u64()?).ok())
            .context("the network's coordinator is not on this PC; make the invite there")?;
        let api = SocketAddr::from(([127, 0, 0, 1], port));
        ensure!(
            same_account(api),
            "the coordinator on this PC is not running"
        );
        Ok(Self { api })
    }

    pub(crate) async fn ask(&self, command: Value) -> Result<Value> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()?;
        let url = format!("http://{}/api/commands/invites", self.api);
        let answer = async |request: reqwest::RequestBuilder| {
            let response = request.send().await?;
            let refused = !response.status().is_success();
            let value = crate::model_manager::bounded_json(response).await?;
            if refused {
                bail!(
                    "the coordinator refused: {}",
                    value["error"].as_str().unwrap_or("no reason given")
                )
            }
            Ok(value)
        };
        let runtime = answer(client.get(&url)).await?["runtime_id"].take();
        let body = json!({"schema_version":1,"expected_runtime_id":runtime,"command":command});
        answer(client.post(&url).json(&body)).await
    }
}

impl crate::NodeService {
    /// Runs until this eef node has a credential, or stops trying.
    pub async fn join_on_this_pc(&self) {
        let mut wait = FIRST_TRY;
        let mut tries = 0;
        let mut told = false;
        while tries < TRIES {
            tokio::time::sleep(wait).await;
            let Ok(config) = self.read_config() else {
                continue;
            };
            if config["auth_mode"] == "node_credential" {
                return;
            }
            let local = crate::setup::local_connection();
            let Some(here) = local.and_then(|local| coordinator_here(&config, &local)) else {
                continue;
            };
            if published_certificate().is_none() {
                if !std::mem::replace(&mut told, true) {
                    tracing::warn!(
                        "eef on this PC is older than eefn, so this PC gets no credential of its own; update eef"
                    );
                }
                continue;
            }
            let joined = self.join_here(&here, &config, same_account, published_certificate);
            match joined.await {
                Ok(()) => {
                    tracing::info!("this PC now has a credential of its own at its coordinator");
                    return;
                }
                // An older coordinator, or one that removed this PC.
                Err(error) => tracing::warn!(
                    error = format!("{error:#}"),
                    "this PC has no credential of its own yet; without one it runs no jobs"
                ),
            }
            tries += 1;
            wait *= 2;
        }
    }

    async fn join_here(
        &self,
        here: &Here,
        config: &Value,
        ours: impl Fn(SocketAddr) -> bool,
        certificate: impl Fn() -> Option<Value>,
    ) -> Result<()> {
        ensure!(
            ours(here.api) && ours(here.gateway),
            "another account's program may be listening where the coordinator was"
        );
        let desk = Desk { api: here.api };
        // Not a rejoin: a PC that was removed stays out.
        let created = desk
            .ask(
                json!({"operation":"create","minutes":5,"addresses":[here.gateway.to_string()],
            "label":"This PC","node":self.node_id,"owned":true}),
            )
            .await?;
        let joined = async {
            let code = created["code"].as_str().context("no invite was made")?;
            let invitation = crate::invites::Invitation::parse(code)?;
            // The port may have changed hands since the check above. Only eef
            // of this account can say in its own file which certificate it has;
            // it makes one with its first invite.
            let fingerprint =
                crate::tls::certificate_fingerprint(&invitation.coordinator_certificate)?;
            ensure!(
                certificate().is_some_and(|published| published == fingerprint)
                    && invitation.addresses == [here.gateway.to_string()]
                    && invitation.connect.is_none(),
                "the invite is not from this account's coordinator"
            );
            let command = crate::invites::JoinCommand {
                schema_version: 1,
                expected_node_id: self.node_id.clone(),
                code: code.into(),
                replace: false,
                ask_model: false,
                backup: false,
            };
            let expected = crate::enrollment::connection_snapshot(config);
            self.join(command, Some(&expected)).await
        }
        .await;
        if joined.is_err() {
            // One that was used already stays used.
            let id = &created["created"]["invite_id"];
            let _ = desk.ask(json!({"operation":"cancel","id":id})).await;
        }
        joined.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paired(gateway: &str) -> Value {
        json!({"node_id":"desk","auto_local":true,"local_pairing":true,"psk":"the-network-wide-key",
            "endpoints":[{"address":gateway,"priority":100}]})
    }

    #[test]
    fn only_a_node_that_paired_itself_on_this_pc_joins_there() {
        let local = json!({"address":"127.0.0.1:51335","dashboard_port":51334,"psk":"x"});
        let config = paired("127.0.0.1:51335");
        let here = coordinator_here(&config, &local).unwrap();
        assert_eq!(here.gateway.to_string(), "127.0.0.1:51335");
        assert_eq!(here.api.to_string(), "127.0.0.1:51334");
        for (key, value) in [
            ("auth_mode", json!("node_credential")),
            ("auto_local", json!(false)),
            ("local_pairing", json!(false)),
            ("connection_enabled", json!(false)),
            // Paired with a coordinator elsewhere, while one runs here too.
            ("endpoints", json!([{"address":"10.0.0.9:51335"}])),
            ("endpoints", json!([])),
        ] {
            let mut other = config.clone();
            other[key] = value;
            assert!(coordinator_here(&other, &local).is_none(), "{key}");
        }
        let elsewhere = json!({"address":"10.0.0.9:51335","dashboard_port":51334,"psk":"x"});
        assert!(coordinator_here(&paired("10.0.0.9:51335"), &elsewhere).is_none());
    }

    #[tokio::test]
    async fn a_program_of_another_account_gets_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let service = crate::NodeService::new(dir.path().join("config.json"), "desk".into());
        let bind = || tokio::net::TcpListener::bind("127.0.0.1:0");
        let (api, gateway) = (bind().await.unwrap(), bind().await.unwrap());
        let here = Here {
            gateway: gateway.local_addr().unwrap(),
            api: api.local_addr().unwrap(),
        };
        let config = paired(&here.gateway.to_string());
        for strange in [here.api, here.gateway] {
            let tried = service.join_here(&here, &config, |address| address != strange, || None);
            assert!(tried.await.is_err());
        }
        for listener in [&api, &gateway] {
            let waited = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
            assert!(waited.is_err(), "nobody even connected");
        }
        assert!(same_account(here.api), "this test's own port");
    }

    #[tokio::test]
    async fn an_invite_from_another_coordinator_changes_nothing() {
        use axum::{Json, Router, routing::get};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let service = crate::NodeService::new(path.clone(), "desk".into());
        let api = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let here = Here {
            gateway: gateway.local_addr().unwrap(),
            api: api.local_addr().unwrap(),
        };
        let theirs = crate::tls::CoordinatorIdentity::generate().unwrap();
        let ours = crate::tls::CoordinatorIdentity::generate().unwrap();
        let invite = |address: String| {
            crate::invites::Invitation {
                schema_version: crate::invites::SCHEMA_VERSION,
                invite_id: uuid::Uuid::new_v4().to_string(),
                secret: crate::invites::generate_secret(),
                addresses: vec![address],
                coordinator_certificate: theirs.certificate.clone(),
                expires_ms: crate::protocol::now_ms() + 300_000,
                node_id: Some("desk".into()),
                connect: None,
                model_from: None,
                max_uses: None,
            }
            .encode()
            .unwrap()
        };
        let code = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let answers = code.clone();
        let app = Router::new().route(
            "/api/commands/invites",
            get(|| async { Json(json!({"runtime_id":"r"})) }).post(move || async move {
                Json(json!({"code":*answers.lock().unwrap(),"created":{"invite_id":"i"}}))
            }),
        );
        tokio::spawn(async move { axum::serve(api, app).await });
        let config = paired(&here.gateway.to_string());
        let before = serde_json::to_vec(&config).unwrap();
        std::fs::write(&path, &before).unwrap();
        let theirs_published = json!(theirs.fingerprint().unwrap());
        let own_published = json!(ours.fingerprint().unwrap());
        let (right, other) = (here.gateway.to_string(), "10.0.0.9:51335".to_owned());
        for (address, published) in [
            (&right, Some(own_published)),
            (&right, Some(Value::Null)),
            (&right, None),
            // The right certificate does not make another address right.
            (&other, Some(theirs_published)),
        ] {
            *code.lock().unwrap() = invite(address.clone());
            let tried = service.join_here(&here, &config, |_| true, || published.clone());
            let error = tried.await.unwrap_err().to_string();
            assert!(error.contains("not from this account"), "{error}");
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let waited = tokio::time::timeout(Duration::from_millis(200), gateway.accept()).await;
        assert!(waited.is_err(), "nobody connected to join");
    }
}
