# Deploying on Coolify

`compose.coolify.yaml` runs one node and the public gateway on a server with [Coolify](https://coolify.io). Coolify's proxy serves HTTPS and renews the certificate. The web apps are not part of this deployment yet.

| Port | Reachable from | Purpose |
| --- | --- | --- |
| 443 on your domain | everyone | Public API, forwarded to the gateway's port 8080 |
| 9090 (`P2P_PORT`) | everyone | Peer connections. Raw TCP, so it bypasses the proxy and must be open in the firewall |
| 8081 on `node` | containers only | Node RPC |
| 9100 on `gateway` | containers only | Gateway metrics |

## Set up

1. Create an application from the Git repository and choose **Compose** as the build strategy. Set the base directory to `/` and the compose location to `/compose.coolify.yaml`.
2. Set the variables:

   | Variable | Value |
   | --- | --- |
   | `GATEWAY_CORS_ORIGINS` | Required. Origins of the web apps, separated by commas, for example `https://wallet.example,https://explorer.example` |
   | `PEER_ADVERTISE` | `host:port` under which other nodes reach this one |
   | `PEER_SEEDS` | Other nodes as `host:port`, separated by commas |
   | `NETWORK` | `testnet` by default |
   | `GATEWAY_ALLOW_MINING` | `1` by default, so that external and browser miners can work |

   Coolify generates the operator token as `SERVICE_PASSWORD_64_OPERATOR`.
3. Set the domain of the `gateway` service to `https://<your domain>:8080`. The suffix names the container port; visitors still use 443.
4. Deploy, then open `https://<your domain>/v1/status`.

The gateway limits clients by the address that the proxy reports. If another proxy such as a CDN sits in front of Coolify, configure Coolify's proxy to trust it. Otherwise all visitors share one limit.

## Data

The chain, the pending pool and the node's identity live in the volume `chain-data`, which survives deployments. Deleting the resource in Coolify also deletes its volumes unless you deselect that. A new resource starts with an empty volume and a new node identity.

## Operator routes and monitoring

`/peers` and `/metrics` on the node need `Authorization: Bearer <operator token>`. The gateway never forwards them. `ops/prometheus.yml` is an example scrape configuration and `ops/alerts.yml` holds the alert rules. Prometheus must share a private network with both containers.

## Try it locally

```sh
export GATEWAY_CORS_ORIGINS=https://wallet.example
docker compose -p weya-gateway-check -f compose.coolify.yaml -f compose.coolify.local.yaml up -d --build
node scripts/live-gateway-smoke.cjs
docker compose -p weya-gateway-check -f compose.coolify.yaml -f compose.coolify.local.yaml down -v
```

This uses a devnet chain on `127.0.0.1:8085`. HTTPS is added only by Coolify.
