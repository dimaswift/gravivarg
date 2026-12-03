//! Systems: hook dispatch for entity scripts and mods, signal delivery, source prefetch, hot
//! reload. Everything here runs with the VM checked out of the world ([`with_vm`]).
use crate::{
    bindings::{json_to_lua, map_to_lua, to_json_with},
    component::{Mods, Script, Settings, Vars},
    diag::{ChunkInfo, ErrorKind, ScriptDiag, ScriptError},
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
    let tick = app.world.tick;
    diag(app).push(ScriptError {
        seq: 0,
        tick,
        kind: f.kind,
        src: src.to_string(),
        entity,
        package: package.map(String::from),
        hook: hook.to_string(),
        message: f.message.clone(),
        traceback: f.traceback.clone(),
        hint: f.hint.clone(),
    });
}

fn chunk_info(src: &str, slot: &Slot, err: Option<&Failure>) -> ChunkInfo {
    match slot {
        Slot::Ready(c) => ChunkInfo { src: src.into(), generation: c.generation, status: "ok", hooks: c.hook_names(), error: None },
        Slot::Failed { generation } => ChunkInfo {
            src: src.into(),
            generation: *generation,
            status: "error",
            hooks: Vec::new(),
            error: err.map(|f| f.message.clone()),
        },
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
            let g = generation_of(app, src).max(1);
            return fail_chunk(app, vm, src, g, Failure::new(ErrorKind::Load, format!("cannot load '{src}': {e}")));
        }
    };
    let budget = app.world.resource::<Settings>().hook_budget;
    match vm.compile_entity_script(app, src, &package, generation, &bytes, budget) {
        Ok(c) => {
            let slot = Slot::Ready(c.clone());
            diag(app).chunks.insert(src.to_string(), chunk_info(src, &slot, None));
            vm.chunks.insert(src.to_string(), slot);
            ChunkState::Ready(c)
        }
        Err(f) => fail_chunk(app, vm, src, generation, f),
    }
}

fn fail_chunk(app: &mut App, vm: &mut ScriptVm, src: &str, generation: u64, f: Failure) -> ChunkState {
    record(app, src, None, None, "chunk", &f);
    let slot = Slot::Failed { generation };
    diag(app).chunks.insert(src.to_string(), chunk_info(src, &slot, Some(&f)));
    vm.chunks.insert(src.to_string(), slot);
    ChunkState::Failed
}

/// Compiled main chunk of a mod.
fn ensure_mod_chunk(app: &mut App, vm: &mut ScriptVm, package: &str, src: &str) -> ChunkState {
    match vm.mod_chunks.get(package) {
        Some(Slot::Ready(c)) if &*c.src == src => return ChunkState::Ready(c.clone()),
        Some(Slot::Failed { .. }) => return ChunkState::Failed,
        _ => {}
    }
    compile_mod_src(app, vm, package, src).unwrap_or(ChunkState::Failed)
}

/// (Re)compile a mod main script. `Err` carries the failure (already recorded).
pub(crate) fn compile_mod_src(app: &mut App, vm: &mut ScriptVm, package: &str, src: &str) -> Result<ChunkState, Failure> {
    let fail = |app: &mut App, vm: &mut ScriptVm, generation: u64, f: Failure| {
        record(app, src, None, Some(package), "chunk", &f);
        let slot = Slot::Failed { generation };
        diag(app).mod_chunks.insert(package.to_string(), chunk_info(src, &slot, Some(&f)));
        vm.mod_chunks.insert(package.to_string(), slot);
        Err(f)
    };
    let (bytes, generation) = match source(app, src) {
        Source::Ready(b, g) => (b, g),
        Source::Pending => return Ok(ChunkState::Pending),
        Source::Failed(e) => {
            let g = generation_of(app, src).max(1);
            return fail(app, vm, g, Failure::new(ErrorKind::Load, format!("cannot load '{src}': {e}")));
        }
    };
    let budget = app.world.resource::<Settings>().hook_budget;
    match vm.compile_mod(app, package, src, generation, &bytes, budget) {
        Ok(c) => {
            let slot = Slot::Ready(c.clone());
            diag(app).mod_chunks.insert(package.to_string(), chunk_info(src, &slot, None));
            vm.mod_chunks.insert(package.to_string(), slot);
            Ok(ChunkState::Ready(c))
        }
        Err(f) => fail(app, vm, generation, f),
    }
}

