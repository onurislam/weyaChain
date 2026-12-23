// The transactions listed under Activity: tested in tests/web/wallet.test.js.

/** The newest page is loaded again and again; older pages that were asked for stay below it. */
export function createHistory() {
  let rows = [];
  let next = null;
  const same = (a, b) => a.hash === b.hash && a.height === b.height;
  return {
    get rows() { return rows; },
    /** Where the next older page starts, or null. */
    get next() { return next; },
    /** Takes a first page of `/address`. */
    refresh(answer) {
      const fresh = answer.history ?? [];
      const last = fresh.at(-1);
      const at = last ? rows.findIndex((row) => same(row, last)) : -1;
      // Without a common row, or with nothing older than this page, only the page counts.
      if (at < 0 || !answer.next) { rows = fresh; next = answer.next; return; }
      const older = rows.slice(at + 1);
      rows = [...fresh, ...older];
      if (!older.length) next = answer.next;
    },
    /** Takes the page that was asked for with `cursor`, unless the list changed meanwhile. */
    older(cursor, answer) {
      if (cursor !== next) return;
      rows = [...rows, ...(answer.history ?? [])];
      next = answer.next;
    },
  };
}
