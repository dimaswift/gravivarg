//! A small std-only static HTTP/1.1 server for the web build: correct MIME types (wasm
//! streaming compile needs `application/wasm`), single `Range` requests (async asset IO),
//! HEAD, `Cache-Control: no-store`, path-traversal and Host-header checks (DNS rebinding).
//!
//! Dev extras under `/__gv/` (only when `dev` is on):
//! - HTML responses get `<script src="/__gv/hook.js">` injected: it forwards console output and
//!   uncaught errors to `POST /__gv/log` and reports when the emscripten runtime is up, so a
//!   terminal (and `--smoke`) sees what the page does.
//! - `GET /__gv/bridge` returns the gv-mcp bridge address + token from `.gravivarg/bridge.json`,
//!   so a page opened with `?control=auto` can connect (same-origin only; Host-checked).
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

pub struct Config {
    pub dir: PathBuf,
    pub project_root: PathBuf,
    pub dev: bool,
    /// Echo page console lines to stderr.
    pub echo: bool,
}

/// What the page reported through the hook (kind = log|info|warn|error|debug|uncaught|boot).
#[derive(Clone, Debug)]
pub struct PageEvent {
    pub kind: String,
    pub msg: String,
}

#[derive(Clone, Default)]
pub struct PageLog(Arc<Mutex<Vec<PageEvent>>>);

impl PageLog {
    pub fn snapshot(&self) -> Vec<PageEvent> {
        self.0.lock().map(|v| v.clone()).unwrap_or_default()
    }
    fn push(&self, e: PageEvent) {
        if let Ok(mut v) = self.0.lock() {
            if v.len() >= 20_000 {
                v.remove(0);
            }
            v.push(e);
        }
    }
}

pub const HOOK_JS: &str = r#"(function () {
  if (window.__gvHook) return; window.__gvHook = 1;
  var q = [], timer = null;
  function enc(s) { return String(s).replace(/\\/g, '\\\\').replace(/\n/g, '\\n').replace(/\t/g, ' ').slice(0, 8000); }
  function flush() { timer = null; if (!q.length) return; var body = q.splice(0).join('\n');
    try { fetch('/__gv/log', { method: 'POST', body: body, keepalive: true }); } catch (e) {} }
  function send(kind, msg) { q.push(kind + '\t' + enc(msg)); if (!timer) timer = setTimeout(flush, 30); }
  ['log', 'info', 'warn', 'error', 'debug'].forEach(function (k) {
    var orig = console[k];
    console[k] = function () { try { send(k, Array.prototype.map.call(arguments, String).join(' ')); } catch (e) {} return orig.apply(console, arguments); };
  });
  addEventListener('error', function (e) { send('uncaught', (e.message || 'error') + ' @ ' + (e.filename || '') + ':' + (e.lineno || 0)); });
  addEventListener('unhandledrejection', function (e) { var r = e.reason; send('uncaught', 'unhandled rejection: ' + (r && r.stack || r)); });
  var tries = 0, iv = setInterval(function () {
    var M = window.Module;
    if (M && !M.__gvWrapped) {
      M.__gvWrapped = 1;
      var prev = M.onRuntimeInitialized;
      M.onRuntimeInitialized = function () { send('boot', 'runtime initialized'); if (prev) return prev.apply(this, arguments); };
      var abort = M.onAbort;
      M.onAbort = function (what) { send('uncaught', 'abort: ' + what); if (abort) return abort.apply(this, arguments); };
    }
    if (M && M.calledRun && !M.__gvBoot) { M.__gvBoot = 1; send('boot', 'main called'); }
    if (++tries > 6000) clearInterval(iv);
  }, 10);
})();
"#;

