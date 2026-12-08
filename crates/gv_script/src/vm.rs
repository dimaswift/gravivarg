//! The Luau VM: sandbox, per-mod environments, instruction budgets, chunk compilation and the
//! guarded call used for every entry into Lua.
//!
//! ## Kill scheme (runaway scripts)
//! Every entry into Lua runs inside one reusable coroutine. The interrupt callback (Luau calls it
//! at every loop back-edge and function call) counts *safepoints*, not time, so the kill point is
//! deterministic. Once the budget is exceeded a sticky `killed` flag is set and the interrupt
//! yields the coroutine (`pcall` cannot catch a yield) or, where yielding is impossible (inside a
//! C call such as a `table.sort` comparator), raises an error that unwinds to the next yieldable
//! safepoint. The host sees `killed`, drops the coroutine state and reports a `budget` error.
//!
//! Some work is not charged per safepoint (string concatenation, `table.insert` at the front,
//! `string.rep`: O(n) between two safepoints), so a hook can stay within its budget and still run
//! for minutes. A wall-clock watchdog, checked every [`WATCHDOG_EVERY`] interrupts, kills such a
//! call after `ScriptPlugin::hook_timeout_s` (`eval_timeout_s` for script.eval). That kill depends
//! on the machine, so it is a *fault* (sim paused, `last_panic` set, no script state changed), not
//! a deterministic `budget` kill. Running out of memory is a fault for the same reason (heap
//! sizes differ between 64-bit native and wasm32).
use crate::{
    diag::ErrorKind,
    math::{self, FloatParity},
};
use gv_core::{App, Entity};
use mlua::{
    Function, IntoLuaMulti, Lua, LuaOptions, MultiValue, StdLib, Table, Thread, Value, VmState,
    chunk::{ChunkMode, Compiler},
    thread::ThreadStatus,
};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

// ------------------------------------------------------------------------------------------ budget

/// The watchdog reads the wall clock every this many interrupts (cheap, and still often enough:
/// even O(n) work per safepoint is bounded by the memory limit).
pub(crate) const WATCHDOG_EVERY: u64 = 64;

/// Interrupt budget shared between the VM's interrupt callback and the host.
#[derive(Default)]
pub(crate) struct Budget {
    used: Cell<u64>,
    limit: Cell<u64>,
    killed: Cell<bool>,
    /// `gv_core::perf::now()` after which the call is killed as a timeout (watchdog).
    deadline: Cell<f64>,
    timed_out: Cell<bool>,
}
impl Budget {
    fn arm(&self, limit: u64, timeout_s: f64) {
        self.used.set(0);
        self.limit.set(limit);
        self.killed.set(false);
        self.timed_out.set(false);
        self.deadline.set(gv_core::perf::now() + timeout_s);
    }
    fn disarm(&self) {
        self.limit.set(u64::MAX);
        self.killed.set(false);
        self.timed_out.set(false);
        self.deadline.set(f64::INFINITY);
    }
}

// ------------------------------------------------------------------------------------------ host

/// What kind of Lua code is running (gates world-changing gv.* calls).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    /// Not inside any Lua entry point.
    Idle,
    /// Top-level chunk code: no world access at all (it runs again after restore/reload and in
    /// a fresh VM, so it may only define constants and functions).
    Load,
    /// A hook: world access through scriptable methods.
    Run,
    /// script.eval (control plane): hook access plus `host` methods (diagnostics, files).
    Eval,
    /// An agent program (`agent.run`, its own VM): every method through its own `gv.call`.
    Agent,
}

/// Context of the current Lua call, for log prefixes.
#[derive(Default, Clone)]
pub(crate) struct CallCtx {
    pub src: Option<Rc<str>>,
    pub entity: Option<Entity>,
    pub package: Option<Rc<str>>,
}
impl CallCtx {
    pub fn label(&self) -> String {
        let mut s = self.src.as_deref().unwrap_or("script").to_string();
        if let Some(e) = self.entity {
            s.push(' ');
            s.push_str(&e.to_string());
        } else if let Some(p) = &self.package {
            s.push_str(" mod ");
            s.push_str(p);
        }
        s
    }
}

/// Bridge from Lua callbacks (gv.*) back to the engine. The `App` pointer is set only for the
/// duration of a `resume` by [`ScriptVm::call`], while the caller's `&mut App` is not used.
pub(crate) struct Host {
    app: Cell<*mut App>,
    busy: Cell<bool>,
    pub mode: Cell<Mode>,
    pub ctx: RefCell<CallCtx>,
    /// `Some` while script.eval captures `print` output.
    pub output: RefCell<Option<Vec<String>>>,
    /// Bytes captured in `output` so far (capped by `bindings::MAX_EVAL_OUTPUT`).
    pub output_bytes: Cell<usize>,
    /// `ScriptPlugin::max_signals_per_tick` (gv.signal refuses to queue past it).
    pub max_signals_per_tick: Cell<usize>,
    /// The `api` table of each compiled mod main script (`gv.import`, `script.call`): a global
    /// `api`, or the `api` field of the module table the script returns. Frozen like the rest.
    pub apis: RefCell<BTreeMap<String, Table>>,
}

