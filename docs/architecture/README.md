# Architecture Docs — Phase 0

This directory contains the deliverables for `docs/ROADMAP.md` Phase 0, "Decisions (as ADRs, before implementation)." All documents have **Proposed** status; implementation decisions will be made after user approval. At this stage, no existing code, Cargo.toml, compose, scripts, or other files have been changed.

## Source Facts (Current Code)

- `genesis.json`: `chain_id = browser-first-local-devnet-v2`, `protocol_version = 1`, `difficulty = 8`, tek faucet tahsisi `1000000` smallest-unit.
- `src/chain.rs`: `sum(2^difficulty)` cumulative work + smaller tip hash tie-break; fixed difficulty; `fee != 0` → `FeesNotSupported`; replay validation from genesis; `snapshot_version = 1`.
- `src/transaction.rs`: Ed25519-signed transfers (`chain_id`, `protocol_version`, `from`, `pubkey`, `to`, `amount`, `fee`, `nonce`).
- `src/block.rs`: SHA-256 PoW, `BLOCKCHAIN-CORE-*` domain separation, distinct Merkle leaf/node encodings.
- `src/main.rs`: TCP/JSON P2P (16 MiB frame), HTTP API (64 KiB body, 10.000 pending tx), CORS `*`, auth/TLS yok, loopback default + `ALLOW_REMOTE_API=1` opt-in, atomik JSON snapshot + pending pool.
- `docs/DEVNET.md`: local devnet, three Compose nodes, no devnet rewards, no production security claims.

## Decision Summary

| ADR | Decision | Recommendation | Status |
| --- | --- | --- | --- |
| [0001](adr/0001-use-case.md) | Use case | Option 1: Native value transfers only; token/DEX/VM in a later phase. | Proposed |
| [0002](adr/0002-threat-model.md) | Threat model | Option 3: Permissionless public attacker model; devnet uses Option 1, closed testnet temporarily uses Option 2. | Proposed |
| [0003](adr/0003-consensus.md) | Consensus | Option 3: PoA bootstrap → target PoS; current PoW is a devnet prototype only. | Proposed |
| [0004](adr/0004-finality-throughput.md) | Finality / block time / block size / TPS | Option 3: Deterministic finality target; 12s slot, 1 MiB, 10–50 transfers/s **estimate (unmeasured)**. | Proposed |
| [0005](adr/0005-economics.md) | Economics | Option 3: PoS issuance + base fee burn/proposer tip + vesting-enabled genesis; values after measurement/legal review. | Proposed |
| [0006](adr/0006-governance-upgrades.md) | Governance and upgrades | Option 3: Off-chain governance + activation height + timelock + emergency security process. | Proposed |
| [0007](adr/0007-legal-compliance.md) | Legal/compliance | Option 2: Risk inventory + targeted review (not legal advice). | Proposed |
| [0008](adr/0008-network-launch.md) | Network launch path | Option 2: Devnet → closed testnet → open testnet → mainnet; exit criteria required. | Proposed |

## Open Questions for the User

1. **ADR-0001 scope approval:** Should the first public release remain native-transfer-only? Is there an early target date for tokens/DEX or smart contracts?
2. **ADR-0003 final consensus:** Is PoS the public mainnet target? Do you accept a "start with PoA, then move to PoS" transition, or do you want PoS directly?
3. **ADR-0004 finality expectations:** Deterministic or probabilistic finality? What waiting time is acceptable for wallet/exchange integration?
4. **ADR-0004 capacity target:** Is 10–50 transfers/s sufficient as an initial target? What user/transaction profile is expected?
5. **ADR-0005 economic policy:** Should total supply be fixed or inflationary? What shares should the team/foundation/treasury/community receive in the genesis allocation? Is vesting acceptable?
6. **ADR-0005 fee model:** Is base-fee burn + proposer tip acceptable, or is a simpler fee-to-producer model preferred?
7. **ADR-0006 governance:** Who makes emergency decisions, and with which keys? What timelock duration and voting participants should apply to normal upgrades?
8. **ADR-0007 jurisdictions:** In which countries/regions are operators and users expected? Have you identified legal counsel for token issuance or an incentivized testnet?
9. **ADR-0008 mainnet gate:** Who will own the go/no-go decision for the number and geographic distribution of permissioned validators during controlled launch?
10. **General:** After these Phase 0 documents are approved, which implementation phase should come first: Phase 1 protocol/consensus, Phase 2 P2P, or Phase 6 security testing?

## Related Files

- [01-requirements.md](01-requirements.md)
- [ADR directory](adr/)
- [ROADMAP.md](../ROADMAP.md)
- [PROTOCOL.md](../PROTOCOL.md)
- [0010-p2p-connectivity.md](adr/0010-p2p-connectivity.md)
