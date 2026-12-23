// The public API as the apps use it.
import { parse, stringify } from './json.js';

const TIMEOUT = 15_000;
const RETRY = 5_000;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export class ApiError extends Error {
  constructor(message, status, body) { super(message); this.status = status; this.body = body; }
}

/** `base` is the address of the API including its version, for example `https://api.example/v1/`. */
export function createApi(base) {
  const root = base.endsWith('/') ? base : `${base}/`;

  async function call(path, options, attempt = 0) {
    let response;
    let text;
    try {
      response = await fetch(root + path, { ...options, signal: AbortSignal.timeout(TIMEOUT) });
      text = await response.text();
    } catch (cause) {
      // A moment without network, as when a phone changes its connection. Only for reading.
      if (!options.method && attempt === 0) { await sleep(400); return call(path, options, 1); }
      throw Object.assign(new ApiError('The network cannot be reached right now.', 0), { cause });
    }
    if (response.status === 429 && attempt < 2) {
      await sleep(1000 * (attempt + 1));
      return call(path, options, attempt + 1);
    }
    let body = {};
    try { body = parse(text); } catch { /* a proxy's error page */ }
    if (!response.ok) throw new ApiError(body.error || `The network answered with an error (${response.status}).`, response.status, body);
    return body;
  }

  return {
    get: (path) => call(path, {}),
    /** `value` is an object, or text that already is JSON. */
    post: (path, value) => call(path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: typeof value === 'string' ? value : stringify(value) }),
    /**
     * Follows new blocks, and one transaction if `tx` is given. `onState` hears `true` when the
     * stream works and `false` when it does not. Returns a function that ends it.
     */
    events(onEvent, onState = () => {}, tx = '') {
      let source;
      let timer;
      const open = () => {
        source = new EventSource(`${root}events${tx ? `?tx=${tx}` : ''}`);
        source.onopen = () => onState(true);
        source.onerror = () => {
          onState(false);
          // The browser retries lost connections itself, but gives up on an error answer.
          if (source.readyState === EventSource.CLOSED) timer = setTimeout(open, RETRY);
        };
        for (const type of ['block', 'reorg', 'transaction']) source.addEventListener(type, ({ data }) => onEvent({ type, ...parse(data) }));
      };
      open();
      return () => { clearTimeout(timer); source.close(); };
    },
  };
}
