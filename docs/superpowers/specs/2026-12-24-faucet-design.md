# Package D, part 2: a faucet in the wallet

Status: accepted. Date: 2026-12-24.

## Why

A newcomer cannot try a transfer today. The testnet starts without any coins, and a mined reward can be spent only after 100 blocks, about 50 minutes. The faucet gives a few test coins that can be spent after the next block.

## Goals

1. Whoever opens an empty wallet on the testnet gets test coins with one click.
2. One person cannot take everything, and nobody loses coins that were promised.
3. The faucet needs no care: it fills itself, survives restarts and says why it cannot pay.
4. Transfers are confirmed even while nobody else mines.

## Non-goals

- A web page of its own, accounts, a captcha or any outside service.
- Coins in the genesis block.
- Protection against someone with hundreds of addresses at different providers. The daily total limits the damage, and the coins are worth nothing.

Must not happen: a faucet on the mainnet; a change of consensus rules, genesis, database schema or P2P messages; an IP address on the disk or in the log; the faucet's key in the gateway or the node.

## Approaches

Where people get the coins:

| Option | Trade-off |
| --- | --- |
| **A button in the wallet (chosen)** | No address to copy and no new domain. Convenient only for users of our wallet. |
| A web page of its own | Works with any wallet. Needs a sixth domain and an extra step. Can be added later on the same API. |
| No faucet, a link to the Miner | No work, but the 50 minutes stay. |

Where the coins come from:

| Option | Trade-off |
| --- | --- |
| **The faucet mines them (chosen)** | Nobody gets coins in advance, and the network always has a miner. Takes up to one CPU core, and the first payout has to wait for 100 blocks. |
| An allocation in the genesis block | Ready at once, but a fixed amount for one key, visible to everybody as an advance. |

How the coins are protected:

| Option | Trade-off |
| --- | --- |
| **Limits per address, per network and per day (chosen)** | Simple and invisible to honest users. People behind one shared address share its limit. |
| A computing puzzle in the browser | Slows scripts a little and phones a lot. Can be added if the limits are not enough. |
| A captcha | Needs an outside service that sees every visitor. |

## Design

### What the user sees

```
Balance                                   [Lock]
0 WEYA
[Send] [Receive] [Get test coins]
```

The button appears when the network has a faucet that can pay, and the wallet holds less than one payout, counting coins on the way in. Mining rewards that cannot be spent yet do not count, because their owner has to wait too. After the click the wallet follows the transfer as it follows one of its own:

```
10 WEYA of test coins. Pending
```

If the faucet refuses, its reason is shown below the button: "This address already got test coins. Try again in 7 hours."

### The API

The gateway serves two more routes and passes them to the faucet. Without a configured faucet both answer 404, and the wallet shows no button.

- `GET /v1/faucet` answers `{"amount": 10000000, "ready": true}`. If it cannot pay, `ready` is false and `reason` says why.
- `POST /v1/faucet` with `{"address": "<64 hex characters>"}` answers `{"hash": "...", "amount": 10000000}`.

| Answer | Meaning |
| --- | --- |
| 400 | The address is not valid. |
| 409 | A limit is reached, or the address already holds at least one payout. `retry_after` gives the seconds, if waiting helps. Not 429, because the apps repeat those by themselves. |
| 502 | The gateway cannot reach the faucet. |
| 503 | The faucet is filling up, the node is still downloading the chain or not reachable, or 100 payouts already wait for a block. |

The gateway accepts the POST only as `application/json`. Browsers then ask for permission first, so a foreign website cannot use up the limit of its visitors. The gateway tells the faucet the address of the client in `X-Forwarded-For`, chosen as for its own limits. The faucet believes it, because only the gateway can reach it.

### The service

`weyachain-node faucet` is a process of its own, like `gateway` and `miner`. It talks to a node over RPC and holds no chain data.

