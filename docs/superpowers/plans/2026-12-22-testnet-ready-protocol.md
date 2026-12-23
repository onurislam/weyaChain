# Testnet-Ready Protocol Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give the network its final identity and make a node fit for a long-running testnet: bounded memory, a fair pool, visible confirmations.

**Architecture:** `StateTree` becomes the only account store and a chunked `HeaderChain` replaces `Vec<Block>`; recent bodies stay in memory and older ones are read from redb. Pool rules move to `src/pool.rs`, shared by HTTP and P2P. The web client reads a new `/transaction` route.

**Tech Stack:** Rust 1.90+ (edition 2024), redb 5, plain JavaScript modules, Node 22 for tests, Docker Compose.

**Spec:** `docs/superpowers/specs/2026-12-22-testnet-ready-protocol-design.md`

## Global Constraints

- Coin `Weya` / `WEYA` / 6 decimals. Chain IDs `weya-devnet-1`, `weya-testnet-1`, `weya-mainnet-1`.
- `PROTOCOL_VERSION = 4`. Domain prefix `WEYACHAIN-`; the suffixes and version bytes after the prefix do not change.
- No new dependencies. The library must build for `wasm32-unknown-unknown`, so no file or database access in `src/lib.rs` modules.
- Reference vectors come from `scripts/gen-*.cjs`, never from Rust output.
- Never delete existing Docker volumes. `docker compose down -v` is allowed only for the volumes this plan creates.
- UI text is English. Commit messages are English.
- Before every commit: `cargo fmt --all`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked`, `npm test`. Run `npm test` in parallel with cargo.

## Review Focus

- A reorg returns a transaction to the pool while a later one from the same sender is pending: both must survive (Task 6).
- `/block` for an old height on a full node must still return the body, not an empty block (Task 4).
- A crash in the middle of a long sync must restart from the last saved stage (Task 5).
- A sender hides cheap transactions behind one expensive last one: they must not be protected from eviction (Task 6).
- A sent transaction disappears from pool and chain: the wallet must say so instead of showing "Pending" forever (Task 8).

---

### Task 1: Correct the minimum history of pruned nodes

**Files:** Modify `src/chain.rs` (`ChainParams`), `src/store.rs` (`Pruning::validate`, tests).

**Interfaces:**
- Produces: `pub fn body_window(&self) -> Option<u64>` on `ChainParams`: `None` when `max_reorg_depth == 0`, else `Some(max_reorg_depth + coinbase_maturity + 10)`, saturating.

- [ ] **Step 1: Write the failing test** `smallest_pruned_history_survives_the_deepest_reorg` in `src/store.rs`. Params: `max_reorg_depth: 20, coinbase_maturity: 20`. Find the smallest `keep_blocks` that `validate` accepts, save 60 grown blocks in that mode, load, then:

```rust
assert_eq!(smallest, 50);
assert!(loaded.rewound(40).is_ok());
```

- [ ] **Step 2: Run it.** `cargo test --locked smallest_pruned_history` Expected: FAIL, `smallest` is 30.
- [ ] **Step 3: Implement.** `validate` requires `body_window()`, and also `retarget_interval + 10` until Task 4 makes retargeting use headers only.
- [ ] **Step 4: Update** `keep` in existing pruning tests where it is now too small. Do not weaken their other assertions.
- [ ] **Step 5: Run all checks and commit** `fix: keep enough blocks on pruned nodes for the deepest reorg`

### Task 2: WEYA identity and protocol version 4

**Files:** Modify `src/{block,chain,state,store,transaction,config,main}.rs`, `src/p2p/transport.rs`, `genesis.json`, `networks/*.json`, `scripts/*.cjs`, `web/tx-codec.js`, `web/state-proof.js`, `web/tests/*.js`, `tests/vectors/*.json` (generated), `compose.yaml`, `docs/PROTOCOL.md`, `docs/DEVNET.md`.

- [ ] **Step 1: Change the expectations first:** `config.rs` tests expect the three new chain IDs, coin tests expect `WEYA`, and a new test `testnet_and_mainnet_start_without_allocations` asserts `blocks[0].transactions.is_empty()` for both. Run `cargo test --locked`. Expected: FAIL.
- [ ] **Step 2: Rename.** Replace the prefix `BLOCKCHAIN-CORE-` with `WEYACHAIN-` in code, scripts and `docs/PROTOCOL.md`. Set `PROTOCOL_VERSION` to 4, `protocol_version` to 4 in all genesis files and `PV` in the vector generators. Set the testnet `allocations` to `[]`. Tests should use `PROTOCOL_VERSION`, not a literal 3.
- [ ] **Step 3: Regenerate vectors:** `node scripts/gen-tx-vectors.cjs && node scripts/gen-state-vectors.cjs`. File names stay.
- [ ] **Step 4: Update the pinned** `TESTNET_GENESIS_HASH` and `MAINNET_GENESIS_HASH` from the pin test's reported values, after checking that both genesis files contain exactly the spec's values.
- [ ] **Step 5: Rename the compose volumes** to `weya-devnet-node`, `weya-devnet-peer-1`, `weya-devnet-peer-2`.
- [ ] **Step 6: Verify nothing is left:** `git grep -nE 'BLOCKCHAIN-CORE|\bBRC\b|brc-|Browser Coin|browser-first-local' -- . ':!docs/architecture' ':!docs/superpowers' ':!docs/ROADMAP.md'` Expected: no output. ADRs and design notes are history and stay unchanged.
- [ ] **Step 7: Run all checks and commit** `feat!: name the coin WEYA and move to protocol version 4`

### Task 3: One account store

**Files:** Modify `src/state.rs`, `src/chain.rs`, `src/store.rs`, tests in `src/dbcmd.rs`.

**Interfaces:**
- Produces: `StateTree::accounts(&self) -> Vec<(Key, Value)>` in key order. `Chain::restore(&mut self, blocks: Vec<Block>, state: StateTree, pruned_below: u64)`. `Chain::balance` and `Chain::nonce` keep their signatures. `Chain.balances` and `Chain.nonces` no longer exist.

- [ ] **Step 1: Write failing tests:** `accounts_lists_every_account_in_key_order` in `state.rs` (insert three keys out of order, delete one, expect the other two sorted) and `rewinding_matches_a_replay_exactly` in `chain.rs`:

```rust
assert_eq!(rewound.state.accounts(), replayed.state.accounts());
```

- [ ] **Step 2: Run them.** Expected: FAIL to compile, `accounts` is missing.
- [ ] **Step 3: Implement.** `apply_body` and `rewound` collect changes in a local `HashMap<Address, (u64, u64)>` that falls back to the tree, then write the touched accounts to a clone of the tree. `Applied` shrinks to the new `StateTree`.
- [ ] **Step 4: Adapt storage.** `Row::of` returns `None` for an absent account and otherwise sets flags to 3; the row layout stays 17 bytes. The first save writes every entry of `accounts()`. JSON snapshots keep their fields: `balances` lists non-zero balances, `nonces` non-zero nonces, and import compares them as sets.
- [ ] **Step 5: Run all checks and commit** `refactor: use the state tree as the only account store`

### Task 4: Header chain and body window

**Files:** Create `src/headers.rs`. Modify `src/lib.rs`, `src/chain.rs`, `src/store.rs`, `src/main.rs`, `src/dbcmd.rs`, `src/config.rs`, `src/p2p/mod.rs`.

**Interfaces:**
- Produces in `headers.rs`:

```rust
pub struct HeaderEntry { pub header: BlockHeader, pub hash: Hash, pub work: u128 } // work: genesis..=this
pub struct HeaderChain { /* sealed: Vec<Arc<Chunk>>, tail: Vec<HeaderEntry> */ }
impl HeaderChain {
    pub fn push(&mut self, header: BlockHeader);
    pub fn get(&self, height: u64) -> Option<&HeaderEntry>;
    pub fn len(&self) -> u64;
    pub fn last(&self) -> Option<&HeaderEntry>;
    pub fn height_of(&self, hash: &Hash) -> Option<u64>;
    pub fn truncate(&mut self, len: u64);
}
```

- Produces on `Chain`: `headers: HeaderChain`; `header(height) -> Option<&BlockHeader>`; `body(height) -> Option<&Arc<Vec<Transaction>>>`; `block(height) -> Option<Block>` (only if the body is in memory); `tip() -> Result<Block, ChainError>`; `tip_entry() -> Result<&HeaderEntry, ChainError>`; `bodies_in_memory() -> usize`; `release_saved_bodies(&mut self)`. `Chain.blocks` no longer exists. `Chain::restore(headers: HeaderChain, bodies: BTreeMap<u64, Arc<Vec<Transaction>>>, state, pruned_below)`.
- Produces on `Store`: `read_body(&self, hash: &Hash) -> R<Option<Vec<Transaction>>>`.
- Produces in `main.rs`: `fn stored_block(chain: &Chain, path: &Path, height: u64) -> Result<Option<Block>, String>`: memory first, then the store; `None` means pruned. `save_chain(chain: &mut Chain, path)` calls `release_saved_bodies` after a successful save.

- [ ] **Step 1: Write failing `HeaderChain` tests** with 2,500 linked headers (two sealed chunks and a tail): lookups by height and hash at 0, 1023, 1024, 2499; work equals a plain sum; truncating to 1,500 and pushing a different branch leaves an earlier clone unchanged and forgets the removed hashes.
- [ ] **Step 2: Implement `headers.rs`.** 1024 entries per chunk. A sealed chunk holds its entries and a `Vec<u16>` of positions sorted by hash for binary search. Truncating into a sealed chunk copies its remaining entries to the tail. Run the tests. Expected: PASS.
- [ ] **Step 3: Write failing window tests** in `store.rs`, using `max_reorg_depth: 5, coinbase_maturity: 3` (window 18):

```rust
// bodies_leave_memory_only_after_they_are_saved: 60 blocks, no save yet
assert_eq!(chain.bodies_in_memory(), 61);
// after save + release_saved_bodies
assert_eq!(chain.bodies_in_memory(), 19); // genesis + 18
assert_eq!(store.read_body(&hash_of_10).unwrap().unwrap(), body_10);
// a freshly loaded chain holds the same window, rewinds 5 blocks, and passes a full replay
```

- [ ] **Step 4: Move `Chain` to `HeaderChain` and a `BTreeMap` of bodies.** The genesis body always stays. With `body_window() == None` nothing is released. Anything that needs a missing body returns `ChainError::PrunedBlock`. `cumulative_work` and `height_of` use the header chain. Retargeting reads headers, so remove the `retarget_interval` rule from `Pruning::validate` and its test.
- [ ] **Step 5: Move `Store`.** `load` reads all headers and only the window's bodies. `VerifyMode::Replay` reads one body at a time into a fresh chain that releases as it goes. `save` fails if a new block above `pruned_below` has no body in memory.
- [ ] **Step 6: Move the callers.** `/block` uses `stored_block` and answers 410 for `None`. P2P `on_get_blocks` does the same and leaves missing blocks out. `POST /blocks` answers 409 for a competing block below the tip, because one block with the same parent and target cannot outweigh a longer chain. `install_candidate` searches for discarded transactions only above the common ancestor. Forged-chain tests build their `HeaderChain` directly.
- [ ] **Step 7: Test the API:** `old_blocks_are_served_from_disk` saves 60 blocks and gets block 10 over HTTP and `GetBlocks` with its transactions; the pruned variant gets 410 over HTTP and no block over P2P.
- [ ] **Step 8: Measure.** Add a `#[cfg(test)]` counting global allocator to `main.rs` and an `#[ignore]`d test `retained_memory_per_block_is_bounded`: 10 transfers per block between two fixed accounts, compare live bytes at heights 1,000 and 3,000, saving every block.

