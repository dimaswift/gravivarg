# Persistence: saves, settings, storage (gv_persist)

**Purpose.** gv_persist provides:

- save games built from `App::snapshot()`, with a header that agents and players can inspect;
- autosave rotation;
- user settings;
- storage backends that work on desktop (atomic files) and in the browser (IndexedDB through
  emscripten IDBFS).

Loading never corrupts the running game. If a save is missing mods, it loads with warnings, and
the mod data is kept, not lost.

Code: `crates/gv_persist`. API groups: `save.*` and `settings.*`. Log target: `persist`.
CONTRACT: `PersistPlugin`. Fields may be added.

```rust
app.add_plugin(gv_persist::PersistPlugin::default());          // native dir / browser IDBFS
app.add_plugin(gv_persist::PersistPlugin { memory: true, ..Default::default() });   // tests
app.add_plugin(gv_persist::PersistPlugin { autosave_every_ticks: 3600, autosave_keep: 3, ..Default::default() });
```

Add it after `gv_assets::AssetsPlugin`, which provides the package list stored in each header.
If the assets plugin is missing, saves still work, but their header lists no packages.

## Save file format (`format.rs`, `.gvsave`)

```
0   "GVSAVE"            magic (6 bytes)
6   u16  format = 1      little endian, like every integer below
8   u32  header_len      <= 1 MiB
12  u32  thumbnail_len   <= 4 MiB, 0 = none
16  u64  snapshot_len
24  header JSON          SaveHeader
..  thumbnail PNG        optional
..  snapshot             App::snapshot() bytes (gv_core postcard, unchanged)
```

`SaveHeader` contains:

- `engine_version`
- `packages`: `[{id, version}]` in load order
- `tick`
- `state_hash`: hex FNV-1a of the snapshot, the same as `snapshot.hash` at save time
- `unix_time`
- `label`
- `kind`: `manual` or `autosave`
- `entities`

The header is plain JSON, so `save.list` reads only the preamble and the header
(`Storage::read_prefix`), never the snapshot. `SaveFile::decode` checks the magic, the version,
every length against the file size, and the snapshot hash. A truncated or flipped byte produces a
clear error and never a panic.

## Storage backends (`storage.rs`)

`trait Storage` uses keys such as `saves/slot1.gvsave` and `settings.json`. Its methods are
`read`, `read_prefix`, `write` (atomic), `delete`, `rename`, `list(dir)`, `flush`, `ready` and
`take_warnings`.

| backend | used for | notes |
|---|---|---|
| `DirStorage` | native default | Writes a temp file in the same directory, calls `sync_all`, then renames it over the target, so a crash leaves either the old or the new file, never half of one. `list` skips dotfiles and temp files. |
| `IdbfsStorage` | emscripten default | A `DirStorage` on an IDBFS mount (`/gravivarg`). Loads with `FS.syncfs(true)`, during which `ready()` is false. Flushes with `FS.syncfs(false)` at most once per frame, and only when there are writes. |
| `MemoryStorage` | tests, tools | A shared `Rc<RefCell<BTreeMap>>`. Clones see the same files, so a test can "restart" the app and keep its storage. |

**Data directory** (`default_data_dir`):

1. `$GV_DATA_DIR`
2. otherwise `.gravivarg/` in the working directory, for debug builds and for wasm
3. otherwise the per-user directory: `~/Library/Application Support/gravivarg` on macOS, or
   `$XDG_DATA_HOME/gravivarg` (default `~/.local/share/gravivarg`) elsewhere

`PersistPlugin::data_dir` overrides this. `save.list` reports the backend and its location.

**Browser build.** Link with `-lidbfs.js` and keep `FS` reachable from `emscripten_run_script`:
no Closure-compiled FS, and `DYNAMIC_EXECUTION` must stay enabled.

If IDBFS is not linked, or under node, the storage falls back to the plain emscripten FS: MEMFS,
or the host disk with NODERAWFS. In a browser without IDBFS the fallback is logged once. While
IndexedDB is loading, save
calls return `BAD_STATE` with the hint "retry after the next frame". If IndexedDB fails, the
error is reported and the storage keeps working in memory.

