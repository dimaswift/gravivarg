# Assets, packages, scenes (gv_assets)

**Purpose.** This crate turns folders and archives of game content into named, versioned
**packages**. It also provides:

- an override stack that mods can layer on top of the base game;
- asynchronous loading with budgets that works the same natively and in the browser;
- decoders for the engine's cooked formats and for raw SolidCraft `.glb`;
- **scenes and prefabs**, so that agents can write levels as JSON data.

Code: `crates/gv_assets`. API groups: `assets.*` and `scene.*`. Log target: `assets`.

## Packages and mods

A package is either a folder `<root>/<id>/package.toml` or an archive `<root>/<id>.gvpk`. The
base game is `packages/core`. Mods are sibling packages, for example `packages/test_mod`.
**Asset bundles** (docs/systems/bundles.md) are package archives imported at run time from a
file, base64 or a URL; they mount from memory under stricter rules (namespaced, no overrides).

```toml
[package]
id = "test_mod"              # required: [a-z][a-z0-9_]* (max 64), equals the folder/archive name
name = "Test Mod"
version = "0.1.0"            # MAJOR.MINOR.PATCH[-suffix]
engine = ">=0.1"             # engine requirement (default "*")
description = "..."
authors = ["..."]
readme = "README.md"         # optional: the package's instructions (bundle.info shows them)
enabled = false              # default state; config / assets.enable_package override it
load_after = ["other_mod"]   # soft order: after these *if* they are loaded

[dependencies]               # hard: must exist, be enabled and match
core = ">=0.1"

[overrides]                  # explicit redirect: requested path -> file in THIS package
"core:/prefabs/pair.prefab.json" = "prefabs/long_pair.prefab.json"

[scripts]
main = "scripts/main.luau"   # entry script, run by gv_script (exposed via Assets::main_scripts)

[scenes]
start = "scenes/sandbox.scene.json"   # topmost package that sets it wins (Assets::start_scene)
list = ["scenes/sandbox.scene.json"]  # optional; *.scene.json files are discovered anyway
```

Unknown keys are rejected, with an error that names the key.

**Version requirements** follow Cargo syntax: `*`, `=1.2.3`, `>1`, `>=1.2`, `<2`, `<=1.2.3`,
`~1.2` and `^1.2`. A bare `1.2` means `^1.2`. A comma means AND, as in `>=1.0, <2`.
Versions order by semver precedence: a pre-release sorts below its release (`0.2.0-dev <
0.2.0`, so `>=0.2` and `^0.2` reject it) and `+build` is ignored. Unlike Cargo, a pre-release
is not restricted to comparators naming its own triple: `>=0.1` and `*` accept `0.2.0-dev`, so a
`-dev` engine still loads packages written for older engines.

**Resolution** (`package::resolve`) is deterministic. It depends only on the root order and on
the order in which packages are discovered (sorted by name inside each root). The steps are:

1. Packages are scanned. A broken `package.toml`, or an `id` that differs from the folder name
   or the archive's file name (`<id>.gvpk`), makes that package **failed**. An archive can
   therefore not replace another package under an unrelated file name.
2. When the same id appears more than once, the later one wins: a later root, or within one
   root the archive (archives are scanned after folders). The other is marked **shadowed**, and
   its hint says which case applied.
3. The `enabled` flag comes from the config (`AssetsConfig::packages` or
   `assets.enable_package`), falling back to the manifest. A disabled package is **disabled**.
   A package that does not meet the engine requirement is **failed**.
4. Dependencies are checked until nothing changes. Each check covers three cases: the package
   is missing, it is disabled or failed, or its version does not match. A failure cascades to
   every dependent. Each failure comes with a hint, for example
   `assets.enable_package {"id":"off","enabled":true}`.
5. Load order is a topological sort over dependencies plus `load_after` edges. Ties are broken
   by discovery order. A cycle fails every package in it, with a message such as
   `dependency cycle: a -> b -> a`.

`assets.packages` shows each package's state, `load_index`, error and hint. It also shows the
explicit overrides, warnings (such as an override target that does not exist), root errors,
the start scene and the main scripts.

## Paths and the override stack

- `"core:/meshes/gear.glb"` reads from exactly one package.
- `"/meshes/gear.glb"` resolves through the stack. The topmost package that has the file wins,
  so a mod that ships `/prefabs/marker.prefab.json` replaces core's copy (an implicit
  override).
- `[overrides]` adds explicit redirects. A rule keyed on `"core:/x"` also applies to `"/x"`
  whenever core is the topmost provider of `/x`. A rule keyed on a bare `"/x"` applies unless a
  package loaded *after* the rule's author ships `/x` itself: load order wins for both kinds of
  rule. Rules can chain up to 8 hops, and loops are cut.
- `assets.list` and `scene.list` report the package that actually serves each path (the same
  answer as `assets.info`). A redirected path also has `redirected_to` (the served
  package-qualified file), and the providers it hides are in `overrides`.
- `assets.info {path}` shows how a path resolves: the canonical path, the providing package and
  its version, the source (`dir` or `archive`), the location and byte range, the overrides
  applied, and every package that provides the path.
