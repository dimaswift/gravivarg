//! The engine API: ONE registry of named methods shared by every caller.
//!
//! - Agents (MCP → gv-mcp bridge → gv_control hub → [`App::handle_json`])
//! - Lua (`gv.call("entity.spawn", {...})`)
//! - Rust tests (`app.call("sim.step", json!({"ticks": 60}))`)
//!
//! Methods are typed: params are a serde struct deriving `JsonSchema` (use
//! `#[serde(deny_unknown_fields)]` so typos are rejected), results are any `Serialize`. A method
//! declares its result type with [`MethodSpec::returns`] (`rpc.discover` shows it as `result`,
//! agent programs as the Luau return type). The schemas are generated, so `rpc.discover` can
//! never drift from the code.
//!
//! Naming: `<group>.<verb>` — groups: engine, sim, world, entity, snapshot, log, perf, app,
//! physics, script, assets, scene, render, input. Keep params flat (no `#[serde(flatten)]`).
use crate::App;
use schemars::JsonSchema;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::BTreeMap, rc::Rc};

/// Structured, agent-actionable error. `data.hint` says what to do next; `data.similar` lists
/// near-miss names; `data.params_schema` is attached to parameter errors.
#[derive(Debug, Clone, Serialize)]
pub struct ApiError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)?;
        if let Some(h) = self.data.get("hint").and_then(Value::as_str) {
            write!(f, " (hint: {h})")?;
        }
        Ok(())
    }
}
impl std::error::Error for ApiError {}

impl ApiError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), data: Value::Null }
    }
    pub fn hint(self, hint: impl Into<String>) -> Self {
        self.with("hint", json!(hint.into()))
    }
    /// The `data.hint` text, if any.
    pub fn hint_text(&self) -> Option<&str> {
        self.data.get("hint").and_then(Value::as_str)
    }
    pub fn with(mut self, key: &str, v: Value) -> Self {
        if !self.data.is_object() {
            self.data = json!({});
        }
        self.data[key] = v;
        self
    }
    pub fn not_found(what: &str, id: impl std::fmt::Display) -> Self {
        Self::new(codes::NOT_FOUND, format!("{what} {id} not found"))
    }
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::new(codes::INVALID_PARAMS, msg)
    }
    pub fn bad_state(msg: impl Into<String>) -> Self {
        Self::new(codes::BAD_STATE, msg)
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        Self::new(codes::INTERNAL, msg)
    }
    pub fn unsupported(msg: impl Into<String>) -> Self {
        Self::new(codes::UNSUPPORTED, msg)
    }
}

impl From<crate::ReflectError> for ApiError {
    fn from(e: crate::ReflectError) -> Self {
        use crate::ReflectError as R;
        let code = match &e {
            R::NoSuchEntity(_) | R::MissingComponent { .. } => codes::NOT_FOUND,
            R::UnknownComponent { .. }
            | R::UnknownResource { .. }
            | R::Deserialize { .. }
            | R::Invalid { .. }
            | R::BadPointer { .. }
            | R::Snapshot(_) => codes::INVALID_PARAMS,
            R::Opaque(_) => codes::UNSUPPORTED,
            R::Format(_) => codes::INTERNAL,
        };
        let err = ApiError::new(code, e.to_string());
        match e {
            R::UnknownComponent { similar, .. } => {
                err.with("similar", json!(similar)).hint("world.schemas lists every component with its JSON schema")
            }
            R::UnknownResource { name, known } => err
                .with("similar", json!(crate::registry::similar(&name, known.iter().map(String::as_str))))
                .hint("world.stats lists resources; world.schemas {\"resources\":true} shows their schemas"),
            R::NoSuchEntity(ent) => err.with("entity", json!(ent)).hint(
                "entity ids change after scene.load / snapshot.load / save.load and when an entity is despawned; find it again with entity.find {name} or world.query",
            ),
            R::MissingComponent { entity, name } => err
                .with("entity", json!(entity))
                .hint(format!("entity.get {{\"entity\":\"{entity}\"}} lists its components; entity.set adds '{name}'")),
            R::Deserialize { name, .. } | R::Invalid { name, .. } => {
                err.hint(format!("world.schemas {{\"names\":[\"{name}\"]}} shows the expected shape and doc"))
            }
            R::BadPointer { name, valid, .. } => err.with("valid", json!(valid)).hint(format!(
                "pointers are RFC 6901 paths into the current value, e.g. \"/pos/0\"; `valid` lists what exists there (world.schemas {{\"names\":[\"{name}\"]}} shows the shape)"
            )),
            R::Snapshot(s) => err
                .with("part", json!(s.part))
                .with("name", json!(s.name))
                .with("row", json!(s.row))
                .with("entity", json!(s.entity))
                .hint(match s.part {
                    "column" | "resource" => "nothing was changed; world.schemas {\"names\":[...]} shows what this build expects. Data written by another build: load it there and re-export it as JSON (snapshot.export {\"format\":\"json\",\"full\":true})",
                    _ => "nothing was changed; pass an image exactly as snapshot.export (or snapshot.save) produced it",
                }),
            _ => err,
        }
    }
}

