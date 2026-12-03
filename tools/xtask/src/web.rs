//! `cargo xtask web`: wasm32-unknown-emscripten build → `dist/web` → serve and/or smoke test.
use crate::{
    packages, serve,
    util::{self, Args, Fail},
};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub const TARGET: &str = "wasm32-unknown-emscripten";

/// What to build: a package's bin or example.
pub struct Artifact {
    pub package: String,
    pub example: Option<String>,
    pub bin: Option<String>,
    pub profile: String,
}

impl Artifact {
    /// Output file stem (`gravivarg` → gravivarg.js / gravivarg.wasm).
    pub fn name(&self) -> String {
        self.example.clone().or_else(|| self.bin.clone()).unwrap_or_else(|| self.package.clone())
    }

    fn profile_dir(&self) -> &str {
        match self.profile.as_str() {
            "dev" => "debug",
            p => p,
        }
    }

    pub fn out_dir(&self) -> PathBuf {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| util::root().join("target"));
        let d = target.join(TARGET).join(self.profile_dir());
        if self.example.is_some() { d.join("examples") } else { d }
    }

    pub fn build(&self) -> Result<(), Fail> {
        let mut c = util::cargo_cmd();
        c.args(["build", "--target", TARGET, "--profile", &self.profile, "-p", &self.package]);
        if let Some(e) = &self.example {
            c.args(["--example", e]);
        }
        if let Some(b) = &self.bin {
            c.args(["--bin", b]);
        }
        util::run(&mut c).map_err(|f| {
            Fail::new(format!("{}\nhint: `cargo xtask bootstrap --check` verifies emcc and the wasm target; build errors are above", f.msg))
        })
    }
}