- Errors are actionable. A disabled package produces the matching `assets.enable_package` hint.
  A typo produces `similar` with near-miss paths.

## IO backends

All reads go through `io::IoBackend`. A request is submitted, and its completion is applied in
`Assets::poll`, once per frame.

| backend | where | behaviour |
|---|---|---|
| `ThreadPoolBackend` (`"threads"`) | native default | `clamp(cores-1, 1, 4)` workers read the file **and decode it** off the main thread, then return results over a channel. |
| `SyncBackend` (`"sync"`) | wasm default, tests | Reads inside `poll` on the main thread. Works with MEMFS, NODERAWFS and preloaded files. |
| `web_fetch_backend(base_url)` (`"web_fetch"`) | browser, opt in | `fetch()` with `Range` requests and `AbortController` through `js/gv_io.js`. Completions are queued by JS and drained by `poll`. Decoding runs in `poll` under the decode budget. Locations are percent-encoded (`io::web_url`), so `#`, `?`, `%` and spaces in file names stay part of the path; an empty range (an empty archive entry) completes without a request. |

**Browser build.** Enable the fetch backend in the browser build like this:

```rust
#[cfg(target_os = "emscripten")]
app.world.runtime_mut::<gv_assets::Assets>().unwrap()
    .set_io_backend(gv_assets::io::web_fetch_backend(""));   // URLs relative to the page
```

Then link `-C link-arg=--js-library=<repo>/crates/gv_assets/js/gv_io.js`. A browser cannot list
directories, so each package root needs an `index.json` next to it. Generate it with
`gv_assets::io::build_root_index(root)`, which produces
`{"format":1,"packages":[{"dir":"core","files":[{"path":"package.toml","size":123}]}],"archives":["x.gvpk"]}`.
Mounting is then asynchronous: `index.json` is fetched first, then each `package.toml`, then each
GVPK header and index. `sim_pending()` stays above 0 until mounting is done.

Binaries that never call `web_fetch_backend` do not import the JS functions. Only this crate's
own tests link the library automatically, via `build.rs` (`rustc-link-arg-tests`).

**Under node** (`cargo wtest`), `gv_io.js` reads locations that have no URL scheme synchronously
through emscripten's FS (NODERAWFS). A libtest test cannot yield to the JS event loop, so the
test in `tests/web.rs` exercises the real JS protocol (alloc, copy, done) without needing a web
server.

## The cache (`Assets`, runtime resource)

`app.world.runtime_mut::<gv_assets::Assets>()`. This resource is not part of snapshots.

- **Lifecycle.** An asset moves through `request` → `Queued` → `Loading` → `Ready` or
  `Failed(msg)`. `request` returns the `AssetId` immediately. Requesting the same path again
  raises its priority. A **failed** entry stays failed: requesting it again (prefetchers do,
  every frame and after every tick) neither re-reads the file nor logs again, so a corrupt or
  missing file costs one read and one warning. It is retried by `reload(id)` / `assets.reload
  {path}`, an explicit `assets.request` call, the hot-reload sweep or `assets.reload {}` once
  its file's stamp changed, a remount that changes what the path resolves to, or an insert.
  A new stack path (`"/x"`) whose provider's package-qualified entry (`"core:/x"`) is already
  ready or failed takes over that outcome without reading the file again. `load_now(path)`
  loads synchronously (and leaves no entry behind when it fails); it is for the control plane,
  tools and tests, and does not work with the web backend.
- **Priorities.** `Low < Normal < High < Critical`. The queue is ordered by priority, then by
  request order. `max_in_flight` defaults to 8 natively and 6 on the web. **Critical** assets
  are pinned and never evicted.
- **Decode budget.** When decoding happens on the main thread (sync and web backends), `poll`
  spends at most `decode_budget_ms` (4 ms) per frame on it. Critical assets ignore the budget,
  and at least one decode always runs.
- **Memory budget.** Once more than `memory_budget` bytes (256 MiB) of decoded data are cached,
  `poll` evicts the least recently used ready assets that are not pinned and not Critical.
  Assets used since the previous poll (requested, read through `data`/`bytes`/`mesh`..., or just
  loaded) are in use and are not evicted, so a working set larger than the budget does not
  reload every frame; a one-time warning says to raise the budget instead. `generation(id)`
  survives eviction.
- **Cancellation.** `cancel(id)` and `assets.cancel` drop a queued or in-flight load, or drop
  cached data.
- **Generations.** A counter is bumped every time an asset's data is replaced, by a load,
  reload or insert. Consumers such as GPU uploads compare it to decide whether to re-upload.
  `mount_generation()` counts the mounts: it changes whenever the set of mounted packages (or
  what they provide) may have changed (first mount, `assets.reload {}`, a package enabled or
  disabled, a bundle imported) and at no other time. What is derived from the list of files
  rather than from one asset compares it: the workshop's part catalog is built again when it
  changes.
