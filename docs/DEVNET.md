# Local multi-node devnet

The local Compose environment runs one primary node, two peer nodes, the gateway
and the four web apps on the `weya-devnet-1` chain. The devnet starts at an 8-bit PoW target (retargets every 10 blocks toward 30 s blocks, never easier than the start)
and pays a placeholder test-coin block reward plus transaction fees (genesis `block_reward`/`min_fee`/`coinbase_maturity`, no real value; rewards are spendable after `coinbase_maturity` blocks); it is intended for local integration testing only.
The coin is Weya (WEYA). Coin metadata and chain parameters are committed into the genesis hash. After changing the genesis file, reset the devnet volumes; data created under the previous genesis is refused with `genesis mismatch`. The Compose volumes carry the protocol version in their names (`weya-devnet-v5-*`), so volumes of older versions stay behind untouched; remove them yourself once you no longer need them.

## Start and inspect

```sh
docker compose up --build --detach
docker compose ps
```

| Address | What |
| --- | --- |
| `http://127.0.0.1:8090/` | Explorer |
| `http://127.0.0.1:8091/` | Wallet |
| `http://127.0.0.1:8092/` | Miner |
| `http://127.0.0.1:8093/` | Nodes |
| `http://127.0.0.1:8084/v1/` | Gateway, the API that the apps use |
| `http://127.0.0.1:8080/` | API of the primary node, with `/mine` and `/peers`; the peers have 8082 and 8083 |

Use `127.0.0.1` and not `localhost`: the links between the apps point there, and for the browser the two are different origins, so a wallet stored under one does not show under the other.

## A devnet spread over the globe

```sh
docker compose -f compose.yaml -f compose.places.yaml up --build --detach
```

This gives every node a fixed private address with an invented place (`tests/vectors/places.mmdb`, written by `scripts/make-places.mjs`) and adds three more nodes, so that Miner and Nodes have something to show. Switching between the two forms needs a `docker compose down` first, since the subnet differs.

## Integration smoke test

```sh
node scripts/live-devnet-smoke.cjs
```

Run it on a fresh devnet: it expects the starting difficulty. The test creates fresh accounts on each run, submits two signed
transfers (faucet to Alice, then Alice to Bob), mines each into its own block,
checks resulting balances, and verifies both peers reach the primary's height
and tip hash. Existing chain data is preserved. Set `API_BASE` to test another
primary API URL.

## Disconnect/reconnect and competing blocks

```sh
node scripts/live-fork-smoke.cjs
```

This pauses a peer while the primary mines two blocks, resumes it and verifies
catch-up, then submits the same pending transaction to primary and peer and
mines two distinct blocks from the same parent. Equal-work forks are resolved
by cumulative chain work (the sum of `2^256 / (target + 1)`); equal-work branches use the
lexicographically smaller tip hash. The script waits for all three nodes to
converge. This deterministic rule is for local testing, not a production
consensus guarantee.

## Pending transaction propagation and re-queue

```sh
node scripts/live-pool-smoke.cjs
node scripts/live-fork-smoke.cjs
```

The first command checks that a signed pending transaction reaches both peers.
The fork smoke test also checks that a transaction included only in the losing
branch is returned to the pending pool after reorganization, provided it is
still valid against the selected chain state.

Each node also persists its pending pool beside its chain data, using
`<CHAIN_DATA>.pending.bin` (for example `/data/chain.json.pending.bin`).
An accepted transaction adds one record; the file is rewritten when a block changes
the pool.
On startup, entries are replayed in order and independently revalidated against
the loaded chain; duplicate, invalid, over-capacity, or no-longer-funded entries
are discarded. Pool changes from local submissions, peers, confirmations, and
reorganizations update this file. Deleting the node's data volume removes both
its chain and pending-pool data.

## Peer recovery and network mismatch

