//! The agent VM: its own Luau state (never the simulation's), the `gv` table and API proxies
//! programs see, and the operations that may wait for the engine (ticks through loading,
//! deferred replies such as screenshots, time slices).
//!
//! ## How a program waits
//! A program runs in one coroutine. An operation that must wait (a step that reached a tick
//! which started loading, a screenshot, a step that used up this frame's time slice) records
//! what it waits for in [`AgentHost`] and returns `"wait"`; the Lua wrapper then yields, and the
//! engine resumes the coroutine on a later frame, where the wrapper calls `continue()` until the
//! operation finishes. Only the program's own coroutine waits: inside a coroutine the program
//! made itself an operation never waits (a step there runs to its end, or reports the load).
//!
//! Pure Lua work is cut into slices too: the interrupt yields the program's coroutine when this
//! frame's slice is used up. Slices change only *when* the program runs, never what it sees:
//! while a program runs, nothing else changes the simulation (`SimControl::hold`).
use super::{MAX_SHOT_SIDE, MAX_SHOTS, Wait};
use crate::{
    bindings::{self, api_err_line, json_to_lua, to_json},
    math,
    vm::{self, Host, Mode},
};
use gv_core::{ApiError, App, Reply, ReplyToken, Rng, codes, json};
use mlua::{
    ErrorContext, Function, Lua, LuaOptions, LuaSerdeExt, StdLib, Table, Value, VmState,
    chunk::{ChunkMode, Compiler},
};
use serde_json::Value as Json;
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::c_void,
    rc::Rc,
};

/// Why the program was stopped from outside its own code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kill {
    Budget,
    Timeout,
}

/// A screenshot a program took (sent back with its reply).
#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct Shot {
    pub index: usize,
    pub tick: u64,
    pub width: u64,
    pub height: u64,
    /// Base64 PNG.
    pub data: String,
}

/// An operation in progress across frames.
pub(crate) enum Pending {
    /// `sim.step` / `gv.step`.
    Step {
        left: u64,
        ran: u64,
        hash: bool,
        /// gv.step: a panic is an error (sim.step reports it in the result).
        strict: bool,
        started: f64,
        waited: Vec<Json>,
        wait_since: Option<(u64, f64)>,
        last: Option<Json>,
    },
    /// `sim.step_until`.
    StepUntil { until: gv_core::Condition, left: u64, ran: u64, waited: Vec<Json>, wait_since: Option<(u64, f64)> },
    /// A deferred method (render.screenshot, engine.wait_ready): its reply is claimed.
    Deferred { tok: ReplyToken, method: String },
    /// A call left content to load between frames (a scene whose files are still coming): the
    /// program continues once it is in, so it never lands between two of the program's lines.
    Content { reply: Json, method: String, since: f64, failed_before: u64 },
}

/// State shared by the Rust side and the Lua callbacks of one agent VM.
pub(crate) struct AgentHost {
    /// The app binding and `print` capture, shared with the reused `gv.*` fast paths.
    pub script: Rc<Host>,
    pub used: Cell<u64>,
    pub limit: Cell<u64>,
    pub kill: Cell<Option<Kill>>,
    pub slice_deadline: Cell<f64>,
    /// The program waits inside an engine call (an operation answered "wait"): the Lua that
    /// runs meanwhile (the prelude's wait loop) is not the program's work and costs no budget,
    /// so where frames fall never changes where the budget stops it.
    pub op_waiting: Cell<bool>,
    /// The interrupt just yielded for the slice (it fires again on resume: skipped once).
    pub refire: Cell<bool>,
    pub run_deadline: Cell<f64>,
    /// Wall-clock start of the running program (`os.clock()` counts from here).
    pub run_started: Cell<f64>,
    /// The interrupt yielded because the slice was used up.
    pub slice_yield: Cell<bool>,
    /// The program's coroutine (null: no program runs).
    pub main: Cell<*const c_void>,
    /// What the operation that is about to yield waits for.
    pub wait: Cell<Option<Wait>>,
    pub pending: RefCell<Option<Pending>>,
    pub shots: RefCell<Vec<Shot>>,
    /// Ticks the program's steps ran so far.
    pub ticks_run: Cell<u64>,
    /// `math.random` of programs: their own generator (never the simulation's `core.Rng`).
    pub rng: RefCell<Rng>,
}

impl AgentHost {
    fn new() -> Self {
        let script = Rc::new(Host::new());
        script.mode.set(Mode::Agent);
        AgentHost {
            script,
            used: Cell::new(0),
            limit: Cell::new(u64::MAX),
            kill: Cell::new(None),
            slice_deadline: Cell::new(f64::INFINITY),
            op_waiting: Cell::new(false),
            refire: Cell::new(false),
            run_deadline: Cell::new(f64::INFINITY),
            run_started: Cell::new(gv_core::perf::now()),
            slice_yield: Cell::new(false),
            main: Cell::new(std::ptr::null()),
            wait: Cell::new(None),
            pending: RefCell::new(None),
            shots: RefCell::new(Vec::new()),
            ticks_run: Cell::new(0),
            rng: RefCell::new(Rng::seeded(0)),
        }
    }

    /// Is the running Lua code the program's own coroutine, and may it yield here?
    fn can_wait(&self, lua: &Lua) -> bool {
        let t = lua.current_thread();
        // SAFETY: plain query of the running thread's state.
        t.to_pointer() == self.main.get() && unsafe { mlua::ffi::lua_isyieldable(t.state()) } != 0
    }