struct BusyGuard<'a>(&'a Cell<bool>);
impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

impl Host {
    pub(crate) fn new() -> Self {
        Host {
            app: Cell::new(std::ptr::null_mut()),
            busy: Cell::new(false),
            mode: Cell::new(Mode::Idle),
            ctx: RefCell::new(CallCtx::default()),
            output: RefCell::new(None),
            output_bytes: Cell::new(0),
            max_signals_per_tick: Cell::new(usize::MAX),
            apis: RefCell::new(BTreeMap::new()),
        }
    }

    /// Bind gv.* to `app` while Lua runs (null: unbound). The caller keeps `app` untouched until
    /// it unbinds it again (see [`ScriptVm::call`]).
    pub(crate) fn bind(&self, app: *mut App) {
        self.app.set(app);
    }

    /// Run `f` with the engine. Errors (never UB) when called outside an engine-driven Lua call
    /// or re-entrantly.
    pub fn with_app<R>(&self, what: &str, f: impl FnOnce(&mut App) -> R) -> mlua::Result<R> {
        if self.mode.get() == Mode::Load {
            return Err(mlua::Error::runtime(format!(
                "{what}: top-level code may only define constants and functions, not read or change the world (it runs again after hot reload and when a save is loaded into a fresh engine, so a value read here would differ); read the world in on_spawn/on_load/on_tick and keep results in self.vars"
            )));
        }
        let p = self.app.get();
        if p.is_null() {
            return Err(mlua::Error::runtime(format!("{what}: the engine is not running a script right now")));
        }
        if self.busy.replace(true) {
            return Err(mlua::Error::runtime(format!("{what}: re-entrant engine call")));
        }
        let _guard = BusyGuard(&self.busy);
        // SAFETY: `p` was created from a live `&mut App` by `ScriptVm::call`, which does not touch
        // that reference until `resume` returns and then clears the pointer. `busy` prevents two
        // `&mut App` from existing at once.
        Ok(f(unsafe { &mut *p }))
    }

    /// Error unless world-changing calls are allowed right now.
    pub fn check_mutation(&self, what: &str) -> mlua::Result<()> {
        if self.mode.get() == Mode::Load {
            return Err(mlua::Error::runtime(format!(
                "{what}: top-level code may only define constants and functions, not change the world (it runs again after hot reload and when a save is loaded into a fresh engine); do it in on_spawn/on_load/on_tick"
            )));
        }
        Ok(())
    }

    pub fn label(&self) -> String {
        self.ctx.borrow().label()
    }
}

// ------------------------------------------------------------------------------------------ failures

/// A failed Lua entry, described for agents.
#[derive(Clone, Debug)]
pub(crate) struct Failure {
    pub kind: ErrorKind,
    pub message: String,
    pub traceback: Vec<String>,
    pub hint: String,
}

/// Longest error message kept (in `script.Script.error`, `script.Mods`, `script.errors`, logs).
pub(crate) const MAX_MESSAGE: usize = 1024;

/// `s` cut to at most `max` bytes (on a char boundary), noting how long it was.
pub(crate) fn clip(s: &str, max: usize) -> Cow<'_, str> {
    if s.len() <= max {
        return Cow::Borrowed(s);
    }
    Cow::Owned(format!("{}... ({} bytes)", &s[..s.floor_char_boundary(max)], s.len()))
}

impl Failure {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        let mut message = message.into();
        if message.len() > MAX_MESSAGE {
            message = clip(&message, MAX_MESSAGE).into_owned();
        }
        let hint = hint_for(kind, &message);
        Failure { kind, message, traceback: Vec::new(), hint }
    }
    /// Machine-dependent outcome (memory limit, wall-clock watchdog): must not change simulation
    /// state, so the engine pauses instead of disabling the script.
    pub fn is_fault(&self) -> bool {
        matches!(self.kind, ErrorKind::Memory | ErrorKind::Timeout)
    }
}

