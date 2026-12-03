//! `engine_launch` / `engine_stop`: start engines that dial back into this bridge.
//!
//! Native modes run `cargo run -p gravivarg -- --mode=<m> --control=<url>` (or a prebuilt
//! binary from `bin` / `$GV_ENGINE_BIN`) in the project root. The token travels in the
//! `GV_CONTROL_TOKEN` environment variable (not argv, which other local users can read).
//! stdout is discarded, stderr goes to `<state>/logs/<id>.log` (state = `.gravivarg` by default).
//!
//! Web runs `cargo xtask web --serve --port N` (build + static server, log in
//! `<state>/logs/<id>-web.log`, output in `<state>/web/<id>`), then Chrome with an isolated profile on
//! `http://127.0.0.1:N/index.html?control=<url>&control-token=<token>&<args>`; the page shell maps
//! `?k=v` to `--k=v` engine arguments. Chrome's stderr (including console lines) goes to the
//! engine log.
//!
//! The launch id is part of the control URL path (`/engine/<id>[/paused]`), so the bridge can
//! match the connection to this launch whatever process tree `cargo` or Chrome builds.
use crate::{
    bridge::{Bridge, EngineState, Launch},
    util::{self, codes, err, with},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

/// How to run the engine.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Simulation only: no window, no GPU (fastest; deterministic tests).
    Nogpu,
    /// Renders offscreen (screenshots work), no window.
    Headless,
    /// A normal desktop window.
    Windowed,
    /// The wasm build in (headless) Chrome.
    Web,
    /// The wasm build under node, simulation only (like nogpu): native-vs-wasm determinism checks
    /// without a browser.
    Node,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Nogpu => "nogpu",
            Mode::Headless => "headless",
            Mode::Windowed => "windowed",
            Mode::Web => "web",
            Mode::Node => "node",
        }
    }
    /// Agents step headless engines explicitly; interactive ones run in real time.
    pub fn default_paused(self) -> bool {
        matches!(self, Mode::Nogpu | Mode::Headless | Mode::Node)
    }
}

pub struct Request {
    pub mode: Mode,
    pub args: Vec<String>,
    pub release: bool,
    pub paused: Option<bool>,
    pub bin: Option<String>,
    pub visible: bool,
    pub timeout: Duration,
}

fn launch_failed(msg: impl Into<String>, hint: impl Into<String>) -> Value {
    err(codes::LAUNCH_FAILED, msg, hint)
}

/// Start an engine and wait until it connects (or fails, or the timeout passes).
pub async fn launch(b: &Arc<Bridge>, r: Request) -> Result<Value, Value> {
    if r.mode == Mode::Web && r.bin.is_some() {
        return Err(err(codes::BAD_ARGS, "bin is for native modes", "web builds come from `cargo xtask web`; omit bin"));
    }
    if let Some(a) = r.args.iter().find(|a| a.starts_with("--control")) {
        return Err(err(
            codes::BAD_ARGS,
            format!("'{a}' is set by engine_launch"),
            "remove --control* from args; the bridge passes its own URL and token",
        ));
    }
    let paused = r.paused.unwrap_or(r.mode.default_paused());
    let logs_dir = b.state.join("logs");
    std::fs::create_dir_all(&logs_dir).map_err(|e| {
        launch_failed(format!("cannot create {}: {e}", logs_dir.display()), "check that the project root is writable (gv-mcp --root)")
    })?;
    let id = b.new_launch(Launch::new(r.mode.name(), String::new(), PathBuf::new(), paused));
    let log = logs_dir.join(format!("{id}.log"));
    b.with_launch(&id, |l| l.log = log.clone());
    let url = format!("{}/{id}{}", b.engine_url(), if paused { "/paused" } else { "" });
    let t0 = tokio::time::Instant::now();
    let started = match r.mode {
        Mode::Web => start_web(b, &id, &r, &url, &log).await,
        Mode::Node => start_node(b, &id, &r, &url, &log),
        _ => start_native(b, &id, &r, &url, &log),
    };
    if let Err(e) = started {
        b.kill_launch(&id, EngineState::Failed);
        b.set_state(&id, EngineState::Failed, Some(e["message"].as_str().unwrap_or("launch failed").to_string()));
        return Err(e);
    }
    let left = r.timeout.saturating_sub(t0.elapsed());
    wait_ready(b, &id, left).await
}

