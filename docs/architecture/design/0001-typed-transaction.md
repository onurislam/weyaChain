# Design Note 0001: Typed and Versioned Transaction

- Status: **Implemented.** The four open questions in §7 were accepted with their default answers. Steps 1–3 (enum and kind byte, genesis type, `verify_strict`, coinbase and `block_reward`, fees, minimum fee and maturity) are in the code. Because protocol version 2 had not shipped when the coinbase was added, Coinbase took kind `0x02`. The current protocol version is 3 (see `docs/PROTOCOL.md`).
- Date: 2026-12-03
- Source: ADR-0009 (decision 2), ROADMAP Phase 1
- Scope: transaction format. Block rewards, fee policy, and tokens are in this note's *preparatory* scope; implementation is handled separately.

## 1. Why This Is Needed

Today, `Transaction` is a single flat struct: `chain_id, protocol_version, from, pubkey, to, amount, fee, nonce, signature`. It assumes a single transaction type (transfer). The roadmap in ADR-0009 calls for two new types: **coinbase** (block reward) and, later, **token** transactions. Fitting them into a flat struct with "empty fields" would lead to hacks like the current one. For example, genesis allocations are currently fake transfers with `from=0, pubkey=0, signature=0, chain_id="", protocol_version=0`, which `Chain::new_with_coin` separately checks by hand (`src/chain.rs`, genesis loop).

## 2. Current State (Impact Surface)

| Location | Dependency |
|---|---|
| `src/transaction.rs` | struct, `signing_bytes`, `hash`, `verify_signature` |
| `src/block.rs` | `merkle_root` uses the transaction hash |
| `src/chain.rs` | `transition` (reads fields individually), `validate_transaction`, `genesis_block`, genesis validation, ~25 tests call `Transaction::new(..7 arg..)` |
| `src/main.rs` | `POST /transactions` deserializes JSON directly into `Transaction`; pending pool and `*.pending.json`; peer wire; CLI `transfer`; ~10 tests |
| `web/app.js` | **Separately** reimplements transaction signing bytes and Merkle (`txBytes`, `merkleRoot`); wallet send form |
| `web/tests/wallet-consensus.test.js` | native/browser byte uyumu |
| `scripts/*.cjs`, `web/tests/api-transfer-smoke.js` | Construct transaction JSON |
| Snapshots | Store transactions in blocks as JSON |

Critical risk: signature/hash encoding is hand-written in two places (Rust and JS). If they diverge, the browser wallet will produce invalid transactions or explorer Merkle verification will break.

## 3. Proposed Design

### 3.1 Top-Level Enum

```rust
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Transaction {
    Transfer(TransferTx),   // kind 0x01: current transfer, unchanged semantics
    Coinbase(CoinbaseTx),   // kind 0x02: block reward (step 2)
    Genesis(GenesisTx),     // kind 0x03: allocation valid only in block 0
    // 0x10-0x1F: reserved for token transactions (Phase 5), not defined yet
}
```

- Each type has its own struct; shared helpers are on the enum: `kind()`, `signing_bytes()`, `hash()`, `sender() -> Option<Address>`, `verify_signature()`.
- An unknown `type` or kind byte is a **deserialization error** and the block/transaction is rejected. It is not silently ignored.
- Replace the `Transaction::new(...)` constructor with `Transaction::transfer(...)`. Updating tests is a mechanical rename.

### 3.2 Fields by Type

| Type | Fields | Signed |
|---|---|---|
| `Transfer` | `chain_id, protocol_version, from, pubkey, to, amount, fee, nonce, signature` (current fields unchanged) | Yes |
| `Coinbase` | `chain_id, protocol_version, height, to, amount` | No (block PoW provides protection) |
| `Genesis` | `to, amount` | No; valid only in a block with `index == 0` |

`Coinbase.height` is required so two blocks' coinbase hashes do not collide when the same miner receives the same reward (similar to BIP-34). The fake `from=0` fields are removed, making the hand-written "zero field" checks for genesis unnecessary.

### 3.3 Canonical Encoding

The existing style is retained (domain label, little-endian, length-prefixed strings). The difference: a **kind byte** follows the label.

```
signing_bytes(Transfer) = "BLOCKCHAIN-CORE-TX\0" || 0x01 || len(chain_id)u64 || chain_id
                          || protocol_version u32 || from || pubkey || to
                          || amount u64 || fee u64 || nonce u64
hash(tx) = SHA256( signing_bytes || "BLOCKCHAIN-CORE-TX-HASH\0\x01" || signature )   // Transfer
hash(Coinbase/Genesis) = SHA256( "BLOCKCHAIN-CORE-TX-HASH\0\x01" || kind || canonical body )
```

