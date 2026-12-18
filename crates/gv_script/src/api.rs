//! `script.*` API methods (agents, tests, and — where scriptable — Lua via gv.call).
use crate::{
    bindings::{map_to_lua, to_json},
    component::{ModState, Mods, Script, Vars},
    diag::{ErrorKind, ScriptDiag, ScriptError},
    runtime::{self, ChunkState, with_vm},
    vm::{CallCtx, Failure, Mode, ScriptVm},
};
use gv_core::{ApiError, App, Entity, JsonSchema, Signal, codes, json, spec};
use mlua::Value as Lua;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;

// ------------------------------------------------------------------------------------------ params

/// Params of `script.eval`: Luau code to run now, optionally as an entity.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvalParams {
    /// Luau source: an expression (`gv.tick()`) or statements (`local n = 0 for i = 1, 3 do n += i end return n`).
    pub code: String,
    /// Run as this entity: `self = {entity, src, vars}` (vars of its script.Script, written back on success) and
    /// the script's own globals are visible. Omit to run in the sandbox globals. When the script
    /// belongs to a bundle, the code runs under hook rules (no host methods; the reply says
    /// `hook_rules: <bundle>`), so bundle code never runs with host access.
    pub entity: Option<Entity>,
    /// Interrupt budget for this call, 1..=1000000000 (default: ScriptPlugin.eval_budget). A
    /// wall-clock watchdog (ScriptPlugin.eval_timeout_s, default 10 s) stops it in any case.
    pub budget: Option<u64>,
}

/// Params of `script.reload`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReloadParams {
    /// Only this script asset (entity script or mod main). Default: every loaded script.
    pub src: Option<String>,
}

/// Params of `script.list` (paged over scripted entities).
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    /// Only entities running this script asset.
    pub src: Option<String>,
    /// Max entities returned (default 100).
    #[serde(default = "default_limit")]
    pub limit: usize,
    /// Skip this many entities (paging).
    #[serde(default)]
    pub offset: usize,
}
fn default_limit() -> usize {
    100
}

/// Params of `script.errors` (cursor-based like `log.tail`).
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ErrorsParams {
    /// Only errors with seq > after (pass the returned cursor). Omit for the latest `limit`.
    pub after: Option<u64>,
    /// Max errors returned (default 50).
    #[serde(default = "default_errors")]
    pub limit: usize,
    /// Only errors of this script asset.
    pub src: Option<String>,
    /// Only errors of this entity (including compile/load errors of the script it runs).
    pub entity: Option<Entity>,
    /// Forget all recorded errors after returning them (diagnostics only; world state unchanged).
    #[serde(default)]
    pub clear: bool,
}
fn default_errors() -> usize {
    50
}

/// Params of `script.stats`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatsParams {
    /// Reset hook timings after returning them.
    #[serde(default)]
    pub reset: bool,
}

/// Params of `script.load_mod`: a package-wide main script.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LoadModParams {
    /// Package id; the script runs in this package's environment.
    pub package: String,
    /// Main script asset, e.g. "core:/scripts/main.lua". Hooks: on_load(self), on_tick(self, dt), on_signal(self, entity, name, data).
    pub src: String,
}

/// Params of `script.unload_mod`.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnloadModParams {
    /// Package id of the mod to unload.
    pub package: String,
}

/// Params of `script.call`: call a function of a mod's `api` table.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CallParams {
    /// Package whose mod defines the api (e.g. a bundle id: "clockwork").
    pub package: String,
    /// Function name in its `api` table, e.g. "wind".
    pub function: String,
    /// Arguments, in order (entities as strings like "3v0").
    #[serde(default)]
    pub args: Vec<Value>,
    /// Interrupt budget (default: the hook budget, script.Settings).
    pub budget: Option<u64>,
}

/// Params of `script.signal`: deliver a `core.Signal` to an entity script right now.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SignalParams {
    /// Target entity (its script's on_<name> or on_signal runs).
    pub entity: Entity,
    /// Signal name, e.g. "ping" (calls on_ping(self, data)).
    pub name: String,
    /// Payload (any JSON).
    #[serde(default)]
    pub data: Value,
}

