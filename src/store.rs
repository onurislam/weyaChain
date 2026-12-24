//! Persistent chain storage on an embedded ACID key-value store (redb).
//!
//! Replaces the single `chain.json` snapshot that was rewritten in full for every block.
//! Layout (schema 2, see `docs/architecture/design/0002-storage-state-root-node.md`):
//!
//! | table        | key → value                                   | group |
//! |--------------|-----------------------------------------------|-------|
//! | `meta`       | name → bytes                                  | meta  |
//! | `headers`    | block hash → header                           | block |
//! | `bodies`     | block hash → transaction list                 | block |
//! | `canonical`  | height (u64) → block hash                     | block |
//! | `accounts`   | address → balance, nonce, flags (always 3)    | state |
//! | `tx_index`   | tx hash → height, position                    | index |
//! | `addr_index` | address ‖ height ‖ position → summary (archive) | index |
//!
//! Headers and transactions are stored in the form of `weyachain::encoding`.
//!
//! A save is one write transaction that touches only what changed: appended blocks, the
//! accounts those blocks (or a reorg) affected, the index rows and the tip metadata. If the
//! process dies before the commit nothing of it is visible after restart.
//!
//! Opening does not replay the chain. It reads the stored blocks and accounts, checks the
//! block links and an order-independent digest of the account table (kept in `meta` and
//! updated incrementally with every save). `VerifyMode::Replay` additionally replays every
//! block from genesis and compares the resulting state with the stored one.

use redb::{
    Builder, ConcurrencyMode, Database, DatabaseError, ReadableDatabase, ReadableTable,
    ReadableTableMetadata, TableDefinition,
};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use weyachain::block::BlockHeader;
use weyachain::chain::ChainParams;
use weyachain::encoding::{Reader, decode, decode_transactions, encode_transactions};
use weyachain::headers::HeaderChain;
use weyachain::state::{StateTree, account_value, decode_value};
use weyachain::transaction::{KIND_COINBASE, KIND_GENESIS, KIND_TRANSFER};
use weyachain::{Address, Block, Chain, CoinMetadata, Transaction, sha256};

pub type R<T> = Result<T, Box<dyn std::error::Error>>;

/// Bumped on any incompatible change to the table layout or value encoding.
pub const SCHEMA_VERSION: u32 = 2;

const CACHE_BYTES: usize = 64 * 1024 * 1024;

const META: TableDefinition<&str, &[u8]> = TableDefinition::new("meta");
const HEADERS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("headers");
const BODIES: TableDefinition<&[u8], &[u8]> = TableDefinition::new("bodies");
const CANONICAL: TableDefinition<u64, &[u8]> = TableDefinition::new("canonical");
const ACCOUNTS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("accounts");
const TX_INDEX: TableDefinition<&[u8], &[u8]> = TableDefinition::new("tx_index");
const ADDR_INDEX: TableDefinition<&[u8], &[u8]> = TableDefinition::new("addr_index");

const DIGEST_DOMAIN: &[u8] = b"WEYACHAIN-STORE-ACCOUNT\0\x01";

/// How thoroughly a stored chain is checked when it is loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyMode {
    /// Default: schema, network identity, block links and header hashes, tip metadata and the
    /// account-table digest. Cost grows with stored data but involves no signature checks.
    Normal,
    /// Heavy: Normal plus a full replay of every block from genesis (signatures, proof of
    /// work, state transition) compared with the stored accounts.
    Replay,
}

impl VerifyMode {
    pub fn from_env_value(value: Option<&str>) -> R<VerifyMode> {
        match value.map(str::trim) {
            None | Some("") | Some("normal") => Ok(VerifyMode::Normal),
            Some("replay") | Some("full") => Ok(VerifyMode::Replay),
            Some(other) => {
                Err(format!("unknown verify mode '{other}' (use normal or replay)").into())
            }
        }
    }
}

/// How much history a node keeps. `Archive` and `Full` keep every block body; `Archive` also
/// keeps the address index; `Pruned` keeps all headers but only the newest `keep_blocks` bodies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pruning {
    Archive,
    Full,
    Pruned { keep_blocks: u64 },
}

impl Pruning {
    pub fn parse(mode: &str, keep_blocks: Option<u64>) -> R<Pruning> {
        match mode {
            "archive" => Ok(Pruning::Archive),
            "full" => Ok(Pruning::Full),
            "pruned" => Ok(Pruning::Pruned {
                keep_blocks: keep_blocks.ok_or("pruning mode 'pruned' needs keep_blocks")?,
            }),
            other => {
                Err(format!("unknown pruning mode '{other}' (archive, full or pruned)").into())
            }
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Pruning::Archive => "archive",
            Pruning::Full => "full",
            Pruning::Pruned { .. } => "pruned",
        }
    }

    /// 0 keeps the most, 2 the least. Databases only move towards higher ranks.
    fn rank(&self) -> u8 {
        match self {
            Pruning::Archive => 0,
            Pruning::Full => 1,
            Pruning::Pruned { .. } => 2,
        }
    }

    fn keep(&self) -> u64 {
        match self {
            Pruning::Pruned { keep_blocks } => *keep_blocks,
            _ => 0,
        }
    }

    /// A pruned node must keep enough bodies to undo the deepest reorg and mature rewards.
    pub fn validate(&self, params: &ChainParams) -> R<()> {
        if let Pruning::Pruned { keep_blocks } = self {
            let Some(window) = params.body_window() else {
                return Err(
                    "pruned mode needs a chain with a reorg depth limit (max_reorg_depth > 0)"
                        .into(),
                );
            };
            // A shorter chain with more work can lower the tip by a whole reorg, and the next
            // reorg must still be possible from there.
            let needed = window.saturating_add(params.max_reorg_depth);
            if *keep_blocks < needed {
                return Err(format!(
                    "keep_blocks {keep_blocks} is too small: this chain needs at least {needed}"
                )
                .into());
            }
        }
        Ok(())
    }
}

/// Per-process storage settings; the node sets them once at startup (`configure`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreOptions {
    pub network: String,
    pub pruning: Pruning,
}

impl Default for StoreOptions {
    fn default() -> Self {
        StoreOptions {
            network: "devnet".to_owned(),
            pruning: Pruning::Full,
        }
    }
}

static OPTIONS: OnceLock<StoreOptions> = OnceLock::new();

/// Sets the network name and pruning mode used by `shared()` stores. Call before any other use.
pub fn configure(options: StoreOptions) {
    OPTIONS.set(options).ok();
}

fn current_options() -> StoreOptions {
    OPTIONS.get().cloned().unwrap_or_default()
}

/// `chain.json` → `chain.db`; any other name gets `.db` appended.
pub fn db_path(chain_path: &Path) -> PathBuf {
    if chain_path.extension().is_some_and(|e| e == "json") {
        chain_path.with_extension("db")
    } else {
        let mut name = chain_path.as_os_str().to_owned();
        name.push(".db");
        PathBuf::from(name)
    }
}

pub fn exists(chain_path: &Path) -> bool {
    db_path(chain_path).is_file()
}

// ---- fault injection (tests) --------------------------------------------------------------------

struct Fault {
    fail_at: Option<usize>,
    steps: Cell<usize>,
}

impl Fault {
    fn none() -> Fault {
        Fault {
            fail_at: None,
            steps: Cell::new(0),
        }
    }

    /// Marks a point between two writes inside the transaction.
    fn step(&self) -> R<()> {
        let n = self.steps.get();
        self.steps.set(n + 1);
        if self.fail_at == Some(n) {
            return Err(format!("injected failure at step {n}").into());
        }
        Ok(())
    }
}

// ---- account rows and the incremental digest ---------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    balance: u64,
    nonce: u64,
    /// Always 3. Kept so that the row layout, and with it the digest, stays as it was.
    flags: u8,
}

impl Row {
    fn encode(&self) -> [u8; 17] {
        let mut out = [0u8; 17];
        out[..8].copy_from_slice(&self.balance.to_le_bytes());
        out[8..16].copy_from_slice(&self.nonce.to_le_bytes());
        out[16] = self.flags;
        out
    }

    fn decode(bytes: &[u8]) -> R<Row> {
        if bytes.len() != 17 {
            return Err("corrupt account row".into());
        }
        Ok(Row {
            balance: u64::from_le_bytes(bytes[..8].try_into()?),
            nonce: u64::from_le_bytes(bytes[8..16].try_into()?),
            flags: bytes[16],
        })
    }

    fn of(chain: &Chain, address: &Address) -> Option<Row> {
        let (balance, nonce) = decode_value(&chain.state.get(address)?);
        Some(Row {
            balance,
            nonce,
            flags: 3,
        })
    }

    fn leaf(&self, address: &[u8]) -> [u8; 32] {
        let mut data = DIGEST_DOMAIN.to_vec();
        data.extend_from_slice(address);
        data.extend_from_slice(&self.encode());
        sha256(&data)
    }
}

fn add256(acc: &mut [u8; 32], x: &[u8; 32]) {
    let mut carry = 0u16;
    for i in 0..32 {
        let sum = acc[i] as u16 + x[i] as u16 + carry;
        acc[i] = sum as u8;
        carry = sum >> 8;
    }
}

