//! Bundle downloads (native): the built-in HTTP/1.1 client against an in-test server
//! (lengths, chunked bodies, redirects, size caps, slow servers, bad statuses), `#sha256=` pins,
//! and `bundle.download`: the loading gate holds while it is in flight, the bundle mounts between
//! ticks, failures release the gate and reply with hints. No real network.
#![cfg(not(target_os = "emscripten"))]
mod common;
use common::*;
use gv_assets::{
    AssetPath, Assets, LoadState,
    bundle::{self, net::native::fetch, net::split_url},
};
use gv_core::{ApiError, App, Reply, ReplyToken, json};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::Arc,
    time::{Duration, Instant},
};

enum Resp {
    Ok(Vec<u8>),
    Chunked(Vec<u8>),
    /// No Content-Length: the body ends when the connection closes.
    Close(Vec<u8>),
    Redirect(&'static str),
    Status(u16),
    /// Headers, then nothing for this long.
    Stall(Duration),
    /// Sends a gzip Content-Encoding header.
    Gzip,
    /// Wait, then send the body.
    Slow(Duration, Vec<u8>),
    /// These bytes as the whole response.
    Raw(Vec<u8>),
}

type Routes = Arc<dyn Fn(&str) -> Resp + Send + Sync>;

/// Serve `routes` on 127.0.0.1:<random>; returns `http://127.0.0.1:<port>`.
fn serve(routes: Routes) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(s) = s else { continue };
            let routes = routes.clone();
            std::thread::spawn(move || handle(s, &*routes));
        }
    });
    base
}

fn handle(mut s: TcpStream, routes: &(dyn Fn(&str) -> Resp + Send + Sync)) {
    let mut req = Vec::new();
    let mut buf = [0u8; 1024];
    while !req.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => req.extend(&buf[..n]),
        }
    }
    let head = String::from_utf8_lossy(&req).to_string();
    assert!(head.contains("Accept-Encoding: identity"), "{head}");
    assert!(!head.to_ascii_lowercase().contains("cookie"), "{head}");
    let path = head.split(' ').nth(1).unwrap_or("/").to_string();
    let _ = match routes(&path) {
        Resp::Ok(b) => {
            s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", b.len()).as_bytes()).and_then(|_| s.write_all(&b))
        }
        Resp::Chunked(b) => {
            let mut out = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
            for c in b.chunks(7) {
                out.extend(format!("{:x};ext=1\r\n", c.len()).as_bytes());
                out.extend(c);
                out.extend(b"\r\n");
            }
            out.extend(b"0\r\nX-Trailer: 1\r\n\r\n");
            s.write_all(&out)
        }
        Resp::Close(b) => s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").and_then(|_| s.write_all(&b)),
        Resp::Redirect(to) => s.write_all(format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\n\r\n").as_bytes()),
        Resp::Status(c) => s.write_all(format!("HTTP/1.1 {c} Nope\r\nContent-Length: 4\r\n\r\nnope").as_bytes()),
        Resp::Stall(d) => {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nab");
            std::thread::sleep(d);
            Ok(())
        }
        Resp::Gzip => s.write_all(b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 2\r\n\r\nxx"),
        Resp::Slow(d, b) => {
            std::thread::sleep(d);
            s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", b.len()).as_bytes()).and_then(|_| s.write_all(&b))
        }
        Resp::Raw(b) => s.write_all(&b),
    };
}

fn wav() -> Vec<u8> {
    let mut w = b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x44\xac\0\0\x88\x58\x01\0\x02\0\x10\0data\0\0\0\0".to_vec();
    w.extend([0u8; 8]);
    w
}
fn machine() -> Vec<u8> {
    let mut f = BTreeMap::new();
    f.insert(
        "/package.toml".to_string(),
        b"[package]\nid = \"machine\"\nversion = \"1.0.0\"\n[scripts]\nmain = \"scripts/main.lua\"\n".to_vec(),
    );
    f.insert("/scripts/main.lua".into(), b"api = {}\nfunction api.ping() return 'pong' end\n".to_vec());
    f.insert("/sounds/tick.wav".into(), wav());
    f.insert("/README.md".into(), b"# Machine\n".to_vec());
    bundle::pack(&f).unwrap()
}

fn check(e: &ApiError) -> &str {
    e.data.get("check").and_then(Value::as_str).unwrap_or("")
}
fn berr(e: bundle::BundleError) -> &'static str {
    e.check
}

