//! Addresses of other nodes, with what is known about them.

use super::valid_addr_text;
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const MAX_ADDRESSES: usize = 1000;
/// An address that never worked is dropped after this many failures.
const MAX_FAILURES: u32 = 10;
/// An address that worked is dropped when it has only failed for this long.
const MAX_SILENCE_SECS: u64 = 30 * 24 * 3_600;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Entry {
    addr: String,
    /// Unix time in seconds, like `worked`.
    added: u64,
    /// When it last led to a node of this network.
    worked: Option<u64>,
    /// Failures since then, and when the first of them was.
    failures: u32,
    #[serde(default)]
    failing_since: Option<u64>,
    /// Whether it worked in this run and has not failed since.
    #[serde(skip)]
    working: bool,
}

#[derive(Default)]
pub struct AddrBook {
    path: Option<PathBuf>,
    entries: Vec<Entry>,
    changed: bool,
}

impl AddrBook {
    /// A missing or damaged file means an empty book. Before package C it was a list of texts.
    pub fn load(path: Option<PathBuf>) -> AddrBook {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Stored {
            Entry(Entry),
            Text(String),
        }
        let stored: Vec<Stored> = super::load_json(path.as_deref()).unwrap_or_default();
        let mut entries: Vec<Entry> = Vec::new();
        for item in stored {
            let entry = match item {
                Stored::Entry(entry) => entry,
                Stored::Text(addr) => Entry {
                    addr,
                    added: 0,
                    worked: None,
                    failures: 0,
                    failing_since: None,
                    working: false,
                },
            };
            let known = entries.iter().any(|other| other.addr == entry.addr);
            if valid_addr_text(&entry.addr) && !known && entries.len() < MAX_ADDRESSES {
                entries.push(entry);
            }
        }
        AddrBook {
            path,
            entries,
            changed: false,
        }
    }

    /// Writes the file if anything changed since the last call.
    pub fn save(&mut self) {
        if std::mem::take(&mut self.changed) {
            super::save_json(self.path.as_deref(), &self.entries);
        }
    }

    /// Adds an address. In a full book it replaces the oldest one that never worked; if all have
    /// worked, it is ignored.
    pub fn add(&mut self, addr: &str, now: u64) {
        if !valid_addr_text(addr) || self.entries.iter().any(|entry| entry.addr == addr) {
            return;
        }
        if self.entries.len() >= MAX_ADDRESSES {
            let unproven = self.entries.iter().enumerate();
            let oldest = unproven
                .filter(|(_, entry)| entry.worked.is_none())
                .min_by_key(|(_, entry)| entry.added);
            let Some((position, _)) = oldest else {
                return;
            };
            self.entries.remove(position);
        }
        self.entries.push(Entry {
            addr: addr.to_owned(),
            added: now,
            worked: None,
            failures: 0,
            failing_since: None,
            working: false,
        });
        self.changed = true;
    }

