import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { loadCore } from '../../apps/wallet/weya-core.js';
import { fromHex, hex, txHash } from '../../apps/shared/tx-codec.js';

const vectors = JSON.parse(readFileSync(new URL('../vectors/tx-v5.json', import.meta.url), 'utf8'));
const core = await loadCore();
const secrets = { [vectors.keys.alice_address]: new Uint8Array(32).fill(vectors.keys.alice_seed_byte), [vectors.keys.bob_address]: new Uint8Array(32).fill(vectors.keys.bob_seed_byte) };

for (const { name, tx, hash } of vectors.transfers) {
  const secret = secrets[tx.from];
  const account = core.account(secret);
  assert.equal(account.address, tx.from, `${name}: address`);
  assert.equal(hex(account.publicKey), tx.pubkey, `${name}: Ed25519 key`);
  assert.equal(hex(account.mldsaPublicKey), tx.mldsa_pubkey, `${name}: ML-DSA key`);
  const signed = core.signTransfer({ secret, chainId: tx.chain_id, protocolVersion: tx.protocol_version, to: fromHex(tx.to), amount: BigInt(tx.amount), fee: BigInt(tx.fee), nonce: BigInt(tx.nonce) });
  assert.equal(signed.hash, hash, `${name}: hash`);
  const json = JSON.parse(signed.json);
  assert.equal(json.signature, tx.signature, `${name}: Ed25519 signature`);
  assert.equal(json.mldsa_signature, tx.mldsa_signature, `${name}: ML-DSA signature`);
  // JSON.parse would round it, the text must not.
  assert.ok(signed.json.includes(`"amount":${tx.amount},`), `${name}: exact amount`);
}
const small = vectors.transfers[0];
const request = { secret: secrets[small.tx.from], chainId: 'c', protocolVersion: 5, to: fromHex(small.tx.to), amount: 1, fee: 0, nonce: 0 };
assert.equal(hex(await txHash(JSON.parse(core.signTransfer(request).json))), core.signTransfer(request).hash, 'node JSON form hashes the same');

assert.throws(() => core.account(new Uint8Array(31)), /32 bytes/);
assert.throws(() => core.signTransfer({ ...request, to: new Uint8Array(20) }), /32 bytes/);
assert.throws(() => core.signTransfer({ ...request, amount: 1n << 64n }), /out of range/);
assert.throws(() => core.signTransfer({ ...request, amount: -1 }), /out of range/);
console.log('Wallet module reproduces the vector keys, addresses, signatures and hashes');
