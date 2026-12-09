//! Luau declarations of the engine API for agent programs (`help()`, `agent.api`), made from the
//! method schemas so they never drift from the code.
use super::program::KEYWORDS;
use super::{MAX_SHOT_SIDE, MAX_SHOTS};
use gv_core::{ApiError, App, MethodInfo, json};
use serde_json::Value as Json;
use std::collections::BTreeMap;

/// What `help()` says before anything else.
const OVERVIEW: &str = r#"-- gravivarg agent programs (Luau). Every engine method is a function of its group:
--   local r = build.axle{at = {0.1, 0.25}}     -- = gv.call("build.axle", {...}); errors raise
--   local r, err = gv.try_call("build.axle", {at = {0.1, 0.25}})   -- err = {code, message, hint, data}
-- help("build") declares a group's methods, help("build.axle") one method with an example.
-- A program runs between ticks: the simulation moves only when it steps, nobody else changes it.
--   gv.step(ticks) -> status              -- runs ticks (waits for loading content by itself)
--   gv.step_until(fn, max_ticks) -> met, ticks   -- fn() checked before and after every tick
--   gv.screenshot{width?, height?} -> {screenshot, tick, width, height}   -- image sent back with the reply
--   gv.hash() -> string                   -- state hash (equal hashes = identical state)
--   gv.tick(), gv.dt(), gv.get(e, "core.Transform2D"), gv.set(e, comp, value), gv.query{with = {...}}
--   gv.json(value) -> string             -- compact JSON; os.clock() -> seconds since the program started
--   print(...) is returned as output (tables as JSON); `return value` is the program's result (as JSON).
-- Globals a program defines stay for the next program (agent.reset forgets them); locals do not.
-- math.random has its own generator. Entities are strings like "3v0"."#;

/// `help(name)`: the overview, a group's declarations or one method's.
pub(crate) fn help(app: &App, name: Option<&str>) -> Result<String, ApiError> {
    let infos: Vec<&MethodInfo> = app.api.infos().collect();
    let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) else {
        let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
        for i in &infos {
            *groups.entry(i.group).or_default() += 1;
        }
        let list: Vec<String> = groups.iter().map(|(g, n)| format!("{g} ({n})")).collect();
        return Ok(format!("{OVERVIEW}\n-- groups: {}", list.join(", ")));
    };
    if let Some(info) = infos.iter().find(|i| i.name == name) {
        let mut out = String::new();
        let mut types = Types::default();
        let decl = declare(info, &mut types);
        out.push_str(&types.emit());
        out.push_str(&decl);
        if !info.example.is_null() {
            out.push_str(&format!("-- example: {}{{{}}}\n", callable(info.name), lua_fields(&info.example)));
        }
        if info.name == "render.screenshot" {
            out.push_str(&format!(
                "-- in programs: gv.screenshot{{width?, height?}} (or this method) takes 16..={MAX_SHOT_SIDE} pixels a side (default 640x360), at most {MAX_SHOTS} per program, no path or include_data: the images come back with the program's reply\n"
            ));
        }
        return Ok(out);
    }
    let group: Vec<&&MethodInfo> = infos.iter().filter(|i| i.group == name).collect();
    if group.is_empty() {
        let names = infos.iter().map(|i| i.name).chain(infos.iter().map(|i| i.group));
        let mut similar = gv_core::registry::similar(name, names);
        similar.dedup();
        return Err(ApiError::not_found("group or method", format!("'{name}'"))
            .with("similar", json!(similar))
            .hint("help() lists the groups; help(\"build\") a group, help(\"build.axle\") one method"));
    }
    let mut types = Types::default();
    let decls: Vec<String> = group.iter().map(|i| declare(i, &mut types)).collect();
    Ok(format!("{}{}", types.emit(), decls.join("")))
}

/// Named types (`$defs`) used by the declarations, emitted once.
#[derive(Default)]
struct Types {
    defs: BTreeMap<String, (String, Option<String>)>,
}
impl Types {
    fn emit(&self) -> String {
        let mut s = String::new();
        for (name, (ty, doc)) in &self.defs {
            if let Some(d) = doc {
                s.push_str(&format!("-- {d}\n"));
            }
            s.push_str(&format!("type {name} = {ty}\n"));
        }
        if !s.is_empty() {
            s.push('\n');
        }
        s
    }
}

