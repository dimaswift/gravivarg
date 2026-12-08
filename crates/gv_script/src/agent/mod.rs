//! Agent programs ("Code Mode"): `agent.run {code}` runs a Luau program against the whole engine
//! API in a VM of its own (never the simulation's script VM). Docs: docs/systems/agent.md.
//!
//! - **Whole API:** every method is a function (`build.axle{at = {0.1, 0.2}}`, `sim.step{ticks
//!   = 60}`), control-plane ones included; `gv.call(name, params)` reaches the same. `help()`,
//!   `help("build")`, `help("build.axle")` return Luau declarations made from the method schemas.
//! - **Time:** `gv.step(n)` runs ticks; a tick that starts loading content, a screenshot, or a
//!   used-up time slice makes the program wait for later frames, which it does not notice.
//!   While a program runs, the simulation is *held* (`SimControl::hold`): nothing ticks on its
//!   own and other callers cannot change anything, so the program sees only its own steps.
//! - **State:** globals a program defines stay for the next program (`agent.reset` forgets
//!   them); locals do not. `math.random` has its own generator (never the simulation's).
//! - **Limits:** an interrupt budget (deterministic) and a wall-clock `timeout_s` per program, a
//!   memory limit for the VM. `agent.cancel` stops a running program; a program whose caller
//!   disconnected stops too. What a program changed before it stopped stays changed.
//! - **Results:** the returned value as JSON, `print` output, screenshots (base64 PNG), the tick,
//!   ticks run; errors carry the kind, the program line, a traceback and the API error's hint.
mod luau;
mod program;

use crate::{bindings::to_json, diag::ErrorKind, vm::CallCtx};
use gv_core::{ApiError, App, Hold, JsonSchema, ReplyToken, codes, json, spec};
use mlua::{MultiValue, Thread, Value, thread::ThreadStatus};
use program::{AgentVm, Kill};
use serde::Deserialize;
use serde_json::Value as Json;

/// Default wall-clock limit of one program (seconds).
pub const DEFAULT_TIMEOUT_S: f64 = 60.0;
/// Largest accepted `timeout_s`.
pub const MAX_TIMEOUT_S: f64 = 3600.0;
/// Default interrupt budget of one program (≈ loop iterations + calls of its own Lua code).
pub const DEFAULT_BUDGET: u64 = 10_000_000_000;
/// Largest accepted `budget`.
pub const MAX_BUDGET: u64 = 1_000_000_000_000;
/// Default memory limit of the agent VM (bytes).
pub const DEFAULT_MEMORY_LIMIT: usize = 256 << 20;
/// Default time slice (seconds of program work per frame) when the engine sets none.
pub const DEFAULT_SLICE_S: f64 = 0.1;
/// Screenshots one program may take.
pub const MAX_SHOTS: usize = 16;
/// Largest screenshot side a program may ask for (pixels).
pub const MAX_SHOT_SIDE: u64 = 1280;

/// What a waiting program waits for (`agent.status.waiting`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Wait {
    /// The next frame (its time slice was used up).
    Frame,
    /// Content that a tick started to load.
    Loading,
    /// A screenshot (rendered with the next frame).
    Screenshot,
    /// Another deferred reply (engine.wait_ready).
    Reply,
}

/// Runtime resource of the agent VM and the program that runs (not serialized).
pub(crate) struct Agent {
    pub memory_limit: usize,
    /// Seconds of program work per frame ([`set_slice`]).
    pub slice_s: f64,
    /// Created at the first program (all plugins have registered their methods by then).
    pub vm: Option<AgentVm>,
    /// Programs started so far (names their chunks `run#N`).
    pub runs: u64,
    pub run: Option<Run>,
}

/// The program that runs.
pub(crate) struct Run {
    pub token: ReplyToken,
    pub n: u64,
    pub thread: Thread,
    pub started_tick: u64,
    pub started_wall: f64,
    pub deadline: f64,
    pub timeout_s: f64,
    pub budget: u64,
    pub hash: bool,
    pub tag: Option<String>,
    pub waiting: Option<Wait>,
    /// The first resume passes the program to the driver.
    pub program: Option<mlua::Function>,
}

