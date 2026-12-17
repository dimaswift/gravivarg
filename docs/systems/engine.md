# Engine (gv_engine, apps/gravivarg, web/)

## Purpose

gv_engine is the composition root. It:

- builds the `App` with every engine plugin;
- parses the run configuration from command-line args, URL params and environment;
- drives the App in one of three **run modes** through a single frame loop;
- owns **deterministic input**: `input.State`, record and replay, and agent input injection;
- provides the `engine.*` API.

`apps/gravivarg` is the game binary: the workshop ([workshop.md](workshop.md): depth layers,
ghost hands, building tools; it boots `core:/scenes/workshop.scene.json` unless `--scene=` is
given), bodies and materials ([body.md](body.md)), effects ([effect.md](effect.md): what is
heard when parts hit or break), plus the `sandbox` plugin of the showcase
scene. `web/` holds the page shell and the
headless-Chrome smoke test for the wasm build.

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
--mode=windowed|headless|nogpu   --ticks=N   --print-hash   --seed=N   --scene=PATH   --packages=DIR[,DIR…]   --mods=true|false
--bundle=FILE|URL[,…]
--control[=URL|auto]  --control-token=TOKEN  --control-name=NAME   --width=PX --height=PX   --screenshot=FILE.png
--exit-after=SECONDS  --timescale=X  --paused   --audio=device|virtual|off   --title=TEXT  --fullscreen  --msaa=1|2|4|8
--log=LEVEL|off  --hot-reload=on|off
env: GV_MODE, GV_SEED, GV_PACKAGES, GV_BUNDLES, GV_LOG, GV_HOT_RELOAD, GV_CONTROL_URL, GV_CONTROL_TOKEN, GV_CONTROL_NAME (explicit args win)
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
- A bare `--control` (no value, or followed by another option) means `--control=auto`
  (discover gv-mcp through `.gravivarg/bridge.json`). An explicit URL wins over `auto` whatever
  the order, so the web shell's resolved `--control=ws://…` beats the page's own `?control=auto`.
- `--mods=false` skips the packages' `[scripts] main` mod scripts at boot (default: run them).
- `--bundle=<file|url>` imports an asset bundle (`.gvpk`, docs/systems/bundles.md) once the
  packages are mounted, before the mods and the start scene: its mod loads with the others and
  `--scene=<id>:/scenes/x.scene.json` may start one of its scenes. Repeat it or separate values
  with commas; `GV_BUNDLES` is used when no `--bundle` is given. A URL is downloaded (the
  `"boot"` and `"assets"` gates hold ticks meanwhile, so the run starts at tick 0 with the same
  state however slow the network is); `#sha256=<hex>` pins the content. In the browser,
  `?bundle=<url>` (percent-encoded) does the same, and a value that is not a file is fetched
  relative to the page. A bundle that cannot be read, downloaded or verified ends the run with
  code 4.
- `--control-name` / `GV_CONTROL_NAME` is the name agents see (`engine_list`); default
  `gravivarg-native` / `gravivarg-web`.
- `--log` (or `GV_LOG`) sets the stderr echo level before anything else in `Engine::new`, so
  `--log=off` also silences the package mount and preload lines logged while the app is built.
  `log.tail` keeps every record either way.

**Exit codes** (`gv_engine::exit`):

| Code | Meaning |
|---|---|
| 0 | OK |
| 2 | configuration error |
| 3 | screenshot failed |
| 4 | loading failed: a package root that cannot be read (missing directory, wrong working directory, HTTP error; `--packages=` with no roots is fine); a `--bundle` that cannot be read, downloaded or verified; `--scene` without `scene.load`; the start scene failed (read or content error, also when its load was pending); another pending scene load failed in a run that ends by itself (`--ticks` fast, `--exit-after`) with no agent connected; or critical assets pending for more than 60 s in fast mode |
| 101 | panic: a run that ends by itself (`--ticks` fast or `--exit-after`) was paused by a panic: at once when no agent is connected to resume it, else when it reaches its end with the panic unresolved (`sim.resume` clears it) |
| other | the code passed to `engine.quit {code}` (0..=125; larger or negative codes are refused, since the OS keeps 8 bits and shells read 126+ as signals) |