/// Hot reload: recompile chunks whose asset generation changed; re-enable scripts that the
/// engine disabled because of errors. Returns the sources that were recompiled successfully.
pub(crate) fn refresh(app: &mut App, vm: &mut ScriptVm, force: Option<&str>, force_all: bool) -> Vec<String> {
    let mut ok = Vec::new();
    // Mods first: recompiling a mod resets its package env (and the package's entity chunks).
    let mods: Vec<(String, String)> = app.world.resource::<Mods>().mods.iter().map(|m| (m.package.clone(), m.src.clone())).collect();
    for (package, src) in mods {
        let known = vm.mod_chunks.get(&package).map(|s| (s.generation(), matches!(s, Slot::Ready(c) if *c.src == *src)));
        let changed = match known {
            None => false,
            Some((g, same_src)) => !same_src || generation_of(app, &src) != g,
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
    if force_all {
        // script.reload {}: every script the engine disabled gets another chance (scripts whose
        // chunk is not compiled right now compile on their next hook).
        for (_, s) in app.world.store_mut::<Script>().iter_mut() {
            if s.error.is_some() {
                s.error = None;
                s.enabled = true;
            }
        }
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
    let budget = app.world.resource::<Settings>().hook_budget;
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
        if let Some(mut s) = app.world.get_mut::<Script>(e)
            && s.src == *chunk.src
        {
            s.vars = vars;
        }
        Ok::<(), Failure>(())
    })();
    diag(app).record_hook(&chunk.src, hook, gv_core::perf::now() - t0);
    match result {
        Ok(()) => true,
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
    let budget = app.world.resource::<Settings>().hook_budget;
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

/// Run `on_spawn` once (marks `started` first so a failing on_spawn is not retried).
fn ensure_started(app: &mut App, vm: &mut ScriptVm, e: Entity, chunk: &Rc<Chunk>) -> bool {
    {
        let Some(mut s) = app.world.get_mut::<Script>(e) else { return false };
        if s.started {
            return true;
        }
        s.started = true;
    }
    match &chunk.on_spawn {
        Some(f) => run_entity_hook(app, vm, e, chunk, "on_spawn", &f.clone(), Vec::new()),
        None => true,
    }
}

/// Chunk of an entity's enabled script (compiling on demand).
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
        _ => None,
    }
}

// ------------------------------------------------------------------------------------------ systems

/// Tick 100: mods (`on_load` once, `on_tick`), then entity scripts (`on_spawn` once, `on_tick`).
pub(crate) fn tick_system(app: &mut App) {
    if app.world.store::<Script>().is_empty() && app.world.resource::<Mods>().mods.is_empty() {
        return;
    }
    with_vm(app, |app, vm| {
        refresh(app, vm, None, false);
        let dt = app.world.resource::<Time>().dt as f64;
        run_mods_tick(app, vm, dt);
        let ents: Vec<Entity> = app.world.store::<Script>().entities().to_vec();
        for e in ents {
            let Some(chunk) = entity_chunk(app, vm, e) else { continue };
            if !ensure_started(app, vm, e, &chunk) {
                continue;
            }
            if let Some(f) = &chunk.on_tick {
                run_entity_hook(app, vm, e, &chunk, "on_tick", &f.clone(), vec![Value::Number(dt)]);
            }
        }
        diag(app).used_memory = vm.lua.used_memory();
    });
}

fn run_mods_tick(app: &mut App, vm: &mut ScriptVm, dt: f64) {
    let list: Vec<(String, String, bool, bool)> =
        app.world.resource::<Mods>().mods.iter().map(|m| (m.package.clone(), m.src.clone(), m.enabled, m.loaded)).collect();
    for (package, src, enabled, loaded) in list {
        if !enabled {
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
                continue;
            }
        }
        if let Some(f) = &chunk.on_tick {
            run_mod_hook(app, vm, &package, &chunk, "on_tick", &f.clone(), vec![Value::Number(dt)]);
        }
    }
}

/// Deliver one signal: the target entity's `on_<name>` (else `on_signal`), then every mod's
/// `on_signal(self, entity, name, data)`.
pub(crate) fn dispatch(app: &mut App, vm: &mut ScriptVm, sig: &Signal) {
    if let Some(chunk) = entity_chunk(app, vm, sig.entity)
        && ensure_started(app, vm, sig.entity, &chunk)
    {
        let data = json_to_lua(&vm.lua, &sig.data, &vm.array_mt).unwrap_or(Value::Nil);
        if let Some(f) = chunk.named(&sig.name) {
            run_entity_hook(app, vm, sig.entity, &chunk, &format!("on_{}", sig.name), &f, vec![data]);
        } else if let Some(f) = &chunk.on_signal {
            let name = vm.lua.create_string(&*sig.name).map(Value::String).unwrap_or(Value::Nil);
            run_entity_hook(app, vm, sig.entity, &chunk, "on_signal", &f.clone(), vec![name, data]);
        }
    }
    let mods: Vec<(String, String)> =
        app.world.resource::<Mods>().mods.iter().filter(|m| m.enabled && m.loaded).map(|m| (m.package.clone(), m.src.clone())).collect();
    for (package, src) in mods {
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
/// most `script.Settings.max_signal_rounds` rounds. Returns the number delivered.
pub(crate) fn deliver_signals(app: &mut App, vm: &mut ScriptVm, from: usize) -> usize {
    let max_rounds = app.world.resource::<Settings>().max_signal_rounds;
    let mut done = from;
    let mut round = 0;
    let mut delivered = 0;
    loop {
        let pending: Vec<Signal> = {
            let q = app.events::<Signal>();
            if q.len() <= done {
                break;
            }
            q[done..].to_vec()
        };
        if round >= max_rounds {
            let n = pending.len();
            diag(app).dropped_signals += n as u64;
            log::warn!(target: "script", "signal cascade exceeded script.Settings.max_signal_rounds = {max_rounds}; {n} signal(s) (first: '{}' to {}) not delivered to scripts this tick",
                pending[0].name, pending[0].entity);
            break;
        }
        done += pending.len();
        for sig in &pending {
            dispatch(app, vm, sig);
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
        deliver_signals(app, vm, 0);
    });
}

/// Outside a tick (script.eval, script.signal): deliver signals queued since `before`, then remove
/// them so event queues stay empty between ticks.
pub(crate) fn flush_outside_tick(app: &mut App, vm: &mut ScriptVm, before: usize) -> usize {
    if app.running_stage().is_some() {
        return 0; // inside a tick the PostTick dispatcher delivers them
    }
    let n = deliver_signals(app, vm, before);
    app.events_mut::<Signal>().0.truncate(before);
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