pub mod codes {
    pub const PARSE: i32 = -32700;
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const INTERNAL: i32 = -32603;
    // application range
    pub const NOT_FOUND: i32 = 1001;
    pub const BAD_STATE: i32 = 1002;
    pub const UNSUPPORTED: i32 = 1003;
    pub const SCRIPT_ERROR: i32 = 1004;
    pub const PANIC: i32 = 1005;
}

/// A handler either replies now or defers (e.g. a screenshot that must wait for a render pass).
pub enum Reply {
    Now(Result<Value, ApiError>),
    Deferred(ReplyToken),
}

/// Identifies a deferred request. Complete it with [`Api::complete`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct ReplyToken(pub u64);

#[derive(Serialize, Clone, Debug)]
pub struct MethodInfo {
    pub name: &'static str,
    pub group: &'static str,
    pub summary: &'static str,
    /// Changes world state (non-read-only).
    pub mutates: bool,
    /// Reply may arrive frames later (not usable inside rpc.batch or from Lua).
    pub deferred: bool,
    /// Usable from Lua hooks and mod code through `gv.call` (false for control-plane-only
    /// methods like sim.step, and for `host` methods).
    pub scriptable: bool,
    /// Has effects outside the simulation state (files, input queue, settings, loaded
    /// packages/scripts, process exit) that a snapshot restore cannot undo: refused inside an
    /// atomic `rpc.batch`.
    pub no_rollback: bool,
    /// Reads or writes host state outside the simulation (wall clock, files, saves, settings,
    /// platform, runtime diagnostics). Refused from script hooks and top-level code, which must
    /// depend only on simulation state; allowed from `script.eval` and the control plane.
    pub host: bool,
    pub params: Value,
    /// JSON schema of the result, as serialized ([`MethodSpec::returns`]); null = not declared.
    #[serde(skip_serializing_if = "Value::is_null")]
    pub result: Value,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub example: Value,
}

#[derive(Clone)]
pub struct MethodSpec {
    pub group: &'static str,
    pub summary: &'static str,
    pub mutates: bool,
    /// False after [`MethodSpec::control_only`].
    pub scriptable: bool,
    pub no_rollback: bool,
    /// Set by [`MethodSpec::host`].
    pub host: bool,
    pub example: Value,
    /// Set by [`MethodSpec::returns`]: the result's schema and Rust type name.
    pub result: Value,
    result_type: Option<&'static str>,
}

/// Start a method spec: `spec("physics", "Cast a ray").example(json!({...}))`.
pub fn spec(group: &'static str, summary: &'static str) -> MethodSpec {
    MethodSpec {
        group,
        summary,
        mutates: false,
        scriptable: true,
        no_rollback: false,
        host: false,
        example: Value::Null,
        result: Value::Null,
        result_type: None,
    }
}
impl MethodSpec {
    /// Effects a snapshot restore cannot undo (files, input queue, settings, loaded content,
    /// process exit): the method is refused inside an atomic `rpc.batch`.
    pub fn no_rollback(mut self) -> Self {
        self.no_rollback = true;
        self
    }
    pub fn mutates(mut self) -> Self {
        self.mutates = true;
        self
    }
    /// Control-plane only: not callable from Lua (e.g. stepping the sim from inside a tick).
    pub fn control_only(mut self) -> Self {
        self.scriptable = false;
        self
    }
    /// Touches host state outside the simulation: wall clock or timings, files, saves, settings,
    /// the platform, or runtime-only diagnostics. Script hooks may not call it (a simulation that
    /// read it would differ between runs, machines and native/web); `script.eval` and the control
    /// plane may.
    pub fn host(mut self) -> Self {
        self.host = true;
        self
    }
    pub fn example(mut self, v: Value) -> Self {
        self.example = v;
        self
    }
    /// Declare the result type: `rpc.discover {method}` shows its schema as `result`, agent
    /// programs see it as the Luau return type. A handler that returns a typed value must return
    /// exactly `R` (checked when the method is registered); one that returns a `Value` is checked
    /// against the schema in debug builds (an error in the log) and by the tests that call every
    /// method with its example.
    pub fn returns<R: JsonSchema>(mut self) -> Self {
        self.result = result_schema_of::<R>();
        self.result_type = Some(std::any::type_name::<R>());
        self
    }
}

type Handler = Rc<dyn Fn(&mut App, Value, ReplyToken) -> Reply>;

struct Method {
    info: MethodInfo,
    handler: Handler,
}

