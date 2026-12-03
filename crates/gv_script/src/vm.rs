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
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

// ------------------------------------------------------------------------------------------ budget

/// Interrupt budget shared between the VM's interrupt callback and the host.
#[derive(Default)]
pub(crate) struct Budget {
    used: Cell<u64>,
    limit: Cell<u64>,
    killed: Cell<bool>,
}
impl Budget {
    fn arm(&self, limit: u64) {
        self.used.set(0);
        self.limit.set(limit);
        self.killed.set(false);
    }
    fn disarm(&self) {
        self.limit.set(u64::MAX);
        self.killed.set(false);
    }
}

// ------------------------------------------------------------------------------------------ host

/// What kind of Lua code is running (gates world-changing gv.* calls).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    /// Not inside any Lua entry point.
    Idle,
    /// Top-level chunk code: read-only (it runs again after restore/reload, so it must not
    /// change the world).
    Load,
    /// A hook or script.eval: full access.
    Run,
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
}

struct BusyGuard<'a>(&'a Cell<bool>);
impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

impl Host {
    fn new() -> Self {
        Host {
            app: Cell::new(std::ptr::null_mut()),
            busy: Cell::new(false),
            mode: Cell::new(Mode::Idle),
            ctx: RefCell::new(CallCtx::default()),
            output: RefCell::new(None),
        }
    }

