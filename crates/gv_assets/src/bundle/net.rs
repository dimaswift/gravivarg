//! Bundle downloads. Native: a background thread per download (`http://` with the small client
//! below, `https://` through the system `curl`). wasm (browser and node): `fetch` in
//! `js/gv_bundle.js`. Completed bytes wait in [`Downloads`] until `gv_assets::pump` installs them
//! between ticks; until then the loading gate counts them (docs/systems/bundles.md "Downloads").
use super::{BundleError, ImportOptions};
use gv_core::api::ReplyToken;
use std::collections::BTreeMap;

/// One download.
pub(crate) struct Download {
    pub url: String,
    pub opts: ImportOptions,
    pub load_mod: bool,
    /// The deferred `bundle.download` request to answer, if any.
    pub token: Option<ReplyToken>,
    pub started: f64,
    /// Seconds after `started` at which the poller gives up, whatever the transfer is doing
    /// (native: a DNS lookup is not bounded by the socket timeouts; the JS glue has its own timer).
    #[cfg_attr(target_os = "emscripten", allow(dead_code))]
    pub timeout_s: f64,
    pub max_bytes: u64,
    pub result: Option<Result<Vec<u8>, BundleError>>,
    #[cfg(not(target_os = "emscripten"))]
    rx: Option<std::sync::mpsc::Receiver<Result<Vec<u8>, BundleError>>>,
}

#[cfg(target_os = "emscripten")]
thread_local! {
    /// Set by [`enable_web_downloads`]; the only reference to the JS import, so binaries that
    /// do not link `js/gv_bundle.js` (and never call it) still link.
    static WEB_START: std::cell::Cell<Option<fn(u64, &str, u64, f64)>> = const { std::cell::Cell::new(None) };
}

/// wasm builds: route `bundle.download` (and `--bundle=<url>`) through `fetch` in
/// `js/gv_bundle.js`. Opt-in like [`crate::io::web_fetch_backend`]: call it only in a binary
/// that links `--js-library=<repo>/crates/gv_assets/js/gv_bundle.js` (the game and gv_engine's
/// tests do, through crates/gv_platform/web_link_args.rs; gv_engine calls this at startup).
/// Without it a download fails at once with `unsupported`. Natively a no-op (downloads need no glue).
pub fn enable_web_downloads() {
    #[cfg(target_os = "emscripten")]
    WEB_START.with(|s| s.set(Some(web::start)));
}

#[derive(Default)]
pub(crate) struct Downloads {
    pub list: BTreeMap<u64, Download>,
    next: u64,
}

/// A download URL with its optional `#sha256=<hex>` fragment split off.
pub fn split_url(url: &str) -> Result<(String, Option<String>), BundleError> {
    let url = url.trim();
    let (base, frag) = match url.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (url, None),
    };
    let sha = match frag {
        None | Some("") => None,
        Some(f) => match f.strip_prefix("sha256=") {
            Some(h) => Some(super::parse_sha256(h)?),
            None => {
                return Err(BundleError::new(
                    "url",
                    format!("unknown URL fragment '#{f}'"),
                    "the only fragment bundles understand is #sha256=<64 hex digits>",
                ));
            }
        },
    };
    let lower = base.to_ascii_lowercase();
    let absolute = lower.starts_with("http://") || lower.starts_with("https://");
    if !absolute && (cfg!(not(target_os = "emscripten")) || base.contains("://") || base.is_empty()) {
        return Err(BundleError::new(
            "url",
            format!("'{base}' is not an http:// or https:// URL"),
            if base.contains("://") {
                "bundles download over http or https only"
            } else {
                "bundle.import {\"path\": ...} reads files; downloads need http(s)://host/file.gvpk"
            },
        ));
    }
    check_chars(base)?;
    Ok((base.to_string(), sha))
}

/// URLs (the first one and every redirect target) never carry spaces or control characters: a
/// raw LF in a `Location` would otherwise end up in the next request line.
fn check_chars(url: &str) -> Result<(), BundleError> {
    if url.chars().any(|c| c.is_control() || c == ' ') {
        return Err(BundleError::new("url", "the URL has spaces or control characters", "percent-encode them (%20)")
            .with("url", url.escape_debug().to_string()));
    }
    Ok(())
}

