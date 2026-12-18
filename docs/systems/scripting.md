# Scripting (gv_script)

## Purpose

Luau (mlua `=0.12.3`, features `luau` + `serde`) for game logic and mods. One VM per `App`,
sandboxed, budgeted, deterministic across native and wasm. Scripts reach the engine through the
same API agents use (`gv.call`) plus fast-path accessors. ADR: docs/adr/0008-luau-sandbox.md.
Agent programs (`agent.run`, "code mode") run in a second VM of their own, never this one:
[agent.md](agent.md).

```lua
-- packages/core/scripts/spinner.lua (abridged)
local FULL_TURN = 2 * math.pi            -- top-level locals: constants only
function on_spawn(self) self.vars.speed = self.vars.speed or 1 end
function on_tick(self, dt)
	local t = gv.get(self, "core.Transform2D")
	t.rot += self.vars.speed * dt
	if t.rot >= FULL_TURN then t.rot -= FULL_TURN end
	gv.set(self, "core.Transform2D", t)
end
```

Attach it: `entity.spawn {components: {"core.Transform2D": {pos: [0, 0]},
"script.Script": {src: "core:/scripts/spinner.lua", vars: {speed: 2}}}}`.

## Components and resources

| NAME | Kind | Purpose |
| --- | --- | --- |
| `script.Script` | component | `{src, vars, enabled, started, error}`. `src` = asset path (`"core:/scripts/spinner.lua"`). `vars` = JSON object (at most 64 levels deep), Lua `self.vars`, written back after every successful hook that changed them (a hook that leaves them as they were, and a script whose `on_spawn` ran, write nothing: a world of scripts at rest leaves the `script.Script` column's write version alone). `enabled` = false after an error/kill, or while its source fails to load or compile (the engine sets it; a fix + `script.reload` clears it). `started` = `on_spawn` ran (set false to run it again; a failing `on_spawn` leaves it false, so the fixed hook runs after the reload). `error` = why it was disabled (heap addresses masked, at most 1 KiB). |
| `script.Settings` | resource | `hook_budget` (interrupts per hook call, default 1 000 000, range 1..=100 000 000) and `max_signal_rounds` (signal cascade depth per tick, default 8, range 1..=64). Serialized because both change results; out-of-range values are refused. Set it from the control plane (`world.set_resource`) or `script.eval`: script hooks cannot change `script.*` resources. |
| `script.Mods` | resource | Mod main scripts in tick order: `{package, src, vars, enabled, loaded, error}`. A main script that fails to load or compile sets `enabled: false` and `error` (retried only when its source or file changes, or on `script.reload`); a failing `on_load` leaves `loaded: false`. |
| `ScriptVm` | runtime (not serialized) | The Luau state, compiled chunks, environments. |
| `ScriptDiag` | runtime (not serialized) | Error ring (256), per-(src, hook) timings, chunk status, memory, kills. |

`vars` serialization: JSON formats see a plain object; postcard carries a tagged tree that keeps
every number's bits and kind (unsigned/signed/float), so binary snapshots round-trip exactly.
gv_script enables serde_json's `float_roundtrip` so JSON snapshots re-import bit for bit too.

## Hooks

Hooks are globals of the script (or fields of a table the chunk returns). All optional.

| Hook | When | `self` |
| --- | --- | --- |
| `on_spawn(self)` | first tick the entity's script runs (before `on_tick`), once | `{entity = "3v0", src, vars}` |
| `on_tick(self, dt)` | every tick, Tick stage, order 100 (before game logic 200, physics 500) | same |
| `on_<name>(self, data)` | a `core.Signal` named `<name>` targets the entity (PostTick 900) | same |
| `on_signal(self, name, data)` | a signal without its own `on_<name>` handler | same |
| mod `on_load(self)` | first tick after the mod is loaded, once | `{package, src, vars}` |
| mod `on_tick(self, dt)` | every tick, before entity scripts | same |
| mod `on_signal(self, entity, name, data)` | every signal delivered to scripts, after the target's handler (and the relay's receivers) | same |

Order: mods in `script.Mods` order, then entities in `script.Script` store order (deterministic).

### The relay: extra receivers of a signal

A game can name other script entities that hear a signal sent to an entity (a machine's parts
hear what is sent to one of them). It sets one hook on the app, a runtime resource that is never
state; there is none by default, and without one nothing of this section happens:

