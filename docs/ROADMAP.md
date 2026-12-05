# Public Network Roadmap

Goal: "Build a public network." The current code is a local prototype. This roadmap divides the work required to take it to a public network into phases. Decisions in one phase shape the next.

Status markers: `[ ]` not done, `[x]` complete.

## Phase 0: Decisions (as ADRs, before implementation)
- [x] Use case: native transfers only in the first release (ADR-0001, ADR-0009).
- [ ] Write the threat model: attacker hash power, Sybil, eclipse, DoS, spam, MEV.
- [x] Consensus: PoW through the end of the open testnet; PoS/PoA removed from the target (ADR-0009).
- [x] Finality: probabilistic, with a confirmation counter in the wallet (ADR-0009).
- [ ] Set target block time, block size, and TPS.
- [ ] Design the economy: total supply, inflation, block reward, fee model (burn/tip), genesis allocation, vesting.
- [ ] Define the governance model: protocol upgrades, emergencies, parameter changes.
- [ ] Assess legal and compliance requirements: token issuance, KYC/AML, licensing, regional restrictions.
- [ ] Produce architecture documentation (`docs/architecture/`): requirements, capacity, ADRs, diagrams. (ADRs and requirements exist; capacity and diagrams do not.)
- [x] Review ADR-0002, 0006, 0007, and 0008 against ADR-0009 (PoA/PoS references removed; all four remain `Proposed`, pending project owner approval).

## Phase 1: Protocol and Consensus (PoW path per ADR-0009)
- [ ] Convert `Transaction` to a typed, versioned enum (Transfer, Coinbase; tokens later). Increment `protocol_version`.
- [ ] Main coin metadata: `coin {name, symbol, decimals}` in `genesis.json`, committed to the genesis hash; API/CLI/wallet/explorer read it from there.
- [x] Difficulty uses a 256-bit `target` comparison; `cumulative_work = sum(2^256/target)` (implemented, header v2, independent header vectors).
- [x] Difficulty adjustment algorithm added (`retarget_interval`, `target_block_time`; clamped to 4x, cannot be easier than the genesis target). Numeric values are estimates to be set through testnet measurements. Fixed 8-bit difficulty had been deferred until testnet measurements.
- [x] Block reward and fee mechanisms implemented (genesis `block_reward`, `min_fee`, `coinbase_maturity`; placeholder values to be set through measurement).
- [x] Coinbase transaction, reward maturity rule, and adding fees to coinbase implemented (steps 2–3; placeholder values).
- [x] Mempool fee priority (block template) and block transaction-count limit (`max_block_transactions`) complete. Fee-based eviction when the pool is full remains.
- [x] Reorg depth limit (`max_reorg_depth`) and checkpoint file (`CHECKPOINTS`) implemented; checkpoint list is not yet signed (Phase 7).
- [x] Timestamp manipulation: timestamp must be strictly greater than its parent and no more than 120 seconds ahead (stricter than MTP; no backdating). Reorg limit/checkpoint remains for long-range attacks.
- [ ] ~~PoS: validator set, staking, slashing, attestation, epoch~~ (deferred, ADR-0009).
- [ ] Protocol versioning and hard-fork activation mechanism: design documented in `docs/PROTOCOL.md`; implementation will follow when a second rule set is needed (otherwise it would be dead code).
- [x] `sender=recipient` is allowed (no special case), with test coverage.
- [ ] Conduct a cryptographic review of hash and signature schemes. Check domain separation and signature malleability.
- [x] Transaction validation cost: the per-block transaction-count limit constrains signature verification; the 10,000-item pool and 64 KiB HTTP limits already existed.