fn hint_for(kind: ErrorKind, message: &str) -> String {
    match kind {
        ErrorKind::Syntax => "fix the syntax error at the reported line; the script recompiles when its asset changes (or call script.reload)".into(),
        ErrorKind::Runtime if message.contains("readonly table") => {
            "globals and module tables are frozen after load so snapshots stay exact: keep per-entity state in self.vars (mods: self.vars)".into()
        }
        ErrorKind::Runtime if message.contains("top-level local") => {
            "keep state that changes in self.vars (it is saved and restored); top-level locals must keep the value top-level code gave them".into()
        }
        ErrorKind::Runtime => "fix the script file, then call script.reload {src}: it re-reads the file, recompiles and re-enables scripts disabled by errors".into(),
        ErrorKind::Budget => "the hook ran past script.Settings.hook_budget interrupts: look for an endless loop at the traceback location; raise the budget with world.set_resource {name:'script.Settings'} (from the control plane) only if the work is legitimate".into(),
        ErrorKind::Memory => "the Lua VM hit its memory limit (ScriptPlugin.memory_limit): a script allocates without bound (tables/strings growing every call). Heap sizes differ per platform, so this pauses the simulation instead of changing script state: fix the script, script.reload {src}, then restore a snapshot or sim.resume".into(),
        ErrorKind::Timeout => "the call ran longer than the wall-clock watchdog (ScriptPlugin.hook_timeout_s / eval_timeout_s), usually O(n) work per loop step such as s = s .. x on a growing string or table.insert(t, 1, x): build strings with table.concat. Timing differs per machine, so this pauses the simulation instead of changing script state: fix the script, script.reload {src}, then restore a snapshot or sim.resume".into(),
        ErrorKind::Load => "check the asset path ('<package>:/<path>', e.g. 'core:/scripts/spinner.lua') and that the file exists in the package; after creating or fixing the file, script.reload {src} loads it (web: assets.reload {path} first)".into(),
        ErrorKind::Vars => "self.vars must stay JSON-like: string keys (or a pure array), numbers/strings/booleans/tables; no functions, userdata or cycles".into(),
    }
}

/// Keep script frames only (drop C frames and engine internals), innermost first, at most 8.
fn trim_traceback(tb: &str) -> Vec<String> {
    tb.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && *l != "stack traceback:" && !l.starts_with("[C]") && !l.starts_with("gv_script."))
        .take(8)
        .map(String::from)
        .collect()
}

/// Turn an mlua error into a [`Failure`]: first line = `<src>:<line>: <message>`.
pub(crate) fn describe(e: &mlua::Error) -> Failure {
    match e {
        mlua::Error::SyntaxError { message, .. } => Failure::new(ErrorKind::Syntax, message.lines().next().unwrap_or("")),
        mlua::Error::MemoryError(m) => Failure::new(ErrorKind::Memory, format!("out of memory: {m}")),
        mlua::Error::RuntimeError(m) => {
            let (msg, tb) = match m.split_once("stack traceback:") {
                Some((a, b)) => (a.trim(), trim_traceback(b)),
                None => (m.trim(), Vec::new()),
            };
            let mut f = Failure::new(ErrorKind::Runtime, msg.lines().next().unwrap_or(msg));
            f.traceback = tb;
            f
        }
        mlua::Error::CallbackError { traceback, cause } => {
            let mut root = cause.as_ref();
            while let mlua::Error::CallbackError { cause, .. } = root {
                root = cause.as_ref();
            }
            let mut f = describe(root);
            let tb = trim_traceback(traceback);
            // Prefix the innermost script location, like Lua does for its own errors.
            if let Some(loc) = tb.first().and_then(|l| l.split(' ').next()).map(|l| l.trim_end_matches(':').to_string())
                && !loc.is_empty()
                && !f.message.starts_with(&loc)
            {
                f.message = format!("{loc}: {}", f.message);
            }
            if f.traceback.is_empty() {
                f.traceback = tb;
            }
            f
        }
        mlua::Error::WithContext { context, cause } => {
            let mut f = describe(cause);
            f.message = format!("{context}: {}", f.message);
            f
        }
        other => Failure::new(ErrorKind::Runtime, other.to_string().lines().next().unwrap_or("").to_string()),
    }
}

// ------------------------------------------------------------------------------------------ chunks

/// A compiled script (entity script or mod main), shared by every entity that uses it.
pub(crate) struct Chunk {
    pub src: Rc<str>,
    /// `src` as a Lua string (passed to every hook call as `self.src`).
    pub src_lua: mlua::LuaString,
    pub package: String,
    /// Asset generation it was compiled from.
    pub generation: u64,
    /// The chunk's own environment (globals it defines), frozen after load.
    pub env: Table,
    /// The table the chunk returned, if any (frozen too).
    pub module: Option<Table>,
    pub on_spawn: Option<Function>,
    pub on_tick: Option<Function>,
    pub on_signal: Option<Function>,
    pub on_load: Option<Function>,
    /// Every `on_*` function of the env and module (module wins), found once at load: envs and
    /// modules are frozen, so this never changes (and unknown signal names cost no memory).
    handlers: BTreeMap<String, Function>,
    /// Lua functions reachable from the env/module with their upvalues at load time. Top-level
    /// locals must keep those values (see [`ScriptVm::check_upvalues`]).
    guards: Vec<(Function, Table)>,
    /// A hook of this chunk ran since the last upvalue check.
    pub ran: Cell<bool>,
}

