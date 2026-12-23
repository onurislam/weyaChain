import assert from 'node:assert/strict';
import test from 'node:test';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { fromWords, toWords } from '../../apps/wallet/mnemonic.js';
import { WORDS } from '../../apps/wallet/words.js';
import { createHistory } from '../../apps/wallet/history.js';
import { createSender } from '../../apps/wallet/sender.js';
import { qrCode } from '../../apps/wallet/qr.js';
import { createVault, secretFromFile } from '../../apps/wallet/vault.js';
import { sealBackup } from '../../apps/wallet/wallet-backup.js';
import { loadCore } from '../../apps/wallet/weya-core.js';
import { hex, fromHex } from '../../apps/shared/tx-codec.js';

const { vectors } = JSON.parse(readFileSync(new URL('../vectors/bip39-256.json', import.meta.url), 'utf8'));
const core = await loadCore();
const addressOf = (secret) => core.account(secret).address;
const memory = () => { const items = new Map(); return { items, getItem: (key) => items.get(key) ?? null, setItem: (key, value) => { items.set(key, String(value)); }, removeItem: (key) => { items.delete(key); } }; };

test('the word list is the published one', () => {
  assert.equal(createHash('sha256').update(`${WORDS.join('\n')}\n`).digest('hex'), '2f5eed53a4727b4bf8880d8f3f199efc90e58503646d9ff8eff3a2ed3b24dbda');
});

test('words follow BIP-39', async () => {
  assert.ok(vectors.length >= 8);
  for (const { entropy, words } of vectors) {
    assert.equal((await toWords(fromHex(entropy))).join(' '), words);
    assert.equal(hex(await fromWords(words)), entropy);
  }
});

test('words are read as people write them, and mistakes are named', async () => {
  const { entropy, words } = vectors.at(-1);
  const list = words.split(' ');
  assert.equal(hex(await fromWords(list.map((word, i) => `${i + 1}. ${word.toUpperCase()}`).join('\n'))), entropy);
  await assert.rejects(fromWords(list.slice(1).join(' ')), /There are 23/);
  await assert.rejects(fromWords(['tests', ...list.slice(1)].join(' ')), /Word 1, "tests"/);
  await assert.rejects(fromWords([list[1], list[0], ...list.slice(2)].join(' ')), /do not belong together/);
  await assert.rejects(fromWords(''), /There are 0/);
});

test('the QR code is one that an independent decoder read', () => {
  // Checked with jsQR, together with 38 random addresses, when this was written.
  const text = qrCode('0123456789abcdef'.repeat(4)).map((row) => row.map(Number).join('')).join('\n');
  assert.equal(text.split('\n').length, 37);
  assert.equal(createHash('sha256').update(text).digest('hex'), 'f18210a1ad159425f0e1ed128223084b73af8b92837a5c204c9ee2b39c03b9ec');
  assert.throws(() => qrCode('x'.repeat(85)), /too long/);
});

test('a wallet is stored encrypted, locks and opens only with its password', async () => {
  const storage = memory();
  const vault = createVault(storage, addressOf);
  assert.equal(vault.address, null);
  const secret = crypto.getRandomValues(new Uint8Array(32));
  await assert.rejects(vault.create(secret, 'short'), /at least 10/);
  await vault.create(secret, 'a long password');
  assert.equal(vault.address, addressOf(secret));
  assert.ok(![...storage.items.values()].join().includes(hex(secret)));
  assert.equal(vault.use((lent) => hex(lent)), hex(secret));
  let kept;
  vault.use((lent) => { kept = lent; });
  vault.lock();
  assert.deepEqual(kept, new Uint8Array(32), 'locking wipes the secret');
  assert.notDeepEqual(secret, new Uint8Array(32), 'but not the bytes of whoever made it');
  assert.throws(() => vault.use(() => {}), /locked/);
  // as in a new tab
  const again = createVault(storage, addressOf);
  await assert.rejects(again.unlock('a wrong password'), /not the password/);
  assert.equal(again.unlocked, false);
  await again.unlock('a long password');
  assert.equal(again.use((lent) => hex(lent)), hex(secret));
  await assert.rejects(again.create(new Uint8Array(32), 'a long password'), /already is a wallet/);
  again.remove();
  assert.equal(again.address, null);
  await assert.rejects(again.unlock('a long password'), /no wallet/);
});