fn sub256(acc: &mut [u8; 32], x: &[u8; 32]) {
    let mut borrow = 0i16;
    for i in 0..32 {
        let mut diff = acc[i] as i16 - x[i] as i16 - borrow;
        borrow = 0;
        if diff < 0 {
            diff += 256;
            borrow = 1;
        }
        acc[i] = diff as u8;
    }
}

fn tx_addresses(tx: &Transaction) -> Vec<Address> {
    match tx {
        Transaction::Transfer(t) if t.from == t.to => vec![t.from],
        Transaction::Transfer(t) => vec![t.from, t.to],
        Transaction::Coinbase(c) => vec![c.to],
        Transaction::Genesis(g) => vec![g.to],
    }
}

/// What a list shows of a transaction. It is also the row of the address index, so that a
/// history needs no block bodies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub hash: [u8; 32],
    /// `KIND_TRANSFER`, `KIND_COINBASE` or `KIND_GENESIS`.
    pub kind: u8,
    /// Only transfers have a sender.
    pub from: Address,
    pub to: Address,
    pub amount: u64,
    pub fee: u64,
    pub nonce: u64,
}

/// Number of transactions and encoded bytes.
pub type BlockSize = (u32, usize);

pub struct HistoryRow {
    pub height: u64,
    pub position: u32,
    pub summary: Summary,
}

impl Summary {
    pub fn of(tx: &Transaction) -> Summary {
        let (kind, from, to, amount, fee, nonce) = match tx {
            Transaction::Transfer(t) => (KIND_TRANSFER, t.from, t.to, t.amount, t.fee, t.nonce),
            Transaction::Coinbase(c) => (KIND_COINBASE, [0; 32], c.to, c.amount, 0, 0),
            Transaction::Genesis(g) => (KIND_GENESIS, [0; 32], g.to, g.amount, 0, 0),
        };
        Summary {
            hash: tx.hash(),
            kind,
            from,
            to,
            amount,
            fee,
            nonce,
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = self.hash.to_vec();
        out.push(self.kind);
        out.extend_from_slice(&self.from);
        out.extend_from_slice(&self.to);
        for number in [self.amount, self.fee, self.nonce] {
            out.extend_from_slice(&number.to_le_bytes());
        }
        out
    }

    fn decode(bytes: &[u8]) -> Option<Summary> {
        let mut reader = Reader::new(bytes);
        let summary = Summary {
            hash: reader.array().ok()?,
            kind: reader.u8().ok()?,
            from: reader.array().ok()?,
            to: reader.array().ok()?,
            amount: reader.u64().ok()?,
            fee: reader.u64().ok()?,
            nonce: reader.u64().ok()?,
        };
        reader.finish().ok()?;
        Some(summary)
    }
}

fn addr_key(address: &Address, height: u64, position: u32) -> [u8; 44] {
    let mut key = [0u8; 44];
    key[..32].copy_from_slice(address);
    key[32..40].copy_from_slice(&height.to_be_bytes());
    key[40..].copy_from_slice(&position.to_be_bytes());
    key
}

fn meta_bytes<T: ReadableTable<&'static str, &'static [u8]>>(
    table: &T,
    key: &str,
) -> R<Option<Vec<u8>>> {
    Ok(table.get(key)?.map(|guard| guard.value().to_vec()))
}

fn meta_u64<T: ReadableTable<&'static str, &'static [u8]>>(table: &T, key: &str) -> R<Option<u64>> {
    match meta_bytes(table, key)? {
        Some(bytes) => Ok(Some(u64::from_le_bytes(
            bytes
                .try_into()
                .map_err(|_| format!("corrupt meta value '{key}'"))?,
        ))),
        None => Ok(None),
    }
}

fn meta_u32<T: ReadableTable<&'static str, &'static [u8]>>(table: &T, key: &str) -> R<Option<u32>> {
    match meta_bytes(table, key)? {
        Some(bytes) => Ok(Some(u32::from_le_bytes(
            bytes
                .try_into()
                .map_err(|_| format!("corrupt meta value '{key}'"))?,
        ))),
        None => Ok(None),
    }
}

// ---- the store -----------------------------------------------------------------------------------

pub struct Store {
    db: Database,
    options: StoreOptions,
}

fn builder() -> Builder {
    let mut builder = Builder::new();
    // One writer (the node) plus any number of read-only handles in other processes, so
    // `status` and `validate` work while a node is running.
    builder.set_concurrency_mode(ConcurrencyMode::SingleWriter);
    // The default page cache grows to 1 GiB, more than everything else a node holds.
    builder.set_cache_size(CACHE_BYTES);
    builder
}

impl Store {
    /// Opens the database for writing with default options (tests).
    #[cfg(test)]
    pub fn open(path: &Path) -> R<Store> {
        Store::open_with(path, StoreOptions::default())
    }

    pub fn open_with(path: &Path, options: StoreOptions) -> R<Store> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let db = builder().create(path).map_err(|e| match e {
            DatabaseError::DatabaseAlreadyOpen => {
                format!(
                    "another node is already running on this data: {}",
                    path.display()
                )
            }
            e => format!("cannot open chain database {}: {e}", path.display()),
        })?;
        Ok(Store { db, options })
    }

    pub fn save(&self, chain: &Chain) -> R<()> {
        self.save_inner(chain, &Fault::none())
    }

    /// Moves the database towards less history (`archive` → `full` → `pruned`) in one
    /// transaction. Going back is refused: pruned data cannot be restored locally.
    pub fn set_pruning(&self, target: Pruning) -> R<()> {
        let wtx = self.db.begin_write()?;
        {
            let mut meta = wtx.open_table(META)?;
            let mut bodies = wtx.open_table(BODIES)?;
            let canonical = wtx.open_table(CANONICAL)?;
            let mut tx_index = wtx.open_table(TX_INDEX)?;
            let mut addr_index = wtx.open_table(ADDR_INDEX)?;
            let params: ChainParams = serde_json::from_slice(
                &meta_bytes(&meta, "params")?.ok_or("not a chain database (no parameters)")?,
            )?;
            target.validate(&params)?;
            let mode = meta_bytes(&meta, "pruning_mode")?
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_else(|| "full".to_owned());
            let stored = Pruning::parse(&mode, Some(meta_u64(&meta, "keep_blocks")?.unwrap_or(0)))?;
            if target.rank() < stored.rank() {
                return Err(format!(
                    "cannot go from '{}' back to '{}': pruned history cannot be restored, resync instead",
                    stored.name(),
                    target.name()
                )
                .into());
            }
            if target.rank() >= 1 {
                addr_index.retain(|_, _| false)?;
            }
            if let Pruning::Pruned { keep_blocks } = target {
                let tip = meta_u64(&meta, "tip_height")?.ok_or("meta tip_height missing")?;
                let from = meta_u64(&meta, "pruned_below")?.unwrap_or(0);
                let below = prune_bodies(
                    &canonical,
                    &mut bodies,
                    &mut tx_index,
                    &mut addr_index,
                    from,
                    tip.saturating_sub(keep_blocks),
                )?;
                meta.insert("pruned_below", &below.to_le_bytes()[..])?;
            }
            meta.insert("pruning_mode", target.name().as_bytes())?;
            meta.insert("keep_blocks", &target.keep().to_le_bytes()[..])?;
        }
        wtx.commit()?;
        Ok(())
    }

    pub fn load(&self, mode: VerifyMode) -> R<Chain> {
        load_from(&self.db, mode, Some(&self.options))
    }

    /// The transactions of a stored block; `None` if the block is unknown or was pruned.
    pub fn read_body(&self, hash: &[u8; 32]) -> R<Option<Vec<Transaction>>> {
        let bodies = self.db.begin_read()?.open_table(BODIES)?;
        let Some(body) = bodies.get(&hash[..])? else {
            return Ok(None);
        };
        Ok(Some(decode_transactions(body.value())?))
    }

    /// Where a transaction was confirmed: (height, position in block).
    pub fn find_tx(&self, hash: &[u8; 32]) -> R<Option<(u64, u32)>> {
        let rtx = self.db.begin_read()?;
        let table = rtx.open_table(TX_INDEX)?;
        Ok(match table.get(&hash[..])? {
            Some(guard) => {
                let v = guard.value();
                Some((
                    u64::from_le_bytes(v[..8].try_into()?),
                    u32::from_le_bytes(v[8..12].try_into()?),
                ))
            }
            None => None,
        })
    }

    /// Whether this node can list the transactions of an address.
    pub fn keeps_address_history(&self) -> bool {
        self.options.pruning == Pruning::Archive
    }

    /// Transactions touching an address, newest first, at most `limit`. `before` is the height
    /// and position of the last row already known.
    pub fn address_history(
        &self,
        address: &Address,
        before: Option<(u64, u32)>,
        limit: usize,
    ) -> R<Vec<HistoryRow>> {
        let rtx = self.db.begin_read()?;
        let table = rtx.open_table(ADDR_INDEX)?;
        let low = addr_key(address, 0, 0);
        let (height, position) = before.unwrap_or((u64::MAX, u32::MAX));
        let high = addr_key(address, height, position);
        let mut out = Vec::new();
        for item in table.range(&low[..]..&high[..])?.rev().take(limit) {
            let (key, value) = item?;
            let key = key.value();
            out.push(HistoryRow {
                height: u64::from_be_bytes(key[32..40].try_into()?),
                position: u32::from_be_bytes(key[40..44].try_into()?),
                summary: Summary::decode(value.value()).ok_or("corrupt index row")?,
            });
        }
        Ok(out)
    }