- **Hot reload.** This is native only. It runs on sync backends with `hot_reload` on (the
  `AssetsConfig` default is on in debug builds; gv_engine sets it from `--hot-reload`, which
  is off unless a person runs the game interactively, see engine.md). Every
  `hot_reload_interval_s` (0.5 s), `poll` compares the mtime and size of each loaded (or
  failed) loose file. A changed Critical file (every simulation file) is re-read right there,
  inside `poll`, i.e. between ticks; other files reload through the IO queue, with the old data
  visible until the new data is decoded. Then the generation is bumped and the change is
  logged. A broken edit keeps the previous version and reports the error in `assets.info`.
  `assets.reload {}` rescans the packages too, and `assets.reload {path}` reloads Critical files
  synchronously on sync backends. A load that *failed* (corrupt file, decode error) is retried
  by the sweep and by `assets.reload {}` once its file changes or resolves differently
  (`force: true` retries every failed load); its hint says so. **Determinism:** the watcher sees
  an edit at a wall-clock moment, so the tick it lands on depends on timing; that is why the
  engine keeps it off for hashed, scripted and agent runs. Explicit reloads land exactly between
  the calls.
- **Edits without hot reload.** With hot reload off (release native, wasm/node, agent runs),
  control-plane reads still see a file edited on disk since it was cached: `scene.load`/
  `scene.spawn` outside ticks, `assets.request {wait: true}` and `script.reload` call
  `refresh_if_changed(path)`, which compares the stamp and re-reads synchronously (sync backends;
  a broken edit keeps the old data, like hot reload). Inside a tick the cached data is used
  unchanged (determinism). `load_now` and the IO workers take the stamp before reading, so an
  edit that lands during a read is seen by the next check.
- **Remounts.** After a remount every cached entry is re-resolved. A load or reload in flight
  against a provider that is no longer the resolution is cancelled and restarted from the new
  one (e.g. a mod enabled and disabled again before its override finished loading); one that no
  longer resolves fails. A failed load that now resolves differently is retried.
- **In-memory assets.** `insert_bytes`, `insert_mesh`, `insert_collider` and `insert_part` hold
  procedural or test data. These assets are never evicted or reloaded.
- `write_file("pkg:/path", bytes)` writes atomically (temp file + rename) into a folder package.
  `scene.save` uses it. The file table and any cached copy are refreshed at once. It refuses
  hidden ('.'-prefixed) segments and never writes through a symlinked folder.
- **Files created after mounting** are picked up on sync backends (`resolve_fresh`), but only
  when the mount walk would have listed them: no hidden segment, no symlink anywhere below the
  package folder, a regular file at the end. A link inside a mod cannot expose files outside it.

## Loading gate

Simulation must never depend on IO timing, so the engine does not tick while
`gv_assets::sim_pending(&app) > 0`. That count includes:

- every Critical asset that is still queued, loading or reloading (a **failed** one is not
  pending: it never holds the gate, see Lifecycle);
- packages that are still mounting;
- pending scene loads.

**Mount-time preload** (`AssetsConfig::preload`, default on). After every mount, remount and
`assets.enable_package`, every simulation file of the loaded packages (`PRELOAD_SUFFIXES`:
`*.lua`, `*.gvcol`, `*.part.json`, `*.scene.json`, `*.prefab.json`) becomes a pinned Critical
entry. Sync backends (native thread pool, node) read and decode them right there, recording
failures (a corrupt collider is `Failed` from the start); the browser requests them, and the
gate holds the first tick until they arrived or failed. Entries of these kinds are Critical
whoever creates them (also a stack path loaded with `load_now`), so their reloads are gated
too. On a remount, sync backends re-read every simulation file whose resolution changed (an
override from the newly enabled package) at once. The result: a tick that first uses a package
file finds it in memory on every platform, however much this process used before (a restored
snapshot in a fresh process sees the same content as the original run). `packages/core`: 29
files (71.7 KB on disk, 65 KiB decoded) in 1.5 ms (release) / 8.7 ms (debug) at boot.

The engine's frame loop:

```rust
gv_assets::pump(&mut app);                 // poll IO + apply pending scene loads + gauges
if gv_assets::sim_pending(&app) == 0 { app.update(dt) } else { /* render the loading screen */ }
```

