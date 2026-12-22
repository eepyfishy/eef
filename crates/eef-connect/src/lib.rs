//! Carries eef's existing node connection between networks.
//!
//! The helper opens an encrypted path between two PCs that share a pair
//! secret, and passes one loopback TCP port through it. It decides nothing
//! about what a PC may do: pairing, the pinned certificate and grants stay
//! with eef and run unchanged inside the path.

pub mod check;
pub mod engine;
pub mod lookup;
pub mod protect;
pub mod record;
pub mod state;

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}
