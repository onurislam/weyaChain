import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createPrivateKey, createPublicKey, sign, verify, pbkdf2Sync, createCipheriv, createDecipheriv, randomBytes } from 'node:crypto';
import { hex, fromHex, sha256, headerBytes, meetsTarget, targetBits, txHash, merkleRoot, transferSigningBytes, genesisBody, coinbaseBody, KIND_TRANSFER, KIND_COINBASE, KIND_GENESIS } from '../tx-codec.js';

// Shared reference vectors (generated independently by scripts/gen-tx-vectors.cjs, also checked by Rust tests).
const vectors = JSON.parse(readFileSync(new URL('../../tests/vectors/tx-v2.json', import.meta.url), 'utf8'));
assert.equal(vectors.kinds.transfer, KIND_TRANSFER);
assert.equal(vectors.kinds.coinbase, KIND_COINBASE);
assert.equal(vectors.kinds.genesis, KIND_GENESIS);

const keyFor = (seedByte) => {
  const der = Buffer.from('302e020100300506032b657004220420' + seedByte.toString(16).padStart(2, '0').repeat(32), 'hex');
  const privateKey = createPrivateKey({ key: der, format: 'der', type: 'pkcs8' });
  return { der, privateKey, publicKey: createPublicKey(privateKey).export({ format: 'der', type: 'spki' }).subarray(-32) };
};

for (const entry of vectors.transfers) {
  const tx = entry.tx;
  const signing = transferSigningBytes(tx);
  assert.equal(hex(signing), entry.signing_bytes, `${entry.name}: signing bytes`);
  assert.equal(hex(await txHash(tx)), entry.hash, `${entry.name}: hash`);
  assert.equal(verify(null, signing, createPublicKey(createPrivateKey({ key: keyFor(tx.from === vectors.keys.alice_address ? vectors.keys.alice_seed_byte : vectors.keys.bob_seed_byte).der, format: 'der', type: 'pkcs8' })), fromHex(tx.signature)), true, `${entry.name}: signature`);
  // Wire form from the node uses number arrays; encoding must be identical.
  const wire = { ...tx, from: [...fromHex(tx.from)], pubkey: [...fromHex(tx.pubkey)], to: [...fromHex(tx.to)], signature: tx.signature };
  assert.equal(hex(transferSigningBytes(wire)), entry.signing_bytes, `${entry.name}: wire-form signing bytes`);
  // A different kind byte must not verify (cross-kind replay).
  const tampered = Buffer.from(signing); tampered[19] = KIND_GENESIS;
  assert.equal(verify(null, tampered, createPublicKey(createPrivateKey({ key: keyFor(vectors.keys.alice_seed_byte).der, format: 'der', type: 'pkcs8' })), fromHex(tx.signature)), false);
}
// Ed25519 is deterministic: the browser/Node signer reproduces the vector signature.
{
  const alice = keyFor(vectors.keys.alice_seed_byte);
  const entry = vectors.transfers[0];
  assert.equal(sign(null, transferSigningBytes(entry.tx), alice.privateKey).toString('hex'), entry.tx.signature);
}

for (const entry of vectors.genesis) {
  assert.equal(hex(genesisBody(entry.tx)), entry.body, `${entry.name}: body`);
  assert.equal(hex(await txHash(entry.tx)), entry.hash, `${entry.name}: hash`);
}

for (const entry of vectors.coinbase) {
  assert.equal(hex(coinbaseBody(entry.tx)), entry.body, `${entry.name}: body`);
  assert.equal(hex(await txHash(entry.tx)), entry.hash, `${entry.name}: hash`);
}

// Merkle vectors: leaf hashes come from the transactions themselves.
const byHash = new Map();
for (const entry of [...vectors.transfers, ...vectors.genesis, ...vectors.coinbase]) byHash.set(entry.hash, entry.tx);
for (const entry of vectors.merkle) {
  const txs = entry.hashes.map((h) => byHash.get(h));
  assert.ok(txs.every(Boolean), `${entry.name}: leaf hashes resolve to known transactions`);
  assert.equal(hex(await merkleRoot(txs)), entry.root, `${entry.name}: root`);
}

// Block header vectors (target-based PoW).
for (const entry of vectors.headers) {
  assert.equal(hex(headerBytes(entry.header)), entry.bytes, `${entry.name}: header bytes`);
  assert.equal(hex(await sha256(headerBytes(entry.header))), entry.hash, `${entry.name}: header hash`);
}
assert.equal(meetsTarget(Uint8Array.of(0, 0, 255, ...new Array(29).fill(0)), '0000ff' + 'ff'.repeat(29)), true);
assert.equal(meetsTarget(Uint8Array.of(0, 1, ...new Array(30).fill(0)), '0000ff' + 'ff'.repeat(29)), false);
assert.equal(targetBits('000fff' + 'ff'.repeat(29)), 12);

// An unknown or missing type must be rejected, never skipped.
await assert.rejects(() => txHash({ ...vectors.transfers[0].tx, type: 'token_mint' }));
await assert.rejects(() => txHash({ ...vectors.transfers[0].tx, type: undefined }));

// Encrypted wallet backup round trip.
const { der } = keyFor(0x2a);
const password = 'wallet test passphrase';
const salt = randomBytes(16), iv = randomBytes(12);
const backupKey = pbkdf2Sync(password, salt, 310000, 32, 'sha256');
const cipher = createCipheriv('aes-256-gcm', backupKey, iv);
const encrypted = Buffer.concat([cipher.update(der), cipher.final(), cipher.getAuthTag()]);
const decipher = createDecipheriv('aes-256-gcm', backupKey, iv);
decipher.setAuthTag(encrypted.subarray(-16));
const restored = Buffer.concat([decipher.update(encrypted.subarray(0, -16)), decipher.final()]);
assert.deepEqual(restored, der);

console.log('Typed v2 transaction/Merkle encoding matches shared vectors; Ed25519 signing and encrypted backup round-trip passed');
