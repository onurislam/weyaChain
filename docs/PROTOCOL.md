# Protocol Notes

This document describes the rules a WeyaChain node enforces and the byte-level encodings that hashes and signatures are computed over. When this file and the code disagree, the code and the reference vectors in `tests/vectors/` win, and this file should be fixed.

All byte layouts use little-endian integers and UTF-8 strings unless stated otherwise. Consensus hashes are never computed over JSON; JSON is only the transport and storage form.

## Overview

- **Network identity.** `chain_id` and `protocol_version` come from the genesis configuration and are part of every transfer signature, so a transaction signed for another network or protocol version is rejected. A node refuses to build a chain with a protocol version other than its own (currently 4).
- **Genesis.** Balances come from the `allocations` list in the genesis file. Several allocations may target the same address; overflow of the total is an error. The main coin is defined by the required `coin` object (`name`, `symbol`, `decimals`).
- **Genesis commitment.** The coin metadata and chain parameters are committed into the genesis header's `prev_hash` field as `SHA256("WEYACHAIN-GENESIS-COIN\0\x05" || len(name) u32 || name || len(symbol) u32 || symbol || decimals u8 || block_reward || min_fee || coinbase_maturity || target_block_time || retarget_interval || max_block_transactions || max_reorg_depth)`, the parameters as u64. Nodes that disagree on any of these values therefore have different genesis hashes and cannot join the same network; loading data from another genesis fails with `genesis mismatch`.
- **Amounts.** `amount` and `fee` are integers in the smallest unit. `decimals` affects display only.
- **Timestamps.** A block timestamp must be strictly greater than its parent's and at most 120 seconds ahead of the validating node's clock.
- **Hashing.** Block headers, transactions, Merkle nodes and state-tree nodes are hashed with SHA-256 under `WEYACHAIN-*` domain-separation prefixes that carry a version byte. The empty Merkle root is 32 zero bytes, a single leaf is still domain-separated, and an odd number of nodes duplicates the last one.
- **Mining.** The mining loop can be cancelled and returns an error instead of wrapping at nonce `u64::MAX`. The browser miner runs in a Web Worker: it fetches a template from `/mining-job` and submits candidates to `/blocks`, and the node revalidates every rule. Devnet difficulty is low and gives no economic security.
- **CLI.** Single-node commands are `init`, `status`, `mine`, `transfer`, `validate` and `db`. `transfer` takes the sender's 32-byte hex seed as an argument, so never use a real key this way: it ends up in shell history and the process list. The devnet faucet seed is printed only when `DEV_FAUCET_SEED=local-test-seed-v1` is set.
- **Wallet.** The browser wallet generates an Ed25519 key with WebCrypto and stores it as an encrypted JSON backup: PKCS#8 encrypted with AES-256-GCM under a key derived from the user's password with PBKDF2-SHA-256 (310,000 iterations). The key never leaves the tab, and a forgotten password cannot be recovered.
- **Web access.** The browser reaches the API through a same-origin `/api/` reverse proxy. Local Docker Compose serves the UI and API at `http://127.0.0.1:8080`.
- **Legacy snapshots.** Older `chain.json` snapshots (`snapshot_version: 1`) can be imported once with `db import-json`; they are replay-validated on import. See "Storage" below.

## Transaction Encoding

`protocol_version` is 4 (`PROTOCOL_VERSION`; 2 → 3 added `state_root` to the header, see "State root"; 3 → 4 renamed the coin and every domain tag); a node refuses to build a chain using another version. Transactions, blocks and snapshots of older versions are invalid (snapshots are explicitly rejected because they lack a `type` field). Transaction encoding remains as defined in v2; later versions changed only the domain tags and the signed `protocol_version` value. The vector filename (`tx-v2.json`) identifies the transaction encoding generation, not the protocol version. Design: `docs/architecture/design/0001-typed-transaction.md`; reference vectors: `tests/vectors/tx-v2.json` (generated independently of Rust code by `scripts/gen-tx-vectors.cjs`; Rust and `web/tests/wallet-consensus.test.js` validate the same vectors).

