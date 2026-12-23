# Design Note 0002: Storage, State Root, and Node Separation (Phase 3)

- Status: **Implemented**, with the deviations listed in the Implementation Notes at the end. The §13 decisions were settled as: redb, a JSON configuration file (no TOML dependency), an in-house sparse Merkle tree, protocol version 3 for the header change, chain ID prefix `brc` (placeholder), and tip-only state proofs. The state overlay/undo layer (§14 step 1) and schema v2 (§14 step 7) are not done yet.
- Date: 2026-12-05
- Source: ROADMAP Phase 3 (all items), ADR-0009 (PoW, probabilistic finality, reorg limit, temporary checkpoint), Phase 2 open item "fast synchronization using a state snapshot".
- Scope: persistent storage, startup state loading, state root, pruning, crash safety, process separation, configuration and chain ID, schema migration. The fast-sync protocol is covered only insofar as the state root supports it.

## 1. Starting Point (Code Review Before Implementation)

| Topic | Current state | Issue |
|---|---|---|
| Persistent format | Single `chain.json` (`Chain::to_json`, `snapshot_version: 1`): all blocks + all balance/nonce entries + genesis parameters. `save_chain` writes atomically using a temporary file + `sync_all` + `rename` + directory fsync (`src/main.rs:1286`). | **The entire chain** is rewritten for every new block: O(chain) disk writes. Block acceptance latency and SSD wear increase as the file grows. |
| Startup | `Chain::from_json` replays **all blocks** from genesis, then compares the stored balances (`src/chain.rs:635`). | Startup time is linear in chain length, including signature verification. Stored balances are used only for comparison and provide no speedup. |
| Memory | `Chain { blocks: Vec<Block>, balances, nonces: HashMap }` keeps everything in RAM. | The chain must fit in RAM. |
| State transition | `transition` **clones the entire** `balances` and `nonces` HashMaps for every block (`src/chain.rs:524`). | O(account count) cost per block. |
| Reorg | `Chain::truncated(h)` replays from genesis through h; P2P `install_candidate` and the `POST /blocks` fork path use it. | Reorg cost is O(chain), independent of reorg depth. |
| Queries | `height_of`, `blocks_by_hash`, `cumulative_work_at` linearly scan the block vector; `immature_balance` and maturity logic read the last `coinbase_maturity` blocks. | No indexes. No lookup by transaction hash or address (explorer blindly trusts the API, Phase 4). |
| State commitment | Header contains only `merkle_root` (transactions). | A light client cannot prove balances; fast sync from a snapshot cannot be verified. |
| Sidecar files | `<data>.pending.json` (pool, atomic), `<data>.nodekey`, `<data>.peers.json`. | No issue; locations are consolidated in §10. |
| Process | Single container: nginx (static web + proxy) and one `weyachain-node serve` process (P2P + HTTP API + `/mine` + `/mining-job`). State is behind one `Mutex<NodeState>`. | Public API, mining, and consensus run in the same process and share the same lock. |
| Configuration | Environment only: `CHAIN_DATA`, `GENESIS_CONFIG`, `CHECKPOINTS`, `PEER_*`, `ALLOW_REMOTE_API`, `MINER_ADDRESS`, `DEV_FAUCET_SEED`. No network concept; `chain_id` comes from `genesis.json` (`browser-first-local-devnet-v2`). | No mainnet/testnet/devnet separation or protection against starting with the wrong genesis. |

Positive aspect: Hello already carries `chain_id`, `protocol_version`, and `genesis_hash`, and drops the connection on mismatch; the P2P side of network separation is ready.

## 2. Goals and Constraints

1. Block acceptance should require O(block size) disk writes and O(block × log accounts) computation, independent of chain length.
2. Startup should not replay from genesis. Full replay is reserved for an explicitly requested heavy verification mode.
3. Each header should commit to a state root; provide Merkle proofs for account balances/nonces.
4. Block addition and reorg should be a single atomic operation; after `kill -9`, the node should start from a consistent tip.
5. Reorg cost should be proportional to reorg depth (`max_reorg_depth` = 100 upper bound).
6. Mainnet/testnet/devnet must not be mixed: starting with data from the wrong network must fail.
7. Schema changes must use versioning and an explicit command; no silent conversion or downgrade.

Constraints: this design is for the current single-core, single-writer node; parallel block validation, sharding, and smart-contract state are out of scope. Numeric values (disk and memory estimates) are calculated estimates, not measurements.

## 3. KV Store Selection

