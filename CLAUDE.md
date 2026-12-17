# gravivarg — agent guide

Agent-first 2.5D engine + mechanical game. Rust 1.97.1 workspace; sokol (Metal native, WebGL2
web), rapier2d physics, Luau scripting, SolidCraft CAD assets, procedural materials.
**Read `docs/ARCHITECTURE.md` first** (≈10 min); each subsystem has `docs/systems/<name>.md`.

## Commands
```
cargo test -p <crate>          # native tests for one crate (fast; start here)
cargo wtest -p <crate>         # same tests in wasm under node (determinism parity)
cargo xtask check              # fmt + clippy + all native + wasm tests: run before committing
cargo run -p gravivarg         # windowed game
cargo run -p gravivarg -- --mode=nogpu --ticks=600 --print-hash
cargo xtask web --serve        # browser build (dist/web) + local server (`--open` opens it)
cargo xtask test mcp           # agent sessions through gv-mcp vs the real engine (+ wasm/node),
                               # the five workshop use cases among them (tools/agent/workshop_e2e.py)
cargo xtask cook check         # cooked parts up to date? `cook cook`: SolidCraft → packages/
cargo xtask help               # everything else
```

## Driving the engine as an agent
The engine exposes ONE typed API (`rpc.discover` lists it). Same methods from MCP (gv-mcp
server in `.mcp.json`), Lua (`gv.call`) and Rust tests (`app.call("sim.step", json!({...}))`).
- MCP: `engine_launch {mode}` (`nogpu`, `headless` for screenshots, `node` = the wasm build for
  native-vs-wasm hashes, `web`, `windowed`), then `call`/`batch`/`step`/`screenshot`/`logs`.
- Start with `rpc.discover` (summary) → `rpc.discover {"group":"entity"}` (schemas).
- Code mode (multi-step work in one round trip): MCP `run {code}` = `agent.run`, a Luau program
  where every method is a function (`entity.spawn{...}`), `gv.step(n)`, `gv.step_until(fn, max)`,
  `gv.screenshot{}`; value, output and screenshots come back together; globals persist.
  `discover {luau:true}` / `help()` give typed Luau declarations (docs/systems/agent.md).
- Inspect: `world.stats`, `world.query {with, include}`, `entity.get`, `log.tail`, `perf.stats`.
- Experiment safely: `snapshot.save {slot}` → try things → `snapshot.diff` → `snapshot.load`.
- Run the sim deterministically: `sim.pause`, `sim.step {ticks}`, `sim.step_until {until}`.
- See it: `render.screenshot` (headless, windowed or web; MCP `screenshot` returns the image).
- UI: panels are JSON (`packages/*/ui/*.ui.json`, docs/systems/ui.md); `ui.tree` lists views,
  `ui.act {id}` presses them, `ui.theme {name}` restyles, `ui.load` re-reads edited files.
- Errors carry `data.hint` / `data.similar` / `data.params_schema` — read them, they say what to do.
- Something got in your way? Add it to `docs/agent-friction.md` (fix it, or propose a fix).

## Rules (tests enforce most of them)
1. **Determinism**: no HashMap iteration, wall clock, threads or platform libm in simulation;
   randomness only from `core.Rng`; all sim state in components/resources; events tick-local.
   Golden state hashes must match natively and in wasm.
2. **Everything by NAME**: components/resources `<plugin>.<Type>`, API `<group>.<verb>`. Never
   persist Rust type names or TypeIds.
3. **API methods**: typed params (`Deserialize + JsonSchema + deny_unknown_fields`, doc comments
   on fields), one-line summary, `.mutates()`/`.control_only()` set correctly, structured errors
   with hints. Never panic on agent/user input.
4. **Layering** (docs/ARCHITECTURE.md §3): siblings don't depend on each other; only gv_gfx and
   gv_platform touch sokol; only gv_engine knows all plugins.
5. **Web is first-class**: anything you add must build for `wasm32-unknown-emscripten`
   (`cargo wtest`) unless it is explicitly native-only tooling.
6. Update the subsystem doc in `docs/systems/` when you change behaviour or API.

## Gotchas
- `tools/bin/sokol-shdc` must be the pinned build (`cargo xtask bootstrap`); other versions
  generate code for an incompatible sokol API.
- Keep the default Apple linker (lld is broken on this machine).
- Don't alternate `cargo check` and `cargo build` in a loop (they evict each other's artifacts).
- wasm: never call `exit()` inside a JS-invoked callback; URL `?k=v` → `--k=v` args.
- rapier2d must keep `enhanced-determinism`; bumping rapier changes the save format.
- Vendored sokol: `third_party/sokol-rust/VENDORED.md` (rev, patches, update procedure).

## Commits
Small, focused, tests passing (`cargo xtask check`). If a golden hash/image changes on purpose,
say so in the message.
