//! Small helpers: tokens, time, structured bridge errors, file tails, URL encoding.
use serde_json::{Value, json};
use std::{
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

/// Bridge-side error codes (engine errors keep their own codes).
pub mod codes {
    pub const NO_ENGINE: i32 = -32010;
    pub const UNKNOWN_ENGINE: i32 = -32011;
    pub const DISCONNECTED: i32 = -32012;
    pub const TIMEOUT: i32 = -32013;
    pub const LAUNCH_FAILED: i32 = -32014;
    pub const BAD_ARGS: i32 = -32015;
    pub const BAD_REPLY: i32 = -32016;
}

/// A structured error in the engine's shape `{code, message, data: {hint, ...}}`.
pub fn err(code: i32, message: impl Into<String>, hint: impl Into<String>) -> Value {
    json!({"code": code, "message": message.into(), "data": {"hint": hint.into()}})
}

/// Add a field to an error's `data`.
pub fn with(mut e: Value, key: &str, v: Value) -> Value {
    if !e["data"].is_object() {
        e["data"] = json!({});
    }
    e["data"][key] = v;
    e
}

/// 128-bit random hex token (OS randomness; falls back to hashed time/pid).
pub fn random_token() -> String {
    let mut bytes = [0u8; 16];
    let ok = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).is_ok();
    if !ok {
        use std::hash::{BuildHasher, Hasher};
        for (i, chunk) in bytes.chunks_mut(8).enumerate() {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
            h.write_u32(std::process::id());
            h.write_usize(i);
            chunk.copy_from_slice(&h.finish().to_le_bytes());
        }
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Constant-time string comparison (token checks).
pub fn ct_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Last `n` lines of a text file (reads at most the final 256 KiB).
pub fn tail_lines(path: &Path, n: usize) -> Vec<String> {
    let Ok(mut f) = std::fs::File::open(path) else { return Vec::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(256 * 1024);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].iter().map(|l| l.to_string()).collect()
}

/// Percent-encode a URL query value, keeping `:` and `/` readable (ws:// URLs).
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Project root: `--root`/`GV_ROOT`, else the nearest ancestor of cwd with a workspace Cargo.toml.
pub fn find_root(explicit: Option<PathBuf>) -> PathBuf {
    if let Some(r) = explicit.or_else(|| std::env::var_os("GV_ROOT").map(PathBuf::from)) {
        return r;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut dir = Some(cwd.as_path());
    while let Some(d) = dir {
        if std::fs::read_to_string(d.join("Cargo.toml")).is_ok_and(|s| s.contains("[workspace]")) {
            return d.to_path_buf();
        }
        dir = d.parent();
    }
    cwd
}

/// The bridge token: never shown in tool results (see [`pretty`]).
static SECRET: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Register the bridge token so tool output redacts it (one bridge per process).
pub fn set_secret(token: &str) {
    let _ = SECRET.set(token.to_string());
}

/// Tool result text: compact JSON with the bridge token replaced by `<token>`. Engines may echo
/// it (a node engine gets it in argv, and `engine.mode` returns its args).
pub fn pretty(v: &Value) -> String {
    let s = serde_json::to_string(v).unwrap_or_else(|_| v.to_string());
    match SECRET.get() {
        Some(t) if !t.is_empty() && s.contains(t.as_str()) => s.replace(t.as_str(), "<token>"),
        _ => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_hex() {
        let a = random_token();
        let b = random_token();
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert!(ct_eq(&a, &a.clone()) && !ct_eq(&a, &b) && !ct_eq(&a, "x"));
    }

    #[test]
    fn tool_text_redacts_the_token() {
        set_secret("0123456789abcdef0123456789abcdef");
        let s = pretty(&json!({"args": ["--control-token=0123456789abcdef0123456789abcdef"]}));
        assert_eq!(s, r#"{"args":["--control-token=<token>"]}"#);
    }

    #[test]
    fn url_encoding_keeps_ws_urls_readable() {
        assert_eq!(url_encode("ws://127.0.0.1:1/engine/e1"), "ws://127.0.0.1:1/engine/e1");
        assert_eq!(url_encode("a b&c=d"), "a%20b%26c%3Dd");
    }
}
