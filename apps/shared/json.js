// JSON with whole numbers of any size. Amounts are u64, which a JavaScript number cannot hold
// above 2^53, so such numbers become BigInt on the way in and plain digits on the way out.
const MARK = '\uE000';
const LARGE = /([:[,]\s*)(\d{16,})(?=\s*[,}\]])/g;

export function parse(text) {
  const marked = text.replace(LARGE, `$1"${MARK}$2"`);
  if (marked === text) return JSON.parse(text);
  return JSON.parse(marked, (key, value) => {
    if (typeof value !== 'string' || value[0] !== MARK) return value;
    const number = BigInt(value.slice(1));
    return number > BigInt(Number.MAX_SAFE_INTEGER) ? number : Number(number);
  });
}

export function stringify(value) {
  const text = JSON.stringify(value, (key, item) => (typeof item === 'bigint' ? MARK + item : item));
  return text.replaceAll(new RegExp(`"${MARK}(\\d+)"`, 'g'), '$1');
}
