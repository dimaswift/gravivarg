# Engine (gv_engine, apps/gravivarg, web/)

## Purpose

gv_engine is the composition root. It:

- builds the `App` with every engine plugin;
- parses the run configuration from command-line args, URL params and environment;
- drives the App in one of three **run modes** through a single frame loop;
- owns **deterministic input**: `input.State`, record and replay, and agent input injection;
- provides the `engine.*` API.

`apps/gravivarg` is the game binary. For now it runs a small deterministic sandbox. `web/` holds
the page shell and the headless-Chrome smoke test for the wasm build.

```rust
pub fn build_app(cfg: &EngineConfig) -> App;                 // Assets, Persist, Input, Physics, Script, Audio, Render, Engine; then seed
pub fn run(cfg: EngineConfig, game: impl FnOnce(&mut App)) -> i32;
pub struct Engine { app, cfg, hub, gfx, audio, .. }           // new(cfg, game), frame(dt) -> Step, run_to_exit(), finish(code)
EngineConfig::from_env() / from_args(&[String]) / from_args_and_env(args, &env) -> Result<_, ConfigError>
```

## Run modes and options

| Mode | Window/GPU | Default audio | `--ticks=N` |
|---|---|---|---|
| `windowed` (default) | sokol_app window or canvas, Metal / WebGL2 | device (falls back to virtual) | real time, exits at tick N |
| `headless` | offscreen GPU via `gv_gfx::headless`; without one, a warning and no GPU | virtual | **fast**: ticks back to back |
| `nogpu` | none | virtual | **fast** |

`gravivarg --help` prints every option. Each one is also accepted as a URL param on the web
(`?mode=nogpu&ticks=600&print-hash`), and some have an environment variable:

```
--mode=windowed|headless|nogpu   --ticks=N   --print-hash   --seed=N   --scene=PATH   --packages=DIR[,DIR…]
--control=URL  --control-token=TOKEN   --width=PX --height=PX   --screenshot=FILE.png   --exit-after=SECONDS
--timescale=X  --paused   --audio=device|virtual|off   --title=TEXT  --fullscreen  --msaa=1|2|4|8   --log=LEVEL|off
--hot-reload=on|off
env: GV_MODE, GV_SEED, GV_PACKAGES, GV_LOG, GV_HOT_RELOAD, GV_CONTROL_URL, GV_CONTROL_TOKEN (explicit args win)
```

- Options can be written `--k=v` or `--k v`, and flags also accept `=false`.
- An unknown option is an error with a "did you mean" suggestion and exits with code 2.
- `--paused --ticks=N` in a fast mode without `--control` would never finish, so it is refused
  with code 2.
- `--hot-reload` (gv_assets hot reload: package files are watched and edits reloaded between
  ticks). Default: on only for a person playing a native debug build, i.e. not fast
  (`--ticks`), not `--paused`, no `--control` and no `--exit-after`. An edit lands at whatever
  tick the file watcher happens to see it, so hashed, scripted and agent-driven runs keep it off
  unless asked; agents reload explicitly with `assets.reload` (applied between ticks, before the
  next step). `engine.mode` reports `hot_reload`.

**Exit codes** (`gv_engine::exit`):

| Code | Meaning |
|---|---|
| 0 | OK |
| 2 | configuration error |
| 3 | screenshot failed |
| 4 | loading failed: `--scene` without `scene.load`; the start scene failed (read or content error, also when its load was pending); another pending scene load failed in a run that ends by itself (`--ticks` fast, `--exit-after`) with no agent connected; or critical assets pending for more than 60 s in fast mode |
| 101 | panic: a run that ends by itself (`--ticks` fast or `--exit-after`) was paused by a panic: at once when no agent is connected to resume it, else when it reaches its end with the panic unresolved (`sim.resume` clears it) |
| other | the code passed to `engine.quit {code}` |

`--print-hash` prints exactly `{"tick":N,"hash":"<16 hex>"}` on stdout at exit.

## Frame loop

`Engine::frame(real_dt)` is shared by every mode:

