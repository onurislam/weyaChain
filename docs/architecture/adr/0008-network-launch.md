# ADR-0008: Network Launch Path and Exit Criteria

- Status: Proposed (revised per ADR-0009 on 2026-12-04; pending project owner approval)
- Tarih: 2026-12-03
- Source: `docs/ROADMAP.md` Phase 8, `docs/DEVNET.md`, `genesis.json`, ADR-0009 (supersedes ADR-0003/0004/0005), ADR-0006, ADR-0007

## Context

`docs/ROADMAP.md` marks the devnet complete. `docs/DEVNET.md` and `compose.yaml` describe a three-node local Compose network, fixed 8-bit PoW, no rewards, and TCP/JSON peer and pending-pool tests. The roadmap also calls for "5–10 nodes across several regions, with known operators" on the closed testnet; a "faucet, explorer, documentation, and incentivized test program" on the open testnet; and a testnet reset/hard-fork rehearsal, closure of audit findings, genesis ceremony, and controlled launch. The current code should not be moved to a public network without production/stakeholder approval.

This ADR defines the sequence of stages and the exit criteria for each; it does not change code, compose, or scripts.


> **ADR-0009 revision (2026-12-04):** This ADR was updated to match the accepted decision package in ADR-0009 (PoW, probabilistic finality, no PoS/PoA, worthless test coin). The stages were rewritten for the PoW path. ADR-0009 selects PoW "through the end of the open testnet"; a mainnet stage is considered only if assumption A-1 (worthless coin) changes, at which point consensus is reopened as ADR-0010.

## Options

### Option 1 — Go Directly from Devnet to Mainnet (simplest option)

Change the parameters of the current three-node local network and expose it publicly.

- Pro: Shortest path.
- Pro: Existing smoke tests can be used as-is.
- Con: Fixed 8-bit difficulty, no rewards, fee=0, unauthenticated API, and TCP/JSON P2P provide no public security.
- Con: Skips ADR-0006/0007 reviews and parameters in ADR-0009 that await measurement.

### Option 2 — Devnet → Closed Testnet → Open Testnet → Mainnet (RECOMMENDED)

Controlled launch: PoW among known operators on the closed testnet; open PoW participation (dynamic difficulty, test coin rewards) on the open testnet; audit and genesis ceremony before mainnet.

- Pro: Fully aligned with `docs/ROADMAP.md` Phase 8.
- Pro: Provides a natural environment for setting dynamic difficulty, rewards, fees, reorg limit, and checkpoint parameters (ADR-0009) through measurement.
- Pro: Complete ADR-0007 reviews and the ADR-0006 hard-fork rehearsal before mainnet.
- Con: Longest path; requires operator coordination and a cost plan.

### Option 3 — Skip the Open Testnet and Launch Mainnet

Treat the closed testnet as sufficient and proceed directly to mainnet.

- Pro: Faster than Option 2.
- Pro: Easier to coordinate with fewer operators.
- Con: Permissionless P2P, faucet abuse, and MEV/spam behavior cannot be measured without real users.
- Con: Does not meet the open-testnet item in `docs/ROADMAP.md` Phase 8.

## Comparison

| Criterion | Option 1 | Option 2 | Option 3 |
| --- | --- | --- | --- |
| Public security maturity | Low | High | Medium |
| Roadmap alignment | Weak | Strong | Partial |
| Real user feedback | None | Yes | None |
| Audit/rehearsal coverage | None | Full | Partial |

## Recommendation

**Option 2 is RECOMMENDED.** Read the exit criteria below as "do not proceed to the next stage until all are met." This ADR does not invent numeric durations/thresholds; set them through testnet telemetry and audit results.

## Stages and Exit Criteria

| Stage | Current state / entry | Exit criteria |
| --- | --- | --- |
| **Devnet** | `[x]` complete. Three Compose nodes, `browser-first-local-devnet-v2`, difficulty 8, no rewards, JSON snapshots, TCP/JSON P2P, local smoke tests (`docs/DEVNET.md`). | Not considered public. Approve Phase 0 ADRs; do not put production genesis/faucet seeds on devnet. |
| **Closed testnet** | Known operators, 5–10 nodes across several regions (`docs/ROADMAP.md` Phase 8). PoW per ADR-0009, with dynamic difficulty, test coin rewards, fees, and temporary signed checkpoints/reorg limit. | Publish network identity and genesis hash; test peer auth, chain ID/protocol version separation, and replay validation; document node/miner operators, checkpoint signers, and emergency procedures; record mining, difficulty adjustment (30-second target block time, estimate), and sync observations. |
| **Open testnet** | Faucet, explorer, documentation, incentivized test program (`docs/ROADMAP.md` Phase 8). Rehearse public PoW mining (including browser mining) and test coin rewards. | Measure DoS/spam limits under public participation; update ADR-0009 `estimate` parameters (30-second block time, confirmation count K, reorg limit) with real measurements and review temporary checkpoint policy; rehearse testnet reset and hard fork; verify faucet abuse controls. |
| **Pre-mainnet** | Audit findings, legal reviews, genesis ceremony (`docs/ROADMAP.md` Phase 8/9). | Complete ADR-0007 reviews; rehearse ADR-0006 upgrade/emergency process; close security and dependency audit findings; publish the genesis file, genesis hash, allocation, and vesting table. |
| **Mainnet** | Controlled launch: operator-led first (with temporary checkpoint), then permissionless without checkpoints (`docs/ROADMAP.md` Phase 8). | Disable temporary checkpoint authority under the ADR-0006 activation rule or retain it with documented rationale (ADR-0009 decision 3); document finality policy and wallet/exchange waiting times; prepare monitoring/alerts and incident response; record the go/no-go decision. |

## Consequences and Open Work

- Preserve current devnet data (named volumes); perform the migration in `docs/ROADMAP.md` Phase 3 and faucet removal in Phase 4 using a separate genesis/chain ID.
- `docs/DEVNET.md` describes the current chain as educational/prototype; this ADR does not change that.
- ADR-0009 decision 5 does not set mainnet genesis figures in this ADR; publish them as outputs of the genesis ceremony.
- Approval of ADR-0008 means Phase 0 decisions are complete; Phase 1 implementation starts after this approval.
