//! Finds the other PC, and this PC's own public address, through the public
//! BitTorrent DHT.
//!
//! Each call uses a client that lives for seconds. A long-lived one could start
//! answering other people's lookups, and eef never lends out a connection
//! without being asked to.

use crate::record::{self, Record, Role};
use anyhow::{Context, Result};
use futures_util::StreamExt;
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

    /// Hands over each valid record of the other PC as it arrives. The first
    /// one usually comes long before the last node has answered; a later one
    /// may be newer.
    pub async fn find(&self, secret: &[u8; 32], writer: Role, mut found: impl FnMut(Record)) {
        let key = record::storage_key(secret, writer)
            .verifying_key()
            .to_bytes();
        let mut items = std::pin::pin!(self.0.get_mutable(&key, Some(SALT), None));
        let _ = tokio::time::timeout(LIMIT, async {
            while let Some(item) = items.next().await {
                if let Ok(record) = record::open(secret, writer, item.value(), crate::now_ms()) {
                    found(record);
                }
            }
        })
        .await;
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

    #[tokio::test]
    async fn a_record_is_found_by_its_reader_only() {
        let network = mainline::Testnet::builder(3).build().unwrap();
        let lookup = Lookup {
            bootstrap: network.bootstrap.clone(),
        };
        let client = lookup.client(0).await.unwrap();
        let (secret, key) = ([5; 32], SecretKey::generate());
        for port in [5000, 5001] {
            let record = Record {
                id: key.public(),
                written_ms: crate::now_ms() + port,
                addresses: vec![format!("192.0.2.1:{port}").parse().unwrap()],
                relay: None,
            };
            client
                .publish(&secret, Role::Host, &key, &record)
                .await
                .unwrap();
        }
        let mut found = vec![];
        client
            .find(&secret, Role::Host, |record| found.push(record))
            .await;
        let newest = found.iter().max_by_key(|record| record.written_ms).unwrap();
        assert_eq!(newest.addresses[0].port(), 5001);
        for (secret, writer) in [([6; 32], Role::Host), (secret, Role::Guest)] {
            client
                .find(&secret, writer, |_| panic!("not this reader's record"))
                .await;
        }
    }
}
