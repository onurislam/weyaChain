const API = new URLSearchParams(location.search).get('api') || '/api/';
const $ = (selector) => document.querySelector(selector);
const state = { wallet: null, worker: null, mining: false, sent: [] };
import { formatUnits } from './coin-format.js';
import { hex, fromHex, concat, le, sha256 as hash, merkleRoot, transferSigningBytes, headerBytes, meetsTarget, targetBits } from './tx-codec.js';
import { verifyAccountResponse } from './state-proof.js';
import { confirmationLabel } from './confirmations.js';
const utf8 = new TextEncoder();
const page = location.pathname.endsWith('/wallet.html') ? 'wallet' : location.pathname.endsWith('/mining.html') ? 'mining' : 'explorer';
const api = async (path, options = {}) => { const base = new URL(API, location.origin); if (!base.pathname.endsWith('/')) base.pathname += '/'; const endpoint = new URL(path.replace(/^\/+/, ''), base); const response = await fetch(endpoint, { ...options, headers: { ...(options.body ? { 'Content-Type': 'application/json' } : {}), ...options.headers } }); const data = await response.json().catch(() => ({})); if (!response.ok) throw Object.assign(new Error(data.error || `API ${response.status}`), { status: response.status }); return data; };
function announce(message, target = $('#global-status')) { target.textContent = message; }
function short(value, n = 12) { return value.length > n * 2 ? `${value.slice(0, n)}…${value.slice(-n)}` : value; }

async function refresh() {
  try {
    const status = await api('/status');
    state.coin = status.coin;
    if ($('#coin-symbol')) $('#coin-symbol').textContent = status.coin.symbol;
    $('#connection-label').textContent = 'Node connected'; $('#connection-label').closest('.connection').classList.add('online');
    if ($('#api-value')) $('#api-value').textContent = 'ONLINE';
    if ($('#height-value')) $('#height-value').textContent = status.height.toLocaleString('en-US');
    if ($('#chain-value')) $('#chain-value').textContent = status.chain_id;
    if ($('#pending-value')) $('#pending-value').textContent = status.pending_transactions;
    if ($('#tip-value')) $('#tip-value').textContent = `tip: ${short(status.tip_hash, 8)}`;
    if (page !== 'explorer') { if (state.wallet && page === 'wallet') await refreshWalletBalance(); return; }
    const heights = page === 'explorer' ? Array.from({ length: Math.min(8, status.height + 1) }, (_, i) => status.height - i) : [];
    const blocks = await Promise.all(heights.map((height) => api(`/block?height=${height}`)));
    const hashes = await Promise.all(blocks.map((block) => hash(headerBytes(block.header))));
    let linksValid = true;
    for (let i = 0; i < blocks.length - 1; i++) {
      const expectedPrevious = [...hashes[i + 1]];
      if (JSON.stringify(blocks[i].header.prev_hash) !== JSON.stringify(expectedPrevious)) linksValid = false;
    }
    const roots = await Promise.all(blocks.map((block) => merkleRoot(block.transactions)));
    const powValid = blocks.every((block, i) => meetsTarget(hashes[i], block.header.target) && JSON.stringify([...roots[i]]) === JSON.stringify(block.header.merkle_root));
    if ($('#verification-status')) {
      $('#verification-status').textContent = linksValid && powValid ? `Header links, PoW, and transaction Merkle roots verified locally · ${blocks.length} blocks. Because data comes from the API, this is not a trustless light client.` : 'WARNING: Inconsistent block/header/Merkle data received from the API.';
      $('#verification-status').classList.toggle('verification-error', !linksValid || !powValid);
    }
    const body = $('#blocks-body'); if (body) body.replaceChildren();
    blocks.forEach((block, i) => {
      if (!body) return;
      const digest = hex(hashes[i]); const row = document.createElement('tr');
      const values = [`#${block.header.index}`, digest, String(block.transactions.length), `${targetBits(block.header.target)} bit`, new Date(block.header.timestamp * 1000).toLocaleString('en-US'), confirmationLabel('confirmed', status.height - block.header.index + 1, status.confirmations_required)];
      const labels = ['HEIGHT', 'BLOCK HASH', 'TRANSACTIONS', 'DIFFICULTY', 'TIME', 'CONFIRMATIONS'];
      values.forEach((value, cellIndex) => {
        const cell = document.createElement('td'); cell.dataset.label = labels[cellIndex]; cell.textContent = value;
        if (cellIndex === 0) { const link = document.createElement('a'); link.className = 'height-link'; link.href = `#block-${block.header.index}`; link.textContent = value; cell.replaceChildren(link); }
        if (cellIndex === 1) { cell.className = 'hash-cell'; cell.title = digest; }
        row.append(cell);
      }); body.append(row);
    });
    if (body && !blocks.length) { const row = document.createElement('tr'); const cell = document.createElement('td'); cell.colSpan = 6; cell.className = 'empty-cell'; cell.textContent = 'No blocks yet.'; row.append(cell); body.append(row); }
    announce(`Network updated. Latest block height: ${status.height}.`);
    if (state.wallet && page === 'wallet') await refreshWalletBalance();
  } catch (error) {
    $('#connection-label').textContent = 'Node offline'; $('#connection-label').closest('.connection').classList.remove('online');
    $('#api-value').textContent = 'OFFLINE'; announce(`Could not connect to node: ${error.message}`);
  }
}

