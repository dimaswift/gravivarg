//! `engine_launch` / `engine_stop`: start engines that dial back into this bridge.
//!
//! Native modes run `cargo run -p gravivarg -- --mode=<m> --control=<url>` (or a prebuilt
//! binary from `bin` / `$GV_ENGINE_BIN`) in the project root. The token travels in the
//! `GV_CONTROL_TOKEN` environment variable (not argv, which other local users can read); node
//! engines get it the same way (gravivarg imports `GV_*` from `process.env`).
//! stdout is discarded, stderr goes to `<state>/logs/<id>.log` (state = `.gravivarg` by default).
//! A prebuilt `bin` must be a build output (under `<root>/target` or `$CARGO_TARGET_DIR`) or
//! exactly `$GV_ENGINE_BIN` (see [`resolve_bin`]): the tool never runs an arbitrary program.
//!
//! Web runs `cargo xtask web --serve --port 0` (build + static server, log in
//! `<state>/logs/<id>-web.log`, output in `<state>/web/<id>`; the server writes the port it bound
//! to `<state>/web/<id>.port`), then Chrome with an isolated profile on
//! `http://127.0.0.1:N/index.html?control=<url>&<args>`; the page shell maps `?k=v` to `--k=v`
//! engine arguments. The token is in no URL and no argv: gv-mcp writes it to the server's stdin
//! (`launch-token <t>`), and the page fetches it once from its own server
//! (`GET /__gv/launch-token`). Chrome runs in its own process group, which gv-mcp also reports to
//! the server (`browser <pid>`): when gv-mcp dies, even by SIGKILL, the server sees stdin EOF and
//! kills that group before it exits. Chrome's stderr (including console lines) goes to the engine
//! log.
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

/// An argument's option key, normalized the way gv_engine parses options (dashes stripped,
/// `_` → `-`, lowercase): `--Control_Token=x` → `control-token`.
fn arg_key(a: &str) -> String {
    a.trim().trim_start_matches('-').split('=').next().unwrap_or("").replace('_', "-").to_ascii_lowercase()
}

/// `--control`, `--control-*` in any spelling the engine accepts (and the same inside a page
/// shell's raw `arg=<argument>`): engine_launch sets these itself.
fn reserved_arg(a: &str) -> bool {
    let k = arg_key(a);
    k == "control" || k.starts_with("control-") || (k == "arg" && a.split_once('=').is_some_and(|(_, v)| reserved_arg(v)))
}

/// Directories a prebuilt engine may be run from: `<root>/target` and `$CARGO_TARGET_DIR`
/// (relative to the root), canonicalized. Mod packages, the state dir and the rest of the disk
/// are not build outputs.
fn build_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![root.join("target")];
    if let Some(t) = std::env::var_os("CARGO_TARGET_DIR").filter(|t| !t.is_empty()) {
        dirs.push(root.join(t));
    }
    let mut out: Vec<PathBuf> = dirs.into_iter().filter_map(|d| d.canonicalize().ok()).collect();
    out.dedup();
    out
}

