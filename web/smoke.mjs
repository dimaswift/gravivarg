#!/usr/bin/env node
// Web smoke test (real time, no virtual-time races): serves an assembled web build (default
// dist/web from `cargo xtask web`: page shell, gravivarg.js/.wasm, packages/ + index.json) over
// http with Range support, boots it in headless Chrome through the DevTools protocol, collects
// the page console until it matches --expect (or --timeout), saves a screenshot, and exits 0/1.
//
//   cargo xtask web                                             # build + assemble dist/web
//   node web/smoke.mjs                                          # windowed: start scene loaded
//   node web/smoke.mjs --query='?mode=nogpu&ticks=600&print-hash' --expect='"hash":"<native hash>"'
//   node web/smoke.mjs --query='?exit-after=1' --expect='exit 0'             # clean shutdown
//   node web/smoke.mjs --query='?mdoe=nogpu' --expect='did you mean' --allow-errors
//   node web/smoke.mjs --scene=web/smoke/parts.scene.json                    # cooked parts, WebGL2
// The native reference hash: cargo run -p gravivarg -- --mode=nogpu --ticks=600 --print-hash
//
// Options: --dist=DIR (default dist/web)  --query=?k=v  --expect=REGEX  --timeout=SECONDS
//          --out=DIR (default target/web-smoke)  --chrome=PATH (or $CHROME)
//          --width=PX --height=PX (window, default 1280x720)  --settle=MS (default 500)
//          --allow-errors  (pass even if the page reported errors/exceptions, e.g. to test the
//                           error overlay; by default any page error fails the smoke test)
//          --scene=FILE    a scene JSON on disk, served as <pkg>:/scenes/smoke/<name> (pkg = core,
//                           else the first package; added to the served index.json, nothing is
//                           written) and loaded with ?scene=… instead of the start scene
// Fails as well when a file under packages/ was requested but missing (HTTP 404): the browser
// mounts packages through packages/index.json, so a 404 there means a broken dist.
// Needs Node ≥ 22 (global WebSocket) and Google Chrome.
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdirSync, readFileSync, writeFileSync, existsSync, rmSync, statSync } from 'node:fs';
import { basename, dirname, join, resolve, extname, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const opt = Object.fromEntries(process.argv.slice(2).map((a) => {
  const m = a.match(/^--([^=]+)=?(.*)$/);
  if (!m) { console.error(`bad argument ${a}`); process.exit(2); }
  return [m[1], m[2]];
}));
const known = ['dist', 'query', 'expect', 'timeout', 'out', 'chrome', 'width', 'height', 'settle', 'allow-errors', 'scene'];
for (const k of Object.keys(opt)) {
  if (!known.includes(k)) { console.error(`unknown option --${k} (known: ${known.map((x) => '--' + x).join(' ')})`); process.exit(2); }
}
const dist = resolve(opt.dist || join(root, 'dist/web'));
let query = opt.query || '';
const expect = new RegExp(opt.expect || 'scene \\S+: spawned \\d+ entities');
const timeoutS = +(opt.timeout || 30);
const settleMs = +(opt.settle || 500);
const [width, height] = [+(opt.width || 1280), +(opt.height || 720)];
const allowErrors = 'allow-errors' in opt;
const out = resolve(opt.out || join(root, 'target/web-smoke'));
const chrome = opt.chrome || process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';

for (const f of ['index.html', 'gravivarg.js', 'gravivarg.wasm']) {
  if (!existsSync(join(dist, f))) {
    console.error(`missing ${join(dist, f)} — assemble the web build first: cargo xtask web (or --no-build after a cargo build)`);
    process.exit(2);
  }
}
if (!existsSync(join(dist, 'packages/index.json'))) console.error(`warning: ${join(dist, 'packages/index.json')} is missing; the browser cannot mount packages`);
mkdirSync(out, { recursive: true });

// --scene: serve a scene file from disk as if it were part of a package (in-memory index.json).
const injected = new Map();
if (opt.scene) {
  const index = JSON.parse(readFileSync(join(dist, 'packages/index.json'), 'utf8'));
  const pkg = index.packages.find((p) => p.dir === 'core') || index.packages[0];
  if (!pkg) { console.error('--scene: packages/index.json lists no package'); process.exit(2); }
  const rel = `scenes/smoke/${basename(opt.scene)}`;
  const body = readFileSync(resolve(opt.scene));
  pkg.files = pkg.files.filter((f) => f.path !== rel).concat([{ path: rel, size: body.length }]);
  pkg.files.sort((a, b) => (Buffer.compare(Buffer.from(a.path), Buffer.from(b.path))));
  injected.set('/packages/index.json', Buffer.from(JSON.stringify(index)));
  injected.set(`/packages/${pkg.dir}/${rel}`, body);
  query += `${query ? '&' : '?'}scene=${encodeURIComponent(`${pkg.dir}:/${rel}`)}`;
}

const types = {
  '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.wasm': 'application/wasm',
  '.json': 'application/json', '.toml': 'text/plain', '.lua': 'text/plain', '.png': 'image/png',
};
const served = { files: 0, bytes: 0, packages: 0, missing: [] };
const server = createServer((req, res) => {
  const path = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  const file = resolve(dist, '.' + (path === '/' ? '/index.html' : path));
  let st = null;
  try { st = (file === dist || file.startsWith(dist + sep)) ? statSync(file) : null; } catch { st = null; }
  if (!injected.has(path) && (!st || !st.isFile())) {
    if (path.startsWith('/packages/')) served.missing.push(path);
    res.writeHead(404, { 'cache-control': 'no-store' }); res.end(); return;
  }
  const body = injected.get(path) || readFileSync(file);
  const headers = { 'content-type': types[extname(file)] || 'application/octet-stream', 'cache-control': 'no-store', 'accept-ranges': 'bytes' };
  let status = 200;
  let chunk = body;
  const range = /^bytes=(\d*)-(\d*)$/.exec(req.headers.range || '');
  if (range) {
    let start = range[1] === '' ? Math.max(0, body.length - +range[2]) : +range[1];
    let end = range[1] === '' || range[2] === '' ? body.length - 1 : Math.min(+range[2], body.length - 1);
    if (start > end || start >= body.length) {
      res.writeHead(416, { 'content-range': `bytes */${body.length}`, 'cache-control': 'no-store' }); res.end(); return;
    }
    status = 206;
    chunk = body.subarray(start, end + 1);
    headers['content-range'] = `bytes ${start}-${end}/${body.length}`;
  }
  headers['content-length'] = chunk.length;
  served.files++;
  served.bytes += chunk.length;
  if (path.startsWith('/packages/')) served.packages++;
  res.writeHead(status, headers);
  res.end(req.method === 'HEAD' ? undefined : chunk);
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const url = `http://127.0.0.1:${server.address().port}/index.html${query}`;

const profileDir = join(out, 'chrome-profile');
rmSync(profileDir, { recursive: true, force: true });
const proc = spawn(chrome, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profileDir}`, '--no-first-run',
  '--no-default-browser-check', `--window-size=${width},${height}`, '--autoplay-policy=user-gesture-required', 'about:blank'],
  { stdio: ['ignore', 'ignore', 'pipe'] });
let chromeLog = '';
const wsUrl = await new Promise((res, rej) => {
  const t = setTimeout(() => rej(new Error('chrome did not start (no DevTools URL)')), 15000);
  proc.stderr.on('data', (d) => {
    chromeLog += d;
    const m = chromeLog.match(/DevTools listening on (ws:\/\/\S+)/);
    if (m) { clearTimeout(t); res(m[1]); }
  });
  proc.on('exit', (c) => rej(new Error(`chrome exited (${c}) before DevTools was ready`)));
});

const ws = new WebSocket(wsUrl);
await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
let nextId = 1;
const pending = new Map();
const lines = [];
let matched = false;
let exceptions = 0;
ws.onmessage = (ev) => {
  const msg = JSON.parse(ev.data);
  if (msg.id && pending.has(msg.id)) {
    const { res, rej } = pending.get(msg.id);
    pending.delete(msg.id);
    msg.error ? rej(new Error(JSON.stringify(msg.error))) : res(msg.result);
  } else if (msg.method === 'Runtime.consoleAPICalled') {
    const text = msg.params.args.map((a) => a.value ?? a.description ?? '').join(' ');
    lines.push(`[${msg.params.type}] ${text}`);
    if (expect.test(text)) matched = true;
  } else if (msg.method === 'Runtime.exceptionThrown') {
    const d = msg.params.exceptionDetails;
    lines.push(`[exception] ${d.exception?.description || d.text}`);
    exceptions++;
  }
};
const send = (method, params = {}, sessionId) => new Promise((res, rej) => {
  const id = nextId++;
  pending.set(id, { res, rej });
  ws.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }));
});

let code = 1;
try {
  const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
  await send('Runtime.enable', {}, sessionId);
  await send('Page.enable', {}, sessionId);
  await send('Page.navigate', { url }, sessionId);
  const t0 = Date.now();
  while (!matched && Date.now() - t0 < timeoutS * 1000) await new Promise((r) => setTimeout(r, 100));
  await new Promise((r) => setTimeout(r, settleMs)); // a few more frames before the screenshot
  const page = await send('Runtime.evaluate', { expression: 'JSON.stringify(window.gravivarg && {status: gravivarg.status, ready: gravivarg.ready, exitCode: gravivarg.exitCode, errors: gravivarg.errors})', returnByValue: true }, sessionId);
  const shot = await send('Page.captureScreenshot', { format: 'png' }, sessionId);
  writeFileSync(join(out, 'web.png'), Buffer.from(shot.data, 'base64'));
  console.log(lines.join('\n'));
  console.log(`page: ${page.result.value}`);
  console.log(`served: ${served.files} responses, ${(served.bytes / 1048576).toFixed(2)} MB, ${served.packages} from packages/${served.missing.length ? `; MISSING: ${served.missing.join(', ')}` : ''}`);
  console.log(`load+match: ${((Date.now() - t0) / 1000).toFixed(2)} s (incl. ${(settleMs / 1000).toFixed(1)} s settle)`);
  const pageErrors = (JSON.parse(page.result.value || 'null')?.errors || []).length;
  if (!matched) console.log(`SMOKE FAILED: no console line matched ${expect} within ${timeoutS} s (${url})`);
  else if ((pageErrors || exceptions || served.missing.length) && !allowErrors) console.log(`SMOKE FAILED: the page reported ${pageErrors} error(s), ${exceptions} exception(s), ${served.missing.length} missing package file(s) (${url}; pass --allow-errors if expected)`);
  else { console.log(`SMOKE OK (${url}; screenshot ${join(out, 'web.png')})`); code = 0; }
} catch (e) {
  console.log(lines.join('\n'));
  console.log(`SMOKE ERROR: ${e.message}`);
} finally {
  writeFileSync(join(out, 'console.txt'), lines.join('\n') + '\n');
  ws.close();
  proc.kill();
  server.close();
}
process.exit(code);
