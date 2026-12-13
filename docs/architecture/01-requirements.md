# 01 — Requirements and Assumptions

- Status: Living document (written 2026-12-03, updated after ADR-0009)
- Scope: what the public network must satisfy before an open testnet and, later, a mainnet decision

This document lists the assumptions behind the ADRs and the requirements a public WeyaChain network must meet. Progress against them is tracked in `docs/ROADMAP.md`; this file stays the acceptance bar.

## Assumptions

| ID | Assumption | Source |
| --- | --- | --- |
| A-1 | The network is a test and showcase network; the coin has no real monetary value. If this changes, consensus, threat model and compliance are revisited. | ADR-0009 |
| A-2 | The target is a public, permissionless network; participation is not restricted to a closed operator group. | `docs/ROADMAP.md` Phase 8 |
| A-3 | Consensus is SHA-256 proof of work with a 256-bit target, dynamic retargeting and most-cumulative-work fork choice. | ADR-0009, `docs/PROTOCOL.md` |
| A-4 | The economy uses a test-coin block reward, a minimum fee and coinbase maturity. All numeric values in genesis are placeholders until measured on a testnet. | ADR-0009, `genesis.json` |
| A-5 | Native P2P is authenticated and encrypted (Noise XX, Ed25519 peer identities) with headers-first sync. | ADR-0010, `docs/PROTOCOL.md` |
| A-6 | The HTTP API has no authentication or TLS. It binds to loopback by default; the `gateway` process is the intended public entry point. | `docs/PROTOCOL.md`, `docs/DEVNET.md` |
| A-7 | Chain data lives in an embedded redb database; block headers commit to a state root. | Design note 0002 |
| A-8 | A browser participant is a light client and optional worker miner; it cannot open arbitrary TCP connections and is not an always-on full node. | ADR-0010 |
| A-9 | Unmeasured performance and economic figures are always labelled as estimates; facts about the code cite the source file. | Project convention |

## Requirements

### Functional

| ID | Requirement | ADR |
| --- | --- | --- |
| FR-1 | The first public release supports signed native transfers, balance/nonce state transitions, a wallet, and explorer/light-client reads. Tokens, DEX, and VM are subject to a separate decision in a later phase. | 0001 |
| FR-2 | State transitions are deterministic; the same block and state produce the same result across nodes and targets. Preserve the atomic behavior of the current `Chain::transition`. | 0001, 0003 |
| FR-3 | The network uses consensus suitable for permissionless participation: proof of work with dynamic difficulty, a reorg depth limit and temporary checkpoints until the open testnet ends. | 0009 |
| FR-4 | Finality is probabilistic and shown to users as a confirmation count; the recommended number of confirmations and the reorg limit are set from testnet measurements. | 0009 |
| FR-5 | Block time, block size/gas limit, and TPS targets are measurable and configurable; the current 16 MiB frame or 10,000-item pool limits are not used as capacity limits. | 0004 |
| FR-6 | The block reward, fee model, supply and genesis allocation are defined explicitly in the genesis file and documented in an ADR before any network that others join. | 0009 |
| FR-7 | Protocol upgrades are versioned; breaking changes are coordinated through an activation height/signal and a new chain ID/protocol version. | 0006 |
| FR-8 | Follow the devnet → closed testnet → open testnet → mainnet sequence and enforce exit criteria at every stage. | 0008 |

### Security

| ID | Requirement | ADR |
| --- | --- | --- |
| SR-1 | The threat model covers attacker hash power, Sybil, eclipse, DoS, spam and MEV. | 0002 |
| SR-2 | Proof of work includes dynamic difficulty, block rewards and timestamp rules that resist time-warp manipulation; 51% and selfish-mining risks are documented. | 0002, 0009 |
| SR-3 | P2P peer identity is bound to authenticated transport; peer diversity and seed topology reduce eclipse risk. | 0002 |
| SR-4 | API and P2P layers have per-peer rate limits, message-size quotas, connection limits, and a ban mechanism; public RPC is separated from the core node. | 0002 |
| SR-5 | Fees impose a cost on spam; mempool nonce ordering, balance reservation, and fee priority are preserved. | 0002, 0009 |
| SR-6 | If token/DEX functionality is added, analysis of MEV, price manipulation, flash loans, and front-running is completed before mainnet. | 0001, 0002 |
| SR-7 | Replay, domain separation, and signature-malleability controls undergo independent security review. | 0002, 0007 |

### Operations and Compliance

| ID | Requirement | ADR |
| --- | --- | --- |
| OR-1 | Numeric performance and economic parameters are not fixed without testnet telemetry; targets labelled as estimates are updated through measurement. | 0009, A-9 |
| OR-2 | Upgrade, emergency, and incident-response processes are documented; a postmortem is required for critical bugs. | 0006 |
| OR-3 | Publish the genesis hash and allocation table; exclude the dev faucet seed from any public network. | 0008, 0009 |
| OR-4 | Complete legal/compliance reviews (token issuance, KYC/AML, licensing, regional restrictions, data protection) before the mainnet go/no-go. | 0007, 0008 |
| OR-5 | Mainnet does not launch until the security audit, dependency audit, and hard-fork rehearsal are complete. | 0007, 0008 |

## Traceability

| ADR | Decision | Key requirements |
| --- | --- | --- |
| 0001 | Use case | FR-1, FR-2 |
| 0002 | Threat model | SR-1 … SR-7 |
| 0009 | Decision package (consensus, finality, economics) | FR-3, FR-4, FR-6, SR-2, OR-1 |
| 0004 | Capacity (superseded; capacity still open) | FR-5 |
| 0006 | Governance | FR-7, OR-2 |
| 0007 | Legal/compliance | OR-4 |
| 0008 | Network launch | FR-8, OR-3, OR-5 |

## Definitions

- **Canonical chain:** The chain selected by all correct nodes starting from the same genesis and applying the same fork-choice rule.
- **Finality:** The point after which a block is not expected to be reverted. On this PoW network it is probabilistic and grows with the number of confirmations.
- **Estimate:** An unmeasured numeric target for the initial design; it is not accepted as a protocol parameter.
- **Checkpoint:** A pinned block hash that nodes refuse to reorganise past; a temporary, deliberately centralised safeguard during the testnet.
