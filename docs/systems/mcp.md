# MCP server and engine bridge: `apps/gv-mcp`

## Purpose

`gv-mcp` lets an agent (Claude Code, or any MCP client) drive gravivarg engines:

```
agent ⇄ MCP (stdio, JSON-RPC) ⇄ gv-mcp ⇄ WebSocket bridge on 127.0.0.1 ⇄ engines (gv_control::Hub)
```

It is a single binary with two halves running on one tokio current-thread runtime:

- **MCP server** (rmcp, stdio). It offers ten tools and short instructions. stdout carries only
  MCP frames. Diagnostics go to stderr.
- **Bridge**: a WebSocket listener that engines dial into. Native, headless, nogpu, browser and
  node (wasm) builds all connect the same way. The bridge authenticates engines, names them `e1`, `e2`, ...,
  forwards JSON-RPC calls, and keeps pushed log records and lifecycle events. These survive
  engine crashes. It writes `.gravivarg/bridge.json`, so engines started with `--control=auto`
  find it.

The engine side is described in [control.md](control.md). Commands and the agent test client
are described in [tooling.md](tooling.md).

## Running it

`.mcp.json` at the repo root registers the server as `gravivarg`:

```sh
sh -c 'cd "$(git rev-parse --show-toplevel 2>/dev/null || pwd)" &&
       if [ -x tools/bin/gv-mcp ]; then exec tools/bin/gv-mcp; else exec cargo run --quiet -p gv-mcp; fi'
```

- **Preferred:** `cargo xtask mcp --install` builds a release binary and copies it to
  `tools/bin/gv-mcp`. Startup is then instant and does not take the cargo build lock, which
  matters while the agent is also building the engine.
- **Fallback:** with no binary installed, `cargo run --quiet -p gv-mcp` builds on first use. The
  first start takes about a minute, and the MCP client may time out once. Run
  `cargo build -p gv-mcp` first if that happens.
- After you change gv-mcp, run `cargo xtask mcp --install` again, or delete `tools/bin/gv-mcp`
  so the fallback rebuilds it. Otherwise the client keeps running the stale binary.

Command line: `gv-mcp [--port N] [--root DIR] [--state DIR]`.

| Option | Default | Notes |
|---|---|---|
| `--port` | `$GV_BRIDGE_PORT` or 47800 | 0 means any free port. If the port is taken, the bridge falls back to a free one. |
| `--root` | `$GV_ROOT` or the nearest workspace `Cargo.toml` above the cwd | |
| `--state` | `$GV_STATE_DIR` or `<root>/.gravivarg` | |

SIGINT, SIGTERM, SIGHUP and stdin EOF all shut down cleanly: engines it launched are stopped,
and `bridge.json` is removed if it is still ours.

### State directory (`.gravivarg/`, git-ignored)

| Path | Contents |
|---|---|
| `bridge.json` | `{port, token, pid, url, root, version, started_unix}`, mode 0600, written atomically |
| `logs/<id>.log` | stderr of a launched native engine (cargo build output included) |
| `logs/<id>-web.log` | the `cargo xtask web --serve` output plus the browser console forwarded by the dev server |
| `shots/<engine>-t<tick>-<unix>-<n>.png` | full-size screenshots |
| `web/<id>/` | assembled web build for a web launch |
| `chrome/<id>/` | throwaway Chrome profile |

## Tools

Every tool that targets an engine takes `engine: "eN"`. The default is the most recent connected
engine (`logs` also accepts a disconnected one). Results are compact JSON text. A failure
returns `isError: true` with `{"error": {code, message, data:{hint, ...}}}`.

