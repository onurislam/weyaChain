import { $, ageOf, copyButton, el, setText } from '../shared/dom.js';
import { asHex, formatAge, formatAmount, formatCoins, parseAmount, shortHash } from '../shared/format.js';
import { atMostEvery, startShell, untilDone } from '../shared/shell.js';
import { fromHex } from '../shared/tx-codec.js';
import { confirmationLabel } from '../shared/confirmations.js';
import { verifyAccountResponse } from '../shared/state-proof.js';
import { loadCore } from './weya-core.js';
import { fromWords, toWords } from './mnemonic.js';
import { createVault, secretFromFile } from './vault.js';
import { createHistory } from './history.js';
import { createSender } from './sender.js';
import { createFaucet, incoming, refusalText } from './faucet.js';
import { qrPath } from './qr.js';

const LOCK_AFTER = 5 * 60_000;
const VIEWS = ['welcome', 'words', 'confirm', 'restore', 'file', 'password', 'locked', 'open'];

const core = await loadCore();
const vault = createVault(localStorage, (secret) => core.account(secret).address);
let refresh = () => {};
const { api, config, watch: follow } = await startShell('wallet', { onEvent: () => refresh() });
const sender = createSender(api);
const faucet = createFaucet(api);

/** The secret of a wallet that is being made; wiped as soon as it is stored or given up. */
let draft = null;
let account = null;
let status = null;
let review = null;
let stopWatching = () => {};

const dropDraft = () => { draft?.fill(0); draft = null; for (const node of document.querySelectorAll('#word-list, #confirm-fields, #words-shown .words')) node.replaceChildren(); $('#restore-words').value = ''; };
const drawWords = async (list, secret) => list.replaceChildren(...(await toWords(secret)).map((word) => el('li', {}, word)));

async function show(view) {
  for (const name of VIEWS) $(`#${name}`).hidden = name !== view;
  if (view === 'welcome') dropDraft();
  if (view === 'words') { draft ??= crypto.getRandomValues(new Uint8Array(32)); await drawWords($('#word-list'), draft); }
  if (view === 'confirm') await askWords();
  if (view === 'locked') setText($('#locked-address'), shortHash(vault.address, 10));
  if (view === 'open') openWallet();
  for (const form of document.querySelectorAll('main form')) $('.error', form).textContent = '';
  const first = $(`#${view} input:not([hidden]), #${view} textarea`);
  if (first && view !== 'open') first.focus(); else $('#main').focus();
}

/** Runs a form's task with its button busy, and shows what went wrong next to it. */
function onSubmit(id, task) {
  const form = $(id);
  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    const error = $('.error', form);
    const button = $('button:not([type=button])', form);
    if (error) error.textContent = '';
    button.disabled = true;
    try { await task(form); } catch (problem) { if (error) error.textContent = problem.message; }
    button.disabled = false;
  });
}

// ---- making and opening a wallet ---------------------------------------------------------------

async function askWords() {
  const words = await toWords(draft);
  const wanted = new Set();
  while (wanted.size < 4) wanted.add(crypto.getRandomValues(new Uint8Array(1))[0] % 24);
  $('#confirm-fields').replaceChildren(...[...wanted].sort((a, b) => a - b).map((index) => el('div', { class: 'field' }, el('label', { for: `word-${index}` }, `Word ${index + 1}`), el('input', { id: `word-${index}`, required: true, autocapitalize: 'none', autocomplete: 'off', spellcheck: 'false' }))));
  askWords.check = () => {
    for (const index of wanted) if ($(`#word-${index}`).value.trim().toLowerCase() !== words[index]) { $(`#word-${index}`).focus(); throw new Error(`Word ${index + 1} is not what this page showed.`); }
  };
}

