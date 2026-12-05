# ADR-0009: Accepted Decision Package (Scope, Consensus, Finality, Coin Name)

- Status: Accepted
- Tarih: 2026-12-03
- Decision owner: project owner ("let's do it as you suggested")
- Supersedes: ADR-0003 (Superseded), ADR-0004 (Superseded), ADR-0005 (Superseded). Approves and expands ADR-0001.
- Rationale: independent review of the PoA→PoS proposal and of `src/block.rs` and `src/chain.rs`.

## Context

An earlier proposal was to start with PoA in Phase 0 and move to PoS. Review found this weak for the following reasons: PoS is the most expensive component for a team of this size (a very small team); staking a worthless testnet coin provides no security; consensus would be implemented twice; the browser-mining vision would be lost; and a 12-second slot was based on Ethereum, not measurement.

This decision assumes the network is a **test/showcase network with no real monetary value** (A-1). If this assumption changes, the consensus decision will be reopened as ADR-0010.

## Decisions

1. **Scope:** The first public release supports native coin transfers only. Tokens and DEX/AMM remain in Phase 5 (ADR-0001 accepted).
2. **Transaction format:** `Transaction` becomes a typed and versioned structure (enum). This allows coinbase, fees, and future tokens to be added as transaction types. `protocol_version` is incremented. Treat this as a hard fork; the devnet may be reset.
3. **Consensus:** **PoW** through the end of the open testnet. PoS is removed from the target; PoA is not planned.
    - Difficulty is expressed as a 256-bit `target` comparison (the current leading-zero-bit rule changes difficulty only by doubling/halving, causing block-time jumps). `cumulative_work` becomes the sum of `2^256 / target`.
    - Dynamic difficulty adjustment, block reward (coinbase) and maturity, minimum fee, block-size limit, median-time timestamp rule.
    - Reorg depth limit and temporary signed checkpoint. This is intentional, temporary centralization; review it when the testnet ends.
    - Clearly label the network "no security claims, worthless coin."
4. **Finality:** Probabilistic. The wallet/explorer displays a confirmation counter. Initial target block time is 30 seconds (**estimate**, to be set through testnet measurements). Determine confirmation count K and reorg limit through measurement.
5. **Economics:** Block rewards and fees use a worthless test coin. Numeric supply/reward parameters will be documented as a separate decision after measurement. ADR-0005's PoS issuance, burn, and vesting proposal is out of scope.
6. **Configurable main coin name:** The coin name, symbol, and number of decimal places are not hard-coded; they are defined in a `coin` block in `genesis.json` (e.g. `name`, `symbol`, `decimals`). A placeholder is used initially and may be changed later.
    - `amount`/`fee` are always integer counts of the smallest unit on-chain; `decimals` is for display only (consistent with `docs/PROTOCOL.md`).
    - Coin metadata is part of the genesis configuration and bound to the genesis hash. Nodes with different names/symbols/decimals are therefore rejected during handshake when trying to join the same network.
    - The API (e.g. `/status`), CLI, wallet, and explorer read the name/symbol from this metadata instead of hard-coding them.

## Reconsideration Triggers

- If the coin gains real monetary value or an exchange/fast deterministic finality becomes necessary: a small PoW chain becomes a 51% attack target; reconsider PoA (permissioned) and PoS in a new ADR.
- If the team and audit budget grow substantially and a real community forms: PoS may be reconsidered.
- If browser mining is abandoned, PoA's relative cost decreases.

## Consequences

- PoW items (target, dynamic difficulty, coinbase/maturity, fees, block limit, timestamp, reorg/checkpoint) take priority in `docs/ROADMAP.md` Phase 1. PoS items are deferred.
- Phase 2 (headers-first sync, block gossip) takes higher priority because it directly affects the fork rate under PoW.
- Phase 3 is unchanged; a state root for light clients is not required before the testnet.
- Open: ADR-0002 (threat model), 0006 (governance), 0007 (legal), and 0008 (launch path) remain `Proposed` and should be reviewed against this decision package. In particular, update PoA/PoS references in 0002 and 0008.
