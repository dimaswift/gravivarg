#!/usr/bin/env node
// Web smoke test (real time, no virtual-time races): serves web/index.html + the wasm build
// over http, boots it in headless Chrome through the DevTools protocol, collects the page
// console until it matches --expect (or --timeout), saves a screenshot, and exits 0/1.
//
//   cargo build --target wasm32-unknown-emscripten -p gravivarg
//   node web/smoke.mjs                                          # windowed sandbox → banner
//   node web/smoke.mjs --query='?mode=nogpu&ticks=600&print-hash' --expect='"hash":"03dc39c41f5811cc"'
//
// Options: --profile=debug|release|web-dev  --query=?k=v  --expect=REGEX  --timeout=SECONDS
//          --out=DIR (default target/web-smoke)  --chrome=PATH (or $CHROME)
//          --allow-errors  (pass even if the page reported errors/exceptions, e.g. to test the
//                           error overlay; by default any page error fails the smoke test)
// Needs Node ≥ 22 (global WebSocket) and Google Chrome.
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdirSync, readFileSync, writeFileSync, existsSync, rmSync } from 'node:fs';
import { dirname, join, resolve, extname } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const opt = Object.fromEntries(process.argv.slice(2).map((a) => {
  const m = a.match(/^--([^=]+)=?(.*)$/);
  if (!m) { console.error(`bad argument ${a}`); process.exit(2); }
  return [m[1], m[2]];
}));
const profile = opt.profile || 'debug';
const query = opt.query || '';
const expect = new RegExp(opt.expect || 'sandbox \\(windowed, web\\)');
const timeoutS = +(opt.timeout || 20);
const allowErrors = 'allow-errors' in opt;
const out = resolve(opt.out || join(root, 'target/web-smoke'));
const chrome = opt.chrome || process.env.CHROME || '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const build = join(root, 'target/wasm32-unknown-emscripten', profile);

for (const f of ['gravivarg.js', 'gravivarg.wasm']) {
  if (!existsSync(join(build, f))) {
    console.error(`missing ${join(build, f)} — build first: cargo build --target wasm32-unknown-emscripten -p gravivarg`);
    process.exit(2);
  }
}
mkdirSync(out, { recursive: true });
const files = {
  '/index.html': join(root, 'web/index.html'),
  '/gravivarg.js': join(build, 'gravivarg.js'),
  '/gravivarg.wasm': join(build, 'gravivarg.wasm'),
};
const types = { '.html': 'text/html', '.js': 'text/javascript', '.wasm': 'application/wasm' };
const server = createServer((req, res) => {
  const path = new URL(req.url, 'http://x').pathname;
  const f = files[path === '/' ? '/index.html' : path];
  if (!f) { res.writeHead(404); res.end(); return; }
  const body = readFileSync(f);
  res.writeHead(200, { 'content-type': types[extname(f)] || 'application/octet-stream', 'content-length': body.length, 'cache-control': 'no-store' });
  res.end(body);
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const url = `http://127.0.0.1:${server.address().port}/index.html${query}`;

const profileDir = join(out, 'chrome-profile');
rmSync(profileDir, { recursive: true, force: true });
const proc = spawn(chrome, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profileDir}`, '--no-first-run',
  '--no-default-browser-check', '--window-size=1280,720', '--autoplay-policy=user-gesture-required', 'about:blank'],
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
  await new Promise((r) => setTimeout(r, 500)); // a few more frames before the screenshot
  const page = await send('Runtime.evaluate', { expression: 'JSON.stringify(window.gravivarg && {status: gravivarg.status, ready: gravivarg.ready, exitCode: gravivarg.exitCode, errors: gravivarg.errors})', returnByValue: true }, sessionId);
  const shot = await send('Page.captureScreenshot', { format: 'png' }, sessionId);
  writeFileSync(join(out, 'web.png'), Buffer.from(shot.data, 'base64'));
  console.log(lines.join('\n'));
  console.log(`page: ${page.result.value}`);
  console.log(`load+match: ${((Date.now() - t0) / 1000).toFixed(2)} s (incl. 0.5 s settle)`);
  const pageErrors = (JSON.parse(page.result.value || 'null')?.errors || []).length;
  if (!matched) console.log(`SMOKE FAILED: no console line matched ${expect} within ${timeoutS} s (${url})`);
  else if ((pageErrors || exceptions) && !allowErrors) console.log(`SMOKE FAILED: the page reported ${pageErrors} error(s), ${exceptions} exception(s) (${url}; pass --allow-errors if expected)`);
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
