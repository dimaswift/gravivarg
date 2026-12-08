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
| `web/<id>.port` | the port that launch's dev server bound (`--port 0`, written by the server) |
| `chrome/<id>/` | throwaway Chrome profile |

The state dir and `logs/`, `shots/`, `web/` and `chrome/<id>/` are created 0700, and the log
files 0600 (an existing directory or log is tightened when gv-mcp may): the logs hold what the
engines print, which can include the page URL.

## Tools

Every tool that targets an engine takes `engine: "eN"`. Without it, calls go to the **default
engine** (`engine_list.default_engine`; `logs` also accepts a disconnected one). Results are
compact JSON text. A failure returns `isError: true` with `{"error": {code, message, data:{hint,
...}}}`.

The default engine:

- `engine_launch` and `engine_attach` set it to the engine they return.
- A connection sets it only when there is no live default. A reconnect of another engine, or an
  engine started elsewhere (`--control=auto`, a browser tab, anything with the token), never
  takes it over, so untargeted mutating calls cannot silently move to the user's session.
  "Live" means connected, or launched by this bridge and still launching or reconnecting.
- While a launched default is launching or reconnecting and another engine is connected, an
  untargeted call fails with NO_ENGINE (`data.connected` lists the others) instead of going
  elsewhere. A default that is gone for good (stopped, exited, failed, crashed, or an attached
  engine that disconnected) gives way to the most recently connected engine.
- A page whose wasm aborts or traps closes its sockets with code **4011** and the abort message
  (web/index.html). The bridge marks that engine `crashed`, not `disconnected`, because it will
  not reconnect. `exit` is `aborted (wasm abort or trap): <message>` and a `crashed` event
  `{code, reason}` is recorded. Calls in flight fail with DISCONNECTED
  `engine eN crashed: <message>`. Later calls to it (with `engine`, or untargeted when no other
  engine is connected) fail the same way, with a hint to read `logs` and to `engine_stop` and
  relaunch. Chrome keeps running until `engine_stop`.
- When an untargeted `call`, `batch`, `step` or `screenshot` reaches a different engine than the
  previous untargeted one, the result gets a second text block
  `{"note": "calls without engine now go to e2 (before: e1); ..."}`.

