# ADR-0005: Economics — Supply, Rewards, Fees, Genesis Allocation, and Vesting

- Status: Superseded by ADR-0009 (PoW + test coin reward; PoS issuance out of scope)
- Tarih: 2026-12-03
- Source: `docs/ROADMAP.md` Phase 0/Phase 1/Phase 5, `docs/PROTOCOL.md`, `genesis.json`, `src/chain.rs`, `src/transaction.rs`, `src/main.rs`, ADR-0003

## Context

`genesis.json` currently allocates `1000000` smallest units to a single faucet address; the chain ID is `browser-first-local-devnet-v2` and the protocol version is `1`. `src/chain.rs::genesis_block` writes these allocations as pseudo-transactions with `from = [0;32]`, `pubkey = [0;32]`, `signature = [0;64]`, `chain_id = ""`, `protocol_version = 0`, and `fee = 0`; `Chain::new` loads them directly as balances. `docs/PROTOCOL.md` states that there is no block reward, nonzero fees are rejected with `FeesNotSupported`, and the faucet seed is shown only with the `DEV_FAUCET_SEED=local-test-seed-v1` local marker. `src/transaction.rs::signing_bytes` already includes `fee` in the signature, so changing the fee model changes state-transition and validation rules, not the signature format. The code has no vesting, locking, or released-amount concept; genesis balances are immediately spendable.

The Ethereum PoS reference mentions the distinction between base-fee burn and proposer tips; this is a reference, not an economic measurement for this project.

## Options

### Option 1 — Keep the Prototype Economy (simplest option)

Fixed genesis supply, no block reward, `fee = 0` required, faucet address exposed on devnet.

- Pro: Fully compatible with current code; no new accounting.
- Pro: Test and wallet flows remain simple.
- Con: No validator/miner incentive; no public-network security budget (ADR-0003).
- Con: Without fees, spam has no cost (ADR-0002).
- Con: The dev faucet seed cannot be used on mainnet; `docs/ROADMAP.md` Phase 4 requires its removal.

### Option 2 — PoW Issuance + Fees

Miner model that collects fees and receives block rewards (coinbase, maturity).

- Pro: Compatible with ADR-0003 Option 1; intuitive for mining pools.
- Pro: Fees, spam costs, and rewards provide a security budget.
- Con: Economic security depends on hash power; `docs/ROADMAP.md` Phase 1 requires coinbase, maturity, and difficulty work.
- Con: Conflicts with the deterministic finality target (ADR-0004).

### Option 3 — PoS Issuance + Burn/Tip Fees + Vesting (RECOMMENDED)

Native-asset supply is managed through genesis allocations and staking rewards; transaction fees are split into a base fee (burn) and proposer tip; team/foundation/treasury allocations are released through vesting.

- Pro: Compatible with the PoA→PoS proposal in ADR-0003 and deterministic finality in ADR-0004.
- Pro: Splitting fees makes user costs and proposer incentives independently traceable.
- Pro: Genesis allocations and vesting can be verified in a transparent pre-mainnet genesis ceremony (ADR-0008).
- Con: Current state transitions have no fees, rewards, burns, locks, or vesting; all are new rules.
- Con: Numeric economic parameters cannot be set without measurement and legal review (ADR-0007).

## Comparison

| Criterion | Option 1 | Option 2 | Option 3 |
| --- | --- | --- | --- |
| Compatibility with current code | High | Medium | Low |
| Security incentive | None | Hash power | Stake |
| Spam cost | None | Yes | Yes |
| Implementation/oversight cost | Low | Medium | High |

## Recommendation

**Option 3 is RECOMMENDED:** Mainnet economics are based on PoS issuance, base-fee burn + proposer tips, and a vesting-enabled genesis allocation. The devnet's `1000000` smallest units and single faucet allocation are local prototype data only; mainnet supply, allocation list, and vesting schedule are published in a separate genesis file. This ADR proposes no numeric supply/reward ratios; any figures, even **estimates**, are added after testnet measurement and approval.

### Rules for the Recommended Model

- **Supply:** Total supply = genesis allocations + validated block issuance. Set the fixed cap and emission schedule in the mainnet decision; the current `u64` amount type already imposes a limit, but that is not an economic decision.
- **Rewards:** Issue rewards per block to the stake-validating proposer/attestor; parameterize exact amounts and slashing penalties after the testnet. The devnet's "no reward" rule is not retained.
- **Fees:** The `fee` field is already signed in the transaction; state transition debits `amount + fee`, credits `amount` to the recipient, burns the base fee, and credits the tip to the proposer. Remove the `fee = 0` requirement; manage minimum/base fee calculations alongside block size (ADR-0004).
- **Genesis allocation:** Publish an address → amount list in `genesis.json` format; total-supply overflow is already checked by `GenesisConfig::build_chain`. Exclude the dev faucet seed from the mainnet allocation.
- **Vesting:** Apply a cliff and gradual release for team/foundation/treasury shares. Current `Chain` stores only `balances`/`nonces`; vesting requires a new state field or module. This does not break the transfer-only scope in ADR-0001; validate it as a native-asset lock rule in state transitions.

## Consequences and Open Work

- The "block reward and fee mechanism," "coinbase and maturity," and "mempool fee priority" items in `docs/ROADMAP.md` Phase 1 are implementation work for this ADR.
- ADR-0007 requires review of genesis allocations for token/political risk and KYC/AML; this ADR draws no legal conclusions.
- ADR-0006 defines how fee parameters and issuance changes are handled through upgrades.
- The mainnet genesis hash, allocation table, and vesting proofs are outputs of the genesis ceremony in ADR-0008.
