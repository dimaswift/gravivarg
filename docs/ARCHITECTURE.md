# gravivarg engine architecture

An **agent-first** 2.5D game engine for a mechanical game: 3D-rendered CAD parts, 2D rigid-body
physics (rapier2d), Luau scripting, procedural materials. Native macOS (Metal) is the fast dev
loop; the browser (wasm + WebGL2) is a first-class target that runs the *same* simulation bit
for bit.

Design priorities, in order:
1. **Agents can drive, inspect and verify everything** through one typed command surface, with
   actionable errors, deterministic replays and screenshots.
2. **Determinism**: same inputs ⇒ same state hash on every platform; snapshots restore exactly.
3. **Fast iteration**: small crates, sub-second incremental builds of leaf crates, headless modes.
4. **Mods day one**: everything (assets, scripts, scenes, components) addressed by stable names
   through a package override stack; unknown mod data survives save/load.
5. **Performance & scalability**: dense sparse-set storage, instanced rendering, streaming IO,
   budgets for scripts and IO, no work in the audio thread beyond mixing.

---

## 1. Repository map

```
Cargo.toml              workspace (pins, profiles)       rust-toolchain.toml  1.97.1 + wasm target
crates/gv_core          ECS, registry, snapshots, App/plugins/stages, the API registry, log, perf
crates/gv_assets        packages/mods, VFS, async IO + streaming, asset cache, cooked formats, scenes
crates/gv_persist       save games + settings, storage backends (native dir / IDBFS)
crates/gv_physics       rapier2d plugin
crates/gv_script        Luau plugin
crates/gv_audio         mixer, decoders, procedural sounds (device lives in gv_platform)
crates/gv_render        render model: components, camera, materials, extraction (no GPU)
crates/gv_gfx           sokol_gfx renderer, shaders, offscreen + readback, headless Metal
crates/gv_platform      sokol_app window/loop, input events, audio device, web JS glue
crates/gv_control       engine side of the agent link (WebSocket dial-out, JSON-RPC pump)
crates/gv_engine        composition root: plugins, run modes, frame loop, loading gate, input
apps/gravivarg          the game binary (native + web)
apps/gv-mcp             MCP server for agents (stdio) + engine launcher/bridge
tools/xtask             `cargo xtask …`: bootstrap, check, test, web, cook, golden, ci
tools/bin               pinned binaries (sokol-shdc), gitignored, fetched by `cargo xtask bootstrap`
packages/core           the base game package (assets, scripts, scenes); mods are siblings
third_party/sokol-rust  vendored sokol bindings (see VENDORED.md for rev + patches)
docs/                   this file, systems/*.md (one per subsystem), adr/*.md (decisions)
web/                    HTML shell for the wasm build
```

## 2. Toolchain and everyday commands

- Rust 1.97.1 (pinned), targets `aarch64-apple-darwin`, `wasm32-unknown-emscripten`.
- Emscripten 4.0.x (`emcc` on PATH), node ≥ 20 (wasm tests run under node).
- `tools/bin/sokol-shdc` pinned to sokol-tools-bin `4f5b279…` (sha256 `54b98765…`); older shdc
  builds generate code for an incompatible sokol API.

```
cargo test -p gv_core                 # native unit/contract tests (seconds)
cargo wtest -p gv_core                # same tests compiled to wasm, run under node
cargo xtask check                     # fmt + clippy + native tests + wasm tests (the CI gate)
cargo run -p gravivarg                # windowed native
cargo run -p gravivarg -- --mode=nogpu --ticks=600 --print-hash   # pure simulation
cargo xtask web                       # build dist/web, serve, open
cargo xtask cook                      # SolidCraft designs → cooked meshes/colliders/parts
```
Profiles: `dev` (deps at opt 3, line tables only), `web-dev` (smaller wasm), `dist` (LTO),
`web-size`. Don't mix `cargo check` and `cargo build` in a tight loop (they invalidate each
other's artifacts); prefer `cargo build`/`test`.

## 3. Layering

```
                apps/gravivarg            apps/gv-mcp (no engine deps; talks JSON-RPC)
                     │
                 gv_engine ─────────────────────────────┐
   ┌───────┬────────┼────────┬─────────┬────────┐       │
gv_physics gv_script gv_audio gv_persist gv_render   gv_gfx ── sokol    gv_platform ── sokol
   │         │        │         │          │          │                   gv_control
   └─────────┴────────┴──── gv_assets ─────┴──────────┘
                              │
                           gv_core   (no platform/GPU/physics/scripting deps)
```
Rules: a crate never depends on a sibling at its own level (physics does not know scripting;
they talk through `core::Signal`s, components by NAME, and the API). Only gv_gfx and
gv_platform touch sokol. Only gv_engine knows every plugin. gv-mcp knows nothing but JSON.