| Kind | Type | JSON `type` | Status |
|---|---|---|---|
| `0x01` | Transfer | `transfer` | signed |
| `0x02` | Coinbase | `coinbase` | unsigned; block reward, exactly one per block and first |
| `0x03` | Genesis | `genesis` | unsigned; valid only in block 0 |

Unknown `type` or kind values are rejected, not silently ignored. Transfer and Coinbase are invalid in block 0; Genesis is invalid outside block 0. Numbers are little-endian, and strings are UTF-8 prefixed by a `u64` length.

- Transfer signing bytes: `"WEYACHAIN-TX\0" || 0x01 || len(chain_id) u64 || chain_id || protocol_version u32 || from(32) || pubkey(32) || to(32) || amount u64 || fee u64 || nonce u64`.
- Transfer hash: `SHA256(signing bytes || "WEYACHAIN-TX-HASH\0\x01" || signature(64))`.
- Genesis body: `to(32) || amount u64`; hash: `SHA256("WEYACHAIN-TX-HASH\0\x01" || 0x03 || body)`.
- Coinbase body: `len(chain_id) u64 || chain_id || protocol_version u32 || height u64 || to(32) || amount u64`; hash: `SHA256("WEYACHAIN-TX-HASH\0\x01" || 0x02 || body)`. `height` prevents two coinbase hashes from colliding when the same miner receives the same reward.
- The kind byte is included in the signature, so a signature for one type cannot be reused for another. Merkle leaf/node encoding is unchanged.
- Signatures are verified with `verify_strict` (small-order keys/nonces are rejected).

## Difficulty: 256-bit Target and Dynamic Adjustment

- The header carries `target` instead of `difficulty` (JSON: 64 hex characters; 32 big-endian bytes in memory). The header hash (SHA-256, domain `WEYACHAIN-BLOCK\0\x03`) is computed over `index u64 || prev_hash || merkle_root || state_root || timestamp u64 || target(32) || nonce u64`; a block is valid when its hash (as a big-endian number) <= target. The legacy `difficulty` remains in genesis only as the "initial difficulty (bits)": `target = 2^(256 - bit) - 1` (the same acceptance set as the old "at least N leading zero bits" rule).
- Chain work: `work = floor(2^256 / (target + 1))` (saturated to u128), and `cumulative_work` is their sum. Fork choice remains the chain with the most total work, with the smaller tip hash breaking ties.
- `retarget_interval` (genesis; 0 = disabled, fixed genesis target; otherwise >= 2) and `target_block_time` (seconds, **estimate**, to be set by measurement; currently 30) are part of `ChainParams` and included in the genesis commitment (`WEYACHAIN-GENESIS-COIN\0\x05`).
- Adjustment: a block with `index % retarget_interval == 0` carries the new target. Window: from the block at height `max(index - interval, 1)` through the tip; `expected = number of intervals * target_block_time`, `actual = tip.timestamp - window_start.timestamp`, and `actual` is clamped to [expected/4, expected*4]; `new = old * actual / expected`, never easier than the genesis target (the easiest permitted target). Other blocks carry the previous target unchanged. The expected target is computed from the chain for every block; a different `target` is rejected with `BadDifficulty`.
- Timestamp: each block timestamp must be **strictly greater** than its parent and no more than 120 seconds ahead of validation time. This is stricter than median-time-past (greater than the median of the last 11 blocks); because timestamps cannot move backwards, the adjustment window cannot be manipulated backwards with a time-warp attack. No separate MTP rule was added.
- `GET /chain-params` returns the next block's `target` (hex), `difficulty` for display (the target's leading zero bits), `target_block_time`, and `retarget_interval`.

## Block Limit, Reorg Limit and Checkpoints