/// Params of `agent.run`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunParams {
    /// Luau source: an expression (`world.stats{}`) or statements ending in `return ...`. Every
    /// API method is a function (`build.axle{at = {0, 0.1}}`); `help()` lists what there is.
    /// Globals it defines stay for the next program; locals do not.
    pub code: String,
    /// Wall-clock limit in seconds, ticks included (default 60, at most 3600). The program is
    /// stopped there; what it changed so far stays changed.
    pub timeout_s: Option<f64>,
    /// Interrupt budget of the program's own Lua work (loop iterations + calls; default 1e10,
    /// at most 1e12). Deterministic: the same program stops at the same point every time.
    pub budget: Option<u64>,
    /// Add the state hash after the program to the reply (`hash`).
    #[serde(default)]
    pub hash: bool,
    /// A name for this run (at most 64 characters): `agent.cancel {tag}` stops only a run with
    /// this tag, and agent.status shows it (a client that gave up on its run never stops the
    /// next one by mistake).
    pub tag: Option<String>,
}

/// Params of `agent.cancel`.
#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct CancelParams {
    /// Stop the running program only if it was started with this tag (agent.run `tag`).
    pub tag: Option<String>,
}

/// Params of `agent.api`.
#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct ApiParams {
    /// A group ("build") or method ("build.axle"); omit for the overview (groups and the `gv`
    /// helpers).
    pub name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

const HOLD: Hold = Hold {
    owner: "agent.run",
    allow: &["agent.cancel", "control.quit", "engine.quit", "control.log_push"],
    hint: "an agent program is running: wait for its reply, or stop it with agent.cancel (agent.status shows what it is doing)",
};

pub(crate) fn install(app: &mut App, memory_limit: usize) {
    app.world.insert_runtime(Agent { memory_limit, slice_s: DEFAULT_SLICE_S, vm: None, runs: 0, run: None });
    register(app);
}

/// Seconds of program work per frame: short where frames are drawn for someone watching
/// (windowed, web), longer elsewhere. Programs see no difference.
pub fn set_slice(app: &mut App, secs: f64) {
    if let Some(mut a) = app.world.runtime_mut::<Agent>()
        && secs.is_finite()
        && secs > 0.0
    {
        a.slice_s = secs;
    }
}

/// Continue the running program, if any (engines call this once per frame, between ticks).
pub fn pump(app: &mut App) {
    if app.running_stage().is_some() {
        return;
    }
    let Some(mut agent) = app.world.take_runtime::<Agent>() else { return };
    if agent.run.is_some() {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| advance(app, &mut agent)));
        if let Err(p) = r {
            app.world.insert_runtime(agent);
            std::panic::resume_unwind(p);
        }
    }
    app.world.insert_runtime(agent);
}

/// Is a program running (or waiting for a frame)?
pub fn running(app: &App) -> bool {
    app.world.runtime::<Agent>().is_some_and(|a| a.run.is_some())
}

fn advance(app: &mut App, agent: &mut Agent) {
    let Some(run) = agent.run.as_ref() else { return };
    if app.api.is_abandoned(run.token) {
        log::warn!(target: "agent", "run#{}: its caller disconnected; stopped", run.n);
        return end(app, agent, Err(Stop::Abandoned));
    }
    if gv_core::perf::now() > run.deadline {
        let tb = agent.vm.as_ref().and_then(|vm| vm.traceback.call::<String>(run.thread.clone()).ok()).unwrap_or_default();
        return end(app, agent, Err(Stop::Kill(Kill::Timeout, frames(&tb))));
    }
    resume(app, agent);
}

/// How a program ended without returning.
enum Stop {
    /// Budget or timeout, with where the program was.
    Kill(Kill, Vec<String>),
    Cancelled,
    Abandoned,
    /// Its own error: `(e, traceback)` from the driver, or a host-side failure.
    Error(Value, String),
    Failure(crate::vm::Failure),
}

fn resume(app: &mut App, agent: &mut Agent) {
    app.control.hold_admits_content = false;
    match resume_once(app, agent) {
        Some(outcome) => end(app, agent, outcome),
        // Content that arrives between frames may land only while the program waits for it.
        None => app.control.hold_admits_content = agent.run.as_ref().is_some_and(|r| r.waiting == Some(Wait::Loading)),
    }
}