Because the kind byte is included in the signature, a signature for one type cannot be replayed as another type (cross-kind replay). Merkle leaf/node encoding is **unchanged**; only the transaction hash content changes.

### 3.4 Versioning

- `protocol_version` 1 → **2**. v1 transactions/blocks are invalid on a v2 node. No backward compatibility; the devnet is already reset by the genesis hash change (coin metadata step).
- Rule: changing a type's fields or encoding increments `protocol_version`. Adding a new type also increments it (hard fork), because old nodes reject unknown kinds.

### 3.5 JSON (API / Pool / Snapshot)

Format: `{"type":"transfer", "chain_id":..., ...}`. This is a **breaking API change**: the `POST /transactions` body requires a `type` field, and the browser wallet and `scripts/*.cjs` are updated. v1 snapshot and `*.pending.json` data is not loaded (explicit error; no silent conversion).

## 4. Implementation Stages

| Step | Content | Does behavior change? |
|---|---|---|
| **1** (this note) | Enum + `Transfer` + `Genesis`, kind-byte encoding, protocol v2, Rust/JS/API/test migration | **No.** Same rules: fee=0, no reward. Format only |
| 2 | `Coinbase`, `block_reward` (genesis parameter), exactly one coinbase per block, reward amount validation | Yes (ADR-0009 economics) |
| 3 | Fee > 0 and adding fees to coinbase, minimum fee, maturity | Yes |
| Phase 5 | Token types (0x10+) | Yes |

Keeping step 1 as a pure reformat with no behavior change makes regressions easier to detect: all current tests should pass with only the constructor name changed.

## 5. Acceptance Criteria (Step 1)

1. All current Rust tests pass (test logic is unchanged except for the constructor rename).
2. **Shared test vectors:** Rust generates expected hex outputs for `signing_bytes`/`hash`/Merkle from fixed inputs and writes them to a JSON file. `web/tests/wallet-consensus.test.js` validates the same vectors with the JS encoding. Rust and JS cannot each pass independently while drifting apart.
3. New tests: reject unknown `type`, invalidate signature when the kind byte changes, reject `Genesis` in a block with `index > 0`, reject `Transfer` in block 0, explicitly reject v1 snapshots.
4. `genesis_block` now produces the `Genesis` type; remove fake zero-field transfers and related manual checks.
5. `fmt`, `cargo test`, release/WASM check, and `npm.cmd test` pass; Docker smoke tests are updated for the new format and run.
6. Add an encoding section (kind table, byte layout) to `docs/PROTOCOL.md`.

## 6. Risks and Mitigations

| Risk | Mitigation |
|---|---|
| Rust/JS encoding drift | Shared test vectors (5.2) |
| Genesis hash change invalidates devnet volumes | Known and documented; use new volume |
| Breaking API change | Update scripts and UI in the same PR |
| Silent bug affecting transaction bytes | "Golden" hashes in fixed vectors; negative tests for each kind |

## 7. Open Questions (Decision: Proposed Defaults Accepted)

The project owner accepted the proposed default for all four questions (2026-12-04). All four had already been implemented this way.

1. **Genesis type:** Should genesis allocations use a separate `Genesis` type? (Proposed: yes. Removes the fake-field transfer hack. Cost: changes the genesis hash once more, but it is already being reset.) **Decision: Accepted (separate `Genesis` type, kind 0x03).**
2. **Should Coinbase be the first transaction in the list or a separate header field?** (Proposed: first in the transaction list, keeping Merkle and light-client verification on one mechanism.) **Decision: Accepted (Coinbase is first in the transaction list).**
3. **Signature verification:** `src/crypto.rs` currently uses `verify` (not strict, `vk.verify`). Since the transaction hash includes the signature, signature malleability can change the hash. Should step 1 switch to `verify_strict`? (Proposed: yes, but in a separate commit. Since this changes behavior, record it as an exception to step 1's "same behavior" rule.) **Decision: Accepted (`verify_strict`, separate commit `64eacb9`).**
4. **Kind encoding:** Should the signature cover a `u8` kind byte or the `type` string? (Proposed: `u8`; short and fixed. The JSON `type` string is only for API representation.) **Decision: Accepted (`u8` kind byte).**

## 8. Who Should Implement This Step

Because this is consensus and signature code, the work is split into small steps, provided that (a) shared test vectors are written in advance, (b) every step is reviewed at the diff level and the tests are rerun from scratch, and (c) the coinbase/fee steps (2–3) start under a separate note after this note is approved.
