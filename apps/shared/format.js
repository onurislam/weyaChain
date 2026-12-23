// Numbers, times and hashes as people read them.

/** `1234500000` with 6 decimals → `1,234.5`. */
export function formatAmount(units, decimals) {
  const value = BigInt(units);
  const scale = 10n ** BigInt(decimals);
  const whole = (value / scale).toLocaleString('en-US');
  const fraction = (value % scale).toString().padStart(decimals, '0').slice(0, decimals).replace(/0+$/, '');
  return decimals && fraction ? `${whole}.${fraction}` : whole;
}

export const formatCoins = (units, coin) => `${formatAmount(units, coin.decimals)} ${coin.symbol}`;

/** What a person typed as an amount, in the smallest unit. Throws with a sentence for the person. */
export function parseAmount(text, decimals) {
  const match = /^(\d+)(?:\.(\d*))?$|^\.(\d+)$/.exec(text.trim());
  if (!match) throw new Error('Enter a number such as 12.5, with a point and without separators.');
  const fraction = match[2] ?? match[3] ?? '';
  if (fraction.length > decimals) throw new Error(`Use at most ${decimals} digits after the point.`);
  const units = BigInt((match[1] ?? '0') + fraction.padEnd(decimals, '0'));
  if (units >= 1n << 64n) throw new Error('That is more than the network can hold.');
  return units;
}

export const formatNumber = (value) => Number(value).toLocaleString('en-US');
export const shortHash = (hash, size = 8) => (hash.length > size * 2 + 1 ? `${hash.slice(0, size)}…${hash.slice(-size)}` : hash);

export function formatBytes(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 ** 2) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / 1024 ** 2).toFixed(2)} MiB`;
}

export function formatRate(perSecond) {
  for (const [unit, size] of [['GH/s', 1e9], ['MH/s', 1e6], ['kH/s', 1e3]]) if (perSecond >= size) return { value: (perSecond / size).toFixed(2), unit };
  return { value: String(Math.round(perSecond)), unit: 'H/s' };
}

/** Seconds as the two largest units: `2 h 5 min`. */
export function formatDuration(seconds) {
  const parts = [];
  let rest = Math.max(0, Math.floor(seconds));
  for (const [unit, size] of [['d', 86400], ['h', 3600], ['min', 60], ['s', 1]]) {
    const count = Math.floor(rest / size);
    if (count || parts.length || size === 1) parts.push(`${count} ${unit}`);
    rest %= size;
    if (parts.length === 2) break;
  }
  return parts.filter((part, index) => index === 0 || !part.startsWith('0 ')).join(' ');
}

export const formatAge = (timestamp, now = Date.now() / 1000) => (now - timestamp < 3 ? 'just now' : `${formatDuration(now - timestamp).split(' ').slice(0, 2).join(' ')} ago`);
export const formatTime = (timestamp) => new Date(timestamp * 1000).toLocaleString('en-GB', { dateStyle: 'medium', timeStyle: 'medium' });

/** Addresses and hashes arrive as text or as arrays of 32 numbers. */
export const asHex = (value) => (typeof value === 'string' ? value : value.map((byte) => byte.toString(16).padStart(2, '0')).join(''));