```rust
gv_script::set_relay(app, |app: &App, sig: &Signal| -> Vec<Entity> { /* from components only */ });
gv_script::clear_relay(app); // true when there was one
```

- For every signal delivered to scripts (PostTick 900, and `script.signal` between ticks), after
  the target's own `on_<name>` / `on_signal` and before the mods, the hook is asked for extra
  receivers. They hear the signal in the same cascade round, in entity order, each once; the
  target itself, dead entities and entities without `script.Script` are left out.
- Each hears it as the target would (`on_<name>(self, data)`, else `on_signal(self, name, data)`;
  `on_spawn` first if it has not run), with the data plus **`member`**, the id of the entity the
  signal was sent to: an object gets the field unless it names a `member` of its own (not
  null), which it keeps (a machine's `member_added {member}`, sent to the root, reaches its
  scripts naming the body that joined, not the root); `nil` becomes `{member}`, any other value
  `{member, value}`. The target hears the data as it was sent.
- Budget and errors are the target's: one hook call under `hook_budget`; a failing receiver is
  disabled with its error and recorded with its entity, and the others still hear; a fault skips
  the rest of the tick's Lua. The per-tick caps count signals, not receivers: a relayed signal is
  one delivery however many hear it.
- The hook must answer from simulation state only (components, resources), since what it
  answers changes the simulation; it is asked once per delivered signal, and costs nothing when
  it is not set. A restore keeps it (it is not state).