- `max_block_transactions` (genesis, >= 1; placeholder 1000): if the number of transactions in a block (including coinbase) exceeds this, the block is rejected with `BlockTooLarge`. It also limits signature verifications per block, serving as a transaction-validation cost limit; since transactions are close to a fixed size, the count limit is used instead of a byte limit. Block templates reserve space for coinbase.
- `max_reorg_depth` (genesis; 0 = unlimited; placeholder 100): sync is rejected if adopting a peer's heavier chain would discard more local blocks than this value. This is a temporary centralization measure (ADR-0009, decision 3).
- Checkpoint: the `CHECKPOINTS=<file>` environment variable loads a list of `[ {"height": N, "hash": "<64 hex>"} ]`. Blocks at these heights with different hashes and peer chains that conflict with these pins are rejected; the node will not start if its current chain conflicts with a pin. Checkpoints are not included in the genesis commitment (so they can be added in a new release). The list is not yet **signed**; signing/key management is Phase 7.
- `sender == recipient` is allowed (no special case): the transfer costs only the fee, the nonce advances, and the balance is unchanged (`self_transfer_is_allowed_and_only_costs_the_fee` test).
- Protocol upgrade/activation: every rule-changing release increments `protocol_version` and takes effect at an `activation_height`; the node applies the old rules up to that height and the new rules afterward. Since there is no second rule set yet, the mechanism is **not implemented**; see ADR-0006 for the design. The initial version activates at height 0 in genesis.

## Block Reward (Coinbase) and Fees

