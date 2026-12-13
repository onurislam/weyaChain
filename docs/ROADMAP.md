# Roadmap

WeyaChain's goal is a public, permissionless proof-of-work network that anyone can join with a node or a browser. This roadmap is the path from today's working prototype to that network. It is split into phases; decisions made in one phase shape the next.

Markers: `[x]` done, `[ ]` not done yet.

## Where we are

The core protocol works end to end on a local three-node devnet: typed transactions with fees and block rewards, dynamic difficulty, encrypted P2P with headers-first sync, a redb database with state roots and pruning, and a browser wallet, explorer and miner. Phases 1 to 3 are largely done.

Nothing has been deployed beyond a local machine yet. All economic and timing values in genesis are placeholders, the code has not been audited, and there is no public testnet.

## Next up

The items below are the near-term priorities, roughly in order. Each links to its place in the phases further down.

1. **Name the coin and regenerate the testnet genesis.** Choose the coin name and ticker, then regenerate `networks/testnet.json` with them, replace the placeholder chain ID prefix `brc`, and rename the `BLOCKCHAIN-CORE-*` domain tags in the same breaking change. (Phase 0, Phase 1)
2. **Continuous integration.** Run `cargo fmt`, `cargo clippy`, `cargo test`, the WASM build and `npm test` on every pull request. (Phase 7)
3. **Show confirmations in the wallet and explorer**, as ADR-0009 requires for probabilistic finality. (Phase 4)
4. **Harden the public entry point.** TLS, authentication where needed and a versioned API description for the `gateway`. (Phase 4)
5. **Finish the open protocol items.** Fee-based eviction when the pending pool is full, and the state overlay/undo layer so a node no longer keeps every block in memory. (Phase 1, Phase 3)
6. **Finalise the Proposed ADRs** (threat model, governance, compliance, launch path) and write the capacity document. (Phase 0)
7. **Closed testnet.** Run 5–10 nodes in several regions with known operators and measure block time, fork rate and sync time, then set real values for the genesis parameters. (Phase 8)

## Phase 0: Decisions

- [x] Use case: native transfers only in the first release (ADR-0001, ADR-0009).
- [x] Consensus: proof of work through the end of the open testnet; PoS and PoA dropped (ADR-0009).
- [x] Finality: probabilistic, with a confirmation count shown to users (ADR-0009).
- [x] Revise ADR-0002, 0006, 0007 and 0008 for the PoW path.
- [ ] Finalise the threat model (ADR-0002): attacker hash power, Sybil, eclipse, DoS, spam, MEV.
- [ ] Finalise governance (ADR-0006), compliance (ADR-0007) and the launch path (ADR-0008).
- [ ] Set target block time, block size and throughput from testnet measurements.
- [ ] Economic model: total supply, block reward schedule, fee policy, genesis allocation.
- [ ] Coin name and ticker.
- [ ] Capacity document and architecture diagrams (requirements and ADRs exist).

## Phase 1: Protocol and Consensus

- [x] Typed, versioned `Transaction` (Transfer, Coinbase, Genesis) with a kind byte in the signed encoding.
- [x] Coin metadata (`name`, `symbol`, `decimals`) in genesis, committed to the genesis hash and read by the API, CLI, wallet and explorer.
- [x] 256-bit target comparison; cumulative work is the sum of `2^256 / (target + 1)`.
- [x] Dynamic difficulty adjustment (`retarget_interval`, `target_block_time`, clamped to 4x, never easier than genesis).
- [x] Block reward, minimum fee and coinbase maturity; fees go to the miner.
- [x] Fee-priority block templates and a per-block transaction limit (`max_block_transactions`).
- [x] Reorg depth limit (`max_reorg_depth`) and a checkpoint file (`CHECKPOINTS`).
- [x] Timestamp rule: strictly increasing and at most 120 s in the future, which blocks time-warp manipulation.
- [x] `sender == recipient` is allowed and only costs the fee.
- [ ] Fee-based eviction when the pending pool is full.
- [ ] Signed checkpoint lists (needs key management, Phase 7).
- [ ] Hard-fork activation heights: designed in `docs/PROTOCOL.md` and ADR-0006, built when a second rule set is needed.
- [ ] Cryptographic review of the hash and signature schemes, domain separation and malleability.

## Phase 2: Network (P2P)

- [x] Encrypted, authenticated peer connections (Noise XX over TCP, peer ID = Ed25519 public key); ADR-0010.
- [x] Peer discovery: seed nodes (`PEER_SEEDS`), peer exchange and a persistent address book.
- [x] Gossip for blocks and transactions.
- [x] Headers-first sync with batched block download.
- [x] Peer scoring, temporary bans, inbound and outbound connection limits, per-subnet limits.
- [x] Message rate limits, bandwidth limits and an 8 MiB message cap.
- [x] `p2p_version`, chain ID, protocol version and genesis hash checked in the handshake.
- [ ] Fast sync from a state snapshot or checkpoint.
- [ ] Parallel block download from several peers.
- [ ] Persistent bans.
- [ ] NAT traversal and DNS seeds.
- [ ] Browser connectivity (WebRTC or a WebSocket relay), as described in ADR-0010.

