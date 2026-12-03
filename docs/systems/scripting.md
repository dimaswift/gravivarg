# Scripting (gv_script)

Luau (mlua `=0.12.3`, features `luau` + `serde`) for game logic and mods. One VM per `App`,
sandboxed, budgeted, deterministic across native and wasm. Scripts reach the engine through the
same API agents use (`gv.call`) plus fast-path accessors. ADR: docs/adr/0008-luau-sandbox.md.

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
| `script.Script` | component | `{src, vars, enabled, started, error}`. `src` = asset path (`"core:/scripts/spinner.lua"`). `vars` = JSON object, Lua `self.vars`, written back after every successful hook. `enabled` = false after an error/kill (the engine sets it, `script.reload` clears it). `started` = `on_spawn` ran (set false to run it again). `error` = why it was disabled (heap addresses masked). |
| `script.Settings` | resource | `hook_budget` (interrupts per hook call, default 1 000 000) and `max_signal_rounds` (signal cascade depth per tick, default 8). Serialized because both change results. |
| `script.Mods` | resource | Mod main scripts in tick order: `{package, src, vars, enabled, loaded, error}`. |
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
| mod `on_signal(self, entity, name, data)` | every signal delivered to scripts, after the target's handler | same |

Order: mods in `script.Mods` order, then entities in `script.Script` store order (deterministic).
An entity spawned during the tick starts next tick. Hook failures disable only that entity's
script (`enabled = false`, `error`), record a `script.errors` entry and log it (target `script`);
the vars of the failing call are not written back. The engine keeps running.

Top-level chunk code runs once per compile (first use, hot reload, after a restore into a fresh
VM). It is **read-only**: `gv.set/spawn/signal/...`, `math.random` and mutating `gv.call`s error
there; the other `gv.call`s run as read-only calls (`App::call_read_only`: e.g. physics queries
there do not apply pending edits, so they see the last synced physics state). Globals defined by
the chunk are frozen afterwards (writes error with "attempt to modify a readonly table");
per-entity state belongs in `self.vars`.

Mods (`ScriptPlugin::default().with_mod("core", "core:/scripts/main.lua")` or
`script.load_mod`) run in their **package environment**: their globals are visible (read-only) to
every entity script of the same package, not to other packages.

## The `gv` table

Entities are strings `"3v0"` (`self` works wherever an entity is expected).

| Function | Notes |
| --- | --- |
| `gv.call(method, params)` | Any **scriptable** API method (not `control_only`, not deferred, not `rpc.batch`). Errors raise `"gv.call('m'): [code] message (hint: ...) (did you mean: ...)"`. |
| `gv.try_call(method, params)` | Returns `result, nil` or `nil, {code, message, data}`. |
| `gv.get(e, comp)` | Component as a table, `nil` if missing/dead; unknown component names raise with suggestions. |
| `gv.set(e, comp, value)` / `gv.patch(e, comp, "/json/pointer", value)` | By NAME through reflection. |
| `gv.has(e, comp)`, `gv.exists(e)` | |
| `gv.spawn(spec)` / `gv.despawn(e)` | `spec` = `entity.spawn` params; returns the entity string. |
| `gv.query(comp)` / `gv.query{with = {...}, without = {...}}`, `gv.find(name)` | Lists of entity strings. |
| `gv.signal(e, name, data)` | Queues a `core.Signal`; delivered this tick at PostTick 900. |
| `gv.log(level, msg)`, `print(...)` | Engine log, target `script`, prefixed with `[src entity]`. |
| `gv.tick()`, `gv.dt()` | Current tick, fixed step. |
| `gv.rng():float()`, `:range(lo, hi)`, `:int(lo, hi)` | Draw from `core.Rng`. |
| `gv.null` | JSON null inside tables (plain `nil` drops the key). |

Lua ↔ JSON: arrays get a marker metatable so `[]` stays an array; `{}` built in Lua is an object;
keys `1..n` (gaps up to half) make arrays, string keys make objects, mixing both is an error;
integral numbers are stored as integers; NaN/inf become null; functions/userdata cannot be stored.

## API

| Method | Flags | Summary |
| --- | --- | --- |
| `script.eval {code, entity?, budget?}` | mutates, control_only | Run Luau now: an expression or statements. With `entity`, `self = {entity, src, vars}` and the script's globals are visible; `self.vars` is written back. Returns `{result, output (print lines), tick, wrote_vars, signals_delivered}`. Errors: code 1004 `SCRIPT_ERROR` with `data {kind, message, traceback, output, hint}`; kinds `syntax`, `runtime`, `budget`, `memory`. |
| `script.signal {entity, name, data}` | mutates, control_only | Queue a signal and deliver it (and the cascade it causes) immediately. |
| `script.reload {src?}` | mutates, control_only | Re-read changed script files, recompile from the current asset bytes; re-enables scripts the engine disabled. Returns `{reloaded, errors}`. |
| `script.list {src?, limit, offset}` | read | Scripted entities (paged), compiled scripts with their hooks/status/generation, mods. |
| `script.errors {after?, limit, src?, entity?, clear}` | read | Recent errors with `seq` cursor, `kind`, `src`, `entity`/`package`, `hook`, `message` (`<src>:<line>: ...`), trimmed `traceback`, `hint`. |
| `script.stats {reset}` | read | Per-(src, hook) calls/total/avg/max time, Lua memory and limit, kills, dropped signals, `float_parity` self-check. |
| `script.load_mod {package, src}` | mutates, control_only | Compile a mod main script now (errors returned immediately); `on_load` runs next tick. A source still loading (asynchronous IO) is not an error: the mod is registered (`script.Mods`, `loaded: false`), the reply says `pending: true` with no hooks, the loading gate holds ticks until the source arrives, and it compiles and runs `on_load` at the first tick after that (tick 0 at boot). |
| `script.unload_mod {package}` | mutates, control_only | Drop a mod (its package env goes; package scripts recompile without its globals). |

