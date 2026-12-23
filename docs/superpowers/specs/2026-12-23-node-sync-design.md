# Package C: joining and staying in the network

Status: accepted. Date: 2026-12-23.

## Why

Before strangers can run a node, an empty one must find the network and download the whole chain without help. Reading today's code shows that it would not:

- A sync that receives more than 100,000 headers (`MAX_SYNC_HEADERS`) is dropped and starts over. At 30-second blocks that is a chain of about 35 days. A node that joins later never gets past it.
- Every connection syncs on its own, so a new node downloads the same blocks from each peer. A peer that stops answering but still sends pings blocks its connection's sync for good.
- There are no built-in addresses. The address book never drops dead entries and ignores new ones when it holds 1,000. `peers` answers always contain the same first 50.
- Bans last 10 minutes and are forgotten on restart.

These points come from reading, not from a run. The first test of the work reproduces the header limit.

## Goals

1. An empty node downloads a chain of any length.
2. Each block is downloaded once, from several peers at a time, and a peer that is silent, slow or gone does not stop the sync.
3. A node finds peers from DNS names built into the program, and its address book stays useful.
4. Bans survive a restart and grow for repeat offenders.
5. Operators and visitors see that a node is catching up, and how far it is.
6. A container that is taken over or runs wild can do little harm to its server.

## Non-goals

- Fast sync from a state snapshot. It is decided after the closed testnet has shown how long a full sync takes.
- NAT traversal, browser peers, post-quantum key exchange.
- Fuzzing, load tests and full protection against eclipse attacks (Phase 6).
- Automatic pruning: it already works. A node in `pruned` mode deletes old bodies with every save. The roadmap entry is corrected.

Must not happen: a change of consensus rules, genesis or the database schema, or a node that needs all headers of an unproven chain in memory.

## Approaches

| Option | Trade-off |
| --- | --- |
| **Repair the full sync, peers and bans (chosen)** | Everything a testnet with little traffic needs. Sync time still grows with the length of the chain. |
| The same plus fast sync | Saves much time on a busy chain. Needs new messages, range proofs and a trusted starting point, and such a node has no old blocks. |

For the length limit:

| Option | Trade-off |
| --- | --- |
| Raise or remove the limit | One line, but the genesis time is 0, so a peer can present tens of millions of cheap headers and fill the memory. |
| Install headers and blocks window by window | Constant memory, but the node commits to the first chain it is offered, and `max_reorg_depth` then keeps it there. |
| **Survey first, then download (proposed)** | Constant memory, and the work of the whole chain is known before anything is installed. Long header chains are fetched twice, about 160 MB more for a year of blocks. |

## Design

### Sync

One sync per node replaces the one per connection. Connections pass headers and blocks to it.

- **Survey.** The node asks up to three peers that claim more work than it has for their headers. It checks links, timestamps (also the 120 s limit into the future), proof of work, checkpoints and the difficulty rule, which today is only checked together with the block. It keeps the total work, the few headers that the difficulty rule needs, and one hash per 2,000 headers.
- **Choice.** The surveyed chain with the most work wins, if it beats the local chain and respects `max_reorg_depth`. After the first survey is complete the node waits at most 2 s for the others: a better chain could still replace it. If the chain is longer than `max_reorg_depth`, installing it cannot be undone, so the node waits up to 60 s for running surveys and up to 10 s for surveys of three peers. A survey older than 60 s no longer counts as one of the three, so endless header chains cannot keep honest peers out. A peer whose headers end below the work it claimed loses points.
- **Download.** The chosen chain is fetched in windows of 10,000 headers, which must match the hashes of the survey. A chain of up to 10,000 new headers is kept from the survey and not fetched again, so the everyday case costs nothing extra.
- **Blocks.** Batches of 8 are handed to every connected peer that has the chain, at most two at a time per peer. Batches wait in memory until their turn, at most 64 MiB in total. Validation stays in order on one thread, and every 256 blocks are installed and saved as today.
- **Failure.** A batch without an answer for 20 s goes to another peer. After two such batches the peer is left out of this sync and disconnected, but not banned, because slow is not hostile. An empty answer means the peer has pruned the block, and it is not asked for older ones again. A wrong or invalid block is penalised as today. If no peer is left, the node keeps what it has installed and continues with the next peer.

The messages do not change, so P2P version 3 stays.

A limit remains: a node whose first peers are all hostile can still install a false chain and is then held there by `max_reorg_depth`. It logs a clear warning when it meets a chain with more work that it may not switch to. Checkpoints protect against this, and signed checkpoints are a later item.

### Progress

`/status` gains `sync`: null, or `{height, target}` where `target` is the height that the survey verified. `/network` gives the same for this node, and the published height of a peer is limited to one block above the larger of the local and the verified height. The Nodes page then says "Catching up: block 41,000 of 118,000" instead of "1 block behind". The metrics gain the same two numbers.

### Finding peers

- **DNS.** Each network has a built-in list of `host:port` names. Every address behind a name is a candidate; today only the first one that answers is used. The names are asked when fewer than three known addresses work, at the start and then at most every 5 minutes. `DNS_SEEDS` replaces the list, and an empty value turns it off. The testnet list stays empty until there is a domain, so until then `DNS_SEEDS` or `PEER_SEEDS` is still needed. The devnet has none.
- **Address book.** An entry remembers when it last worked and how often it failed. An address that never worked goes after 10 failures, one that did after 30 days without success. A full book replaces the entry that never worked and is oldest. One connection may add at most 100 addresses. `peers` answers hold a random choice, addresses that worked first. The old file is read and rewritten.

### Bans

Bans are kept in `<data>.bans.json` with their end and their number. The first lasts 10 minutes, then 1 hour, 6 hours and 24 hours. The count starts over after 7 days without a ban. IPv6 bans cover the /64. At most 10,000 are kept. `/peers`, which needs the operator token, lists them. To lift one, stop the node and edit the file.

### Containers

Every service in the Compose files runs with a read-only root file system, without Linux capabilities, without a way to gain privileges, and with limits on memory and processes. Only the volumes and small temporary file systems are writable. The memory limit of the node can be set (`NODE_MEMORY`, 2 GB by default), because it grows with the chain. The images already run without root, except the one that downloads places.

## My calls

The numbers above (three surveys, 10,000 headers, 64 MiB, 20 s, ban times) are starting values and constants in one place. They are not configuration options, until the testnet shows that operators need them.

## Done when

- An empty node downloads a chain of more than 100,000 blocks from three nodes, with only `DNS_SEEDS` set. One node is killed and one is made silent on the way, and the sync still completes.
- A test shows that no block is requested twice unless its first request failed.
- A peer that sends endless valid cheap headers does not raise the memory of the node noticeably and does not stop a sync with an honest peer.
- Of two chains offered to an empty node, it installs the one with more work, whichever peer connects first.
- A ban and the address book survive a restart, and old files are still read.
- The Nodes page and `/status` show the progress during that sync.
- The devnet and the Coolify setup pass their live tests with the container limits in place.
- All unit, web and live tests pass, and `docs/PROTOCOL.md`, ADR-0010, `DEPLOY.md` and the roadmap describe the new behaviour.
