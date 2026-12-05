# ADR-0001: Public Network Use Case

- Status: Accepted (scope expanded by ADR-0009: transaction format will be typed and versioned)
- Tarih: 2026-12-03
- Source: `docs/ROADMAP.md` Phase 0, `docs/PROTOCOL.md`, `src/transaction.rs`, `src/chain.rs`

## Context

The repository is currently a local prototype. `genesis.json` contains `chain_id = browser-first-local-devnet-v2`, `protocol_version = 1`, `difficulty = 8`, and a single faucet allocation (`1000000` smallest units). `src/transaction.rs` defines only signed transfers carrying `from`, `to`, `amount`, `fee`, and `nonce`. `src/chain.rs` updates balances and nonces during state transitions; there are no token balances, AMM pools, contract storage, or concept of gas. The project goal is to build a public network. `docs/ROADMAP.md` places tokens/AMM and smart contracts in Phase 5, after consensus and economics.

This ADR decides which use case the first public network release will support; the P2P, consensus, and economics ADRs should be read in light of this scope.

## Options

### Option 1 — Value transfers only (simplest option)

Signed transfers of the native asset, a wallet, an explorer, and a light-client view. The current `Transaction` model and `Chain::transition` directly support this use case. Tokens, DEX, and VM are deferred to later phases.

- Pro: Directly compatible with the current code; no new state schema or VM required.
- Pro: Threat model and economics can be analyzed within a narrower scope.
- Con: User value on a public network is limited; there is no pricing/liquidity mechanism.
- Con: Fees and validator incentives still need to be decided.

### Option 2 — Token + DEX

In addition to the native asset: a token standard, pool mathematics, swaps, and liquidity-provider shares. `docs/ROADMAP.md` lists this as a separate Phase 5.

- Pro: Richer use cases and economics.
- Pro: Creates a real surface for fee revenue and MEV analysis.
- Con: The current code has no token module, state root, or gas/gas limit; implementation and audit costs would be high.
- Con: MEV, price-manipulation, and spam risks in ADR-0002 must be addressed before mainnet.

### Option 3 — Smart-contract platform

An EVM- or WASM-like VM, gas metering, a sandbox, and general state transitions.

- Pro: The most general programmability.
- Pro: Everything, including tokens/DEX, can be built as contracts.
- Con: The current `BlockHeader` has no state root; `Chain` stores state in a `HashMap`; light-client proofs and deterministic gas execution would need to be built from scratch.
- Con: Security audit, DoD, and upgrade-management costs are highest.

> Note: An "educational network" is not proposed as a separate public use case in this ADR; the current devnet already serves that role (`docs/DEVNET.md`).

## Comparison

| Criterion | Option 1 | Option 2 | Option 3 |
| --- | --- | --- | --- |
| Compatibility with current code | High | Low | Very low |
| Security work before mainnet | Medium | High | Very high |
| User value | Medium | High | Very high |
| Schedule risk | Low | High | Very high |

## Recommendation

**Option 1 is RECOMMENDED:** The first public network release supports signed native transfers, a wallet, an explorer, and proof-based light-client reads. Tokens/DEX (Option 2) and smart contracts (Option 3) remain separate ADR and audit topics in `docs/ROADMAP.md` Phase 5; the current three-node devnet remains a training/integration environment.

Rationale: `src/transaction.rs` and `src/chain.rs` currently implement only this use case deterministically. `docs/PROTOCOL.md` requires zero fees and has no block reward; adding tokens/DEX or a VM would increase risk before economics and security decisions are settled. Phase 5 also follows consensus and economics in the `docs/ROADMAP.md` critical path.

## Consequences and Open Work

- ADR-0005 (economics) defines the fee/reward model for native transfers; this option does not recommend remaining fee-free.
- ADR-0002 (threat model) classifies MEV as "low under the current scope, high if DEX/VM is added."
- ADR-0004 raises the requirement for a state root/inclusion proof for light-client verification.
- This ADR proposes no code changes; it only narrows the scope of subsequent phases.
