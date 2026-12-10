//! Systems: hook dispatch for entity scripts and mods, signal delivery, source prefetch, hot
//! reload. Everything here runs with the VM checked out of the world ([`with_vm`]).
use crate::{
    bindings::{json_to_lua, map_to_lua, to_json_with},
    component::{Mods, Script, Settings, Vars},
    diag::{ChunkInfo, ErrorKind, MAX_ATTRIBUTED, ScriptDiag, ScriptError},
    vm::{CallCtx, Chunk, Failure, HookKind, ScriptVm, Slot},
};
use gv_assets::{AssetPath, Assets, LoadState, Priority};
use gv_core::{App, Entity, Signal, Time};
use mlua::{Function, MultiValue, Table, Value};
use std::{panic::AssertUnwindSafe, rc::Rc, sync::Arc};

/// Run `f` with the VM taken out of the world (so Lua callbacks can borrow the whole `App`).
/// `None` when the plugin is not installed or the VM is already checked out (re-entrancy).
pub(crate) fn with_vm<R>(app: &mut App, f: impl FnOnce(&mut App, &mut ScriptVm) -> R) -> Option<R> {
    let mut vm = app.world.take_runtime::<ScriptVm>()?;
    let r = std::panic::catch_unwind(AssertUnwindSafe(|| f(app, &mut vm)));
    app.world.insert_runtime(vm);
    match r {
        Ok(v) => Some(v),
        Err(p) => std::panic::resume_unwind(p),
    }
}

fn diag(app: &App) -> std::cell::RefMut<'_, ScriptDiag> {
    app.world.runtime_mut::<ScriptDiag>().expect("ScriptDiag is inserted by ScriptPlugin")
}

// ------------------------------------------------------------------------------------------ sources

/// Where a script source stands.
pub(crate) enum Source {
    Ready(Arc<[u8]>, u64),
    Pending,
    Failed(String),
}

/// Request (Critical) and read a script source from gv_assets.
pub(crate) fn source(app: &App, src: &str) -> Source {
    let Some(mut assets) = app.world.runtime_mut::<Assets>() else {
        return Source::Failed("gv_assets::Assets is missing: add AssetsPlugin before running scripts".into());
    };
    let id = match assets.request(src, Priority::Critical) {
        Ok(id) => id,
        Err(e) => return Source::Failed(e),
    };
    match assets.state(id) {
        LoadState::Ready => match assets.bytes(id) {
            Some(b) => Source::Ready(b, assets.generation(id)),
            None => Source::Failed(format!("asset '{src}' is not a byte asset (mesh/collider?)")),
        },
        LoadState::Failed(e) => Source::Failed(e),
        LoadState::Queued | LoadState::Loading | LoadState::Unknown => Source::Pending,
    }
}

/// Current asset generation of `src` without requesting it (0 = unknown).
fn generation_of(app: &App, src: &str) -> u64 {
    let Ok(p) = AssetPath::parse(src) else { return 0 };
    app.world.runtime::<Assets>().map_or(0, |a| if matches!(a.state(p.id()), LoadState::Ready) { a.generation(p.id()) } else { 0 })
}

pub(crate) fn package_of(src: &str) -> Result<String, String> {
    AssetPath::parse(src).map(|p| p.package)
}

fn record(app: &App, src: &str, entity: Option<Entity>, package: Option<&str>, hook: &str, f: &Failure) {
    push_error(app, src, entity, Vec::new(), package, hook, f, f.hint.clone());
}

#[allow(clippy::too_many_arguments)]
fn push_error(
    app: &App,
    src: &str,
    entity: Option<Entity>,
    entities: Vec<Entity>,
    package: Option<&str>,
    hook: &str,
    f: &Failure,
    hint: String,
) {
    let tick = app.world.tick;
    diag(app).push(ScriptError {
        seq: 0,
        tick,
        kind: f.kind,
        src: src.to_string(),
        entity,
        entities,
        package: package.map(String::from),
        hook: hook.to_string(),
        message: f.message.clone(),
        traceback: f.traceback.clone(),
        hint,
    });
}

fn chunk_info(src: &str, slot: &Slot) -> ChunkInfo {
    match slot {
        Slot::Ready(c) => ChunkInfo { src: src.into(), generation: c.generation, status: "ok", hooks: c.hook_names(), error: None },
        Slot::Failed { generation, message, .. } => {
            ChunkInfo { src: src.into(), generation: *generation, status: "error", hooks: Vec::new(), error: Some(message.clone()) }
        }
    }
}

