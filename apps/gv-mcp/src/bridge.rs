//! The bridge: a WebSocket listener that engines DIAL INTO (native, headless and browser
//! builds all use the same direction because a browser page cannot listen). It authenticates
//! engines (token + Origin + path), tracks them by id, forwards JSON-RPC calls, keeps pushed
//! log records and lifecycle events (they survive engine crashes) and writes
//! `.gravivarg/bridge.json` so engines started with `--control=auto` can find it.
//!
//! Wire: one JSON-RPC 2.0 message per text frame (see gv_control::protocol).
use crate::util::{self, codes, err, with};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Notify, mpsc, oneshot},
};
use tokio_tungstenite::tungstenite::{
    Message,
    error::CapacityError,
    handshake::server::{ErrorResponse, Request, Response},
    http,
    protocol::WebSocketConfig,
};

/// Pushed log records kept per engine.
pub const LOG_CAP: usize = 5000;
/// Lifecycle events kept (connects, disconnects, exits, rejections).
pub const EVENT_CAP: usize = 300;
/// Largest WebSocket message either side accepts (the engine's `gv_control::protocol::
/// MAX_MESSAGE_BYTES`; the e2e test checks they agree). tungstenite's default (16 MiB frames)
/// would drop the link on a 4096² screenshot or one big log line.
pub const MAX_MESSAGE_BYTES: usize = 256 << 20;
/// Timed-out requests whose late replies are still recognised (per connection).
const LATE_CAP: usize = 64;

/// WebSocket limits of the bridge end (one message may be one frame of up to the full size).
fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE_BYTES)).max_frame_size(Some(MAX_MESSAGE_BYTES))
}

/// Why a connection's read loop ended, in words for the calls it fails.
fn read_end_reason(e: &tokio_tungstenite::tungstenite::Error) -> String {
    use tokio_tungstenite::tungstenite::Error as E;
    match e {
        E::Capacity(CapacityError::MessageTooLong { size, max_size }) => format!(
            "the engine sent a {:.1} MiB message, over the {:.0} MiB link limit; the connection was reset (the engine reconnects)",
            *size as f64 / 1048576.0,
            *max_size as f64 / 1048576.0
        ),
        E::Capacity(c) => format!("engine message rejected ({c}); the connection was reset"),
        E::ConnectionClosed | E::AlreadyClosed => "engine disconnected".into(),
        other => format!("engine connection failed: {other}"),
    }
}

/// Request content made safe for events and tool output: at most 64 chars of `[A-Za-z0-9/_.-]`
/// (others become `_`), `…` when cut. Rejected connections come from anywhere (any web page can
/// open a WebSocket to 127.0.0.1), so their text must never reach the agent verbatim.
pub fn sanitize(s: &str) -> String {
    let mut out: String =
        s.chars().take(64).map(|c| if c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '.' | '-') { c } else { '_' }).collect();
    if s.chars().nth(64).is_some() {
        out.push('…');
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineState {
    /// Launched by us, not connected yet (building / starting).
    Launching,
    Connected,
    /// Was connected; the process may still be alive (attached engines reconnect on their own).
    Disconnected,
    /// The launched process exited.
    Exited,
    /// Launch failed (build error, timeout).
    Failed,
    /// Stopped by engine_stop.
    Stopped,
    /// The engine aborted: its page closed the link with [`CLOSE_ABORTED`] (a wasm abort or
    /// trap). It will not answer again; its process (Chrome) may still run until engine_stop.
    Crashed,
}

/// WebSocket close code the web shell (web/index.html) sends on every socket of a page whose
/// wasm aborted or trapped, with the abort message as the reason.
pub const CLOSE_ABORTED: u16 = 4011;

impl EngineState {
    pub fn name(self) -> &'static str {
        match self {
            EngineState::Launching => "launching",
            EngineState::Connected => "connected",
            EngineState::Disconnected => "disconnected",
            EngineState::Exited => "exited",
            EngineState::Failed => "failed",
            EngineState::Stopped => "stopped",
            EngineState::Crashed => "crashed",
        }
    }
}

type ReplyTx = oneshot::Sender<Result<Value, Value>>;

struct Conn {
    seq: u64,
    tx: mpsc::UnboundedSender<String>,
    pending: HashMap<u64, ReplyTx>,
    /// Requests the caller stopped waiting for (TIMEOUT): (request id, method). Their replies
    /// still arrive; they are recorded as `late_reply` events instead of being dropped.
    late: VecDeque<(u64, String)>,
}

/// A process we started for an engine (the engine itself, or web server + browser).
pub struct Launch {
    pub mode: String,
    pub command: String,
    pub log: PathBuf,
    pub extra_logs: Vec<PathBuf>,
    pub pid: Option<u32>,
    pub page_url: Option<String>,
    pub paused: bool,
    /// Dropping a sender kills its child.
    kills: Vec<oneshot::Sender<()>>,
    pub alive: usize,
    /// Web: the dev server's stdin, held open while the launch exists (its EOF tells the server
    /// that gv-mcp is gone: it then kills the browser's process group and exits).
    pub server_stdin: Option<tokio::process::ChildStdin>,
}

impl Launch {
    pub fn new(mode: &str, command: String, log: PathBuf, paused: bool) -> Launch {
        Launch {
            mode: mode.into(),
            command,
            log,
            extra_logs: Vec::new(),
            pid: None,
            page_url: None,
            paused,
            kills: Vec::new(),
            alive: 0,
            server_stdin: None,
        }
    }
}

pub struct Engine {
    pub id: String,
    pub instance: Option<String>,
    pub hello: Value,
    pub state: EngineState,
    conn: Option<Conn>,
    pub launch: Option<Launch>,
    logs: VecDeque<Value>,
    logs_dropped: u64,
    pub connected_unix: Option<u64>,
    pub exit: Option<String>,
    /// Bumped on every state change (waiters compare).
    pub version: u64,
}

#[derive(Default)]
struct State {
    engines: Vec<Engine>,
    next_engine: u32,
    events: VecDeque<Value>,
    /// Target of calls without `engine`: set by engine_launch and engine_attach, and by a
    /// connection only when there is no live default (a reconnect or an engine started
    /// elsewhere never takes it over).
    default: Option<String>,
    /// The engine the last call without `engine` went to (tools add a note when it changes).
    last_untargeted: Option<String>,
}

pub struct Bridge {
    pub root: PathBuf,
    /// Bridge state: bridge.json, logs/, shots/, chrome/, web/ (default `<root>/.gravivarg`).
    pub state: PathBuf,
    pub port: u16,
    pub token: String,
    pub bridge_file: PathBuf,
    inner: Mutex<State>,
    changed: Notify,
    next_req: AtomicU64,
    next_conn: AtomicU64,
}