## API

| method | flags | summary |
|---|---|---|
| `save.write {name, label?, thumbnail?}` | mutates | Write a save: header + snapshot (+ a base64 PNG thumbnail, or the last `set_thumbnail`). Called from a tick (scripts), it is **queued** and written at the end of the frame; the reply has `queued: true`. `autosave*` names are reserved. |
| `save.load {name}` | mutates, control-only | Restore a save. Returns the tick, the hash, `missing_packages`, `version_mismatches`, `added_packages`, `orphans`, `warnings` and `ms`. |
| `save.list {}` | read | Saves, newest first (name, kind, label, tick, time, bytes, packages, entities, has_thumbnail), plus the backend, its location, queued saves, the autosave policy and stats. |
| `save.info {name, thumbnail?}` | read | One save's header. `thumbnail: true` adds the PNG as base64. |
| `save.delete {name}` | mutates | Delete a slot. `NOT_FOUND` lists the existing saves. |
| `save.autosave {every_ticks?, keep?, now?}` | mutates | Get or set the autosave policy. `now: true` writes an autosave immediately, or queues it when called inside a tick. |
| `settings.get {key?}` | read | The whole settings object, or one dotted key such as `audio.master_volume`. |
| `settings.set {key, value}` | mutates | Set a dotted key (`null` removes it), write `settings.json` atomically, and return the old value. |

Names are 1 to 64 characters from `[A-Za-z0-9_-]`. Every parameter struct uses
`deny_unknown_fields`, and every error has a hint. Examples: an unknown save lists the existing
ones, a bad name shows the allowed characters, and `save.load` inside a tick says to call it from
the control plane.

Rust API for the engine and tools:

- `write_save(app, SaveRequest::new("slot1").label(".."))`
- `load_save(app, name)`
- `list_saves`, `save_info`, `delete_save`
- `get_setting`, `set_setting`
- `set_thumbnail(app, Some(png))`: the renderer can call this every few seconds with a small
  capture.

## Load semantics

`save.load` runs these steps:

1. Read the file and decode it, verifying its hash. On error nothing changes.
2. Compare the header's packages with the loaded ones.
3. Take a backup snapshot, then `App::restore`. If restore fails, for example because of an
   incompatible snapshot layout, the backup is restored, `data.world_restored` is `true`, and
   the error says the previous state was kept.
4. Warn about:
   - an engine version mismatch;
   - each **missing package**, naming its orphaned component columns (for example
     `test_mod.Marker`) and how to fix it with `assets.enable_package {"id": ..}` followed by
     loading again;
   - each **version mismatch**;
   - each **added package**;
   - a state hash after restore that differs from the header.
5. Reset the autosave timer to the save's tick.

Mod components that are not registered become **orphan columns** in gv_core. They survive the
load and are written back unchanged by the next save, so loading a save without its mod and then
saving again does not lose the mod's data. Re-enable the mod and load again to use them.
Limitation: gv_core drops unknown *resources* on restore (see Known limits).

## Stages and ordering

- **Snapshots are taken only between ticks.** `save.write` from a PreTick, Tick or PostTick
  system (a script) is queued, and the `persist.frame` system (Frame stage, order 900) writes it
  after the tick. During Frame or outside any stage, the save is written immediately.
- `persist.frame` also:
  - checks the autosave timer (`tick >= last + every_ticks`), with ticks counted from plugin
    build or the last load;
  - writes autosaves;
  - logs storage warnings;
  - calls `Storage::flush`.
- **`save.load` is control-plane only.** Restoring inside a stage would tear the running tick
  apart, and gv_core's re-entrancy guard would skip `PostRestore`. `save.load` therefore refuses
  with `BAD_STATE` and a hint inside any stage. A game shell that wants scripted loads should
  queue them and call `load_save` between frames (see integration notes).
- **Autosave rotation.**
  1. Rename `autosave-(keep-2)` to `autosave-(keep-1)`, and so on down to `autosave` →
     `autosave-1`.
  2. Write the new `autosave`.
  
  Each rename is atomic, the oldest slot falls off, and `keep` defaults to 3.

## Settings

