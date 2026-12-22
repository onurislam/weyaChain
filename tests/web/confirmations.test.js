import assert from 'node:assert/strict';
import { confirmationLabel } from '../../apps/shared/confirmations.js';

assert.equal(confirmationLabel('pending', 0, 10), 'Pending');
assert.equal(confirmationLabel('confirmed', 1, 10), '1/10 confirmations');
assert.equal(confirmationLabel('confirmed', 3, 10), '3/10 confirmations');
assert.equal(confirmationLabel('confirmed', 10, 10), 'Confirmed');
assert.equal(confirmationLabel('confirmed', 250, 10), 'Confirmed');
assert.equal(confirmationLabel('unknown', 0, 10), 'Not found: dropped or replaced');
console.log('6 confirmation label assertions passed');
