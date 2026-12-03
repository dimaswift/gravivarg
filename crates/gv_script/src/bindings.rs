//! The `gv` table: scripts' view of the engine. `gv.call` is the same API agents use (scriptable
//! methods only); the other functions are fast paths that skip JSON where possible.
//!
//! Entities are strings like `"3v0"` (a table with an `entity` field, e.g. `self`, works too).
//! Components are read/written by NAME through the reflection registry.
use crate::{
    math,
    vm::{Host, Mode},
};
use gv_core::{ApiError, App, Entity, ReflectError, Rng, Signal, Time};
use mlua::{Lua, LuaSerdeExt, Result as LuaResult, Table, Value, Variadic};
use serde_json::Value as Json;
use std::{borrow::Cow, rc::Rc};

pub(crate) fn ser_opts() -> mlua::serde::SerializeOptions {
    // JSON null → nil (a truthy null sentinel surprises scripts); arrays keep a marker metatable so
    // empty arrays round-trip as arrays.
    mlua::serde::SerializeOptions::new().serialize_none_to_null(false).serialize_unit_to_null(false).set_array_metatable(true)
}
/// Options for typed targets (`gv.set` straight into a component): the target type drives the
/// shape, so these only matter for untyped fields. Keys are visited in sorted order so results
/// never depend on Lua's internal table layout.
pub(crate) fn de_opts() -> mlua::serde::DeserializeOptions {
    mlua::serde::DeserializeOptions::new().detect_mixed_tables(true).sort_keys(true)
}

/// Rust → Lua through serde.
pub(crate) fn to_lua<T: serde::Serialize + ?Sized>(lua: &Lua, v: &T) -> LuaResult<Value> {
    lua.to_value_with(v, ser_opts())
}

/// Deepest table nesting stored as JSON (also stops cycles).
const MAX_DEPTH: u32 = 64;

/// Lua → JSON (vars, gv.call params, signal data, eval results).
///
/// - `{}` is an object unless it carries the array marker (it came from a JSON array);
/// - keys 1..n (gaps allowed when at most half the slots are empty) make an array;
/// - string keys make an object (sorted); mixing both, or other key types, is an error;
/// - integral numbers are stored as integers; NaN/±inf become null (JSON has no such numbers);
/// - functions, threads, userdata and buffers cannot be stored (error names the type).
pub(crate) fn to_json(lua: &Lua, v: Value) -> LuaResult<Json> {
    json_of(&v, &lua.array_metatable(), 0)
}
/// [`to_json`] with the array marker metatable already at hand (hot path).
pub(crate) fn to_json_with(v: &Value, array_mt: &Table) -> LuaResult<Json> {
    json_of(v, array_mt, 0)
}

/// JSON → Lua without serde (hot path: vars, signal data). Arrays get the array marker
/// metatable (so `[]` stays an array), null becomes nil.
pub(crate) fn json_to_lua(lua: &Lua, v: &Json, array_mt: &Table) -> LuaResult<Value> {
    Ok(match v {
        Json::Null => Value::Nil,
        Json::Bool(b) => Value::Boolean(*b),
        Json::Number(n) => Value::Number(n.as_f64().unwrap_or(0.0)),
        Json::String(s) => Value::String(lua.create_string(s)?),
        Json::Array(a) => {
            let t = lua.create_table_with_capacity(a.len(), 0)?;
            for (i, x) in a.iter().enumerate() {
                t.raw_set(i + 1, json_to_lua(lua, x, array_mt)?)?;
            }
            t.set_metatable(Some(array_mt.clone()))?;
            Value::Table(t)
        }
        Json::Object(m) => Value::Table(map_to_lua(lua, m, array_mt)?),
    })
}
/// A JSON object (e.g. `Vars`) → Lua table.
pub(crate) fn map_to_lua(lua: &Lua, m: &serde_json::Map<String, Json>, array_mt: &Table) -> LuaResult<Table> {
    let t = lua.create_table_with_capacity(0, m.len())?;
    for (k, x) in m {
        t.raw_set(k.as_str(), json_to_lua(lua, x, array_mt)?)?;
    }
    Ok(t)
}

fn json_number(n: f64) -> Json {
    if n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 && !(n == 0.0 && n.is_sign_negative()) {
        Json::from(n as i64)
    } else {
        serde_json::Number::from_f64(n).map_or(Json::Null, Json::Number)
    }
}

