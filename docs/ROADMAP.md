# Roadmap

WeyaChain's goal is a public, permissionless proof-of-work network that anyone can join with a node or a browser. This roadmap is the path from today's working prototype to that network. It is split into phases; decisions made in one phase shape the next.

Markers: `[x]` done, `[ ]` not done yet.

## Where we are

The core protocol works end to end on a local three-node devnet: typed transactions with fees and block rewards, quantum-resistant signatures, dynamic difficulty, encrypted P2P with headers-first sync, a redb database with state roots and pruning, and a browser wallet, explorer and miner. Phases 1 to 3 are largely done.

Nothing has been deployed beyond a local machine yet. All economic and timing values in genesis are placeholders, the code has not been audited, and there is no public testnet.

## Next up

Features come first; the large test campaigns (fuzzing, attack scenarios, load, closed testnet) follow. Unit tests are still written with each feature. The packages, in order:

1. **Package A: public entry point** (code done, not deployed yet). TLS through Coolify, CORS, protected operator routes, a versioned API description, live updates, monitoring and a pending-pool file that is no longer rewritten for every transaction. (Phases 4 and 7)
2. **Package B1: post-quantum signatures** (code done). Changed the transaction format and therefore the chain, so it had to land before any testnet. Includes the compact block encoding that the larger signatures need. (Phases 1 and 3)
3. **Package B2: four separate web apps.** Explorer, wallet, web miner and nodes, each built and served on its own. (Phase 4)
4. **Package C: node features the testnet needs** (code done). Sync of any length from several peers, lasting bans, DNS seeds, visible progress and locked-down containers. Fast sync waits for measurements from the closed testnet. (Phases 2, 3 and 7)
5. **Package D: testnet preparation.** The first part is code done: anyone can open a node without settings, releases are built and checked for Windows, Linux and as an image, and seed nodes have a Compose file. So are the faucet in the wallet, the operator guide, the API guide and the risk page. (Phases 4, 7 and 9)

Finalising the Proposed ADRs and the capacity document (Phase 0) runs alongside and must be done before the closed testnet (Phase 8).

## Phase 0: Decisions

- [x] Use case: native transfers only in the first release (ADR-0001, ADR-0009).
- [x] Consensus: proof of work through the end of the open testnet; PoS and PoA dropped (ADR-0009).
- [x] Finality: probabilistic, with a confirmation count shown to users (ADR-0009).
- [x] Revise ADR-0002, 0006, 0007 and 0008 for the PoW path.
- [ ] Finalise the threat model (ADR-0002): attacker hash power, Sybil, eclipse, DoS, spam, MEV.
- [ ] Finalise governance (ADR-0006), compliance (ADR-0007) and the launch path (ADR-0008).
- [ ] Set target block time, block size and throughput from testnet measurements.
- [ ] Economic model: total supply, block reward schedule, fee policy, genesis allocation.
- [x] Coin name and ticker: Weya (WEYA).
- [ ] Capacity document and architecture diagrams (requirements and ADRs exist).

## Phase 1: Protocol and Consensus

- [x] Typed, versioned `Transaction` (Transfer, Coinbase, Genesis) with a kind byte in the signed encoding.
- [x] Coin metadata (`name`, `symbol`, `decimals`) in genesis, committed to the genesis hash and read by the API, CLI, wallet and explorer.
- [x] 256-bit target comparison; cumulative work is the sum of `2^256 / (target + 1)`.
- [x] Dynamic difficulty adjustment (`retarget_interval`, `target_block_time`, clamped to 4x, never easier than genesis).
- [x] Block reward, minimum fee and coinbase maturity; fees go to the miner.
- [x] Fee-priority block templates and block limits in transactions and bytes (`max_block_transactions`, `max_block_bytes`).
- [x] Reorg depth limit (`max_reorg_depth`) and a checkpoint file (`CHECKPOINTS`).
- [x] Timestamp rule: strictly increasing and at most 120 s in the future, which blocks time-warp manipulation.
- [x] `sender == recipient` is allowed and only costs the fee.
- [x] Fee-based eviction when the pending pool is full, and a limit per sender.
- [ ] Signed checkpoint lists (needs key management, Phase 7).
- [ ] Hard-fork activation heights: designed in `docs/PROTOCOL.md` and ADR-0006, built when a second rule set is needed.
- [x] Post-quantum signatures: every transfer needs an Ed25519 and an ML-DSA-44 (FIPS 204) signature; ADR-0011, protocol version 5.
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
- [x] Parallel block download from several peers, for a chain of any length.
- [x] Persistent bans that grow for repeat offenders.
- [x] DNS seeds (`DNS_SEEDS`). The built-in names follow with the domain.
- [ ] NAT traversal.
- [ ] Post-quantum key exchange for peer connections (today X25519). Lower priority: peers exchange public chain data.
- [ ] Browser connectivity (WebRTC or a WebSocket relay), as described in ADR-0010.