async function createWallet() {
  if (!crypto.subtle || !crypto.subtle.generateKey) throw new Error('This browser does not support WebCrypto Ed25519 keys.');
  const pair = await crypto.subtle.generateKey({ name: 'Ed25519' }, true, ['sign', 'verify']);
  const privateKey = new Uint8Array(await crypto.subtle.exportKey('pkcs8', pair.privateKey));
  const publicKey = new Uint8Array(await crypto.subtle.exportKey('raw', pair.publicKey));
  const address = hex(await hash(publicKey));
  state.wallet = { pair, privateKey, publicKey, address };
  $('#wallet-empty').hidden = true; $('#wallet-active').hidden = false; $('#wallet-address').textContent = address;
  await refreshWalletBalance();
  $('#wallet-status').textContent = 'Wallet is open in this tab. The key is never sent to the server and is locked when the tab closes.';
}

async function submitTransfer(event) {
  event.preventDefault();
  const form = event.currentTarget;
  if (!form.reportValidity()) return;
  try {
    const status = await api('/status');
    const recipient = fromHex($('#recipient').value.trim());
    if (recipient.length !== 32) throw new Error('Recipient must be a 32-byte hex address.');
    const amount = BigInt($('#amount').value);
    if (amount > BigInt(Number.MAX_SAFE_INTEGER) || amount <= 0n) throw new Error('This UI safely supports amounts up to 9,007,199,254,740,991 units.');
    const tx = { type: 'transfer', chain_id: status.chain_id, protocol_version: status.protocol_version, from: [...fromHex(state.wallet.address)], pubkey: [...state.wallet.publicKey], to: [...recipient], amount: Number(amount), fee: status.min_fee, nonce: 0, signature: '' };
    const nonceInfo = await api(`/nonce?address=${state.wallet.address}`);
    const pending = await api('/pending');
    tx.nonce = nonceInfo.nonce + pending.filter((item) => JSON.stringify(item.from) === JSON.stringify(tx.from)).length;
    const signature = new Uint8Array(await crypto.subtle.sign('Ed25519', state.wallet.pair.privateKey, transferSigningBytes(tx)));
    tx.signature = hex(signature);
    const accepted = await api('/transactions', { method: 'POST', body: JSON.stringify(tx) });
    state.sent.unshift({ hash: accepted.hash, to: hex(recipient), amount, label: confirmationLabel('pending') });
    renderSent();
    $('#wallet-status').textContent = 'Signed transaction published to the pending pool. It will be confirmed when a node miner adds it to a block.';
    form.reset(); await refresh();
  } catch (error) { $('#wallet-status').textContent = `Transfer failed: ${error.message}`; }
}

async function refreshWalletBalance() {
  const result = await api(`/balance?address=${state.wallet.address}`);
  const status = await api('/status'); state.coin = status.coin;
  const immature = result.immature ? ` (+ ${formatUnits(result.immature, status.coin.decimals, status.coin.symbol)} immature reward)` : '';
  $('#wallet-status').textContent = `Balance: ${formatUnits(result.balance, status.coin.decimals, status.coin.symbol)}${immature} · transaction fee ${formatUnits(status.min_fee, status.coin.decimals, status.coin.symbol)} · nonce ${ (await api(`/nonce?address=${state.wallet.address}`)).nonce }`;
  const proofNote = await proveWalletBalance(state.wallet.address, result.balance);
  $('#wallet-status').textContent += ` · ${proofNote}`;
  await updateSent(status.confirmations_required);
}

// Transactions sent from this tab. The list goes away with the wallet.
function renderSent() {
  $('#sent').hidden = state.sent.length === 0;
  const list = $('#sent-list');
  while (list.children.length > state.sent.length) list.lastElementChild.remove();
  while (list.children.length < state.sent.length) {
    const item = document.createElement('li');
    for (const name of ['sent-label', 'sent-amount', 'sent-to']) { const part = document.createElement('span'); part.className = name; item.append(part); }
    list.append(item);
  }
  state.sent.forEach((tx, i) => {
    const values = [tx.label, formatUnits(tx.amount, state.coin.decimals, state.coin.symbol), `to ${short(tx.to, 8)}`];
    // Only real changes touch the page, so a screen reader is not told the same thing again.
    values.forEach((value, part) => { const node = list.children[i].children[part]; if (node.textContent !== value) node.textContent = value; });
    list.children[i].title = tx.hash;
  });
}

