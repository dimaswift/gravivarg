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
| #10 A paused headless engine rendered continuously (≈60% of a core while idle). | While paused, headless real time renders only after the tick or the control request count changed; screenshots still render the current state. An idle paused 3 s run: 1.5-2.2 s user CPU → 0.33 s (f3f36e4, engine.md). |
| #11 Large screenshots were slow in the dev build (1280×720: 110-270 ms). | Profiled: the PNG encoder is generic code compiled into gv_gfx at opt-level 0 (~85% of the request), not a pixel loop. `[profile.dev.package.gv_gfx] opt-level = 2`: the whole request 415-538 ms → 18-33 ms on a loaded machine (1f399d0, render.md "Screenshots in dev builds"). The MCP `screenshot` tool is still slow at that size: see #18. |
| #12 `physics.contacts` lagged the motion by 1-2 ticks. | Not an ordering bug: rapier runs collision detection at the start of its step, so contacts come from the poses before the step (plus speculative contacts). physics.md "Contacts are one step behind the poses" explains it and what to step; `contacts_are_one_step_behind_the_poses` pins it (f030c65). |
| #13 Physics bodies without `render.Visual` were invisible in screenshots, with nothing saying why. | `render.debug {"physics": true}` draws the `physics.debug_shapes` outlines every frame (gv_engine's `engine.physics_overlay` feeds gv_render's `OverlayLines`), and a `render.screenshot` of a frame that drew nothing carries a `hint` naming it (d6021e5). |
| #14 Feature unification rebuilt the engine between `cargo build -p gravivarg -p gv-mcp` and `cargo run -p gravivarg`. | The engine declares the features gv-mcp's tree enables (serde `rc`, memchr, syn 2/3): identical unit graphs, and the second command compiles nothing (57c329a, tooling.md "Feature unification"). |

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

6. **Node engines cannot see environment variables.** Under emscripten `std::env` does not reach
   `process.env`, so `GV_CONTROL_TOKEN`, `GV_DATA_DIR`, `GV_SEED`… are ignored; gv-mcp has to
   pass the token in argv (hence the redaction above). (gv_persist now reads `GV_DATA_DIR`
   from `process.env` itself under node and saves to the host disk; see persistence.md.)
   Proposal: in gravivarg's web `main`, copy `GV_*` from `process.env` when running under node,
   as `crates/gv_control/examples/echo_engine.rs` already does for the control variables.
7. **`engine.mode.args` echoes `--control-token=<token>`.** gv-mcp now redacts it, but any other
   client (a Lua script, a log) sees the secret. Proposal: redact `--control-token=*` in
   `EngineCtl.args` at startup (gv_engine).
8. ~~**No "content booted" signal.**~~ Fixed: loading gates (`App::add_loading_gate`;
   `"assets"`, `"boot"`) count from `Engine::new`, `sim.step`/`sim.step_until` are refused
   while any gate holds (BAD_STATE, hint `engine.wait_ready`), `engine.mode` shows
   `loading_gates`, the deferred `engine.wait_ready` replies once content is in, and gv-mcp's
   `engine_launch` waits for it (the showcase's async colliders made this real natively too).
9. **Every node call costs a frame (≈16 ms p50 vs 0.5 ms natively).** The wasm main loop runs on
   a 16 ms timer and the hub pumps once per frame. Proposal: in nogpu under node, wake the loop
   from the WebSocket `onmessage` (or run frames with `setImmediate` while requests are queued)
   so a paused engine answers immediately (≈30× faster trivial calls).

## Open: build and tooling (tools/xtask, tools/gv_cook)

15. ~~**`cargo xtask cook` with no arguments prints gv_cook's usage and exits 0**~~ — fixed:
    gv_cook defaults to `cook`, so a bare `cargo xtask cook` (or one with only options) cooks
    and rewrites `packages/`; use `cargo xtask cook check` for a read-only check (CLAUDE.md lists
    both).
18. **The MCP `screenshot` tool is slow at 1280×720 in dev builds** (`cargo xtask test mcp`:
    p50 234 ms on a machine at load ~70), although the engine's `render.screenshot` now takes
    18-33 ms there (#11). gv-mcp decodes the PNG, box-filters it to fit `MAX_INLINE` (1024) and
    encodes it again, all in gv-mcp, which is opt-level 0 in `dev` (the png encoder is generic,
    so it is compiled there too). Proposal (gv-mcp): `[profile.dev.package.gv-mcp] opt-level = 2`
    like gv_gfx, or ask the engine for the inline size directly instead of downscaling.

## Open: docs outside this change

16. ~~**docs/systems/engine.md quotes old golden hashes**~~ — fixed at the integration merge:
    engine.md quotes the current e2e goldens (native == wasm) and its headless limits describe
    the Metal offscreen path (`--screenshot` exits 3 only when no GPU is available).
17. ~~**docs/systems/persistence.md mentions `sim.hash`**~~ — fixed: it now says `snapshot.hash`.
