//! # gv_script — Luau via mlua, sandboxed and deterministic
//!
//! **Status: stub.** To implement (docs/ARCHITECTURE.md §7, spike: physics-lua-determinism):
//! - One Luau VM, sandboxed (`sandbox(true)`, no loadstring/getfenv/setfenv/require/io/os),
//!   per-mod environment tables, instruction budget via interrupt (runaway scripts are killed and
//!   reported, never hang the engine), memory limit, `print` → engine log (target `script`).
//! - `gv.*` bindings: `gv.call(method, params)` = the SAME engine API agents use (scriptable
//!   methods only), plus fast paths `gv.get(e, comp)`, `gv.set(e, comp, v)`, `gv.patch`,
//!   `gv.spawn`, `gv.despawn`, `gv.query`, `gv.rng()`, `gv.signal(e, name, data)`, `gv.log`.
//! - `script.Script` component: `{src: "<pkg>:/scripts/x.lua", vars: {...}}`. `vars` IS the
//!   per-entity Lua state (serialized with snapshots: rule 4, no state in upvalues). Hooks:
//!   `on_spawn(self)`, `on_tick(self, dt)`, `on_signal(self, name, data)` / `on_<name>`.
//! - Systems: Tick 100 (on_tick), PostTick 900 (signal dispatch). Deterministic order.
//! - API: script.eval {code, entity?}, script.reload {path?}, script.list, script.errors.
//!
//! CONTRACT: [`ScriptPlugin`].
#[derive(Default)]
pub struct ScriptPlugin {}
impl gv_core::Plugin for ScriptPlugin {
    fn name(&self) -> &'static str {
        "script"
    }
    fn build(&self, _app: &mut gv_core::App) {
        log::debug!(target: "script", "ScriptPlugin: stub (not implemented yet)");
    }
}
