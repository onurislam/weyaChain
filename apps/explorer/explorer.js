import { $, ageOf, copyButton, el, setText } from '../shared/dom.js';
import { asHex, formatAge, formatBytes, formatCoins, formatNumber, formatTime, shortHash } from '../shared/format.js';
import { atMostEvery, startShell, untilDone } from '../shared/shell.js';
import { hex, targetBits, txHash } from '../shared/tx-codec.js';
import { confirmationLabel } from '../shared/confirmations.js';
import { checkBlocks, classify, merkleRootOf, resolveHash, route } from './chain.js';

const FULL_BLOCK = 2 * 1024 * 1024;
const ON_THE_CHAIN = 14;
const main = $('#main');
const { page, id } = route(location.pathname);
document.body.classList.toggle('inner', page !== 'front');
let onEvent = () => {};
const { api, watch } = await startShell('explorer', { onEvent: (event) => onEvent(event) });

$('#search').addEventListener('submit', async (event) => {
  event.preventDefault();
  const error = $('#search-error');
  error.textContent = '';
  const query = classify($('#query').value);
  if (!query) { error.textContent = 'Enter a block height, or a hash or address of 64 characters (0-9, a-f).'; return; }
  if (query.kind === 'height') { location.assign(`/block/${query.value}`); return; }
  try { location.assign(await resolveHash(api, query.value)); } catch (problem) { error.textContent = problem.message; }
});

// ---- parts -------------------------------------------------------------------------------------

const hashLink = (kind, hash, size) => el('a', { href: `/${kind}/${hash}`, class: 'mono', title: hash }, shortHash(hash, size));
const whole = (hash, what, href) => [el(href ? 'a' : 'span', { class: 'mono', href }, hash), ' ', copyButton(hash, what)];
const facts = (rows) => el('dl', { class: 'facts' }, rows.filter(Boolean).map(([name, ...value]) => el('div', {}, el('dt', {}, name), el('dd', {}, ...value))));
const check = (text) => el('p', { class: 'check', role: 'status' }, text);
const settle = (node, ok, text) => { node.dataset.ok = ok ? 'yes' : 'no'; setText(node, text); };
const notice = (title, text, ...more) => main.replaceChildren(el('div', { class: 'title' }, el('h1', {}, title)), el('div', { class: 'notice' }, el('p', {}, text), ...more));

function table(caption, heads, rows) {
  const row = (cells) => el('tr', {}, cells.map((cell, index) => el(index ? 'td' : 'th', { scope: index ? undefined : 'row', 'data-label': heads[index].name, class: [heads[index].right && 'right', cell === '' && 'none'].filter(Boolean).join(' ') || undefined }, cell === '' ? 'not kept' : cell)));
  const body = el('tbody', {}, rows.map(row));
  return { add: (more) => body.append(...more.map(row)), replace: (all) => body.replaceChildren(...all.map(row)), node: el('div', { class: 'table' }, el('table', {}, el('caption', { class: 'sr-only' }, caption), el('thead', {}, el('tr', {}, heads.map((head) => el('th', { scope: 'col', class: head.right ? 'right' : undefined }, head.name)))), body)) };
}

const KINDS = { transfer: 'Transfer', coinbase: 'Block reward', genesis: 'Genesis allocation' };
const party = (tx, side) => (side === 'from' && tx.type !== 'transfer' ? el('span', { class: 'quiet' }, KINDS[tx.type] ?? tx.type) : hashLink('address', asHex(tx[side])));

/** Loads until it works. An answer such as "not found" ends the attempts and is the page. */
async function load(task, missing) {
  return untilDone(async () => {
    try { return { value: await task() }; } catch (error) {
      if ([400, 404, 410].includes(error.status)) { missing(error); return {}; }
      throw error;
    }
  }, (error) => notice('Waiting for the network', `${error.message} This page tries again by itself.`));
}

// ---- pages -------------------------------------------------------------------------------------

