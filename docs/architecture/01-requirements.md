# 01 — Requirements and Assumptions

- Status: Proposed
- Tarih: 2026-12-03
- Scope: `docs/ROADMAP.md` Phase 0 — decisions before the public network

This document lists the assumptions underlying the ADRs and the requirements the public network must meet. These requirements have not been implemented; the current code is a local prototype.

## Assumptions

| ID | Assumption | Source |
| --- | --- | --- |
| A-1 | The repository is a local prototype and is considered unsuitable for production use beyond training/devnet. | `docs/ROADMAP.md`, `docs/DEVNET.md` |
| A-2 | The target is a public, permissionless network; participation will not be restricted to a closed operator group. | `docs/ROADMAP.md` Phase 8 |
| A-3 | Current consensus is fixed 8-bit PoW; difficulty comes from genesis and does not change between blocks. `cumulative_work`/tie-break is deterministic but provides no production security guarantee. | `genesis.json`, `docs/PROTOCOL.md`, `src/block.rs`, `src/chain.rs`, `docs/architecture/adr/0010-p2p-connectivity.md` |
| A-4 | The current economy has no block reward and requires `fee = 0`; genesis assigns `1000000` smallest units to a single faucet address, and the faucet seed is for local testing only. | `genesis.json`, `docs/PROTOCOL.md`, `docs/DEVNET.md`, `src/main.rs` |
| A-5 | Current P2P is unauthenticated: TCP + 4-byte length-prefixed JSON, 16 MiB frame, chain ID/protocol version handshake, full JSON snapshot exchange. | `src/main.rs`, `docs/architecture/adr/0010-p2p-connectivity.md`, `docs/PROTOCOL.md` |
| A-6 | The current HTTP API provides no auth/TLS; it defaults to loopback, with `ALLOW_REMOTE_API=1` opt-in, a 64 KiB body limit, 10,000 pending-transaction limit, and CORS `*`. | `src/main.rs`, `docs/architecture/adr/0010-p2p-connectivity.md` |
| A-7 | Storage is a JSON snapshot written atomically using fsync/rename; startup replays from genesis; unknown `snapshot_version = 1` versions are rejected. Block headers have no state root. | `src/chain.rs`, `src/main.rs`, `docs/PROTOCOL.md`, `docs/ROADMAP.md` Phase 3 |
| A-8 | A browser participant is a light client/optional worker miner; it cannot open arbitrary TCP connections and is not an always-on full node. | `docs/architecture/adr/0010-p2p-connectivity.md` |
| A-9 | In Phase 0, code, Cargo.toml, compose, scripts, and existing files are not changed; only new Markdown files are produced. | User instruction |
| A-10 | All ADRs are **Proposed**; Phase 1 implementation does not start without user approval. | `docs/ROADMAP.md` Phase 0 |
| A-11 | Unmeasured performance/economic figures may only be stated with an "estimate" label; facts read from code are cited. | User instruction |

## Requirements

### Functional

| ID | Gereksinim | ADR |
| --- | --- | --- |
| FR-1 | The first public release supports signed native transfers, balance/nonce state transitions, a wallet, and explorer/light-client reads. Tokens, DEX, and VM are subject to a separate decision in a later phase. | 0001 |
| FR-2 | State transitions are deterministic; the same block and state produce the same result across nodes and targets. Preserve the atomic behavior of the current `Chain::transition`. | 0001, 0003 |
| FR-3 | The network uses consensus suitable for public participation. PoA is only a closed-testnet/bootstrap tool; the mainnet target is PoS. | 0003 |
| FR-4 | Finality is presented to users as an unambiguous state: finalized/not finalized. Reorg and checkpoint policies are tied to this state. | 0004 |
| FR-5 | Block time, block size/gas limit, and TPS targets are measurable and configurable; the current 16 MiB frame or 10,000-item pool limits are not used as capacity limits. | 0004 |
| FR-6 | The fee model, supply/rewards, genesis allocation, and vesting rules are explicitly defined in the mainnet genesis file and relevant ADRs. | 0005 |
| FR-7 | Protocol upgrades are versioned; breaking changes are coordinated through an activation height/signal and a new chain ID/protocol version. | 0006 |
| FR-8 | Follow the devnet → closed testnet → open testnet → mainnet sequence and enforce exit criteria at every stage. | 0008 |

### Security

| ID | Gereksinim | ADR |
| --- | --- | --- |
| SR-1 | The threat model covers attacker hash power or stake share, Sybil, eclipse, DoS, spam, and MEV. | 0002 |
| SR-2 | For a PoS target, validator identity, stake weight, slashing, and attestations are verifiable; if PoW is selected, dynamic difficulty and rewards are required. | 0002, 0003 |
| SR-3 | P2P peer identity is bound to authenticated transport; peer diversity and seed topology reduce eclipse risk. | 0002 |
| SR-4 | API and P2P layers have per-peer rate limits, message-size quotas, connection limits, and a ban mechanism; public RPC is separated from the core node. | 0002 |
| SR-5 | Fees/base fees impose a cost on spam; mempool nonce ordering, balance reservation, and fee priority are preserved. | 0002, 0005 |
| SR-6 | If token/DEX functionality is added, analysis of MEV, price manipulation, flash loans, and front-running is completed before mainnet. | 0001, 0002 |
| SR-7 | Replay, domain separation, and signature-malleability controls undergo independent security review. | 0002, 0007 |

### Operations and Compliance

| ID | Gereksinim | ADR |
| --- | --- | --- |
| OR-1 | Numeric performance/economic parameters are not fixed without testnet telemetry; targets labeled `estimate` are updated through measurement. | 0004, 0005, A-11 |
| OR-2 | Upgrade, emergency, and incident-response processes are documented; a postmortem is required for critical bugs. | 0006 |
| OR-3 | Publish the genesis hash, allocation, and vesting table; exclude the dev faucet seed from mainnet. | 0005, 0008 |
| OR-4 | Complete legal/compliance reviews (token issuance, KYC/AML, licensing, regional restrictions, data protection) before the mainnet go/no-go. | 0007, 0008 |
| OR-5 | Mainnet does not launch until the security audit, dependency audit, and hard-fork rehearsal are complete. | 0007, 0008 |

## Traceability

| ADR | Decision | Key requirements |
| --- | --- | --- |
| 0001 | Use case | FR-1, FR-2 |
| 0002 | Threat model | SR-1 … SR-7 |
| 0003 | Consensus | FR-3, SR-2 |
| 0004 | Finality/capacity | FR-4, FR-5, OR-1 |
| 0005 | Economics | FR-6, SR-5, OR-3 |
| 0006 | Governance | FR-7, OR-2 |
| 0007 | Legal/compliance | OR-4 |
| 0008 | Network launch | FR-8, OR-3, OR-5 |

## Definitions

- **Canonical chain:** The chain selected by all correct nodes starting from the same genesis and applying the same fork-choice rule.
- **Finality:** The state in which a block can no longer be reverted; this document assumes a deterministic finality target.
- **Estimate:** An unmeasured numeric target for the initial design; it is not accepted as a protocol parameter.
- **PoA bootstrap:** Block production by known validators on a closed testnet; not the final public/mainnet state.