fn json_of(v: &Value, array_mt: &Table, depth: u32) -> LuaResult<Json> {
    Ok(match v {
        Value::Nil => Json::Null,
        Value::Boolean(b) => Json::Bool(*b),
        Value::LightUserData(p) if p.0.is_null() => Json::Null, // gv.null
        Value::Integer(i) => json_number(*i as f64),
        Value::Number(n) => json_number(*n),
        Value::String(s) => Json::String(s.to_str().map_err(|_| rt("string is not valid UTF-8 (JSON strings must be)"))?.to_string()),
        Value::Vector(v) => serde_json::json!([json_number(v.x() as f64), json_number(v.y() as f64), json_number(v.z() as f64)]),
        Value::Table(t) => json_of_table(t, array_mt, depth)?,
        other => return Err(rt(format!("a {} cannot be stored as JSON", other.type_name()))),
    })
}

fn json_of_table(t: &Table, array_mt: &Table, depth: u32) -> LuaResult<Json> {
    if depth >= MAX_DEPTH {
        return Err(rt(format!("tables nested deeper than {MAX_DEPTH} levels (a cycle?) cannot be stored as JSON")));
    }
    let mut items: Vec<(usize, Json)> = Vec::new();
    let mut fields: std::collections::BTreeMap<String, Json> = std::collections::BTreeMap::new();
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair?;
        // (mlua::Integer is i64 natively and i32 in wasm: compare as f64.)
        let index = match &k {
            Value::Integer(i) => Some(*i as f64),
            Value::Number(n) => Some(*n),
            _ => None,
        }
        .filter(|n| *n >= 1.0 && n.fract() == 0.0 && *n <= i32::MAX as f64)
        .map(|n| n as usize);
        let jv = json_of(&v, array_mt, depth + 1)?;
        match (index, &k) {
            (Some(i), _) => items.push((i, jv)),
            (None, Value::String(s)) => {
                fields.insert(s.to_str().map_err(|_| rt("table key is not valid UTF-8"))?.to_string(), jv);
            }
            (None, other) => {
                let shown = match other {
                    Value::Integer(i) => i.to_string(),
                    Value::Number(n) => n.to_string(),
                    o => format!("of type {}", o.type_name()),
                };
                return Err(rt(format!("table key {shown} cannot be stored as JSON (use string keys, or 1..n for arrays)")));
            }
        }
    }
    match (items.is_empty(), fields.is_empty()) {
        (true, true) if t.metatable().is_some_and(|m| m == *array_mt) => Ok(Json::Array(Vec::new())),
        (true, _) => Ok(Json::Object(fields.into_iter().collect())),
        (false, true) => {
            let len = items.iter().map(|(i, _)| *i).max().unwrap_or(0);
            if len > 2 * items.len() + 8 {
                return Err(rt(format!(
                    "sparse array ({} items, largest index {len}) cannot be stored as JSON; use string keys",
                    items.len()
                )));
            }
            let mut arr = vec![Json::Null; len];
            for (i, v) in items {
                arr[i - 1] = v;
            }
            Ok(Json::Array(arr))
        }
        (false, false) => Err(rt(format!(
            "table mixes array items (1..n) and string keys (e.g. '{}'): JSON cannot hold both; split it into two tables",
            fields.keys().next().map(String::as_str).unwrap_or("")
        ))),
    }
}

fn rt(msg: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(msg.into())
}

/// `ApiError` → one line: `[code] message (hint: ...) (did you mean: ...)`.
pub(crate) fn api_err_line(e: &ApiError) -> String {
    let mut s = e.to_string();
    if let Some(sim) = e.data.get("similar").and_then(Json::as_array).filter(|a| !a.is_empty()) {
        let names: Vec<&str> = sim.iter().filter_map(Json::as_str).collect();
        s.push_str(&format!(" (did you mean: {})", names.join(", ")));
    }
    s
}

fn reflect_err(what: &str, e: ReflectError) -> mlua::Error {
    rt(format!("{what}: {}", api_err_line(&ApiError::from(e))))
}

/// Entity argument: "3v0" or a table with an `entity` field (`self`).
pub(crate) fn entity_arg(v: &Value, what: &str) -> LuaResult<Entity> {
    match v {
        Value::String(s) => {
            let s = s.to_str()?;
            s.parse::<Entity>().map_err(|e| rt(format!("{what}: {e}")))
        }
        Value::Table(t) => match t.raw_get::<Value>("entity")? {
            Value::String(s) => s.to_str()?.parse::<Entity>().map_err(|e| rt(format!("{what}: {e}"))),
            _ => Err(rt(format!("{what}: expected an entity string like '3v0' (or self), got a table without 'entity'"))),
        },
        other => Err(rt(format!("{what}: expected an entity string like '3v0', got {}", other.type_name()))),
    }
}

