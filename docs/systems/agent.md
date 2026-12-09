# Agent programs ("code mode"): `gv_script::agent`

An agent sends one Luau program and gets back its result, its `print` output, the screenshots it
took and the ticks it ran, in one reply. Without code mode, building a machine took hundreds of
round trips (`call`, `step`, `call`, ...). The engine's API is the same from MCP, from Rust tests
and from here, and every method is a function in the program:

```lua
-- one `run` (MCP) = one agent.run request
local bench = entity.spawn{name = "bench", components = {
  ["core.Transform2D"] = {pos = {3, 0.99}}, ["physics.RigidBody"] = {kind = "fixed"},
  ["physics.Collider"] = {shape = {cuboid = {half_extents = {0.3, 0.01}}}}}}.entity
local gear = build.spawn{kind = "gear_20", pos = {3.1, 1.03}, layer = 1}.entity
local t0 = gv.tick()
local met, n = gv.step_until(function()                  -- checked before every tick and after
  return gv.tick() > t0 and math.abs(physics.body{entity = gear}.linvel[2]) < 1e-3   -- landed
end, 600)
gv.screenshot{width = 640, height = 360}                 -- comes back as an image
print("landed after", n, "ticks")
return physics.body{entity = gear}.pos
```

The programs are what a benchmarked model writes. A model shows that it understands the
mechanics by measuring, stepping and checking from code, not by clicking through calls.

Code: `crates/gv_script/src/agent/` (`mod.rs`: methods and the run lifecycle; `program.rs`:
the VM, the Lua prelude and the operations that span frames; `luau.rs`: `help()`). The MCP tool is
`run` (docs/systems/mcp.md).

## API

| Method | Flags | Params | Result |
|---|---|---|---|
| `agent.run` | deferred, mutates, control-only, no_rollback | `code`, `timeout_s: 60` (≤ 3600), `budget: 1e10` (≤ 1e12), `hash: false`, `tag?` (≤ 64 chars) | `{result, output, run, tick, ticks_run, wall_ms, screenshots?, hash?, result_error?}` |
| `agent.cancel` | mutates, control-only, no_rollback | `tag?` | `{cancelled, run, tick}` (`cancelled: false` when nothing runs, or the running program has another tag) |
| `agent.status` | host | — | `{running: {run, tag, started_tick, seconds, timeout_s, waiting, ticks_run, output_lines} \| null, runs, globals, memory_kb, slice_ms}` |
| `agent.reset` | mutates, control-only, no_rollback | — | `{reset, forgot}`: a fresh VM (globals forgotten). Refused while a program runs. |
| `agent.api` | host | `name?` (group or method) | `{text}`: what `help(name)` returns, for callers outside programs (MCP `discover {luau:true}`) |

`code` is an expression (`world.stats{}`) or statements that end in `return ...`. The chunk is
named `run#N` (N counts programs since the VM was made), so errors and tracebacks say
`run#3:12`.

- `result`: the returned value as JSON. Several values become an array; values JSON cannot
  hold become `"<function>"`, and `result_error` says why.
- `output`: the `print` lines, capped at 256 KiB, with a marker line when cut. `print` shows a
  table as compact JSON (`{"a":1,"b":[2,3]}`), or as `table: 0x...` when JSON cannot hold it
  (a cycle, a function inside).
- The whole result has one size limit (2^18 values, 16 MiB of strings), however many values the
  program returns; past it the rest become `"<type>"` and `result_error` says so.
- `screenshots`: `[{index, tick, width, height, data}]`, where `data` is a base64 PNG. The MCP
  tool saves each under `.gravivarg/shots/` and sends it as an image block.

## Inside a program

- **Every method is a function of its group**: `build.axle{at = {0.1, 0.2}}`, `sim.step{ticks =
  60}`, `snapshot.save{slot = "a"}`. Control-plane methods are included. `gv.call(name,
  params)` is the same call. An API error raises a table `{code, message, method, hint, data,
  text}` (`tostring` gives `text`). `gv.try_call(name, params)` returns `nil, err` instead of
  raising. A misspelt group member raises at once, with similar names. **A verb that is a Lua
  keyword is written as an index**: `joint["break"]{joint = id}` (`joint.break{..}` does not
  parse); `help` writes such a method that way in its declaration and its example.
- **Errors read like the program's own API**: hints that would send a caller to
  `rpc.discover {"method":"m"}` say `help("m")` instead, and a parameter error carries the
  method's Luau declaration (`data.declaration`) in place of its JSON schema (`params_schema`).
  A value that fits none of the forms of a field (`build.rope{from = {at = {0, 1}, entity =
  b}}`) names the closest form and where it fails, and `data.closest` is that form as a Luau
  type (`{at: {number}, body: Entity?}`). This holds for errors inside an `rpc.batch` reply too.
