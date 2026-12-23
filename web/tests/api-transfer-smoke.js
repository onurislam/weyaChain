import assert from 'node:assert/strict';
import { FAUCET_SECRET, keypair, signedTx } from '../../scripts/client.mjs';

const api = process.env.BLOCKCHAIN_API || 'http://127.0.0.1:8080/api/';
const faucet = keypair(FAUCET_SECRET);
const from = faucet.address;
const status = await (await fetch(new URL('status', api))).json();
const account = await (await fetch(new URL(`nonce?address=${from.toString('hex')}`, api))).json();
const transfers = [
  { recipient: Buffer.alloc(32, 0x66), amount: 17 },
  { recipient: Buffer.alloc(32, 0x77), amount: 29 },
  { recipient: Buffer.alloc(32, 0x55), amount: 41 },
];
for (let i = 0; i < transfers.length; i++) {
  const { recipient, amount } = transfers[i];
  const before = await (await fetch(new URL(`balance?address=${recipient.toString('hex')}`, api))).json();
  const tx = signedTx(faucet, { address: recipient }, amount, account.nonce + i, status);
  const accepted = await fetch(new URL('transactions', api), { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(tx) });
  assert.equal(accepted.status, 202, await accepted.text());
  transfers[i].before = before.balance;
}
const senderBefore = (await (await fetch(new URL(`balance?address=${from.toString('hex')}`, api))).json()).balance;
const noMiner = await fetch(new URL('mine', api), { method: 'POST', headers: { 'content-type': 'application/json' }, body: '' });
assert.equal(noMiner.status, 400, 'mining without a coinbase address must be refused');
const mined = await fetch(new URL(`mine?address=${from.toString('hex')}`, api), { method: 'POST', headers: { 'content-type': 'application/json' }, body: '' });
assert.equal(mined.status, 200, await mined.text());
for (const { recipient, amount, before } of transfers) {
  const balance = await (await fetch(new URL(`balance?address=${recipient.toString('hex')}`, api))).json();
  assert.equal(balance.balance, before + amount);
}
const senderAfter = (await (await fetch(new URL(`balance?address=${from.toString('hex')}`, api))).json()).balance;
const spent = transfers.reduce((sum, t) => sum + t.amount, 0);
const fees = transfers.length * status.min_fee;
assert.equal(senderAfter, senderBefore - spent - fees, 'reward and fees stay immature for coinbase_maturity blocks');
const immature = (await (await fetch(new URL(`balance?address=${from.toString('hex')}`, api))).json()).immature;
assert.equal(immature, status.block_reward + fees, 'miner (sender) has exactly one block reward plus the block fees pending');
console.log('Three sequential signed transfers accepted, mined in one block and reflected in recipient balances');
