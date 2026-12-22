// The wallet kept on this device: the encrypted backup of wallet-backup.js in the browser's
// storage. The secret itself is only in memory, and only while the wallet is unlocked.
import { openBackup, sealBackup } from './wallet-backup.js';

const KEY = 'weyachain-wallet';

export const MIN_PASSWORD = 10;

/** `storage` is localStorage; `addressOf` gives the address of a secret. */
export function createVault(storage, addressOf) {
  let secret = null;
  const stored = () => { try { return JSON.parse(storage.getItem(KEY)); } catch { return null; } };
  const lock = () => { secret?.fill(0); secret = null; };
  const vault = {
    /** The address of the wallet on this device, or null. */
    get address() { return stored()?.address ?? null; },
    get unlocked() { return secret !== null; },
    /** The encrypted wallet, which is also the backup file. */
    get backup() { return stored(); },
    /** Stores a wallet and unlocks it. Another wallet on the device is never replaced silently. */
    async create(newSecret, password) {
      if (stored()) throw new Error('There already is a wallet on this device. Remove it first.');
      if (password.length < MIN_PASSWORD) throw new Error(`Use at least ${MIN_PASSWORD} characters.`);
      const payload = await sealBackup(newSecret, addressOf(newSecret), password);
      // Someone may have made one in another tab meanwhile.
      if (stored()) throw new Error('There already is a wallet on this device. Remove it first.');
      try { storage.setItem(KEY, JSON.stringify(payload)); } catch { throw new Error('This browser does not let the page store the wallet. Private windows and full storage do this.'); }
      if (storage.getItem(KEY) !== JSON.stringify(payload)) throw new Error('This browser did not keep the wallet.');
      lock();
      secret = Uint8Array.from(newSecret);
    },
    async unlock(password) {
      const payload = stored();
      if (!payload) throw new Error('There is no wallet on this device.');
      const opened = await openBackup(payload, password).catch((error) => { throw /Wrong password/.test(error.message) ? new Error('That is not the password of this wallet.') : error; });
      if (addressOf(opened) !== payload.address) throw new Error('The stored wallet is damaged. Restore it from its 24 words.');
      lock();
      secret = opened;
    },
    lock,
    /** Lends the secret to `task`; there is no way to take it along by accident. */
    use(task) {
      if (!secret) throw new Error('The wallet is locked.');
      return task(secret);
    },
    remove() { lock(); storage.removeItem(KEY); },
  };
  return vault;
}

/** The secret in a backup file of this or an earlier version of the wallet. */
export async function secretFromFile(text, password, addressOf) {
  let payload;
  try { payload = JSON.parse(text); } catch { throw new Error('This is not a WeyaChain wallet backup.'); }
  const secret = await openBackup(payload, password);
  if (addressOf(secret) !== payload.address) throw new Error('The file is damaged: its key does not belong to its address.');
  return secret;
}
