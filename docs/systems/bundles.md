# Asset bundles (gv_assets `bundle`)

**Purpose.** A machine an agent builds (models, textures, sounds, Lua logic, docs) leaves the
engine as **one file**, travels by URL, and is used in any other client: native, `nogpu`,
`headless`, the wasm build under node and the browser. There it mounts like a package from
`packages/`, but as **untrusted** content: namespaced, size-limited, integrity-checked, its Lua in
the existing sandbox.

Code: `crates/gv_assets/src/bundle/` (format checks, store, downloads, API), the `gv.import` /
`script.call` half in `crates/gv_script`, boot options in `crates/gv_engine`, browser and node
downloads in `crates/gv_assets/js/gv_bundle.js`. API group: `bundle.*`. Log target: `assets`.

## Design in one paragraph

A bundle **is a package archive**: a GVPK file (the format of `<root>/<id>.gvpk`, extended with
per-entry deflate) whose `package.toml` is an ordinary manifest. Nothing parallel to packages
exists: an imported bundle is one more mount in the VFS, its files are `"<id>:/path"` assets,
its `[scripts] main` is a mod main script run by `script.load_mod`, its prefabs and scenes load
with `scene.*`. What differs is **where the bytes live and how much they are trusted**: imported
bundles live in memory in the asset cache's **bundle store** (so the browser, which cannot write
files that `fetch` can read, works like native), and every mount from the store follows the
bundle rules below. The same file dropped into a package root (`packages/`) is a trusted package
like any other: trust comes from where content is mounted, not from the file.

## The file

```
GVPK v2 (v1 + deflate): little-endian
0   "GVPK"  u32 version=2  u64 index_offset  u64 index_len  u64 index_hash (FNV-1a 64 of the index)
32  entry data, contiguous, in index order
    index: u32 count, per entry: u16 path_len, path, u64 offset, u64 len (stored bytes),
           u64 raw_len, u64 hash (FNV-1a 64 of the stored bytes), u32 flags (0 stored, 1 deflate)
```

- v1 archives (no `raw_len`, flags 0) keep loading; `GvpkWriter::finish()` still writes v1 so
  cooked output and its goldens do not change. Bundles are written as v2: an entry is deflated
  (miniz_oxide, level 9, deterministic) when that saves at least 1/8 of its size, else stored.
  Already-compressed files (`.png`, `.ogg`, `.qoa`) stay stored.
- Compressed entries work everywhere archives do: package roots (native, node, browser range
  requests) and the bundle store. The stored bytes are hash-checked, then inflated into a buffer
  of exactly `raw_len` bytes; a stream that yields more or less is an error.
- **Reproducible**: the same files give byte-identical bundles on every platform (sorted entries,
  fixed compressor), so the content hash of an export is stable native vs wasm.
- **Content hash** = SHA-256 of the whole file (lower-case hex). Every import and export reports
  it; `sha256` params and a `#sha256=<hex>` URL fragment pin it.

## Bundle rules (what untrusted content may do)

Checked by `bundle::verify` on every import and download, and on export (a bundle that exports is
a bundle that imports). Every refusal is a structured error with `data.hint`; most also name the
offending `data.path` / `data.entry` / `data.limit`.