test('a wallet that cannot be stored is an error, not a loss', async () => {
  const secret = crypto.getRandomValues(new Uint8Array(32));
  const full = { ...memory(), setItem() { throw new Error('quota'); } };
  await assert.rejects(createVault(full, addressOf).create(secret, 'a long password'), /does not let the page store/);
  const forgetful = { ...memory(), setItem() {} };
  await assert.rejects(createVault(forgetful, addressOf).create(secret, 'a long password'), /did not keep/);
});

test('backup files of the earlier wallet open', async () => {
  const secret = crypto.getRandomValues(new Uint8Array(32));
  const file = JSON.stringify(await sealBackup(secret, addressOf(secret), 'earlier password'));
  assert.deepEqual(await secretFromFile(file, 'earlier password', addressOf), secret);
  await assert.rejects(secretFromFile(file, 'other password', addressOf), /Wrong password/);
  await assert.rejects(secretFromFile('no json', 'x', addressOf), /not a WeyaChain wallet backup/);
  const swapped = JSON.stringify({ ...JSON.parse(file), address: 'ab'.repeat(32) });
  await assert.rejects(secretFromFile(swapped, 'earlier password', addressOf), /does not belong/);
});

const failure = (status) => Object.assign(new Error(`status ${status}`), { status });
const transfer = { from: 'aa', to: 'bb', amount: 5n, fee: 1n };

/** A network whose answers can be cut off, and a signer that counts. */
function payments() {
  const world = { posted: [], arrived: new Set(), signed: 0, post: null, get: null };
  world.sender = createSender({
    async post(path, json) { world.posted.push(json); await world.post?.(json); world.arrived.add(json); },
    async get(path) { world.get?.(); if (!world.arrived.has(path.split('=')[1])) throw failure(404); return {}; },
  });
  world.sign = async () => { const hash = `tx${++world.signed}`; return { hash, json: hash }; };
  return world;
}

test('a transfer whose answer got lost is never signed twice', async () => {
  const world = payments();
  world.post = (json) => { world.arrived.add(json); throw failure(0); };
  world.get = () => { throw failure(0); };
  await assert.rejects(world.sender.send(transfer, world.sign), /cannot be paid twice/);
  world.get = null;
  world.post = () => { throw failure(409); };
  assert.equal((await world.sender.send(transfer, world.sign)).hash, 'tx1');
  assert.deepEqual([world.posted, world.signed], [['tx1', 'tx1'], 1]);
  world.post = null;
  assert.equal((await world.sender.send(transfer, world.sign)).hash, 'tx2', 'a settled one can be repeated on purpose');
});

test('a refused transfer is signed anew, one that the wallet lists is over', async () => {
  const world = payments();
  world.post = () => { throw failure(400); };
  await assert.rejects(world.sender.send(transfer, world.sign), /status 400/);
  world.post = () => { throw failure(502); };
  await assert.rejects(world.sender.send(transfer, world.sign), /cannot be paid twice/);
  assert.equal(world.signed, 2);
  world.sender.seen(['tx2']);
  world.post = null;
  assert.equal((await world.sender.send(transfer, world.sign)).hash, 'tx3');
});

test('older transactions stay below the newest page', () => {
  const page = (from, to, next) => ({ history: Array.from({ length: from - to + 1 }, (_, i) => ({ hash: `h${from - i}`, height: from - i })), next });
  const heights = () => history.rows.map((row) => row.height);
  const history = createHistory();
  history.refresh(page(9, 7, 'c7'));
  history.older('c7', page(6, 4, 'c4'));
  history.refresh(page(9, 7, 'c7'));
  assert.deepEqual([heights(), history.next], [[9, 8, 7, 6, 5, 4], 'c4']);
  history.refresh(page(10, 8, 'c8'));
  assert.deepEqual([heights(), history.next], [[10, 9, 8, 7, 6, 5, 4], 'c4'], 'new ones appear above');
  history.older('c7', page(6, 4, 'c4'));
  assert.equal(history.rows.length, 7, 'an answer to an old question is ignored');
  history.refresh(page(20, 18, 'c18'));
  assert.deepEqual([heights(), history.next], [[20, 19, 18], 'c18'], 'no gap is hidden');
  history.refresh({ history: null, next: null });
  assert.deepEqual([heights(), history.next], [[], null]);
});