/// Call an API method on behalf of a script (scriptable methods only).
pub(crate) fn call_api(app: &mut App, method: &str, params: Json, read_only: bool) -> Result<Json, ApiError> {
    if method == "rpc.batch" {
        return Err(ApiError::unsupported("rpc.batch is not available to scripts").hint("call the methods one by one with gv.call"));
    }
    if let Some(info) = app.api.info(method) {
        if !info.scriptable {
            return Err(ApiError::bad_state(format!("'{method}' is control-plane only (not callable from scripts)"))
                .hint("scripts run inside a tick; stepping, snapshots and eval belong to the agent/control plane"));
        }
        if read_only && info.mutates {
            return Err(ApiError::bad_state(format!("'{method}' changes the world and cannot run from a script's top-level code"))
                .hint("top-level code runs again after restore/reload; call it from on_spawn/on_load/on_tick"));
        }
    }
    if read_only { app.call_read_only(method, params) } else { app.call(method, params) }
}

fn mutation_ok(host: &Host, what: &str) -> LuaResult<()> {
    host.check_mutation(what)
}

/// Install `gv`, `print`, `math.random` and `math.randomseed` into the (not yet sandboxed) globals.
pub(crate) fn install(lua: &Lua, g: &Table, host: Rc<Host>) -> LuaResult<()> {
    let gv = lua.create_table()?;

    // ---------------------------------------------------------------- gv.call / gv.try_call
    let h = host.clone();
    gv.raw_set(
        "call",
        lua.create_function(move |lua, (method, params): (String, Option<Value>)| {
            let params = match params {
                Some(v) => to_json(lua, v).map_err(|e| rt(format!("gv.call('{method}'): params: {e}")))?,
                None => Json::Null,
            };
            let ro = h.mode.get() == Mode::Load;
            let r = h.with_app("gv.call", |app| call_api(app, &method, params, ro))?;
            match r {
                Ok(v) => to_lua(lua, &v),
                Err(e) => Err(rt(format!("gv.call('{method}'): {}", api_err_line(&e)))),
            }
        })?,
    )?;
    let h = host.clone();
    gv.raw_set(
        "try_call",
        lua.create_function(move |lua, (method, params): (String, Option<Value>)| {
            let params = match params {
                Some(v) => to_json(lua, v).map_err(|e| rt(format!("gv.try_call('{method}'): params: {e}")))?,
                None => Json::Null,
            };
            let ro = h.mode.get() == Mode::Load;
            let r = h.with_app("gv.try_call", |app| call_api(app, &method, params, ro))?;
            match r {
                Ok(v) => Ok((to_lua(lua, &v)?, Value::Nil)),
                Err(e) => Ok((Value::Nil, to_lua(lua, &e)?)),
            }
        })?,
    )?;

    // ---------------------------------------------------------------- components
    let h = host.clone();
    gv.raw_set(
        "get",
        lua.create_function(move |lua, (e, comp): (Value, String)| {
            let e = entity_arg(&e, "gv.get")?;
            h.with_app("gv.get", |app| {
                match app
                    .world
                    .with_dyn(e, &comp, |v| erased_serde::serialize(v, mlua::serde::Serializer::new_with_options(lua, ser_opts())))
                {
                    Ok(r) => r.map_err(|err| rt(format!("gv.get: {err}"))),
                    Err(ReflectError::MissingComponent { .. } | ReflectError::NoSuchEntity(_)) => Ok(Value::Nil),
                    Err(err) => Err(reflect_err("gv.get", err)),
                }
            })?
        })?,
    )?;
    let h = host.clone();
    gv.raw_set(
        "set",
        lua.create_function(move |_, (e, comp, value): (Value, String, Value)| {
            mutation_ok(&h, "gv.set")?;
            let e = entity_arg(&e, "gv.set")?;
            h.with_app("gv.set", |app| {
                let de = mlua::serde::Deserializer::new_with_options(value, de_opts());
                app.world.set_dyn(e, &comp, &mut <dyn erased_serde::Deserializer>::erase(de)).map_err(|err| reflect_err("gv.set", err))
            })??;
            Ok(true)
        })?,
    )?;
    let h = host.clone();
    gv.raw_set(
        "patch",
        lua.create_function(move |lua, (e, comp, pointer, value): (Value, String, String, Value)| {
            mutation_ok(&h, "gv.patch")?;
            let e = entity_arg(&e, "gv.patch")?;
            let value = to_json(lua, value).map_err(|err| rt(format!("gv.patch: value: {err}")))?;
            h.with_app("gv.patch", |app| app.world.patch_json(e, &comp, &pointer, value).map_err(|err| reflect_err("gv.patch", err)))??;
            Ok(true)
        })?,
    )?;
    let h = host.clone();
    gv.raw_set(
        "has",
        lua.create_function(move |_, (e, comp): (Value, String)| {
            let e = entity_arg(&e, "gv.has")?;
            h.with_app("gv.has", |app| match app.world.has_component_named(e, &comp) {
                Ok(b) => Ok(b && app.world.is_alive(e)),
                Err(err) => Err(reflect_err("gv.has", err)),
            })?
        })?,
    )?;
    let h = host.clone();
    gv.raw_set(
        "exists",
        lua.create_function(move |_, e: Value| {
            let e = entity_arg(&e, "gv.exists")?;
            h.with_app("gv.exists", |app| app.world.is_alive(e))
        })?,
    )?;

    // ---------------------------------------------------------------- entities
    let h = host.clone();
    gv.raw_set(
        "spawn",
        lua.create_function(move |lua, spec: Option<Value>| {
            mutation_ok(&h, "gv.spawn")?;
            let params = match spec {
                Some(v) => to_json(lua, v).map_err(|err| rt(format!("gv.spawn: {err}")))?,
                None => serde_json::json!({}),
            };
            let r = h.with_app("gv.spawn", |app| app.call("entity.spawn", params))?;
            match r {
                Ok(v) => Ok(v["entity"].as_str().unwrap_or_default().to_string()),
                Err(e) => Err(rt(format!("gv.spawn: {}", api_err_line(&e)))),
            }
        })?,
    )?;
    let h = host.clone();
    gv.raw_set(
        "despawn",
        lua.create_function(move |_, e: Value| {
            mutation_ok(&h, "gv.despawn")?;
            let e = entity_arg(&e, "gv.despawn")?;
            h.with_app("gv.despawn", |app| app.world.despawn(e))
        })?,
    )?;
    let h = host.clone();
    gv.raw_set(
        "query",
        lua.create_function(move |lua, spec: Value| {
            let names = |v: Value, what: &str| -> LuaResult<Vec<String>> {
                match v {
                    Value::Nil => Ok(Vec::new()),
                    Value::String(s) => Ok(vec![s.to_str()?.to_string()]),
                    Value::Table(t) => t.sequence_values::<String>().collect(),
                    other => Err(rt(format!("gv.query: '{what}' must be a component name or a list, got {}", other.type_name()))),
                }
            };
            let (with, without) = match spec {
                Value::String(s) => (vec![s.to_str()?.to_string()], Vec::new()),
                Value::Table(t) => (names(t.raw_get("with")?, "with")?, names(t.raw_get("without")?, "without")?),
                other => {
                    return Err(rt(format!(
                        "gv.query: expected {{with = {{...}}, without = {{...}}}} or a component name, got {}",
                        other.type_name()
                    )));
                }
            };
            let ents = h.with_app("gv.query", |app| {
                let w: Vec<&str> = with.iter().map(String::as_str).collect();
                let wo: Vec<&str> = without.iter().map(String::as_str).collect();
                app.world.query_names(&w, &wo).map_err(|err| reflect_err("gv.query", err))
            })??;
            lua.create_sequence_from(ents.iter().map(|e| e.to_string()))
        })?,
    )?;
    let h = host.clone();
    gv.raw_set(
        "find",
        lua.create_function(move |lua, name: String| {
            let ents = h.with_app("gv.find", |app| app.world.find_by_name(&name))?;
            lua.create_sequence_from(ents.iter().map(|e| e.to_string()))
        })?,
    )?;

    // ---------------------------------------------------------------- signals, log, time
    let h = host.clone();
    gv.raw_set(
        "signal",
        lua.create_function(move |lua, (e, name, data): (Value, String, Option<Value>)| {
            mutation_ok(&h, "gv.signal")?;
            let e = entity_arg(&e, "gv.signal")?;
            if name.is_empty() {
                return Err(rt("gv.signal: signal name must not be empty"));
            }
            let data = match data {
                Some(v) => to_json(lua, v).map_err(|err| rt(format!("gv.signal: data: {err}")))?,
                None => Json::Null,
            };
            h.with_app("gv.signal", |app| app.send_event(Signal { entity: e, name: Cow::Owned(name), data }))
        })?,
    )?;
    let h = host.clone();
    gv.raw_set(
        "log",
        lua.create_function(move |_, (level, msg): (String, Value)| {
            let lvl = gv_core::log::parse_level(&level)
                .ok_or_else(|| rt(format!("gv.log: level '{level}' must be error|warn|info|debug|trace")))?;
            let msg = msg.to_string()?;
            log::log!(target: "script", lvl, "[{}] {msg}", h.label());
            Ok(())
        })?,
    )?;
    let h = host.clone();
    gv.raw_set("tick", lua.create_function(move |_, ()| h.with_app("gv.tick", |app| app.world.tick))?)?;
    let h = host.clone();
    gv.raw_set("dt", lua.create_function(move |_, ()| h.with_app("gv.dt", |app| app.world.resource::<Time>().dt as f64))?)?;
    gv.raw_set("null", lua.null())?;

    // ---------------------------------------------------------------- randomness (core.Rng)
    let rng = lua.create_table()?;
    let h = host.clone();
    rng.raw_set(
        "float",
        lua.create_function(move |_, _self: Value| {
            mutation_ok(&h, "rng:float")?;
            h.with_app("rng:float", |app| math::rng_f64(&mut app.world.resource_mut::<Rng>()))
        })?,
    )?;
    let h = host.clone();
    rng.raw_set(
        "range",
        lua.create_function(move |_, (_self, lo, hi): (Value, f64, f64)| {
            mutation_ok(&h, "rng:range")?;
            h.with_app("rng:range", |app| lo + (hi - lo) * math::rng_f64(&mut app.world.resource_mut::<Rng>()))
        })?,
    )?;
    let h = host.clone();
    rng.raw_set(
        "int",
        lua.create_function(move |_, (_self, lo, hi): (Value, f64, f64)| {
            mutation_ok(&h, "rng:int")?;
            let (lo, hi) = (math::int_arg(lo, "rng:int")?, math::int_arg(hi, "rng:int")?);
            h.with_app("rng:int", |app| math::rng_int(&mut app.world.resource_mut::<Rng>(), lo, hi))?
                .map_err(|e| rt(format!("rng:int: {e}")))
        })?,
    )?;
    // Not reached by sandbox(true) (it freezes only top-level library tables): freeze it here so
    // no script can swap the shared generator for everyone.
    rng.set_readonly(true);
    let rng_handle = rng.clone();
    gv.raw_set("rng", lua.create_function(move |_, ()| Ok(rng_handle.clone()))?)?;

    let math_t: Table = g.raw_get("math")?;
    let h = host.clone();
    math_t.raw_set(
        "random",
        lua.create_function(move |_, (m, n): (Option<f64>, Option<f64>)| {
            mutation_ok(&h, "math.random")?;
            h.with_app("math.random", |app| {
                let mut rng = app.world.resource_mut::<Rng>();
                match (m, n) {
                    (None, _) => Ok(math::rng_f64(&mut rng)),
                    (Some(m), None) => math::int_arg(m, "math.random")
                        .and_then(|m| math::rng_int(&mut rng, 1, m).map_err(|e| rt(format!("math.random: {e}"))))
                        .map(|v| v as f64),
                    (Some(m), Some(n)) => math::int_arg(m, "math.random")
                        .and_then(|m| Ok((m, math::int_arg(n, "math.random")?)))
                        .and_then(|(m, n)| math::rng_int(&mut rng, m, n).map_err(|e| rt(format!("math.random: {e}"))))
                        .map(|v| v as f64),
                }
            })?
        })?,
    )?;
    let h = host.clone();
    math_t.raw_set(
        "randomseed",
        lua.create_function(move |_, seed: f64| {
            mutation_ok(&h, "math.randomseed")?;
            let seed = math::int_arg(seed, "math.randomseed")?;
            h.with_app("math.randomseed", |app| app.seed(seed as u64))
        })?,
    )?;

    // ---------------------------------------------------------------- print → engine log
    let h = host.clone();
    g.raw_set(
        "print",
        lua.create_function(move |_, args: Variadic<Value>| {
            let parts: Vec<String> = args.iter().map(|v| v.to_string().unwrap_or_else(|_| format!("<{}>", v.type_name()))).collect();
            let line = parts.join("\t");
            if let Some(out) = h.output.borrow_mut().as_mut() {
                out.push(line.clone());
                log::debug!(target: "script", "[{}] {line}", h.label());
            } else {
                log::info!(target: "script", "[{}] {line}", h.label());
            }
            Ok(())
        })?,
    )?;

    g.raw_set("gv", gv)?;
    Ok(())
}