- **Refused inside a program**: `agent.*` (a program cannot start, stop or reset programs),
  `control.*` and `engine.quit`. An `rpc.batch` that holds one of these, even in a nested batch, is
  refused as a whole before any call in it runs. So is a batch with `sim.step` or
  `sim.step_until` in it: steps in a batch would run in one piece, past the timeout and
  `agent.cancel`; call `gv.step` (or `sim.step` on its own) instead.
- **Time**:
  - `gv.step(ticks, hash?)` runs ticks, up to 1e8 per call.
  - `gv.step_until(fn, max_ticks = 600)` checks `fn()` before the first tick and after each one,
    and returns `met, ticks`. Passing a `sim.step_until` condition table instead of a function
    runs it in the engine.
  - `sim.step{...}` keeps the method's own limit (100000) and stops at a tick that starts loading
    content (`stopped: "loading"`). `gv.step` waits for the content and runs the rest, like the
    MCP `step` tool.
  - The program does not notice frames: its work is cut into time slices (below), and it waits
    for loading content and for screenshots without knowing.
  - A call that leaves a scene loading between frames (`scene.load` whose files are still
    coming, as in a browser) returns once the scene is in, with `pending: false` and
    `waited_for_loading_ms`. So pending content never lands between two of the program's lines,
    and the program sees the same world with synchronous and asynchronous IO.
- **Screenshots**:
  - `gv.screenshot{width = 640, height = 360}` is `render.screenshot` (16..=1280 a side, at most
    16 per program, no `path`) and needs a rendering engine.
  - It returns `{screenshot = n, tick, width, height}`, and the image goes back with the reply.
  - Deferred methods (screenshots, `engine.wait_ready`, `bundle.download`) can wait only from the program itself,
    not from code that cannot yield: a coroutine it made, a metamethod, a `table.sort`
    comparator, a `gsub` callback. There they are refused with a hint saying so.
- **Helpers**: `gv.hash()` (state hash), `gv.tick()`, `gv.dt()`, `gv.get`, `gv.set`,
  `gv.query`, `gv.find`, `gv.json(value)` (compact JSON text) (the scripting bindings,
  docs/systems/scripting.md).
- **Timing**: `os.clock()` is wall seconds since the program started, for measuring only: a
  program that decides anything from it is no longer deterministic. Nothing else of `os`
  exists, nor `newproxy`.
- **Declarations**:
  - `help()` gives an overview (the `gv` helpers and the groups with method counts).
  - `help("build")` declares a group's methods as typed Luau functions, generated from their JSON
    schemas: `type`s for `$defs`, `field: T?` for optional fields, the field docs as comments,
    `[mutates]`, and what the method returns where it declares that (`MethodSpec::returns`, see
    ARCHITECTURE §4): `function entity.spawn(p: {...}): {entity: Entity, components: {string}}`,
    one field a line with its doc. Methods that declare nothing get no return annotation.
  - `help("build.axle")` declares one method, with its example. `help("render.screenshot")` adds
    what programs may ask (16..=1280 a side, at most 16, no `path`).
- **State**:
  - Globals a program defines stay for the next one; locals do not.
  - The VM is created at the first program, after all plugins registered their methods.
  - It is not saved, not part of the state hash, and not restored by `snapshot.load`: a global
    entity handle may be stale after a load.
  - `agent.reset` makes a fresh VM.
  - `math.random` / `math.randomseed` use the VM's own PCG (seed 0 in a fresh VM), never
    `core.Rng`.
  - `gv.rng` is nil.
  - `gv.signal` raises an error: signals belong to hooks.
  - The group tables, their metatables and the error metatable are frozen (`getmetatable`
    gives `false`): one program cannot change the API for the next.

## The hold

While a program runs the simulation is **held** (`SimControl::hold`, gv_core):

- No tick runs on its own. `App::update` and the engine's drivers skip real-time ticks, so only
  the program steps.
- The control link refuses requests that would change something
  (`App::handle_json`, before dispatch). The refusal is BAD_STATE with
  `data.held_by: "agent.run"` and a hint to wait or `agent.cancel`. An `rpc.batch` is refused
  whole if one of its calls would be. Reads pass. The allow list is `agent.cancel`,
  `control.quit`, `engine.quit` and `control.log_push`.
- In a window, the user's presses, moves, text, paste and drops go nowhere (gv_engine
  `ui_input::platform_event`). Releases are kept and reach the game when the program ends
  (`flush_held_releases`, every frame), so nothing stays pressed and the program's ticks never
  depend on when the user let go; window events pass.