/// A machine-dependent failure (memory limit, wall-clock watchdog) must not change simulation
/// state (it would differ between native and web, or between two runs): record it, pause the
/// simulation with `last_panic` (like a panicking system) and skip the rest of this tick's Lua.
/// Script state (enabled, error, vars) is left as it was.
fn fault(app: &mut App, vm: &mut ScriptVm, src: &str, entity: Option<Entity>, package: Option<&str>, hook: &str, f: &Failure) {
    record(app, src, entity, package, hook, f);
    let tick = app.world.tick;
    let who = match (entity, package) {
        (Some(e), _) => format!(" entity {e}"),
        (None, Some(p)) => format!(" mod {p}"),
        _ => String::new(),
    };
    app.last_panic = Some(format!(
        "script fault at tick {tick}: {src}{who} {hook} ({}): {}; the simulation is paused because this depends on the machine (not on simulation state): {}",
        serde_json::to_value(f.kind).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default(),
        f.message,
        f.hint
    ));
    app.control.paused = true;
    vm.fault_now = true;
    if app.running_stage().is_some() {
        vm.fault_tick = Some(tick);
    }
}

/// A fault already happened in this entry, or earlier in this tick: run no more Lua now.
fn faulted(app: &App, vm: &ScriptVm) -> bool {
    vm.fault_now || (app.running_stage().is_some() && vm.fault_tick == Some(app.world.tick))
}

/// A new entry into Lua (script system, script.eval, script.signal) starts: forget the previous
/// entry's fault (a fault inside a tick still skips the rest of that tick, see [`faulted`]).
pub(crate) fn begin_entry(vm: &mut ScriptVm) {
    vm.fault_now = false;
}

/// Count signals scripts could not queue or receive this tick (fan-out cap); warn once per tick.
pub(crate) fn note_dropped_signals(app: &App, n: usize, first_name: &str, first_entity: Entity) {
    let tick = app.world.tick;
    let mut d = diag(app);
    d.dropped_signals += n as u64;
    if d.dropped_warn_tick != Some(tick) {
        d.dropped_warn_tick = Some(tick);
        log::warn!(target: "script", "more than ScriptPlugin.max_signals_per_tick signals this tick: '{first_name}' to {first_entity} and later ones are dropped (gv.signal returns false); script.stats counts dropped_signals");
    }
}

pub(crate) enum ChunkState {
    Ready(Rc<Chunk>),
    Pending,
    Failed,
}

/// Compiled chunk for an entity script, compiling it on first use.
pub(crate) fn ensure_chunk(app: &mut App, vm: &mut ScriptVm, src: &str) -> ChunkState {
    match vm.chunks.get(src) {
        Some(Slot::Ready(c)) => return ChunkState::Ready(c.clone()),
        Some(Slot::Failed { .. }) => return ChunkState::Failed,
        None => {}
    }
    compile_entity_src(app, vm, src)
}

/// (Re)compile an entity script from its current asset bytes.
pub(crate) fn compile_entity_src(app: &mut App, vm: &mut ScriptVm, src: &str) -> ChunkState {
    let package = match package_of(src) {
        Ok(p) => p,
        Err(e) => return fail_chunk(app, vm, src, 0, Failure::new(ErrorKind::Load, e)),
    };
    let (bytes, generation) = match source(app, src) {
        Source::Ready(b, g) => (b, g),
        Source::Pending => {
            if diag(app).warned_pending.insert(src.to_string()) {
                log::warn!(target: "script", "{src}: source not loaded yet (not in a package at mount?); its scripts start once it is: the loading gate ends the current batch at this tick, so every driver gives the same result");
            }
            return ChunkState::Pending;
        }
        Source::Failed(e) => {
            // Generation 0 while the asset never loaded: any later successful load differs.
            let g = generation_of(app, src);
            return fail_chunk(app, vm, src, g, Failure::new(ErrorKind::Load, format!("cannot load '{src}': {e}")));
        }
    };
    let budget = app.world.resource::<Settings>().budget();
    match vm.compile_entity_script(app, src, &package, generation, &bytes, budget) {
        Ok(c) => {
            let slot = Slot::Ready(c.clone());
            diag(app).chunks.insert(src.to_string(), chunk_info(src, &slot));
            vm.chunks.insert(src.to_string(), slot);
            ChunkState::Ready(c)
        }
        Err(f) if f.is_fault() => {
            // Not remembered: the same code may load fine on another machine (or after resume).
            vm.chunks.remove(src);
            fault(app, vm, src, None, None, "chunk", &f);
            ChunkState::Failed
        }
        Err(f) => fail_chunk(app, vm, src, generation, f),
    }
}

