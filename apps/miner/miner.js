import { $, ageOf, el, setText } from '../shared/dom.js';
import { formatAge, formatCoins, formatDuration, formatNumber, formatRate } from '../shared/format.js';
import { createGlobe } from '../shared/globe.js';
import { atMostEvery, startShell, untilDone } from '../shared/shell.js';
import { createMiner, createRate } from './engine.js';

const REMEMBERED = 'weyachain-miner-address';
const globe = createGlobe($('#globe'), {
  // Beside the controls, or above them on a narrow window.
  frame: (width, height) => (width >= 832 ? { x: width * 0.66, y: height * 0.52, r: Math.min(width * 0.3, height * 0.43) } : { x: width / 2, y: height * 0.3, r: Math.min(width * 0.4, height * 0.165) }),
});

const { api, config } = await startShell('miner', { onEvent: (event) => { if (event.type === 'transaction') return; miner.onBlock(event); onNetworkBlock(); } });
const threads = $('#threads');
const address = $('#address');
const cores = navigator.hardwareConcurrency || 2;
threads.max = cores;
threads.value = Math.max(1, Math.floor(cores / 2));
const showThreads = () => setText($('#threads-value'), `${threads.value} of ${cores}`);
showThreads();
if (config.wallet) $('#wallet-link').href = config.wallet; else $('#wallet-link').replaceWith('wallet');
try { address.value = localStorage.getItem(REMEMBERED) ?? ''; } catch { /* storage is off */ }

let coin = null;
let state = { phase: 'stopped', hashes: 0, found: [], lost: 0, job: null, message: '' };
let measure = createRate();
let drawn = 0;

const miner = createMiner({
  api,
  makeWorker: () => new Worker(new URL('./worker.js', import.meta.url), { type: 'module' }),
  onChange: (next) => {
    const quick = next.phase === state.phase && next.found === state.found && next.lost === state.lost && next.job === state.job && next.message === state.message;
    state = next;
    // Progress arrives many times a second; the numbers change four times a second.
    if (!quick) draw();
  },
  onFound: () => {},
});

const PHASES = { stopped: 'Not mining', starting: 'Getting a block to work on', mining: 'Mining', waiting: 'Waiting for the network' };

function draw() {
  drawn = Date.now();
  const running = state.phase !== 'stopped';
  const perSecond = running ? measure(state.hashes, performance.now()) : 0;
  const { value, unit } = formatRate(perSecond);
  setText($('#rate'), value);
  setText($('#unit'), unit);
  document.body.classList.toggle('running', running);
  setText($('#toggle'), running ? 'Stop mining' : 'Start mining');
  address.readOnly = running;
  const [latest] = state.found;
  const news = running && latest && Date.now() - latest.at < 20_000 ? `You found block ${formatNumber(latest.height)}` : '';
  setText($('#state'), [news || PHASES[state.phase], state.message].filter(Boolean).join('. '));
  setText($('#job'), state.job ? formatNumber(state.job.height) : '–');
  setText($('#hashes'), formatNumber(state.hashes));
  setText($('#score'), `${formatNumber(state.found.length)}, ${formatNumber(state.lost)}`);
  // The chance of a hash is target / 2^256.
  const tries = state.job ? 2 ** 256 / Number(BigInt(`0x${state.job.header.target}`)) : 0;
  setText($('#expected'), tries && perSecond ? `about every ${formatDuration(Math.max(1, tries / perSecond))}` : '–');
  const list = $('#found');
  if (list.children.length !== Math.min(state.found.length, 50)) {
    const link = (block) => (config.explorer ? el('a', { href: `${config.explorer.replace(/\/$/, '')}/block/${block.hash}`, target: '_blank', rel: 'noopener' }, `Block ${formatNumber(block.height)}`) : `Block ${formatNumber(block.height)}`);
    list.replaceChildren(...state.found.slice(0, 50).map((block) => el('li', {}, link(block), ageOf(Math.floor(block.at / 1000), formatAge), el('span', { class: 'number' }, coin ? formatCoins(block.reward, coin) : ''))));
  }
}
setInterval(() => { if (state.phase !== 'stopped' && Date.now() - drawn > 240) draw(); }, 250);

$('#form').addEventListener('submit', (event) => {
  event.preventDefault();
  const error = $('#form .error');
  error.textContent = '';
  if (state.phase !== 'stopped') { miner.stop(); return; }
  const reward = address.value.trim().toLowerCase();
  if (reward.split(/\s+/).length > 3) { address.value = ''; error.textContent = 'Those look like wallet words. Never enter them here. The address is on the Receive page of your wallet.'; return; }
  if (!/^[0-9a-f]{64}$/.test(reward)) { error.textContent = 'An address has 64 characters, 0-9 and a-f. Your wallet shows it under Receive.'; address.focus(); return; }
  try { localStorage.setItem(REMEMBERED, reward); } catch { /* storage is off */ }
  measure = createRate();
  miner.start(reward, Number(threads.value));
});
threads.addEventListener('input', () => { showThreads(); miner.setThreads(Number(threads.value)); });

// The tip at the time of the first answer is no news.
let shownBlock;
const onNetworkBlock = atMostEvery(1500, () => refreshNetwork(true));
async function refreshNetwork(withPulse) {
  try {
    const view = await api.get('network');
    globe.show(view);
    const web = view.web_miners?.reduce((sum, item) => sum + item.count, 0) ?? 0;
    setText($('#network'), `${formatNumber(view.nodes.length + 1)} ${view.nodes.length ? 'nodes' : 'node'} in sight, ${formatNumber(web)} mining in a browser`);
    if (withPulse && shownBlock !== undefined && view.last_block && view.last_block.hash !== shownBlock) globe.pulse(view.last_block.place);
    shownBlock = view.last_block?.hash ?? shownBlock ?? null;
  } catch { /* the header shows the connection */ }
}
untilDone(async () => { coin = (await api.get('status')).coin; }, () => {});
refreshNetwork(false);
setInterval(() => { if (!document.hidden) refreshNetwork(false); }, 20_000);
draw();
