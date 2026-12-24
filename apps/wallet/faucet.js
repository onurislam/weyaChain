// Test coins for an empty wallet: tested in tests/web/faucet.test.js.

const ASK_AGAIN = 60_000;

/** Coins that wait for a block on their way to this account. */
export const incoming = (account) => account.pending.filter((tx) => tx.to === account.address && tx.from !== account.address).reduce((sum, tx) => sum + BigInt(tx.amount), 0n);

const hasEnough = (faucet, account) => BigInt(account.balance) + incoming(account) >= BigInt(faucet.amount);

/** `account` is an answer of `/address`. */
export function createFaucet(api, clock = Date.now) {
  let known = null;
  let asked = -Infinity;
  let missing = false;
  let answer = null;
  return {
    /** Whether to offer coins to this account. A network without a faucet is asked only once. */
    async offers(account) {
      if (missing || (known && hasEnough(known, account))) return false;
      if (clock() - asked >= ASK_AGAIN) {
        asked = clock();
        answer = api.get('faucet').then((faucet) => { known = faucet; }, (error) => { known = null; missing = error.status === 404; });
      }
      await answer;
      return known !== null && known.ready && !hasEnough(known, account);
    },
  };
}

/** What to tell somebody whose request failed with this error of the API. */
export function refusalText(error) {
  const seconds = error.body?.retry_after;
  if (!seconds) return error.message;
  const [count, unit] = seconds < 3600 ? [Math.ceil(seconds / 60), 'minute'] : [Math.ceil(seconds / 3600), 'hour'];
  return `${error.message} Try again in ${count} ${unit}${count === 1 ? '' : 's'}.`;
}
