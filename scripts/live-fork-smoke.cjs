const crypto = require('node:crypto');
const { execFileSync } = require('node:child_process');

const mainApi = 'http://127.0.0.1:8080/api';
const peerApi = 'http://127.0.0.1:8082/api';
let hex, keypair, mine, signedTx; // from client.mjs
async function api(path, options, base=mainApi) { const response=await fetch(`${base}${path}`,options); const text=await response.text(); if(!response.ok)throw new Error(`${base}${path}: HTTP ${response.status}: ${text}`); return text?JSON.parse(text):null; }
const MINER_A = '11'.repeat(32), MINER_B = '22'.repeat(32); // coinbase recipients of the two competing miners
function nodeStatus(service) { const text=execFileSync('docker',['compose','exec','-T',service,'/usr/local/bin/weyachain-node','status','/data/chain.json'],{encoding:'utf8'});return {height:Number(text.match(/Height: (\d+)/)?.[1]),tip:text.match(/Tip hash: ([0-9a-f]+)/)?.[1]}; }
async function waitFor(predicate,description,timeout=20000) { const end=Date.now()+timeout;while(Date.now()<end){const value=await predicate();if(value)return value;await new Promise(r=>setTimeout(r,400));}throw new Error(`Timed out: ${description}`); }
async function submitMined(base) { const job=await api(`/mining-job?address=${MINER_A}`,undefined,base);const result=await mine(job);const accepted=await api('/blocks',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(result.block)},base);return {...result,accepted}; }