    /// Run `f` with the engine. Errors (never UB) when called outside an engine-driven Lua call
    /// or re-entrantly.
    pub fn with_app<R>(&self, what: &str, f: impl FnOnce(&mut App) -> R) -> mlua::Result<R> {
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
                "{what}: scripts must not change the world from top-level code (it runs again after snapshot restore or hot reload); do it in on_spawn/on_load/on_tick"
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

impl Failure {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        let message = message.into();
        let hint = hint_for(kind, &message);
        Failure { kind, message, traceback: Vec::new(), hint }
    }
}

fn hint_for(kind: ErrorKind, message: &str) -> String {
    match kind {
        ErrorKind::Syntax => "fix the syntax error at the reported line; the script recompiles when its asset changes (or call script.reload)".into(),
        ErrorKind::Runtime if message.contains("readonly table") => {
            "globals and module tables are frozen after load so snapshots stay exact: keep per-entity state in self.vars (mods: self.vars)".into()
        }
        ErrorKind::Runtime => "fix the script, then call script.reload {src} to recompile and re-enable scripts disabled by errors".into(),
        ErrorKind::Budget => "the hook ran past script.Settings.hook_budget interrupts: look for an endless loop at the traceback location; raise the budget with world.set_resource {name:'script.Settings'} only if the work is legitimate".into(),
        ErrorKind::Memory => "the Lua VM hit its memory limit (ScriptPlugin.memory_limit): a script allocates without bound (tables/strings growing every call)".into(),
        ErrorKind::Load => "check the asset path ('<package>:/<path>', e.g. 'core:/scripts/spinner.lua') and that the file exists in the package".into(),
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
    /// Table returned by the chunk, if any (hooks may live there too).
    module: Option<Table>,
    pub on_spawn: Option<Function>,
    pub on_tick: Option<Function>,
    pub on_signal: Option<Function>,
    pub on_load: Option<Function>,
    /// `on_<signal>` lookups (envs are frozen, so results never change).
    named: RefCell<BTreeMap<String, Option<Function>>>,
}

impl Chunk {
    fn lookup(module: &Option<Table>, env: &Table, name: &str) -> Option<Function> {
        if let Some(m) = module
            && let Ok(Value::Function(f)) = m.raw_get::<Value>(name)
        {
            return Some(f);
        }
        match env.raw_get::<Value>(name) {
            Ok(Value::Function(f)) => Some(f),
            _ => None,
        }
    }
    /// Handler `on_<name>` for a signal, cached.
    pub fn named(&self, signal: &str) -> Option<Function> {
        if let Some(f) = self.named.borrow().get(signal) {
            return f.clone();
        }
        let f = Self::lookup(&self.module, &self.env, &format!("on_{signal}"));
        self.named.borrow_mut().insert(signal.to_string(), f.clone());
        f
    }
    /// Names of the standard hooks this chunk defines (for script.list).
    pub fn hook_names(&self) -> Vec<String> {
        let mut v = Vec::new();
        let mut add = |n: &str, f: &Option<Function>| {
            if f.is_some() {
                v.push(n.to_string());
            }
        };
        add("on_spawn", &self.on_spawn);
        add("on_tick", &self.on_tick);
        add("on_signal", &self.on_signal);
        add("on_load", &self.on_load);
        let mut others = std::collections::BTreeSet::new();
        let mut scan = |t: &Table| {
            for (k, v) in t.pairs::<Value, Value>().flatten() {
                if let (Value::String(k), Value::Function(_)) = (&k, &v)
                    && let Ok(k) = k.to_str()
                    && k.starts_with("on_")
                    && !matches!(&*k, "on_spawn" | "on_tick" | "on_signal" | "on_load")
                {
                    others.insert(k.to_string());
                }
            }
        };
        if let Some(m) = &self.module {
            scan(m);
        }
        scan(&self.env);
        v.extend(others);
        v
    }
}

/// Compile state of one source.
pub(crate) enum Slot {
    Ready(Rc<Chunk>),
    /// Compile/load failed for this asset generation; retried when the generation changes.
    Failed {
        generation: u64,
    },
}
impl Slot {
    pub fn generation(&self) -> u64 {
        match self {
            Slot::Ready(c) => c.generation,
            Slot::Failed { generation } => *generation,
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
            if used <= b.limit.get() {
                return Ok(VmState::Continue);
            }
            b.killed.set(true);
            // SAFETY: plain query of the running thread's state pointer.
            let yieldable = unsafe { mlua::ffi::lua_isyieldable(lua.current_thread().state()) } != 0;
            if yieldable { Ok(VmState::Yield) } else { Err(mlua::Error::runtime("script budget exceeded")) }
        });

        let host = Rc::new(Host::new());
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

    /// Run `f(args)` under the budget inside the reusable coroutine, with gv.* bound to `app`.
    pub fn call(&mut self, app: &mut App, mode: Mode, f: &Function, args: impl IntoLuaMulti, limit: u64) -> Result<MultiValue, Failure> {
        if self.thread.reset(f.clone()).is_err() {
            self.thread = self.lua.create_thread(f.clone()).map_err(|e| describe(&e))?;
        }
        self.budget.arm(limit);
        self.host.mode.set(mode);
        self.host.app.set(app as *mut App);
        let _ = self.lua.set_memory_limit(self.memory_limit);
        let r = self.thread.resume::<MultiValue>(args);
        let _ = self.lua.set_memory_limit(0);
        self.host.app.set(std::ptr::null_mut());
        self.host.mode.set(Mode::Idle);
        let killed = self.budget.killed.get();
        self.budget.disarm();
        if killed {
            let tb: String = self.traceback.call(self.thread.clone()).unwrap_or_default();
            let traceback = trim_traceback(&tb);
            let at = traceback.first().map(|l| format!(" at {l}")).unwrap_or_default();
            let mut f = Failure::new(ErrorKind::Budget, format!("killed: budget of {limit} interrupts exceeded{at}"));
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
        freeze(&env, true).map_err(|e| describe(&e))?;
        if let Some(m) = &module {
            freeze(m, false).map_err(|e| describe(&e))?;
        }
        let get = |n: &str| Chunk::lookup(&module, &env, n);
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
            named: RefCell::new(BTreeMap::new()),
        })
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
        Ok(Rc::new(chunk))
    }

    /// Forget a package env (mod unloaded): entity scripts of the package recompile on next use.
    pub fn reset_package(&mut self, package: &str) {
        self.pkg_envs.remove(package);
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

/// Make `t` (and tables reachable through its fields) read-only. For environments only the env
/// and its metatable are frozen, not the parent it proxies to.
fn freeze(t: &Table, is_env: bool) -> mlua::Result<()> {
    fn walk(t: &Table, depth: u32) -> mlua::Result<()> {
        if t.is_readonly() || depth > 64 {
            return Ok(());
        }
        t.set_readonly(true);
        if let Some(mt) = t.metatable() {
            mt.set_readonly(true);
        }
        for pair in t.pairs::<Value, Value>() {
            let (k, v) = pair?;
            if let Value::Table(k) = k {
                walk(&k, depth + 1)?;
            }
            if let Value::Table(v) = v {
                walk(&v, depth + 1)?;
            }
        }
        Ok(())
    }
    if is_env {
        if let Some(mt) = t.metatable() {
            mt.set_readonly(true);
        }
        for pair in t.pairs::<Value, Value>() {
            if let (_, Value::Table(v)) = pair? {
                walk(&v, 1)?;
            }
        }
        t.set_readonly(true);
        Ok(())
    } else {
        walk(t, 0)
    }
}