```
control.pump        gv_control::Hub::pump; while paused it keeps serving queued requests for up to 4 ms
quit check          engine.quit / window close
startup             app.startup() (first frame only), then, once packages are mounted, content
                    boot: mod main scripts (script.load_mod), --scene / [scenes] start via
                    scene.load (skipped when a restore came first: the restored state stands)
scene errors        a pending scene load that failed (gv_assets SceneErrors): the start scene →
                    exit 4; another one → exit 4 in a run that ends by itself with no agent
prefetch            app.prefetch(): request the scripts and collider assets the current state
                    references (spawned by the control plane, restored, just loaded)
loading gate        app.loading_total() > 0 (every gate: "assets" mount/critical loads/scenes,
                    "boot" content not applied yet, game gates) → no ticks; Frame stage only;
                    accumulator reset; engine.wait_ready waiters answered or timed out; after
                    60 s: fast mode exits 4, real time warns once and keeps waiting
update              real time: app.update(real_dt) → 0..N fixed ticks + Frame (gate re-checked
                    before every tick)
                    fast: app.step_checked(≤64) (stops at the target, a panic, or a tick that
                    starts a critical load) + Frame
exit checks         quit, panic (runs that end by themselves), --ticks reached, --exit-after
render              windowed: gfx.render_to_swapchain; headless real time: render_offscreen
                    (both happen in the driver, after frame())
```

There are three drivers:

- **Windowed:** `gv_platform::run` with a `FrameHandler`. Native vsync and the browser's
  requestAnimationFrame pace the loop.
- **Windowless native:** paced at 60 Hz. While paused it sleeps only 2 ms; while the control
  link is busy it does not sleep. Fast mode runs `run_to_exit` with no pacing.
- **Windowless web:** a `main_loop` callback per animation frame. Fast mode spends up to 12 ms
  per browser frame.

At exit, `finish(code)` takes the `--screenshot` (PNG through `gv_gfx::render_offscreen`), prints
the hash, then shuts down the GPU and the audio device.

## Deterministic input (`input` module)

| Name | Kind | Content |
|---|---|---|
| `input.State` | **resource** (serialized, hashed) | `keys` (held, sorted), `pressed` / `released` this tick, `mouse {pos (world m), screen (0..1, top-left), buttons, pressed, released, wheel, inside}`, `text`, `touches [{id, pos, screen}]`, `hold` (key → release tick for timed presses), `viewport [w, h]` (pixels, as of this tick) |
| `InputQueue` | runtime | Pending events in arrival order. Mouse moves coalesce; at most 4096 events are kept. |
| `InputView` | runtime | `ViewMap` (screen ↔ world) plus the current viewport (window framebuffer, offscreen or `--width`/`--height` size; `Resized` events update it). The default map is `CameraView` (below); `input::set_view_map` installs another. |
| `Recorder` | runtime | Recordings by name, the active recording and the active replay. |

Platform `InputEvent`s (`queue_platform_event`) and `input.*` calls (`queue`) only append to
`InputQueue`. The **`input.apply`** system (**PreTick, order -1000**) runs before any other
system of the tick:

1. During a replay, it installs the recorded state for this tick and discards live events.
2. Otherwise it folds the queued events into `input.State` in order. A press and release before
   the same tick is a **tap**: the key appears in `pressed` and `released` but not in `keys`.
   Timed holds expire.
3. It copies the viewport into `input.State.viewport` and recomputes world positions from the
   screen positions through the view map, because the camera may have moved.
4. It appends the resulting state to the active recording, if it changed.

### Mouse → world (`CameraView`, `gv_engine::view`)

`mouse.pos` (and each touch `pos`) is the point of the **z = 0 plane** (the physics plane) under
the cursor, as the active camera shows it:

- **Camera:** the active `render.Camera` with the highest `priority` (ties: first in storage
  order), the rule gv_render uses. `follow` shifts `position` and `target` by the followed
  entity's `core.Transform2D` position; `zoom` divides the ortho `height` or moves a perspective
  eye toward the target; `fov_y` is clamped to 0.01..3 like the renderer.
- **Perspective:** the ray from the eye through the cursor, intersected with z = 0. A ray that
  never meets the plane in front of the eye (cursor above the horizon) is cut at `far` metres
  and dropped onto the plane. **Ortho:** the parallel projection line through the cursor.
