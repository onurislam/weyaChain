// Reference implementation of the typed-transaction encoding, written from
// docs/PROTOCOL.md (NOT from the Rust code). It produces tests/vectors/tx-v5.json, which both
// the Rust tests and the browser/Node tests must reproduce byte for byte.
//
// Keys come from OpenSSL. OpenSSL adds randomness to ML-DSA signatures, so the reproducible
// ones in the file come from apps/wallet/weya-core.wasm, and OpenSSL checks them here.
// Usage: node scripts/gen-tx-vectors.cjs   (Node.js 24.7 or newer, for ML-DSA)
const { createHash, createPrivateKey, createPublicKey, sign, verify } = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

const sha = (b) => createHash('sha256').update(b).digest();
const le = (value, bytes) => {
  const out = Buffer.alloc(bytes);
  let n = BigInt(value);
  for (let i = 0; i < bytes; i++) { out[i] = Number(n & 255n); n >>= 8n; }
  return out;
};
const cat = (...p) => Buffer.concat(p);
const text = (s) => Buffer.from(s, 'utf8');

const KIND_TRANSFER = 0x01;
const KIND_COINBASE = 0x02;
const KIND_GENESIS = 0x03;

// PKCS#8 with the bare 32-byte seed, for Ed25519 and for ML-DSA-44.
const privateKey = (prefix, seed) => createPrivateKey({ key: cat(Buffer.from(prefix, 'hex'), seed), format: 'der', type: 'pkcs8' });
const publicBytes = (key, length) => Buffer.from(key.export({ format: 'der', type: 'spki' }).subarray(-length));

function keypair(seedByte) {
  const secret = Buffer.alloc(32, seedByte);
  const priv = privateKey('302e020100300506032b657004220420', sha(cat(text('WEYACHAIN-KEY-ED25519\0'), secret)));
  const mldsaKey = createPublicKey(privateKey('3034020100300b06096086480165030403110422' + '8020', sha(cat(text('WEYACHAIN-KEY-MLDSA44\0'), secret))));
  const pub = publicBytes(createPublicKey(priv), 32);
  const mldsaPub = publicBytes(mldsaKey, 1312);
  return { secret, priv, pub, mldsaKey, mldsaPub, address: sha(cat(text('WEYACHAIN-ADDRESS\0'), pub, mldsaPub)) };
}

function transferSigningBytes(t) {
  const chain = text(t.chain_id);
  return cat(
    text('WEYACHAIN-TX\0'), Buffer.from([KIND_TRANSFER]),
    le(chain.length, 8), chain, le(t.protocol_version, 4),
    t.from, t.pubkey, t.mldsa_pubkey, t.to, le(t.amount, 8), le(t.fee, 8), le(t.nonce, 8),
  );
}
const HASH_DOMAIN = text('WEYACHAIN-TX-HASH\0\x01');
const transferHash = (sb, signature, mldsaSignature) => sha(cat(sb, HASH_DOMAIN, signature, mldsaSignature));
const genesisBody = (g) => cat(g.to, le(g.amount, 8));
const coinbaseBody = (c) => cat(le(text(c.chain_id).length, 8), text(c.chain_id), le(c.protocol_version, 4), le(c.height, 8), c.to, le(c.amount, 8));
const coinbaseHash = (c) => sha(cat(HASH_DOMAIN, Buffer.from([KIND_COINBASE]), coinbaseBody(c)));
const genesisHash = (g) => sha(cat(HASH_DOMAIN, Buffer.from([KIND_GENESIS]), genesisBody(g)));

const leaf = (h) => sha(cat(text('WEYACHAIN-MERKLE-LEAF\0\x01'), h));
function merkle(hashes) {
  if (!hashes.length) return Buffer.alloc(32);
  let layer = hashes.map(leaf);
  while (layer.length > 1) {
    const next = [];
    for (let i = 0; i < layer.length; i += 2) {
      next.push(sha(cat(text('WEYACHAIN-MERKLE-NODE\0\x01'), layer[i], layer[i + 1] || layer[i])));
    }
    layer = next;
  }
  return layer[0];
}

