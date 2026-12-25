//! The drives built into this PC and the room left on each, for heartbeats.
//! One total would hide that the system drive is full while another is empty.
//! A coordinator that does not know the field ignores it.
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// More drives than this are not reported.
pub const MAX_DISKS: usize = 16;
/// Smaller ones are boot and recovery parts nobody stores things on.
const SMALLEST: u64 = 4 << 30;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Disk {
    /// Where it is found, such as `C:`.
    pub name: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

impl Disk {
    fn valid(&self) -> bool {
        (1..=64).contains(&self.name.len())
            && !self.name.chars().any(char::is_control)
            && self.total_bytes > 0
            && self.free_bytes <= self.total_bytes
    }
}

/// The drives in a heartbeat, or None when the field is missing or not in
/// this shape. One invalid entry rejects the whole list.
pub fn from_value(raw: &Value) -> Option<Vec<Disk>> {
    let disks: Vec<Disk> = Deserialize::deserialize(raw).ok()?;
    (disks.len() <= MAX_DISKS && disks.iter().all(Disk::valid)).then_some(disks)
}

pub fn current() -> Vec<Disk> {
    let mut seen = std::collections::BTreeSet::new();
    let mut disks = sysinfo::Disks::new_with_refreshed_list()
        .iter()
        .filter(|disk| !disk.is_removable() && disk.total_space() >= SMALLEST)
        .map(|disk| {
            let place = disk.mount_point().to_string_lossy().into_owned();
            let name = place.strip_suffix('\\').unwrap_or(&place).to_owned();
            // One drive can be mounted in several places.
            let same = (disk.name().to_owned(), disk.total_space());
            let same = if cfg!(windows) {
                (name.clone().into(), 0)
            } else {
                same
            };
            let disk = Disk {
                name,
                total_bytes: disk.total_space(),
                free_bytes: disk.available_space(),
            };
            (same, disk)
        })
        .collect::<Vec<_>>();
    disks.sort_by(|(_, a), (_, b)| (a.name.len(), &a.name).cmp(&(b.name.len(), &b.name)));
    disks
        .into_iter()
        .filter(|(same, disk)| disk.valid() && seen.insert(same.clone()))
        .map(|(_, disk)| disk)
        .take(MAX_DISKS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_is_measured_is_accepted_and_nonsense_is_not() {
        let now = current();
        assert_eq!(from_value(&json!(now)), Some(now));
        let disk = |name: &str, total: u64, free: u64| json!([{"name": name, "total_bytes": total, "free_bytes": free}]);
        assert!(from_value(&disk("C:", 10, 4)).is_some());
        for wrong in [
            disk("", 10, 4),
            disk("C:\n", 10, 4),
            disk("C:", 0, 0),
            disk("C:", 10, 11),
            json!({}),
            json!([{"name": "C:"}]),
        ] {
            assert_eq!(from_value(&wrong), None, "{wrong}");
        }
    }
}