- **Aspect** = `input.State.viewport` width / height.
- **No active camera:** a fixed orthographic view, 10 m tall, centred on the origin
  (`OrthoView`). The renderer's automatic framing (no camera) depends on which meshes have
  loaded, so input never uses it: scenes that use the mouse should have a camera.
- **Determinism:** the mapping is simulation code. Its inputs are simulation state only — the
  camera component and the followed entity's transform as the previous tick left them (never the
  interpolated pose the renderer draws), the screen position and the viewport, both in
  `input.State`. The math is plain `f32` in a fixed order (no glam/SIMD, no FMA) with
  `libm::tanf`, so native and wasm give bit-identical positions; recordings store the computed
  positions and replays install them verbatim.
- `input.set_mouse {world}` converts with the inverse mapping (`plane_to_screen`) at call time;
  a point behind a perspective camera or far outside the view (screen outside -1..2) is an
  error with a hint. `input.state` reports the camera entity used (`camera`, null without one).
- The math is checked against gv_render's own projection (`CameraFrame::project`, glam): the
  rendered point is under the cursor within 1e-4 of the screen.

Simulation code reads only `input.State`, with helpers `held(k)`, `just_pressed(k)` and
`axis(neg, pos)`.

Key names follow `gv_platform::Key`: `"a"`, `"space"`, `"left"`, `"left_shift"`. Aliases and
web codes such as `KeyA` are accepted. Mouse buttons are `"left" | "right" | "middle"`, and as
keys they are written `"mouse_left"` and so on.

## API

| Method | Flags | Params | Notes |
|---|---|---|---|
| `input.state` | | – | `{state, pending, camera, recording, replaying, saved}`; `camera` = the entity whose view maps the mouse (null: the 10 m ortho fallback) |
| `input.press` | mutates | `key`, `ticks?` (1..100000) | Applied at the next tick. With `ticks`, the key releases itself after exactly N ticks. |
| `input.release` | mutates | `key` or `all: true` | |
| `input.set_mouse` | mutates | at most one of `screen [0..1]` / `world [m]`, plus `buttons?` and `wheel?` | At least one field is required. `buttons` replaces the set of held buttons. `world` is converted through the active camera now; behind the camera / far off-screen is an error. |
| `input.record` | | `action: start\|stop`, `name?` (default `last`), `include?` | `stop` saves the recording under its name and returns `{saved: {name, start_tick, ticks, frames}, recording}`. `recording` is the full object if `include` is set, else null. Recordings are runtime data: they outlive `restore` but are not part of snapshots. |
| `input.replay` | mutates | `name` or `recording` (inline object), or `stop: true` | Starts at the next tick and returns `end_tick`. Live input is refused while a replay runs. |
| `engine.mode` | | – | `{mode, platform, gpu, fast, ticks_target, tick, paused, timescale, loading, loading_gates, hot_reload, window, audio, args}`; `loading` = total pending over all gates, `loading_gates` = `{gate: n}` for the gates that hold |
| `engine.wait_ready` | control-only, deferred | `timeout_s` (default 60, (0, 3600]) | Runs the prefetchers, then replies `{ready: true, tick, paused, entities, waited_ms}` once the content is booted and every loading gate is open (at once if nothing loads); after `timeout_s`, BAD_STATE with `data.loading`. gv-mcp's `engine_launch` calls it, so a launched engine is ready to step. Failed loads (a corrupt collider, a missing script) are not "loading": they show up as errors on what uses them. |
| `engine.quit` | control-only | `code` (default 0) | The process exits after this frame with `code`. |

Every params struct uses `deny_unknown_fields`. Every error carries a `hint`, and unknown keys
or buttons add `similar` suggestions. Recording is capped at 32 768 ticks, about 9 minutes.

## Stages / orders

| Stage | Order | System |
|---|---|---|
| PreTick | -1000 | `input.apply` |
| Frame | – | No system of its own. The engine calls `run_stage(Frame)` during loading and in fast batches. |

The sandbox adds these:

| Stage | Order | System |
|---|---|---|
| Startup | 0 | `sandbox.setup`: spinner, player with an `audio.Emitter`, ears with an `audio.Listener`, and the banner |
| Tick | 200 | `sandbox.player`: moves the player with the arrow keys or WASD; sends a `bump` signal on the tick the edge is reached and a `jump` signal on space |
| Tick | 210 | `sandbox.spin`: rotates the spinner, wrapping the angle without `fmod` |