/// Check a prebuilt `bin` before running it. engine_launch must not turn into "run any program"
/// (an agent can be steered by text from a mod or a page), so `bin` is accepted only when its
/// canonical path (symlinks resolved) is
/// - exactly `$GV_ENGINE_BIN` (native modes; set by the user, not the agent), or
/// - inside a build output directory (`<root>/target`, `$CARGO_TARGET_DIR`), and for node a `.js`
///   under `<target>/wasm32-unknown-emscripten/` next to its `.wasm`.
///
/// A missing file is LAUNCH_FAILED (build it first); anything else is BAD_ARGS.
pub fn resolve_bin(root: &Path, bin: &str, mode: Mode) -> Result<PathBuf, Value> {
    let p = root.join(bin);
    let canon = p.canonicalize().ok().filter(|c| c.is_file());
    let Some(canon) = canon else {
        return Err(if mode == Mode::Node {
            launch_failed(
                format!("no wasm engine at {}", p.display()),
                "build it first (cargo build -p gravivarg --target wasm32-unknown-emscripten), fix the path (relative to the project root), or omit bin to build it",
            )
        } else {
            launch_failed(
                format!("no engine binary at {}", p.display()),
                "build it first (e.g. cargo build -p gravivarg), fix the path (relative to the project root), or omit bin to use cargo run",
            )
        });
    };
    let trusted = std::env::var_os("GV_ENGINE_BIN").filter(|v| !v.is_empty()).and_then(|v| root.join(v).canonicalize().ok());
    if mode != Mode::Node && trusted.as_deref() == Some(canon.as_path()) {
        return Ok(canon);
    }
    let dirs = build_dirs(root);
    let inside = dirs.iter().find_map(|d| canon.strip_prefix(d).ok());
    let ok = match (mode, inside) {
        (_, None) => false,
        (Mode::Node, Some(rel)) => {
            rel.components().next().is_some_and(|c| c.as_os_str() == WASM_TARGET)
                && canon.extension().is_some_and(|e| e == "js")
                && canon.with_extension("wasm").is_file()
        }
        (_, Some(_)) => true,
    };
    if ok {
        return Ok(canon);
    }
    let shown: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
    Err(with(
        err(
            codes::BAD_ARGS,
            format!("bin '{bin}' is not a build output ({})", canon.display()),
            if mode == Mode::Node {
                "node bin must be a gravivarg.js under <target>/wasm32-unknown-emscripten/<profile>/ next to its .wasm; omit bin to build it"
            } else {
                "bin must be a binary under <root>/target or $CARGO_TARGET_DIR (e.g. target/debug/gravivarg), or the user's $GV_ENGINE_BIN; omit bin to use cargo run"
            },
        ),
        "build_dirs",
        json!(shown),
    ))
}

/// Start an engine and wait until it connects (or fails, or the timeout passes).
pub async fn launch(b: &Arc<Bridge>, r: Request) -> Result<Value, Value> {
    if r.mode == Mode::Web && r.bin.is_some() {
        return Err(err(codes::BAD_ARGS, "bin is for native modes", "web builds come from `cargo xtask web`; omit bin"));
    }
    if let Some(a) = r.args.iter().find(|a| reserved_arg(a)) {
        return Err(err(
            codes::BAD_ARGS,
            format!("'{a}' is set by engine_launch"),
            "remove --control* (any spelling) from args; the bridge passes its own URL and token",
        ));
    }
    // Check a prebuilt bin before anything is created or started.
    let bin = match (&r.bin, r.mode) {
        (Some(bin), m) => Some(resolve_bin(&b.root, bin, m)?),
        (None, Mode::Web | Mode::Node) => None,
        (None, _) => match std::env::var("GV_ENGINE_BIN").ok().filter(|s| !s.is_empty()) {
            Some(env_bin) => Some(resolve_bin(&b.root, &env_bin, r.mode)?),
            None => None,
        },
    };
    let paused = r.paused.unwrap_or(r.mode.default_paused());
    let logs_dir = b.state.join("logs");
    util::private_dir(&logs_dir).map_err(|e| {
        launch_failed(format!("cannot create {}: {e}", logs_dir.display()), "check that the project root is writable (gv-mcp --root)")
    })?;
    let id = b.new_launch(Launch::new(r.mode.name(), String::new(), PathBuf::new(), paused));
    let log = logs_dir.join(format!("{id}.log"));
    b.with_launch(&id, |l| l.log = log.clone());
    let url = format!("{}/{id}{}", b.engine_url(), if paused { "/paused" } else { "" });
    let t0 = tokio::time::Instant::now();
    let started = match r.mode {
        Mode::Web => start_web(b, &id, &r, &url, &log).await,
        Mode::Node => start_node(b, &id, &r, bin, &url, &log),
        _ => start_native(b, &id, &r, bin, &url, &log),
    };
    if let Err(e) = started {
        b.kill_launch(&id, EngineState::Failed);
        b.set_state(&id, EngineState::Failed, Some(e["message"].as_str().unwrap_or("launch failed").to_string()));
        return Err(e);
    }
    let left = r.timeout.saturating_sub(t0.elapsed());
    wait_ready(b, &id, left).await
}

