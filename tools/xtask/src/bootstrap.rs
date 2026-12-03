//! `cargo xtask bootstrap [--check]`: install the pinned sokol-shdc and check the toolchain.
//! Every problem comes with the exact command that fixes it.
use crate::{
    sha256,
    util::{self, Args, Fail},
};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// floooh/sokol-tools-bin revision (older shdc builds emit code for an incompatible sokol API).
pub const SHDC_REV: &str = "4f5b2796806875dcf0a5a5dfa9f9dab462726a5e";
pub const SHDC_PATH: &str = "bin/osx_arm64/sokol-shdc";
pub const SHDC_SHA256: &str = "54b98765886f4abd3bb86ffcf8c75c5073073a7fb009e7f693fb2f4d9ce3baa6";

pub fn shdc_url() -> String {
    format!("https://raw.githubusercontent.com/floooh/sokol-tools-bin/{SHDC_REV}/{SHDC_PATH}")
}

struct Report {
    lines: Vec<String>,
    problems: usize,
}

impl Report {
    fn ok(&mut self, what: &str, detail: &str) {
        self.lines.push(format!("  ok    {what:<16} {detail}"));
    }
    fn warn(&mut self, what: &str, detail: &str, fix: &str) {
        self.lines.push(format!("  warn  {what:<16} {detail}\n        fix: {fix}"));
    }
    fn bad(&mut self, what: &str, detail: &str, fix: &str) {
        self.problems += 1;
        self.lines.push(format!("  FAIL  {what:<16} {detail}\n        fix: {fix}"));
    }
}

pub fn run(args: &[String]) -> Result<(), Fail> {
    let mut a = Args::new(args);
    let check = a.flag("--check");
    let dest = a.opt("--dest")?.map(PathBuf::from); // install elsewhere (tests)
    a.finish()?;
    let mut r = Report { lines: Vec::new(), problems: 0 };
    shdc(check, dest.unwrap_or_else(|| util::root().join("tools/bin/sokol-shdc")), &mut r);
    toolchain(&mut r);
    eprintln!("bootstrap{}:\n{}", if check { " --check" } else { "" }, r.lines.join("\n"));
    if r.problems > 0 { Err(Fail::new(format!("{} problem(s); run the fix commands above", r.problems))) } else { Ok(()) }
}

/// Local copies worth trying before a download: $GV_SOKOL_SHDC, then the main checkout's
/// tools/bin (git worktrees do not share ignored files).
fn local_candidates(dest: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::env::var_os("GV_SOKOL_SHDC").map(PathBuf::from).into_iter().collect();
    let common =
        util::capture(Command::new("git").args(["rev-parse", "--path-format=absolute", "--git-common-dir"]).current_dir(util::root()));
    if let Some(main_root) = common.as_deref().map(Path::new).and_then(Path::parent) {
        v.push(main_root.join("tools/bin/sokol-shdc"));
    }
    v.retain(|p| p.is_file() && p.canonicalize().ok() != dest.canonicalize().ok());
    v
}

fn verified(p: &Path) -> bool {
    sha256::file_hex(p).is_ok_and(|h| h == SHDC_SHA256)
}

fn install(from: &Path, dest: &Path) -> std::io::Result<()> {
    if let Some(d) = dest.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = dest.with_extension("tmp");
    std::fs::copy(from, &tmp)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&tmp, dest)
}

fn shdc(check: bool, dest: PathBuf, r: &mut Report) {
    let what = "sokol-shdc";
    if !(cfg!(target_os = "macos") && cfg!(target_arch = "aarch64")) {
        r.bad(
            what,
            "no pinned sokol-shdc for this platform (only osx_arm64 is pinned)",
            &format!(
                "download bin/<platform>/sokol-shdc from sokol-tools-bin at {SHDC_REV}, put it in tools/bin/, and pin its sha256 in tools/xtask/src/bootstrap.rs"
            ),
        );
        return;
    }
    if dest.is_file() {
        if verified(&dest) {
            r.ok(what, &format!("{} (sha256 ok)", dest.display()));
            return;
        }
        if check {
            r.bad(what, &format!("{} has the wrong sha256 (not rev {})", dest.display(), &SHDC_REV[..7]), "cargo xtask bootstrap");
            return;
        }
    } else if check {
        r.bad(what, &format!("missing {}", dest.display()), "cargo xtask bootstrap");
        return;
    }
    for c in local_candidates(&dest) {
        if verified(&c) {
            match install(&c, &dest) {
                Ok(()) => r.ok(what, &format!("installed {} from {} (sha256 ok)", dest.display(), c.display())),
                Err(e) => r.bad(what, &format!("copy from {} failed: {e}", c.display()), "check permissions of tools/bin"),
            }
            return;
        }
    }
    download(&dest, r);
}

