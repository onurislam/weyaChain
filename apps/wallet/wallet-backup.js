// Encrypted wallet backups: the wallet's 32-byte secret, AES-256-GCM, key from the password.
import { fromHex, hex } from '../shared/tx-codec.js';

const FORMAT = 'weyachain-wallet-backup-v2';
const RETIRED = ['weyachain-wallet-backup-v1', 'blockspace-wallet-backup-v1'];
const ITERATIONS = 310_000;

async function passwordKey(password, salt, usage) {
  const material = await crypto.subtle.importKey('raw', new TextEncoder().encode(password), 'PBKDF2', false, ['deriveKey']);
  return crypto.subtle.deriveKey({ name: 'PBKDF2', salt, iterations: ITERATIONS, hash: 'SHA-256' }, material, { name: 'AES-GCM', length: 256 }, false, [usage]);
}

export async function sealBackup(secret, address, password) {
  const salt = crypto.getRandomValues(new Uint8Array(16)); const iv = crypto.getRandomValues(new Uint8Array(12));
  const ciphertext = await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, await passwordKey(password, salt, 'encrypt'), secret);
  return { format: FORMAT, address, salt: hex(salt), iv: hex(iv), ciphertext: hex(ciphertext) };
}

/** The secret in a backup. The caller compares the address it gives with `payload.address`. */
export async function openBackup(payload, password) {
  if (RETIRED.includes(payload?.format)) throw new Error('This backup is from an earlier version of the network. Its key cannot make the quantum-safe signature that transfers need now, so it cannot be used here. Create a new wallet.');
  if (payload?.format !== FORMAT) throw new Error('This is not a WeyaChain wallet backup.');
  const key = await passwordKey(password, fromHex(payload.salt), 'decrypt');
  let secret;
  try { secret = new Uint8Array(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: fromHex(payload.iv) }, key, fromHex(payload.ciphertext))); }
  catch { throw new Error('Wrong password, or the file is damaged.'); }
  if (secret.length !== 32) throw new Error('The file is damaged.');
  return secret;
}
