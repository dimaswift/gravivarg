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
//          --regress       after the smoke, drive the engine through a small control bridge on
//                           this server (the page gets ?control=ws://…/engine&control-token=…) and
//                           check browser-only behaviour that broke before:
//                           - a devicePixelRatio change alone (same window size) reaches
//                             engine.mode window.dpi_scale (gap3-12);
//                           - save.write, then save.list until flushed, then a page reload: the
//                             save is still listed (IndexedDB persistence, gap3-1).
// Fails as well when the page requested a file the dist does not have (HTTP 404, anywhere but
// /favicon.ico): a missing package file, script or asset means a broken dist or a wrong path.
// Needs Node ≥ 22 (global WebSocket) and Google Chrome.
import { spawn } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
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
const known = ['dist', 'query', 'expect', 'timeout', 'out', 'chrome', 'width', 'height', 'settle', 'allow-errors', 'scene', 'regress'];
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
const regress = 'regress' in opt;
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
    if (path !== '/favicon.ico') served.missing.push(path);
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
// --regress: a minimal gv-mcp-like bridge on the same server (WebSocket upgrade on /engine): the
// engine dials in, says engine.hello, and answers JSON-RPC requests (docs/systems/control.md).
const bridge = { token: randomBytes(16).toString('hex'), conn: null, hellos: 0, nextId: 1, pending: new Map() };
server.on('upgrade', (req, socket) => {
  const u = new URL(req.url, 'http://x');
  if (!regress || u.pathname !== '/engine' || u.searchParams.get('token') !== bridge.token) {
    socket.end('HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n');
    return;
  }
  const accept = createHash('sha1').update(req.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
  socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
  const conn = {
    send(text) { if (!socket.destroyed) socket.write(wsFrame(1, Buffer.from(text))); },
  };
  let buf = Buffer.alloc(0);
  let parts = [];
  socket.on('data', (d) => {
    buf = Buffer.concat([buf, d]);
    for (;;) {
      if (buf.length < 2) return;
      const fin = buf[0] & 0x80, op = buf[0] & 0x0f, masked = buf[1] & 0x80;
      let len = buf[1] & 0x7f, off = 2;
      if (len === 126) { if (buf.length < 4) return; len = buf.readUInt16BE(2); off = 4; }
      else if (len === 127) { if (buf.length < 10) return; len = Number(buf.readBigUInt64BE(2)); off = 10; }
      const maskAt = off;
      if (masked) off += 4;
      if (buf.length < off + len) return;
      const payload = Buffer.from(buf.subarray(off, off + len));
      if (masked) for (let i = 0; i < len; i++) payload[i] ^= buf[maskAt + (i & 3)];
      buf = buf.subarray(off + len);
      if (op === 8) { socket.end(wsFrame(8, payload.subarray(0, 2))); return; }
      if (op === 9) { socket.write(wsFrame(10, payload)); continue; }
      if (op > 2) continue; // pong and reserved opcodes; text, binary and continuations are JSON
      parts.push(payload);
      if (!fin) continue;
      const text = Buffer.concat(parts).toString('utf8');
      parts = [];
      onBridgeMessage(conn, text);
    }
  });
  socket.on('error', () => {});
  socket.on('close', () => { if (bridge.conn === conn) bridge.conn = null; });
});
function wsFrame(op, payload) {
  const n = payload.length;
  const head = n < 126 ? Buffer.from([0x80 | op, n])
    : n < 65536 ? Buffer.from([0x80 | op, 126, n >> 8, n & 255])
      : Buffer.concat([Buffer.from([0x80 | op, 127]), (() => { const b = Buffer.alloc(8); b.writeBigUInt64BE(BigInt(n)); return b; })()]);
  return Buffer.concat([head, payload]);
}
function onBridgeMessage(conn, text) {
  let msg;
  try { msg = JSON.parse(text); } catch { return; }
  if (msg.method === 'engine.hello') { bridge.conn = conn; bridge.hellos++; return; }
  const p = msg.id !== undefined && bridge.pending.get(msg.id);
  if (!p) return; // pushed logs and events
  bridge.pending.delete(msg.id);
  msg.error ? p.rej(new Error(`${p.method}: ${JSON.stringify(msg.error)}`)) : p.res(msg.result);
}
function engineCall(method, params = {}, timeoutMs = 15000) {
  if (!bridge.conn) return Promise.reject(new Error(`${method}: no engine connected`));
  const id = bridge.nextId++;
  return new Promise((res, rej) => {
    const t = setTimeout(() => { bridge.pending.delete(id); rej(new Error(`${method}: no reply in ${timeoutMs} ms`)); }, timeoutMs);
    bridge.pending.set(id, { method, res: (v) => { clearTimeout(t); res(v); }, rej: (e) => { clearTimeout(t); rej(e); } });
    bridge.conn.send(JSON.stringify({ jsonrpc: '2.0', id, method, params }));
  });
}
async function until(what, timeoutMs, probe) {
  const t0 = Date.now();
  let last;
  for (;;) {
    last = await probe();
    if (last.ok) return last.value;
    if (Date.now() - t0 > timeoutMs) throw new Error(`${what}: not within ${timeoutMs} ms (last: ${JSON.stringify(last.value)})`);
    await new Promise((r) => setTimeout(r, 100));
  }
}

await new Promise((r) => server.listen(0, '127.0.0.1', r));
const port = server.address().port;
if (regress) query += `${query ? '&' : '?'}control=${encodeURIComponent(`ws://127.0.0.1:${port}/engine`)}&control-token=${bridge.token}`;
const url = `http://127.0.0.1:${port}/index.html${query}`;
const shownUrl = url.replace(bridge.token, '<token>');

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

// --regress steps (the engine is up and the smoke passed). Throws on the first failure.
async function runRegress(sessionId) {
  const report = [];
  const page = async (expr) => (await send('Runtime.evaluate', { expression: expr, returnByValue: true }, sessionId)).result.value;
  const connected = async (what, after) => {
    await until(what, 30000, async () => ({ ok: bridge.hellos > after && !!bridge.conn, value: { hellos: bridge.hellos } }));
    await engineCall('engine.wait_ready', { timeout_s: 30 }, 35000);
  };
  await connected('regress: the engine dials in to the smoke bridge', 0);

  // 1. a devicePixelRatio change alone (no resize event) must reach the engine
  const mode = await engineCall('engine.mode');
  if (!mode.window) throw new Error(`regress dpr: engine.mode has no window (mode ${mode.mode}); --regress needs the windowed mode`);
  const [w, h, dpr] = await page('[innerWidth, innerHeight, devicePixelRatio]');
  const target = dpr * 2;
  // width/height 0 = keep the window size: only the device scale factor changes
  await send('Emulation.setDeviceMetricsOverride', { width: 0, height: 0, deviceScaleFactor: target, mobile: false }, sessionId);
  const [w2, h2, dpr2] = await page('[innerWidth, innerHeight, devicePixelRatio]');
  if (w2 !== w || h2 !== h || dpr2 !== target) throw new Error(`regress dpr: the override was not DPR-only: ${w}x${h}@${dpr} -> ${w2}x${h2}@${dpr2}`);
  const win = await until(`regress dpr: engine.mode window.dpi_scale follows devicePixelRatio ${dpr} -> ${target}`, 5000, async () => {
    const m = await engineCall('engine.mode');
    return { ok: m.window && m.window.dpi_scale === target, value: m.window };
  });
  await send('Emulation.clearDeviceMetricsOverride', {}, sessionId);
  report.push(`regress dpr: devicePixelRatio ${dpr} -> ${target} at ${w}x${h}: engine window ${JSON.stringify(win)}`);

  // 2. a save must outlive a page reload (IndexedDB)
  const name = 'smoke-regress';
  const names = (l) => l.saves.map((s) => s.name);
  await engineCall('save.write', { name, label: 'web/smoke.mjs --regress' });
  const flushed = await until(`regress save: save.list flushed with '${name}'`, 10000, async () => {
    const l = await engineCall('save.list');
    return { ok: l.flushed && names(l).includes(name), value: { storage: l.storage, persistent: l.persistent, flushed: l.flushed, saves: names(l) } };
  });
  if (!flushed.persistent) throw new Error(`regress save: the storage (${flushed.storage}) is not persistent`);
  const hellos = bridge.hellos;
  await send('Page.reload', { ignoreCache: true }, sessionId);
  await connected('regress save: the engine dials in again after the reload', hellos);
  // the IndexedDB populate finishes asynchronously: save.list says "not ready" until then
  const listed = await until(`regress save: '${name}' listed after the reload`, 10000, async () => {
    try {
      const l = await engineCall('save.list');
      return { ok: names(l).includes(name), value: { storage: l.storage, saves: names(l) } };
    } catch (e) { return { ok: false, value: e.message }; }
  });
  report.push(`regress save: '${name}' written, flushed to ${flushed.storage}, listed after a reload (${listed.saves.length} save(s))`);
  return report;
}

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
  if (!matched) console.log(`SMOKE FAILED: no console line matched ${expect} within ${timeoutS} s (${shownUrl})`);
  else if (served.missing.length) console.log(`SMOKE FAILED: the page requested ${served.missing.length} file(s) the dist does not have: ${served.missing.join(', ')} (${shownUrl})`);
  else if ((pageErrors || exceptions) && !allowErrors) console.log(`SMOKE FAILED: the page reported ${pageErrors} error(s), ${exceptions} exception(s) (${shownUrl}; pass --allow-errors if expected)`);
  else if (regress) {
    const t1 = Date.now();
    const report = await runRegress(sessionId);
    const after = await send('Runtime.evaluate', { expression: 'JSON.stringify(window.gravivarg && gravivarg.errors)', returnByValue: true }, sessionId);
    const errorsAfter = JSON.parse(after.result.value || '[]') || [];
    console.log(report.join('\n'));
    if (served.missing.length) console.log(`REGRESS FAILED: the page requested file(s) the dist does not have: ${served.missing.join(', ')}`);
    else if ((errorsAfter.length || exceptions) && !allowErrors) console.log(`REGRESS FAILED: the page reported ${errorsAfter.length} error(s), ${exceptions} exception(s): ${errorsAfter.join(' | ')}`);
    else { console.log(`SMOKE OK, REGRESS OK in ${((Date.now() - t1) / 1000).toFixed(2)} s (${shownUrl}; screenshot ${join(out, 'web.png')})`); code = 0; }
  } else { console.log(`SMOKE OK (${shownUrl}; screenshot ${join(out, 'web.png')})`); code = 0; }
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