impl Downloads {
    /// Start downloading. `max_bytes` caps the body (the bundle file limit).
    pub fn start(
        &mut self,
        url: String,
        opts: ImportOptions,
        load_mod: bool,
        token: Option<ReplyToken>,
        max_bytes: u64,
        timeout_s: f64,
    ) -> u64 {
        self.next += 1;
        let id = self.next;
        #[allow(unused_mut)]
        let mut d = Download {
            url: url.clone(),
            opts,
            load_mod,
            token,
            started: gv_core::perf::now(),
            timeout_s,
            max_bytes,
            result: None,
            #[cfg(not(target_os = "emscripten"))]
            rx: None,
        };
        #[cfg(not(target_os = "emscripten"))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let spawned = std::thread::Builder::new().name(format!("gv-bundle-dl-{id}")).spawn(move || {
                let _ = tx.send(native::fetch(&url, max_bytes, timeout_s));
            });
            match spawned {
                Ok(_) => d.rx = Some(rx),
                Err(e) => d.result = Some(Err(BundleError::new("network", format!("cannot start a download thread: {e}"), "try again"))),
            }
        }
        #[cfg(target_os = "emscripten")]
        match WEB_START.with(std::cell::Cell::get) {
            Some(start) => start(id, &url, max_bytes, timeout_s),
            None => {
                d.result = Some(Err(BundleError::new(
                    "unsupported",
                    "this wasm build cannot download (no fetch glue)",
                    "link crates/gv_assets/js/gv_bundle.js (--js-library) and call gv_assets::bundle::net::enable_web_downloads() at startup, as gv_engine does",
                )
                .with("url", &url)))
            }
        }
        self.list.insert(id, d);
        id
    }

    /// Collect finished transfers (called from `Assets::poll`).
    pub fn poll(&mut self) {
        #[cfg(not(target_os = "emscripten"))]
        let now = gv_core::perf::now();
        #[cfg(not(target_os = "emscripten"))]
        for d in self.list.values_mut() {
            if d.result.is_none()
                && let Some(rx) = &d.rx
            {
                match rx.try_recv() {
                    Ok(r) => d.result = Some(r),
                    // The thread checks its deadline between reads; a lookup or connect that
                    // hangs is cut off here (one second of grace; the thread is left to end).
                    Err(std::sync::mpsc::TryRecvError::Empty) if now - d.started > d.timeout_s + 1.0 => {
                        d.result = Some(Err(native::timeout(&d.url)));
                        d.rx = None;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        d.result = Some(Err(BundleError::new("network", "the download thread ended without a result", "try again")))
                    }
                }
            }
        }
        #[cfg(target_os = "emscripten")]
        for (id, r) in web::take_done() {
            if let Some(d) = self.list.get_mut(&id)
                && d.result.is_none()
            {
                d.result = Some(r);
            }
        }
    }

    /// Downloads that hold the loading gate (in flight, or done and not installed yet).
    pub fn pending(&self) -> usize {
        self.list.len()
    }

    /// Remove and return the finished downloads that no earlier download is still waiting for,
    /// in the order they started: bundles install in that order whatever the network does (a
    /// dependency started first is there before its dependents; `script.Mods` order, which the
    /// state hash covers, does not depend on timing).
    pub fn take_finished(&mut self) -> Vec<(u64, Download)> {
        let done: Vec<u64> = self.list.iter().take_while(|(_, d)| d.result.is_some()).map(|(id, _)| *id).collect();
        done.into_iter().filter_map(|id| self.list.remove(&id).map(|d| (id, d))).collect()
    }
}

/// HTTP status / transport failures as bundle errors with hints.
pub(crate) fn http_error(url: &str, status: i32, detail: &str) -> BundleError {
    let (msg, hint) = match status {
        404 | 410 => {
            (format!("HTTP {status}: nothing at {url}"), "check the URL (bundle.export's file must be served at that path)".to_string())
        }
        401 | 403 => (
            format!("HTTP {status}: the server refuses {url}"),
            "bundles download without credentials; publish the file publicly".to_string(),
        ),
        s if (300..400).contains(&s) => (format!("HTTP {s}: too many or broken redirects for {url}"), "link the final URL".to_string()),
        s if s >= 400 => (
            format!("HTTP {s} for {url}{}", if detail.is_empty() { String::new() } else { format!(": {detail}") }),
            "the server failed; try again or check it".to_string(),
        ),
        _ => (format!("download of {url} failed: {detail}"), "check the URL and that the server is reachable".to_string()),
    };
    BundleError::new("network", msg, hint).with("url", url).with("status", status)
}

