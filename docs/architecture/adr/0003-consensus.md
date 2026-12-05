# ADR-0003: Consensus Selection — PoW, PoS, or Start with PoA

- Status: Superseded by ADR-0009 (PoW selected; PoA->PoS proposal rejected)
- Date: 2026-12-03
- Source: `docs/ROADMAP.md` Phase 0/Phase 1/Phase 8, `docs/PROTOCOL.md`, `src/block.rs`, `src/chain.rs`, `src/main.rs`, `genesis.json`

## Context

The current code is PoW-based: `src/block.rs::meets_difficulty` compares the SHA-256 hash's `leading_zero_bits` value with the header's `difficulty`. `genesis.json` sets `difficulty = 8`, and `src/chain.rs::transition` requires subsequent blocks to use the same difficulty, so difficulty is fixed at 8 bits throughout the chain. `docs/PROTOCOL.md` records that dynamic difficulty adjustment is deferred until testnet measurement, there is no block reward, and fees must be zero. Fork choice uses `cumulative_work = sum(2^difficulty)`, with the smaller tip hash breaking ties; this is a deterministic prototype rule, not a production security claim (`docs/architecture/adr/0010-p2p-connectivity.md`).

An Ethereum PoS reference review (slot/proposer/attestation/stake rewards and penalties) was considered; it is not a decision. `docs/ROADMAP.md` Phase 8 proposes a transition of "permissioned/validator-led first, then fully permissionless."

## Options

### Option 1 — Keep the Existing PoW (simplest option)

Continue PoW, replacing fixed 8-bit difficulty with dynamic difficulty and adding block rewards, coinbase, maturity, and fees.

- Pro: Existing hash, Merkle, block-header, and fork-choice code is retained.
- Pro: Permissionless participation requires no additional validator registration system.
- Con: The no-reward/fee=0 rule in `docs/PROTOCOL.md` changes completely; an economics ADR is required.
- Con: Difficulty adjustment, mining pool/stratum, and GPU/ASIC balance analysis become Phase 1 work (`docs/ROADMAP.md`).
- Con: Finality remains probabilistic, conflicting with ADR-0004's deterministic finality target.

### Option 2 — PoS Directly

Use stake-based proposers/attestations and slashing starting with mainnet.

- Pro: Permissionless Sybil costs are tied to stake; there is no energy dependence.
- Pro: Deterministic finality is possible with BFT-based attestations (ADR-0004).
- Con: The current block header has no proposer identity, attestation, epoch, or state root; `Chain` state is replayed into a `HashMap`.
- Con: Validator set, staking, slashing, weak subjectivity, and genesis stake allocation must be designed from scratch.
- Con: Highest implementation and audit cost; moving directly from devnet is risky.

### Option 3 — Start with PoA, Target PoS (RECOMMENDED)

Use PoA/a permissioned validator set with known operators on the closed testnet; switch to PoS at a predefined activation height for the open testnet and mainnet. PoA is a temporary bootstrap tool, not the final public consensus.

- Pro: Compatible with the controlled launch in `docs/ROADMAP.md` Phase 8; operators can measure real network conditions at low risk.
- Pro: Preserves the current transfer/signature/state-transition model; changes are concentrated in block production and the validator layer.
- Pro: PoS complexity is introduced gradually based on testnet observations; genesis and economics decisions are rehearsed before mainnet.
- Con: The PoA phase is centralized and may become permanent unless exit criteria and a date/signal mechanism are defined in advance.
- Con: Transitioning from PoA to PoS changes fork-choice and finality rules twice; migration testing is required.

## Compatibility with Current Code and Migration Cost

| Option | Compatibility with current code | Migration cost | Rationale |
| --- | --- | --- | --- |
| 1 — Continue PoW | High | Medium | `mine_block`, `meets_difficulty`, and `cumulative_work` already exist; difficulty adjustment, rewards, and coinbase do not. |
| 2 — PoS directly | Low | High | Block header and `Chain` model are PoW/transfer-focused; no validator, attestation, slashing, epoch, or state root. |
| 3 — PoA → PoS | Medium | Medium initially, high for target | Transfer layer is retained; block production changes first to PoA, then to PoS. Two stages of testing are required. |

> Costs are qualitative; this ADR makes no person-day or hardware estimates. `docs/ROADMAP.md` notes that measurement is required before a decision.

## Recommendation

**Option 3 is RECOMMENDED:** The closed testnet starts with PoA, validator diversity increases on the open testnet, and PoS becomes the mainnet target. PoW remains a local prototype on the current devnet and is not recommended as the final consensus for a public network. Option 1 is viable only if the user deliberately chooses PoW and dynamic difficulty, rewards, and a finality policy are added to ADR-0004/0005.

Rationale: Although compatible with the current PoW code, fixed 8-bit difficulty and the lack of rewards provide no public security (`docs/PROTOCOL.md`). PoS directly is the cleanest target, but has low compatibility with the current code. The gradual approach in `docs/ROADMAP.md` Phase 8 provides operational learning and a hard-fork rehearsal before mainnet.

## Transition Framework (This ADR Does Not Change Code)

1. **Devnet:** Retain `browser-first-local-devnet-v2`, fixed 8-bit difficulty, no rewards, and TCP/JSON snapshot sync. This network is not considered public.
2. **Closed testnet:** Add validator identity and signed block production; known operators produce blocks with PoA. Separate the chain ID/protocol version and publish the genesis hash.
3. **Open testnet:** Expand the validator set, test slashing and attestation rules, and perform the reset and hard-fork rehearsal in `docs/ROADMAP.md` Phase 8.
4. **Mainnet:** Fix the PoS activation height in genesis or through an upgrade mechanism; disable PoA authority. Approve final parameters after testnet measurements and audit.

## Consequences and Open Work

- ADR-0004 defines deterministic finality and slot-time targets based on this proposal.
- ADR-0005 builds validator incentives, stake, and slashing economics around the native asset.
- ADR-0006 defines how to signal the PoA-to-PoS upgrade and how to trigger an emergency stop.
- Reprioritize `docs/ROADMAP.md` Phase 1 items (difficulty adjustment, coinbase, reorg limit, timestamp, PoS validator set) after the selection is approved.