/// Method registry + deferred reply queue. Lives in [`App::api`].
#[derive(Default)]
pub struct Api {
    methods: BTreeMap<&'static str, Method>,
    completed: Vec<(ReplyToken, Result<Value, ApiError>)>,
    next_token: u64,
    /// Deferred requests made from inside the engine ([`Api::claim`]): `true` while someone still
    /// wants the reply, `false` once they gave up ([`Api::drop_claim`]).
    claimed: BTreeMap<ReplyToken, bool>,
    /// Replies to claimed requests, kept for [`Api::take_claimed`].
    claimed_done: BTreeMap<ReplyToken, Result<Value, ApiError>>,
    /// How long a deferred request may stay pending, where longer than the control link's
    /// default ([`Api::set_lifetime`]).
    lifetimes: BTreeMap<ReplyToken, f64>,
    /// Deferred requests whose requester is gone (its connection closed): nobody will read the
    /// reply ([`Api::abandon`]).
    abandoned: std::collections::BTreeSet<ReplyToken>,
}

pub fn schema_of<P: JsonSchema>() -> Value {
    trimmed(schemars::schema_for!(P))
}

/// The schema of `R` as it is serialized (a field skipped when empty is optional), for results.
pub fn result_schema_of<R: JsonSchema>() -> Value {
    trimmed(schemars::generate::SchemaSettings::default().for_serialize().into_generator().into_root_schema_for::<R>())
}

fn trimmed(s: schemars::Schema) -> Value {
    let mut s = serde_json::to_value(s).unwrap_or(Value::Null);
    if let Some(o) = s.as_object_mut() {
        o.remove("$schema");
        o.remove("title");
    }
    s
}

/// The text between the first pair of backticks after `prefix` in a serde message
/// ("unknown field `tiks`, expected ...").
fn quoted_after<'a>(msg: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = &msg[msg.find(prefix)? + prefix.len()..];
    let rest = rest.strip_prefix('`')?;
    Some(&rest[..rest.find('`')?])
}

/// Parse typed params. On failure the error names the offending top-level field (`data.field`):
/// an unknown field gets `data.similar` and the full `params_schema` (to see what exists); a
/// known field gets only its own schema (`data.field_schema`); otherwise the full schema. A value
/// that fits none of an untagged enum's forms is explained by the form it came closest to
/// ([`closest_form`]).
pub(crate) fn parse_params<P: DeserializeOwned + JsonSchema>(name: &str, params: Value) -> Result<P, ApiError> {
    let params = if params.is_null() { json!({}) } else { params };
    let e = match serde_json::from_value::<P>(params.clone()) {
        Ok(p) => return Ok(p),
        Err(e) => e.to_string(),
    };
    let schema = schema_of::<P>();
    if e.contains("did not match any variant of untagged enum")
        && let Some(err) = closest_form(name, &params, &schema)
    {
        return Err(err);
    }
    let props = schema.get("properties").and_then(Value::as_object);
    let err = ApiError::invalid(format!("{name}: {e}"));
    let hint = format!("fix params to match the schema (rpc.discover {{\"method\":\"{name}\"}} shows all of it)");
    if let Some(f) = quoted_after(&e, "unknown field ") {
        let names = props.map(|p| p.keys().map(String::as_str).collect::<Vec<_>>()).unwrap_or_default();
        return Err(err
            .with("field", json!(f))
            .with("similar", json!(crate::registry::similar(f, names.into_iter())))
            .with("params_schema", schema)
            .hint(hint));
    }
    // The field at fault: named by serde ("missing field `x`"), or the one whose removal changes
    // the error (a wrong type or value).
    let field = quoted_after(&e, "missing field ").map(str::to_string).or_else(|| {
        let obj = params.as_object()?;
        obj.keys()
            .take(32)
            .find(|k| {
                let mut o = obj.clone();
                o.remove(*k);
                match serde_json::from_value::<P>(Value::Object(o)) {
                    Ok(_) => true,
                    Err(e2) => e2.to_string() != e,
                }
            })
            .cloned()
    });
    let field_schema = field.as_deref().and_then(|f| props?.get(f)).cloned();
    match (field, field_schema) {
        (Some(f), Some(mut fs)) => {
            // Keep the definitions the field refers to, so its schema stands alone.
            if fs.to_string().contains("\"$ref\"")
                && let (Some(defs), Some(o)) = (schema.get("$defs").cloned(), fs.as_object_mut())
            {
                o.insert("$defs".into(), defs);
            }
            Err(err.with("field", json!(f)).with("field_schema", fs).hint(hint))
        }
        _ => Err(err.with("params_schema", schema).hint(hint)),
    }
}

