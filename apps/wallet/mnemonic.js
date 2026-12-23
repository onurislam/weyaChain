// The wallet's 32-byte secret as 24 words: BIP-39 for 256 bits, word list and checksum included.
// The words are the secret itself, not the seed that other wallets derive from such words, so
// words from another coin's wallet lead to a different account here.
import { sha256 } from '../shared/tx-codec.js';
import { WORDS } from './words.js';

const INDEX = new Map(WORDS.map((word, index) => [word, index]));

export async function toWords(secret) {
  if (secret.length !== 32) throw new Error('the secret must have 32 bytes');
  const bytes = [...secret, (await sha256(secret))[0]];
  const bits = bytes.map((byte) => byte.toString(2).padStart(8, '0')).join('');
  return bits.match(/.{11}/g).map((part) => WORDS[Number.parseInt(part, 2)]);
}

/** Reads what a person wrote. Throws with a sentence that says what is wrong. */
export async function fromWords(text) {
  const words = text.toLowerCase().normalize('NFKD').replace(/[\d.,;:)]+/g, ' ').trim().split(/\s+/).filter(Boolean);
  if (words.length !== 24) throw new Error(`A wallet has 24 words. There are ${words.length} here.`);
  const unknown = words.findIndex((word) => !INDEX.has(word));
  if (unknown >= 0) throw new Error(`Word ${unknown + 1}, "${words[unknown]}", is not in the word list. Check its spelling.`);
  const bits = words.map((word) => INDEX.get(word).toString(2).padStart(11, '0')).join('');
  const bytes = Uint8Array.from(bits.match(/.{8}/g), (part) => Number.parseInt(part, 2));
  const secret = bytes.slice(0, 32);
  if ((await sha256(secret))[0] !== bytes[32]) throw new Error('These words do not belong together. One is wrong or two have changed places.');
  return secret;
}
