//! A backup coordinator passes an eef node on to the main one, when that node
//! cannot reach the main itself (docs/BACKUP-COORDINATOR.md).
//!
//! The eef node signs in to the backup with the credential it has there and
//! asks for it. From then on the backup only carries bytes: inside them the
//! node opens its usual connection, which checks the main's pinned
//! certificate and uses the credential of the main. The backup can read
//! neither, and it connects to nothing but the main.
use crate::tls::NodeIo;
use anyhow::{Context, Result, bail};
use std::time::Duration;
use tokio::net::TcpStream;

/// How many at once. A node that stays needs one, and a check another.
pub(crate) const MAX_AT_ONCE: usize = 64;
const REACH: Duration = Duration::from_secs(3);
const CHECK: Duration = Duration::from_secs(5);

/// The main coordinator, or an error that says nothing about where it is.
pub(crate) async fn reach(address: &str) -> Result<TcpStream> {
    let stream = tokio::time::timeout(REACH, TcpStream::connect(address))
        .await
        .ok()
        .and_then(Result::ok)
        .context("this backup cannot reach the main coordinator now")?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// Carry bytes both ways until one side ends it or it is no longer allowed.
pub(crate) async fn carry(
    mut node: impl NodeIo,
    mut main: TcpStream,
    allowed: impl Fn() -> bool,
) -> Result<()> {
    let forbidden = async {
        while allowed() {
            tokio::time::sleep(CHECK).await;
        }
    };
    tokio::select! {
        // Either side may leave without a farewell; that is no fault here.
        _ = tokio::io::copy_bidirectional(&mut node, &mut main) => Ok(()),
        () = forbidden => bail!("this eef node is no longer passed on to the main coordinator"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn bytes_go_both_ways_until_it_is_forbidden() {
        let main = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = main.local_addr().unwrap().to_string();
        let (mut node, backup) = tokio::io::duplex(1024);
        let allowed = std::sync::Arc::new(AtomicBool::new(true));
        let still = allowed.clone();
        let there = reach(&address).await.unwrap();
        let carried = tokio::spawn(carry(backup, there, move || still.load(Ordering::Relaxed)));
        let (mut at_main, _) = main.accept().await.unwrap();
        node.write_all(b"hello").await.unwrap();
        let mut bytes = [0; 5];
        at_main.read_exact(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"hello");
        at_main.write_all(b"there").await.unwrap();
        node.read_exact(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"there");
        allowed.store(false, Ordering::Relaxed);
        let ended = tokio::time::timeout(CHECK * 3, carried).await.unwrap();
        assert!(ended.unwrap().is_err());
        assert_eq!(node.read(&mut bytes).await.unwrap(), 0, "it is closed");
    }

    #[tokio::test]
    async fn a_main_that_is_off_is_not_named() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = closed.local_addr().unwrap().to_string();
        drop(closed);
        let error = reach(&address).await.unwrap_err();
        assert!(!format!("{error:#}").contains(&address));
    }
}
