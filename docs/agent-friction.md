# Agent friction log

What got in an agent's way while it drove the real engine through gv-mcp (the session that
became `tools/agent/engine_e2e.py`, plus exploratory sessions against nogpu, headless and node
engines), and what was done about it. Each open item names the owning area and a concrete
proposal. Add new entries at the end of a section; move an entry to "Fixed" with the commit
that fixed it.

## Fixed

| Friction | Fix |
|---|---|
| Checking native vs wasm from MCP needed a manual `node …/gravivarg.js --control=auto` plus `engine_attach`. | `engine_launch {mode:"node"}` builds (or takes `bin`) and runs the wasm build under node, paused, in one call (gv-mcp). |
| The bridge token showed up in tool output: a node engine gets it in argv and `engine.mode` echoes `args`. | Every gv-mcp tool result replaces the token with `<token>` (gv-mcp `util::pretty`). |
| `discover {group}` / `{method}` repeated ≈1 KB of global name lists (groups, builtins, component and resource names) in every reply. | Trimmed to the method schemas; the lists stay in the no-argument summary (gv-mcp). |
| `discover {method:"entity.spawm"}` or `{group:"phys"}` returned an empty list and no error, so a typo looked like "no such feature". | METHOD_NOT_FOUND / INVALID_PARAMS with `data.similar` (`entity.spawn`, `physics`) and a hint (gv-mcp). |
| `screenshot` on a nogpu engine: the engine's hint talks about `--mode=headless`, a command-line flag the agent does not control through MCP. | The error gains `data.tool_hint`: `engine_launch {"mode":"headless"}` (gv-mcp). |
| The `initialize` instructions did not say that engines boot `packages/` content, how Lua is reached, or how to compare native and wasm. | Instructions updated (still 13 lines). |
| No test drove the real engine the way an agent does; `cargo xtask test mcp` only covered the echo engine. | `tools/agent/engine_e2e.py`, run by `cargo xtask test mcp` (and `ci`). |
| ARCHITECTURE §12 quoted a stale "p50 ≈ 3.6 ms". | Replaced with measured figures (trivial call, step, screenshots, node, launch). |
| `cargo xtask help` described `test mcp` as the echo session only. | Help text names both sessions. |
| CLAUDE.md listed `cargo xtask web` as "build + local server" (it only builds) and `cargo xtask cook` as the cook command (it prints usage). | CLAUDE.md and ARCHITECTURE §2 use `web --serve`, `cook check` / `cook cook`. |
| ARCHITECTURE did not describe content boot, the IO backends per platform, the cook commands, node mode or the current test layers. | §1, §2, §11, §13, §15 and §16 updated against the code. |
| #7: `engine.mode.args` echoed `--control-token=<token>`: gv-mcp redacted it, but any other client (a Lua script, a log) saw the secret. | `EngineConfig` keeps `args` with the token replaced by `<redacted>` (`--control-token=T`, `--control-token T` in any spelling, `token=` in a `--control` URL; gv_engine `config::redact_args`). Tests: `config::args_are_kept_without_the_token`, e2e `engine_mode_args_hide_the_control_token` (native and wasm). |
| #6: node engines could not see environment variables, so gv-mcp passed the token in node's argv; a web launch put it in Chrome's argv (the page URL's fragment). Both were readable through `ps`. | apps/gravivarg calls `gv_platform::web::import_node_env()` first: node's `GV_*` variables reach `std::env`, and gv-mcp passes `GV_CONTROL_TOKEN` in the environment. A web launch hands the token to its dev server on stdin (`launch-token`); the page fetches it once from `/__gv/launch-token`. Tests: `gv_platform` `node_env_reaches_std_env` (wasm), gv-mcp `the_token_is_in_no_page_url`, xtask launch-token tests, and `mcp_e2e.py` checks that no `ps` argv holds the token. |
| #9: every node call cost a frame (p50 16–17 ms vs ≈0.5 ms natively): the wasm main loop runs on a ~16 ms timer and the hub pumped once per frame. | Under node every incoming control message calls `Engine::pump_message` (gv_engine `idle_pump`, through `gv_control::set_message_waker`): requests are served at once, between ticks as at a frame start. Trivial call p50 0.8–1.9 ms (load 115–140). Test: `engine_e2e.py` asserts the node p50 is under 8 ms (it was 16.8 ms before), and its node == native hashes still match. |

## Open: engine API (gv_core and plugins)