    /// Past the run's wall-clock limit: stop the program (sticky, like a budget kill).
    fn check_deadline(&self) -> mlua::Result<()> {
        if self.kill.get().is_none() && gv_core::perf::now() > self.run_deadline.get() {
            self.kill.set(Some(Kill::Timeout));
        }
        match self.kill.get() {
            Some(k) => Err(mlua::Error::runtime(format!("program stopped ({})", kill_name(k)))),
            None => Ok(()),
        }
    }
}

pub(crate) fn kill_name(k: Kill) -> &'static str {
    match k {
        Kill::Budget => "budget",
        Kill::Timeout => "timeout",
    }
}

/// How often (in interrupts) the clock is read.
const CLOCK_EVERY: u64 = 64;

/// The agent VM: a Luau state of its own with persistent program globals.
pub(crate) struct AgentVm {
    pub lua: Lua,
    pub host: Rc<AgentHost>,
    /// Sources of the latest programs (`run#N` → code), so errors quote the lines they point at,
    /// a helper from an earlier program included. Capped by [`MAX_SOURCES`] / [`MAX_SOURCE_BYTES`].
    pub sources: RefCell<VecDeque<(u64, Rc<str>)>>,
    /// Program globals: what programs define stays for the next program (`__index` = the
    /// read-only base globals).
    pub env: Table,
    /// `(program) -> ok, results | false, {e, tb}`: runs a program under xpcall.
    pub driver: Function,
    /// `debug.traceback`: where a stopped (yielded) program was.
    pub traceback: Function,
    /// Metatable of the engine's error tables (only those are reported as `kind: "api"`).
    pub api_mt: Table,
    pub memory_limit: usize,
}

/// Lua names that are keywords (written `["until"]` in declarations and params).
pub(crate) const KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local", "nil", "not", "or", "repeat", "return",
    "then", "true", "until", "while",
];

/// Lua side of the `gv` table and the API proxies. Runs once, before the globals are frozen.
const PRELUDE: &str = r#"
local op, continue, help_text, similar, methods = ...

local ApiError = {}
ApiError.__index = ApiError
ApiError.__tostring = function(e) return rawget(e, "text") end
ApiError.__metatable = false
table.freeze(ApiError)

local function finish(status, v)
    while status == "wait" do
        coroutine.yield()
        status, v = continue()
    end
    return status, v
end

local function check_method(method, what)
    if type(method) ~= "string" then
        error(what .. ": method must be a string like 'build.axle', got " .. type(method), 3)
    end
end

local function call(method, params)
    check_method(method, "gv.call")
    local status, v = finish(op(method, params))
    if status == "ok" then return v end
    error(setmetatable(v, ApiError), 2)
end

local function try_call(method, params)
    check_method(method, "gv.try_call")
    local status, v = finish(op(method, params))
    if status == "ok" then return v, nil end
    return nil, setmetatable(v, ApiError)
end

gv.call = call
gv.try_call = try_call

-- Run `ticks` ticks (any number; loads and screenshots wait as needed). A panic is an error.
function gv.step(ticks, hash)
    local status, v = finish(op("@step", {ticks = ticks == nil and 1 or ticks, hash = hash == true}))
    if status == "ok" then return v end
    error(setmetatable(v, ApiError), 2)
end

-- Step until pred() is true (checked before the first tick and after every tick), at most
-- max_ticks (default 600). Returns met, ticks. A table is a sim.step_until condition instead.
function gv.step_until(pred, max_ticks)
    max_ticks = max_ticks or 600
    if type(pred) == "table" then
        local r = call("sim.step_until", {["until"] = pred, max_ticks = max_ticks})
        return r.met, r.ticks_run
    end
    if type(pred) ~= "function" then
        error("gv.step_until: expected a function (or a sim.step_until condition table), got " .. type(pred), 2)
    end
    if type(max_ticks) ~= "number" or max_ticks < 0 or max_ticks % 1 ~= 0 then
        error("gv.step_until: max_ticks must be a whole number >= 0", 2)
    end
    if pred() then return true, 0 end
    local n = 0
    while n < max_ticks do
        gv.step(1)
        n += 1
        if pred() then return true, n end
    end
    return false, n
end

function gv.screenshot(params) return call("render.screenshot", params or {}) end
function gv.hash() return call("snapshot.hash", {}).hash end
function gv.wait_ready() return call("engine.wait_ready", {}) end
gv.rng = nil
gv.signal = function()
    error("gv.signal is for script hooks; a program delivers a signal with script.signal{entity = e, name = 'ping', data = {...}}", 2)
end

function help(name)
    if name ~= nil and type(name) ~= "string" then
        error("help: expected a group ('build') or method ('build.axle') name, got " .. type(name), 2)
    end
    local text, err = help_text(name)
    if err then error(err, 2) end
    return text
end

-- One table per API group: build.axle{...} is gv.call("build.axle", {...}).
local groups = {}
for _, name in ipairs(methods) do
    local g, verb = string.match(name, "^([%a_][%w_]*)%.([%a_][%w_]*)$")
    if g and (rawget(_G, g) == nil or groups[g]) then
        local t = groups[g]
        if not t then
            t = {}
            groups[g] = t
            rawset(_G, g, t)
        end
        t[verb] = function(params) return call(name, params) end
    end
end
for g, t in pairs(groups) do
    setmetatable(t, table.freeze({__index = function(_, k)
        error(similar(g .. "." .. tostring(k)), 2)
    end, __metatable = false}))
end

local function handler(e)
    return {e = e, tb = debug.traceback("", 2)}
end
local function pack(ok, ...)
    if ok then return true, table.pack(...) end
    return false, ...