| Setting | Default |
| --- | --- |
| `--listen`, `FAUCET_BIND` | `127.0.0.1:8086` |
| `--rpc`, `NODE_RPC` | The local node |
| `--data`, `FAUCET_DATA` | The folder `faucet` beside the chain of the network |
| `--amount`, `FAUCET_AMOUNT` | 10000000 smallest units, which is 10 WEYA |
| `--per-network`, `FAUCET_PER_NETWORK` | 3 payouts |
| `--per-day`, `FAUCET_PER_DAY` | 500 payouts |

The gateway finds it through `--faucet HOST:PORT` (`FAUCET`).

The key is created at the first start and kept in the data folder as `faucet.key`, readable only by its owner. The program prints the address and never the key. If the file exists but is damaged, the program stops instead of making a new key. It also stops if the node runs a mainnet. A stolen key costs the coins in stock, nothing else.

### Limits

All of them count over the last 24 hours:

- one payout per address, and none to an address that already holds one payout or more;
- three payouts per network: one IPv4 address, or one IPv6 /48;
- 500 payouts in total, which is 5,000 WEYA or the reward of 100 blocks.

Payouts are written to a file in the data folder with time, address, amount and transaction hash, so a restart does not reset the limits per address and in total. The counts per network are kept in memory only, and a restart forgets them. Records older than 24 hours are removed.

### Paying

Requests are handled one after another:

1. Check the limits, the node and the stock. The spendable stock is the balance minus what waiting payouts reserve.
2. Sign a transfer with the next nonce and the minimum fee.
3. Write the record to the disk, then send the transfer to the node.
4. If the node refuses it, remove the record and answer 503. A transfer that it has already counts as taken.
5. If the node does not answer, keep the record and return the hash. The transfer may have arrived.

A record counts only as long as the node knows its transaction, pending or confirmed. If someone asks again and the first transfer has vanished, the record is dropped and a new payout is made. The node is believed only when it is not downloading the chain and its newest block is younger than the payout. Otherwise it may just not have the block yet, and the address would be paid twice. Paying twice by mistake is impossible while the first is still valid, because the next transfer takes the same nonce.

Step 1 asks the node with `/address` and `/transaction`. The second one finds confirmed transfers only on a node that keeps its history, as the Coolify and the devnet node do.

### Mining

One thread mines to the faucet's address with the code of the `miner` command. It mines while the node is not downloading the chain and one of these holds:

- **The stock is low:** balance and immature rewards together are less than one day of payouts.
- **Nobody else mines:** no block came for four block times (two minutes). It then goes on until a block of another miner arrives.

The second rule keeps the network usable, and the steady pace matters. If the faucet only added a block every two minutes, the difficulty would fall to its lowest value, and the next visitor who mines would find dozens of blocks within seconds.

### Deployment

`compose.coolify.yaml` gets a service `faucet` with the same restrictions as the others, one CPU at most, a volume of its own and no domain or published port. `compose.yaml` gets it in a profile, because the devnet tests decide themselves when a block is mined. `DEPLOY.md` explains the settings, the first hour without payouts, and that deleting the volume deletes the coins in stock.

## My calls

- The numbers: 10 WEYA, three per network, 500 a day, two minutes.
- The payout goes to anyone who calls the API, not only to our wallet.
- One line in the log for every payout, with address and hash. The address is public on the chain anyway.
- No metrics of its own. The gateway counts the requests to `/faucet` like all others.

## Done when

- On a fresh local network the faucet fills itself, a new wallet gets coins with one click, and it can send them on after the next block.
- A second request of the same address, a fourth from the same network and the 501st of a day are refused, each with its reason. The first and the last also after a restart.
- A payout whose answer from the node was lost is neither paid twice nor blocks the address for a day if it never arrived.
- With a full stock the faucet leaves the mining to others, and takes over when they stop.
- The wallet shows no button without a faucet, and works as before.
- `faucet` refuses to start against a mainnet node.
- No IP address appears in the data folder or the log.
- `openapi.json`, `PROTOCOL.md`, `DEPLOY.md`, `DEVNET.md` and the roadmap describe it, and the existing live tests pass.