`--print-hash` prints exactly `{"tick":N,"hash":"<16 hex>"}` on stdout at exit.

## Frame loop

`Engine::frame(real_dt)` is shared by every mode:

```
control.pump        gv_control::Hub::pump; while paused it keeps serving queued requests for up to 4 ms
agent programs      gv_script::agent_pump: the running agent program (agent.run, agent.md) gets
                    its time slice (0.1 s; 12 ms in a window, so it keeps drawing); while it runs
                    the simulation is held (no real-time ticks; only the program steps); then
                    ui_input::flush_held_releases gives the game the releases kept meanwhile
quit check          engine.quit / window close
startup             app.startup() (first frame only), then, once packages are mounted, content
                    boot: mod main scripts (script.load_mod), --scene / [scenes] start via
                    scene.load (skipped when a restore came first: the restored state stands;
                    waits while an agent program works: SimControl::content_may_apply)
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
                    (both happen in the driver, after frame()); paused headless renders on
                    demand only (see below)
```

Headless real time renders offscreen every frame while the simulation runs. While paused it
renders only when the tick changed (`sim.step`) or the control link handled requests since the
last render; otherwise it only completes queued screenshots, which always draw the current
state. An idle paused 3 s headless run (`--mode=headless --paused --exit-after=3`, dev build,
the sandbox scene) went from about 1.5-2.2 s user + 0.25 s system CPU to 0.33 s + 0.08 s.

There are three drivers:

- **Windowed:** `gv_platform::run` with a `FrameHandler`. Native vsync and the browser's
  requestAnimationFrame pace the loop.
- **Windowless native:** paced at 60 Hz. While paused it sleeps only 2 ms; while the control
  link is busy it does not sleep. Fast mode runs `run_to_exit` with no pacing while it ticks;
  a frame that ran no tick (paused, or a loading gate holding) waits up to 2 ms on the control
  link (1 ms sleep without one) instead of spinning a core.
- **Windowless web:** a `main_loop` callback per animation frame. Fast mode spends up to 12 ms
  per browser frame.