impl Chunk {
    /// Handler `on_<name>` for a signal.
    pub fn named(&self, signal: &str) -> Option<Function> {
        let mut key = String::with_capacity(3 + signal.len());
        key.push_str("on_");
        key.push_str(signal);
        self.handlers.get(&key).cloned()
    }
    /// Names of the standard hooks this chunk defines (for script.list).
    pub fn hook_names(&self) -> Vec<String> {
        let std = ["on_spawn", "on_tick", "on_signal", "on_load"];
        let mut v: Vec<String> = std.iter().filter(|n| self.handlers.contains_key(**n)).map(|n| n.to_string()).collect();
        v.extend(self.handlers.keys().filter(|k| !std.contains(&k.as_str())).cloned());
        v
    }
}

/// Compile state of one source.
pub(crate) enum Slot {
    Ready(Rc<Chunk>),
    /// Compile/load failed for this source and asset generation (0 = the asset never loaded);
    /// retried only when either changes (or on script.reload).
    Failed {
        generation: u64,
        src: Rc<str>,
        message: String,
    },
}
impl Slot {
    pub fn generation(&self) -> u64 {
        match self {
            Slot::Ready(c) => c.generation,
            Slot::Failed { generation, .. } => *generation,
        }
    }
    pub fn src(&self) -> &str {
        match self {
            Slot::Ready(c) => &c.src,
            Slot::Failed { src, .. } => src,
        }
    }
}

// ------------------------------------------------------------------------------------------ the VM

/// Runtime resource: the one Luau VM. Taken out of the world (`take_runtime`) while Lua runs so
/// gv.* callbacks can borrow the whole `App`.
pub(crate) struct ScriptVm {
    pub lua: Lua,
    pub host: Rc<Host>,
    budget: Rc<Budget>,
    thread: Thread,
    /// The real (read-only) globals table.
    pub globals: Table,
    traceback: Function,
    /// Package environments (`__index` = globals). A mod's main script defines its globals here.
    pkg_envs: BTreeMap<String, Table>,
    /// Entity scripts by asset path.
    pub chunks: BTreeMap<String, Slot>,
    /// Mod main scripts by package.
    pub mod_chunks: BTreeMap<String, Slot>,
    pub eval_budget: u64,
    pub memory_limit: usize,
    /// Wall-clock watchdog of one hook call / top-level chunk run (seconds).
    pub hook_timeout_s: f64,
    /// Wall-clock watchdog of one script.eval (seconds).
    pub eval_timeout_s: f64,
    /// Signals scripts may queue and receive per tick (ScriptPlugin config).
    pub max_signals_per_tick: usize,
    /// Tick in which a fault (memory, watchdog) inside a tick paused the simulation: the rest of
    /// that tick's Lua is skipped.
    pub fault_tick: Option<u64>,
    /// A fault happened during the current entry (a script system, script.eval, script.signal):
    /// no more Lua runs in it. Cleared when the next entry starts.
    pub fault_now: bool,
    pub float_parity: FloatParity,
    /// Marker metatable of JSON arrays (so `[]` round-trips).
    pub array_mt: Table,
    /// `(hook, entity, src, vars, ...)` → builds `self`, calls the hook, returns `self.vars`.
    entity_tramp: Function,
    /// `(hook, package, src, vars, ...)`: the same for mod hooks.
    mod_tramp: Function,
}

/// Lua-side hook trampolines: building `self` in Lua is cheaper than through the C API.
const TRAMPOLINES: &str = r#"
local function entity(hook, entity, src, vars, ...)
    local self = { entity = entity, src = src, vars = vars }
    hook(self, ...)
    return self.vars
end
local function mod(hook, package, src, vars, ...)
    local self = { package = package, src = src, vars = vars }
    hook(self, ...)
    return self.vars
end
return entity, mod
"#;

/// Which trampoline [`ScriptVm::call_hook`] uses.
#[derive(Clone, Copy)]
pub(crate) enum HookKind {
    Entity,
    Mod,
}

pub(crate) struct VmConfig {
    pub memory_limit: usize,
    pub eval_budget: u64,
    pub hook_timeout_s: f64,
    pub eval_timeout_s: f64,
    pub max_signals_per_tick: usize,
}

