//! Limits on connections that have not signed in yet. Anyone who can reach the
//! port can open them, so they must not use up this PC's handles.
use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex};

/// Where a connection reached eef.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Entry {
    /// The node port, from this PC, the LAN or a VPN.
    Network,
    /// The connect helper's port. Its address says nothing about the sender.
    Helper,
}

const MAX_WAITING: usize = 256;
const MAX_WAITING_PER_SOURCE: usize = 16;
const MAX_WAITING_FROM_HELPER: usize = 64;

#[derive(Default)]
struct Counts {
    network: usize,
    helper: usize,
    sources: HashMap<IpAddr, usize>,
}

#[derive(Clone, Default)]
pub(super) struct Waiting(Arc<Mutex<Counts>>);

/// A place among the waiting connections, given back when dropped.
pub(super) struct Turn {
    waiting: Waiting,
    entry: Entry,
    source: Option<IpAddr>,
}

impl Waiting {
    pub(super) fn enter(&self, entry: Entry, ip: IpAddr) -> Option<Turn> {
        let mut counts = self.0.lock().expect("waiting connections");
        let source = match entry {
            Entry::Helper => {
                if counts.helper >= MAX_WAITING_FROM_HELPER {
                    return None;
                }
                counts.helper += 1;
                None
            }
            Entry::Network => {
                if counts.network >= MAX_WAITING {
                    return None;
                }
                // Programs on this PC are not limited by address: every eef
                // node on it shares the one address.
                let source = source(ip);
                if let Some(source) = source {
                    let used = counts.sources.entry(source).or_default();
                    if *used >= MAX_WAITING_PER_SOURCE {
                        return None;
                    }
                    *used += 1;
                }
                counts.network += 1;
                source
            }
        };
        drop(counts);
        Some(Turn {
            waiting: self.clone(),
            entry,
            source,
        })
    }
}

/// The address a limit applies to. One IPv6 customer usually has a whole /64.
fn source(ip: IpAddr) -> Option<IpAddr> {
    let ip = ip.to_canonical();
    if ip.is_loopback() {
        return None;
    }
    Some(match ip {
        IpAddr::V6(ip) => {
            let s = ip.segments();
            Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0).into()
        }
        v4 => v4,
    })
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut counts = self.waiting.0.lock().expect("waiting connections");
        match self.entry {
            Entry::Helper => counts.helper -= 1,
            Entry::Network => counts.network -= 1,
        }
        if let Some(source) = self.source
            && let Some(used) = counts.sources.get_mut(&source)
        {
            *used -= 1;
            if *used == 0 {
                counts.sources.remove(&source);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ip(value: &str) -> IpAddr {
        value.parse().unwrap()
    }

    #[test]
    fn one_source_cannot_take_every_place_and_places_are_given_back() {
        let waiting = Waiting::default();
        let enter = |address: &str| waiting.enter(Entry::Network, ip(address));
        let mut held = (0..MAX_WAITING_PER_SOURCE)
            .map(|_| enter("192.0.2.1").unwrap())
            .collect::<Vec<_>>();
        assert!(enter("192.0.2.1").is_none());
        assert!(enter("::ffff:192.0.2.1").is_none(), "same address, mapped");
        assert!(enter("192.0.2.2").is_some());
        held.pop();
        assert!(enter("192.0.2.1").is_some());
        drop(held);
        assert!(waiting.0.lock().unwrap().sources.is_empty());

        let _site = (0..MAX_WAITING_PER_SOURCE)
            .map(|n| enter(&format!("2001:db8:0:1::{n:x}")).unwrap())
            .collect::<Vec<_>>();
        assert!(enter("2001:db8:0:1:ffff::1").is_none());
        assert!(enter("2001:db8:0:2::1").is_some());
    }

    #[test]
    fn the_total_is_bounded_and_the_helper_has_its_own_places() {
        let waiting = Waiting::default();
        let local = ip("127.0.0.1");
        let held = (0..MAX_WAITING)
            .map(|_| waiting.enter(Entry::Network, local).unwrap())
            .collect::<Vec<_>>();
        assert!(waiting.enter(Entry::Network, local).is_none());
        let helper = (0..MAX_WAITING_FROM_HELPER)
            .map(|_| waiting.enter(Entry::Helper, local).unwrap())
            .collect::<Vec<_>>();
        assert!(waiting.enter(Entry::Helper, local).is_none());
        drop((held, helper));
        assert!(waiting.enter(Entry::Network, local).is_some());
    }
}