/// Resume the program for one slice. `None`: it waits (for a frame, a load, a reply).
fn resume_once(app: &mut App, agent: &mut Agent) -> Option<Result<Vec<Value>, Stop>> {
    let slice = agent.slice_s;
    let (Some(vm), Some(run)) = (agent.vm.as_ref(), agent.run.as_mut()) else { return None };
    // A program starts on a loaded world (content boot, pending scenes, critical assets): it
    // waits before its first line, so nothing of that lands in the middle of it.
    if run.program.is_some() {
        app.prefetch();
        if app.loading_total() > 0 {
            run.waiting = Some(Wait::Loading);
            return None;
        }
    }
    let host = vm.host.clone();
    host.slice_deadline.set(gv_core::perf::now() + slice);
    host.slice_yield.set(false);
    run.waiting = None;
    program::bind(&host, Some(app));
    let _ = vm.lua.set_memory_limit(vm.memory_limit);
    let r = match run.program.take() {
        Some(f) => run.thread.resume::<MultiValue>(f),
        None => run.thread.resume::<MultiValue>(()),
    };
    let _ = vm.lua.set_memory_limit(0);
    program::bind(&host, None);
    let status = run.thread.status();
    if let Some(k) = host.kill.get() {
        // A program stopped at a yield can say where it was.
        let tb = if status == ThreadStatus::Resumable {
            vm.traceback.call::<String>(run.thread.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        return Some(Err(Stop::Kill(k, frames(&tb))));
    }
    Some(match r {
        Err(e) => {
            let f = program::describe(&e);
            if f.kind == ErrorKind::Memory {
                let _ = vm.lua.gc_collect();
            }
            Err(Stop::Failure(f))
        }
        Ok(vals) if status == ThreadStatus::Resumable => {
            if host.slice_yield.get() {
                run.waiting = Some(Wait::Frame);
                return None;
            }
            if let Some(w) = host.wait.take() {
                run.waiting = Some(w);
                return None;
            }
            drop(vals);
            Err(Stop::Failure(crate::vm::Failure::new(
                ErrorKind::Runtime,
                "coroutine.yield() in the program's own code: a program cannot yield (gv.step waits for the simulation)",
            )))
        }
        Ok(vals) => {
            let mut it = vals.into_iter();
            match (it.next(), it.next()) {
                (Some(Value::Boolean(true)), Some(Value::Table(t))) => {
                    let n = t.raw_get::<i64>("n").unwrap_or(0).max(0) as usize;
                    Ok((1..=n).map(|i| t.raw_get::<Value>(i).unwrap_or(Value::Nil)).collect())
                }
                (Some(Value::Boolean(false)), Some(Value::Table(t))) if t.raw_get::<Value>("tb").is_ok_and(|v| v.is_string()) => {
                    let e = t.raw_get::<Value>("e").unwrap_or(Value::Nil);
                    let tb = t.raw_get::<String>("tb").unwrap_or_default();
                    Err(Stop::Error(e, tb))
                }
                (Some(Value::Boolean(false)), e) => Err(Stop::Error(e.unwrap_or(Value::Nil), String::new())),
                _ => Err(Stop::Failure(crate::vm::Failure::new(ErrorKind::Runtime, "the program driver returned nothing"))),
            }
        }
    })
}

/// The program ended: reply, release the simulation, forget the run (globals stay).
fn end(app: &mut App, agent: &mut Agent, outcome: Result<Vec<Value>, Stop>) {
    let Some(run) = agent.run.take() else { return };
    let Some(vm) = agent.vm.as_ref() else { return };
    let host = vm.host.clone();
    let lua = &vm.lua;
    let output = host.script.output.borrow_mut().take().unwrap_or_default();
    let shots = std::mem::take(&mut *host.shots.borrow_mut());
    if let Some(program::Pending::Deferred { tok, .. }) = host.pending.borrow_mut().take() {
        app.api.drop_claim(tok);
    }
    host.main.set(std::ptr::null());
    host.wait.set(None);
    host.op_waiting.set(false);
    host.refire.set(false);
    host.kill.set(None);
    host.slice_yield.set(false);
    host.run_deadline.set(f64::INFINITY);
    host.slice_deadline.set(f64::INFINITY);
    app.control.hold = None;
    app.control.hold_admits_content = false;
    let wall_ms = ((gv_core::perf::now() - run.started_wall) * 1e5).round() / 100.0;
    let ticks_run = host.ticks_run.get();
    let mut base = json!({
        "run": run.n,
        "output": output,
        "tick": app.world.tick,
        "ticks_run": ticks_run,
        "wall_ms": wall_ms,
    });
    if !shots.is_empty() {
        base["screenshots"] = json!(shots);
    }
    let reply = match outcome {
        Ok(values) => {
            let mut vals: Vec<Json> = Vec::with_capacity(values.len());
            let mut result_error = None;
            // One size limit for the whole result, however many values it has.
            for (v, j) in values.iter().zip(crate::bindings::to_json_all(lua, &values)) {
                match j {
                    Ok(j) => vals.push(j),
                    Err(e) => {
                        result_error.get_or_insert_with(|| crate::vm::clip(&e.to_string(), MAX_ERROR_TEXT).into_owned());
                        vals.push(Json::String(format!("<{}>", v.type_name())));
                    }
                }
            }
            base["result"] = match vals.len() {
                0 => Json::Null,
                1 => vals.pop().unwrap_or(Json::Null),
                _ => Json::Array(vals),
            };
            if let Some(e) = result_error {
                base["result_error"] = json!(format!("part of the result cannot be sent as JSON: {e}"));
            }
            if run.hash {
                base["hash"] = json!(app.state_hash_hex());
            }
            log::info!(target: "agent", "run#{} finished in {wall_ms} ms ({ticks_run} ticks)", run.n);
            Ok(base)
        }
        Err(stop) => {
            let e = failure(vm, &run, stop, base);
            if e.data["kind"] == "memory" {
                let _ = lua.gc_collect();
            }
            log::info!(target: "agent", "run#{} stopped after {wall_ms} ms: {}", run.n, e.message);
            Err(e)
        }
    };
    app.api.complete(run.token, reply);
}

/// `run#N:L` locations in `text`, innermost first.
fn locations(text: &str) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("run#") {
        rest = &rest[i + 4..];
        let n: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let after = &rest[n.len()..];
        if let Some(after) = after.strip_prefix(':') {
            let l: String = after.chars().take_while(char::is_ascii_digit).collect();
            if let (Ok(n), Ok(l)) = (n.parse(), l.parse()) {
                out.push((n, l));
            }
        }
    }
    out
}

/// Script frames of a Luau traceback (no prelude or C frames), innermost first, at most 12.
fn frames(tb: &str) -> Vec<String> {
    tb.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("[C]") && !l.starts_with("agent:") && *l != "stack traceback:")
        .take(12)
        .map(|l| crate::vm::clip(l, 240).into_owned())
        .collect()
}