onSubmit('#confirm-form', async () => { askWords.check(); await show('password'); });
onSubmit('#restore-form', async () => { draft = await fromWords($('#restore-words').value); await show('password'); });
onSubmit('#file-form', async (form) => {
  draft = await secretFromFile(await $('#file-input').files[0].text(), $('#file-password').value, (secret) => core.account(secret).address);
  form.reset();
  await show('password');
});
onSubmit('#password-form', async (form) => {
  if ($('#new-password').value !== $('#repeat-password').value) throw new Error('The two passwords are different.');
  await vault.create(draft, $('#new-password').value);
  form.reset();
  dropDraft();
  await show('open');
});
onSubmit('#unlock-form', async (form) => {
  try { await vault.unlock($('#unlock-password').value); } catch (error) { $('#unlock-password').select(); throw error; }
  form.reset();
  await show('open');
});
onSubmit('#remove-form', async (form) => { form.reset(); $('#remove-dialog').close(); closeWallet(); vault.remove(); await show('welcome'); });
/** Changes when the dialog closes: words that are ready only then are not shown. */
let wordsAsked = 0;
onSubmit('#words-form', async (form) => {
  const asked = wordsAsked;
  const secret = await secretFromFile(JSON.stringify(vault.backup), $('#words-password').value, (key) => core.account(key).address).catch((error) => { throw /Wrong password/.test(error.message) ? new Error('That is not the password of this wallet.') : error; });
  const words = await toWords(secret);
  secret.fill(0);
  if (asked !== wordsAsked || !vault.unlocked) return;
  $('#words-shown .words').replaceChildren(...words.map((word) => el('li', {}, word)));
  form.reset();
  form.hidden = true;
  $('#words-shown').hidden = false;
});
$('#words-dialog').addEventListener('close', () => { wordsAsked++; $('#words-form').hidden = false; $('#words-form').reset(); $('#words-form .error').textContent = ''; $('#words-shown').hidden = true; $('#words-shown .words').replaceChildren(); });

document.addEventListener('click', ({ target }) => {
  const button = target.closest?.('button');
  if (!button) return;
  if (button.dataset.go) show(button.dataset.go);
  if (button.dataset.open) $(`#${button.dataset.open}`).showModal();
  if ('close' in button.dataset) button.closest('dialog').close();
  if ('panel' in button.dataset) openPanel(button.dataset.panel);
});

// ---- locking -----------------------------------------------------------------------------------

function closeWallet() {
  stopWatching();
  vault.lock();
  account = null;
  review = null;
  refresh = () => {};
  for (const dialog of document.querySelectorAll('dialog[open]')) dialog.close();
  $('#send-form').reset();
  $('#sent').hidden = true;
  $('#history').replaceChildren();
}
async function lockWallet() { closeWallet(); await show(vault.address ? 'locked' : 'welcome'); }
$('#lock').addEventListener('click', lockWallet);
let lastUse = Date.now();
for (const type of ['pointerdown', 'keydown', 'wheel', 'touchstart']) addEventListener(type, () => { lastUse = Date.now(); }, { passive: true });
const lockIfIdle = () => { if (vault.unlocked && Date.now() - lastUse > LOCK_AFTER) lockWallet(); };
setInterval(lockIfIdle, 5_000);
// Timers sleep in a hidden tab, so it is checked again on return.
document.addEventListener('visibilitychange', lockIfIdle);
// Another tab removed or replaced the wallet.
addEventListener('storage', ({ key }) => { if (key === null || key === 'weyachain-wallet') lockWallet(); });

// ---- the open wallet ---------------------------------------------------------------------------

function openPanel(name) {
  for (const id of ['send', 'receive']) $(`#${id}`).hidden = id !== name;
  if (name === 'send') $('#send-to').focus();
  else if (name) $(`#${name}`).scrollIntoView({ block: 'nearest' });
  else $('[data-panel=send]').focus();
}

function openWallet() {
  const address = vault.address;
  lastUse = Date.now();
  setText($('#address'), address);
  $('#address-copy').replaceChildren(copyButton(address, 'your address'));
  $('#qr path').setAttribute('d', qrPath(address));
  for (const id of ['balance']) setText($(`#${id}`), '…');
  openPanelsClosed();
  $('#faucet').hidden = true;
  $('#faucet-error').textContent = '';
  const opened = {};
  openWallet.current = opened;
  const isCurrent = () => openWallet.current === opened && vault.unlocked && vault.address === address;
  const history = createHistory();
  const load = async () => {
    const [newStatus, answer, proof] = await Promise.all([api.get('status'), api.get(`address?address=${address}`), api.get(`state-proof?address=${address}`)]);
    if (!isCurrent()) return;
    status = newStatus;
    account = answer;
    history.refresh(answer);
    drawHistory(answer, history);
    drawBalance();
    faucet.offers(answer).then((offered) => { if (!isCurrent() || account !== answer) return; $('#faucet').hidden = !offered; if (!offered) $('#faucet-error').textContent = ''; });
    await drawProof(proof, address);
  };
  refresh = atMostEvery(1000, () => load().catch(() => {}));
  untilDone(load, (error) => { if (isCurrent()) { const node = $('#proof'); node.dataset.ok = 'no'; setText(node, `${error.message} Trying again.`); } });
  $('#older').onclick = async () => {
    const cursor = history.next;
    $('#older').disabled = true;
    try { const answer = await api.get(`address?address=${address}&before=${cursor}`); if (!isCurrent()) return; history.older(cursor, answer); drawHistory(account, history); } catch (error) { setText($('#history-note'), error.message); }
    $('#older').disabled = false;
  };
}
const openPanelsClosed = () => { for (const id of ['send', 'receive']) $(`#${id}`).hidden = true; };
setInterval(() => { if (!document.hidden) refresh(); }, 15_000);