| Rule | Why |
|---|---|
| **Limits** (`BundleLimits`, defaults): file ≤ 64 MiB, ≤ 4096 entries, entry ≤ 64 MiB raw, total ≤ 256 MiB raw, per-entry and whole-bundle ratio raw/stored ≤ 200, path ≤ 255 bytes and ≤ 16 segments; downloads stop reading past the file limit | decompression bombs, memory exhaustion (the header's `raw_len` and the index's entry count are checked before any allocation) |
| **Paths**: segments of `[A-Za-z0-9_.-]`, none empty, `.` or `..`, none starting with `.`, no `\`, no case-insensitive duplicates | path traversal / zip-slip (bundles are never unpacked to disk, but the same rules keep a later unpack safe) |
| **File kinds** (allowlist by extension, content sniffed): `package.toml`; text `.lua .json .md .txt` (UTF-8); `.gvmesh .gvcol .part.json .glb` (decoded with the engine's guarded decoders); `.png .wav .ogg .qoa` (magic checked) | no native code, scripts or binaries of other kinds ride along |
| **Manifest**: valid `package.toml`; no `[overrides]`; no `[scenes] start`; `id` not taken by a package in a root | a bundle cannot redirect or replace another package's files, nor take over the game's start scene |
| **Namespacing**: bundle mounts never serve stack paths (`"/x"`); their files are only `"<id>:/x"`. Stack listings (`assets.list {prefix:"/..."}`, UI panel discovery) skip them | a bundle cannot shadow `/prefabs/marker.prefab.json` or add a UI panel behind the user's back |
| **Lua**: only through the existing sandbox (gv_script); the bundle's functions run under the caller's hook budget, never with `host` methods: `script.call` runs them under hook rules, `gv.import` is refused in `script.eval` (which may call host methods), and `script.eval {entity}` in the env of an entity running a bundle's script follows hook rules (`hook_rules: <id>` in the reply) | no file, clock, settings or save access; deterministic |
| **Game registries** (the game, not the engine): a bundle's `prefabs/kinds/*.prefab.json` adds no part kind, its `tables/materials.json` no material and its `tables/effects.json` no effect; `build.catalog`, `body.materials` and `effect.list` list such a file in `skipped` with that reason (workshop.md, body.md, effect.md) | the toolbox, what things are made of and what they sound like are the user's packages' to say, like UI panels; a mod still spawns its prefabs (`scene.spawn`) and defines materials for a world (`body.define_material`), which is state the snapshot carries. Effects are not state: the control plane (an agent, not a bundle's script) adds one with `effect.define`, and it stays while bundles are made and written (`bundle.new`, `bundle.write`), until a table file of a package is read again; a bundle's script plays the effects that exist with `effect.emit` |
| **Asset ids**: the cache keys assets by a 64-bit hash of the path and refuses a path whose id another path already holds | a crafted file name cannot be served in place of a root asset |
| **State**: a bundle's Lua keeps state where every script does, in `self.vars` (`script.Script` of its entities, `script.Mods` for its mod); Lua cannot declare components | snapshots, saves and replays cover it; no squatting on `core.*` / `physics.*` names |

## Versions, dependencies, conflicts

A bundle's `[dependencies]` are resolved with every other package (roots and store) by the
normal resolver; an import that would not end up **loaded** changes nothing and says why (missing,
disabled or mismatched dependency, with a hint to import it first). Importing id `X` when `X` is
already there:

| Situation | Outcome |
|---|---|
| a package in a root has id `X` | refused (`BAD_STATE`, `data.conflict: "package"`): bundles never replace packages |
| installed `X` has the same SHA-256 | nothing to do (`status: "unchanged"`) |
| new version > installed | upgrade, unless another package's `[dependencies] X = req` (a bundle's, or a root package's that mounted with `X`) rejects the new version (refused, naming the dependent) |
| same version, different content | refused unless `replace: true` (hint: bump the version) |
| new version < installed | refused unless `replace: true` (downgrade) |

An upgrade or replace unloads the old mod script, swaps the mount (entity scripts of the package
recompile from the new bytes, like a hot reload) and loads the new mod. `bundle.remove` unmounts.
Packages (bundles or root packages) that stop loading after a replace or a remove are listed in
the reply (`broke`) and their mods are unloaded (`mods_unloaded`): their files are gone, so their
code must not keep running from what was compiled before. A package that loads again later (its
dependency imported again) gets its mod back with `script.load_mod` or a re-import.

## Lifecycle and API (`bundle.*`)

```
author (any client)                         share                  use (any other client)
bundle.new {id}            ─┐                                     bundle.import {path|base64, sha256?}
bundle.write {path, text}   │ draft (in memory, bundle rules)     bundle.download {url, sha256?}
scene.save {path:"id:/…"}   │ test: scene.spawn, script.call  →   → mounted, mod loaded
bundle.export {id, path?}  ─┘ → one .gvpk + sha256  ── URL ──►    scene.spawn {prefab:"id:/…"}
                                                                  script.call / gv.import("id")
```

| Method | Flags | Summary |
|---|---|---|
| `bundle.new {id, name?, version?, description?, authors?, dependencies?, main?, readme?}` | mutates, control-only, no_rollback | Create an empty **draft** bundle in memory and mount it (bundle rules apply, so testing it shows how it will behave once imported elsewhere). |
| `bundle.write {path, text? \| base64?, delete?}` | mutates, control-only, no_rollback | Write (or delete) one file of a draft, including `package.toml`; simulation files are loaded at once, like a mount. `scene.save` into a draft works too. |
| `bundle.export {id, path?, data?}` | host, control-only | Pack a draft or any mounted package into a bundle, verify it, write it to `path` (native, node) and/or return it as base64 (`data: true`; the browser). Returns `{sha256, bytes, raw_bytes, entries, path?, data?, warnings}`. |
| `bundle.import {path? \| base64?, sha256?, replace?, load_mod?}` | mutates, control-only, no_rollback, host | Verify, install into the bundle store, mount, preload, run its mod (`load_mod`, default true). |
| `bundle.download {url, sha256?, replace?, load_mod?, max_bytes?, timeout_s?}` | **deferred**, mutates, control-only, no_rollback | Fetch then import. The reply comes when it is mounted (or failed). While it is in flight the `"assets"` loading gate holds ticks. |
| `bundle.list {}` | host | Installed bundles, drafts, downloads in flight, recent failures (with hints). |
| `bundle.info {id}` | host | Manifest, state, files (path, size, kind), SHA-256, source, dependents, and the README text (`[package] readme`, default `README.md`). |
| `bundle.read {path}` | host | One file of any mounted package as text (or base64 for binary). |
| `bundle.remove {id}` | mutates, control-only, no_rollback | Unload its mod and unmount it. |

Lua side (gv_script):

- **`gv.import(id)`** (inside hooks) returns the `api` table of package `id`'s mod main script (a
  global `api`, or the `api` field of the module table it returns). It is frozen like every
  table a chunk leaves behind; its functions run in their own package environment under the
  caller's budget. Errors: no such package, its mod is not loaded, it has no `api`.
- **`script.call {package, function, args, budget?}`** (control-only) calls
  `api[function](args...)` from agents (MCP, code mode) in hook mode: the same sandbox and budget
  as scripts, `host` methods refused, signals it sends delivered before the reply (like
  `script.signal`). An unknown function lists the api's functions (`data.functions`,
  `data.similar`). Agent programs use it; `gv.import` there is refused with that hint.
- A mod's api keeps no state of its own: state lives in `self.vars` of the entities it acts on
  (the "State" rule above). The clockwork example sends its movement entity signals for every
  change, so that entity is the only writer of its state.

Engine (gv_engine): `--bundle=<file|url>[,…]` (repeatable; env `GV_BUNDLES`; browser
`?bundle=<url>`) imports bundles once the packages are mounted, before the mods and the start
scene: their mods load with the packages' (in mount order, `--mods=false` skips them too) and
`--scene=<id>:/scenes/x.scene.json` may start a bundle's scene. Downloads hold the `"boot"` and
`"assets"` gates, so the run starts at tick 0 with the same state however slow the network is.
A URL or file may carry `#sha256=<hex>`. In wasm, a value that is not a file is a URL relative
to the page. A bundle that cannot be read, downloaded or verified ends the run with exit code 4,
like a package root that cannot be read.

## Downloads

- **Native**: one background thread per download. `http://` with a small built-in HTTP/1.1
  client (redirects ≤ 5, each target checked like the first URL: http(s) only, no credentials,
  no spaces or control characters; chunked bodies, `Accept-Encoding: identity`, read timeout,
  size cap checked against `Content-Length` and while reading). `https://` goes through the
  system `curl` (`-q --proto =https --proto-redir =https --max-filesize --max-redirs 5`, no shell,
  no `~/.curlrc`, no downgrade to http); without curl the error says so. No credentials or
  cookies are sent. The poller ends a download at its `timeout_s` (plus one second) whatever the
  thread is doing (a DNS lookup is not bounded by socket timeouts).
- **Browser / node** (`js/gv_bundle.js`, opt-in: a wasm binary that links the JS library calls
  `bundle::net::enable_web_downloads()`, as gv_engine does; without it a download fails at once
  with `unsupported`, and binaries that do not link the library still link): `fetch(url,
  {credentials: "omit", redirect: "follow"})`, the body read as a stream and aborted past
  `max_bytes` (an error body: its first 4 KiB) (the browser decodes
  `Content-Encoding` first, so the cap is on decoded bytes). A cross-origin server must send
  `Access-Control-Allow-Origin`; a fetch that fails without a status gets a hint naming CORS.
  `engine_launch node` uses node's `fetch`.
- **Determinism**: a download never lands mid-tick or at a frame-dependent tick. While one is in
  flight `sim_pending()` counts it, so the loading gate holds every tick (real-time, `sim.step`,
  batches end there); the bytes are verified and mounted in `gv_assets::pump` between ticks, and
  only when `SimControl::content_may_apply()` (never in the middle of an agent program's work;
  a program waiting on `bundle.download` admits content). So the bundle appears at the same tick
  however long the network took, natively and in the browser. A failed download releases the
  gate and replies with the error.
- **Order**: downloads install in the order they started: a finished one waits for those started
  before it. So a dependency started first is mounted before its dependents, and the order of
  their mods in `script.Mods` (part of the state hash) never depends on the network.

## Memory mounts

The store keeps each bundle's archive bytes (`Arc<[u8]>`, still compressed) and drafts' files.
Their mounts read through the cache like archives, with locations `bundle://<id>`: reads are
served from memory synchronously on every backend, so a bundle's simulation files are preloaded
(Critical, pinned) **at import**, also in the browser, and the next tick can use them. Nothing is
written to disk by an import; a bundle that should come back next launch is passed with
`--bundle=` (or, trusted, copied into a package root).

## Determinism

- Import, download completion, write and remove happen between ticks (control plane / pump) and
  are `no_rollback` (a restore does not unmount a bundle).
- Mounts from the store are ordered after the roots by id; resolution stays a pure function of
  roots, store contents and config.
- Goldens: `crates/gv_assets/tests/bundles.rs::golden_bundle_sha256` (the same export bytes,
  natively and under `cargo wtest`) and `crates/gv_engine/tests/bundles.rs`
  (`GOLDEN_BUNDLE_BOOT_HASH`: the state hash after N ticks of an engine booted with a bundle whose
  mod drives an entity through its api, natively and under node).

## Tests

- `crates/gv_assets/tests/bundles.rs` (native + wasm): format round trip (v1/v2, deflate),
  reproducible export, every rule above with its error, conflicts and upgrades, dependency
  failures leave nothing behind, namespacing (stack paths, listings), memory mounts on a
  browser-like async backend, drafts, files and `#sha256=` pins at boot, the golden export hash;
  wasm only: downloads are opt-in.
- `crates/gv_assets/tests/download.rs` (native): the HTTP client against an in-test server
  (lengths, chunked, redirects incl. ones that try to leave http(s), size caps, slow server
  timeout, bad statuses, `#sha256=`), and `bundle.download` holding the gate and mounting between
  ticks.
- `crates/gv_script/tests/bundles.rs` (native + wasm): `gv.import` (other packages' hooks, frozen
  api, refusals at top level / missing / disabled / no api, right after a restore), `script.call`
  (results, signals, refusals with `functions`/`similar`, hook rules and budget), agent
  programs, and a bundle written in one app and called in another.
- `crates/gv_engine/tests/bundles.rs`: `--bundle=` from a file (pinned or not, golden hash
  native == node), from a slow download (native: same state), and exit 4 for a wrong pin, a
  missing or corrupt file and an unreachable server.
- `tools/agent/bundle_e2e.py` (`cargo xtask test mcp`): the clockwork use case below, through
  gv-mcp.

## Example: the clockwork (`tools/agent/clockwork/`)

The acceptance use case, run as an agent through gv-mcp's code mode (`run`): engine A drafts a
wind-up clock movement in one program: its Lua (`scripts/main.lua` api, `scripts/movement.lua`
spring, escapement and hammer), a prefab of cooked core parts and joints, a scene, a README,
a dial PNG, and four WAV sounds rendered from the engine's own synths (`audio.render_offline`).
It tries the clock and exports it. A local HTTP server serves the file; engine B (native) and
engine C (the wasm build under node) download it, write a `keeper` package whose hook winds
the clock through `gv.import("clockwork")`, drive it with `script.call`, and must reach the same
state hash. Engine D boots with `--bundle=<url> --scene=clockwork:/scenes/clock.scene.json`.
The clock's README documents its api (`build`, `find`, `wind`, `set_speed`, `stop`, `start`,
`time`, `state`).

## Known limits

- Imported bundles are session-only (no persistence directory); pass `--bundle=` again.
- `https://` natively needs `curl` on `PATH`. curl honours proxy environment variables
  (`https_proxy`); integrity then rests on TLS and the `#sha256=` pin.
- A browser link with `?bundle=<url>` imports that bundle and runs its mod at boot, like any
  `--bundle=`: the mod runs in the sandbox (no host methods), but pin shared links with
  `#sha256=` so the link names exactly one file.
- Web release builds abort on panic, so a decoder bug that panics on a hostile file ends the
  instance there (natively and in web-dev builds `decode_guarded` turns it into a refusal).
- The renderer has no image textures (render.md: procedural materials only), so a bundle's
  `.png` files are carried (the README shows them) but not drawn; a bundle's look comes from the
  `pm/` material keys its prefabs set.
- Lua cannot read a bundle's data files (JSON, text) at run time: `bundle.read` is a host method.
  Data a script needs goes into its code or a prefab's vars.