| Tool | Annotations | Params (defaults) | Result |
|---|---|---|---|
| `engine_launch` | not read-only, not destructive | `mode: nogpu\|headless\|windowed\|web\|node`, `args: []`, `release: false`, `paused` (true for nogpu, headless and node), `bin` (native: prebuilt binary, default `$GV_ENGINE_BIN`; node: prebuilt `gravivarg.js`), `visible: false` (web: show Chrome), `timeout_s: 300` | `{engine:<engine entry as in engine_list>, status:<sim.status>, content:<engine.wait_ready reply>, logs:<log file>}`. After connecting it waits for `engine.wait_ready` (content booted, nothing simulation-critical loading), so `step` works at once; `content` is null for engines without that method (the echo engine). If the engine is still building when `timeout_s` runs out, it returns `{engine, ready:false, state:"launching", logs, hint}`; if it connected but content is still loading, `{engine, ready:false, state:"loading", content:<error>, status, logs, hint}`. |
| `engine_attach` | read-only | `timeout_s: 30`, `new: false` | Waits for an engine started elsewhere (`--control=auto`, or a page with `?control=auto`). |
| `engine_list` | read-only | `status: true` | `{bridge:{url, port, pid, root, discovery_file}, default_engine, engines:[{id, state, client_name, target, pid, engine_version, plugins, methods, launched:{mode, paused, log, command, page}, exit, status}], recent_events:[...]}` |
| `engine_stop` | destructive, idempotent | `engine`, `all: false` | Sends `control.quit`, waits up to 3 s, then kills processes this bridge launched. |
| `discover` | read-only | `group`, `method`, `types: false`, `engine` | Proxies `rpc.discover`. With no args it lists one line per method plus the groups and component/resource names. `{group}` or `{method}` returns only the full method schemas (the name lists are dropped, ≈1 KB less). An unknown `method` is METHOD_NOT_FOUND and an unknown `group` INVALID_PARAMS, both with `data.similar` (where `rpc.discover` itself returns an empty list). |
| `call` | not read-only | `method`, `params: {}`, `engine`, `timeout_s: 30` | The method's result, unchanged |
| `batch` | not read-only | `calls: [{method, params}]`, `atomic: false`, `stop_on_error: true`, `engine`, `timeout_s: 60` | Proxies `rpc.batch` and returns `{tick, failed, rolled_back, results:[...]}`. If any call fails, the tool result is an error that still carries the full result. |
| `step` | not read-only | `ticks: 1` (≤ 100000), `hash: false`, `engine`, `timeout_s: 120` | `sim.step` result: `sim.status` plus `ticks_run`, `wall_ms` and `hash` |
| `screenshot` | read-only | `width: 320`, `height: 180`, `engine`, `timeout_s: 30` | An MCP **image** block plus a JSON caption `{tick, width, height, path}`. Images over 1024 px are box-downscaled for the inline copy. The full PNG is saved under `shots/`. On an engine that cannot render, the engine's error gains `data.tool_hint` naming `engine_launch {"mode":"headless"}`. |
| `logs` | read-only | `engine`, `after` (cursor), `level: info`, `target` (prefix), `limit: 100` (≤ 1000), `source: auto\|engine\|bridge\|stderr`, `json: false` | One line per record, `#seq tTick LEVEL target: msg`, followed by `cursor`. `auto` uses the engine's `log.tail` when connected. Otherwise it uses the bridge buffer plus the process stderr tail, which also covers build errors and panics. |

Every params struct uses `deny_unknown_fields`, so a misspelt argument returns a protocol error
that names the field.

### Instructions (sent in `initialize`, 13 lines)

The instructions tell the agent:

- how to launch (the five modes, `node` for native vs wasm checks) or attach (`--control=auto`);
- that engines boot the `packages/` content, and `world.query` lists it;
- to `discover` once and then use `call` / `batch`, preferring `batch` (one round trip, at one
  frame boundary);
- that Lua runs through `call script.eval`, and scripts use the same methods via `gv.call`;
- that the simulation is deterministic: `step {ticks, hash:true}`;
- the main inspection methods;
- to call `snapshot.save` before risky edits;
- how screenshots are sized and saved;
- how `logs` cursors and crash fallbacks work;
- the error shape (`follow the hint`);
- how to target one of several engines with `engine:"eN"`;
- to `engine_stop` and relaunch after changing engine code.

