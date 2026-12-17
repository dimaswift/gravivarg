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
crates/gv_ui            UI as data: JSON panels + themes, views for agents, Dear ImGui backend
crates/gv_platform      sokol_app window/loop, input events, audio device, web JS glue
crates/gv_control       engine side of the agent link (WebSocket dial-out, JSON-RPC pump)
crates/gv_engine        composition root: plugins, run modes, frame loop, loading gate, input
apps/gravivarg          the game binary (native + web): `body` (what things are made of: the
                        materials table, mass, friction and look from it), `effect` (what
                        is heard and seen when something happens: the effects table,
                        impacts and destroyed bodies as their materials say, particles
                        drawn in closed form as gv_render sprites; and what runs: the
                        component `effect.Stream`, its emissions and its held loop;
                        all of it presentation but that one component), `build` + `hand`
                        plugins (the workshop: depth layers, ghost hands, building tools),
                        `joint` plugin (one vocabulary of connectors: weld, screw, bolt,
                        hinge, slide, spring, rope, made by `joint.make`; and the one
                        rule for what is joined to what, `build::connected_set`),
                        `machine` (a bound set with a root: its kind, name and pivot,
                        members that follow what is bound, its scripts hearing every
                        member), `dock` (sockets on parts' edges and the plugs that
                        dock into them: a connector a pull breaks), `sense` (watches: a
                        value of an entity compared in every tick, a named signal when
                        it flips), `power` (nets of batteries, lamps, electric motors and
                        switches joined by docked wires: one bus voltage a net, a DC
                        motor's drive on a motor pin), `tool` (tools as data: the kit
                        from the packages' `tables/tools.json`, a tool's verbs worked at
                        its tip by a hand holding F or by `tool.use`), `editor` +
                        `project` (stasis mode, the edit modes that make every kind of joint, moving parts, projects) and `sandbox`
                        (showcase extras)
apps/gv-mcp             MCP server for agents (stdio) + engine launcher/bridge
tools/xtask             `cargo xtask …`: bootstrap check fmt test web serve cook golden mcp ci
tools/gv_cook           SolidCraft designs → cooked meshes/colliders/parts (native-only tool)
tools/agent             scripted MCP agent sessions (Python stdlib): engine_e2e.py, mcp_e2e.py,
                        bundle_e2e.py, workshop_e2e.py