pub(crate) fn too_large(url: &str, max: u64) -> BundleError {
    BundleError::new(
        "too_large",
        format!("{url} is larger than {max} bytes"),
        "the bundle file limit stops the download; is it the right file?",
    )
    .with("url", url)
    .with("limit", max)
}

#[cfg(not(target_os = "emscripten"))]
pub mod native {
    //! The native downloader: a minimal HTTP/1.1 client for `http://` (redirects, chunked
    //! bodies, size cap, timeouts) and the system `curl` for `https://`.
    use super::{BundleError, http_error, too_large};
    use std::{
        io::{Read, Write},
        net::{TcpStream, ToSocketAddrs},
        time::{Duration, Instant},
    };

    const MAX_REDIRECTS: usize = 5;
    const MAX_HEADER: usize = 64 << 10;

    /// Fetch `url` (http or https) into memory, at most `max` bytes, within `timeout_s`.
    pub fn fetch(url: &str, max: u64, timeout_s: f64) -> Result<Vec<u8>, BundleError> {
        let deadline = Instant::now() + Duration::from_secs_f64(timeout_s.clamp(0.1, 3600.0));
        let mut url = url.to_string();
        for _ in 0..=MAX_REDIRECTS {
            super::check_chars(&url)?;
            if url.to_ascii_lowercase().starts_with("https://") {
                return curl(&url, max, deadline);
            }
            match get(&url, max, deadline)? {
                Fetched::Body(b) => return Ok(b),
                Fetched::Redirect(to) => url = to,
            }
        }
        Err(http_error(&url, 310, "more than 5 redirects"))
    }

    enum Fetched {
        Body(Vec<u8>),
        Redirect(String),
    }

    #[derive(Debug)]
    struct Url {
        host: String,
        port: u16,
        /// Path + query, starting with '/'.
        target: String,
        /// `Host:` header value.
        authority: String,
    }

