// Decides what is mined: gets jobs, hands them to the workers, posts what they find. It knows
// nothing about the page, so tests/web/miner.test.js can run it with stand-ins.
import { headerBytes, hex, merkleRoot, sha256 } from '../shared/tx-codec.js';

/** New transactions and the time enter the job at least this often. */
const REFRESH = 30_000;
const RETRY = 3_000;
const POST_ATTEMPTS = 5;
/** Nonces stay below 2^53, so that every JSON reader gets them right. */
const SPAN = 2 ** 46;

/**
 * `api` is that of shared/api.js, `makeWorker` gives a new worker, `onChange` hears the state
 * after each change: { phase, job, found, lost, hashes, message }. Phases are `stopped`,
 * `starting`, `mining` and `waiting` (no job because the network does not answer).
 */
export function createMiner({ api, makeWorker, onChange, onFound = () => {}, later = setTimeout, cancel = clearTimeout }) {
  let state = { phase: 'stopped', job: null, found: [], lost: 0, hashes: 0, message: '' };
  let workers = [];
  let address = '';
  let run = 0;
  let request = 0;
  let timer;
  /** Jobs by id whose finds still count: all that build on the same block as the current one. */
  const jobs = new Map();
  /** The blocks that something found is being posted on top of. */
  const posting = new Set();
  const parentOf = (job) => hex(job.header.prev_hash);
  const change = (part) => { state = { ...state, ...part }; onChange(state); };

  function schedule(delay) { cancel(timer); const mine = run; timer = later(() => { if (mine === run) nextJob(); }, delay); }

  async function nextJob() {
    const mine = run;
    const number = ++request;
    const current = () => mine === run && number === request;
    try {
      const answer = await api.get(`mining-job?address=${address}`);
      const root = await merkleRoot(answer.transactions);
      if (!current()) return;
      const job = { id: number, height: answer.header.index, header: { ...answer.header, merkle_root: [...root] }, transactions: answer.transactions };
      // A worker may still finish a round on the job before, and a find there is as good.
      for (const [id, old] of jobs) if (parentOf(old) !== parentOf(job)) jobs.delete(id);
      jobs.set(job.id, job);
      change({ phase: 'mining', job, message: '' });
      for (const [index, worker] of workers.entries()) worker.postMessage({ type: 'job', id: job.id, header: job.header, start: index * SPAN + Math.floor(Math.random() * (SPAN / 2)) });
      schedule(REFRESH);
    } catch (error) {
      if (!current()) return;
      // The old job stays valid until another block arrives.
      change({ phase: state.job ? 'mining' : 'waiting', message: error.message });
      schedule(RETRY);
    }
  }

  async function post(job, nonce) {
    const mine = run;
    const parent = parentOf(job);
    posting.add(parent);
    const block = { header: { ...job.header, nonce }, transactions: job.transactions };
    const won = (hash) => {
      const entry = { height: job.height, hash, reward: job.transactions[0].amount, at: Date.now() };
      change({ found: [entry, ...state.found] });
      onFound(entry);
    };
    for (let attempt = 1; ; attempt++) {
      try {
        const answer = await api.post('blocks', block);
        if (mine !== run) return;
        won(answer.tip_hash);
        break;
      } catch (error) {
        if (mine !== run) return;
        // The place is taken: by this very block if an earlier answer got lost.
        const taken = error.status === 409 && error.body?.current_tip;
        const own = taken && hex(await sha256(headerBytes(block.header)));
        if (mine !== run) return;
        if (taken && taken === own) { won(own); break; }
        if (error.status === 400 || error.status === 409) { change({ lost: state.lost + 1 }); break; }
        if (attempt === POST_ATTEMPTS) { change({ lost: state.lost + 1, message: error.message }); break; }
        await new Promise((resolve) => later(resolve, 500 * attempt));
      }
    }
    if (mine !== run) return;
    posting.delete(parent);
    for (const [id, old] of jobs) if (parentOf(old) === parent) jobs.delete(id);
    nextJob();
  }

  function onMessage({ data }) {
    if (state.phase === 'stopped') return;
    if (data.type === 'progress') change({ hashes: state.hashes + data.hashes });
    const job = data.type === 'found' && jobs.get(data.id);
    if (job && !posting.has(parentOf(job))) post(job, data.nonce);
    if (data.type === 'failed') { stop(); change({ message: data.message }); }
  }

  function setThreads(count) {
    while (workers.length > count) workers.pop().terminate();
    while (workers.length < count) {
      const worker = makeWorker();
      worker.onmessage = onMessage;
      worker.onerror = () => onMessage({ data: { type: 'failed', message: 'This browser could not start the hash search.' } });
      const index = workers.push(worker) - 1;
      if (state.job) worker.postMessage({ type: 'job', id: state.job.id, header: state.job.header, start: index * SPAN + Math.floor(Math.random() * (SPAN / 2)) });
    }
  }

  function stop() {
    run++;
    cancel(timer);
    jobs.clear();
    posting.clear();
    setThreads(0);
    change({ phase: 'stopped', job: null });
  }

  return {
    start(reward, threads) {
      if (state.phase !== 'stopped') return;
      address = reward;
      run++;
      change({ phase: 'starting', job: null, message: '' });
      setThreads(threads);
      nextJob();
    },
    stop,
    setThreads(count) { if (state.phase !== 'stopped') setThreads(count); },
    /** A block arrived somewhere: the current job is worthless if it was not built on it. */
    onBlock({ hash }) { if (state.phase !== 'stopped' && !(state.job && hex(state.job.header.prev_hash) === hash)) nextJob(); },
  };
}

/** Hashes per second over the last seconds, from the running total. */
export function createRate(window = 6_000) {
  let samples = [];
  return (total, now) => {
    samples = [...samples.filter((sample) => now - sample.now <= window), { total, now }];
    const [first] = samples;
    return now - first.now < 500 ? 0 : ((total - first.total) * 1000) / (now - first.now);
  };
}
