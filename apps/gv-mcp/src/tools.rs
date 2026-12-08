//! The MCP tool surface (rmcp). A deliberately small set: engine lifecycle (`engine_*`),
//! `discover`, the generic `call`/`batch`, `step`, `screenshot` and `logs`. Everything else is an
//! engine method reached through `call`/`batch`, so new engine features need no MCP changes.
//!
//! Results are compact JSON text (no duplicate structuredContent: it would double the tokens).
//! Engine errors become tool errors (`isError`) that carry the engine's structured error
//! `{code, message, data: {hint, ...}}` unchanged under `"error"`.
use crate::{
    bridge::Bridge,
    launch::{self, Mode},
    shots,
    util::{self, codes, err, with},
};
use base64::Engine as _;
use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::*,
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

pub const INSTRUCTIONS: &str = "\
gv-mcp drives gravivarg engines (native, browser or node) through their JSON-RPC control API.
Start: engine_launch {mode:\"nogpu\"} (simulation only, starts paused) | \"headless\" (offscreen rendering, \
screenshots, starts paused) | \"node\" (the wasm build under node, starts paused: native vs wasm hash checks) \
| \"windowed\" | \"web\" (wasm in headless Chrome). An engine started by hand with --control=auto shows up via \
engine_attach. Engines boot the packages/ content (mod scripts, start scene); engine_launch returns once it \
is loaded (sim.step is refused while content loads: call engine.wait_ready). world.query lists the entities.
Then discover once (no args: one line per method; {group} or {method}: params schemas) and use call / batch.
Code mode (best for multi-step work): run {code} executes a Luau program in the engine: every method is a function \
(entity.spawn{...}), gv.step(n) / gv.step_until(fn, max_ticks) / gv.screenshot{} work inside it; the return value, \
print output and screenshots come back in one reply; globals persist between runs. discover {luau:true} or help() in a program list the API as typed Luau.
Prefer batch for several reads/writes: one round trip at one frame boundary; atomic:true rolls back on failure.
The simulation is fixed-step and deterministic: advance paused engines with step {ticks, hash:true}; equal \
hashes mean identical state. When a tick starts loading content, step waits for it and runs the rest \
(waited_for_loading); call sim.step stops there instead (stopped:\"loading\": engine.wait_ready, then step on).
Inspect: world.stats, world.query {with, include, limit}, entity.get, perf.stats, sim.status.
Edit safely: snapshot.save {slot} before risky changes, snapshot.load {slot} to undo.
screenshot returns a small PNG (default 320x180) and saves the full image under .gravivarg/shots/.
logs returns engine log lines; pass the returned cursor as after to get only new ones. After a crash it \
falls back to the bridge buffer and the process stderr (build errors too).
Errors are JSON {code, message, data:{hint, ...}}: follow the hint, check params with discover {method}, retry.
Several engines: every engine tool takes engine:\"eN\" (default: the one launched or attached last); engine_list shows them.
Changed engine code? engine_stop, then engine_launch again (cargo rebuilds).";

// ------------------------------------------------------------------------------- params

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LaunchParams {
    /// nogpu: simulation only, no window (fastest, deterministic). headless: renders offscreen
    /// (screenshots), no window. windowed: a desktop window. web: the wasm build served locally in
    /// headless Chrome. node: the wasm build under node, simulation only (native vs wasm hash
    /// checks without a browser).
    pub mode: Mode,
    /// Extra engine arguments, e.g. ["--scene=none", "--seed=7"] (`gravivarg --help` lists
    /// them). For web they become page URL parameters (--k=v becomes ?k=v).
    #[serde(default)]
    pub args: Vec<String>,
    /// Build with --release (web: the web-size profile instead of web-dev).
    #[serde(default)]
    pub release: bool,
    /// Start with the simulation paused (advance it with step). Default: true for
    /// nogpu/headless/node, false for windowed/web.
    pub paused: Option<bool>,
    /// Run this prebuilt engine (path relative to the project root) instead of building it:
    /// native modes a gravivarg binary (default $GV_ENGINE_BIN, else `cargo run -p gravivarg`),
    /// node mode a gravivarg.js (default: `cargo build --target wasm32-unknown-emscripten`).
    pub bin: Option<String>,
    /// Web only: show the browser window instead of running Chrome headless.
    #[serde(default)]
    pub visible: bool,
    /// Seconds to wait for build + start + connect (default 300).
    pub timeout_s: Option<f64>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttachParams {
    /// Seconds to wait for an engine to connect (default 30).
    pub timeout_s: Option<f64>,
    /// Wait for a NEW connection even if an engine is already connected.
    #[serde(default)]
    pub new: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    /// Include sim.status of every connected engine (default true).
    pub status: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StopParams {
    /// Engine id ("e1"); default: the most recent engine.
    pub engine: Option<String>,
    /// Stop every engine this bridge knows.
    #[serde(default)]
    pub all: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiscoverParams {
    /// Only this group (e.g. "world"), with full params schemas.
    pub group: Option<String>,
    /// Only this method (e.g. "entity.spawn"), with its full params schema.
    pub method: Option<String>,
    /// Also return component and resource JSON schemas.
    #[serde(default)]
    pub types: bool,
    /// Luau declarations for `run` programs instead of JSON schemas: alone the overview (groups
    /// and the gv helpers), with group/method their typed functions (agent.api).
    #[serde(default)]
    pub luau: bool,
    /// Engine id; default: the engine launched or attached last (engine_list: default_engine).
    pub engine: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunParams {
    /// Luau program: an expression (`world.stats{}`) or statements ending in `return ...`. Every
    /// engine method is a function (`entity.spawn{name = "a"}`); gv.step(n), gv.step_until(fn,
    /// max_ticks), gv.screenshot{width, height}, print(); help() lists the API. Globals persist
    /// between runs, locals do not.
    pub code: String,
    /// Engine id; default: the engine launched or attached last (engine_list: default_engine).
    pub engine: Option<String>,
    /// Wall-clock limit in seconds, steps included (default 60, at most 3600): the engine stops
    /// the program there (what it changed stays changed).
    pub timeout_s: Option<f64>,
    /// Instruction budget of the program's own Lua work (default 1e10, at most 1e12):
    /// deterministic, the same program stops at the same point every time.
    pub budget: Option<u64>,
    /// Add the state hash after the program (determinism checks).
    #[serde(default)]
    pub hash: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CallParams {
    /// Engine method, e.g. "world.query" (discover lists them).
    pub method: String,
    /// Method params object (default {}).
    pub params: Option<Value>,
    /// Engine id; default: the engine launched or attached last (engine_list: default_engine).
    pub engine: Option<String>,
    /// Seconds to wait for the reply (default 30).
    pub timeout_s: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BatchCall {
    /// Engine method.
    pub method: String,
    /// Method params object (default {}).
    pub params: Option<Value>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BatchParams {
    /// Calls run in order inside one frame boundary (deferred methods such as render.screenshot
    /// are not allowed here).
    pub calls: Vec<BatchCall>,
    /// Restore the state from before the batch if any call fails.
    #[serde(default)]
    pub atomic: bool,
    /// Stop at the first failing call (default true; always true when atomic).
    pub stop_on_error: Option<bool>,
    /// Engine id; default: the engine launched or attached last (engine_list: default_engine).
    pub engine: Option<String>,
    /// Seconds to wait for the reply (default 60).
    pub timeout_s: Option<f64>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepParams {
    /// Fixed ticks to run now (default 1, max 100000). Works while paused.
    pub ticks: Option<u64>,
    /// Include the FNV state hash (determinism checks).
    #[serde(default)]
    pub hash: bool,
    /// Engine id; default: the engine launched or attached last (engine_list: default_engine).
    pub engine: Option<String>,
    /// Seconds to wait for the reply (default 120).
    pub timeout_s: Option<f64>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScreenshotParams {
    /// Width in pixels, 16..=4096 (default 320). Small images save tokens.
    pub width: Option<u32>,
    /// Height in pixels, 16..=4096 (default 180).
    pub height: Option<u32>,
    /// Engine id; default: the engine launched or attached last (engine_list: default_engine).
    pub engine: Option<String>,
    /// Seconds to wait for the frame (default 30).
    pub timeout_s: Option<f64>,
}

/// Where log lines come from.
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogSource {
    /// Engine log.tail when connected; otherwise the bridge buffer plus the process stderr.
    #[default]
    Auto,
    /// The engine's own ring buffer (log.tail); needs a connected engine.
    Engine,
    /// Records the engine pushed to the bridge (survive crashes and disconnects).
    Bridge,
    /// The launched process's stderr / build output / browser console (raw lines).
    Stderr,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogsParams {
    /// Engine id; default: the most recent engine (connected or not).
    pub engine: Option<String>,
    /// Only records with seq > after (pass the cursor from the previous call).
    pub after: Option<u64>,
    /// Minimum level: error | warn | info | debug | trace (default info).
    pub level: Option<String>,
    /// Only targets starting with this prefix (e.g. "physics").
    pub target: Option<String>,
    /// Max records/lines (default 100, max 1000).
    pub limit: Option<usize>,
    /// auto | engine | bridge | stderr (default auto).
    pub source: Option<LogSource>,
    /// Return records as JSON objects instead of compact text lines.
    #[serde(default)]
    pub json: bool,
}

// ------------------------------------------------------------------------------- helpers

fn ok(v: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![ContentBlock::text(util::pretty(&v))]))
}

fn fail(e: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::error(vec![ContentBlock::text(util::pretty(&json!({ "error": e })))]))
}

fn reply(r: Result<Value, Value>) -> Result<CallToolResult, McpError> {
    match r {
        Ok(v) => ok(v),
        Err(e) => fail(e),
    }
}

/// Add a `{"note": ...}` text block (the untargeted call went to a different engine than the
/// previous one) to a tool result, success or error.
fn noted(r: Result<CallToolResult, McpError>, note: Option<String>) -> Result<CallToolResult, McpError> {
    match (r, note) {
        (Ok(mut res), Some(n)) => {
            res.content.push(ContentBlock::text(util::pretty(&json!({ "note": n }))));
            Ok(res)
        }
        (r, _) => r,
    }
}

/// Screenshot tool sizes: the engine renders 16..=8192, but the tool's image also travels
/// base64 in the reply and inline, so it stops at 4096.
pub const SHOT_SIDES: std::ops::RangeInclusive<u32> = 16..=4096;

fn shot_size(width: Option<u32>, height: Option<u32>) -> Result<(u32, u32), Value> {
    let (w, h) = (width.unwrap_or(320), height.unwrap_or(180));
    if SHOT_SIDES.contains(&w) && SHOT_SIDES.contains(&h) {
        return Ok((w, h));
    }
    Err(err(
        codes::BAD_ARGS,
        format!("size {w}x{h} is out of range: width and height must be {}..={}", SHOT_SIDES.start(), SHOT_SIDES.end()),
        "small images save tokens; for a file up to 8192 a side use call render.screenshot {width, height, path:\"target/shots/big.png\", include_data:false}",
    ))
}

/// Validate a timeout in seconds.
fn secs(v: Option<f64>, default: f64) -> Result<Duration, Value> {
    let s = v.unwrap_or(default);
    if !s.is_finite() || s <= 0.0 || s > 86_400.0 {
        return Err(err(
            codes::BAD_ARGS,
            format!("timeout_s must be in (0, 86400], got {s}"),
            format!("omit it for the default ({default} s)"),
        ));
    }
    Ok(Duration::from_secs_f64(s))
}

fn obj_params(p: Option<Value>) -> Result<Value, Value> {
    match p {
        None | Some(Value::Null) => Ok(json!({})),
        Some(v @ Value::Object(_)) => Ok(v),
        Some(other) => Err(err(
            codes::BAD_ARGS,
            format!("params must be a JSON object, got {}", kind(&other)),
            "pass {\"key\": value} (discover {method} shows the expected fields)",
        )),
    }
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// `#12 t34 INFO target: message` (compact, one line per record).
fn log_line(r: &Value) -> String {
    format!(
        "#{} t{} {} {}: {}",
        r["seq"].as_u64().unwrap_or(0),
        r["tick"].as_u64().unwrap_or(0),
        r["level"].as_str().unwrap_or("?").to_ascii_uppercase(),
        r["target"].as_str().unwrap_or(""),
        r["msg"].as_str().unwrap_or("")
    )
}

fn shape_logs(mut v: Value, as_json: bool) -> Value {
    if !as_json && let Some(recs) = v.get_mut("records").map(Value::take) {
        let lines: Vec<String> = recs.as_array().into_iter().flatten().map(log_line).collect();
        if let Some(o) = v.as_object_mut() {
            o.remove("records");
            o.insert("lines".into(), json!(lines));
        }
    }
    v
}

/// Loading waits one `step` call makes at most (each follows at least one tick, and all of them
/// share the call's `timeout_s`).
pub const MAX_LOADING_WAITS: usize = 100;

/// `sim.step {ticks}` that rides through content loads. The engine ends a batch at a tick that
/// started a simulation-critical load (`stopped: "loading"`, `ticks_run < ticks`) and refuses to
/// step while one is pending (BAD_STATE with `data.loading`), so results never depend on IO
/// timing. The tool then calls `engine.wait_ready` and steps the remaining ticks: the same ticks
/// run as with one uninterrupted call, and the reply says where it waited
/// (`waited_for_loading: [{tick, waited_ms, loading}]`). `ticks_run` and `wall_ms` cover the whole
/// call. Engines without `engine.wait_ready` get the engine's partial reply unchanged.
async fn step_through_loading(bridge: &Bridge, id: &str, ticks: u64, hash: bool, timeout: Duration) -> Result<Value, Value> {
    let deadline = tokio::time::Instant::now() + timeout;
    let left_time = || deadline.saturating_duration_since(tokio::time::Instant::now());
    let (mut left, mut ran, mut wall_ms) = (ticks, 0u64, 0.0f64);
    let mut waits: Vec<Value> = Vec::new();
    // Progress so far, for errors that end the call after some ticks ran.
    let progress = |e: Value, ran: u64, waits: &[Value]| -> Value {
        if ran == 0 && waits.is_empty() { e } else { with(with(e, "ticks_run_before", json!(ran)), "waited_for_loading", json!(waits)) }
    };
    loop {
        let r = bridge.call(Some(id), "sim.step", json!({"ticks": left, "hash": hash}), left_time()).await;
        // (the tick it stopped at, what is loading, what to return when the engine cannot wait)
        let (stopped_at, loading, as_is) = match r {
            Ok((_, mut v)) => {
                let n = v["ticks_run"].as_u64().unwrap_or(0).min(left);
                ran += n;
                left -= n;
                wall_ms += v["wall_ms"].as_f64().unwrap_or(0.0);
                if !waits.is_empty() {
                    v["ticks_run"] = json!(ran);
                    v["wall_ms"] = json!((wall_ms * 100.0).round() / 100.0);
                    v["waited_for_loading"] = json!(waits);
                }
                if v["stopped"] != "loading" || left == 0 {
                    return Ok(v);
                }
                if waits.len() >= MAX_LOADING_WAITS {
                    v["hint"] = json!(format!(
                        "content kept loading ({MAX_LOADING_WAITS} waits in one call); step again for the remaining {left} ticks"
                    ));
                    return Ok(v);
                }
                (v["tick"].clone(), v["loading"].clone(), Ok(v))
            }
            // Refused up front: a load is pending (a spawn or restore just before, or the
            // engine is still booting its content). Wait for it like for a mid-batch load.
            Err(e) if e["code"] == codes::BAD_STATE && e["data"]["loading"].is_object() && waits.len() < MAX_LOADING_WAITS => {
                (Value::Null, e["data"]["loading"].clone(), Err(progress(e, ran, &waits)))
            }
            Err(e) => return Err(progress(e, ran, &waits)),
        };
        let wait = json!({"timeout_s": left_time().as_secs_f64().clamp(0.1, 3600.0)});
        match bridge.call(Some(id), "engine.wait_ready", wait, left_time() + Duration::from_secs(2)).await {
            Ok((_, w)) => {
                let tick = if stopped_at.is_null() { w["tick"].clone() } else { stopped_at };
                waits.push(json!({"tick": tick, "waited_ms": w["waited_ms"], "loading": loading}));
            }
            // An engine without content gates (no engine.wait_ready): what it said, unchanged.
            Err(e) if e["code"] == codes::METHOD_NOT_FOUND => return as_is,
            Err(e) => return Err(progress(e, ran, &waits)),
        }
    }
}

/// For an engine without `agent.run` / `agent.api`.
const OLD_ENGINE: &str = "this engine was built before code mode (agent.run): engine_stop, then engine_launch rebuilds it";

/// How much longer than the program's own limit the tool waits for the engine's reply (the
/// engine stops the program at timeout_s; a screenshot or a slow frame may add a little).
pub const RUN_MARGIN: Duration = Duration::from_secs(30);

/// Numbers the tags of this server's runs (`agent.run {tag}`).
static RUN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The program limits `agent.run` accepts (the engine checks them too).
pub const RUN_MAX_TIMEOUT_S: f64 = 3600.0;

/// A finished `agent.run` (reply or error) as a tool result: the JSON with each screenshot
/// replaced by its caption (saved file under .gravivarg/shots/), then the images in order.
fn program_result(v: Value, is_error: bool, shots: Vec<(String, Value)>, note: Option<String>) -> Result<CallToolResult, McpError> {
    let body = if is_error { json!({ "error": v }) } else { v };
    let mut content = vec![ContentBlock::text(util::pretty(&body))];
    content.extend(shots.into_iter().map(|(b64, _)| ContentBlock::image(b64, "image/png")));
    let r = if is_error { CallToolResult::error(content) } else { CallToolResult::success(content) };
    noted(Ok(r), note)
}

// ------------------------------------------------------------------------------- server

#[derive(Clone)]
pub struct GvMcp {
    bridge: Arc<Bridge>,
    tool_router: ToolRouter<GvMcp>,
}

#[tool_router]
impl GvMcp {
    pub fn new(bridge: Arc<Bridge>) -> Self {
        Self { bridge, tool_router: Self::tool_router() }
    }

    /// The engine a call goes to, and for a call without `engine` a note when that is not the
    /// engine the previous such call went to.
    fn target(&self, engine: Option<&str>) -> Result<(String, Option<String>), Value> {
        let id = self.bridge.resolve(engine)?;
        let note = if engine.is_none() { self.bridge.note_target(&id) } else { None };
        Ok((id, note))
    }

    #[tool(
        description = "Start an engine that connects back to this bridge and wait until it is ready. mode: nogpu | headless | windowed | web. Builds with cargo first (stderr/build output: logs {source:\"stderr\"}). Returns the engine id, summary and sim.status.",
        annotations(read_only_hint = false, destructive_hint = false, open_world_hint = false)
    )]
    async fn engine_launch(&self, Parameters(p): Parameters<LaunchParams>) -> Result<CallToolResult, McpError> {
        let timeout = match secs(p.timeout_s, 300.0) {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        let req =
            launch::Request { mode: p.mode, args: p.args, release: p.release, paused: p.paused, bin: p.bin, visible: p.visible, timeout };
        reply(launch::launch(&self.bridge, req).await)
    }

    #[tool(
        description = "Wait for an engine started elsewhere (e.g. `cargo run -p gravivarg -- --control=auto`, or a browser tab with ?control=auto) to connect. Returns immediately if one is connected unless new:true.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn engine_attach(&self, Parameters(p): Parameters<AttachParams>) -> Result<CallToolResult, McpError> {
        let timeout = match secs(p.timeout_s, 30.0) {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        let before = self.bridge.connected_ids();
        if !p.new
            && let Ok(id) = self.bridge.resolve(None)
        {
            self.bridge.set_default(&id);
            return ok(json!({"engine": self.bridge.summary(&id), "waited": false}));
        }
        let t0 = std::time::Instant::now();
        let got = self
            .bridge
            .wait_until(timeout, |engines| {
                engines
                    .iter()
                    .filter(|e| e.connected() && !before.iter().any(|(id, v)| *id == e.id && *v == e.version))
                    .max_by_key(|e| e.connected_unix)
                    .map(|e| e.id.clone())
            })
            .await;
        match got {
            Some(id) => {
                // The engine the agent attached to is the target of calls without `engine` now
                // (a connection alone never takes that over).
                self.bridge.set_default(&id);
                ok(json!({"engine": self.bridge.summary(&id), "waited_s": (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0}))
            }
            None => {
                let list = self.bridge.list();
                fail(with(
                    with(
                        err(
                            codes::NO_ENGINE,
                            format!("no engine connected within {:.0} s", timeout.as_secs_f64()),
                            format!(
                                "start one with engine_launch, or run the engine with --control=auto (it reads {}); recent_events shows rejected connections (stale token, wrong origin)",
                                self.bridge.bridge_file.display()
                            ),
                        ),
                        "bridge_url",
                        json!(self.bridge.engine_url()),
                    ),
                    "recent_events",
                    list["recent_events"].clone(),
                ))
            }
        }
    }

    #[tool(
        description = "List engines (id, state, mode, pid, logs, exit reason) with each connected engine's sim.status, plus the bridge address and recent connection events.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn engine_list(&self, Parameters(p): Parameters<ListParams>) -> Result<CallToolResult, McpError> {
        let mut v = self.bridge.list();
        if p.status.unwrap_or(true) {
            for (id, _) in self.bridge.connected_ids() {
                let st = self.bridge.call(Some(&id), "sim.status", json!({}), Duration::from_secs(2)).await;
                if let Some(e) = v["engines"].as_array_mut().and_then(|a| a.iter_mut().find(|e| e["id"] == id.as_str())) {
                    e["status"] = match st {
                        Ok((_, s)) => s,
                        Err(e) => json!({"error": e}),
                    };
                }
            }
        }
        ok(v)
    }

    #[tool(
        description = "Stop an engine: asks it to quit (control.quit), then kills processes this bridge launched. engine defaults to the most recent; all:true stops every engine.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    async fn engine_stop(&self, Parameters(p): Parameters<StopParams>) -> Result<CallToolResult, McpError> {
        if p.all {
            let ids: Vec<String> = self.bridge.list()["engines"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|e| !matches!(e["state"].as_str(), Some("stopped" | "exited" | "failed")))
                .filter_map(|e| e["id"].as_str().map(str::to_string))
                .collect();
            let mut out = Vec::new();
            for id in ids {
                out.push(launch::stop(&self.bridge, &id).await);
            }
            return ok(json!({"stopped": out}));
        }
        let Some(id) = self.bridge.any_engine(p.engine.as_deref()) else {
            return fail(err(
                if p.engine.is_some() { codes::UNKNOWN_ENGINE } else { codes::NO_ENGINE },
                match &p.engine {
                    Some(e) => format!("no engine '{e}'"),
                    None => "no engine to stop".into(),
                },
                "engine_list shows engine ids",
            ));
        };
        ok(launch::stop(&self.bridge, &id).await)
    }

    #[tool(
        description = "List engine API methods (no args: one line each, plus group, component and resource names). {group} or {method}: full params schemas and examples. types:true adds component/resource schemas.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn discover(&self, Parameters(p): Parameters<DiscoverParams>) -> Result<CallToolResult, McpError> {
        if p.luau {
            if p.types || (p.group.is_some() && p.method.is_some()) {
                return fail(err(
                    codes::BAD_ARGS,
                    "luau takes at most one of group or method, and not types",
                    "discover {luau:true, group:\"entity\"} or {luau:true, method:\"entity.spawn\"}",
                ));
            }
            let name = p.method.as_ref().or(p.group.as_ref());
            let params = name.map_or(json!({}), |n| json!({"name": n}));
            return match self.bridge.call(p.engine.as_deref(), "agent.api", params, Duration::from_secs(30)).await {
                // Declarations read best as they are, not as an escaped JSON string.
                Ok((_, v)) if v["text"].is_string() => {
                    Ok(CallToolResult::success(vec![ContentBlock::text(v["text"].as_str().unwrap_or_default().to_string())]))
                }
                Ok((_, v)) => ok(v),
                Err(e) if e["code"] == codes::METHOD_NOT_FOUND => fail(with(e, "tool_hint", json!(OLD_ENGINE))),
                Err(e) => fail(e),
            };
        }
        let mut params = json!({});
        if let Some(g) = &p.group {
            params["group"] = json!(g);
        }
        if let Some(m) = &p.method {
            params["method"] = json!(m);
        }
        if p.types {
            params["types"] = json!(true);
        }
        let (id, mut v) = match self.bridge.call(p.engine.as_deref(), "rpc.discover", params, Duration::from_secs(30)).await {
            Ok(r) => r,
            Err(e) => return fail(e),
        };
        if p.group.is_none() && p.method.is_none() {
            return ok(v);
        }
        let empty = v["methods"].as_array().is_none_or(|m| m.is_empty());
        if empty && !p.types {
            // rpc.discover answers an unknown name with an empty list: say so, with suggestions.
            let (what, wanted, names): (&str, &str, Vec<String>) = match (&p.method, &p.group) {
                (Some(m), _) => {
                    let all = self.bridge.call(Some(&id), "rpc.discover", json!({}), Duration::from_secs(30)).await;
                    let names = all.ok().and_then(|(_, a)| a["methods"].as_array().cloned()).unwrap_or_default();
                    ("method", m, names.iter().filter_map(|x| x["name"].as_str().map(str::to_string)).collect())
                }
                (None, Some(g)) => {
                    ("group", g, v["groups"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect())
                }
                (None, None) => unreachable!("handled above"),
            };
            let similar = util::similar(wanted, names.iter().map(String::as_str));
            return fail(with(
                err(
                    if what == "method" { codes::METHOD_NOT_FOUND } else { codes::INVALID_PARAMS },
                    format!("no {what} named '{wanted}'"),
                    "discover with no arguments lists every method (one line each) and the groups",
                ),
                "similar",
                json!(similar),
            ));
        }
        // {group}/{method}: the method schemas are the answer; the global name lists that
        // rpc.discover repeats in every reply (~1 KB) are in the no-argument listing.
        if let Some(o) = v.as_object_mut() {
            for k in ["groups", "builtins", "component_names", "resource_names", "protocol"] {
                o.remove(k);
            }
        }
        ok(v)
    }

    #[tool(
        description = "Call one engine method with params, e.g. {method:\"world.query\", params:{with:[\"core.Transform2D\"], limit:10}}. Returns the method's result; engine errors come back as {error:{code, message, data:{hint}}}.",
        annotations(read_only_hint = false, destructive_hint = false, open_world_hint = false)
    )]
    async fn call(&self, Parameters(p): Parameters<CallParams>) -> Result<CallToolResult, McpError> {
        let (timeout, params) = match (secs(p.timeout_s, 30.0), obj_params(p.params)) {
            (Ok(t), Ok(params)) => (t, params),
            (Err(e), _) | (_, Err(e)) => return fail(e),
        };
        if p.method.trim().is_empty() {
            return fail(err(codes::BAD_ARGS, "method is empty", "discover lists method names"));
        }
        let (id, note) = match self.target(p.engine.as_deref()) {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        noted(reply(self.bridge.call(Some(&id), &p.method, params, timeout).await.map(|(_, v)| v)), note)
    }

    #[tool(
        description = "Code mode: run a Luau program inside the engine (its agent VM) and get its return value, print output, screenshots (as images) and ticks in ONE reply. Every engine method is a function (entity.spawn{...}, build.axle{...}); gv.step(n) and gv.step_until(fn, max_ticks) advance the simulation, gv.screenshot{width, height} captures a frame, help(\"group\") shows typed declarations. Globals persist between runs. While it runs nothing else changes the simulation. Errors carry the program line, a traceback and a hint.",
        annotations(read_only_hint = false, destructive_hint = false, open_world_hint = false)
    )]
    async fn run(
        &self,
        Parameters(p): Parameters<RunParams>,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let limit = p.timeout_s.unwrap_or(60.0);
        if !limit.is_finite() || limit <= 0.0 || limit > RUN_MAX_TIMEOUT_S {
            return fail(err(
                codes::BAD_ARGS,
                format!("timeout_s must be in (0, {RUN_MAX_TIMEOUT_S}], got {limit}"),
                "omit it for the default (60 s); split longer work into several runs (globals persist)",
            ));
        }
        if p.code.trim().is_empty() {
            return fail(err(
                codes::BAD_ARGS,
                "code is empty",
                "pass a Luau program, e.g. code:\"return world.stats{}\" (help() lists the API)",
            ));
        }
        let (id, note) = match self.target(p.engine.as_deref()) {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        // A tag of our own: cancelling this run (below) never stops another one started since.
        let tag = format!("mcp-{}-{}", std::process::id(), RUN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let mut params = json!({"code": p.code, "timeout_s": limit, "hash": p.hash, "tag": tag});
        if let Some(b) = p.budget {
            params["budget"] = json!(b);
        }
        let wait = Duration::from_secs_f64(limit) + RUN_MARGIN;
        let r = tokio::select! {
            r = self.bridge.call(Some(&id), "agent.run", params, wait) => r,
            // The client gave up (MCP cancellation): stop the program too, or it would hold the
            // simulation until its timeout.
            _ = ctx.ct.cancelled() => {
                let _ = self.bridge.call(Some(&id), "agent.cancel", json!({"tag": tag}), Duration::from_secs(5)).await;
                return fail(err(codes::BAD_ARGS, "the run was cancelled by the client; the program was stopped", "run it again"));
            }
        };
        let (mut v, is_error) = match r {
            Ok((_, v)) => (v, false),
            Err(e) if e["code"] == codes::TIMEOUT => {
                // The engine did not answer in time (it stops programs at timeout_s itself, so it
                // is stuck or very slow): stop the program so the simulation is free again.
                let c = self.bridge.call(Some(&id), "agent.cancel", json!({"tag": tag}), Duration::from_secs(5)).await;
                let cancelled = match c {
                    Ok((_, c)) => c,
                    Err(e) => json!({"error": e}),
                };
                return noted(fail(with(e, "agent_cancel", cancelled)), note);
            }
            Err(e) if e["code"] == codes::METHOD_NOT_FOUND => return noted(fail(with(e, "tool_hint", json!(OLD_ENGINE))), note),
            Err(e) => (e, true),
        };
        // Screenshots: the reply's `screenshots`, or for an error `data.screenshots`.
        let slot = if is_error { v.get_mut("data").and_then(|d| d.get_mut("screenshots")) } else { v.get_mut("screenshots") };
        let Some(list) = slot.map(Value::take).filter(|l| l.as_array().is_some_and(|a| !a.is_empty())) else {
            return program_result(v, is_error, Vec::new(), note);
        };
        let (state, root, engine) = (self.bridge.state.clone(), self.bridge.root.clone(), id.clone());
        let done = tokio::task::spawn_blocking(move || shots::program_shots(list, &state, &root, &engine)).await;
        let (captions, images) = match done {
            Ok(r) => r,
            Err(e) => (json!([{"error": format!("processing the screenshots failed: {e}")}]), Vec::new()),
        };
        let slot = if is_error { &mut v["data"]["screenshots"] } else { &mut v["screenshots"] };
        *slot = captions;
        program_result(v, is_error, images, note)
    }

    #[tool(
        description = "Run several engine methods in order in ONE round trip at one frame boundary. atomic:true restores the previous state if any call fails. Returns {tick, failed, rolled_back, results:[{i, method, ok, result|error}]}; any failure makes the tool result an error.",
        annotations(read_only_hint = false, destructive_hint = false, open_world_hint = false)
    )]
    async fn batch(&self, Parameters(p): Parameters<BatchParams>) -> Result<CallToolResult, McpError> {
        let timeout = match secs(p.timeout_s, 60.0) {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        if p.calls.is_empty() {
            return fail(err(codes::BAD_ARGS, "calls is empty", "pass calls:[{method, params}, ...]"));
        }
        let mut calls = Vec::with_capacity(p.calls.len());
        for (i, c) in p.calls.into_iter().enumerate() {
            match obj_params(c.params) {
                Ok(params) => calls.push(json!({"method": c.method, "params": params})),
                Err(e) => return fail(with(e, "call_index", json!(i))),
            }
        }
        let params = json!({"calls": calls, "atomic": p.atomic, "stop_on_error": p.stop_on_error.unwrap_or(true)});
        let (id, note) = match self.target(p.engine.as_deref()) {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        let r = match self.bridge.call(Some(&id), "rpc.batch", params, timeout).await {
            Ok((_, v)) if v["failed"].as_u64().unwrap_or(0) > 0 => Ok(CallToolResult::error(vec![ContentBlock::text(util::pretty(&v))])),
            Ok((_, v)) => ok(v),
            Err(e) => fail(e),
        };
        noted(r, note)
    }

    #[tool(
        description = "Advance the simulation by N fixed ticks right now (works while paused; deterministic). When a tick starts loading content, waits for it (engine.wait_ready) and runs the remaining ticks; the reply lists those waits in waited_for_loading. hash:true returns the state hash for determinism checks. Returns sim.status after the step.",
        annotations(read_only_hint = false, destructive_hint = false, open_world_hint = false)
    )]
    async fn step(&self, Parameters(p): Parameters<StepParams>) -> Result<CallToolResult, McpError> {
        let timeout = match secs(p.timeout_s, 120.0) {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        let ticks = p.ticks.unwrap_or(1);
        if ticks == 0 || ticks > 100_000 {
            return fail(err(
                codes::BAD_ARGS,
                format!("ticks must be in 1..=100000, got {ticks}"),
                "split long runs into several step calls",
            ));
        }
        let (id, note) = match self.target(p.engine.as_deref()) {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        noted(reply(step_through_loading(&self.bridge, &id, ticks, p.hash, timeout).await), note)
    }

    #[tool(
        description = "Capture the engine's current frame as a PNG (image content plus a JSON caption with tick and the saved file path under .gravivarg/shots/). Keep it small (default 320x180). Big shots (PNG over the engine's 8 MiB inline limit) travel through that file on native engines; the image shown is downscaled to 1024 a side.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn screenshot(&self, Parameters(p): Parameters<ScreenshotParams>) -> Result<CallToolResult, McpError> {
        let timeout = match secs(p.timeout_s, 30.0) {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        let (w, h) = match shot_size(p.width, p.height) {
            Ok(s) => s,
            Err(e) => return fail(e),
        };
        let (id, note) = match self.target(p.engine.as_deref()) {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        // The engine inlines at most 8 MiB of PNG. A native engine writes a bigger one to a
        // file gv-mcp names (asked up front when the size can be over, or after a refusal).
        let native = self.bridge.engine_target(&id).as_deref() == Some("native");
        let deadline = tokio::time::Instant::now() + timeout;
        let shot_params = |file: &Option<std::path::PathBuf>| match file {
            Some(f) => json!({"width": w, "height": h, "path": f.display().to_string(), "include_data": false}),
            None => json!({"width": w, "height": h}),
        };
        let mut file = None;
        if native && shots::may_exceed_inline(w, h) {
            file = match shots::incoming_path(&self.bridge.state, &id) {
                Ok(f) => Some(f),
                Err(e) => return noted(fail(e), note),
            };
        }
        let mut r = self.bridge.call(Some(&id), "render.screenshot", shot_params(&file), timeout).await;
        if let Err(e) = &r
            && file.is_none()
            && native
            && e["code"] == codes::BAD_STATE
            && e["data"]["bytes"].is_u64()
        {
            file = match shots::incoming_path(&self.bridge.state, &id) {
                Ok(f) => Some(f),
                Err(e) => return noted(fail(e), note),
            };
            let left = deadline.saturating_duration_since(tokio::time::Instant::now()).max(Duration::from_secs(1));
            r = self.bridge.call(Some(&id), "render.screenshot", shot_params(&file), left).await;
        }
        if let (Err(_), Some(f)) = (&r, &file) {
            let _ = std::fs::remove_file(f);
        }
        let v = match r {
            Ok((_, v)) => v,
            Err(e) if e["code"] == codes::BAD_STATE && e["data"]["bytes"].is_u64() => {
                let hint =
                    "a browser engine cannot write files, and this PNG is over the 8 MiB it returns inline: request a smaller width/height";
                return noted(fail(with(e, "tool_hint", json!(hint))), note);
            }
            // The engine's hint speaks of run modes; say how to get a rendering engine from here.
            Err(e) if e["code"] == codes::UNSUPPORTED || e["code"] == codes::METHOD_NOT_FOUND => {
                return noted(
                    fail(with(
                        e,
                        "tool_hint",
                        json!(
                            "this engine cannot render (nogpu/node); engine_launch {\"mode\":\"headless\"} starts one that can (offscreen, paused)"
                        ),
                    )),
                    note,
                );
            }
            Err(e) => return noted(fail(e), note),
        };
        // Decoding, saving and downscaling a big PNG takes a while: keep it off the runtime
        // thread that also serves the engines' WebSockets.
        let (state, root, engine) = (self.bridge.state.clone(), self.bridge.root.clone(), id.clone());
        let done = tokio::task::spawn_blocking(move || -> Result<(Value, String), Value> {
            let shot = match &file {
                Some(f) => shots::from_file(f, v, (w, h))?,
                None => shots::from_reply(v, (w, h))?,
            };
            let saved = shots::save(&shot, &state, &engine)?;
            let (png, iw, ih) = shots::inline(&shot, shots::MAX_INLINE);
            let caption = shots::caption(&shot, &saved, &root, (iw, ih), &engine);
            Ok((caption, base64::engine::general_purpose::STANDARD.encode(&png)))
        })
        .await;
        let r = match done {
            Ok(Ok((caption, b64))) => {
                Ok(CallToolResult::success(vec![ContentBlock::image(b64, "image/png"), ContentBlock::text(util::pretty(&caption))]))
            }
            Ok(Err(e)) => fail(e),
            Err(e) => fail(err(codes::BAD_REPLY, format!("processing the screenshot failed: {e}"), "try a smaller width/height")),
        };
        noted(r, note)
    }

    #[tool(
        description = "Engine log records as compact lines ('#seq tTick LEVEL target: msg'). Filter by level (min), target prefix, after (cursor from the previous call). After a crash or build failure, source:auto falls back to the bridge buffer and the process stderr.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn logs(&self, Parameters(p): Parameters<LogsParams>) -> Result<CallToolResult, McpError> {
        let limit = p.limit.unwrap_or(100).clamp(1, 1000);
        let level = p.level.clone().unwrap_or_else(|| "info".into());
        if !matches!(level.to_ascii_lowercase().as_str(), "error" | "warn" | "warning" | "info" | "debug" | "trace") {
            return fail(err(codes::BAD_ARGS, format!("unknown level '{level}'"), "use error | warn | info | debug | trace"));
        }
        let source = p.source.unwrap_or_default();
        let Some(id) = self.bridge.any_engine(p.engine.as_deref()) else {
            return fail(err(
                if p.engine.is_some() { codes::UNKNOWN_ENGINE } else { codes::NO_ENGINE },
                "no such engine",
                "engine_list shows engine ids; engine_launch starts one",
            ));
        };
        let connected = self.bridge.is_connected(&id);
        let engine_tail = || async {
            let mut params = json!({"limit": limit, "level": level});
            if let Some(a) = p.after {
                params["after"] = json!(a);
            }
            if let Some(t) = &p.target {
                params["target"] = json!(t);
            }
            self.bridge.call(Some(&id), "log.tail", params, Duration::from_secs(10)).await.map(|(_, v)| v)
        };
        let stderr = |n: usize| -> Value {
            let files = self.bridge.log_files(&id);
            json!(files
                .iter()
                .map(|f| json!({"file": f.strip_prefix(&self.bridge.root).unwrap_or(f).display().to_string(), "tail": util::tail_lines(f, n)}))
                .collect::<Vec<_>>())
        };
        let mut out = match source {
            LogSource::Engine => match engine_tail().await {
                Ok(v) => shape_logs(v, p.json),
                Err(e) => return fail(e),
            },
            LogSource::Bridge => shape_logs(self.bridge.buffered_logs(&id, p.after, &level, p.target.as_deref(), limit), p.json),
            LogSource::Stderr => json!({"stderr": stderr(limit)}),
            LogSource::Auto => {
                let from_engine = if connected { engine_tail().await.ok() } else { None };
                match from_engine {
                    Some(v) => shape_logs(v, p.json),
                    None => {
                        let mut v = shape_logs(self.bridge.buffered_logs(&id, p.after, &level, p.target.as_deref(), limit), p.json);
                        v["source"] = json!("bridge");
                        if self.bridge.launched(&id) {
                            v["stderr"] = stderr(limit.min(40));
                        }
                        v
                    }
                }
            }
        };
        out["engine"] = json!(id);
        ok(out)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for GvMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("gv-mcp", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_lines_are_compact() {
        let v = json!({"records": [{"seq": 3, "tick": 9, "level": "warn", "target": "phys", "msg": "slow"}], "cursor": 3});
        let s = shape_logs(v.clone(), false);
        assert_eq!(s["lines"][0], "#3 t9 WARN phys: slow");
        assert_eq!(s["cursor"], 3);
        assert_eq!(shape_logs(v, true)["records"][0]["seq"], 3);
    }

    #[test]
    fn params_validation() {
        assert!(secs(Some(0.0), 1.0).is_err() && secs(Some(f64::NAN), 1.0).is_err() && secs(None, 2.0).is_ok());
        assert_eq!(obj_params(None).unwrap(), json!({}));
        assert_eq!(obj_params(Some(json!([1]))).unwrap_err()["code"], codes::BAD_ARGS);
        let e: Result<CallParams, _> = serde_json::from_value(json!({"method": "x", "bogus": 1}));
        assert!(e.is_err(), "unknown fields are rejected");
    }

    #[test]
    fn screenshot_sizes_match_the_engine_minimum() {
        // agent_ux-15: the engine renders 16..=8192; the tool must not accept what it refuses.
        let e = shot_size(Some(15), Some(100)).unwrap_err();
        assert_eq!(e["code"], codes::BAD_ARGS);
        assert!(e["message"].as_str().unwrap().contains("16..=4096"), "{e}");
        assert!(e["data"]["hint"].as_str().unwrap().contains("render.screenshot"), "{e}");
        assert_eq!(shot_size(Some(16), Some(16)).unwrap(), (16, 16));
        assert_eq!(shot_size(None, None).unwrap(), (320, 180));
        assert_eq!(shot_size(Some(4096), Some(4096)).unwrap(), (4096, 4096));
        assert!(shot_size(Some(4097), Some(16)).is_err() && shot_size(Some(10), Some(10)).is_err());
    }

    #[test]
    fn instructions_stay_short() {
        let lines = INSTRUCTIONS.lines().count();
        assert!((8..=20).contains(&lines), "{lines} lines");
    }
}
