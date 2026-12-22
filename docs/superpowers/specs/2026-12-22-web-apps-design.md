# Package B2: four separate web apps

Status: proposed, waiting for approval. Date: 2026-12-22.

## Why

Today one page set does everything, and one script serves the explorer, the wallet and the miner. That puts wallet keys on the same origin as pages that need no keys. The miner is a demonstration that stops after one block, and the explorer cannot open a transaction or an address. The network itself is not visible anywhere.

## Goals

1. Four apps, each with its own address, build and content security policy: Explorer, Wallet, Miner, Nodes.
2. Only the wallet ever handles a secret.
3. The network feels alive: new blocks, transfers and connections appear by themselves.
4. No outside services at run time. No tracking, no third-party scripts, fonts or map tiles.

## Non-goals

Header sync in the browser, hardware wallets, several accounts per wallet, tokens, a mining pool, statistics over long periods, other languages than English, a crawl of the whole network.

## Approaches

| Option | Trade-off |
| --- | --- |
| Four static apps with a shared folder of plain modules (proposed) | No build tool and no dependencies, as today. Each app is a folder that a browser can load as it is. More hand-written interface code. |
| Four apps on a framework (Svelte, React) | Less interface code, but a build chain and hundreds of packages that a wallet would have to trust. |
| One app with four sections | Least work, but the wallet's keys share an origin with everything else. Already ruled out. |

## Apps

**Explorer.** The front page shows blocks as they arrive and the pending pool. A search box takes a height, block hash, transaction hash or address. Blocks, transactions and addresses have their own pages with links between them. The browser checks header links, proof of work and Merkle roots itself, as today.

**Wallet.** Creating a wallet shows 24 words (BIP-39 word list) that encode the 32-byte secret, and asks for some of them back. The wallet stays on the device, encrypted with a password, and locks after inactivity. It shows the balance, a receive page with a QR code, sending with a review step, and the history of the address. The encrypted backup file from B1 still opens.

**Miner.** Mines continuously until stopped, on as many threads as the user picks, and moves to the next block as soon as one arrives. It never asks for a key, only for a reward address. The background is a globe: nodes as points, connections as arcs, and a pulse where a new block was found if the location is known. The hash search moves to WebAssembly. Measured in Node.js on the development machine: 37,000 hashes per second today, 4.4 million with WebAssembly on one worker, 20 million on ten.

**Nodes.** The same globe in the foreground, with a list next to it: city and country, version, height, how far behind, direction, connected since. A country filter and totals. The page says that it shows the nodes connected to this one, not the whole network.

They look like one family but not like one template: shared type, colours and controls, and a layout for each that follows its job.

## Locations

The node looks up its peers in a DB-IP City Lite file on the server. The file is free under CC BY 4.0, updated monthly, and pages that use it link to DB-IP. A small job in the deployment downloads it; it is not in the repository. Without it, the apps work and show nodes without a place. MaxMind's GeoLite2 is the alternative, but needs an account and has stricter terms.

The map outline comes from Natural Earth, which is public domain.

IP addresses, ports and node identifiers never leave the operator routes. Coordinates are those of the city, not of the peer. People who mine in the browser appear only as a number per country, counted in the gateway's memory and forgotten when they leave.

## API additions

| Route | Answer |
| --- | --- |
| `GET /blocks?before=<height>` | Up to 50 headers with hash, transaction count and size. The explorer no longer downloads full blocks (up to 4 MB each) for its list |
| `GET /block?hash=` and `offset=` | Lookup by hash; the transactions of a block in pages of 100, without keys and signatures unless asked for |
| `GET /transaction?hash=` | Also the transaction itself |
| `GET /address?address=&before=` | Balance, nonces and history in pages. Needs a node in `archive` mode; others answer that they have no history |
| `GET /network` | Nodes with place, height, version and direction, and web miners per country |

`hello` carries the node's software version. `openapi.json` describes all of it.

## Structure and deployment

`apps/explorer`, `apps/wallet`, `apps/miner`, `apps/nodes` and `apps/shared` replace `web/`. One Dockerfile builds one image per app: nginx with the app, the shared modules it uses, its own policy and the API address from the environment. `compose.coolify.yaml` gains four services, each with its own domain. The devnet serves them on four local ports, and the node image no longer contains nginx. The public node runs in `archive` mode.

## Risks

- The word list makes theft by phishing easier than a file does. The wallet says so where the words are shown, and never asks for them anywhere else.
- City lookups are often wrong for hosted servers. The page calls them approximate.
- Archive mode needs more disk than a full node. Full 2 MiB blocks would add about 6 GB a day; the testnet will show the real number.
- Mining uses a lot of power. It starts only on a click, begins with half of the threads and stops when the tab closes.

## Done when

- Each app runs on its own port with its own policy, and no app but the wallet contains code that touches a secret.
- A headless browser creates a wallet, writes the words back, receives, sends, locks, unlocks and restores from the words.
- The miner finds several blocks in a row and switches work when another miner is faster.
- A node connected from another address appears on the globe, and no public answer contains an IP address or node identifier.
- The explorer opens a full 2 MiB block without downloading it whole.
- All apps work by keyboard, at 360 pixels width and with reduced motion.
