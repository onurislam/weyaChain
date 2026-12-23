//! A snapshot of chain and pool for answers that take long to compute. The node lock is held only
//! to take the snapshot, and the results are shared until the chain or the pool changes.

use crate::{NodeState, pool};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use weyachain::{Address, Chain, Transaction};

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

    pub fn pending(&self, hash: &[u8; 32]) -> Option<&Transaction> {
        self.positions().get(hash).map(|at| &self.pool[*at])
    }

    /// How many pending transfers an address sent, what they take from its balance, and all that
    /// it sent or receives.
    pub fn pending_of(&self, address: &Address) -> (u64, u64, Vec<&Transaction>) {
        let touches = |tx: &&Transaction| {
            tx.as_transfer()
                .is_some_and(|t| t.from == *address || t.to == *address)
        };
        let all: Vec<_> = self.pool.iter().filter(touches).collect();
        let own = all.iter().filter_map(|tx| tx.as_transfer());
        let (count, reserved) =
            own.filter(|t| t.from == *address)
                .fold((0, 0_u64), |(count, sum), t| {
                    (
                        count + 1,
                        sum.saturating_add(t.amount).saturating_add(t.fee),
                    )
                });
        (count, reserved, all)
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