impl ScriptVm {
    pub fn new(cfg: VmConfig) -> mlua::Result<Self> {
        // Keep the deterministic `pow` linked into every binary that runs scripts.
        std::hint::black_box(math::pow as extern "C" fn(f64, f64) -> f64);

        let lua = Lua::new_with(StdLib::ALL_SAFE, LuaOptions::default())?;
        lua.set_compiler(
            Compiler::new().set_optimization_level(2).set_debug_level(1).set_disabled_builtins(math::DISABLED_BUILTINS.iter().copied()),
        );
        // The limit is armed only while Lua code runs (see `call`): with a limit set, mlua wraps
        // every C API operation in a protected call, which would triple the host-side cost of
        // building hook arguments. Host-side conversions are bounded by serialized state.
        lua.set_memory_limit(0)?;

        let budget = Rc::new(Budget::default());
        budget.disarm();
        let b = budget.clone();
        lua.set_interrupt(move |lua| {
            let used = b.used.get() + 1;
            b.used.set(used);
            if b.killed.get() {
                // Sticky: keep unwinding until the host sees it.
            } else if used > b.limit.get() {
                b.killed.set(true);
            } else if used.is_multiple_of(WATCHDOG_EVERY) && gv_core::perf::now() > b.deadline.get() {
                b.killed.set(true);
                b.timed_out.set(true);
            } else {
                return Ok(VmState::Continue);
            }
            // SAFETY: plain query of the running thread's state pointer.
            let yieldable = unsafe { mlua::ffi::lua_isyieldable(lua.current_thread().state()) } != 0;
            if yieldable { Ok(VmState::Yield) } else { Err(mlua::Error::runtime("script budget exceeded")) }
        });

        let host = Rc::new(Host::new());
        host.max_signals_per_tick.set(cfg.max_signals_per_tick);
        let globals = lua.globals();
        // Not available to scripts: code loading, environment access, the host filesystem,
        // wall clock and GC introspection (memory use differs per platform).
        for name in
            ["loadstring", "load", "dofile", "loadfile", "getfenv", "setfenv", "require", "collectgarbage", "gcinfo", "os", "io", "package"]
        {
            globals.raw_set(name, Value::Nil)?;
        }
        math::install(&lua, &globals)?;
        crate::bindings::install(&lua, &globals, host.clone())?;
        let traceback: Function = globals.raw_get::<Table>("debug")?.raw_get("traceback")?;
        // Read-only libraries, metatables and globals (+ safeenv). Everything above is frozen too.
        lua.sandbox(true)?;

        let float_parity = math::probe(&lua)?;
        let (entity_tramp, mod_tramp): (Function, Function) = lua.load(TRAMPOLINES).set_name("=gv_script.hook").eval()?;
        let array_mt = mlua::LuaSerdeExt::array_metatable(&lua);
        let thread = lua.create_thread(lua.create_function(|_, ()| Ok(()))?)?;
        Ok(ScriptVm {
            lua,
            host,
            budget,
            thread,
            globals,
            traceback,
            pkg_envs: BTreeMap::new(),
            chunks: BTreeMap::new(),
            mod_chunks: BTreeMap::new(),
            eval_budget: cfg.eval_budget,
            memory_limit: cfg.memory_limit,
            hook_timeout_s: cfg.hook_timeout_s,
            eval_timeout_s: cfg.eval_timeout_s,
            max_signals_per_tick: cfg.max_signals_per_tick,
            fault_tick: None,
            fault_now: false,
            float_parity,
            array_mt,
            entity_tramp,
            mod_tramp,
        })
    }

    /// `{}` with `__index = parent`, locked metatable.
    pub fn new_env(&self, parent: &Table) -> mlua::Result<Table> {
        let env = self.lua.create_table()?;
        let mt = self.lua.create_table_with_capacity(0, 2)?;
        mt.raw_set("__index", parent)?;
        mt.raw_set("__metatable", false)?;
        env.set_metatable(Some(mt))?;
        Ok(env)
    }

    /// The environment of `package` (created on first use).
    pub fn pkg_env(&mut self, package: &str) -> mlua::Result<Table> {
        if let Some(t) = self.pkg_envs.get(package) {
            return Ok(t.clone());
        }
        let env = self.new_env(&self.globals)?;
        self.pkg_envs.insert(package.to_string(), env.clone());
        Ok(env)
    }

    /// Forget every compiled chunk and package env (after a restore): everything recompiles on
    /// next use exactly as in a fresh VM, so a restore in this process continues like a save
    /// loaded into a new one.
    pub fn reset_all(&mut self) {
        self.chunks.clear();
        self.mod_chunks.clear();
        self.pkg_envs.clear();
        self.host.apis.borrow_mut().clear();
        self.fault_tick = None;
        self.fault_now = false;
    }

