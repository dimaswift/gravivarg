# Asset cooking: SolidCraft designs → engine parts (`tools/gv_cook`)

`gv_cook` turns parametric SolidCraft designs (`.sc`) into the cooked files the engine loads:
a render mesh (`.gvmesh`), an exact 2D collider (`.gvcol`), a part manifest
(`.part.json`, `gv_assets::PartDef`) with mass, centre of mass, inertia and named anchors, and
a scene prefab (`.prefab.json`) that spawns the part as a physical, rendered entity.
It is a native-only tool. The engine never runs it. Cooked outputs are deterministic and
committed, so a checkout works without SolidCraft installed.

```text
packages/<pkg>/src/parts/<name>.sc  +  <name>.cook.toml  (+ [variants.*])
 └─ solidcraft-cli run <generated script> --in <name>.sc --param K=V … --results --json-out
      → model.glb + results.json            cached in .gravivarg/cook-cache/<cli_key>/
 └─ glb      parse; node transforms in f64, axis-snapped: engine = (x, z, -y)_cad / 1000
 └─ mesh     weld/dedupe → normals → meshopt LODs → vertex cache/fetch order → .gvmesh
 └─ collider silhouette union → exact arcs (holes circumscribed) → RDP → convex parts → .gvcol
 └─ mass     CAD exact mass/COM/inertia (or per-body CAD volume + mesh, mesh, polygon)
 └─ anchors  hole centres named after the CAD features that cut them + cook.toml points
 └─ part     PartDef + provenance/hashes → packages/<pkg>/parts/<name>.part.json
 └─ prefab   from the part.json → packages/<pkg>/prefabs/parts/<name>.prefab.json
```

## Commands

```sh
cargo xtask cook                                  # = cargo run -p gv_cook (cook is the default command)
cargo run -p gv_cook -- cook                      # cook everything that is out of date
cargo run -p gv_cook -- cook --only spur_gear     # one design (base part + its variants) or one part
cargo run -p gv_cook -- cook --package core --force   # re-convert even if up to date (cached CAD run)
cargo run -p gv_cook -- cook --no-cache           # also re-run solidcraft-cli
cargo run -p gv_cook -- check                     # exit 1 if anything is missing/stale/corrupt
cargo run -p gv_cook -- inspect packages/core/parts/crank_arm.part.json --png /tmp/crank.png
cargo run -p gv_cook -- inspect packages/core/colliders/spur_gear.gvcol --json
```

| command | what it does |
|---|---|
| `[cook] [--package ID] [--only NAME] [--force] [--no-cache] [--json] [--root DIR] [--solidcraft CLI]` | The default command (no command, or options first). Cooks every `packages/<pkg>/src/parts/*.cook.toml`. Skips parts whose `part.json` records the current `cook_hash` and whose outputs still match their recorded SHA-256; their prefab is still (re)written if it is missing or differs (no SolidCraft needed). A failing part does not stop the others. Exit 1 if any part failed. `--json` prints a per-part report: status, timings, mesh/collider/mass reports and warnings. |
| `check [--package ID] [--only NAME] [--json]` | Recomputes the hashes **without SolidCraft**, using the SolidCraft version recorded in each part.json. Then it verifies the output SHA-256, decodes each file and checks its asset paths. Then it compares the prefab with the one the part.json gives. Status per part is `ok`, `stale` (with the reason: design, params, settings or converter changed, a prefab that does not match, or a part.json without `part_sha256`), `missing` (part.json or prefab) or `invalid` (including a hand-edited part.json and a mesh material that is not a gv_render preset). It warns about orphan outputs (meshes, colliders, parts, prefabs) and about a different installed SolidCraft. Exit 1 unless all are ok. |
| `inspect FILE [--json] [--png OUT] [--lod N] [--size PX]` | Prints stats for a `.gvmesh`, `.gvcol`, `.part.json` or `.glb`: triangles per LOD, aabb, submesh materials, convex parts, vertices, outer loops, holes (each with fitted centre and radius), area, z range, mass, COM, inertia and anchors. `--png` renders an image: for a part, a shaded front view with the collider outline (red) next to the convex parts in distinct colours with anchors (blue crosses). A grey cross marks the origin and the black bar is 10 mm. |

