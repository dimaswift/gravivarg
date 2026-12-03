//! Wire protocol helpers shared by the transports and the hub.
//!
//! One JSON-RPC 2.0 message per WebSocket text frame.
//! ```text
//! engine → bridge  {"jsonrpc":"2.0","method":"engine.hello","params":{protocol, client_name, instance, pid, engine:{...engine.info}}}
//! bridge → engine  {"jsonrpc":"2.0","id":7,"method":"sim.step","params":{"ticks":60}}
//! engine → bridge  {"jsonrpc":"2.0","id":7,"result":{...}} | {"jsonrpc":"2.0","id":7,"error":{code,message,data}}
//! engine → bridge  {"jsonrpc":"2.0","method":"log","params":{"records":[{seq,tick,level,target,msg}],"dropped":0}}
//! ```
//! The control URL is `ws://<loopback-host>:<port>/engine[/<launch-id>][?paused=1]`; the token is
//! appended as `token=<hex>` by the transport. `/engine/<launch-id>` lets the bridge match an
//! engine it launched (works for `cargo run` and browser tabs where the pid is meaningless).
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Default bridge port (gv-mcp falls back to an ephemeral port when it is taken).
pub const DEFAULT_PORT: u16 = 47800;
/// Discovery file written by gv-mcp, relative to the project root.
pub const BRIDGE_FILE: &str = ".gravivarg/bridge.json";
/// Name of the hello notification (first frame on every connection).
pub const HELLO: &str = "engine.hello";
/// Name of the batched log notification.
pub const LOG: &str = "log";
/// Largest WebSocket message either end accepts (gv-mcp's bridge uses the same number). The
/// hub never sends more: a bigger reply becomes an error reply and log records are cut, so one
/// oversized message cannot drop the link.
pub const MAX_MESSAGE_BYTES: usize = 256 << 20;

/// A parsed `ws://` control URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlUrl {
    pub host: String,
    pub port: u16,
    /// Path including the leading `/` (e.g. `/engine/e3`).
    pub path: String,
    /// Query parameters in order (raw, not percent-decoded; values are expected to be URL-safe).
    pub query: Vec<(String, String)>,
}

impl ControlUrl {
    /// Parse `ws://host[:port][/path][?k=v&...]`. Only plain `ws://` is supported (loopback only).
    pub fn parse(s: &str) -> Result<ControlUrl, String> {
        let rest = s
            .strip_prefix("ws://")
            .ok_or_else(|| format!("control URL '{s}' must start with ws:// (e.g. ws://127.0.0.1:{DEFAULT_PORT}/engine)"))?;
        let (authority, after) = match rest.find(['/', '?']) {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let (path, query_str) = match after.split_once('?') {
            Some((p, q)) => (p, q),
            None => (after, ""),
        };
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            // [::1]:port
            let (h, p) = v6.split_once(']').ok_or_else(|| format!("bad IPv6 host in '{s}'"))?;
            (format!("[{h}]"), p.strip_prefix(':').unwrap_or(""))
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), p),
                None => (authority.to_string(), ""),
            }
        };
        if host.is_empty() {
            return Err(format!("control URL '{s}' has no host"));
        }
        let port = if port.is_empty() {
            DEFAULT_PORT
        } else {
            port.parse::<u16>().map_err(|_| format!("bad port '{port}' in control URL '{s}'"))?
        };
        let query = query_str
            .split('&')
            .filter(|kv| !kv.is_empty())
            .map(|kv| match kv.split_once('=') {
                Some((k, v)) => (k.to_string(), v.to_string()),
                None => (kv.to_string(), String::new()),
            })
            .collect();
        Ok(ControlUrl { host, port, path: if path.is_empty() { "/engine".into() } else { path.to_string() }, query })
    }

    /// True for `127.0.0.1` (any 127/8), `localhost` and `[::1]`. The engine refuses to dial anything else.
    pub fn is_loopback(&self) -> bool {
        let h = self.host.to_ascii_lowercase();
        h == "localhost" || h == "[::1]" || h.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
    }

    pub fn query(&self, key: &str) -> Option<&str> {
        self.query.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    /// True if the URL asks the engine to start paused: `/engine/<id>/paused` (what gv-mcp
    /// uses; survives being nested in a page URL) or `?paused=1|true|yes`.
    pub fn wants_paused(&self) -> bool {
        self.path.split('/').skip(3).any(|seg| seg == "paused") || matches!(self.query("paused"), Some("1" | "true" | "yes" | ""))
    }

    /// `?parent_pid=<pid>`: the process that launched this engine (gv-mcp puts it here for
    /// engines that cannot read their environment, i.e. the wasm build under node). The engine
    /// quits once that process is gone, like with `GV_CONTROL_PARENT_PID` natively.
    pub fn parent_pid(&self) -> Option<u32> {
        self.query("parent_pid")?.parse::<u32>().ok().filter(|p| *p > 1)
    }

    /// `/engine/<id>` → `Some(id)`: the bridge-assigned launch id.
    pub fn launch_id(&self) -> Option<String> {
        let rest = self.path.strip_prefix("/engine/")?;
        let id = rest.split('/').next().unwrap_or("");
        (!id.is_empty()).then(|| id.to_string())
    }

    pub fn host_port(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// Full URL with `token=<token>` appended (replacing any token already in the query).
    pub fn with_token(&self, token: Option<&str>) -> String {
        let mut q: Vec<(String, String)> = self.query.iter().filter(|(k, _)| k != "token").cloned().collect();
        if let Some(t) = token {
            q.push(("token".into(), t.into()));
        }
        Self::format(&self.host, self.port, &self.path, &q)
    }

    /// URL safe to log/show: the token value is replaced by `***`.
    pub fn redacted(&self) -> String {
        let q: Vec<(String, String)> =
            self.query.iter().map(|(k, v)| if k == "token" { (k.clone(), "***".into()) } else { (k.clone(), v.clone()) }).collect();
        Self::format(&self.host, self.port, &self.path, &q)
    }

    fn format(host: &str, port: u16, path: &str, q: &[(String, String)]) -> String {
        let mut s = format!("ws://{host}:{port}{path}");
        for (i, (k, v)) in q.iter().enumerate() {
            s.push(if i == 0 { '?' } else { '&' });
            s.push_str(k);
            if !v.is_empty() {
                s.push('=');
                s.push_str(v);
            }
        }
        s
    }
}

impl std::fmt::Display for ControlUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&Self::format(&self.host, self.port, &self.path, &self.query))
    }
}