    /// Run `f(args)` under the budget inside the reusable coroutine, with gv.* bound to `app`.
    pub fn call(&mut self, app: &mut App, mode: Mode, f: &Function, args: impl IntoLuaMulti, limit: u64) -> Result<MultiValue, Failure> {
        if self.thread.reset(f.clone()).is_err() {
            self.thread = self.lua.create_thread(f.clone()).map_err(|e| describe(&e))?;
        }
        let timeout = if mode == Mode::Eval { self.eval_timeout_s } else { self.hook_timeout_s };
        self.budget.arm(limit, timeout);
        self.host.mode.set(mode);
        self.host.app.set(app as *mut App);
        let _ = self.lua.set_memory_limit(self.memory_limit);
        let r = self.thread.resume::<MultiValue>(args);
        let _ = self.lua.set_memory_limit(0);
        self.host.app.set(std::ptr::null_mut());
        self.host.mode.set(Mode::Idle);
        let killed = self.budget.killed.get();
        let timed_out = self.budget.timed_out.get();
        self.budget.disarm();
        if killed {
            let tb: String = self.traceback.call(self.thread.clone()).unwrap_or_default();
            let traceback = trim_traceback(&tb);
            let at = traceback.first().map(|l| format!(" at {l}")).unwrap_or_default();
            let mut f = if timed_out {
                Failure::new(ErrorKind::Timeout, format!("killed: ran longer than the {timeout} s watchdog{at}"))
            } else {
                Failure::new(ErrorKind::Budget, format!("killed: budget of {limit} interrupts exceeded{at}"))
            };
            f.traceback = traceback;
            return Err(f);
        }
        match r {
            Ok(v) if self.thread.status() == ThreadStatus::Resumable => {
                drop(v);
                Err(Failure::new(ErrorKind::Runtime, "coroutine.yield() outside a coroutine: hooks must not yield"))
            }
            Ok(v) => Ok(v),
            Err(e) => {
                let f = describe(&e);
                if f.kind == ErrorKind::Memory {
                    // Luau has no emergency GC: free the failed hook's garbage now so the next
                    // (innocent) script does not inherit a full heap.
                    let _ = self.lua.gc_collect();
                }
                Err(f)
            }
        }
    }

    /// Call a hook through its trampoline: `args` = `(hook, entity|package, src, vars, extra...)`.
    /// Returns the (possibly replaced) `self.vars`.
    pub fn call_hook(&mut self, app: &mut App, kind: HookKind, args: MultiValue, limit: u64) -> Result<Value, Failure> {
        let f = match kind {
            HookKind::Entity => self.entity_tramp.clone(),
            HookKind::Mod => self.mod_tramp.clone(),
        };
        self.call(app, Mode::Run, &f, args, limit).map(|r| r.into_iter().next().unwrap_or(Value::Nil))
    }

    /// Compile `code` as chunk `name` (error locations read `<name>:<line>`) in `env`.
    fn load_function(&self, name: &str, code: &[u8], env: &Table) -> mlua::Result<Function> {
        self.lua.load(code).set_name(format!("={name}")).set_mode(ChunkMode::Text).set_environment(env.clone()).into_function()
    }

    /// Compile + run a chunk's top-level code in `env`, then freeze what it defined.
    #[allow(clippy::too_many_arguments)] // private; a struct would only rename the arguments
    fn load_chunk(
        &mut self,
        app: &mut App,
        src: &str,
        package: &str,
        generation: u64,
        code: &[u8],
        env: Table,
        budget: u64,
    ) -> Result<Chunk, Failure> {
        let f = self.load_function(src, code, &env).map_err(|e| describe(&e))?;
        {
            let mut ctx = self.host.ctx.borrow_mut();
            *ctx = CallCtx { src: Some(src.into()), entity: None, package: None };
        }
        let ret = self.call(app, Mode::Load, &f, (), budget)?;
        let module = match ret.into_iter().next() {
            Some(Value::Table(t)) => Some(t),
            _ => None,
        };
        let guards = freeze_reachable(&self.lua, &env, module.as_ref()).map_err(|e| match e {
            FreezeError::Lua(e) => describe(&e),
            FreezeError::Script(m) => Failure::new(ErrorKind::Runtime, format!("{src}: {m}")),
        })?;
        let mut handlers = BTreeMap::new();
        for t in [Some(&env), module.as_ref()].into_iter().flatten() {
            for (k, v) in t.pairs::<Value, Value>().flatten() {
                if let (Value::String(k), Value::Function(f)) = (k, v)
                    && let Ok(k) = k.to_str()
                    && k.starts_with("on_")
                {
                    handlers.insert(k.to_string(), f);
                }
            }
        }
        let get = |n: &str| handlers.get(n).cloned();
        Ok(Chunk {
            src: src.into(),
            src_lua: self.lua.create_string(src).map_err(|e| describe(&e))?,
            package: package.to_string(),
            generation,
            on_spawn: get("on_spawn"),
            on_tick: get("on_tick"),
            on_signal: get("on_signal"),
            on_load: get("on_load"),
            env,
            module,
            handlers,
            guards,
            ran: Cell::new(false),
        })
    }

    /// Did code of `chunk` change a top-level local since load (`n += 1` on a chunk-level
    /// `local n`, or `T = {}` replacing a captured table)? That state is not in any snapshot, so a
    /// restore (or a save loaded into a fresh engine) would continue differently. Returns the
    /// failure to report, naming the function and the upvalue.
    pub fn check_upvalues(&self, chunk: &Chunk) -> Option<Failure> {
        for (f, base) in &chunk.guards {
            let changed = upvalue_changed(&self.lua, f, base).unwrap_or(None);
            if let Some(n) = changed {
                let info = f.info();
                let name = info.name.unwrap_or_else(|| "a function".into());
                let line = info.line_defined.map(|l| format!(" (line {l})")).unwrap_or_default();
                return Some(Failure::new(
                    ErrorKind::Runtime,
                    format!(
                        "{}: {name}{line} changed a top-level local (upvalue #{n}): state kept in top-level locals is not saved in snapshots, so a restore would continue differently; keep it in self.vars",
                        chunk.src
                    ),
                ));
            }
        }
        None
    }

