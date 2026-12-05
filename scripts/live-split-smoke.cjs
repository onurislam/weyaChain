// Process-split smoke: node, gateway and miner as separate containers. Checks that the gateway
// only passes the whitelisted routes, rate-limits a flood, and that a standalone miner that only
// talks RPC extends the chain. Needs `docker compose --profile split up -d node gateway`.
const { execFileSync } = require('node:child_process');
const gateway = process.env.GATEWAY_BASE || 'http://127.0.0.1:8084';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const compose = (...args) => execFileSync('docker', ['compose', ...args], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
let failures = 0;
const check = (name, ok, detail = '') => { console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${detail ? ' - ' + detail : ''}`); if (!ok) failures++; };
const call = (path, init) => fetch(gateway + path, init).then((r) => r.status);
(async () => {
  const deadline = Date.now() + 60_000;
  let status;
  while (Date.now() < deadline) { try { const r = await fetch(`${gateway}/status`); if (r.ok) { status = await r.json(); break; } } catch {} await sleep(500); }
  if (!status) throw new Error('gateway/node did not come up');
  check('GET /status through the gateway', status.chain_id && status.height >= 0, `height ${status.height}`);
  check('GET /chain-params passes', (await call('/chain-params')) === 200);
  check('POST /mine is not exposed', (await call('/mine?address=' + 'ab'.repeat(32), { method: 'POST' })) === 404);
  check('GET /peers is not exposed', (await call('/peers')) === 404);
  check('DELETE is refused', (await call('/status', { method: 'DELETE' })) === 405);
  check('bad transaction reaches the node and is rejected', (await call('/transactions', { method: 'POST', body: '{}' })) === 400);

  const before = status.height;
  const out = compose('--profile', 'mining', 'run', '--rm', 'miner', 'miner', '--count', '2', '--rpc', 'node:8081');
  check('miner container accepted 2 blocks', /Done: 2 block/.test(out), out.trim().split('\n').slice(-1)[0]);
  const after = await (await fetch(`${gateway}/status`)).json();
  check('chain advanced by 2 through RPC', after.height === before + 2, `${before} -> ${after.height}`);

  const codes = await Promise.all(Array.from({ length: 150 }, () => call('/health')));
  const limited = codes.filter((c) => c === 429).length;
  check('a flood is rate limited', limited > 0 && codes.includes(200), `${limited} of 150 got 429`);
  await sleep(3500);
  check('and recovers afterwards', (await call('/health')) === 200);
  console.log(failures ? `${failures} check(s) failed` : 'split smoke passed');
  process.exit(failures ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