async function frontPage() {
  const chain = el('ol', { class: 'chain', 'aria-label': 'Newest blocks', tabindex: '0' });
  const verdict = check('Checking the newest blocks');
  const blocks = table('Blocks, newest first', [{ name: 'Block' }, { name: 'Age' }, { name: 'Transactions', right: true }, { name: 'Size', right: true }, { name: 'Hash', right: true }], []);
  const older = el('button', { type: 'button', class: 'button' }, 'Older blocks');
  const pool = el('ul', { class: 'pool' });
  const poolTitle = el('h2', {}, 'Waiting for a block');
  const rowOf = ({ header, hash, transactions, size }) => [el('a', { href: `/block/${header.index}` }, formatNumber(header.index)), ageOf(header.timestamp, formatAge), transactions ?? '', size === null ? '' : formatBytes(size), hashLink('block', hash)];
  let rows = [];
  let next = null;
  let status;

  function drawChain(previousTip) {
    chain.replaceChildren(...rows.slice(0, ON_THE_CHAIN).map(({ header, transactions, size }) => el('li', { class: previousTip !== undefined && header.index > previousTip ? 'new' : undefined },
      el('a', { class: 'tile', href: `/block/${header.index}`, style: { '--full': `${Math.min(100, (100 * (size ?? 0)) / FULL_BLOCK).toFixed(1)}%` } },
        el('b', {}, formatNumber(header.index)), el('span', {}, transactions === null ? 'not kept' : `${transactions} ${transactions === 1 ? 'transaction' : 'transactions'}`), el('span', {}, ageOf(header.timestamp, formatAge))))));
  }

  async function refreshBlocks() {
    const answer = await api.get('blocks');
    const previousTip = rows[0]?.header.index;
    if (rows[0]?.hash === answer.blocks[0]?.hash) return;
    // A reload keeps the older pages only while they still follow the new ones.
    const lowest = answer.blocks.at(-1);
    const kept = rows.filter((row) => row.header.index < lowest.header.index);
    const joined = kept.length && hex(lowest.header.prev_hash) === kept[0].hash;
    rows = joined ? [...answer.blocks, ...kept] : answer.blocks;
    if (!joined) next = answer.next;
    drawChain(previousTip);
    blocks.replace(rows.map(rowOf));
    older.hidden = next === null;
    await verify();
  }
  async function verify() {
    const checked = rows;
    const problem = await checkBlocks(checked);
    if (checked === rows) settle(verdict, !problem, problem ?? `Your browser checked the work and the links of the newest ${rows.length} blocks.`);
  }
  async function refreshPool() {
    const answer = await api.get('pending?signatures=0');
    const count = status.pending_transactions;
    setText(poolTitle, count ? `${formatNumber(count)} waiting for a block` : 'Waiting for a block');
    pool.replaceChildren(...answer.transactions.slice(-12).reverse().map((tx) => el('li', {}, hashLink('tx', tx.hash), el('span', { class: 'number' }, formatCoins(tx.amount, status.coin)))));
    if (!answer.transactions.length) pool.append(el('li', { class: 'empty' }, 'No transfer is waiting right now.'));
  }
  async function refresh() { status = await api.get('status'); await Promise.all([refreshBlocks(), refreshPool()]); }
  older.addEventListener('click', async () => {
    older.disabled = true;
    try {
      const answer = await api.get(`blocks?before=${next}`);
      if (answer.blocks[0] && hex(rows.at(-1).header.prev_hash) === answer.blocks[0].hash) { rows = [...rows, ...answer.blocks]; next = answer.next; blocks.add(answer.blocks.map(rowOf)); await verify(); } else { rows = []; await refreshBlocks(); }
      older.hidden = next === null;
    } catch (error) { settle(verdict, false, error.message); }
    older.disabled = false;
  });

  await untilDone(refresh, (error) => notice('Waiting for the network', `${error.message} This page tries again by itself.`));
  main.replaceChildren(el('h1', { class: 'sr-only' }, 'WeyaChain Explorer'), chain, el('div', { class: 'columns' }, el('section', {}, el('h2', {}, 'Blocks'), verdict, blocks.node, el('p', { class: 'more' }, older)), el('section', {}, poolTitle, pool)));
  const quietly = atMostEvery(1500, () => refresh().catch(() => {}));
  onEvent = quietly;
  setInterval(() => { if (!document.hidden) quietly(); }, 10_000);
}