/// Longest error text a reply carries (a program may raise megabytes).
const MAX_ERROR_TEXT: usize = 4096;
/// Largest `api_error` a reply carries as it is (a program may enlarge a caught error table).
const MAX_API_ERROR: usize = 16 << 10;

/// A value raised with `error()`, as text, without running any of the program's code (no
/// `__tostring`: the program has ended, and nothing limits that code's time or memory here).
fn shown(v: &Value) -> String {
    match v {
        Value::Nil => "nil".into(),
        Value::Boolean(b) => b.to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => crate::vm::clip(&s.to_string_lossy(), MAX_ERROR_TEXT).into_owned(),
        // Raised by the engine's own functions (Rust): its message, no Lua runs.
        Value::Error(e) => crate::vm::clip(&root_message(e), MAX_ERROR_TEXT).into_owned(),
        other => other.type_name().to_string(),
    }
}

/// The message of a Rust-side error without mlua's wrapping (callback, context, traceback).
fn root_message(e: &mlua::Error) -> String {
    match e {
        mlua::Error::RuntimeError(m) => m.clone(),
        mlua::Error::CallbackError { cause, .. } => root_message(cause),
        mlua::Error::WithContext { cause, .. } => root_message(cause),
        other => other.to_string(),
    }
}

fn failure(vm: &AgentVm, run: &Run, stop: Stop, base: Json) -> ApiError {
    let lua = &vm.lua;
    let (kind, message, traceback, api_error): (&str, String, Vec<String>, Option<Json>) = match stop {
        Stop::Kill(Kill::Budget, tb) => ("budget", format!("stopped: the program used its budget of {} interrupts", run.budget), tb, None),
        Stop::Kill(Kill::Timeout, tb) => {
            ("timeout", format!("stopped: the program ran longer than timeout_s = {} s", run.timeout_s), tb, None)
        }
        Stop::Cancelled => ("cancelled", "stopped by agent.cancel".into(), vec![], None),
        Stop::Abandoned => ("abandoned", "stopped: its caller disconnected".into(), vec![], None),
        Stop::Failure(f) => {
            let kind = match f.kind {
                ErrorKind::Memory => "memory",
                ErrorKind::Timeout => "timeout",
                ErrorKind::Budget => "budget",
                ErrorKind::Syntax => "syntax",
                _ => "runtime",
            };
            (kind, f.message, f.traceback, None)
        }
        Stop::Error(e, tb) => {
            let tb = frames(&tb);
            match &e {
                // An engine error (its table carries the error metatable; a look-alike does not).
                Value::Table(t) if t.metatable().is_some_and(|m| m == vm.api_mt) => {
                    let text = crate::vm::clip(&t.raw_get::<String>("text").unwrap_or_default(), MAX_ERROR_TEXT).into_owned();
                    let mut api = to_json(lua, e.clone()).unwrap_or(Json::Null);
                    if let Some(o) = api.as_object_mut() {
                        o.remove("text");
                    }
                    if serde_json::to_string(&api).map_or(true, |s| s.len() > MAX_API_ERROR) {
                        let clip = |k: &str| api.get(k).and_then(Json::as_str).map(|s| crate::vm::clip(s, MAX_ERROR_TEXT).into_owned());
                        api = json!({"code": api.get("code"), "message": clip("message"), "hint": clip("hint"), "truncated": true});
                    }
                    ("api", text, tb, Some(api))
                }
                // Luau raises this when the VM's memory limit is hit (xpcall catches it).
                Value::String(s) if s.to_string_lossy() == "not enough memory" => {
                    ("memory", "the agent VM ran out of memory (its memory limit)".to_string(), tb, None)
                }
                Value::String(_) | Value::Error(_) => ("runtime", shown(&e), tb, None),
                Value::Table(t) => {
                    let msg = match t.raw_get::<Value>("message") {
                        Ok(m @ Value::String(_)) => shown(&m),
                        _ => "an error table".into(),
                    };
                    ("runtime", format!("error({msg})"), tb, None)
                }
                other => ("runtime", format!("error({})", shown(other)), tb, None),
            }
        }
    };
    let all: Vec<(u64, u64)> = locations(&message).into_iter().chain(traceback.iter().flat_map(|l| locations(l))).collect();
    let here = all.iter().copied().find(|(n, _)| *n == run.n);
    let at = all.first().copied();
    // The source lines the error points at (helpers from earlier programs too).
    let mut source_lines = serde_json::Map::new();
    for (n, l) in all {
        let key = format!("run#{n}:{l}");
        if source_lines.len() < 16
            && !source_lines.contains_key(&key)
            && let Some(text) = vm.source_line(n, l)
        {
            source_lines.insert(key, json!(text));
        }
    }
    let api_hint = api_error.as_ref().and_then(|a| a.get("hint")).and_then(Json::as_str).map(str::to_string);
    let hint = match kind {
        "syntax" => "fix the code at the reported line and run it again (nothing ran)".to_string(),
        "api" => format!(
            "{}; the program stopped there (catch it with pcall or gv.try_call to handle it); what ran before stays done",
            api_hint.as_deref().unwrap_or("the engine refused the call")
        ),
        "budget" => "the program's own Lua work used its interrupt budget (an endless loop?); pass a larger `budget` if the work is legitimate; what ran before stays done".into(),
        "timeout" => format!(
            "pass a larger timeout_s (at most {MAX_TIMEOUT_S}) or split the work into several programs; what ran before stays done (globals too)"
        ),
        "memory" => "the agent VM hit its memory limit: the program keeps too much (huge tables or strings); agent.reset frees the globals".into(),
        "cancelled" | "abandoned" => "what ran before stays done; agent.status / sim.status show where things are".into(),
        _ => "fix the code and run it again; what ran before the error stays done (snapshot.save at the start lets a program go back with snapshot.load)".into(),
    };
    let message = crate::vm::clip(&message, MAX_ERROR_TEXT).into_owned();
    let mut e = ApiError::new(codes::SCRIPT_ERROR, format!("agent.run: {message}"))
        .with("kind", json!(kind))
        .with("message", json!(message))
        .with("traceback", json!(traceback));
    if let Some((n, l)) = at {
        e = e.with("at", json!(format!("run#{n}:{l}")));
    }
    if let Some((_, l)) = here {
        e = e.with("line", json!(l));
    }
    if let Some(a) = api_error {
        e = e.with("api_error", a);
    }
    if !source_lines.is_empty() {
        e = e.with("source_lines", Json::Object(source_lines));
    }
    if let Json::Object(m) = base {
        for (k, v) in m {
            e = e.with(&k, v);
        }
    }
    e.hint(hint)
}