/// Contents of `.gravivarg/bridge.json` (written by gv-mcp).
#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct BridgeFile {
    pub port: u16,
    pub token: String,
    #[serde(default)]
    pub pid: u32,
    /// Engine endpoint, e.g. `ws://127.0.0.1:47800/engine` (derived from `port` when absent).
    #[serde(default)]
    pub url: Option<String>,
}

impl BridgeFile {
    pub fn engine_url(&self) -> String {
        self.url.clone().unwrap_or_else(|| format!("ws://127.0.0.1:{}/engine", self.port))
    }
}

/// Walk up from `start` looking for `.gravivarg/bridge.json`.
pub fn find_bridge_file(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(d) = dir {
        let p = d.join(BRIDGE_FILE);
        if p.is_file() {
            return Some(p);
        }
        dir = d.parent();
    }
    None
}

pub fn read_bridge_file(path: &Path) -> Result<BridgeFile, String> {
    let s = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    serde_json::from_str(&s).map_err(|e| format!("{} is not a valid bridge file: {e}", path.display()))
}

/// A JSON-RPC 2.0 notification as a wire string.
pub fn notification(method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string()
}

/// A JSON-RPC 2.0 request as a wire string (used by tests and tools).
pub fn request(id: impl Into<Value>, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id.into(), "method": method, "params": params}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_urls() {
        let u = ControlUrl::parse("ws://127.0.0.1:47811/engine/e3?paused=1").unwrap();
        assert_eq!(u.host, "127.0.0.1");
        assert_eq!(u.port, 47811);
        assert_eq!(u.launch_id().as_deref(), Some("e3"));
        assert!(u.wants_paused());
        assert!(u.is_loopback());
        assert_eq!(u.with_token(Some("abc")), "ws://127.0.0.1:47811/engine/e3?paused=1&token=abc");
        assert_eq!(ControlUrl::parse(&u.with_token(Some("abc"))).unwrap().redacted(), "ws://127.0.0.1:47811/engine/e3?paused=1&token=***");

        let d = ControlUrl::parse("ws://localhost").unwrap();
        assert_eq!((d.port, d.path.as_str(), d.launch_id()), (DEFAULT_PORT, "/engine", None));
        assert!(!d.wants_paused());
        assert_eq!(d.with_token(None), "ws://localhost:47800/engine");

        let v6 = ControlUrl::parse("ws://[::1]:9000/engine?token=old").unwrap();
        assert!(v6.is_loopback());
        assert_eq!(v6.with_token(Some("new")), "ws://[::1]:9000/engine?token=new");

        assert!(ControlUrl::parse("wss://x").is_err());
        assert!(ControlUrl::parse("ws://h:notaport").is_err());
        assert!(!ControlUrl::parse("ws://example.com:80").unwrap().is_loopback());
        assert!(!ControlUrl::parse("ws://127.0.0.1.evil.com:80").unwrap().is_loopback());
        assert!(ControlUrl::parse("ws://127.0.0.2:80").unwrap().is_loopback());
        let p = ControlUrl::parse("ws://127.0.0.1:5/engine/e2/paused").unwrap();
        assert!(p.wants_paused());
        assert_eq!(p.launch_id().as_deref(), Some("e2"));
        assert!(!ControlUrl::parse("ws://127.0.0.1:5/engine/paused").unwrap().wants_paused(), "a launch id named 'paused' is not the flag");
    }

    #[test]
    fn parent_pid_rides_in_the_query() {
        // security-4: gv-mcp passes its pid this way to node engines (no environment there).
        let u = ControlUrl::parse("ws://127.0.0.1:5/engine/e1/paused?parent_pid=4321").unwrap();
        assert_eq!(u.parent_pid(), Some(4321));
        assert_eq!(u.launch_id().as_deref(), Some("e1"));
        assert!(u.wants_paused());
        assert_eq!(u.with_token(Some("t")), "ws://127.0.0.1:5/engine/e1/paused?parent_pid=4321&token=t");
        for bad in ["", "?parent_pid=", "?parent_pid=1", "?parent_pid=x", "?parent_pid=-5"] {
            assert_eq!(ControlUrl::parse(&format!("ws://127.0.0.1:5/engine{bad}")).unwrap().parent_pid(), None, "{bad}");
        }
    }

    #[test]
    fn bridge_file_parses_and_derives_url() {
        let b: BridgeFile = serde_json::from_str(r#"{"port": 47812, "token": "t", "pid": 1, "extra": true}"#).unwrap();
        assert_eq!(b.engine_url(), "ws://127.0.0.1:47812/engine");
    }
}