/// An entity script source failed to load, compile or keep its top-level locals: remember it
/// (retried only after a fix), disable every entity running it with the error (so
/// `script.Script.error` says why it does nothing) and record the error naming those entities.
fn fail_chunk(app: &mut App, vm: &mut ScriptVm, src: &str, generation: u64, f: Failure) -> ChunkState {
    let message = state_message(&f.message);
    let mut users = Vec::new();
    for (e, s) in app.world.store_mut::<Script>().iter_mut() {
        if s.src == src {
            users.push(e);
            // Scripts disabled by the user (no error) stay as they are.
            if s.enabled || s.error.is_some() {
                s.enabled = false;
                s.error = Some(message.clone());
            }
        }
    }
    let hint = match users.len() {
        0 => f.hint.clone(),
        n => {
            let shown: Vec<String> = users.iter().take(4).map(|e| e.to_string()).collect();
            let more = if n > shown.len() { format!(", +{} more", n - shown.len()) } else { String::new() };
            format!(
                "{}. {n} entit{} run{} this script ({}{more}): disabled with this error until the file is fixed and reloaded (script.reload {{src}} re-enables them); script.list {{src}} lists them",
                f.hint,
                if n == 1 { "y" } else { "ies" },
                if n == 1 { "s" } else { "" },
                shown.join(", ")
            )
        }
    };
    users.truncate(MAX_ATTRIBUTED);
    push_error(app, src, None, users, None, "chunk", &f, hint);
    let slot = Slot::Failed { generation, src: src.into(), message };
    diag(app).chunks.insert(src.to_string(), chunk_info(src, &slot));
    vm.chunks.insert(src.to_string(), slot);
    ChunkState::Failed
}

/// Compiled main chunk of a mod.
fn ensure_mod_chunk(app: &mut App, vm: &mut ScriptVm, package: &str, src: &str) -> ChunkState {
    match vm.mod_chunks.get(package) {
        Some(Slot::Ready(c)) if &*c.src == src => return ChunkState::Ready(c.clone()),
        Some(Slot::Failed { src: failed, .. }) if &**failed == src => return ChunkState::Failed,
        _ => {}
    }
    compile_mod_src(app, vm, package, src).unwrap_or(ChunkState::Failed)
}

/// (Re)compile a mod main script. `Err` carries the failure (already recorded).
pub(crate) fn compile_mod_src(app: &mut App, vm: &mut ScriptVm, package: &str, src: &str) -> Result<ChunkState, Failure> {
    let fail = |app: &mut App, vm: &mut ScriptVm, generation: u64, f: Failure| {
        if f.is_fault() {
            fault(app, vm, src, None, Some(package), "chunk", &f);
            return Err(f);
        }
        record(app, src, None, Some(package), "chunk", &f);
        let message = state_message(&f.message);
        // The mod stops running: say so in its (serialized) state, not only in the log.
        if let Some(m) = app.world.resource_mut::<Mods>().mods.iter_mut().find(|m| m.package == package && m.src == src) {
            m.enabled = false;
            m.error = Some(message.clone());
        }
        let slot = Slot::Failed { generation, src: src.into(), message };
        diag(app).mod_chunks.insert(package.to_string(), chunk_info(src, &slot));
        vm.mod_chunks.insert(package.to_string(), slot);
        vm.host.apis.borrow_mut().remove(package);
        Err(f)
    };
    let (bytes, generation) = match source(app, src) {
        Source::Ready(b, g) => (b, g),
        Source::Pending => return Ok(ChunkState::Pending),
        Source::Failed(e) => {
            // Generation 0 while the asset never loaded: any later successful load differs.
            let g = generation_of(app, src);
            return fail(app, vm, g, Failure::new(ErrorKind::Load, format!("cannot load '{src}': {e}")));
        }
    };
    let budget = app.world.resource::<Settings>().budget();
    match vm.compile_mod(app, package, src, generation, &bytes, budget) {
        Ok(c) => {
            let slot = Slot::Ready(c.clone());
            diag(app).mod_chunks.insert(package.to_string(), chunk_info(src, &slot));
            vm.mod_chunks.insert(package.to_string(), slot);
            Ok(ChunkState::Ready(c))
        }
        Err(f) => fail(app, vm, generation, f),
    }
}

/// Compile every enabled mod's main script that is not compiled yet (in `Mods` order), before
/// any hook runs: `gv.import` then finds every mod's `api` whatever ran first, so a restored or
/// freshly loaded world behaves like one that kept running. Top-level code cannot touch the
/// world, so compiling all first changes no results.
pub(crate) fn ensure_mods(app: &mut App, vm: &mut ScriptVm) {
    let list: Vec<(String, String)> =
        app.world.resource::<Mods>().mods.iter().filter(|m| m.enabled).map(|m| (m.package.clone(), m.src.clone())).collect();
    for (package, src) in list {
        if faulted(app, vm) {
            return;
        }
        let _ = ensure_mod_chunk(app, vm, &package, &src);
    }
}