// ------------------------------------------------------------------------------------------ API

fn busy() -> ApiError {
    ApiError::bad_state("agent.* methods cannot be called from inside a program").hint("return from the program first")
}

fn start(app: &mut App, p: RunParams, tok: ReplyToken) -> Result<(), ApiError> {
    let timeout_s = p.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S);
    if !(timeout_s > 0.0 && timeout_s <= MAX_TIMEOUT_S) {
        return Err(ApiError::invalid(format!("timeout_s must be within (0, {MAX_TIMEOUT_S}], got {timeout_s}"))
            .with("field", json!("timeout_s"))
            .hint("omit it for the 60 s default"));
    }
    if p.tag.as_ref().is_some_and(|t| t.chars().count() > 64) {
        return Err(ApiError::invalid("tag must be at most 64 characters").with("field", json!("tag")));
    }
    let budget = p.budget.unwrap_or(DEFAULT_BUDGET);
    if !(1..=MAX_BUDGET).contains(&budget) {
        return Err(ApiError::invalid(format!("budget must be within 1..={MAX_BUDGET}, got {budget}")).with("field", json!("budget")));
    }
    if app.running_stage().is_some() {
        return Err(ApiError::bad_state("agent.run cannot start inside a system").hint("call it from the control plane between ticks"));
    }
    let Some(mut agent) = app.world.take_runtime::<Agent>() else { return Err(busy()) };
    let r = begin_run(app, &mut agent, p, tok, timeout_s, budget);
    app.world.insert_runtime(agent);
    r
}