The source text is `tools.rs::INSTRUCTIONS`, and a unit test keeps it between 8 and 20 lines.

## Launch modes

| mode | What runs | Paused by default |
|---|---|---|
| `nogpu` | `cargo run -p gravivarg [--release] -- --mode=nogpu --control=<url>` (or `bin`) | yes |
| `headless` | the same command with `--mode=headless` (offscreen rendering, screenshots) | yes |
| `windowed` | the same command with `--mode=windowed` | no |
| `web` | `cargo xtask web --serve --port <free> --profile web-dev\|web-size --dist .gravivarg/web/<id>`, then Chrome (`--headless=new` unless `visible`) on `index.html?control=<url>&control-token=<t>&<args as k=v>` | no |
| `node` | `cargo build -p gravivarg --target wasm32-unknown-emscripten [--release]` (output in the engine log), then `node <target>/wasm32-unknown-emscripten/<debug\|release>/gravivarg.js --mode=nogpu --control=<url> --control-token=<t> <args>` in the project root; with `bin`, node runs that `.js` at once | yes |

- The control URL is `ws://127.0.0.1:<port>/engine/<id>[/paused]`. The launch id ties the
  connection to the process, and the path segment survives being nested in a page URL.
- The token goes in the environment (`GV_CONTROL_TOKEN`), not in argv, for native engines.
  Node is the exception: emscripten does not expose node's environment to the program, so the
  token is passed as `--control-token` (visible to local `ps`; valid only for this bridge run). `GV_CONTROL_URL` is
  removed from the child's environment. `GV_CONTROL_PARENT_PID` is set to gv-mcp's pid, so the
  engine exits if gv-mcp dies.
- `args` that start with `--control` are rejected with BAD_ARGS. `bin` together with
  `mode: web` is also rejected. Node always runs `--mode=nogpu` (a `--mode` in `args` is dropped).
- `release: true` with `mode: web` builds the `web-size` profile, which aborts on panic: a
  panic ends the page's engine and its connection instead of returning PANIC 1005 and setting
  `last_panic` (`engine.mode` reports `panic: "abort"`). Native and node release builds still
  unwind. Use the default (`web-dev`) for agent sessions that may hit bugs.
- Node launches build in the background: the tool call waits for the build, then the connection,
  within `timeout_s`. A failed build is LAUNCH_FAILED with the compiler output in `log_tail`.
  `engine_stop` during the build kills cargo and no node process is started.
- `launch` waits until one of these happens:
  - the engine connects: it returns ready, with `sim.status` and recent logs;
  - the process exits: LAUNCH_FAILED with the exit status, the log tail and the recent events,
    which shows the compile error when a build fails;
  - the timeout runs out: it returns `ready:false`, and the engine may still connect later.
- The web server child gets `GV_EXIT_ON_STDIN_EOF=1` and a pipe as stdin, so it exits when
  gv-mcp exits. The page URL shown to the agent has the token redacted.

## Errors

The bridge's own codes are listed below. Engine errors (`-32601` METHOD_NOT_FOUND with
`data.similar`, `-32602` INVALID_PARAMS, `1002` BAD_STATE, ...) pass through unchanged, except
that `screenshot` adds `data.tool_hint`. `discover` reports unknown names with the engine's codes
(above).

| Code | Name | When |
|---|---|---|
| -32010 | NO_ENGINE | No engine is connected. The hint says to `engine_launch` or `engine_attach`. If an engine is still launching, the message says so. |
| -32011 | UNKNOWN_ENGINE | No engine has that `engine` id. |
| -32012 | DISCONNECTED | The engine went away before replying. The hint points to `logs`. |
| -32013 | TIMEOUT | No reply within `timeout_s`. The call may still complete in the engine. |
| -32014 | LAUNCH_FAILED | The process exited or could not be spawned. The error includes the exit status and the log tail. |
| -32015 | BAD_ARGS | A tool argument is out of range or not allowed: a timeout, `ticks`, the size, `--control` in `args`, or `params` that are not an object. |
| -32016 | BAD_REPLY | The engine replied, but not in the expected shape, for example a screenshot without a PNG. |