/// Hot reload: recompile chunks whose asset generation changed; re-enable scripts that the
/// engine disabled because of errors. Returns the sources that were recompiled successfully.
pub(crate) fn refresh(app: &mut App, vm: &mut ScriptVm, force: Option<&str>, force_all: bool) -> Vec<String> {
    let mut ok = Vec::new();
    if force_all {
        // script.reload {}: every script the engine disabled gets another chance (scripts whose
        // chunk is not compiled right now compile on their next hook). First, so a source that
        // still fails below disables its entities again with the new error.
        for (_, s) in app.world.store_mut::<Script>().iter_mut() {
            if s.error.is_some() {
                s.error = None;
                s.enabled = true;
            }
        }
    }
    // Mods first: recompiling a mod resets its package env (and the package's entity chunks).
    let mods: Vec<(String, String)> = app.world.resource::<Mods>().mods.iter().map(|m| (m.package.clone(), m.src.clone())).collect();
    for (package, src) in mods {
        let changed = match vm.mod_chunks.get(&package) {
            None => false,
            Some(Slot::Ready(c)) => *c.src != *src || generation_of(app, &src) != c.generation,
            // A failed mod is retried only when its source or asset generation changes, not on
            // every tick (each retry re-runs top-level code and logs the same error).
            Some(slot @ Slot::Failed { generation, .. }) => {
                let current = generation_of(app, &src);
                slot.src() != src || (current != 0 && current != *generation)
            }
        };
        if (changed || force_all || force == Some(src.as_str()))
            && let Ok(ChunkState::Ready(_)) = compile_mod_src(app, vm, &package, &src)
        {
            reenable_mod(app, &package);
            // The package env changed: entity scripts of the package that failed (e.g. on a
            // missing mod global) get another chance with the new env.
            reenable_package_entities(app, &package);
            ok.push(src);
        }
    }
    let srcs: Vec<(String, u64)> = vm.chunks.iter().map(|(s, slot)| (s.clone(), slot.generation())).collect();
    for (src, g) in srcs {
        let current = generation_of(app, &src);
        if (current != 0 && current != g) || force_all || force == Some(src.as_str()) {
            vm.chunks.remove(&src);
            if let ChunkState::Ready(_) = compile_entity_src(app, vm, &src) {
                reenable_entities(app, &src);
                ok.push(src);
            }
        }
    }
    if let Some(src) = force
        && !force_all
        && !vm.chunks.contains_key(src)
        && !ok.iter().any(|s| s == src)
        && let ChunkState::Ready(_) = compile_entity_src(app, vm, src)
    {
        reenable_entities(app, src);
        ok.push(src.to_string());
    }
    ok
}

fn reenable_entities(app: &mut App, src: &str) {
    for (_, s) in app.world.store_mut::<Script>().iter_mut() {
        if s.src == src && s.error.is_some() {
            s.error = None;
            s.enabled = true;
        }
    }
}
pub(crate) fn reenable_package_entities(app: &mut App, package: &str) {
    for (_, s) in app.world.store_mut::<Script>().iter_mut() {
        if s.error.is_some() && package_of(&s.src).is_ok_and(|p| p == package) {
            s.error = None;
            s.enabled = true;
        }
    }
}
fn reenable_mod(app: &mut App, package: &str) {
    for m in app.world.resource_mut::<Mods>().mods.iter_mut() {
        if m.package == package && m.error.is_some() {
            m.error = None;
            m.enabled = true;
        }
    }
}

// ------------------------------------------------------------------------------------------ hook calls

fn lua_err(e: mlua::Error) -> Failure {
    crate::vm::describe(&e)
}

/// Trampoline arguments: `(hook, who, src, vars, extra...)`.
fn hook_args(hook: &Function, who: Value, src: &mlua::LuaString, vars: Table, extra: Vec<Value>) -> MultiValue {
    let mut v = Vec::with_capacity(4 + extra.len());
    v.push(Value::Function(hook.clone()));
    v.push(who);
    v.push(Value::String(src.clone()));
    v.push(Value::Table(vars));
    v.extend(extra);
    MultiValue::from_vec(v)
}

/// `self.vars` as returned by the trampoline → JSON object.
fn read_vars(vm: &ScriptVm, v: Value) -> Result<Vars, Failure> {
    match v {
        Value::Nil => Ok(Vars::default()),
        Value::Table(_) => match to_json_with(&v, &vm.array_mt) {
            Ok(serde_json::Value::Object(m)) => Ok(Vars(m)),
            Ok(serde_json::Value::Array(a)) if a.is_empty() => Ok(Vars::default()),
            Ok(other) => {
                Err(Failure::new(ErrorKind::Vars, format!("self.vars must be a table with string keys, got JSON {}", short(&other))))
            }
            Err(e) => Err(Failure::new(ErrorKind::Vars, format!("self.vars cannot be stored: {e}"))),
        },
        other => Err(Failure::new(ErrorKind::Vars, format!("self.vars must be a table, got {}", other.type_name()))),
    }
}

