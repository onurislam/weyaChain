// Gets test coins, sends one of them on and waits until the transfer is in a block.
//   node examples/transfer.mjs https://api.example/v1/ [recipient]
// Needs Node.js 22 and this repository, for the signatures. docs/API.md explains the steps.
import { loadCore } from '../apps/wallet/weya-core.js';
import { fromHex } from '../apps/shared/tx-codec.js';

const [api = 'http://127.0.0.1:8084/v1/', recipient] = process.argv.slice(2);

async function call(path, body) {
  const response = await fetch(new URL(path, api), body && { method: 'POST', headers: { 'Content-Type': 'application/json' }, body });
  const answer = await response.json();
  if (!response.ok) throw new Error(`${path}: ${answer.error} (HTTP ${response.status})`);
  return answer;
}

/** Follows a transaction until it is in a block. */
async function confirmed(hash) {
  for (;;) {
    const response = await fetch(new URL(`events?tx=${hash}`, api));
    if (!response.ok) throw new Error(`events: HTTP ${response.status}`);
    let text = '';
    for await (const chunk of response.body.pipeThrough(new TextDecoderStream())) {
      const lines = (text + chunk).split('\n');
      text = lines.pop();
      for (const line of lines) {
        if (!line.startsWith('data: ')) continue;
        const event = JSON.parse(line.slice(6));
        if (event.hash === hash && event.status === 'confirmed') return event;
      }
    }
    // The server ended the stream. A new one starts with the current status.
    await new Promise((done) => setTimeout(done, 1000));
  }
}

const core = await loadCore();
// 32 random bytes are the whole wallet. This one is gone when the program ends.
const secret = crypto.getRandomValues(new Uint8Array(32));
const { address } = core.account(secret);
console.log(`My address: ${address}`);

const payout = await call('faucet', JSON.stringify({ address }));
console.log(`The faucet sends ${payout.amount} units in ${payout.hash}`);
console.log(`They arrived in block ${(await confirmed(payout.hash)).height}`);

const status = await call('status');
const { next_nonce: nonce } = await call(`nonce?address=${address}`);
const to = recipient ?? core.account(crypto.getRandomValues(new Uint8Array(32))).address;
const transfer = core.signTransfer({
  secret,
  chainId: status.chain_id,
  protocolVersion: status.protocol_version,
  to: fromHex(to),
  amount: 10n ** BigInt(status.coin.decimals), // 1 WEYA
  fee: status.min_fee,
  nonce,
});
await call('transactions', transfer.json);
console.log(`Sent 1 ${status.coin.symbol} to ${to} in ${transfer.hash}`);
console.log(`It is in block ${(await confirmed(transfer.hash)).height}`);
console.log(`Left: ${(await call(`balance?address=${address}`)).balance} units`);
process.exit(0); // the event streams are still open