`cargo test -p gv_cook` includes `committed_assets_are_up_to_date`, which runs `check` on the
repository. If you edit a cook.toml or a design and do not re-cook, the tests fail.

SolidCraft CLI lookup order: `--solidcraft`, then `$GV_SOLIDCRAFT_CLI`, then `solidcraft-cli`
on `PATH`, then `/Applications/SolidCraft.app/Contents/MacOS/solidcraft-cli`. `cook` needs the
CLI only for parts that must be rebuilt.

## Coordinates and units (ARCHITECTURE §5)

SolidCraft works in mm with Z up. The engine uses metres, Y up and Z toward the camera, and the
**CAD front view is the game view**:

- engine `(x, y, z) = (x_cad, z_cad, -y_cad) / 1000`. The GLB root node SolidCraft writes is
  `rot(-90° X) · scale(0.001)`. The cooker composes node transforms in f64 and snaps rotation
  entries within 1e-9 of 0, ±½ or ±1, so the swap is exact (a GLB vertex at (30, 5, 40) mm
  becomes exactly (0.03, 0.04, -0.005) m).
- The physics plane is the CAD XZ plane. Depth (engine z) is −CAD y, so model parts centred
  on CAD y = 0 and extrude them symmetrically along ±Y.
- Inertia about engine Z equals CAD `Iyy`.
- CAD angle limits flip: `[lo, hi] → [-hi, -lo]` (for joints; not cooked yet).

## Files

| path | what |
|---|---|
| `packages/<pkg>/src/parts/<name>.sc` | SolidCraft design, the source of truth. Save it with `file.save {cache: false, compression: "compact"}`: a few KB, no evaluated model, zip entries with fixed timestamps. |
| `packages/<pkg>/src/parts/<name>.cook.toml` | How to cook it (schema below). Every cook.toml is one part plus one part per variant. |
| `packages/<pkg>/src/parts/<name>.build.json` | Optional. The SolidCraft script that builds the design from scratch (`solidcraft-cli run <name>.build.json` then `file.save`), so agents can review or regenerate it. Not read by the cooker. |
| `packages/<pkg>/meshes/<part>.gvmesh` | `GVMESH01` followed by postcard `MeshData`: `Vertex{pos, normal}` f32 in metres, u32 indices, `lods[lod][submesh]{first_index, index_count, material}`, aabb. All LODs share one vertex buffer and index into one index buffer. LOD0 comes first. Submeshes are per material, sorted by name. |
| `packages/<pkg>/colliders/<part>.gvcol` | `GVCOL001` followed by postcard `Collider2D`: `convex_parts` (CCW, metres, part-local XY), `outlines` (outer loops CCW, holes CW), `z_range` (engine z extent or slab), `area` (m², sum of convex parts). |
| `packages/<pkg>/parts/<part>.part.json` | `PartDef`: `name`, `mesh`/`collider` asset paths (`core:/meshes/<part>.gvmesh`), `mass` (kg), `center_of_mass` (m, part-local XY), `inertia` (kg·m² about Z through the COM), `anchors` (m), `source` (provenance, below). Pretty JSON with keys in declaration order, `source` keys sorted, and a trailing newline. |
| `packages/<pkg>/prefabs/parts/<part>.prefab.json` | Scene prefab generated from the part.json (see below). Sorted keys, shortest f32 number text, trailing newline. |
| `.gravivarg/cook-cache/<cli_key>/` | `script.json`, `model.glb`, `results.json` of one SolidCraft run, plus `bodies-<key>.json` body listings. Gitignored and safe to delete. |

