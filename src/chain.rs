use crate::block::{Block, BlockHeader, Hash, Target};
use crate::crypto::Address;
use crate::encoding::{HEADER_BYTES, encode_transactions};
use crate::headers::{HeaderChain, HeaderEntry};
use crate::state::{StateProof, StateTree, account_value, decode_value};
use crate::transaction::Transaction;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use std::sync::Arc;

pub const MAX_FUTURE_BLOCK_SECONDS: u64 = 120;

#[derive(Debug, thiserror::Error)]
pub enum ChainError {
    #[error("previous block hash does not match chain tip")]
    BadPrevHash,
    #[error("block index is invalid")]
    BadIndex,
    #[error("block difficulty is invalid for this chain")]
    BadDifficulty,
    #[error("block does not meet proof-of-work difficulty")]
    InsufficientDifficulty,
    #[error("block timestamp is not valid")]
    BadTimestamp,
    #[error("block Merkle root is invalid")]
    BadMerkleRoot,
    #[error("block state root does not match the resulting account state")]
    BadStateRoot,
    #[error("the block body needed for this operation has been pruned")]
    PrunedBlock,
    #[error("transaction signature is invalid")]
    InvalidSignature,
    #[error("transaction has insufficient funds")]
    InsufficientFunds,
    #[error("transaction fees are disabled in this protocol version")]
    FeeTooLow,
    #[error("transaction nonce is invalid")]
    BadNonce,
    #[error("integer arithmetic overflowed")]
    ArithmeticOverflow,
    #[error("transaction belongs to a different chain")]
    WrongChainId,
    #[error("transaction uses an unsupported protocol version")]
    UnsupportedProtocolVersion,
    #[error("genesis configuration is invalid")]
    InvalidGenesis,
    #[error("chain has no blocks")]
    EmptyChain,
    #[error("genesis block is invalid")]
    InvalidGenesisBlock,
    #[error("snapshot state does not match replayed blocks")]
    SnapshotStateMismatch,
    #[error("unsupported snapshot format version: {0}")]
    UnsupportedSnapshotVersion(u32),
    #[error("snapshot contains duplicate {0} entries")]
    DuplicateSnapshotEntry(&'static str),
    #[error("chain id is invalid")]
    InvalidChainId,
    #[error("protocol version is invalid")]
    InvalidProtocolVersion,
    #[error("block amount is zero")]
    ZeroAmount,
    #[error("transaction kind is not allowed in this block")]
    UnexpectedTransactionKind,
    #[error("block must start with exactly one coinbase transaction")]
    MissingCoinbase,
    #[error("coinbase does not match chain, height or block reward")]
    BadCoinbase,
    #[error("block_reward must be greater than zero")]
    InvalidBlockReward,
    #[error("coinbase_maturity must be at least 1")]
    InvalidCoinbaseMaturity,
    #[error("retarget_interval must be 0 (off) or at least 2, with a non-zero target_block_time")]
    InvalidRetargetConfig,
    #[error("block has too many transactions or bytes")]
    BlockTooLarge,
    #[error(
        "max_block_transactions must be at least 1 and max_block_bytes between 8 KiB and 3 MiB"
    )]
    InvalidBlockLimit,
    #[error("block conflicts with a checkpoint")]
    CheckpointMismatch,
    #[error("failed to read genesis or chain snapshot: {0}")]
    InvalidGenesisConfig(String),
}

/// Account changes collected on top of a state tree. Reads fall through to the tree, so the
/// cost depends on the accounts a block touches and not on how many exist.
struct Changes<'a> {
    base: &'a StateTree,
    /// address → (balance, nonce)
    accounts: HashMap<Address, (u64, u64)>,
}

impl<'a> Changes<'a> {
    fn new(base: &'a StateTree) -> Self {
        Changes {
            base,
            accounts: HashMap::new(),
        }
    }

    fn account(&mut self, address: Address) -> &mut (u64, u64) {
        let base = self.base;
        self.accounts
            .entry(address)
            .or_insert_with(|| base.get(&address).map_or((0, 0), |v| decode_value(&v)))
    }

    fn credit(&mut self, address: Address, amount: u64) -> Result<(), ChainError> {
        let (balance, _) = self.account(address);
        *balance = balance
            .checked_add(amount)
            .ok_or(ChainError::ArithmeticOverflow)?;
        Ok(())
    }

    fn debit(&mut self, address: Address, amount: u64) -> Result<(), ChainError> {
        let (balance, _) = self.account(address);
        *balance = balance
            .checked_sub(amount)
            .ok_or(ChainError::InsufficientFunds)?;
        Ok(())
    }

    /// The tree with the changes applied.
    fn into_state(self) -> StateTree {
        let mut state = self.base.clone();
        for (address, (balance, nonce)) in self.accounts {
            state.set(address, account_value(balance, nonce));
        }
        state
    }
}

#[derive(Clone, Debug)]
pub struct Chain {
    pub chain_id: String,
    pub protocol_version: u32,
    pub headers: HeaderChain,
    /// Transactions by height: genesis and the newest blocks. Older ones leave memory once
    /// they are stored (`release_saved_bodies`), so an absent body is not an empty block.
    pub bodies: BTreeMap<u64, Arc<Vec<Transaction>>>,
    /// Every balance and nonce; its root is `tip().header.state_root`.
    pub state: StateTree,
    pub coin: CoinMetadata,
    pub params: ChainParams,
    /// Trusted (height, hash) pins. Not part of the genesis commitment: a release may add
    /// newer ones. Blocks that contradict a pin are rejected.
    pub checkpoints: Vec<Checkpoint>,
    /// Blocks from height 1 up to this height (exclusive) are kept as headers only (their transactions were pruned
    /// from storage). 0 for a chain that holds every block body.
    pub pruned_below: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub height: u64,
    #[serde(with = "hash_hex")]
    pub hash: Hash,
}

mod hash_hex {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let text = String::deserialize(d)?;
        let bytes = hex::decode(&text).map_err(serde::de::Error::custom)?;
        bytes
            .try_into()
            .map_err(|_| serde::de::Error::custom("hash must be 32 bytes (64 hex characters)"))
    }
}

/// Consensus economics fixed in the genesis configuration and bound into the genesis hash.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChainParams {
    /// Reward per block, in smallest units (placeholder until measured).
    pub block_reward: u64,
    /// Minimum fee a transfer must pay.
    pub min_fee: u64,
    /// A coinbase becomes spendable when the block `coinbase_maturity` heights later is applied (>= 1).
    pub coinbase_maturity: u64,
    /// Desired seconds per block (placeholder estimate, to be fixed by testnet measurement).
    pub target_block_time: u64,
    /// Retarget every this many blocks; 0 keeps the genesis target forever (fixed difficulty).
    pub retarget_interval: u64,
    /// Maximum transactions per block including the coinbase. Also bounds signature checks per block.
    pub max_block_transactions: u64,
    /// Maximum size of a block in the form of `encoding.rs`.
    pub max_block_bytes: u64,
    /// A competing chain that forks deeper than this many blocks is refused (0 = unlimited).
    pub max_reorg_depth: u64,
}

/// Accepted values of `max_block_bytes`. Up to the upper bound a block fits a peer message and,
/// as JSON (about twice the size), an API request, both of which are limited to 8 MiB.
const BLOCK_BYTES_RANGE: std::ops::RangeInclusive<u64> = 8 * 1024..=3 * 1024 * 1024;

impl ChainParams {
    /// How many of the newest block bodies a node needs to undo the deepest allowed reorg:
    /// the undone blocks plus the older ones whose rewards they matured. `None` when the
    /// reorg depth is unlimited, because then any body may be needed again.
    pub fn body_window(&self) -> Option<u64> {
        (self.max_reorg_depth > 0).then(|| {
            self.max_reorg_depth
                .saturating_add(self.coinbase_maturity)
                .saturating_add(10)
        })
    }

    /// The height whose timestamp decides, with the parent's, the target of block `index`.
    /// `None` if the block keeps its parent's target.
    pub fn retarget_anchor(&self, index: u64) -> Option<u64> {
        if self.retarget_interval == 0 || !index.is_multiple_of(self.retarget_interval) {
            return None;
        }
        // The genesis timestamp is a placeholder (0), so the first window starts at block 1.
        let anchor = index.checked_sub(self.retarget_interval)?.max(1);
        (index.checked_sub(1)? > anchor).then_some(anchor)
    }

    /// The target of the block after `parent`, given the timestamp of its
    /// [`retarget_anchor`](Self::retarget_anchor). The span is clamped to a factor of 4 per step,
    /// and the result is never easier than the genesis target.
    pub fn target_after(
        &self,
        parent: &BlockHeader,
        anchor_timestamp: Option<u64>,
        genesis: Target,
    ) -> Result<Target, ChainError> {
        let index = parent
            .index
            .checked_add(1)
            .ok_or(ChainError::ArithmeticOverflow)?;
        let (Some(anchor), Some(started)) = (self.retarget_anchor(index), anchor_timestamp) else {
            return Ok(parent.target);
        };
        let expected = (parent.index - anchor)
            .checked_mul(self.target_block_time)
            .ok_or(ChainError::ArithmeticOverflow)?
            .max(1);
        let actual = parent
            .timestamp
            .saturating_sub(started)
            .clamp((expected / 4).max(1), expected.saturating_mul(4));
        let scaled = parent.target.to_biguint() * actual / expected;
        Ok(Target::from_biguint(&scaled).capped_at(genesis))
    }

    fn validate(&self) -> Result<(), ChainError> {
        if self.max_block_transactions == 0 || !BLOCK_BYTES_RANGE.contains(&self.max_block_bytes) {
            return Err(ChainError::InvalidBlockLimit);
        }
        if self.retarget_interval == 1
            || (self.retarget_interval > 1 && self.target_block_time == 0)
        {
            return Err(ChainError::InvalidRetargetConfig);
        }
        if self.block_reward == 0 {
            return Err(ChainError::InvalidBlockReward);
        }
        if self.coinbase_maturity == 0 {
            return Err(ChainError::InvalidCoinbaseMaturity);
        }
        Ok(())
    }
}

impl Chain {
    pub fn new_with_coin(
        chain_id: String,
        protocol_version: u32,
        genesis: Block,
        coin: CoinMetadata,
        params: ChainParams,
    ) -> Result<Self, ChainError> {
        if chain_id.trim().is_empty() {
            return Err(ChainError::InvalidChainId);
        }
        if protocol_version == 0 {
            return Err(ChainError::InvalidProtocolVersion);
        }
        if protocol_version != crate::transaction::PROTOCOL_VERSION {
            return Err(ChainError::UnsupportedProtocolVersion);
        }
        coin.validate()?;
        params.validate()?;
        if genesis.header.prev_hash != crate::crypto::sha256(&coin_commitment(&coin, &params)) {
            return Err(ChainError::InvalidGenesisConfig("genesis mismatch".into()));
        }
        if genesis.header.index != 0
            || !genesis.header.meets_difficulty()
            || crate::block::merkle_root(&genesis.transactions) != genesis.header.merkle_root
        {
            return Err(ChainError::InvalidGenesisBlock);
        }
        let mut headers = HeaderChain::default();
        headers.push(genesis.header);
        let genesis_root = headers.last().map(|entry| entry.header.state_root);
        let mut chain = Chain {
            chain_id,
            protocol_version,
            headers,
            bodies: BTreeMap::from([(0, Arc::new(genesis.transactions))]),
            state: StateTree::new(),
            coin,
            params,
            checkpoints: Vec::new(),
            pruned_below: 0,
        };
        let mut changes = Changes::new(&chain.state);
        for tx in chain.bodies[&0].iter() {
            let Transaction::Genesis(tx) = tx else {
                return Err(ChainError::InvalidGenesisBlock);
            };
            if tx.amount == 0 {
                return Err(ChainError::InvalidGenesisBlock);
            }
            changes.credit(tx.to, tx.amount)?;
        }
        chain.state = changes.into_state();
        if Some(chain.state.root()) != genesis_root {
            return Err(ChainError::InvalidGenesisBlock);
        }
        Ok(chain)
    }

    /// Adopts headers, recent bodies and accounts loaded from trusted local storage without
    /// replaying them, after checking the accounts against the tip's `state_root`.
    /// Header 0 must be this chain's genesis block.
    pub fn restore(
        &mut self,
        headers: HeaderChain,
        bodies: BTreeMap<u64, Arc<Vec<Transaction>>>,
        state: StateTree,
        pruned_below: u64,
    ) -> Result<(), ChainError> {
        let tip = headers.last().ok_or(ChainError::EmptyChain)?;
        if state.root() != tip.header.state_root {
            return Err(ChainError::BadStateRoot);
        }
        self.headers = headers;
        self.bodies = bodies;
        self.state = state;
        self.pruned_below = pruned_below;
        Ok(())
    }

    /// Proof about an account in the tip state (see `state.rs`).
    pub fn prove_account(&self, address: &Address) -> StateProof {
        self.state.prove(address)
    }

    pub fn state_root(&self) -> Hash {
        self.state.root()
    }