fn start_native(b: &Arc<Bridge>, id: &str, r: &Request, url: &str, log: &Path) -> Result<(), Value> {
    let bin = r.bin.clone().or_else(|| std::env::var("GV_ENGINE_BIN").ok().filter(|s| !s.is_empty()));
    let (program, mut argv): (PathBuf, Vec<String>) = match bin {
        Some(bin) => {
            let p = b.root.join(&bin);
            if !p.is_file() {
                return Err(launch_failed(
                    format!("no engine binary at {}", p.display()),
                    "build it first (e.g. cargo build -p gravivarg), fix the path (relative to the project root), or omit bin to use cargo run",
                ));
            }
            (p, Vec::new())
        }
        None => {
            let mut a = vec!["run".to_string(), "-p".into(), "gravivarg".into()];
            if r.release {
                a.push("--release".into());
            }
            a.push("--".into());
            (cargo(), a)
        }
    };
    argv.push(format!("--mode={}", r.mode.name()));
    argv.push(format!("--control={url}"));
    argv.extend(r.args.iter().cloned());
    let shown = format!("{} {}", program.display(), argv.join(" "));
    let file = std::fs::File::create(log)
        .map_err(|e| launch_failed(format!("cannot create {}: {e}", log.display()), "check permissions of .gravivarg/logs"))?;
    let mut cmd = Command::new(&program);
    cmd.args(&argv)
        .current_dir(&b.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(file))
        .env_remove("GV_CONTROL_URL")
        .env("GV_CONTROL_TOKEN", &b.token)
        .env("GV_CONTROL_PARENT_PID", std::process::id().to_string())
        .kill_on_drop(true);
    if std::env::var_os("RUST_BACKTRACE").is_none() {
        cmd.env("RUST_BACKTRACE", "1");
    }
    let child = cmd.spawn().map_err(|e| {
        launch_failed(
            format!("cannot start {}: {e}", program.display()),
            "is cargo on PATH for gv-mcp? (.mcp.json runs it from the project root)",
        )
    })?;
    b.with_launch(id, |l| l.command = shown);
    b.adopt_child(id, "engine", child);
    Ok(())
}

fn cargo() -> PathBuf {
    std::env::var_os("CARGO").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("cargo"))
}

/// The wasm target the web and node builds use.
pub const WASM_TARGET: &str = "wasm32-unknown-emscripten";

/// `<target dir>/wasm32-unknown-emscripten/<debug|release>/gravivarg.js` (`$CARGO_TARGET_DIR`,
/// relative to the project root, else `<root>/target`).
fn node_engine_js(root: &Path, release: bool) -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("target"));
    root.join(target).join(WASM_TARGET).join(if release { "release" } else { "debug" }).join("gravivarg.js")
}

/// `node <js> --mode=nogpu --control=<url> --control-token=<t> <args>` in the project root.
///
/// Under node the wasm engine mounts the working directory (NODEFS) and reads `packages/` like the
/// native binary. Emscripten does not expose node's environment to the program, so the token goes
/// in argv here (unlike native launches): visible to local `ps`, valid only for this bridge.
fn node_command(r: &Request, js: &Path, url: &str, token: &str) -> (PathBuf, Vec<String>) {
    let node = std::env::var_os("GV_NODE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("node"));
    let mut argv =
        vec![js.display().to_string(), "--mode=nogpu".to_string(), format!("--control={url}"), format!("--control-token={token}")];
    argv.extend(r.args.iter().filter(|a| !a.starts_with("--mode")).cloned());
    (node, argv)
}

fn spawn_node(b: &Arc<Bridge>, id: &str, r: &Request, js: &Path, url: &str, log: &Path) -> Result<(), Value> {
    let (node, argv) = node_command(r, js, url, &b.token);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| launch_failed(format!("cannot open {}: {e}", log.display()), "check permissions of .gravivarg/logs"))?;
    let child = Command::new(&node)
        .args(&argv)
        .current_dir(&b.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(file))
        .env_remove("GV_CONTROL_URL")
        .env("GV_CONTROL_TOKEN", &b.token)
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            launch_failed(format!("cannot start {}: {e}", node.display()), "install node >= 22 (WebSocket) or set GV_NODE=/path/to/node")
        })?;
    let shown = format!("{} {}", node.display(), argv.join(" ")).replace(&b.token, "<token>");
    b.with_launch(id, |l| l.command = shown);
    b.adopt_child(id, "engine", child);
    Ok(())
}