## 4. Core model (gv_core)

**World** — entities (generational `Entity`, `"12v3"` in JSON) + components in sparse sets
(dense, insertion-ordered ⇒ deterministic iteration) + serialized **resources** + non-serialized
**runtime** resources (VMs, caches, GPU handles, IO queues). Everything serialized is keyed by a
stable NAME (`"core.Transform2D"`, `"physics.RigidBody"`, `"mymod.Fuel"`), never by Rust type.

**App** — World + ordered systems + the API registry + `SimControl` + perf.
Stages per fixed tick: `PreTick → Tick → PostTick`; per frame: `Frame` (must not mutate sim
state); `Startup` once; `PostRestore` after a snapshot restore (rebuild runtime caches).
Within a stage systems run by `(order, registration)`. Conventional `Tick` orders: input 0,
scripts 100, game logic 200, physics sync 490 / step 500 / write-back 510, post-physics 600.
A panicking system pauses the sim and records `last_panic` (agents see it in `sim.status`).

**Plugins** register components, resources, systems, events and API methods in `build`.
Engine subsystems and the game itself are plugins.

**Events** are tick-local: produced and consumed within one tick, cleared at the end of
`PostTick`, so snapshots never contain in-flight events. `core::Signal {entity, name, data}` is
the generic entity-targeted event (physics contacts → scripts, script ↔ script, sounds).

**The API** is the single command surface: agents (MCP), Lua (`gv.call`), Rust tests
(`app.call`) and the CLI call the same named methods. Params are serde structs deriving
`JsonSchema` with `deny_unknown_fields`; `rpc.discover` is generated from the code.
- Names: `<group>.<verb>` (engine, app, sim, world, entity, snapshot, log, perf, physics,
  script, assets, scene, save, render, audio, input).
- Flags: `mutates`, `control_only` (not from Lua, e.g. `sim.step`), `deferred` (reply arrives
  frames later, e.g. `render.screenshot`).
- Errors are structured (`code`, `message`, `data.hint`, `data.similar`, `data.params_schema`):
  an agent can always tell what to do next. Unknown names get "did you mean".
- `rpc.batch {calls, stop_on_error, atomic}` — `atomic` snapshots first and restores on failure.
- Discovery is summary-first (one line per method); `rpc.discover {group}` / `{method}` gives
  full schemas; `world.schemas` gives component schemas.

Built-in groups (gv_core): `engine.info`, `app.systems`, `sim.status|pause|resume|step|
step_until|set|seed`, `world.stats|schemas|resource|set_resource|query`, `entity.spawn|despawn|
get|set|patch|remove|find`, `snapshot.hash|save|load|list|delete|diff|export|import`,
`log.tail|mark`, `perf.stats|reset`.

## 5. Coordinates and units

Engine space = glTF space: **X right, Y up, Z toward the camera, metres, radians CCW**.
The physics plane is XY; depth (Z) is a render/layering concern (`render.Visual.z`, collider
z-slabs/layers). SolidCraft designs are authored in mm with Z up; the cooker converts (the
CAD *front view* is the game view). CAD angle limits flip sign: `[lo, hi] → [-hi, -lo]`.

## 6. Physics (gv_physics)

rapier2d `=0.36.1` with `enhanced-determinism` (mandatory: native and wasm produce
bit-identical state). The rapier world is the opaque resource `physics.World` (serialized with
snapshots, ~60 KB for 60 bodies). ECS components describe bodies/colliders/joints; sync systems
create/update rapier objects, the step runs at fixed `core.Time.dt`, and write-back updates
`core.Transform2D`. Writing a Transform2D from outside teleports the body. Colliders for CAD
parts come from cooked `Collider2D` (exact convex decomposition of the silhouette, holes kept).
Contacts become `Signal`s. See docs/systems/physics.md.

## 7. Scripting (gv_script)

One Luau VM (mlua `=0.12.3`), sandboxed, per-mod environments, instruction budgets (runaway
scripts are killed and reported), memory limit. Scripts call the same API as agents
(`gv.call`), plus fast-path accessors. Per-entity script state lives in the `script.Script`
component's `vars` (serialized), never in upvalues, so snapshots stay exact. Hot reload keeps
`vars`. See docs/systems/scripting.md.

## 8. Snapshots and persistence

- `App::snapshot()` → postcard bytes of the whole sim state (tick, allocator incl. free list,
  every column by NAME, every resource). `restore` + same inputs ⇒ identical continuation;
  re-snapshot ⇒ identical bytes. Tested natively and under wasm with a golden hash.
