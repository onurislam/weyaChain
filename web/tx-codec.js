// Canonical typed-transaction encoding (protocol v2). Mirrors src/transaction.rs and
// docs/architecture/design/0001-typed-transaction.md. Shared by the browser app and Node
// tests; web/tests/wallet-consensus.test.js checks it against tests/vectors/tx-v2.json.
export const KIND_TRANSFER = 0x01;
export const KIND_COINBASE = 0x02;
export const KIND_GENESIS = 0x03;

const utf8 = new TextEncoder();
export const hex = (bytes) => [...new Uint8Array(bytes)].map((byte) => byte.toString(16).padStart(2, '0')).join('');
export const fromHex = (text) => Uint8Array.from(text.match(/.{2}/g) || [], (byte) => Number.parseInt(byte, 16));
export const sha256 = async (data) => new Uint8Array(await crypto.subtle.digest('SHA-256', data));
export const concat = (...parts) => { const out = new Uint8Array(parts.reduce((n, part) => n + part.length, 0)); let offset = 0; for (const part of parts) { out.set(part, offset); offset += part.length; } return out; };
export const le = (value, bytes) => { const result = new Uint8Array(bytes); let n = BigInt(value); for (let i = 0; i < bytes; i++) { result[i] = Number(n & 255n); n >>= 8n; } return result; };

// Fields arrive as number arrays (node JSON) or hex strings (vectors, wallet state).
const bytes = (value) => (typeof value === 'string' ? fromHex(value) : new Uint8Array(value));

export function transferSigningBytes(tx) {
  const chain = utf8.encode(tx.chain_id);
  return concat(utf8.encode('BLOCKCHAIN-CORE-TX\0'), Uint8Array.of(KIND_TRANSFER), le(chain.length, 8), chain, le(tx.protocol_version, 4), bytes(tx.from), bytes(tx.pubkey), bytes(tx.to), le(tx.amount, 8), le(tx.fee, 8), le(tx.nonce, 8));
}

export const coinbaseBody = (tx) => { const chain = utf8.encode(tx.chain_id); return concat(le(chain.length, 8), chain, le(tx.protocol_version, 4), le(tx.height, 8), bytes(tx.to), le(tx.amount, 8)); };
export const genesisBody = (tx) => concat(bytes(tx.to), le(tx.amount, 8));

const HASH_DOMAIN = utf8.encode('BLOCKCHAIN-CORE-TX-HASH\0\x01');

// Unknown `type` throws: the node rejects it too, never ignores it.
export async function txHash(tx) {
  if (tx.type === 'transfer') return sha256(concat(transferSigningBytes(tx), HASH_DOMAIN, bytes(tx.signature)));
  if (tx.type === 'coinbase') return sha256(concat(HASH_DOMAIN, Uint8Array.of(KIND_COINBASE), coinbaseBody(tx)));
  if (tx.type === 'genesis') return sha256(concat(HASH_DOMAIN, Uint8Array.of(KIND_GENESIS), genesisBody(tx)));
  throw new Error(`unknown transaction type: ${tx.type}`);
}

export async function merkleRoot(transactions) {
  if (!transactions.length) return new Uint8Array(32);
  let layer = [];
  for (const tx of transactions) layer.push(await sha256(concat(utf8.encode('BLOCKCHAIN-CORE-MERKLE-LEAF\0\x01'), await txHash(tx))));
  while (layer.length > 1) {
    const next = [];
    for (let i = 0; i < layer.length; i += 2) next.push(await sha256(concat(utf8.encode('BLOCKCHAIN-CORE-MERKLE-NODE\0\x01'), layer[i], layer[i + 1] || layer[i])));
    layer = next;
  }
  return layer[0];
}

// Block header (protocol v3): domain || index u64 || prev_hash || merkle_root || state_root || timestamp u64 || target(32, big-endian) || nonce u64.
// Header JSON carries prev_hash/merkle_root/state_root as number arrays and target as 64 hex characters.
export function headerBytes(header) {
  return concat(utf8.encode('BLOCKCHAIN-CORE-BLOCK\0\x03'), le(header.index, 8), bytes(header.prev_hash), bytes(header.merkle_root), bytes(header.state_root), le(header.timestamp, 8), bytes(header.target), le(header.nonce, 8));
}

// hash <= target, both read as big-endian 256-bit numbers.
export function meetsTarget(hash, target) {
  const limit = bytes(target);
  for (let i = 0; i < 32; i++) { if (hash[i] !== limit[i]) return hash[i] < limit[i]; }
  return true;
}

// Number of leading zero bits of a target (display only).
export function targetBits(target) {
  let count = 0;
  for (const byte of bytes(target)) { if (byte === 0) { count += 8; continue; } count += Math.clz32(byte) - 24; break; }
  return count;
}
