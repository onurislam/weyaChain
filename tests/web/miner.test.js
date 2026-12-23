import assert from 'node:assert/strict';
import test from 'node:test';
import { createMiner, createRate } from '../../apps/miner/engine.js';
import { headerBytes, hex, sha256 } from '../../apps/shared/tx-codec.js';

// Hashing is the only work that the miner really waits for here, so nothing is left to happen once
// no hash is under way for some turns of the event loop. A fixed time was too short on a slow machine.
let hashing = 0;
const digest = crypto.subtle.digest.bind(crypto.subtle);
crypto.subtle.digest = async (...args) => { hashing++; try { return await digest(...args); } finally { hashing--; } };
const settle = async () => { for (let quiet = 0; quiet < 5; quiet = hashing ? 0 : quiet + 1) await new Promise((resolve) => setImmediate(resolve)); };
const failure = (status) => Object.assign(new Error(`status ${status}`), { status });

/** A network of one chain, workers that wait for orders and timers that run on command. */
function setup() {
  const world = { height: 0, gets: 0, posted: [], down: false, answer: null, states: [], workers: [], timers: new Map() };
  const tip = () => new Array(32).fill(world.height);
  const api = {
    async get() { world.gets++; if (world.down) throw failure(0); return { header: { index: world.height + 1, prev_hash: tip(), merkle_root: new Array(32).fill(0), state_root: new Array(32).fill(0), timestamp: 1, target: 'ff'.repeat(32), nonce: 0 }, transactions: [{ type: 'genesis', to: new Array(32).fill(1), amount: 50 }] }; },
    async post(path, block) { world.posted.push(block); if (world.answer) throw world.answer(); world.height++; return { accepted: true, tip_hash: 'aa' }; },
  };
  let ids = 0;
  world.miner = createMiner({
    api, onChange: (state) => { world.state = state; world.states.push(state.phase); },
    makeWorker: () => { const worker = { jobs: [], postMessage(job) { this.jobs.push(job); }, terminate() { this.gone = true; } }; world.workers.push(worker); return worker; },
    later: (task) => { world.timers.set(++ids, task); return ids; }, cancel: (id) => world.timers.delete(id),
  });
  world.fire = async () => { const tasks = [...world.timers.values()]; world.timers.clear(); tasks.forEach((task) => task()); await settle(); };
  world.find = async (worker = world.workers[0]) => { worker.onmessage({ data: { type: 'found', id: worker.jobs.at(-1).id, nonce: 7 } }); await settle(); };
  world.hash = (height) => height.toString(16).padStart(2, '0').repeat(32);
  return world;
}

test('it mines block after block until it is stopped', async () => {
  const world = setup();
  world.miner.start('ab', 2);
  await settle();
  assert.equal(world.state.phase, 'mining');
  const starts = world.workers.map((worker) => worker.jobs[0].start);
  assert.ok(Math.abs(starts[0] - starts[1]) > 2 ** 44, 'the threads search in different places');
  assert.ok(starts.every(Number.isSafeInteger));
  for (let block = 1; block <= 3; block++) { await world.find(); assert.equal(world.state.found.length, block); assert.equal(world.state.job.height, block + 1); }
  assert.equal(world.posted[2].header.nonce, 7);
  assert.notDeepEqual(world.posted[0].header.merkle_root, new Array(32).fill(0));
  world.miner.stop();
  assert.equal(world.state.phase, 'stopped');
  assert.ok(world.workers.every((worker) => worker.gone));
  await world.fire();
  await world.find();
  assert.equal(world.posted.length, 3, 'nothing happens after the stop');
});

test('a block of someone else changes the job at once', async () => {
  const world = setup();
  world.miner.start('ab', 1);
  await settle();
  const old = world.workers[0].jobs[0];
  world.height = 5;
  world.miner.onBlock({ hash: world.hash(5) });
  await settle();
  assert.equal(world.state.job.height, 6);
  world.workers[0].onmessage({ data: { type: 'found', id: old.id, nonce: 1 } });
  await settle();
  assert.equal(world.posted.length, 0, 'a late find for the old job is not posted');
  const gets = world.gets;
  world.miner.onBlock({ hash: world.hash(5) });
  await settle();
  assert.equal(world.gets, gets, 'the block that the job builds on is no news');
});

test('a lost race is counted and mining goes on', async () => {
  const world = setup();
  world.miner.start('ab', 1);
  await settle();
  world.answer = () => failure(409);
  await world.find();
  assert.deepEqual([world.state.lost, world.state.found.length, world.state.phase], [1, 0, 'mining']);
  world.answer = null;
  await world.find();
  assert.equal(world.state.found.length, 1);
});

test('two threads that solve the same job post it once', async () => {
  const world = setup();
  world.miner.start('ab', 2);
  await settle();
  const [a, b] = world.workers;
  const id = a.jobs[0].id;
  a.onmessage({ data: { type: 'found', id, nonce: 1 } });
  b.onmessage({ data: { type: 'found', id, nonce: 2 } });
  await settle();
  assert.equal(world.posted.length, 1);
});

test('without the network it waits, keeps a found block and recovers', async () => {
  const world = setup();
  world.down = true;
  world.miner.start('ab', 1);
  await settle();
  assert.equal(world.state.phase, 'waiting');
  world.down = false;
  await world.fire();
  assert.equal(world.state.phase, 'mining');
  world.answer = () => failure(0);
  await world.find();
  assert.equal(world.state.lost, 0);
  world.answer = null;
  await world.fire();
  assert.equal(world.state.found.length, 1, 'the block is posted again');
});

test('threads can be added and taken away while it runs', async () => {
  const world = setup();
  world.miner.start('ab', 1);
  await settle();
  world.miner.setThreads(3);
  assert.equal(world.workers.length, 3);
  assert.equal(world.workers[2].jobs.length, 1, 'a new thread gets the job');
  world.miner.setThreads(1);
  assert.deepEqual(world.workers.map((worker) => Boolean(worker.gone)), [false, true, true]);
});

test('the rate follows the last seconds', () => {
  const rate = createRate(6000);
  assert.equal(rate(0, 0), 0);
  assert.equal(rate(1000, 1000), 1000);
  for (let second = 2; second <= 20; second++) rate(1000 + (second - 1) * 5000, second * 1000);
  assert.equal(rate(1000 + 20 * 5000, 21000), 5000);
});

test('a find for the job before counts while it builds on the same block', async () => {
  const world = setup();
  world.miner.start('ab', 1);
  await settle();
  const [old] = world.workers[0].jobs;
  await world.fire();
  assert.equal(world.workers[0].jobs.length, 2, 'the job was refreshed');
  world.workers[0].onmessage({ data: { type: 'found', id: old.id, nonce: 3 } });
  await settle();
  assert.deepEqual([world.posted.length, world.state.found.length], [1, 1]);
});

test('a won block whose answer got lost is not counted as lost', async () => {
  const world = setup();
  world.miner.start('ab', 1);
  await settle();
  world.answer = () => failure(0);
  await world.find();
  const own = hex(await sha256(headerBytes(world.posted[0].header)));
  // The node took it and tells everyone before the block is posted again.
  world.height = 1;
  world.miner.onBlock({ hash: world.hash(1) });
  await settle();
  world.answer = () => Object.assign(failure(409), { body: { current_tip: own } });
  await world.fire();
  assert.deepEqual([world.state.lost, world.state.found.map((block) => block.hash)], [0, [own]]);
});