- Columns of unregistered components (a mod that is not loaded) are kept as **orphans** and
  written back verbatim; registering the component later adopts them.
- JSON export/import of the same image for agents (`snapshot.export`), structural diffs
  (`snapshot.diff`), in-memory slots for experiments (`snapshot.save/load`).
- Save games (gv_persist): header (engine + package versions, tick, hash, thumbnail, label) +
  snapshot; storage = app data dir natively, IDBFS in the browser (flushed with `syncfs`).
  Physics blobs are tied to the rapier version: bumping rapier is a save-format change.

## 9. Rendering (gv_render + gv_gfx)

- gv_render (no GPU): `render.Visual` (mesh asset, material key, z, scale, tint), `render.Camera`,
  `render.Light`; the Frame-stage extraction builds a `RenderFrame` (camera, sorted instances
  interpolated with `app.alpha()`, lights, debug primitives). Testable without a GPU.
- gv_gfx (sokol_gfx; Metal native, WebGL2 web): mesh cache keyed by `(AssetId, generation)`,
  instanced draws via per-instance vertex buffers (WebGL2 has no base_instance/storage buffers),
  **procedural materials** (`"pm/<id>?k=v"`: brushed/cast/painted metal, rubber… computed
  triplanar in object space — meshes need no UVs), shadow map, debug overlay.
- Offscreen + readback for screenshots and golden images: Metal blit to a shared buffer after
  commit (~1 ms at 720p); WebGL2 read FBO + `glReadPixels`. Headless mode runs sokol_gfx on a
  bare Metal device without a window. `render.screenshot` returns a PNG to agents.

## 10. Audio (gv_audio + gv_platform)

Mixer on the audio thread behind an SPSC command ring (no locks/allocations in the callback);
sokol_audio stream callback on CoreAudio natively and ScriptProcessor on web. Decoders: WAV,
OGG Vorbis, QOA. Procedural mechanical sounds. Audio reacts to Signals but never feeds back into
simulation. Offline rendering for tests.

## 11. Platform, run modes and the frame loop (gv_platform + gv_engine)

Modes: `windowed` (sokol_app; native + web), `headless` (offscreen Metal; screenshots work),
`nogpu` (pure simulation; fastest, used by tests/CI/agents for logic work).

```
frame:  control.pump (agent requests run here, between ticks)
        loading gate (no ticks while Priority::Critical assets are pending)
        app.update(real_dt)  → 0..N fixed ticks (PreTick, Tick, PostTick) → Frame stage
        gfx.render (windowed/headless) → audio params
```
Input is deterministic: platform events go into a pending buffer; at the start of each tick the
engine copies them into the serialized `input.*` resource, so recorded inputs replay exactly.
Agents inject input through `input.*` methods.

## 12. Control plane and MCP (gv_control + apps/gv-mcp)

```
agent ⇄ (MCP stdio) ⇄ gv-mcp ⇄ (WebSocket, JSON-RPC 2.0) ⇄ gv_control::Hub ⇄ App API
```
The engine **dials out** to the bridge (`ws://127.0.0.1:<port>/engine[/<launch-id>]` plus a
token), so the identical mechanism works natively, under node and from a browser tab. gv-mcp
launches the engine (`engine_launch` modes `nogpu`, `headless`, `windowed`, `node` =
the wasm build under node, `web` = the wasm build in headless Chrome) or attaches to a running
one, and exposes tools: `engine_launch|attach|list|stop`, `discover`, `call` (any method),
`batch`, `step`, `screenshot` (MCP image content), `logs`. Requests run on the main thread
between frames; deferred methods (screenshots) reply after the next render. New log records are
pushed as notifications. Security: loopback only, random token (redacted from tool output),
Origin check. See docs/systems/control.md and docs/systems/mcp.md.

Measured MCP round trips (agent → gv-mcp → engine → agent), from `cargo xtask test mcp`
(`tools/agent/engine_e2e.py` prints them): debug engine + debug gv-mcp, M1 Max, 3 runs on a
busy machine (load ≈ 20 on 10 cores), so treat them as upper-ish bounds:

| Call | p50 | p95 |
|---|---|---|
| trivial (`call sim.status`), native nogpu | 0.45–0.50 ms | 1.3–2.0 ms |
| `step` 60 ticks, native nogpu (engine wall p50 1.8–2.1 ms) | 2.8–3.2 ms | 6.3–6.4 ms |
| `screenshot` 320×180, headless | 12–16 ms | 17–24 ms |
| `screenshot` 1280×720, headless (≈1 MB PNG; gv-mcp downscales >1024 px inline) | 290–370 ms | 320–390 ms |
| trivial call, wasm under node (paced by its ~16 ms main loop) | 16–17 ms | 20–24 ms |
| `engine_launch` with a prebuilt binary: nogpu / headless / node | 0.03–0.1 / 0.1 / 0.3–0.4 s | |

