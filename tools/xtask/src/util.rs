//! Shared helpers: errors, argument parsing, running commands, workspace layout.
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

/// A task failure (exit 1) or a usage error (exit 2).
#[derive(Debug)]
pub struct Fail {
    pub msg: String,
    pub usage: bool,
}

impl Fail {
    pub fn new(msg: impl Into<String>) -> Fail {
        Fail { msg: msg.into(), usage: false }
    }
    pub fn usage(msg: impl Into<String>) -> Fail {
        Fail { msg: msg.into(), usage: true }
    }
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Fail {
        Fail::new(e.to_string())
    }
}

/// Minimal option parser: `--flag`, `--key value`, `--key=value`, positionals.
pub struct Args {
    items: Vec<String>,
}

impl Args {
    pub fn new(a: &[String]) -> Args {
        Args { items: a.to_vec() }
    }

    pub fn flag(&mut self, name: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|a| a != name);
        self.items.len() != before
    }

    pub fn opt(&mut self, name: &str) -> Result<Option<String>, Fail> {
        let prefix = format!("{name}=");
        if let Some(i) = self.items.iter().position(|a| a.starts_with(&prefix)) {
            return Ok(Some(self.items.remove(i)[prefix.len()..].to_string()));
        }
        if let Some(i) = self.items.iter().position(|a| a == name) {
            if i + 1 >= self.items.len() {
                return Err(Fail::usage(format!("{name} needs a value")));
            }
            self.items.remove(i);
            return Ok(Some(self.items.remove(i)));
        }
        Ok(None)
    }

    /// Remaining positionals (errors on unknown `--options`).
    pub fn finish(self) -> Result<Vec<String>, Fail> {
        if let Some(bad) = self.items.iter().find(|a| a.starts_with("--")) {
            return Err(Fail::usage(format!("unknown option '{bad}'")));
        }
        Ok(self.items)
    }
}

/// Workspace root (tools/xtask/../..).
pub fn root() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors().nth(2).map(Path::to_path_buf).unwrap_or_else(|| here.to_path_buf())
}

pub fn cargo() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".into())
}

pub fn cargo_cmd() -> Command {
    let mut c = Command::new(cargo());
    c.current_dir(root());
    c
}

fn show(cmd: &Command) -> String {
    let mut s = cmd.get_program().to_string_lossy().into_owned();
    if s.ends_with("/cargo") || s == cargo() {
        s = "cargo".into();
    }
    for a in cmd.get_args() {
        let a = a.to_string_lossy();
        if a.contains(' ') {
            s.push_str(&format!(" '{a}'"));
        } else {
            s.push(' ');
            s.push_str(&a);
        }
    }
    s
}

/// Run a command (inheriting stdio), echoing it first.
pub fn run(cmd: &mut Command) -> Result<(), Fail> {
    let shown = show(cmd);
    eprintln!("$ {shown}");
    let status = cmd.status().map_err(|e| Fail::new(format!("cannot run `{shown}`: {e}")))?;
    if status.success() { Ok(()) } else { Err(Fail::new(format!("`{shown}` failed ({status})"))) }
}

/// stdout of a successful command, trimmed.
pub fn capture(cmd: &mut Command) -> Option<String> {
    let out = cmd.output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Both streams of a command (for tools that print versions to stderr), if it ran at all.
pub fn capture_any(cmd: &mut Command) -> Option<(bool, String)> {
    let out = cmd.output().ok()?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    Some((out.status.success(), s.trim().to_string()))
}

pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}

/// Chrome/Chromium for headless runs ($GV_CHROME first).
pub fn find_chrome() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("GV_CHROME").map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    let mac = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
    ];
    mac.iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .or_else(|| ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"].iter().find_map(|n| which(n)))
}

/// Workspace member package names, from the root Cargo.toml `members` globs (`dir/*` or `dir`).
pub fn members() -> Vec<String> {
    let root = root();
    let Ok(toml) = std::fs::read_to_string(root.join("Cargo.toml")) else { return Vec::new() };
    let mut dirs = Vec::new();
    for pat in member_patterns(&toml) {
        if let Some(parent) = pat.strip_suffix("/*") {
            if let Ok(rd) = std::fs::read_dir(root.join(parent)) {
                let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.join("Cargo.toml").is_file()).collect();
                v.sort();
                dirs.extend(v);
            }
        } else {
            dirs.push(root.join(&pat));
        }
    }
    dirs.iter().filter_map(|d| package_name(&std::fs::read_to_string(d.join("Cargo.toml")).ok()?)).collect()
}