    fn parse(url: &str) -> Result<Url, BundleError> {
        let bad =
            |m: &str| BundleError::new("url", format!("bad URL '{url}': {m}"), "use http://host[:port]/path/file.gvpk").with("url", url);
        let rest = url.get(7..).filter(|_| url[..7].eq_ignore_ascii_case("http://")).ok_or_else(|| bad("not http://"))?;
        let (authority, target) = match rest.find(['/', '?']) {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        if authority.contains('@') {
            return Err(bad("credentials in URLs are not sent"));
        }
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (h, after) = v6.split_once(']').ok_or_else(|| bad("unclosed IPv6 bracket"))?;
            let port = match after.strip_prefix(':') {
                Some(p) => p.parse().map_err(|_| bad("bad port"))?,
                None if after.is_empty() => 80,
                None => return Err(bad("junk after the IPv6 address")),
            };
            (h.to_string(), port)
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), p.parse().map_err(|_| bad("bad port"))?),
                None => (authority.to_string(), 80),
            }
        };
        if host.is_empty() {
            return Err(bad("no host"));
        }
        let target = if target.starts_with('?') { format!("/{target}") } else { target.to_string() };
        Ok(Url { host, port, target, authority: authority.to_string() })
    }

    fn left(deadline: Instant) -> Option<Duration> {
        deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())
    }

    pub(crate) fn timeout(url: &str) -> BundleError {
        BundleError::new("timeout", format!("downloading {url} took too long"), "pass a larger timeout_s, or check the server")
            .with("url", url)
    }

    fn get(url: &str, max: u64, deadline: Instant) -> Result<Fetched, BundleError> {
        let u = parse(url)?;
        let net = |e: std::io::Error| {
            if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) {
                return timeout(url);
            }
            let hint = if e.kind() == std::io::ErrorKind::ConnectionRefused {
                "nothing listens there: is the server running, and is the port right?"
            } else {
                "check the URL and that the server is reachable"
            };
            BundleError::new("network", format!("download of {url} failed: {e}"), hint).with("url", url)
        };
        let addrs: Vec<_> = (u.host.as_str(), u.port).to_socket_addrs().map_err(net)?.collect();
        let mut last = None;
        let mut stream = None;
        for a in addrs {
            let Some(t) = left(deadline) else { return Err(timeout(url)) };
            match TcpStream::connect_timeout(&a, t) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => last = Some(e),
            }
        }
        let mut s = match stream {
            Some(s) => s,
            None => return Err(net(last.unwrap_or_else(|| std::io::Error::other("no address")))),
        };
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: gravivarg/{}\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
            u.target,
            u.authority,
            gv_core::ENGINE_VERSION
        );
        s.set_write_timeout(left(deadline)).map_err(net)?;
        s.write_all(req.as_bytes()).map_err(net)?;
        let mut r = Reader { s, buf: Vec::new(), pos: 0, deadline, url: url.to_string() };
        let head = r.until_blank_line()?;
        let head = String::from_utf8_lossy(&head).into_owned();
        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap_or_default();
        let status: i32 =
            status_line.split(' ').nth(1).and_then(|c| c.parse().ok()).filter(|_| status_line.starts_with("HTTP/1.")).ok_or_else(|| {
                BundleError::new("network", format!("{url}: not an HTTP/1.x response ({status_line:?})"), "is it an HTTP server?")
                    .with("url", url)
            })?;
        let mut headers = Vec::new();
        for l in lines.filter(|l| !l.is_empty()) {
            if let Some((k, v)) = l.split_once(':') {
                headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
            }
        }
        let header = |k: &str| headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = header("location").ok_or_else(|| http_error(url, status, "redirect without Location"))?;
            return Ok(Fetched::Redirect(join(url, loc)));
        }
        if status != 200 {
            return Err(http_error(url, status, ""));
        }
        if let Some(enc) = header("content-encoding").filter(|e| !e.eq_ignore_ascii_case("identity")) {
            return Err(BundleError::new(
                "network",
                format!("{url} was sent {enc}-encoded although identity was asked for"),
                "serve the .gvpk as is (it is compressed already)",
            )
            .with("url", url));
        }
        let chunked = header("transfer-encoding").is_some_and(|t| t.to_ascii_lowercase().contains("chunked"));
        let body = if chunked {
            r.chunked(max)?
        } else if let Some(cl) = header("content-length") {
            let n: u64 = cl
                .parse()
                .map_err(|_| BundleError::new("network", format!("{url}: bad Content-Length '{cl}'"), "fix the server").with("url", url))?;
            if n > max {
                return Err(too_large(url, max));
            }
            r.exact(n as usize)?
        } else {
            r.until_eof(max)?
        };
        Ok(Fetched::Body(body))
    }

    /// Resolve a redirect target against the URL it came from (RFC 3986 §5.2, dot segments
    /// removed).
    fn join(base: &str, loc: &str) -> String {
        if loc.contains("://") {
            return loc.to_string();
        }
        let scheme_end = base.find("://").map_or(0, |i| i + 3);
        let host_end = base[scheme_end..].find(['/', '?', '#']).map_or(base.len(), |i| scheme_end + i);
        if loc.starts_with("//") {
            return format!("{}{}", &base[..scheme_end - 2], loc);
        }
        let origin = &base[..host_end];
        let target = if loc.starts_with('/') {
            loc.to_string()
        } else {
            let path = &base[host_end..base.find(['?', '#']).unwrap_or(base.len()).max(host_end)];
            let dir = path.rfind('/').map_or("", |i| &path[..i]);
            format!("{dir}/{loc}")
        };
        format!("{origin}{}", remove_dot_segments(&target))
    }

    /// `/a/b/../c/./d` -> `/a/c/d` (the query is kept as is).
    fn remove_dot_segments(target: &str) -> String {
        let (path, query) = match target.find(['?', '#']) {
            Some(i) => (&target[..i], &target[i..]),
            None => (target, ""),
        };
        let mut out: Vec<&str> = Vec::new();
        let segs: Vec<&str> = path.split('/').skip(1).collect();
        for (i, seg) in segs.iter().enumerate() {
            let last = i + 1 == segs.len();
            match *seg {
                "." => {
                    if last {
                        out.push("");
                    }
                }
                ".." => {
                    out.pop();
                    if last {
                        out.push("");
                    }
                }
                s => out.push(s),
            }
        }
        format!("/{}{query}", out.join("/"))
    }

    struct Reader {
        s: TcpStream,
        buf: Vec<u8>,
        pos: usize,
        deadline: Instant,
        url: String,
    }
    impl Reader {
        /// Read more bytes into `buf`; Ok(false) at EOF.
        fn fill(&mut self) -> Result<bool, BundleError> {
            let Some(t) = left(self.deadline) else { return Err(timeout(&self.url)) };
            self.s.set_read_timeout(Some(t)).map_err(|e| BundleError::new("network", e.to_string(), "try again"))?;
            let mut tmp = [0u8; 64 << 10];
            match self.s.read(&mut tmp) {
                Ok(0) => Ok(false),
                Ok(n) => {
                    if self.pos > 0 && self.pos == self.buf.len() {
                        self.buf.clear();
                        self.pos = 0;
                    }
                    self.buf.extend_from_slice(&tmp[..n]);
                    Ok(true)
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => Err(timeout(&self.url)),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => Ok(true),
                Err(e) => Err(BundleError::new("network", format!("reading {}: {e}", self.url), "try again").with("url", &self.url)),
            }
        }
        fn eof_err(&self) -> BundleError {
            BundleError::new("network", format!("{}: the connection closed early (truncated response)", self.url), "try again")
                .with("url", &self.url)
        }
        fn until_blank_line(&mut self) -> Result<Vec<u8>, BundleError> {
            loop {
                if let Some(i) = self.buf[self.pos..].windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = self.buf[self.pos..self.pos + i].to_vec();
                    self.pos += i + 4;
                    return Ok(head);
                }
                if self.buf.len() - self.pos > MAX_HEADER {
                    return Err(BundleError::new(
                        "network",
                        format!("{}: response headers exceed {MAX_HEADER} bytes", self.url),
                        "is it an HTTP server?",
                    ));
                }
                if !self.fill()? {
                    return Err(self.eof_err());
                }
            }
        }
        fn line(&mut self) -> Result<String, BundleError> {
            loop {
                if let Some(i) = self.buf[self.pos..].windows(2).position(|w| w == b"\r\n") {
                    let l = String::from_utf8_lossy(&self.buf[self.pos..self.pos + i]).into_owned();
                    self.pos += i + 2;
                    return Ok(l);
                }
                if self.buf.len() - self.pos > 4096 {
                    return Err(BundleError::new("network", format!("{}: bad chunked encoding", self.url), "fix the server"));
                }
                if !self.fill()? {
                    return Err(self.eof_err());
                }
            }
        }
        fn exact(&mut self, n: usize) -> Result<Vec<u8>, BundleError> {
            let mut out = Vec::with_capacity(n.min(16 << 20));
            while out.len() < n {
                if self.pos == self.buf.len() && !self.fill()? {
                    return Err(self.eof_err());
                }
                let take = (n - out.len()).min(self.buf.len() - self.pos);
                out.extend_from_slice(&self.buf[self.pos..self.pos + take]);
                self.pos += take;
            }
            Ok(out)
        }
        fn until_eof(&mut self, max: u64) -> Result<Vec<u8>, BundleError> {
            let mut out = Vec::new();
            loop {
                out.extend_from_slice(&self.buf[self.pos..]);
                self.pos = self.buf.len();
                if out.len() as u64 > max {
                    return Err(too_large(&self.url, max));
                }
                if !self.fill()? {
                    return Ok(out);
                }
            }
        }
        fn chunked(&mut self, max: u64) -> Result<Vec<u8>, BundleError> {
            let mut out = Vec::new();
            loop {
                let l = self.line()?;
                let size = u64::from_str_radix(l.split(';').next().unwrap_or("").trim(), 16)
                    .map_err(|_| BundleError::new("network", format!("{}: bad chunk size '{l}'", self.url), "fix the server"))?;
                if size == 0 {
                    // Trailers, then the blank line.
                    while !self.line()?.is_empty() {}
                    return Ok(out);
                }
                if size > max.saturating_sub(out.len() as u64) {
                    return Err(too_large(&self.url, max));
                }
                let c = self.exact(size as usize)?;
                out.extend(c);
                if !self.line()?.is_empty() {
                    return Err(BundleError::new("network", format!("{}: bad chunked encoding", self.url), "fix the server"));
                }
            }
        }
    }

    /// `https://` through the system curl (no shell, no config file; https only, also for
    /// redirects).
    fn curl(url: &str, max: u64, deadline: Instant) -> Result<Vec<u8>, BundleError> {
        use std::process::{Command, Stdio};
        let secs = left(deadline).ok_or_else(|| timeout(url))?.as_secs_f64().ceil().max(1.0);
        let mut child = Command::new("curl")
            // -q first: ignore ~/.curlrc (it could add credentials, cookies, -k or proxies).
            // Redirects stay on https (no downgrade to http).
            .args(["-q", "-sS", "--fail", "-L", "--max-redirs", "5", "--proto", "=https", "--proto-redir", "=https"])
            .args(["--max-filesize", &max.to_string(), "--max-time", &format!("{secs}"), "-H", "Accept-Encoding: identity", "-A"])
            .arg(format!("gravivarg/{}", gv_core::ENGINE_VERSION))
            .arg("--")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                BundleError::new(
                    "unsupported",
                    format!("https downloads use the system curl, which did not start: {e}"),
                    "install curl, or serve the bundle over http://, or download it yourself and use bundle.import",
                )
            })?;
        let mut out = Vec::new();
        let mut stdout = child.stdout.take().expect("piped");
        let mut buf = [0u8; 64 << 10];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    out.extend_from_slice(&buf[..n]);
                    if out.len() as u64 > max {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(too_large(url, max));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(BundleError::new("network", format!("reading curl's output: {e}"), "try again"));
                }
            }
        }
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        let st = child.wait().map_err(|e| BundleError::new("network", e.to_string(), "try again"))?;
        match st.code() {
            Some(0) => Ok(out),
            Some(63) => Err(too_large(url, max)),
            Some(28) => Err(timeout(url)),
            Some(22) => {
                let code = err.split("error: ").nth(1).and_then(|s| s.trim().parse::<i32>().ok()).unwrap_or(400);
                Err(http_error(url, code, err.trim()))
            }
            _ => Err(http_error(url, 0, err.trim())),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn redirects_resolve() {
            assert_eq!(join("http://h:1/a/b.gvpk", "c.gvpk"), "http://h:1/a/c.gvpk");
            assert_eq!(join("http://h:1/a/b.gvpk", "/c.gvpk"), "http://h:1/c.gvpk");
            assert_eq!(join("http://h:1/a/b.gvpk", "//x/c"), "http://x/c");
            assert_eq!(join("http://h:1", "c"), "http://h:1/c");
            assert_eq!(join("http://h/a/b?q=/x", "c"), "http://h/a/c");
            assert_eq!(join("http://h/a", "https://y/z"), "https://y/z");
            // Regression: dot segments of relative redirects are resolved (a server answered
            // 404 to the literal "/dir/../len").
            assert_eq!(join("http://h/dir/rel", "../len"), "http://h/len");
            assert_eq!(join("http://h/a/b/c", "./d/../e?x=../y"), "http://h/a/b/e?x=../y");
            assert_eq!(join("http://h/a", "../../../x"), "http://h/x");
            assert_eq!(join("http://h/a/b", "/x/./y/.."), "http://h/x/");
            assert_eq!(join("http://h?q", "z"), "http://h/z");
        }
        #[test]
        fn urls_parse() {
            let u = parse("http://127.0.0.1:8080/x/y.gvpk?a=1").unwrap();
            assert_eq!((u.host.as_str(), u.port, u.target.as_str()), ("127.0.0.1", 8080, "/x/y.gvpk?a=1"));
            let u = parse("http://[::1]:9/").unwrap();
            assert_eq!((u.host.as_str(), u.port), ("::1", 9));
            assert_eq!(parse("http://host?x").unwrap().target, "/?x");
            assert!(parse("http://user:pw@host/").unwrap_err().message.contains("credentials"));
            assert!(parse("http://:80/").is_err());
            assert!(parse("http://h:99999/").is_err());
        }
    }
}

