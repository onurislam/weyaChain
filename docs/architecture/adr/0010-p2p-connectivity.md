# ADR-0010: Native and browser peer connectivity

- Status: accepted; native P2P revised 2026-12-04 (Phase 2), messages binary since P2P version 3 (ADR-0011), sync, bans and discovery revised 2026-12-23 (package C), browser part unchanged
- Date: 2026-11-30

## Context

Native nodes can accept inbound TCP connections and remain online. Browser JavaScript/WASM cannot open arbitrary TCP sockets, browsers restrict inbound connections, and tabs can be suspended or closed. The browser participant is therefore a light client/optional worker miner, not an always-on full node. The HTTP API currently binds to loopback by default and is a developer interface, not a production public endpoint.

## Decision

1. Native peers talk P2P protocol v2 (see `docs/PROTOCOL.md`, "P2P protocol"): TCP, Noise_XX_25519_ChaChaPoly_SHA256 (via `snow`), peer ID = Ed25519 public key bound to the Noise static key by a signature, JSON messages inside encrypted frames, 8 MiB message cap. A `Hello` carries p2p version, chain ID, protocol version, genesis hash, height, tip and cumulative work; any mismatch drops the connection. The earlier unauthenticated wire v1 (full snapshots, separate pool port) was removed.
2. Sync is headers-first, and one sync per node works with all peers: survey the headers of up to three peers without keeping them (PoW, linkage, timestamps, difficulty rule, checkpoints) → choose the chain with the most work → download its blocks in batches of 8 from every peer that has them → add them to the local chain cut back to the common ancestor → install only if still better, within `max_reorg_depth` and consistent with checkpoints. Surveying first costs a second download of long header chains (about 160 MB for a year of blocks), but the node knows the work of the whole chain before it installs anything, in constant memory. Blocks and transactions are gossiped (`NewBlock`, `NewTx`) after local validation; each receiver re-validates.
3. Peer management: inbound/outbound limits, per-/24 inbound limit, score-based penalties with bans that grow from 10 minutes to 24 hours and survive a restart, message-rate and byte budgets, seeds (`PEER_SEEDS`), names with many addresses (`DNS_SEEDS`) and peer exchange with a persisted address book, duplicate-connection tie-break by initiator ID. A node listens for others only when asked to (`--public`), so one at home needs no open port. Not done yet: NAT traversal and fast state-snapshot sync, which is decided after the closed testnet has shown how long a full sync takes.
4. Browser peers will use WebRTC DataChannels. A small signaling/bootstrap service may exchange offers/answers and candidate data only; it must not choose canonical blocks or state. Browser peers also have a documented HTTPS/WSS gateway fallback for networks where direct WebRTC fails.
5. Browser light clients verify headers and inclusion proofs locally. Any gateway/RPC response without a proof is explicitly unverified display data.
6. Do not expose this prototype HTTP API on a public interface. Remote binding requires an explicit opt-in and must be protected by deployment-level TLS/authentication and request controls before use outside local development.

## Consequences and open work

- WebRTC requires signaling, STUN and potentially TURN infrastructure; TURN bandwidth and relay trust/availability must be measured.
- Direct peer connectivity is not guaranteed, so fallback behavior and peer diversity matter.
- The current API and node are single-process prototypes; this ADR does not claim production security or define the final wire protocol.
- The native stack is a small purpose-built layer (TCP + Noise) instead of libp2p: fewer moving parts and a wire format that is specified in `docs/PROTOCOL.md`. Revisit libp2p only if NAT traversal/DHT become requirements; browser WebRTC remains undecided.
# Fork choice (devnet)

- Nodes compare cumulative work, computed as `sum(2^difficulty)` over accepted blocks.
- If cumulative work ties, the lexicographically smaller lowercase tip hash wins.
- Competing chains arrive as header lists and blocks, are replayed onto the common ancestor and installed only when they rank above the local chain (same rule on every node), subject to the reorg limit and checkpoints.
- This deterministic tie-break is for the local prototype. It is not a complete production consensus or a defense against network partitions, adversarial hash power, or stale transaction reorganization.