/// A value of an untagged enum (a field that takes one of several forms: `[x, y]` or `{at,
/// body}`) that fits none of them, for which serde says only "data did not match any variant":
/// which form it came closest to (`data.closest`: its schema; `form` of `forms`) and what is
/// wrong with it there (`data.path`), from checking the params against their schema.
fn closest_form(name: &str, params: &Value, schema: &Value) -> Option<ApiError> {
    let wrong = crate::conform::mismatches(schema, params, false);
    let u = wrong.iter().find_map(|m| m.union.clone())?;
    let there: Vec<&crate::conform::Mismatch> =
        wrong.iter().filter(|m| m.union.as_ref().is_some_and(|x| x.path == u.path && x.closest == u.closest)).collect();
    let field = u.path.split(['.', '[']).next().unwrap_or_default().to_string();
    let what = there.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ");
    let of = u.name.as_deref().map_or(String::new(), |n| format!(" of {n}"));
    Some(
        ApiError::invalid(format!("{name}: {}, which fails at {what}", u.describe()))
            .with("field", json!(field))
            .with("path", json!(there[0].path))
            .with("form", json!(u.closest))
            .with("forms", json!(u.forms))
            .with("closest", u.schema)
            .hint(format!(
                "make `{}` fit form {} (data.closest) or another form{of} (rpc.discover {{\"method\":\"{name}\"}} shows them all)",
                u.path, u.closest
            )),
    )
}

impl Api {
    /// Register a typed method that replies immediately.
    pub fn add<P, R, F>(&mut self, name: &'static str, s: MethodSpec, f: F)
    where
        P: DeserializeOwned + JsonSchema + 'static,
        R: Serialize + 'static,
        F: Fn(&mut App, P) -> Result<R, ApiError> + 'static,
    {
        let returns = std::any::type_name::<R>();
        let untyped = returns == std::any::type_name::<Value>();
        if let Some(declared) = s.result_type
            && !untyped
            && declared != returns
        {
            panic!("API method '{name}' declares the result type {declared} but returns {returns}");
        }
        // Results built as a `Value` are checked against the declared type in debug builds.
        let check = if untyped && cfg!(debug_assertions) { s.result.clone() } else { Value::Null };
        let info = MethodInfo {
            name,
            group: s.group,
            summary: s.summary,
            mutates: s.mutates,
            deferred: false,
            scriptable: s.scriptable && !s.host,
            host: s.host && s.scriptable,
            no_rollback: s.no_rollback,
            params: schema_of::<P>(),
            result: s.result,
            example: s.example,
        };
        let handler: Handler = Rc::new(move |app, params, _tok| {
            let r = parse_params::<P>(name, params)
                .and_then(|p| f(app, p))
                .and_then(|r| serde_json::to_value(r).map_err(|e| ApiError::internal(e.to_string())));
            if let Ok(v) = &r
                && !check.is_null()
                && let Some(m) = crate::conform::mismatches(&check, v, true).first()
            {
                log::error!(target: "api", "{name} returned a result its declared type does not describe: {m}");
            }
            Reply::Now(r)
        });
        self.insert(name, info, handler);
    }

    /// Register a method whose reply arrives later: the handler stores the token and some system
    /// calls `app.api.complete(token, result)` (e.g. after the next render).
    pub fn add_deferred<P, F>(&mut self, name: &'static str, s: MethodSpec, f: F)
    where
        P: DeserializeOwned + JsonSchema + 'static,
        F: Fn(&mut App, P, ReplyToken) -> Result<(), ApiError> + 'static,
    {
        let info = MethodInfo {
            name,
            group: s.group,
            summary: s.summary,
            mutates: s.mutates,
            deferred: true,
            scriptable: false,
            no_rollback: s.no_rollback,
            host: false,
            params: schema_of::<P>(),
            result: s.result,
            example: s.example,
        };
        let handler: Handler = Rc::new(move |app, params, tok| match parse_params::<P>(name, params).and_then(|p| f(app, p, tok)) {
            Ok(()) => Reply::Deferred(tok),
            Err(e) => Reply::Now(Err(e)),
        });
        self.insert(name, info, handler);
    }

    fn insert(&mut self, name: &'static str, info: MethodInfo, handler: Handler) {
        assert!(name.contains('.'), "API method '{name}' must be '<group>.<verb>'");
        if self.methods.insert(name, Method { info, handler }).is_some() {
            panic!("API method '{name}' registered twice");
        }
    }

    pub fn complete(&mut self, tok: ReplyToken, r: Result<Value, ApiError>) {
        self.lifetimes.remove(&tok);
        self.abandoned.remove(&tok);
        match self.claimed.remove(&tok) {
            Some(true) => {
                self.claimed_done.insert(tok, r);
            }
            Some(false) => {} // its requester gave up
            None => self.completed.push((tok, r)),
        }
    }

    /// The engine itself made the deferred request `tok` (an agent program's screenshot): its
    /// reply goes to [`Api::take_claimed`] instead of the control link.
    pub fn claim(&mut self, tok: ReplyToken) {
        // The handler may have replied already (inside the dispatch itself).
        if let Some(i) = self.completed.iter().position(|(t, _)| *t == tok) {
            let (_, r) = self.completed.remove(i);
            self.claimed_done.insert(tok, r);
            return;
        }
        self.claimed.insert(tok, true);
    }
    /// The reply to a claimed request, once it arrived.
    pub fn take_claimed(&mut self, tok: ReplyToken) -> Option<Result<Value, ApiError>> {
        self.claimed_done.remove(&tok)
    }
    /// Nobody wants the reply to claimed request `tok` any more: drop it when it arrives.
    pub fn drop_claim(&mut self, tok: ReplyToken) {
        if self.claimed_done.remove(&tok).is_none()
            && let Some(wanted) = self.claimed.get_mut(&tok)
        {
            *wanted = false;
        }
    }

    /// Deferred request `tok` may stay pending for `secs` (when longer than the control link's
    /// default): an agent program that runs for minutes.
    pub fn set_lifetime(&mut self, tok: ReplyToken, secs: f64) {
        self.lifetimes.insert(tok, secs);
    }
    /// See [`Api::set_lifetime`].
    pub fn lifetime(&self, tok: ReplyToken) -> Option<f64> {
        self.lifetimes.get(&tok).copied()
    }

    /// The requester of deferred request `tok` is gone (the control link calls this when a
    /// connection closes): whoever produces the reply may stop working on it.
    pub fn abandon(&mut self, tok: ReplyToken) {
        self.abandoned.insert(tok);
    }
    /// See [`Api::abandon`].
    pub fn is_abandoned(&self, tok: ReplyToken) -> bool {
        self.abandoned.contains(&tok)
    }
    /// Drain completed deferred replies (the control hub sends them to the requester).
    pub fn take_completed(&mut self) -> Vec<(ReplyToken, Result<Value, ApiError>)> {
        std::mem::take(&mut self.completed)
    }
    pub fn infos(&self) -> impl Iterator<Item = &MethodInfo> {
        self.methods.values().map(|m| &m.info)
    }
    pub fn info(&self, name: &str) -> Option<&MethodInfo> {
        self.methods.get(name).map(|m| &m.info)
    }
    pub fn len(&self) -> usize {
        self.methods.len()
    }
    pub fn is_empty(&self) -> bool {
        self.methods.is_empty()
    }
    fn handler(&self, name: &str) -> Option<Handler> {
        self.methods.get(name).map(|m| m.handler.clone())
    }
    fn new_token(&mut self) -> ReplyToken {
        self.next_token += 1;
        ReplyToken(self.next_token)
    }
}

/// Outcome of handling one raw JSON-RPC message.
pub struct HandledJson {
    /// Response to send now (None for notifications and deferred requests).
    pub response: Option<String>,
    /// For a deferred request: token to match against `Api::take_completed`, and the JSON-RPC id.
    pub deferred: Option<(ReplyToken, Value)>,
}

pub fn response_json(id: Value, r: Result<Value, ApiError>) -> Value {
    match r {
        Ok(v) => json!({"jsonrpc": "2.0", "id": id, "result": v}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
    }
}

fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".into()
    }
}

impl App {
    /// Call a method synchronously (tests, Lua, batch). Deferred methods return an error.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, ApiError> {
        match self.dispatch(method, params, false) {
            Reply::Now(r) => r,
            Reply::Deferred(_) => unreachable!("dispatch(allow_deferred=false) never defers"),
        }
    }

