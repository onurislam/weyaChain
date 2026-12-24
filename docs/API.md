# Using the API

The gateway answers over HTTPS with JSON, under one address such as `https://api.example/v1/`. Reading and sending need no account and no key. The [devnet](DEVNET.md) has the same API on `http://127.0.0.1:8084/v1/`.

This guide covers the usual path: make an address, get coins, send some, wait for the block. Every route, field and error is described in [`/v1/openapi.json`](../src/openapi.json), which the gateway serves itself. Most API tools can import it.

## The whole path in one file

[`examples/transfer.mjs`](../examples/transfer.mjs) does all of it with Node.js 22 and no packages:

```sh
node examples/transfer.mjs https://api.example/v1/
```

To try it on the devnet, start that with the faucet, which also mines: `docker compose --profile faucet up --build --detach`. When `http://127.0.0.1:8084/v1/faucet` says `"ready":true`, run the example without an address.

```
My address: 5b1c...
The faucet sends 10000000 units in 9f27...
They arrived in block 1284
Sent 1 WEYA to c03d... in 77ae...
It is in block 1285
Left: 8999000 units
```

CI runs this file against a fresh network on every pull request, so it matches the code. The sections below explain its steps.

## Amounts

All amounts are whole numbers in the smallest unit. `/status` names the coin and its decimals: with 6 decimals, `1000000` is 1 WEYA. Amounts can exceed 2^53, where `JSON.parse` starts to round. If your application may meet such numbers, parse them as text or `BigInt`.

## 1. An address

A wallet is 32 random bytes. The address (64 hex characters) is a hash of the two public keys that belong to it.

```js
import { loadCore } from '../apps/wallet/weya-core.js';

const core = await loadCore();
const secret = crypto.getRandomValues(new Uint8Array(32));
const { address } = core.account(secret);
```

Whoever has the secret has the coins, and nobody can restore a lost one. Store it encrypted, and never send it anywhere. The API does not ask for it.

## 2. Read a balance

```sh
curl "https://api.example/v1/address?address=<address>"
```

| Field | Meaning |
| --- | --- |
| `balance` | What the chain says, in units |
| `reserved` | Amount and fees of this address's own transfers that wait for a block. `balance - reserved` can be spent |
| `immature` | Mining rewards that cannot be spent yet |
| `next_nonce` | The nonce of the next transfer, with waiting ones counted |
| `pending`, `history` | Waiting and confirmed transactions, newest first. `next` leads to older ones: `&before=<next>`. `history` is `null` if the node behind the API does not run with `PRUNING=archive` |

`/balance` and `/nonce` give one value each. `/state-proof` proves a balance against the newest block header, which is how the Wallet checks what the server tells it.

## 3. Test coins

```sh
curl -X POST -H "Content-Type: application/json" -d '{"address":"<address>"}' https://api.example/v1/faucet
```

The answer has the transaction `hash`. Within 24 hours an address gets one payout and an internet connection three. A 409 means that a limit is reached or that the address has enough coins already. If waiting helps, `retry_after` gives the seconds. A 503 means that the faucet cannot pay right now.

## 4. Sign and send

A transfer needs two signatures, Ed25519 and ML-DSA-44. The repository's own module makes both, together with the JSON that the API expects. `call` and `fromHex` are in the example:

```js
const status = await call('status');
const { next_nonce: nonce } = await call(`nonce?address=${address}`);
const transfer = core.signTransfer({
  secret,
  chainId: status.chain_id,
  protocolVersion: status.protocol_version,
  to: fromHex(recipient),
  amount: 1_000_000n,
  fee: status.min_fee,
  nonce,
});
await call('transactions', transfer.json); // POST, as application/json
```

To use the module in a project of your own, copy `apps/wallet/weya-core.js`, `apps/wallet/weya-core.wasm` and `apps/shared/tx-codec.js`, and keep their folders. They are under the AGPL-3.0 like the rest of the repository. There is no npm package yet.

In Rust, the library of this repository does the same:

```toml
weyachain = { git = "https://github.com/onurislam/weyaChain" }
```

```rust
use weyachain::{Keypair, Transaction};

let key = Keypair::from_seed(secret);
let transfer = Transaction::transfer(chain_id, protocol_version, &key, to, amount, fee, nonce);
let body = serde_json::to_vec(&transfer)?; // for POST /transactions
let hash = hex::encode(transfer.hash());
```

For any other language, [PROTOCOL.md](PROTOCOL.md) describes the bytes to sign, and [`tests/vectors/tx-v5.json`](../tests/vectors) has examples to test against.

If you send several transfers in a row, count the nonce up yourself. A transfer whose nonce leaves a gap is refused with 400. If the answer to a transfer gets lost, send the same signed transfer again. It cannot be booked twice: a 409 tells you that it is waiting already, and a 400 about the nonce can mean that it is in a block. `/transaction?hash=<hash>` knows.

## 5. Wait for the block

In a browser:

```js
const events = new EventSource(`https://api.example/v1/events?tx=${transfer.hash}`);
events.addEventListener('transaction', ({ data }) => {
  const { status, confirmations } = JSON.parse(data);
  console.log(status, confirmations ?? 0);
});
for (const type of ['block', 'reorg']) events.addEventListener(type, ({ data }) => console.log(type, JSON.parse(data)));
```

Node.js has no `EventSource` of its own; `confirmed()` in the example reads the stream with `fetch`.

The status is `pending`, `confirmed` or `unknown`. A transfer in the newest block can still move to another block if the network prefers a different branch. `confirmations_required` in `/status` is the number after which our own apps call it final. Without a stream, ask `/transaction?hash=<hash>` now and then. For a transaction it does not know, it answers 404 with `{"hash": "...", "status": "unknown"}`.

## Limits

| What | Default |
| --- | --- |
| Requests of one client | 20 a second, 60 at once |
| Connections of one client | 32, and 8 event streams besides |
| Size of a request | 64 KiB, blocks excepted |
| Waiting transfers of one sender | 100 |

A request that is too large gets a 413, too much of the rest a 429. If the answer has a `Retry-After` header, wait that many seconds. Operators can change the requests and connections of one client.

Operators can limit which web pages may use the API (`GATEWAY_CORS_ORIGINS`), and a public server set up as in our guide does. If the browser refuses to show you an answer that `curl` gets, this is why. Run a node and gateway of your own then; [DEPLOY.md](DEPLOY.md) shows how.

An error has an HTTP status and a body such as `{"error": "transaction nonce is invalid"}`. Only the unknown transaction above has no `error`. The text is meant for people and may change, so decide by the status.

## Mining

`GET /mining-job?address=<address>` gives a block without its nonce, `POST /blocks` takes the finished one. `weyachain-node miner --rpc HOST:PORT --address <address>` does it over plain HTTP next to a node. The operator decides whether these two routes are open. If not, they answer 404.