| Tool | Annotations | Params (defaults) | Result |
|---|---|---|---|
| `engine_launch` | not read-only, not destructive | `mode: nogpu\|headless\|windowed\|web\|node`, `args: []`, `release: false`, `paused` (true for nogpu, headless and node), `bin` (native: prebuilt binary, default `$GV_ENGINE_BIN`; node: prebuilt `gravivarg.js`; must be a build output, see Launch modes), `visible: false` (web: show Chrome), `timeout_s: 300` | `{engine:<engine entry as in engine_list>, status:<sim.status>, content:<engine.wait_ready reply>, logs:<log file>}`. After connecting it waits for `engine.wait_ready` (content booted, nothing simulation-critical loading), so `step` works at once; `content` is null for engines without that method (the echo engine). If the engine is still building when `timeout_s` runs out, it returns `{engine, ready:false, state:"launching", logs, hint}`; if it connected but content is still loading, `{engine, ready:false, state:"loading", content:<error>, status, logs, hint}`. |
| `engine_attach` | read-only | `timeout_s: 30`, `new: false` | Waits for an engine started elsewhere (`--control=auto`, or a page with `?control=auto`) and makes it the default engine. |
| `engine_list` | read-only | `status: true` | `{bridge:{url, port, pid, root, discovery_file}, default_engine, engines:[{id, state, client_name, target, pid, engine_pid, engine_version, plugins, methods, launched:{mode, paused, log, command, page, pid}, exit, status}], recent_events:[...]}`. `pid` is the OS process to look for: for node and web launches the node / Chrome process gv-mcp started (wasm engines report a placeholder, kept as `engine_pid`), otherwise the engine's own pid. `launched.pid` is the process gv-mcp started (for `cargo run`, cargo). |
| `engine_stop` | destructive, idempotent | `engine`, `all: false` | Sends `control.quit`, waits up to 3 s, then kills processes this bridge launched. |
| `discover` | read-only | `group`, `method`, `types: false`, `luau: false`, `engine` | Proxies `rpc.discover`. With no args it lists one line per method plus the groups and component/resource names. `{group}` or `{method}` returns only the full method schemas (the name lists are dropped, ≈1 KB less). An unknown `method` is METHOD_NOT_FOUND and an unknown `group` INVALID_PARAMS, both with `data.similar` (from `rpc.discover` itself). `luau: true` returns the engine's `agent.api` text instead: Luau declarations for `run` programs (alone the overview; with `group` or `method` their typed functions), as plain text. |
| `call` | not read-only | `method`, `params: {}`, `engine`, `timeout_s: 30` | The method's result, unchanged |
| `run` | not read-only | `code`, `engine`, `timeout_s: 60` (≤ 3600), `budget` (≤ 1e12), `hash: false` | **Code mode** (docs/systems/agent.md): `agent.run` runs the Luau program in the engine's agent VM, in which every method is a function and `gv.step` / `gv.step_until` / `gv.screenshot` work. Returns `{result, output, run, tick, ticks_run, wall_ms, hash?}` plus one image block per screenshot. In the JSON each screenshot becomes a caption `{index, tick, width, height, path, png_bytes}` (saved under `shots/`; a shot that fails validation becomes `{index, error}`). Failures are `isError` with the engine's SCRIPT_ERROR (`data.kind`, `line`, `traceback`, `hint`; screenshots taken before still come back as images). The tool waits `timeout_s + 30 s`. When the client cancels the MCP request (`notifications/cancelled`) or the bridge times out, it sends `agent.cancel {tag}` with the tag it gave the run (`mcp-<pid>-<n>`), so the simulation is not left held and a newer program is never stopped by mistake (`agent_cancel` in the timeout error). An engine without `agent.run` gets a `tool_hint` to relaunch. |
| `batch` | not read-only | `calls: [{method, params}]`, `atomic: false`, `stop_on_error: true`, `engine`, `timeout_s: 60` | Proxies `rpc.batch` and returns `{tick, failed, rolled_back, results:[...]}`. If any call fails, the tool result is an error that still carries the full result. An atomic batch also undoes sim control, `last_panic` and snapshot slots, and refuses `no_rollback` methods up front. |
| `step` | not read-only | `ticks: 1` (≤ 100000), `hash: false`, `engine`, `timeout_s: 120` | `sim.step` result: `sim.status` plus `ticks_run`, `wall_ms` and `hash`. All `ticks` run even when content loads in between. The engine ends a batch at a tick that starts a simulation-critical load (`stopped:"loading"`), and refuses to step while one is pending (BAD_STATE with `data.loading`), so that results never depend on IO timing. The tool then calls `engine.wait_ready` and steps the remaining ticks: the same ticks run as in one uninterrupted call. The reply then has `waited_for_loading: [{tick, waited_ms, loading}]`, and `ticks_run` / `wall_ms` cover the whole call. At most 100 waits are made per call; after that the reply says how many ticks are left. An engine without `engine.wait_ready` gets its own partial reply back. `call sim.step` keeps the engine's behaviour (it stops there). |
| `screenshot` | read-only | `width: 320`, `height: 180` (each 16..=4096; the engine's minimum is 16, and bigger files go through `call render.screenshot {width, height, path, include_data:false}`, up to 8192), `engine`, `timeout_s: 30` | An MCP **image** block plus a JSON caption `{tick, width, height, path}`. Images over 1024 px are box-downscaled for the inline copy (off the bridge's thread). The full PNG is saved under `shots/`. The engine inlines at most 8 MiB of PNG. A native engine therefore writes the PNG to a fresh `shots/.incoming-*.png` that gv-mcp names (`path`, `include_data:false`). gv-mcp asks for that up front when the raw RGBA is over 8 MiB, and otherwise after the engine's BAD_STATE refusal (`data.bytes`). It reads back only that file: it must be a regular file (not a symlink) of bounded size holding a PNG no larger than requested, and it is renamed to its final name. A browser engine cannot write files, so its refusal gets a `tool_hint` to request a smaller size. The reply's PNG must not be larger than requested (its header is checked before anything is decoded), and a `path` in the reply is never read. On an engine that cannot render, the engine's error gains `data.tool_hint` naming `engine_launch {"mode":"headless"}`. |
| `logs` | read-only | `engine`, `after` (cursor), `level: info`, `target` (prefix), `limit: 100` (≤ 1000), `source: auto\|engine\|bridge\|stderr`, `json: false` | One line per record, `#seq tTick LEVEL target: msg`, followed by `cursor`. `auto` uses the engine's `log.tail` when connected. Otherwise it uses the bridge buffer plus the process stderr tail, which also covers build errors and panics. |

