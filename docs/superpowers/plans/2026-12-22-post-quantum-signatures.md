# Post-quantum Signatures Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Transfers need an Ed25519 and an ML-DSA-44 signature, and everything that carries them (storage, P2P, pool, API, browser wallet) copes with the larger size.

**Architecture:** `Keypair` becomes the wallet key derived from one secret; peers keep an Ed25519-only `NodeKey`. One module holds the canonical binary form, and the store, P2P and pool file call it. The browser runs the same key and signing code, compiled to WebAssembly.

**Tech Stack:** Rust 1.90, `fips204` 0.5.2, redb, plain WebAssembly exports (no wasm-bindgen), Node.js 22.

**Spec:** `docs/superpowers/specs/2026-12-22-post-quantum-signatures-design.md`

## Global Constraints

- `PROTOCOL_VERSION = 5`, `P2P_VERSION = 3`, `SCHEMA_VERSION = 2`; older data is refused with a message that names the version, never converted.
- `ed25519_seed = SHA256("WEYACHAIN-KEY-ED25519\0" || secret)`, `mldsa_seed = SHA256("WEYACHAIN-KEY-MLDSA44\0" || secret)`.
- `address = SHA256("WEYACHAIN-ADDRESS\0" || ed25519_public || mldsa_public)`.
- ML-DSA context `WEYACHAIN-TX`, deterministic variant (32 zero bytes as randomness), so that a transfer has reproducible vectors.
- `max_block_bytes` = 2,097,152 in all three genesis files; accepted range 8 KiB to 3 MiB, so that one block always fits a P2P message and an API response of 8 MiB.
- Pool at most 32 MiB; `/pending` at most 100 per page.
- JSON: keys and signatures as hexadecimal text; addresses and hashes unchanged.
- Rust 1.90 must build it; `fips204` with `default-features = false, features = ["ml-dsa-44"]`.
- Public repository: no personal data. No push.

## Review Focus

1. A peer or client sends a truncated, bit-flipped or oversized encoding: an error, never a panic or a large allocation. (Task 2)
2. A node with version 4 data starts: it stops with a message that says what to do, and leaves the files alone. (Task 2)
3. Blocks are so large that a reply holds fewer than were asked for: the sync continues with the rest. (Task 3)
4. A wallet sends several transfers in a row, or with other people's transfers pending: every nonce is right. (Tasks 3, 4)
5. An old wallet backup is opened: a message explains why it cannot be used. (Task 4)

---

### Task 1: Keys, addresses and transfers with two signatures

**Files:** `Cargo.toml`, `src/crypto.rs`, `src/transaction.rs`, `src/chain.rs`, `src/config.rs`, `src/main.rs`, `src/p2p/transport.rs`, `src/p2p/mod.rs`, `src/pool.rs`, `genesis.json`, `networks/*.json`, `scripts/gen-tx-vectors.cjs`, `web/tx-codec.js`, `web/tests/wallet-consensus.test.js`; vectors move to `tests/vectors/tx-v5.json`.

**Produces:**
- `Keypair::{from_secret([u8; 32]), generate(), address(), public() -> PublicKeys, sign(&[u8]) -> Signatures}`; `PublicKeys { ed25519: [u8; 32], mldsa: Box<[u8; 1312]> }`, `Signatures { ed25519: [u8; 64], mldsa: Box<[u8; 2420]> }`.
- `NodeKey::{from_seed, public() -> [u8; 32], sign(&[u8]) -> [u8; 64]}` for peers.
- `TransferTx` gains `mldsa_pubkey` and `mldsa_signature`; the second key follows the first in the signing bytes, the second signature follows the first in the hash.

- [ ] Vector generator uses the OpenSSL ML-DSA of Node.js 24 for the keys and checks the signature with it, so that the reference stays independent of the Rust library. Because OpenSSL signs with randomness, the vector signature comes from Rust (`cargo test print_vector_signatures -- --ignored`) and is verified by OpenSSL.
- [ ] Failing tests: `transfer_vectors_match_reference`, `each_signature_is_required` (missing, altered, swapped between two transfers, other key), `address_commits_to_both_keys`, `signature_needs_the_context`.
- [ ] Implement; cheap checks before signatures in `validate_pending` and `apply_body`.
- [ ] New faucet address, pinned genesis hashes. All checks pass. Commit.

### Task 2: Canonical binary form

**Files:** create `src/encoding.rs`; modify `src/store.rs`, `src/pool.rs`, `src/p2p/message.rs`, `src/p2p/mod.rs`, `src/main.rs`.

**Produces:** `Transaction::{encode, encoded_len}`, `BlockHeader::encode() -> [u8; 152]`, `Block::{encode, encoded_len}`, `encoding::{Reader, encode_transactions, decode_transactions, decode_header, decode_block, decode_transaction}`; decoders return `Result<_, DecodeError>`.

Layout: transaction = kind byte, then the signed fields (or the body), then the signatures; list = `count u32` then transactions; block = header then list. P2P message = tag byte then fields; `Hello` stays JSON, so that nodes of any two versions can still tell each other their version. Pool record = marker, kind, length, payload, checksum.

- [ ] Failing tests: `encodings_round_trip`, `every_truncation_is_an_error`, `changed_bytes_never_panic`, `trailing_bytes_are_refused`, `a_count_beyond_the_input_is_refused`; pool file damage tests; `old_database_is_refused_with_advice`.
- [ ] Implement, switch store, P2P and pool file. All checks pass. Commit.

### Task 3: Limits in bytes

**Files:** `src/chain.rs`, `src/pool.rs`, `src/p2p/mod.rs`, `src/view.rs`, `src/main.rs`, `src/openapi.json`, genesis files, `src/gateway.rs` if it knows the routes' answers.

**Produces:** `ChainParams.max_block_bytes`; `PoolLimits.bytes`; `/pending?after=<hash>` → `{"transactions": [...], "next": "<hash>" | null}`, 410 if the cursor left the pool; `/nonce` → `next_nonce`.

- [ ] Failing tests: `block_over_the_byte_limit_is_refused`, `template_stops_at_the_byte_limit`, `pool_is_bounded_in_bytes`, `sync_continues_after_a_partial_reply`, `pending_is_paged`, `nonce_counts_pending_transfers`, `full_block_travels_end_to_end` (mined, sent to a peer, stored, reloaded, served).
- [ ] Implement. All checks pass. Commit.

### Task 4: Browser module and wallet

**Files:** create `src/wasm.rs`, `web/weya-core.js`, `web/weya-core.wasm`, `web/wallet-backup.js`, `scripts/build-wasm.sh`, `scripts/client.cjs`, `web/tests/weya-core.test.js`, `web/tests/wallet-backup.test.js`; modify `Dockerfile`, `web/app.js`, `nginx.conf`, `.github/workflows/ci.yml`, `package.json`, live scripts.

**Produces:** `loadCore()` → `{ account(secret), signTransfer({secret, chainId, protocolVersion, to, amount, fee, nonce}) }`; `sealBackup(secret, address, password)`, `openBackup(payload, password)`.

- [ ] Failing tests: vectors through the module, backup round trip, wrong password, old formats refused with the reason.
- [ ] Module built in the pinned Docker image, byte for byte reproducible; CI compares. Wallet uses it and `next_nonce`. All checks pass. Commit.

### Task 5: Live check and documentation

- [ ] Compose volumes renamed. All live scripts pass on a clean devnet; a headless browser creates a wallet, receives, sends, backs up and restores.
- [ ] `docs/PROTOCOL.md`, `docs/ROADMAP.md`, `docs/DEVNET.md`, ADR 0011 and its index. Commit.
