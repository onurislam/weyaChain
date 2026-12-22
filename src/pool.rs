//! Rules of the pending transaction pool, shared by the HTTP API, P2P and startup.
//!
//! A sender's transfers can only be mined in nonce order, so a transfer is worth no more to a
//! miner than the cheapest one queued before it. That minimum is its effective fee. When the
//! pool is full, the newcomer replaces the last transfer of the sender with the lowest
//! effective fee; removing a last transfer never leaves a gap in anyone's nonces.

use crate::{replace_file, sync_parent_directory, temporary_path};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use weyachain::{Address, Chain, ChainError, Transaction, TransferTx};

pub struct PoolLimits {
    pub total: usize,
    pub per_sender: usize,
}

pub const POOL_LIMITS: PoolLimits = PoolLimits {
    total: 10_000,
    per_sender: 100,
};

#[derive(Debug)]
pub enum AdmitError {
    Duplicate,
    SenderLimit,
    /// The pool is full; `min_fee` is the lowest effective fee that would have been taken.
    Full {
        min_fee: u64,
    },
    Invalid(ChainError),
}

/// Adds a transaction to the pool. Returns the one it pushed out, if any. On an error the pool
/// is unchanged.
pub fn admit(
    chain: &Chain,
    pool: &mut Vec<Transaction>,
    tx: Transaction,
    limits: &PoolLimits,
) -> Result<Option<Transaction>, AdmitError> {
    if pool.contains(&tx) {
        return Err(AdmitError::Duplicate);
    }
    validate_pending(chain, pool, &tx).map_err(AdmitError::Invalid)?;
    let Some(new) = tx.as_transfer() else {
        return Err(AdmitError::Invalid(ChainError::UnexpectedTransactionKind));
    };
    let queued = || pool.iter().filter_map(Transaction::as_transfer);
    if queued().filter(|other| other.from == new.from).count() >= limits.per_sender {
        return Err(AdmitError::SenderLimit);
    }
    if pool.len() < limits.total {
        pool.push(tx);
        return Ok(None);
    }
    let mut queues: HashMap<Address, Queue> = HashMap::new();
    for (position, other) in queued().enumerate() {
        queues.entry(other.from).or_default().add(position, other);
    }
    let own = queues.remove(&new.from).unwrap_or_default();
    // Lowest effective fee first; among equals the newest entry gives way.
    let Some(victim) = queues
        .values()
        .min_by_key(|queue| (queue.lowest_fee, Reverse(queue.last_position)))
    else {
        return Err(AdmitError::SenderLimit);
    };
    if own.lowest_fee.min(new.fee) <= victim.lowest_fee {
        return Err(AdmitError::Full {
            min_fee: victim.lowest_fee.saturating_add(1),
        });
    }
    let evicted = pool.remove(victim.last_position);
    pool.push(tx);
    Ok(Some(evicted))
}

/// The queued transfers of one sender.
struct Queue {
    /// Effective fee of the last transfer.
    lowest_fee: u64,
    last_nonce: u64,
    last_position: usize,
}

impl Default for Queue {
    fn default() -> Self {
        Queue {
            lowest_fee: u64::MAX,
            last_nonce: 0,
            last_position: 0,
        }
    }
}

impl Queue {
    fn add(&mut self, position: usize, tx: &TransferTx) {
        if tx.nonce >= self.last_nonce {
            self.last_nonce = tx.nonce;
            self.last_position = position;
        }
        self.lowest_fee = self.lowest_fee.min(tx.fee);
    }
}

/// Builds a pool from transactions that may no longer be valid, for example after a reorg.
/// They are tried in nonce order, because a later one is only valid behind its predecessors.
pub fn readmit(
    chain: &Chain,
    mut candidates: Vec<Transaction>,
    limits: &PoolLimits,
) -> Vec<Transaction> {
    candidates.sort_by_key(|tx| tx.as_transfer().map_or(0, |tx| tx.nonce));
    let mut pool = Vec::new();
    for tx in candidates {
        let _ = admit(chain, &mut pool, tx, limits);
    }
    pool
}