Every params struct uses `deny_unknown_fields`, so a misspelt argument returns a protocol error
that names the field.

### Instructions (sent in `initialize`, 13 lines)

The instructions tell the agent:

- how to launch (the five modes, `node` for native vs wasm checks) or attach (`--control=auto`);
- that engines boot the `packages/` content, and `world.query` lists it;
- to `discover` once and then use `call` / `batch`, preferring `batch` (one round trip, at one
  frame boundary);
- that code mode, `run {code}`, is the way to do multi-step work: a Luau program in which every
  method is a function, with `gv.step` / `gv.step_until` / `gv.screenshot`, returning its value,
  output and screenshots in one reply, with globals kept between runs; and that `discover
  {luau:true}` or `help()` lists the API as typed Luau;
- that the simulation is deterministic: `step {ticks, hash:true}`, and that `step` waits for
  content loads (`waited_for_loading`) where `call sim.step` stops at them;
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
| `web` | `cargo xtask web --serve --port 0 --profile web-dev\|web-size --dist .gravivarg/web/<id>` (the server writes the port it bound to `web/<id>.port`, `GV_SERVE_PORT_FILE`), then Chrome (`--headless=new` unless `visible`, in its own process group) on `index.html?control=<url>&<args as k=v>` (no token: the page fetches it once from its dev server) | no |
| `node` | `cargo build -p gravivarg --target wasm32-unknown-emscripten [--release]` (output in the engine log), then `node <target>/wasm32-unknown-emscripten/<debug\|release>/gravivarg.js --mode=nogpu --control=<url>?parent_pid=<gv-mcp pid> <args>` in the project root, with the token in `GV_CONTROL_TOKEN`; with `bin`, node runs that `.js` at once | yes |

- The control URL is `ws://127.0.0.1:<port>/engine/<id>[/paused]`. The launch id ties the
  connection to the process, and the path segment survives being nested in a page URL.
- `bin` is never "run any program": an agent can be steered by text from a mod, a page or a log.
  Its canonical path (symlinks resolved) must be exactly `$GV_ENGINE_BIN` (native modes; set by
  the user), or a file inside a build directory: `<root>/target` or `$CARGO_TARGET_DIR`. For
  node it must also be a `.js` under `<target>/wasm32-unknown-emscripten/` next to its `.wasm`.
  Anything else (a mod's `packages/…/fix.js`, `/usr/bin/true`) is BAD_ARGS with
  `data.build_dirs`; a missing file is LAUNCH_FAILED (build it first). The check runs before
  anything is created or started; `$GV_ENGINE_BIN` itself goes through it when `bin` is omitted.
- The token is in no process's argv (`ps` shows argv to every local user):
  - native and node engines get it in the environment (`GV_CONTROL_TOKEN`). Under node the
    engine copies node's `GV_*` variables into its own environment first thing
    (`gv_platform::web::import_node_env`, platform.md), so gv_control reads it as natively;
  - a web launch writes `launch-token <t>` to its dev server's stdin. The page (web/index.html,
    or the fallback shell) sees `?control=ws…` without a `control-token`, fetches
    `GET /__gv/launch-token` once (200 `{token}`, then 410; 404 when none was set) and passes
    `--control-token` through `Module.arguments`. Neither Chrome's argv nor the page URL holds
    it. A reload of that page has no token any more (the bridge refuses it with 401):
    `engine_stop` and relaunch.
  `GV_CONTROL_URL` is removed from the child's environment.
- The engine exits when gv-mcp dies: native engines get `GV_CONTROL_PARENT_PID`, node engines
  `?parent_pid=<pid>` in the control URL (no environment under emscripten); either is honoured
  only while that process is the engine's parent. A node engine quit about 6 s after gv-mcp was
  SIGKILLed (measured with the echo engine).
