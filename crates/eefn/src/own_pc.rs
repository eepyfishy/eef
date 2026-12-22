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

impl crate::NodeService {
    /// Runs until this eef node has a credential, or stops trying.
    pub async fn join_on_this_pc(&self) {
        let mut wait = FIRST_TRY;
        let mut tries = 0;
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
            match self.join_here(&here, &config, same_account).await {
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
    ) -> Result<()> {
        ensure!(
            ours(here.api) && ours(here.gateway),
            "another account's program may be listening where the coordinator was"
        );
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()?;
        let url = format!("http://{}/api/commands/invites", here.api);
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
        let ask =
            |command: Value| {
                answer(client.post(&url).json(
                    &json!({"schema_version":1,"expected_runtime_id":runtime,"command":command}),
                ))
            };
        // Not a rejoin: a PC that was removed stays out.
        let created = ask(
            json!({"operation":"create","minutes":5,"addresses":[here.gateway.to_string()],
            "label":"This PC","node":self.node_id,"owned":true}),
        )
        .await?;
        let code = created["code"].as_str().context("no invite was made")?;
        let command = crate::invites::JoinCommand {
            schema_version: 1,
            expected_node_id: self.node_id.clone(),
            code: code.into(),
            replace: false,
        };
        let expected = crate::enrollment::connection_snapshot(config);
        let joined = self.join(command, Some(&expected)).await;
        if joined.is_err() {
            // One that was used already stays used.
            let id = &created["created"]["invite_id"];
            let _ = ask(json!({"operation":"cancel","id":id})).await;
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
            let tried = service.join_here(&here, &config, |address| address != strange);
            assert!(tried.await.is_err());
        }
        for listener in [&api, &gateway] {
            let waited = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
            assert!(waited.is_err(), "nobody even connected");
        }
        assert!(same_account(here.api), "this test's own port");
    }
}
