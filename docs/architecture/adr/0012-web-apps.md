# ADR-0012: Four web apps on four origins

- Status: accepted, implemented
- Date: 2026-12-22

## Context

Explorer, wallet and miner were three pages of one site, served by the container that also ran the node. A flaw in any page could have read the wallet's key, since a browser separates sites by origin and not by page. The site could also only talk to the node next to it.

## Decision

1. Explorer, Wallet, Miner and Nodes are static sites, each with its own image and its own origin. Only the Wallet handles keys. The Miner asks for an address and refuses recovery words.
2. The apps use the public gateway like any other client. There is no private API for them.
3. They are plain JavaScript modules without a framework, a bundler or third-party packages. What a browser runs is what the repository contains.
4. Signing and hash search are the node's Rust code compiled to two WebAssembly modules. The Miner's module contains no signing code.
5. A content security policy allows scripts only from the app itself and connections only to the API.
6. The Explorer checks what it can: proof of work, the links between blocks, and that a block holds exactly the listed transactions. It says so only when the check passed.
7. Miner and Nodes draw the network on a globe. Places come from a database file on the server. The API gives a city for a node that announces an address and only a country for any other node and for a web miner, never an IP address, port or peer ID. A new block lights up at the node we first heard it from, which need not be where it was mined.
8. The node answers address histories from its own index in `archive` mode. There is no separate indexer.

## Alternatives

- **One site with four pages:** simpler to host, but every page could reach the wallet's storage.
- **A framework with a build step:** more comfortable for larger interfaces, at the price of a dependency tree in front of a wallet.
- **A map service or a location API:** no database to download, but every visitor or peer address would go to a third party.

## Consequences

- A public deployment needs five domains: the API and four apps.
- A public node that serves the apps keeps every block and needs about 130 MB of memory for the places.
- Browser mining reached 22 million hashes per second with 10 threads on one desktop computer. Dedicated hardware is faster by orders of magnitude, so the Miner is for taking part, not for profit.
- The Explorer trusts the gateway to show the best chain. Following headers in the browser is a later step (light client).
