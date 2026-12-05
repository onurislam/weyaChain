import assert from 'node:assert/strict';
import { createHash, createPrivateKey, createPublicKey, sign } from 'node:crypto';

const api = process.env.BLOCKCHAIN_API || 'http://127.0.0.1:8080/api/';
const sha = (data) => createHash('sha256').update(data).digest();
const le = (value, bytes) => { const out = Buffer.alloc(bytes); let n = BigInt(value); for (let i = 0; i < bytes; i++) { out[i] = Number(n & 255n); n >>= 8n; } return out; };
const base = Buffer.from('302e020100300506032b657004220420', 'hex');
const seed = Buffer.alloc(32, 42);
const privateKey = createPrivateKey({ key: Buffer.concat([base, seed]), format: 'der', type: 'pkcs8' });
const publicKey = createPublicKey(privateKey).export({ format: 'der', type: 'spki' }).subarray(-32);
const from = sha(publicKey);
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
  const tx = { type: 'transfer', chain_id: status.chain_id, protocol_version: status.protocol_version, from: [...from], pubkey: [...publicKey], to: [...recipient], amount, fee: status.min_fee, nonce: account.nonce + i, signature: '' };
  const chain = Buffer.from(tx.chain_id);
  const message = Buffer.concat([Buffer.from('BLOCKCHAIN-CORE-TX\0'), Buffer.from([0x01]), le(chain.length, 8), chain, le(tx.protocol_version, 4), from, publicKey, recipient, le(tx.amount, 8), le(tx.fee, 8), le(tx.nonce, 8)]);
  tx.signature = sign(null, message, privateKey).toString('hex');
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