    /// Number of transactions and encoded bytes of a stored body, without decoding it.
    pub fn body_size(&self, hash: &[u8; 32]) -> R<Option<BlockSize>> {
        let rtx = self.db.begin_read()?;
        let table = rtx.open_table(BODIES)?;
        let Some(body) = table.get(&hash[..])? else {
            return Ok(None);
        };
        let bytes = body.value();
        let count = bytes.first_chunk().ok_or("corrupt block body")?;
        Ok(Some((u32::from_le_bytes(*count), bytes.len())))
    }

    fn save_inner(&self, chain: &Chain, fault: &Fault) -> R<()> {
        let tip_height = chain.height()?;
        let genesis_hash = chain.genesis_hash();
        let hash_at = |height: u64| -> R<[u8; 32]> {
            let entry = chain.headers.get(height).ok_or("chain has a gap")?;
            Ok(entry.hash)
        };
        let wtx = self.db.begin_write()?;
        {
            let mut meta = wtx.open_table(META)?;
            let mut headers = wtx.open_table(HEADERS)?;
            let mut bodies = wtx.open_table(BODIES)?;
            let mut canonical = wtx.open_table(CANONICAL)?;
            let mut accounts = wtx.open_table(ACCOUNTS)?;
            let mut tx_index = wtx.open_table(TX_INDEX)?;
            let mut addr_index = wtx.open_table(ADDR_INDEX)?;

            self.options.pruning.validate(&chain.params)?;
            let stored_tip = meta_u64(&meta, "tip_height")?;
            let mut touched: BTreeSet<Address> = BTreeSet::new();
            let mut digest = [0u8; 32];
            let ancestor: Option<u64>;
            match stored_tip {
                None => {
                    ancestor = None;
                    meta.insert("schema_version", &SCHEMA_VERSION.to_le_bytes()[..])?;
                    meta.insert("chain_id", chain.chain_id.as_bytes())?;
                    meta.insert(
                        "protocol_version",
                        &chain.protocol_version.to_le_bytes()[..],
                    )?;
                    meta.insert("genesis_hash", &genesis_hash[..])?;
                    meta.insert("coin", serde_json::to_vec(&chain.coin)?.as_slice())?;
                    meta.insert("params", serde_json::to_vec(&chain.params)?.as_slice())?;
                    meta.insert("network", self.options.network.as_bytes())?;
                    meta.insert("pruning_mode", self.options.pruning.name().as_bytes())?;
                    meta.insert(
                        "keep_blocks",
                        &self.options.pruning.keep().to_le_bytes()[..],
                    )?;
                    meta.insert("pruned_below", &0u64.to_le_bytes()[..])?;
                    touched.extend(chain.state.accounts().iter().map(|(address, _)| *address));
                }
                Some(stored_tip) => {
                    check_identity(&meta, chain, &genesis_hash)?;
                    check_options(&meta, &self.options)?;
                    digest = meta_bytes(&meta, "state_digest")?
                        .and_then(|b| b.try_into().ok())
                        .ok_or("stored state digest is missing")?;
                    // Highest height at which the stored and the new chain agree.
                    let mut height = stored_tip.min(tip_height);
                    loop {
                        let stored = canonical
                            .get(height)?
                            .map(|g| g.value().to_vec())
                            .ok_or("stored chain has a gap")?;
                        if stored[..] == hash_at(height)?[..] {
                            break;
                        }
                        if height == 0 {
                            return Err("chain does not share the stored genesis".into());
                        }
                        height -= 1;
                    }
                    ancestor = Some(height);
                    // Blocks the new chain no longer contains.
                    for removed in height + 1..=stored_tip {
                        let hash = canonical
                            .remove(removed)?
                            .map(|g| g.value().to_vec())
                            .ok_or("stored chain has a gap")?;
                        let txs: Vec<Transaction> = {
                            let body = bodies
                                .remove(&hash[..])?
                                .ok_or("stored block body missing")?;
                            decode_transactions(body.value())?
                        };
                        headers.remove(&hash[..])?;
                        for (position, tx) in txs.iter().enumerate() {
                            tx_index.remove(&tx.hash()[..])?;
                            for address in tx_addresses(tx) {
                                addr_index
                                    .remove(&addr_key(&address, removed, position as u32)[..])?;
                                touched.insert(address);
                            }
                        }
                    }
                    fault.step()?;
                }
            }

            // Blocks that are new relative to the store.
            let first_new = ancestor.map_or(0, |a| a + 1);
            for height in first_new..=tip_height {
                let header = chain.header(height).ok_or("chain has a gap")?;
                let hash = hash_at(height)?;
                headers.insert(&hash[..], header.encode().as_slice())?;
                canonical.insert(height, &hash[..])?;
                if height >= 1 && height < chain.pruned_below {
                    continue; // header-only block of a pruned in-memory chain
                }
                let transactions = chain
                    .body(height)
                    .ok_or_else(|| format!("transactions of unsaved block {height} are gone"))?;
                bodies.insert(&hash[..], encode_transactions(transactions).as_slice())?;
                for (position, tx) in transactions.iter().enumerate() {
                    let mut value = [0u8; 12];
                    value[..8].copy_from_slice(&height.to_le_bytes());
                    value[8..].copy_from_slice(&(position as u32).to_le_bytes());
                    let summary = Summary::of(tx);
                    tx_index.insert(&summary.hash[..], &value[..])?;
                    let row = summary.encode();
                    for address in tx_addresses(tx) {
                        if self.options.pruning == Pruning::Archive {
                            addr_index.insert(
                                &addr_key(&address, height, position as u32)[..],
                                &row[..],
                            )?;
                        }
                        touched.insert(address);
                    }
                }
                fault.step()?;
            }

            // Rewards that matured in the new or in the removed blocks belong to older blocks.
            // The new chain can be the shorter one, so both tips count.
            let highest_tip = tip_height.max(stored_tip.unwrap_or(0));
            if let Some(ancestor) = ancestor {
                let maturity = chain.params.coinbase_maturity;
                let low = (ancestor + 1).saturating_sub(maturity).max(1);
                for height in low..=ancestor {
                    if height + maturity > highest_tip {
                        break; // matured on neither chain
                    }
                    let body = chain
                        .body(height)
                        .ok_or_else(|| format!("transactions of block {height} are missing"))?;
                    if let Some(Transaction::Coinbase(cb)) = body.first() {
                        touched.insert(cb.to);
                    }
                }
            }

            // State: rewrite only the accounts that can have changed.
            for address in &touched {
                let old = accounts
                    .get(&address[..])?
                    .map(|g| Row::decode(g.value()))
                    .transpose()?;
                let new = Row::of(chain, address);
                if old == new {
                    continue;
                }
                if let Some(old) = old {
                    sub256(&mut digest, &old.leaf(address));
                }
                match new {
                    Some(new) => {
                        add256(&mut digest, &new.leaf(address));
                        accounts.insert(&address[..], &new.encode()[..])?;
                    }
                    None => {
                        accounts.remove(&address[..])?;
                    }
                }
                fault.step()?;
            }

            if let Pruning::Pruned { keep_blocks } = self.options.pruning {
                let stored = meta_u64(&meta, "pruned_below")?
                    .unwrap_or(0)
                    .max(chain.pruned_below);
                let below = prune_bodies(
                    &canonical,
                    &mut bodies,
                    &mut tx_index,
                    &mut addr_index,
                    stored,
                    tip_height.saturating_sub(keep_blocks),
                )?;
                meta.insert("pruned_below", &below.to_le_bytes()[..])?;
                meta.insert("keep_blocks", &keep_blocks.to_le_bytes()[..])?;
                fault.step()?;
            }
            let tip_hash = hash_at(tip_height)?;
            meta.insert("tip_height", &tip_height.to_le_bytes()[..])?;
            meta.insert("tip_hash", &tip_hash[..])?;
            meta.insert("state_digest", &digest[..])?;
            fault.step()?;
        }
        wtx.commit()?;
        Ok(())
    }
}

fn check_identity<T: ReadableTable<&'static str, &'static [u8]>>(
    meta: &T,
    chain: &Chain,
    genesis_hash: &[u8; 32],
) -> R<()> {
    let stored_chain_id = meta_bytes(meta, "chain_id")?.unwrap_or_default();
    let stored_version = meta_u32(meta, "protocol_version")?;
    let stored_genesis = meta_bytes(meta, "genesis_hash")?.unwrap_or_default();
    if stored_chain_id != chain.chain_id.as_bytes()
        || stored_version != Some(chain.protocol_version)
        || stored_genesis[..] != genesis_hash[..]
    {
        return Err(
            "the database belongs to a different network (chain id, protocol version or genesis)"
                .into(),
        );
    }
    Ok(())
}

