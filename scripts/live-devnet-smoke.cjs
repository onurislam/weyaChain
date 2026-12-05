const crypto = require('node:crypto');
const { execFileSync } = require('node:child_process');

const base = process.env.API_BASE || 'http://127.0.0.1:8080/api';
let chainId;
let protocolVersion = 1; // taken from /status
let FEE = 0; // min_fee, taken from /status
const TX_KIND_TRANSFER = Buffer.from([0x01]);
const le = (value, bytes) => { const out = Buffer.alloc(bytes); let n = BigInt(value); for (let i = 0; i < bytes; i++) { out[i] = Number(n & 255n); n >>= 8n; } return out; };
const sha = (bytes) => crypto.createHash('sha256').update(bytes).digest();
const keypairFromSeed = (seed) => {
  const privateKey = crypto.createPrivateKey({ key: Buffer.concat([Buffer.from('302e020100300506032b657004220420', 'hex'), seed]), format: 'der', type: 'pkcs8' });
  const pubkey = crypto.createPublicKey(privateKey).export({ format: 'der', type: 'spki' }).subarray(-32);
  return { privateKey, pubkey, address: sha(pubkey) };
};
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
function signTransaction(from, to, amount, nonce) {
  const message = Buffer.concat([
    Buffer.from('BLOCKCHAIN-CORE-TX\0'), TX_KIND_TRANSFER, le(Buffer.byteLength(chainId), 8), Buffer.from(chainId), le(protocolVersion, 4),
    from.address, from.pubkey, to.address, le(amount, 8), le(FEE, 8), le(nonce, 8),
  ]);
  return { type: 'transfer', chain_id: chainId, protocol_version: protocolVersion, from: [...from.address], pubkey: [...from.pubkey], to: [...to.address], amount, fee: FEE, nonce, signature: crypto.sign(null, message, from.privateKey).toString('hex') };
}
// Coinbase (kind 0x02): hash = SHA256(HASH_DOMAIN || 0x02 || len(chain_id) u64 || chain_id || pv u32 || height u64 || to || amount u64)
function coinbaseHash(tx) {
  return sha(Buffer.concat([
    Buffer.from('BLOCKCHAIN-CORE-TX-HASH\0\x01'), Buffer.from([0x02]), le(Buffer.byteLength(tx.chain_id), 8), Buffer.from(tx.chain_id),
    le(tx.protocol_version, 4), le(tx.height, 8), Buffer.from(tx.to), le(tx.amount, 8),
  ]));
}
function txHash(tx) {
  if (tx.type === 'coinbase') return coinbaseHash(tx);
  const body = Buffer.concat([
    Buffer.from('BLOCKCHAIN-CORE-TX\0'), TX_KIND_TRANSFER, le(Buffer.byteLength(tx.chain_id), 8), Buffer.from(tx.chain_id), le(tx.protocol_version, 4),
    Buffer.from(tx.from), Buffer.from(tx.pubkey), Buffer.from(tx.to), le(tx.amount, 8), le(tx.fee, 8), le(tx.nonce, 8),
    Buffer.from('BLOCKCHAIN-CORE-TX-HASH\0\x01'), Buffer.from(tx.signature, 'hex'),
  ]);
  return sha(body);
}
function merkleRoot(txs) {
  if (!txs.length) return Buffer.alloc(32);
  let layer = txs.map((tx) => sha(Buffer.concat([Buffer.from('BLOCKCHAIN-CORE-MERKLE-LEAF\0\x01'), txHash(tx)])));
  while (layer.length > 1) {
    const next = [];
    for (let i = 0; i < layer.length; i += 2) next.push(sha(Buffer.concat([Buffer.from('BLOCKCHAIN-CORE-MERKLE-NODE\0\x01'), layer[i], layer[i + 1] || layer[i]])));
    layer = next;
  }
  return layer[0];
}
function headerHash(header) {
  return sha(Buffer.concat([
    Buffer.from('BLOCKCHAIN-CORE-BLOCK\0\x03'), le(header.index, 8), Buffer.from(header.prev_hash), Buffer.from(header.merkle_root), Buffer.from(header.state_root),
    le(header.timestamp, 8), Buffer.from(header.target, 'hex'), le(header.nonce, 8),
  ]));
}
function mine(header) {
  for (let nonce = 0n; nonce < 10_000_000n; nonce++) {
    header.nonce = Number(nonce);
    const hash = headerHash(header);
    if (Buffer.compare(hash, Buffer.from(header.target, 'hex')) <= 0) return { nonce: Number(nonce), hash: hex(hash) };
  }
  throw new Error('PoW search exceeded nonce limit');
}

(async () => {
  const status = await waitForApi();
  const params = await api('/chain-params');
  chainId = status.chain_id;
  protocolVersion = status.protocol_version;
  FEE = status.min_fee;
  if (params.difficulty !== 8) throw new Error(`Expected devnet difficulty 8, received ${params.difficulty}`);
  const faucet = keypairFromSeed(Buffer.alloc(32, 42));
  const runSeed = crypto.randomBytes(32);
  const alice = keypairFromSeed(sha(Buffer.concat([runSeed, Buffer.from('alice')])));
  const bob = keypairFromSeed(sha(Buffer.concat([runSeed, Buffer.from('bob')])));
  const faucetStart = (await api(`/balance?address=${hex(faucet.address)}`)).balance;
  const faucetNonce = (await api(`/nonce?address=${hex(faucet.address)}`)).nonce;
  const aliceStart = 10_000;
  const bobStart = 0;
  async function minePending() {
    const job = await api(`/mining-job?address=${hex(faucet.address)}`);
    if (job.transactions.length < 2) throw new Error('Mining job has no pending transactions besides the coinbase');
    const block = { header: job.header, transactions: job.transactions };
    block.header.merkle_root = [...merkleRoot(block.transactions)];
    const mined = mine(block.header);
    const accepted = await api('/blocks', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(block) });
    return { accepted, mined, transactionCount: block.transactions.length };
  }
  const tx1 = signTransaction(faucet, alice, 10_000, faucetNonce);
  await api('/transactions', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(tx1) });
  const firstBlock = await minePending();
  const aliceNonce = (await api(`/nonce?address=${hex(alice.address)}`)).nonce;
  const tx2 = signTransaction(alice, bob, 2_500, aliceNonce);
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
      const output = execFileSync('docker', ['compose', 'exec', '-T', container, '/usr/local/bin/blockchain-node', 'status', '/data/chain.json'], { encoding: 'utf8' });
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
