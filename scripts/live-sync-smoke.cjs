// An empty node that only knows a DNS name downloads more than 100,000 blocks from three nodes.
// One of them falls silent on the way and one is killed. Needs the image weyachain-node:local
// (docker compose build node). Removes its containers and volumes at the end.
//   LONG_CHAIN_DIR="$PWD/target/long-chain" cargo test --release make_long_chain -- --ignored
//   node scripts/live-sync-smoke.cjs
const { execFileSync } = require('node:child_process');
const { resolve } = require('node:path');
const base = 'http://127.0.0.1:8086';
const chain = resolve(process.env.LONG_CHAIN_DIR || 'target/long-chain').replaceAll('\\', '/');
const seeds = ['seed-1', 'seed-2', 'seed-3'];
const run = (...args) => execFileSync('docker', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], env: { ...process.env, MSYS_NO_PATHCONV: '1' } });
const compose = (...args) => run('compose', '-f', 'compose.sync.yaml', ...args);
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const assert = (ok, message) => { if (!ok) throw new Error(message); console.log(`ok   ${message}`); };
const get = async (path) => (await fetch(base + path)).json();
async function until(label, check, seconds) {
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(250)) { try { const found = await check(); if (found) return found; } catch { /* not up yet */ } }
  throw new Error(`timed out: ${label}`);
}
(async () => {
  compose('down', '-v');
  try {
    // creates the volumes as part of the project, so that they are removed with it
    compose('create', ...seeds);
    for (const seed of seeds) run('run', '--rm', '--user', 'root', '--entrypoint', 'sh', '-v', `weya-sync-check_${seed}:/data`, '-v', `${chain}:/chain:ro`, 'weyachain-node:local', '-c', 'cp /chain/chain.db /data/ && chown -R node:node /data');
    compose('up', '-d', ...seeds);
    for (const seed of seeds) await until(seed, () => { compose('exec', '-T', seed, '/usr/local/bin/weyachain-node', 'healthcheck', '127.0.0.1:8081/health'); return true; }, 60);
    const started = Date.now();
    compose('up', '-d', 'newcomer');
    const first = await until('the download', async () => { const status = await get('/status'); return status.sync && status.height > 5_000 && status.sync; }, 90);
    assert(first.target > 100_000, `the node says that it is catching up to block ${first.target}`);
    compose('pause', 'seed-1');
    await until('progress', async () => (await get('/status')).height > 40_000, 120);
    compose('kill', 'seed-2');
    console.log('     seed-1 is silent since block 5,000 and seed-2 is gone since block 40,000');
    const done = await until('the whole chain', async () => { const status = await get('/status'); return status.height === first.target && !status.sync && status; }, 300);
    assert(true, `${done.height} blocks in ${Math.round((Date.now() - started) / 1000)} s`);
    const peers = await get('/peers');
    assert(peers.bans.length === 0 && peers.peers.length >= 1, 'nobody was banned');
    console.log(`     memory: ${run('stats', '--no-stream', '--format', '{{.MemUsage}}', compose('ps', '-q', 'newcomer').trim()).trim()}`);
    compose('restart', 'newcomer');
    const again = await until('the restart', () => get('/status'), 60);
    assert(again.height === done.height && again.tip_hash === done.tip_hash, 'the chain is there after a restart');
    await until('a peer after the restart', async () => (await get('/peers')).peers.length > 0, 60);
    console.log('PASS: long sync');
  } finally {
    try { compose('unpause', 'seed-1'); } catch { /* it was not paused */ }
    compose('down', '-v');
  }
})().catch((error) => { console.error(error.message, error.stderr ?? ''); process.exitCode = 1; });