async function blockPage() {
  const query = classify(id);
  if (!query) return notice('No such block', 'A block has a height or a hash of 64 characters.');
  const path = `block?${query.kind}=${query.value}`;
  const { value } = await load(() => Promise.all([api.get(`${path}&offset=0`), api.get('status')]), (error) => {
    if (error.status === 410) notice('Block not kept', 'This node has deleted the transactions of old blocks to save space.');
    else notice('No such block', query.kind === 'height' ? `Block ${formatNumber(query.value)} does not exist yet, or not on this node.` : 'No block of the chain has this hash. It may have lost against a competing block.', el('a', { href: '/' }, 'See the newest blocks'));
  });
  if (!value) return;
  const [block, { coin }] = value;
  const { header } = block;
  document.title = `Block ${header.index} · WeyaChain Explorer`;
  const verdict = check('Checking this block');
  const list = table('Transactions of this block', [{ name: 'Transaction' }, { name: 'From' }, { name: 'To' }, { name: 'Amount', right: true }], []);
  const rowOf = (tx) => [hashLink('tx', tx.hash), party(tx, 'from'), party(tx, 'to'), formatCoins(tx.amount, coin)];
  list.add(block.transactions.map(rowOf));
  let next = block.next;
  let shown = block.transactions.length;
  const count = el('p', { class: 'quiet', role: 'status' });
  const more = el('button', { type: 'button', class: 'button', onclick: async () => {
    more.disabled = true;
    try {
      const answer = await api.get(`block?hash=${block.hash}&offset=${next}`);
      list.add(answer.transactions.map(rowOf));
      shown += answer.transactions.length;
      next = answer.next;
      tally();
    } catch (error) { setText(count, error.message); }
    more.disabled = false;
  } }, 'Show more');
  const tally = () => { setText(count, `${formatNumber(shown)} of ${formatNumber(block.total)} shown`); more.hidden = next === null; };
  tally();
  main.replaceChildren(
    el('div', { class: 'title' }, el('h1', {}, `Block ${formatNumber(header.index)}`), el('span', { class: 'quiet' }, ageOf(header.timestamp, formatAge)),
      el('nav', { class: 'steps', 'aria-label': 'Neighbouring blocks' }, header.index > 0 && el('a', { href: `/block/${header.index - 1}` }, 'Previous'), block.confirmations > 1 && el('a', { href: `/block/${header.index + 1}` }, 'Next'))),
    verdict,
    facts([
      ['Hash', ...whole(block.hash, 'block hash')],
      ['Follows', header.index ? whole(asHex(header.prev_hash), 'hash of the previous block', `/block/${asHex(header.prev_hash)}`) : 'nothing, this is the first block'].flat(),
      ['Time', formatTime(header.timestamp)],
      ['Confirmations', formatNumber(block.confirmations)],
      ['Size', `${formatBytes(block.size)}, ${(100 * block.size / FULL_BLOCK).toFixed(1)}% of the limit`],
      ['Difficulty', `about ${formatNumber(2 ** targetBits(header.target))} hashes`],
      ['Nonce', String(header.nonce)],
      ['Merkle root', el('span', { class: 'mono' }, asHex(header.merkle_root))],
      ['State root', el('span', { class: 'mono' }, asHex(header.state_root))],
    ]),
    el('h2', {}, 'Transactions'), list.node, el('p', { class: 'more' }, count, ' ', more));
  const problem = await checkBlocks([{ header, hash: block.hash }]) ?? (hex(await merkleRootOf(block.transaction_hashes)) === asHex(header.merkle_root) ? null : 'The transactions do not match the Merkle root of this block.');
  settle(verdict, !problem, problem ?? `Your browser checked the proof of work and that the block holds exactly these ${formatNumber(block.total)} transactions.`);
}

async function transactionPage() {
  if (classify(id)?.kind !== 'hash') return notice('No such transaction', 'A transaction has a hash of 64 characters.');
  const { value } = await load(() => Promise.all([api.get(`transaction?hash=${id}`), api.get('status')]), () => notice('No such transaction', 'This node does not know it. It may still be on its way, or it was dropped or replaced.', el('a', { href: `/address/${id}` }, 'Look at it as an address instead')));
  if (!value) return;
  const [found, status] = value;
  const tx = found.transaction;
  document.title = `${KINDS[tx?.type] ?? 'Transaction'} · WeyaChain Explorer`;
  const state = el('span', { role: 'status' });
  const place = el('span');
  const update = ({ status: standing, confirmations = 0, height, block_hash: hash }) => {
    setText(state, confirmationLabel(standing, confirmations, status.confirmations_required));
    place.replaceChildren(...(standing === 'confirmed' ? [el('a', { href: `/block/${hash}` }, formatNumber(height))] : ['not in a block yet']));
  };
  update(found);
  const verdict = check('Checking this transaction');
  // The page itself would write a missing part as "null".
  main.replaceChildren(...[
    el('div', { class: 'title' }, el('h1', {}, KINDS[tx?.type] ?? 'Transaction'), state),
    tx ? el('p', { class: 'sum number' }, formatCoins(tx.amount, status.coin)) : null,
    verdict,
    facts([
      ['Hash', ...whole(id.toLowerCase(), 'transaction hash')],
      tx?.type === 'transfer' && ['From', ...whole(asHex(tx.from), 'sender', `/address/${asHex(tx.from)}`)],
      tx && ['To', ...whole(asHex(tx.to), 'recipient', `/address/${asHex(tx.to)}`)],
      tx?.type === 'transfer' && ['Fee', formatCoins(tx.fee, status.coin)],
      tx?.type === 'transfer' && ['Transfer number', `${formatNumber(tx.nonce)} of this sender, counted from 0`],
      ['Block', place],
      found.timestamp && ['Time', formatTime(found.timestamp)],
    ]),
    tx?.type === 'transfer' ? el('details', {}, el('summary', {}, 'Keys and signatures'), el('pre', {}, `Ed25519 public key\n${tx.pubkey}\n\nEd25519 signature\n${tx.signature}\n\nML-DSA-44 public key (quantum-safe)\n${tx.mldsa_pubkey}\n\nML-DSA-44 signature\n${tx.mldsa_signature}`)) : null,
  ].filter(Boolean));
  if (tx) { const matches = hex(await txHash(tx)) === id.toLowerCase(); settle(verdict, matches, matches ? 'Your browser recomputed the hash from this content.' : 'The content does not belong to this hash.'); } else verdict.remove();
  if (found.status !== 'confirmed' || found.confirmations < status.confirmations_required) {
    const stop = watch(id.toLowerCase(), (event) => { update(event); if (event.confirmations >= status.confirmations_required) stop(); });
  }
}