end
return function(program)
    return pack(xpcall(program, handler))
end, ApiError
"#;

impl AgentVm {
    /// A fresh VM with the API proxies for every method `app` registers now.
    pub fn new(app: &App, memory_limit: usize) -> mlua::Result<Self> {
        std::hint::black_box(math::pow as extern "C" fn(f64, f64) -> f64);
        let lua = Lua::new_with(StdLib::ALL_SAFE, LuaOptions::default())?;
        lua.set_compiler(
            Compiler::new().set_optimization_level(2).set_debug_level(1).set_disabled_builtins(math::DISABLED_BUILTINS.iter().copied()),
        );
        lua.set_memory_limit(0)?;
        let host = Rc::new(AgentHost::new());

        let h = host.clone();
        lua.set_interrupt(move |lua| {
            if h.op_waiting.get() && h.kill.get().is_none() {
                return Ok(VmState::Continue); // the wait loop (deadlines are checked by the op)
            }
            // The interrupt that yielded for the slice fires again where the program resumes:
            // not the program's work (no budget), and no clock check (it would yield again at
            // once with a short slice, and the program would never get on).
            if h.refire.replace(false) && h.kill.get().is_none() {
                return Ok(VmState::Continue);
            }
            let used = h.used.get() + 1;
            h.used.set(used);
            if h.kill.get().is_none() {
                if used > h.limit.get() {
                    h.kill.set(Some(Kill::Budget));
                } else if used.is_multiple_of(CLOCK_EVERY) {
                    let now = gv_core::perf::now();
                    if now > h.run_deadline.get() {
                        h.kill.set(Some(Kill::Timeout));
                    } else if now > h.slice_deadline.get() && h.can_wait(lua) {
                        h.refire.set(true);
                        h.slice_yield.set(true);
                        return Ok(VmState::Yield);
                    } else {
                        return Ok(VmState::Continue);
                    }
                } else {
                    return Ok(VmState::Continue);
                }
            }
            // Stopped: keep unwinding (sticky) until the program's coroutine yields to the host.
            // SAFETY: plain query of the running thread's state pointer.
            let yieldable = unsafe { mlua::ffi::lua_isyieldable(lua.current_thread().state()) } != 0;
            if yieldable { Ok(VmState::Yield) } else { Err(mlua::Error::runtime("program stopped")) }
        });

        let globals = lua.globals();
        for name in [
            "loadstring",
            "load",
            "dofile",
            "loadfile",
            "getfenv",
            "setfenv",
            "require",
            "collectgarbage",
            "gcinfo",
            "os",
            "io",
            "package",
            "newproxy",
        ] {
            globals.raw_set(name, Value::Nil)?;
        }
        // `os.clock()`: wall seconds since the program started, for timing only (a program that
        // branches on it is no longer deterministic). Nothing else of `os`.
        let os = lua.create_table()?;
        let h = host.clone();
        os.raw_set("clock", lua.create_function(move |_, ()| Ok((gv_core::perf::now() - h.run_started.get()).max(0.0)))?)?;
        globals.raw_set("os", os)?;
        math::install(&lua, &globals)?;
        bindings::install(&lua, &globals, host.script.clone())?;
        install_random(&lua, &globals, &host)?;

        let mut names: Vec<&'static str> = app.api.infos().map(|i| i.name).collect();
        names.extend(["rpc.discover", "rpc.batch"]);
        names.sort_unstable();
        let op = {
            let h = host.clone();
            lua.create_function(move |lua, (method, params): (String, Option<Value>)| start_op(lua, &h, method, params))?
        };
        let cont = {
            let h = host.clone();
            lua.create_function(move |lua, ()| continue_op(lua, &h))?
        };
        let help = {
            let h = host.clone();
            lua.create_function(move |_, name: Option<String>| {
                let r = h.script.with_app("help", |app| super::luau::help(app, name.as_deref()))?;
                Ok(match r {
                    Ok(text) => (Some(text), None),
                    Err(e) => (None, Some(api_err_line(&e))),
                })
            })?
        };
        let similar = {
            let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
            lua.create_function(move |_, name: String| {
                let near = gv_core::registry::similar(&name, names.iter().map(String::as_str));
                let did = if near.is_empty() { String::new() } else { format!("; did you mean {}?", near.join(", ")) };
                let group = name.split('.').next().unwrap_or_default();
                Ok(format!("{name}: no such method{did} (help('{group}') lists the group's methods)"))
            })?
        };
        let list = lua.create_sequence_from(names.iter().copied())?;
        let (driver, api_mt): (Function, Table) =
            lua.load(PRELUDE).set_name("=agent").call((op, cont, help, similar, list)).map_err(|e| e.context("agent prelude"))?;
        let traceback: Function = globals.raw_get::<Table>("debug")?.raw_get("traceback")?;
        lua.sandbox(true)?;

        let env = lua.create_table()?;
        let mt = lua.create_table_with_capacity(0, 2)?;
        mt.raw_set("__index", globals)?;
        mt.raw_set("__metatable", false)?;
        env.set_metatable(Some(mt))?;
        Ok(AgentVm { lua, host, env, driver, api_mt, traceback, memory_limit, sources: RefCell::new(VecDeque::new()) })
    }

    /// Keep a program's source for error messages (the oldest go first past the caps).
    pub fn keep_source(&self, n: u64, code: &str) {
        let mut src = self.sources.borrow_mut();
        if code.len() > MAX_SOURCE_BYTES {
            return;
        }
        let mut total: usize = src.iter().map(|(_, s)| s.len()).sum::<usize>() + code.len();
        while src.len() >= MAX_SOURCES || total > MAX_SOURCE_BYTES {
            let Some((_, old)) = src.pop_front() else { break };
            total -= old.len();
        }
        src.push_back((n, code.into()));
    }