`source` in part.json holds: `design`, `design_sha256`, `cook_toml`, `variant`, `params` (the
cook.toml overrides), `parameters` (every user parameter's resolved `{value, unit}`),
`bodies`, `quality`, `solidcraft` (version), `converter`, `gv_cook`, `cli_key`, `cook_hash`,
`mesh_sha256`, `collider_sha256`, `materials`, `material_params`, `mass_source`,
`density_kg_m3`, `volume_m3`, `collider_layer` and `part_sha256`. `material_params` maps each
material key the mesh uses to the glTF PBR factors of its SolidCraft appearance: `base_color`
(linear RGBA), `metallic`, `roughness` and, when present, `emissive`. The renderer can build
materials from it.

The part.json is a generated file: **tune in the cook.toml** (`density`, `mass`, `material`,
`[anchors.points]`), never in the part.json. `part_sha256` is the SHA-256 of the canonical
part.json without that key, so it covers mass, COM, inertia, anchors and the rest of `source`.
`check` reports a part.json that no longer matches it as `invalid`, and `cook` re-converts it
(it needs SolidCraft or the cook cache for that) instead of copying the edited values into the
prefab. A part.json written before `part_sha256` existed is `stale`; a plain `cook` records the
hash offline when the file is exactly as gv_cook writes it and its prefab agrees with it.

### Part prefabs

Every cooked part gets `prefabs/parts/<part>.prefab.json` (a gv_assets prefab, see
[assets.md](assets.md)). Instantiate it from a scene:

```json
{"prefab": "core:/prefabs/parts/spur_gear_z12.prefab.json", "name": "pinion",
 "vars": {"x": 0.0, "y": 0.1, "kind": "dynamic", "layer": 2, "mask": 2},
 "components": {"render.Visual": {"material": "pm/steel_painted"}}}
```

| component | value |
|---|---|
| `core.Transform2D` | `{pos: ["{{x}}", "{{y}}"], rot: "{{rot}}"}` |
| `render.Visual` | `{mesh: "<pkg>:/meshes/<part>.gvmesh", z: "{{z}}"}`; materials come from the mesh |
| `physics.RigidBody` | `{kind: "{{kind}}"}` |
| `physics.Collider` | `{shape: {asset: {path: "<pkg>:/colliders/<part>.gvcol"}}, layer: "{{layer}}", mask: "{{mask}}"}` (only with a collider) |
| `physics.MassProps` | `{mass, center, inertia}` from the CAD (replaces the collider-density mass) |

- Vars and defaults: `name` (the part name), `x`, `y`, `rot` = 0, `z` = 0 (render depth
  offset), `kind` = `"dynamic"`, `layer` = cook.toml `[collider] layer` (default 1), `mask` =
  `[collider] mask` (default all bits).
- `"anchors"` and the `"doc"` list the part's anchors in part-local XY metres (the hole centres
  to use as `physics.Joint` `anchor_a` / `anchor_b`), e.g. `bore [0, 0]`.
- The prefab is a pure function of the part.json and the collider settings, so it is up to date
  exactly when the part is, and `check` reports a hand-edited prefab as `stale`. Override fields
  in scenes (merge patch over the root), not in the file.

### Hashes, cache, determinism

- `cli_key = sha256(canonical JSON {design_sha256, params, script, solidcraft})`. The script is
  generated from the bodies and the export quality, with a placeholder for the GLB path, so
  the key covers every input of the SolidCraft run.
- `cook_hash = sha256({cli_key, converter: CONVERTER_VERSION, settings})`. The settings are the
  cook.toml values that affect conversion. Bump `CONVERTER_VERSION` (`tools/gv_cook/src/lib.rs`)
  whenever converter output changes for the same input. `check` then reports every part as
  stale until it is re-cooked.
- Everything after the CLI is deterministic:
  - f64 maths;
  - integer cores in i_overlay and i_triangle;
  - no output depends on hash-map order;
  - canonical JSON.

  Same GLB + results + settings give byte-identical files (`output_is_deterministic`). SolidCraft
  0.48.1's GLB export is deterministic too: re-running the CLI reproduces the committed bytes
  (`cook_real_part_with_solidcraft` compares them).