/// Brings the pool up to date with a new block. Drops transactions whose nonce the chain has
/// used (confirmed, or lost to another one with the same nonce) and those that their sender can
/// no longer pay, with everything queued behind them. Either would block the sender for good.
pub fn remove_used(chain: &Chain, pool: &mut Vec<Transaction>) {
    pool.retain(|tx| {
        tx.as_transfer()
            .is_some_and(|tx| tx.nonce >= chain.nonce(&tx.from))
    });
    let mut payable: HashSet<(Address, u64)> = HashSet::new();
    for (sender, queue) in by_sender(pool) {
        let mut left = chain.balance(&sender);
        for (_, tx) in queue {
            let cost = tx.amount.saturating_add(tx.fee);
            let Some(rest) = left.checked_sub(cost) else {
                break;
            };
            left = rest;
            payable.insert((sender, tx.nonce));
        }
    }
    pool.retain(|tx| {
        tx.as_transfer()
            .is_some_and(|tx| payable.contains(&(tx.from, tx.nonce)))
    });
}

/// Every sender's transfers with their pool positions, in nonce order.
fn by_sender(pool: &[Transaction]) -> HashMap<Address, Vec<(usize, &TransferTx)>> {
    let mut queues: HashMap<Address, Vec<(usize, &TransferTx)>> = HashMap::new();
    for (position, tx) in pool.iter().enumerate() {
        if let Some(tx) = tx.as_transfer() {
            queues.entry(tx.from).or_default().push((position, tx));
        }
    }
    for queue in queues.values_mut() {
        queue.sort_by_key(|(_, tx)| tx.nonce);
    }
    queues
}

pub fn load_pending_pool(
    path: &Path,
    chain: &Chain,
) -> Result<Vec<Transaction>, Box<dyn std::error::Error>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let stored: Vec<Transaction> = serde_json::from_slice(&fs::read(path)?)?;
    let count = stored.len();
    let pool = readmit(chain, stored, &POOL_LIMITS);
    if pool.len() < count {
        save_pending_pool(&pool, path)?;
    }
    Ok(pool)
}