/// Node: run a prebuilt `bin` (.js), or `cargo build --target wasm32-unknown-emscripten -p
/// gravivarg` first (output in the engine log) and then node, without blocking the tool call:
/// `wait_ready` reports the build failure, the connection or the timeout like a native launch.
fn start_node(b: &Arc<Bridge>, id: &str, r: &Request, url: &str, log: &Path) -> Result<(), Value> {
    std::fs::File::create(log)
        .map_err(|e| launch_failed(format!("cannot create {}: {e}", log.display()), "check permissions of .gravivarg/logs"))?;
    if let Some(bin) = &r.bin {
        let js = b.root.join(bin);
        if !js.is_file() {
            return Err(launch_failed(
                format!("no wasm engine at {}", js.display()),
                "build it first (cargo build -p gravivarg --target wasm32-unknown-emscripten), fix the path (relative to the project root), or omit bin to build it",
            ));
        }
        return spawn_node(b, id, r, &js, url, log);
    }
    let mut argv: Vec<String> = ["build", "-p", "gravivarg", "--target", WASM_TARGET].iter().map(|s| s.to_string()).collect();
    if r.release {
        argv.push("--release".into());
    }
    let file = std::fs::OpenOptions::new()
        .append(true)
        .open(log)
        .map_err(|e| launch_failed(format!("cannot open {}: {e}", log.display()), "check permissions of .gravivarg/logs"))?;
    let build = Command::new(cargo())
        .args(&argv)
        .current_dir(&b.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(file))
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| launch_failed(format!("cannot run cargo build: {e}"), "is cargo on PATH for gv-mcp?"))?;
    b.with_launch(id, |l| l.command = format!("cargo {}", argv.join(" ")));
    let built = b.adopt_child(id, "build", build);
    let (b, id, url, log) = (b.clone(), id.to_string(), url.to_string(), log.to_path_buf());
    let js = node_engine_js(&b.root, r.release);
    let req =
        Request { mode: r.mode, args: r.args.clone(), release: r.release, paused: r.paused, bin: None, visible: false, timeout: r.timeout };
    tokio::spawn(async move {
        let ok = built.await.unwrap_or(false);
        // engine_stop during the build, or a timeout that gave up: do not start node any more
        if b.engine_state(&id).is_none_or(|(st, _, _)| st != EngineState::Launching) {
            return;
        }
        let r = if !ok {
            Err(launch_failed(
                "the wasm build failed",
                "fix the compile error in log_tail; cargo build -p gravivarg --target wasm32-unknown-emscripten reproduces it",
            ))
        } else if !js.is_file() {
            Err(launch_failed(
                format!("the wasm build produced no {}", js.display()),
                "check CARGO_TARGET_DIR; or pass bin with the path of gravivarg.js",
            ))
        } else {
            spawn_node(&b, &id, &req, &js, &url, &log)
        };
        if let Err(e) = r {
            b.set_state(&id, EngineState::Failed, Some(e["message"].as_str().unwrap_or("launch failed").to_string()));
        }
    });
    Ok(())
}

/// Ask the OS for a free loopback port (tiny race window until the server binds it).
fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

