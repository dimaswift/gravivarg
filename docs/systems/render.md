# Rendering: gv_render + gv_gfx

## Purpose

Draw the 2.5D mechanical world: CAD meshes on the XY physics plane with depth `z`, shaded with
**procedural materials** (no textures, no UVs), lit by a studio rig with soft shadows on a
backdrop wall. Agents can see the result as PNG screenshots and can ask what is on screen.

The work is split into two crates:

- **gv_render** (no GPU; native and wasm, fully unit-testable). It holds the components,
  material keys, primitive meshes, the Frame-stage extraction to a plain-data `RenderFrame`,
  interpolation and the `render.*` API.
- **gv_gfx** (sokol_gfx: Metal natively, WebGL2 on the web). It holds the GPU mesh cache,
  instanced draws, shaders, shadow map, MSAA, debug overlay, offscreen render, CPU readback
  and PNG. It also fulfils the deferred `render.screenshot` requests.

```
world (sim state) ──Frame: render.extract──▶ RenderFrame (runtime) ──gv_gfx::Gfx──▶ swapchain / offscreen ─▶ readback ─▶ PNG
                                                                                     └▶ completes render.screenshot tokens
```

## Components (simulation state: serialized, hashed, saved)

| Name | Fields (defaults) |
|---|---|
| `render.Visual` | `mesh: String` (asset path, e.g. `builtin:/prim/gear?teeth=24`, `core:/parts/crank.gvmesh`); `material: String` (`"pm/<id>?k=v"`; empty = use the materials baked into the mesh); `scale: [f32;3]` (1,1,1); `z: f32` (0; world Z of the mesh origin, +Z toward the camera); `tint: [f32;4]` (linear RGBA multiplier; alpha < 1 makes the part translucent); `visible: bool` (true); `layer: u8` (0..31); `offset: [f32;2]` (local offset in the rotated frame); `euler: [f32;3]` (extra local XYZ rotation applied before the 2D rotation) |
| `render.Camera` | `projection` (`{"perspective":{"fov_y":0.6}}` or `{"ortho":{"height":h}}`); `position` ([0,0,12]); `target` ([0,0,0]); `follow: Option<Entity>` (position and target become relative to the followed entity's interpolated XY); `zoom` (1); `near` (0.05); `far` (500); `active` (true); `priority` (0; the highest-priority active camera wins, ties go to the first spawned); `layers: u32` (bit mask, default all) |
| `render.Light` | `kind` (`{"directional":{"dir":[x,y,z]}}` or `{"point":{"range":r,"z":1.5}}`); `color` (linear RGB, default white); `intensity` (1); `cast_shadows` (false; directional lights only) |

The pose comes from `core.Transform2D`. The model matrix is
`T(pos.x, pos.y, z) · Rz(rot) · T(offset) · Rxyz(euler) · S(scale)`.

When no camera exists, the view frames all drawn parts automatically (straight-on perspective;
`RenderFrame.auto_camera = true`). When no `render.Light` exists and `default_lights` is on,
a studio rig is used: a warm key light from the upper left front that casts shadows, plus a
cool fill light from the right. At most 2 directional lights are used per frame (the first
one with `cast_shadows` gets the shadow map) and 4 point lights (the ones nearest the view
centre). Lights beyond these limits are counted in `render.stats`.

## Runtime resources (not simulation state; never hashed or saved)

| Resource | What |
|---|---|
| `RenderSettings` | `clear_color`, `backdrop`, `backdrop_color`, `backdrop_z` (-0.6), `grid`, `grid_spacing` (0.1 m; a major line every 10), `sky_color`, `ground_color`, `ambient` (0.55), `exposure` (1), `shadows`, `shadow_map_size` (2048; 512..4096), `shadow_softness` (1.5 texel PCF radius; 0..4), `default_lights`, `vignette` (0.35), `msaa` (4). Colours are sRGB 0..1. |
| `DebugToggles` | `stats`, `aabbs`, `names`, `origins`, `lights`, `camera` |
| `RendererStatus` | Written by gv_gfx: `active`, `backend`, `width`, `height`, `frames`, `draw_calls`, `triangles`, `gpu_meshes`, `gpu_mesh_bytes`, `gpu_failed_meshes`, `gpu_failed_transient` (uploads that failed for lack of buffers/memory; retried), `gpu_stream_bytes`, `gpu_target_bytes`, `render_ms`, `screenshot_ms`, `error` (why the last per-frame render failed; null once one succeeds), `context_lost`, `context_losses` |
| `ScreenshotQueue` | Pending `ScreenshotRequest {token, width, height, path, include_data}` (bounded, see `render.screenshot`) |
| `DebugDraw` | Timed debug lines and texts (wall-clock expiry). At most 262 144 live lines and 4096 texts; more are dropped and counted in `dropped` |
| `MaterialTable` | Interned material keys → `MaterialParams` (dense `MaterialId`). Rebuilt from scratch past 4096 distinct keys (valid + invalid), so a script animating `tint` cannot grow it forever |
| `MeshResolver` | Path → `AssetId`, decoded cooked `.gvmesh` cached per generation, generates `builtin:/prim/...` variants on first use. Bounded: entries unused for 600 extractions are dropped (generated primitives leave `Assets` too and are regenerated on demand); generated primitives are kept within 64 MiB, least recently used first. Decoded cooked meshes keep only the current generation (a reload replaces the entry) and are kept within `decoded_budget` (128 MiB), least recently used first (meshes drawn this frame are never dropped; a dropped one is decoded again from `Assets` when next drawn). `render.stats` reports `stats.mesh_cache {paths, generated, generated_bytes, decoded, decoded_bytes}` |
| `PrevTransforms` | `core.Transform2D` captured at the start of the last tick (for interpolation) |
| `RenderFrame` | Extraction output: camera, meshes, sorted instances, batches, material snapshot, lights, bounds, settings, debug lines and texts, `FrameStats` |

## Procedural materials

The key format is `pm/<id>?k=v&k=v`, for example `pm/steel_painted?tint=#2f6f4f&wear=0.3`.
`render.materials` lists the presets and validates a key. An unknown or malformed key draws the
magenta/black **fallback** checker; the error is reported in `render.stats.material_errors`
and is never a panic.

Presets (aliases in brackets):

- `fallback` [missing]
- `steel_brushed` [steel, brushed_steel] (the default for an empty key on a mesh without baked
  materials)
- `steel_cast` [cast_steel, cast_iron, iron]
- `steel_painted` [painted_steel, painted]
- `aluminium` [aluminum, alu, aluminium_anodized, aluminum_anodized, anodized_aluminium,
  anodized_aluminum] (the anodised names are what CAD appearances are called, e.g. SolidCraft's
  `pm/aluminum_anodized` baked into the perforated beams)
- `brass`
- `copper`
- `rubber`
- `wood`
- `plastic` [abs]
- `glass` [acrylic, perspex]

Parameters:

- `tint` / `color` (#hex; #rrggbbaa also sets opacity)
- `color2`
- `rough`
- `metal`
- `scale`
- `seed`
- `wear`
- `opacity` / `alpha`
- `strength`
- `brush=linear|radial`

The shading is GGX with an analytic studio environment and Karis' environment BRDF. Patterns are
solid **object-space** value noise, so they need no UVs and stay attached to the part while it
rotates. The patterns are:

- brushed streaks, linear or radial (lathe rings)
- cast mottling and pits
- painted enamel with wear chips that show the bare metal (`color2`)
- wood grain
- rubber grain
- glass
- checker

Patterns feed derivative bump mapping (Mikkelsen 2010). They fade out with `fwidth` before they
can alias. A stable per-entity seed varies the pattern between identical parts.

## Primitive meshes

A primitive is used as `builtin:/prim/<name>[?k=v]`. The default variants are registered at
Startup; parametrised variants are generated and cached on first use.
`render.prims` lists the parameters:

| Name | Parameters (defaults) |
|---|---|
| `box` | `w=1 h=1 d=1 bevel=0.03` |
| `cylinder` | `r=0.5 h=1 seg=48 bevel=0.02` (along Z) |
| `sphere` | `r=0.5 seg=32` |
| `tube` | `r=0.5 inner=0.35 h=1 seg=48` |
| `gear` | `teeth=16 bore=0.08 t=0.2 hub=1` (outside diameter 1) |
| `plate` | `w=1 h=0.5 t=0.06 holes=4x2 hole_r=0.06` |
| `arrow` | `len=1 w=0.08 t=0.04` (flat, along +X) |
| `quad` | `w=1 h=1` (single-sided, faces +Z) |

All primitives are closed, outward-facing meshes. Unit tests check their volumes.

Any parameter value is safe: sizes are clamped (a tube's `r=0` becomes a 0.1 mm tube, a plate's
`hole_r` shrinks to fit its cells), and a generator panic would only fail that mesh. A primitive
over 200 000 triangles is refused with a hint (for example `plate?holes=256x256`: at most about
925 holes per plate) and shows up in `render.stats.missing`.

`render.stats.missing` lists (up to 8) visuals whose mesh is not drawn, with its `state`
(`loading`, or the error) and, for failed ones, a `hint`. For a file the hint names
`assets.info {"path": ...}` (how the path resolves, why it failed) and `assets.reload {"path":
...}` (load it again after fixing or adding the file; it is drawn from the next frame); for a
primitive it points at `render.prims`. `render.project` on such an entity fails with the same hint.

## API methods (domain `render`)

| Method | Kind | Summary |
|---|---|---|
| `render.camera` | mutates | Get or set the active camera; spawns one if none exists. `fit: true` frames all visible parts. Also accepts `entity`, `unfollow`. The whole edit is validated first (`far > near`, `fit` needs something visible on the camera's layers): a failed call spawns and changes nothing. |
| `render.settings` | mutates | Get or set `RenderSettings`; `reset: true` restores the defaults. Values are range-checked and errors carry a hint. |
| `render.debug` | mutates | Toggle overlays: `all`, `stats`, `aabbs`, `names`, `origins`, `lights`, `camera`, `physics`. `physics` draws the collider outlines and joints of `physics.debug_shapes` in every frame (light green dynamic, grey-green sleeping, blue fixed, orange kinematic, yellow sensors, magenta joints; circles show their rotation with a radius line), so bodies without a `render.Visual` can be seen. gv_render does not know physics: gv_engine's Frame system `engine.physics_overlay` (order -10) fills the `OverlayLines` runtime resource, which the extraction draws for that frame only (at most 262 144 lines; up to 4096 shapes). The outlines show the current tick while meshes are interpolated, so while running they can lead a mesh by up to one tick. |
| `render.stats` | read, host | Visuals, drawn, hidden, instances, batches, triangles, missing meshes (with state), material errors, camera, `extract_ms` and the GPU `RendererStatus`. |
| `render.screenshot` | **deferred** | `{width?, height?, path?, include_data?}`. Replies after the next rendered frame with `{width, height, mime, data?, data_omitted?, path?, bytes, tick, backend, hint?}`; `hint` is set when the frame drew no visual (why: no `render.Visual`, hidden, or missing meshes; and that `render.debug {"physics": true}` outlines the colliders). Fails immediately (`unsupported` with a hint) when no renderer is attached (nogpu), and with `bad_state` while the GPU context is lost. Sizes are 16..8192 (16..4096 in the browser, where the wasm heap is at most 2 GB and never shrinks); `path` must end in `.png`. At most 64 requests and two max-size shots' worth of pixels may wait at once; more are refused with "wait for the pending replies". PNGs over 8 MiB are never inlined (the control link carries 16 MiB per message): with a `path` the reply has `data_omitted` instead of `data`, without one the call fails with a hint to pass a path or ask for a smaller size. |
| `render.materials` | read | List presets and parameters, or validate `{key}`. |
| `render.prims` | read | List the primitives and their parameters. |
| `render.draw` | mutates | `{lines:[{a,b,color}], texts:[{pos,text,color}], seconds, clear}`: immediate-mode debug geometry (also used by physics and scripts). At most 100 000 items per call and 262 144 live lines / 4096 live texts in all: a call that would go over adds nothing and fails with a hint (`clear: true`, shorter `seconds`, fewer items). `render.stats` reports `debug_lines` / `debug_texts`. |
| `render.pick` | read, host | Which entity is under pixel (x, y)? Uses an exact ray/triangle test against the drawn meshes. |
| `render.project` | read, host | World points or entity origins → pixel coordinates (top-left origin), depth and on-screen flag. |

Every params struct has `deny_unknown_fields` and a JSON schema. Bad input returns a structured
`ApiError` with a hint, such as an unknown material id with the list of ids, or an msaa value
other than 1, 2, 4 or 8.

## Stages and system order

| Stage | System | Order | What |
|---|---|---|---|
| Startup | `render.prims` | 0 | Register the default primitive meshes in `Assets`. |
| PreTick | `render.capture_prev` | -1_000_000 | Copy every `core.Transform2D` before the tick mutates it. |
| PostRestore | `render.invalidate_prev` | 0 | Drop interpolation history after a load or restore (no lerp across a snapshot). |
| Frame | `render.extract` | 0 | World → `RenderFrame` (read-only on simulation state). |

Extraction works as follows:

- It draws `lerp(prev, current, app.alpha())`: position lerp, rotation along the short arc, and
  a snap for teleports over 4 m per tick. While the simulation is paused, alpha is 1, so agents
  see exactly the current state.
- It resolves the camera (follow, zoom) and the meshes (loading, failed and cooked meshes
  decoded per generation).
- It interns materials and sorts the instances: opaque first by (mesh, submesh, material), then
  transparent back to front. It then builds contiguous **batches**, each of which becomes one
  instanced draw.

## gv_gfx pipeline

**Contract.** gv_gfx exposes the following:

- `Gfx::new(&GfxDesc)`. It never panics; when shader creation fails, `error()` says why.
- `attach(&mut app)`
- `render_to_swapchain(&mut self, app, sg::Swapchain)`: begins and ends the passes and calls
  `sg::commit`.
- `render_offscreen(&mut self, app, w, h) -> Result<Image, String>`. Queued screenshots are
  completed even when this render fails; the failure stays in `RendererStatus.error` until a
  render succeeds.
- `fulfil_screenshots(app)`: completes queued screenshots without a main render (cheap when
  none are queued). gv_engine calls it every frame when headless rendering per frame is off
  (fast mode, or after a failed main render).
- `context_lost()`, and `set_context_lost_override(Option<bool>)` for tests.
- `shutdown()`
- `headless::{setup, shutdown}`. On macOS this is a bare `MTLCreateSystemDefaultDevice` with no
  window; on emscripten it is a WebGL2 context on `#canvas`.
- `Image::{to_png, from_png, save_png, compare, diff_image}`

**Per frame (`Renderer::draw`)**:

1. Upload new meshes. The cache is keyed by `(AssetId, generation)`, uses u32 indices, and
   evicts meshes unused for 600 frames. An empty mesh is never retried. When an upload fails
   for lack of buffers or GPU memory, the meshes not drawn this frame are freed and the upload
   is tried once more. If it still fails, it is retried after 60 frames, or sooner when
   eviction frees buffers. `gpu_failed_meshes` and `gpu_failed_transient` report this.
2. Write the per-instance data (3 model rows, tint, scale and seed; 80 bytes) and the debug
   lines into growable `write_transient` streams. Each batch binds the stream at an offset,
   because WebGL2 has no base_instance. A stream shrinks back to 64 KiB when a whole 600-frame
   window uses less than a quarter of it, for example after a burst of `render.draw` lines
   (`gpu_stream_bytes`).
3. **Shadow pass** (when shadows are on and a shadow-casting directional light exists). Depth
   only, `shadow_map_size`², slope bias. The light frustum is fitted to the casters plus their
   shadow reach on the backdrop, intersected with the camera footprint, and snapped to texels
   so the shadow does not shimmer.
4. **Main pass** (MSAA, depth): opaque batches, then the lit **backdrop** (receives shadows;
   fwidth grid lines), then transparent batches (premultiplied alpha, no depth write), then
   debug lines.
5. **Overlay**: sokol_debugtext labels (`names`, `render.draw` texts) projected into the frame,
   plus the stats text, all with a drop shadow. The text scale is about the target height / 600.
6. `sg::commit`.

**Shading** (one `scene.glsl`, compiled by `build.rs` with the pinned
`tools/bin/sokol-shdc -l metal_macos:glsl300es:wgsl -f sokol_rust`; `SOKOL_SHDC` overrides the
path):

- linear-light shading
- exposure, then Khronos PBR Neutral tone mapping
- vignette
- explicit sRGB encode into an RGBA8 target, with ordered dither

The shadow map uses hardware comparison sampling with 3×3 PCF.

**Readback**:

- **Metal**: blit the resolved image into a shared `MTLBuffer` on sokol's own command queue
  after `sg::commit`, then `waitUntilCompleted`. The whole frame is wrapped in an autorelease
  pool, because headless callers have no run loop.
- **WebGL2**: use a private READ framebuffer with `glReadPixels`, flip the rows, then
  `sg::reset_state_cache`.

The output is top-left-first RGBA8 (tested). The pixel buffer is reserved fallibly: when memory
runs out, the screenshot fails with an error instead of aborting the wasm runtime.

**Screenshots**: `fulfil_screenshots` runs after every `render_to_swapchain` or
`render_offscreen`, and every frame in headless runs that do not render per frame:

- It renders each queued request offscreen at the requested size. The size defaults to the
  last target size, scaled down to the size limit; if only one dimension is given, the aspect
  ratio is kept (`gv_render::settings::screenshot_size`).
- One call serves the first request, then further ones while their total stays within
  4096² pixels. The rest stay queued, in order, for the next frame. This bounds the memory peak.
- A screenshot reuses the main offscreen target when the size matches. Otherwise it renders
  into its own target, which is released after the frame's screenshots when it is larger than
  1920×1080. An 8192² target with 4x MSAA would otherwise pin about 2.25 GiB of GPU memory.
  `gpu_target_bytes` reports the targets held.
- It encodes a PNG and optionally writes it to `path` (directories are created and the path is
  canonicalized). PNGs over 8 MiB are not inlined (see `render.screenshot`).
- It completes the `ReplyToken`.

Errors also complete the token: an invalid size, an unwritable path, or a lost context, each
with a hint.

**GPU context loss (WebGL)**: every render call polls `emscripten_is_webgl_context_lost`.

- While the context is lost, nothing is drawn. `RendererStatus.context_lost` is true and
  `context_losses` counts losses. `render.screenshot` fails at once, and queued requests fail
  with the same `bad_state` error ("reload the page if it stays lost").
- When the browser restores the context, gv_gfx destroys its targets and renderer, runs
  `sg::shutdown` and then `sg::setup` with the same desc (`sg::query_desc`), and creates a new
  `Renderer`. Meshes are uploaded again on use.
- Natively contexts are never lost. The test override drives the same path on Metal.

### The UI layer

After the scene (and the debug overlay), gv_gfx draws the UI that gv_ui laid out this frame
(`gv_ui::UiDraw`: textured triangles in points with clip rects, and the textures they use — the
font atlas, uploaded only when it changes). The UI keeps its layout in points and is scaled
uniformly from the top-left to fit the target (`ui_fit`), so a screenshot at another size shows
the same UI, scaled. Its own shader (`ui` in `shaders/scene.glsl`), alpha blended, no depth.
The golden `tests/golden/ui.png` covers it. See [ui.md](ui.md).

## The start scene (mechanical showcase)

`core:/scenes/sandbox.scene.json` is the `core` package's start scene and the reference for what
the renderer is meant to show (the game binary boots the workshop instead; pass
`--scene=core:/scenes/sandbox.scene.json` to see this one). It is a working machine built from cooked SolidCraft part prefabs
(physics and verification: [physics.md "Showcase"](physics.md#showcase)).

![Showcase: brass z12 pinion driving a z32 gear, crank, beam con-rod and copper slider on an aluminium frame; loose parts on a wooden bench](../img/showcase_overview.png)

![Close-up of the gear mesh and the slider-crank](../img/showcase_mechanism.png)

- **All in data.** The scene holds:
  - a perspective `render.Camera` (`fov_y` 0.6, at [0, 0.17, 0.45], looking at [0, 0.1, 0]);
  - a warm directional key light with `cast_shadows` (intensity 3.2) and a cool fill light
    (0.9);
  - material presets per part (`pm/brass`, `pm/aluminium`, `pm/copper`, `pm/wood`,
    `pm/steel_*`);
  - `builtin:/prim/plate|box|cylinder` primitives for the perforated frame plate, the posts,
    axles and slider rails.

  Depth is ordered by `render.Visual.z`: the plate is at −6 mm, the gears at 0, the crank and
  slider at +5.5 mm, and the con-rod at +9.5 mm.
- **Centimetre scale.** The sandbox plugin (apps/gravivarg) calls
  `render.settings {"backdrop_z": -0.04, "grid_spacing": 0.05}` at startup. With the default
  backdrop, 0.6 m behind the parts, the shadows of 5 cm parts land far off-screen.
- **How the images were made:**
  - The overview is `cargo run -p gravivarg -- --scene=core:/scenes/sandbox.scene.json
    --mode=headless --ticks=600 --audio=off --screenshot=docs/img/showcase_overview.png`
    (1280×720).
  - The close-up is the same scene at tick 330 with the camera at [0.06, 0.2, 0.25] looking at
    [0.012, 0.12, 0]. It was rendered from a copy of the scene in a throwaway package:
    `--packages=packages,<dir> --scene=<pkg>:/scenes/<copy>.scene.json`.
- These images are documentation, not goldens. Pixel tests stay in gv_gfx. The machine's
  behaviour is tested through the API in `apps/gravivarg/tests/showcase.rs`.

## Determinism notes

- Only `render.Visual`, `render.Camera` and `render.Light` are simulation state. They are
  serialized and hashed like every component.
  - The golden state hash of a fixed render scene is `cdfdb9b7c84cc3af`. It is identical on
    native and wasm32-emscripten (`golden_state_hash_of_render_components`).
- Extraction never writes components. Settings, debug toggles, camera matrices, interpolation
  and everything on the GPU are runtime-only and cannot change the simulation.
- `render.camera`, `render.settings`, `render.debug` and `render.draw` are marked `mutates` only
  because they change runtime state. `render.camera` with a new camera entity does spawn a
  component, so it is recorded like any other mutation.
- Pixels are not part of the determinism contract. Golden images use a tolerance.

## Measured performance

These numbers are for Apple Silicon (Metal), release build, `cargo run --release -p gv_gfx
--example shot -- --bench 50`. A frame is the full render plus readback, measured synchronously,
so it is an upper bound on GPU time.

| Scene / size | median | min | notes |
|---|---|---|---|
| showcase (12 visuals), 1280×720, MSAA 4 | 1.02 ms | 0.79 ms | 24 draw calls; extraction 0.007 ms |
| showcase, 320×240 | 1.13 ms | 0.57 ms | |
| showcase, 1920×1080 | 5.44 ms | 1.75 ms | |
| + 2 000 parts (`--many 2000`), 1280×720 | 4.27 ms | | 56 draw calls (16 mesh×material batches); extraction 1.24 ms |
| + 10 000 parts, 1280×720 | 10.3 ms | | extraction 3.96 ms |

The first frame takes about 7 ms in release, including pipeline creation, and about 200 ms in a
debug build, including shader compilation. The cost of PNG encoding is reported separately as
`screenshot_ms`.

**Screenshots in dev builds.** The PNG encoder (png's `Writer` and its deflate compressor) is
generic code, so it is compiled into gv_gfx at gv_gfx's opt-level, not with the dependencies'
opt-level 3. At the dev default (0) it was ~85% of a `render.screenshot`, so the workspace
`Cargo.toml` builds gv_gfx at opt-level 2 in dev (`[profile.dev.package.gv_gfx]`). Measured with
`cargo run -p gv_gfx --example shot -- --bench 25` (dev build, showcase, 1280×720, medians, on a
heavily loaded machine, so only the ratios matter):

| dev build | whole `render.screenshot` | PNG encode (1011 KiB) | render + readback | base64 |
|---|---|---|---|---|
| gv_gfx at opt-level 0 (before) | 415-538 ms | 356-464 ms | 34-40 ms | 0.5-0.8 ms |
| gv_gfx at opt-level 2 | 18-33 ms | 17-29 ms | 1.6-7.5 ms | 0.4-0.5 ms |

PNG encoding (fast compression) is still most of a large screenshot; the readback and the
base64 step are minor.

## Tests

- **`cargo test -p gv_render`** (also `cargo wtest -p gv_render`) has 11 unit tests and 25
  integration tests. They cover:
  - batching by mesh and material
  - missing meshes and bad materials are reported (no panic)
  - cooked `.gvmesh` decoding
  - interpolation with alpha, pause and restore
  - short-arc lerp and teleport snap
  - camera matrices (perspective and ortho)
  - follow
  - camera API fit and errors
  - the settings, debug, draw, materials and prims API
  - deferred screenshot without a renderer
  - pick and project
  - light limits and the default rig
  - showcase extraction
  - the golden state hash
  - schemas
  - primitive validity and volumes
  - material key parsing
  - boundary primitive parameters never panic, and the triangle budget
  - bounded caches: generated primitives evicted and LRU-limited, decoded cooked meshes (one
    generation, within a byte budget), material table, debug items, the screenshot queue
  - failed meshes carry a hint (`assets.reload` / `assets.info`, `render.prims`)
  - the `physics` toggle, `OverlayLines` drawn for one frame, and the empty-picture hint
  - a failed `render.camera` call leaves no trace
- **`cargo test -p gv_gfx`** (macOS GPU) has 3 unit tests (PNG round trip, screenshots per
  frame, the inline PNG limit; these also run under `cargo wtest`) and 14 GPU tests. They
  cover:
  - the golden images `showcase`, `primitives` (every preset plus the fallback) and
    `debug_overlay`. These are 320×240 renders compared to `crates/gv_gfx/tests/golden/*.png`
    with a per-channel tolerance of 8 and at most 1% mismatched pixels. The showcase test also
    checks that two renders are identical.
    - On a mismatch the test writes `target/golden-out/<name>.actual.png` and `.diff.png`.
    - A missing golden fails the test (it is never created silently): the render is written to
      `target/golden-out/<name>.actual.png` and the message gives the command that creates it.
    - `GV_UPDATE_GOLDEN=1 cargo test -p gv_gfx` rewrites (or creates) the goldens; look at them
      before committing.
  - readback orientation and exact clear colour
  - screenshot requests completed after a render: base64 data, a path, and an error with a hint
  - a missing golden fails unless `GV_UPDATE_GOLDEN=1` (on temp files)
  - a screenshot of a frame that drew nothing carries a hint naming `render.debug {"physics": true}`
  - mesh generation bump re-upload and size validation
  - rendering without `RenderPlugin`
  - a failed main render still completes screenshots; large screenshot targets are released
  - uploads that failed while the buffer pool was full are retried; streams shrink after a burst
  - context loss and restore (via the override): screenshots fail with the context error, and
    the rebuilt renderer draws the same picture
- **`cargo build --target wasm32-unknown-emscripten -p gv_gfx`** and `cargo wtest -p gv_gfx`
  (the GPU tests are cfg'd to macOS).
- Manual check: `cargo run -p gv_gfx --example shot -- --out /tmp/x.png`. Options:
  - `--debug`
  - `--stats`
  - `--ortho`
  - `--camera '<json>'`
  - `--settings '<json>'`
  - `--debug-flags '<json>'`
  - `--no-shadows`
  - `--msaa N`
  - `--bench N` (render + readback, then the `render.screenshot` path: PNG, base64, whole request)
  - `--many N`

## Known limits

- **WebGL2 is compile-checked only.** The WebGL2 path, including GL readback, has not yet been
  run in a browser (`cargo xtask web --smoke` will cover it). Golden images are macOS-only.
- **Lighting and shadows:**
  - One shadow cascade, fitted per render target. Very large scenes trade shadow resolution
    for coverage.
  - Up to 2 directional lights and 4 point lights; point lights cast no shadows.
  - No SSAO; contact darkening comes only from shadows and the environment.
- **Materials:**
  - Brushed metals use isotropic GGX with a streak pattern, not true anisotropy.
  - Glass is premultiplied alpha with Fresnel; it has no refraction or tinted transmission.
- **Text and output format:**
  - Debug text is ASCII-only sokol_debugtext (8×8 font, integer scale).
  - Output is sRGB-encoded in the shader into an RGBA8 (UNORM) target; no sRGB framebuffer
    formats are used.
- **Resources and limits:**
  - GPU mesh eviction is based on frame count (600 frames unused). There is no GPU memory
    budget; the CPU-side generated primitives have one (64 MiB).
  - MSAA 8 is accepted by the API but clamped to 4 by the offscreen target.
  - The maximum offscreen size is 8192² (`--width`/`--height` are limited to it at startup);
    screenshots are limited to 4096² in the browser.
- **Windowed screenshots** re-render offscreen after the swapchain frame (one extra
  `sg::commit` per request).
