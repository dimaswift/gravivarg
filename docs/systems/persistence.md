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

The writer enforces the reader's limits (`SaveFile::try_encode`): a header over 1 MiB or a
thumbnail over 4 MiB is refused with `INVALID_PARAMS` before any file is touched, and labels are
limited to 1024 characters (`MAX_LABEL_LEN`). So a save that was written can always be loaded,
and a refused write never replaces the previous save of that name. `set_thumbnail` drops images
over the limit with a warning.

## Storage backends (`storage.rs`)

`trait Storage` uses keys such as `saves/slot1.gvsave` and `settings.json`. Its methods are
`read`, `read_prefix`, `write` (atomic), `delete`, `rename`, `list(dir)`, `flush`, `ready`,
`take_warnings`, `persistent` (data outlives the process or page) and `flushed` (every completed
write is on durable storage).

| backend | used for | notes |
|---|---|---|
| `DirStorage` | native default; wasm under node | Writes a temp file of its own in the same directory (`<file>.<pid>.<n>.tmp`, created exclusively), calls `sync_all`, then renames it over the target, so a crash leaves either the old or the new file, never half of one, and two engines sharing a data directory never write into each other's temp file (the last rename wins, whole). `list` skips dotfiles and temp files. A process killed between the create and the rename leaves its temp file behind: the first `ready()` (the first `persist.frame` or save call) removes such leftovers, only names of exactly that pattern that are at least an hour old (another engine's write in progress is never touched), in the root and two directory levels below (not hidden directories or symlinks), looking at no more than 4096 entries, and logs how many it removed. |
| `IdbfsStorage` | browser default | A `DirStorage` on an IDBFS mount (`/gravivarg`). Loads with `FS.syncfs(true)`, during which `ready()` is false; once loaded it sweeps stale temp files like `DirStorage`. See **Browser durability** below. |
| `MemoryStorage` | tests, tools | A shared `Rc<RefCell<BTreeMap>>`. Clones see the same files, so a test can "restart" the app and keep its storage. `persistent` is false. |

**Data directory** (`default_data_dir`):

1. `$GV_DATA_DIR`
2. otherwise `.gravivarg/` in the working directory, for debug builds and for wasm under node
3. otherwise the per-user directory: `~/Library/Application Support/gravivarg` on macOS, or
   `$XDG_DATA_HOME/gravivarg` (default `~/.local/share/gravivarg`) elsewhere

`PersistPlugin::data_dir` overrides this. `save.list` reports the backend, its location,
`persistent` and `flushed`.