    /// Header, hash and cumulative work of the newest block.
    pub fn tip_entry(&self) -> Result<&HeaderEntry, ChainError> {
        self.headers.last().ok_or(ChainError::EmptyChain)
    }

    /// The newest block with its transactions.
    pub fn tip(&self) -> Result<Block, ChainError> {
        self.block(self.height()?).ok_or(ChainError::PrunedBlock)
    }

    pub fn height(&self) -> Result<u64, ChainError> {
        self.tip_entry().map(|entry| entry.header.index)
    }

    pub fn genesis_hash(&self) -> Hash {
        self.headers.get(0).map_or([0; 32], |entry| entry.hash)
    }

    pub fn header(&self, height: u64) -> Option<&BlockHeader> {
        self.headers.get(height).map(|entry| &entry.header)
    }

    /// The transactions of a block, if they are in memory.
    pub fn body(&self, height: u64) -> Option<&Arc<Vec<Transaction>>> {
        self.bodies.get(&height)
    }

    /// A whole block, if its transactions are in memory.
    pub fn block(&self, height: u64) -> Option<Block> {
        Some(Block {
            header: self.header(height)?.clone(),
            transactions: self.body(height)?.to_vec(),
        })
    }

    pub fn bodies_in_memory(&self) -> usize {
        self.bodies.len()
    }

    /// Drops the bodies that a reorg can no longer need. Call only after they were stored.
    pub fn release_saved_bodies(&mut self) {
        let (Some(window), Ok(tip)) = (self.params.body_window(), self.height()) else {
            return;
        };
        let first_kept = (tip + 1).saturating_sub(window).max(1);
        while let Some((&height, _)) = self.bodies.range(1..first_kept).next() {
            self.bodies.remove(&height);
        }
    }

    /// Heights whose bodies a reorg may need but which are not in memory. That happens when the
    /// tip moved down: they were released while it was higher.
    pub fn missing_window_bodies(&self) -> Vec<u64> {
        let (Some(window), Ok(tip)) = (self.params.body_window(), self.height()) else {
            return Vec::new();
        };
        ((tip + 1).saturating_sub(window).max(1)..=tip)
            .filter(|height| !self.bodies.contains_key(height))
            .collect()
    }

    /// Puts the stored body of a block of this chain back into memory.
    pub fn restore_body(&mut self, height: u64, body: Vec<Transaction>) {
        self.bodies.insert(height, Arc::new(body));
    }

    /// Block locator for headers-first sync: tip, then exponentially sparser ancestors, genesis last.
    pub fn locator(&self) -> Vec<Hash> {
        let mut out = Vec::new();
        let mut height = self.headers.len() as i64 - 1;
        let mut step = 1i64;
        while height > 0 {
            out.extend(self.headers.get(height as u64).map(|entry| entry.hash));
            if out.len() >= 10 {
                step *= 2;
            }
            height -= step;
        }
        out.extend(self.headers.get(0).map(|entry| entry.hash));
        out
    }

    pub fn height_of(&self, hash: &Hash) -> Option<u64> {
        self.headers.height_of(hash)
    }

    /// Highest locator entry that is on this chain.
    pub fn find_in_locator(&self, locator: &[Hash]) -> Option<u64> {
        locator.iter().filter_map(|hash| self.height_of(hash)).max()
    }

    /// Up to `max` headers following `height`.
    pub fn headers_after(&self, height: u64, max: usize) -> Vec<BlockHeader> {
        (height.saturating_add(1)..self.headers.len())
            .take(max)
            .filter_map(|height| self.header(height).cloned())
            .collect()
    }

    /// Work of blocks 0..=height, or of the whole chain if it is shorter.
    pub fn cumulative_work_at(&self, height: u64) -> u128 {
        self.headers
            .get(height)
            .or_else(|| self.headers.last())
            .map_or(0, |entry| entry.work)
    }

    /// This chain cut back to `height` by undoing the blocks above it (newest first), without
    /// replaying from genesis: cost grows with the number of undone blocks, not the chain
    /// length. Needs the bodies of the undone blocks and of the blocks whose rewards they
    /// matured, so it fails with `PrunedBlock` if those are not in memory. Keeps checkpoints.
    pub fn rewound(&self, height: u64) -> Result<Chain, ChainError> {
        let tip = self.height()?;
        if height > tip {
            return Err(ChainError::BadIndex);
        }
        let mut changes = Changes::new(&self.state);
        for index in (height + 1..=tip).rev() {
            let body = self.body(index).ok_or(ChainError::PrunedBlock)?;
            for tx in body.iter().rev() {
                let Transaction::Transfer(tx) = tx else {
                    continue;
                };
                let total = tx
                    .amount
                    .checked_add(tx.fee)
                    .ok_or(ChainError::ArithmeticOverflow)?;
                changes.debit(tx.to, tx.amount)?;
                changes.credit(tx.from, total)?;
                let (_, nonce) = changes.account(tx.from);
                *nonce = nonce.checked_sub(1).ok_or(ChainError::ArithmeticOverflow)?;
            }
            // The reward that matured when this block was applied.
            if let Some(matured) = index
                .checked_sub(self.params.coinbase_maturity)
                .filter(|h| *h >= 1)
            {
                let body = self.body(matured).ok_or(ChainError::PrunedBlock)?;
                if let Some(Transaction::Coinbase(cb)) = body.first() {
                    changes.debit(cb.to, cb.amount)?;
                }
            }
        }
        let state = changes.into_state();
        let mut headers = self.headers.clone();
        headers.truncate(height + 1);
        let bodies = self.bodies.range(..=height);
        Ok(Chain {
            chain_id: self.chain_id.clone(),
            protocol_version: self.protocol_version,
            headers,
            bodies: bodies.map(|(h, body)| (*h, Arc::clone(body))).collect(),
            state,
            coin: self.coin.clone(),
            params: self.params,
            checkpoints: self.checkpoints.clone(),
            pruned_below: self.pruned_below,
        })
    }

    /// This chain cut back to `height`, rebuilt by replaying its blocks (keeps checkpoints).
    /// Needs every body up to `height` in memory.
    pub fn truncated(&self, height: u64) -> Result<Chain, ChainError> {
        let genesis = self.block(0).ok_or(ChainError::EmptyChain)?;
        let mut chain = Chain::new_with_coin(
            self.chain_id.clone(),
            self.protocol_version,
            genesis,
            self.coin.clone(),
            self.params,
        )?;
        for height in 1..=height.min(self.height()?) {
            chain.add_block(self.block(height).ok_or(ChainError::PrunedBlock)?)?;
        }
        chain.checkpoints = self.checkpoints.clone();
        Ok(chain)
    }

    /// Pins trusted block hashes. Fails if the existing chain contradicts one.
    pub fn set_checkpoints(&mut self, checkpoints: Vec<Checkpoint>) -> Result<(), ChainError> {
        for cp in &checkpoints {
            if let Some(entry) = self.headers.get(cp.height)
                && entry.hash != cp.hash
            {
                return Err(ChainError::CheckpointMismatch);
            }
        }
        self.checkpoints = checkpoints;
        Ok(())
    }

    /// Number of local blocks a switch to `other` would discard (distance from the local tip
    /// to the last common block).
    pub fn reorg_depth_to(&self, other: &Chain) -> u64 {
        let hash_at = |chain: &Chain, height| chain.headers.get(height).map(|entry| entry.hash);
        let shared = self.headers.len().min(other.headers.len());
        let common = (0..shared)
            .rev()
            .find(|height| hash_at(self, *height) == hash_at(other, *height));
        match common {
            Some(height) => self.headers.len() - 1 - height,
            None => self.headers.len(),
        }
    }

    /// Coinbase value paid to `addr` that has not matured yet.
    pub fn immature_balance(&self, addr: &Address) -> u64 {
        let Ok(height) = self.height() else {
            return 0;
        };
        let first = height
            .saturating_sub(self.params.coinbase_maturity.saturating_sub(1))
            .max(1);
        (first..=height)
            .filter_map(|h| self.body(h))
            .filter_map(|body| match body.first() {
                Some(Transaction::Coinbase(cb)) if cb.to == *addr => Some(cb.amount),
                _ => None,
            })
            .fold(0u64, |sum, v| sum.saturating_add(v))
    }

    pub fn balance(&self, addr: &Address) -> u64 {
        self.state.get(addr).map_or(0, |v| decode_value(&v).0)
    }

    pub fn nonce(&self, addr: &Address) -> u64 {
        self.state.get(addr).map_or(0, |v| decode_value(&v).1)
    }

    pub fn cumulative_work(&self) -> u128 {
        self.headers.last().map_or(0, |entry| entry.work)
    }

    /// Target the next block must carry. With a non-zero `retarget_interval` the target is
    /// rescaled every interval by (actual / expected) timespan.
    pub fn next_target(&self) -> Result<Target, ChainError> {
        let tip = self.tip_entry()?;
        let anchor = self
            .params
            .retarget_anchor(tip.header.index.saturating_add(1));
        let started = anchor.and_then(|height| self.header(height));
        let genesis = self.header(0).ok_or(ChainError::EmptyChain)?.target;
        self.params
            .target_after(&tip.header, started.map(|header| header.timestamp), genesis)
    }

    /// Compare chains by cumulative work, then prefer the lexicographically smaller tip hash.
    pub fn is_better_than(&self, other: &Self) -> Result<bool, ChainError> {
        let own_work = self.cumulative_work();
        let other_work = other.cumulative_work();
        if own_work != other_work {
            return Ok(own_work > other_work);
        }
        Ok(self.tip_entry()?.hash < other.tip_entry()?.hash)
    }

    pub fn validate_block(&self, block: &Block) -> Result<(), ChainError> {
        let now = crate::block::current_timestamp().map_err(|_| ChainError::BadTimestamp)?;
        self.transition(block, now).map(|_| ())
    }

    pub fn validate_block_at(&self, block: &Block, now: u64) -> Result<(), ChainError> {
        self.transition(block, now).map(|_| ())
    }

    pub fn validate_transaction(&self, transaction: &Transaction) -> Result<(), ChainError> {
        let tip = self.tip_entry()?;
        let next_index = tip
            .header
            .index
            .checked_add(1)
            .ok_or(ChainError::ArithmeticOverflow)?;
        // Probe block: a throwaway coinbase plus the transaction under test.
        let probe = vec![
            Transaction::coinbase(
                self.chain_id.clone(),
                self.protocol_version,
                next_index,
                [0; 32],
                self.params.block_reward,
            ),
            transaction.clone(),
        ];
        let block = Block {
            header: BlockHeader {
                index: next_index,
                prev_hash: tip.hash,
                merkle_root: crate::block::merkle_root(&probe),
                state_root: [0; 32],
                timestamp: tip
                    .header
                    .timestamp
                    .checked_add(1)
                    .ok_or(ChainError::ArithmeticOverflow)?,
                target: self.next_target()?,
                nonce: 0,
            },
            transactions: probe,
        };
        self.apply_body(&block, true).map(|_| ())
    }

    pub fn validate_block_pow_candidate(&self, block: &Block) -> Result<(), ChainError> {
        let tip = self.tip_entry()?;
        if block.header.index
            != tip
                .header
                .index
                .checked_add(1)
                .ok_or(ChainError::ArithmeticOverflow)?
        {
            return Err(ChainError::BadIndex);
        }
        if block.header.target != self.next_target()? {
            return Err(ChainError::BadDifficulty);
        }
        if block.header.timestamp <= tip.header.timestamp {
            return Err(ChainError::BadTimestamp);
        }
        if block.header.prev_hash != tip.hash {
            return Err(ChainError::BadPrevHash);
        }
        if crate::block::merkle_root(&block.transactions) != block.header.merkle_root {
            return Err(ChainError::BadMerkleRoot);
        }
        if !block.header.meets_difficulty() {
            return Err(ChainError::InsufficientDifficulty);
        }
        self.transition(block, u64::MAX).map(|_| ())
    }

    fn transition(&self, block: &Block, now: u64) -> Result<StateTree, ChainError> {
        let tip = self.tip_entry()?;
        if block.header.index
            != tip
                .header
                .index
                .checked_add(1)
                .ok_or(ChainError::ArithmeticOverflow)?
        {
            return Err(ChainError::BadIndex);
        }
        if block.header.target != self.next_target()? {
            return Err(ChainError::BadDifficulty);
        }
        if block.header.timestamp <= tip.header.timestamp
            || block.header.timestamp > now.saturating_add(MAX_FUTURE_BLOCK_SECONDS)
        {
            return Err(ChainError::BadTimestamp);
        }
        if block.header.prev_hash != tip.hash {
            return Err(ChainError::BadPrevHash);
        }
        if !block.header.meets_difficulty() {
            return Err(ChainError::InsufficientDifficulty);
        }
        if block.transactions.len() as u64 > self.params.max_block_transactions
            || block.encoded_len() as u64 > self.params.max_block_bytes
        {
            return Err(ChainError::BlockTooLarge);
        }
        if crate::block::merkle_root(&block.transactions) != block.header.merkle_root {
            return Err(ChainError::BadMerkleRoot);
        }
        if self
            .checkpoints
            .iter()
            .any(|cp| cp.height == block.header.index && cp.hash != block.header.hash())
        {
            return Err(ChainError::CheckpointMismatch);
        }
        let state = self.apply_body(block, true)?;
        if state.root() != block.header.state_root {
            return Err(ChainError::BadStateRoot);
        }
        Ok(state)
    }

