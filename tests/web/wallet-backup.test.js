import assert from 'node:assert/strict';
import { openBackup, sealBackup } from '../../apps/wallet/wallet-backup.js';

const secret = crypto.getRandomValues(new Uint8Array(32));
const password = 'wallet test passphrase';
const backup = JSON.parse(JSON.stringify(await sealBackup(secret, 'ab'.repeat(32), password)));
assert.deepEqual(await openBackup(backup, password), secret);
assert.ok(!JSON.stringify(backup).includes(Buffer.from(secret).toString('hex')), 'the secret is not in the file');
await assert.rejects(openBackup(backup, 'another passphrase'), /Wrong password/);
const damaged = { ...backup, ciphertext: backup.ciphertext.replace(/^../, (byte) => (byte === '00' ? '01' : '00')) };
await assert.rejects(openBackup(damaged, password), /damaged/);
for (const format of ['weyachain-wallet-backup-v1', 'blockspace-wallet-backup-v1']) await assert.rejects(openBackup({ ...backup, format }, password), /earlier version.*new wallet/);
await assert.rejects(openBackup({ format: 'something' }, password), /not a WeyaChain/);
await assert.rejects(openBackup(null, password), /not a WeyaChain/);
console.log('Wallet backups round-trip; wrong passwords, damage and old formats are refused with a reason');
