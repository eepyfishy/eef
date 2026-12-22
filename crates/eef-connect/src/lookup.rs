//! Finds the other PC, and this PC's own public address, through the public
//! BitTorrent DHT.
//!
//! Each call uses a client that lives for seconds. A long-lived one could start
//! answering other people's lookups, and eef never lends out a connection
//! without being asked to.

use crate::record::{self, Record, Role};
use anyhow::{Context, Result};
use iroh::SecretKey;
use mainline::{MutableItem, async_dht::AsyncDht};
use std::{net::SocketAddrV4, time::Duration};

const SALT: &[u8] = b"eef-connect";
const LIMIT: Duration = Duration::from_secs(25);

#[derive(Clone, Debug, Default)]
pub struct Lookup {
    /// Empty means the public network.
    pub bootstrap: Vec<String>,
}

impl Lookup {
    /// Starts a short-lived client. `port` 0 picks any free port.
    pub async fn client(&self, port: u16) -> Result<Client> {
        let mut builder = mainline::Dht::builder();
        if !self.bootstrap.is_empty() {
            builder.bootstrap(&self.bootstrap);
        }
        // Always set: the library would try 6881 first, where a torrent program
        // may already listen. Windows lets both open it, and answers get lost.
        builder.port(port);
        let dht = builder
            .build()
            .context("could not open a UDP port for lookups")?
            .as_async();
        let ready = tokio::time::timeout(LIMIT, dht.bootstrapped()).await;
        if !matches!(ready, Ok(true)) {
            anyhow::bail!("the lookup network did not answer");
        }
        Ok(Client(dht))
    }
}

pub struct Client(AsyncDht);

impl Client {
    /// The address other PCs see this client's socket at.
    pub async fn public_address(&self) -> Option<SocketAddrV4> {
        self.0.info().await.public_address()
    }

    pub async fn publish(
        &self,
        secret: &[u8; 32],
        writer: Role,
        key: &SecretKey,
        record: &Record,
    ) -> Result<()> {
        let sealed = record::seal(secret, writer, key, record)?;
        let item = MutableItem::new(
            record::storage_key(secret, writer),
            &sealed,
            record.written_ms as i64,
            Some(SALT),
        );
        tokio::time::timeout(LIMIT, self.0.put_mutable(item, None))
            .await
            .context("publishing took too long")?
            .map_err(|error| anyhow::anyhow!("publishing failed: {error}"))?;
        Ok(())
    }

    /// Newest valid record of the other PC, if it has published one.
    pub async fn find(&self, secret: &[u8; 32], writer: Role) -> Option<Record> {
        let key = record::storage_key(secret, writer)
            .verifying_key()
            .to_bytes();
        let item = tokio::time::timeout(LIMIT, self.0.get_mutable_most_recent(&key, Some(SALT)))
            .await
            .ok()??;
        record::open(secret, writer, item.value(), crate::now_ms()).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lookups_leave_the_usual_torrent_port_alone() {
        let network = mainline::Testnet::builder(3).build().unwrap();
        let lookup = Lookup {
            bootstrap: network.bootstrap.clone(),
        };
        let client = lookup.client(0).await.unwrap();
        let port = client.0.info().await.local_addr().port();
        assert!(port != 0 && port != 6881);
    }
}
