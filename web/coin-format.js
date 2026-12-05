export function formatUnits(units, decimals, symbol) {
  const value = BigInt(units);
  const places = Number(decimals);
  if (!Number.isInteger(places) || places < 0 || places > 18) throw new RangeError('decimals must be 0-18');
  const scale = 10n ** BigInt(places);
  const fraction = (value % scale).toString().padStart(places, '0');
  return `${value / scale}${places ? `.${fraction}` : ''} ${symbol}`;
}
