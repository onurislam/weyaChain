//! Banned addresses. A repeated ban lasts longer, and bans survive a restart.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::path::PathBuf;

/// Seconds the first, second, third and every later ban lasts.
const BAN_SECS: [u64; 4] = [600, 3_600, 6 * 3_600, 24 * 3_600];
/// After this time without a ban, the next one counts as the first again.
const FORGET_SECS: u64 = 7 * 24 * 3_600;
const MAX_BANS: usize = 10_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Entry {
    /// An IPv4 address, or the first address of an IPv6 /64.
    address: IpAddr,
    /// Unix time in seconds.
    until: u64,
    count: u32,
}

#[derive(Default)]
pub struct Bans {
    path: Option<PathBuf>,
    entries: HashMap<IpAddr, Entry>,
}

/// What a ban of `ip` covers: one IPv6 user usually has a whole /64.
fn covered(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX))),
        v4 => v4,
    }
}

impl Bans {
    /// A missing or damaged file means no bans.
    pub fn load(path: Option<PathBuf>, now: u64) -> Bans {
        let stored: Vec<Entry> = super::load_json(path.as_deref()).unwrap_or_default();
        let longest = BAN_SECS[BAN_SECS.len() - 1];
        let entries = stored
            .into_iter()
            .filter(|entry| entry.until.saturating_add(FORGET_SECS) > now)
            .take(MAX_BANS)
            .map(|mut entry| {
                entry.address = covered(entry.address);
                // A clock that ran ahead must not ban anyone for years.
                entry.until = entry.until.min(now.saturating_add(longest));
                (entry.address, entry)
            })
            .collect();
        Bans { path, entries }
    }

    /// Bans `ip` and returns for how many seconds. A ban in force stays as it is: whatever else
    /// was on its way when it began is part of the same offence.
    pub fn ban(&mut self, ip: IpAddr, now: u64) -> u64 {
        let address = covered(ip);
        self.entries
            .retain(|_, entry| entry.until.saturating_add(FORGET_SECS) > now);
        if let Some(entry) = self.entries.get(&address).filter(|entry| entry.until > now) {
            return entry.until - now;
        }
        let before = self.entries.get(&address).map_or(0, |entry| entry.count);
        if before == 0 && self.entries.len() >= MAX_BANS {
            let first_to_end = self.entries.values().min_by_key(|entry| entry.until);
            if let Some(address) = first_to_end.map(|entry| entry.address) {
                self.entries.remove(&address);
            }
        }
        let secs = BAN_SECS[(before as usize).min(BAN_SECS.len() - 1)];
        let entry = Entry {
            address,
            until: now.saturating_add(secs),
            count: before.saturating_add(1),
        };
        self.entries.insert(address, entry);
        let list: Vec<&Entry> = self.entries.values().collect();
        super::save_json(self.path.as_deref(), &list);
        secs
    }

    pub fn is_banned(&self, ip: IpAddr, now: u64) -> bool {
        self.entries
            .get(&covered(ip))
            .is_some_and(|entry| entry.until > now)
    }

    /// The bans in force, for the operator.
    pub fn list(&self, now: u64) -> serde_json::Value {
        let mut list: Vec<&Entry> = self.entries.values().filter(|e| e.until > now).collect();
        list.sort_by_key(|entry| (entry.until, entry.address));
        serde_json::json!(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::p2p::tests::temp_file;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn repeated_bans_grow_and_are_forgotten_after_a_quiet_week() {
        let mut bans = Bans::default();
        let mut now = 1_000_000;
        for expected in [600, 3_600, 21_600, 86_400, 86_400] {
            assert_eq!(bans.ban(ip("192.0.2.1"), now), expected);
            assert!(bans.is_banned(ip("192.0.2.1"), now + expected - 1));
            assert_eq!(
                bans.ban(ip("192.0.2.1"), now + 1),
                expected - 1,
                "the same offence"
            );
            now += expected;
            assert!(!bans.is_banned(ip("192.0.2.1"), now));
        }
        assert_eq!(bans.ban(ip("192.0.2.1"), now + FORGET_SECS), 600);
        assert!(!bans.is_banned(ip("192.0.2.2"), now));
    }

    #[test]
    fn an_ipv6_ban_covers_the_network_and_mapped_addresses_are_ipv4() {
        let mut bans = Bans::default();
        bans.ban(ip("2001:db8:1:2::5"), 100);
        assert!(bans.is_banned(ip("2001:db8:1:2:ffff::9"), 200));
        assert!(!bans.is_banned(ip("2001:db8:1:3::5"), 200));
        bans.ban(ip("::ffff:192.0.2.7"), 100);
        assert!(bans.is_banned(ip("192.0.2.7"), 200));
        assert!(!bans.is_banned(ip("::ffff:192.0.2.8"), 200));
    }

    #[test]
    fn bans_survive_a_restart_and_a_damaged_file_does_not_stop_the_node() {
        let path = temp_file("bans.json");
        let mut bans = Bans::load(Some(path.clone()), 1_000);
        bans.ban(ip("192.0.2.1"), 1_000);
        let mut bans = Bans::load(Some(path.clone()), 1_100);
        assert!(bans.is_banned(ip("192.0.2.1"), 1_100));
        assert_eq!(bans.ban(ip("192.0.2.1"), 1_700), 3_600);
        assert_eq!(bans.list(1_700)[0]["count"], 2);
        assert!(
            Bans::load(Some(path.clone()), 10_000_000)
                .entries
                .is_empty()
        );
        std::fs::write(&path, "[{\"address\":").unwrap();
        assert!(Bans::load(Some(path), 1_100).entries.is_empty());
    }

    #[test]
    fn a_full_list_drops_the_ban_that_ends_first() {
        let mut bans = Bans::default();
        let numbered = |n: u32| IpAddr::V4(std::net::Ipv4Addr::from_bits(n));
        for n in 0..=MAX_BANS as u32 {
            bans.ban(numbered(n), 1_000 + u64::from(n) / 100);
        }
        assert_eq!(bans.entries.len(), MAX_BANS);
        assert!(bans.is_banned(numbered(MAX_BANS as u32), 1_200));
    }
}
