//! End to end: the real `gv-mcp` binary over stdio (a minimal MCP client below) and a REAL
//! engine-side hub (gv_core App + gv_control Hub in a thread) dialing into its bridge.
//! Covers initialize/tools list, discovery, call/batch/step, structured engine errors,
//! deferred screenshots, logs (engine + bridge buffer), engine_list/stop, launch failures, the
//! discovery file lifecycle, and MCP round-trip latency.
#![cfg(not(target_os = "emscripten"))]

use base64::Engine as _;
use gv_control::{ControlConfig, Hub, HubOptions};
use gv_core::{ApiError, App, JsonSchema, Plugin, ReplyToken, Stage, json, spec};
use serde::Deserialize;
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

// ------------------------------------------------------------------------------- MCP client

struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next: u64,
}

impl Mcp {
    fn start(root: &Path) -> Mcp {
        let mut child = Command::new(env!("CARGO_BIN_EXE_gv-mcp"))
            .args(["--port", "0", "--root"])
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn gv-mcp");
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        Mcp { child, stdin, lines: rx, next: 1 }
    }

    fn send(&mut self, v: Value) {
        let s = self.stdin.as_mut().expect("stdin open");
        writeln!(s, "{v}").unwrap();
        s.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let v = self.request_raw(method, params);
        assert!(v.get("error").is_none(), "{method} protocol error: {v}");
        v["result"].clone()
    }

    /// The whole JSON-RPC response (result or protocol error).
    fn request_raw(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left).unwrap_or_else(|_| panic!("no reply to {method}"));
            let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("stdout must be pure JSON-RPC ({e}): {line}"));
            if v["id"] == id {
                return v;
            }
        }
    }

    /// tools/call → (is_error, first text block parsed as JSON, all content blocks)
    fn tool(&mut self, name: &str, args: Value) -> (bool, Value, Vec<Value>) {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        let content = r["content"].as_array().cloned().unwrap_or_default();
        let text = content.iter().find(|c| c["type"] == "text").and_then(|c| c["text"].as_str()).unwrap_or("null");
        let v = serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()));
        (r["isError"] == true, v, content)
    }

    fn ok(&mut self, name: &str, args: Value) -> Value {
        let (is_err, v, _) = self.tool(name, args.clone());
        assert!(!is_err, "{name} {args} failed: {v}");
        v
    }

    fn err(&mut self, name: &str, args: Value) -> Value {
        let (is_err, v, _) = self.tool(name, args.clone());
        assert!(is_err, "{name} {args} should fail: {v}");
        v
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ------------------------------------------------------------------------------- test engine

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ShotParams {
    /// Width.
    width: u32,
    /// Height.
    height: u32,
}

#[derive(Default)]
struct Shots(Vec<(ReplyToken, u32, u32)>);

struct TestRender;
impl Plugin for TestRender {
    fn name(&self) -> &'static str {
        "test_render"
    }
    fn build(&self, app: &mut App) {
        app.world.insert_runtime(Shots::default());
        app.api.add_deferred("render.screenshot", spec("render", "Test frame"), |app, p: ShotParams, tok| {
            if p.width > 4096 {
                return Err(ApiError::invalid("too wide").hint("smaller"));
            }
            app.world.runtime_mut::<Shots>().expect("shots").0.push((tok, p.width, p.height));
            Ok(())
        });
        app.add_system(Stage::Frame, "test_render.complete", 0, |app| {
            let tick = app.world.tick;
            let shots = std::mem::take(&mut app.world.runtime_mut::<Shots>().expect("shots").0);
            for (tok, w, h) in shots {
                let mut out = Vec::new();
                {
                    let mut enc = png::Encoder::new(&mut out, w, h);
                    enc.set_color(png::ColorType::Rgba);
                    enc.set_depth(png::BitDepth::Eight);
                    let mut wr = enc.write_header().unwrap();
                    wr.write_image_data(&vec![128u8; (w * h * 4) as usize]).unwrap();
                }
                let b64 = base64::engine::general_purpose::STANDARD.encode(&out);
                app.api.complete(tok, Ok(json!({"png_base64": b64, "width": w, "height": h, "tick": tick})));
            }
        });
    }
}

