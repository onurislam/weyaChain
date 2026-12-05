// Account state proofs (protocol v3). Mirrors src/state.rs and docs/PROTOCOL.md ("State root");
// web/tests/state-proof.test.js checks it against tests/vectors/state-v1.json.
import { hex, fromHex, sha256, concat, headerBytes, meetsTarget } from './tx-codec.js';

const utf8 = new TextEncoder();
const LEAF_DOMAIN = concat(utf8.encode('BLOCKCHAIN-CORE-STATE-LEAF'), Uint8Array.of(0x00, 0x01));
const NODE_DOMAIN = concat(utf8.encode('BLOCKCHAIN-CORE-STATE-NODE'), Uint8Array.of(0x00, 0x01));
const EMPTY = new Uint8Array(32);

const bit = (key, depth) => (key[depth >> 3] >> (7 - (depth & 7))) & 1;
const equal = (a, b) => a.length === b.length && a.every((v, i) => v === b[i]);
const asBytes = (value, length, what) => {
  const out = typeof value === 'string' ? fromHex(value) : new Uint8Array(value);
  if (out.length !== length) throw new Error(`${what} must be ${length} bytes`);
  return out;
};

export const leafHash = async (key, value) => sha256(concat(LEAF_DOMAIN, key, await sha256(value)));
export const nodeHash = (left, right) => sha256(concat(NODE_DOMAIN, left, right));

/** Decodes a 16-byte account value into BigInts. */
export function decodeValue(value) {
  const view = new DataView(value.buffer, value.byteOffset, 16);
  return { balance: view.getBigUint64(0, true), nonce: view.getBigUint64(8, true) };
}

/**
 * Verifies a proof (`{siblings: [hex], leaf: null | {key, value}}`) for `key` against `root`.
 * Returns `{exists: true, balance, nonce}` or `{exists: false}`; throws if the proof is invalid.
 */
export async function verifyStateProof(root, key, proof) {
  root = asBytes(root, 32, 'root');
  key = asBytes(key, 32, 'key');
  const siblings = proof.siblings.map((s) => asBytes(s, 32, 'sibling'));
  if (siblings.length > 256) throw new Error('proof path is longer than the key');
  let current = EMPTY;
  let value = null;
  if (proof.leaf) {
    const leafKey = asBytes(proof.leaf.key, 32, 'leaf key');
    const leafValue = asBytes(proof.leaf.value, 16, 'leaf value');
    if (equal(leafKey, key)) {
      value = leafValue;
    } else {
      for (let d = 0; d < siblings.length; d++) {
        if (bit(leafKey, d) !== bit(key, d)) throw new Error('the terminal account does not lie on the key path');
      }
    }
    current = await leafHash(leafKey, leafValue);
  }
  for (let d = siblings.length - 1; d >= 0; d--) {
    current = bit(key, d) ? await nodeHash(siblings[d], current) : await nodeHash(current, siblings[d]);
  }
  if (!equal(current, root)) throw new Error('proof does not match the state root');
  return value ? { exists: true, ...decodeValue(value) } : { exists: false };
}

/**
 * Checks a `/state-proof` response end to end: the header hashes to `tip_hash`, meets its own
 * target, commits to `state_root`, and the proof ties `address` to that root. This proves the
 * account state against a header; it does not prove that the header is on the best chain
 * (that needs a header sync, which the browser does not do yet).
 */
export async function verifyAccountResponse(response, address) {
  if (response.address !== address) throw new Error('response is for another address');
  const headerHash = await sha256(headerBytes(response.header));
  if (hex(headerHash) !== response.tip_hash) throw new Error('header does not match tip_hash');
  if (!meetsTarget(headerHash, response.header.target)) throw new Error('header does not meet its proof-of-work target');
  if (hex(new Uint8Array(response.header.state_root)) !== response.state_root) throw new Error('state_root differs from the header');
  return verifyStateProof(response.state_root, address, response.proof);
}