    /// Notes that the address led to a node of this network.
    pub fn worked(&mut self, addr: &str, now: u64) {
        self.add(addr, now);
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.addr == addr) {
            entry.worked = Some(now);
            entry.failures = 0;
            entry.failing_since = None;
            entry.working = true;
            self.changed = true;
        }
    }

    pub fn failed(&mut self, addr: &str, now: u64) {
        let Some(position) = self.entries.iter().position(|entry| entry.addr == addr) else {
            return;
        };
        let entry = &mut self.entries[position];
        entry.failures = entry.failures.saturating_add(1);
        entry.working = false;
        // Not since it last worked: that is when a connection began, which may have lasted months.
        let since = *entry.failing_since.get_or_insert(now);
        let hopeless = match entry.worked {
            Some(_) => now.saturating_sub(since) > MAX_SILENCE_SECS,
            None => entry.failures >= MAX_FAILURES,
        };
        if hopeless {
            self.entries.remove(position);
        }
        self.changed = true;
    }

    pub fn remove(&mut self, addr: &str) {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.addr != addr);
        self.changed |= self.entries.len() != before;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// How many addresses worked when they were last tried in this run.
    pub fn working(&self) -> usize {
        self.entries.iter().filter(|entry| entry.working).count()
    }

    /// Up to `count` addresses in random order, those that worked first.
    pub fn sample(&self, count: usize) -> Vec<String> {
        let (mut worked, mut others): (Vec<&Entry>, Vec<&Entry>) = self
            .entries
            .iter()
            .partition(|entry| entry.worked.is_some());
        let mut rng = rand::thread_rng();
        worked.shuffle(&mut rng);
        others.shuffle(&mut rng);
        let chosen = worked.into_iter().chain(others).take(count);
        chosen.map(|entry| entry.addr.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::p2p::tests::temp_file;

    fn addrs(book: &AddrBook) -> Vec<&str> {
        book.entries.iter().map(|e| e.addr.as_str()).collect()
    }

    #[test]
    fn addresses_leave_the_book_when_they_stop_working() {
        let mut book = AddrBook::default();
        book.add("never:1", 100);
        book.worked("once:1", 100);
        for _ in 0..MAX_FAILURES - 1 {
            book.failed("never:1", 200);
            book.failed("once:1", 200);
        }
        assert_eq!((book.len(), book.working()), (2, 0));
        book.failed("never:1", 200);
        book.failed("once:1", 200);
        assert_eq!(addrs(&book), ["once:1"]);
        book.failed("once:1", 200 + MAX_SILENCE_SECS);
        assert_eq!(book.len(), 1);
        book.failed("once:1", 201 + MAX_SILENCE_SECS);
        assert_eq!(book.len(), 0);
        // one failure after a connection of months
        book.worked("long:1", 1_000);
        book.failed("long:1", 1_000 + 3 * MAX_SILENCE_SECS);
        assert_eq!(book.len(), 1);
    }

    #[test]
    fn a_full_book_replaces_the_oldest_address_that_never_worked() {
        let mut book = AddrBook::default();
        for n in 0..MAX_ADDRESSES as u64 {
            book.add(&format!("host{n}:1"), 100 + n);
        }
        book.worked("host0:1", 5_000);
        book.add("new:1", 5_000);
        assert_eq!(book.len(), MAX_ADDRESSES);
        assert!(addrs(&book).contains(&"new:1") && addrs(&book).contains(&"host0:1"));
        assert!(!addrs(&book).contains(&"host1:1"));
        for addr in addrs(&book)
            .iter()
            .map(|a| a.to_string())
            .collect::<Vec<_>>()
        {
            book.worked(&addr, 6_000);
        }
        book.add("late:1", 7_000);
        assert!(!addrs(&book).contains(&"late:1"));
    }

    #[test]
    fn answers_are_random_and_prefer_addresses_that_worked() {
        let mut book = AddrBook::default();
        for n in 0..200 {
            book.add(&format!("host{n}:1"), 100);
        }
        for n in 0..10 {
            book.worked(&format!("host{n}:1"), 200);
        }
        let (first, second) = (book.sample(50), book.sample(50));
        assert_eq!(first.len(), 50);
        assert_ne!(first, second);
        for n in 0..10 {
            assert!(first[..10].contains(&format!("host{n}:1")));
        }
    }

    #[test]
    fn the_book_survives_a_restart_and_reads_the_old_form() {
        let path = temp_file("peers.json");
        std::fs::write(&path, r#"["old:1","bad address","old:1","[::1]:2"]"#).unwrap();
        let mut book = AddrBook::load(Some(path.clone()));
        assert_eq!(addrs(&book), ["old:1", "[::1]:2"]);
        book.worked("old:1", 500);
        book.save();
        let again = AddrBook::load(Some(path.clone()));
        assert_eq!(again.entries[0].worked, Some(500));
        assert_eq!(
            (again.len(), again.working()),
            (2, 0),
            "nothing is proven in this run"
        );
        assert_eq!(book.working(), 1);
        std::fs::write(&path, "{").unwrap();
        assert_eq!(AddrBook::load(Some(path)).len(), 0);
    }
}
