// What the four apps have in common: configuration, the way between them, the connection state.
import { createApi } from './api.js';
import { $, el, setText } from './dom.js';

const APPS = [['explorer', 'Explorer'], ['wallet', 'Wallet'], ['miner', 'Miner'], ['nodes', 'Nodes']];

/**
 * The one event stream of a tab. Browsers allow six connections per host over HTTP/1.1, for all
 * tabs together, so there is never a second one, and none in a hidden tab unless `whileHidden`.
 */
export function createLive(api, { onEvent, onState, whileHidden = false, page = document }) {
  let close = null;
  let watched = null;
  const hear = (event) => { if (event.type !== 'transaction') onEvent(event); else watched?.onEvent(event); };
  function open() {
    close?.();
    close = page.hidden && !whileHidden ? null : api.events(hear, onState, watched?.hash);
  }
  page.addEventListener('visibilitychange', () => { if (!whileHidden && page.hidden !== (close === null)) open(); });
  open();
  return {
    /** Also follows one transaction, in place of the one before. Returns a function that ends it. */
    watch(hash, task) {
      const mine = { hash, onEvent: task };
      watched = mine;
      open();
      return () => { if (watched === mine) watched = null; };
    },
  };
}

/** Loads the configuration, completes the header and follows the network. */
export async function startShell(app, { onEvent = () => {}, whileHidden } = {}) {
  const config = await fetch('/config.json').then((response) => response.json());
  const nav = $('.bar nav');
  nav.replaceChildren(...APPS.filter(([id]) => id === app || config[id]).map(([id, name]) => el('a', { href: id === app ? '/' : config[id], 'aria-current': id === app ? 'page' : undefined }, name)));
  const api = createApi(config.api);
  const link = $('.bar .link');
  const live = createLive(api, { onEvent, whileHidden, onState: (works) => {
    link.dataset.state = works ? 'live' : 'lost';
    setText(link, works ? 'Live' : 'Reconnecting');
  } });
  return { config, api, watch: live.watch };
}

/** Calls `task` at once, but when calls come quickly only once per `pause`, and once more at the end. */
export function atMostEvery(pause, task) {
  let timer = null;
  let again = false;
  const run = () => {
    timer = setTimeout(() => { timer = null; if (again) { again = false; run(); } }, pause);
    task();
  };
  return () => { if (timer === null) run(); else again = true; };
}

/** Runs `task` until it succeeds, tells `onError` in between, waits longer each time. */
export async function untilDone(task, onError) {
  for (let wait = 2000; ; wait = Math.min(wait * 2, 30_000)) {
    try { return await task(); } catch (error) { onError(error); }
    await new Promise((resolve) => setTimeout(resolve, wait));
  }
}