(async()=>{
  ({hex,keypair,mine,signedTx}=await import('./client.mjs'));
  const net=await api('/status');
  const before=nodeStatus('node');
  let peerBefore=nodeStatus('node-peer');
  if(before.height!==peerBefore.height||before.tip!==peerBefore.tip){
    peerBefore=await waitFor(()=>{const s=nodeStatus('node-peer');return s.height===before.height&&s.tip===before.tip?s:null;},'initial peer catch-up');
  }
  const faucet=keypair(Buffer.alloc(32,42));
  const alice=keypair(crypto.randomBytes(32));
  const bob=keypair(crypto.randomBytes(32));
  let stale=(await api('/pending')).transactions;
  while(stale.length){
    const cleaned=await submitMined(mainApi);
    console.log(`mined existing pending pool before fault test: height=${cleaned.accepted.height}`);
    stale=(await api('/pending')).transactions;
  }
  const faucetNonce=(await api(`/nonce?address=${hex(faucet.address)}`)).nonce;
  const tx1=signedTx(faucet,alice,1000,faucetNonce,net);
  execFileSync('docker',['compose','pause','node-peer'],{stdio:'inherit'});
  let disconnectedBlocks=[];
  try {
    await api('/transactions',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(tx1)});
    disconnectedBlocks.push(await submitMined(mainApi));
    const tx2=signedTx(faucet,bob,250,faucetNonce+1,net);
    await api('/transactions',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(tx2)});
    disconnectedBlocks.push(await submitMined(mainApi));
  } finally { execFileSync('docker',['compose','unpause','node-peer'],{stdio:'inherit'}); }
  let primary=nodeStatus('node');
  let peer=await waitFor(()=>{const s=nodeStatus('node-peer');return s.height===primary.height&&s.tip===primary.tip?s:null;},'peer catch-up after disconnect');
  console.log(`PASS: peer recovered and caught up to height ${peer.height} after ${disconnectedBlocks.length} offline blocks`);

  // Both nodes receive an identical funded transfer while synchronized, then mine distinct candidates from the same parent.
  const forkReceiver=keypair(crypto.randomBytes(32));
  const forkTx=signedTx(faucet,forkReceiver,50,(await api(`/nonce?address=${hex(faucet.address)}`)).nonce,net);
  await api('/transactions',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(forkTx)},mainApi);
  try { await api('/transactions',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(forkTx)},peerApi); }
  catch(error) { if(!error.message.includes('transaction already pending')) throw error; }
  const orphanReceiver=keypair(crypto.randomBytes(32));
  const orphanTx=signedTx(faucet,orphanReceiver,25,(await api(`/nonce?address=${hex(faucet.address)}`)).nonce+1,net);
  execFileSync('docker',['compose','pause','node-peer-2'],{stdio:'inherit'});
  let expectedWinner;
  let blockMain;
  let blockPeer;
  let acceptedMain;
  let acceptedPeer;
  try {
  const jobMain=await api(`/mining-job?address=${MINER_A}`,undefined,mainApi);
  const jobPeer=await api(`/mining-job?address=${MINER_B}`,undefined,peerApi);
  if(jobMain.header.index!==jobPeer.header.index||hex(jobMain.header.prev_hash)!==hex(jobPeer.header.prev_hash))throw new Error('Nodes not mining from same parent');
  blockMain=await mine(jobMain);
  let candidateJob=jobPeer;
  blockPeer=await mine(candidateJob);
  for(let timestampOffset=1;blockPeer.hash===blockMain.hash&&timestampOffset<10;timestampOffset++){
    candidateJob={...jobPeer,header:{...jobPeer.header,timestamp:jobPeer.header.timestamp+timestampOffset}};
    blockPeer=await mine(candidateJob);
  }
  if(blockMain.hash===blockPeer.hash)throw new Error('Could not produce distinct competing blocks');
  await api('/transactions',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(orphanTx)},peerApi);
  blockPeer=await mine(await api(`/mining-job?address=${MINER_B}`,undefined,peerApi));
  if(blockPeer.hash===blockMain.hash)throw new Error('Expected distinct fork after adding orphan transfer');
  // The orphan transfer only sits in the peer block, so make the primary block the winner (lower hash)
  // by re-mining it with a later timestamp; otherwise the test would be a coin flip.
  for(let k=1;blockMain.hash>blockPeer.hash&&k<60;k++){blockMain=await mine({...jobMain,header:{...jobMain.header,timestamp:jobMain.header.timestamp+k}});}
  if(blockMain.hash>blockPeer.hash)throw new Error('Could not make the primary block win the fork choice');
  expectedWinner=blockMain.hash;
  acceptedMain=await api('/blocks',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(blockMain.block)},mainApi);
  // With gossip the winning block usually reaches the peer first, so the peer may refuse its own block (409).
  try { acceptedPeer=await api('/blocks',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(blockPeer.block)},peerApi); }
  catch(error) { if(!error.message.includes('HTTP 409')) throw error; acceptedPeer={height:'refused (lost fork choice)'}; }
  console.log(`winning block submission: ${JSON.stringify(acceptedMain)}`);
  console.log(`other block submission: ${JSON.stringify(acceptedPeer)}`);
  console.log(`competing blocks submitted: primary=${blockMain.hash}, peer=${blockPeer.hash}`);
  console.log(`local accept heights: primary=${acceptedMain.height}, peer=${acceptedPeer.height}`);
  } finally { execFileSync('docker',['compose','unpause','node-peer-2'],{stdio:'inherit'}); }
  primary=await waitFor(()=>{const s=nodeStatus('node');return s.tip===expectedWinner?s:null;},'primary fork-choice winner');
  peer=await waitFor(()=>{const s=nodeStatus('node-peer');return s.tip===expectedWinner?s:null;},'peer fork-choice winner');
  const third=await waitFor(()=>{const s=nodeStatus('node-peer-2');return s.tip===expectedWinner?s:null;},'third node fork-choice winner');
  const orphanPending=await waitFor(async()=>{const pending=(await api('/pending')).transactions;return pending.find(tx=>tx.signature===orphanTx.signature)?true:null;},'orphaned transaction re-queued on primary',30000);
  console.log(`PASS: all nodes selected deterministic winner ${expectedWinner}`);
  if(!orphanPending)throw new Error('Orphan transaction was not re-queued');
  console.log('PASS: transaction from the losing block was re-queued in the winning chain pending pool');
  console.log(`final tips: primary=${JSON.stringify(primary)} peer=${JSON.stringify(peer)} peer-2=${JSON.stringify(third)}`);
})().catch(error=>{console.error(error);process.exitCode=1;});
