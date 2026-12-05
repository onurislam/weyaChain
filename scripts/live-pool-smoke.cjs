const crypto = require('node:crypto');

const apiBase = 'http://127.0.0.1:8080/api';
const le=(v,n)=>{const b=Buffer.alloc(n);let x=BigInt(v);for(let i=0;i<n;i++){b[i]=Number(x&255n);x>>=8n;}return b;};
const sha=(b)=>crypto.createHash('sha256').update(b).digest();
const keyFromSeed=(seed)=>{const privateKey=crypto.createPrivateKey({key:Buffer.concat([Buffer.from('302e020100300506032b657004220420','hex'),seed]),format:'der',type:'pkcs8'});const pubkey=crypto.createPublicKey(privateKey).export({format:'der',type:'spki'}).subarray(-32);return {privateKey,pubkey,address:sha(pubkey)};};
async function api(path,options){const r=await fetch(apiBase+path,options);const text=await r.text();if(!r.ok)throw Error(`${path} HTTP ${r.status}: ${text}`);return text?JSON.parse(text):null;}
let PV=1, FEE=0; // taken from /status (protocol_version, min_fee)
function tx(from,to,amount,nonce,chain){const msg=Buffer.concat([Buffer.from('BLOCKCHAIN-CORE-TX\0'),Buffer.from([1]),le(Buffer.byteLength(chain),8),Buffer.from(chain),le(PV,4),from.address,from.pubkey,to.address,le(amount,8),le(FEE,8),le(nonce,8)]);return {type:'transfer',chain_id:chain,protocol_version:PV,from:[...from.address],pubkey:[...from.pubkey],to:[...to.address],amount,fee:FEE,nonce,signature:crypto.sign(null,msg,from.privateKey).toString('hex')};}
const wait=async(check,label)=>{const end=Date.now()+12000;while(Date.now()<end){const value=await check();if(value)return value;await new Promise(r=>setTimeout(r,300));}throw Error(`Timed out waiting for ${label}`);};
(async()=>{
  const status=await api('/status');
  PV=status.protocol_version;FEE=status.min_fee;
  const faucet=keyFromSeed(Buffer.alloc(32,42));
  const recipient=keyFromSeed(crypto.randomBytes(32));
  const nonce=(await api(`/nonce?address=${faucet.address.toString('hex')}`)).nonce;
  const transaction=tx(faucet,recipient,25,nonce,status.chain_id);
  await api('/transactions',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(transaction)});
  const txHash=sha(Buffer.concat([Buffer.from('BLOCKCHAIN-CORE-TX\0'),Buffer.from([1]),le(Buffer.byteLength(transaction.chain_id),8),Buffer.from(transaction.chain_id),le(transaction.protocol_version,4),Buffer.from(transaction.from),Buffer.from(transaction.pubkey),Buffer.from(transaction.to),le(transaction.amount,8),le(transaction.fee,8),le(transaction.nonce,8),Buffer.from('BLOCKCHAIN-CORE-TX-HASH\0\x01'),Buffer.from(transaction.signature,'hex')])).toString('hex');
  const peerPending=await wait(async()=>{const p=await fetch('http://127.0.0.1:8082/api/pending').then(r=>r.json());return p.find(t=>Buffer.from(t.signature,'hex').length===64&&t.nonce===nonce&&Buffer.from(t.from).toString('hex')===faucet.address.toString('hex'));},'peer pending transaction propagation');
  const thirdPending=await wait(async()=>{const p=await fetch('http://127.0.0.1:8083/api/pending').then(r=>r.json());return p.find(t=>Buffer.from(t.from).toString('hex')===faucet.address.toString('hex')&&t.nonce===nonce);},'third node pending transaction propagation');
  if(!thirdPending)throw Error('Transaction missing at third node');
  console.log(`PASS: transaction ${txHash} propagated to both peers at nonce ${peerPending.nonce}`);
})().catch(e=>{console.error(e);process.exitCode=1;});