Script errors and kills are also logged (`log.tail {target: "script"}`).

## Systems

| Stage | Order | System |
| --- | --- | --- |
| – | – | the `"script"` prefetcher (`App::add_prefetch`, not a system): requests every entity script and mod source (Priority::Critical) before every gate check: engine frames (after scene loads were applied), `engine.wait_ready`, before `sim.step`/`sim.step_until`, after every tick of a batch and after restores. A script spawned by a tick is therefore requested right after that tick, and the batch ends there if it is not loaded yet; package scripts are preloaded at mount, so that only happens for files created later. |
| Tick | 100 | `script.tick`: hot-reload check, mods (`on_load`, `on_tick`), entities (`on_spawn`, `on_tick`) |
| PostTick | 900 | `script.signals`: deliver this tick's `core.Signal`s (and those sent by handlers, up to `max_signal_rounds` rounds; the rest are dropped with a warning and counted in `script.stats`) |
| PostRestore | 0 | `script.ensure_resources`: default `script.Settings`/`script.Mods` if a snapshot lacks them |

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

## Budgets and memory

- Every Lua entry (hook, chunk load, eval) runs in one reusable coroutine under an **interrupt
  budget**. Luau calls the interrupt at loop back-edges and calls; the count is work, not time, so
  the kill point is deterministic. Past the budget the interrupt yields the coroutine (`pcall`
  cannot catch a yield) or, inside a non-yieldable C call such as a `table.sort` comparator,
  raises at every safepoint until the script unwinds. The host reports `kind: "budget"` with the
  location (`killed: budget of 1000000 interrupts exceeded at test:/loop.lua:1 function on_tick`),
  disables the entity's script and continues.
- Default `hook_budget` 1 000 000 (`ScriptPlugin.hook_budget`, then `script.Settings`), eval budget
  20 000 000 (`ScriptPlugin.eval_budget` or the `budget` param).
- Memory limit (`ScriptPlugin.memory_limit`, default 64 MiB) is armed only while Lua runs (with a
  limit, mlua wraps every C API call in a protected call). A hook that hits it fails with
  `kind: "memory"`; the host then runs a full GC (Luau has no emergency GC) so the next script does
  not inherit a full heap.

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
- Memory-limit kills depend on allocation sizes and are not identical across platforms; budget
  kills are.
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
10 ns per loop iteration/call.

## Tests

`cargo test -p gv_script` and `cargo wtest -p gv_script` (node): the same tests, including the
golden hash.

- `tests/hooks.rs`: hooks and vars persistence, module-table hooks, JSON shapes, signal dispatch
  and bounded cascades, `gv.*` API, error isolation + hot-reload recovery, syntax errors on reload,
  missing scripts, read-only top-level code, frozen globals, bad vars, mods (load, tick, signals,
  package visibility, unload/load), `script.list/stats/errors`, method flags/examples, address
  masking.
- `tests/sandbox.rs`: removed globals, escape attempts, eval isolation, infinite loops (plain,
  inside `pcall`, inside a `table.sort` comparator) killed in bounded time, deterministic kill
  point, budget as a setting, memory bombs, `script.eval` result and error shapes.
- `tests/determinism.rs`: snapshot/restore mid-run (same app and fresh app), JSON round trip,
  seeds, **golden hash** (wanderers + spinners + echo ping-pong + mod, 300 ticks; same value
  natively and in wasm), `math.*` bit-equal to `libm`, rng, float parity self-check (strict under
  wasm or when built with `LUAU_CXXFLAGS=-ffp-contract=off`).
- `tests/perf.rs`: the numbers above (loose regression guard).

Example scripts used by the tests: `packages/core/scripts/{spinner,echo,wanderer,main}.lua`.

`packages/core/scripts/motor_reverser.lua` drives the start scene's machine (physics.md
"Showcase"). It sits on a `physics.Joint` entity and works only through the API:

- every `period` ticks it calls `gv.call("physics.joint_motor", {joint = self.entity,
  target_vel = dir * speed})`;
- it sends the `hum` and `reverse` signals that the entity's `audio.Emitter` plays;
- its state (`dir`, `ticks`, `reversals`) is kept in `vars`, so snapshots continue exactly.

`apps/gravivarg/tests/showcase.rs` checks the reversal count and direction through `entity.get`.

## Limits and known gaps

- `script.reload` first re-reads script files that changed on disk since they were loaded
  (`Assets::refresh_if_changed`, sync backends: native and wasm/node), then recompiles. This
  works with file watching off (release native, every wasm/node engine). Debug native also
  hot-reloads on its own (gv_assets sweep, every 0.5 s); in the browser, files are only re-read
  by `assets.reload`. Replacing an asset (`Assets::insert_bytes`) bumps the generation, which
  hot-reloads automatically.
- Script environments do not have Luau's `safeenv` flag, so FASTCALL builtins (math, string) go
  through normal calls inside scripts: correct, somewhat slower.
- Coroutines inside scripts work, but a hook must not yield to the engine.
- Hook timings in `script.stats` are wall-clock (diagnostics only, never fed to the simulation).
- `self` is rebuilt for every hook call; anything other than `vars` stored on it is dropped.
