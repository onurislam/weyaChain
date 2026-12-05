# Protocol Notes

## Prototip v1

> Note: The "no block reward" and "fee/reward" statements apply to v1; see "Block Reward (Coinbase) Rules" below for rewards.
>
> Note: The following describes the v1 prototype. For transaction format and signature/hash encoding, see "Typed Transaction Encoding (protocol v2)" below; that section takes precedence in case of conflict. The statement here that "transaction signature and hash encodings do not change" does not apply to v2.

- `chain_id` comes from the genesis configuration and is covered by the transaction signature; a transaction signed with another chain ID is rejected.
- `protocol_version` comes from the genesis configuration and is included in the transaction signature. A node accepts only transactions matching its version.
- Genesis balances are loaded from the `allocations` field in `genesis.json`. Multiple allocations may target the same address; arithmetic overflow in the total is an error.
- `amount` and `fee` are integers expressed in the smallest unit; the wallet/UI applies decimal formatting only for display.
- The main coin is defined by the required `coin` object in `genesis.json` (`name`, `symbol`, `decimals`); decimals are for display only. The genesis hash commitment is placed in the genesis header's `prev_hash` field: `BLOCKCHAIN-CORE-GENESIS-COIN\0\x01`, little-endian u32 byte lengths and UTF-8 for name/symbol, followed by the decimals byte, all hashed with SHA-256. The genesis hash is this header hash. Headers other than genesis, transaction signature/hash encodings, and Merkle encodings are unchanged. Loading a snapshot from a different genesis returns an explicit `genesis mismatch` error.
- This prototype version has no block reward, and transaction fees must be zero. Nonzero fees are rejected. No block reward or fee accounting is added until a fee/reward model is decided separately.
- `difficulty` is a devnet parameter and remains constant across blocks. The current `browser-first-local-devnet-v2` network uses 8-bit difficulty; this is for prototyping only and does not imply network security.
- Each block timestamp must be greater than the previous block's and no more than 120 seconds ahead of validation time. This tolerance is fixed in protocol v1.
- v1 does not adjust difficulty: the genesis difficulty remains unchanged throughout the chain. A target block time/dynamic adjustment policy will not be set without real testnet measurements and attack analysis.
- Consensus hashes are not derived from JSON. Block headers, transactions, and Merkle leaves/nodes are hashed with SHA-256 using `BLOCKCHAIN-CORE-*` domain-separation prefixes and the v1 version byte, with numbers encoded little-endian. The empty Merkle root is 32 zero bytes; a single leaf is still domain-separated; an odd number of nodes causes the last leaf to be duplicated.
- The mining API accepts a cancellation callback and cannot advance to another attempt at nonce `u64::MAX`; this is returned as an error.
- This consensus hash/Merkle change is incompatible with old snapshots. The prototype does not convert old snapshots automatically; use a separate Docker volume for the new protocol and preserve the old volume.
- The snapshot JSON format is versioned with `snapshot_version: 1`. Unknown, missing, or malformed snapshots are rejected at startup; the node never silently starts from genesis. Data is written to a temporary file in the same directory, synced, and atomically renamed into place.
- Single-node CLI commands are `init`, `status`, `mine`, `transfer`, and `validate`. The transfer private key is a 32-byte hex seed explicitly supplied by the user as a CLI argument; real keys should not be exposed in shell history or the process list. The faucet seed appears in status output only with the explicit `DEV_FAUCET_SEED=local-test-seed-v1` devnet marker.
- The browser explorer is served from `web/`. The wallet generates an Ed25519 WebCrypto key and exports the PKCS#8 private key to an encrypted JSON backup using a key derived from the user's password with PBKDF2-SHA-256 (310,000 iterations) and AES-256-GCM. The raw key is never sent to the API.
- When started by the user, the browser miner searches block-header nonce hashes in a Worker; it fetches work from `/mining-job` and submits candidates to `/blocks`. The node revalidates all block rules. Current devnet difficulty is 8; mining has no reward and provides no economic security.
- The browser calls the API through the same-origin `/api/` reverse proxy. The static UI and API are served by local Docker Compose at `http://127.0.0.1:8080`.
- Native P2P: see "P2P protocol (v2)" below (authenticated, encrypted, headers-first). The wire v1 snapshot prototype was removed.
- Sync switches to the chain with more cumulative work using headers-first synchronization; the chain is validated by replay, and the genesis hash, reorg limit, and checkpoints are enforced.

