// One mining thread. It searches in short rounds and looks for a new job between them.
import { loadSearch } from './search.js';

const ROUND = 60;
let job = null;
let next = 0;
let count = 50_000;
let search;

const channel = new MessageChannel();
const again = () => channel.port2.postMessage(0);
let waiting = false;

function round() {
  waiting = false;
  if (!job) return;
  const started = performance.now();
  const nonce = search.run(next, count);
  const spent = Math.max(performance.now() - started, 0.1);
  const done = nonce === null ? count : Number(nonce) - next + 1;
  postMessage({ type: 'progress', hashes: done });
  next += done;
  if (nonce !== null) { postMessage({ type: 'found', id: job.id, nonce: Number(nonce) }); job = null; return; }
  count = Math.max(1_000, Math.min(5_000_000, Math.round((count * ROUND) / spent)));
  waiting = true;
  again();
}
channel.port1.onmessage = round;

const ready = loadSearch().then((loaded) => { search = loaded; }).catch((error) => postMessage({ type: 'failed', message: error.message }));
onmessage = async ({ data }) => {
  await ready;
  if (!search) return;
  job = data;
  next = data.start;
  search.prepare(data.header);
  if (!waiting) { waiting = true; again(); }
};