fn short(v: &serde_json::Value) -> String {
    let s = v.to_string();
    if s.len() > 60 { format!("{}...", &s[..s.floor_char_boundary(60)]) } else { s }
}

/// Error text kept in serialized state (`script.Script.error`, `script.Mods`): heap addresses
/// (`table: 0x000000010a8c3f28` from `tostring` in an error message) differ between runs and
/// platforms, so they are masked to keep snapshots and hashes deterministic.
pub(crate) fn state_message(msg: &str) -> String {
    let b = msg.as_bytes();
    let mut out = String::with_capacity(msg.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'0' && i + 1 < b.len() && b[i + 1] == b'x' {
            let digits = b[i + 2..].iter().take_while(|c| c.is_ascii_hexdigit()).count();
            if digits >= 6 {
                out.push_str("0x?");
                i += 2 + digits;
                continue;
            }
        }
        let ch = msg[i..].chars().next().unwrap_or('?');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Run one entity hook (`self = {entity, src, vars}`); `self.vars` is written back on success.
/// On failure the entity's script is disabled and the error recorded. Returns false on failure.
pub(crate) fn run_entity_hook(
    app: &mut App,
    vm: &mut ScriptVm,
    e: Entity,
    chunk: &Rc<Chunk>,
    hook: &str,
    f: &Function,
    extra: Vec<Value>,
) -> bool {
    let budget = app.world.resource::<Settings>().budget();
    chunk.ran.set(true);
    let t0 = gv_core::perf::now();
    let result = (|| {
        let args = {
            let Some(s) = app.world.get::<Script>(e) else { return Err(Failure::new(ErrorKind::Runtime, "script component vanished")) };
            let vars = map_to_lua(&vm.lua, &s.vars.0, &vm.array_mt).map_err(lua_err)?;
            let who = Value::String(vm.lua.create_string(e.to_string()).map_err(lua_err)?);
            hook_args(f, who, &chunk.src_lua, vars, extra)
        };
        *vm.host.ctx.borrow_mut() = CallCtx { src: Some(chunk.src.clone()), entity: Some(e), package: None };
        let ret = vm.call_hook(app, HookKind::Entity, args, budget)?;
        let vars = read_vars(vm, ret)?;
        // Written only when the hook changed them: a script whose hook leaves its vars as they
        // were leaves the column's write version alone.
        let changed = app.world.get::<Script>(e).is_some_and(|s| s.src == *chunk.src && s.vars != vars);
        if changed && let Some(mut s) = app.world.get_mut::<Script>(e) {
            s.vars = vars;
        }
        Ok::<(), Failure>(())
    })();
    diag(app).record_hook(&chunk.src, hook, gv_core::perf::now() - t0);
    match result {
        Ok(()) => true,
        Err(fail) if fail.is_fault() => {
            fault(app, vm, &chunk.src, Some(e), None, hook, &fail);
            false
        }
        Err(fail) => {
            if let Some(mut s) = app.world.get_mut::<Script>(e)
                && s.src == *chunk.src
            {
                s.enabled = false;
                s.error = Some(state_message(&fail.message));
            }
            record(app, &chunk.src, Some(e), None, hook, &fail);
            false
        }
    }
}

/// Run one mod hook (`self = {package, src, vars}`, state in the `script.Mods` resource).
fn run_mod_hook(app: &mut App, vm: &mut ScriptVm, package: &str, chunk: &Rc<Chunk>, hook: &str, f: &Function, extra: Vec<Value>) -> bool {
    let budget = app.world.resource::<Settings>().budget();
    chunk.ran.set(true);
    let t0 = gv_core::perf::now();
    let result = (|| {
        let args = {
            let mods = app.world.resource::<Mods>();
            let Some(m) = mods.mods.iter().find(|m| m.package == package) else {
                return Err(Failure::new(ErrorKind::Runtime, format!("mod '{package}' vanished")));
            };
            let vars = map_to_lua(&vm.lua, &m.vars.0, &vm.array_mt).map_err(lua_err)?;
            let who = Value::String(vm.lua.create_string(package).map_err(lua_err)?);
            hook_args(f, who, &chunk.src_lua, vars, extra)
        };
        *vm.host.ctx.borrow_mut() = CallCtx { src: Some(chunk.src.clone()), entity: None, package: Some(package.into()) };
        let ret = vm.call_hook(app, HookKind::Mod, args, budget)?;
        let vars = read_vars(vm, ret)?;
        if let Some(m) = app.world.resource_mut::<Mods>().mods.iter_mut().find(|m| m.package == package && m.src == *chunk.src) {
            m.vars = vars;
        }
        Ok::<(), Failure>(())
    })();
    diag(app).record_hook(&chunk.src, hook, gv_core::perf::now() - t0);
    match result {
        Ok(()) => true,
        Err(fail) if fail.is_fault() => {
            fault(app, vm, &chunk.src, None, Some(package), hook, &fail);
            false
        }
        Err(fail) => {
            if let Some(m) = app.world.resource_mut::<Mods>().mods.iter_mut().find(|m| m.package == package) {
                m.enabled = false;
                m.error = Some(state_message(&fail.message));
            }
            record(app, &chunk.src, None, Some(package), hook, &fail);
            false
        }
    }
}

/// Run `on_spawn` once. `started` is set first (so on_spawn never runs twice), and cleared again
/// when on_spawn fails: the script is disabled then, and re-enabling it (script.reload after a
/// fix) runs the fixed on_spawn before any on_tick.
fn ensure_started(app: &mut App, vm: &mut ScriptVm, e: Entity, chunk: &Rc<Chunk>) -> bool {
    {
        // Read first: a script that started long ago is not written again (the column's write
        // version stays as it is while nothing changes).
        match app.world.get::<Script>(e).map(|s| s.started) {
            None => return false,
            Some(true) => return true,
            Some(false) => {}
        }
        let Some(mut s) = app.world.get_mut::<Script>(e) else { return false };
        s.started = true;
    }
    let ok = match &chunk.on_spawn {
        Some(f) => run_entity_hook(app, vm, e, chunk, "on_spawn", &f.clone(), Vec::new()),
        None => true,
    };
    if !ok
        && let Some(mut s) = app.world.get_mut::<Script>(e)
        && s.src == *chunk.src
    {
        s.started = false;
    }
    ok
}

/// Chunk of an entity's enabled script (compiling on demand). An entity whose script cannot be
/// compiled is disabled with the compile error (so `script.Script.error` says why it does
/// nothing); fixing the file (hot reload or script.reload) re-enables it.
fn entity_chunk(app: &mut App, vm: &mut ScriptVm, e: Entity) -> Option<Rc<Chunk>> {
    let src = {
        let s = app.world.get::<Script>(e)?;
        if !s.enabled {
            return None;
        }
        if let Some(Slot::Ready(c)) = vm.chunks.get(s.src.as_str()) {
            return Some(c.clone());
        }
        s.src.clone()
    };
    match ensure_chunk(app, vm, &src) {
        ChunkState::Ready(c) => Some(c),
        ChunkState::Failed => {
            if let Some(Slot::Failed { message, .. }) = vm.chunks.get(&src)
                && let Some(mut s) = app.world.get_mut::<Script>(e)
            {
                s.enabled = false;
                s.error = Some(message.clone());
            }
            None
        }
        ChunkState::Pending => None,
    }
}

/// Did a hook change a top-level local (see [`ScriptVm::check_upvalues`])? Checks the chunks
/// that ran since the last check (and the mod chunks of their packages, whose functions they can
/// call), or every chunk with `all`. A chunk that did is failed like a compile error: its
/// entities (or its mod) are disabled with the reason, and it is retried only after a fix.
/// Called at the end of each script system and after script.eval/signal, so a snapshot (always
/// taken between ticks) never captures hidden state.
pub(crate) fn check_upvalues(app: &mut App, vm: &mut ScriptVm, all: bool) {
    let mut pkgs = std::collections::BTreeSet::new();
    let mut bad: Vec<(String, u64, Failure)> = Vec::new();
    for (src, slot) in &vm.chunks {
        if let Slot::Ready(c) = slot
            && (c.ran.replace(false) || all)
        {
            pkgs.insert(c.package.clone());
            if let Some(f) = vm.check_upvalues(c) {
                bad.push((src.clone(), c.generation, f));
            }
        }
    }
    let mut bad_mods: Vec<(String, String, u64, Failure)> = Vec::new();
    for (pkg, slot) in &vm.mod_chunks {
        if let Slot::Ready(c) = slot
            && (c.ran.replace(false) | pkgs.contains(pkg) | all)
            && let Some(f) = vm.check_upvalues(c)
        {
            bad_mods.push((pkg.clone(), c.src.to_string(), c.generation, f));
        }
    }
    for (src, generation, f) in bad {
        fail_chunk(app, vm, &src, generation, f);
    }
    for (pkg, src, generation, f) in bad_mods {
        record(app, &src, None, Some(&pkg), "chunk", &f);
        let message = state_message(&f.message);
        if let Some(m) = app.world.resource_mut::<Mods>().mods.iter_mut().find(|m| m.package == pkg && m.src == src) {
            m.enabled = false;
            m.error = Some(message.clone());
        }
        let slot = Slot::Failed { generation, src: src.as_str().into(), message };
        diag(app).mod_chunks.insert(pkg.clone(), chunk_info(&src, &slot));
        vm.mod_chunks.insert(pkg, slot);
    }
}

/// PostRestore: the restored state may differ in everything the VM caches (mods loaded or not,
/// chunks compiled after the snapshot, top-level locals). Drop it all so scripts recompile on
/// next use exactly as in a fresh engine that loads the same save.
pub(crate) fn restore_system(app: &mut App) {
    with_vm(app, |app, vm| {
        vm.reset_all();
        let mut d = diag(app);
        d.chunks.clear();
        d.mod_chunks.clear();
        d.warned_pending.clear();
    });
}

// ------------------------------------------------------------------------------------------ systems

/// Tick 100: mods (`on_load` once, `on_tick`), then entity scripts (`on_spawn` once, `on_tick`).
pub(crate) fn tick_system(app: &mut App) {
    if app.world.store::<Script>().is_empty() && app.world.resource::<Mods>().mods.is_empty() {
        return;
    }
    with_vm(app, |app, vm| {
        begin_entry(vm);
        if faulted(app, vm) {
            return;
        }
        refresh(app, vm, None, false);
        ensure_mods(app, vm);
        let dt = app.world.resource::<Time>().dt as f64;
        run_mods_tick(app, vm, dt);
        let ents: Vec<Entity> = app.world.store::<Script>().entities().to_vec();
        for e in ents {
            if faulted(app, vm) {
                break;
            }
            let Some(chunk) = entity_chunk(app, vm, e) else { continue };
            if !ensure_started(app, vm, e, &chunk) {
                continue;
            }
            if let Some(f) = &chunk.on_tick {
                run_entity_hook(app, vm, e, &chunk, "on_tick", &f.clone(), vec![Value::Number(dt)]);
            }
        }
        check_upvalues(app, vm, false);
        diag(app).used_memory = vm.lua.used_memory();
    });
}

fn run_mods_tick(app: &mut App, vm: &mut ScriptVm, dt: f64) {
    let list: Vec<(String, String, bool, bool)> =
        app.world.resource::<Mods>().mods.iter().map(|m| (m.package.clone(), m.src.clone(), m.enabled, m.loaded)).collect();
    for (package, src, enabled, loaded) in list {
        if !enabled || faulted(app, vm) {
            continue;
        }
        let ChunkState::Ready(chunk) = ensure_mod_chunk(app, vm, &package, &src) else { continue };
        if !loaded {
            if let Some(m) = app.world.resource_mut::<Mods>().mods.iter_mut().find(|m| m.package == package) {
                m.loaded = true;
            }
            if let Some(f) = &chunk.on_load
                && !run_mod_hook(app, vm, &package, &chunk, "on_load", &f.clone(), Vec::new())
            {
                // Run the (fixed) on_load again once the mod is re-enabled.
                if let Some(m) = app.world.resource_mut::<Mods>().mods.iter_mut().find(|m| m.package == package) {
                    m.loaded = false;
                }
                continue;
            }
        }
        if let Some(f) = &chunk.on_tick {
            run_mod_hook(app, vm, &package, &chunk, "on_tick", &f.clone(), vec![Value::Number(dt)]);
        }
    }
}

/// One entity's script hears a signal: its `on_<name>` (else `on_signal`), started first.
fn hear(app: &mut App, vm: &mut ScriptVm, e: Entity, name: &str, data: &serde_json::Value) {
    if let Some(chunk) = entity_chunk(app, vm, e)
        && ensure_started(app, vm, e, &chunk)
    {
        let data = json_to_lua(&vm.lua, data, &vm.array_mt).unwrap_or(Value::Nil);
        if let Some(f) = chunk.named(name) {
            run_entity_hook(app, vm, e, &chunk, &format!("on_{name}"), &f, vec![data]);
        } else if let Some(f) = &chunk.on_signal {
            let name = vm.lua.create_string(name).map(Value::String).unwrap_or(Value::Nil);
            run_entity_hook(app, vm, e, &chunk, "on_signal", &f.clone(), vec![name, data]);
        }
    }
}

/// Deliver one signal: the target entity's `on_<name>` (else `on_signal`), then the extra
/// receivers the app's relay names (crate::relay; the data plus `member`, in entity order), then
/// every mod's `on_signal(self, entity, name, data)`.
pub(crate) fn dispatch(app: &mut App, vm: &mut ScriptVm, sig: &Signal) {
    hear(app, vm, sig.entity, &sig.name, &sig.data);
    let members = crate::relay::receivers(app, sig);
    if !members.is_empty() {
        let data = crate::relay::with_member(&sig.data, sig.entity);
        for e in members {
            if faulted(app, vm) {
                return;
            }
            hear(app, vm, e, &sig.name, &data);
        }
    }
    let mods: Vec<(String, String)> =
        app.world.resource::<Mods>().mods.iter().filter(|m| m.enabled && m.loaded).map(|m| (m.package.clone(), m.src.clone())).collect();
    for (package, src) in mods {
        if faulted(app, vm) {
            break;
        }
        let ChunkState::Ready(chunk) = ensure_mod_chunk(app, vm, &package, &src) else { continue };
        let Some(f) = chunk.on_signal.clone() else { continue };
        let lua = &vm.lua;
        let args = (|| -> mlua::Result<Vec<Value>> {
            Ok(vec![
                Value::String(lua.create_string(sig.entity.to_string())?),
                Value::String(lua.create_string(&*sig.name)?),
                json_to_lua(lua, &sig.data, &vm.array_mt)?,
            ])
        })();
        if let Ok(args) = args {
            run_mod_hook(app, vm, &package, &chunk, "on_signal", &f, args);
        }
    }
}

/// Deliver queued signals from index `from`, including signals sent while delivering, for at
/// most `script.Settings.max_signal_rounds` rounds (depth) and `ScriptPlugin::max_signals_per_tick`
/// deliveries (breadth: a handler that re-sends k signals would otherwise make k^rounds hook
/// calls in one tick). Returns the number delivered.
pub(crate) fn deliver_signals(app: &mut App, vm: &mut ScriptVm, from: usize) -> usize {
    let max_rounds = app.world.resource::<Settings>().rounds();
    let cap = vm.max_signals_per_tick;
    let mut next = from;
    let mut round = 0;
    let mut delivered = 0;
    loop {
        // One round: the signals queued before it started (later ones form the next round).
        let end = app.events::<Signal>().len();
        if end <= next {
            break;
        }
        if round >= max_rounds || delivered >= cap {
            let n = end - next;
            let (name, entity) = {
                let q = app.events::<Signal>();
                (q[next].name.to_string(), q[next].entity)
            };
            diag(app).dropped_signals += n as u64;
            log::warn!(target: "script", "signal cascade exceeded {}; {n} signal(s) (first: '{name}' to {entity}) not delivered to scripts this tick",
                if round >= max_rounds { format!("script.Settings.max_signal_rounds = {max_rounds}") } else { format!("ScriptPlugin.max_signals_per_tick = {cap}") });
            break;
        }
        while next < end && delivered < cap {
            if faulted(app, vm) {
                return delivered;
            }
            let sig = app.events::<Signal>()[next].clone();
            next += 1;
            dispatch(app, vm, &sig);
            delivered += 1;
        }
        round += 1;
    }
    delivered
}

/// PostTick 900: deliver this tick's signals to scripts.
pub(crate) fn signal_system(app: &mut App) {
    if app.events::<Signal>().is_empty() {
        return;
    }
    if app.world.store::<Script>().is_empty() && app.world.resource::<Mods>().mods.is_empty() {
        return;
    }
    with_vm(app, |app, vm| {
        begin_entry(vm);
        if faulted(app, vm) {
            return;
        }
        ensure_mods(app, vm);
        deliver_signals(app, vm, 0);
        check_upvalues(app, vm, false);
    });
}

/// Outside a tick (script.eval, script.signal): deliver signals queued since `before`, then remove
/// them so event queues stay empty between ticks.
pub(crate) fn flush_outside_tick(app: &mut App, vm: &mut ScriptVm, before: usize) -> usize {
    if app.running_stage().is_some() {
        return 0; // inside a tick the PostTick dispatcher delivers them
    }
    ensure_mods(app, vm);
    let n = deliver_signals(app, vm, before);
    app.events_mut::<Signal>().0.truncate(before);
    check_upvalues(app, vm, false);
    n
}

/// The "script" prefetcher ([`App::add_prefetch`]): request every script source (entity
/// scripts and mods) with Critical priority, so the loading gate holds ticks until they are
/// ready (IO timing never changes results). Runs before API ticks, after every tick of a batch,
/// after restores and in engine frames; nothing is re-read once loaded (or failed).
pub(crate) fn prefetch(app: &App) {
    let scripts = app.world.store::<Script>();
    let mods = app.world.resource::<Mods>();
    if scripts.is_empty() && mods.mods.is_empty() {
        return;
    }
    let mut srcs: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for (_, s) in scripts.iter() {
        srcs.insert(&s.src);
    }
    for m in &mods.mods {
        srcs.insert(&m.src);
    }
    let Some(mut assets) = app.world.runtime_mut::<Assets>() else { return };
    for s in srcs {
        let _ = assets.request(s, Priority::Critical);
    }
}
