import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { hex } from '../../apps/shared/tx-codec.js';
import { verifyStateProof, leafHash, nodeHash, decodeValue, verifyAccountResponse } from '../../apps/shared/state-proof.js';

// Reference vectors generated independently by scripts/gen-state-vectors.cjs; src/state.rs checks the same file.
const vectors = JSON.parse(readFileSync(new URL('../vectors/state-v1.json', import.meta.url), 'utf8'));

let proofs = 0;
for (const c of vectors.cases) {
  for (const entry of c.proofs) {
    const result = await verifyStateProof(c.root, entry.key, { siblings: entry.siblings, leaf: entry.leaf });
    if (entry.kind === 'inclusion') {
      assert.equal(result.exists, true, `${c.name}: inclusion`);
      const expected = decodeValue(Uint8Array.from(Buffer.from(entry.value, 'hex')));
      assert.equal(result.balance, expected.balance, `${c.name}: balance`);
      assert.equal(result.nonce, expected.nonce, `${c.name}: nonce`);
    } else {
      assert.equal(result.exists, false, `${c.name}: ${entry.kind}`);
    }
    proofs++;
  }
}
for (const bad of vectors.invalid_proofs) {
  const c = vectors.cases.find((x) => x.name === bad.case);
  await assert.rejects(() => verifyStateProof(c.root, bad.key, { siblings: bad.siblings, leaf: bad.leaf }), `${bad.name} must be rejected`);
}

// Hash building blocks use the documented domains.
assert.equal(Buffer.from(vectors.domains.leaf, 'hex').toString('latin1'), 'WEYACHAIN-STATE-LEAF\x00\x01');
assert.equal(hex(await nodeHash(new Uint8Array(32), new Uint8Array(32))).length, 64);
assert.equal(hex(await leafHash(new Uint8Array(32), new Uint8Array(16))).length, 64);

// An answer for the wrong address is refused before anything else is looked at.
await assert.rejects(() => verifyAccountResponse({ address: 'aa'.repeat(32) }, 'bb'.repeat(32)), /another address/);

console.log(`state proof vectors passed: ${proofs} valid proofs, ${vectors.invalid_proofs.length} rejected forgeries`);
