# Tooling: `cargo xtask`, the agent client, `.mcp.json`

## Purpose

This page covers one command runner for everything that is not a plain `cargo build`:
bootstrapping the toolchain, the CI gate, the test suites (native, wasm under node, end to end,
and a scripted MCP agent), the web build, its dev server and smoke test, golden files, and
installing gv-mcp. `tools/xtask` uses only std and has no dependencies, so it builds in seconds
and cannot break when a dependency does. `cargo xtask` is an alias in `.cargo/config.toml`
for `run --quiet -p xtask --`. `cargo xtask help` prints the command list.

## Commands

| Command | What it does |
|---|---|
| `bootstrap [--check] [--dest P]` | Installs the pinned `tools/bin/sokol-shdc` and checks the toolchain. Every problem is printed with the exact command that fixes it. Exit status 1 if anything is FAIL. `--check` installs nothing. |
| `check` | The CI gate, in four steps: `fmt --check` per workspace member (never `third_party/`), `clippy --workspace --all-targets -D warnings`, `cargo test --workspace`, and the wasm tests. It prints a timed summary. |
| `fmt [--check]` | `cargo fmt -p <member>` for every workspace member. It parses the root `Cargo.toml` `members` globs, so vendored crates are never reformatted. |
| `test [native\|wasm\|e2e\|mcp\|all] [--no-web]` | `native`: `cargo test --workspace`. `wasm`: `cargo test --target wasm32-unknown-emscripten -p …` for the cross-platform crates (the default list is in `tasks.rs` and includes `gv_engine`, whose nogpu e2e goldens must match natively and under node, and `gravivarg`, the game's showcase and workshop tests with the hand-session goldens; override with `GV_WASM_CRATES=a,b`), run under node. `e2e`: see below. `mcp`: the scripted agent session. `all`: every suite, with a summary. |
| `web [options]` | Builds `wasm32-unknown-emscripten` and assembles `dist/web`. Can also serve it and smoke-test it. See below. |
| `serve [--dir D] [--port N]` | Serves an existing directory (default `dist/web`) with the dev server. |
| `cook [args…]` | `cargo run -p gv_cook -- args…` (the asset cooker). |
| `golden [--update]` | Runs every test whose name contains `golden` (gv_engine's are `golden_nogpu_run_hash`, `golden_input_record_and_replay`, `golden_camera_follow_input_record_and_replay`), natively and as wasm. `--update` sets `GV_UPDATE_GOLDEN=1` for the native pass only, so native golden tests with expected files (gv_gfx images, the gv_control hub transcript) rewrite them; the wasm pass only verifies. Hash constants in test sources are never rewritten: change them by hand when the native and the wasm pass fail with the same value, and say so in the commit. Review the diff, then commit it. |
| `mcp [--install]` | `cargo build -p gv-mcp`. `--install` builds a release binary and copies it to `tools/bin/gv-mcp` for `.mcp.json`. |
| `ci` | `check`, then `test e2e`, `test mcp` and two web smokes: `?mode=nogpu&ticks=600&print-hash` in headless Chrome must print the native gravivarg hash (packages fetched over HTTP), and the windowed build must load its start scene. |

Exit codes: 0 means success, 1 means a task failed, and 2 means a usage error. A usage error
prints `run cargo xtask help`. Each command is echoed as `$ cargo …` before it runs.

### bootstrap

- **sokol-shdc pin:** `floooh/sokol-tools-bin` at `4f5b2796806875dcf0a5a5dfa9f9dab462726a5e`,
  `bin/osx_arm64/sokol-shdc`, sha256
  `54b98765886f4abd3bb86ffcf8c75c5073073a7fb009e7f693fb2f4d9ce3baa6`. Older shdc builds emit code
  for an incompatible sokol API.
- **Install order:**
  1. An existing `tools/bin/sokol-shdc` with the right hash is kept.
  2. Otherwise a **local** verified copy is used: `$GV_SOKOL_SHDC`, then the main checkout's
     `tools/bin/` (found through `git rev-parse --git-common-dir`). Worktrees do not share
     ignored files.
  3. Only if neither exists is the file downloaded with `curl` to a temp file, checked against
     the sha256, and then moved into place.

  An unverified binary is never installed.
- **Toolchain checks:**
  - `rustc`;
  - the `wasm32-unknown-emscripten` target;
  - `emcc` 4.0.x;
  - `node` ≥ 20;
  - Chrome (warns only; `GV_CHROME` overrides the path);
  - `solidcraft-cli` (warns only);
  - `python3` (warns only; needed for `test mcp`).
- Only macOS arm64 is pinned. Other platforms get a FAIL with instructions on how to pin one.

### test e2e

1. `cargo test -p gv-mcp --test e2e`: the real gv-mcp binary over stdio against an in-process
   App and Hub engine.
2. **Echo engine parity:** builds `gv_control`'s `echo_engine` example natively and for wasm.
   It runs `--ticks=600 --print-hash` natively and under node, and requires equal hashes.
3. **gravivarg nogpu: native twice == wasm (node):** runs `cargo run -p gravivarg --
   --mode=nogpu --ticks=600 --print-hash` twice and requires equal hashes. Then it builds the
   browser artifact (`-p gravivarg --target wasm32-unknown-emscripten --profile web-dev`) and runs
   `node target/wasm32-unknown-emscripten/web-dev/gravivarg.js` with the same arguments from the
   repo root (node mounts the working directory with NODEFS and reads `packages/`), and requires
   the same hash. A missing hash is a failure.

### test mcp

Two sessions, each a step in the summary:

1. **echo engine session:** builds gv-mcp, the native echo engine and the wasm echo engine, then
   runs `python3 tools/agent/mcp_e2e.py --gv-mcp … --engine … --node-engine …`. The web part
   needs Chrome, and is skipped with a warning when Chrome is missing or `--no-web` is given.
2. **real engine session:** builds gv-mcp, `gravivarg` (native) and `gravivarg` for wasm with the
   `web-dev` profile (the one `web --smoke` uses, so `ci` builds it once), then runs
   `python3 tools/agent/engine_e2e.py --gv-mcp … --node-js … --metrics target/engine-e2e-metrics.json`.
   gv-mcp launches the native engine with `cargo run -p gravivarg`, as an agent's would. See
   [mcp.md](mcp.md#tests) for what it checks.

The output is one `ok <check> (<seconds>)` line per check, then `mcp e2e: 18 checks passed in
N s` and `engine e2e: N checks passed in N s` (plus any `SKIP` lines, e.g. no GPU).

### web

```
cargo xtask web [--profile web-dev|web-size] [--release] [--serve] [--open] [--port N] [--smoke]
                [--package P (--bin B | --example E)] [--no-build]
                [--smoke-args "k=v ..."] [--expect TEXT] [--allow-errors] [--timeout S] [--dist DIR]
```

- **Build:** `cargo build -p <package> --target wasm32-unknown-emscripten --profile <profile>`.
  The defaults are package `gravivarg` and profile `web-dev`. `--release` selects `web-size`,
  which is built with `panic = "abort"`: a panic kills the instance instead of being caught
  (`last_panic`, PANIC 1005). Use `web-dev` to debug (see [platform.md](platform.md)).
- **Assemble into `dist/web`** (or `--dist`):
  - the contents of `web/`, except the smoke test (`web/smoke.mjs`, `web/smoke/`);
  - the page shell. `web/index.html` is used for the game. Anything else, and the game when
    there is no `web/index.html`, gets a generated shell;
  - `<name>.js` and `<name>.wasm`;
  - `packages/` with its **`index.json`** (see below);
  - `build.json` (artifact, profile, shell, byte sizes).

  The sizes are printed, with the number of packages, archives and files copied.
- **Packages for the browser** (`tools/xtask/src/packages.rs`). A browser cannot list
  directories, so gv_assets mounts a web package root by fetching `<root>/index.json`
  (`RootListing::from_index_json`). `assemble` copies the package root and writes that index
  for exactly what it copied, with the rules of `gv_assets::io::build_root_index`:
  - names starting with `.` are skipped; entries are sorted by name (bytes);
  - a folder with a `package.toml` is a package, listed recursively with package-relative `/`
    paths and byte sizes (symlinks inside a package are skipped); `*.gvpk` files at the root are
    archives; anything else at the root is neither copied nor listed;
  - each package's top-level **`src/`** folder is **not copied**: it holds the SolidCraft
    sources of cooked parts (`.sc`, `.cook.toml`, `.build.json`, see cooking.md), which only
    `gv_cook` reads. The engine loads the cooked `meshes/`, `colliders/` and `parts/`
    (`part.json` `source.design` is provenance, not a load). The skipped folders are printed.
    A `src/` deeper in a package (`scripts/src/x.lua`) is ordinary content and is kept.

  ```json
  {"format": 1, "packages": [
    {"dir": "core", "files": [
      {"path": "colliders/crank_arm.gvcol", "size": 2066},
      {"path": "package.toml", "size": 348}
    ]}
  ], "archives": ["x.gvpk"]}
  ```

  The JSON writer is std-only (xtask has no dependencies) with full string escaping (`"`,
  `\`, control characters). Non-UTF-8 file names are an error (asset paths are UTF-8).
- **`--serve` / `--open`:** a std-only HTTP/1.1 server on **127.0.0.1** (default port 8080; it
  falls back to a free port if that is taken; `--port 0` asks the OS for one). It provides:
  - correct MIME types (`application/wasm` for streaming compile);
  - single `Range` requests (for async asset IO);
  - `HEAD`, and `Cache-Control: no-store`;
  - path-traversal rejection, and a `Host` check against DNS rebinding.

  It has dev routes under `/__gv/`:
  - `hook.js`: injected into HTML. It forwards console output, uncaught errors and the
    emscripten boot to the terminal. Lines are queued and sent in batches of at most 48 KB,
    one request at a time (a log storm costs a few requests, not one per line); past 4 MB
    queued, new lines are dropped and a `warn` line counts them. Every send handles its
    own failure, so a stopped server never causes "unhandled rejection" lines in the page. On
    `pagehide`, the last 20 KB go with `keepalive` (the browser allows 64 KB in flight).
  - `POST /__gv/log`: receives the hook's lines (`kind<TAB>msg`, one per line).
  - `GET /__gv/bridge`: the gv-mcp bridge address and token from `.gravivarg/bridge.json`, or
    `$GV_STATE_DIR/bridge.json`.
  - `GET /__gv/launch-token`: the token gv-mcp handed this server for its web launch (stdin
    `launch-token <t>`, below), **once**: 200 `{"token":…}`, then 410; 404 when none was set.
    The page of a gv-mcp launch (`?control=ws…` without a `control-token`) fetches it, so the
    token is in neither Chrome's argv nor the page URL.

  A request for a file the dist does not have (404, except `/favicon.ico`) is reported like a
  page event (`[page missing] <path> (404)`): a wrong path or a broken dist shows up in the
  terminal and in the engine log, and fails `--smoke`.

  The dev routes answer only the server's own pages: `Sec-Fetch-Site` must be `same-origin` or
  `none` (when sent), and an `Origin` header must equal `http://<Host>`. Anything else is 403.
  A page on another loopback port (another dev server, a mod's page) counts as another site, so
  another web page the user has open can neither read the token nor inject lines into the page
  log that the agent reads.

  Files under `/packages/` (mod content) are served with
  `Content-Security-Policy: sandbox` and `X-Content-Type-Options: nosniff`, and HTML there gets
  no hook: an HTML or SVG file in a mod opens as an opaque origin with scripts blocked, so it
  cannot call the dev routes as this origin. The engine fetches packages as data, which the
  header does not affect.

  With `GV_EXIT_ON_STDIN_EOF=1`, the server reads control lines from stdin and exits when it
  closes. gv-mcp sets this, so dev servers die with it. Lines (never echoed: they may hold the
  token): `launch-token <t>` (`[A-Za-z0-9_-]`, at most 256 characters) arms
  `/__gv/launch-token`; `browser <pid>` registers a process group (gv-mcp starts Chrome in its
  own group). On EOF the server SIGTERMs the registered groups, SIGKILLs what is left after
  2 s, and exits, so a SIGKILLed gv-mcp leaves neither the server nor Chrome behind. With `GV_SERVE_PORT_FILE=<path>`, it writes the port it bound to that
  file (whole, through a rename) once it listens; gv-mcp uses this with `--port 0` instead of
  picking a port in advance.
- **`--smoke`:** (for screenshots, served-file checks and the parts fixture use
  `node web/smoke.mjs` on the assembled dist, see engine.md) opens the page in headless Chrome (`--headless=new`, a throwaway profile) with
  `?<smoke-args>`. It requires three things: the emscripten runtime boots, `--expect TEXT`
  appears in the console if given, and nothing goes wrong within a 1.5 s settle time (no
  uncaught error, abort, Rust `panicked at`, or `console.error`, which is how the shells report
  fatal engine errors: `gvError`, a non-zero `gvExit` code, a failed download), and no request
  404s. `--allow-errors` accepts `console.error` lines (for runs that test an error path), never
  a 404. The timeout is 90 s by default.
- **`node web/smoke.mjs --regress`** (on the assembled dist; `cargo xtask ci` runs it after the
  two `--smoke` runs) loads the windowed start scene with a small control bridge on the smoke
  server (`?control=ws://…/engine&control-token=<random>`), then checks browser-only behaviour
  through the engine API: a devicePixelRatio change alone (`Emulation.setDeviceMetricsOverride`
  with the window size kept) reaches `engine.mode` `window.dpi_scale`; `save.write`, `save.list`
  until `flushed`, a page reload, and the save is still listed (IndexedDB). Any 404 (except
  `/favicon.ico`) or page error fails it. Measured: 4.8 s in all, of which the regress steps
  take 1.2 s (debug web-dev build). Each check was seen to fail on the old behaviour: with
  gv_platform.js's DPR-to-resize bridge removed (dpi_scale stays 1), with IDBFS unlinked (the
  storage is not persistent), and with a page that requests a missing `.css` (the previous
  smoke only counted 404s under `/packages/`).

Example (measured 2.74 MB wasm, booted in 0.8 s):

```
cargo xtask web --package gv_control --example echo_engine --dist target/web-smoke/dist --smoke \
    --smoke-args "ticks=600 print-hash" --expect hash=c05381534d0a3173
```

### URL parameter convention (web)

The generated shell and the game's `web/index.html` (see integration notes) turn the page query
into program arguments:

- `?key=value` becomes `--key=value`;
- `?flag` becomes `--flag`;
- `?arg=<raw>` passes one raw argument and can repeat;
- `?control=auto` (or a bare `?control`) makes the shell fetch `/__gv/bridge` and pass
  `--control=ws://127.0.0.1:<port>/engine`, with the token in `--control-token`. The generated
  shell drops `control=auto` from the arguments; the game's `web/index.html` adds the resolved
  arguments through `Module.arguments` before the URL's own (Rust parses the URL), and the
  engine lets an explicit control URL win over `auto`. Without a bridge (no gv-mcp, or a server
  without `/__gv/bridge`) the shell logs a warning and the engine starts without control;
- `?control=ws…` without a `control-token` (a gv-mcp web launch) makes the shell fetch
  `/__gv/launch-token` once and pass `--control-token=<t>`;
- `#control-token=<t>` in the URL **fragment** (for a URL typed by hand) becomes
  `--control-token=<t>`, and the shell then removes the fragment from the address bar
  (`history.replaceState`). A fragment is never sent to a server. `gv_platform.js` (the game's
  page) reads it the same way. gv-mcp does not use it any more: Chrome's argv would hold it.

`cargo xtask web --smoke-args "k=v k2 --k3=v3"` builds `?k=v&k2&k3=v3`, following the same rule.

## Agent client (`tools/agent`)

`tools/agent/gvmcp.py` is a minimal MCP stdio client using only the Python standard library. It
is used for scripted agent sessions and tests, and drives gv-mcp exactly as Claude Code does:

```python
from gvmcp import GvMcp, ToolError
with GvMcp(["target/debug/gv-mcp", "--port", "0"], env={...}) as m:
    m.call("engine_launch", mode="nogpu")          # parsed JSON result; raises ToolError on isError
    print(m.call("step", ticks=60, hash=True)["hash"])
    err = m.expect_error("call", method="nope")    # ToolError with .code / .error / .payload
    png, caption = m.screenshot(width=160, height=90)
```

`request()` sends raw JSON-RPC, `tool()` returns the raw result, and `McpError` reports protocol
errors.

`tools/agent/engine_e2e.py` drives the real engine (see [mcp.md](mcp.md#tests)).
`tools/agent/workshop_e2e.py` builds the five use cases of ADR 0009 in the workshop through it
(agent.md, "Building the five use cases").
`tools/agent/mcp_e2e.py` is the echo-engine session behind `cargo xtask test mcp`, with 18 checks:

- initialize, the instructions and the tool schemas;
- NO_ENGINE;
- `engine_launch nogpu` with the prebuilt echo engine;
- a reference hash;
- discover;
- call and structured errors;
- atomic batch rollback;
- snapshot replay determinism;
- deferred replies;
- a screenshot, both the image and the saved PNG;
- logs: filters, cursor, and the bridge buffer;
- `engine_attach` of an engine started by hand with `--control=auto`;
- the wasm build under node, with native == wasm hash;
- a crash (SIGKILL), after which logs fall back to the bridge and stderr;
- a launch failure;
- `engine_launch web` in headless Chrome;
- MCP latency;
- `engine_list`, then stop everything and shut down cleanly.

The state goes to a temp dir. The script never writes bytecode into the repo.

## `.mcp.json`

```json
{"mcpServers": {"gravivarg": {"command": "sh", "args": ["-c",
  "cd \"$(git rev-parse --show-toplevel 2>/dev/null || pwd)\" && if [ -x tools/bin/gv-mcp ]; then exec tools/bin/gv-mcp; else exec cargo run --quiet -p gv-mcp; fi"]}}}
```

- The command `cd`s to the repo root, so it works from any subdirectory, and in a worktree it
  uses that worktree.
- It prefers the installed binary (`cargo xtask mcp --install`), which starts instantly and
  holds no cargo lock.
- It falls back to `cargo run --quiet -p gv-mcp`, which is slow on the first start.
- `exec` keeps one process, so the client's signals reach gv-mcp directly.

## Environment variables

| Variable | Used by | Meaning |
|---|---|---|
| `GV_CHROME` | xtask, gv-mcp | Chrome or Chromium binary |
| `GV_WASM_CRATES` | xtask | Comma list of crates for `test wasm` |
| `GV_SOKOL_SHDC` | xtask bootstrap | A local sokol-shdc to install (sha-verified) |
| `GV_UPDATE_GOLDEN` | golden tests | Rewrite expected files (native) |
| `GV_STATE_DIR` | gv-mcp, dev server | State dir (default `<root>/.gravivarg`) |
| `GV_ROOT`, `GV_BRIDGE_PORT` | gv-mcp | Project root and bridge port |
| `GV_ENGINE_BIN` | gv-mcp | Prebuilt engine for native `engine_launch` |
| `GV_WEB_XTASK_ARGS` | gv-mcp | Extra `cargo xtask web` args for web launches (tests: `--package gv_control --example echo_engine --no-build`) |
| `GV_EXIT_ON_STDIN_EOF` | dev server | Read control lines from stdin (`launch-token`, `browser`); exit, ending the registered browser groups, when it closes |
| `GV_SERVE_PORT_FILE` | dev server | Write the bound port to this file (gv-mcp web launches) |
| `GV_CONTROL_URL`, `GV_CONTROL_TOKEN`, `GV_CONTROL_NAME`, `GV_CONTROL_LOG` | engine (gv_control) | Control URL (or `auto`), token, client name, and the log push level |
| `GV_CONTROL_PARENT_PID` | engine (gv_control) | Set by gv-mcp. The engine exits when that launcher dies (node engines get `?parent_pid=` in the control URL instead). |

## Determinism notes

The xtask commands do not touch simulation code. Determinism is checked by these steps:

- `test e2e`: echo native == wasm, and the gravivarg nogpu hash: native twice == wasm under node;
- `ci`: the same gravivarg hash in headless Chrome, with packages over HTTP;
- `test wasm`: gv_engine's e2e goldens (run, input record/replay, camera-mapped input) under node;
- `golden`: expected hashes, natively and under node;
- `test mcp`: replay from a snapshot, and native == wasm through the bridge.

## Feature unification

Cargo resolves the features of a shared dependency over the packages being built. `cargo build
-p gravivarg -p gv-mcp` (and `cargo xtask test mcp`) resolves them over both trees, but `cargo run
-p gravivarg` (what gv-mcp's `engine_launch` runs) over the engine's tree alone. Every dependency
that gv-mcp's tree builds with more features (serde `rc`, memchr `std`, syn `full` and friends)
then gets a different fingerprint, so the two commands rebuilt each other's whole engine (about
2 minutes each way).

The engine declares those features itself, so both commands resolve the same units:

- `serde` with `rc` in the workspace `Cargo.toml`;
- `memchr` (default features) and, as build-dependencies, `syn` 2 and 3 with the features the
  proc-macros under gv-mcp enable, in `apps/gravivarg/Cargo.toml`. They are not used in code.

Measured after a full build: `cargo build -p gravivarg -p gv-mcp` then `cargo build -p gravivarg`
compiles nothing (0.14 s), and the combined build after that also compiles nothing (0.13 s).
Before, the second command recompiled serde, syn, memchr and every engine crate (1 min 58 s).

Check it after a dependency bump. Diff the unit graphs of the two invocations (each unit is a
package, its features and its profile):

```
RUSTC_BOOTSTRAP=1 cargo build -p gravivarg --unit-graph -Z unstable-options > a.json
RUSTC_BOOTSTRAP=1 cargo build -p gravivarg -p gv-mcp --unit-graph -Z unstable-options > b.json
```

A unit of the first that is missing from the second, with the same features, needs a declaration
like the ones above.

## Measured performance

- `cargo xtask help` takes 0.45 s, warm. Almost all of that is cargo's own startup.
- `cargo xtask test mcp` with up-to-date builds takes 4.2 s in total. The 18-check session
  itself takes 3.5 s, of which the Chrome web launch is 1.5 s and the node wasm attach is 0.6 s.
- `web --smoke` of the echo engine: booted in 0.8 s, with a 2.74 MB wasm (web-dev).

## Tests

`cargo test -p xtask` runs 22 unit tests:

- SHA-256 test vectors;
- workspace member parsing;
- option parsing;
- `find_hash`;
- that the wasm crate list contains only workspace members;
- the fallback shell and query mapping (the fragment token, the launch-token fetch, the favicon
  link that keeps `/favicon.ico` from 404ing), and that `web/index.html` fetches the launch
  token;
- the stdin control lines (`launch-token`, `browser`), and that registered process groups are
  ended (a `sleep` in its own group is SIGTERMed);
- the launch token: refused characters, handed out once (200, 410), 404 when unset;
- a 404 becomes a `missing` page event and fails the smoke even with `--allow-errors`;
- tool version parsing;
- that the sokol-shdc pin is consistent;
- that bootstrap installs only sha-verified local copies;
- the web package copy: `index.json` for a temp package tree (exact text: sorting, hidden
  files, `src/` skipped, non-packages and archives, escaped names) and JSON string escaping;
- the static server: Range parsing, path traversal, the Host check and the same-origin rule for
  dev routes, and a live server test covering MIME types, 206 and 416, HTML hook injection,
  `/__gv/bridge`, a cross-port `POST /__gv/log` (403) next to a same-origin one (204);
- `/packages/` content gets the sandbox CSP (200, 206 and 416) and no hook;
- the port file is written whole;
- the hook script's batching and failure handling (structural; the behaviour was checked in
  headless Chrome: 150 lines in 3 bursts all arrived, no unhandled rejections, and a mod page's
  script was blocked).

`cargo xtask bootstrap --check`, `test mcp`, and `web --smoke` were run by hand. The download
path of `bootstrap` was not run: the local-copy path installed the binary.

## Known limits

- `check` and `test native` run the **whole** workspace. A failure in another crate fails the
  gate. That is intended for CI, but slow for focused work, so use `cargo test -p <crate>`.
- The dev server does not send COOP/COEP headers, so the web build cannot use
  `SharedArrayBuffer` threads.
- `bootstrap` pins sokol-shdc for macOS arm64 only.
- `tools/bin/gv-mcp` can go stale. Re-run `cargo xtask mcp --install` after you change gv-mcp.
- `test mcp` needs `python3`. The web part needs Chrome.