    /// [`App::call`] for a caller that must not change the world: a script's top-level chunk code,
    /// which runs again after a restore or reload (callers still refuse `mutates` methods
    /// themselves). [`App::in_read_only_call`] is true meanwhile.
    pub fn call_read_only(&mut self, method: &str, params: Value) -> Result<Value, ApiError> {
        self.enter_read_only_call(true);
        let r = self.call(method, params);
        self.enter_read_only_call(false);
        r
    }

    /// Typed convenience for Rust callers: `let r: StepResult = app.call_as("sim.step", json!({...}))?`.
    pub fn call_as<R: DeserializeOwned>(&mut self, method: &str, params: Value) -> Result<R, ApiError> {
        let v = self.call(method, params)?;
        serde_json::from_value(v).map_err(|e| ApiError::internal(format!("{method}: result did not match expected type: {e}")))
    }

    /// Dispatch one method. Built-ins `rpc.discover` and `rpc.batch` are handled here.
    /// Handler panics are caught (where unwinding is available) and returned as errors.
    pub fn dispatch(&mut self, method: &str, params: Value, allow_deferred: bool) -> Reply {
        match method {
            "rpc.discover" => return Reply::Now(self.discover(params)),
            "rpc.batch" => return Reply::Now(self.batch(params)),
            _ => {}
        }
        let Some(h) = self.api.handler(method) else {
            let similar = crate::registry::similar(method, self.api.methods.keys().copied());
            return Reply::Now(Err(ApiError::new(codes::METHOD_NOT_FOUND, format!("unknown method '{method}'"))
                .with("similar", json!(similar))
                .hint("rpc.discover lists methods; rpc.discover {\"group\":\"<group>\"} shows params")));
        };
        let deferred = self.api.info(method).is_some_and(|i| i.deferred);
        if deferred && !allow_deferred {
            return Reply::Now(Err(ApiError::bad_state(format!("'{method}' replies asynchronously and cannot be called here"))
                .hint("call it on its own through the control link (not inside rpc.batch or from Lua)")));
        }
        let tok = self.api.new_token();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h(self, params, tok)));
        match result {
            Ok(Reply::Now(Err(e))) => Reply::Now(Err(self.suggest_entity(e))),
            Ok(r) => r,
            Err(p) => {
                let msg = panic_message(p.as_ref());
                log::error!(target: "api", "method '{method}' panicked: {msg}");
                Reply::Now(Err(ApiError::new(codes::PANIC, format!("'{method}' panicked: {msg}"))
                    .hint("this is an engine bug; check log.tail for the location and report/fix it")))
            }
        }
    }

    /// A NOT_FOUND error about a dead entity id gets `data.similar`: the live entity with the same
    /// index (usually the id the caller meant, from before a respawn or a restore).
    fn suggest_entity(&self, e: ApiError) -> ApiError {
        if e.code != codes::NOT_FOUND || e.data.get("similar").is_some() {
            return e;
        }
        let Some(ent) = e.data.get("entity").and_then(Value::as_str).and_then(|s| s.parse::<crate::Entity>().ok()) else {
            return e;
        };
        match self.world.live_at(ent.index) {
            Some(live) if live != ent => e.with("similar", json!([live.to_string()])),
            _ => e,
        }
    }

    /// Handle one raw JSON-RPC 2.0 message (request or notification).
    pub fn handle_json(&mut self, raw: &str) -> HandledJson {
        let v: Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(e) => {
                return HandledJson {
                    response: Some(response_json(Value::Null, Err(ApiError::new(codes::PARSE, e.to_string()))).to_string()),
                    deferred: None,
                };
            }
        };
        let id = v.get("id").cloned();
        let Some(method) = v.get("method").and_then(Value::as_str).map(str::to_string) else {
            return HandledJson {
                response: id.map(|id| response_json(id, Err(ApiError::new(codes::INVALID_REQUEST, "missing 'method'"))).to_string()),
                deferred: None,
            };
        };
        let params = v.get("params").cloned().unwrap_or(Value::Null);
        if let Some(e) = self.hold_refusal(&method, &params) {
            return HandledJson { response: id.map(|id| response_json(id, Err(e)).to_string()), deferred: None };
        }
        match (id, self.dispatch(&method, params, true)) {
            (None, _) => HandledJson { response: None, deferred: None },
            (Some(id), Reply::Deferred(tok)) => HandledJson { response: None, deferred: Some((tok, id)) },
            (Some(id), Reply::Now(r)) => HandledJson { response: Some(response_json(id, r).to_string()), deferred: None },
        }
    }

    /// While the simulation is held ([`crate::SimControl::hold`]), a request from the control
    /// link that would change something is refused (reads pass): the holder must see only its
    /// own changes. An `rpc.batch` is refused as a whole, before any of its calls runs, if one of
    /// them would be. Callers inside the engine (`App::call`, Lua, the holder itself) are not
    /// affected.
    fn hold_refusal(&self, method: &str, params: &Value) -> Option<ApiError> {
        let hold = self.control.hold?;
        let refused = |m: &str| self.api.info(m).is_some_and(|i| i.mutates) && !hold.allow.contains(&m);
        let culprit = if method == "rpc.batch" {
            params.get("calls").and_then(Value::as_array)?.iter().filter_map(|c| c.get("method")?.as_str()).find(|m| refused(m))?
        } else if refused(method) {
            method
        } else {
            return None;
        };
        let what = if culprit == method { format!("'{method}'") } else { format!("rpc.batch (its call '{culprit}')") };
        Some(
            ApiError::bad_state(format!(
                "{what} would change the simulation, which {} holds right now: nothing else may change it until that ends (reads still work)",
                hold.owner
            ))
            .with("held_by", json!(hold.owner))
            .hint(hold.hint),
        )
    }

    /// Summary-first discovery. No params: one line per method + type names.
    /// `{method}` or `{group}`: full schemas. `{types:true}`: component/resource schemas too.
    fn discover(&self, params: Value) -> Result<Value, ApiError> {
        let p: DiscoverParams = parse_params("rpc.discover", params)?;
        let builtins = builtin_infos();
        let all = || self.api.infos().chain(builtins.iter());
        let mut groups: Vec<&str> = all().map(|i| i.group).collect();
        groups.sort_unstable();
        groups.dedup();
        if let Some(m) = &p.method
            && !all().any(|i| i.name == m)
        {
            return Err(ApiError::new(codes::METHOD_NOT_FOUND, format!("rpc.discover: no method named '{m}'"))
                .with("similar", json!(crate::registry::similar(m, all().map(|i| i.name))))
                .hint("rpc.discover with no params lists every method (one line each) and the groups"));
        }
        if let Some(g) = &p.group
            && !groups.contains(&g.as_str())
        {
            return Err(ApiError::invalid(format!("rpc.discover: no group named '{g}'"))
                .with("field", json!("group"))
                .with("similar", json!(crate::registry::similar(g, groups.iter().copied())))
                .hint("rpc.discover with no params lists the groups"));
        }
        let methods: Vec<Value> = if p.method.is_some() || p.group.is_some() {
            all()
                .filter(|i| p.method.as_ref().is_none_or(|m| m == i.name) && p.group.as_ref().is_none_or(|g| g == i.group))
                .map(|i| serde_json::to_value(i).unwrap_or_default())
                .collect()
        } else {
            // One line per method; flags only when set (they are the exceptions).
            self.api
                .infos()
                .map(|i| {
                    let mut v = json!({"name": i.name, "summary": i.summary, "mutates": i.mutates});
                    if i.host {
                        v["host"] = json!(true);
                    } else if !i.scriptable {
                        v["control_only"] = json!(true);
                    }
                    if i.deferred {
                        v["deferred"] = json!(true);
                    }
                    if i.no_rollback {
                        v["no_rollback"] = json!(true);
                    }
                    v
                })
                .collect()
        };
        let mut out = json!({
            "protocol": crate::app::PROTOCOL,
            "groups": groups,
            "builtins": [
                "rpc.discover {method?, group?, types?} - this listing ({\"group\":\"rpc\"}: the built-ins' schemas)",
                "rpc.batch {calls:[{method, params}], stop_on_error=true, atomic=false} - run calls in order; atomic undoes all of them if one fails",
                "flags: control_only = not callable from Lua; host = reads/writes host state (clock, files, saves, settings, diagnostics): not from script hooks, fine from script.eval and agents; deferred = replies later, not in rpc.batch; no_rollback = effects a restore cannot undo, refused in an atomic rpc.batch"
            ],
            "methods": methods,
        });
        if p.types {
            out["components"] = self.world.registry().schemas_json(None, false);
        } else {
            out["component_names"] = json!(self.world.registry().names().collect::<Vec<_>>());
            out["resource_names"] = json!(self.world.registry().resource_names().collect::<Vec<_>>());
        }
        Ok(out)
    }

    fn batch(&mut self, params: Value) -> Result<Value, ApiError> {
        let p: BatchParams = parse_params("rpc.batch", params)?;
        // Refused up front, before anything runs: a batch either runs as asked or not at all.
        for (i, c) in p.calls.iter().enumerate() {
            let refuse = |e: ApiError| Err(e.with("index", json!(i)).with("method", json!(c.method)));
            if c.method == "rpc.batch" {
                return refuse(
                    ApiError::invalid(format!("calls[{i}]: rpc.batch cannot be nested"))
                        .hint("put the inner calls into this batch's `calls` (nothing was run)"),
                );
            }
            let Some(info) = self.api.info(&c.method) else { continue }; // unknown: that call fails
            if info.deferred {
                return refuse(
                    ApiError::bad_state(format!("calls[{i}]: '{}' replies asynchronously and cannot run inside rpc.batch", c.method))
                        .hint("call it on its own, before or after the batch (nothing was run)"),
                );
            }
            if p.atomic && info.no_rollback {
                return refuse(
                    ApiError::invalid(format!(
                        "calls[{i}]: '{}' has effects a rollback cannot undo (files, input, settings, loaded content or process exit), so an atomic batch cannot contain it",
                        c.method
                    ))
                    .hint("call it outside the atomic batch, or use atomic:false (nothing was run)"),
                );
            }
        }
        let before = if p.atomic { Some(Rollback::capture(self)?) } else { None };
        let mut results = Vec::with_capacity(p.calls.len());
        let (mut ok, mut failed) = (0, 0);
        for (i, c) in p.calls.into_iter().enumerate() {
            match self.dispatch(&c.method, c.params, false) {
                Reply::Now(Ok(v)) => {
                    ok += 1;
                    results.push(json!({"i": i, "method": c.method, "ok": true, "result": v}));
                }
                Reply::Now(Err(e)) => {
                    failed += 1;
                    results.push(json!({"i": i, "method": c.method, "ok": false, "error": e}));
                    if p.stop_on_error || p.atomic {
                        break;
                    }
                }
                Reply::Deferred(_) => unreachable!("dispatch(allow_deferred=false) never defers"),
            }
        }
        let rolled_back = match before {
            Some(b) if failed > 0 => {
                b.apply(self, ok > 0)?;
                true
            }
            _ => false,
        };
        Ok(json!({"tick": self.world.tick, "failed": failed, "rolled_back": rolled_back, "results": results}))
    }
}

