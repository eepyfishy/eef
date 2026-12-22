//! A connection check between two PCs that leaves nothing behind.
//!
//! It runs the real connection code with a throwaway key kept in memory. It
//! passes no traffic to either PC: only pings and filler bytes are exchanged.

use crate::{
    engine::{Engine, Event, MEASURE, Options, PathKind, path_kind},
    lookup::Lookup,
    now_ms,
    record::Role,
    state::{Peer, Relay, State, Store},
};
use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use iroh::{EndpointId, endpoint::Connection};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PREFIX: &str = "eefcheck1-";
const LIFE: Duration = Duration::from_secs(20 * 60);
const SPEED_BYTES: u32 = 8 << 20;
const SPEED_LIMIT: Duration = Duration::from_secs(20);

fn state(relay: bool) -> State {
    State {
        relay: if relay { Relay::Public } else { Relay::Off },
        ..State::new()
    }
}

fn encode(id: &EndpointId, secret: &[u8; 32], expires_ms: u64) -> String {
    let bytes = [id.as_bytes().as_slice(), secret, &expires_ms.to_be_bytes()].concat();
    format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
}

fn decode(code: &str) -> Result<(EndpointId, [u8; 32], u64)> {
    let text = code
        .trim()
        .strip_prefix(PREFIX)
        .context("this is not a check code")?;
    let bytes: [u8; 72] = URL_SAFE_NO_PAD
        .decode(text)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .context("the check code is incomplete")?;
    let id =
        EndpointId::from_bytes(bytes[..32].try_into()?).context("the check code is damaged")?;
    Ok((
        id,
        bytes[32..64].try_into()?,
        u64::from_be_bytes(bytes[64..].try_into()?),
    ))
}

fn engine_options(state: State, lookup: Lookup) -> Options {
    Options {
        store: Store::Memory(Arc::new(Mutex::new(state))),
        target: None,
        lookup,
        measure: true,
    }
}

/// Prints a code, waits for the other PC, and answers its measurements.
pub async fn host(relay: bool, lookup: Lookup, code: impl FnOnce(&str)) -> Result<()> {
    let mut state = state(relay);
    let secret: [u8; 32] = rand::random();
    let expires_ms = now_ms() + LIFE.as_millis() as u64;
    let id = state.secret_key().public();
    state.add(Peer {
        name: "the other PC".into(),
        role: Role::Host,
        secret,
        id: None,
        expires_ms: Some(expires_ms),
        hints: vec![],
        listen: None,
    })?;
    let (engine, mut events) = Engine::start(engine_options(state, lookup)).await?;
    code(&encode(&id, &secret, expires_ms));
    let mut connected = false;
    let result = tokio::time::timeout(LIFE, async {
        while let Some(event) = events.recv().await {
            show(&event);
            match event {
                Event::Connected { .. } => connected = true,
                Event::Disconnected { .. } if connected => return Ok(()),
                _ => {}
            }
        }
        bail!("the check stopped early")
    })
    .await;
    engine.stop().await;
    result.unwrap_or_else(|_| bail!("nobody connected before the code ran out"))
}

#[derive(Debug)]
pub struct Outcome {
    pub path: PathKind,
    pub connected_after: Duration,
    pub ping: Duration,
    /// None when even a little data took too long.
    pub upload_mbit: Option<f64>,
    pub download_mbit: Option<f64>,
}

pub async fn guest(code: &str, relay: bool, lookup: Lookup, limit: Duration) -> Result<Outcome> {
    let (id, secret, expires_ms) = decode(code)?;
    if now_ms() >= expires_ms {
        bail!("this check code has run out; ask for a new one");
    }
    let mut state = state(relay);
    let name = "the other PC";
    state.add(Peer {
        name: name.into(),
        role: Role::Guest,
        secret,
        id: Some(id),
        expires_ms: Some(expires_ms),
        hints: vec![],
        listen: None,
    })?;
    let started = Instant::now();
    let (engine, mut events) = Engine::start(engine_options(state, lookup)).await?;
    let outcome = async {
        tokio::time::timeout(limit, async {
            while let Some(event) = events.recv().await {
                show(&event);
                if matches!(event, Event::Connected { .. }) {
                    break;
                }
            }
        })
        .await
        .with_context(|| format!("no connection within {} seconds", limit.as_secs()))?;
        let connected_after = started.elapsed();
        // Give a relayed path a moment to become direct.
        for _ in 0..20 {
            let connection = engine.connection(name).context("the connection dropped")?;
            if !matches!(path_kind(&connection), PathKind::Relay | PathKind::Unknown) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let connection = engine.connection(name).context("the connection dropped")?;
        let mut ping = Duration::MAX;
        for _ in 0..10 {
            let answer = tokio::time::timeout(SPEED_LIMIT, measure(&connection, 1, 1));
            ping = ping.min(answer.await.context("the connection went silent")??);
        }
        Ok(Outcome {
            path: path_kind(&connection),
            connected_after,
            ping,
            upload_mbit: speed(&connection, true).await?,
            download_mbit: speed(&connection, false).await?,
        })
    }
    .await;
    engine.stop().await;
    outcome
}

/// Mbit/s from the first transfer that takes long enough to tell. Free relays
/// can be slow, so it starts small.
async fn speed(connection: &Connection, up: bool) -> Result<Option<f64>> {
    let mut bytes = SPEED_BYTES >> 5;
    loop {
        let (upload, download) = if up { (bytes, 1) } else { (1, bytes) };
        let Ok(time) =
            tokio::time::timeout(SPEED_LIMIT, measure(connection, upload, download)).await
        else {
            return Ok(None);
        };
        let time = time?;
        if time > SPEED_LIMIT / 10 || bytes >= SPEED_BYTES {
            return Ok(Some(f64::from(bytes) * 8.0 / 1e6 / time.as_secs_f64()));
        }
        bytes *= 2;
    }
}

async fn measure(connection: &Connection, upload: u32, download: u32) -> Result<Duration> {
    let started = Instant::now();
    let (mut send, mut receive) = connection.open_bi().await?;
    send.write_u8(MEASURE).await?;
    send.write_u32(upload).await?;
    send.write_u32(download).await?;
    tokio::io::copy(&mut tokio::io::repeat(0xa5).take(upload.into()), &mut send).await?;
    send.finish()?;
    let received = tokio::io::copy(&mut receive, &mut tokio::io::sink()).await?;
    if received != u64::from(download) {
        bail!("the measurement was cut short");
    }
    Ok(started.elapsed())
}

/// Progress for the person watching. Shows no addresses.
fn show(event: &Event) {
    if let Ok(line) = serde_json::to_string(event) {
        eprintln!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_and_damage_is_noticed() {
        let id = iroh::SecretKey::generate().public();
        let code = encode(&id, &[9; 32], 77);
        assert_eq!(decode(&format!(" {code}\r\n")).unwrap(), (id, [9; 32], 77));
        assert!(decode(&code[..code.len() - 2]).is_err());
        assert!(decode("eef1-abc").is_err());
    }
}
