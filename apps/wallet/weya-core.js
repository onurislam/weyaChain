// Keys and signatures from the node's own Rust code (src/browser.rs), compiled to WebAssembly.
// scripts/build-wasm.sh builds weya-core.wasm. Used by the wallet, the tests and the live scripts.
import { concat, hex, le } from '../shared/tx-codec.js';

const utf8 = new TextEncoder();

async function read(url) {
  if (url.protocol === 'file:') return (await import('node:fs/promises')).readFile(url);
  const response = await fetch(url);
  if (!response.ok) throw new Error(`could not load the wallet module (HTTP ${response.status})`);
  return response.arrayBuffer();
}

export async function loadCore(url = new URL('./weya-core.wasm', import.meta.url)) {
  const { instance: { exports } } = await WebAssembly.instantiate(await read(url));
  const call = (name, input) => {
    const at = exports.weya_input(input.length);
    new Uint8Array(exports.memory.buffer, at, input.length).set(input);
    const length = exports[name]();
    if (length < 0) throw new Error('the wallet module refused the input');
    return new Uint8Array(exports.memory.buffer, exports.weya_output(), length).slice();
  };
  const bytes32 = (value, what) => { if (value.length !== 32) throw new Error(`${what} must be 32 bytes`); return value; };
  return {
    /** The address and public keys that belong to a wallet's 32-byte secret. */
    account(secret) {
      const out = call('weya_account', bytes32(secret, 'the wallet secret'));
      return { address: hex(out.subarray(0, 32)), publicKey: out.slice(32, 64), mldsaPublicKey: out.slice(64) };
    },
    /** `json` is the body for POST /transactions, as text because u64 amounts do not fit a JavaScript number. */
    signTransfer({ secret, chainId, protocolVersion, to, amount, fee, nonce }) {
      for (const value of [amount, fee, nonce]) if (BigInt(value) < 0n || BigInt(value) >= 1n << 64n) throw new Error('number out of range');
      const out = call('weya_sign_transfer', concat(bytes32(secret, 'the wallet secret'), bytes32(to, 'the recipient'), le(amount, 8), le(fee, 8), le(nonce, 8), le(protocolVersion, 4), utf8.encode(chainId)));
      return { hash: hex(out.subarray(0, 32)), json: new TextDecoder().decode(out.subarray(32)) };
    },
  };
}