#[cfg(all(test, not(target_os = "emscripten")))]
mod poll_tests {
    use super::*;

    /// Review: a DNS lookup is not bounded by the socket timeouts, so a download whose thread hung
    /// there held the loading gate forever. The poller ends it at its deadline.
    #[test]
    fn the_poller_ends_a_download_whose_thread_hangs() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut d = Downloads::default();
        let mk = |started: f64, rx| Download {
            url: "http://hangs.invalid/x.gvpk".into(),
            opts: ImportOptions::default(),
            load_mod: false,
            token: None,
            started,
            timeout_s: 1.0,
            max_bytes: 100,
            result: None,
            rx: Some(rx),
        };
        let now = gv_core::perf::now();
        d.list.insert(1, mk(now, rx));
        d.poll();
        assert!(d.list[&1].result.is_none(), "within its time it keeps waiting");
        let (_tx2, rx2) = std::sync::mpsc::channel();
        d.list.insert(2, mk(now - 5.0, rx2));
        d.poll();
        assert_eq!(d.list[&2].result.as_ref().unwrap().as_ref().unwrap_err().check, "timeout");
        assert!(d.take_finished().is_empty(), "2 waits for 1, started before it");
        tx.send(Ok(vec![1])).unwrap();
        d.poll();
        assert_eq!(d.take_finished().iter().map(|(id, _)| *id).collect::<Vec<_>>(), [1, 2]);
    }
}