    /// Line `l` (from 1) of program `run#n`, trimmed and clipped, if it is still kept.
    pub fn source_line(&self, n: u64, l: u64) -> Option<String> {
        let src = self.sources.borrow();
        let code = &src.iter().find(|(m, _)| *m == n)?.1;
        source_line_of(code, l)
    }

    /// Compile a program: as an expression first (`gv.tick()`), then as statements.
    pub fn compile(&self, name: &str, code: &str) -> mlua::Result<Function> {
        let load = |src: &[u8]| {
            self.lua.load(src).set_name(format!("={name}")).set_mode(ChunkMode::Text).set_environment(self.env.clone()).into_function()
        };
        match load(format!("return {code}").as_bytes()) {
            Ok(f) => Ok(f),
            Err(_) => load(code.as_bytes()),
        }
    }

    /// Names of the globals programs defined, sorted.
    pub fn globals(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .env
            .pairs::<Value, Value>()
            .flatten()
            .filter_map(|(k, _)| k.as_string().and_then(|s| s.to_str().ok().map(|s| s.to_string())))
            .collect();
        v.sort();
        v
    }
}

/// Programs whose source is kept for error messages.
pub(crate) const MAX_SOURCES: usize = 256;
/// Bytes of program source kept for error messages.
pub(crate) const MAX_SOURCE_BYTES: usize = 4 << 20;

/// Line `l` (from 1) of `code`, trimmed and clipped to 240 bytes.
pub(crate) fn source_line_of(code: &str, l: u64) -> Option<String> {
    let line = code.lines().nth(usize::try_from(l).ok()?.checked_sub(1)?)?.trim();
    Some(if line.len() > 240 { format!("{}...", &line[..line.floor_char_boundary(237)]) } else { line.to_string() })
}

/// `math.random` / `math.randomseed` with the program's own generator.
fn install_random(lua: &Lua, g: &Table, host: &Rc<AgentHost>) -> mlua::Result<()> {
    let m: Table = g.raw_get("math")?;
    let h = host.clone();
    m.raw_set(
        "random",
        lua.create_function(move |_, (a, b): (Option<f64>, Option<f64>)| {
            let mut rng = h.rng.borrow_mut();
            Ok(match (a, b) {
                (None, _) => math::rng_f64(&mut rng),
                (Some(m), None) => {
                    let m = math::int_arg(m, "math.random")?;
                    math::rng_int(&mut rng, 1, m).map_err(|e| mlua::Error::runtime(format!("math.random: {e}")))? as f64
                }
                (Some(m), Some(n)) => {
                    let (m, n) = (math::int_arg(m, "math.random")?, math::int_arg(n, "math.random")?);
                    math::rng_int(&mut rng, m, n).map_err(|e| mlua::Error::runtime(format!("math.random: {e}")))? as f64
                }
            })
        })?,
    )?;
    let h = host.clone();
    m.raw_set(
        "randomseed",
        lua.create_function(move |_, seed: f64| {
            *h.rng.borrow_mut() = Rng::seeded(math::int_arg(seed, "math.randomseed")? as u64);
            Ok(())
        })?,
    )?;
    Ok(())
}

// ------------------------------------------------------------------------------------------ operations

/// Outcome of an operation step.
enum Out {
    Ok(Json),
    Err(ApiError),
    Wait(Wait),
}

/// Methods a program may not call.
fn refusal(method: &str, params: &Json) -> Option<ApiError> {
    refusal_in(method, params, false)
}

fn refusal_in(method: &str, params: &Json, in_batch: bool) -> Option<ApiError> {
    // A batch is refused as a whole when one of its calls would be (nested batches too).
    if method == "rpc.batch" {
        let calls = params.get("calls").and_then(Json::as_array)?;
        return calls.iter().find_map(|c| refusal_in(c.get("method")?.as_str()?, c.get("params").unwrap_or(&Json::Null), true));
    }
    if in_batch && matches!(method, "sim.step" | "sim.step_until") {
        return Some(
            ApiError::bad_state(format!("'{method}' cannot run inside rpc.batch in a program"))
                .hint("call gv.step / gv.step_until (or sim.step on its own): steps in a program are cut into frames, so the timeout and agent.cancel reach them"),
        );
    }
    let group = method.split('.').next().unwrap_or_default();
    if group == "agent" {
        return Some(
            ApiError::bad_state(format!("'{method}' cannot be called from inside a program"))
                .hint("a program cannot start, stop or reset programs; return from this one instead"),
        );
    }
    if group == "control" || method == "engine.quit" {
        return Some(
            ApiError::bad_state(format!("'{method}' is not available to programs (it manages the control link or ends the engine)"))
                .hint("call it on its own, outside agent.run"),
        );
    }
    None
}

/// `(status, value)` for Lua: "ok" + result, "err" + error table, "wait" + what.
fn to_lua(lua: &Lua, host: &AgentHost, method: &str, out: Out) -> mlua::Result<(&'static str, Value)> {
    let method = if method == "@step" { "gv.step" } else { method };
    host.op_waiting.set(matches!(out, Out::Wait(_)));
    Ok(match out {
        Out::Ok(mut v) => {
            if method == "rpc.batch" {
                host.script.with_app("gv.call", |app| batch_for_programs(app, &mut v))?;
            }
            ("ok", json_to_lua(lua, &v, &lua.array_metatable())?)
        }
        Out::Err(e) => {
            let e = host.script.with_app("gv.call", |app| for_programs(app, method, e))?;
            ("err", error_table(lua, method, &e)?)
        }
        Out::Wait(w) => {
            host.wait.set(Some(w));
            ("wait", Value::Nil)
        }
    })
}

