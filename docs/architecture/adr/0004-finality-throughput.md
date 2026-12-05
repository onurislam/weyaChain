# ADR-0004: Finality, Block Time, Block Size, and TPS Targets

- Status: Superseded by ADR-0009 (probabilistic finality, estimated 30-second block target)
- Tarih: 2026-12-03
- Source: `docs/ROADMAP.md` Phase 0/Phase 1/Phase 3/Phase 6, `docs/PROTOCOL.md`, `src/block.rs`, `src/chain.rs`, `src/main.rs`, ADR-0003

## Context

The current code defines no target block time. `genesis.json` fixes difficulty at `8`, `src/chain.rs::transition` requires subsequent blocks to retain the same difficulty, and `docs/PROTOCOL.md` defers dynamic adjustment until testnet measurement. The timestamp rule is only `timestamp > parent.timestamp` and `timestamp <= now + 120` seconds (`MAX_FUTURE_BLOCK_SECONDS`). There is no consensus block-size limit; the 16 MiB peer frame, 64 KiB HTTP body, and 10,000 pending-transaction limits in the code are transport/layer limits, not block capacity. Fork choice is based on cumulative work, with the smaller tip hash breaking ties; there is no reorg-depth or checkpoint policy. Therefore, current finality is probabilistic and unmeasured.

The Ethereum PoS reference mentions 12-second slots and attestations; this is a reference, not a performance measurement for this repository.

## Options

### Option 1 — Keep Current Behavior (simplest option)

Keep fixed 8-bit difficulty, do not measure block time or set a block-size limit, and leave the "confirmation count" to the user.

- Pro: No implementation cost; existing smoke tests remain intact.
- Pro: Sufficient for a local devnet.
- Con: No finality definition, capacity limit, or DoS budget for a public network.
- Con: Spam/DoS reorg risks in `ADR-0002` are not addressed.

### Option 2 — PoW + Probabilistic Finality

Use dynamic difficulty to maintain a target block time; add an N-confirmation finality policy for users and a reorg-depth limit.

- Pro: Compatible with ADR-0003 Option 1; preserves the current PoW code.
- Pro: Lower implementation cost than PoS.
- Con: No deterministic finality; exchange/wallet waiting times remain uncertain.
- Con: The N confirmation count and block size are unreliable without testnet measurements.

### Option 3 — PoS + BFT Finality (RECOMMENDED)

Use slot-based block production, attestations, and BFT-derived deterministic finality, consistent with the PoA→PoS proposal in ADR-0003. Manage block size with a byte/gas limit and TPS through that limit and real benchmarks.

- Pro: Finality provides a clear "finalized" state for users and integrations.
- Pro: Reorg depth and checkpoint policy can be tied to the finality rule.
- Con: The current block header has no proposer/attestation/state root; new fields and validation are required.
- Con: All numeric targets require measurement; this ADR provides initial estimates only.

## Comparison

| Criterion | Option 1 | Option 2 | Option 3 |
| --- | --- | --- | --- |
| Finality | Undefined | Probabilistic | Deterministic |
| Compatibility with current code | High | Medium | Low |
| Capacity control | None | Partial | Yes |
| Public wallet/exchange use | Unsuitable | Requires waiting | Suitable (after validation) |

## Recommendation

**Option 3 is RECOMMENDED:** The mainnet target is deterministic finality. The figures below are initial design targets only and are marked **estimate (unmeasured)**; they are not accepted as fixed protocol parameters without testnet telemetry and security review.

| Parameter | Suggested target | Rationale and caveat |
| --- | --- | --- |
| Finality | Deterministic finality with BFT attestations; `2 epoch` **estimate (unmeasured)** | Set epoch length and threshold through measurements of validator count and network latency. Reject reorgs below finalized blocks. PoS requires a weak subjectivity/checkpoint policy (`docs/ROADMAP.md` Phase 1). |
| Block time / slot | `12 s` **estimate (unmeasured)** | Taken from the Ethereum PoS reference; this repository has no block-time measurements. Measure and revise on the closed testnet. |
| Block size | `1 MiB` consensus target **estimate (unmeasured)** | The current 16 MiB peer frame and 64 KiB HTTP body are transport limits; they must not be used as block limits. Validate the actual byte/gas limit with testnet load tests. |
| TPS | `10-50 transfers/s` initial acceptance target **estimate (unmeasured)** | The current pool limit (10,000) or frame size does not imply TPS. Revise based on serialized transaction size and validation cost; set a separate target if DEX/VM is added. |
| Timestamp | Retain the current `> parent` and `<= now + 120 s` rule, combined with the PoS slot rule | `MAX_FUTURE_BLOCK_SECONDS` exists in code; the slot schedule must be added to it and is not sufficient by itself. |

## Consequences and Open Work

- Until a state root is added in `docs/ROADMAP.md` Phase 3, a light client can verify only the transaction Merkle root; balances/nonces require a full replay. The `web` explorer therefore continues to trust the API.
- ADR-0005's fee model must be defined alongside the block-size/gas limit; otherwise spam has no cost.
- `docs/ROADMAP.md` Phase 6 load tests (TPS, sync time, memory, disk) are the only source for validating these estimates.
- If Option 1 or 2 is approved, rewrite this ADR and replace the finality and TPS entries with PoW measurements.
