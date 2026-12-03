//! Native WebSocket transport against a real (tungstenite) server: dial-out, hello, token in
//! the URL, request/reply, reconnect after the bridge drops, retry after an auth rejection,
//! graceful quit, and request round-trip latency.
#![cfg(not(target_os = "emscripten"))]

use gv_control::{ControlConfig, Hub, HubOptions, HubStats};
use gv_core::{App, json};
use serde_json::Value;
use std::{
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tungstenite::{
    Message, WebSocket,
    handshake::server::{ErrorResponse, Request, Response},
};

fn opts() -> HubOptions {
    HubOptions {
        push_level: None,
        backoff_min: Duration::from_millis(20),
        backoff_max: Duration::from_millis(100),
        ..HubOptions::default()
    }
}

/// Engine thread: App + Hub, pumping like a real driver until quit or `stop`.
fn engine(url: String, token: &str, stop: Arc<AtomicBool>) -> JoinHandle<HubStats> {
    let token = token.to_string();
    std::thread::spawn(move || {
        gv_core::log::set_echo(None);
        let mut app = App::new();
        let mut hub = Hub::start_with(ControlConfig { url: Some(url), token: Some(token), client_name: "ws-test".into() }, opts());
        while !stop.load(Ordering::Acquire) && !hub.quit_requested() {
            hub.pump_until(&mut app, Instant::now() + Duration::from_millis(16));
            app.update(1.0 / 60.0);
        }
        hub.pump(&mut app);
        hub.shutdown();
        hub.stats().clone()
    })
}

struct Accepted {
    ws: WebSocket<TcpStream>,
    uri: String,
}

fn accept(l: &TcpListener, reject_with: Option<u16>) -> Accepted {
    let (stream, _) = l.accept().expect("accept");
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut uri = String::new();
    let ws = tungstenite::accept_hdr(stream, |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        uri = req.uri().to_string();
        match reject_with {
            Some(code) => Err(tungstenite::http::Response::builder().status(code).body(Some("bad token".into())).unwrap()),
            None => Ok(resp),
        }
    });
    match ws {
        Ok(ws) => Accepted { ws, uri },
        Err(_) => Accepted { ws: dead_socket(), uri },
    }
}

/// Placeholder for a rejected handshake (never used for I/O).
fn dead_socket() -> WebSocket<TcpStream> {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    WebSocket::from_raw_socket(c, tungstenite::protocol::Role::Server, None)
}

fn read_json(ws: &mut WebSocket<TcpStream>) -> Value {
    loop {
        match ws.read().expect("read from engine") {
            Message::Text(t) => return serde_json::from_str(t.as_str()).expect("json"),
            Message::Close(_) => panic!("engine closed the connection"),
            _ => {}
        }
    }
}

/// Read until the response with this id (skipping notifications such as `log`).
fn reply(ws: &mut WebSocket<TcpStream>, id: u64) -> Value {
    loop {
        let v = read_json(ws);
        if v.get("id").and_then(Value::as_u64) == Some(id) {
            return v;
        }
    }
}

fn call(ws: &mut WebSocket<TcpStream>, id: u64, method: &str, params: Value) -> Value {
    ws.send(Message::text(gv_control::protocol::request(id, method, params))).unwrap();
    reply(ws, id)
}

#[test]
fn dials_out_sends_hello_and_serves_requests() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let eng = engine(format!("ws://127.0.0.1:{port}/engine/e1?paused=1"), "s3cret", stop.clone());

    let mut a = accept(&l, None);
    assert_eq!(a.uri, "/engine/e1?paused=1&token=s3cret");
    let hello = read_json(&mut a.ws);
    assert_eq!(hello["method"], "engine.hello");
    assert_eq!(hello["params"]["launch"], "e1");
    assert_eq!(hello["params"]["client_name"], "ws-test");
    assert!(hello["params"]["exe"]["path"].is_string());

    let st = call(&mut a.ws, 1, "sim.status", json!({}));
    assert_eq!(st["result"]["paused"], true, "paused=1 in the URL pauses before the first tick");
    let r = call(&mut a.ws, 2, "sim.step", json!({"ticks": 30, "hash": true}));
    assert_eq!(r["result"]["tick"], 30);
    let e = call(&mut a.ws, 3, "nope.nothing", json!({}));
    assert_eq!(e["error"]["code"], gv_core::codes::METHOD_NOT_FOUND);

    // control.quit: reply arrives, then the engine closes cleanly.
    let q = call(&mut a.ws, 4, "control.quit", json!({}));
    assert_eq!(q["result"]["quitting"], true);
    let stats = eng.join().unwrap();
    assert_eq!(stats.connects, 1);
    assert_eq!(stats.requests, 4);
}

#[test]
fn reconnects_after_the_bridge_drops_and_after_a_rejection() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let eng = engine(format!("ws://127.0.0.1:{port}/engine"), "tok", stop.clone());

    // 1) rejected handshake (wrong token from the bridge's point of view): engine keeps retrying
    let _rejected = accept(&l, Some(401));
    // 2) accepted
    let mut a = accept(&l, None);
    let h1 = read_json(&mut a.ws);
    assert_eq!(h1["method"], "engine.hello");
    call(&mut a.ws, 1, "sim.step", json!({"ticks": 3}));
    // 3) bridge goes away (e.g. gv-mcp restarted)
    a.ws.close(None).ok();
    drop(a);
    let mut b = accept(&l, None);
    let h2 = read_json(&mut b.ws);
    assert_eq!(h2["method"], "engine.hello");
    assert_eq!(h2["params"]["instance"], h1["params"]["instance"], "same process, same instance id");
    let st = call(&mut b.ws, 7, "sim.status", json!({}));
    assert!(st["result"]["tick"].as_u64().unwrap() >= 3, "state survives the reconnect");
    stop.store(true, Ordering::Release);
    let stats = eng.join().unwrap();
    assert_eq!(stats.connects, 2);
}

/// Request round trip through a real socket with the engine idling in `pump_until`
/// (the same path gv-mcp uses, minus MCP/stdio). Numbers go to docs/systems/control.md.
#[test]
fn request_round_trip_latency() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let eng = engine(format!("ws://127.0.0.1:{port}/engine"), "t", stop.clone());
    let mut a = accept(&l, None);
    read_json(&mut a.ws);
    let mut samples = Vec::new();
    for i in 0..400u64 {
        let t0 = Instant::now();
        let r = call(&mut a.ws, 100 + i, "sim.status", json!({}));
        samples.push(t0.elapsed().as_secs_f64() * 1000.0);
        assert!(r.get("result").is_some());
    }
    samples.sort_by(f64::total_cmp);
    let pct = |p: f64| samples[((samples.len() - 1) as f64 * p) as usize];
    eprintln!(
        "ws round trip over {} requests: p50 {:.3} ms, p95 {:.3} ms, p99 {:.3} ms, max {:.3} ms",
        samples.len(),
        pct(0.5),
        pct(0.95),
        pct(0.99),
        samples[samples.len() - 1]
    );
    assert!(pct(0.5) < 20.0, "p50 should be well under a frame");
    stop.store(true, Ordering::Release);
    eng.join().unwrap();
}