/// An API error as a program should read it: hints name `help()` rather than the control plane's
/// `rpc.discover`, the method's Luau declaration (`data.declaration`) replaces its JSON schema,
/// and the closest form of a value that fits none (`data.closest`) is a Luau type.
pub(crate) fn for_programs(app: &App, method: &str, mut e: ApiError) -> ApiError {
    if let Some(h) = e.hint_text().filter(|h| h.contains("rpc.discover")) {
        let h = help_hint(h);
        e = e.hint(h);
    }
    if let Some(c) = e.data.get_mut("closest").filter(|c| c.is_object()) {
        *c = Json::String(super::luau::type_of(c));
    }
    if let Some(o) = e.data.as_object_mut()
        && o.remove("params_schema").is_some()
    {
        // The method the error is about: named before the first ':' of its message (an inner
        // call of rpc.batch), else the one the program called.
        let named = e.message.split_once(':').map(|(m, _)| m).filter(|m| app.api.infos().any(|i| i.name == *m));
        if let Ok(decl) = super::luau::help(app, Some(named.unwrap_or(method))) {
            o.insert("declaration".into(), Json::String(decl));
        }
    }
    e
}

/// The errors inside an `rpc.batch` reply, as [`for_programs`] says them (nested batches too).
fn batch_for_programs(app: &App, reply: &mut Json) {
    let Some(results) = reply.get_mut("results").and_then(Json::as_array_mut) else { return };
    for r in results {
        let method = r.get("method").and_then(Json::as_str).unwrap_or_default().to_string();
        if let Some(err) = r.get_mut("error") {
            let e = ApiError {
                code: err.get("code").and_then(Json::as_i64).and_then(|c| i32::try_from(c).ok()).unwrap_or(codes::INTERNAL),
                message: err.get("message").and_then(Json::as_str).unwrap_or_default().to_string(),
                data: err.get("data").cloned().unwrap_or(Json::Null),
            };
            if let Ok(j) = serde_json::to_value(for_programs(app, &method, e)) {
                *err = j;
            }
        } else if method == "rpc.batch"
            && let Some(inner) = r.get_mut("result")
        {
            batch_for_programs(app, inner);
        }
    }
}

/// `rpc.discover {"method":"m"}` → `help("m")`, `{"group":"g"}` → `help("g")`, a bare
/// `rpc.discover` → `help()`.
pub(crate) fn help_hint(h: &str) -> String {
    let mut out = String::with_capacity(h.len());
    let mut rest = h;
    while let Some(i) = rest.find("rpc.discover") {
        out.push_str(&rest[..i]);
        rest = &rest[i + "rpc.discover".len()..];
        let arg = [" {\"method\":\"", " {\"group\":\""].iter().find_map(|p| {
            let r = rest.strip_prefix(p)?;
            let end = r.find("\"}")?;
            Some((&r[..end], &r[end + 2..]))
        });
        match arg {
            Some((name, after)) => {
                out.push_str(&format!("help(\"{name}\")"));
                rest = after;
            }
            None => out.push_str("help()"),
        }
    }
    out.push_str(rest);
    out
}