Run: `cargo test --release --locked retained_memory_per_block -- --ignored --nocapture`
Expected: PASS in about a minute, printing less than 1,024 bytes per block. If it takes longer, save every 10 blocks before reducing the heights.

- [ ] **Step 9: Run all checks and the WASM build, then commit** `feat: keep only recent block bodies in memory`

### Task 5: Staged sync

**Files:** Modify `src/p2p/mod.rs`.

**Interfaces:**
- Consumes: `save_chain`, `bodies_in_memory` (Task 4).
- Produces: `const SYNC_STAGE_BLOCKS: usize = 256`.

- [ ] **Step 1: Write failing tests:** `a_long_sync_is_saved_in_stages`: a node with a database syncs 600 blocks from a peer that stops answering `GetBlocks` after 520; the node's height and its reloaded database must be at 512, and `bodies_in_memory()` within the window. `a_partial_branch_with_less_work_is_not_installed`: a competing branch whose first stage has less work than the local chain leaves the local tip unchanged until it wins.
- [ ] **Step 2: Implement.** After each stage, if the candidate is better than the local chain, call `install_candidate` with a clone and continue from a clone of the installed chain. If it is not better, keep collecting. Broadcast the tip only when the sync ends.
- [ ] **Step 3: Run all checks and commit** `feat: install long syncs in stages`

