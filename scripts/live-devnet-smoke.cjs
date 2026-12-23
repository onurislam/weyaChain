const crypto = require('node:crypto');
const { execFileSync } = require('node:child_process');

const base = process.env.API_BASE || 'http://127.0.0.1:8080/api';
const hex = (bytes) => bytes.toString('hex');
async function api(path, options) {
  const response = await fetch(`${base}${path}`, options);
  const text = await response.text();
  if (!response.ok) throw new Error(`${path}: HTTP ${response.status}: ${text}`);
  return text ? JSON.parse(text) : null;
}
async function waitForApi() {
  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    try { return await api('/status'); } catch { await new Promise((resolve) => setTimeout(resolve, 500)); }
  }
  throw new Error(`API did not become ready at ${base}`);
}
(async () => {
  const { FAUCET_SECRET, keypair, mine, signedTx } = await import('./client.mjs');
  const sha = (bytes) => crypto.createHash('sha256').update(bytes).digest();
  const status = await waitForApi();
  const params = await api('/chain-params');
  const FEE = status.min_fee;
  if (params.difficulty !== 8) throw new Error(`Expected devnet difficulty 8, received ${params.difficulty}`);
  const faucet = keypair(FAUCET_SECRET);
  const runSeed = crypto.randomBytes(32);
  const alice = keypair(sha(Buffer.concat([runSeed, Buffer.from('alice')])));
  const bob = keypair(sha(Buffer.concat([runSeed, Buffer.from('bob')])));
  const faucetStart = (await api(`/balance?address=${hex(faucet.address)}`)).balance;
  const faucetNonce = (await api(`/nonce?address=${hex(faucet.address)}`)).nonce;
  const aliceStart = 10_000;
  const bobStart = 0;
  async function minePending() {
    const job = await api(`/mining-job?address=${hex(faucet.address)}`);
    if (job.transactions.length < 2) throw new Error('Mining job has no pending transactions besides the coinbase');
    const mined = await mine(job);
    const accepted = await api('/blocks', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(mined.block) });
    return { accepted, mined, transactionCount: mined.block.transactions.length };
  }
  const tx1 = signedTx(faucet, alice, 10_000, faucetNonce, status);
  await api('/transactions', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(tx1) });
  const firstBlock = await minePending();
  const aliceNonce = (await api(`/nonce?address=${hex(alice.address)}`)).nonce;
  const tx2 = signedTx(alice, bob, 2_500, aliceNonce, status);
  await api('/transactions', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(tx2) });
  const secondBlock = await minePending();
  const accepted = secondBlock.accepted;

  const expected = {
    faucet: faucetStart - 10_000 - FEE, // coinbase rewards (and fees) stay immature for coinbase_maturity blocks
    alice: aliceStart - 2_500 - FEE,
    bob: bobStart + 2_500,
  };
  const deadline = Date.now() + 20_000;
  const peerResults = [];
  while (Date.now() < deadline) {
    peerResults.length = 0;
    for (const container of ['node-peer', 'node-peer-2']) {
      const output = execFileSync('docker', ['compose', 'exec', '-T', container, '/usr/local/bin/weyachain-node', 'status', '/data/chain.json'], { encoding: 'utf8' });
      const height = Number(output.match(/Height: (\d+)/)?.[1]);
      const tip = output.match(/Tip hash: ([0-9a-f]+)/)?.[1];
      peerResults.push({ container, height, tip });
    }
    if (peerResults.every((peer) => peer.height === accepted.height && peer.tip === accepted.tip_hash)) break;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  for (const [name, key, balance] of [['faucet', faucet, expected.faucet], ['alice', alice, expected.alice], ['bob', bob, expected.bob]]) {
    const actual = (await api(`/balance?address=${hex(key.address)}`)).balance;
    if (actual !== balance) throw new Error(`${name} balance mismatch: expected ${balance}, got ${actual}`);
    console.log(`${name} ${hex(key.address)} balance=${actual}`);
  }
  if (peerResults.some((peer) => peer.height !== accepted.height || peer.tip !== accepted.tip_hash)) throw new Error(`Peer synchronization failed: ${JSON.stringify(peerResults)}`);
  console.log(`PASS: signed transfers included in mined blocks ${firstBlock.accepted.height} and ${accepted.height}; nonces=${firstBlock.mined.nonce},${secondBlock.mined.nonce}; hashes=${firstBlock.mined.hash},${secondBlock.mined.hash}`);
  console.log(`PASS: both peer nodes synchronized: ${JSON.stringify(peerResults)}`);
})().catch((error) => { console.error(error); process.exitCode = 1; });