/// The page shell used when `web/index.html` is missing (or for non-game artifacts such as test
/// examples). URL `?key=value` → `--key=value`, `?flag` → `--flag`, `?arg=--raw` (repeatable)
/// passes a raw argument; `?control=auto` asks the dev server for the gv-mcp bridge address; an
/// explicit `?control=ws://…` without a token (a gv-mcp web launch) takes the token from the dev
/// server once (`GET /__gv/launch-token`).
pub fn fallback_shell(name: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<link rel="icon" href="data:,">
<title>{name}</title>
<style>html,body{{margin:0;height:100%;background:#101014;overflow:hidden}}canvas{{display:block;width:100vw;height:100vh;outline:none}}</style>
</head>
<body>
<canvas id="canvas" tabindex="-1"></canvas>
<script>
(function () {{
  var args = [], auto = false, url = false, token = false;
  new URLSearchParams(location.search).forEach(function (v, k) {{
    if (k === 'arg') args.push(v);
    else if (k === 'control' && v === 'auto') auto = true;
    else args.push(v === '' ? '--' + k : '--' + k + '=' + v);
    if (k === 'control' && v.indexOf('ws') === 0) url = true;
    if (k === 'control-token') token = true;
  }});
  // A token in the fragment (#control-token=…) is never sent to a server.
  var frag = new URLSearchParams(location.hash.slice(1)).get('control-token');
  if (frag) {{
    args.push('--control-token=' + frag);
    token = true;
    try {{ history.replaceState(history.state, '', location.pathname + location.search); }} catch (e) {{}}
  }}
  window.Module = {{
    arguments: args,
    canvas: document.getElementById('canvas'),
    print: function (t) {{ console.log(t); }},
    printErr: function (t) {{ console.warn(t); }}
  }};
  function load() {{
    var s = document.createElement('script');
    s.src = '{name}.js';
    document.body.appendChild(s);
  }}
  if (url && !token) {{
    // A gv-mcp web launch: the token is in no URL (Chrome's argv); the dev server hands it out once.
    return fetch('/__gv/launch-token', {{ cache: 'no-store' }}).then(function (r) {{ return r.ok ? r.json() : null; }}).then(function (t) {{
      if (t && t.token) args.push('--control-token=' + t.token);
      else console.warn('control: no launch token from the dev server (a reload has none); the bridge will refuse this page');
    }}).catch(function (e) {{ console.warn('control: ' + e); }}).then(load);
  }}
  if (!auto) return load();
  fetch('/__gv/bridge', {{ cache: 'no-store' }}).then(function (r) {{ return r.ok ? r.json() : null; }}).then(function (b) {{
    if (b && b.port && b.token) {{
      args.push('--control=ws://127.0.0.1:' + b.port + '/engine');
      args.push('--control-token=' + b.token);
    }} else console.warn('control=auto: no gv-mcp bridge found (.gravivarg/bridge.json)');
  }}).catch(function (e) {{ console.warn('control=auto: ' + e); }}).then(load);
}})();
</script>
</body>
</html>
"#
    )
}

/// Copy the build output, the page shell and packages/ into `dist` (default `dist/web`).
pub fn assemble(art: &Artifact, dist: &Path) -> Result<PathBuf, Fail> {
    let root = util::root();
    let name = art.name();
    let out = art.out_dir();
    let (js, wasm) = (out.join(format!("{name}.js")), out.join(format!("{name}.wasm")));
    if !js.is_file() || !wasm.is_file() {
        return Err(Fail::new(format!(
            "build output missing: {} / {}\nhint: run without --no-build, or check --package/--bin/--example/--profile",
            js.display(),
            wasm.display()
        )));
    }
    let dist = dist.to_path_buf();
    if dist.exists() {
        std::fs::remove_dir_all(&dist)?;
    }
    std::fs::create_dir_all(&dist)?;
    let web = root.join("web");
    let own_shell = web.join("index.html").is_file() && name == "gravivarg";
    if web.is_dir() {
        // the page shell and its assets; the smoke test (web/smoke.mjs + web/smoke/ fixtures) is
        // test tooling and is not shipped
        for e in std::fs::read_dir(&web)?.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with('.') || n == "smoke" || n == "smoke.mjs" {
                continue;
            }
            if e.file_type()?.is_dir() {
                util::copy_dir(&e.path(), &dist.join(&n))?;
            } else {
                std::fs::copy(e.path(), dist.join(&n))?;
            }
        }
    }
    if !own_shell {
        std::fs::write(dist.join("index.html"), fallback_shell(&name))?;
    }
    let js_bytes = std::fs::copy(&js, dist.join(format!("{name}.js")))?;
    let wasm_bytes = std::fs::copy(&wasm, dist.join(format!("{name}.wasm")))?;
    // packages/ → dist/web/packages/ + index.json (the browser mounts it by fetching the index)
    let pkg_root = root.join("packages");
    let pkgs = if pkg_root.is_dir() { packages::copy_packages(&pkg_root, &dist.join("packages"))? } else { packages::Copied::default() };
    let pkg_bytes = pkgs.bytes;
    let manifest = format!(
        "{{\n  \"artifact\": \"{name}\",\n  \"package\": \"{}\",\n  \"profile\": \"{}\",\n  \"shell\": \"{}\",\n  \"js_bytes\": {js_bytes},\n  \"wasm_bytes\": {wasm_bytes},\n  \"packages_bytes\": {pkg_bytes},\n  \"built_unix\": {}\n}}\n",
        art.package,
        art.profile,
        if own_shell { "web/index.html" } else { "generated" },
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
    );
    std::fs::write(dist.join("build.json"), manifest)?;
    eprintln!(
        "{}: {name}.wasm {:.2} MB, {name}.js {:.0} KB, packages {:.2} MB ({} packages, {} archives, {} files{}), shell: {}",
        dist.strip_prefix(&root).unwrap_or(&dist).display(),
        wasm_bytes as f64 / 1e6,
        js_bytes as f64 / 1e3,
        pkg_bytes as f64 / 1e6,
        pkgs.packages,
        pkgs.archives,
        pkgs.files,
        if pkgs.skipped.is_empty() { String::new() } else { format!("; source-only, not copied: {}", pkgs.skipped.join(", ")) },
        if own_shell { "web/index.html" } else { "generated" }
    );
    Ok(dist)
}

