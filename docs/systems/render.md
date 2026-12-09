# Rendering: gv_render + gv_gfx

## Purpose

Draw the 2.5D mechanical world: CAD meshes on the XY physics plane with depth `z`, shaded with
**procedural materials** (no textures, no UVs), lit by a studio rig with soft shadows on a
backdrop wall, plus small **unlit sprites** (dots, puffs, sparks) for effects. Agents can see
the result as PNG screenshots and can ask what is on screen.

The work is split into two crates:

- **gv_render** (no GPU; native and wasm, fully unit-testable). It holds the components,
  material keys, primitive meshes, the sprite source, the Frame-stage extraction to a
  plain-data `RenderFrame`, interpolation and the `render.*` API.
- **gv_gfx** (sokol_gfx: Metal natively, WebGL2 on the web). It holds the GPU mesh cache,
  instanced draws, shaders, shadow map, MSAA, the sprite draw, debug overlay, offscreen
  render, CPU readback and PNG. It also fulfils the deferred `render.screenshot` requests.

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
| `RendererStatus` | Written by gv_gfx: `active`, `backend`, `width`, `height`, `frames`, `draw_calls`, `triangles`, `gpu_meshes`, `gpu_mesh_bytes`, `gpu_failed_meshes`, `sprites` (sprites its last frame drew), `gpu_failed_transient` (uploads that failed for lack of buffers/memory; retried), `gpu_stream_bytes`, `gpu_target_bytes`, `render_ms`, `screenshot_ms`, `error` (why the last per-frame render failed; null once one succeeds), `context_lost`, `context_losses` |
| `ScreenshotQueue` | Pending `ScreenshotRequest {token, width, height, path, include_data}` (bounded, see `render.screenshot`) |
| `DebugDraw` | Timed debug lines, texts and sprites (wall-clock expiry; what a tick drew for "one frame" lives until the next tick). At most 262 144 live lines, 4096 texts and 16 384 sprites; more (and invalid sprites) are dropped and counted in `dropped` |
| `Sprites` | The sprites of the coming frame, fed anew for every frame by Frame systems (see [Sprites](#sprites-unlit)); `dropped_total`, `invalid_total` |
| `MaterialTable` | Interned material keys → `MaterialParams` (dense `MaterialId`). Rebuilt from scratch past 4096 distinct keys (valid + invalid), so a script animating `tint` cannot grow it forever |
| `MeshResolver` | Path → `AssetId`, decoded cooked `.gvmesh` cached per generation, generates `builtin:/prim/...` variants on first use. Bounded: entries unused for 600 extractions are dropped (generated primitives leave `Assets` too and are regenerated on demand); generated primitives are kept within 64 MiB, least recently used first. Decoded cooked meshes keep only the current generation (a reload replaces the entry) and are kept within `decoded_budget` (128 MiB), least recently used first (meshes drawn this frame are never dropped; a dropped one is decoded again from `Assets` when next drawn). `render.stats` reports `stats.mesh_cache {paths, generated, generated_bytes, decoded, decoded_bytes}` |
| `PrevTransforms` | `core.Transform2D` captured at the start of the last tick (for interpolation) |
| `RenderFrame` | Extraction output: camera, meshes, sorted instances, batches, material snapshot, lights, bounds, settings, `sprites` (their own list, sorted back to front, in the GPU layout), debug lines and texts, `FrameStats` |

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

## Sprites (unlit)

Small flat marks for effects and markers: sparks, dust, smoke, chips, glows. A sprite is one
quad whose shape is computed in the fragment shader (no textures). It is not lit, casts and
receives no shadow, and goes through the same exposure, tone map, vignette and dither as the
lit surfaces. Sprites are **presentation, never state**: nothing of them is a component or a
resource of the world, nothing of them is saved, and the state hash is the same with and
without them, with frames or without (test
`the_state_hash_is_the_same_with_and_without_sprites`). This part of the engine knows nothing
about effects, particles or the game: it draws what it is given.

**A sprite** (`gv_render::Sprite`; `render.draw` takes the same fields as JSON):

| Field | Range | Meaning |
|---|---|---|
| `pos` | finite, each coordinate within ±1e6 m | Centre in the world. |
| `half_length`, `half_width` | 0..1000 m | Half sizes. Zero is valid: a sprite without area draws nothing. In `render.draw`, `half_width` defaults to `half_length` (a round sprite). |
| `axis` | optional `[x, y]`: finite, not zero, any length | A direction in the world's XY plane that the length runs along (streaks, beams); the quad turns about this axis to face the eye. Without it the sprite faces the camera: it lies in the plane of the picture with its length along the picture's x, and has no roll. |
| `shape` | `dot` (default), `puff`, `spark` | See below. |
| `color` | linear RGBA: rgb 0..16, a 0..1 (default white) | rgb above 1 is brighter than white and saturates through the tone map. |
| `blend` | `alpha` (default), `add` | See below. |
| `layer` | 0..31 (default 0) | Render layer: a camera draws the sprites whose layer is in its `layers` mask, exactly as for `render.Visual`; the others are counted as `hidden`. |

**The shapes, as they look** (the golden `tests/golden/sprites.png` shows all of them):

- **`dot`**: a disc of one flat colour. Its edge is a ramp one pixel wide, centred on the rim, at
  any size and zoom. When the half sizes differ it is a capsule along the length: round
  ends, never corners. A long thin dot with an axis is a beam with round caps.
- **`puff`**: round (a capsule when the half sizes differ), full in the middle and falling off as
  `(1 - d²)²` to nothing at the rim, where it has no slope: a soft blob with no ring and no
  visible quad. Overlapping puffs read as smoke.
- **`spark`**: a streak with its head at the +axis end. It is brightest on its centre line near
  the head, whose end is round; towards the tail it narrows (to 40 % of its width) and fades
  (`t^1.5`) to nothing at the tip; towards its sides it fades like a puff. It reads as a small
  comet. With rgb well above 1 its core is white-hot and only the rim and the tail show the
  colour.

Nothing is drawn smaller than a pixel or two. A sprite below that size (a dot under one pixel
across, a puff or spark under two) is drawn at that size and fainter by the ratio of the
areas, so it neither vanishes nor flickers while it moves between pixels (measured with
additive sprites whose half width is a fifth of a pixel: the light of a dot changes by a
factor of 1.30 within a pixel, of a puff by 1.12, of a spark by 1.45; most of it is the tone
map's toe).

**Blending.** The target holds finished (tone-mapped, sRGB-encoded) colours. Both blends are
one premultiplied blend state (`One, OneMinusSrcAlpha`), so all sprites are one pipeline and one
draw in one sorted order:

- **`alpha`** writes `finish(rgb) × c, c` with the coverage `c = shape × a`: the sprite's finished
  colour covers what is behind it. A sprite of the colour behind it is invisible, half
  transparent black halves the picture's values, and a soft edge has neither a dark nor a
  bright halo.
- **`add`** writes `finish(rgb × a × shape), 0`: it adds its light and covers nothing. The light
  fades before the tone map, so a strong sprite (rgb 8) is white in its core and its own
  colour towards the rim, two dim ones add up, and a sprite thinner than a pixel stays bright
  when it is strong. Over a bright surface it saturates to white. Light below about 0.08
  fades faster than linearly (the tone map's toe, as for any dim surface).
- Alpha 0 draws nothing in either blend.

**Order and depth.** The frame's sprites are one list, sorted back to front by the depth of
their centres along the view direction. Sprites at the same depth keep their order: the
feeders in feeding order, then `render.draw`'s in the order they were submitted (a later one is
on top). The same input gives the same list, bit for bit. Sprites are tested against the depth
of the lit scene (opaque parts and the backdrop) and write none; they are drawn after the
translucent batches and before the debug lines.

**A sprite belongs to the plane of its centre** (z = `pos[2]`, parallel to the faces of the
parts: its depth layer). The quad faces the eye, so with a camera that looks at the layers
at an angle one side of it dips behind that plane; tested at its own depth, a sprite half a
millimetre in front of a part's face was cut by the face along a straight line (the
workshop's camera looks 5 degrees down: the glow of an arc on a part was a half disc). So
every corner is tested at the depth of the point where its line of sight meets the plane:
a sprite is hidden by what is in front of its plane and by nothing else, pixel by pixel, in
perspective and orthographic (`a_sprite_is_hidden_by_what_is_in_front_of_its_layer_and_by_nothing_else`,
gv_gfx: half a millimetre in front of a face it is whole, half a millimetre behind it is
hidden, looking straight on and 5 and 20 degrees down). A camera that sees the layers edge
on has no such point: from 37 degrees off straight on the depth goes over to the quad's
own, which it is from 60 degrees on.

**The source and its feeders.** The `Sprites` runtime resource holds the sprites of the coming
frame. A feeder (a particle system, a marker system) gives its sprites again in every frame,
from a `Frame` system that runs before `render.extract` (order < 0), under its own name (the
game's particles are the feeder `effect`, from `effect.particles` at order -10: effect.md,
"Particles"):

```rust
app.add_system(Stage::Frame, "mygame.sparks", -10, |app| {
    let mut sprites = app.world.runtime_or_default::<Sprites>();
    let mut feed = sprites.feed("mygame.sparks");
    feed.push(Sprite { pos: [x, y, 0.004], half_length: 0.003, half_width: 0.0005, axis: Some([vx, vy]),
                       shape: SpriteShape::Spark, color: [8.0, 4.0, 1.0, 1.0], blend: SpriteBlend::Add, layer: 0 });
});
```

Feeding only appends, so several feeders in one frame never wipe each other's sprites. Nobody
clears the list by hand; the frame boundary does it:

1. `render.extract` begins: a list that the last frame drew and nobody has fed since is emptied.
2. The frame takes what is there.
3. The list is marked as drawn. The first sprite fed after that starts a new list.

So a sprite is drawn in exactly one frame, the sprites of a feeder that stopped feeding are
gone from the next frame on (whether or not others still feed), and between two frames the
resource still holds what the last frame drew. `render.stats`, `render.pick` and
`render.project` extract afresh and neither consume the list nor mark it. A sprite fed outside
the Frame stage is drawn once, in the next frame. Do not feed from tick systems: a frame can
hold no tick or several.

**`render.draw {sprites}`** keeps its sprites in `DebugDraw` with the lifetime rule of its
lines and texts: `seconds` of real time (0 = the next rendered frame only), `clear: true`
removes them. Called inside a tick (a script's hook, a game system) it follows the rule of
[render.draw inside a tick](#renderdraw-inside-a-tick). The extraction adds the live ones to
the frame after the fed ones (feeder name `render.draw`). Every sprite of a call is checked
before anything of the call is kept: a non-finite or out-of-range value fails the whole call
with `sprites[i].<field> <rule>`, a hint, and `data {index, field, got}`. Numbers too large for
an f32 (`1e39`) count as non-finite.

**Limits and counters.** A frame holds at most `MAX_SPRITES` = 16 384 sprites: the live
`render.draw` sprites take their room first, what the feeders gave fills the rest in feeding
order, and the excess is dropped and counted. A fed sprite that is non-finite or out of range
is dropped and counted as invalid; it is never drawn and nothing panics. `render.draw` holds
at most 16 384 live sprites and takes at most 100 000 items (lines + texts + sprites) per
call; a call over either adds nothing (inside a tick: what does not fit is dropped and
counted in `debug_dropped`). `render.stats` reports:

- `stats.sprites {drawn, hidden, dropped, invalid, max, feeders: [{name, fed, dropped, invalid}]}`
  for the frame, and `stats.debug_sprites` (live `render.draw` sprites)
- `sprites_total {dropped, invalid}` since startup
- `debug_dropped`: `render.draw` items dropped since startup because the limit was live
- `renderer.sprites`: what the GPU side drew in its last frame

The perf gauge `render.sprites` follows the count per frame.

**What does not know sprites:** the scene bounds (`RenderFrame.bounds`), the automatic camera
and `render.camera {fit: true}`, the shadow map, `render.pick` and `render.project`. A frame
that has sprites and no visual is not an "empty picture" for the screenshot hint.

**The GPU layout** is `gv_render::SpriteInstance`: `#[repr(C)]`, `SPRITE_FLOATS` = 12 floats
(48 bytes), three `vec4` instance attributes. `RenderFrame.sprites` is a `Vec<SpriteInstance>`
that gv_gfx uploads as it is.

| Attribute | Content |
|---|---|
| `sp_a` | `pos.xyz`, `half_length` |
| `sp_b` | `axis.xy` (unit; `(0, 0)` = face the camera), `half_width`, shape (0 dot, 1 puff, 2 spark) |
| `sp_c` | additive: `r·a, g·a, b·a, 0`; alpha blended: `r, g, b, a` with a > 0 (the shader tells the blends apart by the alpha) |

**Drawing (gv_gfx).** One program (`sprite` in `shaders/scene.glsl`), one pipeline, one draw
call of 6 vertices × n instances. The quad's corners come from the vertex index, as the
backdrop's do; the only buffer is the per-instance stream `gv.sprites` (a `write_transient`
stream like the instance stream; it shrinks again after a burst). The vertex shader sizes the
quad (minimum size; a margin of half a pixel, a whole one for a dot, so that no pixel the
shape touches is cut by the quad's edge: multisampling would dim it by its sample pattern,
differently on every backend); the fragment shader computes the shape from the quad's local
coordinates. The pipeline and the buffer are created by the first frame that has sprites.
The shader is compiled at startup with the others, so the first spark does not hitch and a
compile failure shows in `Gfx::error()`. A frame without sprites makes no sprite draw call,
uploads nothing and looks exactly as before (test
`no_sprites_cost_nothing_and_leave_nothing`).

## API methods (domain `render`)

| Method | Kind | Summary |
|---|---|---|
| `render.camera` | mutates | Get or set the active camera; spawns one if none exists. `fit: true` frames all visible parts. Also accepts `entity`, `unfollow`. The whole edit is validated first (`far > near`, `fit` needs something visible on the camera's layers): a failed call spawns and changes nothing. |
| `render.settings` | mutates | Get or set `RenderSettings`; `reset: true` restores the defaults. Values are range-checked and errors carry a hint. |
| `render.debug` | mutates | Toggle overlays: `all`, `stats`, `aabbs`, `names`, `origins`, `lights`, `camera`, `physics`. `physics` draws the collider outlines and joints of `physics.debug_shapes` in every frame (light green dynamic, grey-green sleeping, blue fixed, orange kinematic, yellow sensors, magenta joints; circles show their rotation with a radius line), so bodies without a `render.Visual` can be seen. gv_render does not know physics: gv_engine's Frame system `engine.physics_overlay` (order -10) fills the `OverlayLines` runtime resource, which the extraction draws for that frame only (at most 262 144 lines; up to 4096 shapes). The outlines show the current tick while meshes are interpolated, so while running they can lead a mesh by up to one tick. |
| `render.stats` | read, host | Visuals, drawn, hidden, instances, batches, triangles, the frame's sprites (`stats.sprites`: drawn, hidden, dropped, invalid, per feeder; `sprites_total` since startup), missing meshes (with state), material errors, camera, `extract_ms` and the GPU `RendererStatus`. The result is declared (`StatsResult`): `frame`, `tick`, `alpha`, `auto_camera`, `camera`, `bounds`, `stats`, `sprites_total`, `debug_dropped`, `lights`, `renderer`, `hint`. |
| `render.screenshot` | **deferred** | `{width?, height?, path?, include_data?}`. Replies after the next rendered frame with `{width, height, mime, data?, data_omitted?, path?, bytes, tick, backend, hint?}`; `hint` is set when the frame drew no visual (why: no `render.Visual`, hidden, or missing meshes; and that `render.debug {"physics": true}` outlines the colliders). Fails immediately (`unsupported` with a hint) when no renderer is attached (nogpu), and with `bad_state` while the GPU context is lost. Sizes are 16..8192 (16..4096 in the browser, where the wasm heap is at most 2 GB and never shrinks); `path` must end in `.png`. At most 64 requests and two max-size shots' worth of pixels may wait at once; more are refused with "wait for the pending replies". PNGs over 8 MiB are never inlined (the control link carries 16 MiB per message): with a `path` the reply has `data_omitted` instead of `data`, without one the call fails with a hint to pass a path or ask for a smaller size. |
| `render.materials` | read | List presets and parameters, or validate `{key}`. |
| `render.prims` | read | List the primitives and their parameters. |
| `render.draw` | mutates | `{lines:[{a,b,color}], texts:[{pos,text,color}], sprites:[{pos, half_length, half_width?, axis?, shape?, color?, blend?, layer?}], seconds, clear}`: immediate-mode debug geometry (also used by physics and scripts) and unlit sprites (fields and ranges: [Sprites](#sprites-unlit)). At most 100 000 items per call and 262 144 live lines / 4096 live texts / 16 384 live sprites in all: a call that would go over adds nothing and fails with a hint (`clear: true`, shorter `seconds`, fewer items). An invalid sprite fails the whole call and names `sprites[i].<field>`. The reply (`DrawResult`) has `lines`, `texts`, `sprites` (of this call), `total_*` (live now) and `max_*`; `render.stats` reports `debug_lines` / `debug_texts` / `debug_sprites`. Inside a tick the rule is another: [render.draw inside a tick](#renderdraw-inside-a-tick). |
| `render.pick` | read, host | Which entity is under pixel (x, y)? Uses an exact ray/triangle test against the drawn meshes. |
| `render.project` | read, host | World points or entity origins → pixel coordinates (top-left origin), depth and on-screen flag. |

Every params struct has `deny_unknown_fields` and a JSON schema. Bad input returns a structured
`ApiError` with a hint, such as an unknown material id with the list of ids, or an msaa value
other than 1, 2, 4 or 8.

### render.draw inside a tick

Simulation code may draw: a script's `on_tick` marks a target, a game system outlines what
it found. What is live in `DebugDraw` is presentation: it depends on how many frames ran
(a frame expires items; `--mode=nogpu --ticks=N` runs none), and no tick may see that. So a
call made while a tick runs (PreTick, Tick, PostTick) answers from itself alone:

- **The reply has no totals**: `{lines, texts, sprites, max_lines, max_texts, max_sprites}`,
  the same with a frame after every tick and with none.
- **It is never refused for what is live.** Items that do not fit are dropped and counted
  (`render.stats.debug_dropped`). A call with more texts or sprites than can ever be live
  is refused, whatever is live. (Before: 200 ticks without a frame of a hook that drew 100
  sprites for "one frame" filled the 16 384, the 164th call failed, and the script was
  switched off: the state differed from that of the same ticks with frames.)
- **`seconds: 0` means until the next tick.** What a tick drew for "one frame" is in every
  picture of the world as that tick left it, however many frames show it (none, one, or
  many while paused), and goes when a later tick draws or the world has moved on a tick.
  So a hook that draws in every tick shows one set of marks, and nothing piles up while no
  frame runs. `seconds` over 0 is real time, as between ticks.

Between ticks (an agent, the control plane, a Frame system) nothing changed: totals in the
reply, a call that would go over a limit adds nothing and fails with a hint.
(`render_draw_inside_a_tick_does_not_see_the_frames`,
`render_draw_inside_a_tick_drops_what_does_not_fit`, tests/sprites.rs; the game's
`a_script_that_draws_sprites_lives_with_and_without_frames`.)

## Stages and system order

| Stage | System | Order | What |
|---|---|---|---|
| Startup | `render.prims` | 0 | Register the default primitive meshes in `Assets`. |
| PreTick | `render.capture_prev` | -1_000_000 | Copy every `core.Transform2D` before the tick mutates it. |
| PostRestore | `render.invalidate_prev` | 0 | Drop interpolation history after a load or restore (no lerp across a snapshot). |
| Frame | `render.extract` | 0 | World → `RenderFrame` (read-only on simulation state). It is also the sprites' frame boundary: feeders are Frame systems with an order below 0. |

Extraction works as follows:

- It draws `lerp(prev, current, app.alpha())`: position lerp, rotation along the short arc, and
  a snap for teleports over 4 m per tick. While the simulation is paused, alpha is 1, so agents
  see exactly the current state.
- It resolves the camera (follow, zoom) and the meshes (loading, failed and cooked meshes
  decoded per generation).
- It interns materials and sorts the instances: opaque first by (mesh, submesh, material), then
  transparent back to front. It then builds contiguous **batches**, each of which becomes one
  instanced draw.
- It takes the frame's sprites (fed ones and `render.draw`'s) that the camera's layers show,
  at most 16 384, and sorts them back to front with stable ties ([Sprites](#sprites-unlit)).
- `gv_render::extract::drawn_pose(world, entity, alpha)` is the pose it draws an entity at
  (between its pose a tick ago and now; its pose now at alpha 1 and for an entity that was
  not there a tick ago). A feeder that puts a sprite on an entity uses it, so the sprite is
  on the part in every frame, between ticks too (the game's arc glow).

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
2. Write the per-instance data (3 model rows, tint, scale and seed; 80 bytes), the sprites (48
   bytes each, when there are any) and the debug lines into growable `write_transient` streams. Each batch binds the stream at an offset,
   because WebGL2 has no base_instance. A stream shrinks back to 64 KiB when a whole 600-frame
   window uses less than a quarter of it, for example after a burst of `render.draw` lines
   (`gpu_stream_bytes`).
3. **Shadow pass** (when shadows are on and a shadow-casting directional light exists). Depth
   only, `shadow_map_size`², slope bias. The light frustum is fitted to the casters plus their
   shadow reach on the backdrop, intersected with the camera footprint, and snapped to texels
   so the shadow does not shimmer.
4. **Main pass** (MSAA, depth): opaque batches, then the lit **backdrop** (receives shadows;
   fwidth grid lines), then transparent batches (premultiplied alpha, no depth write), then
   the sprites (one instanced draw, depth tested, no depth write; nothing when the frame has
   none), then debug lines.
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

**Sprites.** Measured the same way on the sprite test card (`shot --sprites N` / `--puffs N`
feed N sprites in every frame from a Frame system; `--bench 200`, six runs each, 1280×720,
MSAA 4, release). The machine was busy with other builds (load average 10 to 70), so the
ranges are those of the six medians and the six minima, a run or two beside them left out
where said. "Frame" is render plus readback of the whole picture; "extraction" is the whole
frame's extraction (`extract_ms`).

| Sprites | frame median | frame min | extraction median | draw calls |
|---|---|---|---|---|
| none (the card's 4 parts) | 0.80-0.88 ms (one run 1.10) | 0.70-0.76 ms (one run 0.89) | 0.003-0.005 ms | 9 |
| 1 000 small (a third each: dots of 1-3 mm, puffs of 1.5-4.5 mm, additive sparks 3-9 mm long) | 0.80-0.96 ms | 0.73-0.77 ms | 0.020-0.025 ms | 10 |
| 4 096 small | 0.86-0.97 ms | 0.75-0.80 ms | 0.084-0.087 ms | 10 |
| 16 384 small (the most a frame holds) | 1.03-1.14 ms | 0.91-0.95 ms | 0.35-0.37 ms | 10 |
| 4 096 large overlapping puffs (4 cm each: 1.2 % of the picture, 48 pictures of overdraw) | 3.43-3.64 ms | 3.20-3.29 ms | 0.096-0.104 ms | 10 |

- Extraction costs about 22 ns per sprite (layer test, depth, sort, conversion).
- Small sprites cost about 0.015 ms per thousand to draw; what costs is the area: the large
  puffs add 2.7 ms for quads of 45 million pixels in all (34 million inside the puffs).
- The first frame with sprites creates the pipeline and the buffer: 5.4-6.2 ms with 1 000 or
  4 096 small sprites against 5.0-5.8 ms without, 7.0-8.8 ms with 16 384, 10-15 ms with the
  large puffs.
- Without sprites nothing changed. The showcase at 1280×720, the binary from before this code
  and the new one run alternately, eight runs each: median 0.84-0.99 ms (one run 1.33) and
  0.83-0.93 ms (two runs at 1.35 and 1.38 while the load average passed 40), min 0.74-0.80 ms
  and 0.74-0.79 ms (the same two runs 0.86 and 1.15), first frame 5.5-6.5 ms (one 13.2) and
  5.8-6.4 ms (one 8.3), extraction 0.007-0.017 ms and 0.005-0.014 ms, 24 draw calls both. The
  whole process (start, one 64×64 picture, exit; two sets of twelve runs): medians 71.3 and
  75.5 ms before, 71.7 and 75.9 ms now (fastest 61.0 and 61.4 ms), which includes the sprite
  shader compiled at startup.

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

- **`cargo test -p gv_render`** (also `cargo wtest -p gv_render`) has 14 unit tests, 26
  integration tests (`tests/render.rs`) and 14 sprite tests (`tests/sprites.rs`). They cover:
  - batching by mesh and material
  - missing meshes and bad materials are reported (no panic)
  - cooked `.gvmesh` decoding
  - interpolation with alpha, pause and restore; `drawn_pose` is the pose the frame draws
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
  - sprites (no GPU): back to front with stable ties and the same list for the same input; the
    12-float layout; the frame limit and the counters (per feeder, per frame, since startup);
    two feeders in one frame, a feeder that stops, a list never drawn twice; layer masks;
    bounds, the automatic camera and `render.pick` ignore them; `render.draw {sprites}`
    (defaults, lifetime, `clear`, limits); hostile input (non-finite, f32 overflow, out of
    range, zero axis, unknown fields and shapes) is refused whole with a hint that names the
    field; the documented schema and a working example; a fresh extraction consumes nothing;
    the state hash and the snapshot are the same with and without sprites; `render.draw`
    inside a tick (no totals, never refused for what is live, one frame is until the next
    tick, the same with and without frames)
- **`cargo test -p gv_gfx`** (macOS GPU) has 3 unit tests (PNG round trip, screenshots per
  frame, the inline PNG limit; these also run under `cargo wtest`) and 25 GPU tests. They
  cover:
  - the golden images `showcase`, `primitives` (every preset plus the fallback),
    `debug_overlay`, `ui` and `sprites` (the sprite test card,
    `gv_render::demo::spawn_sprite_card`: lit parts on three depth layers with sprites of
    every shape in both blends in front of, behind and between them, an additive glow of rgb 8,
    overlapping alpha dots submitted out of order, streaks at twelve angles, dots down to a
    fifth of a pixel and a puff over a quarter of the picture; rendered twice, identical). These are 320×240 renders compared to `crates/gv_gfx/tests/golden/*.png`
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
  - sprites, pixel by pixel on a flat picture where a pixel is a millimetre: the shapes (disc
    with a one-pixel edge and no corners, the puff's falloff, the spark along its axis at
    several angles, capsules); the dot's edge is the shader's ramp at MSAA 4 and 1 (the quad
    reaches far enough that multisampling does not dim it); blending and order (the nearer
    alpha sprite covers whatever the submission order, ties by order, additive sprites add up
    and commute, one order for both blends); the depth test against a lit box, no depth
    written (a debug line behind a sprite still shows); a sprite is hidden by what is in
    front of the plane of its centre and by nothing else, at three camera angles and in
    both projections; sprites thinner than a pixel neither
    vanish nor light a pixel fully; a sprite without area draws nothing; huge sprites,
    sprites at and behind the eye; a billboard
    stays round from the side; a frame without sprites makes the same draw calls and the same
    picture as before sprites were ever drawn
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
  - `--sprite-card` (the sprite test card instead of the showcase), `--draw '<render.draw JSON>'`
  - `--sprites N` / `--puffs N` (the card with N small sprites / N large puffs fed every frame)
  - an unknown argument is an error (exit code 2), so a mistyped option cannot silently time
    the default scene

## Known limits

- **Golden images are Metal-only.** The WebGL2 path, GL readback included, runs in headless
  Chrome (`cargo xtask web --smoke`, gv-mcp `engine_launch {mode: "web"}`), but no test
  compares its pictures with a golden: those are rendered on macOS (Metal) alone.
- **Lighting and shadows:**
  - One shadow cascade, fitted per render target. Very large scenes trade shadow resolution
    for coverage.
  - Up to 2 directional lights and 4 point lights; point lights cast no shadows.
  - No SSAO; contact darkening comes only from shadows and the environment.
- **Materials:**
  - Brushed metals use isotropic GGX with a streak pattern, not true anisotropy.
  - Glass is premultiplied alpha with Fresnel; it has no refraction or tinted transmission.
- **Sprites:**
  - They are not soft particles: where a sprite's plane passes through a part, the part
    cuts it with a hard edge. A sprite in front of a face is whole at any camera up to 37
    degrees off straight on ([Sprites](#sprites-unlit), "A sprite belongs to the plane of
    its centre"); a camera that sees the layers more nearly edge on than 60 degrees tests
    the quad's own depth again, and a surface the quad dips into cuts it.
  - Surfaces that are not parallel to the layers (a ramp seen from the side, the bench's
    top) meet a sprite's plane along a line, and the sprite ends there.
  - They are drawn after all translucent parts, so a sprite behind a pane of glass is drawn
    over the pane. They are sorted by their centres only: large overlapping alpha sprites at
    different depths swap when their centres do.
  - Blending works on the picture's finished (sRGB) values: additive light over a bright
    surface saturates to white sooner than light would.
  - No textures, no roll for a camera-facing sprite, one colour per sprite, at most 16 384 in a
    frame. A sprite with an axis that the camera sees nearly end-on thins out to a line (the
    smallest drawn size is kept in the world, not on the screen).
  - Checked in a browser: the web build in headless Chrome (WebGL2) drew the sprite card
    through `render.draw`; against native headless (Metal) at 640×480 the sprites' own pixels
    differ by 5/255 at most, none by more than 8 (the edges of the lit parts differ by up to
    79 with and without sprites: 0.16 % of the picture over 8 either way). No test repeats
    this; the goldens are Metal-only.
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