const outgoing = () => BigInt(account.reserved);
function available() { const rest = BigInt(account.balance) - outgoing(); return rest > 0n ? rest : 0n; }

function drawBalance() {
  const { coin } = status;
  setText($('#balance'), formatAmount(available(), coin.decimals));
  setText($('#symbol'), coin.symbol);
  const parts = [];
  if (outgoing() > 0n) parts.push(`${formatCoins(outgoing(), coin)} on the way out`);
  const arriving = incoming(account);
  if (arriving > 0n) parts.push(`${formatCoins(arriving, coin)} on the way in`);
  if (BigInt(account.immature) > 0n) parts.push(`${formatCoins(account.immature, coin)} of mining rewards not spendable yet`);
  setText($('#balance-more'), parts.join(', '));
  setText($('#send-available'), `${formatCoins(available(), coin)} available`);
  setText($('#fee-hint'), `At least ${formatCoins(status.min_fee, coin)}. More is only useful when many transfers wait.`);
  $('#send-fee').placeholder = formatAmount(status.min_fee, coin.decimals);
}

async function drawProof(proof, address) {
  const node = $('#proof');
  try {
    const proven = await verifyAccountResponse(proof, address);
    // A block may have arrived between the two answers; the next refresh compares again.
    if (proof.tip_hash !== account.tip_hash) return;
    const matches = (proven.exists ? proven.balance : 0n) === BigInt(account.balance);
    node.dataset.ok = matches ? 'yes' : 'no';
    setText(node, matches ? `Proven by block ${proof.height.toLocaleString('en-US')}, checked in your browser` : 'The network gave a balance that its own proof contradicts. Do not rely on it.');
  } catch (error) { node.dataset.ok = 'no'; setText(node, `The proof of this balance is wrong: ${error.message}.`); }
}

function drawHistory(answer, history) {
  const { coin } = status;
  const link = (path, text) => (config.explorer ? el('a', { href: `${config.explorer.replace(/\/$/, '')}/${path}`, target: '_blank', rel: 'noopener' }, text) : text);
  const rows = [...answer.pending, ...history.rows].map((tx) => {
    const out = tx.type === 'transfer' && tx.from === answer.address;
    const what = tx.type === 'coinbase' ? 'Mining reward' : tx.type === 'genesis' ? 'Genesis allocation' : out ? 'Sent' : 'Received';
    const other = tx.type === 'transfer' ? `${out ? 'to' : 'from'} ${shortHash(asHex(out ? tx.to : tx.from), 6)}` : `block ${tx.height}`;
    return el('li', {}, el('span', { class: 'what' }, link(`tx/${tx.hash}`, what)), el('span', { class: `amount ${out ? 'out' : 'in'}` }, `${out ? '−' : '+'}${formatCoins(tx.amount, coin)}`), el('span', { class: 'quiet' }, other), el('span', { class: 'quiet' }, tx.timestamp ? ageOf(tx.timestamp, formatAge) : 'waiting for a block'));
  });
  $('#history').replaceChildren(...rows);
  $('#older').hidden = !history.next;
  setText($('#history-note'), answer.history === null ? 'This node keeps no history. Only waiting transfers are listed.' : rows.length ? '' : 'Nothing yet. Coins that you receive appear here by themselves.');
}

// ---- sending -----------------------------------------------------------------------------------

const feeOf = () => { const text = $('#send-fee').value.trim(); return text ? parseAmount(text, status.coin.decimals) : BigInt(status.min_fee); };
$('#send-all').addEventListener('click', () => {
  const error = $('#send-form .error');
  error.textContent = '';
  try { const rest = available() - feeOf(); $('#send-amount').value = formatAmount(rest > 0n ? rest : 0n, status.coin.decimals).replaceAll(',', ''); } catch (problem) { error.textContent = problem.message; }
});