- `block_reward`, `min_fee`, `coinbase_maturity`, `target_block_time`, `retarget_interval`, `max_block_transactions`, and `max_reorg_depth` are required parameters in `genesis.json` (`block_reward` > 0, `coinbase_maturity` >= 1, `min_fee` may be 0; current values are **placeholders**: 50,000,000 / 1,000 / 5). `block_reward` is an integer in the smallest unit (current value is a **placeholder**; per ADR-0009 decision 5, numeric supply/reward will be set after measurement). It is included in the genesis commitment (`WEYACHAIN-GENESIS-COIN\0\x05`, after coin fields: `block_reward`, `min_fee`, `coinbase_maturity`, `target_block_time`, `retarget_interval`, `max_block_transactions`, `max_reorg_depth` as u64 LE); nodes with different rewards cannot join the same network. Snapshots carry `block_reward`; if the field is missing, they are explicitly rejected.
- Every block except genesis starts with exactly one Coinbase; Coinbase elsewhere or a second Coinbase is rejected. `chain_id` and `protocol_version` must match the chain, `height` must match the block index, and `amount` must exactly equal `block_reward` plus all transfer fees in the block.
- The reward (reward + fees) becomes spendable after `coinbase_maturity` blocks: the coinbase for height `h` is credited to `to` while processing block `h + coinbase_maturity` (before that block's transfers). `GET /balance` returns `balance` (spendable) and `immature`.
- Fee: every transfer must pay `fee >= min_fee`; the sender pays `amount + fee`. The pending pool reserves `amount + fee`; the block template takes the highest-fee transfer first among those with the sender's next nonce, without breaking nonce order (pool order breaks ties). The pool holds at most 10,000 transactions and 100 per sender. When it is full, a newcomer replaces the last queued transfer of the sender with the lowest effective fee, and only if its own effective fee is higher. The effective fee of a transfer is the lowest fee among it and the same sender's earlier queued transfers, because it cannot be mined before them. A refusal is HTTP 429 with `min_fee`. After a reorg, transactions of the discarded blocks return to the pool in nonce order.
- Miner address: the node requests `GET /mining-job?address=<64 hex>` and `POST /mine?address=<64 hex>` (or uses the `MINER_ADDRESS` environment variable as a fallback only for `/mine` and `/mining-job`); CLI `mine --to <address>`, while `transfer` uses `--miner` (defaults to sender). `GET /status` returns `block_reward` and `confirmations_required` (10, a display hint for clients and not a consensus rule). `GET /transaction?hash=<64 hex>` returns `{hash, status: "pending"}`, `{hash, status: "confirmed", height, block_hash, confirmations}` (1 in the tip block), or 404 with `status: "unknown"`; a pruned node knows only the transactions of the blocks it keeps. Coinbase transactions are not added to the pending pool.

## Local Devnet Key

The `genesis.json` allocation goes to the demo faucet address. The faucet address is derived from a fixed test seed and is only for a throwaway local devnet. Do not send real assets or user funds to this key.

## P2P protocol (v2)

Transport: TCP. Each connection starts a Noise XX handshake (`Noise_XX_25519_ChaChaPoly_SHA256`, prologue `WEYACHAIN-P2P`). Inside the handshake payload each side sends its Ed25519 public key (32 bytes) and a signature (64 bytes) over `"WEYACHAIN-P2P-IDENTITY" || 0x00 || <its Noise static public key>`. The peer ID is the Ed25519 public key; a bad signature aborts the handshake. After the handshake every message is sent as chunked Noise transport frames (`u16` big-endian ciphertext length, ciphertext up to 65535 bytes); the plaintext stream carries `u32` big-endian message length followed by a JSON message, at most 8 MiB. A length above the limit or a failed AEAD tag closes the connection. Handshake timeout 10 s, idle timeout 90 s, keepalive ping every 30 s.

Messages (JSON, tag `type`): `hello`, `ping`/`pong`, `get_headers`/`headers` (locator of block hashes, at most 500 headers), `get_blocks`/`blocks` (at most 8 blocks), `new_block`, `new_tx`, `get_peers`/`peers` (at most 50 `host:port`). `hello` is the first message in both directions: `p2p_version` (2), `chain_id`, `protocol_version`, `genesis_hash`, `height`, `tip_hash`, `cumulative_work` (decimal string), optional `listen_addr`. A mismatch in p2p version, chain ID, protocol version or genesis hash drops the connection.

Sync: a node that sees a peer with more work (or equal work and smaller tip hash) sends `get_headers` with a locator (recent tip hashes, then exponentially spaced back to genesis). Headers must link, strictly increase in time and satisfy their own PoW; their work must beat the local chain before any block is requested. Blocks are then fetched in batches, replayed onto the local chain cut back to the common ancestor (full consensus validation), and installed only if the result still ranks above the local chain, stays within `max_reorg_depth` and agrees with the checkpoints. A long download is installed and saved every 256 blocks once it ranks above the local chain, so a restart continues from the last stage. Pool transactions of discarded blocks are re-validated and re-queued.

Gossip: a new valid block that extends the tip is relayed to all other peers; a block that does not extend it but is at least as high as the local tip triggers a sync with that peer. Transactions are relayed after pool validation; stale-nonce/funds races are ignored, invalid signatures/chain IDs are penalised.

Peer management: defaults 32 inbound, 8 outbound, 4 inbound per /24 (IPv4) or /48 (IPv6). Penalties: invalid header 100, invalid block while syncing 100, invalid new block 50, malformed message 50, bandwidth overrun 30, rate-limit overrun/invalid transaction/unsolicited response 20. At -100 the peer is disconnected and its IP banned for 10 minutes (in memory). Rate limit: 100 messages/s sustained (burst 200) and 64 MiB per 10 s. Seeds come from `PEER_SEEDS` (comma separated, DNS names allowed; `PEER_ADDRESS` is an alias), learned addresses are kept in `<data>.peers.json`. `PEER_ADVERTISE` is the address shared with others. The node key is `<data>.nodekey` (hex seed, created on first start; protect it like any key). `GET /api/peers` lists connected peers (ID, address, direction, height, score).

Not implemented: NAT traversal, DNS seed infrastructure, state-snapshot fast sync, ban persistence, multi-peer parallel download, browser WebRTC.

## Storage (node-local, not consensus)

Chain data lives in an embedded redb database next to the configured path (`CHAIN_DATA=/data/chain.json` → `/data/chain.db`), schema version 1. Tables: `meta`, `headers`, `bodies`, `canonical` (height → hash), `accounts` (balance, nonce), `tx_index`, `addr_index`. Each accepted block or reorg is saved in one atomic write transaction that touches only appended/removed blocks, the affected accounts, index rows and the tip metadata; an interrupted save leaves the previous committed state. `meta.state_digest` is an incrementally maintained digest of the account table. The stored form is not part of consensus: hashes and signatures are always computed from the canonical encodings above.

A running node holds every header in memory (about 215 bytes per block) but only the newest block bodies: `max_reorg_depth + coinbase_maturity + 10`, enough to undo the deepest allowed reorg and the rewards it matured. Older bodies are read from the database. A body leaves memory only after it was saved. With an unlimited reorg depth all bodies stay in memory. The database page cache is limited to 64 MiB.

Startup does not replay the chain. It checks schema, network identity, block links and header hashes, the tip and the account digest. `STARTUP_VERIFY=replay` (or `weyachain-node validate <path>`) replays every block from genesis and compares the result with the stored state. A database with a newer or older schema, from another network, or damaged is refused; the node never starts an empty chain silently. An old `chain.json` snapshot is replay-validated and imported once when no database exists (the file is left untouched). `status` and `validate` open the database read-only and work while a node is running; commands that write (`init`, `mine`, `transfer`) need exclusive writer access.

### Networks, history modes, process roles (node-local)

Each network has its own genesis and chain ID (`<prefix>-<network>-<generation>`; devnet is free-form). Testnet and mainnet genesis blocks are pinned by hash in the binary, and a database remembers its network. History modes: `archive` (all bodies and the address index), `full` (all bodies), `pruned` (last `keep_blocks` bodies, at least `2 * max_reorg_depth + coinbase_maturity + 10`; older heights keep only headers, genesis body is always kept). A pruned node validates new blocks normally but cannot serve old bodies or replay from genesis; it answers with fewer blocks than asked, which is not penalised. The gateway and miner are RPC clients and hold no chain data.

## State root (protocol v3)

Every block header carries `state_root`: the root of the account state **after** the block is applied (transfers, fees, and the coinbase reward that matures at that height). Immature rewards are not in the state; they are derived from the last `coinbase_maturity` blocks. The genesis header commits to the genesis allocations (duplicate recipients are summed). The header hash domain is `WEYACHAIN-BLOCK` + 0x00 + 0x03. A block whose `state_root` differs from the state its transactions produce is rejected (`BadStateRoot`). Miners do not compute it: `/mining-job` returns a header with the node's `state_root` already set, and the miner only fills `merkle_root` and the nonce.

State tree (compressed binary sparse Merkle tree, `src/state.rs`):
- Key: the 32-byte account address; the path is its bits, most significant bit of byte 0 first.
- Value: `balance u64 LE || nonce u64 LE`. An account with balance 0 and nonce 0 is absent from the tree; balance 0 with nonce > 0 is present.
- `EMPTY` = 32 zero bytes. `leaf = SHA256(LEAF_DOMAIN || key || SHA256(value))`, `node = SHA256(NODE_DOMAIN || left || right)`, where `LEAF_DOMAIN` = `WEYACHAIN-STATE-LEAF` + 0x00 + 0x01 and `NODE_DOMAIN` = `WEYACHAIN-STATE-NODE` + 0x00 + 0x01.
- Root of a set of accounts whose keys share the first `d` bits: empty set → `EMPTY`; exactly one account → its leaf hash (at any depth); otherwise `node(root(accounts with bit d = 0), root(accounts with bit d = 1))` evaluated at depth `d+1`. A node whose one side is empty is hashed with `EMPTY` for that side. The root of the whole state is evaluated at depth 0.

Proofs (`siblings` from the root down; `leaf` is the single account the path ends at, or null):
- Walk from the root; at each depth with two or more accounts below, append the root of the sibling side and continue on the key's side. Stop where at most one account remains.
- Inclusion: `leaf` is the key's own account. Exclusion: `leaf` is another account that shares the key's prefix up to the path length, or null where the path ends at an empty subtree.
- Verification: start from `leaf` hash (or `EMPTY`), fold the siblings from the deepest up (bit of the key decides left/right), compare with the root; for exclusion with another account, also check that it lies on the key's path. The path may not exceed 256 siblings.

`GET /api/state-proof?address=<64 hex>` returns `{address, height, tip_hash, state_root, header, exists, balance, nonce, proof: {siblings: [hex], leaf: null | {key, value}}}` for the **tip** state (amounts as decimal strings; `header` is the tip header so a client can check its hash, proof of work and `state_root`). `GET /api/status` also reports `state_root`. Proofs for past heights are not offered. A proof ties an account to a header; it does not prove that header is on the best chain (that needs header sync, which the browser wallet does not do yet), so the wallet's "verified against state root" note is a consistency check against the node's tip, not trustless verification.

Reference vectors: `tests/vectors/state-v1.json`, produced by `scripts/gen-state-vectors.cjs` (an independent naive implementation); `src/state.rs` tests and `web/tests/state-proof.test.js` check roots, proofs and rejected forgeries against them. Block header vectors (`tests/vectors/tx-v2.json`, `headers`) include `state_root`.