## Security

- The bridge binds to **127.0.0.1** only.
- Every engine connection must pass three checks:
  - the path is `/engine...` (otherwise 404);
  - the `token` query matches a 128-bit random token, compared in constant time (otherwise 401);
  - any `Origin` header is `http(s)://localhost|127.x.x.x|[::1]` (otherwise 403). This stops
    other web pages from attaching.
- `bridge.json` holds the token and is mode 0600.
- Rejections are logged as events, so `engine_list` (`recent_events`) shows a stale engine that
  keeps knocking with an old token.
- Tokens are never shown in tool results: page URLs and targets are redacted, and every tool
  result text has the bridge token replaced by `<token>` (a node engine's `engine.mode` echoes
  its argv).

## Determinism notes

gv-mcp adds no state of its own to the simulation. `call`, `batch` and `step` are forwarded
one-to-one, in order, per engine. Calls from one agent are serialized per engine by the
engine-side queue. A `batch` runs inside one frame boundary in the engine (`rpc.batch`).
`step {hash:true}` and `snapshot.save`/`load` are the determinism tools. The e2e tests check
that replaying from a snapshot gives the same hash, and that the native and wasm builds give the
same hash.

## Measured performance

The measurements use the debug gv-mcp binary, the debug echo engine and an Apple Silicon Mac.

| What | Result |
|---|---|
| MCP `tools/call` round trip (`call sim.status`, 200 samples, Python client) | p50 0.39–0.43 ms, p95 0.74–0.83 ms, max 1.4–3.3 ms (3 runs) |
| The same from the Rust e2e (200 samples) | p50 0.37–0.40 ms, p95 0.8–1.1 ms (one noisy run under load: p50 1.2 ms, p95 9.6 ms) |
| Of that, the bridge ⇄ engine WebSocket hop alone | p50 0.10–0.19 ms (see control.md) |
| `engine_launch nogpu` with a prebuilt echo engine (`bin`) | 0.33–0.8 s to ready |
| `engine_launch web` with a prebuilt wasm build (server start, Chrome start, connect) | 1.3–1.5 s |

A cold `engine_launch` without `bin` is dominated by `cargo build`.

The real engine (`engine_e2e.py`, debug gravivarg and gv-mcp, M1 Max, 3 runs on a busy machine
with load ≈ 20 on 10 cores; it writes the figures to `target/engine-e2e-metrics.json`):

| What | p50 | p95 |
|---|---|---|
| `call sim.status`, nogpu, 200 samples | 0.45–0.50 ms | 1.3–2.0 ms |
| `step {ticks:60}`, nogpu, 50 samples (engine `wall_ms` p50 1.8–2.1) | 2.8–3.2 ms | 6.3–6.4 ms |
| `batch` of 5 reads, nogpu | 2.2–3.9 ms | 4.0–6.1 ms |
| `screenshot` 320×180, headless, 20 samples | 12–16 ms | 17–24 ms |
| `screenshot` 1280×720, headless, 5 samples | 290–370 ms | 320–390 ms |
| `step {ticks:60}`, headless | 3.7–4.2 ms | 6.5–11 ms |
| `call sim.status` / `step 60`, node (wasm, main loop ~16 ms) | 16–17 ms / 16–18 ms | 20–24 ms / 21–35 ms |
| `engine_launch` with `bin`: nogpu, headless, node | 0.03–0.09 s, 0.11 s, 0.3–0.4 s | |
| `save.write` / `save.load` (whole world, disk) | 11–24 ms / 1.9–2.1 ms | |
| `discover` summary / `{group:"entity"}` | 14.1 KB / 4.7 KB of JSON | |