/// Refuses a database that belongs to another network or whose pruning mode differs from the
/// configured one (changing it is an explicit `db prune`, and only towards less history).
fn check_options<T: ReadableTable<&'static str, &'static [u8]>>(
    meta: &T,
    options: &StoreOptions,
) -> R<()> {
    if let Some(network) = meta_bytes(meta, "network")?
        && network != options.network.as_bytes()
    {
        return Err(format!(
            "this database is for network '{}', the node is configured for '{}'",
            String::from_utf8_lossy(&network),
            options.network
        )
        .into());
    }
    let mode = meta_bytes(meta, "pruning_mode")?
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_else(|| "full".to_owned());
    let keep = meta_u64(meta, "keep_blocks")?.unwrap_or(0);
    let stored = Pruning::parse(&mode, Some(keep))?;
    if stored.rank() != options.pruning.rank() {
        let hint = if options.pruning.rank() > stored.rank() {
            "run 'db prune' to reduce it explicitly"
        } else {
            "history that was pruned cannot be restored; resync into a new data directory"
        };
        return Err(format!(
            "this database is in '{}' mode but the node is configured for '{}': {hint}",
            stored.name(),
            options.pruning.name()
        )
        .into());
    }
    Ok(())
}

/// Deletes the bodies (and index rows) of heights in `[from, below)`; returns the new bound.
fn prune_bodies(
    canonical: &redb::Table<u64, &[u8]>,
    bodies: &mut redb::Table<&[u8], &[u8]>,
    tx_index: &mut redb::Table<&[u8], &[u8]>,
    addr_index: &mut redb::Table<&[u8], &[u8]>,
    from: u64,
    below: u64,
) -> R<u64> {
    for height in from.max(1)..below {
        let Some(hash) = canonical.get(height)?.map(|g| g.value().to_vec()) else {
            break;
        };
        let Some(body) = bodies.remove(&hash[..])?.map(|g| g.value().to_vec()) else {
            continue;
        };
        let txs = decode_transactions(&body)?;
        for (position, tx) in txs.iter().enumerate() {
            tx_index.remove(&tx.hash()[..])?;
            for address in tx_addresses(tx) {
                addr_index.remove(&addr_key(&address, height, position as u32)[..])?;
            }
        }
    }
    Ok(from.max(below))
}

fn load_from<D: ReadableDatabase>(
    db: &D,
    mode: VerifyMode,
    options: Option<&StoreOptions>,
) -> R<Chain> {
    let rtx = db.begin_read()?;
    let meta = rtx
        .open_table(META)
        .map_err(|_| "not a chain database (no metadata)")?;
    let schema =
        meta_u32(&meta, "schema_version")?.ok_or("not a chain database (no schema version)")?;
    if schema > SCHEMA_VERSION {
        return Err(format!(
            "database schema {schema} is newer than this node understands ({SCHEMA_VERSION}); upgrade the node"
        )
        .into());
    }
    refuse_retired(schema)?;
    if schema < SCHEMA_VERSION {
        return Err(format!(
            "database schema {schema} is older than {SCHEMA_VERSION}; migrate it before starting"
        )
        .into());
    }
    if let Some(options) = options {
        check_options(&meta, options)?;
    }
    let pruned_below = meta_u64(&meta, "pruned_below")?.unwrap_or(0);
    if pruned_below > 0 && mode == VerifyMode::Replay {
        return Err("a full replay needs every block body, but this database is pruned".into());
    }
    let chain_id =
        String::from_utf8(meta_bytes(&meta, "chain_id")?.ok_or("meta chain_id missing")?)?;
    let protocol_version =
        meta_u32(&meta, "protocol_version")?.ok_or("meta protocol_version missing")?;
    let tip_height = meta_u64(&meta, "tip_height")?.ok_or("meta tip_height missing")?;
    let tip_hash = meta_bytes(&meta, "tip_hash")?.ok_or("meta tip_hash missing")?;
    let expected_digest: [u8; 32] = meta_bytes(&meta, "state_digest")?
        .and_then(|b| b.try_into().ok())
        .ok_or("meta state_digest missing")?;
    let coin: CoinMetadata =
        serde_json::from_slice(&meta_bytes(&meta, "coin")?.ok_or("meta coin missing")?)?;
    let params: ChainParams =
        serde_json::from_slice(&meta_bytes(&meta, "params")?.ok_or("meta params missing")?)?;

    let canonical = rtx.open_table(CANONICAL)?;
    let headers = rtx.open_table(HEADERS)?;
    let bodies = rtx.open_table(BODIES)?;
    if canonical.len()? != tip_height + 1 {
        return Err("stored chain is incomplete (block count does not match the tip)".into());
    }
    // Older bodies stay on disk: a running node needs only the ones a reorg can reach.
    let window_start = params
        .body_window()
        .map_or(1, |window| (tip_height + 1).saturating_sub(window).max(1))
        .max(pruned_below);
    let read_body = |hash: &[u8]| -> R<Vec<Transaction>> {
        let body = bodies.get(hash)?.ok_or("stored block body missing")?;
        Ok(decode_transactions(body.value())?)
    };
    let mut chain_headers = HeaderChain::default();
    let mut recent: BTreeMap<u64, Arc<Vec<Transaction>>> = BTreeMap::new();
    for item in canonical.iter()? {
        let (height, hash) = item?;
        let (height, hash) = (height.value(), hash.value().to_vec());
        if height != chain_headers.len() {
            return Err("stored chain has a gap".into());
        }
        let header: BlockHeader = decode(
            headers
                .get(&hash[..])?
                .ok_or("stored header missing")?
                .value(),
            Reader::header,
        )?;
        if header.hash()[..] != hash[..] || header.index != height {
            return Err(format!("stored block {height} does not match its hash").into());
        }
        if let Some(previous) = chain_headers.last()
            && header.prev_hash != previous.hash
        {
            return Err(format!("stored block {height} does not link to its parent").into());
        }
        if height == 0 || height >= window_start {
            recent.insert(height, Arc::new(read_body(&hash)?));
        }
        chain_headers.push(header);
    }
    if chain_headers.last().map(|entry| entry.hash.to_vec()) != Some(tip_hash) {
        return Err("stored tip does not match the metadata".into());
    }

    let accounts = rtx.open_table(ACCOUNTS)?;
    let mut state = StateTree::new();
    let mut digest = [0u8; 32];
    for item in accounts.iter()? {
        let (key, value) = item?;
        let address: Address = key.value().try_into().map_err(|_| "corrupt account key")?;
        let row = Row::decode(value.value())?;
        add256(&mut digest, &row.leaf(&address));
        state.set(address, account_value(row.balance, row.nonce));
    }
    if digest != expected_digest {
        return Err("stored account state does not match its digest (database is damaged)".into());
    }

    // Validates the genesis block against the stored parameters, then adopts the stored state.
    let genesis = Block {
        header: chain_headers
            .get(0)
            .ok_or("stored chain is empty")?
            .header
            .clone(),
        transactions: recent[&0].to_vec(),
    };
    let mut chain = Chain::new_with_coin(chain_id, protocol_version, genesis, coin, params)?;
    let mut replayed = chain.clone();
    // Checks the root of the loaded accounts against the tip header's `state_root`.
    chain.restore(chain_headers, recent, state, pruned_below)?;

    if mode == VerifyMode::Replay {
        // One body at a time, so that checking a long chain needs no more memory than running it.
        for height in 1..=tip_height {
            let entry = chain.headers.get(height).ok_or("stored chain has a gap")?;
            replayed.add_block(Block {
                header: entry.header.clone(),
                transactions: read_body(&entry.hash)?,
            })?;
            replayed.release_saved_bodies();
        }
        if replayed.state_root() != chain.state_root() {
            return Err("replaying the blocks gives a different state than the stored one".into());
        }
    }
    Ok(chain)
}

/// Schema 1 belongs to chains of protocol version 4 and older. Their transfers lack the second
/// signature, so there is nothing to convert.
fn refuse_retired(schema: u32) -> R<()> {
    if schema > 1 {
        return Ok(());
    }
    Err(
        "this database holds a chain from before protocol version 5, which cannot be continued; \
         start with a new data directory (the old one is neither converted nor deleted)"
            .into(),
    )
}

/// One schema migration step: upgrades the database from `from` to `from + 1` inside the
/// transaction it is given; the version bump is committed in the same transaction.
pub type MigrationStep = fn(&redb::WriteTransaction) -> R<()>;

/// Steps from older schemas to `SCHEMA_VERSION`, keyed by the version they upgrade from.
/// Empty while schema 2 is the only one that can be read.
pub const MIGRATIONS: &[(u32, MigrationStep)] = &[];

fn read_schema(db: &Database) -> R<u32> {
    let rtx = db.begin_read()?;
    let meta = rtx
        .open_table(META)
        .map_err(|_| "not a chain database (no metadata)")?;
    meta_u32(&meta, "schema_version")?
        .ok_or_else(|| "not a chain database (no schema version)".into())
}