fn first_line(s: &str) -> String {
    let l = s.split("\n\n").next().unwrap_or(s).replace('\n', " ");
    let l = l.trim();
    if l.len() > 220 { format!("{}...", &l[..l.floor_char_boundary(217)]) } else { l.to_string() }
}

fn declare(info: &MethodInfo, types: &mut Types) -> String {
    let mut flags = Vec::new();
    if info.mutates {
        flags.push("mutates");
    }
    if info.deferred {
        flags.push("waits for a later frame");
    }
    let flags = if flags.is_empty() { String::new() } else { format!(" [{}]", flags.join(", ")) };
    let mut out = format!("-- {}{flags}\n", info.summary);
    let name = callable(info.name);
    match fields(&info.params, types) {
        Some(fields) => out.push_str(&format!("function {name}(p: {{\n{fields}}})")),
        None => out.push_str(&format!("function {name}(p: {{}}?)")),
    }
    out.push_str(&returns(&info.result, types));
    out.push('\n');
    out
}

/// An object schema's fields, one per line with their docs (`    name: T?,  -- doc`); None when
/// it has none.
fn fields(schema: &Json, types: &mut Types) -> Option<String> {
    let defs = schema.get("$defs").cloned().unwrap_or(Json::Null);
    let props = schema.get("properties").and_then(Json::as_object).filter(|p| !p.is_empty())?;
    let required: Vec<&str> =
        schema.get("required").and_then(Json::as_array).map(|a| a.iter().filter_map(Json::as_str).collect()).unwrap_or_default();
    let mut out = String::new();
    for (k, s) in props {
        let ty = optional(luau_type(s, &defs, types, 0), !required.contains(&k.as_str()));
        out.push_str(&format!("    {}: {ty},{}\n", key(k), field_doc(s)));
    }
    Some(out)
}

/// The declaration's return type (`: {...}` with a field per line, or `: T`); nothing when the
/// method declares no result type.
fn returns(result: &Json, types: &mut Types) -> String {
    if result.is_null() {
        return String::new();
    }
    match fields(result, types) {
        Some(f) => format!(": {{\n{f}}}"),
        None => {
            let defs = result.get("$defs").cloned().unwrap_or(Json::Null);
            format!(": {}", luau_type(result, &defs, types, 0))
        }
    }
}

/// A schema as a Luau type, with the named types it uses declared first (`type V = {number}`),
/// e.g. for a value an error describes.
pub(crate) fn type_of(schema: &Json) -> String {
    let mut types = Types::default();
    let defs = schema.get("$defs").cloned().unwrap_or(Json::Null);
    let ty = luau_type(schema, &defs, &mut types, 0);
    format!("{}{ty}", types.emit())
}

/// `T?` for an optional field (`(A | B)?` for a union; already optional types stay as they are).
fn optional(ty: String, opt: bool) -> String {
    if !opt || ty.ends_with('?') {
        ty
    } else if ty.contains('|') {
        format!("({ty})?")
    } else {
        format!("{ty}?")
    }
}

fn field_doc(s: &Json) -> String {
    let mut parts = Vec::new();
    if let Some(d) = s.get("description").and_then(Json::as_str) {
        parts.push(first_line(d));
    }
    if let Some(d) = s.get("default").filter(|d| !d.is_null())
        && !parts.iter().any(|p| p.contains("default"))
    {
        parts.push(format!("(default {d})"));
    }
    if parts.is_empty() { String::new() } else { format!("  -- {}", parts.join(" ")) }
}

/// A method as a program writes it: `group.verb`, or `group["verb"]` when the verb is a Lua
/// keyword (`joint.break{..}` does not parse; `joint["break"]{..}` does).
fn callable(method: &str) -> String {
    match method.split_once('.') {
        Some((group, verb)) if KEYWORDS.contains(&verb) => format!("{group}[{}]", Json::String(verb.to_string())),
        _ => method.to_string(),
    }
}

