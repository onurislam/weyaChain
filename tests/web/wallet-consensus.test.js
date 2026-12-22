import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createPublicKey, verify } from 'node:crypto';
import { hex, fromHex, sha256, headerBytes, meetsTarget, targetBits, txHash, merkleRoot, transferSigningBytes, genesisBody, coinbaseBody, KIND_TRANSFER, KIND_COINBASE, KIND_GENESIS } from '../../apps/shared/tx-codec.js';

// Shared reference vectors (generated independently by scripts/gen-tx-vectors.cjs, also checked by Rust tests).
const vectors = JSON.parse(readFileSync(new URL('../vectors/tx-v5.json', import.meta.url), 'utf8'));
assert.equal(vectors.kinds.transfer, KIND_TRANSFER);
assert.equal(vectors.kinds.coinbase, KIND_COINBASE);
assert.equal(vectors.kinds.genesis, KIND_GENESIS);

const ed25519Key = (raw) => createPublicKey({ key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), fromHex(raw)]), format: 'der', type: 'spki' });

for (const entry of vectors.transfers) {
  const tx = entry.tx;
  const signing = transferSigningBytes(tx);
  assert.equal(hex(signing), entry.signing_bytes, `${entry.name}: signing bytes`);
  assert.equal(hex(await txHash(tx)), entry.hash, `${entry.name}: hash`);
  assert.equal(verify(null, signing, ed25519Key(tx.pubkey), fromHex(tx.signature)), true, `${entry.name}: signature`);
  // The node writes addresses as number arrays; encoding must be identical.
  const wire = { ...tx, from: [...fromHex(tx.from)], to: [...fromHex(tx.to)] };
  assert.equal(hex(transferSigningBytes(wire)), entry.signing_bytes, `${entry.name}: wire-form signing bytes`);
  // A different kind byte must not verify (cross-kind replay).
  const tampered = Buffer.from(signing); tampered[19] = KIND_GENESIS;
  assert.equal(verify(null, tampered, ed25519Key(tx.pubkey), fromHex(tx.signature)), false);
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

console.log('Transaction, Merkle and header encoding matches the shared vectors');
