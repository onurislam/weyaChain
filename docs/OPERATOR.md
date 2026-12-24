# Keeping a node running

This guide is for people who want their node to stay online. If you only want to look around, the two lines in the [README](../README.md#run-a-node) are enough. For a server with the public API and the web apps, or a seed node, see [DEPLOY.md](DEPLOY.md) as well.

A node holds no coins and no wallet. You can stop it, move it or delete it without losing anything but the time for a new download.

## What it needs

| | Node at home | Server with a public address |
| --- | --- | --- |
| Processor | 1 core | 1 core |
| Memory | 1 GB free | 2 GB |
| Free disk | 10 GB | 40 GB |
| System | Windows or Linux, x64, or Linux on ARM; Docker on anything else | Linux with Docker |
| Internet | Any. No open port | A fixed address, TCP port 19090 open |

The table leaves room to grow. This is what we measured on 2026-12-24, with Docker on a desktop computer and 100,500 nearly empty blocks, which is 35 days of the network:

| | |
| --- | --- |
| Memory after a start | 58 MB |
| Memory after the download, before a restart | 92 MB |
| Disk | 71 MB |
| Download with 1 core and 256 MB of memory, from one other node | 57 MB in about 4 minutes, with less than 10% of the core in use |
| Processor while idle | Below 0.1% |
| Start | 1.5 seconds |

Memory and disk grow with the number of blocks. If that goes on evenly, a year of the chain takes about 600 MB of memory, up to 1 GB right after downloading it all, and 750 MB of disk. Full blocks would change the picture: at most 2 MB every 30 seconds is 6 GB a day. We have not measured a network under that load yet.

A small disk is no reason to stay away. If you add `--pruning pruned --keep-blocks 1000` at the first start, the node checks everything and keeps only the newest blocks. A node that has run without these options refuses them until its database is made smaller:

```sh
docker rm -f weya
docker run --rm -v weya:/data ghcr.io/onurislam/weyachain-node db prune --mode pruned --keep-blocks 1000
```

Then start it with the two options, now and every time. The way back is a new download.

The clock has to be right. A node refuses blocks that are more than two minutes ahead of its clock, so leave the time synchronisation of the system on.

## Start it and leave it on

Docker is the easiest way, because it starts the node again after a crash or a reboot:

```sh
docker run -d --name weya --restart unless-stopped -v weya:/data ghcr.io/onurislam/weyachain-node
docker logs -f weya
```

As long as the program has no built-in addresses, add `--seeds HOST:PORT` at the end of every `docker run -d` line in this guide, with an address you were given.

To let others connect to you, forward or open TCP port 19090 and start the node again with its port and its address:

```sh
docker rm -f weya
docker run -d --name weya --restart unless-stopped -v weya:/data -p 0.0.0.0:19090:19090 ghcr.io/onurislam/weyachain-node --public node.example:19090
```

The `0.0.0.0` leaves out IPv6 on purpose. Docker would show the node one address for all IPv6 visitors, and the limits per address would then hit all of them.

The network needs such nodes, since the ones at home can only call out. Your city then appears on the public list of nodes. Without `--public` it is only your country.

Never publish the port of the HTTP API (8081 in the image, 18081 for the program). The node keeps it to itself for good reason; the `gateway` is made for the public.

## See how it is doing

The node writes a line when something changes, one a minute during a download, and one every ten minutes otherwise.

| Line | What to do |
| --- | --- |
| `Connected to 5 nodes. Up to date at block 80,012` | Nothing |
| `Downloading: block 12,400 of 80,000 (15%)` | Wait. It goes on where it stopped, also after a restart |
| `No other node is known...` | Start it with `--seeds HOST:PORT` |
| `No other node answers...` | Check the connection, and whether a firewall blocks outgoing traffic to port 19090 |
| `No other node found yet. Waiting for others to connect to...` | A node with `--public` says this. Check the address, the port and `--seeds` |
| `The nodes that answer hang up again...` | They are probably full. It keeps trying; another seed address helps |
| `The nodes that answer run another network or version...` | Update the program |
| `Stopped at block ...: another node has a longer chain, but it could not be taken over` | If it stays for more than a few minutes, see [below](#when-it-is-on-the-wrong-chain) |

For more detail:

```sh
docker exec weya weyachain-node status
```

Compare height and tip hash with the Explorer. Servers can be watched with Prometheus; [DEPLOY.md](DEPLOY.md#operator-routes-and-monitoring) has the details.

## Update

Update when the [releases](https://github.com/onurislam/weyaChain/releases) name a new version. If a release changes the rules of the network, its notes say until when.

```sh
docker pull ghcr.io/onurislam/weyachain-node
docker rm -f weya
```

Then start it with the same `docker run` line as before. The chain is in the volume `weya` and stays. Without Docker, stop the program, replace the file and start it again.

If an update goes wrong, you can go back to the old version by its number, for example `ghcr.io/onurislam/weyachain-node:0.1.0`.

## Backup

You need none for the chain: every other node has it. `chain.json.nodekey` in the data folder is the name of your node towards others. If it is lost, the node makes a new one and nobody minds.

Two things on a public server are worth a copy: your settings, and `faucet.key` if you run the faucet, since it owns the coins in stock.

A copy of the database saves the download if you set up a second node. It can be made while the node runs:

```sh
docker exec weya mkdir /data/copy
docker exec weya weyachain-node db backup --to /data/copy/chain.json
docker cp weya:/data/copy/chain.db .
docker exec weya rm -r /data/copy
```

Without Docker it is `weyachain-node db backup --to FOLDER/chain.json`, with a folder that exists. The copy is called `chain.db` in both cases.

## When it is on the wrong chain

A node that was cut off for long while somebody mined on it can end up on a chain of its own. After more than 100 such blocks it does not go back by itself. The log then says that switching "would discard" a number of blocks.

First make sure who is right. `status` shows your height and tip hash. Look up the block of that height in the Explorer, and ask another operator: the hash must be the same everywhere. If your node is the odd one out, let it download the chain again:

```sh
docker rm -f weya
docker volume rm weya
```

Then start it as before. Without Docker, stop the program and delete `chain.db` in the data folder, which the node prints at the start.

If many operators see this at the same time, do not delete anything. That may be a split of the network, and the old data helps to find the cause. Open an [issue](https://github.com/onurislam/weyaChain/issues) with the last lines of your log.

## Other trouble

`another node is already running on this data` means what it says. Two nodes cannot share a folder.

After an update, `genesis hash ... does not match the one pinned for testnet` means that the testnet was started over. The old chain has ended: delete it as above.

If the disk is full or the computer lost power, just start the node again. Each block is written as a whole or not at all, and we test this by killing the program again and again. To check the stored chain from the first block on, run `weyachain-node validate` or `docker exec weya weyachain-node validate`. A pruned node cannot do this, because it no longer has the old blocks.

To report a security problem, follow [SECURITY.md](../SECURITY.md) and do not open an issue.
