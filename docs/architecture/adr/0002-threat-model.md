# ADR-0002: Threat Model

- Status: Proposed (revised per ADR-0009 on 2026-12-04; pending project owner approval)
- Tarih: 2026-12-03
- Source: `docs/ROADMAP.md` Phase 0/Phase 6, `src/main.rs`, `src/chain.rs`, `src/block.rs`, `docs/architecture/adr/0010-p2p-connectivity.md`, ADR-0009

## Context

`docs/DEVNET.md` explicitly describes the current network as a local prototype. The code has the following properties: difficulty is fixed at `8` in `genesis.json`, and `src/chain.rs::transition` requires blocks to use the tip's difficulty; there is no block reward, and transactions with `fee != 0` are rejected with `FeesNotSupported`. The peer layer uses unauthenticated TCP/JSON; its handshake includes `wire_version`, `chain_id`, `protocol_version`, height, tip hash, and `cumulative_work`, but no peer identity/public key. Snapshots are validated by replay, with genesis hash and common ancestor checks; this ensures a peer's proposed chain obeys the rules but does not prevent network-layer attacks.

This ADR records which attacker assumptions form the basis for the public network and whether the current code addresses each threat.


> **ADR-0009 revision (2026-12-04):** This ADR was updated to match the accepted decision package in ADR-0009 (PoW, probabilistic finality, no PoS/PoA, worthless test coin). PoS/PoA/validator/stake references were changed to the PoW path; attacker power is hash power, and no economic security is claimed (the network is labeled a "worthless coin").

## Options

### Option 1 — Local Devnet Threats Only (simplest option)

Assume no attacker; tests for malformed messages and chain ID mismatches are sufficient. The existing smoke tests (`peer-hardening-smoke.cjs`, `peer-mismatch-smoke.cjs`) correspond to this level.

- Pro: Lowest cost; compatible with the current code.
- Con: Provides no security claim for a public network.
- Con: Economic incentives, Sybil, and finality risks are not defined.

### Option 2 — Permissioned Operator Threats

Assume attackers come only from outside the network; nodes and miners are run by known operators. Internal operators are trusted.

- Pro: Reduces Sybil costs; practical for a closed testnet.
- Pro: Compatible with the "controlled launch" in `docs/ROADMAP.md` Phase 8.
- Con: Conflicts with the public-network goal; operator misconduct requires accountability (PoW has no slashing).
- Con: Consensus majority becomes dependent on a single operator group.

### Option 3 — Permissionless Public Attacker (RECOMMENDED)

Assume an attacker can rent or buy hash power, create many identities, isolate peer connections, flood API/P2P layers, and manipulate transaction ordering as a block producer.

- Pro: Consistent with the public-network goal.
- Pro: Produces concrete requirements for the PoW, finality, and economics decisions in ADR-0009.
- Con: Most defenses are absent from the current code; Phase 1–2 workload increases.

## Comparison

| Criterion | Option 1 | Option 2 | Option 3 |
| --- | --- | --- | --- |
| Suitability for public network | No | Temporary | Yes |
| Compatibility with current code | High | Medium | Low |
| Security review scope | Narrow | Medium | Broad |
| Sufficient for mainnet go/no-go | No | No | Yes (once defenses are complete) |

## Recommendation

**Option 3 is RECOMMENDED:** Base the threat model on a permissionless public network. Use Option 2 only as a temporary operational assumption during closed testnet/bootstrap (known operators, ADR-0008); Option 1 applies only to the current devnet.

## Threat Catalog

| Threat | Current code | Public target |
| --- | --- | --- |
| Attacker power (hash) | `src/chain.rs::cumulative_work` computes `sum(2^difficulty)`, with the smaller tip hash winning ties; however, difficulty is fixed at 8 and there are no rewards. Therefore, there is currently no attacker cost model or economic security claim. | ADR-0009 decision 3: PoW. 256-bit target, dynamic difficulty, coinbase reward, median-time timestamp rule. A small PoW chain is a target for 51% and selfish-mining attacks; manage this with a reorg-depth limit, temporary signed checkpoint, and the label "no security claims, worthless coin." Set numeric thresholds after measurement. |
| Sybil | No peer identity/public key in handshake; `chain_id`/`protocol_version` only verify network identity. Peer list is static via `PEER_POOL_ADDRESSES` and `PEER_ADDRESS`. Static env list is for local testing. | Peer ID = public key, authenticated transport, peer scoring, and bootstrap/seed diversity. In PoW, consensus weight is hash power; identity count gives no voting rights, and the Sybil surface is P2P resource consumption. |
| Eclipse | Node can sync through a single `PEER_ADDRESS`; no peer selection or subnet diversity. Snapshot validation checks chain rules but does not protect the node from isolation in a malicious peer set. | Multiple seeds, subnet/AS diversity, headers-first sync, and at least one verified independent source; Phase 2 items in `docs/architecture/adr/0010-p2p-connectivity.md`. |
| DoS | Current limits: peer frame 16 MiB, HTTP body 64 KiB, pending pool 10,000, peer timeout 10 s, HTTP timeout 5 s. No authentication, per-peer rate limit, global connection limit, or ban list. `docs/architecture/adr/0010-p2p-connectivity.md` records these as pre-production work. | Peer/API rate limits, connection and message-size quotas, peer bans, transaction-validation cost limits for resource consumption, and separation of public RPC from core node. |
| Spam | `fee = 0` is required; nonzero fees are rejected. `validate_pending` enforces sequential nonces and balance reservation; pool capacity is 10,000. Without fees, there is no persistent spam cost; no mempool priority/gas limit. | Fee model and minimum fee (ADR-0009 decisions 3 and 5), block-size limit (ADR-0009 decision 3), mempool eviction and fee priority. |
| MEV | No DEX/contracts, no tips (fee=0). Block producer chooses transaction order using `valid_pool_prefix`; explorer/gateway trusts the API. Therefore, no tip-based MEV today, but reordering/censorship surface exists. | Measure reordering and censorship under transfer-only scope; if token/DEX is added, analyze front-running, sandwich, and flash-loan attacks (ADR-0001, `docs/ROADMAP.md` Phase 5). |
| Long-range / replay | `chain_id` and `protocol_version` are included in tx signatures; peer sync requires genesis hash and common ancestor; snapshots are versioned with `snapshot_version = 1` and replay-validated. | PoW: reorg-depth limit and temporary signed checkpoint (ADR-0009 decision 3), timestamp rules. Weak subjectivity is specific to PoS and out of scope. `docs/ROADMAP.md` Phase 1 keeps this as open work. |

## Consequences and Open Work

- None of these defenses are implemented by this ADR; they belong to Phase 1 (consensus/economics) and Phase 2 (P2P).
- Attack scenarios in `docs/ROADMAP.md` Phase 6 (51%, selfish mining, double-spend, spam, eclipse, DoS) form the test plan for this catalog.
- The PoW selected in ADR-0009 ties numeric thresholds in the "attacker power" row (reorg limit, confirmation count K) to measurement; do not set thresholds before measuring.
- If ADR-0009 assumption A-1 (coin has no real value) changes, reopen this threat model as ADR-0010.
- If transfer-only scope is approved in ADR-0001, MEV scope remains narrow; otherwise a separate DEX/MEV ADR is needed.
