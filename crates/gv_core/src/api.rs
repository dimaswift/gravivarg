//! The engine API: ONE registry of named methods shared by every caller.
//!
//! - Agents (MCP → gv-mcp bridge → gv_control hub → [`App::handle_json`])
//! - Lua (`gv.call("entity.spawn", {...})`)
//! - Rust tests (`app.call("sim.step", json!({"ticks": 60}))`)
//!
//! Methods are typed: params are a serde struct deriving `JsonSchema` (use
//! `#[serde(deny_unknown_fields)]` so typos are rejected), results are any `Serialize`.
//! The schema is generated, so `rpc.discover` can never drift from the code.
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
    /// Usable from Lua `gv.call` (false for control-plane-only methods like sim.step).
    pub scriptable: bool,
    pub params: Value,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub example: Value,
}

#[derive(Clone)]
pub struct MethodSpec {
    pub group: &'static str,
    pub summary: &'static str,
    pub mutates: bool,
    pub scriptable: bool,
    pub example: Value,
}

/// Start a method spec: `spec("physics", "Cast a ray").example(json!({...}))`.
pub fn spec(group: &'static str, summary: &'static str) -> MethodSpec {
    MethodSpec { group, summary, mutates: false, scriptable: true, example: Value::Null }
}
impl MethodSpec {
    pub fn mutates(mut self) -> Self {
        self.mutates = true;
        self
    }
    /// Control-plane only: not callable from Lua (e.g. stepping the sim from inside a tick).
    pub fn control_only(mut self) -> Self {
        self.scriptable = false;
        self
    }
    pub fn example(mut self, v: Value) -> Self {
        self.example = v;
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
}

pub fn schema_of<P: JsonSchema>() -> Value {
    let mut s = serde_json::to_value(schemars::schema_for!(P)).unwrap_or(Value::Null);
    if let Some(o) = s.as_object_mut() {
        o.remove("$schema");
        o.remove("title");
    }
    s
}

fn parse_params<P: DeserializeOwned + JsonSchema>(name: &str, params: Value) -> Result<P, ApiError> {
    let params = if params.is_null() { json!({}) } else { params };
    serde_json::from_value::<P>(params).map_err(|e| {
        ApiError::invalid(format!("{name}: {e}"))
            .with("params_schema", schema_of::<P>())
            .hint(format!("fix params to match params_schema (rpc.discover {{\"method\":\"{name}\"}})"))
    })
}

impl Api {
    /// Register a typed method that replies immediately.
    pub fn add<P, R, F>(&mut self, name: &'static str, s: MethodSpec, f: F)
    where
        P: DeserializeOwned + JsonSchema + 'static,
        R: Serialize + 'static,
        F: Fn(&mut App, P) -> Result<R, ApiError> + 'static,
    {
        let info = MethodInfo {
            name,
            group: s.group,
            summary: s.summary,
            mutates: s.mutates,
            deferred: false,
            scriptable: s.scriptable,
            params: schema_of::<P>(),
            example: s.example,
        };
        let handler: Handler = Rc::new(move |app, params, _tok| {
            Reply::Now(
                parse_params::<P>(name, params)
                    .and_then(|p| f(app, p))
                    .and_then(|r| serde_json::to_value(r).map_err(|e| ApiError::internal(e.to_string()))),
            )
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
            params: schema_of::<P>(),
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
        self.completed.push((tok, r));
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
            "rpc.discover" => return Reply::Now(Ok(self.discover(&params))),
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
            Ok(r) => r,
            Err(p) => {
                let msg = panic_message(p.as_ref());
                log::error!(target: "api", "method '{method}' panicked: {msg}");
                Reply::Now(Err(ApiError::new(codes::PANIC, format!("'{method}' panicked: {msg}"))
                    .hint("this is an engine bug; check log.tail for the location and report/fix it")))
            }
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
        match (id, self.dispatch(&method, params, true)) {
            (None, _) => HandledJson { response: None, deferred: None },
            (Some(id), Reply::Deferred(tok)) => HandledJson { response: None, deferred: Some((tok, id)) },
            (Some(id), Reply::Now(r)) => HandledJson { response: Some(response_json(id, r).to_string()), deferred: None },
        }
    }

    /// Summary-first discovery. No params: one line per method + type names.
    /// `{method}` or `{group}`: full schemas. `{types:true}`: component/resource schemas too.
    fn discover(&self, p: &Value) -> Value {
        let want_method = p.get("method").and_then(Value::as_str);
        let want_group = p.get("group").and_then(Value::as_str);
        let full = want_method.is_some() || want_group.is_some();
        let methods: Vec<Value> =
            self.api
                .infos()
                .filter(|i| want_method.is_none_or(|m| m == i.name) && want_group.is_none_or(|g| g == i.group))
                .map(|i| {
                    if full {
                        serde_json::to_value(i).unwrap()
                    } else {
                        json!({"name": i.name, "summary": i.summary, "mutates": i.mutates})
                    }
                })
                .collect();
        let mut groups: Vec<&str> = self.api.infos().map(|i| i.group).collect();
        groups.dedup();
        let mut out = json!({
            "protocol": crate::app::PROTOCOL,
            "groups": groups,
            "builtins": [
                "rpc.discover {method?, group?, types?} - this listing",
                "rpc.batch {calls:[{method, params}], stop_on_error=true, atomic=false} - run calls in order; atomic restores state on failure"
            ],
            "methods": methods,
        });
        if p.get("types").and_then(Value::as_bool) == Some(true) {
            out["components"] = self.world.registry().schemas_json(None, false);
        } else {
            out["component_names"] = json!(self.world.registry().names().collect::<Vec<_>>());
            out["resource_names"] = json!(self.world.registry().resource_names().collect::<Vec<_>>());
        }
        out
    }

    fn batch(&mut self, p: Value) -> Result<Value, ApiError> {
        #[derive(serde::Deserialize)]
        struct Call {
            method: String,
            #[serde(default)]
            params: Value,
        }
        let calls: Vec<Call> = serde_json::from_value(p.get("calls").cloned().unwrap_or(Value::Null))
            .map_err(|e| ApiError::invalid(format!("rpc.batch: 'calls' must be [{{method, params}}]: {e}")))?;
        let stop = p.get("stop_on_error").and_then(Value::as_bool).unwrap_or(true);
        let atomic = p.get("atomic").and_then(Value::as_bool).unwrap_or(false);
        let before = if atomic { Some(self.snapshot().map_err(|e| ApiError::internal(e.to_string()))?) } else { None };
        let mut results = Vec::with_capacity(calls.len());
        let mut failed = 0;
        for (i, c) in calls.into_iter().enumerate() {
            if c.method == "rpc.batch" {
                return Err(ApiError::invalid("rpc.batch cannot be nested"));
            }
            match self.dispatch(&c.method, c.params, false) {
                Reply::Now(Ok(v)) => results.push(json!({"i": i, "method": c.method, "ok": true, "result": v})),
                Reply::Now(Err(e)) => {
                    failed += 1;
                    results.push(json!({"i": i, "method": c.method, "ok": false, "error": e}));
                    if stop || atomic {
                        break;
                    }
                }
                Reply::Deferred(_) => unreachable!(),
            }
        }
        let rolled_back = if let (Some(bytes), true) = (before, failed > 0) {
            self.restore(&bytes).map_err(|e| ApiError::internal(format!("atomic rollback failed: {e}")))?;
            true
        } else {
            false
        };
        Ok(json!({"tick": self.world.tick, "failed": failed, "rolled_back": rolled_back, "results": results}))
    }
}
