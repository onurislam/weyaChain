// Checks every module of the web apps: syntax, and that each import and each file named in the
// HTML exists where the app's image has it (apps/Dockerfile puts shared/ inside the app).
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, readdirSync } from 'node:fs';

const APPS = ['explorer', 'wallet', 'miner', 'nodes'];
const dockerfile = readFileSync('apps/Dockerfile', 'utf8');
let problems = 0;
const fail = (text) => { console.error(text); problems++; };
for (const file of readdirSync('apps', { recursive: true }).map(String)) if (file.endsWith('.js')) execFileSync(process.execPath, ['--check', `apps/${file}`]);
for (const app of APPS) {
  const stage = dockerfile.split(/^FROM /m).find((part) => part.startsWith(`base AS ${app}\n`) || part.startsWith(`base AS ${app}\r\n`));
  if (!stage) { fail(`apps/Dockerfile has no target ${app}`); continue; }
  const shipped = [...stage.matchAll(/shared\/([\w.-]+)/g)].map((match) => match[1]).concat('base.css', 'icon.svg', 'copy.svg', 'dom.js', 'shell.js', 'api.js', 'json.js', 'format.js');
  const seen = new Set();
  const visit = (path, from) => {
    if (seen.has(path)) return;
    seen.add(path);
    if (!existsSync(`apps/${path}`)) return fail(`${from} needs apps/${path}, which does not exist`);
    if (path.startsWith('shared/') && !path.startsWith('shared/fonts/') && !shipped.includes(path.slice(7))) fail(`${from} needs apps/${path}, which the image of ${app} does not contain`);
    if (!path.endsWith('.js')) return;
    const text = readFileSync(`apps/${path}`, 'utf8');
    for (const [, target] of text.matchAll(/(?:from |import |new URL\(|import\()'(\.[^']+)'/g)) visit(new URL(target, `http://x/${path}`).pathname.slice(1), `apps/${path}`);
  };
  const html = readFileSync(`apps/${app}/index.html`, 'utf8');
  for (const [, target] of html.matchAll(/(?:src|href)="\/([^"#]+)"/g)) visit(target.startsWith('shared/') ? target : `${app}/${target}`, `apps/${app}/index.html`);
}
if (problems) process.exit(1);
console.log('every module and file of the four apps is in place');