**wasm under node** (`node gravivarg.js`, `engine_launch node`, `cargo wtest`) uses a
`DirStorage` on the host disk, like the native binary: `$GV_DATA_DIR` (also read from node's
`process.env`) or `.gravivarg/` in the working directory. A probe file checks that the
directory really is on the host (NODERAWFS test binaries, or the engine's NODEFS mount of the
working directory); otherwise it is mounted with NODEFS. If that fails too, the saves stay in
memory: `persistent` is false and a warning is logged once. The probe makes no folder that
stays: the folders it had to create (`.gravivarg/` itself) are removed again, so an engine
that saves nothing leaves nothing (every wasm test that boots an engine used to leave an empty
`.gravivarg/` in its crate's folder); the first save makes them for good.

**Browser build.** Link with `-lidbfs.js` and keep `FS` reachable from `emscripten_run_script`:
no Closure-compiled FS, and `DYNAMIC_EXECUTION` must stay enabled.

If IDBFS is not linked, the storage falls back to MEMFS (`persistent: false`) and logs this once.
While IndexedDB is loading, save calls return `BAD_STATE` with the hint "retry after the next
frame". If IndexedDB fails, the error is reported and the storage keeps working in memory.

**Browser durability.** A write lands in the IDBFS mount (memory) and returns; IndexedDB gets
it asynchronously. To keep that window short and observable:

- every write, rename and delete counts a generation (`gen`) and starts `FS.syncfs(false)` right
  away, not at the end of the frame. While a sync runs, another is re-armed from its callback,
  so no write waits for a later frame (a hidden tab runs no frames);
- `pagehide` and `visibilitychange` to hidden also start a sync (best effort: the browser
  usually lets the IndexedDB transaction finish);
- `save.write` replies `durable: false` in the browser (natively `true`: the file was fsynced),
  and `save.list` reports `flushed: true` once IndexedDB has every completed write. An agent
  that reloads the page right after saving should poll `save.list` until `flushed` is true;
- a failed sync is logged and retried every frame.

## API

| method | flags | summary |
|---|---|---|
| `save.write {name, label?, thumbnail?}` | mutates, no_rollback, host | Write a save: header + snapshot (+ a base64 PNG thumbnail, or the last `set_thumbnail`). The reply includes `persistent` and `durable`. Called from a tick (a Rust game system), it is **queued** and written at the end of that tick; the reply has `queued: true`. `autosave*` names are reserved; labels are at most 1024 characters. |
| `save.load {name}` | mutates, control-only | Restore a save. Returns the tick, the hash, `missing_packages`, `version_mismatches`, `added_packages`, `orphans`, `orphan_resources`, `notes`, `warnings` and `ms`. |
| `save.list {}` | read, host | Saves, newest first (name, kind, label, tick, time, bytes, packages, entities, has_thumbnail), plus the backend, its location, `persistent`, `flushed`, queued saves, the autosave policy and stats. |
| `save.info {name, thumbnail?}` | read, host | One save's header. `thumbnail: true` adds the PNG as base64. |
| `save.delete {name}` | mutates, no_rollback, host | Delete a slot. `NOT_FOUND` lists the existing saves. |
| `save.rename {name, to}` | mutates, no_rollback, host | Rename a slot (the file is renamed; the header does not hold the name). `NOT_FOUND` lists the saves; a target taken by another save, in any letter case, is `BAD_STATE` with `data.taken`; `autosave*` targets are reserved. The game's projects use it ([editor.md](editor.md)). |
| `save.autosave {every_ticks?, keep?, now?}` | mutates, no_rollback, host | Get or set the autosave policy. `now: true` writes an autosave immediately, or at the end of the tick when called inside one. |
| `settings.get {key?}` | read, host | The whole settings object, or one dotted key such as `audio.master_volume`. |
| `settings.set {key, value}` | mutates, no_rollback, host | Set a dotted key (`null` removes it), write `settings.json` atomically, and return the old value. |

Names are 1 to 64 characters from `[A-Za-z0-9_-]`. Names that differ only in letter case are
one file on macOS and Windows but two in memory and IndexedDB, so every backend behaves the
same way: writing `Slot` while `slot` exists is refused (`INVALID_PARAMS`, `data.existing`,
hint: use `"slot"`), and `save.load`, `save.info` and `save.delete` need the exact name
(`NOT_FOUND` with `similar: ["slot"]`). Every parameter struct uses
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
3. Take a backup snapshot, then `App::restore` (which validates the whole image before touching
   the world). If restore fails, for example because a component was saved with a different
   layout, the previous state is kept, `data.world_restored` is `true`, and the error names the
   failing part (`data.part`, `data.name`, `data.row`, `data.entity`) with a hint for it.
   Layouts are compared by fingerprint (ARCHITECTURE §8): the type's canonical schema
   plus a trace of what postcard reads, covering field order and every enum variant (including
   the paths a hand-written impl takes by a version tag it read). A field reordered or retyped
   inside a later variant is therefore refused rather than misread (`gv_engine`'s
   tests check that every registered type is traced completely; physics.World's nested payload
   is guarded by `gv_physics::STATE_FORMAT`, now 4, pinned by a test). Saves of snapshot format 1
   carry no fingerprints and load unchecked. Old saves are refused, not migrated: re-export them
   as JSON with the build that wrote them.
4. Warn about:
   - an engine version mismatch;
   - each **missing package**, naming its orphaned component columns (for example
     `test_mod.Marker`) and resources, and how to fix it, which depends on its state in `assets.packages`:
     disabled → `assets.enable_package {"id": ..}` and load again; failed → its error, fix it
     and load again; not in any package root → add its folder with `--packages` /
     `GV_PACKAGES` and relaunch (gv-mcp: `engine_launch` args);
   - each **version mismatch**;
   - each **added package**;
   - a state hash after restore that differs from the header.
5. Reset the autosave timer to the save's tick.

Mod components and resources that are not registered become **orphans** in gv_core (`orphans`,
`orphan_resources` in the report). They survive the load and are written back unchanged by the
next save, so loading a save without its mod and then saving again does not lose the mod's
data. Re-enable the mod and load again to use them. The report's `notes` say what the restore
had to do beyond a plain load (rows of despawned entities dropped from orphan data, a resource
reset to Default, physics rebuilt from components...).

## Stages and ordering

- **Snapshots are taken only between ticks.** `save.write` (and `save.autosave {now}`) from a
  PreTick, Tick or PostTick system (Rust game code) is checked right away (name, label, case variant:
  errors go back to the caller) and queued, and `App::defer` writes it at the end of that tick,
  after PostTick and before the next tick. The save holds exactly that tick's state, however the
  ticks are batched (`sim.step {ticks: 100}` without frames included). While the browser storage
  is still loading, queued saves wait for `persist.frame`. During Frame or outside any stage,
  the save is written immediately.
- `persist.frame` also:
  - checks the autosave timer (`tick >= last + every_ticks`), with ticks counted from plugin
    build or the last load;
  - writes autosaves (and saves still queued because the storage was loading);
  - logs storage warnings;
  - calls `Storage::flush`.
- **`save.load` is control-plane only.** Restoring inside a stage would tear the running tick
  apart, and gv_core's re-entrancy guard would skip `PostRestore`. `save.load` therefore refuses
  with `BAD_STATE` and a hint inside any stage. A game shell that wants scripted loads should
  queue them and call `load_save` between frames (see integration notes).
- **Lua cannot reach saves or settings.** Every `save.*` and `settings.*` method is `host`
  (it touches the user's files), so `gv.call` from a script hook or mod refuses it with a hint;
  `script.eval` and the control plane may call them. A script that wants a save signals the game
  shell (Rust), which calls `save.write`.
- **Autosave rotation.**
  1. Write the new autosave to the staging key `saves/autosave.gvsave.new` (not listed).
  2. Rename `autosave-(keep-2)` to `autosave-(keep-1)`, and so on down to `autosave` →
     `autosave-1`.
  3. Rename the staging key to `autosave`.

  Each rename is atomic, the oldest slot falls off, and `keep` defaults to 3. A failed write
  (disk full, browser quota) leaves every existing slot untouched, so "continue" still finds the
  previous autosave.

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
- Nothing in gv_persist runs inside the simulation stages. Saves requested in a tick are
  written between ticks (`App::defer`) and autosaves in Frame; they read the world but never
  change it, so they never change the tick order or the hash.
- Golden test: `tests/persist.rs::golden_save_restore_hash_matches_across_platforms` runs a
  demo world for 60 ticks, saves, runs 25 more, loads the save, then runs 30 ticks. It gets
  `49f3e9f348a1142f` both natively and under `cargo wtest`, and the same value on a second run.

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
    flip); base64; memory and dir storage semantics, including atomic overwrite and rename;
    the stale temp sweep (old temp files of our pattern removed; fresh ones, other names, saves,
    hidden and deeper directories kept; once per open) and the temp name pattern.
  - **`tests/persist.rs`:**
    - an exact save/load round trip, comparing hashes and continuing ticks;
    - list, info and delete, including error hints;
    - a dir backend that persists across app instances;
    - saves inside ticks being queued and written at the end of their tick (also without any
      Frame stage), and `save.load` being refused inside a stage;
    - labels and thumbnails over the reader's limits refused before the old save is replaced;
    - case-variant names refused on the memory and dir backends alike;
    - autosave rotation, and a failed autosave (a storage whose writes fail) keeping every slot;
    - missing and mismatched packages giving warnings, with mod components kept as orphans and
      written back by the next save; the advice for disabled, broken and undiscovered packages;
    - `settings.get`/`settings.set`, including the corrupt-file recovery;
    - the golden hash.
- `dir_storage_concurrent_writers` (native unit test): two `DirStorage`s writing the same key
  from two threads never fail and never leave a mixed file.
- `idbfs_storage_under_node` (wasm only) runs `IdbfsStorage` under node. The mount script detects
  node and uses the host disk instead of IDBFS, so the test covers the readiness protocol,
  writes, listing and the flush call, and checks that the file reached the host directory.
- `default_storage_under_node_is_the_host_disk` (wasm only): under node the default backend is
  `dir`, persistent, on the host disk.
- `default_storage_under_node_makes_no_folder_until_it_writes` (wasm only): the probe leaves
  no folder behind; the first write makes it.
  `build.rs` links the
  test binaries with `-sNODERAWFS=1`, so the dir backend uses the real host disk under node.

## Known limits

- **The real IndexedDB path has no automated test.** Under node the backend skips IDBFS; the
  durability protocol (`gen`/`synced`, immediate sync, `pagehide`) is only exercised in a
  browser. A browser check belongs in `web/smoke.mjs`: `save.write`, poll `save.list` until
  `flushed`, reload, and expect the save.
- **Scripts cannot call `save.load` directly** (it is control-only). The proposed fix is a
  load-request hook in the engine shell; see the integration notes.
- **Durable native saves cost `fsync`**, about 10 to 17 ms on macOS. Autosaves run in Frame, so
  this is one frame hitch per autosave.
- **No compression or encryption of saves.** The snapshot is postcard, which is already compact.
- **No cloud sync, and no save versioning or migration beyond warnings.** A snapshot from an
  incompatible engine build is refused, and the current state is kept.
