const crypto = require('node:crypto');

const apiBase = 'http://127.0.0.1:8080/api';
async function api(path,options){const r=await fetch(apiBase+path,options);const text=await r.text();if(!r.ok)throw Error(`${path} HTTP ${r.status}: ${text}`);return text?JSON.parse(text):null;}
const wait=async(check,label)=>{const end=Date.now()+12000;while(Date.now()<end){const value=await check();if(value)return value;await new Promise(r=>setTimeout(r,300));}throw Error(`Timed out waiting for ${label}`);};
(async()=>{
  const {FAUCET_SECRET,hashOf,keypair,signedTx}=await import('./client.mjs');
  const status=await api('/status');
  const faucet=keypair(FAUCET_SECRET);
  const recipient=keypair(crypto.randomBytes(32));
  const nonce=(await api(`/nonce?address=${faucet.address.toString('hex')}`)).nonce;
  const transaction=signedTx(faucet,recipient,25,nonce,status);
  await api('/transactions',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(transaction)});
  const txHash=await hashOf(transaction);
  const peerPending=await wait(async()=>{const p=await fetch('http://127.0.0.1:8082/api/pending').then(r=>r.json());return p.transactions.find(t=>t.mldsa_signature===transaction.mldsa_signature&&t.nonce===nonce&&Buffer.from(t.from).toString('hex')===faucet.address.toString('hex'));},'peer pending transaction propagation');
  const thirdPending=await wait(async()=>{const p=await fetch('http://127.0.0.1:8083/api/pending').then(r=>r.json());return p.transactions.find(t=>Buffer.from(t.from).toString('hex')===faucet.address.toString('hex')&&t.nonce===nonce);},'third node pending transaction propagation');
  if(!thirdPending)throw Error('Transaction missing at third node');
  console.log(`PASS: transaction ${txHash} propagated to both peers at nonce ${peerPending.nonce}`);
})().catch(e=>{console.error(e);process.exitCode=1;});
