// What the live scripts share: keys and signatures from the wallet's own module, and mining.
import { createHash } from 'node:crypto';
import { loadCore } from '../apps/wallet/weya-core.js';
import { headerBytes, hex, meetsTarget, merkleRoot, txHash } from '../apps/shared/tx-codec.js';

const core = await loadCore();
export { hex };

/** The devnet's funded account (see genesis.json). */
export const FAUCET_SECRET = Buffer.alloc(32, 42);

export function keypair(secret) {
  return { secret, address: Buffer.from(core.account(secret).address, 'hex') };
}

/** A signed transfer as the API takes it. `status` is the answer of /status. */
export function signedTx(from, to, amount, nonce, status) {
  return JSON.parse(core.signTransfer({ secret: from.secret, chainId: status.chain_id, protocolVersion: status.protocol_version, to: to.address, amount, fee: status.min_fee, nonce }).json);
}

export const hashOf = async (tx) => hex(await txHash(tx));

/** Solves a /mining-job answer. */
export async function mine(job) {
  const block = { header: { ...job.header, merkle_root: [...await merkleRoot(job.transactions)] }, transactions: job.transactions };
  for (let nonce = 0; nonce < 10_000_000; nonce++) {
    block.header.nonce = nonce;
    const hash = createHash('sha256').update(headerBytes(block.header)).digest();
    if (meetsTarget(hash, block.header.target)) return { block, hash: hash.toString('hex'), nonce };
  }
  throw new Error('PoW search exceeded the limit');
}
