// A QR code for an address: version 5, error correction M, byte mode. That holds up to 84
// characters, and an address has 64, so nothing else is needed.
const SIZE = 37;
const DATA = 86;
const BLOCKS = 2;
const CORRECTION = 24;

const EXP = new Uint8Array(512);
const LOG = new Uint8Array(256);
for (let i = 0, value = 1; i < 255; i++) { EXP[i] = EXP[i + 255] = value; LOG[value] = i; value = (value << 1) ^ (value & 0x80 ? 0x11d : 0); }
const multiply = (a, b) => (a && b ? EXP[LOG[a] + LOG[b]] : 0);

function correction(data) {
  let generator = [1];
  for (let i = 0; i < CORRECTION; i++) {
    const next = new Array(generator.length + 1).fill(0);
    generator.forEach((factor, at) => { next[at] ^= factor; next[at + 1] ^= multiply(factor, EXP[i]); });
    generator = next;
  }
  const rest = [...data, ...new Array(CORRECTION).fill(0)];
  for (let i = 0; i < data.length; i++) { const factor = rest[i]; generator.forEach((item, at) => { rest[i + at] ^= multiply(item, factor); }); }
  return rest.slice(data.length);
}

function codewords(text) {
  const bytes = new TextEncoder().encode(text);
  if (bytes.length > DATA - 2) throw new Error('too long for this QR code');
  const bits = [4, 4, bytes.length, 8, ...[...bytes].flatMap((byte) => [byte, 8]), 0, 4];
  let binary = '';
  for (let i = 0; i < bits.length; i += 2) binary += bits[i].toString(2).padStart(bits[i + 1], '0');
  const data = binary.slice(0, DATA * 8).padEnd(Math.ceil(Math.min(binary.length, DATA * 8) / 8) * 8, '0').match(/.{8}/g).map((part) => Number.parseInt(part, 2));
  for (let pad = 0xec; data.length < DATA; pad ^= 0xec ^ 0x11) data.push(pad);
  const length = DATA / BLOCKS;
  const blocks = Array.from({ length: BLOCKS }, (_, i) => data.slice(i * length, (i + 1) * length));
  const checks = blocks.map(correction);
  const woven = (parts) => parts[0].flatMap((_, i) => parts.map((part) => part[i]));
  return [...woven(blocks), ...woven(checks)];
}

const MASKS = [(x, y) => (x + y) % 2, (x, y) => y % 2, (x) => x % 3, (x, y) => (x + y) % 3, (x, y) => (Math.floor(y / 2) + Math.floor(x / 3)) % 2, (x, y) => ((x * y) % 2) + ((x * y) % 3), (x, y) => (((x * y) % 2) + ((x * y) % 3)) % 2, (x, y) => (((x + y) % 2) + ((x * y) % 3)) % 2];

function draw(words, mask) {
  const grid = Array.from({ length: SIZE }, () => new Array(SIZE).fill(null));
  const square = (left, top, size, dark) => { for (let y = top; y < top + size; y++) for (let x = left; x < left + size; x++) if (grid[y]?.[x] !== undefined) grid[y][x] = dark; };
  for (const [x, y] of [[0, 0], [SIZE - 7, 0], [0, SIZE - 7]]) { square(x - 1, y - 1, 9, false); square(x, y, 7, true); square(x + 1, y + 1, 5, false); square(x + 2, y + 2, 3, true); }
  square(28, 28, 5, true); square(29, 29, 3, false); square(30, 30, 1, true);
  for (let i = 8; i < SIZE - 8; i++) grid[6][i] = grid[i][6] = i % 2 === 0;
  // Format: level M (00) and the mask, with its own error correction.
  let format = mask << 10;
  for (let i = 14; i >= 10; i--) if ((format >> i) & 1) format ^= 0x537 << (i - 10);
  format = ((mask << 10) | format) ^ 0x5412;
  for (let i = 0; i < 15; i++) {
    const dark = ((format >> i) & 1) === 1;
    grid[i < 6 ? i : i < 8 ? i + 1 : SIZE - 15 + i][8] = dark;
    grid[8][i < 8 ? SIZE - 1 - i : i === 8 ? 7 : 14 - i] = dark;
  }
  grid[SIZE - 8][8] = true;
  const bits = words.flatMap((word) => [7, 6, 5, 4, 3, 2, 1, 0].map((i) => (word >> i) & 1));
  let at = 0;
  for (let right = SIZE - 1, up = true; right > 0; right -= 2, up = !up) {
    if (right === 6) right = 5;
    for (let step = 0; step < SIZE; step++) for (const x of [right, right - 1]) {
      const y = up ? SIZE - 1 - step : step;
      if (grid[y][x] === null) grid[y][x] = ((bits[at++] ?? 0) === 1) !== (MASKS[mask](x, y) === 0);
    }
  }
  return grid;
}

/** The lower, the easier to scan: the four rules of the standard. */
function penalty(grid) {
  let total = 0;
  const lines = [...grid, ...grid.map((_, x) => grid.map((row) => row[x]))];
  for (const line of lines) {
    const text = line.map(Number).join('');
    for (const run of text.match(/0{5,}|1{5,}/g) ?? []) total += run.length - 2;
    for (let i = 0; i + 11 <= text.length; i++) if (['10111010000', '00001011101'].includes(text.slice(i, i + 11))) total += 40;
  }
  for (let y = 1; y < SIZE; y++) for (let x = 1; x < SIZE; x++) if (grid[y][x] === grid[y - 1][x] && grid[y][x] === grid[y][x - 1] && grid[y][x] === grid[y - 1][x - 1]) total += 3;
  const dark = grid.flat().filter(Boolean).length / SIZE ** 2;
  return total + Math.floor(Math.abs(dark - 0.5) * 20) * 10;
}

/** Rows of booleans, true is dark, without the quiet zone. */
export function qrCode(text) {
  const words = codewords(text);
  return MASKS.map((_, mask) => draw(words, mask)).reduce((best, grid) => (penalty(grid) < penalty(best) ? grid : best));
}

/** The dark squares as an SVG path in a space of 45 × 45, quiet zone included. */
export const qrPath = (text) => qrCode(text).flatMap((row, y) => row.map((dark, x) => (dark ? `M${x + 4} ${y + 4}h1v1h-1z` : ''))).join('');