## cook.toml schema

All keys are optional. Unknown keys are rejected with a hint. Lengths are in mm, in engine XY
(= CAD X, Z).

```toml
design = "spur_gear.sc"          # default: <name>.sc next to the cook.toml
bodies = ["Gear"]                # default: every body except col.* / collider_* / ref_* (listed by SolidCraft)
material = "pm/steel_brushed"    # render material key for all submeshes (default: the GLB material
                                 # names = SolidCraft appearance names, e.g. "pm/steel_brushed";
                                 # "default" without one). Must be a gv_render preset or alias
                                 # (`render.materials`): `cook` fails and `check` reports `invalid`
                                 # otherwise, instead of shipping a magenta-checker part
density = 7850.0                 # kg/m³; overrides the CAD materials uniformly ...
# mass = 0.05                    # ... or the total mass in kg (rescales inertia). Not both.

[params]                         # SolidCraft parameter overrides: numbers or expressions
N = 20                           # (solidcraft-cli --param N=20)
module = "2 mm"

[mesh]
quality = "standard"             # SolidCraft tessellation: standard | fine | finest
lod_errors_mm = [0.01, 0.1, 0.4] # meshopt absolute error per LOD; [0] is LOD0 (0 = keep the CAD mesh)
min_reduction = 0.8              # keep a LOD only if tris <= 0.8 × the previous LOD

[collider]
enabled = true
sagitta_mm = 0.05                # max arc ↔ polyline deviation (holes circumscribed, outer arcs inscribed)
simplify_mm = 0.02               # RDP tolerance on boundary runs that are not arcs
hole_clearance_mm = 0.0          # enlarge circular holes (and concave arcs) by this radius
slab_mm = [-3.0, 3.0]            # only geometry with engine z in this range (z = -CAD y); default all
layer = 1                        # collision layer bits (part.json source.collider_layer; prefab `layer` var)
mask = 0xFFFFFFFF                # collision filter bits: the prefab's `mask` default (unset = all; not hashed when unset)
max_part_vertices = 0            # cap vertices per convex part (0 = no cap)
arc_tolerance_mm = 0.001         # max vertex distance from a fitted circle to count as an arc

[anchors]
auto = "features"                # circular holes → anchors named after the CAD feature that cut them
                                 # ("bore"; several holes of one feature or pattern: "hole.0", "hole.1", …
                                 # sorted by x then y). "index": hole.0… for all holes. "none".
[anchors.points]
tip = [46.0, 0.0]                # explicit point (mm); wins over an automatic anchor of the same name
pin = { near = [40.0, 0.0] }     # the centre of the hole nearest to this point, within
                                 # max_distance_mm (default 2); error with the list of hole centres otherwise.
                                 # Other keys (a misspelled `max_distance`) are rejected.

[variants.spur_gear_z12]         # another part from the same design (output name = the key)
params = { N = 12 }              # merged over [params]; may also set material, density or mass
```

## Conversion details

**GLB.** The cooker reads only the scene graph (stack traversal, depth ≤ 64), triangle
primitives, POSITION, NORMAL and indices. Positions are transformed in f64. Each mesh node
whose name matches a cooked body is one body. SolidCraft exports hidden bodies too, which is
why the script exports only the cooked `bodies`.

**Mesh.**
- Deduplicates vertices on exact (position, normal) f32 bits. SolidCraft splits vertices at
  creases, so sharp edges stay sharp.
- Drops degenerate triangles.
- Uses flat normals when the GLB has none.
- Groups triangles into one submesh per material.
- LOD0 is meshopt-simplified at 0.01 mm. This removes the dense interior tessellation of planar
  faces with no visible change: the gear goes from 4454 to 1976 triangles.
- LOD1+ are simplified from LOD0 with an absolute error in metres. A LOD is kept only if it
  removes at least 20% of the triangles.
- Then vertex-cache optimisation per submesh, vertex-fetch reordering, and
  `MeshData::validate`.

