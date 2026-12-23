# Testnet-Ready Protocol: Design

- Status: Approved by the project owner (2026-12-22)
- Source: `docs/ROADMAP.md` "Next up" items 1, 2 and 4; ADR-0009

## Intent

Make every change that breaks the chain before a network exists, and remove the limits that would hurt a long-running testnet. Hosting the testnet is a later package.

## Goals

1. **Identity.** The coin is `Weya`, symbol `WEYA`, 6 decimals. Chain IDs are `weya-devnet-1`, `weya-testnet-1` and `weya-mainnet-1`. Every `BLOCKCHAIN-CORE-*` domain tag becomes `WEYACHAIN-*`. The protocol version becomes 4, so old data fails loudly.
2. **Bounded memory.** A node keeps all headers and only recent block bodies in memory. Older bodies are read from the database. Checking a transaction or block no longer copies all balances.
3. **Fair pending pool.** When the pool is full, a transaction with a higher fee replaces the cheapest one without breaking any sender's nonce order. One sender may hold at most 100 pending transactions.
4. **Visible confirmations.** The explorer shows confirmations per block. The wallet shows them for transactions sent in the current tab session. 10 confirmations count as final, a display placeholder until measured (ADR-0009).
5. **Pruning fix.** The smallest allowed `keep_blocks` must be enough for the deepest allowed reorg.

## Non-goals

TLS, OpenAPI, full address history, replace-by-fee for the same nonce, incoming-payment tracking, deployment, final economic parameters.

## Constraints

- Wallet backups stay valid: an address is `SHA256(public key)` and carries no domain tag.
- Old chains are not migrated. Compose uses new volume names; existing volumes are not deleted.
- The testnet genesis has no allocations: the previous address has no documented owner. The public devnet faucet stays.
- No new dependencies. Rust 1.90 and the library's WASM build keep working.
- UI text stays English, like the rest of the UI.

## Approaches to memory

| Approach | Trade-off |
| --- | --- |
| **A. Headers and a window of bodies in memory, the rest on disk (chosen)** | Fits the existing database. Headers still grow, about 200 bytes per block, or roughly 210 MB per year at 30 s blocks. |
| B. Everything on disk | Near-constant memory, but fork choice and validation would be rewritten around storage. |
| C. Leave as is | No work, but memory grows with every transaction ever made. |

## Design

**State.** `StateTree` already holds every balance and nonce, and cloning it is O(1). It becomes the only in-memory account store; the two `HashMap`s in `Chain` go away.

**Headers.** A `HeaderChain` stores header, hash and cumulative work per height, in shared chunks of 1024. Cloning a chain copies chunk pointers, not headers.

**Bodies.** `ChainParams::body_window()` is `max_reorg_depth + coinbase_maturity + 10`, or unlimited when reorg depth is unlimited. Undoing the deepest reorg also undoes rewards that matured up to `coinbase_maturity` blocks before the fork, so the two add up. Bodies leave memory only after they are saved. Pruned nodes use the same number as the minimum `keep_blocks`; today the code uses the maximum of the two values, which is too small.

**Sync.** A long download is installed and saved in stages of 256 blocks once the partial chain beats the local one, so it does not collect in memory.

**Pool.** A transaction cannot be mined before the same sender's earlier ones, so its effective fee is the lowest fee among itself and its predecessors. Only a sender's last transaction can be evicted. The victim is the last transaction with the lowest effective fee, newest first on ties, never the new transaction's own sender. The newcomer needs a strictly higher effective fee. HTTP and P2P use the same rule. After a reorg, transactions are requeued in nonce order.

**Confirmations.** `GET /transaction?hash=` reports `pending`, `confirmed` with height, block hash and count, or 404 `unknown`. A transaction in the tip has 1 confirmation. `/status` reports `confirmations_required`. Pruned nodes index the blocks they keep.

## Done when

Rust and web tests, clippy and the WASM build pass; the Docker devnet, fork, pool, crash and split smoke tests pass; and a measurement shows that retained memory per added block stays below 1 KiB while bodies are larger.
