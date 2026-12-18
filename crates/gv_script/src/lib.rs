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
//!   recorded; the engine keeps running. Machine-dependent limits (the VM's memory limit and a
//!   wall-clock watchdog for O(n)-per-step work) are *faults*: the sim pauses with `last_panic`
//!   and no script state changes.
//! - **Determinism:** transcendental `math.*` use the `libm` crate (bit-identical natively and in
//!   wasm), `math.random`/`gv.rng()` use `core.Rng`, `^` goes through this crate's C `pow`.
//! - **State:** `script.Script {src, vars, enabled, started, error}`: `vars` is `self.vars` in Lua,
//!   written back after every hook. Top-level code may only define constants and functions (no
//!   world access); tables it builds are frozen and a hook that changes a top-level local fails
//!   the script, so no simulation state hides in upvalues and snapshots stay exact. Every restore
//!   drops compiled chunks, so a same-process restore continues like a fresh engine.
//! - **Hooks:** `on_spawn(self)`, `on_tick(self, dt)` (Tick 100); `on_<name>(self, data)` /
//!   `on_signal(self, name, data)` from [`gv_core::Signal`] (PostTick 900). Mods: `on_load(self)`,
//!   `on_tick(self, dt)`, `on_signal(self, entity, name, data)`.
//! - **Relay:** [`set_relay`] lets a game name extra receivers of a signal sent to an entity
//!   (they hear it with `member`, after the target's own script).
//! - **API:** `script.eval`, `script.signal`, `script.reload`, `script.list`, `script.errors`,
//!   `script.stats`, `script.load_mod`, `script.unload_mod`; [`check_entity_code`] and
//!   [`reload_entity_script`] for a game method that writes a script file an agent gave as code.
//! - **Agent programs** (module `agent`, docs/systems/agent.md): `agent.run {code}` runs a Luau
//!   program against the whole API in a VM of its own; engines call [`agent_pump`] every frame.
//!
//! CONTRACT: [`ScriptPlugin`] (Default).
mod agent;
mod api;
mod bindings;
mod component;
mod diag;
mod math;
mod relay;
mod runtime;
mod vm;

pub use api::{check_entity_code, reload_entity_script};
pub use component::{MAX_HOOK_BUDGET, MAX_SIGNAL_ROUNDS, MAX_VARS_DEPTH, ModState, Mods, Script, Settings, Vars};
pub use diag::{ChunkInfo, ErrorKind, HookStat, ScriptError};
pub use math::{FloatParity, pow};
pub use relay::{Relay, RelayFn, clear_relay, set_relay};

/// Agent programs: continue the running one (engines call this once per frame, between ticks).
pub use agent::pump as agent_pump;
/// Agent programs: is one running?
pub use agent::running as agent_running;
/// Agent programs: seconds of program work per frame (short where someone watches frames).
pub use agent::set_slice as set_agent_slice;
pub use agent::{
    DEFAULT_BUDGET as DEFAULT_AGENT_BUDGET, DEFAULT_MEMORY_LIMIT as DEFAULT_AGENT_MEMORY_LIMIT,
    DEFAULT_TIMEOUT_S as DEFAULT_AGENT_TIMEOUT_S, MAX_TIMEOUT_S as MAX_AGENT_TIMEOUT_S,
};

use gv_core::{App, Plugin, Stage};

/// Set the wall-clock watchdog of one hook call or top-level chunk run, in seconds, while the
/// engine runs: runtime config as [`ScriptPlugin::hook_timeout_s`] (never state; engines build
/// the plugin with the default). For a test that measures bounds rather than time on a machine
/// that may be busy (agent-friction #141). A value that is not finite and positive is ignored.
pub fn set_hook_timeout(app: &mut App, secs: f64) {
    if let Some(mut vm) = app.world.runtime_mut::<vm::ScriptVm>()
        && secs.is_finite()
        && secs > 0.0
    {
        vm.hook_timeout_s = secs;
    }
}