**Collider.**
1. **Silhouette.** Every triangle that is not edge-on (|n_z| > 1e-4·|n|) is projected onto
   engine XY, oriented CCW, and the set is unioned with `i_overlay` (NonZero). With
   `slab_mm`, triangles are clipped to the slab, and closed cross-sections at mid-levels
   between the slab's depth steps are added. This handles stepped parts.
2. **Exact arcs.** Each boundary ring is scanned for runs of at least 4 vertices on one circle
   (Kåsa fit with tolerance `arc_tolerance + 1e-5·r`, segments ≤ 0.6 r, consistent turn sign).
   A run that turns away from the material (hole, inner fillet) is re-emitted
   **circumscribed**: the polyline is tangent to the true circle at `sagitta`, so a hole never
   shrinks and a pin of the nominal diameter always fits. A run that turns toward the material
   (outer rounding) is re-emitted inscribed. A ring that is one whole circle becomes a regular
   polygon, and that is what makes it a "hole" for anchors.
3. Runs that are not arcs are simplified with RDP (`simplify_mm`), with arc ends fixed. The
   shapes are re-unioned.
4. **Exact convex decomposition.** `i_triangle` constrained Delaunay, then merge into convex
   polygons. The union of the parts is the outline: no gaps, and holes are kept. Hull/VHACD
   approximations are never used because they fill holes. A body that should have no holes
   (a rod whose holes only take pins) asks for it itself: `physics.Collider`
   `{"asset": {"path", "solid": true}}` builds its shape from the cooked `outlines`
   (physics.md); the `.gvcol` stays exact.

**Mass** (`source.mass_source`):
- `cad_exact`: SolidCraft `assembly.mass_properties` of occurrence 0, used when its closed
  bodies are exactly the cooked bodies. This gives exact B-rep mass, COM and inertia tensor.
  `Izz` = CAD `Iyy`. A cook.toml `density` rescales it.
- `cad_volume`: per body, CAD volume × density, with COM and inertia shape taken from the
  closed render mesh (scaled by V_cad / V_mesh). Used when only some of the design's bodies
  are cooked.
- `mesh`: closed-mesh integrals (divergence theorem). Used without CAD data.
- `polygon`: collider area × depth. Used when the mesh is open; a warning is emitted.
- `mass` in cook.toml rescales mass and inertia.
- Missing CAD materials ("Default") produce a warning.
- COM and anchors are rounded to 1 nm, which removes 1e-12-level fit noise.

**Anchors.** Each hole circle is matched to a CAD cylinder face whose axis is the depth axis.
The match is made from `model.faces`, with feature ids mapped to names through
`model.body_features`: `F7:side` → feature 7 → "pivot", and pattern copies
`F4:side@F5.3` → feature 4 → "hole". A matched hole takes the cylinder's exact centre.

**Collision semantics for physics** (integration contract):
- `convex_parts` are exact and part-local.
- `z_range` is the depth extent.
- `area` is the collider area.
- Use the PartDef mass properties, not collider-density mass: give colliders density 0 and set
  the body's mass, COM and inertia from the part.

## Adding a part, end to end (agent recipe)

1. **Model it in SolidCraft** (MCP `solidcraft` tools or a build script run with
   `solidcraft-cli run`):
   - Sketch on the XZ plane (`plane {origin [0,0,0], x_dir [1,0,0], y_dir [0,0,1]}`) and extrude
     symmetrically along Y. Holes are cylinders with axis `[0,1,0]`.
   - Name things: bodies (`body.rename`, used by `bodies = [...]`), and hole features
     (`pivot`, `bore`, …), which become the anchor names.
   - Assign a material (`material.assign`, for density) and an appearance (its name becomes the
     render material key, so name it after a preset such as `pm/steel_brushed`, or set
     `material` in the cook.toml).
   - Drive sizes with parameters. Watch these SolidCraft traps:
     - In parameter and sketch expressions, `cos`/`tan` of a plain number take **degrees**. Use
       `cos(a * 1 rad)` for radians.
     - Inside `sketch.equation_curve` formulas, numbers are radians.
     - `m` is a unit and cannot be a parameter name.
     - Unitless parameters need `"unit": ""`.
   - Check with `measure` (volume, bbox) and `body_topology` (hole axes and centres).