#[cfg(target_os = "emscripten")]
mod web {
    //! Glue to `js/gv_bundle.js` (fetch with a byte cap). Completions are queued by JS and
    //! drained by [`take_done`] in `Assets::poll`.
    use super::{BundleError, http_error, too_large};
    use std::{cell::RefCell, collections::BTreeMap};

    unsafe extern "C" {
        fn gv_bundle_fetch(id: f64, url: *const u8, url_len: usize, max_bytes: f64, timeout_ms: f64);
    }

    thread_local! {
        static BUFFERS: RefCell<BTreeMap<u64, Vec<u8>>> = const { RefCell::new(BTreeMap::new()) };
        static URLS: RefCell<BTreeMap<u64, (String, u64)>> = const { RefCell::new(BTreeMap::new()) };
        static DONE: RefCell<Vec<(u64, Result<Vec<u8>, BundleError>)>> = const { RefCell::new(Vec::new()) };
    }

    pub fn start(id: u64, url: &str, max_bytes: u64, timeout_s: f64) {
        URLS.with(|u| u.borrow_mut().insert(id, (url.to_string(), max_bytes)));
        // SAFETY: plain JS import; JS copies the URL before returning.
        unsafe { gv_bundle_fetch(id as f64, url.as_ptr(), url.len(), max_bytes as f64, timeout_s * 1000.0) };
    }