pub fn mime(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("json" | "map") => "application/json",
        Some("css") => "text/css; charset=utf-8",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("webp") => "image/webp",
        Some("txt" | "md" | "lua" | "luau" | "toml" | "ron") => "text/plain; charset=utf-8",
        Some("glb") => "model/gltf-binary",
        Some("gltf") => "model/gltf+json",
        Some("ogg") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// `bytes=a-b`, `bytes=a-`, `bytes=-n` against a length → inclusive (start, end).
/// Ok(None) = no/ignored range (serve all), Err = 416.
pub fn parse_range(h: Option<&str>, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(h) = h else { return Ok(None) };
    let Some(spec) = h.trim().strip_prefix("bytes=") else { return Ok(None) };
    if spec.contains(',') {
        return Ok(None); // multi-range: serve the whole file (allowed by RFC 9110)
    }
    let (a, b) = spec.split_once('-').ok_or(())?;
    let (a, b) = (a.trim(), b.trim());
    let r = if a.is_empty() {
        let n: u64 = b.parse().map_err(|_| ())?;
        if n == 0 || len == 0 {
            return Err(());
        }
        (len.saturating_sub(n), len - 1)
    } else {
        let s: u64 = a.parse().map_err(|_| ())?;
        let e: u64 = if b.is_empty() { len.saturating_sub(1) } else { b.parse::<u64>().map_err(|_| ())?.min(len.saturating_sub(1)) };
        if s >= len || e < s {
            return Err(());
        }
        (s, e)
    };
    Ok(Some(r))
}

/// Decode `%XX`, drop the query, refuse `..`/absolute components. `/` → `index.html`.
pub fn resolve(dir: &Path, target: &str) -> Option<PathBuf> {
    let path = target.split(['?', '#']).next().unwrap_or("/");
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok())?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let decoded = String::from_utf8(out).ok()?;
    let mut p = dir.to_path_buf();
    for seg in decoded.split('/') {
        match seg {
            "" | "." => {}
            ".." => return None,
            s if s.contains('\\') || s.contains('\0') => return None,
            s => p.push(s),
        }
    }
    if p.is_dir() {
        p.push("index.html");
    }
    Some(p)
}