The plugin registers this count as the `"assets"` loading gate (`App::add_loading_gate`), so
`sim.step` / `sim.step_until` refuse to tick while it is non-zero (BAD_STATE, hint:
`engine.wait_ready`), batches (`App::step_checked`, `App::update`, the engine's fast loop) end
at a tick that makes it non-zero, and gv_engine's frame loop holds ticks on it. The
`assets.poll` Frame system calls `pump` too, so apps that always run `update` still make
progress. If a tick still runs while the gate is closed (`App::tick` called directly), the
`assets.gate_check` PreTick system warns once.

Restores (`App::restore`: snapshot.load/import, save.load, rpc.batch rollback) drop pending
scene loads (`assets.drop_pending_scenes`, PostRestore, logged): they belonged to the replaced
state, and applying them later would spawn on top of (or with `clear`, wipe) the restored
world.

## Decoders

The decoder is chosen by file extension (`DecodeKind::for_path`):

| extension | data | notes |
|---|---|---|
| `.gvmesh` | `MeshData` | cooked mesh: magic `GVMESH01` + postcard. Validated (index bounds, finite values). |
| `.gvcol` | `Collider2D` | cooked 2D collider: magic `GVCOL001` + postcard |
| `.part.json` | `PartDef` | part manifest. Checks that the mesh and collider paths are valid and that mass > 0. |
| `.glb` | `MeshData` | raw SolidCraft export, see below |
| anything else | bytes | scenes, prefabs, scripts and JSON are bytes that their consumer parses |

Decoders never panic on bad input; `decode_guarded` turns a panic into an error anyway.

**SolidCraft `.glb`** (`glb::decode_glb`):

- Every node transform is applied, whether given as a matrix or as TRS. SolidCraft's root node
  (-90° about X, scale 0.001) therefore turns CAD millimetres with Z up into engine metres with
  Y up: `engine = (x, z, -y) / 1000`.
- Normals are transformed by the cofactor matrix, then renormalized. A mirrored transform flips
  the triangle winding. Flat normals are generated when NORMAL is missing.
- Indices may be u8, u16 or u32. Only TRIANGLES mode is used.
- There is one submesh per material. The material's `name` is the material key, and a primitive
  without a material gets `pm/default`.
- Helper nodes and meshes named `col.*`, `collider_*` or `ref_*` are skipped.
- External buffers and sparse accessors are rejected.
- All math is plain f64, so the output is bit-identical natively and in wasm. JSON integers
  (indices, counts, offsets, strides) above `u32::MAX` are rejected with the same error on both
  platforms; they are never truncated to wasm32's 32-bit `usize`.
- Output is capped, counting every instance of a mesh that several nodes reference:
  `glb::MAX_VERTICES` (4 Mi), `glb::MAX_INDICES` (12 Mi) and `glb::MAX_WORK` (32 Mi accessor
  elements read). A small file that instances one mesh thousands of times fails with
  "decoded mesh would exceed ..." instead of allocating gigabytes.

## GVPK archives

The layout is designed for HTTP Range access:

```
0   "GVPK"   u32 version (1 or 2)   u64 index_offset   u64 index_len   u64 index_hash (FNV-1a of index)
32  entry data (contiguous)
    index: u32 count, per entry: u16 path_len, path (no leading '/'), u64 offset, u64 len,
           [v2: u64 raw_len], u64 hash (FNV-1a of the stored data), u32 flags (0 stored, 1 deflate)
```

- **v2** adds per-entry deflate (bundles are written this way): `len` is the stored size,
  `raw_len` the size after inflating. `GvpkWriter::compressed()` deflates an entry
  (miniz_oxide, level 9, deterministic) when that saves at least 1/8; `.png`, `.ogg` and `.qoa`
  stay stored. `GvpkWriter::new()` still writes v1, so cooked output does not change.
- A deflated entry is hash-checked as stored, then inflated into exactly `raw_len` bytes
  (`gvpk::unpack`); `raw_len` is capped (`MAX_INFLATED_LEN`, 512 MiB, and a ratio of 1100,
  deflate's maximum) before anything is allocated, and a stream that yields more or less is an
  error. This works on every backend: the IO request carries `inflate`, and the sync, thread
  pool and browser fetch backends inflate after their hash check.

- Entries are sorted and unique. The archive must contain `package.toml`.
- Mounting reads 32 bytes, then the index, then `package.toml`.
- Each later asset read is one range request, checked against its hash.
- Writing: `GvpkWriter::{new, add, finish}` and `gvpk::pack_dir(dir)`. This is what gv_cook
  uses, and the output is deterministic.
- Reading in memory: `GvpkArchive::from_bytes(..).get(path)` (borrowed for stored entries,
  inflated for deflated ones).

A corrupt archive fails its package with an error that names the problem, such as a hash
mismatch. The header's `index_len` is capped at `gvpk::MAX_INDEX_LEN` (64 MiB), and every range
read is checked against the real file length before a buffer is allocated, so a damaged or
hostile header cannot size a multi-GiB read (or panic on wasm32).

## Scenes and prefabs (`scene` module)

```json
// *.scene.json
{"format": "gv-scene/1", "doc": "...",
 "resources": {"physics.Settings": {"length_unit": 0.05}},   // optional: merge patch per resource
 "entities": [
   {"name": "a", "components": {"core.Transform2D": {"pos": [1, 2]}, "mymod.Link": {"target": "@b"}}},
   {"name": "b", "components": {"core.Transform2D": {"pos": [3, 4]}}},
   {"prefab": "/prefabs/marker.prefab.json", "name": "m1", "vars": {"x": 2},
    "components": {"core.Transform2D": {"rot": 0.5}}}]}
// *.prefab.json: one entity (name + components) or several ("entities", root first)
{"vars": {"x": 0, "y": 0, "label": "marker"},     // defaults; null = required
 "meta": {"mymod": {"shelf": 3}},                 // optional: free JSON for whoever reads the file
 "name": "{{label}}",
 "components": {"core.Transform2D": {"pos": ["{{x}}", "{{y}}"]}}}
```

- Components are given by NAME, so any registered component works (Lua cannot declare
  components; a mod's state lives in `script.Script` vars). Unknown names fail with `similar`.
- **`"@name"` references** in any string inside a component value become entity ids such as
  `"12v0"`. Instantiation has two passes: spawn every entity, then set the components, so
  forward references work. Lookup order is: names local to the prefab, then the scene's names,
  then a uniquely named entity already in the world. Ambiguous or unknown names are errors.
  `"@@x"` is the literal string `"@x"`.
- **`{{var}}`**: a string that is exactly `"{{var}}"` takes the var's JSON value, so numbers
  stay numbers. Inside a longer string the value is interpolated as text, for example
  `"{{label}}_end"`. Unknown vars are an error that lists the declared ones.
- A scene's `components` on a prefab instance are a JSON **merge patch** (RFC 7386) over the
  prefab's root entity.
- Prefabs can nest up to 8 levels deep.
- A prefab may list **`"anchors"`**: `{"<name>": [x, y]}`, points in the root entity's local
  frame (metres). They are informational and not instantiated; cooked part prefabs use them for
  hole centres, which are the anchors of `physics.Joint`s between parts.
- A prefab may carry **`"meta"`**: a JSON object the engine never interprets. It is neither
  instantiated nor checked, `{{vars}}` are not substituted in it, and `scene.prefab_info` returns
  it as it stands (`{}` when the file has none). It is where a game keeps what it needs to know
  about a prefab beside its entities, each reader under a key of its own: the workshop reads
  `meta.kind` of its kind files (docs/systems/workshop.md, "The catalog is data"). Every other
  top-level field of a prefab file is still closed: an unknown one is an error that names it,
  so a typo is not silently ignored; only inside `meta` is anything allowed.
- **Resolving without spawning** (Rust). `scene::resolve_prefab(app, path, vars)` expands a
  prefab (nested prefabs, merge patches and vars) into a `ResolvedPrefab`: its `entities`
  (`name` and `components` as JSON, root first), the outermost file's `doc`, `meta` and
  `anchors`, and `files`, every prefab file that was read. Nothing is spawned and no component
  is checked; `Ok(None)` means a file is still loading (it was requested as Critical).
  `scene::spawn_resolved(app, &resolved, at, name)` instantiates one as `scene.spawn` would the
  file, with the components its entities have then, so a caller can look at a prefab (or change
  it) once and spawn it many times without reading files again.
  `scene::resolve_prefab_reading(app, path, vars, &mut files)` is the same and also says which
  prefab files it went through when it fails or waits (the broken or missing one included), for
  a caller that keeps the answer and asks again when one of them is read again
  (`Assets::generation`). `World::check_json(name, value)` (gv_core) tells whether a component
  of that name would take a value, without an entity.
- **Capturing living entities** (Rust). `scene::capture_entities(app, &list, &options)` makes a
  `ResolvedPrefab` of entities that exist, the first one the root, and a `CaptureReport`;
  `spawn_resolved(app, &value, Some(at), name)` makes a copy of them anywhere, as often as
  wanted. It is what a game copies a machine with; nothing in it knows what a machine is.
  - Every component is captured by NAME through its own serialization, as `scene.save` writes
    it, except `core.Name` (the entity's `name`, so the copy has the same names, shared ones
    included) and the NAMEs in `options.exclude`.
  - A reference between listed entities (an id string anywhere in a component value, such as
    `physics.Joint.a`) becomes a prefab-local reference (`"@#<position in the list>"`); a spawn
    binds it to the new entity. Strings that start with `@` are escaped as `@@`.
  - A reference to an entity outside the list, or to a dead one, never stays a raw id. It is
    taken out: a field becomes `null`, an element of an array goes. A component that then no
    longer takes its value (`World::check_json`; a joint to a body outside the list) is left
    out whole. `report.dropped` lists each one as `{index, entity, component, pointer, id,
    alive, dropped: field | element | component}`.
  - **Poses** are relative to `options.origin`: an entity at pose `p` is captured at
    `origin⁻¹ · p` (in f64 with `libm`), and spawning at placement `at` puts it at
    `at · origin⁻¹ · p`. Spawned at `origin` itself every entity is where it was. Spawned
    elsewhere and captured again at the new placement, the value is the same: exactly when the
    placement moves poses without rounding them (no turn, steps the poses' f32 bits can take),
    within f32 rounding otherwise (tests hold it to 1e-6). A root without a `core.Transform2D` gets none in the copy.
  - Only `core.Transform2D` is placed. **Layers travel as they are**: `physics.DepthLayer` is a
    component like any other, so a copy is on the layers of the original. gv_assets knows no
    layers; a caller that puts the copy on other layers edits the value's components before it
    spawns it (`entities[i].components` are public), and so does one that turns a copy with a
    world-frame vector in it (`physics.Velocity.linvel`), or leaves it out.
  - Refused, with nothing captured: an empty list (INVALID), a dead entity (NOT_FOUND with
    `index`), an entity listed twice (INVALID with both `indices`), an unknown `exclude` NAME
    (`similar`), an origin that is not finite, and a component without a JSON form, such as a
    map whose keys are not strings (UNSUPPORTED naming `component` and `index`; the hint says
    to exclude it). Capturing reads only: the state hash does not move.
  - There is no API method for it: a game's own method calls it (`body.copy`, body.md).
- **Scene resources.** The optional top-level `"resources": {"<plugin>.<Type>": <json>}` sets
  resources by NAME when the scene is instantiated. Each value is a JSON **merge patch** (RFC
  7386) onto the resource's current JSON: given fields are set, `null` deletes (the field's
  default comes back on deserialization), others stay. Patches are applied in NAME order after
  the entities spawned, through the resource's own deserializer, so validation is the same as
  `world.set_resource`.
  - `"@name"` strings resolve against the scene's top-level names, then a uniquely named world
    entity (not one that `clear` is about to despawn).
  - Unknown names fail with `similar`; opaque resources (`INSPECT = false`, such as
    `physics.World`) are refused with a hint to use their plugin API.
  - `scene.load` returns the names in `"resources"`. Typical use: `{"physics.Settings":
    {"length_unit": 0.05}}` for a level of centimetre CAD parts.
- `scene.spawn {at: {pos, rot}}` places the prefab root and transforms the other entities with
  it, using `libm` sin/cos so results are deterministic. A root without a `core.Transform2D`
  gets one.
- **Atomic.** On any failure, entities spawned so far are despawned and resources already
  patched get their previous value back. With `clear: true`, the old entities are despawned only
  after the new ones have spawned and the resources were set; resources the scene does not name
  are kept. Entity generations may advance on failure.
- **Determinism.** Entities spawn in file order and components are set in name order.
  - Inside a tick, only files that are already loaded can be used. Package scenes and prefabs
    are preloaded, so `scene.spawn` and `scene.load` (without `clear`) work from scripts.
  - `scene.load` of a file that is not loaded (created after mounting) is refused inside a
    tick, with a hint.
  - From the control plane, a sync backend reads the file at once; a read that fails is an
    error (NOT_FOUND with `reason`, `hint`, `similar`), never "pending".
  - On the web backend (or while packages mount), `scene.load` returns `{"pending": true}`.
- **Who needs to know that a scene was loaded** reads the runtime counters
  `gv_assets::scene::SceneLoads { loaded, cleared }`: the scene loads the control plane made
  between ticks (the start scene, `scene.load`, a project made new), and how many of them
  replaced the world. They only grow and are never state. The game's effect pool empties
  itself by them and lets a loaded scene settle in silence (effect.md).
    The file is requested as Critical, and the load is applied by `pump` before the gate
    opens. If the read or the scene fails then, the load is dropped, logged, and listed in
    `scene.list` `failed_loads` (`SceneErrors`, the 16 most recent plus a total); gv_engine
    exits 4 when that was the start scene, or in a run that ends by itself with no agent.
- **`scene.save`** writes entities in index order, optionally filtered by `with` and `exclude`:
  - entity ids among the saved entities become `"@name"`;
  - a referenced entity without a unique name gets a generated name such as `entity_<index>`;
  - strings that start with `@` are escaped as `@@`;
  - `core.Name` goes into `name`;
  - `resources: ["physics.Settings", ...]` adds those resources' full JSON values to the
    scene's `"resources"` (entity ids in them become `"@name"` too). Opaque or unknown names are
    errors (with `similar`).
  - with `with`, every live entity the saved ones reference is saved too, transitively
    (`include_referenced`, default true when `with` is given; e.g. the bodies of saved
    `physics.Joint`s), so the file has no raw ids;
  - references that still point outside the saved set (opted out, or already dead) are
    written as raw ids, which would bind to whatever entity has that id when loaded. The reply
    lists them as `dangling: [{entity, name, component | resource, pointer, id, alive}]` plus a
    `warnings` line, also for `dry_run`.
  
  The file is written into a **folder** package (`"core:/scenes/x.scene.json"`; native or sync
  backends only). `dry_run: true` returns the JSON and works everywhere. Saving and then loading
  reproduces the same world, which is tested by comparing state hashes.

## API

| method | flags | summary |
|---|---|---|
| `assets.packages {}` | read, host | packages (state, load order, errors + hints), overrides, warnings, start scene, main scripts |
| `assets.list {prefix?, state?, source?, limit?, offset?}` | read, host | files through the VFS (`source:"files"`) or cache entries (`"cache"`), with state and generation |
| `assets.info {path}` | read, host | resolution, providers, cache entry, decoded summary (mesh stats, text preview, ...) |
| `assets.request {path, priority?, wait?}` | mutates, host | start loading; `wait` loads synchronously where possible (refused inside a stage); retries a failed load |
| `assets.cancel {path}` | mutates, host | drop a pending load or cached data (refused inside a stage) |
| `assets.reload {path?, force?}` | mutates, host | reload one asset, or rescan packages and reload changed files (failed ones too); simulation files reload synchronously on sync backends. Refused inside a stage (a mid-tick remount or generation bump would change what the rest of the tick reads) |
| `assets.stats {}` | read, host | counters: states, bytes cached vs budget, in flight, decode ms, evictions, hot reloads |
| `assets.enable_package {id, enabled?}` | mutates, control-only | enable or disable a package and remount (refused inside a stage) |
| `scene.load {path, clear?}` | mutates | instantiate a scene (entities, prefab instances, resource patches) |
| `scene.save {path, with?, exclude?, resources?, dry_run?, include_referenced?}` | mutates, host | write entities (and chosen resources) as a scene into a package folder; reports `dangling` raw-id references |
| `scene.spawn {prefab, at?, name?, vars?}` | mutates | instantiate a prefab; returns `root` and every entity |
| `scene.list {prefix?}` | read, host | scenes, prefabs (serving package, overrides, `redirected_to`), start scene, pending loads, recently failed loads (`failed_loads`: path, error, hint) |
| `scene.prefab_info {prefab}` | read | a prefab's doc, vars (defaults; `null` = required), anchors, `meta` (the file's free JSON, `{}` when none), components and child entities; for a cooked part (`<pkg>:/parts/<stem>.part.json`) also its mass, anchors and design `parameters` (gear `N` teeth, `module`, pitch radius `rp`, ...). The part is omitted inside ticks (it may be a file created after mounting, which is not preloaded) |

The `bundle.*` methods (new, write, export, import, download, list, info, read, remove) are
listed in docs/systems/bundles.md. `assets.list` and `assets.info` report a bundle's files with
`source: "bundle"` (imported) or `"draft"`.

All parameter structs use `deny_unknown_fields`. Every error carries `data.hint`, and
`data.similar` where it helps. `host` methods (IO state, files, package listings) are refused
from Lua hooks (scripting.md "What scripts may call"); scripts use `scene.load/spawn/prefab_info`
and get their assets through the loading gate.

## Components, resources, systems

- Components and resources: none of its own. Scenes use registered components and resources by
  name, for example `core.Transform2D`, `core.Name` and `physics.Settings`. `Assets`, `PendingScenes`, `SceneErrors` and `GateWarned` are
  runtime resources and are never snapshotted.
- Systems:
  - `assets.poll` (Frame, order -1000) calls `pump`: IO completions, decodes, queue, hot reload,
    eviction, pending scene loads, and perf gauges (`assets.sim_pending`, `assets.in_flight`,
    `assets.queued`, `assets.bytes_cached`, `assets.decode_ms`).
  - `assets.gate_check` (PreTick, order `i32::MIN`) warns once if ticks run while the gate is
    closed.
  - `assets.drop_pending_scenes` (PostRestore, order 0) drops pending scene loads.

## Determinism

- No `HashMap` anywhere: queues, tables and lists are `BTreeMap`/`BTreeSet`/`Vec`.
- Resolution order depends only on the roots and on names.
- IO completion order never reaches the simulation: Critical assets gate ticks, and inside ticks
  scenes and prefabs use only cached files.
- Cache warmth never reaches it either: package simulation files are all in memory from the
  mount on, whatever this process loaded before, and failed ones stay failed until their file
  changes or someone asks (no re-reads whose outcome depends on timing).
- Prefab placement uses `libm`. GLB math is plain f64. JSON numbers are parsed by serde_json,
  without float formatting round trips.
- Golden test: `tests/scenes.rs::golden_scene_state_hash_matches_across_platforms`. A scene with
  nested prefabs, merge patches and rotated placements, followed by 10 ticks, gives
  `799747e9391ab99a` both natively and under `cargo wtest`.

## Performance

Measured on an Apple M-series laptop with `tests/perf.rs`. Files are in the OS cache, and node
uses NODERAWFS. Native numbers come first, wasm numbers (node) second.

| operation | native (release) | wasm/node (release) |
|---|---|---|
| mount 20 packages / 4000 files | 20.5 ms | 76 ms |
| resolve `/x` through a 20-deep stack | 0.5 µs | 1.1 µs |
| load 400 × 256 KiB (thread pool / sync) | 22 ms ≈ 4.5 GB/s / 30 ms | 47 ms (sync) |
| decode `.gvmesh`, 100k triangles (5.4 MiB) | 1.9 ms | 6.1 ms |
| decode `.glb`, 100k triangles (5.7 MiB) | 5.6 ms | 13 ms |
| GVPK pack 1000 × 4 KiB / mount / load all 1000 | 33 / 1.1 / 24 ms | 75 / 2.8 / 45 ms |
| `scene.load` 1000 entities (500 via prefab) | 5.0 ms | 8.8 ms |
| `scene.spawn` (via the API, with placement) | 10 µs each | 27 µs each |
| `scene.save` dry run, 2000 entities | 12 ms | 23 ms |
| `capture_entities` / `spawn_resolved` of it, 10 000 entities (debug test build) | 72 / 48 ms | 101 / 62 ms |

Reproduce with `cargo test -p gv_assets --release --test perf -- --ignored --nocapture`.

## Tests

- `cargo test -p gv_assets` and `cargo wtest -p gv_assets` (everything except the
  native-only hot reload test also runs under node):
  - **unit tests:** version requirements, resolution order, cascades, cycles, engine
    requirements, shadowing, manifest errors, GVPK round trip and corruption, cooked formats.
  - **`tests/packages.rs`:** resolution against real directories, the override stack (implicit,
    explicit, remount), GVPK mounting and shadowing, and `packages/core` with `test_mod`.
  - **`tests/loading.rs`:**
    - a generated SolidCraft-style GLB, including mirroring and helper nodes;
    - decoders running through the cache;
    - async completion through `poll`, and priority order;
    - the loading gate with Critical assets;
    - LRU eviction and cancellation;
    - API errors;
    - native hot reload: generation bump, and a broken edit keeping the old data.
  - **`tests/scenes.rs`:**
    - `@refs` and save/load round trips, including a state-hash comparison;
    - atomic failures;
    - scene `"resources"`: merge patch, `"@name"` refs, NAME order, unknown/opaque/invalid
      values rolled back together with the entities (also with `clear`), `scene.save
      {resources}` round trip;
    - prefab vars, placement and nesting;
    - in-tick rules;
    - `scene.list`;
    - prefab overrides with and without `test_mod`, using a plain test scene (core components
      and core prefabs only; the former start scene);
    - the repo start scene, the mechanical showcase:
      - it parses, and sets `physics.Settings.length_unit` 0.05;
      - every prefab it uses resolves to `core:/prefabs/parts/`;
      - without the physics plugin its load fails atomically on `physics.Settings`;
      - the machine itself is tested in `apps/gravivarg/tests/showcase.rs`, see physics.md
        "Showcase";
    - the golden hash.
  - **`tests/scene_api.rs`:** `scene.save` with references outside the saved set;
    `scene.prefab_info` of cooked parts; a prefab's `meta` comes back from `scene.prefab_info`
    as written (`{}` when there is none), is not instantiated, and a misspelt top-level field
    or a `meta` that is not an object is still an error; `resolve_prefab` gives the entities of
    a nested prefab with its patches and vars without spawning anything, and `spawn_resolved`
    makes the same world as a spawn of the file (state hash and components), names its root,
    and undoes the whole instance on a bad component; `resolve_prefab_reading` names the files
    it went through also when a nested one is broken or missing; `mount_generation` moves with
    a mount and with nothing else.
  - **`tests/capture.rs`:** `capture_entities` of two bodies of the same name, a joint and a
    pin without a pose: no raw id in the value, `@` strings escaped, poses relative to the
    origin; spawned elsewhere, the copy is moved exactly, its references bind to the copy, and
    captured at its placement it is the same value (`==`); a turned copy is the same within
    1e-6 and spawned at the origin it is where it was; references outside the list (alive and
    dead) are taken out as a field, an element or a whole component and reported; an empty
    list, a dead entity, an entity listed twice, an unknown `exclude`, a non-finite origin and
    a component without a JSON form are structured errors and leave the state hash as it was;
    10 000 entities in a chain of references capture and spawn whole.
  - **`tests/bundles.rs`** and **`tests/download.rs`** (native): asset bundles, see
    docs/systems/bundles.md "Tests".
  - **`tests/web.rs`** (wasm only): the fetch backend through `gv_io.js`, covering async
    mounting through `index.json`, GVPK range reads, the gate, pending scene loads and a
    deleted-file error.
  - **`tests/gate.rs`**: mount-time preload (Critical, pinned, ready; stack paths share it);
    corrupt and missing Critical files (failed at once, gate open, one read and one warning
    however often requested, retried on an explicit request and when the file changes); a
    scene whose read fails (an error on sync backends; on an asynchronous backend the pending
    load fails, leaves the gate and is listed in `failed_loads`); a restore dropping a pending
    `scene.load {clear: true}`; `enable_package` swapping overridden simulation files before
    the next tick.

## Known limits

- **GVPK compression is per entry** (v2, deflate): no solid compression across entries, so
  many tiny files compress less well than one stream would.
- **No mesh LODs or meshopt processing on `.glb` import.** That belongs to the cook step
  (gv_cook); the runtime decoder produces a single LOD.
- **The browser cannot hot reload.** `assets.reload` re-fetches the data; there is no file
  watching.
- **Files created after mounting are not preloaded.** Their first use inside a tick requests
  them and ends the batch (same tick for every driver), but a process that mounts with the
  file present has it from the start. `assets.reload {}` remounts and preloads them.
- **Browser mounting needs `index.json`.** It is generated by a tool (`build_root_index`); wiring
  this into `cargo xtask web` is an integration item.
- **Range requests require server support.** A server that ignores `Range` still works, because
  the archive is sliced on the client, but the whole archive is downloaded.
- **`scene.save` limits.**
  - It writes only to folder packages, through sync backends.
  - Opaque resources and component data that is not JSON-reflectable cannot be saved.
  - A saved resource is written whole and loaded as a merge patch: every field is set, but map
    entries the target has and the saved value lacks survive (a merge patch cannot say
    "replace"). Structs with fixed fields round-trip exactly.
  - References are detected as strings shaped like an `Entity` (`"<n>v<g>"`). Loading does
    not reject raw ids: a label such as `"3v3"` is indistinguishable from one, so the save
    side reports them (`dangling`) instead.
- **The world fallback for `"@name"` must be unique.** Multiple entities with the same name are
  an error, not a guess.
- **Two decode paths on native.** The thread pool decodes off the main thread, so the decode
  budget only applies to the sync and web paths.
- **Package enable/disable is control-plane only.** Remounting during a tick could change which
  files resolve mid-simulation.