fn begin_run(app: &mut App, agent: &mut Agent, p: RunParams, tok: ReplyToken, timeout_s: f64, budget: u64) -> Result<(), ApiError> {
    if let Some(run) = &agent.run {
        return Err(ApiError::bad_state(format!("program run#{} is still running", run.n)).hint(HOLD.hint));
    }
    if agent.vm.is_none() {
        let vm = AgentVm::new(app, agent.memory_limit).map_err(|e| ApiError::internal(format!("cannot create the agent VM: {e}")))?;
        agent.vm = Some(vm);
    }
    let Some(vm) = agent.vm.as_ref() else { return Err(ApiError::internal("no agent VM")) };
    agent.runs += 1;
    let n = agent.runs;
    let f = vm.compile(&format!("run#{n}"), &p.code).map_err(|e| {
        let f = crate::vm::describe(&e);
        let at = locations(&f.message).into_iter().next();
        let mut err = ApiError::new(codes::SCRIPT_ERROR, format!("agent.run: {}", f.message))
            .with("kind", json!("syntax"))
            .with("message", json!(f.message))
            .with("run", json!(n));
        if let Some((n, l)) = at {
            err = err.with("at", json!(format!("run#{n}:{l}"))).with("line", json!(l));
            if let Some(text) = program::source_line_of(&p.code, l) {
                err = err.with("source_lines", json!({format!("run#{n}:{l}"): text}));
            }
        }
        err.hint("fix the code at the reported line and run it again (nothing ran)")
    })?;
    vm.keep_source(n, &p.code);
    let thread = vm.lua.create_thread(vm.driver.clone()).map_err(|e| ApiError::internal(format!("agent VM: {e}")))?;
    let host = vm.host.clone();
    let now = gv_core::perf::now();
    host.main.set(thread.to_pointer());
    host.used.set(0);
    host.limit.set(budget);
    host.kill.set(None);
    host.wait.set(None);
    host.op_waiting.set(false);
    host.refire.set(false);
    host.run_deadline.set(now + timeout_s);
    host.run_started.set(now);
    host.ticks_run.set(0);
    host.shots.borrow_mut().clear();
    *host.pending.borrow_mut() = None;
    *host.script.output.borrow_mut() = Some(Vec::new());
    host.script.output_bytes.set(0);
    *host.script.ctx.borrow_mut() = CallCtx { src: Some(format!("run#{n}").into()), entity: None, package: None };
    agent.run = Some(Run {
        token: tok,
        n,
        thread,
        started_tick: app.world.tick,
        started_wall: now,
        deadline: now + timeout_s,
        timeout_s,
        budget,
        hash: p.hash,
        tag: p.tag,
        waiting: None,
        program: Some(f),
    });
    app.control.hold = Some(HOLD);
    // The reply may come minutes later: keep the request open that long.
    app.api.set_lifetime(tok, timeout_s + 30.0);
    log::info!(target: "agent", "run#{n} started at tick {}", app.world.tick);
    resume(app, agent);
    Ok(())
}