pub fn save_pending_pool(
    pool: &[Transaction],
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp_path = temporary_path(path);
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(&serde_json::to_vec(pool)?)?;
        file.sync_all()?;
        drop(file);
        replace_file(&temp_path, path)?;
        sync_parent_directory(path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

pub fn validate_pending(
    chain: &Chain,
    pool: &[Transaction],
    tx: &Transaction,
) -> Result<(), ChainError> {
    let Some(tx) = tx.as_transfer() else {
        return Err(ChainError::UnexpectedTransactionKind);
    };
    if !tx.verify_signature() {
        return Err(ChainError::InvalidSignature);
    }
    if tx.chain_id != chain.chain_id {
        return Err(ChainError::WrongChainId);
    }
    if tx.protocol_version != chain.protocol_version {
        return Err(ChainError::UnsupportedProtocolVersion);
    }
    if tx.fee < chain.params.min_fee {
        return Err(ChainError::FeeTooLow);
    }
    if tx.amount == 0 {
        return Err(ChainError::ZeroAmount);
    }
    let sender = tx.from;
    let pending_sender: Vec<_> = pool
        .iter()
        .filter_map(Transaction::as_transfer)
        .filter(|pending| pending.from == sender)
        .collect();
    let sender_transactions: Vec<&TransferTx> = pending_sender
        .iter()
        .copied()
        .chain(std::iter::once(tx))
        .collect();
    let base_nonce = chain.nonce(&sender);
    let mut ordered = sender_transactions;
    ordered.sort_by_key(|pending| pending.nonce);
    for (offset, pending) in ordered.iter().enumerate() {
        if pending.nonce
            != base_nonce
                .checked_add(offset as u64)
                .ok_or(ChainError::ArithmeticOverflow)?
        {
            return Err(ChainError::BadNonce);
        }
    }
    // Pending spending reserves amount + fee of every queued transfer of the sender.
    let already_pending = pending_sender.iter().try_fold(0u64, |sum, pending| {
        sum.checked_add(pending.amount)
            .and_then(|value| value.checked_add(pending.fee))
            .ok_or(ChainError::ArithmeticOverflow)
    })?;
    let committed = chain.balance(&sender);
    if already_pending
        .checked_add(tx.amount)
        .and_then(|value| value.checked_add(tx.fee))
        .ok_or(ChainError::ArithmeticOverflow)?
        > committed
    {
        return Err(ChainError::InsufficientFunds);
    }
    let recipient = chain.balance(&tx.to);
    let pending_received = pool
        .iter()
        .filter_map(Transaction::as_transfer)
        .filter(|pending| pending.to == tx.to)
        .try_fold(0u64, |sum, pending| {
            sum.checked_add(pending.amount)
                .ok_or(ChainError::ArithmeticOverflow)
        })?;
    recipient
        .checked_add(pending_received)
        .and_then(|value| value.checked_add(tx.amount))
        .ok_or(ChainError::ArithmeticOverflow)?;
    Ok(())
}

/// The transfers for the next block, at most as many as fit beside the coinbase. Among the
/// transfers whose nonce is next for their sender the highest fee goes first (ties keep pool
/// order), so a sender's transfers still go out in nonce order.
pub fn valid_pool_prefix(chain: &Chain, pool: &[Transaction]) -> Vec<Transaction> {
    let limit = chain.params.max_block_transactions.saturating_sub(1) as usize;
    let mut queues = by_sender(pool);
    for (sender, queue) in &mut queues {
        queue.reverse(); // the next one is at the end
        if queue.last().map(|(_, tx)| tx.nonce) != Some(chain.nonce(sender)) {
            queue.clear();
        }
    }
    let rank = |position: usize, tx: &TransferTx| (tx.fee, Reverse(position), tx.from);
    let mut ready: BinaryHeap<_> = queues
        .values()
        .filter_map(|queue| queue.last().map(|(position, tx)| rank(*position, tx)))
        .collect();
    let mut balances: HashMap<Address, u64> = HashMap::new();
    let mut transactions = Vec::new();
    while transactions.len() < limit
        && let Some((_, _, sender)) = ready.pop()
    {
        let Some((_, tx)) = queues.get_mut(&sender).and_then(Vec::pop) else {
            continue;
        };
        let mut balance_of = |address: Address| {
            *balances
                .entry(address)
                .or_insert_with(|| chain.balance(&address))
        };
        let after = tx
            .amount
            .checked_add(tx.fee)
            .and_then(|total| balance_of(tx.from).checked_sub(total));
        let recipient = balance_of(tx.to);
        // An invalid transfer holds back only its own sender.
        let Some(after) = after.filter(|_| {
            recipient.checked_add(tx.amount).is_some()
                && tx.verify_signature()
                && tx.chain_id == chain.chain_id
                && tx.protocol_version == chain.protocol_version
                && tx.fee >= chain.params.min_fee
                && tx.amount > 0
        }) else {
            continue;
        };
        balances.insert(tx.from, after);
        *balances.entry(tx.to).or_insert(0) += tx.amount;
        transactions.push(Transaction::Transfer(tx.clone()));
        let next = queues.get(&sender).and_then(|queue| queue.last());
        if let Some((position, next)) = next
            && next.nonce == tx.nonce.saturating_add(1)
        {
            ready.push(rank(*position, next));
        }
    }
    transactions
}

#[cfg(test)]
mod tests {
    use super::*;
    use weyachain::Keypair;
    use weyachain::chain::{ChainParams, CoinMetadata, genesis_block};

    const VERSION: u32 = weyachain::PROTOCOL_VERSION;
    const THREE: PoolLimits = PoolLimits {
        total: 3,
        per_sender: 100,
    };

    fn key(seed: u8) -> Keypair {
        Keypair::from_seed([seed; 32])
    }

    /// Senders 1 to 4 own 1000 units each.
    fn chain() -> Chain {
        let coin = CoinMetadata {
            name: "Pool Test Coin".into(),
            symbol: "POOL".into(),
            decimals: 2,
        };
        let params = ChainParams {
            block_reward: 50,
            min_fee: 1,
            coinbase_maturity: 1,
            target_block_time: 30,
            retarget_interval: 0,
            max_block_transactions: 100,
            max_reorg_depth: 0,
        };
        let funds = (1..=4).map(|seed| (key(seed).address(), 1000)).collect();
        let genesis = genesis_block(0, funds, &coin, params).unwrap();
        Chain::new_with_coin("pool".into(), VERSION, genesis, coin, params).unwrap()
    }

    fn tx(seed: u8, fee: u64, nonce: u64) -> Transaction {
        Transaction::transfer("pool", VERSION, &key(seed), [9; 32], 1, fee, nonce)
    }

    fn filled(chain: &Chain, limits: &PoolLimits, txs: &[(u8, u64, u64)]) -> Vec<Transaction> {
        let mut pool = Vec::new();
        for (seed, fee, nonce) in txs {
            let evicted = admit(chain, &mut pool, tx(*seed, *fee, *nonce), limits).unwrap();
            assert!(evicted.is_none());
        }
        pool
    }

    /// Expects a refusal and checks that it left the pool alone.
    fn refused(
        chain: &Chain,
        pool: &mut Vec<Transaction>,
        tx: Transaction,
        limits: &PoolLimits,
    ) -> AdmitError {
        let before = pool.clone();
        let error = admit(chain, pool, tx, limits).unwrap_err();
        assert_eq!(*pool, before, "a refused transaction changes nothing");
        error
    }

    #[test]
    fn a_higher_fee_replaces_the_cheapest() {
        let chain = chain();
        let mut pool = filled(&chain, &THREE, &[(1, 10, 0), (2, 20, 0), (3, 30, 0)]);
        let evicted = admit(&chain, &mut pool, tx(4, 25, 0), &THREE).unwrap();
        assert_eq!(evicted, Some(tx(1, 10, 0)));
        assert_eq!(pool, vec![tx(2, 20, 0), tx(3, 30, 0), tx(4, 25, 0)]);
    }

    #[test]
    fn an_equal_fee_is_refused() {
        let chain = chain();
        let mut pool = filled(&chain, &THREE, &[(1, 10, 0), (2, 20, 0), (3, 30, 0)]);
        let error = refused(&chain, &mut pool, tx(4, 10, 0), &THREE);
        assert!(matches!(error, AdmitError::Full { min_fee: 11 }));
    }

    #[test]
    fn among_equal_fees_the_newest_gives_way() {
        let chain = chain();
        let mut pool = filled(&chain, &THREE, &[(1, 10, 0), (2, 10, 0), (3, 30, 0)]);
        let evicted = admit(&chain, &mut pool, tx(4, 25, 0), &THREE).unwrap();
        assert_eq!(evicted, Some(tx(2, 10, 0)));
    }

    #[test]
    fn only_the_last_transaction_of_a_sender_is_evicted() {
        let chain = chain();
        // the rich second transfer does not protect the cheap first one
        let mut pool = filled(&chain, &THREE, &[(1, 5, 0), (1, 50, 1), (2, 20, 0)]);
        let evicted = admit(&chain, &mut pool, tx(3, 30, 0), &THREE).unwrap();
        assert_eq!(evicted, Some(tx(1, 50, 1)));
        assert_eq!(pool, vec![tx(1, 5, 0), tx(2, 20, 0), tx(3, 30, 0)]);
        // the next one takes the cheap transfer itself
        let evicted = admit(&chain, &mut pool, tx(4, 6, 0), &THREE).unwrap();
        assert_eq!(evicted, Some(tx(1, 5, 0)));
    }

    #[test]
    fn a_cheap_predecessor_limits_the_newcomer() {
        let chain = chain();
        let mut pool = filled(&chain, &THREE, &[(1, 5, 0), (2, 20, 0), (3, 20, 0)]);
        let error = refused(&chain, &mut pool, tx(1, 100, 1), &THREE);
        assert!(matches!(error, AdmitError::Full { min_fee: 21 }));
    }

    #[test]
    fn a_sender_cannot_exceed_its_limit() {
        let chain = chain();
        let limits = PoolLimits {
            total: 10,
            per_sender: 2,
        };
        let mut pool = filled(&chain, &limits, &[(1, 5, 0), (1, 5, 1)]);
        let error = refused(&chain, &mut pool, tx(1, 50, 2), &limits);
        assert!(matches!(error, AdmitError::SenderLimit));
        admit(&chain, &mut pool, tx(2, 5, 0), &limits).unwrap();
    }

    #[test]
    fn duplicates_and_invalid_transactions_are_refused() {
        let chain = chain();
        let mut pool = filled(&chain, &THREE, &[(1, 5, 0)]);
        let error = refused(&chain, &mut pool, tx(1, 5, 0), &THREE);
        assert!(matches!(error, AdmitError::Duplicate));
        let error = refused(&chain, &mut pool, tx(1, 5, 7), &THREE);
        assert!(matches!(error, AdmitError::Invalid(ChainError::BadNonce)));
    }

    #[test]
    fn readmit_restores_nonce_order() {
        let chain = chain();
        let pool = readmit(&chain, vec![tx(1, 5, 1), tx(1, 5, 0)], &THREE);
        assert_eq!(pool, vec![tx(1, 5, 0), tx(1, 5, 1)]);
    }

    #[test]
    fn a_transfer_the_sender_can_no_longer_pay_leaves_the_pool() {
        let mut chain = chain();
        let pay = |amount, nonce| {
            Transaction::transfer("pool", VERSION, &key(1), [9; 32], amount, 50, nonce)
        };
        let mut pool = Vec::new();
        for tx in [pay(1, 0), pay(800, 1), pay(1, 2), tx(2, 5, 0)] {
            admit(&chain, &mut pool, tx, &POOL_LIMITS).unwrap();
        }
        // a different first transfer spends what the second one needs
        let block = crate::make_block(&chain, [7; 32], vec![pay(500, 0)]).unwrap();
        chain.add_block(block).unwrap();
        remove_used(&chain, &mut pool);
        assert_eq!(pool, vec![tx(2, 5, 0)], "and so does everything behind it");
        admit(&chain, &mut pool, pay(1, 1), &POOL_LIMITS).unwrap();
    }

    #[test]
    fn one_unpayable_transfer_does_not_empty_the_template() {
        let chain = chain();
        let unpayable = Transaction::transfer("pool", VERSION, &key(1), [9; 32], 5_000, 90, 0);
        let picked = valid_pool_prefix(&chain, &[unpayable, tx(2, 5, 0), tx(3, 7, 0)]);
        assert_eq!(picked, vec![tx(3, 7, 0), tx(2, 5, 0)]);
    }

    #[test]
    fn a_full_pool_is_handled_quickly() {
        let mut pool = Vec::new();
        for nonce in 0..100 {
            for seed in 1..=4 {
                pool.push(tx(seed, 1 + (seed as u64 * nonce) % 7, nonce));
            }
        }
        let chain = chain();
        // the template stops at what fits into a block (100 with the coinbase)
        assert_eq!(valid_pool_prefix(&chain, &pool).len(), 99);
        assert_eq!(readmit(&chain, pool, &POOL_LIMITS).len(), 400);
    }

    #[test]
    fn a_transaction_that_lost_its_nonce_no_longer_blocks_the_sender() {
        let mut chain = chain();
        let mut pool = filled(&chain, &THREE, &[(1, 5, 0), (2, 5, 0)]);
        // another transfer with the same nonce is mined instead
        let block = crate::make_block(&chain, [7; 32], vec![tx(1, 9, 0)]).unwrap();
        chain.add_block(block).unwrap();
        remove_used(&chain, &mut pool);
        assert_eq!(pool, vec![tx(2, 5, 0)]);
        admit(&chain, &mut pool, tx(1, 5, 1), &THREE).unwrap();
    }
}
