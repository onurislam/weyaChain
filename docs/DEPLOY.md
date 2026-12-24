# Deploying on Coolify

This is about public servers. How to look after a node in general (hardware, updates, trouble) is in the [operator guide](OPERATOR.md).

`compose.coolify.yaml` runs one node, the public gateway, the faucet and the four web apps on a server with [Coolify](https://coolify.io). Coolify's proxy serves HTTPS and renews the certificates.

| Port | Reachable from | Purpose |
| --- | --- | --- |
| 443 on five domains | everyone | The API (port 8080 of `gateway`) and the four apps (port 8080 each) |
| 19090 (`P2P_PORT`) | everyone, over IPv4 | Peer connections. Raw TCP, so it bypasses the proxy and must be open in the firewall |
| 8081 on `node` | containers only | Node RPC |
| 9100 on `gateway` | containers only | Gateway metrics |
| 8086 on `faucet` | containers only | The faucet. The gateway passes `/v1/faucet` to it |

## Set up

1. Create an application from the Git repository and choose **Compose** as the build strategy. Set the base directory to `/` and the compose location to `/compose.coolify.yaml`.
2. Set the variables:

   | Variable | Value |
   | --- | --- |
   | `API_URL` | Required. The public API with its version and a slash at the end, for example `https://api.example/v1/` |
   | `EXPLORER_URL`, `WALLET_URL`, `MINER_URL`, `NODES_URL` | Addresses of the apps, for the links between them. An app without an address is left out of the menu |
   | `GATEWAY_CORS_ORIGINS` | Required. Origins of all four apps, separated by commas and without a slash at the end, for example `https://explorer.example,https://wallet.example,https://miner.example,https://nodes.example` |
   | `PEER_ADVERTISE` | `host:port` under which other nodes reach this one, with port 19090. Without it, others learn no address of this node and the Nodes app shows no place for it |
   | `PEER_SEEDS` | Other nodes as `host:port`, separated by commas |
   | `NODE_MEMORY` | `2g` by default: the memory limit of the node. Headers stay in memory, so it grows with the chain |
   | `PEER_MAX_INBOUND` | `200` by default: how many nodes can be connected to this one |
   | `NETWORK` | `testnet` by default |
   | `GATEWAY_ALLOW_MINING` | `1` by default, so that external and browser miners can work |
   | `FAUCET_AMOUNT`, `FAUCET_PER_NETWORK`, `FAUCET_PER_DAY` | See [the faucet](#the-faucet) |

   Coolify generates the operator token as `SERVICE_PASSWORD_64_OPERATOR`.
3. Give `gateway`, `explorer`, `wallet`, `web-miner` and `nodes` a domain each, written as `https://<domain>:8080`. The suffix names the container port; visitors still use 443.
4. Deploy, then open `https://<API domain>/v1/status` and the apps.

Each app needs a domain of its own. The browser keeps the encrypted wallet per origin, so no other app may be served from the wallet's domain.

The gateway limits clients by the address that the proxy reports. If another proxy such as a CDN sits in front of Coolify, configure Coolify's proxy to trust it. Otherwise all visitors share one limit.

## A seed node

New nodes ask seed nodes first, so a network needs a few that are always there. Each belongs on a server of its own, if possible with different providers: three on one machine fail together. `compose.seed.yaml` runs a node and nothing else. On a server with Docker and a fixed address:

```sh
PUBLIC_ADDRESS=seed1.example:19090 docker compose -f compose.seed.yaml up -d
```

| Variable | Value |
| --- | --- |
| `PUBLIC_ADDRESS` | Required. The address of this server as `host:port` |
| `PEER_SEEDS` | The other seed nodes as `host:port`, separated by commas |
| `NODE_MEMORY` | `2g` by default: the memory limit of the node |
| `PEER_MAX_INBOUND` | `200` by default: how many nodes can be connected to this one. Nodes at home accept no connections, so each takes a place on up to eight public nodes. When the places run out, add seed nodes or raise the number, and with it `pids_limit` in the file: a connection takes four threads. At most four come from one /24 network |
| `IMAGE` | Another image, for example one you built with `docker build -t weyachain-node .` before the first release |

Put them into a file `.env` next to the Compose file, and `docker compose` finds them every time. Open TCP port 19090 in the firewall. All nodes of the testnet use this port, because the seed nodes behind one DNS name must share it. It is published for IPv4 only: Docker forwards IPv6 in a way that gives all peers the same address, and the limits per address would hit all of them. The node keeps every block but no address index, and its API can be reached only inside the container.

Until the testnet is open, give the addresses to the people who take part; they start with `--seeds`. For the open testnet, enter the names in `dns_seeds` in `src/config.rs` and make a release.

## Releases

1. Set the version in `Cargo.toml`, run `cargo check` to update `Cargo.lock`, and merge that.
2. Tag the commit on `main` with `v<version>` and push the tag. The workflow `Release` builds the programs and the image, tries each on its own system and publishes them with checksums and attestations. It stops if tag and version differ.
3. After the first release only: GitHub creates the image as private. Make it public in the settings of the package, or `docker run` is refused for everybody else.

To try everything without publishing, start the workflow by hand from the Actions page.

A release fixes the genesis of the testnet for everybody who downloads it. Changing `networks/testnet.json` afterwards means a new network, `weya-testnet-2`.

## Data

The node runs in `archive` mode, because the Explorer and the Wallet show the history of an address and old blocks. It keeps every block: less than 1 GB of blocks a year while they are nearly empty, and up to 6 GB a day if every block is full. Watch the disk.

The chain, the pending pool and the node's identity live in the volume `chain-data`, which survives deployments. Deleting the resource in Coolify also deletes its volumes unless you deselect that. A new resource starts with an empty volume and a new node identity.

Bans are kept there too, in `chain.json.bans.json`. `GET /peers` lists them. To lift one, stop the node and remove its entry.

## The faucet

An empty wallet offers test coins, and the `faucet` service pays them out. It needs no setup:

| Variable | Default | Meaning |
| --- | --- | --- |
| `FAUCET_AMOUNT` | `10000000` | Coins of one payout in the smallest unit: 10 WEYA |
| `FAUCET_PER_NETWORK` | `3` | Payouts within 24 hours to one IPv4 address or one IPv6 /48. Raise it for an event where many people share a connection |
| `FAUCET_PER_DAY` | `500` | Payouts within 24 hours to everybody together |

An address gets one payout within 24 hours, and none while it holds that many coins.

The faucet mines its own coins. On a new network the first payout takes up to an hour, because a reward can be spent only after 100 blocks. Later it mines when its stock is below one day of payouts, or when no block came for two minutes; in that case it goes on until somebody else finds a block. It uses at most one processor core.

The volume `faucet-data` holds the key, which owns the coins in stock, and the payouts of the last day. If it is deleted, the coins are lost and the faucet starts over with a new key. Visitors' IP addresses are kept in memory only, so a restart forgets who came from which network.

The faucet needs a node with `PRUNING=archive`, as in this file, or `full`. A pruned node forgets old transfers, and an address could then get coins again before the 24 hours are over.

**If the server loses the other nodes for long.** The faucet cannot tell a network without miners from a lost connection and goes on mining. After more than 100 blocks of its own, about an hour, its node no longer accepts the chain of the others and logs that switching to it would discard too many blocks. The apps then show the wrong chain. Stop the services, delete the volume `chain-data` and deploy again; the node downloads the chain of the others. Any miner on a cut-off node has the same effect. If `/v1/network` lists no nodes although there should be some, stop the faucet until the connection is back.

There is no faucet on the mainnet: the service refuses to run there. Remove it, and `FAUCET` from the gateway, if you set `NETWORK=mainnet`. Without `FAUCET` the wallet offers no coins.

## Containers

Every container has a read-only file system except for its volumes and a small `/tmp`, no Linux capabilities, and limits on memory and processes. If the node reaches its memory limit, Docker ends and restarts it; raise `NODE_MEMORY` then.

## Places on the globe

The `places` service downloads two free databases from [DB-IP](https://db-ip.com/db/lite.php) (CC BY 4.0) once a month and puts them into the volume `places`: cities for the node, countries for the gateway. They take about 130 MB on disk, and the node holds its 125 MB in memory. Lookups happen on the server; no address of a peer or visitor is sent to anyone.

The public API names the city of a node that announces an address. Of the others, which may stand in somebody's home, and of web miners it names only the country. It never contains an IP address. To run without places, remove the service; the apps then say "Unknown place".

## Operator routes and monitoring

`/peers` and `/metrics` on the node need `Authorization: Bearer <operator token>`. The gateway never forwards them. `ops/prometheus.yml` is an example scrape configuration and `ops/alerts.yml` holds the alert rules. Prometheus must share a private network with both containers.

## Try it locally

```sh
export API_URL=http://127.0.0.1:8085/v1/ GATEWAY_CORS_ORIGINS=https://wallet.example
docker compose -p weya-gateway-check -f compose.coolify.yaml -f compose.coolify.local.yaml up -d --build
node scripts/live-gateway-smoke.cjs
docker compose -p weya-gateway-check -f compose.coolify.yaml -f compose.coolify.local.yaml down -v
```

This uses a devnet chain, with the API on `127.0.0.1:8085` and the apps on ports 8095 to 8098. The smoke test needs the origin above; to use the apps, set `GATEWAY_CORS_ORIGINS=http://127.0.0.1:8095,http://127.0.0.1:8096,http://127.0.0.1:8097,http://127.0.0.1:8098` instead. HTTPS is added only by Coolify.