async function updateSent(required) {
  await Promise.all(state.sent.filter((tx) => !tx.final).map(async (tx) => {
    try {
      const result = await api(`/transaction?hash=${tx.hash}`);
      tx.label = confirmationLabel(result.status, result.confirmations, required);
      tx.final = result.status === 'confirmed' && result.confirmations >= required;
    } catch (error) {
      // A node that cannot be reached says nothing about the transaction: keep the last label.
      if (error.status === 404) tx.label = confirmationLabel('unknown');
    }
  }));
  renderSent();
}

// Cross-checks the balance with a Merkle proof against the tip header's state root.
async function proveWalletBalance(address, balance) {
  try {
    const response = await api(`/state-proof?address=${address}`);
    const proven = await verifyAccountResponse(response, address);
    const provenBalance = proven.exists ? proven.balance : 0n;
    return provenBalance === BigInt(balance) ? 'Balance verified against the state-root proof' : 'Proven balance differs (a new block may have arrived; refresh)';
  } catch (error) { return `Could not verify balance proof (${error.message})`; }
}

async function backupWallet() {
  const password = prompt('Enter a strong password to encrypt the backup file:');
  if (!password || password.length < 10) throw new Error('Backup password must be at least 10 characters.');
  const salt = crypto.getRandomValues(new Uint8Array(16)); const iv = crypto.getRandomValues(new Uint8Array(12));
  const keyMaterial = await crypto.subtle.importKey('raw', utf8.encode(password), 'PBKDF2', false, ['deriveKey']);
  const key = await crypto.subtle.deriveKey({ name: 'PBKDF2', salt, iterations: 310000, hash: 'SHA-256' }, keyMaterial, { name: 'AES-GCM', length: 256 }, false, ['encrypt']);
  const ciphertext = await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, key, state.wallet.privateKey);
  const payload = { format: 'weyachain-wallet-backup-v1', address: state.wallet.address, public_key: hex(state.wallet.publicKey), salt: hex(salt), iv: hex(iv), ciphertext: hex(ciphertext) };
  const link = document.createElement('a'); link.href = URL.createObjectURL(new Blob([JSON.stringify(payload, null, 2)], { type: 'application/json' })); link.download = `weyachain-${state.wallet.address.slice(0, 12)}.json`; link.click(); URL.revokeObjectURL(link.href);
  $('#wallet-status').textContent = 'Encrypted wallet backup downloaded. Store the password and file separately.';
}

async function importWallet(event) {
  event.preventDefault();
  const form = event.currentTarget; if (!form.reportValidity()) return;
  try {
    const file = $('#backup-file').files[0]; if (file.size > 16_384) throw new Error('Backup file is larger than expected.');
    const payload = JSON.parse(await file.text()); if (!['weyachain-wallet-backup-v1', 'blockspace-wallet-backup-v1'].includes(payload.format)) throw new Error('Unsupported backup format.');
    const keyMaterial = await crypto.subtle.importKey('raw', utf8.encode($('#backup-password').value), 'PBKDF2', false, ['deriveKey']);
    const salt = fromHex(payload.salt); const iv = fromHex(payload.iv);
    const key = await crypto.subtle.deriveKey({ name: 'PBKDF2', salt, iterations: 310000, hash: 'SHA-256' }, keyMaterial, { name: 'AES-GCM', length: 256 }, false, ['decrypt']);
    const privateBytes = new Uint8Array(await crypto.subtle.decrypt({ name: 'AES-GCM', iv }, key, fromHex(payload.ciphertext)));
    const privateKey = await crypto.subtle.importKey('pkcs8', privateBytes, { name: 'Ed25519' }, true, ['sign']);
    const publicKey = fromHex(payload.public_key); const address = hex(await hash(publicKey));
    if (address !== payload.address) throw new Error('Backup contents do not match the address.');
    state.wallet = { pair: { privateKey }, privateKey: privateBytes, publicKey, address };
    $('#wallet-empty').hidden = true; $('#wallet-active').hidden = false; $('#wallet-address').textContent = address;
    $('#wallet-status').textContent = 'Backup opened; the key is held only in this tab.'; await refreshWalletBalance();
  } catch (error) { $('#wallet-status').textContent = `Could not open backup: ${error.message}`; }
}