## Typed Transaction Encoding (protocol v2)

`protocol_version` is 3 (`PROTOCOL_VERSION`; the 2 → 3 transition added `state_root` to the header; see "State root"); a node refuses to build a chain using another version. v1 transactions, blocks, and snapshots are invalid (snapshots are explicitly rejected because they lack a `type` field). Transaction encoding remains as defined in v2; only the signed `protocol_version` value changed to 3. The vector filename (`tx-v2.json`) identifies the transaction encoding generation, not the protocol version. Design: `docs/architecture/design/0001-typed-transaction.md`; reference vectors: `tests/vectors/tx-v2.json` (generated independently of Rust code by `scripts/gen-tx-vectors.cjs`; Rust and `web/tests/wallet-consensus.test.js` validate the same vectors).

| Kind | Type | JSON `type` | Status |
|---|---|---|---|
| `0x01` | Transfer | `transfer` | signed |
| `0x02` | Coinbase | `coinbase` | unsigned; block reward, exactly one per block and first |
| `0x03` | Genesis | `genesis` | unsigned; valid only in block 0 |

Unknown `type` or kind values are rejected, not silently ignored. Transfer and Coinbase are invalid in block 0; Genesis is invalid outside block 0. Numbers are little-endian, and strings are UTF-8 prefixed by a `u64` length.

- Transfer signing bytes: `"BLOCKCHAIN-CORE-TX\0" || 0x01 || len(chain_id) u64 || chain_id || protocol_version u32 || from(32) || pubkey(32) || to(32) || amount u64 || fee u64 || nonce u64`.
- Transfer hash: `SHA256(signing bytes || "BLOCKCHAIN-CORE-TX-HASH\0\x01" || signature(64))`.
- Genesis body: `to(32) || amount u64`; hash: `SHA256("BLOCKCHAIN-CORE-TX-HASH\0\x01" || 0x03 || body)`.
- Coinbase body: `len(chain_id) u64 || chain_id || protocol_version u32 || height u64 || to(32) || amount u64`; hash: `SHA256("BLOCKCHAIN-CORE-TX-HASH\0\x01" || 0x02 || body)`. `height` prevents two coinbase hashes from colliding when the same miner receives the same reward.
- The kind byte is included in the signature, so a signature for one type cannot be reused for another. Merkle leaf/node encoding is unchanged.
- Signatures are verified with `verify_strict` (small-order keys/nonces are rejected).

### Difficulty: 256-bit target and dynamic adjustment

- The header carries `target` instead of `difficulty` (JSON: 64 hex characters; 32 big-endian bytes in memory). The header hash (SHA-256, domain `BLOCKCHAIN-CORE-BLOCK\0\x03`) is computed over `index u64 || prev_hash || merkle_root || state_root || timestamp u64 || target(32) || nonce u64`; a block is valid when its hash (as a big-endian number) <= target. The legacy `difficulty` remains in genesis only as the "initial difficulty (bits)": `target = 2^(256 - bit) - 1` (the same acceptance set as the old "at least N leading zero bits" rule).
- Chain work: `work = floor(2^256 / (target + 1))` (saturated to u128), and `cumulative_work` is their sum. Fork choice remains the chain with the most total work, with the smaller tip hash breaking ties.
- `retarget_interval` (genesis; 0 = disabled, fixed genesis target; otherwise >= 2) and `target_block_time` (seconds, **estimate**, to be set by measurement; currently 30) are part of `ChainParams` and included in the genesis commitment (`BLOCKCHAIN-CORE-GENESIS-COIN\0\x05`).
- Adjustment: a block with `index % retarget_interval == 0` carries the new target. Window: from the block at height `max(index - interval, 1)` through the tip; `expected = number of intervals * target_block_time`, `actual = tip.timestamp - window_start.timestamp`, and `actual` is clamped to [expected/4, expected*4]; `new = old * actual / expected`, never easier than the genesis target (the easiest permitted target). Other blocks carry the previous target unchanged. The expected target is computed from the chain for every block; a different `target` is rejected with `BadDifficulty`.
- Timestamp: each block timestamp must be **strictly greater** than its parent and no more than 120 seconds ahead of validation time. This is stricter than median-time-past (greater than the median of the last 11 blocks); because timestamps cannot move backwards, the adjustment window cannot be manipulated backwards with a time-warp attack. No separate MTP rule was added.
- `GET /chain-params` returns the next block's `target` (hex), `difficulty` for display (the target's leading zero bits), `target_block_time`, and `retarget_interval`.