/// An API error as the table programs see (and catch with pcall / gv.try_call).
fn error_table(lua: &Lua, method: &str, e: &ApiError) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("code", e.code)?;
    t.raw_set("message", e.message.as_str())?;
    t.raw_set("method", method)?;
    if let Some(h) = e.hint_text() {
        t.raw_set("hint", h)?;
    }
    let mut data = e.data.clone();
    if let Some(o) = data.as_object_mut() {
        o.remove("hint");
    }
    if data.as_object().is_some_and(|o| !o.is_empty()) {
        t.raw_set("data", json_to_lua(lua, &data, &lua.array_metatable())?)?;
    }
    t.raw_set("text", format!("{method}: {}", api_err_line(e)))?;
    Ok(Value::Table(t))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StepArgs {
    #[serde(default = "one")]
    ticks: u64,
    #[serde(default)]
    hash: bool,
}
fn one() -> u64 {
    1
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct UntilArgs {
    #[serde(rename = "until")]
    until: Json,
    #[serde(default = "six_hundred")]
    max_ticks: u64,
}
fn six_hundred() -> u64 {
    600
}

/// Most ticks one `gv.step` may ask for (the run's time limit applies anyway).
const MAX_PROGRAM_TICKS: u64 = 100_000_000;

fn start_op(lua: &Lua, host: &Rc<AgentHost>, method: String, params: Option<Value>) -> mlua::Result<(&'static str, Value)> {
    host.check_deadline()?;
    let params = match params {
        None | Some(Value::Nil) => Json::Null,
        Some(v) => match to_json(lua, v) {
            Ok(j) => j,
            Err(e) => {
                let err = ApiError::invalid(format!("params: {e}")).hint("params are a table of JSON-like values: {key = value, ...}");
                return to_lua(lua, host, &method, Out::Err(err));
            }
        },
    };
    if host.pending.borrow().is_some() {
        // A coroutine of the program started an operation while another waits (not possible from
        // the program's own coroutine, which is suspended while it waits).
        let err = ApiError::bad_state("another engine call of this program is still waiting")
            .hint("wait for it to finish before calling the engine again");
        return to_lua(lua, host, &method, Out::Err(err));
    }
    let can_wait = host.can_wait(lua);
    let out = host.script.with_app("gv.call", |app| begin(app, host, &method, params, can_wait))?;
    let out = match out {
        Some(out) => out,
        None => drive(host, can_wait)?,
    };
    to_lua(lua, host, &method, out)
}

fn continue_op(lua: &Lua, host: &Rc<AgentHost>) -> mlua::Result<(&'static str, Value)> {
    host.check_deadline()?;
    let method = match &*host.pending.borrow() {
        Some(Pending::Step { strict: true, .. }) => "gv.step".to_string(),
        Some(Pending::Step { .. }) => "sim.step".to_string(),
        Some(Pending::StepUntil { .. }) => "sim.step_until".to_string(),
        Some(Pending::Deferred { method, .. }) | Some(Pending::Content { method, .. }) => method.clone(),
        None => return Err(mlua::Error::runtime("continue(): nothing is waiting")),
    };
    let can_wait = host.can_wait(lua);
    let out = drive(host, can_wait)?;
    to_lua(lua, host, &method, out)
}

/// Start an operation. `Some` when it finished at once; `None` when it is now pending.
fn begin(app: &mut App, host: &AgentHost, method: &str, params: Json, can_wait: bool) -> Option<Out> {
    if let Some(e) = refusal(method, &params) {
        return Some(Out::Err(e));
    }
    let now = gv_core::perf::now();
    match method {
        "@step" | "sim.step" => {
            let strict = method == "@step";
            let a = match serde_json::from_value::<StepArgs>(if params.is_null() { json!({}) } else { params.clone() }) {
                Ok(a) if strict && a.ticks <= MAX_PROGRAM_TICKS => a,
                Ok(a) if !strict && a.ticks <= 100_000 => a,
                // The method's own error (with its schema and hint).
                _ if !strict => return Some(result(app.call("sim.step", params))),
                _ => {
                    return Some(Out::Err(
                        ApiError::invalid(format!("gv.step: ticks must be a whole number 0..={MAX_PROGRAM_TICKS}, got {params}"))
                            .hint("gv.step(60) runs 60 ticks (1 s at 60 Hz)"),
                    ));
                }
            };
            *host.pending.borrow_mut() = Some(Pending::Step {
                left: a.ticks,
                ran: 0,
                hash: a.hash,
                strict,
                started: now,
                waited: Vec::new(),
                wait_since: None,
                last: None,
            });
            None
        }
        "sim.step_until" => {
            let a = match serde_json::from_value::<UntilArgs>(params.clone()) {
                Ok(a) if a.max_ticks <= 100_000 => a,
                _ => return Some(result(app.call("sim.step_until", params))),
            };
            // Refuse a condition that can never be met before any tick runs.
            match app.call("sim.step_until", json!({"until": a.until, "max_ticks": 0})) {
                Err(e) if !is_gate(&e) => return Some(Out::Err(e)),
                _ => {}
            }
            let until = match serde_json::from_value::<gv_core::Condition>(a.until) {
                Ok(c) => c,
                Err(_) => return Some(result(app.call("sim.step_until", params))),
            };
            *host.pending.borrow_mut() =
                Some(Pending::StepUntil { until, left: a.max_ticks, ran: 0, waited: Vec::new(), wait_since: None });
            None
        }
        _ => {
            let deferred = app.api.info(method).is_some_and(|i| i.deferred);
            if !deferred {
                let out = result(app.call(method, params));
                // Content that arrives between frames (a scene whose files are still loading)
                // must not land between two of the program's lines: wait for it here.
                if can_wait && content_pending(app) {
                    let Out::Ok(reply) = out else { return Some(out) };
                    let failed_before = scene_failures(app);
                    *host.pending.borrow_mut() = Some(Pending::Content { reply, method: method.to_string(), since: now, failed_before });
                    return None;
                }
                return Some(out);
            }
            if !can_wait {
                return Some(Out::Err(
                    ApiError::bad_state(format!("'{method}' replies on a later frame, and this code cannot wait for it")).hint(CANNOT_WAIT),
                ));
            }
            let mut params = params;
            if method == "render.screenshot" {
                match shot_params(host, params) {
                    Ok(p) => params = p,
                    Err(e) => return Some(Out::Err(e)),
                }
            }
            match app.dispatch(method, params, true) {
                Reply::Now(r) => Some(finish_deferred(app, host, method, result(r))),
                Reply::Deferred(tok) => {
                    app.api.claim(tok);
                    *host.pending.borrow_mut() = Some(Pending::Deferred { tok, method: method.to_string() });
                    None
                }
            }
        }
    }
}

fn result(r: Result<Json, ApiError>) -> Out {
    match r {
        Ok(v) => Out::Ok(v),
        Err(e) => Out::Err(e),
    }
}

/// Screenshot params of a program: no files, at most [`MAX_SHOT_SIDE`] a side, default 640x360.
fn shot_params(host: &AgentHost, params: Json) -> Result<Json, ApiError> {
    if host.shots.borrow().len() >= MAX_SHOTS {
        return Err(ApiError::bad_state(format!("a program may take at most {MAX_SHOTS} screenshots"))
            .hint("take fewer (each one is sent back as an image), or split the work into several programs"));
    }
    let mut p = match params {
        Json::Null => json!({}),
        Json::Object(m) => Json::Object(m),
        other => return Err(ApiError::invalid(format!("render.screenshot: params must be a table, got {other}"))),
    };
    if p.get("path").is_some_and(|v| !v.is_null()) || p.get("include_data").is_some() {
        return Err(ApiError::invalid("render.screenshot: programs cannot set `path` or `include_data`").hint(
            "the image comes back with the program's reply (screenshots); call render.screenshot outside a program to write a file",
        ));
    }
    for (k, d) in [("width", 640), ("height", 360)] {
        let v = p.get(k).and_then(Json::as_u64).unwrap_or(d);
        if !(16..=MAX_SHOT_SIDE).contains(&v) {
            return Err(ApiError::invalid(format!("render.screenshot: {k} must be within 16..={MAX_SHOT_SIDE} in a program, got {v}"))
                .with("field", json!(k)));
        }
        p[k] = json!(v);
    }
    Ok(p)
}

/// A deferred method's reply arrived: keep a screenshot's image, give the program a summary.
fn finish_deferred(app: &App, host: &AgentHost, method: &str, out: Out) -> Out {
    let Out::Ok(v) = out else { return out };
    if method != "render.screenshot" {
        return Out::Ok(v);
    }
    let Some(data) = v.get("data").and_then(Json::as_str) else {
        return Out::Err(ApiError::internal("render.screenshot replied without image data").hint("check log.tail"));
    };
    let mut shots = host.shots.borrow_mut();
    let shot = Shot {
        index: shots.len() + 1,
        tick: app.world.tick,
        width: v.get("width").and_then(Json::as_u64).unwrap_or(0),
        height: v.get("height").and_then(Json::as_u64).unwrap_or(0),
        data: data.to_string(),
    };
    let summary = json!({"screenshot": shot.index, "tick": shot.tick, "width": shot.width, "height": shot.height});
    shots.push(shot);
    Out::Ok(summary)
}

/// Where a program cannot wait (it cannot yield there).
const CANNOT_WAIT: &str = "code that runs inside a coroutine the program made, a metamethod, a table.sort comparator or a gsub callback cannot wait for frames; call it from the program's own code";

/// Scene loads waiting for their files (they apply between frames, see `content_may_apply`).
fn content_pending(app: &App) -> bool {
    app.world.runtime::<gv_assets::scene::PendingScenes>().is_some_and(|p| !p.0.is_empty())
}

/// Pending scene loads that failed so far (gv_assets `SceneErrors::total`).
fn scene_failures(app: &App) -> u64 {
    app.world.runtime::<gv_assets::scene::SceneErrors>().map_or(0, |e| e.total)
}

/// Is this error a refusal to tick because content loads?
fn is_gate(e: &ApiError) -> bool {
    e.code == codes::BAD_STATE && e.data.get("loading").is_some()
}

/// Work on the pending operation until it finishes, or must wait.
fn drive(host: &Rc<AgentHost>, can_wait: bool) -> mlua::Result<Out> {
    let out = host.script.with_app("gv.call", |app| {
        let mut slot = host.pending.borrow_mut();
        let Some(p) = slot.as_mut() else { return Ok(Out::Err(ApiError::internal("no operation is pending"))) };
        let out = advance(app, host, p, can_wait);
        if !matches!(out, Ok(Out::Wait(_))) {
            *slot = None;
        }
        out
    })??;
    Ok(out)
}

/// Until when one step call may run: the end of the slice where the program can wait for the
/// next frame, else the end of the run.
fn step_deadline(host: &AgentHost, can_wait: bool) -> f64 {
    if can_wait { host.slice_deadline.get().min(host.run_deadline.get()) } else { host.run_deadline.get() }
}

/// Slice used up (only the program's own coroutine waits).
fn slice_over(host: &AgentHost, can_wait: bool) -> bool {
    can_wait && gv_core::perf::now() > host.slice_deadline.get()
}

fn advance(app: &mut App, host: &AgentHost, p: &mut Pending, can_wait: bool) -> mlua::Result<Out> {
    match p {
        Pending::Step { left, ran, hash, strict, started, waited, wait_since, last } => {
            // Every resume does some work before it may give the frame back (no livelock when
            // the slice is shorter than one batch).
            let mut worked = false;
            loop {
                host.check_deadline()?;
                if *left == 0 {
                    break;
                }
                if worked && slice_over(host, can_wait) {
                    return Ok(Out::Wait(Wait::Frame));
                }
                worked = true;
                let n = (*left).min(100_000);
                let t0 = gv_core::perf::now();
                match gv_core::step_for(app, n, step_deadline(host, can_wait)) {
                    Err(e) if is_gate(&e) => {
                        if !can_wait {
                            return Ok(Out::Err(e.hint(format!("content is loading, and {CANNOT_WAIT}"))));
                        }
                        wait_since.get_or_insert((app.world.tick, t0));
                        return Ok(Out::Wait(Wait::Loading));
                    }
                    Err(e) => return Ok(Out::Err(e)),
                    Ok(v) => {
                        if let Some((tick, since)) = wait_since.take() {
                            waited.push(json!({"tick": tick, "waited_ms": ((t0 - since) * 1e5).round() / 100.0}));
                        }
                        let k = v.get("ticks_run").and_then(Json::as_u64).unwrap_or(0);
                        *ran += k;
                        *left -= k.min(*left);
                        host.ticks_run.set(host.ticks_run.get() + k);
                        let stopped = v.get("stopped").and_then(Json::as_str).map(str::to_string);
                        *last = Some(v);
                        match stopped.as_deref() {
                            Some("panic") => break,
                            Some("loading") if *left > 0 => {
                                if !can_wait {
                                    break; // reported in the result, like sim.step
                                }
                                wait_since.get_or_insert((app.world.tick, gv_core::perf::now()));
                                return Ok(Out::Wait(Wait::Loading));
                            }
                            _ => {}
                        }
                        if k == 0 {
                            break;
                        }
                    }
                }
            }
            let mut v = match last.take() {
                Some(v) => v,
                None => app.call("sim.status", json!({})).unwrap_or(Json::Null),
            };
            v["ticks_run"] = json!(*ran);
            v["wall_ms"] = json!(((gv_core::perf::now() - *started) * 1e5).round() / 100.0);
            if *hash {
                v["hash"] = json!(app.state_hash_hex());
            }
            if !waited.is_empty() {
                v["waited_for_loading"] = json!(std::mem::take(waited));
            }
            if *strict && v.get("stopped").and_then(Json::as_str) == Some("panic") {
                return Ok(Out::Err(
                    ApiError::bad_state(format!(
                        "gv.step: a system panicked at tick {} ({}); the simulation is paused",
                        app.world.tick,
                        app.last_panic.as_deref().unwrap_or("?")
                    ))
                    .with("ticks_run", json!(*ran))
                    .hint("log.tail shows where; snapshot.load goes back to a saved state (sim.resume continues anyway)"),
                ));
            }
            Ok(Out::Ok(v))
        }
        Pending::StepUntil { until, left, ran, waited, wait_since } => {
            let mut worked = false;
            loop {
                host.check_deadline()?;
                if worked && slice_over(host, can_wait) {
                    return Ok(Out::Wait(Wait::Frame));
                }
                worked = true;
                let t0 = gv_core::perf::now();
                // The condition was checked when the step began; its entity may go since.
                match gv_core::step_until_for(app, until, *left, step_deadline(host, can_wait), false) {
                    Err(e) if is_gate(&e) && can_wait => {
                        wait_since.get_or_insert((app.world.tick, t0));
                        return Ok(Out::Wait(Wait::Loading));
                    }
                    Err(e) => return Ok(Out::Err(e)),
                    Ok(mut v) => {
                        if let Some((tick, since)) = wait_since.take() {
                            waited.push(json!({"tick": tick, "waited_ms": ((t0 - since) * 1e5).round() / 100.0}));
                        }
                        let k = v.get("ticks_run").and_then(Json::as_u64).unwrap_or(0);
                        *ran += k;
                        *left -= k.min(*left);
                        host.ticks_run.set(host.ticks_run.get() + k);
                        let met = v.get("met").and_then(Json::as_bool).unwrap_or(false);
                        let stopped = v.get("stopped").and_then(Json::as_str).map(str::to_string);
                        if stopped.as_deref() == Some("loading") && !met && *left > 0 && can_wait {
                            wait_since.get_or_insert((app.world.tick, gv_core::perf::now()));
                            return Ok(Out::Wait(Wait::Loading));
                        }
                        if met || *left == 0 || stopped.is_some() || k == 0 {
                            v["ticks_run"] = json!(*ran);
                            if !waited.is_empty() {
                                v["waited_for_loading"] = json!(std::mem::take(waited));
                            }
                            return Ok(Out::Ok(v));
                        }
                    }
                }
            }
        }
        Pending::Deferred { tok, method } => match app.api.take_claimed(*tok) {
            Some(r) => {
                let method = method.clone();
                Ok(finish_deferred(app, host, &method, result(r)))
            }
            None => Ok(Out::Wait(match method.as_str() {
                "render.screenshot" => Wait::Screenshot,
                // They wait for content: content may apply meanwhile (a download mounts when it
                // arrives; holding content back would wait forever).
                "engine.wait_ready" | "bundle.download" => Wait::Loading,
                _ => Wait::Reply,
            })),
        },
        Pending::Content { reply, method, since, failed_before } => {
            host.check_deadline()?;
            app.prefetch();
            if content_pending(app) || app.loading_total() > 0 {
                return Ok(Out::Wait(Wait::Loading));
            }
            if scene_failures(app) > *failed_before {
                // Its files arrived but the scene could not be made (or could not be read).
                let last = app.world.runtime::<gv_assets::scene::SceneErrors>().and_then(|e| e.recent.last().cloned());
                let (path, msg, hint) =
                    last.map_or((String::new(), "a pending scene load failed".into(), None), |l| (l.path, l.error, l.hint));
                let mut e =
                    ApiError::invalid(format!("{method}: loading '{path}' failed when its files arrived: {msg}")).with("path", json!(path));
                if let Some(h) = hint {
                    e = e.hint(h);
                }
                return Ok(Out::Err(e));
            }
            let mut v = std::mem::take(reply);
            if method == "scene.load" && v.get("pending").is_some_and(|p| p == true) {
                // The scene is in now; the reply said it would come.
                if let Some(o) = v.as_object_mut() {
                    o.remove("waiting_for");
                    o.insert("pending".into(), json!(false));
                    o.insert(
                        "note".into(),
                        json!("its files arrived while the program waited: the scene is loaded (world.query lists its entities)"),
                    );
                }
            }
            if let Some(o) = v.as_object_mut() {
                o.insert("waited_for_loading_ms".into(), json!(((gv_core::perf::now() - *since) * 1e5).round() / 100.0));
            }
            Ok(Out::Ok(v))
        }
    }
}

/// Bind the VM to `app` for one resume (see [`vm::Host::bind`]).
pub(crate) fn bind(host: &AgentHost, app: Option<&mut App>) {
    host.script.bind(app.map_or(std::ptr::null_mut(), |a| a as *mut App));
}

/// The plain `vm` describe for errors outside the driver (memory, internal).
pub(crate) fn describe(e: &mlua::Error) -> vm::Failure {
    vm::describe(e)
}
