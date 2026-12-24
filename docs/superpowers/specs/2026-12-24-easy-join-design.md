# Package D, part 1: anyone can open a node

Status: accepted. Date: 2026-12-24.

Changed on 2026-12-24, after the first trial run: macOS is neither tested nor released. Windows and Linux are, and Mac users can use the Docker image. The text below still names macOS where it was planned.

## Why

A node that knows one other node already does the rest by itself: it learns addresses, downloads and checks the chain, and continues after a restart. Getting there is the hard part. Today a newcomer has to clone the repository, compile it, choose the network and the data folder, and ask us for an address to type in. Afterwards the program prints three lines and never says whether it is connected.

A network that anyone may join needs a node that anyone can open: download, start, done.

## Goals

1. Started without any setting, the program joins the testnet. The downloaded file and the Docker image behave the same.
2. It says in plain words what it is doing, and if it cannot connect, why and what to do.
3. Windows, macOS and Linux users get a ready file, Docker users a ready image. Nobody has to compile.
4. No open port, account or configuration file is needed.
5. A node at home reveals no more about its owner than necessary.
6. We can start a seed node on a bare server with one Compose file.

## Non-goals

- Mining from inside the node. The web miner exists, and the `miner` command stays as it is.
- An app with a window, an installer, automatic updates, package managers, paid code-signing certificates.
- Opening the router's port automatically (NAT traversal).
- The faucet, the operator guide and the risk text. They are the next parts of package D.

Must not happen: a change of consensus rules, genesis, database schema or P2P messages; an API that is reachable from outside without being asked for; a release that is published by accident.

## Approaches

How the program is started:

| Option | Trade-off |
| --- | --- |
| **Without settings it joins the testnet (chosen)** | A double click and `docker run` work, and there is no command to learn. The devnet has to be named from now on. |
| A separate `join` command | Nothing existing changes, but a double click does not work and everybody has to know the command. |
| A desktop app with a window | The most comfortable. A large project of its own that needs the first option underneath. |

## Design

### Starting

- No command means `node`. So do arguments that start with an option: `weyachain-node --seeds a.example:19090`.
- The default network is `testnet`. `compose.yaml`, `compose.places.yaml`, `compose.sync.yaml` and the commands in the README and `DEVNET.md` name `devnet`.
- Without `--data`, `CHAIN_DATA` or `DATA_DIR` the chain is kept in the user's own folder, one directory per network:

  | System | Folder |
  | --- | --- |
  | Windows | `%LOCALAPPDATA%\WeyaChain` |
  | macOS | `~/Library/Application Support/WeyaChain` |
  | Linux | `$XDG_DATA_HOME/weyachain`, or `~/.local/share/weyachain` |

  All commands (`status`, `validate`, `db`, ...) find the chain by the same rule. The image keeps `CHAIN_DATA=/data/chain.json`, so existing volumes stay valid.
- The image no longer sets `GENESIS_CONFIG`, which today makes it refuse the testnet. The devnet finds the shipped file without it.
- Two options are new. `--seeds HOST:PORT,...` does what `PEER_SEEDS` does. `--public HOST:PORT` (`PEER_PUBLIC`) lets others connect to this node: it listens on all interfaces on the port of the network and announces the given address. Without it the node only opens connections itself. `--p2p-bind` and `PEER_ADVERTISE` still work and win over it.
- `--version` prints the version.

### What the user sees

```
WeyaChain 0.2.0, testnet
Data: C:\Users\ada\AppData\Local\WeyaChain\testnet
API, for this computer only: http://127.0.0.1:18081
Connecting...
Connected to 3 nodes. Downloading: block 12,400 of 80,000 (15%)
Connected to 5 nodes. Up to date at block 80,012
```

The output is plain lines, in English like the apps. A change (connected, download started, up to date, connection lost) appears at once. Progress appears at most every 10 seconds in a terminal and every minute elsewhere, for example in `docker logs`. While nothing changes, one line every 10 minutes shows that the node is alive.

The target of a download is the height that the sync has verified, never the claim of a peer. "Up to date" needs at least one connected node and no known chain with more work.

