import { $, el, setText } from '../shared/dom.js';
import { createGlobe } from '../shared/globe.js';
import { atMostEvery, startShell, untilDone } from '../shared/shell.js';
import { countries, minersText, rows, summary } from './view.js';

const globe = createGlobe($('#globe'), { interactive: true, labels: true, frame: (width, height) => ({ x: width / 2, y: height / 2, r: Math.min(width, height) * 0.42 }) });
let refresh = () => {};
const { api } = await startShell('nodes', { onEvent: () => refresh() });
const list = $('#list');
const filter = $('#country');
let view = null;
// The tip at the time of the first answer is no news.
let shownBlock;

function drawRow(row) {
  const known = row.place && row.place.lat !== null;
  return el('li', {}, el('button', { type: 'button', class: 'node', 'aria-disabled': known ? undefined : 'true', title: known ? 'Show on the globe' : undefined, onclick: () => { if (known) globe.turnTo(row.place); } },
    el('b', {}, row.name, row.own ? el('small', {}, ' this node') : null), el('span', { class: row.progress.late ? 'late' : 'ok' }, row.progress.text),
    el('span', {}, `${row.link}. ${row.version}`), el('span', {}, row.height)));
}

function draw() {
  const all = rows(view);
  setText($('#summary'), summary(all));
  setText($('#miners'), minersText(view.web_miners));
  const chosen = filter.value;
  const options = countries(all);
  if (chosen && !options.some((item) => item.code === chosen)) options.push({ code: chosen, country: filter.selectedOptions[0].dataset.name, count: 0 });
  const wanted = options.map((item) => `${item.code}${item.count}`).join();
  // Rebuilt only when it changes, or an open list would close.
  if (filter.dataset.shown !== wanted) {
    filter.replaceChildren(el('option', { value: '' }, 'All countries'), ...options.filter((item) => item.code).map((item) => el('option', { value: item.code, 'data-name': item.country }, `${item.country} (${item.count})`)));
    filter.value = chosen;
    filter.dataset.shown = wanted;
  }
  const visible = all.filter((row) => !chosen || row.code === chosen);
  // Focus stays on the same row while the numbers in it change.
  const focused = [...list.children].findIndex((item) => item.contains(document.activeElement));
  list.replaceChildren(...visible.map(drawRow));
  if (focused >= 0) list.children[focused]?.firstElementChild.focus({ preventScroll: true });
}
filter.addEventListener('change', () => { draw(); const first = rows(view).find((row) => row.code === filter.value); if (first) globe.turnTo(first.place); });

async function load() {
  view = await api.get('network');
  globe.show(view);
  draw();
  if (shownBlock !== undefined && view.last_block && view.last_block.hash !== shownBlock) globe.pulse(view.last_block.place);
  shownBlock = view.last_block?.hash ?? shownBlock ?? null;
}
refresh = atMostEvery(1500, () => load().catch(() => {}));
untilDone(load, (error) => setText($('#summary'), `${error.message} Trying again.`));
setInterval(() => { if (!document.hidden && view) refresh(); }, 10_000);