`settings.json` is a JSON object for data outside the simulation: volume, quality, key bindings.
Settings are never part of snapshots and never affect the simulation hash.

- Keys are dotted paths. Intermediate objects are created when needed.
- The file is loaded lazily the first time a setting is read or written.
- A corrupt `settings.json` is moved aside to `settings.json.bad` with a warning, and the
  settings start empty.

## Determinism

- The snapshot bytes are gv_core's own, and the save format only wraps them. A save restores
  exactly: `snapshot.hash` after `save.load` equals the hash at `save.write`, and continuing N ticks
  gives the same hash as an uninterrupted run.
- Nothing in gv_persist runs inside the simulation stages. Autosaves and queued saves are
  written in Frame, so they never change the tick order.
- Golden test: `tests/persist.rs::golden_save_restore_hash_matches_across_platforms` runs a
  demo world for 60 ticks, saves, runs 25 more, loads the save, then runs 30 ticks. It gets
  `f39d211660c0acfe` both natively and under `cargo wtest`, and the same value on a second run.

## Performance

Measured with `tests/perf.rs`: Transform2D and Name entities, release builds, Apple M-series.
`dir` includes `fsync`. Each cell is save.write / save.load, in ms.

| entities (file size) | memory, native | dir, native | memory, wasm/node | dir, wasm/node (NODERAWFS) |
|---|---|---|---|---|
| 1k (0.02 MiB) | 0.20 / 0.68 | 16.7 / 0.70 | 5.4 / 5.4 | 2.4 / 2.5 |
| 10k (0.23 MiB) | 1.6 / 6.4 | 9.5 / 6.8 | 4.6 / 14.5 | 4.5 / 13.8 |
| 100k (2.53 MiB) | 15.9 / 69 | 22.7 / 68 | 39 / 129 | 46 / 135 |

- `save.list` is under 0.3 ms natively and under 1.2 ms on wasm with a few saves, because it
  reads only the headers.
- Load time is dominated by `App::restore`, which decodes and rebuilds the world, plus a rehash.
- The 1k `dir` write on macOS is dominated by the first `fsync` of a new directory.

Reproduce with `cargo test -p gv_persist --release --test perf -- --ignored --nocapture`.

## Tests

- `cargo test -p gv_persist` and `cargo wtest -p gv_persist` both run:
  - **unit tests:** format round trip; corruption (truncated, bad magic, bad lengths, hash
    flip); base64; memory and dir storage semantics, including atomic overwrite and rename.
  - **`tests/persist.rs`:**
    - an exact save/load round trip, comparing hashes and continuing ticks;
    - list, info and delete, including error hints;
    - a dir backend that persists across app instances;
    - saves inside ticks being queued, and `save.load` being refused inside a stage;
    - autosave rotation;
    - missing and mismatched packages giving warnings, with mod components kept as orphans and
      written back by the next save;
    - `settings.get`/`settings.set`, including the corrupt-file recovery;
    - the golden hash.
- `idbfs_storage_under_node` (wasm only) runs `IdbfsStorage` under node. The mount script detects
  node and uses the host disk instead of IDBFS, so the test covers the readiness protocol,
  writes, listing and the flush call, and checks that the file reached the host directory.
  `build.rs` links the
  test binaries with `-sNODERAWFS=1`, so the dir backend uses the real host disk under node.

## Known limits

- **The real IndexedDB path is untested.** Mounting IDBFS and calling `FS.syncfs` have not been
  executed; under node the backend skips IDBFS. It needs one run in a browser.
- **Scripts cannot call `save.load` directly** (it is control-only). The proposed fix is a
  load-request hook in the engine shell; see the integration notes.
- **Unknown resources are dropped by gv_core on restore**, so a mod's *resources*, unlike its
  components, are lost when its save is loaded without it.
- **Durable native saves cost `fsync`**, about 10 to 17 ms on macOS. Autosaves run in Frame, so
  this is one frame hitch per autosave.
- **No compression or encryption of saves.** The snapshot is postcard, which is already compact.
- **No cloud sync, and no save versioning or migration beyond warnings.** A snapshot from an
  incompatible engine build is refused, and the current state is kept.