fn engine(port: u16, token: String, stop: Arc<AtomicBool>) -> JoinHandle<bool> {
    std::thread::spawn(move || {
        gv_core::log::set_echo(None);
        let mut app = App::new();
        app.add_plugin(TestRender);
        let cfg = ControlConfig {
            url: Some(format!("ws://127.0.0.1:{port}/engine?paused=1")),
            token: Some(token),
            client_name: "e2e-engine".into(),
        };
        let opts = HubOptions { backoff_min: Duration::from_millis(20), backoff_max: Duration::from_millis(200), ..HubOptions::default() };
        let mut hub = Hub::start_with(cfg, opts);
        while !stop.load(Ordering::Acquire) && !hub.quit_requested() {
            hub.pump_until(&mut app, Instant::now() + Duration::from_millis(5));
            app.update(1.0 / 60.0);
        }
        let quit = hub.quit_requested();
        hub.pump(&mut app);
        hub.shutdown();
        quit
    })
}

fn temp_root(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn read_bridge(root: &Path) -> Value {
    let f = root.join(".gravivarg/bridge.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(s) = std::fs::read_to_string(&f)
            && let Ok(v) = serde_json::from_str::<Value>(&s)
        {
            return v;
        }
        assert!(Instant::now() < deadline, "bridge.json never appeared");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * p) as usize]
}

// ------------------------------------------------------------------------------- the test