The sandbox components are `sandbox.Spinner {speed}` and `sandbox.Player {speed, bounds}`.

## Determinism

- **Input:** platform timing never reaches the simulation. Events enter at tick boundaries
  through `input.apply`, `input.State` is a serialized resource, and replays install recorded
  states verbatim (world positions included).
  - `input_injection_record_and_replay` checks that an API-driven session gives the same hash
    when re-run from a snapshot, when replayed by name, and when replayed inline in a fresh
    engine. Golden `GOLDEN_INPUT_HASH = cd91afaf305b4331`.
  - `camera_follow_input_record_and_replay` does the same with the mouse mapped through a
    perspective camera that follows the entity the mouse drives (a feedback loop through the
    mapping), a touch, a timed key, a viewport change mid-session and `set_mouse {world}`; the
    named replay runs with a different viewport and still matches. Golden
    `GOLDEN_CAMERA_INPUT_HASH = 1f3cdaff8e3c12fa`.
- **Fast mode** ticks with the fixed `dt` only. The batch size and the control pump between
  batches do not change results.
  - Golden `GOLDEN_RUN_HASH = af461a43f38f3cc6` (nogpu, 300 ticks, seed 42).
  - All three golden hashes are identical natively and under wasm/node
    (`cargo wtest -p gv_engine`).
- **Real-time mode** turns `real_dt` into a whole number of fixed ticks through the accumulator.
  Wall time changes *when* ticks happen, never what a tick computes.
- **Loading gate:** no tick runs while any loading gate (`App::add_loading_gate`) reports
  pending work, so IO timing cannot change results. Gates: `"assets"` (gv_assets: mounting,
  Critical assets, pending scene loads), `"boot"` (gv_engine: package content not applied yet;
  only while an `Engine` drives the app), plus any a game registers.
  - Everything a tick may read is in memory before the first tick: gv_assets preloads every
    simulation file of the mounted packages (scripts, colliders, parts, scenes, prefabs) at
    mount, so whether this process used a file before never matters (assets.md "Loading gate").
  - Prefetchers (`App::add_prefetch`: "script", "physics") request what the state references.
    They run before the gate is read: in `Engine::frame`, in `engine.wait_ready`, before
    `sim.step` / `sim.step_until`, after every tick of a batch and after every restore. So
    `[entity.spawn, sim.step]` in one `rpc.batch`, or `[save.load, sim.step]`, wait for the
    new entity's script or collider like separate calls do.
  - The gate is re-checked after every tick, not once per call or frame: `sim.step {N}`,
    `sim.step_until`, the fast loop and `App::update` all end their batch at the tick that
    started a critical load (`sim.step` replies `ticks_run < N`, `"stopped": "loading"` and a
    hint: call `engine.wait_ready`, then step the rest). One `sim.step {N}`, N steps of 1, and
    real-time frames of any length therefore run the same ticks with the same content.
  - API ticks are refused with BAD_STATE (`data.loading`, hint `engine.wait_ready`) while a
    gate holds. `App::tick` itself is ungated (tests drive it directly); `App::step` only
    stops when a tick closes a gate that was open.
  - Failed loads are resolved, not pending: a corrupt or missing file is an error where it is
    used (collider status `error`, script error) and never holds the gate.
  - Restores (snapshot.load/import, save.load, an `rpc.batch` rollback) drop pending scene
    loads and run the prefetchers; a restore before content boot keeps the restored state (no
    start scene, no mod boot).
  - `tests/loading.rs` is the acceptance test: a package whose spawner script spawns, mid-run,
    an entity with a script nothing used before and a body with an asset collider gives the
    same hash after N ticks for `--ticks`, one `sim.step {N}`, N × `sim.step {1}`, real-time
    frames of 1/2/4/5 ticks, snapshots restored into fresh engines (before and after content
    boot), and asynchronous IO; plus the `[scripts] main` mod's `on_load` at tick 0 and a
    corrupt collider that opens the gate with collider status `error`. Natively and under node.
