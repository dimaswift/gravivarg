//! # gv_script — Luau via mlua, sandboxed and deterministic
//!
//! One Luau VM per [`App`](gv_core::App), kept as a runtime resource and taken out of the world
//! while Lua runs (so `gv.*` callbacks can borrow the whole `App`). Docs: docs/systems/scripting.md.
//!
//! - **Sandbox:** `sandbox(true)` after removing `loadstring/load/getfenv/setfenv/require/os/io/
//!   collectgarbage`; every script gets its own environment table (`__index` = its package env →
//!   read-only globals, metatable locked); globals and module tables are frozen after load.
//! - **Budgets:** every Lua entry runs under an interrupt budget (counts safepoints, not time, so
//!   kills are deterministic). A runaway hook is killed, its entity script disabled, the error
//!   recorded; the engine keeps running. The VM has a memory limit.
//! - **Determinism:** transcendental `math.*` use the `libm` crate (bit-identical natively and in
//!   wasm), `math.random`/`gv.rng()` use `core.Rng`, `^` goes through this crate's C `pow`.
//! - **State:** `script.Script {src, vars, enabled, started, error}`: `vars` is `self.vars` in Lua,
//!   written back after every hook (no simulation state in upvalues: snapshots stay exact).
//! - **Hooks:** `on_spawn(self)`, `on_tick(self, dt)` (Tick 100); `on_<name>(self, data)` /
//!   `on_signal(self, name, data)` from [`gv_core::Signal`] (PostTick 900). Mods: `on_load(self)`,
//!   `on_tick(self, dt)`, `on_signal(self, entity, name, data)`.
//! - **API:** `script.eval`, `script.signal`, `script.reload`, `script.list`, `script.errors`,
//!   `script.stats`, `script.load_mod`, `script.unload_mod`.
//!
//! CONTRACT: [`ScriptPlugin`] (Default).
mod api;
mod bindings;
mod component;
mod diag;
mod math;
mod runtime;
mod vm;

pub use component::{ModState, Mods, Script, Settings, Vars};
pub use diag::{ChunkInfo, ErrorKind, HookStat, ScriptError};
pub use math::{FloatParity, pow};

use gv_core::{App, Plugin, Stage};

/// Default `script.Settings.hook_budget`: interrupts one hook call may use (≈ loop iterations +
/// calls). About 5-20 ms of pure Lua work natively before a runaway hook is killed.
pub const DEFAULT_HOOK_BUDGET: u64 = 1_000_000;
/// Default interrupt budget of one `script.eval`.
pub const DEFAULT_EVAL_BUDGET: u64 = 20_000_000;
/// Default Lua heap limit (bytes).
pub const DEFAULT_MEMORY_LIMIT: usize = 64 * 1024 * 1024;

/// A mod main script loaded at startup (see [`ScriptPlugin::mods`]).
#[derive(Clone, Debug, PartialEq)]
pub struct ModSpec {
    /// Package id (the script runs in this package's environment).
    pub package: String,
    /// Asset path of the main script, e.g. `"core:/scripts/main.lua"`.
    pub src: String,
}

/// The scripting plugin. Needs `gv_assets::AssetsPlugin` (script sources are assets).
#[derive(Clone, Debug)]
pub struct ScriptPlugin {
    /// Initial `script.Settings.hook_budget` (serialized; changeable at runtime).
    pub hook_budget: u64,
    /// Interrupt budget of one `script.eval` call (runtime config, not serialized).
    pub eval_budget: u64,
    /// Lua heap limit in bytes.
    pub memory_limit: usize,
    /// Initial `script.Settings.max_signal_rounds`.
    pub max_signal_rounds: u32,
    /// Mod main scripts to load (in order) into `script.Mods`.
    pub mods: Vec<ModSpec>,
}

impl Default for ScriptPlugin {
    fn default() -> Self {
        ScriptPlugin {
            hook_budget: DEFAULT_HOOK_BUDGET,
            eval_budget: DEFAULT_EVAL_BUDGET,
            memory_limit: DEFAULT_MEMORY_LIMIT,
            max_signal_rounds: Settings::default().max_signal_rounds,
            mods: Vec::new(),
        }
    }
}

impl ScriptPlugin {
    /// Builder: load a mod main script at startup.
    pub fn with_mod(mut self, package: impl Into<String>, src: impl Into<String>) -> Self {
        self.mods.push(ModSpec { package: package.into(), src: src.into() });
        self
    }
}

impl Plugin for ScriptPlugin {
    fn name(&self) -> &'static str {
        "script"
    }

    fn build(&self, app: &mut App) {
        app.world
            .register::<Script>("Runs a Luau script on this entity: {src: '<pkg>:/scripts/x.lua', vars: {...}}. Hooks on_spawn(self), on_tick(self, dt), on_<signal>(self, data), on_signal(self, name, data); self.vars persists (written back after each hook).")
            .register_resource::<Settings>("Scripting limits that affect results: hook_budget (interrupts per hook call before it is killed), max_signal_rounds (signal cascade depth per tick).")
            .register_resource::<Mods>("Mod main scripts (package-wide, no entity) in tick order: {package, src, vars, enabled, loaded, error}. Load with script.load_mod.");
        app.world.insert_resource(Settings { hook_budget: self.hook_budget.max(1), max_signal_rounds: self.max_signal_rounds });
        app.world.insert_resource(Mods {
            mods: self
                .mods
                .iter()
                .map(|m| ModState {
                    package: m.package.clone(),
                    src: m.src.clone(),
                    vars: Vars::default(),
                    enabled: true,
                    loaded: false,
                    error: None,
                })
                .collect(),
        });

        let cfg = vm::VmConfig { memory_limit: self.memory_limit.max(1 << 20), eval_budget: self.eval_budget.max(1) };
        match vm::ScriptVm::new(cfg) {
            Ok(vm) => {
                let parity = vm.float_parity;
                if !parity.ok() {
                    log::warn!(target: "script", "script float determinism self-check failed ({parity:?}): native and wasm results may differ for '%', '^', math.lerp and vector math; build Luau with LUAU_CXXFLAGS=-ffp-contract=off (see docs/systems/scripting.md)");
                }
                app.world.insert_runtime(diag::ScriptDiag {
                    memory_limit: vm.memory_limit,
                    float_parity: Some(parity),
                    ..Default::default()
                });
                app.world.insert_runtime(vm);
            }
            Err(e) => {
                log::error!(target: "script", "cannot create the Luau VM: {e}; scripts will not run");
                app.world.insert_runtime(diag::ScriptDiag::default());
            }
        }

        app.add_system(Stage::Startup, "script.prefetch", 0, runtime::prefetch_system);
        app.add_system(Stage::Frame, "script.prefetch", -1100, runtime::prefetch_system);
        app.add_system(Stage::Tick, "script.tick", 100, runtime::tick_system);
        app.add_system(Stage::PostTick, "script.signals", 900, runtime::signal_system);
        // A snapshot taken without this plugin (or an older one) may lack our resources.
        app.add_system(Stage::PostRestore, "script.ensure_resources", 0, |app| {
            if app.world.resource_json(<Settings as gv_core::Resource>::NAME).is_err() {
                log::warn!(target: "script", "restored state has no script.Settings; using defaults");
                app.world.insert_resource(Settings::default());
            }
            if app.world.resource_json(<Mods as gv_core::Resource>::NAME).is_err() {
                app.world.insert_resource(Mods::default());
            }
        });
        api::register(app);
    }
}