    /// How many bytes of transfers fit into a block, beside its header and coinbase.
    pub fn room_for_transfers(&self) -> usize {
        let coinbase = Transaction::coinbase(&*self.chain_id, 0, 0, [0; 32], 0);
        let empty = HEADER_BYTES + encode_transactions(&[coinbase]).len();
        (self.params.max_block_bytes as usize).saturating_sub(empty)
    }

    /// State root a block with these transactions would commit to, applied on top of the tip.
    /// Used to build block templates from transactions whose signatures were checked when they
    /// entered the pool, so they are not checked again here. The header fields other than `index`
    /// are not looked at.
    pub fn state_root_after(&self, block: &Block) -> Result<Hash, ChainError> {
        Ok(self.apply_body(block, false)?.root())
    }

    /// Everything about a block that depends on its transactions: coinbase, signatures, nonces,
    /// funds, fees, maturing rewards. Returns the resulting state.
    fn apply_body(&self, block: &Block, check_signatures: bool) -> Result<StateTree, ChainError> {
        let mut transactions = block.transactions.iter();
        let Some(Transaction::Coinbase(coinbase)) = transactions.next() else {
            return Err(ChainError::MissingCoinbase);
        };
        if coinbase.chain_id != self.chain_id {
            return Err(ChainError::WrongChainId);
        }
        if coinbase.protocol_version != self.protocol_version {
            return Err(ChainError::UnsupportedProtocolVersion);
        }
        if coinbase.height != block.header.index {
            return Err(ChainError::BadCoinbase);
        }

        let mut changes = Changes::new(&self.state);
        // The coinbase of the block `coinbase_maturity` heights back becomes spendable now.
        if let Some(height) = block
            .header
            .index
            .checked_sub(self.params.coinbase_maturity)
            .filter(|height| *height >= 1)
        {
            let body = self.body(height).ok_or(ChainError::PrunedBlock)?;
            if let Some(Transaction::Coinbase(matured)) = body.first() {
                changes.credit(matured.to, matured.amount)?;
            }
        }
        let mut total_fees = 0u64;
        for tx in transactions {
            let Transaction::Transfer(tx) = tx else {
                return Err(ChainError::UnexpectedTransactionKind);
            };
            if tx.chain_id != self.chain_id {
                return Err(ChainError::WrongChainId);
            }
            if tx.protocol_version != self.protocol_version {
                return Err(ChainError::UnsupportedProtocolVersion);
            }
            if tx.fee < self.params.min_fee {
                return Err(ChainError::FeeTooLow);
            }
            if tx.amount == 0 {
                return Err(ChainError::ZeroAmount);
            }
            let (_, nonce) = changes.account(tx.from);
            if tx.nonce != *nonce {
                return Err(ChainError::BadNonce);
            }
            *nonce = nonce.checked_add(1).ok_or(ChainError::ArithmeticOverflow)?;
            let total = tx
                .amount
                .checked_add(tx.fee)
                .ok_or(ChainError::ArithmeticOverflow)?;
            changes.debit(tx.from, total)?;
            changes.credit(tx.to, tx.amount)?;
            total_fees = total_fees
                .checked_add(tx.fee)
                .ok_or(ChainError::ArithmeticOverflow)?;
            // By far the most expensive check, so it comes last.
            if check_signatures && !tx.verify_signature() {
                return Err(ChainError::InvalidSignature);
            }
        }
        // Reward plus all fees of the block; credited only after the maturity period.
        let expected = self
            .params
            .block_reward
            .checked_add(total_fees)
            .ok_or(ChainError::ArithmeticOverflow)?;
        if coinbase.amount != expected {
            return Err(ChainError::BadCoinbase);
        }
        Ok(changes.into_state())
    }

    pub fn add_block(&mut self, block: Block) -> Result<(), ChainError> {
        let now = crate::block::current_timestamp().map_err(|_| ChainError::BadTimestamp)?;
        self.state = self.transition(&block, now)?;
        self.bodies
            .insert(block.header.index, Arc::new(block.transactions));
        self.headers.push(block.header);
        Ok(())
    }

    pub fn to_json(&self) -> Result<String, ChainError> {
        let blocks = (0..self.headers.len())
            .map(|height| self.block(height).ok_or(ChainError::PrunedBlock))
            .collect::<Result<Vec<_>, _>>()?;
        let snapshot = ChainSnapshot {
            snapshot_version: 1,
            chain_id: &self.chain_id,
            protocol_version: self.protocol_version,
            coin: &self.coin,
            block_reward: self.params.block_reward,
            min_fee: self.params.min_fee,
            coinbase_maturity: self.params.coinbase_maturity,
            target_block_time: self.params.target_block_time,
            retarget_interval: self.params.retarget_interval,
            max_block_transactions: self.params.max_block_transactions,
            max_block_bytes: self.params.max_block_bytes,
            max_reorg_depth: self.params.max_reorg_depth,
            blocks: &blocks,
            balances: self
                .state
                .accounts()
                .iter()
                .map(|(address, value)| (*address, decode_value(value).0))
                .filter(|(_, balance)| *balance > 0)
                .collect(),
            nonces: self
                .state
                .accounts()
                .iter()
                .map(|(address, value)| (*address, decode_value(value).1))
                .filter(|(_, nonce)| *nonce > 0)
                .collect(),
        };
        serde_json::to_string_pretty(&snapshot)
            .map_err(|error| ChainError::InvalidGenesisConfig(error.to_string()))
    }

    pub fn from_json(s: &str) -> Result<Self, ChainError> {
        // Looked at first: a snapshot of another version need not have the same fields.
        #[derive(Deserialize)]
        struct Version {
            protocol_version: u32,
        }
        let version: Version = serde_json::from_str(s)
            .map_err(|error| ChainError::InvalidGenesisConfig(error.to_string()))?;
        if version.protocol_version != crate::transaction::PROTOCOL_VERSION {
            return Err(ChainError::UnsupportedProtocolVersion);
        }
        let snapshot: OwnedChainSnapshot = serde_json::from_str(s)
            .map_err(|error| ChainError::InvalidGenesisConfig(error.to_string()))?;
        if snapshot.snapshot_version != 1 {
            return Err(ChainError::UnsupportedSnapshotVersion(
                snapshot.snapshot_version,
            ));
        }
        if snapshot.blocks.is_empty() {
            return Err(ChainError::EmptyChain);
        }
        let coin = snapshot.coin;
        let mut saved_balances = HashMap::new();
        for (address, balance) in snapshot.balances {
            if saved_balances.insert(address, balance).is_some() {
                return Err(ChainError::DuplicateSnapshotEntry("balance"));
            }
        }
        let mut saved_nonces = HashMap::new();
        for (address, nonce) in snapshot.nonces {
            if saved_nonces.insert(address, nonce).is_some() {
                return Err(ChainError::DuplicateSnapshotEntry("nonce"));
            }
        }
        let mut blocks = snapshot.blocks.into_iter();
        let genesis = blocks.next().ok_or(ChainError::EmptyChain)?;
        let mut chain = Chain::new_with_coin(
            snapshot.chain_id,
            snapshot.protocol_version,
            genesis,
            coin,
            ChainParams {
                block_reward: snapshot.block_reward,
                min_fee: snapshot.min_fee,
                coinbase_maturity: snapshot.coinbase_maturity,
                target_block_time: snapshot.target_block_time,
                retarget_interval: snapshot.retarget_interval,
                max_block_transactions: snapshot.max_block_transactions,
                max_block_bytes: snapshot.max_block_bytes,
                max_reorg_depth: snapshot.max_reorg_depth,
            },
        )?;
        for block in blocks {
            chain.add_block(block)?;
        }
        let accounts = chain.state.accounts();
        let actual = |pick: fn((u64, u64)) -> u64| -> HashMap<Address, u64> {
            accounts
                .iter()
                .map(|(address, value)| (*address, pick(decode_value(value))))
                .filter(|(_, amount)| *amount > 0)
                .collect()
        };
        if actual(|a| a.0) != saved_balances || actual(|a| a.1) != saved_nonces {
            return Err(ChainError::SnapshotStateMismatch);
        }
        Ok(chain)
    }
}

#[derive(Serialize)]
struct ChainSnapshot<'a> {
    snapshot_version: u32,
    chain_id: &'a str,
    protocol_version: u32,
    coin: &'a CoinMetadata,
    block_reward: u64,
    min_fee: u64,
    coinbase_maturity: u64,
    target_block_time: u64,
    retarget_interval: u64,
    max_block_transactions: u64,
    max_block_bytes: u64,
    max_reorg_depth: u64,
    blocks: &'a [Block],
    balances: Vec<(Address, u64)>,
    nonces: Vec<(Address, u64)>,
}

#[derive(Deserialize)]
struct OwnedChainSnapshot {
    snapshot_version: u32,
    chain_id: String,
    protocol_version: u32,
    coin: CoinMetadata,
    block_reward: u64,
    min_fee: u64,
    coinbase_maturity: u64,
    target_block_time: u64,
    retarget_interval: u64,
    max_block_transactions: u64,
    max_block_bytes: u64,
    max_reorg_depth: u64,
    blocks: Vec<Block>,
    balances: Vec<(Address, u64)>,
    nonces: Vec<(Address, u64)>,
}

/// State root of the allocations in a genesis block (duplicate recipients are summed).
fn genesis_state_root(txs: &[Transaction]) -> Result<Hash, ChainError> {
    let mut balances: HashMap<Address, u64> = HashMap::new();
    for tx in txs {
        if let Transaction::Genesis(tx) = tx {
            let balance = balances.entry(tx.to).or_insert(0u64);
            *balance = balance
                .checked_add(tx.amount)
                .ok_or(ChainError::ArithmeticOverflow)?;
        }
    }
    Ok(StateTree::from_accounts(
        balances
            .iter()
            .filter_map(|(address, balance)| Some((*address, account_value(*balance, 0)?))),
    )
    .root())
}