- `args` that set a `--control*` option in any spelling the engine accepts (`--Control_Token=x`,
  `control-name=…`, also inside a page shell's `arg=`) are rejected with BAD_ARGS. `bin` together
  with `mode: web` is also rejected. Node always runs `--mode=nogpu` (a `--mode` in `args` is
  dropped).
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
- The web server child gets `GV_EXIT_ON_STDIN_EOF=1` and a pipe as stdin (a line protocol:
  `launch-token <t>`, `browser <pid>`; tooling.md). Chrome is started in its own process group
  and gv-mcp sends `browser <chrome pid>`. When stdin closes (gv-mcp exited, or was SIGKILLed)
  the server SIGTERMs that group, SIGKILLs what is left after 2 s, and exits: neither the server
  nor Chrome (with its renderer and GPU helpers) outlives gv-mcp. The server binds any
  free port itself and gv-mcp waits for `web/<id>.port`: no port is chosen in advance, so no
  other process can take it during a cold build and receive the page (and its token).

## Errors

The bridge's own codes are listed below. Engine errors (`-32601` METHOD_NOT_FOUND with
`data.similar`, `-32602` INVALID_PARAMS, `1002` BAD_STATE, ...) pass through unchanged, except
that `screenshot` adds `data.tool_hint`. `discover` reports unknown names with the engine's codes
(above).

| Code | Name | When |
|---|---|---|
| -32010 | NO_ENGINE | No engine is connected. The hint says to `engine_launch` or `engine_attach`. If an engine is still launching, the message says so; if the default engine is launching or reconnecting while others are connected, `data.connected` lists them. |
| -32011 | UNKNOWN_ENGINE | No engine has that `engine` id. |
| -32012 | DISCONNECTED | The engine went away before replying. The hint points to `logs`. When the engine sent a message over the link limit, the message says so; when its page aborted (close code 4011), the message is `engine eN crashed: <abort message>` and `data.state` is `crashed`. |
| -32013 | TIMEOUT | No reply within `timeout_s` (`message` shows it to 0.1 s). Nothing cancels the request: it is still queued or running in the engine and will complete, so the hint says **not to resend** a mutating call (it would run twice). `data.request_id` and `data.method` name it, and its reply becomes a `late_reply` event (`{request_id, method, result\|error}`, shortened to 300 chars) in `engine_list.recent_events`. The bridge remembers the last 64 timed-out requests per connection. |
| -32014 | LAUNCH_FAILED | The process exited or could not be spawned, or `bin` does not exist. The error includes the exit status and the log tail. |
| -32015 | BAD_ARGS | A tool argument is out of range or not allowed: a timeout, `ticks`, the size, `--control*` in `args`, a `bin` that is not a build output, or `params` that are not an object. |
| -32016 | BAD_REPLY | The engine replied, but not in the expected shape, for example a screenshot without a PNG or bigger than requested. |

## Security

- The bridge binds to **127.0.0.1** only.
- Every engine connection must pass three checks:
  - the path is `/engine...` (otherwise 404);
  - the `token` query matches a 128-bit random token, compared in constant time (otherwise 401);
  - any `Origin` header is `http(s)://localhost|127.x.x.x|[::1]` (otherwise 403). This stops
    other web pages from attaching.
- `bridge.json` holds the token and is mode 0600.
- Rejections are logged as `rejected` events `{status, reason}` so `engine_list`
  (`recent_events`) shows a stale engine that keeps knocking with an old token. Any web page
  can open a WebSocket to 127.0.0.1, so a rejection never carries request content: the reason
  is a fixed text, the path is not shown (only `launch` when it names one of this bridge's
  engines), and a repeat raises `count` on the earlier event wherever it is in the ring, so
  attempts cannot flood it or put text in front of the agent.
- WebSocket messages may be up to 256 MiB each way (`MAX_MESSAGE_BYTES`, the same number as
  `gv_control::protocol::MAX_MESSAGE_BYTES`; a unit test checks they agree). tungstenite's
  default 16 MiB frame limit dropped the link on a 4096² screenshot or one big log line. The
  engine never sends more (control.md), and if something does, the calls it fails say why.
- Tokens are never shown in tool results: page URLs and targets are redacted, and every tool
  result text has the bridge token replaced by `<token>` (a node engine's `engine.mode` echoes
  its argv).
