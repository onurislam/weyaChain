# Architecture

This directory holds the requirements, architecture decision records (ADRs) and design notes behind WeyaChain. ADRs record why a direction was chosen; design notes describe how a larger piece of work is built. Both are kept after they are implemented or superseded, so the history of a decision stays readable.

For the wire formats and rules a node actually enforces, see [`docs/PROTOCOL.md`](../PROTOCOL.md). For what is done and what comes next, see [`docs/ROADMAP.md`](../ROADMAP.md).

## Requirements

- [01-requirements.md](01-requirements.md): assumptions and the functional, security and operational requirements for a public network.

## Decision records

| ADR | Topic | Outcome | Status |
| --- | --- | --- | --- |
| [0001](adr/0001-use-case.md) | Use case | Native coin transfers only in the first public release; tokens, DEX and smart contracts later. | Accepted |
| [0002](adr/0002-threat-model.md) | Threat model | Permissionless public attacker model for the PoW path (51%, selfish mining, Sybil, eclipse, DoS, spam). | Proposed |
| [0003](adr/0003-consensus.md) | Consensus | PoA bootstrap followed by PoS. | Superseded by 0009 |
| [0004](adr/0004-finality-throughput.md) | Finality and throughput | Deterministic finality with 12 s slots. | Superseded by 0009 |
| [0005](adr/0005-economics.md) | Economics | PoS issuance, fee burn and vesting. | Superseded by 0009 |
| [0006](adr/0006-governance-upgrades.md) | Governance and upgrades | Off-chain governance, activation heights, timelock and an emergency process. | Proposed |
| [0007](adr/0007-legal-compliance.md) | Legal and compliance | Risk inventory plus targeted review; a smaller subset applies while the coin has no value. | Proposed |
| [0008](adr/0008-network-launch.md) | Network launch | Devnet, closed testnet, open testnet, then mainnet, each with exit criteria. | Proposed |
| [0009](adr/0009-accepted-decision-package.md) | Decision package | PoW through the open testnet, probabilistic finality, typed transactions, coin metadata in genesis. | Accepted |
| [0010](adr/0010-p2p-connectivity.md) | Peer connectivity | Noise-encrypted native P2P; the browser acts as a light client and optional miner. | Accepted |
| [0011](adr/0011-post-quantum-signatures.md) | Post-quantum signatures | Every transfer needs an Ed25519 and an ML-DSA-44 signature. | Accepted |
| [0012](adr/0012-web-apps.md) | Web apps | Explorer, Wallet, Miner and Nodes are four static sites on four origins. | Accepted |

"Proposed" means the record describes the intended direction but has not been finalised. These records are expected to change as the testnet work produces measurements.

## Design notes

| Note | Topic | Status |
| --- | --- | --- |
| [0001](design/0001-typed-transaction.md) | Typed, versioned transactions (Transfer, Coinbase, Genesis) | Implemented; signatures and address extended by ADR-0011 |
| [0002](design/0002-storage-state-root-node.md) | Storage, state root and node process split | Implemented, with deviations listed at the end of the note |
