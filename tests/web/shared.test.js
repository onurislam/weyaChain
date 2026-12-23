import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync, readdirSync } from 'node:fs';
import { parse, stringify } from '../../apps/shared/json.js';
import { formatAge, formatAmount, formatDuration, formatRate, parseAmount, shortHash } from '../../apps/shared/format.js';
import { headerBytes, meetsTarget, sha256 } from '../../apps/shared/tx-codec.js';
import { atMostEvery, createLive } from '../../apps/shared/shell.js';
import { loadSearch } from '../../apps/miner/search.js';

test('numbers above 2^53 survive the way in and out', () => {
  const text = '{"a":18446744073709551615,"b":[9007199254740993,1,9007199254740991],"c":"1234567890123456789","d":1.5}';
  const value = parse(text);
  assert.deepEqual(value, { a: 18446744073709551615n, b: [9007199254740993n, 1, 9007199254740991], c: '1234567890123456789', d: 1.5 });
  assert.equal(stringify(value), text);
  assert.equal(stringify(parse('[1,2]')), '[1,2]');
});

test('amounts are shown and read exactly', () => {
  assert.equal(formatAmount(1234500000n, 6), '1,234.5');
  assert.equal(formatAmount(1, 6), '0.000001');
  assert.equal(formatAmount(50000000, 6), '50');
  assert.equal(formatAmount(42, 0), '42');
  assert.equal(formatAmount(18446744073709551615n, 6), '18,446,744,073,709.551615');
  for (const [text, units] of [['1', 1000000n], ['0.000001', 1n], ['.5', 500000n], [' 12.50 ', 12500000n], ['3.', 3000000n], ['18446744073709.551615', 18446744073709551615n]]) assert.equal(parseAmount(text, 6), units);
  for (const bad of ['', '1,5', '1.0000001', '-1', '1e3', '.', '18446744073709.551616', 'abc']) assert.throws(() => parseAmount(bad, 6), Error, bad);
});

test('durations, rates and hashes are short', () => {
  assert.equal(formatDuration(59), '59 s');
  assert.equal(formatDuration(3600), '1 h');
  assert.equal(formatDuration(7500), '2 h 5 min');
  assert.equal(formatDuration(90000), '1 d 1 h');
  assert.equal(formatAge(100, 142), '42 s ago');
  assert.equal(formatAge(100, 101), 'just now');
  assert.deepEqual(formatRate(4434473), { value: '4.43', unit: 'MH/s' });
  assert.equal(shortHash('ab'.repeat(32)), 'abababab…abababab');
});

test('the search module finds the first nonce that solves a header', async () => {
  const header = { index: 7, prev_hash: 'aa'.repeat(32), merkle_root: 'bb'.repeat(32), state_root: 'cc'.repeat(32), timestamp: 1766361600, target: '003f' + 'ff'.repeat(30), nonce: 0 };
  const solves = async (nonce) => meetsTarget(await sha256(headerBytes({ ...header, nonce })), header.target);
  const search = await loadSearch();
  assert.equal(search.run(0, 1000), null, 'nothing is found before a header is given');
  search.prepare(header);
  const start = 2 ** 40;
  const found = search.run(start, 1_000_000);
  for (let nonce = BigInt(start); nonce <= found; nonce++) assert.equal(await solves(nonce), nonce === found);
  assert.equal(search.run(start, Number(found - BigInt(start))), null);
});

test('quick calls are gathered, and the last one counts', async () => {
  let runs = 0;
  const call = atMostEvery(40, () => { runs++; });
  for (let i = 0; i < 5; i++) call();
  assert.equal(runs, 1);
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.equal(runs, 2);
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.equal(runs, 2);
});

test('only the wallet has code that touches a secret', () => {
  const root = new URL('../../apps/', import.meta.url);
  for (const app of ['explorer', 'miner', 'nodes', 'shared']) {
    for (const file of readdirSync(new URL(`${app}/`, root), { recursive: true })) {
      const name = String(file).replaceAll('\\', '/');
      if (/\.(woff2|txt|svg|css)$/.test(name) || !name.includes('.')) continue;
      const text = readFileSync(new URL(`${app}/${name}`, root), 'latin1');
      for (const word of ['weya_account', 'weya_sign_transfer', 'signTransfer', 'weya-core', 'wallet-backup', 'mnemonic', 'privateKey']) assert.ok(!text.includes(word), `apps/${app}/${name} contains ${word}`);
    }
  }
});

test('a tab has one event stream, and none while it is hidden', () => {
  const setup = (whileHidden) => {
    const page = Object.assign(new EventTarget(), { hidden: false });
    const open = [];
    const heard = [];
    const api = { events: (onEvent, onState, tx) => { const stream = { onEvent, tx }; open.push(stream); return () => open.splice(open.indexOf(stream), 1); } };
    const live = createLive(api, { onEvent: (event) => heard.push(event.type), onState() {}, whileHidden, page });
    return { open, heard, live, turn(hidden) { page.hidden = hidden; page.dispatchEvent(new Event('visibilitychange')); } };
  };
  const { open, heard, live, turn } = setup(false);
  const seen = [];
  const stop = live.watch('ab', (event) => seen.push(event.type));
  assert.deepEqual(open.map((stream) => stream.tx), ['ab'], 'the watch replaces the stream');
  open[0].onEvent({ type: 'block' });
  open[0].onEvent({ type: 'transaction' });
  assert.deepEqual([heard, seen], [['block'], ['transaction']]);
  turn(true);
  assert.equal(open.length, 0);
  turn(false);
  assert.deepEqual(open.map((stream) => stream.tx), ['ab']);
  stop();
  open[0].onEvent({ type: 'transaction' });
  assert.equal(seen.length, 1);
  const miner = setup(true);
  miner.turn(true);
  assert.equal(miner.open.length, 1, 'mining goes on in a hidden tab');
});