## Phase 3: Storage and Node Architecture

Design: [design note 0002](architecture/design/0002-storage-state-root-node.md).

- [x] Embedded redb database with separate block, state and index tables; one atomic write per block.
- [x] No replay at startup; integrity checks against the stored state root and account digest. Full replay on demand (`STARTUP_VERIFY=replay`, `validate`).
- [x] State root in every block header (sparse Merkle tree, protocol version 3) and tip-state proofs at `/api/state-proof`.
- [x] History modes `archive`, `full` and `pruned`, with `db prune`.
- [x] Crash safety: fault injection at every write step and a `kill -9` smoke test.
- [x] Process split into `node`, `gateway` and `miner`.
- [x] Configuration from CLI, environment and a JSON file; separate genesis and chain ID per network; the database is bound to its network.
- [x] Database tools: `db info`, `verify`, `prune`, `migrate`, `import-json`, `backup`.
- [ ] State overlay/undo layer so a node does not hold every block in memory.
- [ ] Automatic pruning schedule (pruning is manual today).
- [ ] Binary block encoding (schema v2) as the first real migration.

## Phase 4: API, Light Client and Wallet

- [ ] Confirmation count in the wallet and explorer.
- [ ] TLS, authentication and a CORS policy for the public `gateway`.
- [ ] Versioned API description (OpenAPI) and WebSocket subscriptions for new blocks and transaction status.
- [ ] Light client: header sync in the browser so state proofs no longer trust the node's tip; proofs for past heights.
- [ ] Wallet: HD keys and mnemonic phrases, multiple accounts, hardware wallet support.
- [ ] Wallet security: CSP, subresource integrity, phishing protection, security review.
- [ ] Fee estimation and nonce management (pending nonce, transaction replacement).
- [ ] Explorer backed by an indexer (address history, transaction search, statistics). The database already writes the indexes.
- [ ] Decide whether browser mining stays meaningful next to GPUs and ASICs, and whether a pool protocol is needed.
- [ ] Testnet faucet service with abuse protection. The dev faucet seed is never enabled outside devnet.

## Phase 5: Tokens, AMM and Applications (later, scope-dependent)

- [ ] Token standard and module (issuance, transfer, allowance).
- [ ] AMM/DEX: constant-product pools, fees, slippage, liquidity shares; overflow and rounding tests.
- [ ] Analysis of price manipulation, flash loans and front-running.
- [ ] Smart contracts, if needed: VM choice (WASM or EVM), gas metering, sandboxing.

This phase starts only after consensus and economics are settled.

## Phase 6: Testing and Security

- [ ] Property-based and fuzz tests for block, transaction and P2P parsing and for state transitions.
- [ ] Network simulation: latency, partitions, packet loss, multi-node forks and reorgs.
- [ ] Attack scenarios: 51% attack, selfish mining, double spend, spam, eclipse, DoS.
- [ ] Load and performance tests: throughput, sync time, memory, disk.
- [ ] Differential testing of native and WASM builds.
- [ ] Dependency audit (`cargo audit`, `cargo deny`) and supply-chain checks.
- [ ] Independent security audit of the protocol, cryptography, wallet and infrastructure.
- [ ] Bug bounty program.
- [ ] Turn `docs/PROTOCOL.md` into a complete specification with published test vectors.

## Phase 7: Operations and Infrastructure

- [ ] CI: build, test, lint, format and WASM build on every pull request.
- [ ] Reproducible builds, signed release binaries and an SBOM.
- [ ] Monitoring: metrics, logs and alerts (block production stalls, peer count, forks).
- [ ] Seed nodes across several regions and providers.
- [ ] Key management for seed, checkpoint-signing and release keys (backup and rotation).
- [ ] Incident response plan: critical bugs, chain halts, emergency upgrades.
- [ ] Backup and disaster recovery.
- [ ] Production deployment (systemd or Kubernetes); Docker Compose stays for the devnet.

## Phase 8: Network Launch

- [x] **Devnet:** local, running today.
- [ ] **Closed testnet:** 5–10 nodes in several regions with known operators.
- [ ] **Open testnet:** public faucet, explorer and documentation; anyone can mine.
- [ ] **Testnet reset and hard-fork rehearsal.**
- [ ] **Audit findings closed** and exit criteria met (duration, health metrics).
- [ ] **Mainnet decision.** Under ADR-0009 the network is a test network with a worthless coin; a mainnet is considered only if that changes, and then consensus is reviewed again.

## Phase 9: Community and Documentation

- [x] README, protocol notes, devnet guide and architecture records.
- [ ] Node operator guide with minimum hardware requirements.
- [ ] API and SDK documentation (JavaScript and Rust) with examples.
- [ ] Whitepaper and economic model.
- [ ] Contribution guide, release policy and community channels.
- [ ] Terms of use and risk disclosures for the testnet.

## Critical path

Coin name and testnet genesis, then CI and the public entry point, then a closed testnet to measure real parameters. Security testing (Phase 6) runs alongside the testnet work and must be finished before an open testnet invites the public. Tokens and applications (Phase 5) wait until consensus and economics are settled.
