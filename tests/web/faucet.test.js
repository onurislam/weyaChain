import assert from 'node:assert/strict';
import test from 'node:test';
import { createFaucet, incoming, refusalText } from '../../apps/wallet/faucet.js';

const account = (balance, pending = [], immature = 0) => ({ address: 'me', balance, immature, pending });
const to = (address, amount, from = 'faucet') => ({ to: address, from, amount });
/** An API whose faucet gives these answers, one after the other; the last one stays. */
function fake(...answers) {
  const api = { calls: 0, get: async (path) => {
    assert.equal(path, 'faucet');
    const answer = answers[Math.min(api.calls++, answers.length - 1)];
    if (answer instanceof Error) throw answer;
    return answer;
  } };
  return api;
}
const failure = (status) => Object.assign(new Error('no'), { status });
const full = { amount: 10, ready: true };

test('an empty wallet is offered coins, one with enough is not', async () => {
  const offers = (...args) => createFaucet(fake(full)).offers(account(...args));
  assert.equal(await offers(0), true);
  assert.equal(await offers(9), true);
  assert.equal(await offers(10), false);
  assert.equal(await offers(0, [to('me', 10)]), false, 'on the way already');
  assert.equal(await offers(0, [to('someone', 10, 'me')]), true);
  assert.equal(await offers(0, [], 50), true, 'rewards that cannot be spent yet');
  assert.equal(await offers(10n ** 18n), false);
});

test('coins to oneself are not incoming', () => {
  assert.equal(incoming(account(0, [to('me', 3), to('me', 4, 'me'), to('other', 5, 'me')])), 3n);
});

test('without a faucet nothing is offered, and nobody asks again', async () => {
  let now = 0;
  const api = fake(failure(404), full);
  const faucet = createFaucet(api, () => now);
  assert.equal(await faucet.offers(account(0)), false);
  now += 3_600_000;
  assert.equal(await faucet.offers(account(0)), false);
  assert.equal(api.calls, 1);
});

test('a faucet that cannot pay or answer is asked again after a minute', async () => {
  let now = 0;
  const api = fake({ amount: 10, ready: false, reason: 'filling up' }, failure(502), full);
  const faucet = createFaucet(api, () => now);
  assert.equal(await faucet.offers(account(0)), false);
  now += 59_000;
  assert.equal(await faucet.offers(account(0)), false);
  assert.equal(api.calls, 1);
  now += 1_000;
  assert.equal(await faucet.offers(account(0)), false, 'no answer');
  now += 60_000;
  assert.equal(await faucet.offers(account(0)), true);
  now += 60_000;
  assert.equal(await faucet.offers(account(10)), false);
  assert.equal(api.calls, 3, 'a wallet with coins needs no faucet');
});

test('a second look while the first is on its way gets the same answer', async () => {
  const api = fake(full);
  const faucet = createFaucet(api);
  assert.deepEqual(await Promise.all([faucet.offers(account(0)), faucet.offers(account(0))]), [true, true]);
  assert.equal(api.calls, 1);
});

test('a refusal says how long to wait', () => {
  const text = (retry_after) => refusalText(Object.assign(new Error('Not now.'), { body: { retry_after } }));
  assert.equal(text(1), 'Not now. Try again in 1 minute.');
  assert.equal(text(90), 'Not now. Try again in 2 minutes.');
  assert.equal(text(3600), 'Not now. Try again in 1 hour.');
  assert.equal(text(24_000), 'Not now. Try again in 7 hours.');
  assert.equal(text(86_400), 'Not now. Try again in 24 hours.');
  assert.equal(text(undefined), 'Not now.');
  assert.equal(refusalText(new Error('The network cannot be reached right now.')), 'The network cannot be reached right now.');
});