/// `members = ["a/*", "b"]` from `[workspace]` (single- or multi-line array).
pub fn member_patterns(toml: &str) -> Vec<String> {
    let Some(start) = toml.find("members") else { return Vec::new() };
    let rest = &toml[start..];
    let (Some(open), Some(close)) = (rest.find('['), rest.find(']')) else { return Vec::new() };
    rest[open + 1..close]
        .split(',')
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
        .collect()
}

/// `name = "..."` from the `[package]` table.
pub fn package_name(toml: &str) -> Option<String> {
    let pkg = &toml[toml.find("[package]")?..];
    for line in pkg.lines().skip(1) {
        let l = line.trim();
        if l.starts_with('[') {
            break;
        }
        if let Some(v) = l.strip_prefix("name").map(str::trim_start).and_then(|v| v.strip_prefix('=')) {
            return Some(v.trim().trim_matches('"').to_string());
        }
    }
    None
}

/// Recursively copy `src` into `dst` (skips dotfiles). Returns bytes copied.
pub fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<u64> {
    std::fs::create_dir_all(dst)?;
    let mut total = 0;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let name = e.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let (from, to) = (e.path(), dst.join(&name));
        if e.file_type()?.is_dir() {
            total += copy_dir(&from, &to)?;
        } else {
            total += std::fs::copy(&from, &to)?;
        }
    }
    Ok(total)
}

/// Named steps with timings, summarized at the end (check / ci).
pub struct Steps {
    done: Vec<(String, bool, f64)>,
}

impl Steps {
    pub fn new() -> Steps {
        Steps { done: Vec::new() }
    }

    pub fn run(&mut self, name: &str, f: impl FnOnce() -> Result<(), Fail>) -> bool {
        eprintln!("\n== {name}");
        let t0 = Instant::now();
        let r = f();
        if let Err(e) = &r {
            eprintln!("xtask: {name}: {}", e.msg);
        }
        self.done.push((name.to_string(), r.is_ok(), t0.elapsed().as_secs_f64()));
        r.is_ok()
    }

    pub fn finish(self, what: &str) -> Result<(), Fail> {
        eprintln!("\n== {what} summary");
        for (n, ok, s) in &self.done {
            eprintln!("  {} {n:<28} {s:>7.1} s", if *ok { "ok  " } else { "FAIL" });
        }
        let failed: Vec<&str> = self.done.iter().filter(|d| !d.1).map(|d| d.0.as_str()).collect();
        if failed.is_empty() { Ok(()) } else { Err(Fail::new(format!("{what} failed: {}", failed.join(", ")))) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_workspace_members() {
        let t = "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\", \"apps/*\",\n  \"tools/xtask\"]\n[workspace.package]\n";
        assert_eq!(member_patterns(t), ["crates/*", "apps/*", "tools/xtask"]);
        assert_eq!(package_name("[package]\nname = \"gv-mcp\"\nversion = \"1\"\n").as_deref(), Some("gv-mcp"));
        assert_eq!(package_name("[lib]\nname = \"x\"\n"), None);
        let m = members();
        assert!(m.contains(&"xtask".to_string()) && m.contains(&"gv_core".to_string()), "{m:?}");
        assert!(!m.iter().any(|n| n == "sokol"), "third_party is not a member");
    }

    #[test]
    fn option_parsing() {
        let mut a = Args::new(&["--port".into(), "8080".into(), "--smoke".into(), "--profile=web-size".into(), "x".into()]);
        assert!(a.flag("--smoke") && !a.flag("--serve"));
        assert_eq!(a.opt("--port").unwrap().as_deref(), Some("8080"));
        assert_eq!(a.opt("--profile").unwrap().as_deref(), Some("web-size"));
        assert_eq!(a.finish().unwrap(), ["x"]);
        assert!(Args::new(&["--bogus".into()]).finish().is_err());
        assert!(Args::new(&["--port".into()]).opt("--port").is_err());
    }
}