A 1280×720 screenshot is mostly the debug engine encoding a ≈1 MB PNG (110–270 ms measured
through `call render.screenshot` to a file) plus the inline box-downscale above 1024 px. Keep
agent screenshots small (the default is 320×180). A release gv-mcp gave the same figures within
the noise, apart from that downscale (best p50 190 ms).

## Tests

- `cargo test -p gv-mcp`:
  - 14 unit tests: authorization rules, launch ids, token randomness, token redaction in tool
    text, URL encoding, page-query building, the default pause per mode, the node command line,
    PNG extraction and downscaling, garbage replies, log line formatting, params validation,
    "did you mean" names for `discover`, and the instruction length;
  - `tests/e2e.rs`, which runs the real binary over stdio with `--port 0` and a temp root. It
    drives an in-process App and Hub engine with a deferred screenshot. It covers:
    - tool schemas, and `bridge.json` mode 0600;
    - NO_ENGINE, and rejection of a wrong-token engine;
    - attach and discover;
    - call, step and snapshot determinism, and structured errors;
    - atomic batch rollback;
    - screenshot;
    - logs (engine and bridge);
    - `engine_list`, latency, and `engine_stop`;
    - launch failure (a script that exits 3);
    - stdin close, after which the process exits and `bridge.json` is removed.
- `cargo xtask test mcp` runs two scripted agent sessions (Python stdlib, `tools/agent/`):
  - `engine_e2e.py`, the **real engine**: gv-mcp launches `cargo run -p gravivarg` (nogpu, then
    headless) with the repo's `packages/`, and the web-dev wasm build under node. It checks
    discover, world.stats/query, entity.get on a scene entity found through world.query,
    entity.spawn of physics bodies, sim.pause/step/step_until, snapshot save → mutate → diff →
    load (hash restored, replay equal), physics.body/stats/raycast/query_point/contacts, Lua
    (`script.eval` + `gv.call`, control-only refusal, runtime error), save.write/load/list/info/
    delete on disk (`GV_DATA_DIR` in a temp dir), log.mark + `logs` cursor, perf.stats,
    structured errors, atomic batch rollback, a headless screenshot (the PNG is decoded: size,
    not one colour, the spawned ball drawn at the pixel `render.project` reports), and that
    nogpu, headless and node reach the same state hashes after the same calls. It prints the
    latency figures below and writes them to `target/engine-e2e-metrics.json`. It never names
    scene entities: they are discovered, and its own bodies are called `agent_*`. By hand:
    `python3 tools/agent/engine_e2e.py --gv-mcp target/debug/gv-mcp [--engine-bin
    target/debug/gravivarg] [--node-js …/gravivarg.js] [--no-headless] [--no-node]`.
  - `mcp_e2e.py`, the echo engine session (bridge mechanics), with 18 checks. It uses the
    prebuilt native echo engine and the node wasm build attached by hand (native == wasm hash),
    and covers a killed engine (logs fall back to the bridge buffer and stderr), a bad launch,
    `engine_launch web` in headless Chrome, latency, and a clean shutdown. `--no-web` skips
    Chrome.

## Known limits

- One gv-mcp per state dir. A second instance takes over `bridge.json`, so `--control=auto`
  engines attach to the newest one. Engines launched by the first instance stay with it.
- If gv-mcp is SIGKILLed, native engines it launched exit on their own (the parent-pid check),
  but a web launch's Chrome and dev server can outlive it. The dev server exits on stdin EOF;
  Chrome does not.
- `screenshot` needs an engine that renders (headless, windowed or web). On a nogpu or node
  engine the engine's error (UNSUPPORTED or METHOD_NOT_FOUND) comes back with a `tool_hint`.
- `batch` cannot contain deferred methods (`rpc.batch` rejects them).
- The stale-binary risk of `tools/bin/gv-mcp` is described above. `.mcp.json` cannot check that
  the binary is up to date.
- No MCP resources or prompts. Everything is a tool.