### Task 6: Pool admission and eviction

**Files:** Create `src/pool.rs`. Modify `src/main.rs`, `src/p2p/mod.rs`.

**Interfaces:**
- Produces:

```rust
pub struct PoolLimits { pub total: usize, pub per_sender: usize }
pub const POOL_LIMITS: PoolLimits = PoolLimits { total: 10_000, per_sender: 100 };
pub enum AdmitError { Duplicate, SenderLimit, Full { min_fee: u64 }, Invalid(ChainError) }
pub fn admit(chain: &Chain, pool: &mut Vec<Transaction>, tx: Transaction, limits: &PoolLimits) -> Result<Option<Transaction>, AdmitError>; // Ok(evicted)
pub fn readmit(chain: &Chain, candidates: Vec<Transaction>, limits: &PoolLimits) -> Vec<Transaction>;
```

- `validate_pending`, `valid_pool_prefix`, `load_pending_pool` and `save_pending_pool` move here with their tests; the first two take `(&Chain, &[Transaction])` in place of `&NodeState`.

- [ ] **Step 1: Write failing tests,** with `total: 3` unless noted:
  - `a_higher_fee_replaces_the_cheapest`: fees 10, 20, 30, then 25: 10 is evicted.
  - `an_equal_fee_is_refused`: fees 10, 20, 30, then 10: `Full { min_fee: 11 }`.
  - `only_the_last_transaction_of_a_sender_is_evicted`: A has fees 5 then 50, B has 20; C with 30 evicts A's 50, and A's 5 stays.
  - `a_cheap_predecessor_limits_the_newcomer`: A has fee 5 queued, B and C have 20; A's next with fee 100 gives `Full { min_fee: 21 }`.
  - `a_sender_cannot_exceed_its_limit`: `per_sender: 2`, the third gives `SenderLimit`.
  - `a_failed_admission_leaves_the_pool_unchanged`: after each error above, the pool equals its earlier copy.
  - `readmit_restores_nonce_order`: input nonces 1, 0 from one sender: both kept, in order 0, 1.