/// Host header must name this machine's loopback (blocks DNS-rebinding pages).
pub fn host_ok(host: Option<&str>) -> bool {
    let Some(h) = host else { return false };
    let name = if h.starts_with('[') {
        h.split(']').next().map(|s| format!("{s}]")).unwrap_or_default()
    } else {
        h.split(':').next().unwrap_or("").to_string()
    };
    name == "localhost" || name == "[::1]" || name.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// Dev routes (`/__gv/*`) refuse cross-site callers: another web page must not read the bridge
/// token or inject lines into the page log the agent reads. A missing Origin (curl, same-origin
/// GET) is fine; a present one must be a loopback `http(s)` origin, and `Sec-Fetch-Site` must not
/// say `cross-site`.
pub fn dev_caller_ok(origin: Option<&str>, fetch_site: Option<&str>) -> bool {
    if fetch_site.is_some_and(|s| s.eq_ignore_ascii_case("cross-site")) {
        return false;
    }
    match origin {
        None => true,
        Some(o) => o.strip_prefix("http://").or_else(|| o.strip_prefix("https://")).is_some_and(|rest| host_ok(Some(rest))),
    }
}

pub fn inject_hook(html: &str) -> String {
    let tag = "<script src=\"/__gv/hook.js\"></script>";
    let lower = html.to_ascii_lowercase();
    match lower.find("<head>").map(|i| i + "<head>".len()).or_else(|| lower.find("<html>").map(|i| i + "<html>".len())) {
        Some(i) => format!("{}{tag}{}", &html[..i], &html[i..]),
        None => format!("{tag}{html}"),
    }
}

/// Bind 127.0.0.1:`port` (0 = any) and serve forever on background threads.
pub fn start(port: u16, cfg: Config) -> std::io::Result<(u16, PageLog)> {
    let l = TcpListener::bind(("127.0.0.1", port))?;
    let port = l.local_addr()?.port();
    let log = PageLog::default();
    let cfg = Arc::new(cfg);
    let lg = log.clone();
    std::thread::Builder::new().name("serve".into()).spawn(move || {
        for s in l.incoming().flatten() {
            let (cfg, lg) = (cfg.clone(), lg.clone());
            let _ = std::thread::Builder::new().name("serve-conn".into()).spawn(move || {
                let _ = handle(s, &cfg, &lg);
            });
        }
    })?;
    Ok((port, log))
}

struct Req {
    method: String,
    target: String,
    host: Option<String>,
    origin: Option<String>,
    fetch_site: Option<String>,
    range: Option<String>,
    content_length: usize,
}

fn read_head(r: &mut BufReader<TcpStream>) -> std::io::Result<Option<Req>> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else { return Ok(None) };
    let mut req = Req {
        method: method.to_string(),
        target: target.to_string(),
        host: None,
        origin: None,
        fetch_site: None,
        range: None,
        content_length: 0,
    };
    let mut total = line.len();
    loop {
        let mut h = String::new();
        let n = r.read_line(&mut h)?;
        total += n;
        if n == 0 || h == "\r\n" || h == "\n" || total > 32 * 1024 {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            let v = v.trim().to_string();
            match k.trim().to_ascii_lowercase().as_str() {
                "host" => req.host = Some(v),
                "origin" => req.origin = Some(v),
                "sec-fetch-site" => req.fetch_site = Some(v),
                "range" => req.range = Some(v),
                "content-length" => req.content_length = v.parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    Ok(Some(req))
}

fn respond(s: &mut TcpStream, status: &str, ctype: &str, extra: &[(&str, String)], body: &[u8], head_only: bool) -> std::io::Result<()> {
    let mut h = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra {
        h.push_str(&format!("{k}: {v}\r\n"));
    }
    h.push_str("\r\n");
    s.write_all(h.as_bytes())?;
    if !head_only {
        s.write_all(body)?;
    }
    s.flush()
}

fn handle(stream: TcpStream, cfg: &Config, log: &PageLog) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut w = stream.try_clone()?;
    let mut r = BufReader::new(stream);
    let Some(req) = read_head(&mut r)? else { return Ok(()) };
    let head = req.method == "HEAD";
    if !host_ok(req.host.as_deref()) {
        return respond(&mut w, "403 Forbidden", "text/plain", &[], b"Host must be localhost/127.0.0.1\n", head);
    }
    let path = req.target.split('?').next().unwrap_or("/");
    if cfg.dev && path.starts_with("/__gv/") {
        if !dev_caller_ok(req.origin.as_deref(), req.fetch_site.as_deref()) {
            return respond(&mut w, "403 Forbidden", "text/plain", &[], b"dev routes are same-origin only\n", head);
        }
        return dev_route(&mut w, &mut r, cfg, log, &req, path);
    }
    if req.method != "GET" && !head {
        return respond(&mut w, "405 Method Not Allowed", "text/plain", &[("Allow", "GET, HEAD".into())], b"GET or HEAD only\n", head);
    }
    let Some(file) = resolve(&cfg.dir, &req.target) else {
        return respond(&mut w, "400 Bad Request", "text/plain", &[], b"bad path\n", head);
    };
    let Ok(mut f) = std::fs::File::open(&file) else {
        return respond(&mut w, "404 Not Found", "text/plain", &[], format!("not found: {path}\n").as_bytes(), head);
    };
    let len = f.metadata()?.len();
    let ctype = mime(&file);
    if cfg.dev && ctype.starts_with("text/html") && req.range.is_none() {
        let mut html = String::new();
        f.read_to_string(&mut html)?;
        return respond(&mut w, "200 OK", ctype, &[], inject_hook(&html).as_bytes(), head);
    }
    match parse_range(req.range.as_deref(), len) {
        Err(()) => respond(&mut w, "416 Range Not Satisfiable", "text/plain", &[("Content-Range", format!("bytes */{len}"))], b"", head),
        Ok(Some((a, b))) => {
            use std::io::{Seek, SeekFrom};
            f.seek(SeekFrom::Start(a))?;
            let mut body = vec![0u8; (b - a + 1) as usize];
            f.read_exact(&mut body)?;
            let extra = [("Content-Range", format!("bytes {a}-{b}/{len}")), ("Accept-Ranges", "bytes".into())];
            respond(&mut w, "206 Partial Content", ctype, &extra, &body, head)
        }
        Ok(None) => {
            let mut h = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {len}\r\nAccept-Ranges: bytes\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
            );
            if head {
                return w.write_all(h.as_bytes());
            }
            w.write_all(std::mem::take(&mut h).as_bytes())?;
            std::io::copy(&mut f, &mut w)?;
            w.flush()
        }
    }
}

/// gv-mcp's discovery file: `$GV_STATE_DIR/bridge.json` (set by gv-mcp) or `.gravivarg/bridge.json`.
fn bridge_json(project_root: &Path) -> PathBuf {
    std::env::var_os("GV_STATE_DIR").map(PathBuf::from).unwrap_or_else(|| project_root.join(".gravivarg")).join("bridge.json")
}

fn dev_route(w: &mut TcpStream, r: &mut BufReader<TcpStream>, cfg: &Config, log: &PageLog, req: &Req, path: &str) -> std::io::Result<()> {
    let head = req.method == "HEAD";
    match (req.method.as_str(), path) {
        ("GET" | "HEAD", "/__gv/hook.js") => respond(w, "200 OK", "text/javascript; charset=utf-8", &[], HOOK_JS.as_bytes(), head),
        ("GET" | "HEAD", "/__gv/bridge") => match std::fs::read_to_string(bridge_json(&cfg.project_root)) {
            Ok(s) => respond(w, "200 OK", "application/json", &[], s.as_bytes(), head),
            Err(_) => respond(
                w,
                "404 Not Found",
                "application/json",
                &[],
                b"{\"error\":\"no .gravivarg/bridge.json (is gv-mcp running?)\"}",
                head,
            ),
        },
        ("POST", "/__gv/log") => {
            let mut body = vec![0u8; req.content_length.min(4 << 20)];
            r.read_exact(&mut body)?;
            for line in String::from_utf8_lossy(&body).lines() {
                let (kind, msg) = line.split_once('\t').unwrap_or(("log", line));
                let msg = msg.replace("\\n", "\n").replace("\\\\", "\\");
                if cfg.echo {
                    eprintln!("[page {kind}] {msg}");
                }
                log.push(PageEvent { kind: kind.to_string(), msg });
            }
            respond(w, "204 No Content", "text/plain", &[], b"", false)
        }
        _ => respond(w, "404 Not Found", "text/plain", &[], b"unknown dev route\n", head),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range(None, 10), Ok(None));
        assert_eq!(parse_range(Some("bytes=0-3"), 10), Ok(Some((0, 3))));
        assert_eq!(parse_range(Some("bytes=4-"), 10), Ok(Some((4, 9))));
        assert_eq!(parse_range(Some("bytes=-3"), 10), Ok(Some((7, 9))));
        assert_eq!(parse_range(Some("bytes=5-100"), 10), Ok(Some((5, 9))));
        assert_eq!(parse_range(Some("bytes=10-"), 10), Err(()));
        assert_eq!(parse_range(Some("bytes=5-2"), 10), Err(()));
        assert_eq!(parse_range(Some("bytes=0-1,4-5"), 10), Ok(None));
        assert_eq!(parse_range(Some("items=0-1"), 10), Ok(None));
    }

    #[test]
    fn paths_and_hosts() {
        let d = Path::new("/srv");
        assert_eq!(resolve(d, "/a%20b.js?x=1"), Some(PathBuf::from("/srv/a b.js")));
        assert_eq!(resolve(d, "/../etc/passwd"), None);
        assert_eq!(resolve(d, "/%2e%2e/etc"), None);
        assert_eq!(resolve(d, "/x/%zz"), None);
        assert!(host_ok(Some("127.0.0.1:8080")) && host_ok(Some("localhost")) && host_ok(Some("[::1]:9")));
        assert!(!host_ok(Some("evil.example:8080")) && !host_ok(Some("127.0.0.1.evil.com")) && !host_ok(None));
        assert!(dev_caller_ok(None, None) && dev_caller_ok(Some("http://127.0.0.1:8080"), Some("same-origin")));
        assert!(dev_caller_ok(Some("http://localhost:3000"), None) && dev_caller_ok(Some("https://[::1]:9"), None));
        assert!(!dev_caller_ok(Some("https://evil.example"), None) && !dev_caller_ok(Some("null"), None));
        assert!(!dev_caller_ok(None, Some("cross-site")) && !dev_caller_ok(Some("http://127.0.0.1.evil.com"), None));
        assert_eq!(mime(Path::new("a/b.wasm")), "application/wasm");
        assert!(inject_hook("<html><HEAD><title>x</title>").contains("<HEAD><script src=\"/__gv/hook.js\"></script><title>"));
    }

    fn get(port: u16, req: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn serves_files_ranges_and_dev_routes() {
        let dir = std::env::temp_dir().join(format!("xtask-serve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("index.html"), "<html><head></head><body>hi</body></html>").unwrap();
        std::fs::write(dir.join("sub/data.bin"), b"0123456789").unwrap();
        let (port, log) = start(0, Config { dir: dir.clone(), project_root: dir.clone(), dev: true, echo: false }).unwrap();
        let h = format!("Host: 127.0.0.1:{port}\r\n");

        let r = get(port, &format!("GET / HTTP/1.1\r\n{h}\r\n"));
        assert!(r.starts_with("HTTP/1.1 200") && r.contains("text/html") && r.contains("/__gv/hook.js") && r.contains("no-store"), "{r}");
        let r = get(port, &format!("GET /sub/data.bin HTTP/1.1\r\n{h}Range: bytes=2-4\r\n\r\n"));
        assert!(r.starts_with("HTTP/1.1 206") && r.contains("Content-Range: bytes 2-4/10") && r.ends_with("\r\n\r\n234"), "{r}");
        let r = get(port, &format!("HEAD /sub/data.bin HTTP/1.1\r\n{h}\r\n"));
        assert!(r.contains("Content-Length: 10") && r.ends_with("\r\n\r\n"), "{r}");
        let r = get(port, &format!("GET /sub/data.bin HTTP/1.1\r\n{h}Range: bytes=20-\r\n\r\n"));
        assert!(r.starts_with("HTTP/1.1 416"), "{r}");
        assert!(get(port, &format!("GET /nope HTTP/1.1\r\n{h}\r\n")).starts_with("HTTP/1.1 404"));
        assert!(get(port, &format!("GET /../x HTTP/1.1\r\n{h}\r\n")).starts_with("HTTP/1.1 400"));
        assert!(get(port, "GET / HTTP/1.1\r\nHost: rebind.example\r\n\r\n").starts_with("HTTP/1.1 403"));
        assert!(get(port, &format!("GET /__gv/bridge HTTP/1.1\r\n{h}\r\n")).starts_with("HTTP/1.1 404"));
        let body = "warn\tline one\\nline two\nboot\truntime initialized";
        let r = get(port, &format!("POST /__gv/log HTTP/1.1\r\n{h}Content-Length: {}\r\n\r\n{body}", body.len()));
        assert!(r.starts_with("HTTP/1.1 204"), "{r}");
        let ev = log.snapshot();
        assert_eq!(ev.len(), 2);
        assert_eq!((ev[0].kind.as_str(), ev[0].msg.as_str()), ("warn", "line one\nline two"));
        assert_eq!(ev[1].kind, "boot");
        // Another web page must not read the token or inject log lines.
        let r = get(port, &format!("POST /__gv/log HTTP/1.1\r\n{h}Origin: https://evil.example\r\nContent-Length: 5\r\n\r\nboot\tx"));
        assert!(r.starts_with("HTTP/1.1 403"), "{r}");
        let r = get(port, &format!("GET /__gv/bridge HTTP/1.1\r\n{h}Sec-Fetch-Site: cross-site\r\n\r\n"));
        assert!(r.starts_with("HTTP/1.1 403"), "{r}");
        assert_eq!(log.snapshot().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
