//! A small private lookup network for tests. Prints its bootstrap addresses
//! as a JSON list, then runs until standard input closes.
use anyhow::Result;
use std::net::Ipv4Addr;
use tokio::io::AsyncReadExt;

#[tokio::main]
async fn main() -> Result<()> {
    let address: Ipv4Addr = std::env::args()
        .nth(1)
        .as_deref()
        .unwrap_or("127.0.0.1")
        .parse()?;
    let network = mainline::Testnet::builder(6)
        .bind_address(address)
        .build()?;
    println!("{}", serde_json::to_string(&network.bootstrap)?);
    let _ = tokio::io::stdin().read_to_end(&mut Vec::new()).await;
    Ok(())
}