async fn http_ok(port: u16) -> bool {
    let Ok(Ok(mut s)) = tokio::time::timeout(Duration::from_millis(500), tokio::net::TcpStream::connect(("127.0.0.1", port))).await else {
        return false;
    };
    if s.write_all(b"HEAD /index.html HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n").await.is_err() {
        return false;
    }
    let mut buf = [0u8; 64];
    match tokio::time::timeout(Duration::from_millis(1000), s.read(&mut buf)).await {
        Ok(Ok(n)) => std::str::from_utf8(&buf[..n]).is_ok_and(|t| t.starts_with("HTTP/1.") && t.contains(" 200")),
        _ => false,
    }
}

/// `--k=v` → `k=v`, `--flag` → `flag` (the page shell maps them back).
pub fn page_query(control_url: &str, token: &str, args: &[String]) -> String {
    let mut q = vec![format!("control={}", util::url_encode(control_url)), format!("control-token={}", util::url_encode(token))];
    for a in args {
        let a = a.trim_start_matches('-');
        match a.split_once('=') {
            Some((k, v)) => q.push(format!("{}={}", util::url_encode(k), util::url_encode(v))),
            None if !a.is_empty() => q.push(util::url_encode(a)),
            None => {}
        }
    }
    q.join("&")
}

pub fn find_chrome() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("GV_CHROME").map(PathBuf::from) {
        return Some(p);
    }
    let mac = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
    ];
    if let Some(p) = mac.iter().map(PathBuf::from).find(|p| p.is_file()) {
        return Some(p);
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for name in ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "chrome"] {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

async fn start_web(b: &Arc<Bridge>, id: &str, r: &Request, url: &str, log: &Path) -> Result<(), Value> {
    let chrome = find_chrome().ok_or_else(|| {
        launch_failed(
            "Chrome not found",
            "install Google Chrome or set GV_CHROME=/path/to/chrome for gv-mcp (cargo xtask bootstrap checks this)",
        )
    })?;
    let port = free_port().map_err(|e| launch_failed(format!("no free port: {e}"), "retry"))?;
    let web_log = b.state.join(format!("logs/{id}-web.log"));
    let wf = std::fs::File::create(&web_log)
        .map_err(|e| launch_failed(format!("cannot create {}: {e}", web_log.display()), "check permissions"))?;
    let wf2 = wf.try_clone().map_err(|e| launch_failed(format!("log file: {e}"), "retry"))?;
    let mut argv: Vec<String> = ["xtask", "web", "--serve", "--port"].iter().map(|s| s.to_string()).collect();
    argv.push(port.to_string());
    argv.push("--profile".into());
    argv.push(if r.release { "web-size" } else { "web-dev" }.into());
    // own dist dir per launch: a second web engine must not rebuild the files the first serves
    argv.push("--dist".into());
    argv.push(b.state.join(format!("web/{id}")).display().to_string());
    // Test hook: e.g. GV_WEB_XTASK_ARGS="--package gv_control --example echo_engine".
    if let Ok(extra) = std::env::var("GV_WEB_XTASK_ARGS") {
        argv.extend(extra.split_whitespace().map(str::to_string));
    }
    let server = Command::new(cargo())
        .args(&argv)
        .current_dir(&b.root)
        .stdin(Stdio::piped()) // with GV_EXIT_ON_STDIN_EOF the server exits when gv-mcp goes away
        .env("GV_EXIT_ON_STDIN_EOF", "1")
        .env("GV_STATE_DIR", &b.state)
        .stdout(Stdio::from(wf))
        .stderr(Stdio::from(wf2))
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| launch_failed(format!("cannot run cargo xtask web: {e}"), "is cargo on PATH for gv-mcp?"))?;
    b.with_launch(id, |l| {
        l.extra_logs.push(web_log.clone());
        l.command = format!("cargo {}", argv.join(" "));
    });
    b.adopt_child(id, "server", server);

    // Wait for the build + server (a cold wasm build can take minutes).
    let deadline = tokio::time::Instant::now() + r.timeout;
    loop {
        if http_ok(port).await {
            break;
        }
        if b.engine_state(id).is_none_or(|(_, alive, _)| alive == 0) {
            return Err(with(
                with(
                    launch_failed(
                        "the web build or server exited before serving",
                        "fix the error in log_tail and launch again (cargo xtask web builds it by hand)",
                    ),
                    "log_tail",
                    json!(util::tail_lines(&web_log, 40)),
                ),
                "events",
                json!(b.events_for(id)),
            ));
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(with(
                err(
                    codes::TIMEOUT,
                    format!("web server did not come up on port {port}"),
                    "raise timeout_s for a cold wasm build; logs {source:\"stderr\"} shows progress",
                ),
                "log_tail",
                json!(util::tail_lines(&web_log, 20)),
            ));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let page = format!("http://127.0.0.1:{port}/index.html?{}", page_query(url, &b.token, &r.args));
    let profile = b.state.join(format!("chrome/{id}"));
    let _ = std::fs::remove_dir_all(&profile);
    let _ = std::fs::create_dir_all(&profile);
    let file =
        std::fs::File::create(log).map_err(|e| launch_failed(format!("cannot create {}: {e}", log.display()), "check permissions"))?;
    let mut flags: Vec<String> = vec![
        format!("--user-data-dir={}", profile.display()),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-extensions".into(),
        "--disable-background-networking".into(),
        "--disable-component-update".into(),
        "--disable-sync".into(),
        "--disable-default-apps".into(),
        "--no-pings".into(),
        // keep rAF and timers running while hidden/headless
        "--disable-background-timer-throttling".into(),
        "--disable-renderer-backgrounding".into(),
        "--disable-backgrounding-occluded-windows".into(),
        "--autoplay-policy=no-user-gesture-required".into(),
        "--enable-logging=stderr".into(),
        "--v=0".into(),
        "--window-size=1280,720".into(),
    ];
    if !r.visible {
        flags.insert(0, "--headless=new".into());
    }
    flags.push(page.clone());
    let browser = Command::new(&chrome)
        .args(&flags)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(file))
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            launch_failed(format!("cannot start {}: {e}", chrome.display()), "set GV_CHROME to a working Chrome/Chromium binary")
        })?;
    let shown_page = page.replace(&b.token, "<token>");
    b.with_launch(id, |l| l.page_url = Some(shown_page));
    b.adopt_child(id, "browser", browser);
    Ok(())
}

