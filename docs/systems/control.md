# Control plane: `gv_control`

## Purpose

`gv_control` is the engine end of the agent link:

```
agent ⇄ (MCP stdio) ⇄ gv-mcp ⇄ (WebSocket, JSON-RPC 2.0) ⇄ gv_control::Hub ⇄ App API (gv_core)
```

The engine always **dials out** to the bridge (gv-mcp), because a browser page cannot listen
on a socket. Native, headless, nogpu and web builds therefore use one mechanism. The hub never
adds its own command set on top of the App API. Every request is a plain App API call through
`App::handle_json`, so `rpc.discover`, `rpc.batch`, `sim.step` and every plugin method work
unchanged over the wire. The hub adds four things:

- the connection: reconnects, a hello on every new connection, and generation tags so replies
  never reach the wrong connection;
- **deferred replies**: methods that answer later, such as `render.screenshot` after the next
  render, are matched back to their JSON-RPC ids;
- **log push**: new `gv_core::log` records go to the bridge as batched, rate-limited
  notifications, so the bridge keeps them after an engine crash;
- three `control.*` methods: `status`, `quit` and `log_push`.

## Contract (gv_engine calls exactly this)

| Item | Notes |
|---|---|
| `ControlConfig::from_env_and_args(&[String])` | `--control=<url>`, `--control <url>`, bare `--control` (= `auto`), `--control-token=<t>`, `--control-name=<n>`; then the env vars `GV_CONTROL_URL`, `GV_CONTROL_TOKEN` and `GV_CONTROL_NAME`. `url: None` disables the plane. |
| `Hub::start(cfg) -> Hub` | Never blocks. The transport connects in the background and keeps retrying. |
| `Hub::pump(&mut App) -> usize` | Handles every queued request **between frames**. Returns how many it handled. If called from inside a stage, it logs an error and does nothing. |
| `Hub::connected()` / `Hub::busy()` / `Hub::config()` | `busy` is true while a request is queued or in flight, or a deferred reply is pending. |

Extensions (additive):

- `Hub::start_with(cfg, HubOptions)`
- `Hub::with_link(cfg, opts, Box<dyn Link>)` for custom or in-memory transports (`mem::pair()`).
- `Hub::pump_until(&mut App, deadline)`: natively, serves requests as they arrive until the
  deadline. It returns early when a new deferred request arrives or `control.quit` was called.
  On web it returns after one pump.