// ------------------------------------------------------------------------------------------ helpers

fn vm_busy() -> ApiError {
    ApiError::bad_state("the script VM is busy (this was called from inside a running script) or ScriptPlugin is not installed")
        .hint("call script.eval/reload/load_mod from the control plane between ticks")
}

fn failure_error(what: &str, f: &Failure, output: Option<Vec<String>>) -> ApiError {
    let mut e = ApiError::new(codes::SCRIPT_ERROR, format!("{what}: {}", f.message))
        .with("kind", json!(f.kind))
        .with("message", json!(f.message))
        .with("traceback", json!(f.traceback));
    if let Some(out) = output {
        e = e.with("output", json!(out));
    }
    e.hint(f.hint.clone())
}

fn check_src(src: &str) -> Result<String, ApiError> {
    runtime::package_of(src)
        .map_err(|e| ApiError::invalid(e).hint("script assets are '<package>:/<path>', e.g. 'core:/scripts/spinner.lua'"))
}

// ------------------------------------------------------------------------------------------ code written by agents

/// The line a message about the script `src` names ("<src>:<line>: ..."): a syntax error, or an
/// error of its top-level code.
fn line_of(src: &str, message: &str) -> Option<u32> {
    let rest = message.strip_prefix(src)?.strip_prefix(':')?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Check `code` as the entity script `src` (`<package>:/<path>`) before it is written: compiled
/// and its top-level code run as that file's would be (in its package's environment, under the
/// hook budget), and nothing kept. Ok: the hooks it defines (`on_tick`, `on_<signal>`...).
/// Err: a `SCRIPT_ERROR` "`what`: <message>" whose data has `kind`, `message`, `line` (the one
/// the message names, else null), `traceback` and a hint. Changes no simulation state (top-level
/// code cannot touch the world); the entities that run `src` keep the code they have until
/// [`reload_entity_script`]. Refused while a script runs (the VM is in use).
pub fn check_entity_code(app: &mut App, what: &str, src: &str, code: &str) -> Result<Vec<String>, ApiError> {
    let package = check_src(src)?;
    let budget = app.world.resource::<crate::component::Settings>().budget();
    let r = with_vm(app, |app, vm| vm.compile_entity_script(app, src, &package, 0, code.as_bytes(), budget)).ok_or_else(vm_busy)?;
    match r {
        Ok(chunk) => Ok(chunk.hook_names()),
        Err(f) => Err(failure_error(what, &f, None).with("line", json!(line_of(src, &f.message)))),
    }
}

/// Compile the entity script `src` from its asset now, after its file was written (call
/// `Assets::load_now` first where it is new): every entity that runs it runs the new code from
/// its next hook with the vars it has (`on_spawn` does not run again, as after `script.reload`),
/// and those the engine disabled after an error are enabled again. Answers whether it compiled
/// (a failure is recorded in `script.errors`, and the entities running it are disabled with it).
pub fn reload_entity_script(app: &mut App, src: &str) -> bool {
    with_vm(app, |app, vm| runtime::refresh(app, vm, Some(src), false)).is_some_and(|ok| ok.iter().any(|s| s == src))
}

/// Lua value → JSON for eval results; values JSON cannot hold (functions, threads, userdata,
/// tables containing them) become `"<function>"` etc.
fn result_json(lua: &mlua::Lua, v: Lua) -> Value {
    match to_json(lua, v.clone()) {
        Ok(j) => j,
        Err(_) => Value::String(format!("<{}>", v.type_name())),
    }
}

// ------------------------------------------------------------------------------------------ eval / signal

/// Eval errors are fixed by sending different code, not by reloading assets.
fn eval_hint(mut f: Failure) -> Failure {
    match f.kind {
        ErrorKind::Syntax => {
            f.hint = "fix the code (the line number counts from the first line of `code`) and call script.eval again".into()
        }
        ErrorKind::Runtime if !f.message.contains("readonly table") => {
            f.hint = "fix the code and call script.eval again; errors from gv.* calls quote the engine error and its hint".into()
        }
        ErrorKind::Budget => {
            f.hint = "the code ran past its interrupt budget (an endless loop?); pass a larger `budget` if the work is legitimate".into()
        }
        ErrorKind::Timeout => {
            f.hint = "the code ran past the eval watchdog (ScriptPlugin.eval_timeout_s): O(n) work per loop step (s = s .. x, table.insert(t, 1, x)) or simply too much work for one call; split it".into()
        }
        _ => {}
    }
    f
}

/// `script.call`: `api[function](args...)` of a mod, in hook mode (no host methods) under the
/// hook budget; signals it sends are delivered before the reply, as for script.signal.
fn call_api_fn(app: &mut App, vm: &mut ScriptVm, p: CallParams) -> Result<Value, ApiError> {
    if let Some(st) = app.running_stage() {
        return Err(ApiError::bad_state(format!("script.call cannot run inside a system ({st:?})"))
            .hint("scripts call gv.import(package).fn(...) directly"));
    }
    let budget = match p.budget {
        Some(b) if !(1..=crate::MAX_EVAL_BUDGET).contains(&b) => {
            return Err(ApiError::invalid(format!("script.call: budget {b} is out of range 1..={}", crate::MAX_EVAL_BUDGET))
                .hint("omit it for the hook budget"));
        }
        Some(b) => b,
        None => app.world.resource::<crate::component::Settings>().budget(),
    };
    runtime::begin_entry(vm);
    runtime::ensure_mods(app, vm);
    let state = app.world.resource::<Mods>().mods.iter().find(|m| m.package == p.package).map(|m| (m.enabled, m.error.clone()));
    match state {
        None => {
            let known: Vec<String> = app.world.resource::<Mods>().mods.iter().map(|m| m.package.clone()).collect();
            return Err(ApiError::not_found("mod", format!("'{}'", p.package))
                .with("loaded", json!(known))
                .hint("a bundle's mod loads with bundle.import (load_mod: true) or script.load_mod; script.list shows mods"));
        }
        Some((false, err)) => {
            return Err(ApiError::bad_state(format!(
                "mod '{}' is disabled{}",
                p.package,
                err.map(|e| format!(": {e}")).unwrap_or_default()
            ))
            .hint("script.errors shows why; fix it and script.reload"));
        }
        Some((true, _)) => {}
    }
    let Some(api) = vm.host.apis.borrow().get(&p.package).cloned() else {
        return Err(ApiError::not_found("api of mod", format!("'{}'", p.package))
            .hint("its main script defines no global `api` table (or it is still loading: engine.wait_ready)"));
    };
    let names: Vec<String> = api
        .pairs::<Lua, Lua>()
        .flatten()
        .filter_map(|(k, v)| match (k, v) {
            (Lua::String(k), Lua::Function(_)) => k.to_str().ok().map(|s| s.to_string()),
            _ => None,
        })
        .collect();
    let f = match api.raw_get::<Lua>(p.function.as_str()) {
        Ok(Lua::Function(f)) => f,
        _ => {
            let mut names = names;
            names.sort();
            return Err(ApiError::not_found("api function", format!("'{}.{}'", p.package, p.function))
                .with("functions", json!(names))
                .with("similar", json!(gv_core::registry::similar(&p.function, names.iter().map(String::as_str))))
                .hint("data.functions lists what the api offers; bundle.info shows the bundle's README"));
        }
    };
    let lua = vm.lua.clone();
    let mut args = mlua::MultiValue::new();
    for a in &p.args {
        args.push_back(crate::bindings::result_to_lua(&lua, a).map_err(|e| ApiError::invalid(format!("script.call: args: {e}")))?);
    }
    *vm.host.ctx.borrow_mut() =
        CallCtx { src: Some(format!("{}:api.{}", p.package, p.function).into()), entity: None, package: Some(p.package.as_str().into()) };
    let before = app.events::<gv_core::Signal>().len();
    let r = vm.call(app, Mode::Run, &f, args, budget);
    let delivered = runtime::flush_outside_tick(app, vm, before);
    let out = r.map_err(|f| failure_error("script.call", &f, None))?;
    let vals: Vec<Lua> = out.into_iter().collect();
    let mut results = Vec::with_capacity(vals.len());
    for v in vals {
        results
            .push(crate::bindings::to_json_with(&v, &vm.array_mt).map_err(|e| {
                ApiError::invalid(format!("script.call: result: {e}")).hint("return plain data (numbers, strings, tables)")
            })?);
    }
    let result = results.first().cloned().unwrap_or(Value::Null);
    let mut reply = json!({"result": result, "signals_delivered": delivered, "tick": app.world.tick});
    if results.len() > 1 {
        reply["results"] = json!(results);
    }
    Ok(reply)
}

fn eval(app: &mut App, vm: &mut ScriptVm, p: EvalParams) -> Result<Value, ApiError> {
    if let Some(b) = p.budget
        && !(1..=crate::MAX_EVAL_BUDGET).contains(&b)
    {
        return Err(ApiError::invalid(format!("script.eval: budget {b} is out of range 1..={}", crate::MAX_EVAL_BUDGET))
            .hint("one script.eval blocks the engine until it returns: split long work into several calls"));
    }
    let budget = p.budget.unwrap_or(vm.eval_budget);
    runtime::begin_entry(vm);
    runtime::ensure_mods(app, vm);
    let lua = vm.lua.clone();
    let le = |e: mlua::Error| failure_error("script.eval", &crate::vm::describe(&e), None);
    // Context: an entity's script env + self, or the plain sandbox globals.
    let mut ctx = CallCtx { src: Some("eval".into()), entity: None, package: None };
    let (parent, self_t, script_src) = match p.entity {
        Some(e) => {
            if !app.world.is_alive(e) {
                return Err(ApiError::from(gv_core::ReflectError::NoSuchEntity(e))
                    .hint("world.query lists entities; script.list lists scripted ones"));
            }
            ctx.entity = Some(e);
            let script = app.world.get_cloned::<Script>(e);
            let parent = match &script {
                Some(s) => match runtime::ensure_chunk(app, vm, &s.src) {
                    ChunkState::Ready(c) => c.env.clone(),
                    _ => vm.globals.clone(),
                },
                None => vm.globals.clone(),
            };
            let t = lua.create_table().map_err(le)?;
            t.raw_set("entity", e.to_string()).map_err(le)?;
            if let Some(s) = &script {
                t.raw_set("src", s.src.as_str()).map_err(le)?;
                t.raw_set("vars", map_to_lua(&lua, &s.vars.0, &vm.array_mt).map_err(le)?).map_err(le)?;
            }
            (parent, Some(t), script.map(|s| s.src))
        }
        None => (vm.globals.clone(), None, None),
    };
    // A bundle's script env holds the bundle's code (globals it defined, functions it replaced):
    // eval there follows hook rules, so that code never runs with host methods.
    let bundle = script_src
        .as_deref()
        .and_then(|s| runtime::package_of(s).ok())
        .filter(|pkg| app.world.runtime::<gv_assets::Assets>().is_some_and(|a| a.package_is_bundle(pkg)));
    let mode = if bundle.is_some() { Mode::Run } else { Mode::Eval };
    let env = vm.new_env(&parent).map_err(le)?;
    if let Some(t) = &self_t {
        env.raw_set("self", t.clone()).map_err(le)?;
    }
    let f = vm.compile_eval(&p.code, &env).map_err(|f| failure_error("script.eval", &eval_hint(f), None))?;

    let before = app.events::<Signal>().len();
    *vm.host.ctx.borrow_mut() = ctx;
    *vm.host.output.borrow_mut() = Some(Vec::new());
    vm.host.output_bytes.set(0);
    let r = vm.call(app, mode, &f, (), budget);
    let output = vm.host.output.borrow_mut().take().unwrap_or_default();
    // Eval code can call a script's functions (as an entity): no top-level local may change.
    runtime::check_upvalues(app, vm, true);
    let values = match r {
        Ok(v) => v,
        Err(fail) => {
            let fail = eval_hint(fail);
            let tick = app.world.tick;
            if let Some(mut d) = app.world.runtime_mut::<ScriptDiag>() {
                d.push(ScriptError {
                    seq: 0,
                    tick,
                    kind: fail.kind,
                    src: "eval".into(),
                    entity: p.entity,
                    entities: Vec::new(),
                    package: None,
                    hook: "eval".into(),
                    message: fail.message.clone(),
                    traceback: fail.traceback.clone(),
                    hint: fail.hint.clone(),
                });
            }
            runtime::flush_outside_tick(app, vm, before);
            let mut err = failure_error("script.eval", &fail, Some(output));
            if let Some(pkg) = &bundle {
                err = err.with("hook_rules", json!(pkg));
                if fail.message.contains("host state") {
                    err = err.hint(format!(
                        "this entity runs a script of bundle '{pkg}', so script.eval in its env follows hook rules (bundle code never runs with host methods): call host methods from a script.eval without entity"
                    ));
                }
            }
            return Err(err);
        }
    };
    // Write self.vars back (eval is how agents poke script state).
    let mut wrote_vars = false;
    if let (Some(e), Some(t), Some(src)) = (p.entity, &self_t, &script_src) {
        let v: Lua = t.raw_get("vars").map_err(le)?;
        let vars = match to_json(&lua, v) {
            Ok(Value::Object(m)) => Vars(m),
            Ok(Value::Array(a)) if a.is_empty() => Vars::default(),
            Ok(other) => {
                return Err(ApiError::invalid(format!("script.eval: self.vars must stay a table with string keys, got {other}"))
                    .hint("the code ran, but its vars were not saved: leave self.vars a table of JSON-like values"));
            }
            Err(err) => {
                return Err(ApiError::invalid(format!("script.eval: self.vars cannot be stored: {err}"))
                    .hint("the code ran, but its vars were not saved: no functions, userdata, cycles or mixed array/string keys"));
            }
        };
        if let Some(mut s) = app.world.get_mut::<Script>(e)
            && &s.src == src
        {
            s.vars = vars;
            wrote_vars = true;
        }
    }
    let delivered = runtime::flush_outside_tick(app, vm, before);
    let vals: Vec<Value> = values.into_iter().map(|v| result_json(&lua, v)).collect();
    let result = match vals.len() {
        0 => Value::Null,
        1 => vals.into_iter().next().unwrap_or(Value::Null),
        _ => Value::Array(vals),
    };
    let mut reply =
        json!({"result": result, "output": output, "tick": app.world.tick, "wrote_vars": wrote_vars, "signals_delivered": delivered});
    if let Some(pkg) = bundle {
        reply["hook_rules"] = json!(pkg);
    }
    Ok(reply)
}

// ------------------------------------------------------------------------------------------ registration

pub(crate) fn register(app: &mut App) {
    let api = &mut app.api;

    api.add(
        "script.eval",
        spec("script", "Run Luau code now (optionally as an entity: self.vars written back); returns the result as JSON")
            .mutates()
            .control_only()
            .example(json!({"code": "self.vars.speed = 2; return self.vars", "entity": "3v0"})),
        |app, p: EvalParams| with_vm(app, |app, vm| eval(app, vm, p)).unwrap_or_else(|| Err(vm_busy())),
    );

    api.add(
        "script.call",
        spec(
            "script",
            "Call a function of a mod's api table (what gv.import(package) returns) now, as a hook would; returns its results as JSON",
        )
        .mutates()
        .control_only()
        .example(json!({"package": "clockwork", "function": "wind", "args": ["3v0", 5]})),
        |app, p: CallParams| with_vm(app, |app, vm| call_api_fn(app, vm, p)).unwrap_or_else(|| Err(vm_busy())),
    );

    api.add(
        "script.signal",
        spec("script", "Deliver a signal to an entity's script now (on_<name>(self, data) or on_signal), plus mods' on_signal")
            .mutates()
            .control_only()
            .example(json!({"entity": "3v0", "name": "ping", "data": {"n": 1}})),
        |app, p: SignalParams| {
            if !app.world.is_alive(p.entity) {
                return Err(ApiError::from(gv_core::ReflectError::NoSuchEntity(p.entity)).hint("script.list shows scripted entities"));
            }
            if p.name.is_empty() {
                return Err(ApiError::invalid("signal name must not be empty").hint("e.g. \"ping\" calls on_ping(self, data)"));
            }
            let before = app.events::<Signal>().len();
            app.send_event(Signal { entity: p.entity, name: Cow::Owned(p.name), data: p.data });
            let delivered = with_vm(app, |app, vm| {
                runtime::begin_entry(vm);
                runtime::flush_outside_tick(app, vm, before)
            })
            .ok_or_else(vm_busy)?;
            Ok(json!({"delivered": delivered, "tick": app.world.tick}))
        },
    );

    api.add(
        "script.reload",
        spec("script", "Re-read script files from disk and recompile them; re-enables scripts the engine disabled after errors")
            .mutates()
            .control_only()
            .example(json!({"src": "core:/scripts/spinner.lua"})),
        |app, p: ReloadParams| {
            if let Some(src) = &p.src {
                check_src(src)?;
            }
            // Re-read script files edited on disk first, so this works with file watching off
            // (release native, wasm/node) too: an agent that just edited a script gets the new
            // code now, not whenever the wall-clock hot-reload sweep notices the change.
            let srcs: Vec<String> = match &p.src {
                Some(src) => vec![src.clone()],
                None => {
                    let mut v: Vec<String> = app.world.store::<Script>().iter().map(|(_, s)| s.src.clone()).collect();
                    v.extend(app.world.resource::<Mods>().mods.iter().map(|m| m.src.clone()));
                    v.sort();
                    v.dedup();
                    v
                }
            };
            // The browser's fetch backend cannot read synchronously: there, the agent re-fetches
            // with assets.reload first (the reply says so).
            let mut files_reread = true;
            if let Some(mut a) = app.world.runtime_mut::<gv_assets::Assets>() {
                files_reread = a.has_sync_io();
                for src in &srcs {
                    // A file that failed to load (created only after first use) is loaded again.
                    if a.refresh_if_changed(src) == 0
                        && files_reread
                        && let Ok(path) = gv_assets::AssetPath::parse(src)
                        && matches!(a.state(path.id()), gv_assets::LoadState::Failed(_))
                    {
                        let _ = a.reload(path.id());
                    }
                }
            }
            let seq_before = app.world.runtime::<ScriptDiag>().map_or(0, |d| d.next_seq);
            let ok = with_vm(app, |app, vm| runtime::refresh(app, vm, p.src.as_deref(), p.src.is_none())).ok_or_else(vm_busy)?;
            let d = app.world.runtime::<ScriptDiag>();
            let errors: Vec<&ScriptError> =
                d.as_ref().map(|d| d.errors.iter().filter(|e| e.seq > seq_before).collect()).unwrap_or_default();
            if let Some(src) = &p.src
                && ok.is_empty()
                && errors.is_empty()
            {
                return Err(
                    ApiError::not_found("script", format!("'{src}'")).hint("script.list shows loaded scripts; the asset must exist")
                );
            }
            let mut out = json!({"reloaded": ok, "errors": errors, "files_reread": files_reread});
            if !files_reread {
                out["hint"] = json!("this build cannot re-read files synchronously (web): call assets.reload {path} for the edited file, let a frame pass, then script.reload {src}");
            }
            Ok(out)
        },
    );

    api.add(
        "script.list",
        spec("script", "Scripted entities (src, enabled, started, error), compiled scripts with their hooks, and mods")
            .host()
            .example(json!({"src": "core:/scripts/spinner.lua", "limit": 20})),
        |app, p: ListParams| {
            let store = app.world.store::<Script>();
            let rows: Vec<(Entity, &Script)> = store.iter().filter(|(_, s)| p.src.as_ref().is_none_or(|f| &s.src == f)).collect();
            let total = rows.len();
            let entities: Vec<Value> = rows
                .into_iter()
                .skip(p.offset)
                .take(p.limit.min(10_000))
                .map(|(e, s)| {
                    let mut row = json!({"entity": e, "src": s.src, "enabled": s.enabled, "started": s.started, "error": s.error});
                    if let Some(n) = app.world.get::<gv_core::Name>(e) {
                        row["name"] = json!(n.0);
                    }
                    row
                })
                .collect();
            // Entities per source, so a script that fails to compile names how many it stops.
            let mut users: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
            for (_, s) in store.iter() {
                *users.entry(s.src.as_str()).or_default() += 1;
            }
            let d = app.world.runtime::<ScriptDiag>();
            let scripts: Vec<Value> = d
                .as_ref()
                .map(|d| {
                    d.chunks
                        .values()
                        .map(|c| {
                            let mut v = json!(c);
                            v["entities"] = json!(users.get(c.src.as_str()).copied().unwrap_or(0));
                            v
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mod_chunks: Value = d.as_ref().map(|d| json!(d.mod_chunks)).unwrap_or(Value::Null);
            Ok(json!({
                "total": total,
                "offset": p.offset,
                "entities": entities,
                "scripts": scripts,
                "mods": app.world.resource::<Mods>().mods,
                "mod_scripts": mod_chunks,
            }))
        },
    );

    api.add(
        "script.errors",
        spec("script", "Recent script errors (syntax, runtime, budget kills, memory) with location, trimmed traceback and hint")
            .host()
            .example(json!({"after": 0, "limit": 20})),
        |app, p: ErrorsParams| {
            let Some(mut d) = app.world.runtime_mut::<ScriptDiag>() else { return Err(vm_busy()) };
            let keep = |e: &&ScriptError| {
                p.after.is_none_or(|a| e.seq > a)
                    && p.src.as_ref().is_none_or(|s| &e.src == s)
                    && p.entity.is_none_or(|x| e.entity == Some(x) || e.entities.contains(&x))
            };
            let limit = p.limit.clamp(1, 1000);
            let mut errors: Vec<ScriptError> = match p.after {
                Some(_) => d.errors.iter().filter(keep).take(limit).cloned().collect(),
                None => {
                    let mut v: Vec<ScriptError> = d.errors.iter().rev().filter(keep).take(limit).cloned().collect();
                    v.reverse();
                    v
                }
            };
            let cursor = errors.last().map_or(d.next_seq, |e| e.seq).max(p.after.unwrap_or(0));
            let total = d.total_errors;
            if p.clear {
                d.errors.clear();
            }
            errors.shrink_to_fit();
            Ok(json!({"errors": errors, "cursor": cursor, "total": total, "cleared": p.clear}))
        },
    );

    api.add(
        "script.stats",
        spec("script", "Script cost per (src, hook), Lua memory, kills, error counts, float determinism self-check")
            .host()
            .example(json!({"reset": false})),
        |app, p: StatsParams| {
            let vm_mem = app.world.runtime::<ScriptVm>().map(|vm| vm.lua.used_memory());
            let n_scripts = app.world.store::<Script>().len();
            let n_enabled = app.world.store::<Script>().iter().filter(|(_, s)| s.enabled).count();
            let Some(mut d) = app.world.runtime_mut::<ScriptDiag>() else { return Err(vm_busy()) };
            let mut hooks = Vec::new();
            for (src, per) in &d.hooks {
                for (hook, s) in per {
                    hooks.push(json!({
                        "src": src, "hook": hook, "calls": s.calls,
                        "total_ms": (s.total_ms * 1000.0).round() / 1000.0,
                        "avg_us": if s.calls > 0 { (s.total_ms * 1e3 / s.calls as f64 * 100.0).round() / 100.0 } else { 0.0 },
                        "max_us": (s.max_us * 100.0).round() / 100.0,
                    }));
                }
            }
            let out = json!({
                "scripted_entities": n_scripts,
                "enabled_entities": n_enabled,
                "memory_bytes": vm_mem.unwrap_or(d.used_memory),
                "memory_limit_bytes": d.memory_limit,
                "errors_total": d.total_errors,
                "kills": d.kills,
                "dropped_signals": d.dropped_signals,
                "hooks": hooks,
                "float_parity": d.float_parity,
            });
            if p.reset {
                d.hooks.clear();
            }
            Ok(out)
        },
    );

    api.add(
        "script.load_mod",
        spec("script", "Load (or reload) a mod main script in its package environment; on_load runs at the next tick")
            .mutates()
            .control_only()
            .example(json!({"package": "core", "src": "core:/scripts/main.lua"})),
        |app, p: LoadModParams| {
            let pkg = check_src(&p.src)?;
            if !pkg.is_empty() && pkg != p.package {
                return Err(ApiError::invalid(format!("src '{}' belongs to package '{pkg}', not '{}'", p.src, p.package))
                    .hint("a mod's main script must live in its own package"));
            }
            let r = with_vm(app, |app, vm| runtime::compile_mod_src(app, vm, &p.package, &p.src)).ok_or_else(vm_busy)?;
            // A source still loading (requested Critical: the loading gate holds ticks) is
            // registered anyway; it compiles and runs on_load at the first tick after it arrives.
            let chunk = match r {
                Ok(ChunkState::Ready(c)) => {
                    runtime::reenable_package_entities(app, &p.package);
                    Some(c)
                }
                Ok(ChunkState::Pending) => None,
                Ok(ChunkState::Failed) => {
                    return Err(ApiError::bad_state(format!("'{}' failed to compile", p.src))
                        .hint("script.errors shows why; fix it and call script.load_mod again"));
                }
                Err(f) => return Err(failure_error("script.load_mod", &f, None)),
            };
            let mut mods = app.world.resource_mut::<Mods>();
            let reloaded = match mods.mods.iter_mut().find(|m| m.package == p.package) {
                Some(m) if m.src == p.src => {
                    m.enabled = true;
                    m.error = None;
                    true
                }
                Some(m) => {
                    *m = ModState {
                        package: p.package.clone(),
                        src: p.src.clone(),
                        vars: Vars::default(),
                        enabled: true,
                        loaded: false,
                        error: None,
                    };
                    false
                }
                None => {
                    mods.mods.push(ModState {
                        package: p.package.clone(),
                        src: p.src.clone(),
                        vars: Vars::default(),
                        enabled: true,
                        loaded: false,
                        error: None,
                    });
                    false
                }
            };
            let hooks = chunk.as_ref().map(|c| c.hook_names()).unwrap_or_default();
            let mut out = json!({"package": p.package, "src": p.src, "hooks": hooks, "reloaded": reloaded, "pending": chunk.is_none()});
            if out["pending"] == true {
                out["note"] = json!(
                    "the source is still loading; on_load runs at the first tick after it arrives (the loading gate holds ticks until then)"
                );
            }
            Ok(out)
        },
    );

    api.add(
        "script.unload_mod",
        spec("script", "Unload a mod main script (its state is dropped; package scripts recompile without its globals)")
            .mutates()
            .control_only()
            .example(json!({"package": "core"})),
        |app, p: UnloadModParams| {
            let removed = {
                let mut mods = app.world.resource_mut::<Mods>();
                let n = mods.mods.len();
                mods.mods.retain(|m| m.package != p.package);
                n != mods.mods.len()
            };
            if !removed {
                let known: Vec<String> = app.world.resource::<Mods>().mods.iter().map(|m| m.package.clone()).collect();
                return Err(ApiError::not_found("mod", format!("'{}'", p.package))
                    .with("loaded", json!(known))
                    .hint("script.list shows loaded mods"));
            }
            with_vm(app, |_, vm| {
                vm.mod_chunks.remove(&p.package);
                vm.reset_package(&p.package);
            });
            if let Some(mut d) = app.world.runtime_mut::<ScriptDiag>() {
                d.mod_chunks.remove(&p.package);
            }
            Ok(json!({"unloaded": p.package}))
        },
    );
}
