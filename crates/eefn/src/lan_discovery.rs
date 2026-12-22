//! Finding coordinators on the local network (docs/LAN-DISCOVERY.md). Off
//! by default: a coordinator answers only when its owner turned
//! `lan_discovery.enabled` on, which opens one UDP port (Windows Firewall
//! asks then). An answer names a coordinator; it grants nothing, and pairing
//! still needs a private invite from that coordinator's owner.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};

pub const PORT: u16 = 51337;
pub const ASK: &[u8] = b"eef-discover v1";
const MAX_ANSWER: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub schema_version: u32,
    pub coordinator_id: String,
    /// The coordinator PC's name.
    pub name: String,
    /// The port eef nodes connect to.
    pub node_port: u16,
}

impl Answer {
    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(self.schema_version == 1, "unknown answer");
        anyhow::ensure!(
            !self.coordinator_id.is_empty()
                && self.coordinator_id.len() <= 128
                && self.name.chars().count() <= 64
                && !self.name.chars().any(char::is_control),
            "invalid answer"
        );
        Ok(())
    }
}

/// What a coordinator found, with the address it answered from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Found {
    pub address: SocketAddr,
    #[serde(flatten)]
    pub answer: Answer,
}

/// Ask the local network once and collect answers for `wait`.
pub async fn discover(wait: Duration) -> Result<Vec<Found>> {
    let socket = tokio::net::UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.set_broadcast(true)?;
    socket
        .send_to(ASK, SocketAddrV4::new(Ipv4Addr::BROADCAST, PORT))
        .await?;
    let deadline = Instant::now() + wait;
    let mut found: Vec<Found> = Vec::new();
    let mut buffer = [0u8; MAX_ANSWER];
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok(Ok((length, address))) =
            tokio::time::timeout(left, socket.recv_from(&mut buffer)).await
        else {
            break;
        };
        let Ok(answer) = serde_json::from_slice::<Answer>(&buffer[..length]) else {
            continue;
        };
        if answer.validate().is_err()
            || found
                .iter()
                .any(|f| f.answer.coordinator_id == answer.coordinator_id)
            || found.len() >= 32
        {
            continue;
        }
        found.push(Found { address, answer });
    }
    Ok(found)
}

/// The coordinator side: answer asks with `answer` until the task stops.
/// At most a few answers a second, and only to the exact ask.
pub async fn serve(answer: Answer) -> Result<()> {
    answer.validate()?;
    let bytes = serde_json::to_vec(&answer)?;
    let socket =
        tokio::net::UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT)).await?;
    let mut buffer = [0u8; 64];
    let mut window = Instant::now();
    let mut sent = 0u32;
    loop {
        let (length, from) = socket.recv_from(&mut buffer).await?;
        if &buffer[..length] != ASK {
            continue;
        }
        if window.elapsed() >= Duration::from_secs(1) {
            window = Instant::now();
            sent = 0;
        }
        if sent >= 5 {
            continue;
        }
        sent += 1;
        let _ = socket.send_to(&bytes, from).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_small_and_checked() {
        let answer = Answer {
            schema_version: 1,
            coordinator_id: "eef-pc".into(),
            name: "Gigabyte".into(),
            node_port: 51335,
        };
        answer.validate().unwrap();
        assert!(serde_json::to_vec(&answer).unwrap().len() < MAX_ANSWER);
        let mut bad = answer.clone();
        bad.name = "a\nb".into();
        assert!(bad.validate().is_err());
        assert!(
            serde_json::from_str::<Answer>(
                r#"{"schema_version":1,"coordinator_id":"x","name":"y","node_port":1,"psk":"z"}"#
            )
            .is_err()
        );
    }
}
