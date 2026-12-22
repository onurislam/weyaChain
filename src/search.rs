//! The hash search of the browser miner. It knows nothing about keys, so the miner never loads
//! the wallet's code.

use crate::block::Target;
use sha2::{Digest, Sha256};

/// A block header without its nonce, the last 8 bytes (`BlockHeader::hash`).
pub const PREFIX_BYTES: usize = 161;
/// Prefix and target.
pub const INPUT_BYTES: usize = PREFIX_BYTES + 32;

pub struct Search {
    /// The hash state after the prefix, which is the same for every nonce.
    prefix: Sha256,
    target: Target,
}

impl Search {
    pub fn new(input: &[u8; INPUT_BYTES]) -> Search {
        let (prefix, target) = input.split_at(PREFIX_BYTES);
        let mut limit = [0; 32];
        limit.copy_from_slice(target);
        Search {
            prefix: Sha256::new_with_prefix(prefix),
            target: Target(limit),
        }
    }

    /// The first nonce of `start .. start + count` that solves the block.
    pub fn run(&self, start: u64, count: u32) -> Option<u64> {
        (0..u64::from(count))
            .map(|step| start.wrapping_add(step))
            .find(|nonce| {
                let hash = self.prefix.clone().chain_update(nonce.to_le_bytes());
                self.target.is_met_by(&hash.finalize().into())
            })
    }
}

#[cfg(all(target_arch = "wasm32", feature = "search-module"))]
mod exports {
    use super::{INPUT_BYTES, Search};
    use std::sync::Mutex;

    static INPUT: Mutex<[u8; INPUT_BYTES]> = Mutex::new([0; INPUT_BYTES]);
    static SEARCH: Mutex<Option<Search>> = Mutex::new(None);

    /// Where to write prefix and target before `weya_search_start`.
    #[unsafe(no_mangle)]
    extern "C" fn weya_search_input() -> *mut u8 {
        INPUT.lock().unwrap().as_mut_ptr()
    }

    #[unsafe(no_mangle)]
    extern "C" fn weya_search_start() {
        *SEARCH.lock().unwrap() = Some(Search::new(&INPUT.lock().unwrap()));
    }

    /// The nonce found, or `u64::MAX`.
    #[unsafe(no_mangle)]
    extern "C" fn weya_search_run(start: u64, count: u32) -> u64 {
        let search = SEARCH.lock().unwrap();
        let found = search.as_ref().and_then(|search| search.run(start, count));
        found.unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::BlockHeader;

    #[test]
    fn it_finds_the_first_nonce_that_the_node_accepts() {
        let mut header = BlockHeader {
            index: 7,
            prev_hash: [1; 32],
            merkle_root: [2; 32],
            state_root: [3; 32],
            timestamp: 1_700_000_000,
            target: Target::from_leading_zero_bits(10).unwrap(),
            nonce: 0,
        };
        let mut input = [0; INPUT_BYTES];
        let prefix = [
            &b"WEYACHAIN-BLOCK\0\x03"[..],
            &header.index.to_le_bytes(),
            &header.prev_hash,
            &header.merkle_root,
            &header.state_root,
            &header.timestamp.to_le_bytes(),
            &header.target.0,
        ]
        .concat();
        input[..PREFIX_BYTES].copy_from_slice(&prefix);
        input[PREFIX_BYTES..].copy_from_slice(&header.target.0);
        let search = Search::new(&input);
        let start = 1 << 40;
        let found = search.run(start, 100_000).unwrap();
        for nonce in start..=found {
            header.nonce = nonce;
            assert_eq!(header.meets_difficulty(), nonce == found);
        }
        assert_eq!(search.run(start, (found - start) as u32), None);
        assert_eq!(search.run(found, 1), Some(found));
        assert!(search.run(u64::MAX - 1, 5).is_none_or(|n| n != found));
    }
}