- Content that arrives between frames waits too (`SimControl::content_may_apply`): pending scene
  loads (gv_assets `apply_pending`) and the engine's content boot apply only while the program
  waits for content (`waiting: "loading"`), never while it works.
- `sim.status` has `held_by`.

So a program sees only its own changes, and its result does not depend on when frames happened.

## Running across frames

`agent.run` is a deferred method:

- Its handler compiles the program, sets the hold and runs the first time slice. A program
  starts on a loaded world: while a loading gate reports work (content boot, pending scenes,
  critical assets) it waits before its first line.
- `gv_script::agent_pump(app)` runs later slices. The engine calls it every frame, after the
  control link's pump.
- Each slice resumes the program's coroutine until it finishes, waits, or uses up its slice:
  0.1 s by default, 12 ms in a window so the window keeps drawing (`set_agent_slice`).
- Long steps run until the slice ends (`gv_core::step_for` / `step_until_for` check the clock
  after every tick, `App::step_checked_until`), so a world that turns heavy mid-way never
  overshoots the slice, the timeout or `agent.cancel` by more than a tick. Every slice runs at
  least one tick, so a slice shorter than a tick never livelocks. A `sim.step_until` cut into
  slices checks its condition once, up front, like one call: its entity may go later, which
  only leaves it unmet.
- A program waits for a frame when its slice ends, for content its ticks started to load
  (`engine.wait_ready`'s gate), or for a deferred reply. `bundle.download` waits like
  `engine.wait_ready`: content may apply meanwhile, so the bundle mounts between frames and the
  program continues with it (docs/systems/bundles.md "Downloads"). Its mod is then called with
  `script.call`; `gv.import` is for hooks only.
- A screenshot is dispatched like any request, then *claimed* (`Api::claim`): its reply goes to
  the program (`take_claimed`), never to the control link, even when the method replied inside
  its own handler (`engine.wait_ready` with nothing loading). A program that stops while one is
  pending drops the claim, and the late reply goes nowhere.
- The `agent.run` request gets its own lifetime (`Api::set_lifetime`, timeout + 30 s), so the
  control hub does not expire it after its 120 s default.
- When the caller disconnects, the hub *abandons* its pending requests (`Api::abandon`), and a
  program whose request was abandoned stops with `kind: "abandoned"`. A request the hub
  expires is abandoned too.

**Determinism.** The program changes the simulation only through API calls between ticks.
Frames, slices and loading waits decide *when* those calls run in wall-clock time, never
*which* ticks run or in what order, and content from between frames lands only where the
program waits for it. The budget is counted in Luau interrupts of the program's own work (not
the interrupt where a slice yields, not the frames it spends waiting inside an engine call), so
the same program stops at the same point every time, whatever the slices. The timeout and
`os.clock()` are wall clock, so where a timed-out program stopped is not deterministic.

## Limits and errors

A program stops at its `timeout_s` (wall clock, waits included), its `budget` (interrupts of its
own Lua: loop iterations and calls), the VM's memory limit (256 MiB,
`ScriptPlugin::agent_memory_limit`), `agent.cancel`, or when its caller leaves. What it changed
before that stays changed. After it stops, the hold is released, a pending claim is dropped, and
the VM is ready for the next program; after a memory stop the VM is garbage-collected first.

Failures are `SCRIPT_ERROR` (1004):

```json
{"code": 1004, "message": "agent.run: run#4:2: ...", "data": {
  "kind": "syntax|runtime|api|budget|timeout|memory|cancelled|abandoned",
  "message": "...", "at": "run#4:2", "line": 2, "traceback": ["run#4:2 ...", "run#2:7 in function 'mount'"],
  "api_error": {"code": 1001, "message": "...", "method": "entity.get", "hint": "...", "data": {}},
  "run": 4, "output": ["..."], "tick": 120, "ticks_run": 30, "wall_ms": 12.5, "screenshots": [],
  "hint": "..."}}
```

- `line` is the line in *this* program.
- `at` is the innermost `run#N:L`. It can be a function defined by an earlier program; the
  traceback names both.
- `api_error` is the engine's own error, with its hint. The top-level hint says what to do
  for each kind: for example, a larger `budget`, splitting the work, or `pcall` to handle an
  API error.
- `source_lines` quotes the program lines the error points at (`{"run#2:7": "local p =
  first_pos(name)"}`, at most 16, trimmed to 240 bytes), helpers from earlier programs
  included: the VM keeps the latest 256 programs' sources (4 MiB; `agent.reset` forgets them).
