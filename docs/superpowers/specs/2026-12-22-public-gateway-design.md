# Package A: public entry point

Status: approved with one change: Coolify terminates TLS instead of our own Caddy. Date: 2026-12-22.

## Why

The testnet needs one address that wallets, explorers and miners on the internet can use safely. Today the `gateway` already filters routes, limits request rates and bounds request sizes. It has no TLS, allows every web origin, starts an unlimited number of threads, and has no metrics. Clients poll every 10 seconds, and the node rewrites the whole pending-pool file for every accepted transaction.

## Goals

1. **TLS.** A public deployment runs on a self-hosted Coolify server, whose proxy serves HTTPS and renews certificates. The repository provides `compose.coolify.yaml` for it.
2. **CORS.** The allowed web origins are a configured list. The local devnet keeps `*`.
3. **Protected operator routes.** `/mine`, `/peers` and `/metrics` on the node always need a bearer token on testnet and mainnet, and are refused when no token is configured. A loopback address is no exception, because nginx in our image forwards every node route. The devnet stays open unless a token is set. The gateway never forwards them. Reading the chain, sending signed transactions and mining stay open to everyone.
4. **Connection limits.** A cap on simultaneous connections, in total and per client, and one deadline for the whole request, so slow clients cannot hold threads.
5. **Versioned API.** Public routes live under `/v1/`. `/v1/openapi.json` describes them. A test fails when an allowed route is missing from the description.
6. **Live updates.** `/v1/events` streams new blocks, reorgs and the status of a chosen transaction.
7. **Pool file.** Accepting a transaction appends one record. The file is compacted when a block changes the pool. A half-written last record after a crash is ignored.
8. **Monitoring.** Prometheus metrics for the node and gateway (height, time since last block, peers, reorgs, pool size, request counts, rate-limit hits), and alert rules for a stalled chain, few peers and deep reorgs.

## Non-goals

The new web apps, post-quantum signatures, address history, a faucet, fuzzing and load tests.

## Approaches

**TLS**

| Option | Trade-off |
| --- | --- |
| Coolify and its built-in proxy (chosen) | Open source, self-hosted, handles certificates, deployments and logs in one panel. The server must run Coolify. |
| Our own Caddy container | Works on any server, but duplicates what Coolify already does. |
| TLS inside the gateway | One process fewer, but adds a TLS stack and certificate renewal to our code. |

**Live updates**

| Option | Trade-off |
| --- | --- |
| Server-Sent Events (proposed) | One-way over plain HTTP, browsers reconnect on their own, no new dependency. |
| WebSocket | Two-way, which nothing here needs. Requires a library or our own framing code. |

**Pool file**

| Option | Trade-off |
| --- | --- |
| Append-only file with compaction (proposed) | Small change, constant cost per transaction. |
| A table in the redb database | One store fewer, but every transaction competes with block writes. |

## Constraints

- On Coolify only the gateway gets a domain, and its port is not published on the host. The node RPC stays on the internal network. The P2P port is raw TCP, so it is published directly and does not pass through the proxy.
- The node database lives on a persistent volume that survives redeployments.
- Installing on the server is a separate step. It needs the user's go-ahead, a server, a domain and a pushed branch or image.
- The protocol and chain data do not change. Existing devnet volumes keep working.
- The old pool file format is read once and converted.
- Unversioned routes keep working on the node, so the current pages, miner and smoke tests do not break. The gateway accepts both until the new web apps ship.
- The gateway holds one event connection to the node and fans it out to clients.
- Client addresses are taken from a proxy header only when `GATEWAY_TRUST_PROXY` is set.

## Done when

- After the separate go-ahead: the same check passes over HTTPS on the Coolify domain.
- Unit tests cover every goal, and the existing Rust and web tests pass.
- `compose.coolify.yaml` starts locally on a clean chain, a transfer is sent through the gateway, and its confirmation arrives through `/v1/events`.
- A disallowed origin gets no CORS header, and an operator route without a token is refused.
- Accepting a transaction into a pool of 10,000 no longer rewrites the file, with the time measured before and after.