- The state dir and its `logs/`, `shots/` and `web/` dirs are 0700, log files 0600 (Unix):
  engine logs hold whatever the engine prints, and shots are the user's screen content.
- A web launch's dev server answers its `/__gv/` routes only for its own pages, and serves mod
  files under `/packages/` with a `sandbox` CSP, so neither another site nor a mod's HTML can
  read the token or forge page-log lines (tooling.md).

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

The real engine (`engine_e2e.py`, debug gravivarg and gv-mcp, M1 Max on a busy machine with
load ≈ 35-55 on 10 cores, engines booting the sandbox scene of 30 entities; it writes the figures
to `target/engine-e2e-metrics.json`). Measured 2026-12-04:

| What | p50 | p95 |
|---|---|---|
| `call sim.status`, nogpu, 200 samples | 0.31 ms | 0.73 ms |
| `step {ticks:60}`, nogpu, 50 samples (engine `wall_ms` p50 7.2) | 8.2 ms | 11.5 ms |
| `batch` of 5 reads incl. `snapshot.hash`, nogpu, 50 samples | 3.3 ms | 4.4 ms |
| `screenshot` 320×180, headless, 20 samples | 5.2 ms | 21 ms |
| `screenshot` 1280×720, headless, 5 samples (raw `call render.screenshot`: ≈35 ms) | 45 ms | 54 ms |
| `step {ticks:60}`, headless, 20 samples | 10.7 ms | 26 ms |
| `call sim.status`, node (wasm; every control message wakes the engine, `Engine::pump_message`) | 0.32 ms (before: 16–17 ms, one ~16 ms main-loop frame per call) | 0.74 ms |
| `step {ticks:60}`, node, 10 samples | 13.6 ms | 46 ms |
| `engine_launch` with `bin` (content loaded): nogpu, headless, node | 1.4 s, 1.4 s, 0.3 s | |
| `save.write` / `save.load` (whole world, disk) | 19 ms / 8.3 ms | |
| `discover` summary / `{group:"entity"}` | 16.8 KB / 4.1 KB of JSON | |