/// What an atomic `rpc.batch` puts back when a call fails: the simulation state (a snapshot) and
/// the control-plane state its calls can change (sim control, `last_panic`, snapshot slots).
/// Methods with other lasting effects are `no_rollback` and refused before the batch runs.
struct Rollback {
    world: Vec<u8>,
    paused: bool,
    timescale: f64,
    accumulator: f64,
    max_ticks_per_update: u32,
    last_panic: Option<String>,
    slots: crate::builtin::SnapshotSlots,
}

impl Rollback {
    fn capture(app: &App) -> Result<Self, ApiError> {
        let c = &app.control;
        Ok(Rollback {
            world: app.snapshot().map_err(|e| ApiError::internal(format!("rpc.batch: cannot snapshot for rollback: {e}")))?,
            paused: c.paused,
            timescale: c.timescale,
            accumulator: c.accumulator,
            max_ticks_per_update: c.max_ticks_per_update,
            last_panic: app.last_panic.clone(),
            slots: app.world.runtime::<crate::builtin::SnapshotSlots>().map(|s| s.clone()).unwrap_or_default(),
        })
    }

    /// Put everything back. The world is restored (PostRestore runs) unless no call succeeded
    /// and the state is byte-identical, so a batch whose first call fails disturbs nothing.
    fn apply(self, app: &mut App, any_ok: bool) -> Result<(), ApiError> {
        if any_ok || app.snapshot().map_or(true, |now| now != self.world) {
            app.restore(&self.world).map_err(|e| ApiError::internal(format!("atomic rollback failed: {e}")))?;
        }
        let c = &mut app.control;
        c.paused = self.paused;
        c.timescale = self.timescale;
        c.accumulator = self.accumulator;
        c.max_ticks_per_update = self.max_ticks_per_update;
        app.last_panic = self.last_panic;
        app.world.insert_runtime(self.slots);
        Ok(())
    }
}