    pub fn take_done() -> Vec<(u64, Result<Vec<u8>, BundleError>)> {
        DONE.with(|d| std::mem::take(&mut *d.borrow_mut()))
    }

    /// Called from JS: a Rust-owned buffer for the body (or an error message).
    #[unsafe(no_mangle)]
    pub extern "C" fn gv_bundle_alloc(id: f64, len: usize) -> *mut u8 {
        BUFFERS.with(|m| {
            let mut v = vec![0u8; len];
            let p = v.as_mut_ptr();
            m.borrow_mut().insert(id as u64, v);
            p
        })
    }

    /// Called from JS when a download ended. `status`: 200 = the buffer is the body; another
    /// HTTP status; -1 network error (or CORS), -2 timeout/aborted, -4 too large, -5 bad URL
    /// (for negative statuses the buffer holds a message).
    #[unsafe(no_mangle)]
    pub extern "C" fn gv_bundle_done(id: f64, status: i32, len: usize) {
        let id = id as u64;
        let mut bytes = BUFFERS.with(|m| m.borrow_mut().remove(&id)).unwrap_or_default();
        bytes.truncate(len);
        let (url, max) = URLS.with(|u| u.borrow_mut().remove(&id)).unwrap_or_default();
        let msg = || String::from_utf8_lossy(&bytes).into_owned();
        let r = match status {
            200 => {
                if bytes.len() as u64 > max {
                    Err(too_large(&url, max))
                } else {
                    Ok(std::mem::take(&mut bytes))
                }
            }
            -1 => Err(BundleError::new(
                "network",
                format!("download of {url} failed: {}", msg()),
                "check the URL; a server on another origin must send Access-Control-Allow-Origin (CORS) for the browser to read it",
            )
            .with("url", &url)),
            -2 => {
                Err(BundleError::new("timeout", format!("downloading {url} took too long"), "pass a larger timeout_s, or check the server")
                    .with("url", &url))
            }
            -4 => Err(too_large(&url, max)),
            -5 => Err(BundleError::new("url", format!("'{url}': {}", msg()), "use an http(s):// URL").with("url", &url)),
            s => Err(http_error(&url, s, &msg())),
        };
        DONE.with(|d| d.borrow_mut().push((id, r)));
    }
}