## Phase 2: Network (P2P) Layer
- [x] Replace raw TCP/JSON with a mature P2P stack. A small in-house layer was chosen over libp2p (TCP + Noise, `snow`); `docs/architecture/adr/0010-p2p-connectivity.md` updated.
- [x] Encrypted, authenticated peer connections (Noise XX, peer ID = Ed25519 public key).
- [x] Peer discovery: seed nodes (`PEER_SEEDS`) and peer exchange, persistent address book. (No DHT.)
- [x] Gossip-based transaction and block propagation. Full snapshot comparison removed.
- [x] Headers-first synchronization and batched block download. (No parallel downloads from multiple peers.)
- [ ] Fast sync: onboard new nodes using a state snapshot or checkpoint.
- [x] Peer scoring, bans (10 minutes, in memory), and inbound/outbound connection limits.
- [x] Rate limiting (messages/sec and bytes/window) and message-size limits (8 MiB).
- [x] Subnet (/24) limit, multiple seeds, duplicate connection tie-break. Measure peer diversity (AS) on the real network in Phase 8.
- [ ] NAT traversal, port forwarding, and DNS seeds.
- [x] `p2p_version` is required in Hello; mismatches drop the connection. Backward-compatibility policy follows the first release.
- [ ] Move the browser P2P (WebRTC/WebSocket relay) decision from ADR to implementation.

- [x] Embedded KV store (redb) replaces JSON snapshots; block, state, and index tables are separate (`src/store.rs`). Block acceptance now writes independently of chain length.
- [x] No replay at startup: blocks and accounts are read, links and account digest are verified. Full replay runs only with `STARTUP_VERIFY=replay` and the `validate` command. (Validation against the state root will come with state roots.)
- [x] State root: `state_root` in the header (compressed binary sparse Merkle tree, `src/state.rs`), protocol_version 3, independent vectors, `/state-proof` API, and wallet consistency check. (Historical-height proofs and a header-sync light client are in Phase 4.)
- [x] Pruning: `archive` (including address index), `full` (default, all bodies), `pruned` (last `keep_blocks` bodies; headers and genesis retained). Mode can only move towards less history (`db prune`); `Chain::rewound` derives undo information from bodies; pruned peers are not penalized. Disk plan: Implementation Note 3 in `docs/architecture/design/0002-storage-state-root-node.md`.
- [x] Crash safety: a single atomic write transaction, tests injecting failure at every step, and a `kill -9` loop smoke test (`scripts/live-crash-smoke.cjs`).
- [x] Process separation: `blockchain-node node` (core: chain, P2P, RPC), `gateway` (allowlist, per-IP token-bucket rate limit, body limit, CORS; never forwards `/mine` or `/peers`), and `miner` (RPC only) run as separate processes; compose profiles `split` and `mining`, `scripts/live-split-smoke.cjs`. (TLS, authentication, and OpenAPI are in Phase 4.)
- [x] Configuration: JSON file (`--config`/`CONFIG_FILE`) + env + CLI (precedence: CLI, env, file), `src/config.rs`. Per-network genesis: testnet/mainnet embedded and block hashes pinned in the binary (`networks/*.json`; chain IDs `brc-testnet-1`, `brc-mainnet-1`), devnet loaded from file. Database is network-bound; mismatched networks are rejected. Mainnet genesis is a placeholder (to be regenerated after ADR-0008/economics decisions).
- [x] Data migration and schema upgrades: `db import-json` (old `chain.json` → KV, validated by full replay, leaves source untouched, does not overwrite an existing database), `db migrate` (step-based, each step atomic, newer schema rejected; no steps yet), `db info`, `db verify`, `db prune`, `db backup`.

## Phase 3: Storage and Node Architecture
Design: `docs/architecture/design/0002-storage-state-root-node.md` (Draft; KV store choice pending approval).

