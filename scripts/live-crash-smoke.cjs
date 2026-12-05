// Crash-safety smoke: SIGKILL the primary node while it is mining and verify that every block that
// was acknowledged survives, that the database re-opens cleanly each time and that a full replay of
// the final database agrees with the stored state. Needs the compose devnet (COMPOSE_PROJECT_NAME if
// the project is not the default one).
const { execFileSync } = require('node:child_process');
const base = process.env.API_BASE || 'http://127.0.0.1:8080/api';
const ROUNDS = Number(process.env.ROUNDS || 15);
const MINER = '11'.repeat(32);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const docker = (...args) => execFileSync('docker', ['compose', ...args], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
async function status() { const r = await fetch(`${base}/status`); if (!r.ok) throw new Error(`status ${r.status}`); return r.json(); }
async function waitUp() {
  const deadline = Date.now() + 60_000;
  while (Date.now() < deadline) { try { return await status(); } catch { await sleep(300); } }
  throw new Error('node did not come back after kill');
}
(async () => {
  let acknowledged = (await waitUp()).height;
  for (let round = 1; round <= ROUNDS; round++) {
    let stop = false;
    let mined = 0;
    const miner = (async () => {
      // At most 8 blocks per round: block timestamps may run at most 120 s ahead of the clock.
      while (!stop && mined < 8) {
        try {
          const r = await fetch(`${base}/mine?address=${MINER}`, { method: 'POST' });
          if (r.ok) { const body = await r.json(); acknowledged = Math.max(acknowledged, body.height); mined++; } else { await sleep(100); }
        } catch { await sleep(50); }
      }
    })();
    await sleep(40 + Math.floor(Math.random() * 250));
    docker('kill', '-s', 'KILL', 'node');
    stop = true;
    await miner;
    // Docker Desktop can hold the published port for a moment after a kill; retry the start.
    for (let attempt = 1; ; attempt++) {
      try { docker('start', 'node'); break; } catch (error) { if (attempt >= 15) throw error; await sleep(1000); }
    }
    const after = await waitUp();
    if (after.height < acknowledged) throw new Error(`round ${round}: acknowledged height ${acknowledged} but node came back at ${after.height}`);
    console.log(`round ${round}: mined ${mined} before the kill; acknowledged>=${acknowledged}, restarted at ${after.height}`);
    acknowledged = after.height;
  }
  const out = docker('exec', '-T', 'node', '/usr/local/bin/blockchain-node', 'validate', '/data/chain.json');
  if (!out.includes('Valid chain')) throw new Error(`full replay failed: ${out}`);
  console.log(`PASS: ${ROUNDS} kill -9 rounds without losing an acknowledged block; full replay of the final database is valid`);
})().catch((e) => { console.error(e); process.exitCode = 1; });
