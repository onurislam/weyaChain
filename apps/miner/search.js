// The hash search in WebAssembly (src/search.rs, built by scripts/build-wasm.sh).
import { fromHex, headerBytes } from '../shared/tx-codec.js';

const NOTHING = (1n << 64n) - 1n;

async function read(url) {
  if (url.protocol === 'file:') return (await import('node:fs/promises')).readFile(url);
  const response = await fetch(url);
  if (!response.ok) throw new Error(`could not load the search module (HTTP ${response.status})`);
  return response.arrayBuffer();
}

export async function loadSearch(url = new URL('./weya-search.wasm', import.meta.url)) {
  const { instance: { exports } } = await WebAssembly.instantiate(await read(url));
  return {
    /** Takes the block header to solve. */
    prepare(header) {
      const at = exports.weya_search_input();
      const input = new Uint8Array(exports.memory.buffer, at, 193);
      input.set(headerBytes({ ...header, nonce: 0 }).subarray(0, 161));
      input.set(fromHex(header.target), 161);
      exports.weya_search_start();
    },
    /** The first nonce of `start .. start + count` that solves it, or null. */
    run(start, count) {
      const found = BigInt.asUintN(64, exports.weya_search_run(BigInt(start), count));
      return found === NOTHING ? null : found;
    },
  };
}