    /// Compile an entity script (its env proxies to its package env).
    pub fn compile_entity_script(
        &mut self,
        app: &mut App,
        src: &str,
        package: &str,
        generation: u64,
        code: &[u8],
        budget: u64,
    ) -> Result<Rc<Chunk>, Failure> {
        let parent = self.pkg_env(package).map_err(|e| describe(&e))?;
        let env = self.new_env(&parent).map_err(|e| describe(&e))?;
        self.load_chunk(app, src, package, generation, code, env, budget).map(Rc::new)
    }

    /// Compile a mod main script into a fresh package env. Entity scripts of the package are
    /// recompiled on next use so they see the new env.
    pub fn compile_mod(
        &mut self,
        app: &mut App,
        package: &str,
        src: &str,
        generation: u64,
        code: &[u8],
        budget: u64,
    ) -> Result<Rc<Chunk>, Failure> {
        let env = self.new_env(&self.globals.clone()).map_err(|e| describe(&e))?;
        let chunk = self.load_chunk(app, src, package, generation, code, env.clone(), budget)?;
        self.pkg_envs.insert(package.to_string(), env);
        self.chunks.retain(|_, slot| !matches!(slot, Slot::Ready(c) if c.package == package));
        let api = match chunk.env.raw_get::<Value>("api") {
            Ok(Value::Table(t)) => Some(t),
            _ => chunk.module.as_ref().and_then(|m| match m.raw_get::<Value>("api") {
                Ok(Value::Table(t)) => Some(t),
                _ => None,
            }),
        };
        match api {
            Some(t) => self.host.apis.borrow_mut().insert(package.to_string(), t),
            None => self.host.apis.borrow_mut().remove(package),
        };
        Ok(Rc::new(chunk))
    }

    /// Forget a package env (mod unloaded): entity scripts of the package recompile on next use.
    pub fn reset_package(&mut self, package: &str) {
        self.pkg_envs.remove(package);
        self.host.apis.borrow_mut().remove(package);
        self.chunks.retain(|_, slot| !matches!(slot, Slot::Ready(c) if c.package == package));
    }

    /// Compile throwaway code for script.eval: as an expression first, then as statements.
    pub fn compile_eval(&self, code: &str, env: &Table) -> Result<Function, Failure> {
        match self.load_function("eval", format!("return {code}").as_bytes(), env) {
            Ok(f) => Ok(f),
            Err(_) => self.load_function("eval", code.as_bytes(), env).map_err(|e| describe(&e)),
        }
    }
}

pub(crate) enum FreezeError {
    Lua(mlua::Error),
    /// Something a script may not keep (a coroutine).
    Script(String),
}
impl From<mlua::Error> for FreezeError {
    fn from(e: mlua::Error) -> Self {
        FreezeError::Lua(e)
    }
}

/// The upvalues of `f` (Lua or C function), in order (Luau's `lua_getupvalue`).
fn upvalues(lua: &Lua, f: &Function) -> mlua::Result<Vec<Value>> {
    // SAFETY: the closure only pushes values with lua_getupvalue (which never raises) after
    // reserving stack space; it keeps no state beyond the call.
    let mv: MultiValue = unsafe {
        lua.exec_raw(f.clone(), |state| {
            if mlua::ffi::lua_checkstack(state, 256) == 0 {
                return;
            }
            let mut n = 1;
            while n <= 255 && !mlua::ffi::lua_getupvalue(state, 1, n).is_null() {
                n += 1;
            }
        })?
    };
    Ok(mv.into_iter().skip(1).collect())
}

/// Compare `f`'s upvalues with `base` (raw equality; NaN equals NaN). `Some(n)`: upvalue `n`
/// (1-based) changed.
fn upvalue_changed(lua: &Lua, f: &Function, base: &Table) -> mlua::Result<Option<u32>> {
    // SAFETY: only stack reads/pushes/pops of values the call owns; nothing here raises.
    let mv: MultiValue = unsafe {
        lua.exec_raw((f.clone(), base.clone()), |state| {
            use mlua::ffi;
            if ffi::lua_checkstack(state, 4) == 0 {
                return;
            }
            let mut n = 1;
            loop {
                if ffi::lua_getupvalue(state, 1, n).is_null() {
                    break;
                }
                ffi::lua_rawgeti(state, 2, n as _);
                let same = ffi::lua_rawequal(state, -1, -2) != 0
                    || (ffi::lua_type(state, -1) == ffi::LUA_TNUMBER
                        && ffi::lua_type(state, -2) == ffi::LUA_TNUMBER
                        && ffi::lua_tonumber(state, -1).is_nan()
                        && ffi::lua_tonumber(state, -2).is_nan());
                ffi::lua_settop(state, -3);
                if !same {
                    ffi::lua_pushinteger(state, n as _);
                    break;
                }
                n += 1;
            }
        })?
    };
    Ok(match mv.into_iter().nth(2) {
        Some(Value::Integer(n)) => Some(n as u32),
        Some(Value::Number(n)) => Some(n as u32),
        _ => None,
    })
}

