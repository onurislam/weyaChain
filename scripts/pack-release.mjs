// Packs a program for people who download it: with the licence and a short explanation.
//   node scripts/pack-release.mjs target/release/weyachain-node linux-x64
// Writes dist/weyachain-node-<version>-<system>.zip for Windows and .tar.gz for the others.
import { execFileSync } from 'node:child_process';
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';

const [program, system] = process.argv.slice(2);
if (!/^(windows|macos|linux)-(x64|arm64)$/.test(system ?? '')) throw new Error('usage: pack-release.mjs <program> <windows|macos|linux>-<x64|arm64>');
const os = system.split('-')[0];
const version = execFileSync(resolve(program), ['--version'], { encoding: 'utf8' }).trim().split(' ')[1];
const name = `weyachain-node-${version}-${system}`;

const start = {
  windows: `Double-click weyachain-node.exe. Windows warns about it, because the file has no paid
certificate: choose "More info", then "Run anyway".`,
  macos: `Double-click weyachain-node. macOS refuses the first time, because the file has no paid
certificate: open System Settings, "Privacy & Security", and choose "Open Anyway". Or run
this in a terminal, in this folder:
  xattr -d com.apple.quarantine weyachain-node && ./weyachain-node`,
  linux: `Run it in a terminal, in this folder:
  ./weyachain-node`,
}[os];
const data = { windows: '%LOCALAPPDATA%\\WeyaChain', macos: '~/Library/Application Support/WeyaChain', linux: '~/.local/share/weyachain' }[os];
const readme = `WeyaChain node ${version}
${'='.repeat(15 + version.length)}

This program makes your computer part of the WeyaChain testnet. Its coins are for testing and
worth nothing.

START
${start}

It downloads the chain, checks every block and says how it is going. To stop it, close the
window or press Ctrl+C. The next time it goes on where it stopped.

If it says that it knows no other node, start it in a terminal with an address you were given:
  ${os === 'windows' ? 'weyachain-node' : './weyachain-node'} --seeds HOST:PORT

GOOD TO KNOW
- The chain is kept in ${data}
- Nobody can connect to your computer. If you want that, forward a port to it and start with
  --public HOST:PORT
- Other nodes see your IP address, as with any connection. The public list of nodes shows
  only your country, or the city of a node that was started with --public.
- "weyachain-node help" lists all options.

CHECK THE DOWNLOAD
The file SHA256SUMS of the release has the checksums. With the GitHub command line tool you can
check that the file was built from the public source code:
  gh attestation verify <file> --repo onurislam/weyaChain

Source code, licence (AGPL-3.0) and documentation: https://github.com/onurislam/weyaChain
`;

const work = mkdtempSync(join(tmpdir(), 'weya-pack-'));
try {
  const folder = join(work, name);
  mkdirSync(folder);
  const copy = join(folder, basename(program));
  copyFileSync(program, copy);
  chmodSync(copy, 0o755);
  const text = (file, content) => writeFileSync(join(folder, file), os === 'windows' ? content.replace(/\r?\n/g, '\r\n') : content.replaceAll('\r\n', '\n'));
  text('README.txt', readme);
  text('LICENSE.txt', readFileSync(new URL('../LICENSE', import.meta.url), 'utf8'));
  mkdirSync('dist', { recursive: true });
  const target = resolve('dist', `${name}.${os === 'windows' ? 'zip' : 'tar.gz'}`);
  rmSync(target, { force: true });
  if (os === 'windows') {
    // The tar of Windows writes zip files. Another one may come first in the PATH.
    execFileSync(join(process.env.SystemRoot, 'System32', 'tar.exe'), ['-a', '-c', '-f', target, name], { cwd: work });
  } else {
    execFileSync('tar', ['--owner=0', '--group=0', '-czf', target, name].slice(os === 'macos' ? 2 : 0), { cwd: work });
  }
  console.log(target);
} finally {
  rmSync(work, { recursive: true, force: true });
}