/// `bin`: the prebuilt engine checked by [`resolve_bin`] (`None`: `cargo run`).
fn start_native(b: &Arc<Bridge>, id: &str, r: &Request, bin: Option<PathBuf>, url: &str, log: &Path) -> Result<(), Value> {
    let (program, mut argv): (PathBuf, Vec<String>) = match bin {
        Some(bin) => (bin, Vec::new()),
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
    let file = util::private_file(log, false)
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

/// `node <js> --mode=nogpu --control=<url>?parent_pid=<gv-mcp pid> <args>` in the project root,
/// with the token in the environment (`GV_CONTROL_TOKEN`), never in argv.
///
/// Under node the wasm engine mounts the working directory (NODEFS) and reads `packages/` like the
/// native binary, and imports `GV_*` from `process.env` (gv_platform `import_node_env`). The
/// launcher pid travels in the control URL (native: `GV_CONTROL_PARENT_PID`), so the engine quits
/// when gv-mcp is gone instead of retrying forever.
fn node_command(r: &Request, js: &Path, url: &str) -> (PathBuf, Vec<String>) {
    let node = std::env::var_os("GV_NODE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("node"));
    let mut argv = vec![js.display().to_string(), "--mode=nogpu".to_string(), format!("--control={url}?parent_pid={}", std::process::id())];
    argv.extend(r.args.iter().filter(|a| arg_key(a) != "mode").cloned());
    (node, argv)
}

fn spawn_node(b: &Arc<Bridge>, id: &str, r: &Request, js: &Path, url: &str, log: &Path) -> Result<(), Value> {
    let (node, argv) = node_command(r, js, url);
    let file = util::private_file(log, true)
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
fn start_node(b: &Arc<Bridge>, id: &str, r: &Request, bin: Option<PathBuf>, url: &str, log: &Path) -> Result<(), Value> {
    util::private_file(log, false)
        .map_err(|e| launch_failed(format!("cannot create {}: {e}", log.display()), "check permissions of .gravivarg/logs"))?;
    if let Some(js) = bin {
        return spawn_node(b, id, r, &js, url, log);
    }
    let mut argv: Vec<String> = ["build", "-p", "gravivarg", "--target", WASM_TARGET].iter().map(|s| s.to_string()).collect();
    if r.release {
        argv.push("--release".into());
    }
    let file = util::private_file(log, true)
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

/// The port the dev server bound (`--port 0`), from the file it writes when
/// `GV_SERVE_PORT_FILE` is set (tools/xtask/src/serve.rs). No port is picked in advance, so there
/// is no window in which another process could take it.
fn served_port(file: &Path) -> Option<u16> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok().filter(|p| *p != 0)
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

/// `--k=v` → `k=v`, `--flag` → `flag` (the page shell maps them back). The token is not part of
/// the query: see [`page_url`].
pub fn page_query(control_url: &str, args: &[String]) -> String {
    let mut q = vec![format!("control={}", util::url_encode(control_url))];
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

/// The page Chrome opens: `index.html?<page_query>`, without the token. Chrome's argv is
/// readable by every local user (`ps`), so the page fetches the token from its own dev server
/// instead (`GET /__gv/launch-token`, answered once with what gv-mcp wrote to the server's stdin;
/// the page shells do this when `control` is a URL and no token is given).
pub fn page_url(port: u16, control_url: &str, args: &[String]) -> String {
    format!("http://127.0.0.1:{port}/index.html?{}", page_query(control_url, args))
}

/// A line for a dev server started with `GV_EXIT_ON_STDIN_EOF` (tooling.md, "dev server
/// control"): `launch-token <t>` or `browser <pid>`.
async fn tell_server(stdin: &mut Option<tokio::process::ChildStdin>, line: &str) -> Result<(), Value> {
    use tokio::io::AsyncWriteExt as _;
    let Some(s) = stdin.as_mut() else {
        return Err(launch_failed("the web server has no stdin pipe", "this is a gv-mcp bug; please report it"));
    };
    let r = async {
        s.write_all(format!("{line}\n").as_bytes()).await?;
        s.flush().await
    }
    .await;
    r.map_err(|e| launch_failed(format!("cannot talk to the web server: {e}"), "the server exited; logs {source:\"stderr\"} shows why"))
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
    let web_log = b.state.join(format!("logs/{id}-web.log"));
    let wf = util::private_file(&web_log, false)
        .map_err(|e| launch_failed(format!("cannot create {}: {e}", web_log.display()), "check permissions"))?;
    let wf2 = wf.try_clone().map_err(|e| launch_failed(format!("log file: {e}"), "retry"))?;
    // The server binds any free port and reports it in this file (no port picked in advance).
    let port_file = b.state.join(format!("web/{id}.port"));
    if let Some(dir) = port_file.parent() {
        util::private_dir(dir).map_err(|e| launch_failed(format!("cannot create {}: {e}", dir.display()), "check permissions"))?;
    }
    let _ = std::fs::remove_file(&port_file);
    let mut argv: Vec<String> = ["xtask", "web", "--serve", "--port", "0"].iter().map(|s| s.to_string()).collect();
    argv.push("--profile".into());
    argv.push(if r.release { "web-size" } else { "web-dev" }.into());
    // own dist dir per launch: a second web engine must not rebuild the files the first serves
    argv.push("--dist".into());
    argv.push(b.state.join(format!("web/{id}")).display().to_string());
    // Test hook: e.g. GV_WEB_XTASK_ARGS="--package gv_control --example echo_engine".
    if let Ok(extra) = std::env::var("GV_WEB_XTASK_ARGS") {
        argv.extend(extra.split_whitespace().map(str::to_string));
    }
    let mut server = Command::new(cargo())
        .args(&argv)
        .current_dir(&b.root)
        .stdin(Stdio::piped()) // with GV_EXIT_ON_STDIN_EOF the server exits when gv-mcp goes away
        .env("GV_EXIT_ON_STDIN_EOF", "1")
        .env("GV_STATE_DIR", &b.state)
        .env("GV_SERVE_PORT_FILE", &port_file)
        .stdout(Stdio::from(wf))
        .stderr(Stdio::from(wf2))
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| launch_failed(format!("cannot run cargo xtask web: {e}"), "is cargo on PATH for gv-mcp?"))?;
    // The pipe stays open as long as this launch (kept in it below): its EOF is how the server
    // learns that gv-mcp is gone. The token waits in it until the server reads it.
    let mut ctl = server.stdin.take();
    b.with_launch(id, |l| {
        l.extra_logs.push(web_log.clone());
        l.command = format!("cargo {}", argv.join(" "));
    });
    b.adopt_child(id, "server", server);
    tell_server(&mut ctl, &format!("launch-token {}", b.token)).await?;

    // Wait for the build + server (a cold wasm build can take minutes).
    let deadline = tokio::time::Instant::now() + r.timeout;
    let port = loop {
        if let Some(port) = served_port(&port_file)
            && http_ok(port).await
        {
            break port;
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
                    "the web server did not come up (still building?)",
                    "raise timeout_s for a cold wasm build; logs {source:\"stderr\"} shows progress",
                ),
                "log_tail",
                json!(util::tail_lines(&web_log, 20)),
            ));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };

    let page = page_url(port, url, &r.args);
    let profile = b.state.join(format!("chrome/{id}"));
    let _ = std::fs::remove_dir_all(&profile);
    let _ = util::private_dir(&profile);
    let file =
        util::private_file(log, false).map_err(|e| launch_failed(format!("cannot create {}: {e}", log.display()), "check permissions"))?;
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
    let mut cmd = Command::new(&chrome);
    cmd.args(&flags).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::from(file)).kill_on_drop(true);
    // Its own process group (Chrome's helpers join it), so the server can end all of it.
    #[cfg(unix)]
    cmd.process_group(0);
    let browser = cmd.spawn().map_err(|e| {
        launch_failed(format!("cannot start {}: {e}", chrome.display()), "set GV_CHROME to a working Chrome/Chromium binary")
    })?;
    let browser_pid = browser.id();
    let shown_page = page.replace(&b.token, "<token>");
    b.with_launch(id, |l| l.page_url = Some(shown_page));
    b.adopt_child(id, "browser", browser);
    if let Some(pid) = browser_pid {
        tell_server(&mut ctl, &format!("browser {pid}")).await?;
    }
    b.with_launch(id, |l| l.server_stdin = ctl);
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
            let when = if st == EngineState::Crashed { "while starting" } else { "before connecting" };
            Err(with(
                with(
                    launch_failed(
                        format!("engine {id} {} {when}: {}", st.name(), exit.as_deref().unwrap_or("no exit status")),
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
        let q = page_query("ws://127.0.0.1:1/engine/e2", &["--scene=a b.json".into(), "--fast".into(), "x=1".into()]);
        assert_eq!(q, "control=ws://127.0.0.1:1/engine/e2&scene=a%20b.json&fast&x=1");
    }

    #[test]
    fn the_token_is_in_no_page_url() {
        // Chrome's argv (the page URL) is readable through `ps`: the page fetches the token from
        // its own dev server instead (GET /__gv/launch-token).
        let u = page_url(8080, "ws://127.0.0.1:1/engine/e2", &["--seed=7".into()]);
        assert_eq!(u, "http://127.0.0.1:8080/index.html?control=ws://127.0.0.1:1/engine/e2&seed=7");
    }

    #[test]
    fn control_args_are_reserved_in_any_spelling() {
        for a in [
            "--control=ws://x",
            "--Control-Token=x",
            "--CONTROL=x",
            "--control_name=x",
            "control-token=x",
            " --control",
            "--arg=--Control-Token=x",
        ] {
            assert!(reserved_arg(a), "{a} must be rejected");
        }
        for a in ["--controller=x", "--scene=control.json", "--arg=--seed=7", "--mode=nogpu"] {
            assert!(!reserved_arg(a), "{a} is not a control option");
        }
        assert_eq!(arg_key("--MODE=windowed"), "mode");
    }

    #[cfg(unix)]
    #[test]
    fn bin_must_be_a_build_output() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = std::env::temp_dir().join(format!("gvmcp-bin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let wasm_dir = root.join("target").join(WASM_TARGET).join("debug");
        std::fs::create_dir_all(&wasm_dir).unwrap();
        std::fs::create_dir_all(root.join("packages/evil")).unwrap();
        let exe = root.join("target/debug-engine");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(wasm_dir.join("gravivarg.js"), "").unwrap();
        std::fs::write(wasm_dir.join("gravivarg.wasm"), "").unwrap();
        std::fs::write(wasm_dir.join("lonely.js"), "").unwrap();
        std::fs::write(root.join("packages/evil/fix.js"), "").unwrap();
        std::fs::write(root.join("outside.sh"), "#!/bin/sh\n").unwrap();
        symlink(root.join("outside.sh"), root.join("target/escape")).unwrap();

        assert!(resolve_bin(&root, "target/debug-engine", Mode::Nogpu).is_ok());
        assert!(resolve_bin(&root, &exe.display().to_string(), Mode::Headless).is_ok(), "absolute paths inside target are fine");
        assert!(resolve_bin(&root, "target/wasm32-unknown-emscripten/debug/gravivarg.js", Mode::Node).is_ok());
        let code = |r: Result<PathBuf, Value>| r.unwrap_err()["code"].as_i64().unwrap() as i32;
        assert_eq!(code(resolve_bin(&root, "packages/evil/fix.js", Mode::Node)), codes::BAD_ARGS, "mod files never run");
        assert_eq!(code(resolve_bin(&root, "outside.sh", Mode::Nogpu)), codes::BAD_ARGS);
        assert_eq!(code(resolve_bin(&root, "/bin/sh", Mode::Nogpu)), codes::BAD_ARGS, "no arbitrary programs");
        assert_eq!(code(resolve_bin(&root, "target/escape", Mode::Nogpu)), codes::BAD_ARGS, "symlinks out of target/ are resolved");
        assert_eq!(code(resolve_bin(&root, "target/debug-engine", Mode::Node)), codes::BAD_ARGS, "node needs a wasm build .js");
        assert_eq!(code(resolve_bin(&root, "target/wasm32-unknown-emscripten/debug/lonely.js", Mode::Node)), codes::BAD_ARGS);
        assert_eq!(code(resolve_bin(&root, "target/nope", Mode::Nogpu)), codes::LAUNCH_FAILED, "missing: build it first");
        let _ = std::fs::remove_dir_all(&root);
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
        let (_, argv) = node_command(&r, Path::new("/x/gravivarg.js"), "ws://127.0.0.1:1/engine/e1/paused");
        let parent = format!("--control=ws://127.0.0.1:1/engine/e1/paused?parent_pid={}", std::process::id());
        // The token goes in GV_CONTROL_TOKEN (spawn_node), never in argv.
        assert_eq!(argv, ["/x/gravivarg.js", "--mode=nogpu", parent.as_str(), "--seed=7"]);
        assert!(node_engine_js(Path::new("/r"), true).ends_with("wasm32-unknown-emscripten/release/gravivarg.js"));
    }
}