The signals the engine and the game send, each documented where it is born: `contact_begin`,
`contact_end`, `sensor_enter`, `sensor_exit`, `impact` ([physics.md](physics.md)); `destroyed`
([body.md](body.md)); `joint_broke {joint, kind, pos, a, b, force, torque, why, bent}` to both
bodies of a connector that broke ([joint.md](joint.md#the-system-jointstress-tick-530)) and
`joint_bent {joint, kind, pos, a, b, torque, bent}` to both bodies of a weld, a screw or a bolt
in the tick it starts to bend ([joint.md](joint.md#bending-a-weld-sags-before-it-snaps));
`member_added {member}` and `member_removed {member, why}` to a machine's root, which its
script entities hear through the relay ([machine.md](machine.md#signals)); `docked {socket,
plug, joint}` and `undocked {socket, plug, why}` (why `pulled`, `asked`, `broken`, `off`,
`deleted`) to a socket's host and its plug ([dock.md](dock.md#signals)); `power_on {volts}`
and `power_off {volts}` to a lamp or an electric motor's pin when it is powered or no longer
(a tenth of its rated volts, held 3 ticks) and `switched {closed}` to a switch that flipped
([power.md](power.md#signals)); `tool_started {verb, targets, ticks}`, `tool_work {name, tip,
layer, targets, loaded, holder, progress, ticks}` (each tick of a signal verb's work: the
tool's script does what it means), `tool_done {verb, ...}` and `tool_refused {note, tip,
layer}` to a tool ([tool.md](tool.md#signals)); and the signals a
watch sends its entity when it flips, named by the watch (`rise` / `fall` unless it names
others, e.g. `pressed` / `released`), with `{value, on, op, than}` ([sense.md](sense.md)). The
machine plugin sets the relay: a signal sent to a member of a machine, a connector of it, a
socket of it or its root is heard by every script entity of that machine.
An entity spawned during the tick starts next tick. Hook failures disable only that entity's
script (`enabled = false`, `error`), record a `script.errors` entry and log it (target `script`);
the vars of the failing call are not written back. The engine keeps running. A source that
fails to load or compile disables every entity running it with that error; the `script.errors`
record lists them (`entities`) and its hint says how many, and `script.list` counts them per
source.

Top-level chunk code runs once per compile (first use, hot reload, `script.reload`, after any
restore). It sees **no world state**: `gv.get/set/spawn/signal/query/...`, `gv.call`,
`gv.tick/dt` and `math.random` error there (when it runs depends on how the VM was used, not on
simulation state, so what it read could differ between a continued run and a restored one). It
defines functions and constants. Afterwards:
- globals and every table reachable from them, from the returned module table or from the
  upvalues of its functions are frozen (writes error with "attempt to modify a readonly table");
- **top-level locals must keep their values**: after every script system, `script.eval` and
  `script.signal` the engine checks the upvalues of the chunk's functions, and a hook that
  changed one (`n += 1` on a chunk-level `local n`) fails the chunk like a compile error
  ("changed a top-level local"): its entities (or its mod) are disabled until the file is fixed;
- coroutines cannot be kept at top level (a load error).

Per-entity state belongs in `self.vars` (mods: `self.vars`), which snapshots save.

Mods (`ScriptPlugin::default().with_mod("core", "core:/scripts/main.lua")` or
`script.load_mod`) run in their **package environment**: their globals are visible (read-only) to
every entity script of the same package, not to other packages.

### Mod apis (`gv.import`, `script.call`)

A mod offers functions to other packages through a global `api` table (or the `api` field of the
module table its main script returns). This is how a bundle's machine is driven
(docs/systems/bundles.md):

```lua
-- clockwork:/scripts/main.lua
api = {}
function api.wind(id, turns) gv.signal(id, "wind", { turns = turns }) end
function api.state(id) return gv.get(id, "script.Script").vars end
```

- Another package's hook calls `gv.import("clockwork").wind(e, 3)`. Errors name the problem: no
  such mod, the mod is disabled (with its error), it has no `api`, or the call is in top-level
  code (which runs before other mods load and again on every reload, so it cannot import).
- The control plane calls `script.call {package: "clockwork", function: "wind", args: [e, 3]}`.
- The table is frozen like everything a chunk leaves behind; its functions run in their own
  package environment, under the caller's budget and hook rules (no `host` or `control_only`
  methods). State belongs in `self.vars` of the entities they act on (snapshots save it), not in
  the mod.
- After any restore the VM is rebuilt; every enabled mod compiles before the first hook runs, so
  an import in the first hook after a restore sees the same api as a continued run.

## The `gv` table

Entities are strings `"3v0"` (`self` works wherever an entity is expected).

| Function | Notes |
| --- | --- |
| `gv.call(method, params)` | Any **scriptable** API method: not `control_only`, not `host`, not deferred, not `rpc.batch` (see "What scripts may call"). Errors raise `"gv.call('m'): [code] message (hint: ...) (did you mean: ...)"`. Results convert like hook data (nulls inside arrays are `gv.null`). |
| `gv.try_call(method, params)` | Returns `result, nil` or `nil, {code, message, data}`. |
| `gv.get(e, comp)` | Component as a table, `nil` if missing/dead; unknown component names raise with suggestions. |
| `gv.set(e, comp, value)` / `gv.patch(e, comp, "/json/pointer", value)` | By NAME through reflection. |
| `gv.has(e, comp)`, `gv.exists(e)` | |
| `gv.spawn(spec)` / `gv.despawn(e)` | `spec` = `entity.spawn` params; returns the entity string. |
| `gv.query(comp)` / `gv.query{with = {...}, without = {...}}`, `gv.find(name)` | Lists of entity strings. |
| `gv.signal(e, name, data)` | Queues a `core.Signal`; delivered this tick at PostTick 900. Returns false (and queues nothing) past `ScriptPlugin.max_signals_per_tick` signals this tick. |
| `gv.log(level, msg)`, `print(...)` | Engine log, target `script`, prefixed with `[src entity]`; each value is clipped to 4 KiB. (In agent programs `print` is the program's output and shows tables as JSON, docs/systems/agent.md.) |
| `gv.json(value)` | Compact JSON text of a Lua value (the same conversion as hook data; errors name what JSON cannot hold). |
| `gv.tick()`, `gv.dt()` | Current tick, fixed step. |
| `gv.rng():float()`, `:range(lo, hi)`, `:int(lo, hi)` | Draw from `core.Rng`. |
| `gv.null` | JSON null inside tables (plain `nil` drops the key). |
| `gv.import(package)` | The frozen `api` table of another package's mod (see "Mod apis"). Hooks only: refused in top-level code, in agent programs (they use `script.call`) and in `script.eval` (which may call host methods; a mod's code never runs with them). |

Lua ↔ JSON: arrays get a marker metatable so `[]` stays an array; `{}` built in Lua is an object;
keys `1..n` (gaps up to half) make arrays, string keys make objects, mixing both is an error;
integral numbers are stored as integers; NaN/inf become null; functions/userdata cannot be stored.
JSON `null` inside an array arrives as `gv.null` (so `[1, null, null]` keeps its length and
round-trips); in an object it drops the key. Every Lua → JSON conversion (vars, `gv.set`,
`gv.call` params, signal data, eval results) is bounded: at most 64 levels deep, 262 144 values
and 16 MiB of strings (a table shared many times counts every time); past that the hook fails
with "too large".

### What scripts may call

Hooks and mod code may depend only on simulation state, or replays, saves and native vs web runs
diverge (and a mod could touch the user's files). `host` methods (wall clock and timings, files,
saves, settings, platform, runtime diagnostics) are refused from hooks with a hint;
`control_only` ones always are. `script.eval` (the control plane) may also call `host` methods.
`rpc.discover {method}` shows both flags. The scriptable surface (an explicit list in gv_engine's
`tests/e2e.rs`):

- `entity.*`, `world.query/resource/schemas/stats/set_resource` (not `script.*` resources),
  `sim.seed`, `scene.load/spawn/prefab_info`;
- physics queries and edits (`physics.raycast/query_point/query_aabb/contacts/body/joint/
  joint_motor/apply_impulse/set_velocity/set_gravity/settings/debug_shapes`);
- output the simulation never reads back: `render.camera/debug/draw/materials/prims/settings`,
  `audio.play/stop/set_voice/set_bus/synths`. Audio replies and errors (an ended voice) are host
  state: use `gv.try_call` and do not branch on them; `audio.Emitter` + signals are preferred.
  `render.draw` from a hook answers from the call alone (no totals of what is live, never
  refused for what is live, `seconds: 0` shows until the next tick), so a hook that draws in
  every tick behaves the same with a frame after every tick and with none
  ([render.md](render.md#renderdraw-inside-a-tick)).

Read input through `world.resource {name: "input.State"}` (`input.*` methods are host). Saving
is the game shell's job (`save.write` is host): signal it instead.

## API

| Method | Flags | Summary |
| --- | --- | --- |
| `script.eval {code, entity?, budget?}` | mutates, control_only | Run Luau now: an expression or statements. With `entity`, `self = {entity, src, vars}` and the script's globals are visible; `self.vars` is written back. If that script belongs to a bundle, the code runs under hook rules (no `host` methods; `hook_rules: <bundle id>` in the reply and errors), so bundle code never runs with host access. `budget` 1..=1 000 000 000 interrupts (default 20 000 000); wall-clock watchdog `ScriptPlugin.eval_timeout_s`. May call `host` methods. Returns `{result, output (print lines, at most 256 KiB), tick, wrote_vars, signals_delivered}`. Errors: code 1004 `SCRIPT_ERROR` with `data {kind, message, traceback, output, hint}`; kinds `syntax`, `runtime`, `budget`, `memory`, `timeout`. |
| `script.signal {entity, name, data}` | mutates, control_only | Queue a signal and deliver it (and the cascade it causes) immediately. |
| `script.call {package, function, args?, budget?}` | mutates, control_only | Call `api[function](args...)` of a mod now, as a hook would (no `host` methods; the hook budget unless `budget` 1..=1 000 000 000 is given). Signals it sends are delivered before the reply. Returns `{result, results? (when it returns more than one value), signals_delivered, tick}`. Unknown function: `NOT_FOUND` with `data.functions` and `data.similar`; unknown mod: `data.loaded`. |
| `script.reload {src?}` | mutates, control_only | Re-read changed script files (and load files that failed before, e.g. created after first use), recompile from the current asset bytes; re-enables scripts the engine disabled, or disables them again with the new error. Returns `{reloaded, errors, files_reread}`; `files_reread: false` (browser) comes with a hint: `assets.reload {path}` first. |
| `script.list {src?, limit, offset}` | read, host | Scripted entities (paged), compiled scripts with their hooks/status/generation/error and `entities` (how many entities run each), mods. |
| `script.errors {after?, limit, src?, entity?, clear}` | read, host | Recent errors with `seq` cursor, `kind`, `src`, `entity`/`package`, `entities` (load/compile errors: the entities running that source, first 32), `hook`, `message` (`<src>:<line>: ...`), trimmed `traceback`, `hint`. `entity` also matches `entities`. |
| `script.stats {reset}` | read, host | Per-(src, hook) calls/total/avg/max time, Lua memory and limit, kills, dropped signals, `float_parity` self-check. |
| `script.load_mod {package, src}` | mutates, control_only | Compile a mod main script now (errors returned immediately); `on_load` runs next tick. A source still loading (asynchronous IO) is not an error: the mod is registered (`script.Mods`, `loaded: false`), the reply says `pending: true` with no hooks, the loading gate holds ticks until the source arrives, and it compiles and runs `on_load` at the first tick after that (tick 0 at boot). |
| `script.unload_mod {package}` | mutates, control_only | Drop a mod (its package env goes; package scripts recompile without its globals). |

Script errors and kills are also logged (`log.tail {target: "script"}`).

**Code an agent gives as text** (a game method that writes a script file, such as
`machine.write_script`, machine.md): `gv_script::check_entity_code(app, what, src, code)`
compiles the code as the entity script `src` would compile and runs its top-level code in the
package's environment under the hook budget, keeping nothing; it answers the hooks the code
defines, or a `SCRIPT_ERROR` with `data {kind, message, line, traceback, hint}` (`line`: the
one `<src>:<line>:` names, else null). It changes no simulation state and records no
`script.errors` (nothing in the world failed). After the file is written (and read:
`Assets::load_now` where it is new), `gv_script::reload_entity_script(app, src)` compiles it
now: every entity running it runs the new code from its next hook with its vars, as after
`script.reload {src}`. While a script runs (the VM is in use) the check is refused and the
reload does nothing (it answers false).

## Systems

| Stage | Order | System |
| --- | --- | --- |
| – | – | the `"script"` prefetcher (`App::add_prefetch`, not a system): requests every entity script and mod source (Priority::Critical) before every gate check: engine frames (after scene loads were applied), `engine.wait_ready`, before `sim.step`/`sim.step_until`, after every tick of a batch and after restores. A script spawned by a tick is therefore requested right after that tick, and the batch ends there if it is not loaded yet; package scripts are preloaded at mount, so that only happens for files created later. |
| Tick | 100 | `script.tick`: hot-reload check, mods (`on_load`, `on_tick`), entities (`on_spawn`, `on_tick`) |
| PostTick | 900 | `script.signals`: deliver this tick's `core.Signal`s (and those sent by handlers, up to `max_signal_rounds` rounds and `ScriptPlugin.max_signals_per_tick` deliveries; the rest are dropped with one warning per tick and counted in `script.stats`) |
| PostRestore | 0 | `script.ensure_resources`: default `script.Settings`/`script.Mods` if a snapshot lacks them |
| PostRestore | 1 | `script.reset_vm`: drop every compiled chunk, mod chunk and package env, so scripts recompile on next use exactly as in a fresh engine loading the same state (snapshot.load, save.load, atomic batch rollback) |

The VM is taken out of the world while Lua runs (`world.take_runtime`), so `gv.*` callbacks get
the whole `App`. Re-entrant entry (e.g. `gv.call("script.eval")`) is refused, not deadlocked.

## Sandbox

- Removed before `sandbox(true)`: `loadstring`, `load`, `dofile`, `loadfile`, `getfenv`, `setfenv`,
  `require`, `collectgarbage`, `gcinfo`, `os` (wall clock), `io`, `package`. Luau has no
  `string.dump` and only `debug.info`/`debug.traceback`.
- `sandbox(true)` freezes the libraries, builtin metatables (string) and globals and enables
  safeenv. The `gv` table and the rng object are frozen too.
- Every script has its own environment table (`__index` → package env → globals, metatable
  locked with `__metatable = false`). `script.eval` gets a fresh environment per call.
- Tested escapes (tests/sandbox.rs): loadstring, getfenv/setfenv, string.dump, os.execute, io.open,
  require, setmetatable/rawset on globals and libraries, string metatable, replacing `gv`.

## Budgets, memory and faults

- Every Lua entry (hook, chunk load, eval) runs in one reusable coroutine under an **interrupt
  budget**. Luau calls the interrupt at loop back-edges and calls; the count is work, not time, so
  the kill point is deterministic. Past the budget the interrupt yields the coroutine (`pcall`
  cannot catch a yield) or, inside a non-yieldable C call such as a `table.sort` comparator,
  raises at every safepoint until the script unwinds. The host reports `kind: "budget"` with the
  location (`killed: budget of 1000000 interrupts exceeded at test:/loop.lua:1 function on_tick`),
  disables the entity's script and continues.
- Default `hook_budget` 1 000 000 (`ScriptPlugin.hook_budget`, then `script.Settings`), eval budget
  20 000 000 (`ScriptPlugin.eval_budget` or the `budget` param).
- **Wall-clock watchdog**: interrupts count safepoints, not time, and one safepoint can do O(n)
  work (`s = s .. x` on a growing string, `table.insert(t, 1, x)`), so the budget alone would let
  a tick run for minutes. Every 64th interrupt also checks a deadline:
  `ScriptPlugin.hook_timeout_s` (default 2 s) per hook call or chunk run,
  `ScriptPlugin.eval_timeout_s` (default 10 s) per `script.eval`. Hitting it is `kind: "timeout"`.
  Engines build the plugin with the defaults; `gv_script::set_hook_timeout(app, secs)` sets the
  hook watchdog while the engine runs (runtime config, never state): a test that measures
  bounds rather than time widens it, so a busy machine does not fail it (agent-friction #141).
- Memory limit (`ScriptPlugin.memory_limit`, default 64 MiB) is armed only while Lua runs (with a
  limit, mlua wraps every C API call in a protected call). Hitting it is `kind: "memory"`; the
  host then runs a full GC (Luau has no emergency GC) so the next script does not inherit a full
  heap.
- **Faults**: `memory` and `timeout` depend on the machine (heap sizes differ between wasm32 and
  64-bit, timing between machines), so they must not change simulation state. A hook or chunk
  that hits one is recorded in `script.errors`, its script stays as it was (no disable, no vars
  write-back), the rest of that tick's Lua is skipped and the simulation pauses with `last_panic`
  set (`sim.status`; a `sim.step` batch stops there). Fix the script, `script.reload`, then
  restore a snapshot or `sim.resume`. A fault while the control plane runs Lua (`script.signal`)
  pauses too, but does not skip the next tick's scripts. In `script.eval` the call just fails.
- Signals: at most `max_signal_rounds` cascade rounds and `ScriptPlugin.max_signals_per_tick`
  (default 10 000) queued and delivered signals per tick; `gv.signal` returns false past the cap.
  Use the same value on every machine that shares saves.
- Text: `print`/`gv.log` values are clipped to 4 KiB, error messages to 1 KiB, eval output to
  256 KiB, so host-side buffers stay bounded.

## Determinism

- `math.sin/cos/tan/asin/acos/atan/atan2/exp/log/log10/pow/sinh/cosh/tanh` call the `libm` crate
  (a musl port, same bits everywhere); the compiler's builtin folding of these is disabled.
- `x ^ y`: Luau calls C `pow` directly. gv_script defines the C symbol `pow` (→ `libm::pow`), so
  every statically linked caller (Luau and Rust) uses it. Checked at startup (`pow_is_libm`).
- `math.random`/`math.randomseed`/`gv.rng()` use the serialized `core.Rng`; `randomseed` re-seeds it.
- No wall clock (`os` removed), no GC introspection.
- **FP contraction**: clang contracts `a - floor(a/b)*b` (Luau `%`), `math.lerp` and vector ops
  into FMA on aarch64 by default; wasm does not. Build Luau with
  `LUAU_CXXFLAGS=-ffp-contract=off` (honoured by luau0-src) to make them identical. The engine
  checks this at startup, warns if not, and reports `script.stats.float_parity`. Without the
  flag, plain `+ - * /`, comparisons, integer `%`, `math.*` above, rng and signals are still
  identical (the golden test uses only those).
- Table iteration: string keys iterate in a deterministic order (Luau's string hash is unsalted
  and the same on both targets). **`pairs` over tables with table/function/userdata keys follows
  heap addresses** and is not deterministic: key such tables by strings or numbers. Same for
  `tostring(table)`/`tostring(function)` (addresses); `script.Script.error` masks `0x…` addresses.
- Avoid weak tables (`__mode`): what they hold depends on GC timing (object sizes differ between
  wasm32 and 64-bit).
- Memory-limit and watchdog hits are not identical across platforms, so they are faults (the
  simulation pauses, script state is unchanged); budget kills are identical and disable the
  script.
- State only in `vars` and resources: top-level locals are checked after every hook, reachable
  tables are frozen, and a restore drops all compiled chunks (the same as a fresh engine).
- Vars written to JSON are re-read exactly (sorted keys, integral numbers as integers).

## Performance (measured)

`cargo test -p gv_script --release --test perf -- --nocapture` (Apple M-series, native, release;
1000 entities, 60 ticks):

| Workload | µs per entity per tick |
| --- | --- |
| empty `on_tick` | 1.7 |
| read/write 2 vars (5 fields) | 3.8 |
| `spinner.lua` (`gv.get` + `gv.set` of a Transform2D) | 6.6 |
| `wanderer.lua` (rng, trig, `gv.get/set`, occasional signals) | 6.9 |

Lua heap with 1000 wanderers: ~0.6 MiB. Fixed cost per hook call: building `self` (a trampoline
in Lua), converting `vars` both ways, the coroutine resume, timing. Killing a runaway hook at the
default budget takes ~11 ms (empty loop) to ~56 ms (allocating loop). The interrupt costs about
10 ns per loop iteration/call; the wall-clock watchdog adds one clock read per 64 interrupts
(re-measured after it landed: the table's numbers stayed within run-to-run noise).

## Tests

`cargo test -p gv_script` and `cargo wtest -p gv_script` (node): the same tests, including the
golden hash.

- `tests/hooks.rs`: hooks and vars persistence, module-table hooks, JSON shapes (nulls in
  arrays), signal dispatch and bounded cascades, `gv.*` API, error isolation + hot-reload
  recovery, syntax errors on reload, missing scripts, top-level code without world access, frozen
  globals, bad vars, mods (load, tick, signals, package visibility, unload/load, a broken mod
  reported once), init hooks re-run after a fix, `script.list/stats/errors`, method flags
  (no `script.*` method is scriptable), address masking.
- `tests/sandbox.rs`: removed globals, escape attempts, eval isolation, infinite loops (plain,
  inside `pcall`, inside a `table.sort` comparator) killed in bounded time, deterministic kill
  point, budget as a setting, memory bombs and watchdog timeouts as faults (also between ticks),
  bounded JSON conversion, signal fan-out cap, clipped text, host methods refused in hooks,
  validated `script.Settings`, deeply nested vars refused, `script.eval` result and error shapes.
- `tests/relay.rs`: the relay: receivers hear after the target in entity order (listed out of
  order, twice, with the target, a dead entity and one without a script), with `member` for
  object, number and nil data, at `on_signal` too; in the same round (one round a tick, inside
  a tick and between ticks); a runaway receiver is killed by the target's budget, disabled and
  recorded while the rest hear; a relay that names nobody, one taken away and none give the
  same state hash; a restore keeps the relay and the same steps follow.
- `tests/determinism.rs`: snapshot/restore mid-run (same app and fresh app, with scripts and
  mods, a mod loaded after the snapshot), hooks that try to keep state in top-level locals,
  JSON round trip, seeds, **golden hash** (wanderers + spinners + echo ping-pong + mod, 300
  ticks; same value natively and in wasm), `math.*` bit-equal to `libm`, rng, float parity
  self-check (strict under wasm or when built with `LUAU_CXXFLAGS=-ffp-contract=off`).
- `tests/reload_from_disk.rs`: `script.reload` with real files and hot reload off (edit, break,
  fix; a file created after first use; load errors naming their entities).
- `tests/perf.rs`: the numbers above (loose regression guard).

Example scripts used by the tests: `packages/core/scripts/{spinner,echo,wanderer,main}.lua`.

`packages/core/scripts/motor_reverser.lua` drives the start scene's machine (physics.md
"Showcase"). It sits on a `physics.Joint` entity and works only through the API:

- every `period` ticks it calls `gv.call("physics.joint_motor", {joint = self.entity,
  target_vel = dir * speed})`;
- it sends the `hum` and `reverse` signals that the entity's `audio.Emitter` plays;
- its state (`dir`, `ticks`, `reversals`) is kept in `vars`, so snapshots continue exactly.

`apps/gravivarg/tests/showcase.rs` checks the reversal count and direction through `entity.get`.

## Known limits

- `script.reload` first re-reads script files that changed on disk since they were loaded
  (`Assets::refresh_if_changed`, sync backends: native and wasm/node) and loads again files that
  had failed to load, then recompiles. This works with file watching off (release native, every
  wasm/node engine). Debug native also hot-reloads on its own (gv_assets sweep, every 0.5 s); in
  the browser, files are only re-read by `assets.reload` (the reply says `files_reread: false`). Replacing an asset (`Assets::insert_bytes`) bumps the generation, which
  hot-reloads automatically.
- Script environments do not have Luau's `safeenv` flag, so FASTCALL builtins (math, string) go
  through normal calls inside scripts: correct, somewhat slower.
- Coroutines inside scripts work, but a hook must not yield to the engine.
- Hook timings in `script.stats` are wall-clock (diagnostics only, never fed to the simulation).
- `self` is rebuilt for every hook call; anything other than `vars` stored on it is dropped.
