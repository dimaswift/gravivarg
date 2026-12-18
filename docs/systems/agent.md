# Agent programs ("code mode"): `gv_script::agent`

## Purpose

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

## Building the five use cases

What an agent sent, cold, to build ADR 0009's five use cases in the workshop (the
same steps, fixed, are `tools/agent/workshop_e2e.py`). Each use case is one `run` from the
workshop as it boots (`snapshot.save {slot: "start"}` once, `snapshot.load` first in each).
Positions are metres, the bench top is y = 0, layer 0 holds the kit and the shelf. The helpers
the steps use are globals of the agent VM once a first `run` defines them (globals persist
between programs; the same as `workshop_e2e.py`'s prelude):

```lua
P = 1                                                    -- the local player's hand
function H() return hand.state{player = P}.hands[1] end
function go(to, n) hand.move{player = P, to = to}; gv.step(n or 1) end   -- input acts next tick
function to_layer(l)                                     -- one layer a tick
  for _ = 1, 8 do
    local h = H()
    if h == nil or h.layer == l then break end
    hand.hop{player = P, delta = l > h.layer and 1 or -1}; gv.step(1)
  end
end
function pos(e) return gv.get(e, "core.Transform2D").pos end
function spin(e, n)                                      -- mean rad/s of e over n ticks
  local s = 0
  for _ = 1, n do gv.step(1); s = s + physics.body{entity = e}.angvel end
  return s / n
end
function press(it, n)                                    -- F held until the tool's work ends
  hand.work{player = P, on = true}; gv.step(1)
  local met, k = gv.step_until(function() return not tool.info{tool = it}.working end, n)
  hand.work{player = P, on = false}; gv.step(1)
  return met and k + 1 or nil
end
snapshot.save{slot = "start"}
```

**What each call returns that the next one needs.** `build.spawn` → `entity` (the first body)
and, for a machine kind (a device, a saved machine), `names` (role → entity: a motor's `pin` and `socket`, a
battery's `terminal`, a button's `in`, `out`, `cap`, `slide`, a lamp's `base`, a saved
machine's parts). `build.axle` → `pin` (and `made: "motor"` on a motor pin). `power.wire` →
`plugs`, `wire`. `joint.list {entity}` → `connectors[i].connector`, the id `joint.info
{joint}` reads (its `stress`: `load.torque`, `bent`, `yield_torque`, `max_bend`).
`machine.copy` → `map` (pairs [original, copy]). `tool.use` → `ticks`.

1. **Battery, motor, crank** (6.00 rad/s at 9.00 V; 3.1 rad/s at 48 mA held by a hand; 5.10
   rad/s at 7.65 V run down to a tenth):
   ```lua
   snapshot.load{slot = "start"}
   local m = build.spawn{kind = "electric_motor", pos = {-0.10, 0.075}, layer = 1}
   build.axle{at = {-0.118, 0.075}, part = m.entity}      -- two axles hold the housing still
   build.axle{at = {-0.104, 0.075}, part = m.entity}
   local p = pos(m.names.pin)                              -- 14 mm right, one layer in front
   local crank = build.spawn{kind = "crank", pos = p, layer = 2, rot = math.pi / 2}.entity
   build.axle{at = p, part = crank}                        -- onto the motor's pin: made "motor"
   local bat = build.spawn{kind = "battery", pos = {-0.17, 0.016}, layer = 1}
   power.wire{a = bat.names.terminal, b = m.names.socket, kind = "wire"}
   gv.step(120)
   return spin(crank, 60)                                  -- 6.00: volts / k = 9 / 1.5
   ```
   The load is a solid hand gripping the crank's arm (`hand.materialize`, `go` 4 mm over the
   arm, `hand.grab`) while `build.motor {anchor: pin, throttle: 1}`: the 40 g weights of the
   kit slow it by about 1 % at the workshop's gravity. The battery's charge
   (`power.Source.charge`) falls by the current; "a tenth left" is
   `entity.patch {entity: bat.entity, component: "power.Source", pointer: "/charge", value: 180}`.
2. **Button and lamp** (the hand closes it in 5 ticks: 8.90 V, 99 mA; a marble dropped on the
   cap closes it in 15): battery, `button` at (0.045, 0.006) and `lamp` on layer 1, two
   `power.wire` (terminal → `in`, `out` → `base`); the hand on layer 1, materialized above the
   cap, `hand.move` to y 0.012 and `gv.step_until(function() return gv.get(btn.names.slide,
   "power.Switch").closed end, 120)`; then `build.spawn {kind: "marble", pos: [0.045, 0.045]}`.
3. **Torch weld, sag, snap** (welded in 40 ticks; sags at its yield torque 0.0275 N·m, snaps
   bent 0.5 rad, `break_weld`): two `rod_11` end to end on layer 1 at y 0.16 (A on two axles, B
   on one); the hand takes `gv.find("torch")[1]` by its grip (12 mm left of its origin),
   `hand.turn {steps: -6}` (tip down, 67 mm below the hand), F with its jaw over `weld_rod_c` on
   the shelf loads one (the torch takes a rod at its jaw, 30 mm behind the tip: `tool.info`'s
   `load_at.weld_rod`; the tip on the rod says only "no weld rod loaded"), `to_layer(1)`, the
   tip at the seam (0.0307, 0.16), `press(torch, 60)`. The torch is carried away and let go;
   `build.delete` B's pin; B hangs on the weld; the solid hand pushes B down 60 mm from the
   weld, 0.2 mm every 3 ticks, `pcall(joint.info, {joint = weld})` failing once it snapped.
4. **Screwdriver** (a screw in 30 ticks, the bolt with its nut in 40, the screw out in 20, back
   in the screwdriver): `rod_7` on layers 1 and 2 overlapping at x 0..0.03; the hand takes the
   screwdriver, tip down (40 mm below); F over `screw_c`, `bolt_b`, `nut_a` on the shelf loads
   them; the tip over the overlap from layer 3 (the two parts on the two layers behind it), F:
   screwed (a loaded bolt and nut go first: screw before loading them); F held at the screw
   takes it out.
5. **The machine** (bodies 8, 4 plugs docked, no overlap; 6.00 rad/s through the button, and
   so do its copy and the kind spawned again: three motors at 9.0 V, 6.0): a `rod_11` and a
   `rod_5` end to end, a `rod_7` upright `build.fix`ed on the first; battery, motor (on top of
   the post) and button `build.fix`ed to it; a torch spawned at the seam of the base rods turned
   tip down, `tool.load {tool, kind: "weld_rod"}` + `tool.use {tool}` (it works where it is, held still),
   `gv.step(ticks + 1)`, then `build.delete` it (it falls onto the work once done); crank on the
   motor's pin; wires battery → `in`, `out` → motor `socket`; `machine.name {entity, name,
   kind}`; a marble on the cap. `machine.copy {entity, by: [0.17, 0]}`, the copy's cap from
   `map`; `machine.save {entity, name: "agent_crank_stand"}` (into the boot package: run the
   engine with `--packages=<a copy>`, a folder anywhere, under node too; or `dry_run: true`. A
   name the catalog has already is refused: a second save of it is `replace: true`),
   `build.catalog` lists it, `build.spawn {kind: "agent_crank_stand", pos: [0.0, 0.006], layer:
   3}` (a kind spawns where it is told, its first body at `pos`) → `names.cap`, `names.slide`,
   `names.crank`.

**Traps met on the way** (docs/agent-friction.md 164-178): a `hand.*` call takes effect at the
next tick, so `gv.step_until(...)` right after `hand.work {on: true}` is met before the work
starts (step one tick first, as `press` does); a solid hand moved through parts throws them
(`hand.materialize {on: false}` before moving away); a hand pushing at a fixed x slides off a
sagging rod's end (push near the weld); a part spawned resting exactly on the bench touches it
and is refused (0.5 mm above); a part spawned over a pin does not go on it, `build.axle {at:
pin, part}` puts it there; `power.wire` refuses a socket a body covers (`blocked_by`).

## A machine's own script, written as code

An agent with only gv-mcp has no file to give `machine.script {entity, src}`
(agent-friction 185; machine.md "A script of its own, from code"): `machine.write_script`
checks the code (a syntax error comes back with `data.line`, nothing written), writes it into
a folder package and attaches it. The same call again under its name replaces the code; give
`package` (a folder of `--packages`, here `mygame`) rather than write into the boot package:

```lua
local chassis = build.spawn{kind = "rod_11", pos = {0.0, 0.1}, layer = 1}.entity
build.spawn{kind = "wheel", pos = {-0.04, 0.1}, layer = 2}
build.axle{at = {-0.04, 0.1}, motor = true}            -- the wheel on a motor pin in the rod
machine.root{entity = chassis, name = "cart"}
local w = machine.write_script{entity = chassis, name = "drive", package = "mygame",
  vars = {speed = 3}, code = [[
function on_tick(self, dt)
  local root = gv.get(self.entity, "machine.Member").machine
  for _, c in ipairs(gv.call("machine.info", {entity = root}).connectors) do
    if gv.has(c, "build.Anchor") and gv.get(c, "build.Anchor").motor then
      gv.call("build.motor", {anchor = c, on = true, speed = self.vars.speed})
    end
  end
end
]]}
gv.step(30)                                             -- the motor runs at 3 rad/s
return w.src                                            -- "mygame:/scripts/machines/cart_drive.lua"
```

The script finds its pins through its machine, not by ids in `vars`, so `machine.save {entity,
name: "cart", package: "mygame"}` (the kind names the file) and `build.spawn {kind: "cart",
pos}` give a machine that drives its own motor, in a later session too.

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
- `tools/agent/workshop_e2e.py` (`cargo xtask test mcp`): the five use cases above, one `run`
  each, on nogpu, the wasm engine under node and headless; their numbers checked, the same state
  hash after every use case on all three, and one picture each on headless (not blank, not the
  start; kept in `target/workshop-e2e-shots/`). About 1 s on nogpu, 2 s under node, 6 s on
  headless with its pictures (launches included).
- `apps/gravivarg/tests/tool_agent.rs` (native and `cargo wtest`) runs this document's code
  blocks as written in the workshop: the helpers and use case 1 (the crank turns at 6 rad/s),
  and "A machine's own script, written as code" with `mygame` a folder of `--packages` (the file
  lands there, the motor runs at 3 rad/s); every inline `group.verb {...}` of both sections
  names the fields its method requires.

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