fn register(app: &mut App) {
    let api = &mut app.api;
    api.add_deferred(
        "agent.run",
        spec(
            "agent",
            "Run a Luau program against the whole API (build.axle{...}, gv.step(60), help('build')); replies with its result, output and screenshots",
        )
        .mutates()
        .control_only()
        .no_rollback()
        .example(json!({"code": "local r = world.stats{}\ngv.step(60)\nreturn {entities = r.entities, tick = gv.tick()}"})),
        start,
    );
    api.add(
        "agent.cancel",
        spec("agent", "Stop the running program (its reply says what it printed and how far it got); {tag}: only the run with that tag")
            .mutates()
            .control_only()
            .no_rollback(),
        |app, p: CancelParams| {
            let Some(mut agent) = app.world.take_runtime::<Agent>() else { return Err(busy()) };
            let n = agent.run.as_ref().filter(|r| p.tag.is_none() || r.tag == p.tag).map(|r| r.n);
            if n.is_some() {
                end(app, &mut agent, Err(Stop::Cancelled));
            }
            app.world.insert_runtime(agent);
            Ok(json!({"cancelled": n.is_some(), "run": n, "tick": app.world.tick}))
        },
    );
    api.add(
        "agent.status",
        spec("agent", "Is a program running (what it waits for, ticks run, seconds so far)? Globals programs defined").host(),
        |app, _: NoParams| {
            let agent = app.world.runtime::<Agent>().ok_or_else(busy)?;
            let now = gv_core::perf::now();
            let globals = agent.vm.as_ref().map(AgentVm::globals).unwrap_or_default();
            let run = agent.run.as_ref().map(|r| {
                let host = agent.vm.as_ref().map(|v| v.host.clone());
                json!({
                    "run": r.n,
                    "tag": r.tag,
                    "started_tick": r.started_tick,
                    "seconds": ((now - r.started_wall) * 100.0).round() / 100.0,
                    "timeout_s": r.timeout_s,
                    "waiting": r.waiting,
                    "ticks_run": host.as_ref().map_or(0, |h| h.ticks_run.get()),
                    "output_lines": host.as_ref().map_or(0, |h| h.script.output.borrow().as_ref().map_or(0, Vec::len)),
                })
            });
            Ok(json!({
                "running": run,
                "runs": agent.runs,
                "globals": globals,
                "memory_kb": agent.vm.as_ref().map_or(0, |v| v.lua.used_memory() / 1024),
                "slice_ms": agent.slice_s * 1000.0,
            }))
        },
    );
    api.add(
        "agent.reset",
        spec("agent", "Forget the globals programs defined (a fresh agent VM)").mutates().control_only().no_rollback(),
        |app, _: NoParams| {
            let mut agent = app.world.runtime_mut::<Agent>().ok_or_else(busy)?;
            if let Some(r) = &agent.run {
                return Err(ApiError::bad_state(format!("program run#{} is running", r.n)).hint("agent.cancel stops it"));
            }
            let forgot = agent.vm.as_ref().map(AgentVm::globals).unwrap_or_default();
            agent.vm = None;
            Ok(json!({"reset": true, "forgot": forgot}))
        },
    );
    api.add(
        "agent.api",
        spec("agent", "Luau declarations of the API for programs: overview, a group (\"build\") or a method (\"build.axle\")").host(),
        |app, p: ApiParams| Ok(json!({"text": luau::help(app, p.name.as_deref())?})),
    );
}
