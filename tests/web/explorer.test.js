import assert from 'node:assert/strict';
import test from 'node:test';
import { checkBlocks, classify, merkleRootOf, resolveHash, route } from '../../apps/explorer/chain.js';
import { headerBytes, hex, merkleRoot, meetsTarget, sha256, txHash } from '../../apps/shared/tx-codec.js';

test('a search text is a height, a hash or nothing', () => {
  assert.deepEqual(classify(' 12 '), { kind: 'height', value: 12 });
  assert.deepEqual(classify('#7'), { kind: 'height', value: 7 });
  assert.deepEqual(classify('AB'.repeat(32)), { kind: 'hash', value: 'ab'.repeat(32) });
  for (const text of ['', 'ab', '-1', '1.5', 'zz'.repeat(32), '1'.repeat(20)]) assert.equal(classify(text), null, text);
});

test('a hash leads to the block, the transaction or the address', async () => {
  const api = (known) => ({ get: async (path) => { if (!known.some((part) => path.startsWith(part))) throw Object.assign(new Error(), { status: 404 }); return {}; } });
  const hash = 'ab'.repeat(32);
  assert.equal(await resolveHash(api(['block']), hash), `/block/${hash}`);
  assert.equal(await resolveHash(api(['transaction']), hash), `/tx/${hash}`);
  assert.equal(await resolveHash(api([]), hash), `/address/${hash}`);
  await assert.rejects(resolveHash({ get: async () => { throw Object.assign(new Error('down'), { status: 0 }); } }, hash), /down/);
});

test('pages have addresses', () => {
  assert.deepEqual(route('/'), { page: 'front', id: '' });
  assert.deepEqual(route('/block/12'), { page: 'block', id: '12' });
  assert.deepEqual(route('/tx/ab/'), { page: 'tx', id: 'ab' });
  assert.equal(route('/nonsense/1').page, 'missing');
  assert.equal(route('/block/').page, 'missing');
});

async function chain(length) {
  const rows = [];
  let prev = new Array(32).fill(0);
  for (let index = 0; index < length; index++) {
    const header = { index, prev_hash: prev, merkle_root: new Array(32).fill(1), state_root: new Array(32).fill(2), timestamp: 1766361600 + index, target: '0f' + 'ff'.repeat(31), nonce: 0 };
    let digest = await sha256(headerBytes(header));
    while (!meetsTarget(digest, header.target)) { header.nonce++; digest = await sha256(headerBytes(header)); }
    rows.unshift({ header, hash: hex(digest) });
    prev = [...digest];
  }
  return rows;
}

test('a forged list of blocks is noticed', async () => {
  const good = await chain(5);
  assert.equal(await checkBlocks(good), null);
  const change = async (edit) => { const rows = structuredClone(good); await edit(rows); return checkBlocks(rows); };
  assert.match(await change((rows) => { rows[1].header.timestamp++; }), /hash of block 3/);
  assert.match(await change((rows) => { rows.splice(2, 1); }), /does not follow/);
  assert.match(await change(async (rows) => { rows[0].header.target = '00'.repeat(32); rows[0].hash = hex(await sha256(headerBytes(rows[0].header))); }), /work it claims/);
  assert.match(await change(async (rows) => { rows[0].header.prev_hash = new Array(32).fill(9); for (;; rows[0].header.nonce++) { const digest = await sha256(headerBytes(rows[0].header)); if (meetsTarget(digest, rows[0].header.target)) { rows[0].hash = hex(digest); break; } } }), /does not follow/);
});

test('the Merkle root from hashes is the one from transactions', async () => {
  for (const count of [0, 1, 2, 3, 7]) {
    const transactions = Array.from({ length: count }, (_, index) => ({ type: 'genesis', to: new Array(32).fill(index), amount: index }));
    const hashes = await Promise.all(transactions.map(async (tx) => hex(await txHash(tx))));
    assert.equal(hex(await merkleRootOf(hashes)), hex(await merkleRoot(transactions)), `${count} transactions`);
  }
});