## Phase 4: API, Light Client, and Wallet
- [ ] Add authentication, rate limiting, TLS, and a CORS policy to the API. Separate public RPC from the core node.
- [ ] Versioned, documented API (OpenAPI), WebSocket subscriptions (new blocks, transaction status).
- [ ] Light client: independent header sync, Merkle/state proof verification. Eliminate the explorer's blind trust in the API.
- [ ] Wallet: HD keys and mnemonic, hardware wallet support, multiple accounts.
- [ ] Wallet security: CSP, dependency pinning (SRI), phishing protection, security audit.
- [ ] Transaction fee estimation and nonce management (pending nonce, transaction replacement).
- [ ] Connect the explorer to a persistent indexer (address history, transaction search, statistics).
- [ ] Reassess browser mining: is it meaningful against GPUs/ASICs in PoW, and is a pool/Stratum needed?
- [ ] Faucet service (testnet): abuse-protected. Remove the dev faucet seed from mainnet entirely.

## Phase 5: Token, AMM, and Application Layer (scope-dependent)
- [ ] Design and implement a token standard and module (issuance, transfer, allowance).
- [ ] AMM/DEX: pool math (constant product), fees, slippage, liquidity-provider shares. Test overflow and rounding.
- [ ] Analyze price manipulation, flash-loan, and front-running effects.
- [ ] If smart contracts are needed: select a VM (WASM/EVM), gas metering, sandboxing.

## Phase 6: Testing and Security
- [ ] Property-based and fuzz tests: block/transaction parsing, P2P messages, state transitions.
- [ ] Network simulation: latency, partitions, packet loss. Multi-node fork and reorg tests.
- [ ] Attack scenarios: 51% attack, selfish mining, double-spend, spam, eclipse, DoS.
- [ ] Load and performance tests (TPS, sync time, memory, disk).
- [ ] Deterministic replay and differential testing (native vs WASM).
- [ ] Independent security audit: protocol, cryptography, wallet, infrastructure.
- [ ] Bug bounty program.
- [ ] Dependency audit (`cargo audit`/`cargo deny`) and supply-chain security.
- [ ] Official specification: turn `docs/PROTOCOL.md` into a complete spec and publish test vectors.

## Phase 7: Operations and Infrastructure
- [ ] CI/CD: build, test, lint, fmt, WASM build, release signing, SBOM.
- [ ] Reproducible builds and signed release binaries.
- [ ] Monitoring: metrics (Prometheus), logging, alerts (block production stops, peer count, fork).
- [ ] Bootstrap/seed nodes: multiple regions and providers.
- [ ] Key management: seed/checkpoint-signing/release keys (HSM/KMS), backup, rotation.
- [ ] Incident response and emergency plan (critical bugs, chain halt/upgrade procedures).
- [ ] Data backup and disaster recovery.
- [ ] Cost plan and infrastructure budget.
- [ ] Keep Docker/compose for devnet; prepare Kubernetes or systemd separately for production.

## Phase 8: Network Launch Path
- [x] **Devnet:** local, current setup.
- [ ] **Closed testnet:** 5–10 nodes across several regions, known operators.
- [ ] **Open testnet:** faucet, explorer, documentation, incentivized test program.
- [ ] **Testnet reset and hard-fork rehearsal.**
- [ ] **Close audit findings**; exit criteria for mainnet decision (duration, health metrics).
- [ ] **Mainnet genesis ceremony:** genesis file, hash publication, allocation verification.
- [ ] **Controlled launch:** operator-led first (with temporary checkpoint), then permissionless without checkpoints.

## Phase 9: Community, Documentation, and Compliance
- [ ] Developer documentation: node setup, API, SDK (JS/Rust), examples.
- [ ] Whitepaper and economic model document.
- [ ] Node operator guide and minimum hardware requirements.
- [ ] Community channels, transparent roadmap, release policy.
- [ ] Legal documents: terms of use, risk disclosures.

## Critical Path

Phase 0 decisions (largely made by ADR-0009), followed by PoW consensus and economics (Phase 1). P2P (Phase 2) and storage (Phase 3) proceed in parallel. Then security testing (Phase 6) and the testnet (Phase 8). Token/AMM (Phase 5) should not begin until consensus and economics are settled.