pub fn genesis_block(
    difficulty: u32,
    allocations: Vec<(Address, u64)>,
    coin: &CoinMetadata,
    params: ChainParams,
) -> Result<Block, ChainError> {
    let target = Target::from_leading_zero_bits(difficulty).ok_or(ChainError::BadDifficulty)?;
    let txs: Vec<Transaction> = allocations
        .into_iter()
        .map(|(to, amount)| Transaction::genesis(to, amount))
        .collect();
    let header = BlockHeader {
        index: 0,
        prev_hash: crate::crypto::sha256(&coin_commitment(coin, &params)),
        merkle_root: crate::block::merkle_root(&txs),
        state_root: genesis_state_root(&txs)?,
        timestamp: 0,
        target,
        nonce: 0,
    };
    crate::block::mine_block(header, txs).map_err(|_| ChainError::BadDifficulty)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GenesisConfig {
    pub chain_id: String,
    pub protocol_version: u32,
    pub difficulty: u32,
    pub allocations: Vec<GenesisAllocation>,
    pub coin: CoinMetadata,
    pub block_reward: u64,
    pub min_fee: u64,
    pub coinbase_maturity: u64,
    pub target_block_time: u64,
    pub retarget_interval: u64,
    pub max_block_transactions: u64,
    pub max_block_bytes: u64,
    pub max_reorg_depth: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoinMetadata {
    pub name: String,
    pub symbol: String,
    pub decimals: u8,
}

fn coin_commitment(coin: &CoinMetadata, params: &ChainParams) -> Vec<u8> {
    let mut bytes = b"WEYACHAIN-GENESIS-COIN\0\x06".to_vec();
    for value in [&coin.name, &coin.symbol] {
        bytes.extend_from_slice(&(value.len() as u32).to_le_bytes());
        bytes.extend_from_slice(value.as_bytes());
    }
    bytes.push(coin.decimals);
    bytes.extend_from_slice(&params.block_reward.to_le_bytes());
    bytes.extend_from_slice(&params.min_fee.to_le_bytes());
    bytes.extend_from_slice(&params.coinbase_maturity.to_le_bytes());
    bytes.extend_from_slice(&params.target_block_time.to_le_bytes());
    bytes.extend_from_slice(&params.retarget_interval.to_le_bytes());
    bytes.extend_from_slice(&params.max_block_transactions.to_le_bytes());
    bytes.extend_from_slice(&params.max_block_bytes.to_le_bytes());
    bytes.extend_from_slice(&params.max_reorg_depth.to_le_bytes());
    bytes
}

impl CoinMetadata {
    fn validate(&self) -> Result<(), ChainError> {
        if !(1..=32).contains(&self.name.chars().count()) {
            return Err(ChainError::InvalidGenesisConfig(
                "coin.name must contain 1-32 characters".into(),
            ));
        }
        if !(2..=8).contains(&self.symbol.len())
            || !self.symbol.is_ascii()
            || !self.symbol.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err(ChainError::InvalidGenesisConfig(
                "coin.symbol must be 2-8 ASCII letters or digits".into(),
            ));
        }
        if self.decimals > 18 {
            return Err(ChainError::InvalidGenesisConfig(
                "coin.decimals must be between 0 and 18".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GenesisAllocation {
    #[serde(with = "hex_address")]
    pub address: Address,
    pub amount: u64,
}

mod hex_address {
    use crate::crypto::Address;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(address: &Address, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(address))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Address, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        let bytes = hex::decode(encoded).map_err(serde::de::Error::custom)?;
        bytes
            .try_into()
            .map_err(|_| serde::de::Error::custom("address must contain 32 bytes"))
    }
}

impl GenesisConfig {
    pub fn from_json_file(path: impl AsRef<Path>) -> Result<Self, ChainError> {
        let contents = fs::read_to_string(path.as_ref())
            .map_err(|error| ChainError::InvalidGenesisConfig(error.to_string()))?;
        serde_json::from_str(&contents)
            .map_err(|error| ChainError::InvalidGenesisConfig(error.to_string()))
    }

    pub fn build_chain(&self) -> Result<Chain, ChainError> {
        self.coin.validate()?;
        if self.chain_id.trim().is_empty() || self.protocol_version == 0 || self.difficulty > 256 {
            return Err(ChainError::InvalidGenesis);
        }
        let mut total_supply = 0u64;
        for allocation in &self.allocations {
            total_supply = total_supply
                .checked_add(allocation.amount)
                .ok_or(ChainError::ArithmeticOverflow)?;
        }
        let genesis = genesis_block(
            self.difficulty,
            self.allocations
                .iter()
                .map(|allocation| (allocation.address, allocation.amount))
                .collect(),
            &self.coin,
            self.params(),
        )?;
        Chain::new_with_coin(
            self.chain_id.clone(),
            self.protocol_version,
            genesis,
            self.coin.clone(),
            self.params(),
        )
    }

    pub fn params(&self) -> ChainParams {
        ChainParams {
            block_reward: self.block_reward,
            min_fee: self.min_fee,
            coinbase_maturity: self.coinbase_maturity,
            target_block_time: self.target_block_time,
            retarget_interval: self.retarget_interval,
            max_block_transactions: self.max_block_transactions,
            max_block_bytes: self.max_block_bytes,
            max_reorg_depth: self.max_reorg_depth,
        }
    }
}

pub type Hash32 = Hash;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{BlockHeader, mine_block};
    use crate::crypto::Keypair;

    pub(super) const TEST_REWARD: u64 = 50;
    pub(super) const TEST_PARAMS: ChainParams = ChainParams {
        block_reward: TEST_REWARD,
        min_fee: 0,
        coinbase_maturity: 1,
        target_block_time: 30,
        retarget_interval: 0,
        max_block_transactions: 100,
        max_block_bytes: 2 * 1024 * 1024,
        max_reorg_depth: 0,
    };
    const TEST_MINER: Address = [0xEE; 32];

    pub(super) fn test_coin() -> CoinMetadata {
        CoinMetadata {
            name: "Test Coin".into(),
            symbol: "TST".into(),
            decimals: 2,
        }
    }

    fn new_chain(
        chain_id: String,
        protocol_version: u32,
        genesis: Block,
    ) -> Result<Chain, ChainError> {
        Chain::new_with_coin(
            chain_id,
            protocol_version,
            genesis,
            test_coin(),
            TEST_PARAMS,
        )
    }

    fn genesis_block(
        difficulty: u32,
        allocations: Vec<(Address, u64)>,
    ) -> Result<Block, ChainError> {
        super::genesis_block(difficulty, allocations, &test_coin(), TEST_PARAMS)
    }

    fn coinbase_for(chain: &Chain, index: u64) -> Transaction {
        Transaction::coinbase(
            chain.chain_id.clone(),
            chain.protocol_version,
            index,
            TEST_MINER,
            chain.params.block_reward,
        )
    }

    /// Fills in the header's state root for blocks that are valid; invalid ones keep the zero
    /// root so tests still see the error they are about.
    fn commit_state_root(chain: &Chain, header: &mut BlockHeader, txs: &[Transaction]) {
        let probe = Block {
            header: header.clone(),
            transactions: txs.to_vec(),
        };
        if let Ok(root) = chain.state_root_after(&probe) {
            header.state_root = root;
        }
    }

    fn next_block(chain: &Chain, txs: Vec<Transaction>) -> Block {
        next_block_at(chain, txs, chain.tip().unwrap().header.timestamp + 1)
    }

    fn next_block_at(chain: &Chain, txs: Vec<Transaction>, timestamp: u64) -> Block {
        let fees: u64 = txs
            .iter()
            .filter_map(Transaction::as_transfer)
            .map(|tx| tx.fee)
            .sum();
        let index = chain.height().unwrap() + 1;
        let mut all = vec![Transaction::coinbase(
            chain.chain_id.clone(),
            chain.protocol_version,
            index,
            TEST_MINER,
            chain.params.block_reward + fees,
        )];
        all.extend(txs);
        let txs = all;
        let mut header = BlockHeader {
            index: chain.height().unwrap() + 1,
            prev_hash: chain.tip().unwrap().header.hash(),
            merkle_root: [0; 32],
            state_root: [0; 32],
            timestamp,
            target: chain.next_target().unwrap(),
            nonce: 0,
        };
        commit_state_root(chain, &mut header, &txs);
        mine_block(header, txs).unwrap()
    }

    #[test]
    fn signed_transfer_updates_balances_and_nonce() {
        let alice = Keypair::from_seed([1; 32]);
        let bob = Keypair::from_seed([2; 32]);
        let mut chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 100)]).unwrap(),
        )
        .unwrap();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            30,
            0,
            0,
        );

        chain.add_block(next_block(&chain, vec![tx])).unwrap();

        assert_eq!(chain.balance(&alice.address()), 70);
        assert_eq!(chain.balance(&bob.address()), 30);
        assert_eq!(chain.nonce(&alice.address()), 1);
    }

    #[test]
    fn invalid_signature_does_not_change_chain_state() {
        let alice = Keypair::from_seed([3; 32]);
        let bob = Keypair::from_seed([4; 32]);
        let mut chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 100)]).unwrap(),
        )
        .unwrap();
        let mut tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            30,
            0,
            0,
        );
        let Transaction::Transfer(inner) = &mut tx else {
            unreachable!()
        };
        inner.amount = 31;
        let block = next_block(&chain, vec![tx]);
        let before = chain.to_json().unwrap();

        assert!(matches!(
            chain.add_block(block),
            Err(ChainError::InvalidSignature)
        ));
        assert_eq!(chain.to_json().unwrap(), before);
    }

    #[test]
    fn block_state_transition_applies_in_nonce_order_and_is_atomic() {
        let alice = Keypair::from_seed([18; 32]);
        let bob = Keypair::from_seed([19; 32]);
        let carol = Keypair::from_seed([20; 32]);
        let mut chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 100)]).unwrap(),
        )
        .unwrap();
        let first = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            40,
            0,
            0,
        );
        let second = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            carol.address(),
            20,
            0,
            1,
        );
        let block = next_block(&chain, vec![first.clone(), second.clone()]);

        chain.add_block(block).unwrap();

        assert_eq!(chain.balance(&alice.address()), 40);
        assert_eq!(chain.balance(&bob.address()), 40);
        assert_eq!(chain.balance(&carol.address()), 20);
        assert_eq!(chain.nonce(&alice.address()), 2);

        let invalid_order = next_block(
            &chain,
            vec![
                Transaction::transfer(
                    "test-chain",
                    crate::PROTOCOL_VERSION,
                    &alice,
                    bob.address(),
                    1,
                    0,
                    3,
                ),
                Transaction::transfer(
                    "test-chain",
                    crate::PROTOCOL_VERSION,
                    &alice,
                    bob.address(),
                    1,
                    0,
                    2,
                ),
            ],
        );
        let before = chain.to_json().unwrap();
        assert!(matches!(
            chain.add_block(invalid_order),
            Err(ChainError::BadNonce)
        ));
        assert_eq!(chain.to_json().unwrap(), before);
    }

    #[test]
    fn rejects_duplicate_transaction_in_one_block() {
        let alice = Keypair::from_seed([21; 32]);
        let bob = Keypair::from_seed([22; 32]);
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 100)]).unwrap(),
        )
        .unwrap();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            10,
            0,
            0,
        );
        let duplicate = next_block(&chain, vec![tx.clone(), tx]);

        assert!(matches!(
            chain.validate_block(&duplicate),
            Err(ChainError::BadNonce)
        ));
    }

    #[test]
    fn replayed_snapshot_rejects_tampered_balances() {
        let alice = Keypair::from_seed([23; 32]);
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 42)]).unwrap(),
        )
        .unwrap();
        let mut snapshot: serde_json::Value =
            serde_json::from_str(&chain.to_json().unwrap()).unwrap();
        snapshot["balances"][0][1] = serde_json::json!(41);
        let encoded = serde_json::to_string(&snapshot).unwrap();

        assert!(matches!(
            Chain::from_json(&encoded),
            Err(ChainError::SnapshotStateMismatch)
        ));
    }

    #[test]
    fn replayed_snapshot_rejects_invalid_block_history() {
        let alice = Keypair::from_seed([24; 32]);
        let mut chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 42)]).unwrap(),
        )
        .unwrap();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            [25; 32],
            1,
            0,
            0,
        );
        chain.add_block(next_block(&chain, vec![tx])).unwrap();
        let mut snapshot: serde_json::Value =
            serde_json::from_str(&chain.to_json().unwrap()).unwrap();
        snapshot["blocks"][1]["header"]["prev_hash"] = serde_json::to_value([0u8; 32]).unwrap();
        let encoded = serde_json::to_string(&snapshot).unwrap();

        assert!(matches!(
            Chain::from_json(&encoded),
            Err(ChainError::BadPrevHash)
        ));
    }

    #[test]
    fn rejects_recipient_balance_overflow_without_mutation() {
        let alice = Keypair::from_seed([5; 32]);
        let bob = Keypair::from_seed([6; 32]);
        let mut chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(
                0,
                vec![(alice.address(), 10), (bob.address(), u64::MAX - 5)],
            )
            .unwrap(),
        )
        .unwrap();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            10,
            0,
            0,
        );
        let block = next_block(&chain, vec![tx]);
        let before = chain.to_json().unwrap();

        assert!(matches!(
            chain.add_block(block),
            Err(ChainError::ArithmeticOverflow)
        ));
        assert_eq!(chain.to_json().unwrap(), before);
    }

    #[test]
    fn rejects_wrong_difficulty() {
        let alice = Keypair::from_seed([7; 32]);
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 1)]).unwrap(),
        )
        .unwrap();
        let mut block = next_block(&chain, vec![]);
        block.header.target = Target::from_leading_zero_bits(1).unwrap();

        assert!(matches!(
            chain.validate_block(&block),
            Err(ChainError::BadDifficulty)
        ));
    }

    #[test]
    fn validates_timestamps_against_parent_and_future_tolerance() {
        let alice = Keypair::from_seed([33; 32]);
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 1)]).unwrap(),
        )
        .unwrap();
        let mut block = next_block(&chain, vec![]);
        block.header.timestamp = 0;
        assert!(matches!(
            chain.validate_block_at(&block, 121),
            Err(ChainError::BadTimestamp)
        ));
        block.header.timestamp = 122;
        assert!(matches!(
            chain.validate_block_at(&block, 1),
            Err(ChainError::BadTimestamp)
        ));
        block.header.timestamp = 121;
        assert!(chain.validate_block_at(&block, 1).is_ok());
    }

    #[test]
    fn block_hash_and_state_transition_are_deterministic() {
        let alice = Keypair::from_seed([34; 32]);
        let bob = Keypair::from_seed([35; 32]);
        let make_chain = || {
            new_chain(
                "test-chain".into(),
                crate::PROTOCOL_VERSION,
                genesis_block(0, vec![(alice.address(), 50)]).unwrap(),
            )
            .unwrap()
        };
        let mut first = make_chain();
        let mut second = make_chain();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            10,
            0,
            0,
        );
        let block_one = next_block(&first, vec![tx.clone()]);
        let block_two = next_block(&second, vec![tx]);
        assert_eq!(block_one.header.hash(), block_two.header.hash());
        first.add_block(block_one).unwrap();
        second.add_block(block_two).unwrap();
        assert_eq!(
            first.header(1).unwrap().hash(),
            second.header(1).unwrap().hash()
        );
        assert_eq!(first.state.accounts(), second.state.accounts());
    }

    #[test]
    fn serializes_and_restores_chain_state() {
        let alice = Keypair::from_seed([8; 32]);
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 42)]).unwrap(),
        )
        .unwrap();

        let restored = Chain::from_json(&chain.to_json().unwrap()).unwrap();

        assert_eq!(restored.height().unwrap(), 0);
        assert_eq!(restored.balance(&alice.address()), 42);
    }

    #[test]
    fn snapshot_round_trip_preserves_tip_hash_balance_and_nonce() {
        let alice = Keypair::from_seed([36; 32]);
        let bob = Keypair::from_seed([37; 32]);
        let mut chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 42)]).unwrap(),
        )
        .unwrap();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            17,
            0,
            0,
        );
        chain.add_block(next_block(&chain, vec![tx])).unwrap();
        let expected_hash = chain.tip().unwrap().header.hash();

        let restored = Chain::from_json(&chain.to_json().unwrap()).unwrap();

        assert_eq!(restored.tip().unwrap().header.hash(), expected_hash);
        assert_eq!(restored.balance(&alice.address()), 25);
        assert_eq!(restored.balance(&bob.address()), 17);
        assert_eq!(restored.nonce(&alice.address()), 1);
    }

    #[test]
    fn fork_choice_prefers_cumulative_work_then_smaller_tip_hash() {
        let alice = Keypair::from_seed([38; 32]);
        let genesis = genesis_block(0, vec![(alice.address(), 42)]).unwrap();
        let base = new_chain("fork-choice-test".into(), crate::PROTOCOL_VERSION, genesis).unwrap();
        let mut candidate_a = base.clone();
        let mut candidate_b = base.clone();
        let mut block_a = next_block(&candidate_a, vec![]);
        block_a.header.timestamp += 1;
        block_a.header.nonce = 0;
        while !block_a.header.meets_difficulty() {
            block_a.header.nonce += 1;
        }
        let mut block_b = next_block(&candidate_b, vec![]);
        block_b.header.timestamp += 2;
        block_b.header.nonce = 0;
        while !block_b.header.meets_difficulty() {
            block_b.header.nonce += 1;
        }
        candidate_a.add_block(block_a).unwrap();
        candidate_b.add_block(block_b).unwrap();

        assert_eq!(candidate_a.cumulative_work(), candidate_b.cumulative_work());
        assert_ne!(
            candidate_a.tip().unwrap().header.hash(),
            candidate_b.tip().unwrap().header.hash()
        );
        let (winner, loser) = if candidate_a.tip().unwrap().header.hash()
            < candidate_b.tip().unwrap().header.hash()
        {
            (&candidate_a, &candidate_b)
        } else {
            (&candidate_b, &candidate_a)
        };
        assert!(winner.is_better_than(loser).unwrap());
        assert!(!loser.is_better_than(winner).unwrap());

        let harder = new_chain(
            "fork-choice-test".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(1, vec![(alice.address(), 42)]).unwrap(),
        )
        .unwrap();
        assert!(harder.cumulative_work() > base.cumulative_work());
    }

    #[test]
    fn end_to_end_signed_transfer_is_confirmed_in_a_mined_block() {
        let alice = Keypair::from_seed([42; 32]);
        let bob = Keypair::from_seed([44; 32]);
        let mut chain = GenesisConfig::from_json_file("genesis.json")
            .unwrap()
            .build_chain()
            .unwrap();
        assert_eq!(chain.balance(&alice.address()), 1_000_000);
        let tx = Transaction::transfer(
            chain.chain_id.clone(),
            chain.protocol_version,
            &alice,
            bob.address(),
            250,
            chain.params.min_fee,
            chain.nonce(&alice.address()),
        );
        let fee = chain.params.min_fee;
        let block = next_block(&chain, vec![tx.clone()]);
        chain.add_block(block).unwrap();
        let restored = Chain::from_json(&chain.to_json().unwrap()).unwrap();

        assert_eq!(restored.height().unwrap(), 1);
        assert_eq!(restored.balance(&alice.address()), 999_750 - fee);
        assert_eq!(restored.balance(&bob.address()), 250);
        assert_eq!(restored.nonce(&alice.address()), 1);
        assert_eq!(restored.block(1).unwrap().transactions[1].hash(), tx.hash());
        assert!(matches!(
            restored.block(1).unwrap().transactions[0],
            Transaction::Coinbase(_)
        ));
        assert_eq!(restored.balance(&TEST_MINER), 0, "reward is still immature");
        assert_eq!(
            restored.immature_balance(&TEST_MINER),
            restored.params.block_reward + fee
        );
    }

    #[test]
    fn pending_transaction_validation_uses_current_chain_state() {
        let alice = Keypair::from_seed([45; 32]);
        let bob = Keypair::from_seed([46; 32]);
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 5)]).unwrap(),
        )
        .unwrap();
        let valid = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            5,
            0,
            0,
        );
        assert!(chain.validate_transaction(&valid).is_ok());
        let excessive = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            6,
            0,
            0,
        );
        assert!(matches!(
            chain.validate_transaction(&excessive),
            Err(ChainError::InsufficientFunds)
        ));
    }

    #[test]
    fn pow_candidate_validation_accepts_valid_nonce_and_rejects_bad_proof() {
        let alice = Keypair::from_seed([47; 32]);
        let chain = new_chain(
            "candidate-test".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 3)]).unwrap(),
        )
        .unwrap();
        let mut block = next_block(&chain, vec![]);
        assert!(chain.validate_block_pow_candidate(&block).is_ok());
        block.header.prev_hash = [1; 32];
        assert!(matches!(
            chain.validate_block_pow_candidate(&block),
            Err(ChainError::BadPrevHash)
        ));
    }

    #[test]
    fn snapshot_rejects_unknown_or_missing_format_version() {
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![]).unwrap(),
        )
        .unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&chain.to_json().unwrap()).unwrap();
        value["snapshot_version"] = serde_json::json!(2);
        assert!(matches!(
            Chain::from_json(&value.to_string()),
            Err(ChainError::UnsupportedSnapshotVersion(2))
        ));
        value.as_object_mut().unwrap().remove("snapshot_version");
        assert!(Chain::from_json(&value.to_string()).is_err());
    }

    #[test]
    fn rejects_transaction_from_another_chain() {
        let alice = Keypair::from_seed([9; 32]);
        let bob = Keypair::from_seed([10; 32]);
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 100)]).unwrap(),
        )
        .unwrap();
        let tx = Transaction::transfer(
            "other-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            1,
            0,
            0,
        );
        let block = next_block(&chain, vec![tx]);

        assert!(matches!(
            chain.validate_block(&block),
            Err(ChainError::WrongChainId)
        ));
    }

    #[test]
    fn rejects_transaction_with_another_protocol_version() {
        let alice = Keypair::from_seed([11; 32]);
        let bob = Keypair::from_seed([12; 32]);
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 100)]).unwrap(),
        )
        .unwrap();
        let tx = Transaction::transfer("test-chain", 1, &alice, bob.address(), 1, 0, 0);
        let block = next_block(&chain, vec![tx]);

        assert!(matches!(
            chain.validate_block(&block),
            Err(ChainError::UnsupportedProtocolVersion)
        ));
    }

    #[test]
    fn rejects_zero_amount_transfer() {
        let alice = Keypair::from_seed([26; 32]);
        let bob = Keypair::from_seed([27; 32]);
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), u64::MAX)]).unwrap(),
        )
        .unwrap();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            0,
            0,
            0,
        );

        assert!(matches!(
            chain.validate_block(&next_block(&chain, vec![tx])),
            Err(ChainError::ZeroAmount)
        ));
    }

    #[test]
    fn maximum_amount_transfer_is_valid_and_conserves_supply() {
        let alice = Keypair::from_seed([28; 32]);
        let bob = Keypair::from_seed([29; 32]);
        let mut chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), u64::MAX)]).unwrap(),
        )
        .unwrap();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            u64::MAX,
            0,
            0,
        );
        chain.add_block(next_block(&chain, vec![tx])).unwrap();

        assert_eq!(chain.balance(&alice.address()), 0);
        assert_eq!(chain.balance(&bob.address()), u64::MAX);
    }

    #[test]
    fn genesis_config_rejects_supply_overflow() {
        let alice = Keypair::from_seed([13; 32]);
        let config = GenesisConfig {
            chain_id: "test-chain".into(),
            protocol_version: crate::PROTOCOL_VERSION,
            difficulty: 0,
            block_reward: TEST_REWARD,
            min_fee: 0,
            coinbase_maturity: 1,
            target_block_time: 30,
            retarget_interval: 0,
            max_block_transactions: 100,
            max_block_bytes: 2 * 1024 * 1024,
            max_reorg_depth: 0,
            coin: CoinMetadata {
                name: "Test Coin".into(),
                symbol: "TST".into(),
                decimals: 2,
            },
            allocations: vec![
                GenesisAllocation {
                    address: alice.address(),
                    amount: u64::MAX,
                },
                GenesisAllocation {
                    address: alice.address(),
                    amount: 1,
                },
            ],
        };

        assert!(matches!(
            config.build_chain(),
            Err(ChainError::ArithmeticOverflow)
        ));
    }

    #[test]
    fn genesis_config_builds_expected_chain_and_allocations() {
        let alice = Keypair::from_seed([14; 32]);
        let config = GenesisConfig {
            chain_id: "local-devnet".into(),
            protocol_version: crate::PROTOCOL_VERSION,
            difficulty: 0,
            block_reward: TEST_REWARD,
            min_fee: 0,
            coinbase_maturity: 1,
            target_block_time: 30,
            retarget_interval: 0,
            max_block_transactions: 100,
            max_block_bytes: 2 * 1024 * 1024,
            max_reorg_depth: 0,
            coin: CoinMetadata {
                name: "Test Coin".into(),
                symbol: "TST".into(),
                decimals: 2,
            },
            allocations: vec![GenesisAllocation {
                address: alice.address(),
                amount: 123_456,
            }],
        };

        let chain = config.build_chain().unwrap();

        assert_eq!(chain.chain_id, "local-devnet");
        assert_eq!(chain.protocol_version, crate::PROTOCOL_VERSION);
        assert_eq!(chain.balance(&alice.address()), 123_456);
    }

    #[test]
    fn genesis_config_json_uses_hex_addresses() {
        let alice = Keypair::from_seed([17; 32]);
        let config = GenesisConfig {
            chain_id: "local-devnet".into(),
            protocol_version: crate::PROTOCOL_VERSION,
            difficulty: 0,
            block_reward: TEST_REWARD,
            min_fee: 0,
            coinbase_maturity: 1,
            target_block_time: 30,
            retarget_interval: 0,
            max_block_transactions: 100,
            max_block_bytes: 2 * 1024 * 1024,
            max_reorg_depth: 0,
            coin: CoinMetadata {
                name: "Test Coin".into(),
                symbol: "TST".into(),
                decimals: 2,
            },
            allocations: vec![GenesisAllocation {
                address: alice.address(),
                amount: 7,
            }],
        };

        let encoded = serde_json::to_string(&config).unwrap();
        let decoded: GenesisConfig = serde_json::from_str(&encoded).unwrap();

        assert_eq!(decoded.allocations[0].address, alice.address());
        assert_eq!(decoded.allocations[0].amount, 7);
    }

    #[test]
    fn genesis_config_loads_from_checked_in_json_file() {
        let config = GenesisConfig::from_json_file("genesis.json").unwrap();
        let chain = config.build_chain().unwrap();
        let faucet = Keypair::from_seed([42; 32]);

        assert_eq!(chain.chain_id, "weya-devnet-1");
        assert_eq!(chain.balance(&faucet.address()), 1_000_000);
    }

    #[test]
    fn coin_metadata_validation_and_genesis_commitment_are_deterministic() {
        let valid: GenesisConfig =
            serde_json::from_str(&std::fs::read_to_string("genesis.json").unwrap()).unwrap();
        assert_eq!(valid.coin.symbol, "WEYA");
        let base = valid.build_chain().unwrap();
        assert_eq!(
            base.header(0).unwrap().hash(),
            valid.build_chain().unwrap().header(0).unwrap().hash()
        );
        for (field, value) in [
            ("name", serde_json::json!("")),
            ("name", serde_json::json!("x".repeat(33))),
            ("symbol", serde_json::json!("$!")),
            ("symbol", serde_json::json!("ABCDEFGHI")),
            ("decimals", serde_json::json!(19)),
        ] {
            let mut json = serde_json::to_value(&valid).unwrap();
            json["coin"][field] = value;
            let invalid: GenesisConfig = serde_json::from_value(json).unwrap();
            assert!(invalid.build_chain().is_err(), "{field} should be invalid");
        }
        let mut changed = valid.clone();
        changed.coin.name = "Different Coin".into();
        assert_ne!(
            base.header(0).unwrap().hash(),
            changed.build_chain().unwrap().header(0).unwrap().hash()
        );
        let mut missing: serde_json::Value = serde_json::to_value(&valid).unwrap();
        missing.as_object_mut().unwrap().remove("coin");
        assert!(serde_json::from_value::<GenesisConfig>(missing).is_err());
    }

    #[test]
    fn old_snapshot_reports_genesis_mismatch() {
        let config: GenesisConfig =
            serde_json::from_str(&std::fs::read_to_string("genesis.json").unwrap()).unwrap();
        let chain = config.build_chain().unwrap();
        let mut snapshot: serde_json::Value =
            serde_json::from_str(&chain.to_json().unwrap()).unwrap();
        snapshot["blocks"][0]["header"]["prev_hash"] = serde_json::to_value([0u8; 32]).unwrap();
        assert!(
            matches!(Chain::from_json(&snapshot.to_string()), Err(ChainError::InvalidGenesisConfig(ref message)) if message == "genesis mismatch")
        );
    }

    fn devnet_snapshot() -> (GenesisConfig, serde_json::Value) {
        let config: GenesisConfig =
            serde_json::from_str(&std::fs::read_to_string("genesis.json").unwrap()).unwrap();
        let chain = config.build_chain().unwrap();
        let snapshot = serde_json::from_str(&chain.to_json().unwrap()).unwrap();
        (config, snapshot)
    }

    #[test]
    fn untampered_snapshot_round_trips() {
        let (config, snapshot) = devnet_snapshot();
        let loaded = Chain::from_json(&snapshot.to_string()).unwrap();
        assert_eq!(loaded.coin, config.coin);
    }

    #[test]
    fn snapshot_with_tampered_genesis_merkle_root_is_rejected() {
        let (_, mut snapshot) = devnet_snapshot();
        snapshot["blocks"][0]["header"]["merkle_root"] = serde_json::to_value([7u8; 32]).unwrap();
        assert!(matches!(
            Chain::from_json(&snapshot.to_string()),
            Err(ChainError::InvalidGenesisBlock)
        ));
    }

    #[test]
    fn snapshot_with_tampered_genesis_difficulty_is_rejected() {
        let (_, mut snapshot) = devnet_snapshot();
        snapshot["blocks"][0]["header"]["target"] = serde_json::json!("00".repeat(32));
        assert!(matches!(
            Chain::from_json(&snapshot.to_string()),
            Err(ChainError::InvalidGenesisBlock)
        ));
    }

    #[test]
    fn snapshot_with_nonzero_genesis_index_is_rejected() {
        let (_, mut snapshot) = devnet_snapshot();
        snapshot["blocks"][0]["header"]["index"] = serde_json::json!(1);
        assert!(matches!(
            Chain::from_json(&snapshot.to_string()),
            Err(ChainError::InvalidGenesisBlock)
        ));
    }

    #[test]
    fn snapshot_with_changed_coin_reports_genesis_mismatch() {
        let (_, mut snapshot) = devnet_snapshot();
        snapshot["coin"]["symbol"] = serde_json::json!("EVIL");
        assert!(
            matches!(Chain::from_json(&snapshot.to_string()), Err(ChainError::InvalidGenesisConfig(ref m)) if m == "genesis mismatch")
        );
    }

    #[test]
    fn new_with_coin_rejects_genesis_bound_to_other_coin() {
        let alice = Keypair::from_seed([1; 32]);
        let genesis = genesis_block(0, vec![(alice.address(), 10)]).unwrap();
        let other = CoinMetadata {
            name: "Other Coin".into(),
            symbol: "OTH".into(),
            decimals: 2,
        };
        assert!(matches!(
            Chain::new_with_coin("c".into(), crate::PROTOCOL_VERSION, genesis, other, TEST_PARAMS),
            Err(ChainError::InvalidGenesisConfig(ref m)) if m == "genesis mismatch"
        ));
    }

    #[test]
    fn rejects_chain_with_unsupported_protocol_version() {
        let genesis = genesis_block(0, vec![([1; 32], 5)]).unwrap();
        for version in [1, crate::PROTOCOL_VERSION - 1, crate::PROTOCOL_VERSION + 1] {
            assert!(matches!(
                new_chain("test-chain".into(), version, genesis.clone()),
                Err(ChainError::UnsupportedProtocolVersion)
            ));
        }
    }

    #[test]
    fn rejects_genesis_transaction_in_later_block() {
        let alice = Keypair::from_seed([41; 32]);
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 100)]).unwrap(),
        )
        .unwrap();
        let block = next_block(&chain, vec![Transaction::genesis(alice.address(), 5)]);
        assert!(matches!(
            chain.validate_block(&block),
            Err(ChainError::UnexpectedTransactionKind)
        ));
    }

    #[test]
    fn rejects_transfer_in_genesis_block() {
        let alice = Keypair::from_seed([42; 32]);
        let bob = Keypair::from_seed([43; 32]);
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            1,
            0,
            0,
        );
        let coin = test_coin();
        let header = BlockHeader {
            index: 0,
            prev_hash: crate::crypto::sha256(&coin_commitment(&coin, &TEST_PARAMS)),
            merkle_root: crate::block::merkle_root(std::slice::from_ref(&tx)),
            state_root: [0; 32],
            timestamp: 0,
            target: Target::MAX,
            nonce: 0,
        };
        let genesis = mine_block(header, vec![tx]).unwrap();
        assert!(matches!(
            new_chain("test-chain".into(), crate::PROTOCOL_VERSION, genesis),
            Err(ChainError::InvalidGenesisBlock)
        ));
    }

    #[test]
    fn rejects_legacy_untyped_snapshot_explicitly() {
        let alice = Keypair::from_seed([44; 32]);
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 100)]).unwrap(),
        )
        .unwrap();
        let mut json: serde_json::Value = serde_json::from_str(&chain.to_json().unwrap()).unwrap();
        let tx = &mut json["blocks"][0]["transactions"][0];
        tx.as_object_mut().unwrap().remove("type");
        assert!(matches!(
            Chain::from_json(&json.to_string()),
            Err(ChainError::InvalidGenesisConfig(_))
        ));
    }

    fn funded_chain() -> (Chain, Keypair, Keypair) {
        let alice = Keypair::from_seed([51; 32]);
        let bob = Keypair::from_seed([52; 32]);
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 100)]).unwrap(),
        )
        .unwrap();
        (chain, alice, bob)
    }

    fn block_with(chain: &Chain, txs: Vec<Transaction>) -> Block {
        let mut header = BlockHeader {
            index: chain.height().unwrap() + 1,
            prev_hash: chain.tip().unwrap().header.hash(),
            merkle_root: [0; 32],
            state_root: [0; 32],
            timestamp: chain.tip().unwrap().header.timestamp + 1,
            target: chain.next_target().unwrap(),
            nonce: 0,
        };
        commit_state_root(chain, &mut header, &txs);
        mine_block(header, txs).unwrap()
    }

    #[test]
    fn coinbase_pays_block_reward_to_miner() {
        let (mut chain, _, _) = funded_chain();
        chain.add_block(next_block(&chain, vec![])).unwrap();
        chain.add_block(next_block(&chain, vec![])).unwrap();
        // maturity 1: the first reward is spendable once the second block is applied.
        assert_eq!(chain.balance(&TEST_MINER), TEST_REWARD);
        assert_eq!(chain.immature_balance(&TEST_MINER), TEST_REWARD);
        let first = chain.block(1).unwrap().transactions[0].hash();
        let second = chain.block(2).unwrap().transactions[0].hash();
        assert_ne!(first, second, "height keeps coinbase hashes unique");
    }

    #[test]
    fn rejects_block_without_coinbase() {
        let (chain, alice, bob) = funded_chain();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            1,
            0,
            0,
        );
        for txs in [vec![], vec![tx.clone()]] {
            let block = block_with(&chain, txs);
            assert!(matches!(
                chain.validate_block(&block),
                Err(ChainError::MissingCoinbase)
            ));
        }
    }

    #[test]
    fn rejects_coinbase_not_in_first_position_or_duplicated() {
        let (chain, alice, bob) = funded_chain();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            1,
            0,
            0,
        );
        let cb = coinbase_for(&chain, 1);
        let misplaced = block_with(&chain, vec![tx.clone(), cb.clone()]);
        assert!(matches!(
            chain.validate_block(&misplaced),
            Err(ChainError::MissingCoinbase)
        ));
        let doubled = block_with(&chain, vec![cb.clone(), cb]);
        assert!(matches!(
            chain.validate_block(&doubled),
            Err(ChainError::UnexpectedTransactionKind)
        ));
    }

    #[test]
    fn rejects_wrong_coinbase_amount_height_chain_or_version() {
        let (chain, _, _) = funded_chain();
        let bad = [
            Transaction::coinbase(
                "test-chain",
                crate::PROTOCOL_VERSION,
                1,
                TEST_MINER,
                TEST_REWARD + 1,
            ),
            Transaction::coinbase(
                "test-chain",
                crate::PROTOCOL_VERSION,
                1,
                TEST_MINER,
                TEST_REWARD - 1,
            ),
            Transaction::coinbase(
                "test-chain",
                crate::PROTOCOL_VERSION,
                2,
                TEST_MINER,
                TEST_REWARD,
            ),
            Transaction::coinbase(
                "test-chain",
                crate::PROTOCOL_VERSION,
                0,
                TEST_MINER,
                TEST_REWARD,
            ),
        ];
        for cb in bad {
            let block = block_with(&chain, vec![cb]);
            assert!(matches!(
                chain.validate_block(&block),
                Err(ChainError::BadCoinbase)
            ));
        }
        let wrong_chain = block_with(
            &chain,
            vec![Transaction::coinbase(
                "other",
                crate::PROTOCOL_VERSION,
                1,
                TEST_MINER,
                TEST_REWARD,
            )],
        );
        assert!(matches!(
            chain.validate_block(&wrong_chain),
            Err(ChainError::WrongChainId)
        ));
        let wrong_version = block_with(
            &chain,
            vec![Transaction::coinbase(
                "test-chain",
                1,
                1,
                TEST_MINER,
                TEST_REWARD,
            )],
        );
        assert!(matches!(
            chain.validate_block(&wrong_version),
            Err(ChainError::UnsupportedProtocolVersion)
        ));
    }

    #[test]
    fn reward_is_not_spendable_inside_its_own_block() {
        let miner = Keypair::from_seed([53; 32]);
        let (chain, _, bob) = funded_chain();
        let cb = Transaction::coinbase(
            "test-chain",
            crate::PROTOCOL_VERSION,
            1,
            miner.address(),
            TEST_REWARD,
        );
        let spend = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &miner,
            bob.address(),
            1,
            0,
            0,
        );
        let block = block_with(&chain, vec![cb, spend]);
        assert!(matches!(
            chain.validate_block(&block),
            Err(ChainError::InsufficientFunds)
        ));
    }

    #[test]
    fn pending_validation_accounts_for_the_coinbase_probe() {
        let (chain, alice, bob) = funded_chain();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            5,
            0,
            0,
        );
        chain.validate_transaction(&tx).unwrap();
        assert!(matches!(
            chain.validate_transaction(&coinbase_for(&chain, 1)),
            Err(ChainError::UnexpectedTransactionKind)
        ));
    }

    #[test]
    fn rejects_zero_block_reward_and_binds_reward_to_genesis() {
        let genesis = genesis_block(0, vec![([1; 32], 5)]).unwrap();
        assert!(matches!(
            Chain::new_with_coin(
                "c".into(),
                crate::PROTOCOL_VERSION,
                genesis.clone(),
                test_coin(),
                ChainParams {
                    block_reward: 0,
                    ..TEST_PARAMS
                }
            ),
            Err(ChainError::InvalidBlockReward)
        ));
        // A different reward is a different genesis commitment.
        assert!(matches!(
            Chain::new_with_coin(
                "c".into(),
                crate::PROTOCOL_VERSION,
                genesis,
                test_coin(),
                ChainParams {
                    block_reward: TEST_REWARD + 1,
                    ..TEST_PARAMS
                }
            ),
            Err(ChainError::InvalidGenesisConfig(_))
        ));
    }

    #[test]
    fn snapshot_without_block_reward_is_rejected_explicitly() {
        let (chain, _, _) = funded_chain();
        let mut json: serde_json::Value = serde_json::from_str(&chain.to_json().unwrap()).unwrap();
        json.as_object_mut().unwrap().remove("block_reward");
        assert!(matches!(
            Chain::from_json(&json.to_string()),
            Err(ChainError::InvalidGenesisConfig(_))
        ));
    }

    const FEE_PARAMS: ChainParams = ChainParams {
        block_reward: TEST_REWARD,
        min_fee: 5,
        coinbase_maturity: 2,
        target_block_time: 30,
        retarget_interval: 0,
        max_block_transactions: 100,
        max_block_bytes: 2 * 1024 * 1024,
        max_reorg_depth: 0,
    };

    fn fee_chain() -> (Chain, Keypair, Keypair) {
        let alice = Keypair::from_seed([61; 32]);
        let bob = Keypair::from_seed([62; 32]);
        let genesis =
            super::genesis_block(0, vec![(alice.address(), 1_000)], &test_coin(), FEE_PARAMS)
                .unwrap();
        let chain = Chain::new_with_coin(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis,
            test_coin(),
            FEE_PARAMS,
        )
        .unwrap();
        (chain, alice, bob)
    }

    #[test]
    fn rejects_fee_below_minimum() {
        let (chain, alice, bob) = fee_chain();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            10,
            4,
            0,
        );
        let block = next_block(&chain, vec![tx]);
        assert!(matches!(
            chain.validate_block(&block),
            Err(ChainError::FeeTooLow)
        ));
    }

    #[test]
    fn fee_is_charged_to_sender_and_paid_to_coinbase_after_maturity() {
        let (mut chain, alice, bob) = fee_chain();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            10,
            7,
            0,
        );
        chain.add_block(next_block(&chain, vec![tx])).unwrap();
        assert_eq!(chain.balance(&alice.address()), 1_000 - 10 - 7);
        assert_eq!(chain.balance(&bob.address()), 10);
        // coinbase = reward + fee, immature for 2 blocks.
        assert_eq!(chain.balance(&TEST_MINER), 0);
        assert_eq!(chain.immature_balance(&TEST_MINER), TEST_REWARD + 7);
        chain.add_block(next_block(&chain, vec![])).unwrap();
        assert_eq!(chain.balance(&TEST_MINER), 0);
        chain.add_block(next_block(&chain, vec![])).unwrap();
        assert_eq!(chain.balance(&TEST_MINER), TEST_REWARD + 7);
        assert_eq!(chain.immature_balance(&TEST_MINER), 2 * TEST_REWARD);
    }

    #[test]
    fn rejects_coinbase_that_ignores_or_inflates_fees() {
        let (chain, alice, bob) = fee_chain();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            10,
            7,
            0,
        );
        for amount in [TEST_REWARD, TEST_REWARD + 8] {
            let cb =
                Transaction::coinbase("test-chain", crate::PROTOCOL_VERSION, 1, TEST_MINER, amount);
            let block = block_with(&chain, vec![cb, tx.clone()]);
            assert!(matches!(
                chain.validate_block(&block),
                Err(ChainError::BadCoinbase)
            ));
        }
    }

    #[test]
    fn sender_cannot_spend_amount_plus_fee_beyond_balance() {
        let (chain, alice, bob) = fee_chain();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            996,
            5,
            0,
        );
        let block = next_block(&chain, vec![tx]);
        assert!(matches!(
            chain.validate_block(&block),
            Err(ChainError::InsufficientFunds)
        ));
    }

    #[test]
    fn fee_params_are_bound_to_genesis_and_snapshot() {
        let (chain, _, _) = fee_chain();
        let restored = Chain::from_json(&chain.to_json().unwrap()).unwrap();
        assert_eq!(restored.params, FEE_PARAMS);
        let genesis = chain.block(0).unwrap();
        let other = ChainParams {
            min_fee: 6,
            ..FEE_PARAMS
        };
        assert!(matches!(
            Chain::new_with_coin(
                "test-chain".into(),
                crate::PROTOCOL_VERSION,
                genesis,
                test_coin(),
                other
            ),
            Err(ChainError::InvalidGenesisConfig(_))
        ));
        let zero_maturity = ChainParams {
            coinbase_maturity: 0,
            target_block_time: 30,
            retarget_interval: 0,
            max_block_transactions: 100,
            max_block_bytes: 2 * 1024 * 1024,
            max_reorg_depth: 0,
            ..FEE_PARAMS
        };
        let genesis =
            super::genesis_block(0, vec![([1; 32], 5)], &test_coin(), zero_maturity).unwrap();
        assert!(matches!(
            Chain::new_with_coin(
                "c".into(),
                crate::PROTOCOL_VERSION,
                genesis,
                test_coin(),
                zero_maturity
            ),
            Err(ChainError::InvalidCoinbaseMaturity)
        ));
    }

    const RETARGET_PARAMS: ChainParams = ChainParams {
        block_reward: TEST_REWARD,
        min_fee: 0,
        coinbase_maturity: 1,
        target_block_time: 10,
        retarget_interval: 4,
        max_block_transactions: 100,
        max_block_bytes: 2 * 1024 * 1024,
        max_reorg_depth: 0,
    };

    fn retarget_chain(initial_bits: u32) -> Chain {
        let genesis = super::genesis_block(
            initial_bits,
            vec![([1; 32], 5)],
            &test_coin(),
            RETARGET_PARAMS,
        )
        .unwrap();
        Chain::new_with_coin(
            "rt".into(),
            crate::PROTOCOL_VERSION,
            genesis,
            test_coin(),
            RETARGET_PARAMS,
        )
        .unwrap()
    }

    /// Adds blocks 1..=count spaced `spacing` seconds apart, starting at timestamp 1000.
    fn extend(chain: &mut Chain, count: u64, spacing: u64) {
        for _ in 0..count {
            let ts = if chain.height().unwrap() == 0 {
                1_000
            } else {
                chain.tip().unwrap().header.timestamp + spacing
            };
            let block = next_block_at(chain, vec![], ts);
            chain.add_block(block).unwrap();
        }
    }

    #[test]
    fn target_matches_leading_zero_bits_rule_and_work_doubles_per_bit() {
        for bits in [0u32, 1, 7, 8, 9, 20] {
            let target = Target::from_leading_zero_bits(bits).unwrap();
            assert_eq!(target.leading_zero_bits(), bits);
            // a hash with exactly `bits` leading zeros (then ones) qualifies...
            let mut good = [0xffu8; 32];
            for bit in 0..bits as usize {
                good[bit / 8] &= !(0x80 >> (bit % 8));
            }
            assert!(target.is_met_by(&good));
            // ...one fewer leading zero does not.
            if bits > 0 {
                let mut bad = good;
                bad[((bits - 1) / 8) as usize] |= 0x80 >> ((bits - 1) % 8);
                assert!(!target.is_met_by(&bad));
            }
        }
        assert_eq!(
            Target::from_leading_zero_bits(9).unwrap().work(),
            2 * Target::from_leading_zero_bits(8).unwrap().work()
        );
        assert!(Target::from_leading_zero_bits(257).is_none());
    }

    #[test]
    fn target_json_is_64_hex_characters() {
        let target = Target::from_leading_zero_bits(12).unwrap();
        let json = serde_json::to_value(target).unwrap();
        assert_eq!(json, serde_json::json!(format!("000f{}", "ff".repeat(30))));
        assert_eq!(serde_json::from_value::<Target>(json).unwrap(), target);
        assert!(serde_json::from_value::<Target>(serde_json::json!("abcd")).is_err());
    }

    #[test]
    fn retarget_scales_by_actual_over_expected_time_clamped_and_capped_at_genesis() {
        // interval 4: heights 1..3 keep the genesis target, block 4 carries the first retarget.
        // Window = blocks 1..3 (2 gaps), expected 2 * 10 s.
        let mut fast = retarget_chain(4);
        let genesis_target = fast.tip().unwrap().header.target;
        extend(&mut fast, 2, 1);
        assert_eq!(
            fast.next_target().unwrap(),
            genesis_target,
            "block 3 is not a retarget height"
        );
        extend(&mut fast, 1, 1);
        // actual 2 s vs expected 20 s: clamped to a quarter of expected, so target / 4.
        let harder = fast.next_target().unwrap();
        assert_eq!(harder.to_biguint(), genesis_target.to_biguint() / 4u8);
        extend(&mut fast, 1, 1); // block 4 carries the retargeted value
        assert_eq!(fast.tip().unwrap().header.target, harder);
        assert_eq!(fast.next_target().unwrap(), harder, "block 5 keeps it");

        // On-schedule blocks (10 s apart) leave the target unchanged.
        let mut steady = retarget_chain(4);
        extend(&mut steady, 3, 10);
        assert_eq!(steady.next_target().unwrap(), genesis_target);

        // Slow blocks would loosen the target, but never beyond the genesis target.
        let mut slow = retarget_chain(4);
        extend(&mut slow, 3, 100);
        assert_eq!(slow.next_target().unwrap(), genesis_target);
    }

    #[test]
    fn slow_blocks_loosen_a_hardened_target_by_at_most_four_times() {
        let mut chain = retarget_chain(8);
        let genesis_target = chain.tip().unwrap().header.target;
        extend(&mut chain, 4, 1); // retarget at block 4 -> genesis / 4
        let hardened = chain.next_target().unwrap();
        assert!(hardened.to_biguint() < genesis_target.to_biguint());
        extend(&mut chain, 3, 100); // blocks 5..7 very slow, block 8 retargets
        let loosened = chain.next_target().unwrap();
        assert!(loosened.to_biguint() > hardened.to_biguint());
        assert!(loosened.to_biguint() <= hardened.to_biguint() * 4u8);
        assert!(loosened.to_biguint() <= genesis_target.to_biguint());
    }

    #[test]
    fn rejects_block_with_wrong_target_after_retarget() {
        let mut chain = retarget_chain(4);
        extend(&mut chain, 7, 1);
        let required = chain.next_target().unwrap();
        let mut block = next_block_at(&chain, vec![], chain.tip().unwrap().header.timestamp + 1);
        assert_eq!(block.header.target, required);
        block.header.target = chain.tip().unwrap().header.target;
        assert!(matches!(
            chain.validate_block(&block),
            Err(ChainError::BadDifficulty)
        ));
    }

    #[test]
    fn cumulative_work_follows_retargeted_difficulty() {
        let mut chain = retarget_chain(4);
        extend(&mut chain, 8, 1);
        let expected: u128 = (0..chain.headers.len())
            .map(|height| chain.header(height).unwrap().target.work())
            .sum();
        assert_eq!(chain.cumulative_work(), expected);
        assert!(chain.tip().unwrap().header.target.work() > chain.header(0).unwrap().target.work());
    }

    #[test]
    fn rejects_invalid_retarget_config() {
        for bad in [
            ChainParams {
                retarget_interval: 1,
                max_block_transactions: 100,
                max_block_bytes: 2 * 1024 * 1024,
                max_reorg_depth: 0,
                ..RETARGET_PARAMS
            },
            ChainParams {
                target_block_time: 0,
                ..RETARGET_PARAMS
            },
        ] {
            let genesis = super::genesis_block(0, vec![([1; 32], 5)], &test_coin(), bad).unwrap();
            assert!(matches!(
                Chain::new_with_coin(
                    "c".into(),
                    crate::PROTOCOL_VERSION,
                    genesis,
                    test_coin(),
                    bad
                ),
                Err(ChainError::InvalidRetargetConfig)
            ));
        }
    }

    #[test]
    fn rejects_block_over_the_transaction_limit() {
        let params = ChainParams {
            max_block_transactions: 3,
            ..TEST_PARAMS
        };
        let alice = Keypair::from_seed([81; 32]);
        let genesis =
            super::genesis_block(0, vec![(alice.address(), 100)], &test_coin(), params).unwrap();
        let chain = Chain::new_with_coin(
            "limit".into(),
            crate::PROTOCOL_VERSION,
            genesis,
            test_coin(),
            params,
        )
        .unwrap();
        let mk = |nonce| {
            Transaction::transfer(
                "limit",
                crate::PROTOCOL_VERSION,
                &alice,
                [9; 32],
                1,
                0,
                nonce,
            )
        };
        // coinbase + 2 transfers = 3: fits; one more does not.
        chain
            .validate_block(&next_block(&chain, vec![mk(0), mk(1)]))
            .unwrap();
        assert!(matches!(
            chain.validate_block(&next_block(&chain, vec![mk(0), mk(1), mk(2)])),
            Err(ChainError::BlockTooLarge)
        ));
        assert!(matches!(
            Chain::new_with_coin(
                "limit".into(),
                crate::PROTOCOL_VERSION,
                super::genesis_block(
                    0,
                    vec![([1; 32], 5)],
                    &test_coin(),
                    ChainParams {
                        max_block_transactions: 0,
                        ..TEST_PARAMS
                    }
                )
                .unwrap(),
                test_coin(),
                ChainParams {
                    max_block_transactions: 0,
                    ..TEST_PARAMS
                }
            ),
            Err(ChainError::InvalidBlockLimit)
        ));
    }

    #[test]
    fn a_block_needs_both_signatures_of_every_transfer() {
        let alice = Keypair::from_seed([3; 32]);
        let genesis = genesis_block(0, vec![(alice.address(), 100)]).unwrap();
        let chain = new_chain("both".into(), crate::PROTOCOL_VERSION, genesis).unwrap();
        let version = crate::PROTOCOL_VERSION;
        let tx = Transaction::transfer("both", version, &alice, [9; 32], 30, 0, 0);
        for bad in tx.with_one_bad_signature() {
            assert!(matches!(
                chain.validate_block(&next_block(&chain, vec![bad])),
                Err(ChainError::InvalidSignature)
            ));
        }
        chain.validate_block(&next_block(&chain, vec![tx])).unwrap();
    }

    #[test]
    fn rejects_block_over_the_byte_limit() {
        let alice = Keypair::from_seed([81; 32]);
        let mk = |nonce| Transaction::transfer("b", 5, &alice, [9; 32], 1, 0, nonce);
        let build = |max_block_bytes| {
            let params = ChainParams {
                max_block_bytes,
                ..TEST_PARAMS
            };
            let funds = vec![(alice.address(), 100)];
            let genesis = super::genesis_block(0, funds, &test_coin(), params).unwrap();
            Chain::new_with_coin("b".into(), 5, genesis, test_coin(), params)
        };
        let probe = build(1024 * 1024).unwrap();
        let block = next_block(&probe, vec![mk(0), mk(1), mk(2)]);
        let size = block.encoded_len() as u64;
        let exact = build(size).unwrap();
        exact
            .validate_block(&next_block(&exact, vec![mk(0), mk(1), mk(2)]))
            .unwrap();
        assert_eq!(exact.room_for_transfers(), 3 * mk(0).encoded_len());
        let small = build(size - 1).unwrap();
        assert!(matches!(
            small.validate_block(&next_block(&small, vec![mk(0), mk(1), mk(2)])),
            Err(ChainError::BlockTooLarge)
        ));
        for bytes in [0, 8 * 1024 - 1, 3 * 1024 * 1024 + 1] {
            assert!(matches!(build(bytes), Err(ChainError::InvalidBlockLimit)));
        }
    }

    #[test]
    fn self_transfer_is_allowed_and_only_costs_the_fee() {
        let (mut chain, alice, _) = fee_chain();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            alice.address(),
            10,
            5,
            0,
        );
        chain.add_block(next_block(&chain, vec![tx])).unwrap();
        assert_eq!(chain.balance(&alice.address()), 1_000 - 5);
        assert_eq!(chain.nonce(&alice.address()), 1);
    }

    #[test]
    fn checkpoints_pin_blocks_and_reject_contradicting_ones() {
        let (mut chain, _, _) = funded_chain();
        chain.add_block(next_block(&chain, vec![])).unwrap();
        let pinned = chain.header(1).unwrap().hash();
        let (mut sibling, _, _) = funded_chain();
        let rival = {
            let cb = Transaction::coinbase(
                "test-chain",
                crate::PROTOCOL_VERSION,
                1,
                [0xAB; 32],
                TEST_REWARD,
            );
            block_with(&sibling, vec![cb])
        };
        // pin the real block 1, then the rival (same height, different hash) must be refused
        sibling
            .set_checkpoints(vec![Checkpoint {
                height: 1,
                hash: pinned,
            }])
            .unwrap();
        assert!(matches!(
            sibling.validate_block(&rival),
            Err(ChainError::CheckpointMismatch)
        ));
        sibling.validate_block(&chain.block(1).unwrap()).unwrap();
        // pins that contradict the existing chain are refused up front
        assert!(matches!(
            chain.set_checkpoints(vec![Checkpoint {
                height: 1,
                hash: [7; 32]
            }]),
            Err(ChainError::CheckpointMismatch)
        ));
    }

    #[test]
    fn rewinding_matches_a_replay_exactly() {
        let (mut chain, alice, bob) = funded_chain();
        for nonce in 0..4u64 {
            let tx = Transaction::transfer(
                "test-chain",
                crate::PROTOCOL_VERSION,
                &alice,
                bob.address(),
                5,
                0,
                nonce,
            );
            chain.add_block(next_block(&chain, vec![tx])).unwrap();
        }
        for height in 0..=4 {
            let rewound = chain.rewound(height).unwrap();
            let replayed = chain.truncated(height).unwrap();
            assert_eq!(rewound.state.accounts(), replayed.state.accounts());
        }
    }

    #[test]
    fn reorg_depth_counts_discarded_local_blocks() {
        let (mut a, _, _) = funded_chain();
        let (mut b, _, _) = funded_chain();
        for _ in 0..3 {
            a.add_block(next_block(&a, vec![])).unwrap();
        }
        // b forks at genesis with a different miner so block 1 differs
        for _ in 0..4 {
            let cb = Transaction::coinbase(
                "test-chain",
                crate::PROTOCOL_VERSION,
                b.height().unwrap() + 1,
                [0xCD; 32],
                TEST_REWARD,
            );
            b.add_block(block_with(&b, vec![cb])).unwrap();
        }
        assert_eq!(a.reorg_depth_to(&b), 3, "a would drop all of its 3 blocks");
        assert_eq!(b.reorg_depth_to(&a), 4);
        assert_eq!(a.reorg_depth_to(&a), 0);
        let mut longer = a.clone();
        longer.add_block(next_block(&longer, vec![])).unwrap();
        assert_eq!(
            a.reorg_depth_to(&longer),
            0,
            "pure extension discards nothing"
        );
    }

    #[test]
    fn locator_lookup_headers_and_truncation_support_headers_first_sync() {
        let (mut chain, _, _) = funded_chain();
        for _ in 0..25 {
            chain.add_block(next_block(&chain, vec![])).unwrap();
        }
        let locator = chain.locator();
        assert_eq!(locator[0], chain.tip().unwrap().header.hash());
        assert_eq!(*locator.last().unwrap(), chain.header(0).unwrap().hash());
        assert!(locator.len() < 26, "sparse");
        assert_eq!(chain.find_in_locator(&locator), Some(25));
        assert_eq!(chain.height_of(&chain.header(7).unwrap().hash()), Some(7));
        assert_eq!(chain.height_of(&[3; 32]), None);

        let headers = chain.headers_after(20, 100);
        assert_eq!(headers.len(), 5);
        assert_eq!(headers[0].index, 21);
        assert_eq!(chain.headers_after(20, 2).len(), 2);
        for header in &headers {
            let height = chain.height_of(&header.hash()).unwrap();
            assert_eq!(chain.block(height).unwrap().header.hash(), header.hash());
        }

        let cut = chain.truncated(10).unwrap();
        assert_eq!(cut.height().unwrap(), 10);
        assert_eq!(cut.cumulative_work(), chain.cumulative_work_at(10));
        assert_eq!(
            cut.balance(&TEST_MINER),
            chain.truncated(10).unwrap().balance(&TEST_MINER)
        );
        // the truncated chain can be extended with the original later blocks
        let mut rebuilt = cut;
        for height in 11..=25 {
            rebuilt.add_block(chain.block(height).unwrap()).unwrap();
        }
        assert_eq!(rebuilt.state.accounts(), chain.state.accounts());
    }

    #[test]
    fn state_root_commits_to_the_post_block_state_and_wrong_roots_are_rejected() {
        let (mut chain, alice, bob) = funded_chain();
        // genesis commits to the allocations
        assert_eq!(chain.state_root(), chain.header(0).unwrap().state_root);
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            30,
            0,
            0,
        );
        let block = next_block(&chain, vec![tx]);
        assert_ne!(block.header.state_root, chain.state_root());
        // a header that commits to some other state is refused, with a valid proof of work
        let mut forged = block.clone();
        forged.header.state_root[0] ^= 1;
        let forged = mine_block(forged.header, forged.transactions).unwrap();
        assert!(matches!(
            chain.validate_block(&forged),
            Err(ChainError::BadStateRoot)
        ));
        // and so is the unchanged parent state
        let mut stale = block.clone();
        stale.header.state_root = chain.state_root();
        let stale = mine_block(stale.header, stale.transactions).unwrap();
        assert!(matches!(
            chain.add_block(stale),
            Err(ChainError::BadStateRoot)
        ));
        assert_eq!(
            chain.height().unwrap(),
            0,
            "a rejected block changes nothing"
        );
        chain.add_block(block.clone()).unwrap();
        assert_eq!(chain.state_root(), block.header.state_root);
    }

    #[test]
    fn account_proofs_verify_against_the_tip_state_root() {
        let (mut chain, alice, bob) = funded_chain();
        let tx = Transaction::transfer(
            "test-chain",
            crate::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            30,
            0,
            0,
        );
        chain.add_block(next_block(&chain, vec![tx])).unwrap();
        let root = chain.tip().unwrap().header.state_root;
        let check = |chain: &Chain, address: Address| {
            chain
                .prove_account(&address)
                .verify(&root, &address)
                .unwrap()
                .map(|v| decode_value(&v))
        };
        assert_eq!(check(&chain, alice.address()), Some((70, 1)));
        assert_eq!(check(&chain, bob.address()), Some((30, 0)));
        assert_eq!(
            check(&chain, [0x77; 32]),
            None,
            "unknown accounts are proven absent"
        );
        // the block reward is not in the state until it matures (maturity 1)
        assert_eq!(check(&chain, TEST_MINER), None);
        chain.add_block(next_block(&chain, vec![])).unwrap();
        let root = chain.tip().unwrap().header.state_root;
        let proof = chain.prove_account(&TEST_MINER);
        let value = proof.verify(&root, &TEST_MINER).unwrap().unwrap();
        assert_eq!(decode_value(&value), (TEST_REWARD, 0));
        // an old proof does not verify against the new root
        let old = chain.prove_account(&alice.address());
        assert!(old.verify(&[1; 32], &alice.address()).is_err());
    }

    #[test]
    fn state_root_survives_replay_truncation_and_storage_restore() {
        let (mut chain, alice, bob) = funded_chain();
        for nonce in 0..4u64 {
            let tx = Transaction::transfer(
                "test-chain",
                crate::PROTOCOL_VERSION,
                &alice,
                bob.address(),
                5 + nonce,
                0,
                nonce,
            );
            chain.add_block(next_block(&chain, vec![tx])).unwrap();
        }
        let replayed = Chain::from_json(&chain.to_json().unwrap()).unwrap();
        assert_eq!(replayed.state_root(), chain.state_root());
        for height in 0..=4u64 {
            assert_eq!(
                chain.truncated(height).unwrap().state_root(),
                chain.header(height).unwrap().state_root,
                "height {height}"
            );
        }
        // restoring stored accounts checks them against the tip's root
        let mut target = chain.truncated(0).unwrap();
        let mut wrong = chain.state.clone();
        wrong.set(
            bob.address(),
            account_value(chain.balance(&bob.address()) + 1, 0),
        );
        assert!(matches!(
            target.restore(chain.headers.clone(), chain.bodies.clone(), wrong, 0),
            Err(ChainError::BadStateRoot)
        ));
        target
            .restore(
                chain.headers.clone(),
                chain.bodies.clone(),
                chain.state.clone(),
                0,
            )
            .unwrap();
        assert_eq!(target.state_root(), chain.state_root());
    }

    #[test]
    fn genesis_state_root_is_checked_and_sums_duplicate_recipients() {
        let alice = Keypair::from_seed([61; 32]);
        let genesis = genesis_block(0, vec![(alice.address(), 10), (alice.address(), 5)]).unwrap();
        let chain = new_chain(
            "test-chain".into(),
            crate::PROTOCOL_VERSION,
            genesis.clone(),
        )
        .unwrap();
        assert_eq!(chain.balance(&alice.address()), 15);
        let mut bad = genesis;
        bad.header.state_root = [9; 32];
        let bad = mine_block(bad.header, bad.transactions).unwrap();
        assert!(matches!(
            new_chain("test-chain".into(), crate::PROTOCOL_VERSION, bad),
            Err(ChainError::InvalidGenesisBlock)
        ));
    }

    #[test]
    fn rewinding_undoes_blocks_exactly_like_a_replay_without_replaying() {
        let (mut chain, alice, bob) = funded_chain();
        for nonce in 0..6u64 {
            // fees and amounts differ so that undoing has to restore every detail
            let tx = Transaction::transfer(
                "test-chain",
                crate::PROTOCOL_VERSION,
                &alice,
                bob.address(),
                3 + nonce,
                0,
                nonce,
            );
            chain.add_block(next_block(&chain, vec![tx])).unwrap();
        }
        chain.add_block(next_block(&chain, vec![])).unwrap();
        for height in (0..=chain.height().unwrap()).rev() {
            let rewound = chain.rewound(height).unwrap();
            let replayed = chain.truncated(height).unwrap();
            assert_eq!(rewound.height().unwrap(), height);
            assert_eq!(
                rewound.state_root(),
                replayed.state_root(),
                "height {height}"
            );
            assert_eq!(
                rewound.state_root(),
                rewound.tip().unwrap().header.state_root
            );
            for address in [alice.address(), bob.address(), TEST_MINER] {
                assert_eq!(
                    rewound.balance(&address),
                    replayed.balance(&address),
                    "height {height}"
                );
                assert_eq!(
                    rewound.nonce(&address),
                    replayed.nonce(&address),
                    "height {height}"
                );
                assert_eq!(
                    rewound.immature_balance(&address),
                    replayed.immature_balance(&address)
                );
            }
        }
        // a rewound chain accepts the same next block again and ends where it started
        let rewound = chain.rewound(3).unwrap();
        let mut again = rewound.clone();
        for height in 4..chain.headers.len() {
            again.add_block(chain.block(height).unwrap()).unwrap();
        }
        assert_eq!(
            again.tip().unwrap().header.hash(),
            chain.tip().unwrap().header.hash()
        );
        assert!(matches!(chain.rewound(99), Err(ChainError::BadIndex)));
    }

    #[test]
    fn rewinding_needs_the_bodies_of_the_blocks_it_undoes() {
        let (mut chain, alice, bob) = funded_chain();
        for nonce in 0..5u64 {
            let tx = Transaction::transfer(
                "test-chain",
                crate::PROTOCOL_VERSION,
                &alice,
                bob.address(),
                2,
                0,
                nonce,
            );
            chain.add_block(next_block(&chain, vec![tx])).unwrap();
        }
        // pretend blocks 1 and 2 were pruned
        chain
            .bodies
            .retain(|height, _| *height == 0 || *height >= 3);
        chain.pruned_below = 3;
        assert!(chain.rewound(4).is_ok());
        assert!(chain.rewound(3).is_ok());
        assert!(matches!(chain.rewound(2), Err(ChainError::PrunedBlock)));
        assert!(matches!(chain.to_json(), Err(ChainError::PrunedBlock)));
        // a missing body is reported as missing, not as an empty block
        assert_eq!((0..=5).filter(|h| chain.block(*h).is_some()).count(), 4);
    }
}