- Only an error table the engine made counts as `kind: "api"` (a look-alike table is
  `runtime`). A value raised with `error()` is shown without running any of the program's code
  (no `__tostring`: the program has ended, and nothing would limit that code). Error texts are
  clipped to 4 KiB and `api_error` to 16 KiB.
- A syntax error runs nothing. `output`, `screenshots` and `ticks_run` are kept on every
  failure.

## MCP

- `run {code, engine?, timeout_s: 60, budget?, hash?}` sends `agent.run` with a tag of its own
  (`mcp-<pid>-<n>`) and waits `timeout_s + 30 s`. When the client cancels the MCP request, or
  the bridge gives up waiting, the tool sends `agent.cancel {tag}`, so the simulation is not left
  held and a newer program is never stopped by mistake.
- The reply's screenshots are validated, saved under `.gravivarg/shots/` and returned as image
  blocks after the JSON. In the JSON each screenshot becomes a caption with its `path`.
- `discover {luau: true, group?|method?}` returns the declarations as plain text.

## Tests

- `crates/gv_script/tests/agent.rs` (native and `cargo wtest`) covers:
  - results and output; persistent globals and `agent.reset`;
  - API errors with the program line, and errors in functions from earlier programs;
  - syntax errors;
  - `gv.step` == `sim.step` (hashes), and steps that wait for content their ticks load (same
    state as without waiting);
  - coroutines; time slices that change nothing the program sees; the hold;
  - abandoned callers; budget (same stop point every time), timeout and memory stops;
  - refusals, batches included;
  - the VM's own `math.random`; screenshots claimed across frames (and dropped on cancel);
  - `help` for every method;
  - what the crane-building agent ran into: tables printed as JSON, `gv.json`, hints naming
    `help()` and declarations instead of schemas, `source_lines`, `os.clock`, the screenshot
    note;
  - one test per finding of the adversarial review: a deferred reply that comes at once, a
    budget independent of slices and waits, `step_until` cut into slices equal to one call,
    scenes loading between frames (sync and async IO, any slice: same entities and hash), a
    program waiting for content before its first line, error values running no code, steps
    refused in batches, reply and error size limits, a world that turns heavy within the
    timeout, cancel by tag, frozen API tables, hints where a program cannot wait.
- `crates/gv_core/tests/core.rs`: the hold (no real-time ticks, outside changes refused, batches
  whole, reads and the allow list pass), and claims (a reply that came before its claim too),
  lifetimes and abandon.
- `crates/gv_control/tests/hub.rs`: abandon on disconnect, reconnect and expiry, and a request's
  own lifetime.
- `crates/gv_engine/tests/e2e.rs` `an_agent_program_runs_across_engine_frames_and_holds_the_simulation`
  (native and wasm): a program stepping 1500 ticks in tiny slices spans many `Engine::frame`s of
  a real-time engine, nothing ticks on its own meanwhile, and the state equals one `sim.step`;
  `ui_input.rs`: a held window drops input and keeps releases for when the program ends.
- `apps/gv-mcp/tests/e2e.rs` (`run_executes_programs_in_the_engine`) uses the real gv-mcp binary
  and an engine with the agent VM. It covers values, globals, steps, screenshots as image blocks
  with saved files, errors with screenshots, timeout, argument checks, the hold while a program
  runs, MCP cancellation stopping it, and `discover {luau}`.
- `tools/agent/engine_e2e.py` (`cargo xtask test mcp`) uses the real game. The whole
  `parity_sequence` (spawns, steps, a Lua box, two players' hands mounting a motor-driven gear
  train) runs as **one** `run`, natively and in the wasm engine under node. It must give the same
  state hashes as the call-by-call session:
  - by calls: 279 requests and 222 KB of replies;
  - by `run`: 1 request and 380 bytes of reply (0.22 s natively, 0.56 s in wasm).

## Known limits

- Input the user queued just before `agent.run` (in the same frame) is applied by the program's
  first tick, as by any `sim.step`: windowed play by a person is outside what a held program
  makes deterministic.
- One program at a time per engine (a second `agent.run` is refused while one runs).
- The timeout is wall clock: a slow machine stops a long program earlier in sim time. Use
  `budget` for a deterministic limit.
- A program that loops in Luau without calling the API cannot be cut by a slice when it is
  inside a coroutine it created (slices yield only the program's own thread). The timeout and
  the budget still stop it, but a window freezes until then.
- Screenshots need a rendering engine (`headless`, `windowed`, `web`). On `nogpu` and `node`,
  `gv.screenshot` raises UNSUPPORTED.