2. **Save** to `packages/<pkg>/src/parts/<name>.sc` with
   `file.save {path, cache: false, compression: "compact"}`. Optionally keep the build script as
   `<name>.build.json`.
3. **Write `<name>.cook.toml`**: at least `bodies = ["…"]`. Add `[anchors.points]` for mounts
   that are not holes, and `[variants.*]` for parameter variants.
4. **Cook and look**:
   ```sh
   cargo run -p gv_cook -- cook --only <name>
   cargo run -p gv_cook -- inspect packages/<pkg>/parts/<name>.part.json --png /tmp/<name>.png
   ```
   Read the PNG. Then check:
   - the outline follows the part;
   - holes are white;
   - anchors sit on the hole centres;
   - the mass is plausible (`mass_source` should be `cad_exact`).
5. `cargo run -p gv_cook -- check` and `cargo test -p gv_cook`. Then commit the `.sc`, the
   cook.toml (and the build script), and the cooked `meshes/`, `colliders/`, `parts/` and
   `prefabs/parts/` files together.
6. Spawn the part from scenes with `"prefab": "<pkg>:/prefabs/parts/<name>.prefab.json"` (or
   `scene.spawn` from scripts); the part manifest is `"<pkg>:/parts/<name>.part.json"`.

## Parts in `packages/core`

| part | design | notes |
|---|---|---|
| `spur_gear`, `spur_gear_z12`, `spur_gear_z32` | `spur_gear.sc` | Involute spur gear. Parameters: `N`, `module` (2 mm), `T` (6 mm), `bore_d` (8 mm), with α = 20°. Flanks are `sketch.equation_curve` involutes and the tooth gap is circular-patterned N times. Anchor `bore`. Gears mesh at centre distance `module·(N1+N2)/2`. Steel, `pm/steel_brushed`. |
| `perforated_beam`, `_5`, `_11` | `perforated_beam.sc` | n holes of Ø4.2 at pitch 10 mm, W 10, T 3, round ends. Anchors `hole.0…` from left to right. Aluminium; `density = 2700` demonstrates the override. |
| `crank_arm` | `crank_arm.sc` | Pivot Ø6.2 at the origin, crank pin Ø4.2 at L = 40, tapered web with a lightening slot. Anchors `pivot`, `crank_pin` and the explicit `tip`. Steel, `pm/steel_painted`. |

Cooked numbers: LOD triangles, convex parts, holes, mass:

- crank: 910/282/144 tris, 40 parts, 3 holes, 20.751 g, Izz 5.265e-6 kg·m².
- beam: 1196/542/266 tris, 70 parts, 7 holes, 4.711 g.
- gear: 1976/716/510 tris, 40 parts, 1 hole, 55.38 g, Izz 1.166e-5 kg·m².
- gear z32: 2524/1090/798 tris, 52 parts, 147.3 g.

Colliders are 2–8 KB and meshes 28–92 KB.

## Performance

Measured on an M-series Mac, debug build, with heavy parallel load (load average 25–35)
from other builds. Wall times on an idle machine are lower.

| step | time |
|---|---|
| `solidcraft-cli` run per part (open + rebuild + mass properties + GLB + faces) | crank 0.25–0.36 s, beam 0.4–1.4 s, gear N=20 10–23 s, N=12 19–38 s, N=32 42–125 s |
| …of which, for the gear | ~10.7 s to open: the circular pattern of N involute cuts is one SolidCraft boolean (7.6 s of it). Mass properties ~1.1 s. Export 35–250 ms. |
| conversion per part (GLB parse, mesh, LODs, collider, mass, encode) | 14–65 ms (debug) |
| `cook` of all 7 parts from the cache (`--force`) | 0.67 s wall (debug) |
| `cook` / `check` with everything up to date | 0.03–0.05 s |