/// Default `script.Settings.hook_budget`: interrupts one hook call may use (≈ loop iterations +
/// calls). About 5-20 ms of pure Lua work natively before a runaway hook is killed.
pub const DEFAULT_HOOK_BUDGET: u64 = 1_000_000;
/// Default interrupt budget of one `script.eval`.
pub const DEFAULT_EVAL_BUDGET: u64 = 20_000_000;
/// Default Lua heap limit (bytes).
pub const DEFAULT_MEMORY_LIMIT: usize = 64 * 1024 * 1024;
/// Default wall-clock watchdog of one hook call (seconds).
pub const DEFAULT_HOOK_TIMEOUT_S: f64 = 2.0;
/// Default wall-clock watchdog of one script.eval (seconds).
pub const DEFAULT_EVAL_TIMEOUT_S: f64 = 10.0;
/// Default cap on signals scripts queue (gv.signal) and receive per tick.
pub const DEFAULT_MAX_SIGNALS_PER_TICK: usize = 10_000;
/// Largest accepted `script.eval` budget.
pub const MAX_EVAL_BUDGET: u64 = 1_000_000_000;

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
    /// Lua heap limit in bytes. Hitting it is a fault (sim paused), never a script state change.
    pub memory_limit: usize,
    /// Wall-clock watchdog of one hook call or top-level chunk run, in seconds (a fault when hit).
    pub hook_timeout_s: f64,
    /// Wall-clock watchdog of one `script.eval`, in seconds (the eval fails).
    pub eval_timeout_s: f64,
    /// Signals scripts may queue (gv.signal returns false past it) and receive per tick. Runtime
    /// config like `memory_limit`: use the same value on every machine that shares saves.
    pub max_signals_per_tick: usize,
    /// Initial `script.Settings.max_signal_rounds`.
    pub max_signal_rounds: u32,
    /// Mod main scripts to load (in order) into `script.Mods`.
    pub mods: Vec<ModSpec>,
    /// Lua heap limit of the agent VM (`agent.run` programs), in bytes.
    pub agent_memory_limit: usize,
}

impl Default for ScriptPlugin {
    fn default() -> Self {
        ScriptPlugin {
            hook_budget: DEFAULT_HOOK_BUDGET,
            eval_budget: DEFAULT_EVAL_BUDGET,
            memory_limit: DEFAULT_MEMORY_LIMIT,
            hook_timeout_s: DEFAULT_HOOK_TIMEOUT_S,
            eval_timeout_s: DEFAULT_EVAL_TIMEOUT_S,
            max_signals_per_tick: DEFAULT_MAX_SIGNALS_PER_TICK,
            max_signal_rounds: Settings::default().max_signal_rounds,
            mods: Vec::new(),
            agent_memory_limit: agent::DEFAULT_MEMORY_LIMIT,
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
        app.world.insert_resource(Settings {
            hook_budget: self.hook_budget.clamp(1, component::MAX_HOOK_BUDGET),
            max_signal_rounds: self.max_signal_rounds.clamp(1, component::MAX_SIGNAL_ROUNDS),
        });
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

        let positive = |s: f64, default: f64| if s.is_finite() && s > 0.0 { s } else { default };
        let cfg = vm::VmConfig {
            memory_limit: self.memory_limit.max(1 << 20),
            eval_budget: self.eval_budget.clamp(1, MAX_EVAL_BUDGET),
            hook_timeout_s: positive(self.hook_timeout_s, DEFAULT_HOOK_TIMEOUT_S),
            eval_timeout_s: positive(self.eval_timeout_s, DEFAULT_EVAL_TIMEOUT_S),
            max_signals_per_tick: self.max_signals_per_tick.max(1),
        };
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

        // Requested before every gate check (API ticks, each tick of a batch, engine frames).
        app.add_prefetch("script", runtime::prefetch);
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
        app.add_system(Stage::PostRestore, "script.reset_vm", 1, runtime::restore_system);
        api::register(app);
        agent::install(app, self.agent_memory_limit.max(4 << 20));
    }
}