#[test]
fn mcp_drives_a_real_engine_end_to_end() {
    let root = temp_root("gv-mcp-e2e");
    let mut mcp = Mcp::start(&root);

    // --- MCP handshake + tool surface
    let init = mcp
        .request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "0"}}));
    assert_eq!(init["serverInfo"]["name"], "gv-mcp");
    assert!(init["instructions"].as_str().unwrap().contains("engine_launch"));
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let tools = mcp.request("tools/list", json!({}));
    let mut names: Vec<&str> = tools["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(
        names,
        ["batch", "call", "discover", "engine_attach", "engine_launch", "engine_list", "engine_stop", "logs", "screenshot", "step"]
    );
    for t in tools["tools"].as_array().unwrap() {
        assert_eq!(t["inputSchema"]["additionalProperties"], false, "{} must reject unknown fields", t["name"]);
        assert!(t["description"].as_str().unwrap().len() > 40);
    }

    // --- discovery file
    let bridge = read_bridge(&root);
    let port = bridge["port"].as_u64().unwrap() as u16;
    let token = bridge["token"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 32);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(root.join(".gravivarg/bridge.json")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "token file is private");
    }

    // --- no engine yet: structured error with a hint
    let e = mcp.err("call", json!({"method": "sim.status"}));
    assert_eq!(e["error"]["code"], -32010);
    assert!(e["error"]["data"]["hint"].as_str().unwrap().contains("engine_launch"));
    let e = mcp.err("engine_attach", json!({"timeout_s": 0.2}));
    assert_eq!(e["error"]["code"], -32010);

    // --- an engine dials in (wrong token first: rejected and reported)
    let stop = Arc::new(AtomicBool::new(false));
    let bad = engine(port, "not-the-token".into(), Arc::new(AtomicBool::new(false)));
    let eng = engine(port, token.clone(), stop.clone());
    let a = mcp.ok("engine_attach", json!({"timeout_s": 20}));
    assert_eq!(a["engine"]["id"], "e1");
    assert_eq!(a["engine"]["client_name"], "e2e-engine");
    assert_eq!(a["engine"]["state"], "connected");
    drop(bad); // detached thread; it keeps retrying with the wrong token until the process ends

    // --- discover
    let d = mcp.ok("discover", json!({}));
    let methods: Vec<&str> = d["methods"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert!(methods.contains(&"sim.step") && methods.contains(&"render.screenshot") && methods.contains(&"control.quit"));
    let d = mcp.ok("discover", json!({"method": "sim.step"}));
    assert!(d["methods"][0]["params"].is_object());

    // --- call / step / determinism
    let st = mcp.ok("call", json!({"method": "sim.status"}));
    assert_eq!(st["paused"], true, "?paused=1 starts paused");
    assert_eq!(st["tick"], 0);
    let s1 = mcp.ok("step", json!({"ticks": 10, "hash": true}));
    assert_eq!(s1["tick"], 10);
    assert!(s1["hash"].is_string());
    mcp.ok("call", json!({"method": "snapshot.save", "params": {"slot": "a"}}));
    let s2 = mcp.ok("step", json!({"ticks": 5, "hash": true}));
    mcp.ok("call", json!({"method": "snapshot.load", "params": {"slot": "a"}}));
    let s3 = mcp.ok("step", json!({"ticks": 5, "hash": true}));
    assert_eq!(s2["hash"], s3["hash"], "replaying from a snapshot is deterministic");

    // --- engine errors pass through unchanged
    let e = mcp.err("call", json!({"method": "sim.step", "params": {"ticks": "many"}}));
    assert_eq!(e["error"]["code"], gv_core::codes::INVALID_PARAMS);
    assert!(e["error"]["data"]["hint"].is_string());
    let e = mcp.err("call", json!({"method": "sim.stepp"}));
    assert_eq!(e["error"]["code"], gv_core::codes::METHOD_NOT_FOUND);
    let e = mcp.err("call", json!({"method": "sim.status", "params": [1, 2]}));
    assert_eq!(e["error"]["code"], -32015);
    let e = mcp.err("step", json!({"ticks": 0}));
    assert_eq!(e["error"]["code"], -32015);
    let e = mcp.err("call", json!({"method": "sim.status", "engine": "e9"}));
    assert_eq!(e["error"]["code"], -32011);
    // unknown tool arguments are rejected by the schema (protocol-level or tool error)
    let r = mcp.request_raw("tools/call", json!({"name": "step", "arguments": {"tick": 3}}));
    assert!(r.get("error").is_some() || r["result"]["isError"] == true, "unknown argument must not succeed: {r}");

    // --- batch, plain and atomic
    let b = mcp.ok(
        "batch",
        json!({"calls": [
            {"method": "entity.spawn", "params": {"components": {"core.Transform2D": {"pos": [1.0, 2.0], "rot": 0.0}}, "name": "box"}},
            {"method": "world.stats"}
        ]}),
    );
    assert_eq!(b["failed"], 0);
    assert_eq!(b["results"][1]["result"]["entities"], 1);
    let b = mcp.err(
        "batch",
        json!({"atomic": true, "calls": [
            {"method": "entity.spawn", "params": {"components": {}, "name": "ghost"}},
            {"method": "entity.despawn", "params": {"entity": "999v9"}}
        ]}),
    );
    assert_eq!(b["rolled_back"], true);
    let stats = mcp.ok("call", json!({"method": "world.stats"}));
    assert_eq!(stats["entities"], 1, "atomic batch rolled back the spawn");

    // --- deferred screenshot → image content + saved PNG
    let (is_err, caption, content) = mcp.tool("screenshot", json!({"width": 64, "height": 32}));
    assert!(!is_err, "{caption}");
    let img = content.iter().find(|c| c["type"] == "image").expect("image block");
    assert_eq!(img["mimeType"], "image/png");
    let png = base64::engine::general_purpose::STANDARD.decode(img["data"].as_str().unwrap()).unwrap();
    assert!(png.starts_with(b"\x89PNG"));
    assert_eq!((caption["width"].as_u64(), caption["height"].as_u64()), (Some(64), Some(32)));
    let saved = root.join(caption["path"].as_str().unwrap());
    assert!(saved.starts_with(root.join(".gravivarg/shots")) && saved.is_file());
    let e = mcp.err("screenshot", json!({"width": 2}));
    assert_eq!(e["error"]["code"], -32015);

    // --- logs: engine ring and bridge buffer (pushed notifications)
    mcp.ok("call", json!({"method": "log.mark", "params": {"text": "e2e-marker-1"}}));
    let l = mcp.ok("logs", json!({"target": "agent"}));
    assert!(l["lines"].as_array().unwrap().iter().any(|x| x.as_str().unwrap().contains("e2e-marker-1")), "{l}");
    let cursor = l["cursor"].as_u64().unwrap();
    mcp.ok("call", json!({"method": "log.mark", "params": {"text": "e2e-marker-2"}}));
    let l = mcp.ok("logs", json!({"target": "agent", "after": cursor, "json": true}));
    let recs = l["records"].as_array().unwrap();
    assert_eq!(recs.len(), 1, "{l}");
    assert!(recs[0]["msg"].as_str().unwrap().contains("e2e-marker-2"));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let l = mcp.ok("logs", json!({"source": "bridge", "target": "agent"}));
        if l["lines"].as_array().unwrap().iter().any(|x| x.as_str().unwrap().contains("e2e-marker-2")) {
            break;
        }
        assert!(Instant::now() < deadline, "log push never reached the bridge: {l}");
        std::thread::sleep(Duration::from_millis(50));
    }

    // --- engine_list (with status) and recent events (the rejected engine)
    let list = mcp.ok("engine_list", json!({}));
    assert_eq!(list["engines"][0]["status"]["tick"], 15);
    assert!(list["recent_events"].as_array().unwrap().iter().any(|e| e["kind"] == "rejected"), "{list}");

    // --- MCP round-trip latency (tools/call → engine → back)
    let mut samples = Vec::new();
    for _ in 0..200 {
        let t0 = Instant::now();
        mcp.ok("call", json!({"method": "sim.status"}));
        samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    samples.sort_by(f64::total_cmp);
    eprintln!(
        "MCP tools/call round trip over {} calls: p50 {:.3} ms, p95 {:.3} ms, max {:.3} ms",
        samples.len(),
        pct(&samples, 0.5),
        pct(&samples, 0.95),
        samples[samples.len() - 1]
    );
    assert!(pct(&samples, 0.5) < 50.0);

    // --- stop: control.quit reaches the engine loop
    let s = mcp.ok("engine_stop", json!({}));
    assert_eq!(s["quit"], true);
    assert!(eng.join().unwrap(), "engine saw quit_requested");
    let list = mcp.ok("engine_list", json!({}));
    assert_eq!(list["engines"][0]["state"], "stopped");
    let e = mcp.err("call", json!({"method": "sim.status", "engine": "e1"}));
    assert_eq!(e["error"]["code"], -32012);

    // --- launch failures report the cause and the log tail
    let e = mcp.err("engine_launch", json!({"mode": "nogpu", "bin": "no/such/engine"}));
    assert_eq!(e["error"]["code"], -32014);
    let e = mcp.err("engine_launch", json!({"mode": "nogpu", "args": ["--control=ws://x"]}));
    assert_eq!(e["error"]["code"], -32015);
    #[cfg(unix)]
    {
        let script = root.join("fail.sh");
        std::fs::write(&script, "#!/bin/sh\necho \"boom: bad scene $1\" >&2\nexit 3\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let e = mcp.err("engine_launch", json!({"mode": "nogpu", "bin": "fail.sh", "timeout_s": 30}));
        assert_eq!(e["error"]["code"], -32014, "{e}");
        assert!(e["error"]["message"].as_str().unwrap().contains("code 3"), "{e}");
        let tail = e["error"]["data"]["log_tail"].to_string();
        assert!(tail.contains("boom: bad scene --mode=nogpu"), "{e}");
        let l = mcp.ok("logs", json!({}));
        assert!(l["stderr"].to_string().contains("boom"), "{l}");
    }
    stop.store(true, Ordering::Release);

    // --- closing stdin ends the server and removes the discovery file
    mcp.stdin.take();
    let deadline = Instant::now() + Duration::from_secs(10);
    while mcp.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "gv-mcp did not exit after stdin closed");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!root.join(".gravivarg/bridge.json").exists(), "bridge.json removed on exit");
}