A 1280×720 screenshot is the engine's ≈1 MB PNG (≈35 ms through `call render.screenshot`) plus
gv-mcp's display copy above 1024 px: decode ≈12 ms, box-downscale, and a Fast-compression
re-encode ≈6 ms (agent-friction #18). Keep agent screenshots small (the default is 320×180).
gv_gfx, gv-mcp, gv_core and gv_physics build at opt-level 2 in `dev` because generic png, serde
and postcard code runs there (agent-friction #11, #18, #19).

## Tests

- `cargo test -p gv-mcp`:
  - 27 unit tests: authorization rules, launch ids, token randomness, token redaction in tool
    text, URL encoding, page-query building, the token in no page URL and no node argv, `--control*`
    in any spelling, `bin` must be a build output (symlinks, mod files, node layout), the
    default pause per mode, the node command line (`parent_pid`), PNG extraction and
    downscaling, garbage replies, a reply `path` is never read, a big shot is read only from
    gv-mcp's own regular file (not a symlink, not oversized), huge PNG headers are refused,
    the screenshot size range, log line formatting, params validation, "did you mean" names for
    `discover`, the instruction length, refused connections leave one counted event without
    their text, the message-limit reason and constant, connections never steal the default,
    a timed-out call's late reply, and a page closing with 4011 (over a real WebSocket) leaves a
    `crashed` engine, an event, and clear errors for the call in flight and the next ones;
  - `tests/e2e.rs`, which runs the real binary over stdio with `--port 0` and a temp root. It
    drives an in-process App and Hub engine with a deferred screenshot. It covers:
    - tool schemas, and `bridge.json` mode 0600;
    - NO_ENGINE, and rejection of a wrong-token engine;
    - attach and discover;
    - call, step and snapshot determinism, and structured errors;
    - atomic batch rollback;
    - screenshot (and the 16 px minimum), and big screenshots through a file: one the engine
      refuses inline (retried with a `path`) and one over 8 MiB raw (`path` up front);
    - `step` through content loads: a load started mid-batch and one pending before the call
      (a test loading gate with a deferred `engine.wait_ready`) both run all ticks and report
      `waited_for_loading`, while `call sim.step` stops at the load;
    - a 17 MiB reply through the link, after which it still works;
    - a timed-out call: the hint says not to resend, and its `late_reply` event arrives;
    - logs (engine and bridge);
    - `engine_list`, a stale engine as one counted `rejected` event, 40 raw handshakes from
      "another web page" with text in the path (none of it reaches `engine_list`);
    - a second engine connecting does not take the default; after `engine_stop` of the default,
      untargeted calls move with a `note`;
    - latency, and `engine_stop`;
    - launch failures: a mod script as `bin` is BAD_ARGS and does not run, `--Control_Token` in
      `args` is BAD_ARGS, a script under `target/` that exits 3 is LAUNCH_FAILED with its output;
      log files 0600 and state dirs 0700;
    - stdin close, after which the process exits and `bridge.json` is removed.
  - `tests/e2e.rs` `run_executes_programs_in_the_engine`: the `run` tool against an engine with
    the agent VM (values, output and globals; steps; screenshots as image blocks with saved files;
    errors with the program line, also with screenshots; the engine's timeout; argument checks;
    the hold refusing another caller's change while a program runs; MCP cancellation stopping
    the program; `discover {luau}`).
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
    nogpu, headless and node reach the same state hashes after the same calls. Those calls end
    with a workshop session ([workshop.md](workshop.md)): two players' hands each pick up a
    gear, carry it and snap it onto a motor pin and an anchor pin, and the train turns at the
    12:20 ratio, all through `hand.*` on a bench the session spawns 3 m away from the scene.
    **Code mode**: the same session as ONE `run` (a Luau program, `PARITY_LUA`) on a fresh nogpu
    engine and in the wasm engine must reach the same hashes. By calls it takes 279 requests and
    222 KB of replies; by `run`, 1 request and 380 bytes. It also checks `run` values, globals,
    errors with the line, and `discover {luau}`. It prints the latency figures below and writes them to `target/engine-e2e-metrics.json`. It
    never names scene entities: they are discovered, and its own bodies are called `agent_*`.
    By hand:
    `python3 tools/agent/engine_e2e.py --gv-mcp target/debug/gv-mcp [--engine-bin
    target/debug/gravivarg] [--node-js …/gravivarg.js] [--no-headless] [--no-node]`.
  - `mcp_e2e.py`, the echo engine session (bridge mechanics), with 19 checks. It uses the
    prebuilt native echo engine and the node wasm build attached by hand (native == wasm hash),
    and covers a killed engine (logs fall back to the bridge buffer and stderr), bad launches
    (`/usr/bin/false` as `bin` is refused; a failing script under `target/` reports its exit
    code), `engine_launch web` in headless Chrome (the token in no page URL and no `ps` argv),
    latency, a clean shutdown, and a second gv-mcp that is SIGKILLed with a node engine and a
    web launch running: its node engine, dev server and every Chrome process exit within 30 s
    (they did in 6 s). `--no-web` skips Chrome and that last check.

## Known limits

- One gv-mcp per state dir. A second instance takes over `bridge.json`, so `--control=auto`
  engines attach to the newest one. Engines launched by the first instance stay with it.
- If gv-mcp is SIGKILLed, native and node engines it launched exit on their own (the parent-pid
  check, a few seconds), and a web launch's dev server ends Chrome's process group and exits
  (stdin EOF). `mcp_e2e.py` checks all of them with a SIGKILL. A Chrome that a user started by
  hand for `?control=auto` is not gv-mcp's and keeps running.
- The launch token is handed out once to whatever asks the dev server first. Another local
  process that polls `/__gv/launch-token` during the launch could take it (the page then fails
  to connect, visibly); `/__gv/bridge` (for `?control=auto`) serves the bridge token to any local
  process on request, as before.
- A timed-out request cannot be cancelled; its late reply is reported, not undone.
- `screenshot` needs an engine that renders (headless, windowed or web). On a nogpu or node
  engine the engine's error (UNSUPPORTED or METHOD_NOT_FOUND) comes back with a `tool_hint`.
- `batch` cannot contain deferred methods or nested batches, and an atomic one no `no_rollback`
  methods: `rpc.batch` refuses the whole batch before running anything (`data.index`).
- The stale-binary risk of `tools/bin/gv-mcp` is described above. `.mcp.json` cannot check that
  the binary is up to date.
- No MCP resources or prompts. Everything is a tool.