onSubmit('#send-form', async () => {
  if (!status || !account) throw new Error('The network has not answered yet. Try again in a moment.');
  const { coin } = status;
  const to = $('#send-to').value.trim().toLowerCase();
  if (!/^[0-9a-f]{64}$/.test(to)) throw new Error('An address has 64 characters, 0-9 and a-f.');
  const amount = parseAmount($('#send-amount').value, coin.decimals);
  const fee = feeOf();
  if (amount === 0n) throw new Error('Enter an amount above zero.');
  if (fee < BigInt(status.min_fee)) throw new Error(`The fee must be at least ${formatCoins(status.min_fee, coin)}.`);
  if (amount + fee > available()) throw new Error(`With the fee this is ${formatCoins(amount + fee, coin)}, but ${formatCoins(available(), coin)} are available.`);
  sender.seen([...account.pending, ...(account.history ?? [])].map((tx) => tx.hash));
  review = { from: account.address, to, amount, fee };
  $('#review-dialog .review').replaceChildren(...[
    ['Amount', formatCoins(amount, coin), 'big'], ['To', to, 'mono'], to === account.address && ['Note', 'This is your own address.'], ['Fee', formatCoins(fee, coin)], ['Leaves your wallet', formatCoins(amount + fee, coin)],
  ].filter(Boolean).map(([name, value, style]) => el('div', {}, el('dt', {}, name), el('dd', { class: style }, value))));
  $('#review-dialog .error').textContent = '';
  $('#review-dialog').showModal();
});

$('#send-now').addEventListener('click', async () => {
  const button = $('#send-now');
  const error = $('#review-dialog .error');
  if (!review) return;
  const current = review;
  const { from, to, amount, fee } = current;
  button.disabled = true;
  error.textContent = '';
  try {
    const signed = await sender.send(current, async () => {
      const [now, { next_nonce: nonce }] = await Promise.all([api.get('status'), api.get(`nonce?address=${from}`)]);
      if (vault.address !== from) throw new Error('This is not the wallet that you wanted to send from.');
      return vault.use((secret) => core.signTransfer({ secret, chainId: now.chain_id, protocolVersion: now.protocol_version, to: fromHex(to), amount, fee, nonce }));
    });
    if (vault.unlocked && vault.address === from) {
      // Someone who cancelled meanwhile may be filling in the next one.
      if (review === current) { review = null; $('#review-dialog').close(); $('#send-form').reset(); openPanel(''); }
      watch(signed.hash, `${formatCoins(amount, status.coin)} to ${shortHash(to, 6)}`, status);
    }
    refresh();
  } catch (problem) { error.textContent = problem.message; }
  button.disabled = false;
});

function watch(hash, what, now) {
  stopWatching();
  const node = $('#sent');
  const standing = el('strong', {}, 'Pending');
  node.replaceChildren(el('span', {}, what), ' ', standing);
  node.hidden = false;
  stopWatching = follow(hash, (event) => {
    setText(standing, confirmationLabel(event.status, event.confirmations ?? 0, now.confirmations_required));
    if (event.confirmations >= now.confirmations_required) stopWatching();
  });
}

$('#faucet').addEventListener('click', async ({ currentTarget: button }) => {
  const opened = openWallet.current;
  // The wallet may be locked, or another one open, when the answer comes.
  const isCurrent = () => openWallet.current === opened && vault.unlocked;
  const error = $('#faucet-error');
  button.disabled = true;
  error.textContent = '';
  try {
    const { hash, amount } = await api.post('faucet', { address: vault.address });
    if (isCurrent()) { button.hidden = true; watch(hash, `${formatCoins(amount, status.coin)} of test coins`, status); refresh(); }
  } catch (problem) { if (isCurrent()) error.textContent = refusalText(problem); }
  button.disabled = false;
});

$('#download').addEventListener('click', () => {
  const url = URL.createObjectURL(new Blob([JSON.stringify(vault.backup, null, 2)], { type: 'application/json' }));
  el('a', { href: url, download: `weyachain-wallet-${vault.address.slice(0, 8)}.json` }).click();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
});

await show(vault.address ? 'locked' : 'welcome');
