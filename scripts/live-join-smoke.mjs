// Joins a small testnet on this machine with the finished program, as a newcomer would.
//   node scripts/live-join-smoke.mjs target/release/weyachain-node
// Uses empty home folders in the temporary directory. The ports 18081 and 19090 must be free.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { connect } from 'node:net';
import { networkInterfaces, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const program = resolve(process.argv[2] ?? 'target/release/weyachain-node');
const root = mkdtempSync(join(tmpdir(), 'weya-join-'));
const BLOCKS = 5;
const SEED = '127.0.0.1:29101';
const running = new Set();

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const ok = (message) => console.log(`ok   ${message}`);
/** Only what a program needs to start, and a home folder without a chain. */
const environment = (home, extra) => ({ SystemRoot: process.env.SystemRoot, PATH: process.env.PATH, HOME: join(root, home), LOCALAPPDATA: join(root, home), ...extra });
const folder = (home) => join(root, home, { win32: 'WeyaChain', darwin: 'Library/Application Support/WeyaChain' }[process.platform] ?? '.local/share/weyachain', 'testnet');

function start(home, args = [], extra = {}) {
  const child = spawn(program, args, { env: environment(home, extra), stdio: ['ignore', 'pipe', 'pipe'] });
  const node = { output: '', code: undefined };
  for (const stream of [child.stdout, child.stderr]) stream.setEncoding('utf8').on('data', (text) => { node.output += text; });
  node.ended = new Promise((done) => child.on('close', (code) => { node.code = code; running.delete(node); done(); }));
  node.stop = async () => { child.kill('SIGKILL'); await node.ended; };
  node.says = async (text, seconds = 30) => {
    for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(100)) {
      if (node.output.includes(text)) return;
      if (node.code !== undefined) break;
    }
    throw new Error(`"${text}" did not appear. ${home} said:\n${node.output}`);
  };
  running.add(node);
  return node;
}
const status = async (port) => (await fetch(`http://127.0.0.1:${port}/status`)).json();
const isOpen = (host, port) => new Promise((done) => {
  const socket = connect({ host, port, timeout: 2_000 });
  for (const [event, open] of [['connect', true], ['error', false], ['timeout', false]]) socket.once(event, () => { socket.destroy(); done(open); });
});

async function withoutSettings() {
  const node = start('alone');
  await node.says('Connecting...');
  assert.match(node.output, /^WeyaChain \d+\.\d+\.\d+, testnet\r?\n/);
  assert.ok(node.output.includes(`Data: ${folder('alone')}`), node.output);
  assert.equal((await status(18081)).chain_id, 'weya-testnet-1');
  ok('without settings it starts on the testnet, with its data in the folder of the user');
  const outside = Object.values(networkInterfaces()).flat().find((item) => item.family === 'IPv4' && !item.internal)?.address;
  for (const port of [18081, 19090]) {
    assert.ok(await isOpen('127.0.0.1', port));
    if (outside) assert.equal(await isOpen(outside, port), false, `port ${port} is open to others`);
  }
  ok(outside ? 'other computers reach neither the API nor the peer port' : 'NOT CHECKED: this machine has no other address');
  const second = start('alone');
  await second.ended;
  assert.equal(second.code, 1);
  assert.match(second.output, /^Error: another node is already running on this data: /m);
  ok('a second node on the same data is refused');
  await node.says('No other node is known', 40);
  ok('it says that it knows no address');
}

async function newcomers() {
  const chain = join(root, 'seed', 'chain.json');
  for (let block = 0; block < BLOCKS; block++) {
    if (!block) execFileSync(program, ['init', '--data', chain], { env: environment('seed') });
    execFileSync(program, ['mine', '--to', 'ab'.repeat(32), '--data', chain], { env: environment('seed') });
  }
  const seed = start('seed', ['--data', chain, '--public', SEED, '--p2p-bind', SEED, '--bind', '127.0.0.1:29201']);
  await seed.says('Connecting...');
  const ports = (number) => ['--p2p-bind', `127.0.0.1:2910${number}`, '--bind', `127.0.0.1:2920${number}`];
  const line = `Up to date at block ${BLOCKS}`;
  const first = start('first', ['--seeds', SEED, ...ports(2)]);
  const named = start('named', ports(3), { DNS_SEEDS: SEED.replace('127.0.0.1', 'localhost') });
  await Promise.all([first.says(line), named.says(line)]);
  const { tip_hash: tip } = await status(29201);
  for (const port of [29202, 29203]) assert.equal((await status(port)).tip_hash, tip);
  ok('newcomers with --seeds and with a DNS name download the chain and say so');
  const key = () => readFileSync(join(folder('first'), 'chain.json.nodekey'), 'utf8');
  const before = key();
  await first.stop();
  const again = start('first', ['--seeds', SEED, ...ports(2)]);
  await again.says(line);
  assert.equal(key(), before);
  ok('after a restart, the chain and the identity are still there');
}

try {
  const results = await Promise.allSettled([withoutSettings(), newcomers()]);
  const failed = results.filter((result) => result.status === 'rejected');
  for (const { reason } of failed) console.error(reason);
  if (failed.length) process.exitCode = 1; else console.log('PASS: join');
} finally {
  await Promise.all([...running].map((node) => node.stop()));
  rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}
