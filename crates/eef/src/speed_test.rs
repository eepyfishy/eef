//! How fast the connection to one eef node is, over the way eef really uses.
//! It sends filler in both directions: a little when an eef node first connects
//! this way, more when someone asks.
use crate::traffic::Speed;
use anyhow::{Context, Result, bail, ensure};
use eefn::server::NodeServer;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const FIRST_BYTES: usize = 256 * 1024;
pub const MAX_BYTES: usize = eefn::engine::MAX_FILLER;
/// In one direction, for the test nobody asked for.
pub const SMALL_BYTES: usize = 1024 * 1024;
/// The second round is sized to take about this long.
const AIM: Duration = Duration::from_secs(2);
const LIMIT: Duration = Duration::from_secs(30);

/// One round: filler of `there` bytes to the eef node, `back` bytes from it.
async fn round(server: &NodeServer, node: &str, there: usize, back: usize) -> Result<Duration> {
    let filler = eefn::engine::filler(there);
    let started = Instant::now();
    let answer = server
        .invoke_remote(
            node,
            "system.ping",
            "run",
            json!({"filler":filler,"reply_bytes":back}),
            LIMIT,
        )
        .await?;
    let took = started.elapsed();
    ensure!(answer["success"] == true, "the node did not answer");
    let got = answer
        .pointer("/data/filler")
        .and_then(Value::as_str)
        .context("The node needs a newer version of eef for this.")?;
    ensure!(
        got.len() == back,
        "the node sent less than it was asked for"
    );
    Ok(took)
}

/// Bytes for the next round, from how long the first took.
fn next_size(bytes: usize, took: Duration, most: usize) -> usize {
    let scaled = bytes as f64 * AIM.as_secs_f64() / took.as_secs_f64().max(0.001);
    (scaled as usize).clamp(FIRST_BYTES, most)
}

/// What went over the line: messages are encrypted and written in base64.
fn mbit(bytes: usize, took: Duration) -> f64 {
    let line = bytes as f64 * 4.0 / 3.0 * 8.0;
    (line / took.as_secs_f64().max(0.0001) / 1e5).round() / 10.0
}

pub async fn run(server: &NodeServer, node: &str, most: usize) -> Result<Speed> {
    eefn::network::validate_node_id(node)?;
    if !server.connected_nodes().await.contains_key(node) {
        bail!("The node is not connected.")
    }
    let mut pings = Vec::new();
    for _ in 0..3 {
        pings.push(round(server, node, 0, 0).await?);
    }
    pings.sort();
    let ping = pings[1];
    let mut speed = [0.0, 0.0];
    let mut used = 0;
    for (way, speed) in speed.iter_mut().enumerate() {
        let sizes = |bytes| if way == 0 { (bytes, 0) } else { (0, bytes) };
        let mut bytes = FIRST_BYTES;
        for step in 0..2 {
            let (there, back) = sizes(bytes);
            let took = round(server, node, there, back).await?.saturating_sub(ping);
            used += bytes;
            *speed = mbit(bytes, took);
            let next = next_size(bytes, took, most);
            // A slow line was measured well enough already.
            if step == 1 || next == bytes {
                break;
            }
            bytes = next;
        }
    }
    let tenth = |value: f64| (value * 10.0).round() / 10.0;
    Ok(Speed {
        way: server.way(node).await.unwrap_or("internet").into(),
        at_ms: eefn::protocol::now_ms(),
        ping_ms: tenth(ping.as_secs_f64() * 1000.0),
        to_node_mbit: speed[0],
        from_node_mbit: speed[1],
        bytes_used: (used * 4 / 3) as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_follows_the_speed() {
        let next = |ms, most| next_size(FIRST_BYTES, Duration::from_millis(ms), most);
        assert_eq!(next(5, MAX_BYTES), MAX_BYTES);
        assert_eq!(next(5, SMALL_BYTES), SMALL_BYTES);
        assert_eq!(next(1000, MAX_BYTES), FIRST_BYTES * 2);
        assert_eq!(next(20_000, MAX_BYTES), FIRST_BYTES);
        assert_eq!(mbit(750_000, Duration::from_secs(1)), 8.0);
    }
}