/// Wait for the launched engine to connect, then for its content to boot (`engine.wait_ready`:
/// packages mounted, start scene and critical assets loaded), so `sim.step` works as soon as
/// the launch returns. Reports build/start failures with the log tail.
async fn wait_ready(b: &Arc<Bridge>, id: &str, timeout: Duration) -> Result<Value, Value> {
    let t0 = tokio::time::Instant::now();
    let want = id.to_string();
    b.wait_until(timeout, |engines| {
        engines.iter().find(|e| e.id == want).filter(|e| e.state != EngineState::Launching).map(|e| e.id.clone())
    })
    .await;
    let (state, _, exit) = b.engine_state(id).unwrap_or((EngineState::Failed, 0, None));
    let logs = b.log_files(id);
    let log_rel: Vec<String> = logs.iter().map(|p| b.show(p)).collect();
    match state {
        EngineState::Connected => {
            // Engines without content gates (e.g. the echo engine) do not have engine.wait_ready.
            let left = timeout.saturating_sub(t0.elapsed()).max(Duration::from_secs(5));
            let wait = json!({"timeout_s": left.as_secs_f64().clamp(1.0, 3600.0)});
            let content = match b.call(Some(id), "engine.wait_ready", wait, left + Duration::from_secs(5)).await {
                Ok((_, v)) => Some(v),
                Err(e) if e["code"] == codes::METHOD_NOT_FOUND => None,
                Err(e) => {
                    let status = b.call(Some(id), "sim.status", json!({}), Duration::from_secs(10)).await.ok().map(|(_, v)| v);
                    return Ok(json!({
                        "engine": b.summary(id),
                        "ready": false,
                        "state": "loading",
                        "content": e,
                        "status": status,
                        "logs": log_rel,
                        "hint": "connected, but content is still loading (sim.step is refused until it is done); call engine.wait_ready again, log.tail shows asset errors",
                    }));
                }
            };
            let status = b.call(Some(id), "sim.status", json!({}), Duration::from_secs(10)).await.ok().map(|(_, v)| v);
            Ok(json!({"engine": b.summary(id), "status": status, "content": content, "logs": log_rel}))
        }
        EngineState::Launching => Ok(json!({
            "engine": id,
            "ready": false,
            "state": "launching",
            "logs": log_rel,
            "hint": "still building or starting; engine_attach {\"timeout_s\": 300} waits for it; logs {\"source\": \"stderr\"} shows progress",
        })),
        st => {
            let tail: Vec<String> = logs.iter().flat_map(|p| util::tail_lines(p, 30)).collect();
            Err(with(
                with(
                    launch_failed(
                        format!("engine {id} {} before connecting: {}", st.name(), exit.as_deref().unwrap_or("no exit status")),
                        "fix the error shown in log_tail (build error? unsupported argument?) and launch again",
                    ),
                    "log_tail",
                    json!(tail),
                ),
                "logs",
                json!(log_rel),
            ))
        }
    }
}