- [ ] **Step 2: Run them.** Expected: FAIL to compile.
- [ ] **Step 3: Implement** the spec's effective-fee rule. Check duplicate, validity and sender limit before looking for a victim. `readmit` sorts stably by nonce.
- [ ] **Step 4: Connect the callers.** HTTP: `Duplicate` 409; `SenderLimit` 429; `Full` 429 with a `min_fee` field; `Invalid` 400. If saving the pool fails, restore the earlier pool, including the evicted transaction. P2P keeps its current penalties and ignores `Full`, `SenderLimit` and `Duplicate`. Loading and `install_candidate` use `readmit`.
- [ ] **Step 5: Add a P2P test** `a_reorg_keeps_later_transactions_of_the_same_sender`: nonce 0 is only in the losing block and nonce 1 is pending; after the reorg the pool holds both.
- [ ] **Step 6: Run all checks and commit** `feat: evict the cheapest pending transaction when the pool is full`

### Task 7: Confirmation API

**Files:** Modify `src/main.rs`, `src/store.rs`, `src/gateway.rs`, `docs/PROTOCOL.md`.

**Interfaces:**
- Produces: `const CONFIRMATIONS_REQUIRED: u64 = 10`, returned by `/status` as `confirmations_required`. `GET /transaction?hash=<64 hex>`:

```json
{"hash":"..","status":"pending"}
{"hash":"..","status":"confirmed","height":7,"block_hash":"..","confirmations":3}
```

  Unknown: 404 `{"hash":"..","status":"unknown"}`. Malformed hash: 400.

- [ ] **Step 1: Write failing tests:** the route returns pending, then 1 confirmation once mined, then 3 after two more blocks, and unknown for a random hash; a transaction reorged out returns to pending; the gateway allows `GET /transaction`; a pruned store has index rows for exactly the blocks it keeps.
- [ ] **Step 2: Implement.** Look in the pool, then `Store::find_tx`, holding the node lock for both. Confirmations are `tip - height + 1`. Pruned nodes write `tx_index`, and `set_pruning` removes rows only through `prune_bodies`.
- [ ] **Step 3: Run all checks and commit** `feat: report transaction confirmations`

### Task 8: Confirmations in the explorer and wallet

**Files:** Create `web/confirmations.js`, `web/tests/confirmations.test.js`. Modify `web/app.js`, `web/index.html`, `web/wallet.html`, `web/mining.html`, `web/styles.css`, `package.json`.

**Interfaces:**
- Consumes: `/transaction`, `confirmations_required` (Task 7).
- Produces: `export function confirmationLabel(status, confirmations, required)`.

- [ ] **Step 1: Write the failing test** and add it and `node --check web/confirmations.js` to `npm test`:

```js
assert.equal(confirmationLabel('pending', 0, 10), 'Pending');
assert.equal(confirmationLabel('confirmed', 3, 10), '3/10 confirmations');
assert.equal(confirmationLabel('confirmed', 10, 10), 'Confirmed');
assert.equal(confirmationLabel('unknown', 0, 10), 'Not found: dropped or replaced');
```

- [ ] **Step 2: Implement the function.** Run `npm test`. Expected: PASS.
- [ ] **Step 3: Explorer.** Add a CONFIRMATIONS column (`tip - height + 1`) and change the empty row's `colSpan` to 6.
- [ ] **Step 4: Wallet.** After a transfer, keep `{hash, to, amount}` in `state.sent`, newest first. Show it in a "Sent in this session" list with `aria-live="polite"`, hidden when empty. Update on each refresh until `Confirmed`; a network error keeps the last label. Locking the wallet clears the list.
- [ ] **Step 5: Correct nearby text:** "Block N confirmed" becomes "Block N accepted", "latest confirmed block" becomes "latest block", "Aday blok reddedildi" becomes "Candidate block rejected", the footer says "PROTOCOL V4", and the backup file is named `weyachain-<address>.json`.
- [ ] **Step 6: Check in a browser** at desktop and 390 px width: send a transfer, mine, and watch Pending, 1/10, Confirmed; no console errors.
- [ ] **Step 7: Run all checks and commit** `feat: show confirmations in the explorer and wallet`

### Task 9: Documentation and full verification

**Files:** Modify `README.md`, `docs/ROADMAP.md`, `docs/PROTOCOL.md`, `docs/DEVNET.md`, `docs/architecture/design/0002-storage-state-root-node.md` (new implementation note only).

- [ ] **Step 1: Update the docs** to the new behaviour: body window, staged sync, pool rule, `/transaction`, `keep_blocks` minimum. Tick the finished roadmap items and remove them from "Next up".
- [ ] **Step 2: Run in parallel:** `cargo fmt --all -- --check` with clippy, tests and WASM build; `npm test`; `docker compose build`.
- [ ] **Step 3: Start a fresh devnet and run the smoke tests** one after another, because they share ports and chain: `live-devnet-smoke`, `live-pool-smoke`, `live-fork-smoke`, then `docker compose --profile split up -d node gateway` with `live-split-smoke`, then on a fresh devnet `ROUNDS=15 live-crash-smoke`. Every script must exit 0.
- [ ] **Step 4: Repeat the memory measurement** from Task 4 and record the number in the design note.
- [ ] **Step 5: Stop the devnet** with `docker compose down`, and commit `docs: describe the testnet-ready protocol`. Ask before pushing.
