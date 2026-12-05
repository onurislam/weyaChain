// Independent reference vectors for the account-state tree (docs/PROTOCOL.md, "State root").
// Written from the specification, not from src/state.rs: naive recursive root, naive proofs.
// Output: tests/vectors/state-v1.json, checked by Rust (src/state.rs tests) and by
// web/tests/state-proof.test.js.
const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

const sha = (b) => crypto.createHash('sha256').update(b).digest();
const text = (s) => Buffer.from(s, 'utf8');
const LEAF = Buffer.concat([text('BLOCKCHAIN-CORE-STATE-LEAF'), Buffer.from([0x00, 0x01])]);
const NODE = Buffer.concat([text('BLOCKCHAIN-CORE-STATE-NODE'), Buffer.from([0x00, 0x01])]);
const EMPTY = Buffer.alloc(32);
const hex = (b) => b.toString('hex');
const le64 = (n) => { const b = Buffer.alloc(8); b.writeBigUInt64LE(BigInt(n)); return b; };
const valueOf = (acc) => Buffer.concat([le64(acc.balance), le64(acc.nonce)]);
const bit = (key, d) => (key[d >> 3] >> (7 - (d & 7))) & 1;
const leafHash = (key, value) => sha(Buffer.concat([LEAF, key, sha(value)]));
const nodeHash = (l, r) => sha(Buffer.concat([NODE, l, r]));

// accounts: array of { key: Buffer, balance, nonce } with (0, 0) already removed
function root(accs, d) {
  if (accs.length === 0) return EMPTY;
  if (accs.length === 1) return leafHash(accs[0].key, valueOf(accs[0]));
  const zeros = accs.filter((a) => bit(a.key, d) === 0);
  const ones = accs.filter((a) => bit(a.key, d) === 1);
  return nodeHash(root(zeros, d + 1), root(ones, d + 1));
}

function prove(accs, key) {
  const siblings = [];
  let set = accs;
  let d = 0;
  while (set.length >= 2) {
    const mine = set.filter((a) => bit(a.key, d) === bit(key, d));
    const other = set.filter((a) => bit(a.key, d) !== bit(key, d));
    siblings.push(root(other, d + 1));
    set = mine;
    d++;
  }
  const leaf = set.length === 1 ? { key: hex(set[0].key), value: hex(valueOf(set[0])) } : null;
  return { siblings: siblings.map(hex), leaf };
}

const keyFrom = (...prefix) => { const k = Buffer.alloc(32); prefix.forEach((v, i) => { k[i] = v; }); return k; };
const hashKey = (i) => sha(text(`state-vector-key-${i}`));

const cases = [];
function addCase(name, rawAccounts, probeKeys) {
  const stored = rawAccounts.filter((a) => !(a.balance === 0 && a.nonce === 0));
  const r = root(stored, 0);
  const proofs = probeKeys.map((key) => {
    const p = prove(stored, key);
    const found = stored.find((a) => a.key.equals(key));
    return {
      key: hex(key),
      kind: found ? 'inclusion' : (p.leaf ? 'exclusion_with_leaf' : 'exclusion_empty'),
      siblings: p.siblings,
      leaf: p.leaf,
      value: found ? hex(valueOf(found)) : null,
    };
  });
  cases.push({
    name,
    accounts: rawAccounts.map((a) => ({ key: hex(a.key), balance: String(a.balance), nonce: String(a.nonce) })),
    root: hex(r),
    stored_accounts: stored.length,
    proofs,
  });
}

addCase('empty_tree', [], [keyFrom(1)]);
const single = { key: keyFrom(0x42, 1), balance: 1000, nonce: 0 };
addCase('single_account', [single], [single.key, keyFrom(0x42, 2), keyFrom(0xff)]);
const two = [
  { key: keyFrom(0x00, 1), balance: 5, nonce: 0 },
  { key: keyFrom(0x80, 1), balance: 7, nonce: 2 },
];
addCase('two_accounts_first_bit_differs', two, [two[0].key, two[1].key, keyFrom(0x01), keyFrom(0xc0)]);
const prefix = [
  { key: keyFrom(0xab, 0xcd, 0x00, 1), balance: 11, nonce: 0 },
  { key: keyFrom(0xab, 0xcd, 0x80, 2), balance: 12, nonce: 1 }, // first 16 bits shared
  { key: keyFrom(0x12, 0x34), balance: 13, nonce: 0 },
];
addCase('long_shared_prefix', prefix, [prefix[0].key, prefix[1].key, prefix[2].key, keyFrom(0xab, 0xcd, 0x40), keyFrom(0xab, 0xcc)]);
const nonceOnly = [
  { key: keyFrom(0x10), balance: 0, nonce: 3 }, // balance 0 but nonce > 0: stays in the tree
  { key: keyFrom(0x20), balance: 9, nonce: 0 },
  { key: keyFrom(0x30), balance: 0, nonce: 0 }, // empty account: not stored
];
addCase('zero_balance_with_nonce_and_empty_account', nonceOnly, [nonceOnly[0].key, nonceOnly[1].key, nonceOnly[2].key]);
const many = Array.from({ length: 40 }, (_, i) => ({ key: hashKey(i), balance: 1000 + i * 37, nonce: i % 5 }));
addCase('forty_hashed_accounts', many, [many[0].key, many[17].key, many[39].key, hashKey(1000), hashKey(1001)]);
const maxed = [
  { key: keyFrom(0x00), balance: 18446744073709551615n, nonce: 18446744073709551615n },
  { key: keyFrom(0xff, 0xff), balance: 1, nonce: 0 },
];
addCase('maximum_values', maxed, [maxed[0].key, maxed[1].key]);

// Proofs that must be rejected (against the root of the named case).
const base = cases.find((c) => c.name === 'forty_hashed_accounts');
const good = base.proofs[1];
const flip = (h) => { const b = Buffer.from(h, 'hex'); b[0] ^= 1; return hex(b); };
const invalid = [
  { name: 'wrong_value', case: base.name, key: good.key, siblings: good.siblings, leaf: { key: good.leaf.key, value: hex(valueOf({ balance: 1, nonce: 1 })) } },
  { name: 'flipped_sibling', case: base.name, key: good.key, siblings: [flip(good.siblings[0]), ...good.siblings.slice(1)], leaf: good.leaf },
  { name: 'missing_sibling', case: base.name, key: good.key, siblings: good.siblings.slice(0, -1), leaf: good.leaf },
  { name: 'extra_sibling', case: base.name, key: good.key, siblings: [...good.siblings, hex(EMPTY)], leaf: good.leaf },
  { name: 'absence_claimed_for_existing_account', case: base.name, key: good.key, siblings: good.siblings, leaf: null },
  { name: 'terminal_account_off_path', case: base.name, key: base.proofs[3].key, siblings: base.proofs[3].siblings, leaf: base.proofs[0].leaf },
];

const out = {
  description: 'Account state tree vectors (compressed binary sparse Merkle tree). Generated by scripts/gen-state-vectors.cjs; do not edit.',
  domains: { leaf: hex(LEAF), node: hex(NODE) },
  value_encoding: 'balance u64 LE || nonce u64 LE; (0,0) accounts are not stored',
  cases,
  invalid_proofs: invalid,
};
const target = path.join(__dirname, '..', 'tests', 'vectors', 'state-v1.json');
fs.writeFileSync(target, JSON.stringify(out, null, 2) + '\n');
console.log('wrote', target, `(${cases.length} cases, ${invalid.length} invalid proofs)`);