/// Applies `steps` one at a time until `target`. Each step is atomic together with its version
/// bump, so an interrupted migration resumes at the last completed step. Returns (from, to).
pub fn run_migrations(db: &Database, target: u32, steps: &[(u32, MigrationStep)]) -> R<(u32, u32)> {
    let start = read_schema(db)?;
    if start > target {
        return Err(format!(
            "database schema {start} is newer than this node understands ({target})"
        )
        .into());
    }
    let mut version = start;
    while version < target {
        let (_, step) = steps
            .iter()
            .find(|(from, _)| *from == version)
            .ok_or_else(|| format!("no migration from schema {version}"))?;
        let wtx = db.begin_write()?;
        step(&wtx)?;
        {
            let mut meta = wtx.open_table(META)?;
            meta.insert("schema_version", &(version + 1).to_le_bytes()[..])?;
        }
        wtx.commit()?;
        version += 1;
    }
    Ok((start, version))
}

/// `db migrate`: brings a database up to the schema this node understands.
pub fn migrate(chain_path: &Path) -> R<(u32, u32)> {
    let path = db_path(chain_path);
    let store = Store::open_with(&path, StoreOptions::default())?;
    refuse_retired(read_schema(&store.db)?)?;
    run_migrations(&store.db, SCHEMA_VERSION, MIGRATIONS)
}

/// Copies a database into a new file, table by table from one read snapshot, so the copy is
/// consistent even if the source is being written. Both ends are checked by loading them.
pub fn backup(chain_path: &Path, to: &Path) -> R<()> {
    let target = db_path(to);
    if target.exists() {
        return Err(format!("{} already exists", target.display()).into());
    }
    load_read_only(chain_path, VerifyMode::Normal)?;
    let result = copy_database(&db_path(chain_path), &target)
        .and_then(|()| load_read_only(to, VerifyMode::Normal).map(|_| ()));
    if result.is_err() {
        std::fs::remove_file(&target).ok();
    }
    result
}

fn copy_database(source: &Path, target: &Path) -> R<()> {
    fn copy<K: redb::Key + 'static, V: redb::Value + 'static>(
        from: &redb::ReadTransaction,
        to: &redb::WriteTransaction,
        table: TableDefinition<K, V>,
    ) -> R<()> {
        let rows = from.open_table(table)?;
        let mut copied = to.open_table(table)?;
        for row in rows.iter()? {
            let (key, value) = row?;
            copied.insert(key.value(), value.value())?;
        }
        Ok(())
    }
    let from = builder().open_read_only(source)?.begin_read()?;
    let database = builder().create(target)?;
    let to = database.begin_write()?;
    copy(&from, &to, META)?;
    copy(&from, &to, HEADERS)?;
    copy(&from, &to, BODIES)?;
    copy(&from, &to, CANONICAL)?;
    copy(&from, &to, ACCOUNTS)?;
    copy(&from, &to, TX_INDEX)?;
    copy(&from, &to, ADDR_INDEX)?;
    to.commit()?;
    Ok(())
}

/// What `db info` reports.
#[derive(Debug)]
pub struct DbInfo {
    pub schema_version: u32,
    pub network: String,
    pub chain_id: String,
    pub protocol_version: u32,
    pub tip_height: u64,
    pub tip_hash: String,
    pub pruning: String,
    pub keep_blocks: u64,
    pub pruned_below: u64,
    pub block_bodies: u64,
    pub tx_index_rows: u64,
    pub addr_index_rows: u64,
    pub file_bytes: u64,
}

pub fn read_info(chain_path: &Path) -> R<DbInfo> {
    let path = db_path(chain_path);
    let db = builder()
        .open_read_only(&path)
        .map_err(|e| format!("cannot open chain database {}: {e}", path.display()))?;
    let rtx = db.begin_read()?;
    let meta = rtx
        .open_table(META)
        .map_err(|_| "not a chain database (no metadata)")?;
    let text = |key: &str| -> R<String> {
        Ok(meta_bytes(&meta, key)?
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default())
    };
    Ok(DbInfo {
        schema_version: meta_u32(&meta, "schema_version")?.unwrap_or(0),
        network: text("network")?,
        chain_id: text("chain_id")?,
        protocol_version: meta_u32(&meta, "protocol_version")?.unwrap_or(0),
        tip_height: meta_u64(&meta, "tip_height")?.unwrap_or(0),
        tip_hash: hex::encode(meta_bytes(&meta, "tip_hash")?.unwrap_or_default()),
        pruning: {
            let mode = text("pruning_mode")?;
            if mode.is_empty() {
                "full".to_owned()
            } else {
                mode
            }
        },
        keep_blocks: meta_u64(&meta, "keep_blocks")?.unwrap_or(0),
        pruned_below: meta_u64(&meta, "pruned_below")?.unwrap_or(0),
        block_bodies: rtx.open_table(BODIES)?.len()?,
        tx_index_rows: rtx.open_table(TX_INDEX)?.len()?,
        addr_index_rows: rtx.open_table(ADDR_INDEX)?.len()?,
        file_bytes: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
    })
}

/// Loads read-only; works while a node holds the database open for writing.
pub fn load_read_only(chain_path: &Path, mode: VerifyMode) -> R<Chain> {
    let path = db_path(chain_path);
    let db = builder()
        .open_read_only(&path)
        .map_err(|e| format!("cannot open chain database {}: {e}", path.display()))?;
    load_from(&db, mode, None)
}

// ---- process-wide writers ------------------------------------------------------------------------

static STORES: OnceLock<Mutex<HashMap<PathBuf, Arc<Store>>>> = OnceLock::new();

/// The writer for a data path; opened once per process.
pub fn shared(chain_path: &Path) -> R<Arc<Store>> {
    open_shared(chain_path, current_options())
}