/// A table key: `name` or `["until"]` for keywords and other non-identifiers.
fn key(k: &str) -> String {
    let ident = k.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !KEYWORDS.contains(&k);
    if ident { k.to_string() } else { format!("[{}]", Json::String(k.to_string())) }
}

/// JSON schema → Luau type (nested objects inline, `$defs` as named types).
fn luau_type(s: &Json, defs: &Json, types: &mut Types, depth: u32) -> String {
    if depth > 8 {
        return "any".into();
    }
    if let Some(r) = s.get("$ref").and_then(Json::as_str) {
        let name = r.rsplit('/').next().unwrap_or("any").to_string();
        if !types.defs.contains_key(&name) {
            if let Some(d) = defs.get(&name) {
                types.defs.insert(name.clone(), ("any".into(), None)); // recursion guard
                let ty = luau_type(d, defs, types, depth + 1);
                let doc = d.get("description").and_then(Json::as_str).map(first_line);
                types.defs.insert(name.clone(), (ty, doc));
            } else {
                return "any".into();
            }
        }
        return name;
    }
    if let Some(c) = s.get("const") {
        return c.to_string();
    }
    if let Some(e) = s.get("enum").and_then(Json::as_array) {
        return e.iter().map(Json::to_string).collect::<Vec<_>>().join(" | ");
    }
    for k in ["oneOf", "anyOf"] {
        if let Some(v) = s.get(k).and_then(Json::as_array) {
            let mut nullable = false;
            let mut parts: Vec<String> = Vec::new();
            for x in v {
                if x.get("type").and_then(Json::as_str) == Some("null") {
                    nullable = true;
                    continue;
                }
                let t = luau_type(x, defs, types, depth + 1);
                if !parts.contains(&t) {
                    parts.push(t);
                }
            }
            let t = if parts.is_empty() { "nil".to_string() } else { parts.join(" | ") };
            return if nullable { if parts.len() > 1 { format!("({t})?") } else { format!("{t}?") } } else { t };
        }
    }
    if let Some(v) = s.get("allOf").and_then(Json::as_array)
        && v.len() == 1
    {
        return luau_type(&v[0], defs, types, depth + 1);
    }
    let ty = match s.get("type") {
        Some(Json::String(t)) => vec![t.as_str()],
        Some(Json::Array(a)) => a.iter().filter_map(Json::as_str).collect(),
        _ => vec![],
    };
    let nullable = ty.contains(&"null");
    let base: Vec<&str> = ty.iter().copied().filter(|t| *t != "null").collect();
    let t = match base.as_slice() {
        [] => "any".to_string(),
        [one] => single(one, s, defs, types, depth),
        many => many.iter().map(|t| single(t, s, defs, types, depth)).collect::<Vec<_>>().join(" | "),
    };
    if nullable { if t.contains('|') { format!("({t})?") } else { format!("{t}?") } } else { t }
}

fn single(t: &str, s: &Json, defs: &Json, types: &mut Types, depth: u32) -> String {
    match t {
        "string" => "string".into(),
        "number" | "integer" => "number".into(),
        "boolean" => "boolean".into(),
        "array" => match s.get("items").or_else(|| s.get("prefixItems")) {
            Some(Json::Array(items)) => {
                let parts: Vec<String> = items.iter().map(|i| luau_type(i, defs, types, depth + 1)).collect();
                if parts.iter().all(|p| p == &parts[0]) {
                    format!("{{{}}}", parts.first().cloned().unwrap_or("any".into()))
                } else {
                    "{any}".into()
                }
            }
            Some(items) => format!("{{{}}}", luau_type(items, defs, types, depth + 1)),
            None => "{any}".into(),
        },
        "object" => match s.get("properties").and_then(Json::as_object) {
            Some(props) if !props.is_empty() => {
                let required: Vec<&str> =
                    s.get("required").and_then(Json::as_array).map(|a| a.iter().filter_map(Json::as_str).collect()).unwrap_or_default();
                let fields: Vec<String> = props
                    .iter()
                    .map(|(k, v)| {
                        let ty = luau_type(v, defs, types, depth + 1);
                        let ty = optional(ty, !required.contains(&k.as_str()));
                        format!("{}: {ty}", key(k))
                    })
                    .collect();
                format!("{{{}}}", fields.join(", "))
            }
            _ => match s.get("additionalProperties") {
                Some(Json::Object(_)) => {
                    format!("{{[string]: {}}}", luau_type(&s["additionalProperties"], defs, types, depth + 1))
                }
                _ => "{[string]: any}".into(),
            },
        },
        _ => "any".into(),
    }
}

