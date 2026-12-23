import assert from 'node:assert/strict';
import { formatUnits } from '../coin-format.js';
assert.equal(formatUnits(1000000n, 6, 'WEYA'), '1.000000 WEYA');
assert.equal(formatUnits(1n, 6, 'WEYA'), '0.000001 WEYA');
assert.equal(formatUnits(42n, 0, 'CO'), '42 CO');
assert.throws(() => formatUnits(1n, 19, 'WEYA'), RangeError);
console.log('4 coin formatting assertions passed');