/// `k=v k2 --k3=v3` → `?k=v&k2&k3=v3`
pub fn query_from_args(s: &str) -> String {
    let parts: Vec<String> = s
        .split_whitespace()
        .map(|a| {
            let a = a.trim_start_matches('-');
            match a.split_once('=') {
                Some((k, v)) => format!("{}={}", enc(k), enc(v)),
                None => enc(a),
            }
        })
        .collect();
    if parts.is_empty() { String::new() } else { format!("?{}", parts.join("&")) }
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~:/".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// A line gv-mcp writes to the stdin of a dev server it started (`GV_EXIT_ON_STDIN_EOF`).
#[derive(Debug, PartialEq)]
pub enum Ctl {
    /// `launch-token <t>`: what `GET /__gv/launch-token` hands to the launch's page, once.
    LaunchToken(String),
    /// `browser <pid>`: the launch's Chrome, the leader of its own process group; the server
    /// ends that group before it exits on stdin EOF (gv-mcp gone, even by SIGKILL).
    Browser(i32),
}

pub fn parse_ctl(line: &str) -> Option<Ctl> {
    let (cmd, arg) = line.trim().split_once(' ')?;
    match cmd {
        "launch-token" => Some(Ctl::LaunchToken(arg.trim().to_string())),
        "browser" => arg.trim().parse::<i32>().ok().filter(|p| *p > 1).map(Ctl::Browser),
        _ => None,
    }
}

/// With `GV_EXIT_ON_STDIN_EOF` (set by gv-mcp): read [`Ctl`] lines from stdin, and when it
/// closes (gv-mcp exited or was killed) end the registered browser groups and exit, so neither
/// the server nor its Chrome outlives gv-mcp.
fn watch_stdin(token: serve::LaunchToken) {
    if std::env::var_os("GV_EXIT_ON_STDIN_EOF").is_none() {
        return;
    }
    std::thread::spawn(move || {
        let (mut buf, mut pending, mut groups) = ([0u8; 256], Vec::<u8>::new(), Vec::<i32>::new());
        let mut stdin = std::io::stdin();
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    pending.extend_from_slice(&buf[..n]);
                    while let Some(i) = pending.iter().position(|&c| c == b'\n') {
                        let line: Vec<u8> = pending.drain(..=i).collect();
                        // never echo a line: it may hold the token
                        match parse_ctl(&String::from_utf8_lossy(&line)) {
                            Some(Ctl::LaunchToken(t)) if token.set(&t) => {}
                            Some(Ctl::LaunchToken(_)) => eprintln!("stdin: launch-token refused (unexpected characters)"),
                            Some(Ctl::Browser(pid)) => groups.push(pid),
                            None => eprintln!("stdin: unknown control line ignored"),
                        }
                    }
                    if pending.len() > 4096 {
                        pending.clear();
                    }
                }
                // the pipe may be non-blocking (tokio parents): poll instead of exiting
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => {
                    std::thread::sleep(Duration::from_millis(200))
                }
                Err(_) => break,
            }
        }
        eprintln!("stdin closed (GV_EXIT_ON_STDIN_EOF): server exiting");
        end_process_groups(&groups, Duration::from_secs(2));
        std::process::exit(0);
    });
}

/// SIGTERM each process group, wait up to `grace` for them to go, then SIGKILL what is left.
#[cfg(unix)]
pub fn end_process_groups(groups: &[i32], grace: Duration) {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGTERM: i32 = 15;
    const SIGKILL: i32 = 9;
    // SAFETY: kill(2) with a negative pid signals that process group; 0 only checks it exists.
    let alive = |g: i32| unsafe { kill(-g, 0) } == 0;
    for &g in groups {
        unsafe { kill(-g, SIGTERM) };
    }
    let t0 = Instant::now();
    while groups.iter().any(|&g| alive(g)) && t0.elapsed() < grace {
        std::thread::sleep(Duration::from_millis(50));
    }
    for &g in groups.iter().filter(|&&g| alive(g)) {
        unsafe { kill(-g, SIGKILL) };
    }
}

#[cfg(not(unix))]
pub fn end_process_groups(_groups: &[i32], _grace: Duration) {}

fn serve_forever(dir: &Path, port: u16, open: bool) -> Result<(), Fail> {
    let launch_token = serve::LaunchToken::default();
    let cfg =
        || serve::Config { dir: dir.to_path_buf(), project_root: util::root(), dev: true, echo: true, launch_token: launch_token.clone() };
    let (port, _log) = match serve::start(port, cfg()) {
        Ok(r) => r,
        Err(e) if port != 0 => {
            eprintln!("port {port}: {e}; using a free port");
            serve::start(0, cfg())?
        }
        Err(e) => return Err(e.into()),
    };
    let url = format!("http://127.0.0.1:{port}/");
    eprintln!("serving {} at {url}  (add ?control=auto to connect to gv-mcp; Ctrl-C stops)", dir.display());
    if open {
        let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        let _ = Command::new(opener).arg(&url).status();
    }
    watch_stdin(launch_token);
    loop {
        std::thread::park();
    }
}