async function addressPage() {
  if (classify(id)?.kind !== 'hash') return notice('Not an address', 'An address has 64 characters (0-9, a-f).');
  const address = id.toLowerCase();
  const { value } = await load(() => Promise.all([api.get(`address?address=${address}`), api.get('status')]), (error) => notice('Not an address', error.message));
  if (!value) return;
  const [first, { coin }] = value;
  document.title = 'Address · WeyaChain Explorer';
  const signed = (tx) => { const out = tx.type === 'transfer' && tx.from === address; return `${out ? '−' : '+'}${formatCoins(tx.amount, coin)}`; };
  const other = (tx) => (tx.type !== 'transfer' ? party(tx, 'from') : tx.from === address ? (tx.to === address ? 'itself' : el('span', {}, 'to ', party(tx, 'to'))) : el('span', {}, 'from ', party(tx, 'from')));
  const rowOf = (tx) => [hashLink('tx', tx.hash), tx.height === undefined ? 'waiting' : el('a', { href: `/block/${tx.height}` }, formatNumber(tx.height)), tx.timestamp ? ageOf(tx.timestamp, formatAge) : 'now', other(tx), signed(tx)];
  const history = table('Transactions of this address, newest first', [{ name: 'Transaction' }, { name: 'Block' }, { name: 'Age' }, { name: 'With' }, { name: 'Amount', right: true }], []);
  const sum = el('p', { class: 'sum number' });
  const details = el('div');
  const message = el('p', { class: 'empty', role: 'status' });
  let next = null;
  let reading = false;
  const more = el('button', { type: 'button', class: 'button', onclick: async () => {
    more.disabled = true;
    try { const answer = await api.get(`address?address=${address}&before=${next}`); reading = true; history.add(answer.history.map(rowOf)); next = answer.next; more.hidden = !next; } catch (error) { setText(message, error.message); message.hidden = false; }
    more.disabled = false;
  } }, 'Older transactions');
  const draw = (answer) => {
    setText(sum, formatCoins(answer.balance, coin));
    details.replaceChildren(facts([
      ['Address', ...whole(address, 'address')],
      BigInt(answer.immature) > 0n && ['Not spendable yet', `${formatCoins(answer.immature, coin)} of block rewards`],
      ['Transfers sent', formatNumber(answer.nonce)],
    ]));
    const rows = [...answer.pending, ...(answer.history ?? [])];
    history.replace(rows.map(rowOf));
    history.node.hidden = !rows.length;
    next = answer.next;
    more.hidden = !next;
    message.hidden = answer.history !== null && rows.length > 0;
    setText(message, answer.history === null ? 'This node keeps no history of addresses, so only waiting transfers can be listed.' : 'This address has not been used yet.');
  };
  draw(first);
  main.replaceChildren(el('div', { class: 'title' }, el('h1', {}, 'Address')), sum, details, el('h2', {}, 'Transactions'), history.node, message, el('p', { class: 'more' }, more));
  let latest = JSON.stringify(first, (key, value) => (typeof value === 'bigint' ? String(value) : value));
  // Not while someone reads older pages: the list would jump back.
  onEvent = atMostEvery(1500, async () => {
    if (reading) return;
    try {
      const answer = await api.get(`address?address=${address}`);
      const text = JSON.stringify(answer, (key, value) => (typeof value === 'bigint' ? String(value) : value));
      if (text !== latest && !reading) { latest = text; draw(answer); }
    } catch { /* the header shows the connection */ }
  });
}

const pages = { front: frontPage, block: blockPage, tx: transactionPage, address: addressPage, missing: () => notice('No such page', 'This address leads nowhere.', el('a', { href: '/' }, 'See the newest blocks')) };
await pages[page]();