/// Stop one engine: `control.quit` first (clean exit), then kill launched processes.
pub async fn stop(b: &Arc<Bridge>, id: &str) -> Value {
    let launched = b.launched(id);
    let mut quit = false;
    if b.is_connected(id) {
        quit = b.call(Some(id), "control.quit", json!({}), Duration::from_secs(2)).await.is_ok();
    }
    // Give the process a moment to exit on its own (flushes logs, closes the socket cleanly).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(if quit { 3 } else { 0 });
    while tokio::time::Instant::now() < deadline {
        let done = match b.engine_state(id) {
            Some((st, alive, _)) => {
                if launched {
                    // web: the browser does not exit on control.quit; stop waiting once the page disconnected
                    alive == 0 || (st != EngineState::Connected && b.launch_mode(id).as_deref() == Some("web"))
                } else {
                    !b.is_connected(id)
                }
            }
            None => true,
        };
        if done {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let alive = b.engine_state(id).map_or(0, |(_, alive, _)| alive);
    let killed = launched && b.kill_launch(id, EngineState::Stopped) && alive > 0;
    if !launched {
        b.set_state(id, EngineState::Stopped, None);
    }
    let (_, _, exit) = b.engine_state(id).unwrap_or((EngineState::Stopped, 0, None));
    json!({"engine": id, "stopped": true, "quit": quit, "killed": killed, "exit": exit})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_query_maps_args() {
        let q = page_query("ws://127.0.0.1:1/engine/e2", "tok", &["--scene=a b.json".into(), "--fast".into(), "x=1".into()]);
        assert_eq!(q, "control=ws://127.0.0.1:1/engine/e2&control-token=tok&scene=a%20b.json&fast&x=1");
    }

    #[test]
    fn default_pause_policy() {
        assert!(Mode::Nogpu.default_paused() && Mode::Headless.default_paused() && Mode::Node.default_paused());
        assert!(!Mode::Windowed.default_paused() && !Mode::Web.default_paused());
    }

    #[test]
    fn node_command_forces_nogpu() {
        let r = Request {
            mode: Mode::Node,
            args: vec!["--mode=windowed".into(), "--seed=7".into()],
            release: false,
            paused: None,
            bin: None,
            visible: false,
            timeout: Duration::from_secs(1),
        };
        let (_, argv) = node_command(&r, Path::new("/x/gravivarg.js"), "ws://127.0.0.1:1/engine/e1/paused", "tok");
        assert_eq!(
            argv,
            ["/x/gravivarg.js", "--mode=nogpu", "--control=ws://127.0.0.1:1/engine/e1/paused", "--control-token=tok", "--seed=7"]
        );
        assert!(node_engine_js(Path::new("/r"), true).ends_with("wasm32-unknown-emscripten/release/gravivarg.js"));
    }
}