- **Sandbox:** `gravivarg --mode=nogpu --ticks=600 --print-hash` gives
  `{"tick":600,"hash":"a16903a7f99f28d2"}` natively, under node, and in Chrome (packages
  fetched over HTTP). 1200 ticks and the showcase's physical checks: physics.md "Showcase".

## Web shell (`web/`)

`web/index.html` is served next to `gravivarg.js`, `gravivarg.wasm` and `packages/` (all
assembled into `dist/web` by `cargo xtask web`, see tooling.md):

- a full-window canvas;
- a loading overlay with a download progress bar (the wasm is fetched through XHR in
  `instantiateWasm`), then "compiling…" and "running";
- an error overlay fed by `Module.gvError`, `onAbort`, window errors and non-zero `gvExit` codes;
- a "click or press a key to enable sound" hint.

URL params are parsed in Rust. `window.gravivarg = {status, ready, exitCode, errors, logs}` is
exposed for tests.

**Packages in the browser.** `build_app` installs `gv_assets::io::web_fetch_backend("")` in
browsers (before `AssetsPlugin`, so the first mount already uses it): package roots are URLs
relative to the page, mounted by fetching `<root>/index.json` (written by `cargo xtask web`),
then `package.toml`s, scenes and meshes over HTTP. The loading gate holds the first tick until
the mount and the start scene are done, so the browser runs the same ticks as native. Under
node the host working directory is mounted with NODEFS and the sync `std::fs` backend is used
instead (`node gravivarg.js --mode=nogpu --ticks=600 --print-hash` from the repo root).

`web/smoke.mjs` (Node ≥ 22, Chrome) is the web smoke test:

1. Serves an assembled build (`--dist`, default `dist/web`) over HTTP with `Range` support,
   and fails if a file under `packages/` was requested but missing.
2. Launches `--headless=new` Chrome and drives it over the DevTools protocol in real time
   (`--virtual-time-budget` races with async wasm compilation).
3. Waits for a console line matching `--expect` (default: the scene-loaded log line
   `scene <path>: spawned N entities`).
4. Saves a screenshot to `<out>/web.png` (default `target/web-smoke`) and the console to
   `console.txt`.
5. Fails if the page reported any error or uncaught exception, unless `--allow-errors` is given.

`--scene=FILE` serves a scene file from disk as `core:/scenes/smoke/<name>` (added to the
served `index.json` in memory; nothing is written) and loads it instead of the start scene.
`web/smoke/parts.scene.json` shows every cooked core part with a perspective camera: the check
that cooked meshes load over HTTP and render with WebGL2. `cargo xtask web` does not copy
`web/smoke.mjs` or `web/smoke/` into `dist`.

```
cargo xtask web                                                          # build + dist/web
node web/smoke.mjs                                                       # windowed: start scene loaded
node web/smoke.mjs --scene=web/smoke/parts.scene.json                    # cooked parts (screenshot)
node web/smoke.mjs --query='?mode=nogpu&ticks=600&print-hash' --expect='"hash":"a16903a7f99f28d2"'
node web/smoke.mjs --query='?exit-after=1' --expect='exit 0'             # clean shutdown, gvExit(0)
node web/smoke.mjs --query='?mdoe=nogpu' --expect='did you mean' --allow-errors   # config error overlay
```

The expected hash is whatever the native build prints for the same arguments
(`cargo run -p gravivarg -- --mode=nogpu --ticks=600 --print-hash`).

## Measured

All measurements are on an Apple Silicon Mac with debug builds.

| Run | Result |
|---|---|
| `gravivarg --mode=nogpu --ticks=600 --print-hash` | 0.02 s wall time warm (0.45 s for the first, cold run). Same hash under node. |
| `gravivarg --exit-after=2` (windowed, Metal) | 125–126 ticks (fixed 60 Hz) in 143–200 frames (the frame count follows the display refresh and vsync); CoreAudio at 48 kHz, 2 channels, 2048-frame buffers; exit 0 |
| Web, `node web/smoke.mjs` | Start scene loaded over HTTP 0.8–1.4 s after navigation (6 package requests); nogpu 600-tick hash matches native |
| Web, `--scene=web/smoke/parts.scene.json` | 7 cooked parts drawn with WebGL2 (13 package requests), same image as Metal |
| Build size | `gravivarg.wasm` 17.4 MB and `gravivarg.js` 293 KB (`web-dev`); packages 0.43 MB |