#[test]
fn http_client_handles_lengths_chunks_redirects_and_caps() {
    let body: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
    let b2 = body.clone();
    let base = serve(Arc::new(move |p: &str| match p {
        "/len" => Resp::Ok(b2.clone()),
        "/chunked" => Resp::Chunked(b2.clone()),
        "/close" => Resp::Close(b2.clone()),
        "/dir/rel" => Resp::Redirect("../len"),
        "/abs" => Resp::Redirect("/chunked"),
        "/loop" => Resp::Redirect("/loop"),
        "/to_file" => Resp::Redirect("file:///etc/passwd"),
        "/to_ftp" => Resp::Redirect("ftp://127.0.0.1/x.gvpk"),
        "/to_creds" => Resp::Redirect("http://user:pw@127.0.0.1/x.gvpk"),
        "/missing" => Resp::Status(404),
        "/forbidden" => Resp::Status(403),
        "/boom" => Resp::Status(500),
        "/stall" => Resp::Stall(Duration::from_secs(3)),
        "/gzip" => Resp::Gzip,
        // Review: a bare LF in Location reached the next request line (request injection).
        "/lf_location" => Resp::Raw(b"HTTP/1.1 302 Found\r\nLocation: /len\nDELETE /x HTTP/1.1\r\nContent-Length: 0\r\n\r\n".to_vec()),
        // Review: a chunk size near u64::MAX wrapped the size check (release) or panicked (debug).
        "/huge_chunk" => Resp::Raw(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nx\r\nFFFFFFFFFFFFFFFF\r\n".to_vec()),
        _ => Resp::Status(404),
    }));
    let get = |p: &str, max: u64, t: f64| fetch(&format!("{base}{p}"), max, t);
    assert_eq!(get("/len", 1 << 20, 5.0).unwrap(), body);
    assert_eq!(get("/chunked", 1 << 20, 5.0).unwrap(), body);
    assert_eq!(get("/close", 1 << 20, 5.0).unwrap(), body);
    assert_eq!(get("/dir/rel", 1 << 20, 5.0).unwrap(), body, "relative redirect");
    assert_eq!(get("/abs", 1 << 20, 5.0).unwrap(), body);
    let e = get("/loop", 1 << 20, 5.0).unwrap_err();
    assert!(e.message.contains("redirects"), "{e}");
    // A redirect never leaves http(s) or carries credentials (review: a server must not turn a
    // download into a local file read).
    for p in ["/to_file", "/to_ftp", "/to_creds", "/lf_location"] {
        assert_eq!(berr(get(p, 1 << 20, 5.0).unwrap_err()), "url", "{p}");
    }
    assert_eq!(berr(get("/huge_chunk", 1 << 20, 5.0).unwrap_err()), "too_large");
    let e = get("/missing", 1 << 20, 5.0).unwrap_err();
    assert_eq!((e.check, e.data["status"].clone()), ("network", json!(404)));
    assert!(e.hint.contains("URL"), "{e}");
    assert!(get("/forbidden", 1 << 20, 5.0).unwrap_err().hint.contains("credentials"));
    assert_eq!(get("/boom", 1 << 20, 5.0).unwrap_err().data["status"], 500);
    // Size caps: by Content-Length before reading, while reading otherwise.
    for p in ["/len", "/chunked", "/close"] {
        assert_eq!(berr(get(p, 4000, 5.0).unwrap_err()), "too_large", "{p}");
    }
    let t0 = Instant::now();
    assert_eq!(berr(get("/stall", 1 << 20, 0.5).unwrap_err()), "timeout");
    assert!(t0.elapsed() < Duration::from_secs(2), "the deadline covers the whole transfer");
    assert!(get("/gzip", 1 << 20, 5.0).unwrap_err().message.contains("gzip"));
    // Nothing listening.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let e = fetch(&format!("http://127.0.0.1:{port}/x.gvpk"), 100, 5.0).unwrap_err();
    assert!(e.hint.contains("nothing listens"), "{e}");
}

#[test]
fn urls_are_checked_before_anything_is_fetched() {
    let h = "a".repeat(64);
    assert_eq!(split_url(&format!("http://h/x.gvpk#sha256={h}")).unwrap(), ("http://h/x.gvpk".to_string(), Some(h.clone())));
    assert_eq!(split_url("https://h/x.gvpk").unwrap().1, None);
    for bad in [
        "ftp://h/x.gvpk",
        "file:///etc/passwd",
        "x.gvpk",
        "/abs/x.gvpk",
        "http://h/x.gvpk#md5=1",
        "http://h/a b.gvpk",
        "http://h/x#sha256=12",
    ] {
        assert!(split_url(bad).is_err(), "{bad}");
    }
    assert!(split_url("x.gvpk").unwrap_err().hint.contains("bundle.import"));
}

/// https goes through the system curl (when it exists): a refused connection is a network error.
#[test]
fn https_uses_curl() {
    if std::process::Command::new("curl").arg("--version").output().is_err() {
        eprintln!("no curl on PATH: skipped");
        return;
    }
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let e = fetch(&format!("https://127.0.0.1:{port}/x.gvpk"), 100, 5.0).unwrap_err();
    assert_eq!(e.check, "network", "{e}");
}

/// Dispatch a deferred method; return its token.
fn deferred(app: &mut App, method: &str, params: Value) -> Result<ReplyToken, ApiError> {
    match app.dispatch(method, params, true) {
        Reply::Deferred(t) => Ok(t),
        Reply::Now(r) => Err(r.expect_err("deferred methods reply later")),
    }
}

/// Pump frames until `tok` is answered; return the reply and how many frames held the gate.
fn wait_reply(app: &mut App, tok: ReplyToken) -> (Result<Value, ApiError>, usize) {
    let t0 = Instant::now();
    let mut gated = 0;
    loop {
        if gv_assets::sim_pending(app) > 0 {
            gated += 1;
        }
        gv_assets::pump(app);
        if let Some((_, r)) = app.api.take_completed().into_iter().find(|(t, _)| *t == tok) {
            return (r, gated);
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "no reply");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn bundle_download_holds_the_gate_and_mounts_between_ticks() {
    let bytes = machine();
    let sha = bundle::sha256_hex(&bytes);
    let b2 = bytes.clone();
    let base = serve(Arc::new(move |p: &str| match p {
        "/machine.gvpk" => Resp::Slow(Duration::from_millis(300), b2.clone()),
        "/fast.gvpk" => Resp::Ok(b2.clone()),
        "/garbage.gvpk" => Resp::Ok(b"not a bundle".to_vec()),
        _ => Resp::Status(404),
    }));
    let mut app = app_with(vec![repo_packages()]);
    settle(&mut app);
    let tok =
        deferred(&mut app, "bundle.download", json!({"url": format!("{base}/machine.gvpk#sha256={sha}"), "load_mod": false})).unwrap();
    assert!(gv_assets::sim_pending(&app) > 0, "the gate closes at once");
    let listed = app.call("bundle.list", json!({})).unwrap();
    assert_eq!(listed["downloads"].as_array().unwrap().len(), 1, "{listed}");
    let (r, gated) = wait_reply(&mut app, tok);
    let r = r.unwrap();
    assert!(gated > 3, "ticks were held while the server was slow ({gated} frames)");
    assert_eq!((r["status"].clone(), r["sha256"].clone()), (json!("installed"), json!(sha)));
    assert_eq!(gv_assets::sim_pending(&app), 0);
    let st = app.world.runtime::<Assets>().unwrap();
    assert_eq!(st.state(AssetPath::parse("machine:/scripts/main.lua").unwrap().id()), LoadState::Ready);
    drop(st);

    // Failures release the gate and say why.
    let cases = [
        (format!("{base}/fast.gvpk#sha256={}", "0".repeat(64)), "sha256"),
        (format!("{base}/garbage.gvpk"), "format"),
        (format!("{base}/nope.gvpk"), "network"),
    ];
    for (url, want) in cases {
        let tok = deferred(&mut app, "bundle.download", json!({"url": url, "replace": true})).unwrap();
        let (r, _) = wait_reply(&mut app, tok);
        let e = r.unwrap_err();
        assert_eq!(check(&e), want, "{url}: {e}");
        assert!(e.hint_text().is_some(), "{e}");
        assert_eq!(gv_assets::sim_pending(&app), 0, "{url}");
    }
    // Bad parameters are refused right away (no reply token).
    let e = deferred(&mut app, "bundle.download", json!({"url": "ftp://x/y.gvpk"})).unwrap_err();
    assert_eq!(check(&e), "url");
    let e = deferred(&mut app, "bundle.download", json!({"url": format!("{base}/fast.gvpk"), "timeout_s": 0})).unwrap_err();
    assert!(e.message.contains("timeout_s"));
    let e = app.call("bundle.download", json!({"url": format!("{base}/fast.gvpk")})).unwrap_err();
    assert!(e.message.contains("asynchronously"), "not from rpc.batch / Lua: {e}");
    let l = app.call("bundle.list", json!({})).unwrap();
    assert_eq!(l["downloads"], json!([]));
    assert!(l["failures_total"].as_u64().unwrap() >= 3);
}

fn bundle_bytes(id: &str, deps: &str) -> Vec<u8> {
    let mut f = BTreeMap::new();
    f.insert("/package.toml".to_string(), format!("[package]\nid = \"{id}\"\nversion = \"1.0.0\"\n{deps}").into_bytes());
    f.insert("/README.md".into(), format!("# {id}\n").into_bytes());
    bundle::pack(&f).unwrap()
}

/// Review: downloads in flight together installed in the order they finished, so a dependent
/// that arrived first failed ("missing dependency") on one run and not on the next. They now
/// install in the order they started.
#[test]
fn downloads_install_in_the_order_they_started() {
    let base_b = bundle_bytes("base", "");
    let top_b = bundle_bytes("top", "[dependencies]\nbase = \">=1.0\"\n");
    let base = serve(Arc::new(move |p: &str| match p {
        "/base.gvpk" => Resp::Slow(Duration::from_millis(400), base_b.clone()),
        "/top.gvpk" => Resp::Ok(top_b.clone()),
        _ => Resp::Status(404),
    }));
    let mut app = app_with(vec![repo_packages()]);
    settle(&mut app);
    let t_base = deferred(&mut app, "bundle.download", json!({"url": format!("{base}/base.gvpk")})).unwrap();
    let t_top = deferred(&mut app, "bundle.download", json!({"url": format!("{base}/top.gvpk")})).unwrap();
    let t0 = Instant::now();
    let mut replies = BTreeMap::new();
    let mut top_waited = false;
    while replies.len() < 2 {
        gv_assets::pump(&mut app);
        for (t, r) in app.api.take_completed() {
            replies.insert(
                if t == t_base {
                    "base"
                } else if t == t_top {
                    "top"
                } else {
                    "?"
                },
                r,
            );
        }
        if replies.is_empty() && t0.elapsed() > Duration::from_millis(150) {
            top_waited = true; // top is done by now; it waits for base
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "no replies");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(top_waited, "the fast download waited for the slow one started before it");
    assert_eq!(replies["base"].as_ref().unwrap()["status"], "installed");
    assert_eq!(replies["top"].as_ref().unwrap()["status"], "installed", "{:?}", replies["top"]);
    assert_eq!(gv_assets::sim_pending(&app), 0);
}