### Block limit, reorg limit, checkpoint, and other decisions

- `max_block_transactions` (genesis, >= 1; placeholder 1000): if the number of transactions in a block (including coinbase) exceeds this, the block is rejected with `BlockTooLarge`. It also limits signature verifications per block, serving as a transaction-validation cost limit; since transactions are close to a fixed size, the count limit is used instead of a byte limit. Block templates reserve space for coinbase.
- `max_reorg_depth` (genesis; 0 = unlimited; placeholder 100): sync is rejected if adopting a peer's heavier chain would discard more local blocks than this value. This is a temporary centralization measure (ADR-0009, decision 3).
- Checkpoint: the `CHECKPOINTS=<file>` environment variable loads a list of `[ {"height": N, "hash": "<64 hex>"} ]`. Blocks at these heights with different hashes and peer chains that conflict with these pins are rejected; the node will not start if its current chain conflicts with a pin. Checkpoints are not included in the genesis commitment (so they can be added in a new release). The list is not yet **signed**; signing/key management is Phase 7.
- `sender == recipient` is allowed (no special case): the transfer costs only the fee, the nonce advances, and the balance is unchanged (`self_transfer_is_allowed_and_only_costs_the_fee` test).
- Protocol upgrade/activation: every rule-changing release increments `protocol_version` and takes effect at an `activation_height`; the node applies the old rules up to that height and the new rules afterward. Since there is no second rule set yet, the mechanism is **not implemented**; see ADR-0006 for the design. The initial version activates at height 0 in genesis.

### Block Reward (Coinbase) Rules