/// After a chunk's top-level code ran: freeze every table reachable from its env and module —
/// through fields, keys, metatables and the upvalues of reachable functions — and record each
/// reachable Lua function's upvalues so [`ScriptVm::check_upvalues`] can tell when a hook
/// changes a top-level local. Coroutines cannot be kept (their state is not saved). Iterative:
/// deep or cyclic tables cannot overflow the stack. Tables that are already read-only (libraries,
/// other chunks' frozen state) are not entered.
fn freeze_reachable(lua: &Lua, env: &Table, module: Option<&Table>) -> Result<Vec<(Function, Table)>, FreezeError> {
    let mut seen: BTreeSet<usize> = BTreeSet::new();
    let mut work: Vec<Value> = Vec::new();
    let mut guards = Vec::new();
    // The env itself: its fields (not the parent env it proxies to).
    if let Some(mt) = env.metatable() {
        mt.set_readonly(true);
    }
    for pair in env.pairs::<Value, Value>() {
        let (k, v) = pair?;
        work.push(k);
        work.push(v);
    }
    env.set_readonly(true);
    if let Some(m) = module {
        work.push(Value::Table(m.clone()));
    }
    while let Some(v) = work.pop() {
        match v {
            Value::Table(t) => {
                if t.is_readonly() || !seen.insert(t.to_pointer() as usize) {
                    continue;
                }
                for pair in t.pairs::<Value, Value>() {
                    let (k, v) = pair?;
                    work.push(k);
                    work.push(v);
                }
                if let Some(mt) = t.metatable() {
                    work.push(Value::Table(mt));
                }
                t.set_readonly(true);
            }
            Value::Function(f) => {
                if !seen.insert(f.to_pointer() as usize) {
                    continue;
                }
                let ups = upvalues(lua, &f)?;
                if ups.is_empty() {
                    continue;
                }
                if f.info().what != "C" {
                    let base = lua.create_table_with_capacity(ups.len(), 0)?;
                    for (i, u) in ups.iter().enumerate() {
                        base.raw_set(i + 1, u.clone())?;
                    }
                    guards.push((f, base));
                }
                work.extend(ups);
            }
            Value::Thread(_) => {
                return Err(FreezeError::Script(
                    "top-level code keeps a coroutine (in a global, a table or an upvalue, e.g. coroutine.wrap): its state is not saved in snapshots; create coroutines inside a hook and finish them there".into(),
                ));
            }
            _ => {}
        }
    }
    Ok(guards)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vm() -> ScriptVm {
        ScriptVm::new(VmConfig {
            memory_limit: 16 << 20,
            eval_budget: 1_000_000,
            hook_timeout_s: 2.0,
            eval_timeout_s: 10.0,
            max_signals_per_tick: 100,
        })
        .unwrap()
    }

    #[test]
    fn signal_handlers_are_found_at_load_and_unknown_names_cost_nothing() {
        // script-16: lookups of unknown signal names used to be cached forever, one entry per
        // distinct name (e.g. 'evt_' .. gv.tick()).
        let mut vm = vm();
        let mut app = App::new();
        let code = b"function on_ping(self) end\nfunction on_signal(self) end\nreturn {on_pong = function() end, helper = function() end}";
        let c = vm.compile_entity_script(&mut app, "t:/x.lua", "t", 1, code, 100_000).unwrap();
        assert!(c.named("ping").is_some() && c.named("pong").is_some());
        for i in 0..10_000 {
            assert!(c.named(&format!("evt_{i}")).is_none());
        }
        assert_eq!(c.handlers.len(), 3, "only on_* functions, nothing added by lookups");
        assert_eq!(c.hook_names(), ["on_signal", "on_ping", "on_pong"]);
    }

    #[test]
    fn upvalue_guards_cover_helpers_reachable_through_upvalues() {
        let mut vm = vm();
        let mut app = App::new();
        // bump is reachable only through a table captured by on_tick (and is not inlined).
        let code = b"local n = 0\nlocal H = {}\nfunction H.bump() n += 1 end\nfunction on_tick(self) H.bump() end";
        let c = vm.compile_entity_script(&mut app, "t:/y.lua", "t", 1, code, 100_000).unwrap();
        assert!(vm.check_upvalues(&c).is_none());
        let on_tick = c.on_tick.clone().unwrap();
        vm.call(&mut app, Mode::Run, &on_tick, Value::Nil, 100_000).unwrap();
        let f = vm.check_upvalues(&c).expect("bump changed n");
        assert!(f.message.contains("(line 3)") && f.message.contains("top-level local"), "{}", f.message);
    }
}