Nodes connect over the authenticated P2P protocol (see `docs/PROTOCOL.md`). Compose wires them with `PEER_SEEDS`/`PEER_ADVERTISE`. `GET http://127.0.0.1:8080/peers` shows the primary's peers. Malformed frames, forged identities, network mismatch, invalid blocks, flooding and connection limits are covered by Rust tests (`cargo test p2p`), not by scripts.

Restart a peer without deleting its volume; it must synchronise (headers-first) back to the primary chain:

```sh
docker compose restart node-peer-2
docker compose exec -T node-peer-2 /usr/local/bin/weyachain-node status /data/chain.json
```

The sync of a long chain has a test of its own. An empty node that only knows a DNS name downloads 100,500 blocks from three nodes, of which one falls silent and one is killed. The first command writes the chain:

```sh
LONG_CHAIN_DIR="$PWD/target/long-chain" cargo test --release make_long_chain -- --ignored
docker compose build node
node scripts/live-sync-smoke.cjs
```

The P2P listener is exposed on `127.0.0.1:19090`. Raw TCP/JSON frames are no longer accepted there; the port speaks encrypted Noise.

## Storage and crash safety

The node keeps its chain in `/data/chain.db` (redb). `status` and `validate` can run via `docker compose exec` while the node is running; `validate` replays the whole chain. Set `STARTUP_VERIFY=replay` to make the node itself replay on startup. Crash test (SIGKILL while mining, then restart and verify):

```sh
ROUNDS=15 node scripts/live-crash-smoke.cjs
```

Note: block timestamps may run at most 120 s ahead of the clock, so the script mines at most 8 blocks per round and later rounds can mine nothing on a long-running devnet; use a fresh volume (`docker compose down -v`) for a full run.

## Process split (gateway and miner)

`weyachain-node node` is the core (chain, P2P, RPC). `gateway` is the public entry that forwards a fixed route whitelist to the node, rate-limits per client and never exposes `/mine`, `/peers` or `/metrics`. Its routes also exist under `/v1/`; `/v1/openapi.json` describes them and `/v1/events` streams new blocks, reorgs and transaction status. Setting `OPERATOR_TOKEN` (at least 32 characters) closes the operator routes on a devnet node too; testnet and mainnet nodes always require it. See [DEPLOY.md](DEPLOY.md) for a public deployment. `miner` talks RPC only.

```sh
node scripts/live-split-smoke.cjs                   # whitelist, 404s, 429 flood, miner --count 2
```

## Test coins

```sh
docker compose --profile faucet up --build --detach
```

This adds the faucet, and the Wallet offers "Get test coins" while it is empty. The faucet also mines, all the time if nobody else does, so leave it out for the smoke tests above. They decide themselves when a block is mined.

```sh
cargo build --release
node scripts/live-faucet-smoke.mjs target/release/weyachain-node   # needs no Docker and no running devnet
```

`weyachain-node faucet` takes `--listen`, `--rpc`, `--data`, `--amount`, `--per-network` and `--per-day`. [DEPLOY.md](DEPLOY.md#the-faucet) explains them.

## Configuration, networks, pruning

Settings come from CLI flags, then environment, then a JSON file (`--config` / `CONFIG_FILE`; sections `p2p`, `rpc`, `storage`, `mining`). `NETWORK=testnet|mainnet|devnet` selects ports, genesis and chain ID; the default is the testnet, so the Compose files name the devnet. Testnet and mainnet genesis are embedded and hash-pinned. Without `--data`, `CHAIN_DATA` or `DATA_DIR` the chain is kept in the user's own folder, one directory per network; the image keeps it in `/data`. `PRUNING=archive|full|pruned` with `KEEP_BLOCKS`. Database tools: `weyachain-node db info|verify|prune|migrate|import-json --from chain.json|backup --to PATH` (`--data PATH`; `prune`, `migrate`, `import-json` need the node stopped).

## Stop

```sh
docker compose down
```

Volumes are retained by default. Do not add `--volumes` unless intentionally
resetting the devnet data.