A release gv-mcp made no difference beyond noise (the engine and the machine dominate), except
the 1280×720 downscale (best p50 190 ms). `engine_launch` without `bin` goes through `cargo run`
(≈1.7 s when nothing needs rebuilding).

## 13. Assets, packages and mods (gv_assets)

- A **package** is a folder (or `.gvpk` archive) with `package.toml` (id, version, engine
  requirement, dependencies, load order, overrides, scripts, scenes). The base game is
  `packages/core`; mods are sibling packages. Asset paths are `"<pkg>:/<path>"`; later packages
  can override earlier paths; `"/<path>"` resolves through the override stack.
- Async IO everywhere (native thread pool; emscripten `fetch` with Range requests), priorities,
  streaming budgets, hot reload (native), `generation` counters for consumers.
- **Loading gate**: simulation-critical assets (`Priority::Critical`: colliders, scripts,
  scenes) must be ready before the tick that uses them; the engine doesn't tick while they load,
  so IO timing can never change simulation results.
- Scenes (`*.scene.json`): entities as `{name, components: {NAME: value}}`, with `"@name"`
  references to other entities; `scene.load/save/spawn` — agents author levels as data.
- **SolidCraft pipeline** (`cargo xtask cook`): `solidcraft-cli run cook.json --in X.sc
  --param … --out X.glb --results --json-out X.json` (0.5–1.5 s per part), then the cooker:
  mm→m, Z-up→Y-up, normals, meshopt LODs, quantization, material names; silhouette → exact
  `Collider2D` (polygon boolean + convex decomposition, holes preserved); mass/inertia/anchors
  from CAD measurements → `<name>.part.json` (`PartDef`). Cooked output is deterministic and
  cached by input hash.

## 14. Determinism rules (enforced by tests)

1. Simulation never iterates `HashMap`/`HashSet`; use `BTreeMap`/`Vec`/sparse sets.
2. No wall clock, frame time, threads or platform libm in simulation; fixed `dt` only.
3. Randomness only from the serialized `core.Rng`.
4. All simulation state lives in components/resources (not Lua upvalues, not Rust statics).
5. IO completion order never affects simulation (loading gate).
6. Events are tick-local.

Every subsystem has a **golden state hash** test that must produce the same value natively and
under wasm/node; changing it on purpose is called out in the commit message.

## 15. Testing strategy (what an agent runs)

| Layer | Command | What it proves |
|---|---|---|
| unit/contract | `cargo test -p <crate>` | API behaviour, error shapes, invariants |
| wasm parity | `cargo wtest -p <crate>` | same results (golden hashes) in wasm |
| golden images | `cargo test -p gv_gfx` (macOS) | renderer output vs `tests/golden/*.png` (tolerance) |
| engine e2e | `cargo xtask test e2e` | nogpu/headless runs via the API, replay hashes |
| web smoke | `cargo xtask web --smoke` | wasm build boots in headless Chrome, renders, hash matches |
| agent e2e | `cargo xtask test mcp` | gv-mcp launches the engine; scripted MCP session passes |

## 16. Web specifics

Single-threaded wasm (threads need nightly build-std + COOP/COEP; not worth it yet). Link args:
`-sMIN_WEBGL_VERSION=2 -sMAX_WEBGL_VERSION=2 -sALLOW_MEMORY_GROWTH=1 -sSTACK_SIZE=1MB`,
`-sDEFAULT_LIBRARY_FUNCS_TO_INCLUDE=$withStackSave,$stringToUTF8OnStack,$findCanvasEventTarget`,
C/C++ deps built with `-fwasm-exceptions`. Never call `exit()` inside a JS-invoked callback.
URL `?key=value` params become `--key=value` args. Audio starts on first user gesture.

## 17. Conventions

- Component/resource NAMEs: `<plugin>.<PascalCase>`; API methods `<group>.<snake_verb>`;
  log targets = plugin name (`physics`, `script`, `assets`, …, `agent` for `log.mark`).
- Every public API method has a one-line summary, typed params with doc comments (they become
  the schema descriptions) and, where useful, an `example`.
- Errors say what was expected and what to do next. Never panic on user/agent input.
- Each subsystem documents itself in `docs/systems/<name>.md`: purpose, components, API,
  systems/orders, determinism notes, tests, known limits.