const headerBytes = (h) => cat(text('WEYACHAIN-BLOCK\0\x03'), le(h.index, 8), h.prev_hash, h.merkle_root, h.state_root, le(h.timestamp, 8), h.target, le(h.nonce, 8));
(async () => {
const core = await (await import('../apps/wallet/weya-core.js')).loadCore();
const alice = keypair(1);
const bob = keypair(2);
const CHAIN = 'vector-chain';
const PV = 5;

function makeTransfer(name, from, to, amount, fee, nonce) {
  const t = { chain_id: CHAIN, protocol_version: PV, from: from.address, pubkey: from.pub, mldsa_pubkey: from.mldsaPub, to: to.address, amount, fee, nonce };
  const sb = transferSigningBytes(t);
  const signature = sign(null, sb, from.priv);
  const signed = JSON.parse(core.signTransfer({ secret: from.secret, chainId: CHAIN, protocolVersion: PV, to: to.address, amount, fee, nonce }).json);
  const mldsaSignature = Buffer.from(signed.mldsa_signature, 'hex');
  if (!verify(null, sb, { key: from.mldsaKey, context: text('WEYACHAIN-TX') }, mldsaSignature)) throw Error(`${name}: OpenSSL refuses the ML-DSA signature`);
  return { name, t, sb, signature, mldsaSignature, hash: transferHash(sb, signature, mldsaSignature) };
}

const t1 = makeTransfer('transfer_small', alice, bob, 30n, 0n, 0n);
const t2 = makeTransfer('transfer_max_amount_nonzero_fee', bob, alice, 18446744073709551615n, 5n, 7n);
const g1 = { name: 'genesis_allocation', to: bob.address, amount: 1000000n };

const c1 = { name: 'coinbase_reward', chain_id: CHAIN, protocol_version: PV, height: 5n, to: bob.address, amount: 50000000n };

const hex = (b) => Buffer.from(b).toString('hex');
const transferJson = ({ name, t, sb, signature, mldsaSignature, hash }) => ({
  name,
  tx: {
    type: 'transfer', chain_id: t.chain_id, protocol_version: t.protocol_version,
    from: hex(t.from), pubkey: hex(t.pubkey), mldsa_pubkey: hex(t.mldsa_pubkey), to: hex(t.to),
    amount: t.amount.toString(), fee: t.fee.toString(), nonce: t.nonce.toString(),
    signature: hex(signature), mldsa_signature: hex(mldsaSignature),
  },
  signing_bytes: hex(sb),
  hash: hex(hash),
});

const out = {
  description: 'Transaction vectors for protocol version 5. Generated by scripts/gen-tx-vectors.cjs from docs/PROTOCOL.md; keys and signature checks by OpenSSL, independent of the Rust code. Amounts/fee/nonce are decimal strings (u64).',
  kinds: { transfer: KIND_TRANSFER, coinbase: KIND_COINBASE, genesis: KIND_GENESIS },
  keys: { alice_seed_byte: 1, bob_seed_byte: 2, alice_address: hex(alice.address), bob_address: hex(bob.address) },
  transfers: [transferJson(t1), transferJson(t2)],
  genesis: [{
    name: g1.name,
    tx: { type: 'genesis', to: hex(g1.to), amount: g1.amount.toString() },
    body: hex(genesisBody(g1)),
    hash: hex(genesisHash(g1)),
  }],
  coinbase: [{
    name: c1.name,
    tx: { type: 'coinbase', chain_id: c1.chain_id, protocol_version: c1.protocol_version, height: c1.height.toString(), to: hex(c1.to), amount: c1.amount.toString() },
    body: hex(coinbaseBody(c1)),
    hash: hex(coinbaseHash(c1)),
  }],
  headers: [
    { name: 'header_easy_target', index: 7n, prev_hash: Buffer.alloc(32, 0x11), merkle_root: Buffer.alloc(32, 0x22), state_root: Buffer.alloc(32, 0x33), timestamp: 1700000000n, target: Buffer.alloc(32, 0xff), nonce: 12345n },
    { name: 'header_hard_target', index: 1n, prev_hash: Buffer.alloc(32, 0xaa), merkle_root: Buffer.alloc(32, 0xbb), state_root: Buffer.alloc(32, 0xcc), timestamp: 42n, target: cat(Buffer.alloc(3), Buffer.alloc(29, 0xff)), nonce: 18446744073709551615n },
  ].map((h) => ({ name: h.name, header: { index: h.index.toString(), prev_hash: hex(h.prev_hash), merkle_root: hex(h.merkle_root), state_root: hex(h.state_root), timestamp: h.timestamp.toString(), target: hex(h.target), nonce: h.nonce.toString() }, bytes: hex(headerBytes(h)), hash: hex(sha(headerBytes(h))) })),
  merkle: [
    { name: 'empty', hashes: [], root: hex(merkle([])) },
    { name: 'single_transfer', hashes: [hex(t1.hash)], root: hex(merkle([t1.hash])) },
    { name: 'coinbase_then_transfers', hashes: [hex(coinbaseHash(c1)), hex(t1.hash), hex(t2.hash)], root: hex(merkle([coinbaseHash(c1), t1.hash, t2.hash])) },
    { name: 'genesis_then_transfers_odd', hashes: [hex(genesisHash(g1)), hex(t1.hash), hex(t2.hash)], root: hex(merkle([genesisHash(g1), t1.hash, t2.hash])) },
  ],
};

const target = path.join(__dirname, '..', 'tests', 'vectors', 'tx-v5.json');
fs.mkdirSync(path.dirname(target), { recursive: true });
fs.writeFileSync(target, JSON.stringify(out, null, 2) + '\n');
console.log('wrote', target);
})().catch((error) => { console.error(error); process.exitCode = 1; });