## Tests

```
cargo test  -p gv_engine     # 11 unit (config parsing/env/errors, input folding, camera projection) + 11 e2e (tests/e2e.rs) + 5 loading (tests/loading.rs)
cargo wtest -p gv_engine     # same under node; same golden hashes
```

The e2e tests cover:

- the nogpu golden run, where the seed must matter;
- record and replay (named, inline, and in a fresh engine) with its golden hash;
- the mouse world position through cameras (no camera, straight and tilted perspective with
  zoom, ortho with zoom, `follow`): the plane point projects back under the cursor through the
  renderer's camera; `set_mouse {world}` round trip; behind-camera error; camera priority;
- record and replay through a following perspective camera with its golden hash;
- a timed press held for exactly N ticks;
- structured input errors;
- `engine.quit` and `engine.mode`, including that `engine.quit` is control-only;
- a paused engine still serving `sim.step`;
- exit 101 after a panic in fast mode;
- exit 4 when `--scene` has no loader.

`tests/loading.rs` covers content loading (see Determinism): the driver-independence
acceptance test, a corrupt collider, exit 101 for a panic on the last tick and in a real-time
`--exit-after` run, exit 4 for a failed start scene and a failed pending scene with
asynchronous IO, the same state through asynchronous IO, and the `--hot-reload` defaults.

Manual checks:

- `cargo run -p gravivarg -- --exit-after=2`
- `--mode=nogpu --ticks=600 --print-hash` (twice, plus under node)
- `--screenshot` without a GPU exits 3
- `--scene` without a loader exits 4
- an unknown option exits 2
- `node web/smoke.mjs` (after `cargo xtask web`): windowed start scene, the parts fixture
  screenshot, nogpu hash equal to native, the config-error overlay, and `exit-after=1` ending
  with `gvExit(0)`; `cargo xtask web --smoke --smoke-args "mode=nogpu ticks=600 print-hash"
  --expect <hash>` as well

## Known limits

- **Loading gate:** package files are preloaded at mount (synchronously natively and under
  node, behind the gate in the browser). A file created after mounting is not preloaded: its
  first use inside a tick requests it and ends the batch there, the same tick for every driver;
  but a fresh process that mounts with the file already present has it from the start, so a
  restore across that boundary can differ. `assets.reload {}` remounts and preloads new files.
  `tests/loading.rs` simulates the browser with an asynchronous backend; the web smoke (nogpu
  hash in Chrome equal to native) and the MCP real-engine session cover the real fetches.
- **Gate timeout:** a load that never completes (a fetch that never answers) holds a real-time
  run forever; it warns once after 60 s. Fast runs exit 4.
- **Headless screenshots** need Metal (`gv_gfx::headless`); without it headless falls back to
  no GPU and `--screenshot` exits 3. Meshes load asynchronously and are not gated, so a fast
  run (`--ticks`) may screenshot before they are drawn; use `--exit-after` for pictures.
  Headless real-time mode calls `render_offscreen` every frame.
- **Web config errors:** they reach the page through `gvError`, but `gvExit` is not called,
  because the engine never started.
- **Input coverage:** clipboard paste, dropped files and gamepads are not part of `input.State`
  yet. Touch covers positions only; there are no gestures.
- **`input.set_mouse {world}`:** converts the position to a screen position with the camera at
  call time. At the next tick the world position is recomputed from that screen position with
  the camera as the previous tick left it. So if the camera moves between the call and the
  tick (a `follow` target moving), the cursor stays at the same screen spot, not the same world
  spot.
- **Mouse without a camera:** the 10 m orthographic fallback does not match the renderer's
  automatic framing; give scenes that use the mouse a `render.Camera`.
- **Mouse on the z = 0 plane only:** parts drawn at another depth (`render.Visual.z`) appear
  shifted under a perspective camera; use `render.pick` for exact hits on meshes.
- **Control link:** gv_control's `Hub` is pumped every frame and forwarded `--control` /
  `--control-token`, but the end-to-end agent session belongs to gv_control and gv-mcp.
