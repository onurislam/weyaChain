// Writes tests/vectors/places.mmdb: a small MMDB file with the fields of DB-IP City Lite and
// invented places for private addresses, for tests and for a local network (docs/DEVNET.md).
import { writeFileSync } from 'node:fs';

const PLACES = [
  ['127.0.0.0/8', 'Reykjavik', 'Iceland', 'IS', 64.1466, -21.9426],
  ['10.213.7.10/32', 'Frankfurt am Main', 'Germany', 'DE', 50.1109, 8.6821],
  ['10.213.7.11/32', 'Istanbul', 'Türkiye', 'TR', 41.0082, 28.9784],
  ['10.213.7.12/32', 'São Paulo', 'Brazil', 'BR', -23.5558, -46.6396],
  ['10.213.7.13/32', 'Singapore', 'Singapore', 'SG', 1.3521, 103.8198],
  ['10.213.7.14/32', 'Toronto', 'Canada', 'CA', 43.6532, -79.3832],
  ['10.213.7.15/32', 'Nairobi', 'Kenya', 'KE', -1.2921, 36.8219],
  ['10.213.7.16/32', 'Wellington', 'New Zealand', 'NZ', -41.2866, 174.7756],
  ['10.213.7.17/32', 'Osaka', 'Japan', 'JP', 34.6937, 135.5023],
  ['10.213.7.1/32', 'Lisbon', 'Portugal', 'PT', 38.7223, -9.1393],
];

const sized = (type, size) => {
  const extended = type > 7;
  const head = [];
  let field = size;
  let extra = [];
  if (size >= 29) { field = 29; extra = [size - 29]; if (size >= 285) throw new Error('too long for this writer'); }
  head.push(((extended ? 0 : type) << 5) | field);
  if (extended) head.push(type - 7);
  return Buffer.from([...head, ...extra]);
};
const text = (value) => { const body = Buffer.from(value); return Buffer.concat([sized(2, body.length), body]); };
const double = (value) => { const body = Buffer.alloc(8); body.writeDoubleBE(value); return Buffer.concat([sized(3, 8), body]); };
const uint = (value, type) => { const bytes = []; for (let n = BigInt(value); n; n >>= 8n) bytes.unshift(Number(n & 255n)); return Buffer.concat([sized(type, bytes.length), Buffer.from(bytes)]); };
const map = (entries) => Buffer.concat([sized(7, entries.length), ...entries.flatMap(([key, value]) => [text(key), value])]);
const list = (items) => Buffer.concat([sized(11, items.length), ...items]);

// The search tree: IPv4 networks live under ::/96.
const root = [null, null];
const data = [];
let offset = 0;
for (const [network, city, country, code, lat, lon] of PLACES) {
  const names = (name) => ['names', map([['en', text(name)]])];
  const record = map([
    ['city', map([names(city)])],
    ['country', map([['iso_code', text(code)], names(country)])],
    ['location', map([['latitude', double(lat)], ['longitude', double(lon)]])],
  ]);
  const [address, length] = network.split('/');
  const bits = '0'.repeat(96) + address.split('.').map((part) => Number(part).toString(2).padStart(8, '0')).join('').slice(0, Number(length));
  let node = root;
  for (const bit of bits.slice(0, -1)) node = node[bit] ??= [null, null];
  node[bits.at(-1)] = { offset };
  data.push(record);
  offset += record.length;
}
const nodes = [];
(function number(node) { node.id = nodes.push(node) - 1; for (const child of node) if (Array.isArray(child)) number(child); })(root);
const tree = Buffer.alloc(nodes.length * 6);
nodes.forEach((node, index) => node.forEach((child, side) => {
  const value = child === null ? nodes.length : Array.isArray(child) ? child.id : nodes.length + 16 + child.offset;
  tree.writeUIntBE(value, index * 6 + side * 3, 3);
}));
const metadata = map([
  ['binary_format_major_version', uint(2, 5)], ['binary_format_minor_version', uint(0, 5)],
  ['build_epoch', uint(1766361600, 9)], ['database_type', text('WeyaChain-Test-City')],
  ['description', map([['en', text('Invented places for private addresses')]])],
  ['ip_version', uint(6, 5)], ['languages', list([text('en')])],
  ['node_count', uint(nodes.length, 6)], ['record_size', uint(24, 5)],
]);
const file = Buffer.concat([tree, Buffer.alloc(16), ...data, Buffer.from([0xab, 0xcd, 0xef]), Buffer.from('MaxMind.com'), metadata]);
writeFileSync(new URL('../tests/vectors/places.mmdb', import.meta.url), file);
console.log(`tests/vectors/places.mmdb: ${file.length} bytes, ${PLACES.length} networks`);
