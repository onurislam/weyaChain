//! The headers of a chain, held in memory for its whole length.
//!
//! Headers sit in chunks that are shared between clones, so preparing a competing chain copies
//! chunk pointers and at most one unfinished chunk instead of every header.

use crate::block::{BlockHeader, Hash};
use std::sync::Arc;

const CHUNK: usize = 1024;

#[derive(Clone, Debug)]
pub struct HeaderEntry {
    pub header: BlockHeader,
    pub hash: Hash,
    /// Work of the chain from genesis up to and including this header.
    pub work: u128,
}

#[derive(Debug)]
struct Chunk {
    entries: Vec<HeaderEntry>,
    /// Positions in `entries`, ordered by hash.
    by_hash: Vec<u16>,
}

impl Chunk {
    fn new(entries: Vec<HeaderEntry>) -> Chunk {
        let mut by_hash: Vec<u16> = (0..entries.len() as u16).collect();
        by_hash.sort_unstable_by_key(|position| entries[*position as usize].hash);
        Chunk { entries, by_hash }
    }

    fn position_of(&self, hash: &Hash) -> Option<usize> {
        self.by_hash
            .binary_search_by_key(hash, |position| self.entries[*position as usize].hash)
            .ok()
            .map(|found| self.by_hash[found] as usize)
    }
}

#[derive(Clone, Debug, Default)]
pub struct HeaderChain {
    sealed: Vec<Arc<Chunk>>,
    tail: Vec<HeaderEntry>,
}

impl HeaderChain {
    pub fn push(&mut self, header: BlockHeader) {
        let before = self.last().map_or(0, |entry| entry.work);
        self.tail.push(HeaderEntry {
            hash: header.hash(),
            work: before.saturating_add(header.target.work()),
            header,
        });
        if self.tail.len() == CHUNK {
            let entries = std::mem::take(&mut self.tail);
            self.sealed.push(Arc::new(Chunk::new(entries)));
        }
    }

    pub fn get(&self, height: u64) -> Option<&HeaderEntry> {
        let height = usize::try_from(height).ok()?;
        match self.sealed.get(height / CHUNK) {
            Some(chunk) => chunk.entries.get(height % CHUNK),
            None => self.tail.get(height - self.sealed.len() * CHUNK),
        }
    }

    pub fn len(&self) -> u64 {
        (self.sealed.len() * CHUNK + self.tail.len()) as u64
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn last(&self) -> Option<&HeaderEntry> {
        self.tail
            .last()
            .or_else(|| self.sealed.last()?.entries.last())
    }

    /// Height of a header by hash, looking at the newest first.
    pub fn height_of(&self, hash: &Hash) -> Option<u64> {
        if let Some(position) = self.tail.iter().rposition(|entry| entry.hash == *hash) {
            return Some((self.sealed.len() * CHUNK + position) as u64);
        }
        self.sealed
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, chunk)| {
                let position = chunk.position_of(hash)?;
                Some((index * CHUNK + position) as u64)
            })
    }

    /// Keeps the first `len` headers.
    pub fn truncate(&mut self, len: u64) {
        if len >= self.len() {
            return;
        }
        let len = len as usize;
        let full = len / CHUNK;
        if full >= self.sealed.len() {
            self.tail.truncate(len - self.sealed.len() * CHUNK);
            return;
        }
        self.tail = self.sealed[full].entries[..len % CHUNK].to_vec();
        self.sealed.truncate(full);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Target;

    fn header(index: u64, prev_hash: Hash, salt: u64) -> BlockHeader {
        BlockHeader {
            index,
            prev_hash,
            merkle_root: [0; 32],
            state_root: [0; 32],
            timestamp: index,
            target: Target::from_leading_zero_bits((index % 4) as u32).unwrap(),
            nonce: salt,
        }
    }

    /// Appends linked headers until the chain has `len` of them.
    fn grow(chain: &mut HeaderChain, len: u64, salt: u64) {
        while chain.len() < len {
            let prev = chain.last().map_or([0; 32], |entry| entry.hash);
            chain.push(header(chain.len(), prev, salt));
        }
    }

    #[test]
    fn lookups_work_across_chunks_and_the_tail() {
        let mut chain = HeaderChain::default();
        assert!(chain.is_empty() && chain.last().is_none() && chain.get(0).is_none());
        grow(&mut chain, 2_500, 1);
        let mut work = 0u128;
        for height in 0..2_500 {
            let entry = chain.get(height).unwrap();
            work += entry.header.target.work();
            assert_eq!(entry.header.index, height);
            assert_eq!(entry.hash, entry.header.hash());
            assert_eq!(entry.work, work, "height {height}");
        }
        for height in [0, 1_023, 1_024, 2_047, 2_048, 2_499] {
            let hash = chain.get(height).unwrap().hash;
            assert_eq!(chain.height_of(&hash), Some(height));
        }
        assert_eq!(chain.height_of(&[7; 32]), None);
        assert!(chain.get(2_500).is_none());
        assert_eq!(chain.last().unwrap().header.index, 2_499);
    }

    #[test]
    fn a_branch_replaces_the_cut_headers_and_leaves_clones_alone() {
        let mut chain = HeaderChain::default();
        grow(&mut chain, 2_500, 1);
        let original = chain.clone();
        let removed = chain.get(1_600).unwrap().hash;
        chain.truncate(1_500);
        assert_eq!(chain.len(), 1_500);
        assert_eq!(chain.height_of(&removed), None);
        grow(&mut chain, 2_100, 2);
        assert_ne!(chain.get(1_600).unwrap().hash, removed);
        assert_eq!(chain.height_of(&removed), None);
        assert_eq!(
            chain.get(1_499).unwrap().hash,
            original.get(1_499).unwrap().hash
        );
        assert_eq!(original.len(), 2_500);
        assert_eq!(original.height_of(&removed), Some(1_600));
        chain.truncate(5_000);
        assert_eq!(chain.len(), 2_100, "a longer length changes nothing");
        for len in [2_048, 1_024, 1] {
            chain.truncate(len);
            assert_eq!(chain.len(), len);
            assert_eq!(chain.last().unwrap().header.index, len - 1);
        }
    }
}