If there is no connection after 30 seconds, one of these appears, and the node keeps trying:

| Situation | Message |
| --- | --- |
| No address is known | This version has no built-in addresses. Start it with `--seeds HOST:PORT`. |
| The names cannot be resolved | No internet connection, or the DNS server does not answer. |
| Nobody answers | A firewall may block outgoing connections; names the port. |
| Nodes answer, but run another network or version | Get the newest version, with the address of the releases page. |

A second node on the same folder and a port that is taken get an equally clear message. If the program was started in a terminal without arguments, it waits for Enter after an error, because a window opened by a double click would vanish with the message.

### Privacy

Until now nodes were servers, and the public Nodes page names the city of each. A node at someone's home should not be shown that way. A node that announces no address is therefore listed with its country only, without city and coordinates, like web miners today. That also applies to the origin of the newest block. Nodes started with `--public` keep their city. IP addresses stay hidden as before. The README says what is visible.

### Files and image

A tag `v<version>` starts a workflow that publishes a GitHub release:

- Windows x64, macOS ARM and Intel, Linux x64 and ARM. Each is one file that needs nothing installed (the C runtime is linked in on Windows, musl on Linux), packed with the licence and a short README. Windows gets a `.zip`, the others a `.tar.gz`, which keeps the file executable.
- `SHA256SUMS`, and GitHub's signed attestation that the files were built from this repository by this workflow.
- The image `ghcr.io/onurislam/weyachain-node` for x64 and ARM, with the version and `latest` as tags.

The workflow stops if the tag and the version in `Cargo.toml` differ, or if a built program does not start on its own system. Started by hand, it builds and checks everything and publishes nothing. CI additionally runs the Rust tests on Windows and macOS, because we now promise them.

Joining with Docker is then:

```sh
docker run -d --name weya --restart unless-stopped -v weya:/data ghcr.io/onurislam/weyachain-node
docker logs -f weya
```

The files carry no paid certificate, so Windows and macOS warn at the first start. The README shows how to go on and how to check the attestation.

### Seed nodes

`compose.seed.yaml` runs one node and nothing else, with the same container restrictions as the other files: P2P port open, API reachable only inside the container, `full` history so that newcomers get every old block, and a required public address. Seeds belong on different servers, and if possible with different providers.

All seeds behind one DNS name share a port, so a network has one port: 19090 for the testnet. The Coolify file publishes that port too, instead of 9090.

### When it becomes public

The built-in list of seeds stays empty until there are servers and a domain. During the closed testnet we give the seed addresses to the operators, who start with `--seeds`. That keeps strangers away in practice but is no lock: whoever learns an address can join. For the open testnet the names are built in, and joining needs no setting any more.

The first release also settles the testnet genesis, whose values are placeholders. A later change of it is a new network, `weya-testnet-2`. No tag is set in this package; the first release is a separate decision.

## My calls

- English output, the time spans above, the folder names, the name of the image and its place at GitHub.
- Country only for nodes without a public address.
- One port per network, also for Coolify.
- Devnet users who start the program without Docker add `--network devnet`. A chain in the old default folder `/data` is found with `--data`. The database knows its network, so the wrong one is refused and nothing is overwritten.

## Done when

- On Windows, macOS and Linux the program, started without arguments in an empty profile, creates its folder and starts on the testnet. With only `DNS_SEEDS` or `--seeds` set, it joins a local test network and reports "Up to date".
- `docker run` with only a volume starts on the testnet, and a restart keeps the chain and the identity.
- Every message in the table is shown in a test of its situation.
- The API of a node started without settings is not reachable from another computer.
- `/network` gives only the country of a node without a public address, and the city of one started with `--public`.
- `compose.seed.yaml` starts a node that an empty node can download the whole chain from.
- A trial run of the release workflow produces all files and both images and publishes nothing.
- The devnet and the Coolify setup pass their live tests.
- The README starts with how to join. `DEVNET.md`, `DEPLOY.md`, `PROTOCOL.md` and the roadmap describe the new behaviour.