## Phase 3: Storage and Node Architecture

Design: [design note 0002](architecture/design/0002-storage-state-root-node.md).

- [x] Embedded redb database with separate block, state and index tables; one atomic write per block.
- [x] No replay at startup; integrity checks against the stored state root and account digest. Full replay on demand (`STARTUP_VERIFY=replay`, `validate`).
- [x] State root in every block header (sparse Merkle tree, protocol version 3) and tip-state proofs at `/state-proof`.
- [x] History modes `archive`, `full` and `pruned`, with `db prune`.
- [x] Crash safety: fault injection at every write step and a `kill -9` smoke test.
- [x] Process split into `node`, `gateway` and `miner`.
- [x] Configuration from CLI, environment and a JSON file; separate genesis and chain ID per network; the database is bound to its network.
- [x] Database tools: `db info`, `verify`, `prune`, `migrate`, `import-json`, `backup`.
- [x] Only headers and recent block bodies stay in memory; older bodies are read from the database.
- [x] Automatic pruning: a node in `pruned` mode deletes old bodies with every save.
- [x] One binary form for blocks and transactions in storage, P2P and the pool file (schema 2, P2P version 3).

## Phase 4: API, Light Client and Wallet

- [x] Confirmation count in the wallet and explorer (10, a placeholder until measured).
- [x] CORS policy, connection limits and token-protected operator routes for the public `gateway`.
- [ ] TLS on a real domain. The Coolify deployment is ready (`docs/DEPLOY.md`) but not installed.
- [x] Versioned API description (OpenAPI) and live updates for new blocks and transaction status.
- [x] Four separate web apps instead of one shared page set (ADR-0012):
  - [x] Explorer: blocks, transactions, addresses.
  - [x] Wallet: keys, balance, sending. No other app touches keys.
  - [x] Web miner: browser mining with a world map of network connections.
  - [x] Nodes: which nodes are connected and from where, at country or city level. IP addresses are not shown.
- [ ] Light client: header sync in the browser so state proofs no longer trust the node's tip; proofs for past heights.
- [x] Wallet: 24 recovery words, encrypted storage on the device, automatic lock.
- [ ] Wallet: multiple accounts, hardware wallet support.
- [x] Content security policy for every app; the wallet has an origin of its own.
- [ ] Wallet security: phishing protection, independent security review.
- [ ] Fee estimation and transaction replacement. The API already returns the next nonce with pending transfers counted.
- [x] Address history and transaction search in the Explorer, from the node's own indexes.
- [ ] Statistics over the whole chain, which would need a separate indexer.
- [ ] Decide whether browser mining stays meaningful next to GPUs and ASICs, and whether a pool protocol is needed.
- [x] Testnet faucet service with limits per address, per network and per day, and a button in the wallet. The dev faucet seed is never enabled outside devnet.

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

- [x] CI: format, clippy, tests, WASM build, web tests and Docker build on every push and pull request.
- [x] Release workflow: programs for Windows and Linux and an image, each tried on its own system, with checksums and signed attestations of their origin. Nothing is published before the first tag.
- [ ] Reproducible builds, a certificate for Windows, and an SBOM.
- [x] Metrics and alert rules (block production stalls, peer count, reorgs), with placeholder thresholds.
- [x] Containers with a read-only file system, no capabilities and limits on memory and processes.
- [ ] Run Prometheus with alert delivery and collect logs.
- [ ] Seed nodes across several regions and providers. `compose.seed.yaml` is ready; servers and a domain are missing.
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
- [x] Node operator guide with hardware requirements from measurements (`docs/OPERATOR.md`).
- [x] API guide with an example that CI runs (`docs/API.md`).
- [ ] Packages for JavaScript and Rust, so that nobody has to copy the signing module.
- [ ] Whitepaper and economic model.
- [x] Security policy, issue and pull request templates.
- [ ] Contribution guide, release policy and community channels.
- [x] Risk page for the testnet (`docs/RISKS.md`), linked at the top of the Wallet and the Miner.
- [ ] Terms of use, and a legal review of the risk page before the open testnet.

## Critical path

The public entry point, then a closed testnet to measure real parameters. Security testing (Phase 6) runs alongside the testnet work and must be finished before an open testnet invites the public. Tokens and applications (Phase 5) wait until consensus and economics are settled.