- `block_reward`, `min_fee`, `coinbase_maturity`, `target_block_time`, `retarget_interval`, `max_block_transactions`, and `max_reorg_depth` are required parameters in `genesis.json` (`block_reward` > 0, `coinbase_maturity` >= 1, `min_fee` may be 0; current values are **placeholders**: 50,000,000 / 1,000 / 5). `block_reward` is an integer in the smallest unit (current value is a **placeholder**; per ADR-0009 decision 5, numeric supply/reward will be set after measurement). It is included in the genesis commitment (`BLOCKCHAIN-CORE-GENESIS-COIN\0\x05`, after coin fields: `block_reward`, `min_fee`, `coinbase_maturity`, `target_block_time`, `retarget_interval`, `max_block_transactions`, `max_reorg_depth` as u64 LE); nodes with different rewards cannot join the same network. Snapshots carry `block_reward`; if the field is missing, they are explicitly rejected.
- Every block except genesis starts with exactly one Coinbase; Coinbase elsewhere or a second Coinbase is rejected. `chain_id` and `protocol_version` must match the chain, `height` must match the block index, and `amount` must exactly equal `block_reward` plus all transfer fees in the block.
- The reward (reward + fees) becomes spendable after `coinbase_maturity` blocks: the coinbase for height `h` is credited to `to` while processing block `h + coinbase_maturity` (before that block's transfers). `GET /balance` returns `balance` (spendable) and `immature`.
- Fee: every transfer must pay `fee >= min_fee`; the sender pays `amount + fee`. The pending pool reserves `amount + fee`; the block template takes the highest-fee transfer first among those with the sender's next nonce, without breaking nonce order (pool order breaks ties). Fee-based eviction when the pool is full is not implemented yet.
- Miner address: the node requests `GET /mining-job?address=<64 hex>` and `POST /mine?address=<64 hex>` (or uses the `MINER_ADDRESS` environment variable as a fallback only for `/mine` and `/mining-job`); CLI `mine --to <address>`, while `transfer` uses `--miner` (defaults to sender). `GET /status` returns `block_reward`. Coinbase transactions are not added to the pending pool.

## Local Devnet Key

The `genesis.json` allocation goes to the demo faucet address. The faucet address is derived from a fixed test seed and is only for a throwaway local devnet. Do not send real assets or user funds to this key.

## P2P protocol (v2)

Transport: TCP. Each connection starts a Noise XX handshake (`Noise_XX_25519_ChaChaPoly_SHA256`, prologue `BLOCKCHAIN-CORE-P2P`). Inside the handshake payload each side sends its Ed25519 public key (32 bytes) and a signature (64 bytes) over `"BLOCKCHAIN-CORE-P2P-IDENTITY" || 0x00 || <its Noise static public key>`. The peer ID is the Ed25519 public key; a bad signature aborts the handshake. After the handshake every message is sent as chunked Noise transport frames (`u16` big-endian ciphertext length, ciphertext up to 65535 bytes); the plaintext stream carries `u32` big-endian message length followed by a JSON message, at most 8 MiB. A length above the limit or a failed AEAD tag closes the connection. Handshake timeout 10 s, idle timeout 90 s, keepalive ping every 30 s.

Messages (JSON, tag `type`): `hello`, `ping`/`pong`, `get_headers`/`headers` (locator of block hashes, at most 500 headers), `get_blocks`/`blocks` (at most 8 blocks), `new_block`, `new_tx`, `get_peers`/`peers` (at most 50 `host:port`). `hello` is the first message in both directions: `p2p_version` (2), `chain_id`, `protocol_version`, `genesis_hash`, `height`, `tip_hash`, `cumulative_work` (decimal string), optional `listen_addr`. A mismatch in p2p version, chain ID, protocol version or genesis hash drops the connection.

Sync: a node that sees a peer with more work (or equal work and smaller tip hash) sends `get_headers` with a locator (recent tip hashes, then exponentially spaced back to genesis). Headers must link, strictly increase in time and satisfy their own PoW; their work must beat the local chain before any block is requested. Blocks are then fetched in batches, replayed onto the local chain cut back to the common ancestor (full consensus validation), and installed only if the result still ranks above the local chain, stays within `max_reorg_depth` and agrees with the checkpoints. Pool transactions of discarded blocks are re-validated and re-queued.

Gossip: a new valid block that extends the tip is relayed to all other peers; a block that does not extend it but is at least as high as the local tip triggers a sync with that peer. Transactions are relayed after pool validation; stale-nonce/funds races are ignored, invalid signatures/chain IDs are penalised.

Peer management: defaults 32 inbound, 8 outbound, 4 inbound per /24 (IPv4) or /48 (IPv6). Penalties: invalid header 100, invalid block while syncing 100, invalid new block 50, malformed message 50, bandwidth overrun 30, rate-limit overrun/invalid transaction/unsolicited response 20. At -100 the peer is disconnected and its IP banned for 10 minutes (in memory). Rate limit: 100 messages/s sustained (burst 200) and 64 MiB per 10 s. Seeds come from `PEER_SEEDS` (comma separated, DNS names allowed; `PEER_ADDRESS` is an alias), learned addresses are kept in `<data>.peers.json`. `PEER_ADVERTISE` is the address shared with others. The node key is `<data>.nodekey` (hex seed, created on first start; protect it like any key). `GET /api/peers` lists connected peers (ID, address, direction, height, score).

Not implemented: NAT traversal, DNS seed infrastructure, state-snapshot fast sync, ban persistence, multi-peer parallel download, browser WebRTC.

## Storage (node-local, not consensus)

Chain data lives in an embedded redb database next to the configured path (`CHAIN_DATA=/data/chain.json` → `/data/chain.db`), schema version 1. Tables: `meta`, `headers`, `bodies`, `canonical` (height → hash), `accounts` (balance, nonce), `tx_index`, `addr_index`. Each accepted block or reorg is saved in one atomic write transaction that touches only appended/removed blocks, the affected accounts, index rows and the tip metadata; an interrupted save leaves the previous committed state. `meta.state_digest` is an incrementally maintained digest of the account table. The stored form is not part of consensus: hashes and signatures are always computed from the canonical encodings above.

Startup does not replay the chain. It checks schema, network identity, block links and header hashes, the tip and the account digest. `STARTUP_VERIFY=replay` (or `blockchain-node validate <path>`) replays every block from genesis and compares the result with the stored state. A database with a newer or older schema, from another network, or damaged is refused; the node never starts an empty chain silently. An old `chain.json` snapshot is replay-validated and imported once when no database exists (the file is left untouched). `status` and `validate` open the database read-only and work while a node is running; commands that write (`init`, `mine`, `transfer`) need exclusive writer access.

### Networks, history modes, process roles (node-local)

Each network has its own genesis and chain ID (`<prefix>-<network>-<generation>`; devnet is free-form). Testnet and mainnet genesis blocks are pinned by hash in the binary, and a database remembers its network. History modes: `archive` (all bodies and the address index), `full` (all bodies), `pruned` (last `keep_blocks` bodies; older heights keep only headers, genesis body is always kept). A pruned node validates new blocks normally but cannot serve old bodies or replay from genesis; it answers with fewer blocks than asked, which is not penalised. The gateway and miner are RPC clients and hold no chain data.

## State root (protocol v3)

Every block header carries `state_root`: the root of the account state **after** the block is applied (transfers, fees, and the coinbase reward that matures at that height). Immature rewards are not in the state; they are derived from the last `coinbase_maturity` blocks. The genesis header commits to the genesis allocations (duplicate recipients are summed). The header hash domain is `BLOCKCHAIN-CORE-BLOCK` + 0x00 + 0x03. A block whose `state_root` differs from the state its transactions produce is rejected (`BadStateRoot`). Miners do not compute it: `/mining-job` returns a header with the node's `state_root` already set, and the miner only fills `merkle_root` and the nonce.

State tree (compressed binary sparse Merkle tree, `src/state.rs`):
- Key: the 32-byte account address; the path is its bits, most significant bit of byte 0 first.
- Value: `balance u64 LE || nonce u64 LE`. An account with balance 0 and nonce 0 is absent from the tree; balance 0 with nonce > 0 is present.
- `EMPTY` = 32 zero bytes. `leaf = SHA256(LEAF_DOMAIN || key || SHA256(value))`, `node = SHA256(NODE_DOMAIN || left || right)`, where `LEAF_DOMAIN` = `BLOCKCHAIN-CORE-STATE-LEAF` + 0x00 + 0x01 and `NODE_DOMAIN` = `BLOCKCHAIN-CORE-STATE-NODE` + 0x00 + 0x01.
- Root of a set of accounts whose keys share the first `d` bits: empty set → `EMPTY`; exactly one account → its leaf hash (at any depth); otherwise `node(root(accounts with bit d = 0), root(accounts with bit d = 1))` evaluated at depth `d+1`. A node whose one side is empty is hashed with `EMPTY` for that side. The root of the whole state is evaluated at depth 0.

Proofs (`siblings` from the root down; `leaf` is the single account the path ends at, or null):
- Walk from the root; at each depth with two or more accounts below, append the root of the sibling side and continue on the key's side. Stop where at most one account remains.
- Inclusion: `leaf` is the key's own account. Exclusion: `leaf` is another account that shares the key's prefix up to the path length, or null where the path ends at an empty subtree.
- Verification: start from `leaf` hash (or `EMPTY`), fold the siblings from the deepest up (bit of the key decides left/right), compare with the root; for exclusion with another account, also check that it lies on the key's path. The path may not exceed 256 siblings.

`GET /api/state-proof?address=<64 hex>` returns `{address, height, tip_hash, state_root, header, exists, balance, nonce, proof: {siblings: [hex], leaf: null | {key, value}}}` for the **tip** state (amounts as decimal strings; `header` is the tip header so a client can check its hash, proof of work and `state_root`). `GET /api/status` also reports `state_root`. Proofs for past heights are not offered. A proof ties an account to a header; it does not prove that header is on the best chain (that needs header sync, which the browser wallet does not do yet), so the wallet's "verified against state root" note is a consistency check against the node's tip, not trustless verification.

Reference vectors: `tests/vectors/state-v1.json`, produced by `scripts/gen-state-vectors.cjs` (an independent naive implementation); `src/state.rs` tests and `web/tests/state-proof.test.js` check roots, proofs and rejected forgeries against them. Block header vectors (`tests/vectors/tx-v2.json`, `headers`) include `state_root`.
