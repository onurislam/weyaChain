//! A snapshot of chain and pool for answers that take long to compute. The node lock is held only
//! to take the snapshot, and the results are shared until the chain or the pool changes.

use crate::{NodeState, pool};
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use weyachain::{Chain, Transaction};

/// Tip hash, pool size and newest pool entry. Every change of the pool alters one of them:
/// accepted transactions go to the end, and others only leave the pool with a new tip.
type Key = ([u8; 32], usize, Option<[u8; 32]>);

pub struct View {
    key: Key,
    pub chain: Chain,
    pool: Vec<Transaction>,
    selected: OnceLock<Vec<Transaction>>,
    hashes: OnceLock<HashSet<[u8; 32]>>,
    json: OnceLock<Vec<u8>>,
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
            hashes: OnceLock::new(),
            json: OnceLock::new(),
        });
        state.view = Some(Arc::clone(&view));
        view
    }

    /// The transactions for the next block.
    pub fn selected(&self) -> &[Transaction] {
        self.selected
            .get_or_init(|| pool::valid_pool_prefix(&self.chain, &self.pool))
    }

    pub fn is_pending(&self, hash: &[u8; 32]) -> bool {
        self.hashes
            .get_or_init(|| self.pool.iter().map(Transaction::hash).collect())
            .contains(hash)
    }

    /// The whole pool as JSON.
    pub fn json(&self) -> &[u8] {
        self.json
            .get_or_init(|| serde_json::to_vec(&self.pool).unwrap_or_default())
    }
}