1. **`sim.step_until` accepts conditions it can never meet.** An unknown `op` (`"below"`) or an
   entity that does not exist runs all `max_ticks` and returns `met:false` with no error, so the
   agent waits 10 s of sim time and learns nothing. Proposal: make `op` a schemars enum (the
   schema then lists `lt|le|gt|ge|eq|ne|exists|missing`, and serde rejects a typo with
   INVALID_PARAMS naming the valid values); check up front that the entity exists (NOT_FOUND);
   when the result is unmet, add `data.last_value` (the pointer's value at the last tick) so
   the agent can see why.
2. **NOT_FOUND errors carry no hint.** `entity.get {entity:"999v1"}` → `{code:1001, message:
   "entity 999v1 does not exist (despawned or never spawned)"}` with no `data`. CLAUDE.md promises
   hints on every error. Proposal: hint "ids change after scene.load/snapshot.load; find entities
   with entity.find {name} or world.query", and `data.similar` with live ids of the same index.
3. **The discover summary only shows `mutates`.** `control_only` (not callable from Lua) and
   `deferred` (reply arrives frames later, cannot be batched) are only visible in per-group
   schemas, so an agent finds out by failing. Proposal: add `"control_only":true` /
   `"deferred":true` to summary entries when set (a few bytes each).
4. **`world.schemas` returns `rust_type`** (`"gv_audio::Emitter"`) next to each NAME. It invites
   agents and tools to key on Rust paths, which CLAUDE.md rule 2 forbids persisting. Proposal:
   drop it from the API (keep it in debug logs), or move it under a `debug` flag.
5. **INVALID_PARAMS replies include the whole params schema** (≈1.5 KB with `$defs` for
   `sim.step_until`) even when one field is wrong, and the agent usually has it from `discover`
   already. Proposal: add the serde error path as `data.field` and only that field's schema;
   keep the full schema one call away (`rpc.discover {method}`, already named in the hint).

## Open: engine runtime (gv_engine, gv_platform, gv_render, gv_physics)

6. ~~**Node engines cannot see environment variables.**~~ Fixed (see the table above): node's
   `GV_*` variables are copied into `std::env` at startup, and no launch puts the token in argv.
7. ~~**`engine.mode.args` echoes `--control-token=<token>`.**~~ Fixed (see the table above):
   `EngineConfig` redacts the token in `args` at startup.
8. ~~**No "content booted" signal.**~~ Fixed: loading gates (`App::add_loading_gate`;
   `"assets"`, `"boot"`) count from `Engine::new`, `sim.step`/`sim.step_until` are refused
   while any gate holds (BAD_STATE, hint `engine.wait_ready`), `engine.mode` shows
   `loading_gates`, the deferred `engine.wait_ready` replies once content is in, and gv-mcp's
   `engine_launch` waits for it (the showcase's async colliders made this real natively too).
9. ~~**Every node call costs a frame (≈16 ms p50 vs 0.5 ms natively).**~~ Fixed (see the table
   above): each control message wakes the node engine.
10. **A paused headless engine renders continuously.** Headless real-time mode calls
    `render_offscreen` every frame even when paused and nothing changed: after `perf.reset` and
    3 s of idling, `perf.stats` showed 1146 `render.draw` spans totalling 1.9 s (≈380 frames/s,
    ≈60% of a core for an idle engine).
    Proposal: render on demand in headless (screenshot requests, or when the tick or a visual
    changed).
11. **Large screenshots are slow in the dev build.** `render.screenshot` at 1280×720 takes
    110–270 ms in the engine (written to a file, so no base64), 320×180 about 12 ms: roughly
    0.1–0.3 µs per pixel. The PNG encoder already uses `Compression::Fast` and is a dependency
    (opt-level 3), so the cost is likely a per-pixel loop in workspace code (readback, flip,
    convert), which is opt-level 0 in `dev`. Proposal: profile the path and optimise that loop,
    or set `[profile.dev.package.gv_gfx] opt-level = 2`.
12. **`physics.contacts` lags the motion.** Right after `sim.step_until` sees a falling body reach
    the ground (`/pos/1 < y`), `physics.contacts` is still empty; the pair appears 1–2 ticks
    later. The e2e steps 5 extra ticks. Proposal: document it in physics.md, and/or accept a
    contact condition in `sim.step_until` (`{contact:[a, b]}`).
13. **Physics bodies without `render.Visual` are invisible in screenshots**, so an agent that
    spawns a body and takes a screenshot sees nothing and cannot tell why. `physics.debug_shapes`
    returns the outlines as data and `render.draw` can draw lines, but `render.debug` has no
    physics toggle, so seeing colliders takes a script. Proposal: `render.debug {physics:true}`
    wired in gv_engine (render and physics are siblings) that feeds `physics.debug_shapes` into
    the debug lines every frame, and a mention in the `screenshot` hint.

## Open: build and tooling (tools/xtask, tools/gv_cook)

14. **Feature unification rebuilds the engine.** `cargo build -p gravivarg -p gv-mcp` resolves
    features differently from `cargo run -p gravivarg` alone, so the next `engine_launch` (which
    uses `cargo run -p gravivarg`) recompiles for ~18 s. `cargo xtask test mcp` builds them in
    separate commands for that reason. Proposal: find the feature that differs (`cargo tree -e
    features -i <crate>` for both invocations) and enable it in the shared dependency's
    declaration so both invocations resolve the same.
15. ~~**`cargo xtask cook` with no arguments prints gv_cook's usage and exits 0**~~ — fixed:
    gv_cook defaults to `cook`, so a bare `cargo xtask cook` (or one with only options) cooks
    and rewrites `packages/`; use `cargo xtask cook check` for a read-only check (CLAUDE.md lists
    both).

## Open: docs outside this change

16. ~~**docs/systems/engine.md quotes old golden hashes**~~ — fixed at the integration merge:
    engine.md quotes the current e2e goldens (native == wasm) and its headless limits describe
    the Metal offscreen path (`--screenshot` exits 3 only when no GPU is available).
17. ~~**docs/systems/persistence.md mentions `sim.hash`**~~ — fixed: it now says `snapshot.hash`.
