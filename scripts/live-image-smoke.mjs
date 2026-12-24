// Starts the image as a newcomer would, and joins the network of a node from compose.seed.yaml.
//   docker build --tag weyachain-node:check . && node scripts/live-image-smoke.mjs weyachain-node:check
// Removes its containers, volumes and networks at the end.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';

const image = process.argv[2] ?? 'weyachain-node:local';
const project = 'weya-image-check';
const [alone, newcomer] = [`${project}-alone`, `${project}-newcomer`];
const BLOCKS = 5;
// Git Bash would otherwise turn the paths of the container into Windows paths.
const env = { ...process.env, MSYS_NO_PATHCONV: '1', IMAGE: image, PUBLIC_ADDRESS: 'node:19090', P2P_PORT: '29190' };
const docker = (...args) => execFileSync('docker', args, { env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
const compose = (...args) => docker('compose', '-p', project, '-f', 'compose.seed.yaml', ...args);
const ok = (message) => console.log(`ok   ${message}`);
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
async function says(container, text, seconds = 40) {
  let logs = '';
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(300)) {
    const { stdout, stderr } = spawnSync('docker', ['logs', container], { encoding: 'utf8' });
    logs = stdout + stderr;
    if (logs.includes(text)) return logs;
  }
  throw new Error(`"${text}" did not appear. ${container} said:\n${logs}`);
}
function clean() {
  spawnSync('docker', ['rm', '--force', '--volumes', alone, newcomer]);
  spawnSync('docker', ['volume', 'rm', `${project}-alone`]);
  spawnSync('docker', ['compose', '-p', project, '-f', 'compose.seed.yaml', 'down', '--volumes', '--timeout', '0'], { env });
}

clean();
try {
  docker('run', '-d', '--name', alone, '-v', `${alone}:/data`, image);
  const logs = await says(alone, 'Connecting...');
  assert.match(logs, /^WeyaChain \d+\.\d+\.\d+, testnet$/m);
  const key = () => docker('exec', alone, 'cat', '/data/chain.json.nodekey');
  const before = key();
  docker('restart', '--time', '0', alone);
  await sleep(1_000);
  assert.equal(key(), before);
  assert.match(docker('exec', alone, '/usr/local/bin/weyachain-node', 'status'), /Chain ID: weya-testnet-1/);
  ok('with nothing but a volume it starts on the testnet and keeps its identity');

  const { PUBLIC_ADDRESS: _, ...nameless } = env;
  const refused = spawnSync('docker', ['compose', '-f', 'compose.seed.yaml', 'config'], { env: nameless, encoding: 'utf8' });
  assert.notEqual(refused.status, 0);
  assert.match(refused.stderr, /HOST:PORT/);
  ok('a seed node does not start without its address');

  compose('create');
  const offline = (...args) => docker('run', '--rm', '-v', `${project}_chain-data:/data`, image, ...args);
  offline('init');
  for (let block = 0; block < BLOCKS; block++) offline('mine', '--to', 'ab'.repeat(32));
  compose('up', '-d', '--wait');
  const seed = compose('ps', '-q', 'node');
  docker('run', '-d', '--name', newcomer, '--network', `${project}_default`, image, '--seeds', 'node:19090');
  await says(newcomer, `Up to date at block ${BLOCKS}`);
  await says(seed, `Connected to 1 node. Up to date at block ${BLOCKS}`);
  ok('an empty node downloads the whole chain from the seed node');

  const [{ HostConfig: host, NetworkSettings: network }] = JSON.parse(docker('inspect', seed));
  const open = Object.entries(network.Ports).filter(([, targets]) => targets?.length).map(([port]) => port);
  assert.deepEqual(open, ['19090/tcp']);
  assert.ok(host.ReadonlyRootfs && host.CapDrop.includes('ALL') && host.Memory > 0 && host.PidsLimit > 0);
  assert.ok(host.SecurityOpt.includes('no-new-privileges:true'));
  ok('the seed node opens the peer port only, and its container is locked down');
  console.log('PASS: image');
} catch (error) {
  console.error(error.stderr ?? '', error);
  process.exitCode = 1;
} finally {
  clean();
}