- `set_message_waker(Option<fn()>)`: web only (a no-op natively). The function is called right
  after a bridge message is queued, from the WebSocket event, outside any borrow of the link.
  gv_engine uses it to pump while a hidden tab gets no animation frames (engine.md, "Hidden
  browser tab"), and under node to answer every message at once instead of at the next ~16 ms
  frame (engine.md, "Node").
- `Hub::quit_requested()`, `Hub::shutdown()` (flushes replies for at most about 0.5 s, then
  closes), `Hub::enabled()`, `Hub::pending_deferred()`, `Hub::instance()`, `Hub::stats()` and
  `Hub::target()` (redacted URL).
- `register_api(&mut App)`: registers the `control.*` methods. The first `pump` calls it
  implicitly.
- Deferred requests and agent programs (gv_core `Api`, [agent.md](agent.md)): when the link
  closes, or a new connection replaces the old one, the hub **abandons** every pending request of
  the old connection (`Api::abandon`), so whatever works on the reply can stop (an agent program
  does). A request expires after `HubOptions::deferred_timeout` (120 s) unless it asked for longer
  (`Api::set_lifetime`; `agent.run` asks for its timeout + 30 s); an expired request is abandoned
  too. While an agent program holds the simulation (`SimControl::hold`), `App::handle_json`
  refuses requests that would change anything (BAD_STATE, `data.held_by`), before dispatch, and
  content that arrives between frames waits (`SimControl::content_may_apply`: pending scene loads,
  the engine's content boot) unless the holder waits for it (`hold_admits_content`). A deferred
  request the engine makes itself is *claimed* (`Api::claim`, `take_claimed`): its reply never
  reaches the link, even when the handler replied before the claim.
- `protocol::{ControlUrl, BridgeFile, find_bridge_file, read_bridge_file, notification, request}`
  and the `Link` / `LinkState` trait for transports.

### Driver loop

```rust
let mut hub = Hub::start(ControlConfig::from_env_and_args(&args));
loop {
    hub.pump(&mut app);                       // agent commands, before input and ticks
    app.update(real_dt);                      // 0..N fixed ticks + Frame stage
    render(&mut app);                         // completes deferred replies (screenshots)
    if hub.quit_requested() { break; }        // control.quit, or the launcher died
    hub.pump_until(&mut app, next_frame_at);  // native idle time: serve requests as they arrive
}
hub.shutdown();
```

`crates/gv_control/examples/echo_engine.rs` is a complete driver: a 60 Hz real-time loop,
nogpu, with a deterministic `echo.Spin` component. It runs natively, under node, and in Chrome.

## URLs, tokens and discovery

- `ws://127.0.0.1:<port>/engine[/<launch-id>[/paused]]?token=<t>`. The bridge uses the launch id
  to tie a connection to the process it started. `/paused`, or the query `paused=1`, makes the
  hub set `app.control.paused = true` on its first pump, before any tick.
- **Loopback only.** The host must be `localhost`, `[::1]` or a loopback IPv4 address. Any
  other host disables the plane and logs an error. The bridge also checks the token
  (constant-time comparison) and the `Origin` header (only `http(s)://localhost|127.x|[::1]`).
- **`--control=auto`** (native): before **each** connection attempt, the hub walks up from the
  current directory to `.gravivarg/bridge.json` (written by gv-mcp with mode 0600) and reads the
  `url` and `token` from it. An engine started by hand therefore attaches to the running agent
  session, and follows gv-mcp across restarts. On web, the page shell resolves `control=auto`
  through the dev server (`/__gv/bridge`) before it starts the module (see tooling.md).
- `GV_CONTROL_TOKEN` is the preferred way to pass the token: unlike `--control-token`, it does
  not show in `ps`. gv-mcp uses it for the engines it launches, native and node (a wasm build
  under node sees it once the app has called `gv_platform::web::import_node_env`, as
  apps/gravivarg does first thing; platform.md). A page gets it through `Module.arguments`
  from its dev server (`/__gv/launch-token`, tooling.md).
- `GV_CONTROL_PARENT_PID`: gv-mcp sets it to its own pid. When the engine's parent at startup
  has that pid and the parent later changes (for example, gv-mcp was SIGKILLed), the native
  transport stops reconnecting and the hub latches `quit_requested()`. Engines started by hand
  never have it, so they keep retrying forever.
- `?parent_pid=<pid>` in the control URL does the same for engines that cannot read their
  environment: gv-mcp adds it for the wasm build under node. The emscripten transport asks node
  for `process.ppid` (it becomes 1 once the parent dies) before each reconnect; natively the
  env var wins over the query. Either is ignored unless that pid is the engine's parent when
  the hub starts. In a browser there is no parent process, so the query does nothing there.

## Wire protocol

One JSON-RPC 2.0 message per WebSocket text frame.

- **Hello** (`engine.hello` notification). It is always the first frame of a connection:
  ```json
  {"protocol":"gv-control/1","client_name":"gravivarg","instance":"gravivarg-<pid>-<nonce>","pid":123,
   "target":"native|web","launch":"e3","exe":{...},
   "control":{"version":"0.1.0","push_level":"info"},"engine":{ <engine.info> }}
  ```
- **Requests** go to `App::handle_json` unchanged. Replies carry the request id. Errors are
  gv_core's structured `ApiError`s (`code`, `message`, `data.hint`, `data.similar`, ...), passed
  through untouched.
- **Deferred** methods (`add_deferred`) produce no immediate reply. When the App completes the
  `ReplyToken`, the next pump sends `{id, result|error}`. A deferred request that is still open
  after `HubOptions::deferred_timeout` (120 s) gets an error reply with a hint.
- **Log push** (`log` notification):
  ```json
  {"records":[{seq,tick,level,target,msg,...}],"dropped":N}
  ```
  The hub sends at most one notification per pump, with up to `push_batch` (256) records and
  at most `push_max_batch_bytes` (1 MiB) of them; the rest goes with the next pump (a single
  record always goes). A record's `msg` longer than `push_max_record_bytes` (16 KiB) is cut at
  a character boundary, ends in `…`, and gets `truncated: <original length in bytes>`;
  `log.tail` in the engine still has the whole line. A token bucket limits the push to
  `push_max_per_sec` (500/s), and the excess is counted in `dropped`.
  On each new connection, the last `push_backlog` (200) records are sent again, so a bridge that
  attaches late still sees the startup.
- **Message size.** Both ends accept WebSocket messages up to `protocol::MAX_MESSAGE_BYTES`
  (256 MiB; gv-mcp uses the same number, and a test there checks it). The hub never sends a
  bigger one: a reply over `HubOptions::max_message_bytes` is replaced by an INVALID_PARAMS
  (-32602) error for the same request id, "the reply to '<method>' would be X MiB, over the
  256 MiB link limit", with a hint to ask for less and `data.reply_bytes` / `data.max_bytes`.
  Before this, tungstenite's 16 MiB default made the bridge reset the link on a large reply (a
  4096² screenshot, a big `world.query`), failing every call in flight.
- **Generations.** Each connection has a generation number. Requests left in the queue from an
  older connection are ignored (`stale_ignored`). Deferred replies that belong to an older
  connection are dropped, because the bridge has already failed those calls.

## API methods

| Method | Mutates | Params | Result |
|---|---|---|---|
| `control.status` | no (control_only) | `{}` | `{connected, target (redacted), client_name, instance, generation, pending_deferred:[{method, age_s}], push_level, uptime_s, quit_requested, stats:{connects, requests, replies, deferred_completed, deferred_expired, stale_ignored, logs_pushed, logs_dropped, last/avg/max_request_ms}}` |
| `control.quit` | yes (control_only) | `{}` | `{quitting:true, tick}`. The reply is sent first, then `quit_requested()` becomes true. |
| `control.log_push` | no (control_only) | `{level: off\|error\|warn\|info\|debug\|trace}` | `{push_level}` |

If no hub is attached, `control.status` returns BAD_STATE (1002) with a hint. An unknown
level in `control.log_push` returns INVALID_PARAMS (-32602), and the hint lists the valid
levels. The state lives in the runtime resource `ControlShared`. It is not serialized and not
part of the state hash.

The echo_engine example adds `test.echo`, `test.later` (deferred), `test.spam`,
`render.screenshot` (deferred, a generated PNG `{png_base64, width, height, tick}`) and
`echo.mode`, plus the component `echo.Spin {speed}`.

## Components, resources, stages and orders

- No components. Runtime resource: `ControlShared` (status, quit flag, pending push level).
- The hub is **not a system** and registers no stage. It runs in the driver loop, outside
  `App::update`. `pump` refuses to run while `app.running_stage()` is `Some`. A request
  therefore always sees a whole tick: never half of one, never between stages.
- Order within one pump:
  1. register the API (first pump only);
  2. apply a paused start;
  3. check orphan status;
  4. send the hello on a new connection;
  5. handle queued requests in arrival order;
  6. flush completed deferred replies;
  7. expire old deferred requests;
  8. push logs;
  9. publish the status, at most every 0.5 s when idle.

## Determinism

- The hub changes simulation state only through the App API, the same way a script or the
  agent would. Wall-clock time drives only transport concerns: backoff, the rate limit,
  deferred timeouts and request timing stats. It never feeds the simulation.
- Requests are served strictly between frames, so for one request sequence the state hash
  depends only on the sequence. `tests/hub.rs::golden_hash_of_a_scripted_session` scripts a
  session over the in-memory link: hello, 8 spawns, a batch (60 ticks + reseed), 120 ticks,
  `snapshot.save`, 30 ticks, an INVALID_PARAMS call (error shape checked), a failing atomic batch
  (`rolled_back` checked), `snapshot.load`, a deferred call completed by the next frame, and a
  hashed 90-tick step. The hub path must equal the same calls made directly, and the final hash
  must equal `tests/golden/control_session.hash` (`50ad1f79459c21d5`). Native and
  `cargo wtest` (wasm under node) give the same value. To regenerate it, run
  `cargo xtask golden --update` (`GV_UPDATE_GOLDEN=1`, native only).
- The echo engine gives the same hash natively, under node and in headless Chrome. For example,
  `--ticks=600 --print-hash` prints `hash=5a7fce5242e55c4a` on all three. The MCP e2e checks
  native == wasm for a 120-tick step.

## Measured performance

Measured on an Apple Silicon Mac (arm64, macOS 26). The engine is in the same process for the
transport-only tests.

| What | debug | release | wasm (node 24) |
|---|---|---|---|
| Idle `Hub::pump` (nothing queued) | 0.16 µs | 0.05 µs | 1.02 µs |
| `sim.status` request through the hub, no transport (`tests/hub.rs::pump_costs`) | 33.6 µs | 6.7 µs | 130 µs |
| WebSocket round trip (client → engine `pump_until` → client), 400 × `sim.status` (`tests/ws.rs::request_round_trip_latency`) | p50 0.10–0.19 ms, p95 0.19–0.37 ms, p99 ≤ 0.55 ms | p50 0.12 ms, p95 0.26 ms, p99 0.38 ms | n/a |
| Full MCP round trip (agent → gv-mcp → engine → agent, `tools/call call sim.status`) | p50 0.37–0.43 ms, p95 0.74–1.1 ms | n/a | n/a |

The ws test fails only if the p50 goes above 20 ms (a loose bound for CI machines). With
`pump_until`, the engine-side wait is about one thread wakeup instead of up to a frame. Round
trips through the real engine (trivial call, step, screenshots, node) are in ARCHITECTURE §12.

The hub uses no threads on web. Natively it uses one background I/O thread per hub. That thread
sleeps in `poll` on the socket plus a wake pipe, so outgoing replies leave immediately. The main
thread blocks only inside `pump_until`, which waits on a channel (`recv_timeout`).

## Tests

- `cargo test -p gv_control` covers:
  - 17 hub tests over the in-memory link: hello first, id matching, errors pass through,
    deferred matching, reconnect and stale requests, deferred timeout, log batching and the
    rate limit, backlog resend, `control.*`, paused start and launch id, the disabled hub, arg
    parsing, the golden session hash, pump costs, oversized replies (immediate and deferred)
    becoming errors while the link stays up, and a 17 MiB log line cut with batches bounded;
  - 3 WebSocket tests against a real tungstenite server: dial out, hello and requests;
    reconnects after a drop and after an HTTP 401; latency;
  - unit tests for URL parsing (including `?parent_pid`) and the loopback rules.
- `cargo wtest -p gv_control`: the same hub tests (including golden) as wasm under node.
- The example runs natively, under node (`node .../echo_engine.js --control=ws://...`) and in
  Chrome (`cargo xtask web --package gv_control --example echo_engine --smoke`).
- End to end through gv-mcp: `cargo test -p gv-mcp --test e2e` and `cargo xtask test mcp`.

## Known limits

- One link per page on web. `--control=auto` needs a filesystem, so web uses the page-shell
  route instead.
- On emscripten, the hello reports `pid` 42 (emscripten's constant getpid), so `instance` is
  what tells two browser engines apart. For engines it launched, gv-mcp's `engine_list` shows
  the real process pid (node, Chrome) as `pid` and the hello's value as `engine_pid`.
- Deferred requests do not survive a reconnect. The bridge fails them, and the engine drops
  their late replies.
- The orphan check (`GV_CONTROL_PARENT_PID`, `?parent_pid`) works natively on Unix and under
  node. On Windows and in a browser the hub keeps retrying until the process or page is closed.
  Under node it runs at the next reconnect attempt, so an orphaned node engine exits a few
  seconds after its launcher (about 6 s measured).
- `pump_until` returns early for new deferred requests, but not for completed ones. Those wait
  for the next pump, at most one frame.
