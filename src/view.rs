//! A snapshot of chain and pool for answers that take long to compute. The node lock is held only
//! to take the snapshot, and the results are shared until the chain or the pool changes.

use crate::{NodeState, pool};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use weyachain::{Chain, Transaction};

/// Tip hash, pool size and newest pool entry. Every change of the pool alters one of them:
/// accepted transactions go to the end, and others only leave the pool with a new tip.
type Key = ([u8; 32], usize, Option<[u8; 32]>);

/// Transactions per page of `/pending`: about 800 KiB of JSON.
const PAGE: usize = 100;

pub struct View {
    key: Key,
    pub chain: Chain,
    pool: Vec<Transaction>,
    selected: OnceLock<Vec<Transaction>>,
    positions: OnceLock<HashMap<[u8; 32], usize>>,
}

impl View {
    /// The view of the current state, a cached one if nothing changed.
    pub fn of(state: &mut NodeState) -> Arc<View> {
        let key = (
            state.chain.tip_entry().map_or([0; 32], |entry| entry.hash),
            state.pool.len(),
            state.pool.last().map(Transaction::hash),
        );
        if let Some(view) = state.view.as_ref().filter(|view| view.key == key) {
            return Arc::clone(view);
        }
        let view = Arc::new(View {
            key,
            chain: state.chain.clone(),
            pool: state.pool.clone(),
            selected: OnceLock::new(),
            positions: OnceLock::new(),
        });
        state.view = Some(Arc::clone(&view));
        view
    }

    /// The transactions for the next block.
    pub fn selected(&self) -> &[Transaction] {
        self.selected
            .get_or_init(|| pool::valid_pool_prefix(&self.chain, &self.pool))
    }

    fn positions(&self) -> &HashMap<[u8; 32], usize> {
        self.positions.get_or_init(|| {
            let hashes = self.pool.iter().map(Transaction::hash);
            hashes.zip(0..).collect()
        })
    }

    pub fn is_pending(&self, hash: &[u8; 32]) -> bool {
        self.positions().contains_key(hash)
    }

    /// The transactions behind `after` (from the start without one), and the hash to continue
    /// with if there are more. `None` if `after` is not pending.
    pub fn page(&self, after: Option<&[u8; 32]>) -> Option<(&[Transaction], Option<[u8; 32]>)> {
        let start = match after {
            Some(hash) => self.positions().get(hash)? + 1,
            None => 0,
        };
        let end = self.pool.len().min(start + PAGE);
        let page = &self.pool[start..end];
        let more = end < self.pool.len();
        Some((page, page.last().filter(|_| more).map(Transaction::hash)))
    }
}