pub fn run(args: &[String]) -> Result<(), Fail> {
    let mut a = Args::new(args);
    let release = a.flag("--release");
    let serve_it = a.flag("--serve");
    let open = a.flag("--open");
    let smoke = a.flag("--smoke");
    let allow_errors = a.flag("--allow-errors");
    let no_build = a.flag("--no-build");
    let profile = a.opt("--profile")?.unwrap_or_else(|| if release { "web-size" } else { "web-dev" }.into());
    let port: u16 = a.opt("--port")?.map(|p| p.parse().map_err(|_| Fail::usage(format!("bad --port '{p}'")))).transpose()?.unwrap_or(8080);
    let package = a.opt("--package")?.unwrap_or_else(|| "gravivarg".into());
    let example = a.opt("--example")?;
    let bin = a.opt("--bin")?;
    let smoke_args = a.opt("--smoke-args")?.unwrap_or_default();
    let expect = a.opt("--expect")?;
    let timeout: f64 =
        a.opt("--timeout")?.map(|t| t.parse().map_err(|_| Fail::usage(format!("bad --timeout '{t}'")))).transpose()?.unwrap_or(90.0);
    let dist = a.opt("--dist")?.map(|d| util::root().join(d)).unwrap_or_else(|| util::root().join("dist/web"));
    let rest = a.finish()?;
    if let Some(x) = rest.first() {
        return Err(Fail::usage(format!("unexpected argument '{x}'")));
    }
    if example.is_some() && bin.is_some() {
        return Err(Fail::usage("--example and --bin are exclusive"));
    }
    let art = Artifact { package, example, bin, profile };
    if !no_build {
        art.build()?;
    }
    let dist = assemble(&art, &dist)?;
    if smoke {
        smoke_test(&dist, &query_from_args(&smoke_args), expect.as_deref(), Duration::from_secs_f64(timeout.max(1.0)), allow_errors)?;
    }
    if serve_it || open {
        serve_forever(&dist, port, open)?;
    }
    Ok(())
}

pub fn serve_cmd(args: &[String]) -> Result<(), Fail> {
    let mut a = Args::new(args);
    let dir = a.opt("--dir")?.map(PathBuf::from).unwrap_or_else(|| util::root().join("dist/web"));
    let port: u16 = a.opt("--port")?.map(|p| p.parse().map_err(|_| Fail::usage(format!("bad --port '{p}'")))).transpose()?.unwrap_or(8080);
    let open = a.flag("--open");
    a.finish()?;
    if !dir.is_dir() {
        return Err(Fail::new(format!("{} does not exist; run `cargo xtask web` first", dir.display())));
    }
    serve_forever(&dir, port, open)
}

/// What makes a smoke run fail: an uncaught error, an abort or a Rust panic, a request for a file
/// the build does not have (the server's `missing` event: a broken asset path), and (unless
/// `allow_errors`) any `console.error`, which is how the page shells report fatal engine errors
/// (`gvError`, a non-zero `gvExit` code, a failed download).
fn page_failure(ev: &[serve::PageEvent], allow_errors: bool) -> Option<String> {
    ev.iter()
        .find(|e| e.kind == "uncaught" || e.kind == "missing" || e.msg.contains("panicked at") || (!allow_errors && e.kind == "error"))
        .map(|e| {
            let what = match e.kind.as_str() {
                "uncaught" => "error",
                "missing" => "requested a missing file",
                k => k,
            };
            format!("page {what}: {}", e.msg)
        })
}