/// `rpc.discover` params.
#[derive(serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DiscoverParams {
    /// One method's full entry (params schema, result schema when declared, example), e.g.
    /// "entity.spawn".
    #[serde(default)]
    method: Option<String>,
    /// Full entries of every method in this group, e.g. "physics" ("rpc": the built-ins).
    #[serde(default)]
    group: Option<String>,
    /// Add every component's JSON schema (large; world.schemas {names} shows a few).
    #[serde(default)]
    types: bool,
}

/// `rpc.batch` params.
#[derive(serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BatchParams {
    /// Calls to run in order, in this one request (no ticks run in between unless a call steps).
    calls: Vec<BatchCall>,
    /// Stop at the first failing call (default true); false runs the rest anyway.
    #[serde(default = "default_true")]
    stop_on_error: bool,
    /// All or nothing: if a call fails, undo every call of the batch (simulation state, sim
    /// control, last_panic, snapshot slots) and report `rolled_back: true`. Methods marked
    /// `no_rollback` (files, input, settings, loaded content, quitting) are refused up front.
    #[serde(default)]
    atomic: bool,
}

/// One call of an `rpc.batch`.
#[derive(serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BatchCall {
    /// Method name, e.g. "entity.spawn" (not rpc.batch; deferred methods are refused).
    method: String,
    /// The method's params, as for a single call.
    #[serde(default)]
    params: Value,
}

fn default_true() -> bool {
    true
}

/// Entries for the built-ins, so `rpc.discover {method:"rpc.batch"}` shows their params.
fn builtin_infos() -> [MethodInfo; 2] {
    [
        MethodInfo {
            name: "rpc.batch",
            group: "rpc",
            summary: "Run calls in order in one request; atomic:true undoes all of them if one fails",
            mutates: true,
            deferred: false,
            scriptable: false,
            no_rollback: false,
            host: false,
            params: schema_of::<BatchParams>(),
            result: Value::Null,
            example: json!({"atomic": true, "calls": [
                {"method": "entity.spawn", "params": {"name": "probe"}},
                {"method": "sim.step", "params": {"ticks": 10}}
            ]}),
        },
        MethodInfo {
            name: "rpc.discover",
            group: "rpc",
            summary: "This listing: one line per method, or full schemas for {method} / {group}",
            mutates: false,
            deferred: false,
            scriptable: true,
            no_rollback: false,
            host: false,
            params: schema_of::<DiscoverParams>(),
            result: Value::Null,
            example: json!({"group": "entity"}),
        },
    ]
}