/// Like `shared`, with the options for the first call.
pub fn open_shared(chain_path: &Path, options: StoreOptions) -> R<Arc<Store>> {
    let path = db_path(chain_path);
    let mut stores = STORES.get_or_init(Default::default).lock().unwrap();
    if let Some(store) = stores.get(&path) {
        return Ok(Arc::clone(store));
    }
    let store = Arc::new(Store::open_with(&path, options)?);
    stores.insert(path, Arc::clone(&store));
    Ok(store)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use weyachain::Keypair;
    use weyachain::chain::genesis_block;

    const PARAMS: ChainParams = ChainParams {
        block_reward: 50,
        min_fee: 0,
        coinbase_maturity: 2,
        target_block_time: 30,
        retarget_interval: 0,
        max_block_transactions: 100,
        max_block_bytes: 2 * 1024 * 1024,
        max_reorg_depth: 0,
    };

    fn coin() -> CoinMetadata {
        CoinMetadata {
            name: "Store Test Coin".into(),
            symbol: "STC".into(),
            decimals: 2,
        }
    }

    fn fresh_chain(id: &str, funded: &Keypair) -> Chain {
        let genesis = genesis_block(0, vec![(funded.address(), 100_000)], &coin(), PARAMS).unwrap();
        Chain::new_with_coin(
            id.into(),
            weyachain::PROTOCOL_VERSION,
            genesis,
            coin(),
            PARAMS,
        )
        .unwrap()
    }

    /// Appends one block carrying a transfer from `from` to a new address.
    pub(crate) fn grow(chain: &mut Chain, from: &Keypair, miner: u8) {
        let nonce = chain.nonce(&from.address());
        let tx = Transaction::transfer(
            &chain.chain_id,
            weyachain::PROTOCOL_VERSION,
            from,
            [(chain.headers.len() % 250) as u8 + 3; 32],
            7 + miner as u64,
            0,
            nonce,
        );
        let block = crate::make_block(chain, [miner; 32], vec![tx]).unwrap();
        chain.add_block(block).unwrap();
    }

    fn archive_options() -> StoreOptions {
        StoreOptions {
            network: "devnet".into(),
            pruning: Pruning::Archive,
        }
    }

    pub(crate) fn temp_db(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bc-store-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("chain.db");
        std::fs::remove_file(&path).ok();
        path
    }

    fn same_state(a: &Chain, b: &Chain) {
        assert_eq!(a.headers.len(), b.headers.len());
        for height in 0..a.headers.len() {
            let hash = |chain: &Chain| chain.headers.get(height).unwrap().hash;
            assert_eq!(hash(a), hash(b));
            if let (Some(x), Some(y)) = (a.body(height), b.body(height)) {
                assert_eq!(x, y);
            }
        }
        assert_eq!(a.state.accounts(), b.state.accounts());
        assert_eq!(a.chain_id, b.chain_id);
        assert_eq!(a.params, b.params);
    }

    #[test]
    fn incremental_saves_load_back_identically_and_pass_a_full_replay() {
        let funded = Keypair::from_seed([21; 32]);
        let path = temp_db("incremental");
        let mut chain = fresh_chain("store-inc", &funded);
        {
            let store = Store::open_with(&path, archive_options()).unwrap();
            store.save(&chain).unwrap(); // genesis
            for round in 0..14u8 {
                grow(&mut chain, &funded, round % 3 + 1);
                store.save(&chain).unwrap();
            }
        }
        let store = Store::open_with(&path, archive_options()).unwrap(); // "restart"
        let loaded = store.load(VerifyMode::Normal).unwrap();
        same_state(&chain, &loaded);
        let replayed = store.load(VerifyMode::Replay).unwrap();
        same_state(&chain, &replayed);

        // indexes: the transfer in block 5, and the funded address' history
        let Transaction::Transfer(t) = &chain.block(5).unwrap().transactions[1] else {
            panic!("expected a transfer")
        };
        assert_eq!(
            store
                .find_tx(&chain.block(5).unwrap().transactions[1].hash())
                .unwrap(),
            Some((5, 1))
        );
        let mut history = store.address_history(&t.from, None, 10).unwrap();
        assert_eq!(history.len(), 10);
        let last = history.last().map(|row| (row.height, row.position));
        history.extend(store.address_history(&t.from, last, 10).unwrap());
        assert_eq!(history.len(), 14 + 1); // 14 transfers + the genesis allocation
        for row in &history {
            let block = chain.block(row.height).unwrap();
            let tx = &block.transactions[row.position as usize];
            assert_eq!(row.summary, Summary::of(tx));
        }
        let place = |row: &HistoryRow| (row.height, row.position);
        assert!(history.windows(2).all(|w| place(&w[0]) > place(&w[1])));
        assert_eq!(store.find_tx(&[9; 32]).unwrap(), None);
    }

    #[test]
    fn a_reorg_rewrites_only_what_differs_and_forgets_the_old_branch() {
        let funded = Keypair::from_seed([22; 32]);
        let path = temp_db("reorg");
        let base = fresh_chain("store-reorg", &funded);
        let mut mine = base.clone();
        for _ in 0..3 {
            grow(&mut mine, &funded, 1);
        }
        let mut theirs = base;
        for _ in 0..5 {
            grow(&mut theirs, &funded, 2);
        }
        let store = Store::open(&path).unwrap();
        store.save(&mine).unwrap();
        let old_tx = mine.block(3).unwrap().transactions[1].hash();
        assert!(store.find_tx(&old_tx).unwrap().is_some());
        store.save(&theirs).unwrap();
        assert_eq!(
            store.find_tx(&old_tx).unwrap(),
            None,
            "orphaned tx stays indexed"
        );
        same_state(&theirs, &store.load(VerifyMode::Replay).unwrap());
        // and back to the shorter fork (e.g. a forced rollback) is also consistent
        store.save(&mine).unwrap();
        same_state(&mine, &store.load(VerifyMode::Replay).unwrap());
    }

    #[test]
    fn a_failure_at_any_point_of_a_save_leaves_the_previous_state_intact() {
        let funded = Keypair::from_seed([23; 32]);
        let mut chain = fresh_chain("store-crash", &funded);
        let path = temp_db("crash");
        let store = Store::open(&path).unwrap();
        store.save(&chain).unwrap();
        for _ in 0..4 {
            grow(&mut chain, &funded, 1);
            store.save(&chain).unwrap();
        }
        let committed = chain.clone();
        // a longer competing chain forces removals and additions in the same transaction
        let mut fork = committed.truncated(2).unwrap();
        for _ in 0..4 {
            grow(&mut fork, &funded, 9);
        }
        let counter = Fault::none();
        store.save_inner(&fork, &counter).unwrap();
        let steps = counter.steps.get();
        assert!(steps >= 4, "expected several injection points, got {steps}");
        store.save(&committed).unwrap(); // back to the committed state
        for n in 0..steps {
            let fault = Fault {
                fail_at: Some(n),
                steps: Cell::new(0),
            };
            assert!(
                store.save_inner(&fork, &fault).is_err(),
                "step {n} must fail"
            );
            // the "restarted" node sees exactly the last committed chain
            let loaded = store.load(VerifyMode::Replay).unwrap();
            same_state(&committed, &loaded);
        }
        // and the interrupted save can simply be repeated
        store.save(&fork).unwrap();
        same_state(&fork, &store.load(VerifyMode::Replay).unwrap());
    }

    #[test]
    fn a_dropped_process_between_saves_loses_nothing_that_was_committed() {
        let funded = Keypair::from_seed([24; 32]);
        let mut chain = fresh_chain("store-restart", &funded);
        let path = temp_db("restart");
        for round in 0..6 {
            let store = Store::open(&path).unwrap();
            if round > 0 {
                same_state(&chain, &store.load(VerifyMode::Normal).unwrap());
            }
            grow(&mut chain, &funded, 1);
            store.save(&chain).unwrap();
        }
    }

    #[test]
    fn damaged_files_are_refused_instead_of_starting_an_empty_chain() {
        let funded = Keypair::from_seed([25; 32]);
        let mut chain = fresh_chain("store-damage", &funded);
        let path = temp_db("damage");
        {
            let store = Store::open(&path).unwrap();
            store.save(&chain).unwrap();
            for _ in 0..5 {
                grow(&mut chain, &funded, 1);
                store.save(&chain).unwrap();
            }
        }
        // the database of a running node
        let running = Store::open(&path).unwrap();
        let error = Store::open(&path).map(drop).unwrap_err().to_string();
        assert!(
            error.starts_with("another node is already running"),
            "{error}"
        );
        drop(running);
        // garbage instead of a database
        let garbage = temp_db("garbage");
        std::fs::write(&garbage, vec![0xAB; 10_000]).unwrap();
        assert!(Store::open(&garbage).is_err());
        // a file cut off in the middle
        let cut = temp_db("cut");
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&cut, &bytes[..bytes.len() / 2]).unwrap();
        let outcome = Store::open(&cut).and_then(|s| s.load(VerifyMode::Normal));
        assert!(outcome.is_err(), "a truncated database must not load");
        // a database that is not a chain store
        let empty = temp_db("empty");
        let store = Store::open(&empty).unwrap();
        assert!(store.load(VerifyMode::Normal).is_err());
    }

    #[test]
    fn tampered_state_and_foreign_networks_are_detected() {
        let funded = Keypair::from_seed([26; 32]);
        let mut chain = fresh_chain("store-tamper", &funded);
        let path = temp_db("tamper");
        {
            let store = Store::open(&path).unwrap();
            store.save(&chain).unwrap();
            grow(&mut chain, &funded, 1);
            store.save(&chain).unwrap();
            // a chain of another network cannot be saved into this database
            let other = fresh_chain("another-network", &funded);
            assert!(
                store
                    .save(&other)
                    .unwrap_err()
                    .to_string()
                    .contains("different network")
            );
        }
        // edit a balance behind the store's back
        {
            let db = builder().create(&path).unwrap();
            let wtx = db.begin_write().unwrap();
            {
                let mut accounts = wtx.open_table(ACCOUNTS).unwrap();
                let key = funded.address();
                let mut row =
                    Row::decode(accounts.get(&key[..]).unwrap().unwrap().value()).unwrap();
                row.balance += 1;
                accounts.insert(&key[..], &row.encode()[..]).unwrap();
            }
            wtx.commit().unwrap();
        }
        let error = Store::open(&path)
            .unwrap()
            .load(VerifyMode::Normal)
            .unwrap_err();
        assert!(error.to_string().contains("digest"), "{error}");
    }

    #[test]
    fn newer_and_retired_schema_versions_are_refused() {
        let funded = Keypair::from_seed([27; 32]);
        let chain = fresh_chain("store-schema", &funded);
        let path = temp_db("schema");
        let store = Store::open(&path).unwrap();
        store.save(&chain).unwrap();
        for (version, word) in [(SCHEMA_VERSION + 1, "newer"), (1, "new data directory")] {
            let wtx = store.db.begin_write().unwrap();
            {
                let mut meta = wtx.open_table(META).unwrap();
                meta.insert("schema_version", &version.to_le_bytes()[..])
                    .unwrap();
            }
            wtx.commit().unwrap();
            let error = store.load(VerifyMode::Normal).unwrap_err();
            assert!(error.to_string().contains(word), "{error}");
        }
    }

    #[test]
    fn a_read_only_handle_sees_commits_of_a_running_writer() {
        let funded = Keypair::from_seed([28; 32]);
        let mut chain = fresh_chain("store-readonly", &funded);
        let path = temp_db("readonly");
        let store = Store::open(&path).unwrap();
        store.save(&chain).unwrap();
        let dir = path.parent().unwrap().join("chain.json");
        let before = load_read_only(&dir, VerifyMode::Normal).unwrap();
        assert_eq!(before.height().unwrap(), 0);
        grow(&mut chain, &funded, 1);
        store.save(&chain).unwrap();
        let after = load_read_only(&dir, VerifyMode::Normal).unwrap();
        assert_eq!(after.height().unwrap(), 1);
    }

    #[test]
    fn digest_arithmetic_round_trips() {
        let mut acc = [0u8; 32];
        let a = [0xFF; 32];
        let b = [0x01; 32];
        add256(&mut acc, &a);
        add256(&mut acc, &b);
        sub256(&mut acc, &a);
        sub256(&mut acc, &b);
        assert_eq!(acc, [0u8; 32]);
    }

    const PRUNE_PARAMS: ChainParams = ChainParams {
        block_reward: 50,
        min_fee: 0,
        coinbase_maturity: 2,
        target_block_time: 30,
        retarget_interval: 0,
        max_block_transactions: 100,
        max_block_bytes: 2 * 1024 * 1024,
        max_reorg_depth: 5,
    };

    pub(crate) fn prune_chain(id: &str, funded: &Keypair) -> Chain {
        let genesis =
            genesis_block(0, vec![(funded.address(), 100_000)], &coin(), PRUNE_PARAMS).unwrap();
        Chain::new_with_coin(
            id.into(),
            weyachain::PROTOCOL_VERSION,
            genesis,
            coin(),
            PRUNE_PARAMS,
        )
        .unwrap()
    }

    pub(crate) fn options(pruning: Pruning) -> StoreOptions {
        StoreOptions {
            network: "devnet".into(),
            pruning,
        }
    }

    #[test]
    fn pruned_mode_keeps_every_header_but_only_recent_bodies() {
        let funded = Keypair::from_seed([31; 32]);
        let path = temp_db("pruned");
        let mut chain = prune_chain("store-pruned", &funded);
        let keep = 22;
        let store =
            Store::open_with(&path, options(Pruning::Pruned { keep_blocks: keep })).unwrap();
        store.save(&chain).unwrap();
        for _ in 0..45 {
            grow(&mut chain, &funded, 1);
            store.save(&chain).unwrap();
        }
        drop(store);
        let info = read_info(&path.with_extension("json")).unwrap();
        assert_eq!(info.pruning, "pruned");
        assert_eq!(info.pruned_below, 45 - keep);
        assert_eq!(
            info.block_bodies,
            1 + keep + 1,
            "genesis + the newest keep_blocks + the tip"
        );
        assert_eq!(
            info.tx_index_rows,
            1 + (keep + 1) * 2,
            "exactly the transactions of the kept blocks are indexed"
        );
        let store =
            Store::open_with(&path, options(Pruning::Pruned { keep_blocks: keep })).unwrap();
        let loaded = store.load(VerifyMode::Normal).unwrap();
        assert_eq!(loaded.pruned_below, 45 - keep);
        assert_eq!(loaded.height().unwrap(), 45);
        assert!(loaded.block(10).is_none(), "old body is gone");
        assert!(!loaded.block(40).unwrap().transactions.is_empty());
        assert!(
            !loaded.block(0).unwrap().transactions.is_empty(),
            "genesis is always kept"
        );
        assert_eq!(loaded.state_root(), chain.state_root());
        for address in [funded.address(), [3u8; 32], [9u8; 32]] {
            assert_eq!(loaded.balance(&address), chain.balance(&address));
        }
        // a full replay is impossible without the bodies, and is refused clearly
        let error = store.load(VerifyMode::Replay).unwrap_err();
        assert!(error.to_string().contains("pruned"), "{error}");
        // a reorg inside the retained window works; below it, rewinding refuses
        let mut fork = loaded.rewound(43).unwrap();
        for _ in 0..4 {
            grow(&mut fork, &funded, 7);
        }
        store.save(&fork).unwrap();
        let after = store.load(VerifyMode::Normal).unwrap();
        assert_eq!(
            after.tip().unwrap().header.hash(),
            fork.tip().unwrap().header.hash()
        );
        assert!(matches!(
            loaded.rewound(20),
            Err(weyachain::ChainError::PrunedBlock)
        ));
    }

    #[test]
    fn pruning_limits_protect_reorgs_and_maturity() {
        let params = ChainParams {
            max_reorg_depth: 20,
            coinbase_maturity: 3,
            retarget_interval: 50,
            ..PRUNE_PARAMS
        };
        assert!(
            Pruning::Pruned { keep_blocks: 52 }
                .validate(&params)
                .is_err()
        );
        assert!(
            Pruning::Pruned { keep_blocks: 53 }
                .validate(&params)
                .is_ok()
        );
        let unbounded = ChainParams {
            max_reorg_depth: 0,
            ..PRUNE_PARAMS
        };
        assert!(
            Pruning::Pruned { keep_blocks: 1000 }
                .validate(&unbounded)
                .is_err()
        );
        assert!(Pruning::Full.validate(&unbounded).is_ok());
        // enforced when a database is written
        let funded = Keypair::from_seed([32; 32]);
        let store = Store::open_with(
            &temp_db("prune-limits"),
            options(Pruning::Pruned { keep_blocks: 5 }),
        )
        .unwrap();
        assert!(store.save(&prune_chain("store-limits", &funded)).is_err());
        assert!(Pruning::parse("pruned", None).is_err());
        assert!(Pruning::parse("everything", None).is_err());
    }

    /// Undoing the deepest allowed reorg also undoes rewards that matured up to
    /// `coinbase_maturity` blocks before the fork, so the two distances add up.
    #[test]
    fn smallest_pruned_history_survives_the_deepest_reorg() {
        let params = ChainParams {
            max_reorg_depth: 20,
            coinbase_maturity: 20,
            ..PRUNE_PARAMS
        };
        let smallest = (1..)
            .find(|keep| {
                Pruning::Pruned { keep_blocks: *keep }
                    .validate(&params)
                    .is_ok()
            })
            .unwrap();
        let funded = Keypair::from_seed([33; 32]);
        let genesis = genesis_block(0, vec![(funded.address(), 100_000)], &coin(), params).unwrap();
        let mut chain = Chain::new_with_coin(
            "store-deep-reorg".into(),
            weyachain::PROTOCOL_VERSION,
            genesis,
            coin(),
            params,
        )
        .unwrap();
        for _ in 0..100 {
            grow(&mut chain, &funded, 1);
        }
        let store = Store::open_with(
            &temp_db("deep-reorg"),
            options(Pruning::Pruned {
                keep_blocks: smallest,
            }),
        )
        .unwrap();
        store.save(&chain).unwrap();
        let loaded = store.load(VerifyMode::Normal).unwrap();
        let lower = loaded.rewound(80).unwrap();
        // a shorter chain with more work took over: the next deep reorg still works
        store.save(&lower).unwrap();
        let loaded = store.load(VerifyMode::Normal).unwrap();
        assert!(loaded.rewound(60).is_ok(), "keep_blocks {smallest}");
        assert_eq!(smallest, 70);
    }

    #[test]
    fn history_modes_only_move_towards_less_history() {
        let funded = Keypair::from_seed([33; 32]);
        let path = temp_db("modes");
        let mut chain = prune_chain("store-modes", &funded);
        {
            let store = Store::open_with(&path, options(Pruning::Archive)).unwrap();
            store.save(&chain).unwrap();
            for _ in 0..12 {
                grow(&mut chain, &funded, 1);
                store.save(&chain).unwrap();
            }
            assert!(
                !store
                    .address_history(&funded.address(), None, 9)
                    .unwrap()
                    .is_empty()
            );
        }
        // a node configured for another mode refuses the database (no silent conversion)
        {
            let store = Store::open_with(&path, options(Pruning::Full)).unwrap();
            let error = store.load(VerifyMode::Normal).unwrap_err().to_string();
            assert!(
                error.contains("'archive'") && error.contains("db prune"),
                "{error}"
            );
            assert!(store.save(&chain).is_err());
            // archive → full: address index is dropped, transaction index and bodies stay
            store.set_pruning(Pruning::Full).unwrap();
            assert!(
                store
                    .address_history(&funded.address(), None, 9)
                    .unwrap()
                    .is_empty()
            );
            assert!(
                store
                    .find_tx(&chain.block(5).unwrap().transactions[1].hash())
                    .unwrap()
                    .is_some()
            );
            same_state(&chain, &store.load(VerifyMode::Replay).unwrap());
            // full → pruned
            store
                .set_pruning(Pruning::Pruned { keep_blocks: 22 })
                .unwrap();
            assert!(
                store.set_pruning(Pruning::Full).is_err(),
                "history cannot be restored"
            );
            assert!(store.set_pruning(Pruning::Archive).is_err());
        }
        let store = Store::open_with(&path, options(Pruning::Pruned { keep_blocks: 22 })).unwrap();
        assert_eq!(
            store.load(VerifyMode::Normal).unwrap().state_root(),
            chain.state_root()
        );
        drop(store);
        let store = Store::open_with(&path, options(Pruning::Archive)).unwrap();
        let error = store.load(VerifyMode::Normal).unwrap_err().to_string();
        assert!(error.contains("cannot be restored"), "{error}");
    }

    /// What the node itself keeps per block, without the database's own page cache.
    #[test]
    #[ignore = "a measurement: run it alone, in release mode"]
    fn retained_memory_per_block_is_bounded() {
        let params = ChainParams {
            max_reorg_depth: 100,
            coinbase_maturity: 100,
            ..PRUNE_PARAMS
        };
        let (alice, bob) = (Keypair::from_seed([36; 32]), Keypair::from_seed([37; 32]));
        let genesis =
            genesis_block(0, vec![(alice.address(), 1_000_000)], &coin(), params).unwrap();
        let version = weyachain::PROTOCOL_VERSION;
        let mut chain =
            Chain::new_with_coin("store-memory".into(), version, genesis, coin(), params).unwrap();
        let path = temp_db("memory");
        let mut body_bytes = 0;
        let mut live_at = Vec::new();
        for target in [1_000u64, 3_000] {
            let store = Store::open(&path).unwrap();
            while chain.height().unwrap() < target {
                let nonce = chain.nonce(&alice.address());
                let transfers = (0..10)
                    .map(|i| {
                        let to = bob.address();
                        Transaction::transfer("store-memory", version, &alice, to, 1, 0, nonce + i)
                    })
                    .collect();
                // Timestamps from the past: thousands of blocks would run ahead of the clock.
                let mut block = crate::make_block_template(&chain, [1; 32], transfers).unwrap();
                block.header.timestamp = chain.tip().unwrap().header.timestamp + 1;
                let block = weyachain::mine_block(block.header, block.transactions).unwrap();
                body_bytes = block.transactions.len() * std::mem::size_of::<Transaction>();
                chain.add_block(block).unwrap();
                if chain.height().unwrap().is_multiple_of(10) {
                    store.save(&chain).unwrap();
                    chain.release_saved_bodies();
                }
            }
            drop(store);
            live_at.push(crate::live_heap_bytes());
        }
        let per_block = (live_at[1] - live_at[0]) / 2_000;
        println!("retained: {per_block} bytes per block; a body is at least {body_bytes} bytes");
        assert!(per_block < 1_024, "{per_block} bytes per block");
        assert!(
            body_bytes > 1_024,
            "the bodies must be larger than the limit"
        );
    }

    /// A heavier chain can be shorter. Rewards that had matured on the old chain are then
    /// immature again, and their accounts must be rewritten too.
    #[test]
    fn a_reorg_to_a_shorter_heavier_chain_stores_the_right_accounts() {
        let params = ChainParams {
            coinbase_maturity: 5,
            retarget_interval: 10,
            max_reorg_depth: 100,
            ..PRUNE_PARAMS
        };
        let genesis = genesis_block(6, vec![], &coin(), params).unwrap();
        let version = weyachain::PROTOCOL_VERSION;
        let mut old =
            Chain::new_with_coin("store-shorter".into(), version, genesis, coin(), params).unwrap();
        let add = |chain: &mut Chain, miner: u8, timestamp: u64| {
            let mut block = crate::make_block_template(chain, [miner; 32], vec![]).unwrap();
            block.header.timestamp = timestamp;
            let block = weyachain::mine_block(block.header, block.transactions).unwrap();
            chain.add_block(block).unwrap();
        };
        for i in 1..=8 {
            add(&mut old, i, 1_000 + i as u64);
        }
        let mut new = old.clone();
        for i in 9..=14 {
            add(&mut old, 100, 5_000 + i * 30);
        }
        for i in 9..=11 {
            add(&mut new, 200, 1_000 + i); // fast blocks: the target gets harder at 10
        }
        assert!(new.is_better_than(&old).unwrap());
        let store = Store::open(&temp_db("shorter")).unwrap();
        store.save(&old).unwrap();
        store.save(&new).unwrap();
        same_state(&new, &store.load(VerifyMode::Replay).unwrap());
    }

    /// Window 5 + 2 + 10 = 17.
    #[test]
    fn bodies_leave_memory_only_after_they_are_saved() {
        let funded = Keypair::from_seed([35; 32]);
        let mut chain = prune_chain("store-window", &funded);
        for _ in 0..60 {
            grow(&mut chain, &funded, 1);
        }
        assert_eq!(chain.bodies_in_memory(), 61, "nothing was saved yet");
        let store = Store::open(&temp_db("window")).unwrap();
        store.save(&chain).unwrap();
        let everything = chain.clone();
        chain.release_saved_bodies();
        assert_eq!(chain.bodies_in_memory(), 18, "genesis and the window");
        assert!(chain.block(43).is_none() && chain.block(44).is_some());
        // the rest is on disk
        let old = everything.block(10).unwrap();
        let stored = store.read_body(&old.header.hash()).unwrap();
        assert_eq!(stored.unwrap(), old.transactions);
        assert!(store.read_body(&[1; 32]).unwrap().is_none());
        // a loaded chain holds the same window and can still undo the deepest reorg
        for mode in [VerifyMode::Normal, VerifyMode::Replay] {
            let loaded = store.load(mode).unwrap();
            assert_eq!(loaded.bodies_in_memory(), 18);
            assert_eq!(loaded.state_root(), chain.state_root());
            let mut fork = loaded.rewound(55).unwrap();
            assert_eq!(fork.state_root(), everything.header(55).unwrap().state_root);
            for _ in 0..6 {
                grow(&mut fork, &funded, 7);
            }
            store.save(&fork).unwrap();
            same_state(&fork, &store.load(VerifyMode::Replay).unwrap());
            store.save(&chain).unwrap();
        }
    }

    #[test]
    fn a_database_is_bound_to_its_network() {
        let funded = Keypair::from_seed([34; 32]);
        let path = temp_db("networks");
        let chain = fresh_chain("store-net", &funded);
        {
            let testnet = StoreOptions {
                network: "testnet".into(),
                pruning: Pruning::Full,
            };
            Store::open_with(&path, testnet)
                .unwrap()
                .save(&chain)
                .unwrap();
        }
        let store = Store::open(&path).unwrap(); // devnet defaults
        let error = store.load(VerifyMode::Normal).unwrap_err().to_string();
        assert!(
            error.contains("'testnet'") && error.contains("'devnet'"),
            "{error}"
        );
        assert!(store.save(&chain).is_err());
        assert_eq!(
            read_info(&path.with_extension("json")).unwrap().network,
            "testnet"
        );
    }

    fn schema_of(store: &Store) -> u32 {
        let rtx = store.db.begin_read().unwrap();
        let meta = rtx.open_table(META).unwrap();
        meta_u32(&meta, "schema_version").unwrap().unwrap()
    }

    fn marker(store: &Store, key: &str) -> bool {
        let rtx = store.db.begin_read().unwrap();
        let meta = rtx.open_table(META).unwrap();
        meta_bytes(&meta, key).unwrap().is_some()
    }

    fn step_one(wtx: &redb::WriteTransaction) -> R<()> {
        wtx.open_table(META)?.insert("migrated_1", &[1u8][..])?;
        Ok(())
    }

    fn step_two(wtx: &redb::WriteTransaction) -> R<()> {
        wtx.open_table(META)?.insert("migrated_2", &[1u8][..])?;
        Ok(())
    }

    fn broken_step(wtx: &redb::WriteTransaction) -> R<()> {
        wtx.open_table(META)?.insert("migrated_2", &[1u8][..])?;
        Err("disk on fire".into())
    }

    fn current_database(name: &str) -> Store {
        let funded = Keypair::from_seed([61; 32]);
        let chain = fresh_chain(name, &funded);
        let store = Store::open_with(&temp_db(name), archive_options()).unwrap();
        store.save(&chain).unwrap();
        store
    }

    #[test]
    fn migration_steps_run_in_order_and_each_bumps_the_version() {
        let store = current_database("mig-ok");
        assert_eq!(schema_of(&store), SCHEMA_VERSION);
        let steps: &[(u32, MigrationStep)] = &[(2, step_one), (3, step_two)];
        assert_eq!(run_migrations(&store.db, 4, steps).unwrap(), (2, 4));
        assert_eq!(schema_of(&store), 4);
        assert!(marker(&store, "migrated_1") && marker(&store, "migrated_2"));
        // nothing left to do the second time
        assert_eq!(run_migrations(&store.db, 4, steps).unwrap(), (4, 4));
        // the real table is empty today, so the real migration is a no-op at the current schema
        let store = current_database("mig-noop");
        assert_eq!(
            run_migrations(&store.db, SCHEMA_VERSION, MIGRATIONS).unwrap(),
            (SCHEMA_VERSION, SCHEMA_VERSION)
        );
    }

    #[test]
    fn a_failing_step_rolls_back_itself_but_keeps_the_completed_ones() {
        let store = current_database("mig-fail");
        let steps: &[(u32, MigrationStep)] = &[(2, step_one), (3, broken_step)];
        let error = run_migrations(&store.db, 4, steps).unwrap_err().to_string();
        assert!(error.contains("disk on fire"), "{error}");
        assert_eq!(schema_of(&store), 3, "the finished step stays");
        assert!(marker(&store, "migrated_1"));
        assert!(
            !marker(&store, "migrated_2"),
            "the failed step left no trace"
        );
        // fixing the step and running again resumes at schema 3
        let fixed: &[(u32, MigrationStep)] = &[(2, step_one), (3, step_two)];
        assert_eq!(run_migrations(&store.db, 4, fixed).unwrap(), (3, 4));
        assert!(marker(&store, "migrated_2"));
    }

    #[test]
    fn missing_steps_and_newer_schemas_are_refused_without_changes() {
        let store = current_database("mig-refuse");
        let error = run_migrations(&store.db, 3, &[]).unwrap_err().to_string();
        assert!(error.contains("no migration from schema 2"), "{error}");
        assert_eq!(schema_of(&store), 2);
        let error = run_migrations(&store.db, 0, &[]).unwrap_err().to_string();
        assert!(error.contains("newer than this node"), "{error}");
        assert_eq!(schema_of(&store), 2);
    }
}
