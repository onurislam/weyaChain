//! Who got coins in the last 24 hours, and whether there are more for them. Payouts are kept in
//! a file. The networks they went to are not: an IP address is nobody's business tomorrow.

use crate::{sync_parent_directory, temporary_path};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

type R<T> = Result<T, Box<dyn std::error::Error>>;

/// All limits count over this many seconds.
pub const DAY: u64 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Payouts to one network, see [`network_of`].
    pub per_network: usize,
    /// Payouts to everybody together.
    pub per_day: usize,
}

/// One line of the file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Payout {
    pub time: u64,
    pub address: String,
    pub amount: u64,
    pub hash: String,
}

/// Why there are no coins right now, and in how many seconds there may be some.
#[derive(Debug, PartialEq)]
pub struct Refusal {
    pub reason: &'static str,
    pub retry_after: u64,
}

pub struct Ledger {
    path: PathBuf,
    limits: Limits,
    /// Oldest first, like everything here.
    payouts: Vec<Payout>,
    /// Time, network and transaction of the payouts since the start of the program.
    networks: Vec<(u64, IpAddr, String)>,
}

/// The network that a limit counts for. A provider hands out IPv6 addresses by the billion, so
/// one that differs only after the first 48 bits is not another person.
pub fn network_of(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let mut segments = v6.segments();
            segments[3..].fill(0);
            IpAddr::from(segments)
        }
        v4 => v4,
    }
}

fn is_recent(time: u64, now: u64) -> bool {
    now.saturating_sub(time) < DAY
}

/// Seconds until fewer than `limit` of these `times` are recent; `None` if that is so already.
fn wait_for_room(times: &[u64], limit: usize, now: u64) -> Option<u64> {
    let over = times.len().checked_sub(limit)?;
    // With a limit of zero there never is room.
    let leaves = times.get(over).copied().unwrap_or(now);
    Some((leaves + DAY).saturating_sub(now).clamp(1, DAY))
}

