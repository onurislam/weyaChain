# WeyaChain

[![CI](https://github.com/onurislam/weyaChain/actions/workflows/ci.yml/badge.svg)](https://github.com/onurislam/weyaChain/actions/workflows/ci.yml)

A proof-of-work blockchain written in Rust, with a wallet, an explorer and a miner that run in the browser. It is built around native-coin transfers: signed transactions, a block reward, dynamic difficulty, and account-state proofs that a light client can verify.

> **Status: early prototype.** The local devnet works end to end. The testnet and mainnet genesis files are placeholders, the economic parameters are not final, and the code has not been audited. Do not use it to secure anything of value. Test coins are worth nothing; [Know the risks](docs/RISKS.md) says what else to expect.

## Features

- **Consensus:** SHA-256 proof of work with a 256-bit target, retargeting every N blocks, longest-cumulative-work fork choice, a reorg depth limit and optional checkpoints.
- **Transactions:** typed, versioned encoding, signed with both Ed25519 and the quantum-resistant ML-DSA-44, nonces, fees, and a coinbase with a maturity period. The chain ID is part of every signature.
- **State root:** every block header commits to the post-block account state (a sparse Merkle tree). `GET /state-proof` returns inclusion and exclusion proofs, which the wallet checks in the browser.
- **P2P:** Noise-encrypted TCP connections with Ed25519 peer identities, headers-first sync from several peers at once, block and transaction gossip, peer scoring, lasting bans and rate limits.
- **Storage:** an embedded [redb](https://github.com/cberner/redb) database with one atomic write per block, crash-safety tests, and `archive`, `full` and `pruned` history modes. Only headers and recent blocks stay in memory.
- **Networks:** separate genesis and chain ID for devnet, testnet and mainnet; the database is bound to its network.
- **Easy to join:** the node is one file that needs no settings, or one `docker run`. It says in plain words whether it is connected and how far it is.
- **Process split:** `node` (chain, P2P, RPC), `gateway` (public, versioned API with rate limiting, connection limits and live events), `miner` and `faucet` (both RPC-only) run as separate processes.
- **Four web apps**, each on its own address and with no build step: an Explorer that checks proof of work and transaction lists in the browser, a Wallet with 24 recovery words whose key never leaves the device, a Miner, and Nodes, which shows the network on a globe.
- **Test coins:** on a network with a faucet, an empty wallet gets a few coins with one click. The faucet mines them itself and has limits per address, per network and per day.

## Run a node

> There is no public testnet and no release yet, so the links below lead nowhere until then. You can already build the program yourself (see [Build from source](#build-from-source)) and join a network of your own with `--seeds`.

A node downloads the chain, checks every block and passes new ones on. You need no account, no settings and no open port.

**Download.** Get the file for Windows or Linux from the [releases](https://github.com/onurislam/weyaChain/releases), unpack it and start `weyachain-node`. The files carry no paid certificate, so Windows warns at the first start; the `README.txt` next to the program says how to go on. There is no file for macOS; use Docker there.

**Docker.**

```sh
docker run -d --name weya --restart unless-stopped -v weya:/data ghcr.io/onurislam/weyachain-node
docker logs -f weya
```

Either way the node tells you how it is going:

```
Connected to 3 nodes. Downloading: block 12,400 of 80,000 (15%)
Connected to 5 nodes. Up to date at block 80,012
```

If something is wrong, it says what, and keeps trying. Stop it whenever you like; it goes on where it stopped.

| Option | Effect |
| --- | --- |
| `--seeds HOST:PORT,...` | Nodes to ask first. Needed as long as the program has no built-in addresses |
| `--public HOST:PORT` | Lets others connect to your node under this address. Forward port 19090 to it, or publish it with `-p 0.0.0.0:19090:19090` in Docker |
| `--data PATH` | Where to keep the chain. The default is `%LOCALAPPDATA%\WeyaChain` on Windows, `~/Library/Application Support/WeyaChain` on macOS and `~/.local/share/weyachain` on Linux |

`weyachain-node help` lists the rest. With Docker, options go at the end of the `docker run` line.

**What others see.** The nodes you connect to know your IP address, as with any connection. The public list of nodes never shows it: it names your country, or your city if you started with `--public`.

**Check a download.** Every release has a file `SHA256SUMS`, and GitHub signs a statement that the files were built from this repository: `gh attestation verify <file> --repo onurislam/weyaChain`.

To keep a node running for long, read the [operator guide](docs/OPERATOR.md). To run a seed node on a server, see [docs/DEPLOY.md](docs/DEPLOY.md#a-seed-node).

## Quick start (local devnet)

Requires Docker.

```sh
docker compose up --build --detach
```

Then open:

- Explorer: <http://127.0.0.1:8090/>
- Wallet: <http://127.0.0.1:8091/>
- Miner: <http://127.0.0.1:8092/>
- Nodes: <http://127.0.0.1:8093/>

This starts a primary node, two peers and the gateway that the apps talk to. See [docs/DEVNET.md](docs/DEVNET.md) for the smoke tests, the fork and crash tests, and a devnet spread over the globe.

## Build from source

Requires Rust 1.90 or newer.

```sh
cargo build --release
./target/release/weyachain-node help
```

```sh
# create a devnet chain and run a node (RPC on 127.0.0.1:8081)
export NETWORK=devnet
./target/release/weyachain-node init
./target/release/weyachain-node

# with the node stopped: mine a block, then inspect the chain
./target/release/weyachain-node mine --to <64-hex-address>
./target/release/weyachain-node status

# database tools
./target/release/weyachain-node db info
```

Without a command the program runs a node, and without `NETWORK` it joins the testnet. Configuration comes from command-line flags, then environment variables, then a JSON file (`--config`). `NETWORK=testnet|mainnet|devnet` selects the genesis and default ports. Details are in [docs/DEVNET.md](docs/DEVNET.md). To run a public node and gateway, see [docs/DEPLOY.md](docs/DEPLOY.md).

## Tests

```sh
cargo test          # unit and integration tests
npm test            # web apps: encodings, wallet, proofs, globe, and that every file is in place
node scripts/live-join-smoke.mjs target/release/weyachain-node   # joins a network as a newcomer would
node scripts/live-faucet-smoke.mjs target/release/weyachain-node # asks the faucet for test coins
```

The transaction and state-root encodings are pinned by independent reference vectors in `tests/vectors/`, generated by scripts that do not use the Rust code.

## Repository layout

| Path | Contents |
| --- | --- |
| `src/` | Rust node: chain rules, state tree, storage, P2P, config, gateway, miner, faucet |
| `apps/` | The web apps `explorer`, `wallet`, `miner` and `nodes`, and what they share (plain JavaScript) |
| `networks/`, `genesis.json` | Genesis files for testnet, mainnet and the local devnet |
| `tests/vectors/` | Reference test vectors for the encodings |
| `examples/` | A program that uses the API |
| `scripts/` | Vector generators, live smoke tests and the packing of releases |
| `ops/` | Prometheus scrape example and alert rules |
| `docs/` | [Roadmap](docs/ROADMAP.md), [protocol notes](docs/PROTOCOL.md), [devnet guide](docs/DEVNET.md), [architecture decisions and design notes](docs/architecture/README.md) |

## Documentation

- [Operator guide](docs/OPERATOR.md): hardware, updates, backup, and what to do when a node is stuck.
- [Using the API](docs/API.md): addresses, balances and transfers from your own program, with an [example](examples/transfer.mjs).
- [Know the risks](docs/RISKS.md): what the test network does not promise.
- [Deployment](docs/DEPLOY.md): a public server with gateway, faucet and apps, and seed nodes.
- [Protocol](docs/PROTOCOL.md): encodings, state root, P2P, storage, networks.
- [Roadmap](docs/ROADMAP.md): the phases from prototype to public network.
- [Architecture](docs/architecture/README.md): decision records and design notes.

## Contributing

Issues and pull requests are welcome. Please run `cargo fmt`, `cargo clippy --all-targets` and the test suites above before opening a pull request; CI runs the same checks plus the WASM and Docker builds. Changes to consensus rules or encodings need updated reference vectors and a note in `docs/PROTOCOL.md`.

By submitting a contribution you agree that it is licensed under the same terms as the project (AGPL-3.0).

## Security

Please report vulnerabilities privately, not as public issues. See [SECURITY.md](SECURITY.md).

## License

WeyaChain is free software under the [GNU Affero General Public License v3.0](LICENSE) (AGPL-3.0-only). You may use, study, modify and redistribute it, but any modified version that you distribute, or that users interact with over a network (for example a node, gateway or web client you host), must be offered under the same license with its complete source code. Improvements therefore stay open to everyone, including the original project.
