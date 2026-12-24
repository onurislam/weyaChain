# Know the risks

WeyaChain is a test network and an early prototype. Use it to try things out. This page says what can go wrong. It is information and no legal advice.

## The coins have no value

Test coins are free. You can mine them or get them from the faucet. Nobody sells them, buys them back or exchanges them for anything, and they give no claim to coins of a later network. If somebody offers you WEYA for money, it is a scam.

## The network can start over

We may reset the testnet at any time, for example to change its rules. Balances and transfers are then gone. Your 24 words still open the same address on the new chain, with a balance of zero.

The network can also stop, slow down or split for a while. Nobody promises that it is available.

## Transfers cannot be undone

A transfer to a wrong address is lost if nobody has the key to it. We cannot reverse it.

A transfer in the newest block is not final yet. The network may switch to another branch, and the transfer then waits for a block again or drops out. The Wallet counts confirmations until this is very unlikely. Proof of work gives no certainty, and on a small network somebody with enough computing power can rewrite recent blocks.

## Your 24 words are the wallet

The key is made in your browser and stays there, encrypted with your password. If you lose both the device and the words, the coins are lost. If you lose the password, the words restore the wallet.

Whoever reads the words can take everything. Only the Wallet asks for them, when you create or restore it. We never do.

Do not use words or keys here that protect anything of value elsewhere.

## The code has not been audited

No independent expert has checked the protocol, the signatures or the wallet. There will be bugs, and some may lead to lost coins. The software comes without any warranty; sections 15 and 16 of the [license](../LICENSE) have the exact words.

Found a hole? Please report it privately, as [SECURITY.md](../SECURITY.md) describes.

## What others can see

Every address, amount and transfer is public and stays so, on every computer that keeps the chain. An address has no name attached, but anyone who learns that it is yours sees its whole history.

The nodes you connect to know your IP address, and so does the server behind the apps. The faucet keeps the IP addresses of its visitors in memory only, to count payouts for 24 hours. It does write down which wallet address got coins and when.

The public list of nodes shows a country, or a city for nodes that announce an address, and how many browsers mine in each country. It never shows an IP address. If you start a node with `--public`, all other nodes learn the address that you gave it. Whoever runs a server with these apps decides what its proxy logs.

## Mining costs electricity

Mining makes your device work hard. It gets warm, a laptop or phone battery empties quickly, and the electricity costs more than worthless coins bring in.