impl Bridge {
    /// Bind 127.0.0.1:`port` (0 = ephemeral; falls back to ephemeral when taken), write the
    /// discovery file and start accepting engines.
    pub async fn start(root: PathBuf, state: PathBuf, port: u16) -> std::io::Result<Arc<Bridge>> {
        let listener = match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(l) => l,
            Err(e) if port != 0 => {
                eprintln!("gv-mcp: port {port} unavailable ({e}); using an ephemeral port (see .gravivarg/bridge.json)");
                TcpListener::bind(("127.0.0.1", 0)).await?
            }
            Err(e) => return Err(e),
        };
        let port = listener.local_addr()?.port();
        let token = util::random_token();
        util::set_secret(&token);
        let bridge = Arc::new(Bridge {
            bridge_file: state.join("bridge.json"),
            root,
            state,
            port,
            token,
            inner: Mutex::new(State::default()),
            changed: Notify::new(),
            next_req: AtomicU64::new(1),
            next_conn: AtomicU64::new(1),
        });
        bridge.write_bridge_file()?;
        let b = bridge.clone();
        tokio::spawn(async move { b.accept_loop(listener).await });
        Ok(bridge)
    }

    /// A path for tool output: relative to the project root when inside it.
    pub fn show(&self, p: &Path) -> String {
        p.strip_prefix(&self.root).unwrap_or(p).display().to_string()
    }

    pub fn engine_url(&self) -> String {
        format!("ws://127.0.0.1:{}/engine", self.port)
    }

    fn write_bridge_file(&self) -> std::io::Result<()> {
        if let Some(dir) = self.bridge_file.parent() {
            util::private_dir(dir)?;
        }
        let body = json!({
            "port": self.port,
            "token": self.token,
            "pid": std::process::id(),
            "url": self.engine_url(),
            "root": self.root.display().to_string(),
            "version": env!("CARGO_PKG_VERSION"),
            "started_unix": util::unix_now(),
        });
        let tmp = self.bridge_file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&body).unwrap_or_default())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &self.bridge_file)
    }

    /// Remove the discovery file if it is still ours (another gv-mcp may have replaced it).
    pub fn remove_bridge_file(&self) {
        let ours = std::fs::read_to_string(&self.bridge_file)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .is_some_and(|v| v["pid"].as_u64() == Some(std::process::id() as u64) && v["token"] == self.token.as_str());
        if ours {
            let _ = std::fs::remove_file(&self.bridge_file);
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn touch(&self) {
        self.changed.notify_waiters();
    }

    pub fn event(&self, engine: Option<&str>, kind: &str, detail: Value) {
        let mut s = self.lock();
        push_event(&mut s, engine, kind, detail);
    }

    // -------------------------------------------------------------------------------- accept

    async fn accept_loop(self: Arc<Self>, l: TcpListener) {
        loop {
            match l.accept().await {
                Ok((stream, _)) => {
                    let b = self.clone();
                    tokio::spawn(async move { b.handle_conn(stream).await });
                }
                Err(e) => {
                    eprintln!("gv-mcp: accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }

    async fn handle_conn(self: Arc<Self>, stream: TcpStream) {
        let _ = stream.set_nodelay(true);
        // (path, rejection) seen by the handshake callback.
        type Seen = (String, Option<(u16, String)>);
        let seen: Arc<Mutex<Seen>> = Arc::new(Mutex::new((String::new(), None)));
        let token = self.token.clone();
        let seen_cb = seen.clone();
        let check = move |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
            let path = req.uri().path().to_string();
            let query = req.uri().query().unwrap_or("").to_string();
            let origin = req.headers().get("origin").and_then(|o| o.to_str().ok()).map(str::to_string);
            let verdict = authorize(&path, &query, origin.as_deref(), &token);
            *seen_cb.lock().unwrap_or_else(|p| p.into_inner()) = (path, verdict.as_ref().err().cloned());
            match verdict {
                Ok(()) => Ok(resp),
                Err((status, msg)) => Err(http::Response::builder().status(status).body(Some(msg)).unwrap_or_default()),
            }
        };
        let ws = match tokio_tungstenite::accept_hdr_async_with_config(stream, check, Some(ws_config())).await {
            Ok(ws) => ws,
            Err(e) => {
                let (path, why) = seen.lock().unwrap_or_else(|p| p.into_inner()).clone();
                if let Some((status, reason)) = why {
                    self.rejected(status, &reason, &path);
                } else if !path.is_empty() {
                    // Only authorized requests get here (the callback accepted them).
                    self.event(None, "handshake_failed", json!({"path": sanitize(&path), "error": sanitize(&e.to_string())}));
                }
                return;
            }
        };
        let path = seen.lock().unwrap_or_else(|p| p.into_inner()).0.clone();
        let launch_id = launch_id_from_path(&path);
        let (mut sink, mut source) = ws.split();

        // The first frame must be engine.hello.
        let hello = match tokio::time::timeout(Duration::from_secs(10), source.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => serde_json::from_str::<Value>(t.as_str()).ok(),
            _ => None,
        };
        let Some(hello) = hello.filter(|h| h["method"] == "engine.hello") else {
            self.event(None, "rejected", json!({"path": sanitize(&path), "reason": "first frame was not engine.hello"}));
            let _ = sink.close().await;
            return;
        };
        let params = hello["params"].clone();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let seq = self.next_conn.fetch_add(1, Ordering::Relaxed);
        let id = self.attach(
            launch_id.or_else(|| params["launch"].as_str().map(str::to_string)),
            params,
            Conn { seq, tx, pending: HashMap::new(), late: VecDeque::new() },
        );

        let writer = tokio::spawn(async move {
            while let Some(s) = rx.recv().await {
                if sink.send(Message::text(s)).await.is_err() {
                    break;
                }
            }
            let _ = sink.close().await;
        });
        let mut reason = String::from("engine disconnected");
        let mut crash = None;
        while let Some(msg) = source.next().await {
            match msg {
                Ok(Message::Text(t)) => self.on_message(&id, seq, t.as_str()),
                Ok(Message::Close(frame)) => {
                    if let Some(f) = frame.filter(|f| u16::from(f.code) == CLOSE_ABORTED) {
                        crash = Some(clip(f.reason.as_str(), 200));
                    }
                    break;
                }
                Err(e) => {
                    reason = read_end_reason(&e);
                    break;
                }
                Ok(_) => {}
            }
        }
        writer.abort();
        match crash {
            Some(why) => self.crashed(&id, seq, &why),
            None => self.detach(&id, seq, &reason),
        }
    }

    /// Record a refused handshake without its content: any web page can open a WebSocket to
    /// 127.0.0.1, so the path is not shown (only the launch id when it names one of our engines)
    /// and the reason is one of authorize's fixed texts. A repeat is counted on the earlier
    /// event wherever it is in the ring, so attempts cannot flood it.
    fn rejected(&self, status: u16, reason: &str, path: &str) {
        let mut s = self.lock();
        let mut detail = json!({"status": status, "reason": reason});
        if let Some(l) = launch_id_from_path(path).filter(|l| s.engines.iter().any(|e| &e.id == l)) {
            detail["launch"] = json!(l);
        }
        push_event_counted(&mut s, "rejected", detail);
    }

    /// Register a connection: a launched engine (by launch id), a reconnect (same instance),
    /// or a new attached engine.
    fn attach(&self, launch_id: Option<String>, hello: Value, conn: Conn) -> String {
        let mut s = self.lock();
        let instance = hello["instance"].as_str().map(str::to_string);
        let idx = launch_id
            .as_deref()
            .and_then(|l| s.engines.iter().position(|e| e.id == l && e.launch.is_some()))
            .or_else(|| instance.as_deref().and_then(|i| s.engines.iter().position(|e| e.instance.as_deref() == Some(i))));
        let idx = match idx {
            Some(i) => i,
            None => {
                let id = next_id(&mut s);
                s.engines.push(Engine::new(id, None));
                s.engines.len() - 1
            }
        };
        let e = &mut s.engines[idx];
        if let Some(old) = e.conn.replace(conn) {
            fail_pending(old, "engine reconnected; the previous connection was replaced");
        }
        e.instance = instance;
        e.hello = hello;
        e.state = EngineState::Connected;
        e.connected_unix = Some(util::unix_now());
        e.version += 1;
        let id = e.id.clone();
        let detail = json!({"client_name": e.hello["client_name"], "pid": e.hello["pid"], "target": e.hello["target"]});
        // A reconnect or an engine started elsewhere never takes over a live default (the
        // agent's untargeted calls would silently go somewhere else); engine_attach picks one.
        if !default_live(&s) {
            s.default = Some(id.clone());
        }
        push_event(&mut s, Some(&id), "connected", detail);
        drop(s);
        self.touch();
        id
    }

    /// A connection ended; `reason` fails its pending calls.
    fn detach(&self, id: &str, seq: u64, reason: &str) {
        let mut s = self.lock();
        let Some(e) = s.engines.iter_mut().find(|e| e.id == id) else { return };
        if e.conn.as_ref().is_none_or(|c| c.seq != seq) {
            return; // already replaced by a newer connection
        }
        if let Some(c) = e.conn.take() {
            fail_pending(c, reason);
        }
        if e.state == EngineState::Connected {
            e.state = EngineState::Disconnected;
        }
        e.version += 1;
        let detail = if reason == "engine disconnected" { Value::Null } else { json!({"reason": reason}) };
        push_event(&mut s, Some(id), "disconnected", detail);
        drop(s);
        self.touch();
    }

    /// The engine's page aborted ([`CLOSE_ABORTED`]): unlike a disconnect it is not coming back.
    /// Its pending calls fail with the abort message, `engine_list` shows `crashed` and `exit`,
    /// and a `crashed` event `{code, reason}` is recorded.
    fn crashed(&self, id: &str, seq: u64, why: &str) {
        let mut s = self.lock();
        let Some(e) = s.engines.iter_mut().find(|e| e.id == id) else { return };
        if e.conn.as_ref().is_none_or(|c| c.seq != seq) {
            return; // already replaced by a newer connection
        }
        if let Some(c) = e.conn.take() {
            fail_pending(c, &format!("engine {id} crashed: {why}"));
        }
        e.state = EngineState::Crashed;
        e.exit = Some(format!("aborted (wasm abort or trap): {why}"));
        e.version += 1;
        push_event(&mut s, Some(id), "crashed", json!({"code": CLOSE_ABORTED, "reason": why}));
        drop(s);
        self.touch();
    }

    fn on_message(&self, id: &str, seq: u64, text: &str) {
        let Ok(v) = serde_json::from_str::<Value>(text) else { return };
        let mut s = self.lock();
        let Some(e) = s.engines.iter_mut().find(|e| e.id == id) else { return };
        if let Some(rid) = v.get("id").and_then(Value::as_u64) {
            let Some(c) = e.conn.as_mut().filter(|c| c.seq == seq) else { return };
            if let Some(tx) = c.pending.remove(&rid) {
                let r = match v.get("error") {
                    Some(err) => Err(err.clone()),
                    None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = tx.send(r);
            } else if let Some(i) = c.late.iter().position(|(r, _)| *r == rid) {
                // The caller timed out, but the engine ran the request: record what it did.
                let method = c.late.remove(i).map(|(_, m)| m).unwrap_or_default();
                let detail = late_reply_detail(rid, &method, &v);
                push_event(&mut s, Some(id), "late_reply", detail);
            }
            return;
        }
        match v["method"].as_str() {
            Some("log") => {
                let p = &v["params"];
                e.logs_dropped += p["dropped"].as_u64().unwrap_or(0);
                for r in p["records"].as_array().into_iter().flatten() {
                    if e.logs.len() == LOG_CAP {
                        e.logs.pop_front();
                        e.logs_dropped += 1;
                    }
                    e.logs.push_back(r.clone());
                }
            }
            Some("engine.hello") => {
                e.hello = v["params"].clone();
            }
            Some(other) => {
                let (other, params) = (other.to_string(), v["params"].clone());
                push_event(&mut s, Some(id), &other, params);
            }
            None => {}
        }
    }

    // -------------------------------------------------------------------------------- calls

    /// Resolve an engine id for a call: explicit id (must be connected) or the default
    /// (most recently connected/launched engine that is connected).
    pub fn resolve(&self, engine: Option<&str>) -> Result<String, Value> {
        let s = self.lock();
        if let Some(id) = engine {
            return match s.engines.iter().find(|e| e.id == id) {
                Some(e) if e.conn.is_some() => Ok(e.id.clone()),
                Some(e) if e.state == EngineState::Crashed => Err(crashed_error(e)),
                Some(e) => Err(with(
                    err(
                        codes::DISCONNECTED,
                        format!("engine {id} is {}", e.state.name()),
                        "engine_list shows engine states; logs {engine} shows why it stopped; engine_launch starts a new one",
                    ),
                    "exit",
                    json!(e.exit),
                )),
                None => Err(with(
                    err(codes::UNKNOWN_ENGINE, format!("no engine '{id}'"), "engine ids look like \"e1\"; engine_list shows them"),
                    "engines",
                    json!(s.engines.iter().map(|e| json!({"id": e.id, "state": e.state.name()})).collect::<Vec<_>>()),
                )),
            };
        }
        if let Some(d) = s.default.as_deref()
            && let Some(e) = s.engines.iter().find(|e| e.id == d)
        {
            if e.conn.is_some() {
                return Ok(d.to_string());
            }
            // The agent's own engine is starting or reconnecting (launched engines retry): wait
            // for it rather than silently sending the call (maybe a mutation) to another engine.
            let others: Vec<&str> = s.engines.iter().filter(|e| e.conn.is_some()).map(|e| e.id.as_str()).collect();
            if e.launch.is_some() && matches!(e.state, EngineState::Launching | EngineState::Disconnected) && !others.is_empty() {
                let what = if e.state == EngineState::Launching { "still launching" } else { "disconnected (reconnecting?)" };
                return Err(with(
                    err(
                        codes::NO_ENGINE,
                        format!("the default engine {d} is {what}; calls without engine are not sent to another one"),
                        format!(
                            "engine_attach {{\"new\": true}} waits until {d} is back; or pass engine:\"{}\" to use a connected engine (engine_list shows them)",
                            others[0]
                        ),
                    ),
                    "connected",
                    json!(others),
                ));
            }
        }
        if let Some(e) = s.engines.iter().filter(|e| e.conn.is_some()).max_by_key(|e| e.connected_unix) {
            return Ok(e.id.clone());
        }
        // The agent's engine crashed and nothing else is connected: say so (not "no engine").
        if let Some(e) = s.default.as_deref().and_then(|d| s.engines.iter().find(|e| e.id == d)).filter(|e| e.state == EngineState::Crashed)
        {
            return Err(crashed_error(e));
        }
        let last = s.engines.last().map(|e| json!({"id": e.id, "state": e.state.name(), "exit": e.exit}));
        if let Some(e) = s.engines.iter().rev().find(|e| e.state == EngineState::Launching) {
            return Err(with(
                err(
                    codes::NO_ENGINE,
                    format!("engine {} is still launching (building or starting)", e.id),
                    format!(
                        "engine_attach {{\"timeout_s\": 300}} waits for it; logs {{\"engine\": \"{}\", \"source\": \"stderr\"}} shows build output",
                        e.id
                    ),
                ),
                "last_engine",
                json!(last),
            ));
        }
        Err(with(
            err(
                codes::NO_ENGINE,
                "no engine is connected",
                "call engine_launch {mode:\"nogpu\"} (or headless/windowed/web), or engine_attach after starting `cargo run -p gravivarg -- --control=auto`",
            ),
            "last_engine",
            json!(last),
        ))
    }

    /// Send one JSON-RPC request; returns (engine id, result) or a structured error.
    pub async fn call(&self, engine: Option<&str>, method: &str, params: Value, timeout: Duration) -> Result<(String, Value), Value> {
        let id = self.resolve(engine)?;
        let rid = self.next_req.fetch_add(1, Ordering::Relaxed);
        let (otx, orx) = oneshot::channel();
        {
            let mut s = self.lock();
            let Some(c) = s.engines.iter_mut().find(|e| e.id == id).and_then(|e| e.conn.as_mut()) else {
                return Err(err(codes::DISCONNECTED, format!("engine {id} disconnected"), "engine_list shows engine states"));
            };
            let msg = json!({"jsonrpc": "2.0", "id": rid, "method": method, "params": params}).to_string();
            if c.tx.send(msg).is_err() {
                return Err(err(codes::DISCONNECTED, format!("engine {id} disconnected"), "engine_list shows engine states"));
            }
            c.pending.insert(rid, otx);
        }
        match tokio::time::timeout(timeout, orx).await {
            Ok(Ok(Ok(v))) => Ok((id, v)),
            Ok(Ok(Err(e))) => Err(e),
            Ok(Err(_)) => {
                Err(err(codes::DISCONNECTED, format!("engine {id} disconnected during '{method}'"), "logs {engine} shows the last records"))
            }
            Err(_) => {
                // Nothing cancels the request: the engine still runs it. Remember it so the late
                // reply becomes a `late_reply` event instead of vanishing.
                if let Some(c) = self.lock().engines.iter_mut().find(|e| e.id == id).and_then(|e| e.conn.as_mut())
                    && c.pending.remove(&rid).is_some()
                {
                    c.late.push_back((rid, method.to_string()));
                    if c.late.len() > LATE_CAP {
                        c.late.pop_front();
                    }
                }
                Err(timeout_error(&id, method, rid, timeout))
            }
        }
    }

    /// Make `id` the target of calls without `engine` (engine_attach).
    pub fn set_default(&self, id: &str) {
        self.lock().default = Some(id.to_string());
    }

    /// Record the engine a call without `engine` went to; when it differs from the previous such
    /// call, a note for the tool result (the agent may be talking to a different engine now).
    /// An engine that has stopped for good is named as such (it is not another session's).
    pub fn note_target(&self, id: &str) -> Option<String> {
        let mut s = self.lock();
        let prev = s.last_untargeted.replace(id.to_string())?;
        if prev == id {
            return None;
        }
        let gone = s
            .engines
            .iter()
            .find(|e| e.id == prev)
            .is_none_or(|e| matches!(e.state, EngineState::Exited | EngineState::Failed | EngineState::Stopped | EngineState::Crashed));
        Some(if gone {
            format!("calls without engine now go to {id}; {prev}, where they went before, is no longer running")
        } else {
            format!("calls without engine now go to {id} (before: {prev}); pass engine:\"{prev}\" to keep using it; engine_list shows both")
        })
    }

    // -------------------------------------------------------------------------------- engines

    /// Reserve an engine id for a launch.
    pub fn new_launch(&self, launch: Launch) -> String {
        let mut s = self.lock();
        let id = next_id(&mut s);
        let mut e = Engine::new(id.clone(), Some(launch));
        e.state = EngineState::Launching;
        s.engines.push(e);
        s.default = Some(id.clone());
        let mode = s.engines.last().and_then(|e| e.launch.as_ref()).map(|l| l.mode.clone());
        push_event(&mut s, Some(&id), "launching", json!({"mode": mode}));
        id
    }

    pub fn with_launch<R>(&self, id: &str, f: impl FnOnce(&mut Launch) -> R) -> Option<R> {
        let mut s = self.lock();
        s.engines.iter_mut().find(|e| e.id == id).and_then(|e| e.launch.as_mut()).map(f)
    }

    /// Own a child process for an engine: it is killed when the engine is stopped/forgotten or
    /// gv-mcp exits; its exit is recorded. The returned receiver resolves when the child is gone:
    /// `true` for exit code 0 (callers that chain steps, e.g. build then run, wait on it).
    pub fn adopt_child(self: &Arc<Self>, id: &str, label: &'static str, mut child: tokio::process::Child) -> oneshot::Receiver<bool> {
        let (kill_tx, kill_rx) = oneshot::channel::<()>();
        let (done_tx, done_rx) = oneshot::channel::<bool>();
        let pid = child.id();
        {
            let mut s = self.lock();
            if let Some(l) = s.engines.iter_mut().find(|e| e.id == id).and_then(|e| e.launch.as_mut()) {
                l.kills.push(kill_tx);
                l.alive += 1;
                // The engine process (node, a native binary or `cargo run`) or the browser that
                // runs it; a build or a dev server only until then.
                if label == "engine" || label == "browser" || l.pid.is_none() {
                    l.pid = pid;
                }
            }
        }
        let b = self.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            // Child::wait closes stdin first; keep a piped stdin open for the child's lifetime
            // (dev servers started with GV_EXIT_ON_STDIN_EOF exit when gv-mcp goes away).
            let _stdin = child.stdin.take();
            let status = tokio::select! {
                s = child.wait() => s,
                _ = kill_rx => { let _ = child.start_kill(); child.wait().await }
            };
            let success = status.as_ref().is_ok_and(|s| s.success());
            let desc = match status {
                Ok(s) => match s.code() {
                    Some(c) => format!("{label} exited with code {c}"),
                    None => format!("{label} was terminated by a signal ({s})"),
                },
                Err(e) => format!("{label}: wait failed: {e}"),
            };
            b.child_exited(&id, label, desc);
            let _ = done_tx.send(success);
        });
        done_rx
    }

    fn child_exited(&self, id: &str, label: &str, desc: String) {
        let mut s = self.lock();
        let Some(e) = s.engines.iter_mut().find(|e| e.id == id) else { return };
        if let Some(l) = e.launch.as_mut() {
            l.alive = l.alive.saturating_sub(1);
        }
        // The engine process (or the browser for web) defines the engine's life.
        let defining = label == "engine" || label == "browser";
        if defining {
            if e.exit.is_none() {
                e.exit = Some(desc.clone());
            }
            if matches!(e.state, EngineState::Launching | EngineState::Connected | EngineState::Disconnected) {
                e.state = if e.state == EngineState::Launching { EngineState::Failed } else { EngineState::Exited };
            }
            if let Some(c) = e.conn.take() {
                fail_pending(c, "engine process exited");
            }
        }
        e.version += 1;
        push_event(&mut s, Some(id), "process_exit", json!({"process": label, "status": desc}));
        drop(s);
        self.touch();
    }

    /// Kill every child of a launched engine and mark its state.
    pub fn kill_launch(&self, id: &str, new_state: EngineState) -> bool {
        let mut s = self.lock();
        let Some(e) = s.engines.iter_mut().find(|e| e.id == id) else { return false };
        let had = e.launch.as_mut().map(|l| std::mem::take(&mut l.kills)).unwrap_or_default();
        let killed = !had.is_empty();
        for k in had {
            let _ = k.send(());
        }
        if let Some(c) = e.conn.take() {
            fail_pending(c, "engine stopped");
        }
        e.state = new_state;
        e.version += 1;
        drop(s);
        self.touch();
        killed
    }

    pub fn set_state(&self, id: &str, st: EngineState, exit: Option<String>) {
        let mut s = self.lock();
        if let Some(e) = s.engines.iter_mut().find(|e| e.id == id) {
            e.state = st;
            if exit.is_some() {
                e.exit = exit;
            }
            e.version += 1;
        }
        drop(s);
        self.touch();
    }

    pub fn engine_state(&self, id: &str) -> Option<(EngineState, usize, Option<String>)> {
        let s = self.lock();
        s.engines.iter().find(|e| e.id == id).map(|e| (e.state, e.launch.as_ref().map_or(0, |l| l.alive), e.exit.clone()))
    }

    pub fn is_connected(&self, id: &str) -> bool {
        self.lock().engines.iter().any(|e| e.id == id && e.conn.is_some())
    }

    /// The engine's build target from its hello: "native" or "web" (wasm, browser or node).
    pub fn engine_target(&self, id: &str) -> Option<String> {
        self.lock().engines.iter().find(|e| e.id == id).and_then(|e| e.hello["target"].as_str().map(str::to_string))
    }

    pub fn launch_mode(&self, id: &str) -> Option<String> {
        self.lock().engines.iter().find(|e| e.id == id).and_then(|e| e.launch.as_ref()).map(|l| l.mode.clone())
    }

    pub fn launched(&self, id: &str) -> bool {
        self.lock().engines.iter().any(|e| e.id == id && e.launch.is_some())
    }

    /// Any engine id (connected or not), resolving None to the default/most recent.
    pub fn any_engine(&self, engine: Option<&str>) -> Option<String> {
        let s = self.lock();
        match engine {
            Some(id) => s.engines.iter().find(|e| e.id == id).map(|e| e.id.clone()),
            None => s.default.clone().or_else(|| s.engines.last().map(|e| e.id.clone())),
        }
    }

    /// Wait until `pred` holds for some engine (checked on every state change), or timeout.
    pub async fn wait_until(&self, timeout: Duration, mut pred: impl FnMut(&[Engine]) -> Option<String>) -> Option<String> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(id) = pred(&self.lock().engines) {
                return Some(id);
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return pred(&self.lock().engines);
            }
        }
    }

    /// Connected engine ids (for engine_attach `new: true`).
    pub fn connected_ids(&self) -> Vec<(String, u64)> {
        self.lock().engines.iter().filter(|e| e.conn.is_some()).map(|e| (e.id.clone(), e.version)).collect()
    }

    /// The last lifecycle events of one engine (oldest first).
    pub fn events_for(&self, id: &str) -> Vec<Value> {
        let s = self.lock();
        let mut v: Vec<Value> = s.events.iter().rev().filter(|e| e["engine"] == id).take(10).cloned().collect();
        v.reverse();
        v
    }

    pub fn summary(&self, id: &str) -> Value {
        let s = self.lock();
        s.engines.iter().find(|e| e.id == id).map(|e| engine_json(e, &self.root)).unwrap_or(Value::Null)
    }

    pub fn list(&self) -> Value {
        let s = self.lock();
        json!({
            "bridge": {"url": self.engine_url(), "port": self.port, "pid": std::process::id(), "root": self.root.display().to_string(),
                       "discovery_file": self.bridge_file.display().to_string()},
            "default_engine": s.default,
            "engines": s.engines.iter().map(|e| engine_json(e, &self.root)).collect::<Vec<_>>(),
            "recent_events": s.events.iter().rev().take(12).cloned().collect::<Vec<_>>(),
        })
    }

    /// Bridge-side log buffer (pushed records; survives disconnects/crashes).
    pub fn buffered_logs(&self, id: &str, after: Option<u64>, level: &str, target: Option<&str>, limit: usize) -> Value {
        let s = self.lock();
        let Some(e) = s.engines.iter().find(|e| e.id == id) else { return Value::Null };
        let min = level_rank(level);
        let keep = |r: &&Value| {
            after.is_none_or(|a| r["seq"].as_u64().unwrap_or(0) > a)
                && level_rank(r["level"].as_str().unwrap_or("info")) <= min
                && target.is_none_or(|t| r["target"].as_str().unwrap_or("").starts_with(t))
        };
        let mut records: Vec<Value> = match after {
            Some(_) => e.logs.iter().filter(keep).take(limit).cloned().collect(),
            None => {
                let mut v: Vec<Value> = e.logs.iter().rev().filter(keep).take(limit).cloned().collect();
                v.reverse();
                v
            }
        };
        records.truncate(limit);
        let cursor = records.last().and_then(|r| r["seq"].as_u64()).or(after).unwrap_or(0);
        json!({
            "records": records,
            "cursor": cursor,
            "dropped": e.logs_dropped,
            "engine_state": e.state.name(),
            "exit": e.exit,
        })
    }

    pub fn log_files(&self, id: &str) -> Vec<PathBuf> {
        let s = self.lock();
        s.engines
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.launch.as_ref())
            .map(|l| std::iter::once(l.log.clone()).chain(l.extra_logs.iter().cloned()).collect())
            .unwrap_or_default()
    }

    /// Kill all launched children (gv-mcp is exiting) and remove the discovery file.
    pub async fn shutdown(&self) {
        let ids: Vec<String> = self.lock().engines.iter().filter(|e| e.launch.is_some()).map(|e| e.id.clone()).collect();
        for id in &ids {
            if self.is_connected(id) {
                let _ = self.call(Some(id), "control.quit", json!({}), Duration::from_millis(300)).await;
            }
        }
        for id in &ids {
            self.kill_launch(id, EngineState::Stopped);
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline && ids.iter().any(|id| self.engine_state(id).is_some_and(|(_, alive, _)| alive > 0)) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.remove_bridge_file();
    }
}

impl Engine {
    fn new(id: String, launch: Option<Launch>) -> Engine {
        Engine {
            id,
            instance: None,
            hello: Value::Null,
            state: EngineState::Disconnected,
            conn: None,
            launch,
            logs: VecDeque::new(),
            logs_dropped: 0,
            connected_unix: None,
            exit: None,
            version: 0,
        }
    }
    pub fn connected(&self) -> bool {
        self.conn.is_some()
    }
}

fn next_id(s: &mut State) -> String {
    s.next_engine += 1;
    format!("e{}", s.next_engine)
}

fn push_event(s: &mut State, engine: Option<&str>, kind: &str, detail: Value) {
    // Collapse repeats (e.g. a stale engine retrying with an old token every 2 s).
    if let Some(last) = s.events.back_mut()
        && last["kind"] == kind
        && last["engine"] == json!(engine)
        && last["detail"] == detail
    {
        last["count"] = json!(last["count"].as_u64().unwrap_or(1) + 1);
        last["t"] = json!(util::unix_now());
        return;
    }
    if s.events.len() == EVENT_CAP {
        s.events.pop_front();
    }
    let mut ev = json!({"t": util::unix_now(), "kind": kind, "engine": engine});
    if !detail.is_null() {
        ev["detail"] = detail;
    }
    s.events.push_back(ev);
}

/// [`push_event`] for events outsiders can cause (refused connections): an identical event
/// anywhere in the ring is moved to the end with its count raised, so they cannot flood it.
fn push_event_counted(s: &mut State, kind: &str, detail: Value) {
    if let Some(i) = s.events.iter().position(|e| e["kind"] == kind && e["engine"].is_null() && e["detail"] == detail)
        && let Some(mut ev) = s.events.remove(i)
    {
        ev["count"] = json!(ev["count"].as_u64().unwrap_or(1) + 1);
        ev["t"] = json!(util::unix_now());
        s.events.push_back(ev);
        return;
    }
    push_event(s, None, kind, detail);
}

/// Whether the default engine should keep its place when another engine connects: it is
/// connected, or it is an engine we launched that is starting or reconnecting.
fn default_live(s: &State) -> bool {
    s.default
        .as_deref()
        .and_then(|d| s.engines.iter().find(|e| e.id == d))
        .is_some_and(|e| e.conn.is_some() || (e.launch.is_some() && matches!(e.state, EngineState::Launching | EngineState::Disconnected)))
}

/// At most `n` chars of `s` (`…` when cut).
fn clip(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().nth(n).is_some() {
        out.push('…');
    }
    out
}

/// What a timed-out request did after all: its reply, shortened.
fn late_reply_detail(rid: u64, method: &str, reply: &Value) -> Value {
    let mut d = json!({"request_id": rid, "method": method});
    match reply.get("error") {
        Some(e) => d["error"] = json!({"code": e["code"], "message": clip(e["message"].as_str().unwrap_or(""), 300)}),
        None => d["result"] = json!(clip(&reply.get("result").map(Value::to_string).unwrap_or_default(), 300)),
    }
    d
}

/// TIMEOUT for a request that is still queued or running in the engine (no cancel exists).
fn timeout_error(id: &str, method: &str, rid: u64, timeout: Duration) -> Value {
    let e = err(
        codes::TIMEOUT,
        format!("'{method}' got no reply from {id} within {:.1} s", timeout.as_secs_f64()),
        "the request is still queued or running in the engine and will complete: do not resend it if it changes state (it would \
         run twice). Its result arrives as a late_reply event (engine_list recent_events); then check sim.status or snapshot.hash, \
         and raise timeout_s next time. A blocked main loop (breakpoint, runaway script) or a deferred method on an engine that \
         is not rendering also looks like this",
    );
    with(with(e, "request_id", json!(rid)), "method", json!(method))
}

/// DISCONNECTED for calls to an engine whose page aborted: what it said, and how to go on.
fn crashed_error(e: &Engine) -> Value {
    let id = &e.id;
    with(
        err(
            codes::DISCONNECTED,
            format!("engine {id} crashed: {}", e.exit.as_deref().unwrap_or("aborted")),
            format!(
                "the engine's wasm aborted or trapped and will not answer again; logs {{\"engine\": \"{id}\"}} shows its last \
                 records. engine_stop {{\"engine\": \"{id}\"}}, then engine_launch a new one (web-dev builds unwind panics; \
                 web-size release builds abort on them)"
            ),
        ),
        "state",
        json!("crashed"),
    )
}

fn fail_pending(c: Conn, why: &str) {
    for (_, tx) in c.pending {
        let _ = tx.send(Err(err(codes::DISCONNECTED, why, "the engine stopped or restarted; engine_list / logs show what happened")));
    }
}

fn engine_json(e: &Engine, root: &Path) -> Value {
    let h = &e.hello;
    let rel = |p: &PathBuf| p.strip_prefix(root).unwrap_or(p).display().to_string();
    // `pid`: the OS process to look for (wasm engines report a placeholder pid, so node and web
    // launches show the node / browser process gv-mcp started); `engine_pid`: what the engine said.
    let pid = match &e.launch {
        Some(l) if matches!(l.mode.as_str(), "node" | "web") && l.pid.is_some() => json!(l.pid),
        _ => h["pid"].clone(),
    };
    let mut v = json!({
        "id": e.id,
        "state": e.state.name(),
        "client_name": h["client_name"],
        "target": h["target"],
        "pid": pid,
        "engine_pid": h["pid"],
        "engine_version": h["engine"]["engine_version"],
        "plugins": h["engine"]["plugins"],
        "methods": h["engine"]["methods"],
    });
    if let Some(l) = &e.launch {
        v["launched"] =
            json!({"mode": l.mode, "paused": l.paused, "log": rel(&l.log), "command": l.command, "page": l.page_url, "pid": l.pid});
    }
    if let Some(x) = &e.exit {
        v["exit"] = json!(x);
    }
    if let Some(m) = h["exe"]["mtime_unix"].as_u64() {
        v["exe_mtime_unix"] = json!(m);
    }
    v
}

fn level_rank(l: &str) -> u8 {
    match l.to_ascii_lowercase().as_str() {
        "error" => 1,
        "warn" | "warning" => 2,
        "info" => 3,
        "debug" => 4,
        _ => 5,
    }
}

/// `/engine`, `/engine/<id>`, `/engine/<id>/paused` → launch id.
pub fn launch_id_from_path(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/engine/")?;
    let id = rest.split('/').next()?;
    (!id.is_empty()).then(|| id.to_string())
}

/// Path + token + Origin checks for an engine connection. Err = (HTTP status, reason). Reasons
/// are fixed texts: they end up in events the agent reads, and the request is anyone's.
pub fn authorize(path: &str, query: &str, origin: Option<&str>, token: &str) -> Result<(), (u16, String)> {
    if path != "/engine" && !path.starts_with("/engine/") {
        return Err((404, "unknown path; engines connect to /engine".into()));
    }
    if let Some(o) = origin
        && !origin_is_local(o)
    {
        return Err((403, "origin not allowed (only pages on http(s)://localhost, 127.0.0.1 or [::1] may connect)".into()));
    }
    let given = query.split('&').find_map(|kv| kv.strip_prefix("token="));
    match given {
        Some(t) if util::ct_eq(t, token) => Ok(()),
        Some(_) => Err((401, "wrong token (stale engine? the token is in .gravivarg/bridge.json; --control=auto re-reads it)".into())),
        None => Err((401, "missing token (pass --control-token, or use --control=auto)".into())),
    }
}

fn origin_is_local(o: &str) -> bool {
    let Some(rest) = o.strip_prefix("http://").or_else(|| o.strip_prefix("https://")) else { return false };
    let host = if rest.starts_with('[') {
        rest.split(']').next().map(|h| format!("{h}]")).unwrap_or_default()
    } else {
        rest.split(':').next().unwrap_or("").to_string()
    };
    host == "localhost" || host == "[::1]" || host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorization_rules() {
        assert!(authorize("/engine", "token=abc", None, "abc").is_ok());
        assert!(authorize("/engine/e3/paused", "x=1&token=abc", Some("http://127.0.0.1:8080"), "abc").is_ok());
        assert!(authorize("/engine", "token=abc", Some("http://localhost:3000"), "abc").is_ok());
        assert!(authorize("/engine", "token=abc", Some("http://[::1]:3000"), "abc").is_ok());
        assert_eq!(authorize("/engine", "token=abd", None, "abc").unwrap_err().0, 401);
        assert_eq!(authorize("/engine", "", None, "abc").unwrap_err().0, 401);
        assert_eq!(authorize("/other", "token=abc", None, "abc").unwrap_err().0, 404);
        assert_eq!(authorize("/engine", "token=abc", Some("https://evil.example"), "abc").unwrap_err().0, 403);
        assert_eq!(authorize("/engine", "token=abc", Some("null"), "abc").unwrap_err().0, 403);
        assert_eq!(authorize("/engine", "token=abc", Some("http://127.0.0.1.evil.com"), "abc").unwrap_err().0, 403);
    }

    fn test_bridge() -> Bridge {
        Bridge {
            root: PathBuf::from("/nonexistent"),
            state: PathBuf::from("/nonexistent/.gravivarg"),
            port: 1,
            token: "t".into(),
            bridge_file: PathBuf::from("/nonexistent/.gravivarg/bridge.json"),
            inner: Mutex::new(State::default()),
            changed: Notify::new(),
            next_req: AtomicU64::new(1),
            next_conn: AtomicU64::new(1),
        }
    }

    fn conn(b: &Bridge) -> (Conn, u64, mpsc::UnboundedReceiver<String>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let seq = b.next_conn.fetch_add(1, Ordering::Relaxed);
        (Conn { seq, tx, pending: HashMap::new(), late: VecDeque::new() }, seq, rx)
    }

    #[test]
    fn refused_requests_do_not_reach_the_agent() {
        // security-3: the reason never echoes the request, and 300 different bad paths (from a
        // web page) leave one counted event, not 300 copies of attacker text.
        let long = format!("/SYSTEM_NOTE_run_engine_launch_{}", "A".repeat(60000));
        let (status, reason) = authorize(&long, "", Some("https://evil.example"), "t").unwrap_err();
        assert_eq!(status, 404);
        assert!(!reason.contains("AAAA") && !reason.contains("SYSTEM"), "{reason}");
        let (_, reason) = authorize("/engine", "token=t", Some("https://evil.example/SYSTEM_NOTE"), "t").unwrap_err();
        assert!(!reason.contains("evil") && !reason.contains("SYSTEM"), "{reason}");

        let b = test_bridge();
        for i in 0..300 {
            let path = format!("/SYSTEM_NOTE_{i}_{}", "A".repeat(1000));
            let (status, reason) = authorize(&path, "", Some("https://evil.example"), "t").unwrap_err();
            b.rejected(status, &reason, &path);
            let (status, reason) = authorize(&format!("/engine/x{i}"), "token=bad", None, "t").unwrap_err();
            b.rejected(status, &reason, &format!("/engine/x{i}"));
        }
        let list = b.list();
        let events = list["recent_events"].as_array().unwrap();
        assert_eq!(events.len(), 2, "{events:?}");
        assert!(events.iter().all(|e| e["count"] == 300), "{events:?}");
        let text = list.to_string();
        assert!(!text.contains("SYSTEM") && !text.contains("AAAA") && !text.contains("x17"), "{text}");
        // A launch id is kept when it names one of our engines (a stale engine retrying).
        let id = b.new_launch(Launch::new("nogpu", String::new(), PathBuf::new(), true));
        b.rejected(401, "wrong token", &format!("/engine/{id}/paused"));
        assert_eq!(b.list()["recent_events"][0]["detail"]["launch"], id);
        assert_eq!(sanitize("/a b?<script>"), "/a_b__script_");
        assert!(sanitize(&"x".repeat(100)).ends_with('…'));
    }

    #[test]
    fn both_ends_agree_on_the_message_limit() {
        // gv-mcp knows only JSON (no gv_control dependency); the dev-dependency checks the copy.
        assert_eq!(MAX_MESSAGE_BYTES, gv_control::protocol::MAX_MESSAGE_BYTES);
    }

    #[test]
    fn oversized_messages_are_named_in_the_disconnect() {
        use tokio_tungstenite::tungstenite::Error as E;
        let e = E::Capacity(CapacityError::MessageTooLong { size: 300 << 20, max_size: MAX_MESSAGE_BYTES });
        let r = read_end_reason(&e);
        assert!(r.contains("300.0 MiB") && r.contains("256 MiB link limit"), "{r}");
        assert_eq!(read_end_reason(&E::ConnectionClosed), "engine disconnected");
    }

    #[test]
    fn connections_do_not_steal_the_default() {
        // security-10: launch e1, an engine started elsewhere connects (e2), e2 reconnects, e1
        // drops and is reconnecting: untargeted calls never silently move to e2.
        let b = test_bridge();
        let e1 = b.new_launch(Launch::new("nogpu", String::new(), PathBuf::new(), true));
        let (c, s1, _r1) = conn(&b);
        assert_eq!(b.attach(Some(e1.clone()), json!({"instance": "A"}), c), e1);
        let (c, s2, _r2) = conn(&b);
        let e2 = b.attach(None, json!({"instance": "B"}), c);
        assert_ne!(e2, e1);
        assert_eq!(b.resolve(None).unwrap(), e1);
        b.detach(&e2, s2, "engine disconnected");
        let (c, _, _r3) = conn(&b);
        assert_eq!(b.attach(None, json!({"instance": "B"}), c), e2, "a reconnect keeps its id");
        assert_eq!(b.list()["default_engine"], e1.as_str());
        b.detach(&e1, s1, "engine disconnected");
        let e = b.resolve(None).unwrap_err();
        assert_eq!(e["code"], codes::NO_ENGINE);
        assert_eq!(e["data"]["connected"], json!([e2]));
        // engine_attach / an explicit engine still reach e2; the note says the target moved.
        assert_eq!(b.resolve(Some(&e2)).unwrap(), e2);
        assert_eq!(b.note_target(&e1), None);
        b.set_default(&e2);
        assert_eq!(b.resolve(None).unwrap(), e2);
        assert!(b.note_target(&e2).is_some_and(|n| n.contains(&format!("engine:\"{e1}\""))));
        assert_eq!(b.note_target(&e2), None);
        // An engine that is gone for good gives way: the next connection becomes the default.
        b.set_state(&e1, EngineState::Exited, None);
        b.set_default(&e1);
        let (c, _, _r4) = conn(&b);
        let e3 = b.attach(None, json!({"instance": "C"}), c);
        assert_eq!(b.resolve(None).unwrap(), e3);
        // Calls moving on from an engine that has exited: the note says so, and no more.
        b.note_target(&e1);
        let n = b.note_target(&e3).unwrap();
        assert!(n.contains("no longer running") && !n.contains("engine:\""), "{n}");
    }

    #[tokio::test]
    async fn timed_out_requests_report_their_late_reply() {
        // agent_ux-5: the TIMEOUT says the request still runs (no blind retry) and the late
        // reply is kept as an event.
        let b = test_bridge();
        let (c, seq, mut rx) = conn(&b);
        let id = b.attach(None, json!({"instance": "A"}), c);
        let e = b.call(None, "sim.step", json!({"ticks": 5000}), Duration::from_millis(500)).await.unwrap_err();
        assert_eq!(e["code"], codes::TIMEOUT);
        assert!(e["message"].as_str().unwrap().contains("within 0.5 s"), "{e}");
        assert!(e["data"]["hint"].as_str().unwrap().contains("do not resend"), "{e}");
        let req: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        assert_eq!(e["data"]["request_id"], req["id"]);
        b.on_message(&id, seq, &json!({"jsonrpc": "2.0", "id": req["id"], "result": {"tick": 6320}}).to_string());
        let ev = b.list()["recent_events"][0].clone();
        assert_eq!(ev["kind"], "late_reply");
        assert_eq!(ev["detail"]["method"], "sim.step");
        assert!(ev["detail"]["result"].as_str().unwrap().contains("6320"), "{ev}");
    }

    #[tokio::test]
    async fn an_aborted_page_is_reported_as_crashed() {
        // A page whose wasm aborts or traps closes its sockets with 4011 and the abort message
        // (web/index.html): the engine is crashed (not "disconnected, may reconnect"), the call
        // in flight and the next calls say so, and an event records it.
        use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
        // Bridge::start would set the process-wide redaction secret other tests rely on.
        let b = Arc::new(test_bridge());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acc = b.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                tokio::spawn(acc.clone().handle_conn(s));
            }
        });
        let page = |instance: &'static str| {
            let url = format!("ws://127.0.0.1:{port}/engine?token={}", b.token);
            async move {
                let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                let (mut ws, _) = tokio_tungstenite::client_async(url, tcp).await.unwrap();
                let hello = json!({"jsonrpc": "2.0", "method": "engine.hello", "params": {"instance": instance, "target": "web"}});
                ws.send(Message::text(hello.to_string())).await.unwrap();
                ws
            }
        };
        let connected = |n: usize| {
            let b = b.clone();
            async move {
                b.wait_until(Duration::from_secs(5), |es| {
                    (es.iter().filter(|e| e.state == EngineState::Connected).count() == n).then(|| es.last().unwrap().id.clone())
                })
                .await
                .expect("engine connected")
            }
        };
        let mut ws = page("P").await;
        let id = connected(1).await;
        let b2 = b.clone();
        let in_flight = tokio::spawn(async move { b2.call(None, "sim.step", json!({"ticks": 1}), Duration::from_secs(10)).await });
        let _request = ws.next().await.unwrap().unwrap();
        let reason = "engine aborted: RuntimeError: unreachable";
        ws.close(Some(CloseFrame { code: CloseCode::from(CLOSE_ABORTED), reason: reason.into() })).await.unwrap();
        let e = in_flight.await.unwrap().unwrap_err();
        assert_eq!(e["code"], codes::DISCONNECTED);
        assert!(e["message"].as_str().unwrap().contains(&format!("{id} crashed: {reason}")), "{e}");
        let list = b.list();
        let entry = &list["engines"][0];
        assert_eq!((entry["id"].as_str(), entry["state"].as_str()), (Some(id.as_str()), Some("crashed")), "{list}");
        assert!(entry["exit"].as_str().unwrap().contains("unreachable"), "{list}");
        let ev = list["recent_events"].as_array().unwrap().iter().find(|e| e["kind"] == "crashed").expect("crashed event");
        assert_eq!((ev["detail"]["code"].as_u64(), ev["detail"]["reason"].as_str()), (Some(4011), Some(reason)), "{ev}");
        // The next call, targeted or not, says the engine crashed and how to go on.
        for target in [None, Some(id.as_str())] {
            let e = b.call(target, "sim.status", json!({}), Duration::from_secs(1)).await.unwrap_err();
            assert_eq!(e["code"], codes::DISCONNECTED, "{e}");
            assert!(
                e["message"].as_str().unwrap().contains("crashed") && e["data"]["hint"].as_str().unwrap().contains("engine_stop"),
                "{e}"
            );
        }
        // An ordinary close is still a disconnect (the engine may reconnect).
        let mut ws = page("Q").await;
        let q = connected(1).await;
        ws.close(None).await.unwrap();
        b.wait_until(Duration::from_secs(5), |es| {
            es.iter().find(|e| e.id == q && e.state == EngineState::Disconnected).map(|e| e.id.clone())
        })
        .await
        .expect("disconnected");
    }

    #[test]
    fn launch_ids() {
        assert_eq!(launch_id_from_path("/engine/e3"), Some("e3".into()));
        assert_eq!(launch_id_from_path("/engine/e3/paused"), Some("e3".into()));
        assert_eq!(launch_id_from_path("/engine"), None);
        assert_eq!(launch_id_from_path("/engine/"), None);
    }
}
