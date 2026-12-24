// Runs a node, a gateway and the faucet of the finished program and asks for test coins.
//   node scripts/live-faucet-smoke.mjs target/release/weyachain-node
// Uses a new devnet chain in the temporary directory and local ports from 29301.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { hex, keypair, signedTx } from './client.mjs';

const program = resolve(process.argv[2] ?? 'target/release/weyachain-node');
const root = mkdtempSync(join(tmpdir(), 'weya-faucet-'));
const NODE = '127.0.0.1:29301';
const GATEWAY = '127.0.0.1:29302';
const FAUCET = '127.0.0.1:29303';
const WEYA = 1_000_000;
/** Clients as the proxy in front of the gateway would report them. */
const HOME = '203.0.113.77';
const OFFICE = '203.0.113.78';
const running = new Set();
let output = '';

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const ok = (message) => console.log(`ok   ${message}`);
const environment = { SystemRoot: process.env.SystemRoot, PATH: process.env.PATH, HOME: root, LOCALAPPDATA: root, NETWORK: 'devnet', GENESIS_CONFIG: resolve('genesis.json') };

function start(args, extra = {}) {
  const child = spawn(program, args, { env: { ...environment, ...extra }, stdio: ['ignore', 'pipe', 'pipe'] });
  const run = { output: '', code: undefined };
  for (const stream of [child.stdout, child.stderr]) stream.setEncoding('utf8').on('data', (text) => { run.output += text; output += text; });
  run.ended = new Promise((done) => child.on('close', (code) => { run.code = code; running.delete(run); done(); }));
  run.stop = async () => { child.kill('SIGKILL'); await run.ended; };
  running.add(run);
  return run;
}
async function until(what, check, seconds = 30) {
  let last;
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(100)) {
    try { last = await check(); if (last) return last; } catch (error) { last = error; }
  }
  throw new Error(`${what} did not happen; last: ${last}\n${output}`);
}
async function call(path, { from = HOME, body } = {}) {
  const headers = { 'X-Forwarded-For': from, ...(body && { 'Content-Type': 'application/json' }) };
  const response = await fetch(`http://${GATEWAY}/v1/${path}`, { headers, method: body ? 'POST' : 'GET', body: body && JSON.stringify(body) });
  return { status: response.status, body: await response.json() };
}
const ask = (address, from) => call('faucet', { from, body: { address: hex(address) } });
const balance = async (address) => (await call(`balance?address=${hex(address)}`)).body.balance;
const someone = () => keypair(crypto.getRandomValues(Buffer.alloc(32)));
/** Somebody else finds a block. */
const mine = () => execFileSync(program, ['miner', '--rpc', NODE, '--address', 'cd'.repeat(32), '--count', '1'], { env: environment, timeout: 60_000 });
const startFaucet = () => start(['faucet', '--listen', FAUCET, '--rpc', NODE, '--data', join(root, 'faucet'), '--per-day', '7']);

try {
  start(['node', '--data', join(root, 'chain.json'), '--bind', NODE, '--p2p-bind', '127.0.0.1:29304']);
  start(['gateway', '--listen', GATEWAY, '--upstream', NODE, '--faucet', FAUCET, '--trust-proxy']);
  await until('the start of the node', async () => (await call('status')).status === 200);
  assert.equal((await call('faucet')).status, 502);
  let faucet = startFaucet();
  const { amount } = await until('a full faucet', async () => { const { body } = await call('faucet'); return body.ready && body; }, 60);
  assert.equal(amount, 10 * WEYA);
  ok('on a new network the faucet mines until it can pay');

  await until('the end of mining', () => { if (faucet.output.includes('Not mining')) return true; mine(); return false; }, 60);
  const { height } = (await call('status')).body;
  await sleep(4_000);
  assert.equal((await call('status')).body.height, height);
  ok('it stops when somebody else mines');

  const [ada, ben] = [someone(), someone()];
  const first = await ask(ada.address, HOME);
  assert.equal(first.status, 200, JSON.stringify(first.body));
  mine();
  assert.equal(await balance(ada.address), amount);
  const { body: status } = await call('status');
  const sent = await call('transactions', { body: signedTx(ada, ben, WEYA, 0, status) });
  assert.equal(sent.status, 202, JSON.stringify(sent.body));
  mine();
  assert.equal(await balance(ben.address), WEYA);
  ok('the coins arrive with the next block and can be sent on');

  const example = spawn(process.execPath, ['examples/transfer.mjs', `http://${GATEWAY}/v1/`, hex(ben.address)], { stdio: ['ignore', 'pipe', 'inherit'] });
  let said = '';
  example.stdout.setEncoding('utf8').on('data', (text) => { said += text; });
  const ended = new Promise((done) => example.on('close', done));
  for (const [sign, block] of [['The faucet sends', 'They arrived'], ['Sent 1 WEYA', 'It is in block']]) {
    await until(sign, () => said.includes(sign));
    mine();
    await until(block, () => said.includes(block));
  }
  assert.equal(await ended, 0, said);
  assert.match(said, /Left: 8999000 units/);
  assert.equal(await balance(ben.address), 2 * WEYA);
  ok('the example of the API guide works');

  const again = await ask(ada.address, OFFICE);
  assert.equal(again.status, 409);
  assert.ok(again.body.retry_after > 86_000, JSON.stringify(again.body));
  assert.equal((await ask(someone().address, HOME)).status, 200);
  assert.equal((await ask(someone().address, HOME)).status, 200);
  assert.equal((await ask(someone().address, HOME)).status, 409);
  assert.equal((await ask(someone().address, OFFICE)).status, 200);
  ok('one payout to an address, three to a network');

  await faucet.stop();
  faucet = startFaucet();
  await until('the restart', async () => (await call('faucet')).body.ready);
  assert.equal((await ask(ada.address, OFFICE)).status, 409);
  assert.equal((await ask(someone().address, OFFICE)).status, 200);
  assert.equal((await ask(someone().address, OFFICE)).status, 200);
  const last = await ask(someone().address, OFFICE);
  assert.equal(last.status, 409);
  assert.match(last.body.error, /all coins of today/);
  ok('a restart keeps the payouts, and the total of a day is the end');

  const files = readdirSync(join(root, 'faucet'));
  assert.deepEqual(files.sort(), ['faucet.key', 'payouts.jsonl']);
  const written = files.map((file) => readFileSync(join(root, 'faucet', file), 'utf8'));
  for (const text of [...written, output]) assert.ok(!text.includes('203.0.113.'), text);
  assert.ok(!output.includes(written[files.indexOf('faucet.key')]));
  ok('no address of a client and no key in the files or the output');

  start(['node', '--network', 'mainnet', '--data', join(root, 'mainnet', 'chain.json'), '--bind', '127.0.0.1:29305', '--p2p-bind', '127.0.0.1:29306'], { GENESIS_CONFIG: '' });
  const refused = start(['faucet', '--listen', '127.0.0.1:29307', '--rpc', '127.0.0.1:29305', '--data', join(root, 'other')]);
  await until('the refusal', () => refused.code !== undefined);
  assert.equal(refused.code, 1);
  assert.match(refused.output, /no faucet on the mainnet/);
  ok('there is no faucet on the mainnet');
  console.log('PASS: faucet');
} finally {
  await Promise.all([...running].map((run) => run.stop()));
  rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}
