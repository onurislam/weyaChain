// Hands transfers to the network without ever paying twice: tested in tests/web/wallet.test.js.

/**
 * An answer that gets lost may have been a success. Until the network says what became of a
 * transfer, asking for the same one again sends the same signed bytes, never a second transfer.
 */
export function createSender(api) {
  const unsettled = new Map();
  const nameOf = ({ from, to, amount, fee }) => [from, to, amount, fee].join();
  return {
    /** Transfers that the wallet lists have arrived: the next one like them is a new one. */
    seen(hashes) { for (const [name, signed] of unsettled) if (hashes.includes(signed.hash)) unsettled.delete(name); },
    /** `sign` gives `{ hash, json }` and is only asked if no equal transfer is open. */
    async send(transfer, sign) {
      const name = nameOf(transfer);
      if (!unsettled.has(name)) unsettled.set(name, await sign());
      const signed = unsettled.get(name);
      try { await api.post('transactions', signed.json); } catch (problem) {
        const known = await api.get(`transaction?hash=${signed.hash}`).then(() => true, (error) => (error.status === 404 ? false : null));
        const refused = problem.status >= 400 && problem.status < 500;
        if (known === false && refused) { unsettled.delete(name); throw problem; }
        if (!known) throw Object.assign(new Error('The network did not say whether the transfer arrived. You can press Send again: it is the same transfer and cannot be paid twice.'), { cause: problem });
      }
      unsettled.delete(name);
      return signed;
    },
  };
}