async function startMiner() {
  if (state.mining) return;
  try {
    const params = await api('/chain-params');
    if (params.difficulty === 0 && $('#miner-status')) $('#miner-status').textContent = 'WARNING: PoW difficulty is 0; a block is found on the first hash attempt. This is not real mining.';
  } catch (error) { if ($('#miner-status')) $('#miner-status').textContent = `Could not retrieve mining parameters: ${error.message}`; return; }
  const minerAddress = ($('#miner-address')?.value.trim() || state.wallet?.address || '').toLowerCase();
  if (!/^[0-9a-f]{64}$/.test(minerAddress)) { if ($('#miner-status')) $('#miner-status').textContent = 'A 64-character hex miner address is required for the block reward (enter an address or open a wallet).'; return; }
  state.worker = new Worker('./miner-worker.js', { type: 'module' }); state.mining = true;
  const intensity = Number($('#cpu-limit').value); state.worker.postMessage({ type: 'start', api: `${API}/`, intensity, address: minerAddress });
  state.worker.addEventListener('message', async ({ data }) => {
    if (data.type === 'status') { if ($('#miner-state')) $('#miner-state').textContent = data.message; if ($('#hashrate')) $('#hashrate').textContent = data.detail || ''; if ($('#miner-status')) $('#miner-status').textContent = data.message; }
    if (data.type === 'found') {
      try { const result = await api('/blocks', { method: 'POST', body: JSON.stringify(data.block) }); if ($('#miner-state')) $('#miner-state').textContent = `Block ${result.height} accepted`; if ($('#miner-status')) $('#miner-status').textContent = 'Node verified the browser-mined block and added it to the chain.'; await refresh(); }
      catch (error) { if ($('#miner-status')) $('#miner-status').textContent = `Candidate block rejected: ${error.message}`; }
      state.mining = false; state.worker?.terminate(); state.worker = null;
      if ($('#miner')) $('#miner').classList.remove('mining'); if ($('#start-miner')) $('#start-miner').disabled = false; if ($('#stop-miner')) $('#stop-miner').disabled = true;
      if ($('#hashrate')) $('#hashrate').textContent = 'Single block attempt complete';
    }
    if (data.type === 'error' && $('#miner-status')) $('#miner-status').textContent = `Miner: ${data.message}`;
  });
  if ($('#miner')) $('#miner').classList.add('mining'); if ($('#start-miner')) $('#start-miner').disabled = true; if ($('#stop-miner')) $('#stop-miner').disabled = false;
}
function stopMiner() { if (!state.mining) return; state.worker?.postMessage({ type: 'stop' }); state.worker?.terminate(); state.worker = null; state.mining = false; if ($('#miner')) $('#miner').classList.remove('mining'); if ($('#start-miner')) $('#start-miner').disabled = false; if ($('#stop-miner')) $('#stop-miner').disabled = true; if ($('#miner-state')) $('#miner-state').textContent = 'Stopped'; if ($('#hashrate')) $('#hashrate').textContent = 'CPU usage off'; if ($('#miner-status')) $('#miner-status').textContent = 'Miner stopped; worker terminated.'; }

$('#refresh-button')?.addEventListener('click', refresh);
$('#lookup-form')?.addEventListener('submit', async (event) => { event.preventDefault(); if (!event.currentTarget.reportValidity()) return; try { const address = $('#lookup-address').value.trim().toLowerCase(); const [balance, nonce] = await Promise.all([api(`/balance?address=${address}`), api(`/nonce?address=${address}`)]); $('#lookup-result').hidden = false; $('#lookup-result').textContent = `Address ${address} · Balance ${balance.balance} · Nonce ${nonce.nonce}`; } catch (error) { $('#lookup-result').hidden = false; $('#lookup-result').textContent = `Address lookup failed: ${error.message}`; } });
$('#create-wallet')?.addEventListener('click', () => createWallet().catch((error) => { $('#wallet-status').textContent = error.message; }));
$('#send-form')?.addEventListener('submit', submitTransfer);
$('#import-form')?.addEventListener('submit', importWallet);
$('#backup-wallet')?.addEventListener('click', () => backupWallet().catch((error) => { $('#wallet-status').textContent = error.message; }));
$('#copy-address')?.addEventListener('click', async () => { await navigator.clipboard.writeText(state.wallet.address); $('#wallet-status').textContent = 'Address copied to clipboard.'; });
$('#lock-wallet')?.addEventListener('click', () => { state.wallet = null; state.sent = []; renderSent(); $('#wallet-active').hidden = true; $('#wallet-empty').hidden = false; $('#wallet-status').textContent = 'Wallet locked; private key cleared from memory.'; });
$('#start-miner')?.addEventListener('click', startMiner); $('#stop-miner')?.addEventListener('click', stopMiner);
$('#cpu-limit')?.addEventListener('input', (event) => { const names = ['Low', 'Medium', 'High', 'Maximum']; if ($('#cpu-label')) $('#cpu-label').textContent = names[Number(event.target.value) - 1]; if (state.mining) { stopMiner(); startMiner(); } });
window.addEventListener('pagehide', stopMiner);
refresh(); setInterval(refresh, 10_000);