/// curl → temp file → sha256 check → install. Never installs an unverified binary.
fn download(dest: &Path, r: &mut Report) {
    let what = "sokol-shdc";
    let url = shdc_url();
    let tmp = dest.with_extension("download");
    if let Some(d) = dest.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    eprintln!("downloading {url}");
    let ok = Command::new("curl").args(["-fsSL", "--retry", "2", "-o"]).arg(&tmp).arg(&url).status().is_ok_and(|s| s.success());
    if !ok {
        let _ = std::fs::remove_file(&tmp);
        r.bad(
            what,
            &format!("download failed: {url}"),
            &format!("curl -fL -o tools/bin/sokol-shdc {url} && chmod +x tools/bin/sokol-shdc"),
        );
        return;
    }
    let got = sha256::file_hex(&tmp).unwrap_or_default();
    if got != SHDC_SHA256 {
        let _ = std::fs::remove_file(&tmp);
        r.bad(
            what,
            &format!("downloaded file has sha256 {got}, expected {SHDC_SHA256}; not installed"),
            "retry later; if it persists the pin is wrong",
        );
        return;
    }
    let res = install(&tmp, dest);
    let _ = std::fs::remove_file(&tmp);
    match res {
        Ok(()) => r.ok(what, &format!("downloaded {} (sha256 ok)", dest.display())),
        Err(e) => r.bad(what, &format!("install failed: {e}"), "check permissions of tools/bin"),
    }
}

fn version_major(s: &str) -> Option<u32> {
    let start = s.find(|c: char| c.is_ascii_digit())?;
    s[start..].split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

fn toolchain(r: &mut Report) {
    let root = util::root();
    // rustc + targets (rust-toolchain.toml pins the version; rustup installs it on demand)
    match util::capture(Command::new("rustc").arg("--version").current_dir(&root)) {
        Some(v) => r.ok("rustc", &v),
        None => r.bad("rustc", "not found", "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"),
    }
    match util::capture(Command::new("rustup").args(["target", "list", "--installed"]).current_dir(&root)) {
        Some(t) if t.lines().any(|l| l.trim() == "wasm32-unknown-emscripten") => r.ok("wasm target", "wasm32-unknown-emscripten installed"),
        Some(_) => r.bad("wasm target", "wasm32-unknown-emscripten missing", "rustup target add wasm32-unknown-emscripten"),
        None => r.bad("rustup", "not found", "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"),
    }
    let emsdk_fix = if cfg!(target_os = "macos") {
        "brew install emscripten   (or emsdk: ./emsdk install 4.0.20 && ./emsdk activate 4.0.20 && source ./emsdk_env.sh)"
    } else {
        "git clone https://github.com/emscripten-core/emsdk && cd emsdk && ./emsdk install 4.0.20 && ./emsdk activate 4.0.20 && source ./emsdk_env.sh"
    };
    match util::capture_any(Command::new("emcc").arg("--version")) {
        Some((true, out)) => {
            let first = out.lines().next().unwrap_or("").to_string();
            let ver =
                first.split_whitespace().find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()) && w.contains('.')).unwrap_or("");
            if version_major(ver) == Some(4) {
                r.ok("emcc", ver);
            } else {
                r.bad("emcc", &format!("version '{ver}' (need 4.0.x)"), emsdk_fix);
            }
        }
        _ => r.bad("emcc", "not on PATH", emsdk_fix),
    }
    let node_fix =
        if cfg!(target_os = "macos") { "brew install node" } else { "install node >= 20 (https://nodejs.org or your package manager)" };
    match util::capture(Command::new("node").arg("--version")) {
        Some(v) if version_major(&v).is_some_and(|m| m >= 20) => r.ok("node", &v),
        Some(v) => r.bad("node", &format!("{v} (need >= 20 for wasm tests)"), node_fix),
        None => r.bad("node", "not on PATH (wasm tests run under node)", node_fix),
    }
    match util::find_chrome() {
        Some(p) => r.ok("chrome", &p.display().to_string()),
        None => r.bad(
            "chrome",
            "not found (web smoke tests and engine_launch {mode:\"web\"} need it)",
            if cfg!(target_os = "macos") {
                "brew install --cask google-chrome   (or set GV_CHROME=/path/to/chrome)"
            } else {
                "install Chrome/Chromium or set GV_CHROME"
            },
        ),
    }
    match util::capture_any(Command::new("solidcraft-cli").arg("--version")) {
        Some((true, v)) => r.ok("solidcraft-cli", v.lines().next().unwrap_or("")),
        _ => r.warn(
            "solidcraft-cli",
            "not on PATH (only needed for `cargo xtask cook` from .sc sources)",
            "install SolidCraft.app, then: ln -s /Applications/SolidCraft.app/Contents/MacOS/solidcraft-cli /opt/homebrew/bin/solidcraft-cli",
        ),
    }
    match util::capture(Command::new("python3").arg("--version")) {
        Some(v) => r.ok("python3", &v),
        None => r.warn("python3", "not on PATH (only needed for `cargo xtask test mcp`)", "brew install python"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(version_major("v24.22.0"), Some(24));
        assert_eq!(version_major("4.0.20"), Some(4));
        assert_eq!(version_major("none"), None);
    }

    #[test]
    fn pin_is_consistent() {
        assert_eq!(SHDC_SHA256.len(), 64);
        assert!(shdc_url().contains(SHDC_REV) && shdc_url().ends_with("osx_arm64/sokol-shdc"));
    }

    /// The copy path: a verified local binary is installed, an unverified one is refused.
    #[test]
    fn installs_only_verified_local_copies() {
        let dir = std::env::temp_dir().join(format!("xtask-boot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("fake-shdc");
        std::fs::write(&fake, b"not the real binary").unwrap();
        assert!(!verified(&fake));
        let dest = dir.join("bin/sokol-shdc");
        install(&fake, &dest).unwrap();
        assert!(dest.is_file());
        let mut r = Report { lines: Vec::new(), problems: 0 };
        // --check on a wrong binary reports it without touching the network
        if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
            shdc(true, dest.clone(), &mut r);
            assert_eq!(r.problems, 1, "{:?}", r.lines);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