/// Boot check in headless Chrome: the page must initialise the emscripten runtime, print
/// `expect` (if given) and raise no uncaught error, abort, Rust panic or (unless
/// `allow_errors`) `console.error` (fatal engine errors, non-zero exit codes).
pub fn smoke_test(dist: &Path, query: &str, expect: Option<&str>, timeout: Duration, allow_errors: bool) -> Result<(), Fail> {
    let chrome =
        util::find_chrome().ok_or_else(|| Fail::new("Chrome not found; install it or set GV_CHROME (cargo xtask bootstrap --check)"))?;
    let cfg =
        serve::Config { dir: dist.to_path_buf(), project_root: util::root(), dev: true, echo: false, launch_token: Default::default() };
    let (port, log) = serve::start(0, cfg)?;
    let url = format!("http://127.0.0.1:{port}/index.html{query}");
    let work = util::root().join("target/web-smoke");
    let profile = work.join(format!("chrome-profile-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&profile);
    std::fs::create_dir_all(&profile)?;
    let chrome_log = work.join("chrome.log");
    let logf = std::fs::File::create(&chrome_log)?;
    eprintln!("smoke: {url}");
    let mut child = Command::new(&chrome)
        .args([
            "--headless=new",
            &format!("--user-data-dir={}", profile.display()),
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
            "--disable-default-apps",
            "--no-pings",
            "--disable-background-timer-throttling",
            "--disable-renderer-backgrounding",
            "--autoplay-policy=no-user-gesture-required",
            "--enable-logging=stderr",
            "--v=0",
            "--window-size=1280,720",
            &url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(logf))
        .spawn()
        .map_err(|e| Fail::new(format!("cannot start {}: {e}", chrome.display())))?;
    let t0 = Instant::now();
    let mut booted_at: Option<Instant> = None;
    let settle = Duration::from_millis(1500);
    let verdict: Result<String, String> = loop {
        let ev = log.snapshot();
        if let Some(bad) = page_failure(&ev, allow_errors) {
            break Err(bad);
        }
        if booted_at.is_none() && ev.iter().any(|e| e.kind == "boot") {
            booted_at = Some(Instant::now());
        }
        let expected = expect.is_none_or(|x| ev.iter().any(|e| e.msg.contains(x)));
        if let Some(b) = booted_at
            && expected
            && b.elapsed() >= settle
        {
            break Ok(format!("booted in {:.1} s", (b - t0).as_secs_f64()));
        }
        if let Ok(Some(st)) = child.try_wait() {
            break Err(format!("Chrome exited early ({st}); see {}", chrome_log.display()));
        }
        if t0.elapsed() > timeout {
            break Err(match (booted_at, expected) {
                (None, _) => format!("the runtime did not initialise within {:.0} s (see {})", timeout.as_secs_f64(), chrome_log.display()),
                (Some(_), false) => format!("never printed '{}' within {:.0} s", expect.unwrap_or(""), timeout.as_secs_f64()),
                _ => "timeout".into(),
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&profile);
    let ev = log.snapshot();
    let lines: Vec<String> = ev.iter().filter(|e| e.kind != "boot").map(|e| format!("  [{}] {}", e.kind, e.msg)).collect();
    eprintln!("page console ({} lines, last 30):", lines.len());
    for l in lines.iter().skip(lines.len().saturating_sub(30)) {
        eprintln!("{l}");
    }
    match verdict {
        Ok(msg) => {
            eprintln!("SMOKE OK: {msg}");
            Ok(())
        }
        Err(msg) => Err(Fail::new(format!("SMOKE FAILED: {msg}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_and_query() {
        let s = fallback_shell("echo_engine");
        assert!(s.contains("s.src = 'echo_engine.js'") && s.contains("/__gv/bridge") && s.contains("'--' + k + '=' + v"));
        assert!(
            s.contains("fetch('/__gv/launch-token'") && s.contains("if (url && !token)"),
            "a gv-mcp launch's token comes from the server"
        );
        assert!(s.contains("<link rel=\"icon\" href=\"data:,\">"), "no favicon request");
        assert_eq!(
            query_from_args("ticks=600 --print-hash control=ws://127.0.0.1:1/engine"),
            "?ticks=600&print-hash&control=ws://127.0.0.1:1/engine"
        );
        assert_eq!(query_from_args(""), "");
        let a = Artifact { package: "gv_control".into(), example: Some("echo_engine".into()), bin: None, profile: "dev".into() };
        assert!(a.out_dir().ends_with("wasm32-unknown-emscripten/debug/examples"));
        assert_eq!(a.name(), "echo_engine");
    }

    /// engine_tools-10: console.error (gvError, gvExit != 0) fails the smoke unless allowed.
    #[test]
    fn smoke_fails_on_page_errors() {
        let ev = |kind: &str, msg: &str| serve::PageEvent { kind: kind.into(), msg: msg.into() };
        let ok = [ev("boot", "runtime initialized"), ev("log", "scene x: spawned 3 entities"), ev("warn", "audio: virtual")];
        assert_eq!(page_failure(&ok, false), None);
        let exit4 = [ev("boot", "main called"), ev("error", "engine exited with code 4 (see the console / log)")];
        assert!(page_failure(&exit4, false).is_some_and(|m| m.contains("code 4")));
        assert_eq!(page_failure(&exit4, true), None, "--allow-errors");
        let panic = [ev("warn", "panicked at src/x.rs:1:1: boom")];
        assert!(page_failure(&panic, true).is_some(), "panics fail even with --allow-errors");
        assert!(page_failure(&[ev("uncaught", "abort: OOM")], true).is_some());
        let missing = [ev("boot", "main called"), ev("missing", "/packages/core/x.png (404)")];
        assert!(
            page_failure(&missing, true).is_some_and(|m| m.contains("missing file") && m.contains("x.png")),
            "even with --allow-errors"
        );
    }

    #[test]
    fn control_lines_from_gv_mcp() {
        assert_eq!(parse_ctl("launch-token 0123abcd\n"), Some(Ctl::LaunchToken("0123abcd".into())));
        assert_eq!(parse_ctl("browser 4242"), Some(Ctl::Browser(4242)));
        assert_eq!(parse_ctl("browser 1"), None, "never init");
        assert_eq!(parse_ctl("browser -5"), None);
        assert_eq!(parse_ctl("browser x"), None);
        assert_eq!(parse_ctl("rm -rf /"), None);
        assert_eq!(parse_ctl(""), None);
    }

    /// M6: a web launch's Chrome must not outlive gv-mcp. The server ends the browser's process
    /// group (the leader and what it started) when gv-mcp's pipe closes.
    #[cfg(unix)]
    #[test]
    fn browser_groups_are_ended() {
        use std::{io::BufRead as _, os::unix::process::CommandExt as _};
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // A leader that ignores SIGTERM (so SIGKILL must follow) and a child of it.
        let mut leader = Command::new("sh")
            .args(["-c", "trap '' TERM; sleep 60 & echo $!; wait"])
            .process_group(0)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(leader.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let child: i32 = line.trim().parse().unwrap();
        let group = leader.id() as i32;
        let reaper = std::thread::spawn(move || leader.wait().unwrap());
        let t0 = Instant::now();
        end_process_groups(&[group], Duration::from_millis(300));
        let status = reaper.join().unwrap();
        assert!(!status.success(), "the leader was killed: {status}");
        assert!(t0.elapsed() < Duration::from_secs(5));
        // The child (reparented and reaped by init) is gone too.
        let deadline = Instant::now() + Duration::from_secs(5);
        // SAFETY: signal 0 only checks that the process exists.
        while unsafe { kill(child, 0) } == 0 {
            assert!(Instant::now() < deadline, "the group's other process survived");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// docs_tests-9 / security-9 / gap3-8: the game's shell resolves `?control=auto` through the
    /// dev server and closes the control socket when the runtime dies. (Checked in Chrome by
    /// hand; this keeps the pieces from being dropped.)
    #[test]
    fn game_shell_resolves_control_auto_and_closes_sockets_on_abort() {
        let html = std::fs::read_to_string(util::root().join("web/index.html")).expect("web/index.html");
        assert!(
            html.contains("fetch('/__gv/bridge'") && html.contains("Module.arguments.push('--control=ws://127.0.0.1:'"),
            "control=auto"
        );
        assert!(!html.contains("<script async src=\"gravivarg.js\">"), "gravivarg.js must load after the bridge lookup");
        assert!(html.contains("s.close(4011") && html.contains("WebAssembly.RuntimeError"), "abort closes sockets");
        assert!(
            html.contains("fetch('/__gv/launch-token'") && html.contains("control.startsWith('ws') && !hasToken"),
            "a gv-mcp launch's token comes from the dev server, not the URL"
        );
        assert!(html.contains("<link rel=\"icon\" href=\"data:,\">"), "no favicon request (a 404 fails the smoke)");
    }
}
