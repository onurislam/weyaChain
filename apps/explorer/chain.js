// What the explorer checks and decides without the page: tested in tests/web/explorer.test.js.
import { concat, fromHex, headerBytes, hex, meetsTarget, sha256 } from '../shared/tx-codec.js';

const utf8 = new TextEncoder();

/** What a search text can be. 64 hex characters may be a block, a transaction or an address. */
export function classify(text) {
  const query = text.trim().toLowerCase().replace(/^#/, '');
  if (/^\d{1,15}$/.test(query)) return { kind: 'height', value: Number(query) };
  if (/^[0-9a-f]{64}$/.test(query)) return { kind: 'hash', value: query };
  return null;
}

/** The page of the first thing that has this hash. An address always has a page. */
export async function resolveHash(api, hash) {
  const found = async (path) => {
    try { await api.get(path); return true; } catch (error) { if (error.status === 404 || error.status === 410) return error.status === 410; throw error; }
  };
  const [block, transaction] = await Promise.all([found(`block?hash=${hash}&offset=0`), found(`transaction?hash=${hash}`)]);
  if (block) return `/block/${hash}`;
  return transaction ? `/tx/${hash}` : `/address/${hash}`;
}

/**
 * Checks rows of `/blocks`, newest first: each hash belongs to its header and meets the header's
 * target, and each header names the one below it. Returns the first problem, or null.
 */
export async function checkBlocks(rows) {
  for (const [index, { header, hash }] of rows.entries()) {
    const digest = await sha256(headerBytes(header));
    if (hex(digest) !== hash) return `The hash of block ${header.index} does not match its content.`;
    // The genesis block is agreed on, not mined.
    if (header.index > 0 && !meetsTarget(digest, header.target)) return `Block ${header.index} does not have the work it claims.`;
    const below = rows[index + 1];
    if (below && (below.header.index !== header.index - 1 || hex(header.prev_hash) !== below.hash)) return `Block ${header.index} does not follow block ${below.header.index}.`;
  }
  return null;
}

/** The Merkle root of transactions known by their hashes. */
export async function merkleRootOf(hashes) {
  if (!hashes.length) return new Uint8Array(32);
  let layer = await Promise.all(hashes.map((hash) => sha256(concat(utf8.encode('WEYACHAIN-MERKLE-LEAF\0\x01'), fromHex(hash)))));
  while (layer.length > 1) {
    const pairs = [];
    for (let i = 0; i < layer.length; i += 2) pairs.push(sha256(concat(utf8.encode('WEYACHAIN-MERKLE-NODE\0\x01'), layer[i], layer[i + 1] ?? layer[i])));
    layer = await Promise.all(pairs);
  }
  return layer[0];
}

/** `/block/12` → `{ page: 'block', id: '12' }`. */
export function route(path) {
  const [page = '', id = ''] = path.replace(/^\/|\/$/g, '').split('/');
  return ['block', 'tx', 'address'].includes(page) && id ? { page, id } : { page: page ? 'missing' : 'front', id: '' };
}