Requirements: embedded, single-process, ACID write transactions (one commit across multiple tables), snapshot reads (API readers do not block the writer), ordered key scans (height ranges, address index), easy builds on Windows + Linux + Docker. Write load is low: 30-second target block time, at most 1,000 transactions per block.

| Option | Type | Pros | Cons |
|---|---|---|---|
| **redb** (recommended) | Pure Rust, copy-on-write B-tree, single file | No C/C++ compiler required (easy Windows development, Docker, reproducible builds). ACID, multi-table single commit, durable fsync commit, MVCC read transactions (readers do not wait for writer). Stable file format (1.x). Small dependency tree. | Slower than LSMs under write-heavy load (irrelevant for our workload). Single-process lock: another process cannot open the same file (see §9; RPC already addresses this). Less battle-tested than RocksDB. |
| RocksDB (`rocksdb` crate) | C++ LSM | De facto standard in blockchains (Bitcoin Core's LevelDB, Ethereum clients, Solana). Very high write throughput, compression, column families, multi-process reads with secondary/read-only instances. | C++ build: LLVM/MSVC on Windows, minutes-long build, larger Docker image, harder cross-compilation and reproducible builds. Large tuning surface (compaction, cache). Overkill for current workload. |
| fjall | Pure Rust LSM | No C dependency, suitable for write-heavy workloads, keyspace/partition + cross-partition atomic batch. | Younger than redb, with a shorter track record for format stability. Supports read snapshots, but our needs are already met by a B-tree. |
| LMDB (`heed`) | C, mmap B-tree | Very mature, very fast reads, multi-process reader support. | C dependency (small but present); `map_size` must be set in advance and grown manually; file is pre-sized on Windows. Single writer. |
| SQLite (`rusqlite`, bundled) | C, relational | Very mature, tooling support (easy to inspect with sqlite3), WAL mode. | C dependency, unnecessary SQL layer overhead; excessive for a KV pattern. Could be considered separately for a future explorer indexer. |
| sled | Pure Rust | | Long-running beta, unstable format, uncertain maintenance. **Eliminated.** |
| Our own file format (append-only block file + JSON state) | — | No dependencies. | We would have to build crash safety, compression, and indexing ourselves—the exact work to avoid. **Eliminated.** |

**Recommendation: redb.** Rationale: (1) current write load is low, so a B-tree is sufficient; (2) pure Rust fits the project's "small, auditable dependency" approach (choosing `snow` over libp2p for P2P) and avoids build issues in the Windows development environment; (3) multi-table atomic commit handles §8 crash safety with one mechanism; (4) MVCC reads remove the current single large `Mutex` bottleneck for API reads.

Exit path: storage will sit behind a `Store` trait (§4.4). If measurement (Phase 6 load test) shows redb is insufficient, add a RocksDB or fjall backend without changing consensus code. The dependency is native-target-only (like `snow`; WASM builds are unaffected).

Check before adopting: current redb version, MSRV, and `cargo deny`/license compatibility (as part of the Phase 6 dependency audit).

## 4. Data Layout: Separate Blocks, State, and Indexes

### 4.1 Tables

Heights in keys are **big-endian u64** (so ordered scans work correctly). Hashes are raw 32-byte values.

| Table | Key → Value | Group | Under pruning |
|---|---|---|---|
| `meta` | name (str) → bytes | meta | retained |
| `headers` | block hash → header + height + cumulative work (u128) | block | retained (all modes) |
| `bodies` | block hash → transaction list | block | old entries deleted in `pruned` mode |
| `canonical` | height → block hash | block | retained |
| `accounts` | address → (balance u64, nonce u64) | state | current state retained |
| `undo` | height → that block's state diff (previous values) | state | entries older than `max_reorg_depth` deleted (except `archive`) |
| `tx_index` | tx hash → (height, position) | index | optional |
| `addr_index` | address ‖ height ‖ position → () | index | optional, `archive` only |
| `mempool` | tx hash → tx | local | replaces current `.pending.json` (see §10) |

`meta` keys: `schema_version`, `network`, `chain_id`, `protocol_version`, `genesis_hash`, `tip_hash`, `tip_height`, `pruning_mode`, `pruned_below` (no bodies below this height), `indexes` (enabled indexes), `created_by` (node version).

Fork blocks: `headers` and `bodies` may also store non-canonical blocks (keyed by hash); `canonical` shows only the main chain. Delete non-canonical blocks once they fall behind `max_reorg_depth`.

### 4.2 Rationale for Separation

- **Block** data is immutable and large; it is raw network data from which everything else can be derived.
- **State** is small and changes continuously; consensus validation reads only current state and coinbase transactions from the last `coinbase_maturity` blocks.
- **Indexes** are fully derived and not used by consensus; they can be deleted and rebuilt (`db reindex`). They serve the explorer/API.

### 4.3 Value Encoding

- `accounts`, `undo`, keys: hand-written fixed-width little-endian binary encoding (no new dependency required; all values are u64/32 bytes).
- `headers`: consensus header bytes (same layout as the `hash()` input) + height + work.
- `bodies` and `mempool`: current serde JSON in schema v1. Rationale: a complete canonical binary encoding for transactions (including signatures) has not yet been defined; JSON works today and is easy to inspect. Cost: bodies are roughly 2–3 times larger than binary encoding. Binary body encoding will arrive as a separate schema version (v2) and be the first real use of the migration mechanism in §11.

Storage encoding is not consensus: hashes and signatures are always computed from consensus bytes, never from the stored representation.

### 4.4 Code Layers

```
consensus (pure, no IO)    ChainParams, transition(state_view, block) -> StateDiff, state root calculation
state                      StateView trait (get_account), Overlay (taban + fark), StateDiff, Undo
store                      Store trait: read_txn / write_txn; RedbStore, MemStore (test)
node                       ChainService: blok kabul, reorg, sorgular; NodeState yerine
```

- `transition` no longer clones `HashMap`s: it runs over an `Overlay` that reads from the base and returns a `StateDiff` (new values for changed accounts). For an invalid block, discard the diff; the base remains untouched (preserving the current "atomic failure" behavior).
- `MemStore` is for tests and WASM; current `Chain`/JSON tests continue to use this backend.
- Keep a small in-memory cache for the header chain (height → hash, cumulative work): locator and retarget read it frequently. About 1.05M blocks/year (30 seconds) × ~150 bytes ≈ 160 MB/year; the whole cache can stay in memory for testnet, moving to LRU before mainnet.

## 5. Startup: Incremental State and Verification Modes

| Mod | Ne yapar | Maliyet | Ne zaman |
|---|---|---|---|
| **Normal** (default) | Checks `meta` (schema, network, genesis hash, chain_id, protocol_version); loads the tip and `accounts`; builds the state tree in memory from `accounts` and compares its root with the tip header's `state_root`. | O(account count), independent of chain length | Every startup |
| **`--verify-headers`** | Normal + PoW, target (retarget), timestamp, prev_hash links, and checkpoint consistency for all headers. No signature verification. | O(chain), but lightweight | Optional, when an operator suspects a problem |
| **`--replay`** (heavy) | Current behavior: replays all bodies from genesis to rebuild state, compares the result with `accounts`, and stops on mismatch. Unavailable in `pruned` mode. | O(chain), including signatures | After upgrades, incident investigation, CI |

Building the state tree at startup in Normal mode is deliberate: full state verification (against the header root) comes at negligible extra cost on every startup and removes the need to store tree nodes on disk (§6.4). Estimated cost: ~20M SHA-256 operations for 1M accounts (average depth ~20 in the compressed tree), a few seconds on one core. Unmeasured.

On mismatch (root differs, or metadata is for the wrong network), the node does not start; it returns an explicit error and recommends `--replay` or deleting the data directory. No silent repair.

## 6. State Root

### 6.1 Options

| Option | Pros | Cons |
|---|---|---|
| No state root (current) | Simple | Light-client and snapshot sync cannot be verified; Phase 4 light-client item cannot be delivered. |
| Plain Merkle tree over a sorted list | Simple proofs | Adding an account shifts all indexes; O(n) recomputation per block. Weak non-membership proofs. |
| Merkle Patricia Trie (Ethereum) | Battle-tested | RLP, nibble paths, extension nodes: complex, large attack surface; must also be reimplemented in JS. |
| **Compressed binary Sparse Merkle Tree** (Jellyfish/JMT-style) (recommended) | Concise definition, same format for membership/non-membership proofs, O(log n) updates, independently implementable in Rust and JS and comparable with vectors. | Our own code (~300–400 lines + tests); needs cryptographic review (add to the Phase 1 review item). |
| `jmt` crate (ready-made JMT) | Existing, used code | Adds versioned node storage and dependencies; may not fit our domain-separation layout; JS side remains ours. Additional dependency. |
| Verkle | Small proofs | Very complex, immature. **Eliminated.** |

**Recommendation:** our own compressed binary SMT, with the `jmt` crate as an alternative. Rationale: like the project's other consensus encodings (transaction, header, Merkle), we own the definition and lock it down with independent reference vectors (Rust + JS).

### 6.2 Definition

- Key: account address (32 bytes; transfer addresses are already `sha256(pubkey)`). The path is the key's bits (MSB first).
- Value: `balance u64 LE ‖ nonce u64 LE`. An account with `(0, 0)` is **absent** from the tree (deleted). An account with balance 0 and nonce > 0 remains.
- Empty subtree: `EMPTY = [0u8; 32]`.
- Leaf: `sha256("BLOCKCHAIN-CORE-STATE-LEAF\0\x01" ‖ key ‖ sha256(value))`.
- Internal node: `sha256("BLOCKCHAIN-CORE-STATE-NODE\0\x01" ‖ left ‖ right)`; if both children are `EMPTY`, the node is `EMPTY`.
- Compression rule: a subtree containing only one leaf is represented by that leaf's hash (the leaf is placed at the first depth where its key diverges from another key). Thus depth is approximately log2(n), not 256.
- Proof: list of sibling hashes + leaf (membership) or a different leaf/empty position along the path (non-membership). The verifier recomputes the root.

Fix the exact byte layout and edge cases (single-account tree, two addresses with a long common prefix) independently in `tests/vectors/state-v1.json` during implementation.

Creating a long-common-prefix address (proof-extension attack) requires about 2^k hashes for k bits; a 32-bit prefix adds only 32 sibling hashes. Acceptable.

### 6.3 Header Addition

- Add `state_root: Hash` to `BlockHeader`, after `merkle_root`. Header hash domain becomes `BLOCKCHAIN-CORE-BLOCK\0\x03` (currently `\x02`).
- `state_root` represents state **after the block is applied** (post-state): block transfers, including coinbase rewards that mature at that height.
- Genesis `state_root` = root of the allocation tree. Genesis hash changes.
- Immature coinbase rewards are not stored separately in state; they are derived from the last `coinbase_maturity` blocks. Result: a light client can prove spendable balance; it must read the latest blocks for immature rewards. Snapshot sync already downloads the latest blocks (§7).
- Mining: the node computes the header in `/mining-job` templates (including `state_root`); the browser miner tries only nonces. Update web header-byte encoding (`headerBytes`) and explorer header-hash checks for the new field; the explorer does not verify the state root itself.
- Validation: if the root computed at the end of `transition` differs from the header, return `BadStateRoot` and reject the block.
- Version: since the network has not launched, `protocol_version` could remain at 2 (as with the target change); reset devnet volumes. Settled in §13: bumped to 3.

### 6.4 Tree Storage

Tree nodes are not written to disk; on every startup, the node builds the tree in memory from `accounts` and updates only changed paths per block. During reorg, restore `accounts` using `undo` and update the same paths.

- Memory: ~2M nodes × ~70 bytes ≈ 140 MB for 1M accounts (estimate). Sufficient for testnet.
- Proofs are provided only for the **tip** state. Historical-height proofs (archive proofs) are not included in this design; if needed, add versioned node storage (JMT's `(version, path)` keys + stale index) in a separate schema version. Open item.

## 7. Impact on Fast Sync (Summary; Separate Design Required)

With a state root, a new node could follow this path: download and validate headers (PoW, retarget, checkpoints) → choose a trusted height H (older than tip − `max_reorg_depth`, preferably a checkpoint) → request `accounts` in chunks and validate each chunk against H's `state_root` with a range proof → download bodies for the last `max(coinbase_maturity, retarget window)` blocks before H → replay normally from H to the tip. Required P2P messages (`get_state_chunk`/`state_chunk`) and range-proof format are out of scope for this note; the Phase 2 open item will be designed on this basis.

## 8. Write Path, Reorg, and Crash Safety

### 8.1 Block Acceptance (Single Write Transaction)

1. Read: `transition` over the overlay → `StateDiff` + computed root; compare root with the header.
2. Single redb write transaction: `headers`, `bodies`, `canonical[h]`, `accounts` (diff), `undo[h]` (previous values), enabled indexes, `meta.tip_*`, transactions removed from the pool (`mempool`).
3. Commit (durable, fsync). Update the in-memory tree and header cache **only after a successful commit**.

Crash before commit: nothing is considered written; the node starts from the previous tip and the block is received from the network again.

### 8.2 Reorg

1. Find common ancestor A (header index; current locator logic).
2. Reject if depth exceeds `max_reorg_depth` or conflicts with checkpoints (existing rule remains).
3. On the overlay: apply `undo` records in reverse order from tip to A, then replay new-branch blocks through `transition`. If any are invalid, abort the whole reorg (nothing is written).
4. Single write transaction: update `canonical`, net `accounts` diff, delete old/write new `undo` records, update `meta.tip_*`, return transactions from the old branch to the pool.

This removes replay from genesis via `truncated()`; cost becomes O(reorg depth × block size).

### 8.3 Undo Record

`undo[h]` = the previous `(balance, nonce)` or "absent" value for every address touched by block h. It could be derived from the block, but doing so requires the previous state, so store it separately. Size: at most ~2,000 addresses × 49 bytes ≈ 100 KB per block; a typical block uses a few hundred bytes.

### 8.4 Other Files and Tests

- `nodekey`, `peers.json`: retain current atomic writes (not consensus data).
- Crash tests: (a) test backend injects "failure on the nth write" through the `Store` trait: reopen the node at each step and verify tip/state-root consistency; (b) Docker smoke: `kill -9` loop during mining (at least 20 rounds), startup must pass in Normal mode each round and tip height must not regress (no committed block loss); (c) startup must fail on truncated/corrupt redb files instead of silently starting an empty chain.

## 9. Process Separation

Current: nginx and one node process (P2P, HTTP API, `/mine`, `/mining-job`, pool) in a single container.

```mermaid
flowchart LR
  subgraph core[weyachain-node core]
    P2P[P2P] --- CS[ChainService]
    CS --- DB[(redb)]
    RPC[Yerel RPC: loopback / unix soket]
    CS --- RPC
  end
  GW[gateway: public HTTP, TLS, CORS, rate limit] -->|RPC| RPC
  MIN[miner: mining-job / submit] -->|RPC| RPC
  IDX[indexer / explorer backend, future] -->|RPC + block stream| RPC
  WEB[web wallet / explorer] --> GW
```

| Component | Responsibility | Note |
|---|---|---|
| **node (core)** | P2P, consensus, storage (single writer, sole database owner), pool, local RPC | RPC is the current HTTP API without `/mine`; loopback only by default. |
| **gateway** | Public HTTP: TLS, CORS policy, rate limit, cache, read-only routes + forwarding `POST /transactions` | Stateless, horizontally scalable. Details in Phase 4. |
| **miner** | `GET /mining-job` → nonce search → `POST /blocks` | Browser miner already uses this path. Current `mine` CLI writes directly to a file; it becomes an RPC client. Node's `POST /mine` remains available only with the devnet flag. |
| **indexer** (future) | Address history, transaction lookup, statistics; own database | Either uses an `archive` node's indexes over RPC or consumes the block stream and builds its own DB (Phase 4 decision). |

Kararlar:
- Only the core process opens the database. redb's single-process lock enforces this, but the decision is sound independent of KV choice: one writer, one consensus view.
- Initially, use one binary with subcommands: `weyachain-node node | gateway | miner`. One image, separate compose services. Split into separate crates/binaries later if needed.
- Inside the core, replace the single `Mutex<NodeState>` with writes from one `ChainService` thread (queued through a channel) and reads through redb read transactions + header cache. API reads do not wait for block acceptance.
- Keep nginx for static web; in production, use a TLS terminator in front of or instead of the gateway (Phase 7).

## 10. Configuration, Networks, and Chain ID

### 10.1 Sources and Precedence

Command-line flag > environment variable > configuration file > network preset default.

File format: **TOML recommended** (familiar to operators and supports comments). This would add the `toml` crate dependency. Alternative: dependency-free JSON (no comments, less operator-friendly).

Example keys:

```toml
network = "testnet"            # devnet | testnet | mainnet
data_dir = "/data"
[p2p]
bind = "0.0.0.0:19090"
advertise = "node1.example:19090"
seeds = ["seed1.example:19090"]
max_inbound = 64
[rpc]
bind = "127.0.0.1:18081"
[storage]
pruning = "full"               # archive | full | pruned
keep_blocks = 2880             # pruned only
indexes = ["tx"]               # tx, address
[mining]
address = "<64 hex>"           # miner subcommand only
checkpoints_file = "checkpoints.json"
```

Current env names (`CHAIN_DATA`, `GENESIS_CONFIG`, `PEER_SEEDS`, `PEER_BIND`, `PEER_ADVERTISE`, `PEER_MAX_*`, `CHECKPOINTS`, `MINER_ADDRESS`, `ALLOW_REMOTE_API`) are accepted as aliases for one release with a warning; new names use a single prefix (e.g. `BCN_P2P_BIND`, with prefix depending on the project-name decision).

### 10.2 Network Presets

| | devnet | testnet | mainnet |
|---|---|---|---|
| Genesis | Repository `genesis.json` or custom via `GENESIS_CONFIG` | Embedded in binary (`include_bytes!`) | Embedded in binary |
| Expected genesis hash | Not checked (custom genesis allowed) | Pinned in binary; mismatch prevents startup | Pinned in binary; mismatch prevents startup |
| Custom genesis | Allowed | Prohibited | Prohibited |
| Default ports (placeholders) | P2P 9090, RPC 8081 | 19090 / 18081 | 29090 / 28081 |
| Seeds | none | list in binary | list in binary |
| `DEV_FAUCET_SEED`, `POST /mine` | May be enabled | Disabled | Disabled, code path not compiled (Phase 4 item) |

Data directory layout: `chain.redb`, `nodekey`, `peers.json` under `<data_dir>/<network>/`. This prevents networks from being mixed on the same machine. At startup, the node refuses to start if `meta.network`, `meta.chain_id`, or `meta.genesis_hash` does not match the selected network.

### 10.3 Chain ID

- Format: `<prefix>-<network>-<generation>`, e.g. `brc-testnet-1`. The prefix `brc` is a placeholder until the coin name is chosen.
- When testnet resets, **increment the generation**: transactions signed for the old network become invalid on the new one (transactions sign `chain_id`). The reset rehearsal (Phase 8) uses this rule.
- Keep `chain_id` as a string (currently a length-prefixed string in signature bytes). No need to switch to a numeric ID.
- P2P separation is already handled by `chain_id` + `genesis_hash` in Hello; no separate "network magic" is added.

## 11. Schema Versioning and Migration

- `meta.schema_version` (u32). Schema v1 = §4 of this note.
- At startup:
  - DB version > version known to the binary: refuse to start ("this data was written by a newer version"). No downgrade.
  - DB version < version known to the binary: refuse to start and require `weyachain-node db migrate`. No automatic migration (so operators can back up first). A `--auto-migrate` flag may be available for devnet.
- Migration steps are sequential functions (v1→v2, v2→v3, ...). Small migrations use one write transaction; large ones (e.g. converting all bodies to binary) can proceed in batches and resume from `meta.migration_progress`.
- Commands: `db migrate`, `db info` (schema, network, tip, mode, size), `db reindex` (rebuild indexes from bodies), `db replay` (= `--replay`), `db prune` (immediate cleanup for the selected mode), `db backup <target>` (consistent copy of the redb file while the node is stopped).
- A consensus upgrade (hard fork) is not a schema migration: rules change through the activation-height design in `docs/PROTOCOL.md`; storage format is versioned separately if needed.
- **No import tool will be written for old `chain.json`.** Once the state root enters the header, the genesis hash changes; current devnet data is invalid under the new rules and is reset (as with previous header changes). 

## 12. Pruning Modes and Disk Growth

| Mode | Headers | Bodies | Undo | Indexes | Serves old blocks to peers |
|---|---|---|---|---|---|
| `archive` | all | all | all | tx + address | yes |
| `full` (default) | all | all | last `max_reorg_depth` + buffer | tx (optional) | yes |
| `pruned` | all | last `keep_blocks` | last `max_reorg_depth` + buffer | none | no |

Rules:
- `keep_blocks` ≥ `max(max_reorg_depth, coinbase_maturity, retarget_interval) + 10`; smaller values are rejected at startup. `pruned` mode cannot be enabled with `max_reorg_depth = 0` (unlimited).
- Mode transitions are one-way and in-place: `archive → full → pruned` (`db prune`). Reversing requires resync.
- A `pruned` node returns empty results for old-block requests. Add service bits to Hello (`services`: `FULL_BLOCKS`, `STATE_SNAPSHOT`) so peers know; this changes the P2P version (`p2p_version` increases) and should ship with `pruned` mode.
- Checkpoints are unaffected by pruning; headers are retained in all modes, so checkpoint consistency can always be checked.

Disk growth (estimate, unmeasured; binary transfer ~260 bytes, JSON ~2.5×; 30-second blocks = 2,880 blocks/day):

| Scenario | Per day | Per year |
|---|---|---|
| Empty blocks (coinbase only), JSON body | ~1 MB | ~0.4 GB |
| Average 10 transfers/block, JSON body | ~20 MB | ~7 GB |
| Full blocks (1,000 transfers), JSON body | ~1.9 GB | ~680 GB |
| Full blocks, binary body (schema v2) | ~750 MB | ~270 GB |

State: 1M accounts × ~50 bytes ≈ 50 MB on disk (+ redb overhead). Undo: bounded in `full`/`pruned` (100 blocks × up to ~100 KB).

Implications: `full` mode is comfortable under testnet load; full blocks with `max_block_transactions` = 1000 and 30-second intervals consume hundreds of GB per year, informing the Phase 0 "block size/TPS target" decision. Binary body encoding (schema v2) should be implemented before mainnet. Derive minimum hardware requirements (Phase 9) from this table.

## 13. Open Questions and How They Were Settled

1. **KV store.** Options: redb, RocksDB (mature, C++ build burden), fjall (pure Rust LSM, young), LMDB/heed, SQLite. **Settled: redb.**
2. **Configuration file format.** Options: TOML (`toml` crate) or dependency-free JSON. **Settled: JSON**, no new dependency.
3. **State root implementation.** Options: an in-house SMT or the `jmt` crate. **Settled: in-house SMT.**
4. **Header change (`state_root`, domain `\x03`).** Options: stay on `protocol_version` 2 or bump to 3. **Settled: bumped to 3.**
5. **Chain ID prefix and default ports.** Depend on the coin name. **Placeholder: `brc-<network>-<generation>`.**
6. **State proofs for historical heights (archive proofs).** **Settled: not offered**; light clients prove only the tip state. Versioned node storage can be added in a later schema version if needed.

Decisions made directly in this note: table separation (§4), build the tree from `accounts` at startup and validate it against the root (§5), post-state root with immature rewards kept outside the state (§6.3), undo-based reorg (§8), single-writer core with RPC for gateway and miner (§9), network presets and a generation-incrementing chain ID (§10), no import tool for old `chain.json` (§11; later reversed, see the first Implementation Note), JSON bodies in schema v1 (§4.3), three pruning modes (§12).

## 14. Implementation Sequence

1. **State layer, no dependencies:** `StateView`/`Overlay`/`StateDiff`/`Undo`, remove HashMap cloning from `transition`, `MemStore`, undo-based reorg (instead of `truncated`). No behavior change; current tests + reorg tests must pass.
2. **State root:** independent reference vectors first (`scripts/gen-state-vectors.cjs`, `tests/vectors/state-v1.json`), then Rust SMT, header `state_root` + domain `\x03`, `BadStateRoot`, web `headerBytes`/explorer/miner updates, `docs/PROTOCOL.md`. Reset devnet.
3. **redb backend** (§13 item 1): schema v1, `meta` checks, single-transaction block acceptance and reorg, startup modes, `db info/migrate/replay/reindex/backup`, crash tests (§8.4).
4. **Configuration and networks** (§13 item 2): file + env + flags, network presets, data-directory layout, chain ID format, legacy env aliases.
5. **Process separation:** `node | gateway | miner` subcommands, move `/mine` behind a devnet flag, convert `mine` CLI to RPC client, compose services; write channel + MVCC reads.
6. **Pruning:** `full`/`pruned`/`archive`, `db prune`, Hello `services` bits (increment `p2p_version`).
7. **Schema v2:** binary body encoding + first real migration step.

Verification at each step: `cargo fmt`, `cargo test`, release, WASM build, `npm test`, Docker smoke; in step 2 Rust and JS pass the same vectors; in step 3 run the `kill -9` loop.

## Implementation Note (2026-12-05): redb Backend, Core of §14 Step 3

`src/store.rs` was implemented (redb 5.0.1, binary only; WASM unaffected). Deviations and omissions from the design:

- **KV store:** redb, as proposed in §3. Everything is behind the `Store` layer, so the backend can be replaced later.
- **No state root** (step 2 not done). Instead of validating against the root at startup, use an **incremental digest** of the account table: `meta.state_digest` = 256-bit sum (mod 2^256) of each account row's SHA-256; update only changed rows on each save, then recompute from the table and compare at startup. This is an integrity check, not a proof against the network.
- **No undo table.** During reorg, find the common ancestor by comparing the stored canonical chain with the new chain; write addresses from removed-block transactions and added-block transactions (+ addresses for matured rewards) to `accounts` with values from the new chain. Cost is O(changed blocks), but in-memory `Chain` still holds all blocks and balance maps, and `truncated()` still replays O(chain) (§8.2 Overlay/undo work comes in step 1).
- **Memory:** all blocks are read into RAM at startup (no replay, but O(chain) reads). Separate `headers`/`bodies` tables are ready for future out-of-memory queries.
- **Fork blocks are not stored**; only the canonical chain (`headers`, `bodies`, `canonical`). No `mempool` table (pool still uses `.pending.json`).
- **Indexes:** `tx_index` and `addr_index` are written for each block; read APIs (`Store::find_tx`, `address_history`) are tested but not connected to HTTP (Phase 4 indexer). *Since 2026-12-22 `/transaction` and `/address` use them, and a row of `addr_index` carries the summary of its transaction (ADR-0012).*
- **Concurrency:** redb `SingleWriter` mode: node is the only writer; `status`/`validate` open read-only from another process and see the running node.
- **Old `chain.json`:** instead of the §11 decision not to write an import tool, automatically import on first startup (validated by replay); leave the file intact. Rationale: free and risk-free for existing Docker volumes and CLI users.
- **File:** `chain.json` path becomes `chain.db` (`CHAIN_DATA` unchanged).
- **Verification modes:** `STARTUP_VERIFY=normal|replay` (serve); `validate` always replays. `--verify-headers` (PoW/retarget scan) not implemented.
- **Tests:** incremental save = full replay, reorg rewrite, **fault injection at every write step** (previous state remains intact), process restart, truncated/garbage file rejection, tampered account row, old/new schema rejection, other-network rejection, concurrent read-only access, old JSON import; 15-round Docker `kill -9` loop.

## Implementation Note 2 (2026-12-05): State Root (§6, §14 Step 2)

`state_root` was implemented in `src/state.rs` and the header. Differences from the design:
- **protocol_version 2 → 3.** The version was bumped instead of staying on 2 as §13 item 4 suggested, so old data fails loudly instead of being misread. Header hash domain is `\x03`; transaction encoding is unchanged, only the signed version value is 3. Reset devnet volumes.
- **Our own SMT** (as recommended), with persistent (Arc) nodes: O(1) copy, update O(changed accounts × depth). `Chain.state` is updated on block acceptance; `transition` was split into `apply_body` (transaction rules + new state) and header/state-root validation. `HashMap` is still cloned (§4.4 Overlay work not done).
- **Template:** node computes `state_root` with `Chain::state_root_after`; `make_block_template` writes it to the header. CLI `mine`/`transfer` now use `make_block`.
- **Storage:** `Store::load` rebuilds the tree through `Chain::restore` and validates against the tip header root (§5 "Normal" mode). The prior incremental `state_digest` remains as an additional integrity check. Schema version unchanged (1); old data is rejected/reset because it uses protocol 2.
- **Proof API:** `GET /api/state-proof` (tip state only). No historical-height proofs (§6.4).
- **Vectors:** `tests/vectors/state-v1.json` (Node, independent naive implementation) passes identically in Rust and JS tests.
- **Not done:** headers-first light client (header sync + proof), state snapshot sync messages (§7), Overlay/undo.

## Implementation Note 3 (2026-12-05): Pruning, Configuration, Process Separation (§10–§12)

- **Pruning.** Three modes: `archive`, `full`, `pruned{keep_blocks}`. Pruning deletes bodies only (headers, canonical table, accounts, and state root remain); `keep_blocks` must be at least max(`max_reorg_depth`, `coinbase_maturity`, `retarget_interval`) + 10 (`Pruning::validate`), so reorg, maturity, and difficulty adjustment can be computed from bodies. Undo data is derived from bodies (`Chain::rewound`). Disk growth: roughly proportional to transactions/body on full nodes; fixed on pruned nodes (keep_blocks × block size + 1 header/block). No automatic schedule; manual via `db prune`.
- **Configuration.** CLI > env > file. Separate genesis and chain ID per network; database is network-bound.
- **Migration.** `MIGRATIONS` step table (currently empty, schema 1); `db import-json` for JSON→KV.
- **Process separation.** Three processes with one-way dependency: gateway and miner → node RPC. Gateway does not provide auth/TLS (Phase 4).

## Implementation Note 4 (2026-12-22): Bounded Memory (§14 Step 1)

- **State.** The state tree is the only account store in memory. Changes of a block are collected on top of it, so checking a block costs what the block touches; the `HashMap` copies are gone.
- **Headers.** All headers stay in memory in shared chunks of 1024 (`src/headers.rs`), so preparing a competing chain copies pointers.
- **Bodies.** Only `max_reorg_depth + coinbase_maturity + 10` bodies stay in memory. There is still no stored undo data: undoing a block needs its body and the coinbase it matured.
- **Pruning.** The minimum `keep_blocks` was the maximum of the two distances and too small for the deepest reorg; it is now the same sum.
- **Backup.** `db backup` copies the tables, because a loaded chain no longer holds old bodies.
- **Measured.** 215 bytes retained per block with 10 transfers per block (a body is at least 2,376 bytes), or about 225 MB per year at 30-second blocks. Repeat with `cargo test --release retained_memory_per_block -- --ignored --nocapture`.
- **Not done:** schema v2 (binary bodies), snapshot sync.