impl Ledger {
    pub fn open(path: &Path, limits: Limits, now: u64) -> R<Ledger> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(format!("{}: {error}", path.display()).into()),
        };
        let mut ledger = Ledger {
            path: path.to_owned(),
            limits,
            payouts: String::from_utf8_lossy(&bytes)
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect(),
            networks: Vec::new(),
        };
        ledger.drop_old(now);
        ledger.save()?;
        Ok(ledger)
    }

    fn drop_old(&mut self, now: u64) {
        self.payouts.retain(|payout| is_recent(payout.time, now));
        self.networks.retain(|(time, ..)| is_recent(*time, now));
    }

    /// Replaces the file as a whole: it holds one day, and a crash leaves the old or the new one.
    fn save(&self) -> R<()> {
        let mut text = String::new();
        for payout in &self.payouts {
            text.push_str(&serde_json::to_string(payout)?);
            text.push('\n');
        }
        let temp_path = temporary_path(&self.path);
        let mut file = File::create(&temp_path)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp_path, &self.path)?;
        sync_parent_directory(&self.path)?;
        Ok(())
    }

    /// What this address got in the last 24 hours.
    pub fn previous(&self, address: &str, now: u64) -> Option<&Payout> {
        self.payouts
            .iter()
            .find(|payout| payout.address == address && is_recent(payout.time, now))
    }

    pub fn check(&mut self, address: &str, network: IpAddr, now: u64) -> Result<(), Refusal> {
        self.drop_old(now);
        let refuse = |reason, times: &[u64], limit| match wait_for_room(times, limit, now) {
            Some(retry_after) => Err(Refusal {
                reason,
                retry_after,
            }),
            None => Ok(()),
        };
        let all: Vec<u64> = self.payouts.iter().map(|payout| payout.time).collect();
        let own: Vec<u64> = self
            .payouts
            .iter()
            .filter(|payout| payout.address == address)
            .map(|payout| payout.time)
            .collect();
        let near: Vec<u64> = self
            .networks
            .iter()
            .filter(|(_, other, _)| *other == network)
            .map(|(time, ..)| *time)
            .collect();
        refuse("This address already got test coins.", &own, 1)?;
        refuse(
            "Too many wallets got test coins through your internet connection.",
            &near,
            self.limits.per_network,
        )?;
        refuse(
            "The faucet has given away all coins of today.",
            &all,
            self.limits.per_day,
        )
    }

    /// Seconds until the total of the day has room again; `None` if it has.
    pub fn exhausted(&self, now: u64) -> Option<u64> {
        let recent = self.payouts.iter().map(|payout| payout.time);
        let times: Vec<u64> = recent.filter(|time| is_recent(*time, now)).collect();
        wait_for_room(&times, self.limits.per_day, now)
    }

    /// The payout is on the disk when this returns without an error, and nowhere otherwise.
    pub fn record(&mut self, payout: Payout, network: IpAddr) -> R<()> {
        let (time, hash) = (payout.time, payout.hash.clone());
        self.payouts.push(payout);
        if let Err(error) = self.save() {
            self.payouts.pop();
            return Err(error);
        }
        self.networks.push((time, network, hash));
        Ok(())
    }

    /// Takes back a payout that did not happen.
    pub fn forget(&mut self, hash: &str) -> R<()> {
        self.payouts.retain(|payout| payout.hash != hash);
        self.networks.retain(|(.., other)| other != hash);
        self.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        per_network: 3,
        per_day: 5,
    };
    const START: u64 = 1_800_000_000;

    fn file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("weya-ledger-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir.join("payouts.jsonl")
    }

    fn ip(text: &str) -> IpAddr {
        network_of(text.parse().unwrap())
    }

    fn payout(number: u64, time: u64) -> Payout {
        Payout {
            time,
            address: format!("{number:064x}"),
            amount: 10,
            hash: format!("{:064x}", number + 1000),
        }
    }

    /// Asks for coins and takes them if there are some.
    fn ask(ledger: &mut Ledger, number: u64, from: &str, now: u64) -> Result<(), u64> {
        let wanted = payout(number, now);
        ledger
            .check(&wanted.address, ip(from), now)
            .map_err(|refusal| refusal.retry_after)?;
        ledger.record(wanted, ip(from)).unwrap();
        Ok(())
    }

    #[test]
    fn an_address_gets_coins_once_a_day() {
        let mut ledger = Ledger::open(&file("address"), LIMITS, START).unwrap();
        assert_eq!(ask(&mut ledger, 1, "10.0.0.1", START), Ok(()));
        assert_eq!(ask(&mut ledger, 1, "10.0.0.2", START + 100), Err(DAY - 100));
        assert_eq!(ask(&mut ledger, 1, "10.0.0.2", START + DAY - 1), Err(1));
        assert!(ledger.previous(&payout(1, 0).address, START + 1).is_some());
        assert!(
            ledger
                .previous(&payout(1, 0).address, START + DAY)
                .is_none()
        );
        assert_eq!(ask(&mut ledger, 1, "10.0.0.2", START + DAY), Ok(()));
    }

    #[test]
    fn a_network_gets_three_payouts_until_the_oldest_is_a_day_old() {
        let mut ledger = Ledger::open(&file("network"), LIMITS, START).unwrap();
        for number in 0..3 {
            let now = START + number * 10;
            assert_eq!(ask(&mut ledger, number, "10.0.0.1", now), Ok(()));
        }
        assert_eq!(ask(&mut ledger, 3, "10.0.0.1", START + 30), Err(DAY - 30));
        assert_eq!(ask(&mut ledger, 3, "10.0.0.2", START + 30), Ok(()));
        assert_eq!(ask(&mut ledger, 4, "10.0.0.1", START + DAY), Ok(()));
    }

    #[test]
    fn all_together_get_no_more_than_the_total_of_a_day() {
        let mut ledger = Ledger::open(&file("total"), LIMITS, START).unwrap();
        for number in 0..5 {
            assert_eq!(ledger.exhausted(START), None);
            let from = format!("10.0.0.{number}");
            assert_eq!(ask(&mut ledger, number, &from, START), Ok(()));
        }
        assert_eq!(ledger.exhausted(START + 60), Some(DAY - 60));
        assert_eq!(ask(&mut ledger, 5, "10.0.0.9", START + 60), Err(DAY - 60));
        assert_eq!(ask(&mut ledger, 5, "10.0.0.9", START + DAY), Ok(()));
    }

    #[test]
    fn a_forgotten_payout_counts_nowhere() {
        let path = file("forget");
        let limits = Limits {
            per_network: 1,
            per_day: 1,
        };
        let mut ledger = Ledger::open(&path, limits, START).unwrap();
        assert_eq!(ask(&mut ledger, 1, "10.0.0.1", START), Ok(()));
        ledger.forget(&payout(1, 0).hash).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "");
        assert_eq!(ask(&mut ledger, 1, "10.0.0.1", START), Ok(()));
    }

    #[test]
    fn a_restart_keeps_the_payouts_and_forgets_the_networks() {
        let path = file("restart");
        let mut ledger = Ledger::open(&path, LIMITS, START).unwrap();
        for number in 0..3 {
            assert_eq!(ask(&mut ledger, number, "203.0.113.77", START), Ok(()));
        }
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 3);
        assert!(!text.contains("203.0.113"), "{text}");
        let mut ledger = Ledger::open(&path, LIMITS, START + 5).unwrap();
        assert_eq!(ask(&mut ledger, 2, "10.0.0.1", START + 5), Err(DAY - 5));
        assert_eq!(ask(&mut ledger, 3, "203.0.113.77", START + 5), Ok(()));
        assert_eq!(ask(&mut ledger, 4, "203.0.113.77", START + 5), Ok(()));
        assert_eq!(ask(&mut ledger, 5, "10.0.0.1", START + 5), Err(DAY - 5));
        Ledger::open(&path, LIMITS, START + DAY).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 2, "old payouts leave the file");
    }

    #[test]
    fn a_half_written_line_costs_nothing_but_itself() {
        let path = file("half");
        let whole = serde_json::to_string(&payout(1, START)).unwrap();
        fs::write(&path, format!("{whole}\n{}", &whole[..40])).unwrap();
        let mut ledger = Ledger::open(&path, LIMITS, START).unwrap();
        assert_eq!(ask(&mut ledger, 1, "10.0.0.1", START), Err(DAY));
        assert_eq!(ask(&mut ledger, 2, "10.0.0.1", START), Ok(()));
        let again = Ledger::open(&path, LIMITS, START).unwrap();
        assert_eq!(again.payouts, [payout(1, START), payout(2, START)]);
    }

    #[test]
    fn neighbours_in_one_ipv6_network_count_together() {
        assert_eq!(ip("2001:db8:1:2::3"), ip("2001:db8:1:ffff::1"));
        assert_ne!(ip("2001:db8:1::1"), ip("2001:db8:2::1"));
        assert_eq!(ip("::ffff:10.0.0.1"), ip("10.0.0.1"));
        assert_ne!(ip("10.0.0.1"), ip("10.0.0.2"));
    }
}
