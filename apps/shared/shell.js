// What the four apps have in common: configuration, the way between them, the connection state.
import { createApi } from './api.js';
import { $, el, setText } from './dom.js';

const APPS = [['explorer', 'Explorer'], ['wallet', 'Wallet'], ['miner', 'Miner'], ['nodes', 'Nodes']];

/** Loads the configuration, completes the header and follows the network. */
export async function startShell(app, { onEvent = () => {} } = {}) {
  const config = await fetch('/config.json').then((response) => response.json());
  const nav = $('.bar nav');
  nav.replaceChildren(...APPS.filter(([id]) => id === app || config[id]).map(([id, name]) => el('a', { href: id === app ? '/' : config[id], 'aria-current': id === app ? 'page' : undefined }, name)));
  const api = createApi(config.api);
  const link = $('.bar .link');
  api.events(onEvent, (works) => {
    link.dataset.state = works ? 'live' : 'lost';
    setText(link, works ? 'Live' : 'Reconnecting');
  });
  return { config, api };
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