tools/bin               pinned binaries (sokol-shdc), gitignored, fetched by `cargo xtask bootstrap`
packages/core           the base game package (assets, scripts, scenes, parts); mods are siblings
packages/test_mod       example mod (disabled by default): dependency, overrides, a demo scene
third_party/sokol-rust  vendored sokol bindings (see VENDORED.md for rev + patches)
third_party/imgui       vendored Dear ImGui v1.93.1, unmodified (VENDORED.md); only gv_ui builds it
third_party/rapier2d    vendored rapier2d 0.36.1 with one patch: the impulse a joint applied (VENDORED.md)
docs/                   this file, systems/*.md (one per subsystem), adr/*.md (decisions),
                        agent-friction.md (what got in agents' way, fixed and open)
web/                    HTML shell for the wasm build, smoke.mjs (headless-Chrome smoke test)
```

## 2. Toolchain and everyday commands

- Rust 1.97.1 (pinned), targets `aarch64-apple-darwin`, `wasm32-unknown-emscripten`.
- Emscripten 4.0.x (`emcc` on PATH), node ≥ 20 (wasm tests and `engine_launch node` run under
  node; node 24 is used here), Chrome for `cargo xtask web --smoke` (`GV_CHROME`).
  `cargo xtask bootstrap --check` reports anything missing with the fix command.
- `tools/bin/sokol-shdc` pinned to sokol-tools-bin `4f5b279…` (sha256 `54b98765…`); older shdc
  builds generate code for an incompatible sokol API.

```
cargo test -p gv_core                 # native unit/contract tests (seconds)
cargo wtest -p gv_core                # same tests compiled to wasm, run under node
cargo xtask check                     # fmt + clippy + native tests + wasm tests (the CI gate)
cargo run -p gravivarg                # windowed native
cargo run -p gravivarg -- --mode=nogpu --ticks=600 --print-hash   # pure simulation
cargo xtask web                       # build wasm + assemble dist/web (--serve / --open / --smoke)
cargo xtask test mcp                  # MCP agent sessions vs the echo engine and the real engine
cargo xtask cook check                # cooked parts up to date? (no SolidCraft needed)
cargo xtask cook cook                 # SolidCraft designs → cooked meshes/colliders/parts
cargo xtask ci                        # check + test e2e + test mcp + web --smoke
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
   │       │        │        │         │        │     gv_gfx ── sokol    gv_platform ── sokol
   │       │        │        │         │        │    ┌──┴───┐             gv_control
gv_physics gv_script gv_audio gv_persist gv_render   gv_ui (Dear ImGui)
   │         │        │         │          │          │
   └─────────┴────────┴──── gv_assets ─────┴──────────┘
                              │
                           gv_core   (no platform/GPU/physics/scripting deps)
```
Rules: a crate never depends on a sibling at its own level (physics does not know scripting;
they talk through `core::Signal`s, components by NAME, and the API). Only gv_gfx and
gv_platform touch sokol. Only gv_engine knows every plugin. gv-mcp knows nothing but JSON.
gv_gfx draws what gv_render extracts and what gv_ui lays out; gv_ui knows nothing of the GPU.

The game (apps/gravivarg) is one crate of plugins on top of gv_engine (§18). Its plugins call
each other's functions where one entity's rule needs another's (the workshop's `build::spawn`
applies `body::apply`; a tool's join is `joint.make`'s maker; power reads docks), but the
engine crates name none of them (gv_physics, gv_script and gv_assets are scanned for the
game's system and component names: `the_engine_crates_of_the_stage_name_no_game_system`,
tests/machine_rules.rs); what the game needed of them became engine primitives with their own
tests and docs (physics.md: `sync_written`, `agreement`, `Moves`, `copy_blockers_at`).

## 4. Core model (gv_core)

**World** — entities (generational `Entity`, `"12v3"` in JSON) + components in sparse sets
(dense, insertion-ordered ⇒ deterministic iteration) + serialized **resources** + non-serialized
**runtime** resources (VMs, caches, GPU handles, IO queues). Everything serialized is keyed by a
stable NAME (`"core.Transform2D"`, `"physics.RigidBody"`, `"mymod.Fuel"`), never by Rust type.
There is no per-row change tracking, but every column and resource has a **write version**
(`World::store_version::<T>()`, `World::resource_version::<R>()`): a number that is new after
every mutable borrow (`store_mut`, `get_mut`, `insert`, `remove`, `resource_mut`), every
reflected write (`entity.set` / `patch`, scenes, scripts), every despawn that took a row, and
every restore. Equal numbers at two moments mean nothing was written in between, so a system
that keeps derived values right (the game's `body.apply`) can skip its pass. Versions are
runtime only: never saved, never hashed, different in every run; a system may use them only to
skip work whose result would be the same.

**App** — World + ordered systems + the API registry + `SimControl` + perf.
Stages per fixed tick: `PreTick → Tick → PostTick`; per frame: `Frame` (must not mutate sim
state); `Startup` once; `PostRestore` after a snapshot restore (rebuild runtime caches).
Within a stage systems run by `(order, registration)`.

**The plugins and their systems** (the game build, from the registrations: `app.systems`
lists them at run time; `MIN` / `MAX` are `i32::MIN` / `i32::MAX`). Registered in this order:
the engine's plugins by gv_engine, then the game's (`gravivarg::add_plugins_for`).

| Plugin | Crate | Startup / PreTick | Tick | PostTick | Frame | PostRestore |
|---|---|---|---|---|---|---|
| (core) | gv_core | | | `core.clear_events<…>` MAX, one per event type (`Signal`, `Impact`, `Announced`, `Burst`) | | |
| assets | gv_assets | `assets.gate_check` MIN | | | `assets.poll` -1000 | `assets.drop_pending_scenes` 0 |
| persist | gv_persist | | | | `persist.frame` 900 | |
| input | gv_engine | `input.apply` -1000 | | | | `input.restore` 0 |
| physics | gv_physics | | `physics.sync` 490, `physics.step` 500, `physics.writeback` 510 | | | `physics.post_restore` 0 |
| script | gv_script | | `script.tick` 100 | `script.signals` 900 | | `script.ensure_resources` 0, `script.reset_vm` 1 |
| audio | gv_audio | | | `audio.emitters` MAX-100 | `audio.update` -900 | `audio.release_held` 0 |
| render | gv_render | Startup `render.prims` 0; `render.capture_prev` -1000000 | | | `render.extract` 0 | `render.invalidate_prev` 0 |
| ui | gv_ui | | | | `ui.frame` 800 | |
| engine | gv_engine | | | | `engine.physics_overlay` -10 | `engine.restore_before_boot` 0 |
| sandbox | apps/gravivarg | Startup `sandbox.setup` 0 | `sandbox.player` 200, `sandbox.spin` 210 | | | |
| body | apps/gravivarg | | `body.apply` 185 | `body.announce` 890, `body.remove` 910 | | |
| effect | apps/gravivarg | | `effect.motion` 496 | `effect.impacts` 880, `effect.destroyed` 895, `effect.streams` 920, `effect.collect` MAX-50 | `effect.sounds` -950, `effect.loops` -940, `effect.particles` -10 | `effect.forget` 0 |
| build | apps/gravivarg | | `build.prepare` 180, `build.top_speed` 495, `build.follow` 520 | | | |
| joint | apps/gravivarg | | `joint.stress` 530 | | `joint.strain` -12 | |
| machine | apps/gravivarg | | `machine.track` 532, `machine.follow` 540 | | | |
| dock | apps/gravivarg | | `dock.update` 205, `dock.out` 531 | | | |
| sense | apps/gravivarg | | `sense.update` 207 | | | |
| power | apps/gravivarg | | `power.solve` 210, `power.book` 515 | | | |
| hand | apps/gravivarg | | `hand.update` 200 | | | |
| tool | apps/gravivarg | | `tool.work` 202, `tool.follow` 521 | | | |
| editor | apps/gravivarg | | | `editor.breaks` 950 | `editor.scene` 700 | |
| project | apps/gravivarg | | | | | |

So a tick runs: input; scripts (100); the workshop's housekeeping (`build.prepare` 180) and the
bodies made what they say (185); hands (200), tools at work (202), docks (205), watches (207),
the circuits solved and motors driven (210); the physics sync, the top speed, the motion the
effects remember, the step and the write-back (490..510); what flowed booked (515), looks
placed (520, 521), overloads broken (530), plugs out (531), machines' members and roots (532,
540); then PostTick: hits, destructions announced and played, the scripts' signals, bodies
removed, streams, the editor's notes of breaks, sounds, and the events cleared. Each game
plugin's doc is `docs/systems/<plugin>.md` (the hand, build and sandbox: workshop.md; project:
editor.md and persistence.md).
A panicking system pauses the sim and records `last_panic` (agents see it in `sim.status`).
Release web builds (`web-size`) abort on panic instead (docs/systems/platform.md).

**Plugins** register components, resources, systems, events and API methods in `build`.
Engine subsystems and the game itself are plugins.

**Events** are tick-local: produced and consumed within one tick, cleared at the end of
`PostTick`, so snapshots never contain in-flight events. `core::Signal {entity, name, data}` is
the generic entity-targeted event (physics contacts → scripts, script ↔ script, sounds).

**The API** is the single command surface: agents (MCP), Lua (`gv.call`), Rust tests
(`app.call`) and the CLI call the same named methods. Params are serde structs deriving
`JsonSchema` with `deny_unknown_fields`; `rpc.discover` is generated from the code.
- Names: `<group>.<verb>` (engine, app, sim, world, entity, snapshot, log, perf, physics,
  script, assets, scene, bundle, save, settings, render, audio, input, control) plus the built-ins
  `rpc.discover` and `rpc.batch`: 232 methods in the game build, which adds the groups body,
  effect, build, joint, machine, dock, sense, power, hand, tool, editor and project (the engine
  logs the number at start; `rpc.discover` is authoritative).
- Flags: `mutates`, `control_only` (not from Lua, e.g. `sim.step`), `host` (reads or writes
  host state: wall clock and timings, files, saves, settings, platform, runtime diagnostics;
  refused from script hooks so the simulation depends only on simulation state, allowed from
  `script.eval` and the control plane, e.g. `perf.stats`, `save.write`), `deferred` (reply
  arrives frames later, e.g. `render.screenshot`), `no_rollback` (effects a restore cannot undo:
  files, the input queue, settings, mounted packages, quitting; e.g. `save.write`,
  `input.press`). `scriptable` = neither control-only nor host: what `gv.call` in a hook may use
  (gv_engine's e2e test keeps that list explicit). The discover summary shows the flags only
  when set.
- Errors are structured (`code`, `message`, `data.hint`, `data.similar`): an agent can always
  tell what to do next. Unknown names get "did you mean". A params error names the field
  (`data.field`) with only its schema (`data.field_schema`); an unknown field gets `similar` and
  the whole `data.params_schema`. A value that fits none of the forms of an untagged enum (a
  rope point `[x, y]` or `{at, body}`) names the closest form and every place it fails
  (`data.form`, `forms`, `path`; `data.closest` is that form's schema, with its `$defs`) in
  place of serde's "did not match any variant". A NOT_FOUND for a dead entity id suggests the
  live entity with the same index.
- `rpc.batch {calls, stop_on_error, atomic}` (typed like every method). Nested batches and
  deferred methods are refused before anything runs, and so are `no_rollback` methods in an
  atomic batch. `atomic` snapshots first; if a call fails it restores the world and puts back
  sim control (paused, timescale, max_ticks_per_update), `last_panic` and the snapshot slots
  (`rolled_back: true`). Render and audio settings are presentation and are not rolled back.
- Discovery is summary-first (one line per method); `rpc.discover {group}` / `{method}` gives
  full schemas (`{group:"rpc"}`: the built-ins); unknown names and keys are errors with
  `similar`; `world.schemas` gives component schemas.
- Results are typed too: `MethodSpec::returns::<R>()` (R: `JsonSchema`, serialize-mode schema)
  puts `result` beside `params` in `rpc.discover {method}`, and code mode turns it into the Luau
  return type. A typed handler must return that R (checked at registration); one that builds
  JSON is checked against it in debug builds (`gv_core::conform`, an error in the log). Every
  method of the audio, body, build, dock, effect, entity, joint, machine, physics, power,
  scene, sense, sim, snapshot and tool groups, and `render.draw` and `render.stats`, declares
  its own (the game's are in `apps/gravivarg/src/results.rs`); `apps/gravivarg/tests/
  api_results.rs` calls each with its example and checks the reply fits, field for field.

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
bit-identical state), built from the vendored copy in `third_party/rapier2d`, whose one patch
lets gv_physics report the force and torque every joint carries. The rapier world is the opaque resource `physics.World` (serialized with
snapshots, ~60 KB for 60 bodies). ECS components describe bodies/colliders/joints; sync systems
create/update rapier objects, the step runs at fixed `core.Time.dt`, and write-back updates
`core.Transform2D`. Writing a Transform2D from outside teleports the body. Colliders for CAD
parts come from cooked `Collider2D` (exact convex decomposition of the silhouette, holes kept).
Contacts become `Signal`s. See docs/systems/physics.md.

## 7. Scripting (gv_script)

One Luau VM (mlua `=0.12.3`), sandboxed, per-mod environments, instruction budgets (runaway
scripts are killed and reported), memory limit and a wall-clock watchdog (machine-dependent
failures pause the simulation instead of changing script state). Scripts call the same API as
agents (`gv.call`, scriptable methods only), plus fast-path accessors. Per-entity script state
lives in the `script.Script` component's `vars` (serialized), never in upvalues: top-level locals
must keep their load-time values (checked after every hook) and a restore drops every compiled
chunk, so snapshots stay exact. Hot reload keeps `vars`. See docs/systems/scripting.md. Agent
programs (`agent.run`) get a second VM of their own, outside the simulation state
(docs/systems/agent.md).

## 8. Snapshots and persistence

- `App::snapshot()` → postcard bytes of the whole sim state (tick, allocator incl. free list,
  every column by NAME, every resource). `restore` + same inputs ⇒ identical continuation;
  re-snapshot ⇒ identical bytes. Tested natively and under wasm with a golden hash.
- A resource that declares `Resource::SPARSE` is left out of images while it equals its
  `Default` (by its binary bytes), so adding one changes no hash of a world that does not use
  it; restored from an image without it, it is `Default` again, with no note (`tool.Kit`, empty
  while no package ships a tools table: docs/systems/tool.md).
- Columns and resources of unregistered types (a mod that is not loaded) are kept as **orphans**
  and written back verbatim (postcard and JSON images alike); registering the type later adopts
  them, dropping rows of entities despawned meanwhile.
- Snapshots are untrusted input: decoding builds a detached world and validates the allocator,
  the tick (≤ 2^53), every row's entity (alive, unique, in range), each type's
  `check_invariants`, full consumption of every part and, in format 2, a per-column/resource
  **layout fingerprint** (format-1 images carry none and load unchecked): the canonical schema
  plus a trace of the `Deserialize` requests a positional format sees, which holds the field
  order and every variant of every enum type (see `gv_core::layout`). Each enum type is listed
  once; types that read the same all the way down count as one, and labels are numbered in a
  canonical order. Each stream is read under four value sets (ones, varied, zeros, large), and
  every distinct record of a stream is kept, so validators do not hide a variant. A hand-written
  impl whose layout depends on a value, enum tag or flag it read earlier (a version enum) shows
  each path it took; at the type's top level every usable variant of such a tag is taken, under
  a value set that reaches it (the trace does not say which variant led to which).
  `gv_engine`'s tests require a complete trace (every variant and field read to its end, no
  swallowed error, nothing cut, no top-level tag variant left) for every registered component
  and resource.
  Complete is not exhaustive: variants are not read in every combination (the limits are listed
  under "Not covered" in `gv_core::layout`). The schema half is canonicalized as a minimal graph
  (linear time without recursion; the nodes that reach a recursion are refined in rounds, as
  many as their longest chain of nodes that read alike). Payloads a type nests as bytes (physics.World's
  rapier world and bookkeeping) are guarded by their own format number instead, pinned by a test
  where they are defined. A refused image changes nothing and names the failing part
  (`INVALID_PARAMS`, `data.part/name/row/entity`). postcard is positional: adding, removing,
  reordering or retyping a field or variant changes the layout and the fingerprint. Doc
  comments, numeric bounds such as `#[schemars(range(..))]`, validators, `#[serde(default)]`,
  `deny_unknown_fields`, newtype wrappers and sets versus sequences change neither; field
  aliases and `length`/`regex` on inlined field types change the fingerprint only.
  `#[serde(default)]` does not make old binary data readable: re-export old data as JSON with
  the build that wrote it. Restores report what they had to do beyond a plain load in `notes`
  (`World::restore_notes`; plugins add theirs with `World::note_restore`).
- JSON export/import of the same image for agents (`snapshot.export`), structural diffs
  (`snapshot.diff`: `identical` means equal state hashes, both given as `hash_a/hash_b`;
  besides entities, fields and resources it reports allocator differences, which decide later
  entity ids, and differing orphan data; every list is capped at `max_changes` with totals and
  `truncated`), in-memory slots for experiments (`snapshot.save/load`).
- Save games (gv_persist): header (engine + package versions, tick, hash, thumbnail, label) +
  snapshot; storage = `$GV_DATA_DIR`, else `.gravivarg/` in the working dir for debug builds
  (the app data dir for release), IDBFS in the browser (flushed with `syncfs`).
  Physics blobs are tied to the rapier version: bumping rapier is a save-format change.

## 9. Rendering (gv_render + gv_gfx)

- gv_render (no GPU): `render.Visual` (mesh asset, material key, z, scale, tint), `render.Camera`,
  `render.Light`; the Frame-stage extraction builds a `RenderFrame` (camera, sorted instances
  interpolated with `app.alpha()`, lights, debug primitives, and the frame's **unlit sprites**:
  dots, puffs and sparks, alpha blended or additive, sorted back to front, in their GPU
  layout). The sprites come from the `Sprites` runtime resource, which Frame systems feed anew
  for every frame, and from `render.draw`; they are presentation and never state. Testable
  without a GPU.
- gv_gfx (sokol_gfx; Metal native, WebGL2 web): mesh cache keyed by `(AssetId, generation)`,
  instanced draws via per-instance vertex buffers (WebGL2 has no base_instance/storage buffers),
  **procedural materials** (`"pm/<id>?k=v"`: brushed/cast/painted metal, rubber… computed
  triplanar in object space — meshes need no UVs), shadow map, the sprites as one instanced
  draw after the translucent parts (shapes computed in the fragment shader, no textures),
  debug overlay.
- Offscreen + readback for screenshots and golden images: Metal blit to a shared buffer after
  commit (~1 ms at 720p); WebGL2 read FBO + `glReadPixels`. Headless mode runs sokol_gfx on a
  bare Metal device without a window. `render.screenshot` returns a PNG to agents.

**UI (gv_ui, [systems/ui.md](systems/ui.md))**: panels and themes are JSON (`/ui/*.ui.json`
in packages, or `ui.define`); properties are expressions over read-only API calls and UI state,
events call the API. Every frame the shown panels become a tree of views with stable ids that
agents read (`ui.tree`) and act on (`ui.act`) without pixels. Dear ImGui lays them out into a
neutral draw list that gv_gfx draws over the scene. The UI is host state and sees input first
(`gv_engine::ui_input`).

## 10. Audio (gv_audio + gv_platform)

Mixer on the audio thread behind an SPSC command ring (no locks/allocations in the callback);
sokol_audio stream callback on CoreAudio natively and ScriptProcessor on web. Decoders: WAV,
OGG Vorbis, QOA. Procedural mechanical sounds. Audio reacts to Signals but never feeds back into
simulation. Offline rendering for tests.

## 11. Platform, run modes and the frame loop (gv_platform + gv_engine)

Modes: `windowed` (sokol_app; native + web), `headless` (offscreen Metal; screenshots work),
`nogpu` (pure simulation; fastest, used by tests/CI/agents for logic work). The wasm build is
the same binary: windowed in a browser, nogpu under node (wasm tests, hash checks,
`engine_launch node`). `gravivarg --help` lists the options (docs/systems/engine.md).

```
frame:  control.pump (agent requests run here, between ticks)
        content boot, once, as soon as the packages are mounted (see below)
        app.prefetch() (request the scripts/colliders the state references)
        loading gate (no ticks while Priority::Critical assets or scene loads are pending)
        app.update(real_dt)  → 0..N fixed ticks (PreTick, Tick, PostTick), the gate re-checked
                               before each → Frame stage
        gfx.render (windowed/headless) → audio params
```
**Content boot** (gv_engine `boot_content`): packages → mods → start scene → loading gate.
1. Packages: the assets plugin mounts every package under the package roots (`--packages=a,b`,
   env `GV_PACKAGES`, default `packages/`) in dependency/load order; packages with
   `enabled = false` (e.g. `test_mod`) stay off until `assets.enable_package`.
   Every simulation file of the mounted packages (`*.lua`, `*.gvcol`, `*.part.json`,
   `*.scene.json`, `*.prefab.json`) is preloaded at mount as a pinned Critical asset
   (synchronously natively and under node, behind the gate in the browser), so a tick never
   meets a package file this process happens not to have loaded (§13).
2. Mods: each enabled package's `[scripts] main` runs through `script.load_mod` in load order
   (`--mods=false` skips them; a failing mod script is logged and reported in `script.errors`,
   it does not stop the engine). A source still loading registers the mod as pending; its
   `on_load` runs at the first tick (tick 0).
3. Start scene: `--scene=<asset path>`, else the topmost package's `[scenes] start`
   (`core:/scenes/sandbox.scene.json`, the showcase); the game binary names its own default,
   `core:/scenes/workshop.scene.json`; `--scene=none` starts empty. It is requested
   through `scene.load`, then the prefetchers run. A start scene that fails, even after its
   load went pending, exits 4. A restore that came before content boot (an agent's
   `save.load`) wins: no start scene, no mod boot.
4. Loading gate: no tick runs until all of that is ready — not in the frame loop and not via
   `sim.step` (refused with a hint while loading). `engine.mode.loading_gates` shows what is
   pending, `engine.wait_ready` replies once it is done (gv-mcp's `engine_launch` waits for it);
   fast modes give up after 60 s with exit code 4, real-time runs warn once. Gates are
   pluggable (`App::add_loading_gate`): gv_assets registers `"assets"`, gv_engine `"boot"`.

**Ticks never depend on IO timing or batching.**
- Prefetchers (`App::add_prefetch`; gv_script `"script"`, gv_physics `"physics"`) request
  what the state references before every gate check: engine frames, `engine.wait_ready`,
  before `sim.step`/`sim.step_until`, after every tick of a batch and after every restore. So a
  control-plane spawn or restore followed by a step (one `rpc.batch` or not) waits for its
  content.
- The gate is re-checked after every tick: `sim.step {N}` (replies `"stopped": "loading"`,
  `ticks_run < N`), `sim.step_until`, the fast loop and `App::update` (which drops the
  accumulated time) all end their batch at a tick that started a critical load. One step of N,
  N steps of 1 and real-time frames of any length therefore run the same ticks with the same
  content (gv_engine `tests/loading.rs`, native and node).
- Failed loads (corrupt or missing files) resolve as errors where they are used; they never
  hold the gate and are not re-read until their file changes or someone asks.
- Hot reload is off unless a person runs the game interactively (`--hot-reload=on|off`); file
  edits would otherwise land at wall-clock-dependent ticks. Reloads apply between ticks.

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
`batch`, `step`, `screenshot` (MCP image content), `logs`, and `run` (**code mode**: a Luau
program in the engine's agent VM where every method is a function; its value, output and
screenshots come back in one reply, and while it runs the simulation is held so the program sees
only its own steps; docs/systems/agent.md). Requests run on the main thread
between frames; deferred methods (screenshots) reply after the next render. New log records are
pushed as notifications. Security: loopback only, random token (redacted from tool output),
Origin check. See docs/systems/control.md and docs/systems/mcp.md.

Measured MCP round trips (agent → gv-mcp → engine → agent), from `cargo xtask test mcp`
(`tools/agent/engine_e2e.py` prints them): debug engine + debug gv-mcp booting the sandbox scene,
M1 Max on a busy machine (load ≈ 35-55 on 10 cores), 2026-12-04; all rows and the method are in
docs/systems/mcp.md:

| Call | p50 | p95 |
|---|---|---|
| trivial (`call sim.status`), native nogpu | 0.31 ms | 0.73 ms |
| `step` 60 ticks, native nogpu (engine wall p50 7.2 ms) | 8.2 ms | 11.5 ms |
| `batch` of 5 reads incl. `snapshot.hash` | 3.3 ms | 4.4 ms |
| `screenshot` 320×180, headless | 5.2 ms | 21 ms |
| `screenshot` 1280×720, headless (≈1 MB PNG; gv-mcp downscales >1024 px inline) | 45 ms | 54 ms |
| trivial call, wasm under node (each control message wakes the engine; before that it waited for the ~16 ms main loop: p50 16–17 ms) | 0.32 ms | 0.74 ms |
| `engine_launch` with a prebuilt binary, content loaded: nogpu / headless / node | 1.4 / 1.4 / 0.3 s | |

gv_gfx, gv-mcp, gv_core and gv_physics build at opt-level 2 in `dev` (dependencies at 3) because
generic png, serde and postcard code is instantiated there (docs/agent-friction.md #11, #18, #19).
`engine_launch` without `bin` goes through `cargo run` (≈1.7 s when nothing needs rebuilding).

## 13. Assets, packages and mods (gv_assets)

- A **package** is a folder (or `.gvpk` archive) with `package.toml` (id, version, engine
  requirement, dependencies, load order, overrides, scripts, scenes). The base game is
  `packages/core`; mods are sibling packages. Asset paths are `"<pkg>:/<path>"`; later packages
  can override earlier paths; `"/<path>"` resolves through the override stack.
- **Asset bundles** (docs/systems/bundles.md) are package archives (GVPK v2, per-entry deflate,
  SHA-256) made and shipped at run time: `bundle.new/write/export` in one engine,
  `bundle.import/download` (or `--bundle=<file|url>`) in any other, native or web. They mount
  from memory as untrusted packages: namespaced (`"<id>:/x"` only, no overrides, never a root
  package's id), size and ratio limited, file kinds allowlisted, Lua in the usual sandbox. A
  download holds the loading gate and mounts between ticks, so network timing never changes
  results. A mod's `api` table is how other Lua (`gv.import`) and agents (`script.call`) drive it.
- Async IO through one completion-queue backend, polled once per frame, with priorities,
  streaming budgets, hot reload (native) and `generation` counters for consumers. Backends:
  native = thread pool that reads and decodes off the main thread; browser = `fetch` + HTTP
  Range (`crates/gv_assets/js/gv_io.js`) against `dist/web/packages/`, listed by an
  `index.json` per root, so mounting is async; node = synchronous `std::fs` reads over the host
  working directory mounted with NODEFS (`gv_platform::web::mount_host_cwd`), like native.
- **Loading gate**: simulation-critical assets (`Priority::Critical`: colliders, scripts,
  scenes, prefabs, parts) must be ready before the tick that uses them; the engine doesn't tick
  while they load, so IO timing can never change simulation results. Every such file of the
  mounted packages is **preloaded at mount** (and on remount / `assets.enable_package`), so
  cache warmth never does either: a snapshot restored in a fresh process sees the same content
  as the original run. A **failed** Critical asset is resolved (an error where it is used), not
  pending: it never holds the gate, is read once and logged once, and is retried only when its
  file changes, on `assets.reload` or an explicit `assets.request`. Restores drop pending scene
  loads. Details: docs/systems/assets.md "Loading gate".
- Scenes (`*.scene.json`): entities as `{name, components: {NAME: value}}`, with `"@name"`
  references to other entities; `scene.load/save/spawn` — agents author levels as data.
- **SolidCraft pipeline** (tools/gv_cook, docs/systems/cooking.md): `cargo xtask cook cook`
  cooks every `packages/<pkg>/src/parts/<name>.sc` + `<name>.cook.toml` that is out of date:
  `solidcraft-cli run … --in X.sc --param K=V --results --json-out` (cached in
  `.gravivarg/cook-cache/`), then the cooker: mm→m, Z-up→Y-up, normals, meshopt LODs,
  quantization, material names → `meshes/*.gvmesh`; silhouette → exact `colliders/*.gvcol`
  (polygon union + convex decomposition, holes preserved); CAD mass/inertia + anchors →
  `parts/<name>.part.json` (`PartDef`). Outputs are deterministic and committed, so a checkout
  works without SolidCraft. `cargo xtask cook check` (also run by `cargo test -p gv_cook`)
  fails if any cooked file is missing or stale; `cook inspect FILE [--png OUT]` shows one.

## 14. Determinism rules (enforced by tests)

1. Simulation never iterates `HashMap`/`HashSet`; use `BTreeMap`/`Vec`/sparse sets.
2. No wall clock, frame time, threads or platform libm in simulation; fixed `dt` only.
3. Randomness only from the serialized `core.Rng`.
4. All simulation state lives in components/resources (not Lua upvalues, not Rust statics).
5. IO completion order, cache warmth and tick batching never affect simulation: package
   simulation files are preloaded at mount, prefetchers request what the state references,
   and the loading gate is checked before every tick (a batch ends at a tick that starts a
   critical load). Failed loads are errors, never "pending". Hot reload stays off in
   deterministic runs.
6. Events are tick-local.

Every subsystem has a **golden state hash** test that must produce the same value natively and
under wasm/node; changing it on purpose is called out in the commit message.

## 15. Testing strategy (what an agent runs)

| Layer | Command | What it proves |
|---|---|---|
| unit/contract | `cargo test -p <crate>` | API behaviour, error shapes, invariants |
| wasm parity | `cargo wtest -p <crate>` | same results (golden hashes) in wasm |
| golden images | `cargo test -p gv_gfx` (macOS) | renderer output vs `tests/golden/*.png` (tolerance) |
| golden hashes | `cargo xtask golden [--update]` | every test named `*golden*` natively and under wasm. `--update` rewrites file goldens in the native pass only (gv_gfx images, the gv_control hub transcript); hash constants in test sources are edited by hand once native and wasm fail with the same new value |
| cooked assets | `cargo xtask cook check` | committed meshes/colliders/parts match their designs and cook settings |
| engine e2e | `cargo xtask test e2e` | gv-mcp bridge e2e, nogpu replay hashes, echo engine parity |
| web smoke | `cargo xtask web --smoke [--smoke-args ".." --expect ..]` | wasm build boots in headless Chrome with no uncaught error, abort, panic or `console.error`, and prints `--expect`; `ci` runs it twice: `mode=nogpu ticks=600 print-hash` against the native hash, and the windowed start scene (`: spawned `). It saves a screenshot but does not compare it |
| agent e2e | `cargo xtask test mcp` | scripted MCP sessions: the echo engine (bridge mechanics, web launch) and the real engine through gv-mcp (`tools/agent/engine_e2e.py`: discover, inspect, physics, step/step_until, snapshots, Lua, saves, logs, perf, errors, headless screenshot decoded, a two-player hands-and-gears session, nogpu == headless == node hashes, latency), asset bundles (`bundle_e2e.py`) and the five workshop use cases (`workshop_e2e.py`: one program each, nogpu == node == headless hashes after each, a picture each) |
| everything | `cargo xtask ci` | check + test e2e + test mcp + web --smoke |

## 16. Web specifics

Single-threaded wasm (threads need nightly build-std + COOP/COEP; not worth it yet). Link args
live in one place, `crates/gv_platform/web_link_args.rs` (included by every build.rs that links
gv_platform): `-sMIN_WEBGL_VERSION=2 -sMAX_WEBGL_VERSION=2`,
`-sDEFAULT_LIBRARY_FUNCS_TO_INCLUDE=$withStackSave,$stringToUTF8OnStack,$findCanvasEventTarget`,
`-lidbfs.js -lnodefs.js`, and every `crates/*/js/*.js` as `--js-library`; `.cargo/config.toml`
adds `-sALLOW_MEMORY_GROWTH=1 -sSTACK_SIZE=4MB -Wl,--stack-first` (the shadow stack sits below
static data, so an overflow traps at once on every host instead of corrupting statics and the
allocator; emcc only lays it out that way at -O0 and rejects `-sSTACK_FIRST`; the gv_engine e2e
test `wasm_stack_sits_below_static_data` checks it), builds C/C++ deps with `-fwasm-exceptions` and
Luau with `-ffp-contract=off` (no FMA, so float results match native). The same `gravivarg.js`
runs in browsers and under node (no `-sENVIRONMENT`). Never call `exit()` inside a JS-invoked
callback. URL `?key=value` params become `--key=value` args. Audio starts on first user gesture.

## 17. Conventions

- Component/resource NAMEs: `<plugin>.<PascalCase>`; API methods `<group>.<snake_verb>`;
  log targets = plugin name (`physics`, `script`, `assets`, …, `agent` for `log.mark`).
- Every public API method has a one-line summary, typed params with doc comments (they become
  the schema descriptions) and, where useful, an `example`.
- Errors say what was expected and what to do next. Never panic on user/agent input.
- Each subsystem documents itself in `docs/systems/<name>.md`: purpose, components, API,
  systems/orders, determinism notes, tests, known limits.

## 18. The game's core entities (ADR 0009)

The workshop is built from a few entities that every feature shares
([ADR 0009](adr/0009-core-entities.md)): **bodies** of a material
([body.md](systems/body.md)), **connectors** of one vocabulary that carry a load, bend and
break ([joint.md](systems/joint.md)), **effects** that are heard and seen
([effect.md](systems/effect.md)), **machines**, the bound sets that are named, scripted,
copied and saved as one ([machine.md](systems/machine.md)), **docks**, **watches** and
**power** ([dock.md](systems/dock.md), [sense.md](systems/sense.md),
[power.md](systems/power.md)), and **tools** whose verbs are data
([tool.md](systems/tool.md)); the editor reads all of them out
([editor.md](systems/editor.md#read-outs-the-inspector)). The five use cases the design was
judged by are built cold by an agent through gv-mcp, one Luau program each
([agent.md](systems/agent.md#building-the-five-use-cases); `tools/agent/workshop_e2e.py`,
`cargo xtask test mcp`): a battery drives a motor that turns a crank, slower under a hand and
as the battery runs down ([power.md](systems/power.md)); a button pushed by a hand or a marble
lights a lamp ([sense.md](systems/sense.md)); a torch welds two rods, and the weld sags and
snaps under a push ([tool.md](systems/tool.md), [joint.md](systems/joint.md#bending-a-weld-sags-before-it-snaps));
a screwdriver drives a screw and a bolt with its nut and takes the screw out again
([tool.md](systems/tool.md)); and a machine built of all of them runs, is copied, saved as a
kind and spawned again, each copy running on its own battery
([machine.md](systems/machine.md#a-machine-as-a-whole)).
