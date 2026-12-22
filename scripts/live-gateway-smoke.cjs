// Checks the public deployment files end to end: see compose.coolify.local.yaml for the start command.
const crypto = require('node:crypto');
const { execFileSync } = require('node:child_process');

const base = 'http://127.0.0.1:8085/v1';
const project = process.env.CHECK_PROJECT || 'weya-gateway-check';
const allowed = process.env.GATEWAY_CORS_ORIGINS || 'https://wallet.example';
const assert = (ok, message) => { if (!ok) throw Error(message); };
const inGateway = (...args) => execFileSync('docker', ['compose', '-p', project, '-f', 'compose.coolify.yaml', '-f', 'compose.coolify.local.yaml', 'exec', '-T', 'gateway', '/usr/local/bin/weyachain-node', ...args], { encoding: 'utf8', stdio: 'pipe', env: { ...process.env, MSYS_NO_PATHCONV: '1', GATEWAY_CORS_ORIGINS: allowed } });

/** Collects the data lines of an event stream and lets the caller wait for one. */
async function listen(path) {
  const abort = new AbortController();
  const response = await fetch(base + path, { signal: abort.signal });
  assert(response.status === 200, `${path} HTTP ${response.status}`);
  const events = [];
  (async () => {
    let text = '';
    for await (const chunk of response.body) {
      text += Buffer.from(chunk).toString();
      const lines = text.split('\n');
      text = lines.pop();
      for (const line of lines) if (line.startsWith('data: ')) events.push(JSON.parse(line.slice(6)));
    }
  })().catch(() => {});
  const wait = async (check, label) => {
    for (const end = Date.now() + 20000; Date.now() < end; await new Promise((r) => setTimeout(r, 50))) {
      const found = events.find(check);
      if (found) return found;
    }
    throw Error(`no event: ${label}; got ${JSON.stringify(events)}`);
  };
  return { wait, close: () => abort.abort() };
}

const get = async (path) => { const r = await fetch(base + path); assert(r.ok, `${path} HTTP ${r.status}`); return r.json(); };

(async () => {
  const { FAUCET_SECRET, hashOf, keypair, signedTx } = await import('./client.mjs');
  const status = await get('/status');
  const faucet = keypair(FAUCET_SECRET);
  const { nonce } = await get(`/nonce?address=${faucet.address.toString('hex')}`);
  const tx = signedTx(faucet, { address: crypto.randomBytes(32) }, 25, nonce, status);
  const hash = await hashOf(tx);

  const stream = await listen(`/events?tx=${hash}`);
  await stream.wait((e) => e.event === 'block' && e.height === status.height, 'current tip');
  await stream.wait((e) => e.status === 'unknown', 'transaction not known yet');
  const sent = await fetch(`${base}/transactions`, { method: 'POST', body: JSON.stringify(tx) });
  assert(sent.status === 202, `transfer refused: ${await sent.text()}`);
  const mined = Date.now();
  inGateway('miner', '--rpc', '127.0.0.1:8080', '--address', 'ab'.repeat(32), '--count', '1');
  await stream.wait((e) => e.event === 'block' && e.height === status.height + 1, 'new block');
  const confirmed = await stream.wait((e) => e.status === 'confirmed', 'confirmation');
  assert(confirmed.hash === hash && confirmed.height === status.height + 1, JSON.stringify(confirmed));
  console.log(`PASS: transfer confirmed through /v1/events ${Date.now() - mined} ms after mining began`);
  stream.close();

  const origin = async (value) => (await fetch(`${base}/status`, { headers: { origin: value } })).headers.get('access-control-allow-origin');
  assert(await origin(allowed) === allowed, 'the listed origin is allowed');
  assert(await origin('https://evil.example') === null, 'a foreign origin gets no CORS header');
  for (const route of ['/peers', '/metrics', '/mine']) assert((await fetch(base + route)).status === 404, `${route} is not public`);
  let refusal = '';
  try { inGateway('healthcheck', 'node:8081/peers'); } catch (error) { refusal = error.stderr; }
  assert(refusal.includes('401'), `the node must ask for the operator token: ${refusal}`);
  inGateway('healthcheck', '127.0.0.1:9100/metrics');
  console.log('PASS: foreign origins, operator routes and metrics are closed to the public');
})().catch((e) => { console.error(e); process.exitCode = 1; });