The generated script does not use `inspect.measure`: it repeats the B-rep integration
(~3 s for the gear), and `assembly.mass_properties` already provides volumes and densities.

## Tests (`cargo test -p gv_cook`)

- **Unit tests.**
  - `glb`: the exact axis swap, including the f32 quaternion; GLB round trip and errors.
  - `geom`: circle fit, moments, RDP/clean.
  - `mass`: box mass, COM and inertia vs analytic; open mesh falls back to the polygon.
  - `config`: parse, variants, unknown keys and conflicts.
  - `prefab`: vars, components and anchors of a generated prefab (parsed as a gv_assets
    `PrefabFile`), shortest-f32 numbers, layer/mask from cook.toml, parts without a collider or
    mass, and that an unset `mask` keeps the settings hash.
- **`tests/convert.rs`** (synthetic SolidCraft-like GLBs):
  - axis and unit conversion: aabb, normals, area, z range, mass, COM, inertia;
  - **hole preservation**: the hole centre and every point at r − 1 µm are outside every
    convex part, and material at r + 2·sagitta is covered;
  - **union area = outline area ≈ silhouette area ≈ analytic** (< 0.2%);
  - convexity and CCW orientation of every part;
  - hole anchor;
  - `hole_clearance_mm`;
  - **determinism** (identical bytes; decode round trip);
  - LOD reduction;
  - slab selection on a stepped L-shaped part;
  - body selection, anchor and parse errors.
- **`tests/cook_real.rs`**:
  - `committed_assets_are_up_to_date`: `check` on the repo (including the prefabs); no
    SolidCraft needed.
  - `hand_edited_part_json_is_caught`: an edited mass or anchor in a part.json is `invalid`,
    an offline `cook` fails instead of writing it into the prefab, and a part.json without
    `part_sha256` is adopted offline (byte-identical to a fresh cook) unless it was edited;
  - `unknown_mesh_material_is_invalid`: a cooked material key that is not a render preset is
    `invalid` (the SolidCraft test also checks that `cook` refuses one);
  - `prefabs_follow_part_json`: a deleted or hand-edited prefab is `missing` / `stale`, and
    `cook` rewrites it without SolidCraft.
  - `cook_real_part_with_solidcraft`: cooks a copy of the crank with the real CLI. It verifies
    CAD-exact mass, three holes, exact anchors and that Ø6.2/Ø4.2 pins fit, and compares bytes
    with the committed files. It also covers up-to-date detection, a stale cook.toml →
    re-cook from cache, corrupted output → `invalid`, and default body listing. **Skipped with
    a message** when solidcraft-cli is not installed.

## Known limits

- **Not cooked yet:**
  - assemblies and joints (SolidCraft `assembly.*` joints → engine joints with the angle flip);
  - multi-material physics;
  - collider layers in the `.gvcol` itself (`Collider2D` has no layer field): `layer` / `mask`
    reach physics through the prefab vars.
- Mesh vertices are f32 (no quantisation): `MeshData` is the contract.
- Anchors come only from full circular holes along the depth axis, plus explicit points. Slots,
  bosses and non-circular mounts need `[anchors.points]`.
- Convex decomposition does not minimise part count or aspect ratio. Parts between rows of holes
  can be long slivers (they are exact; circumcentre refinement removed them but tripled the
  part count, so it is not used).
- Sagitta 0.05 mm makes the collider about 0.3% smaller in area than the CAD silhouette:
  outer arcs are inscribed and holes circumscribed, on purpose. Lower `sagitta_mm` for tighter
  fits, at the cost of more vertices.
- The cook cache is never garbage-collected. Delete `.gravivarg/cook-cache` at will.
- SolidCraft rebuild cost dominates (gears: tens of seconds). Parts cook sequentially.
- `check` trusts the recorded SolidCraft version. After a SolidCraft upgrade, `cook` re-runs
  every part (the version is part of `cli_key`), but `check` still passes.
