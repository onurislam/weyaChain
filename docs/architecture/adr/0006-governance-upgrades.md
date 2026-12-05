# ADR-0006: Governance and Protocol Upgrades

- Status: Proposed (revised per ADR-0009 on 2026-12-04; pending project owner approval)
- Tarih: 2026-12-03
- Source: `docs/ROADMAP.md` Phase 0/Phase 1/Phase 7, `docs/PROTOCOL.md`, `docs/architecture/adr/0010-p2p-connectivity.md`, `src/transaction.rs`, `src/chain.rs`, `src/main.rs`, `genesis.json`, ADR-0009

## Context

The protocol is currently tightly pinned: `genesis.json` sets `protocol_version = 1`; `src/chain.rs` requires transaction `chain_id` and `protocol_version` to exactly match the chain; snapshots require `snapshot_version = 1` and reject unknown versions. The peer handshake rejects connections when `wire_version`, `chain_id`, or `protocol_version` do not match (`src/main.rs`, `docs/architecture/adr/0010-p2p-connectivity.md`). `docs/PROTOCOL.md` notes that the current consensus hash/Merkle change is incompatible with old snapshots and that the old volume must be preserved. This is sufficient for a local devnet, but a public network needs emergency patches, parameter changes, and hard-fork coordination.

ADR-0009 decision 2 increments `protocol_version` (typed Transaction, `docs/architecture/design/0001-typed-transaction.md`) and treats this as a hard fork; the devnet may be reset.

`docs/ROADMAP.md` requires hard-fork activation by upgrade height in Phase 1, incident response and critical-bug procedures in Phase 7, and a testnet reset/hard-fork rehearsal in Phase 8.


> **ADR-0009 revision (2026-12-04):** This ADR was updated to match the accepted decision package in ADR-0009 (PoW, probabilistic finality, no PoS/PoA, worthless test coin). References to the PoA→PoS transition and stake governance were removed; the first hard fork is now typed Transaction / protocol v2 (ADR-0009 decision 2).

## Options

### Option 1 — Publish Code; Operators Upgrade (simplest option)

Centralized release process; no upgrade height; maintainers make emergency decisions.

- Pro: Easy to implement initially.
- Pro: Fast for a small closed testnet.
- Con: Coordination on a public network is unclear; high risk of a chain split.
- Con: Does not give mainnet users a clear answer to "which chain is canonical?"

### Option 2 — On-Chain Voting

Token holders vote on parameter and version changes on-chain and activate them.

- Pro: Decisions are tracked on-chain.
- Pro: May enable broad participation over the long term.
- Con: There is no token governance today; coin-weighted voting with a worthless test coin provides no meaningful authority.
- Con: Voting may be too slow for a critical security vulnerability.

### Option 3 — Off-Chain Governance + Activation Height + Timelock (RECOMMENDED)

Decisions are made through technical RFCs/ADRs and signed releases; normal changes use a timelock and notice period, while emergency security fixes follow a rapid patch process. Protocol changes take effect at an `activation_height` or through an explicit activation signal. A known set of operators/maintainers coordinates throughout the testnet. Since PoS is no longer the target, there is no stake governance; write a separate ADR if ADR-0009 reconsideration triggers occur.

- Pro: Compatible with current release and chain ID/protocol version constraints.
- Pro: Separates emergency and normal upgrade processes.
- Pro: Can be tested in the hard-fork rehearsal in `docs/ROADMAP.md` Phase 8.
- Con: The initial stage has centralized decision points; trust will erode unless transparency rules are documented.
- Con: Without an activation mechanism, coordination remains manual.

## Comparison

| Criterion | Option 1 | Option 2 | Option 3 |
| --- | --- | --- | --- |
| Emergency security patch | Fast but unclear | Slow | Fast, procedural |
| Public transparency | Low | High | Medium/High (if the process is published) |
| Compatibility with current code | High | Low | Medium |
| Suitability for PoW parameter changes and hard forks | Weak | Weak (voting is meaningless with a worthless coin) | Strong |

## Recommendation

**Option 3 is RECOMMENDED.**

### Upgrade Types

| Type | Example | Process |
| --- | --- | --- |
| Patch | Bug fix, logging, validation error | Signed release, brief announcement, backward-compatible where possible. |
| Soft-fork-like restriction | Stricter validation rule | Older nodes may reject some blocks; announcement + timelock + activation height. |
| Hard fork | Block/state format, fees/issuance, consensus, post-genesis allocation | Separate chain/protocol version decision, testnet rehearsal, signed release, activation height, and migration note. |
| Emergency security | Consensus bug, double-spend, critical DoS | Secure channel, coordinated patch, pause the closed testnet if needed; postmortem afterward. |

### Minimum kurallar

- Every protocol-breaking change requires a new `protocol_version` or `chain_id`; silent format changes are not accepted.
- Version `snapshot_version` and peer `wire_version` separately; include a compatibility matrix in release notes.
- The hard-fork rehearsal in `docs/ROADMAP.md` Phase 8 is a required exit criterion before mainnet.
- During the testnet, document release-signing, emergency-stop, and temporary checkpoint-signing (ADR-0009 decision 3) authority and key holders in a public written policy.
- Changes to consensus parameters such as difficulty adjustment, rewards, minimum fee, and block limits count as hard forks (with an activation height).
- Stake-based governance is out of scope (ADR-0009); reconsider it in a new ADR if the coin gains real value or a community forms.

## Consequences and Open Work

- Implement the activation-height or signaling mechanism in Phase 1; it is not in the current code.
- The first hard forks in this process are typed Transaction (protocol v2), followed by coinbase/rewards and target-based difficulty (ADR-0009, `docs/ROADMAP.md` Phase 1). Reset the devnet for these changes.
- ADR-0008's mainnet exit criteria require the governance process to be documented and rehearsed.
- Handle emergency keys and release signing as part of Phase 7 key management.