/// A JSON object's fields written as a Lua table body (`at = {0, 0.1}, layer = 1`).
fn lua_fields(v: &Json) -> String {
    match v {
        Json::Object(m) => m.iter().map(|(k, v)| format!("{} = {}", lua_key(k), lua_value(v))).collect::<Vec<_>>().join(", "),
        other => lua_value(other),
    }
}

fn lua_key(k: &str) -> String {
    let k2 = key(k);
    if k2.starts_with('[') { k2 } else { k.to_string() }
}

fn lua_value(v: &Json) -> String {
    match v {
        Json::Null => "nil".into(),
        Json::Array(a) => format!("{{{}}}", a.iter().map(lua_value).collect::<Vec<_>>().join(", ")),
        Json::Object(_) => format!("{{{}}}", lua_fields(v)),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_become_luau_types() {
        let mut t = Types::default();
        let defs = json!({"Mode": {"type": "string", "enum": ["a", "b"], "description": "How."}});
        let s = json!({"type": "object", "properties": {"until": {"type": "number"}, "m": {"$ref": "#/$defs/Mode"},
            "xs": {"type": "array", "items": {"type": "number"}}, "o": {"type": ["string", "null"]}}, "required": ["until"]});
        let ty = luau_type(&s, &defs, &mut t, 0);
        assert_eq!(ty, r#"{m: Mode?, o: string?, ["until"]: number, xs: {number}?}"#);
        assert_eq!(t.emit(), "-- How.\ntype Mode = \"a\" | \"b\"\n\n");
        assert_eq!(lua_fields(&json!({"until": {"a": [1, null]}, "x": "s"})), r#"["until"] = {a = {1, nil}}, x = "s""#);
    }

    /// A method whose verb is a Lua keyword is written the way a program can call it.
    #[test]
    fn a_verb_that_is_a_keyword_is_written_as_an_index() {
        assert_eq!(callable("joint.break"), r#"joint["break"]"#);
        assert_eq!(callable("joint.make"), "joint.make");
        assert_eq!(callable("sim.step_until"), "sim.step_until");
        assert_eq!(callable("help"), "help");
    }

    #[test]
    fn results_become_return_types() {
        let mut t = Types::default();
        // An object: one field per line, with its doc; named types declared once.
        let r = json!({"type": "object", "properties": {"entity": {"$ref": "#/$defs/Entity", "description": "The new entity."},
            "names": {"type": "array", "items": {"type": "string"}}, "hash": {"type": "string"}}, "required": ["entity", "names"],
            "$defs": {"Entity": {"type": "string", "description": "Entity handle"}}});
        assert_eq!(returns(&r, &mut t), ": {\n    entity: Entity,  -- The new entity.\n    hash: string?,\n    names: {string},\n}");
        assert_eq!(t.emit(), "-- Entity handle\ntype Entity = string\n\n");
        // Anything else is one type; no declared result, no return type.
        assert_eq!(returns(&json!({"type": "array", "items": {"type": "number"}}), &mut t), ": {number}");
        assert_eq!(
            returns(&json!({"anyOf": [{"type": "object", "properties": {"a": {"type": "number"}}}, true]}), &mut t),
            ": {a: number?} | any"
        );
        assert_eq!(returns(&Json::Null, &mut t), "");
        assert_eq!(
            type_of(&json!({"$ref": "#/$defs/V", "$defs": {"V": {"type": "array", "items": {"type": "number"}}}})),
            "type V = {number}\n\nV"
        );
    }
}