- **Hidden browser tab (both web drivers, browsers only):** a hidden page gets no animation
  frames, so `Engine::pump_idle` serves the control link instead, called by a 1 s interval and
  by every incoming bridge message (`gv_control::set_message_waker`) once no frame came for
  0.25 s. Requests are answered and deferred ones expire as usual; nothing ticks on its own
  (an agent's `sim.step` still steps); queued `render.screenshot`s render offscreen;
  `engine.wait_ready` resolves or times out. `engine.quit`, `control.quit` and gv-mcp's
  `engine_stop` served there end the run at once: the reply goes out, `finish` runs (GPU and
  audio shut down, the link closes), the interval stops and the page gets `gvExit(code)`. If the
  tab is shown again, the next frame returns `Step::Exit` with that code and the window closes
  (`finish` runs only once). Hiding the page also releases all keys and buttons
  (`VisibilityChanged`).
- **Node (windowless web under node):** frames never stop but come on a ~16 ms timer, which
  was the floor of every agent call (p50 16–17 ms). Every incoming bridge message calls
  `Engine::pump_message` (no interval, no 0.25 s wait): it pumps the control link at once,
  between ticks as at the start of a frame, so the simulation sees the same calls in the same
  order (the node == native hash checks in `engine_e2e.py` still hold), and resolves
  `engine.wait_ready`. Nothing ticks unless a request asks (`sim.step`); nothing runs before
  the first frame or inside a stage. A trivial call now takes p50 0.8–1.9 ms (mcp.md).

At exit, `finish(code)` takes the `--screenshot` (PNG through `gv_gfx::render_offscreen`), prints
the hash, then shuts down the GPU and the audio device.

## The UI sees input first (`ui_input` module)

Every platform event goes to the UI (gv_ui, [ui.md](ui.md)) before the game:
`ui_input::platform_event` hands it to the UI (positions in points), then passes it to the
game's input queue unless the UI's last frame claimed it — mouse presses and the wheel over a
window, keys and text while a field is edited or a modal is open. Releases, moves, leave and
focus changes always pass, so nothing stays held; a touch that began on a window stays the UI's
until it ends. The engine sets the UI's host size and scale each frame and moves copied text to
the system clipboard (pastes reach the UI).

While an agent program holds the simulation ([agent.md](agent.md)), the window only shows it:
presses, moves, text, pastes and drops reach neither the UI, the host tools nor the game, so the
program sees only its own changes. Releases are kept and reach the game when the program ends
(`flush_held_releases`, each frame), so nothing stays pressed; window events pass.

Host tools (the game's editor) read the scene's events the UI did not take from `SceneInput`
(`take_scene_events`, at most 256 kept). A tool can **claim** the scene (`claim_scene(app,
true)`): then presses (buttons, wheel, keys, text, new touches) go only to the tool, not to the
game's input; releases and moves still reach the game. The editor claims it in stasis.

The UI runs in the `Frame` stage (order 800) and is drawn by gv_gfx over the scene; `--mode=nogpu`
has no UI backend (the tree is built when `ui.tree` / `ui.act` ask). The loading gate and idle
frames flush deferred UI actions too, so a button works while content loads.

## Deterministic input (`input` module)

| Name | Kind | Content |
|---|---|---|
| `input.State` | **resource** (serialized, hashed) | `keys` (held, sorted), `pressed` / `released` this tick, `mouse {pos (world m), screen (0..1, top-left), buttons, pressed, released, wheel, inside}`, `text`, `touches [{id, pos, screen}]`, `hold` (key → ticks left for timed presses; relative, so a recorded state means the same at any tick), `viewport [w, h]` (pixels, as of this tick) |
| `input.Players` | **resource** (serialized, hashed) | `players`: player id → `{cursor [x, y] (world m), held (sorted control names), pressed / released this tick, actions [{name, value, text}] of this tick}`. What multiplayer-ready game code reads (below). |
| `PlayerBinding` | runtime | Which player the local devices drive (`local`, default 1), the game's binder and the control / action names it declared. |
| `InputQueue` | runtime | Pending events in arrival order. Consecutive mouse moves (and cursor moves of one player) coalesce (last wins) and consecutive wheel events add up. At most 4096 (`MAX_PENDING`) events wait; when full, new events are dropped and counted in `dropped`, except releases (`KeyUp`, `MouseUp`, release-all, mouse leave, touch end, a player's control release or leave), which evict the oldest non-release event so a key or button is never left stuck. |
| `InputView` | runtime | `ViewMap` (screen ↔ world) plus the current viewport (window framebuffer, offscreen or `--width`/`--height` size; `Resized` events update it). The default map is `CameraView` (below); `input::set_view_map` installs another. |
| `Recorder` | runtime | Recordings by name, the active recording and the active replay. |
| `input.restore` | PostRestore system | Keeps the active recording / replay in step with `world.tick` after `snapshot.load`, `save.load`, `snapshot.import` or a rolled-back atomic batch (below). |

Platform `InputEvent`s (`queue_platform_event`) and `input.*` calls (`queue`) only append to
`InputQueue`. The **`input.apply`** system (**PreTick, order -1000**) runs before any other
system of the tick:

1. During a replay, it installs the recorded state for this tick, or, for a tick the recording
   did not store, `advance(previous)` (below); live events are discarded.
2. Otherwise it folds the queued events into `input.State` in order: the previous tick's edges
   are cleared, timed holds count down by one and those reaching 0 release, then the events
   apply. A press and release before the same tick is a **tap**: the key appears in `pressed`
   and `released` but not in `keys`.
3. It copies the viewport into `input.State.viewport` and recomputes world positions from the
   screen positions through the view map, because the camera may have moved.
4. It folds `input.Players` the same way: the previous tick's edges and actions are cleared,
   the queued player changes apply in order, then the changes the game's binder derives from
   this tick's device state (below).
5. It appends each of the two states to the active recording unless it equals what replay
   would reconstruct (`advance(previous)`, `players::advance(previous)`).

**Recording format.** `advance(st)` is what a tick with no input looks like: `st` with its edges
(`pressed`, `released`, mouse `pressed`/`released`, `wheel`, `text`) cleared and every `hold`
counted down by one. A recording stores `(offset, state)` for exactly the ticks that differ from
it, so a wheel notch or the same text on two consecutive ticks is stored twice, and a timed hold
needs no frames until it releases. `player_frames` holds `(offset, players)` under the same rule
(`players::advance` clears `pressed`, `released` and `actions`). `Recording.version` is 2;
version 1 has no `player_frames` (players keep what they hold while it replays); recordings
without a version (0) stored absolute release ticks in `hold` and are converted when replayed.

**Restores.** Recordings and replays are runtime data, but a restore moves `world.tick`.
`input.restore` (PostRestore) therefore rewinds an active recording to the restored tick (later
frames are dropped and the next tick is stored in full; a restore to before its start restarts
it there) and re-seeks an active replay to the restored tick (a tick outside the replay stops
it, with a warning). So `snapshot.load` while recording records the timeline that is kept, and
`snapshot.load` during a replay continues it from the restored tick.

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

`PlaneView::screen_to_plane_z` / `plane_to_screen_z` do the same for the plane at height `z`
(a depth layer drawn in front of or behind z = 0); a binder uses them to put a player's cursor
on the plane the player works in.

### Per-player input (`input.Players`, `gv_engine::players`)

`input.State` is one machine's devices. A game with several players reads `input.Players`:
for each player id a **cursor** in world metres, the named **controls** it holds (with this
tick's press / release edges; a press and release before one tick is a tap) and this tick's
one-shot **actions** (`{name, value, text}`, in arrival order, gone the next tick). A player
appears with its first change and stays until it leaves. Names are `[a-z][a-z0-9_]*`, at most
32 characters; at most 64 players, 32 held controls and 32 actions per player and tick, text
at most 64 characters. Helpers: `Players::get(id)`, `PlayerInput::is_held / just_pressed /
just_released / actions_named`.

Two sources feed it, both at the tick boundary inside `input.apply`:

- **Queued changes** (`PlayerChange::{Cursor, Down, Up, Action, Leave}`): the `input.player`
  API (agents, tests) and `players::queue_player` (game code, a network layer feeding remote
  players). `PlayerChange` is `Serialize`: a tick's change list is what an input-sync netcode
  sends.
- **The local devices**, through the game's binder (`players::set_player_binder`): a function
  `(world, this tick's input.State, local player id) -> Vec<PlayerChange>`. It decides which
  key is which control and where the cursor is. It runs inside `input.apply`, so its result is
  simulation state: it must be a deterministic function of its arguments (the world still holds
  the previous tick's `input.State` and `input.Players`, which is how a binder sees what
  changed). Emit `Down` / `Up` on the device's press / release **edges** and a `Cursor` only
  when the mouse is in the window and its point moved: idle or absent devices then leave a
  player to `input.player`, so an agent can drive the local player of a windowed game.
  `players::set_local_player` picks the player the devices drive.

`players::declare_player_controls(app, controls, actions)` registers the game's names with one
line of help each: `input.player` then refuses unknown names (with `similar` and the full
list) and `input.state` lists them. Malformed or over-limit changes from a binder or a peer
are skipped (and logged), so the state stays bounded.

During a replay neither source runs: the recorded players are installed verbatim.

Key names follow `gv_platform::Key`: `"a"`, `"space"`, `"left"`, `"left_shift"`. Aliases and
web codes such as `KeyA` are accepted. Mouse buttons are `"left" | "right" | "middle"`, and as
keys they are written `"mouse_left"` and so on.

## API

All of these are `host` (the platform, live input queues, recordings): Lua hooks cannot call
them. Scripts read the input the tick sees with `world.resource {name: "input.State"}` (or
`"input.Players"`).

| Method | Flags | Params | Notes |
|---|---|---|---|
| `input.state` | host | – | `{state, players, local_player, controls [{name, help}], actions [{name, help}], pending, dropped, camera, recording {name, start_tick, ticks}, replaying {name, start_tick, ticks}, saved}`; `dropped` = events the full queue dropped since start; `camera` = the entity whose view maps the mouse (null: the 10 m ortho fallback) |
| `input.press` | mutates, no_rollback, host | `key`, `ticks?` (1..100000) | Applied at the next tick. With `ticks`, the key releases itself after exactly N ticks. BAD_STATE when the input queue is full (step between batches). |
| `input.release` | mutates, no_rollback, host | `key` or `all: true` | Always accepted, even when the queue is full. |
| `input.set_mouse` | mutates, no_rollback, host | at most one of `screen [0..1]` / `world [m]`, plus `buttons?` and `wheel?` | At least one field is required. `buttons` replaces the set of held buttons as they will be once the already-queued input applies, so `{buttons:["left"]}` then `{buttons:[]}` before one tick is a click (pressed and released that tick, not held); a button held by a timed `input.press` stays held. `world` is converted through the active camera now; behind the camera / far off-screen is an error. BAD_STATE when the input queue is full. |
| `input.player` | mutates, no_rollback, host | `player` (default 1), `cursor? [x, y]` (world m), `press` / `release` / `tap` (control names), `actions [{name, value?, text?}]`, `leave` | At least one change. Applied at the next tick in this order: cursor, press, release, tap (down + up: the game sees the press edge), actions, leave. `{player, queued, from_tick}`. Unknown names are refused once the game declared its vocabulary. BAD_STATE during a replay, and when the queue is full unless the call only releases or leaves. |
| `input.record` | no_rollback, host | `action: start\|stop`, `name?` (default `last`), `include?` | `stop` saves the recording under its name and returns `{saved: {name, start_tick, ticks, frames, player_frames}, recording}`. `recording` is the full object if `include` is set, else null. Recordings are runtime data: they outlive `restore` but are not part of snapshots. |
| `input.replay` | mutates, no_rollback, host | `name` or `recording` (inline object), or `stop: true` | Starts at the next tick and returns `end_tick`. Live input is refused while a replay runs. An inline recording must have `ticks` ≤ 32768, increasing `frames` and `player_frames` offsets below `ticks` and `version` ≤ 2. |
| `engine.mode` | host | – | `{mode, platform, gpu, fast, ticks_target, tick, paused, timescale, loading, loading_gates, hot_reload, window, audio, page_visible, panic, args}`; `loading` = total pending over all gates, `loading_gates` = `{gate: n}` for the gates that hold; `page_visible` = false in a hidden browser tab; `panic` = `"unwind"` (panics are caught: `last_panic`, PANIC 1005) or `"abort"` (release web builds, `web-size` profile: a panic kills the instance); `args` = the command-line (or page query) arguments with the bridge token replaced by `<redacted>` (`--control-token=T`, `--control-token T` in any spelling, `token=` in a `--control` URL), so Lua, logs and agents never see it |
| `engine.wait_ready` | control-only, deferred | `timeout_s` (default 60, (0, 3600]) | Runs the prefetchers, then replies `{ready: true, tick, paused, entities, waited_ms}` once the content is booted and every loading gate is open (at once if nothing loads); after `timeout_s`, BAD_STATE with `data.loading`. gv-mcp's `engine_launch` calls it, so a launched engine is ready to step. Failed loads (a corrupt collider, a missing script) are not "loading": they show up as errors on what uses them. |
| `engine.quit` | control-only, no_rollback | `code` (default 0, 0..=125) | The process exits after this frame with `code`. |

Every params struct uses `deny_unknown_fields`. Every error carries a `hint`, and unknown keys
or buttons add `similar` suggestions. Recording is capped at 32 768 ticks, about 9 minutes.

## Stages / orders

| Stage | Order | System |
|---|---|---|
| PreTick | -1000 | `input.apply` |
| PostRestore | 0 | `input.restore` (rewinds an active recording, re-seeks an active replay) |
| PostRestore | 0 | `engine.restore_before_boot` |
| Frame | -10 | `engine.physics_overlay`: while `render.debug {"physics": true}` is on, asks `physics.debug_shapes` (read-only) and puts the outlines in gv_render's `OverlayLines` before `render.extract` (0); empties it when off (`debug_overlay.rs`). The engine calls `run_stage(Frame)` during loading and in fast batches too. |

The game's systems (body, effect, build, joint, machine, dock, sense, power, hand, tool,
editor) are in the table of every plugin and its orders in
[ARCHITECTURE.md §4](../ARCHITECTURE.md#4-core-model-gv_core) (taken from the registrations,
and a test holds it to them; `app.systems` lists them at run time), and each in its plugin's
doc. Those that sit between the engine's own are `body.announce` / `body.remove` (PostTick
890 / 910, around `script.signals`) and the effect systems (`effect.motion` Tick 496;
`effect.impacts` PostTick 880, `effect.destroyed` 895, `effect.streams` 920, `effect.collect`
last; `effect.sounds` Frame -950, `effect.loops` -940, `effect.particles` -10, before
`render.extract`), see [effect.md](effect.md). The sandbox adds these:

| Stage | Order | System |
|---|---|---|
| Startup | 0 | `sandbox.setup`: render settings for a centimetre-scale bench, the banner, and (showcase scene only) the player marker with an `audio.Emitter` |
| Tick | 200 | `sandbox.player`: moves the player with the arrow keys or WASD; sends a `bump` signal on the tick the edge is reached and a `jump` signal on space |
| Tick | 210 | `sandbox.spin`: rotates the spinner, wrapping the angle without `fmod` |

The sandbox components are `sandbox.Spinner {speed}` and `sandbox.Player {speed, bounds}`.

## Determinism

- **Input:** platform timing never reaches the simulation. Events enter at tick boundaries
  through `input.apply`, `input.State` is a serialized resource, and replays install recorded
  states verbatim (world positions included).
  - `golden_input_record_and_replay` checks that an API-driven session gives the same hash
    when re-run from a snapshot, when replayed by name, and when replayed inline in a fresh
    engine. Golden `GOLDEN_INPUT_HASH = 0e62e24f4c24c502`.
  - `golden_camera_follow_input_record_and_replay` does the same with the mouse mapped through a
    perspective camera that follows the entity the mouse drives (a feedback loop through the
    mapping), a touch, a timed key, a viewport change mid-session and `set_mouse {world}`; the
    named replay runs with a different viewport and still matches. Golden
    `GOLDEN_CAMERA_INPUT_HASH = 1631f41db3d1f9f1`.
- **Fast mode** ticks with the fixed `dt` only. The batch size and the control pump between
  batches do not change results.
  - Golden `GOLDEN_RUN_HASH = e6691a38650e5b8d` (nogpu, 300 ticks, seed 42).
  - `golden_player_input_record_and_replay` (`tests/players.rs`): three players driven through
    `input.player` plus the local devices through a binder, re-run from a snapshot, replayed by
    name and inline in a fresh engine. Golden `GOLDEN_PLAYER_INPUT_HASH = 0fb4bd316ec53d8b`.
  - All golden hashes are identical natively and under wasm/node
    (`cargo wtest -p gv_engine`).
- **Real-time mode** turns `real_dt` into a whole number of fixed ticks through the accumulator.
  Wall time changes *when* ticks happen, never what a tick computes.
- **Loading gate:** no tick runs while any loading gate (`App::add_loading_gate`) reports
  pending work, so IO timing cannot change results. Gates: `"assets"` (gv_assets: mounting,
  Critical assets, pending scene loads), `"boot"` (gv_engine: package content not applied yet;
  only while an `Engine` drives the app), plus any a game registers (the workshop's `"build"`:
  the part catalog, `"body"`: the world's materials table, and `"effect"`: the effects table;
  workshop.md, body.md, effect.md).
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
- **Game:** `gravivarg --mode=nogpu --ticks=600 --print-hash` (the workshop scene) gives
  `{"tick":600,"hash":"ecd45cb717923e76"}` natively, under node, and in Chrome (packages
  fetched over HTTP; the start scene's shelf holds the core kit, and every world its
  `tool.Kit`, so the kit's table is in that hash); with
  `--scene=core:/scenes/sandbox.scene.json` (the showcase) it gives `35190131dc6c1745`. 1200
  ticks and the showcase's physical checks: physics.md "Showcase".

## Web shell (`web/`)

`web/index.html` is served next to `gravivarg.js`, `gravivarg.wasm` and `packages/` (all
assembled into `dist/web` by `cargo xtask web`, see tooling.md):

- a full-window canvas;
- a loading overlay with a download progress bar (the wasm is fetched through XHR in
  `instantiateWasm`), then "compiling…" and "running";
- an error overlay fed by `Module.gvError`, `onAbort`, window errors and non-zero `gvExit` codes;
- a "click or press a key to enable sound" hint;
- `?control=auto` (or a bare `?control`): before loading `gravivarg.js` the shell fetches
  `/__gv/bridge` from the dev server (`cargo xtask web --serve`) and passes
  `--control=ws://127.0.0.1:<port>/engine --control-token=<t>` in `Module.arguments`; the
  explicit URL wins over the page's own `--control=auto` (see the options above);
- on a runtime abort (`Module.onAbort`) or a wasm trap (`WebAssembly.RuntimeError` reaching
  `window.onerror`) the shell closes every WebSocket of the page with code 4011 and the reason,
  so the gv-mcp bridge drops the dead engine at once instead of timing out each call, and sets
  `status: "aborted"`, `exitCode: 134`.

URL params are parsed in Rust. `window.gravivarg = {status, ready, exitCode, errors, logs}` is
exposed for tests.

**Packages in the browser.** `build_app` installs `gv_assets::io::web_fetch_backend("")` in
browsers (before `AssetsPlugin`, so the first mount already uses it): package roots are URLs
relative to the page, mounted by fetching `<root>/index.json` (written by `cargo xtask web`),
then `package.toml`s, scenes and meshes over HTTP. The loading gate holds the first tick until
the mount and the start scene are done, so the browser runs the same ticks as native. Under
node the host working directory is mounted with NODEFS and the sync `std::fs` backend is used
instead (`node gravivarg.js --mode=nogpu --ticks=600 --print-hash` from the repo root); so is
every `--packages` root outside it, at the same path (`gv_platform::web::mount_host_dir`), so a
copy of the packages anywhere boots and takes saves under node as natively
(tools/agent/workshop_e2e.py runs every engine on one).

`web/smoke.mjs` (Node ≥ 22, Chrome) is the web smoke test:

1. Serves an assembled build (`--dist`, default `dist/web`) over HTTP with `Range` support,
   and fails if the page requested a file the dist does not have (404 anywhere but
   `/favicon.ico`, even with `--allow-errors`).
2. Launches `--headless=new` Chrome and drives it over the DevTools protocol in real time
   (`--virtual-time-budget` races with async wasm compilation).
3. Waits for a console line matching `--expect` (default: the scene-loaded log line
   `scene <path>: spawned N entities`).
4. Saves a screenshot to `<out>/web.png` (default `target/web-smoke`) and the console to
   `console.txt`.
5. Fails if the page reported any error or uncaught exception, unless `--allow-errors` is given.
6. With `--regress` (run by `cargo xtask ci`), drives the engine through a small control bridge
   on the same server: a devicePixelRatio change alone must reach `engine.mode`
   `window.dpi_scale`, and a save must still be listed after `save.list` reports it flushed and
   the page reloads (IndexedDB). See tooling.md.

`--scene=FILE` serves a scene file from disk as `core:/scenes/smoke/<name>` (added to the
served `index.json` in memory; nothing is written) and loads it instead of the start scene.
`web/smoke/parts.scene.json` shows every cooked core part with a perspective camera: the check
that cooked meshes load over HTTP and render with WebGL2. `cargo xtask web` does not copy
`web/smoke.mjs` or `web/smoke/` into `dist`.

```
cargo xtask web                                                          # build + dist/web
node web/smoke.mjs                                                       # windowed: start scene loaded
node web/smoke.mjs --scene=web/smoke/parts.scene.json                    # cooked parts (screenshot)
node web/smoke.mjs --query='?mode=nogpu&ticks=600&print-hash' --expect='"hash":"ecd45cb717923e76"'
node web/smoke.mjs --query='?exit-after=1' --expect='exit 0'             # clean shutdown, gvExit(0)
node web/smoke.mjs --query='?mdoe=nogpu' --expect='did you mean' --allow-errors   # config error overlay
node web/smoke.mjs --regress                                             # DPR change, save after reload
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
cargo test  -p gv_engine     # unit (config, input folding/queue/advance, player changes, camera projection) + e2e (tests/e2e.rs, tests/input_regressions.rs, tests/players.rs) + loading (tests/loading.rs) + bundles (tests/bundles.rs) + driver (tests/driver.rs) + layouts (tests/layouts.rs)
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
- `tests/input_regressions.rs`: identical edges on consecutive ticks replay exactly; a timed
  hold recorded at tick 1000 and replayed at tick 0 releases on time (and a version-0 recording
  is converted); a restore while recording keeps the surviving timeline and a restore during a
  replay re-seeks it; `set_mouse` buttons against queued input (click before one tick); absurd
  recordings refused; a full queue keeps releases and reports `dropped`;
- `tests/players.rs`: players are independent (cursor, holds, taps, actions, leave); the local
  devices drive the local player through the binder and leave it alone while idle; the golden
  three-player session; players in snapshots; a restore while recording and during a replay;
  version 1 recordings; every `input.player` error with a hint (unknown names with `similar`);
  cursor coalescing per player and releases through a full queue;
- structured input errors;
- `engine.quit` and `engine.mode`, including that `engine.quit` is control-only and refuses
  codes outside 0..=125;
- a paused engine still serving `sim.step`;
- exit 101 after a panic in fast mode;
- a paused fast run does not spin (native only);
- exit 4 when the `--scene` is missing or is not a scene, and when a package root cannot be
  read;
- under wasm only: the shadow stack is linked below static data and is 4 MB
  (`wasm_stack_sits_below_static_data`, see ARCHITECTURE.md §16).

`tests/driver.rs` covers the driver: `--log=off` silences the mount and preload lines (a child
process; native only), a quit served by `pump_idle` finishes the run at once and `finish` runs
once, a paused headless engine renders only after a step or a request, still answers
screenshots, and renders every frame once resumed (macOS GPU), and `render.debug {"physics":
true}` draws the collider outlines, which follow the simulation and go away with the toggle.

`tests/layouts.rs` requires a complete layout trace (ARCHITECTURE.md §8, `gv_core::layout`) for
every component and resource the engine plugins register: every variant of every enum and
every field read to its end under every value set it accepts, nothing cut and no swallowed
error, so a layout change in a saved type refuses old saves instead of misreading them.

`tests/loading.rs` covers content loading (see Determinism): the driver-independence
acceptance test, a corrupt collider, exit 101 for a panic on the last tick and in a real-time
`--exit-after` run, exit 4 for a failed start scene and a failed pending scene with
asynchronous IO, the same state through asynchronous IO, and the `--hot-reload` defaults.

`tests/bundles.rs` covers `--bundle`: an engine drafts, tries and exports a bundle through the
API; engines booted with it (file, pinned or not) load its mod at tick 0 and run its scene to a
golden state hash (native and node); a slow local download (native) gives the same state; a
wrong `#sha256`, a missing or corrupt file and an unreachable server exit 4.

Manual checks:

- `cargo run -p gravivarg -- --exit-after=2`
- `--mode=nogpu --ticks=600 --print-hash` (twice, plus under node)
- `--screenshot` without a GPU exits 3
- `--scene` that does not load exits 4; `--packages=/nonexistent` exits 4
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
  Headless real-time mode calls `render_offscreen` every frame while running (on demand while
  paused).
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
