//! check / fmt / test / cook / golden / mcp / ci.
use crate::{
    util::{self, Args, Fail, Steps},
    web,
};
use std::{path::PathBuf, process::Command};

/// Crates whose tests also run as wasm under node (wasm parity). Override: GV_WASM_CRATES=a,b.
/// gv_engine runs its nogpu e2e goldens (run, input, camera-mapped input) under node too, and
/// gravivarg (the game) its showcase and workshop tests with the hand-session goldens.
/// gv_gfx / gv_platform are excluded: they need a GPU/window or browser APIs.
pub const WASM_CRATES: &[&str] =
    &["gv_core", "gv_assets", "gv_persist", "gv_physics", "gv_script", "gv_audio", "gv_render", "gv_control", "gv_engine", "gravivarg"];

pub fn wasm_crates() -> Vec<String> {
    if let Ok(list) = std::env::var("GV_WASM_CRATES") {
        return list.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    }
    let members = util::members();
    WASM_CRATES.iter().filter(|c| members.iter().any(|m| m == *c)).map(|c| c.to_string()).collect()
}

fn with_packages(c: &mut Command, pkgs: &[String]) {
    for p in pkgs {
        c.args(["-p", p]);
    }
}

pub fn fmt(args: &[String]) -> Result<(), Fail> {
    let mut a = Args::new(args);
    let check = a.flag("--check");
    a.finish()?;
    run_fmt(check)
}

fn run_fmt(check: bool) -> Result<(), Fail> {
    let members = util::members();
    if members.is_empty() {
        return Err(Fail::new("no workspace members found in Cargo.toml"));
    }
    let mut c = util::cargo_cmd();
    c.arg("fmt");
    with_packages(&mut c, &members);
    if check {
        c.arg("--check");
    }
    util::run(&mut c).map_err(|f| if check { Fail::new(format!("{}\nhint: cargo xtask fmt", f.msg)) } else { f })
}

fn clippy() -> Result<(), Fail> {
    util::run(util::cargo_cmd().args(["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"]))
}

fn test_native() -> Result<(), Fail> {
    util::run(util::cargo_cmd().args(["test", "--workspace"]))
}

fn test_wasm(filter: Option<&str>) -> Result<(), Fail> {
    let crates = wasm_crates();
    if crates.is_empty() {
        return Err(Fail::new("no wasm test crates (GV_WASM_CRATES is empty)"));
    }
    let mut c = util::cargo_cmd();
    c.args(["test", "--target", web::TARGET]);
    with_packages(&mut c, &crates);
    if let Some(f) = filter {
        c.arg(f);
    }
    util::run(&mut c).map_err(|f| Fail::new(format!("{}\nhint: `cargo xtask bootstrap --check` verifies emcc/node/the wasm target", f.msg)))
}

pub fn check(args: &[String]) -> Result<(), Fail> {
    Args::new(args).finish()?;
    let mut s = Steps::new();
    check_steps(&mut s);
    s.finish("check")
}

fn check_steps(s: &mut Steps) {
    s.run("fmt --check", || run_fmt(true));
    s.run("clippy -D warnings", clippy);
    s.run("native tests", test_native);
    s.run("wasm tests", || test_wasm(None));
}

pub fn test(args: &[String]) -> Result<(), Fail> {
    let mut a = Args::new(args);
    let no_web = a.flag("--no-web");
    let rest = a.finish()?;
    let what = rest.first().map(String::as_str).unwrap_or("native");
    match what {
        "native" => test_native(),
        "wasm" => test_wasm(None),
        "e2e" => e2e(),
        "mcp" => mcp_e2e(no_web),
        "all" => {
            let mut s = Steps::new();
            s.run("native tests", test_native);
            s.run("wasm tests", || test_wasm(None));
            s.run("engine e2e", e2e);
            s.run("mcp agent e2e", || mcp_e2e(no_web));
            s.finish("test all")
        }
        other => Err(Fail::usage(format!("unknown test suite '{other}' (native|wasm|e2e|mcp|all)"))),
    }
}

/// The last `hash=<hex>` / `"hash":"<hex>"` in a program's output.
pub fn find_hash(out: &str) -> Option<String> {
    let mut found = None;
    for (i, _) in out.match_indices("hash") {
        let rest = out[i + 4..].trim_start_matches(['"', '=', ':', ' ']);
        let hex: String = rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        if hex.len() >= 8 {
            found = Some(hex);
        }
    }
    found
}

fn output_of(c: &mut Command) -> Result<String, Fail> {
    let out = c.output().map_err(|e| Fail::new(format!("cannot run {:?}: {e}", c.get_program())))?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        return Err(Fail::new(format!(
            "{:?} failed ({}):\n{}",
            c.get_program(),
            out.status,
            s.lines().rev().take(20).collect::<Vec<_>>().join("\n")
        )));
    }
    Ok(s)
}

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| util::root().join("target"))
}

/// Engine-level end to end: the gv-mcp bridge against a real hub, echo engine native/wasm hash
/// parity, and nogpu replay hashes of the game binary.
fn e2e() -> Result<(), Fail> {
    let mut s = Steps::new();
    s.run("gv-mcp bridge e2e", || util::run(util::cargo_cmd().args(["test", "-p", "gv-mcp", "--test", "e2e"])));
    s.run("echo engine native == wasm hash", || {
        util::run(util::cargo_cmd().args(["build", "-p", "gv_control", "--example", "echo_engine"]))?;
        util::run(util::cargo_cmd().args(["build", "-p", "gv_control", "--example", "echo_engine", "--target", web::TARGET]))?;
        let t = target_dir();
        let native = output_of(Command::new(t.join("debug/examples/echo_engine")).args(["--ticks=600", "--print-hash"]))?;
        let wasm = output_of(
            Command::new("node")
                .arg(t.join(format!("{}/debug/examples/echo_engine.js", web::TARGET)))
                .args(["--ticks=600", "--print-hash"]),
        )?;
        match (find_hash(&native), find_hash(&wasm)) {
            (Some(a), Some(b)) if a == b => {
                eprintln!("echo engine 600 ticks: native {a} == wasm {b}");
                Ok(())
            }
            (a, b) => Err(Fail::new(format!("hash mismatch: native {a:?} vs wasm {b:?}"))),
        }
    });
    s.run("gravivarg nogpu: native twice == wasm (node)", || {
        let native = gravivarg_native_hash()?;
        // the browser build's artifact (cargo xtask web), run under node from the repo root:
        // it mounts the working directory with NODEFS and reads packages/ like the native binary
        util::run(util::cargo_cmd().args(["build", "-p", "gravivarg", "--target", web::TARGET, "--profile", "web-dev"]))?;
        let js = target_dir().join(format!("{}/web-dev/gravivarg.js", web::TARGET));
        let out = output_of(Command::new("node").current_dir(util::root()).arg(js).args(["--mode=nogpu", "--ticks=600", "--print-hash"]))?;
        match find_hash(&out) {
            Some(w) if w == native => {
                eprintln!("gravivarg nogpu 600 ticks: native {native} (twice) == wasm {w}");
                Ok(())
            }
            w => Err(Fail::new(format!("hash mismatch: native {native} vs wasm (node) {w:?}"))),
        }
    });
    s.finish("e2e")
}

/// `gravivarg --mode=nogpu --ticks=600 --print-hash`, run twice natively (must agree).
fn gravivarg_native_hash() -> Result<String, Fail> {
    let run =
        || output_of(util::cargo_cmd().args(["run", "--quiet", "-p", "gravivarg", "--", "--mode=nogpu", "--ticks=600", "--print-hash"]));
    let (a, b) = (run()?, run()?);
    match (find_hash(&a), find_hash(&b)) {
        (Some(x), Some(y)) if x == y => Ok(x),
        (Some(x), Some(y)) => Err(Fail::new(format!("nondeterministic: {x} vs {y}"))),
        _ => Err(Fail::new(format!("gravivarg printed no hash:\n{a}"))),
    }
}

/// Scripted agent sessions through the real gv-mcp binary: the echo engine
/// (tools/agent/mcp_e2e.py: bridge mechanics, crashes, Chrome), the real game
/// (tools/agent/engine_e2e.py: nogpu + headless + wasm under node, same hashes), asset bundles
/// and the five workshop use cases (tools/agent/workshop_e2e.py).
fn mcp_e2e(no_web: bool) -> Result<(), Fail> {
    let mut s = Steps::new();
    s.run("echo engine session", || echo_session(no_web));
    s.run("real engine session", engine_session);
    s.run("bundle session", bundle_session);
    s.run("workshop session", workshop_session);
    s.finish("test mcp")
}

/// The five use cases of ADR 0009 built in the workshop through gv-mcp
/// (tools/agent/workshop_e2e.py, docs/systems/agent.md "Building the five use cases"): one
/// program each on nogpu, the wasm build under node and headless, the same state hash after
/// every use case, a picture each on headless (kept in target/workshop-e2e-shots).
fn workshop_session() -> Result<(), Fail> {
    util::run(util::cargo_cmd().args(["build", "-p", "gv-mcp"]))?;
    util::run(util::cargo_cmd().args(["build", "-p", "gravivarg"]))?;
    util::run(util::cargo_cmd().args(["build", "--target", web::TARGET, "--profile", "web-dev", "-p", "gravivarg"]))?;
    let t = target_dir();
    let root = util::root();
    let mut c = Command::new("python3");
    c.current_dir(&root)
        .arg(root.join("tools/agent/workshop_e2e.py"))
        .arg("--gv-mcp")
        .arg(t.join("debug/gv-mcp"))
        .arg("--engine-bin")
        .arg(t.join("debug/gravivarg"))
        .arg("--node-js")
        .arg(t.join(format!("{}/web-dev/gravivarg.js", web::TARGET)))
        .arg("--target-dir")
        .arg(&t)
        .arg("--packages")
        .arg(root.join("packages"))
        .arg("--shots")
        .arg(t.join("workshop-e2e-shots"));
    util::run(&mut c)
}

/// Asset bundles through gv-mcp (tools/agent/bundle_e2e.py): an engine drafts and exports the
/// clockwork bundle, a local HTTP server serves it, a second native engine and the wasm build
/// under node download it, use it, and must agree on the state hash; `--bundle=<url>` boot.
fn bundle_session() -> Result<(), Fail> {
    util::run(util::cargo_cmd().args(["build", "-p", "gv-mcp"]))?;
    util::run(util::cargo_cmd().args(["build", "-p", "gravivarg"]))?;
    util::run(util::cargo_cmd().args(["build", "--target", web::TARGET, "--profile", "web-dev", "-p", "gravivarg"]))?;
    let t = target_dir();
    let root = util::root();
    let mut c = Command::new("python3");
    c.current_dir(&root)
        .arg(root.join("tools/agent/bundle_e2e.py"))
        .arg("--gv-mcp")
        .arg(t.join("debug/gv-mcp"))
        .arg("--engine-bin")
        .arg(t.join("debug/gravivarg"))
        .arg("--node-js")
        .arg(t.join(format!("{}/web-dev/gravivarg.js", web::TARGET)));
    util::run(&mut c)
}

/// The real engine as an agent gets it: gv-mcp launches `cargo run -p gravivarg` (built here
/// first, with the same package selection so the launch does not rebuild) and the web-dev wasm
/// build under node (the profile `web --smoke` builds, so `ci` compiles it once).
fn engine_session() -> Result<(), Fail> {
    util::run(util::cargo_cmd().args(["build", "-p", "gv-mcp"]))?;
    util::run(util::cargo_cmd().args(["build", "-p", "gravivarg"]))?;
    util::run(util::cargo_cmd().args(["build", "--target", web::TARGET, "--profile", "web-dev", "-p", "gravivarg"]))?;
    let t = target_dir();
    let root = util::root();
    let mut c = Command::new("python3");
    c.current_dir(&root)
        .arg(root.join("tools/agent/engine_e2e.py"))
        .arg("--gv-mcp")
        .arg(t.join("debug/gv-mcp"))
        .arg("--node-js")
        .arg(t.join(format!("{}/web-dev/gravivarg.js", web::TARGET)))
        .arg("--metrics")
        .arg(t.join("engine-e2e-metrics.json"));
    util::run(&mut c)
}

fn echo_session(no_web: bool) -> Result<(), Fail> {
    util::run(util::cargo_cmd().args(["build", "-p", "gv-mcp"]))?;
    util::run(util::cargo_cmd().args(["build", "-p", "gv_control", "--example", "echo_engine"]))?;
    util::run(util::cargo_cmd().args(["build", "-p", "gv_control", "--example", "echo_engine", "--target", web::TARGET]))?;
    let t = target_dir();
    let root = util::root();
    let mut c = Command::new("python3");
    c.current_dir(&root)
        .arg(root.join("tools/agent/mcp_e2e.py"))
        .arg("--gv-mcp")
        .arg(t.join("debug/gv-mcp"))
        .arg("--engine")
        .arg(t.join("debug/examples/echo_engine"))
        .arg("--node-engine")
        .arg(t.join(format!("{}/debug/examples/echo_engine.js", web::TARGET)));
    if no_web || util::find_chrome().is_none() {
        if !no_web {
            eprintln!("warning: Chrome not found; skipping the web launch part (cargo xtask bootstrap --check)");
        }
        c.arg("--no-web");
    }
    util::run(&mut c)
}

pub fn cook(args: &[String]) -> Result<(), Fail> {
    util::run(util::cargo_cmd().args(["run", "--quiet", "-p", "gv_cook", "--"]).args(args))
}

/// Every test whose name contains `golden`, natively and as wasm under node. `--update` sets
/// `GV_UPDATE_GOLDEN=1` for the native pass only: that rewrites the file goldens of native-only
/// tests (gv_gfx images, the gv_control hub transcript). The wasm pass never writes; it checks
/// the shared goldens, rewritten files included, against the wasm build. Hash constants in test
/// sources (gv_engine e2e, gv_physics, the game hash) are never rewritten: edit them by hand once
/// the native and the wasm pass fail with the same new value.
pub fn golden(args: &[String]) -> Result<(), Fail> {
    let mut a = Args::new(args);
    let update = a.flag("--update");
    a.finish()?;
    let mut s = Steps::new();
    s.run("golden (native)", || {
        let mut c = util::cargo_cmd();
        c.args(["test", "--workspace", "golden"]);
        if update {
            c.env("GV_UPDATE_GOLDEN", "1");
        }
        util::run(&mut c)
    });
    s.run("golden (wasm)", || {
        let mut c = util::cargo_cmd();
        c.args(["test", "--target", web::TARGET]);
        with_packages(&mut c, &wasm_crates());
        c.arg("golden");
        // verify only: a value is accepted when native and wasm agree, never written by wasm
        c.env_remove("GV_UPDATE_GOLDEN");
        util::run(&mut c)
    });
    if update {
        eprintln!(
            "file goldens rewritten by the native pass (GV_UPDATE_GOLDEN=1); hash constants in test sources are never \
             rewritten: edit them by hand when native and wasm fail with the same value. Review `git diff` before committing."
        );
    }
    s.finish("golden")
}

pub fn mcp(args: &[String]) -> Result<(), Fail> {
    let mut a = Args::new(args);
    let install = a.flag("--install");
    a.finish()?;
    if !install {
        return util::run(util::cargo_cmd().args(["build", "-p", "gv-mcp"]));
    }
    util::run(util::cargo_cmd().args(["build", "--release", "-p", "gv-mcp"]))?;
    let from = target_dir().join("release/gv-mcp");
    let to = util::root().join("tools/bin/gv-mcp");
    std::fs::create_dir_all(to.parent().unwrap_or(&util::root()))?;
    let tmp = to.with_extension("tmp");
    std::fs::copy(&from, &tmp)?;
    std::fs::rename(&tmp, &to)?;
    eprintln!("installed {} (.mcp.json prefers it; restart the MCP client to pick it up)", to.display());
    Ok(())
}

pub fn ci(args: &[String]) -> Result<(), Fail> {
    Args::new(args).finish()?;
    let mut s = Steps::new();
    check_steps(&mut s);
    s.run("engine e2e", e2e);
    s.run("mcp agent e2e", || mcp_e2e(false));
    // the browser must compute the native hash with packages fetched over HTTP, and the
    // windowed build must load its start scene ("scene <id>: spawned N entities"; the boot
    // banner's "N entities" does not count)
    s.run("web smoke: browser == native hash", || {
        let native = gravivarg_native_hash()?;
        let expect = format!("\"hash\":\"{native}\"");
        web::run(&["--smoke", "--smoke-args", "mode=nogpu ticks=600 print-hash", "--expect", &expect].map(String::from))
    });
    s.run("web smoke: windowed start scene", || web::run(&["--smoke", "--no-build", "--expect", ": spawned "].map(String::from)));
    // browser-only regressions on the dist assembled above: a devicePixelRatio change alone
    // reaches engine.mode, a save outlives a page reload (IndexedDB), and nothing 404s
    s.run("web regress: DPR change, save after reload, no 404", web_regress);
    s.finish("ci")
}

fn web_regress() -> Result<(), Fail> {
    let chrome =
        util::find_chrome().ok_or_else(|| Fail::new("Chrome not found; install it or set GV_CHROME (cargo xtask bootstrap --check)"))?;
    let mut cmd = Command::new("node");
    cmd.current_dir(util::root()).args(["web/smoke.mjs", "--regress", "--dist=dist/web"]).arg(format!("--chrome={}", chrome.display()));
    util::run(&mut cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_found() {
        assert_eq!(find_hash("tick=600 hash=c05381534d0a3173\n").as_deref(), Some("c05381534d0a3173"));
        assert_eq!(find_hash("{\"tick\":3,\"hash\":\"00ff00ff00ff\"}").as_deref(), Some("00ff00ff00ff"));
        assert_eq!(find_hash("hash=1 then hash=deadbeefcafe").as_deref(), Some("deadbeefcafe"));
        assert_eq!(find_hash("no hash here"), None);
    }

    #[test]
    fn wasm_crates_are_members() {
        if std::env::var_os("GV_WASM_CRATES").is_none() {
            let c = wasm_crates();
            assert!(c.contains(&"gv_core".to_string()) && c.contains(&"gv_control".to_string()), "{c:?}");
        }
    }

    /// `cargo xtask golden` selects tests by the name filter `golden`: every assertion against a
    /// `GOLDEN*` value must sit in a test whose name contains it (engine_tools-11).
    #[test]
    fn golden_asserts_are_in_golden_tests() {
        let root = util::root();
        let mut files = Vec::new();
        for group in ["crates", "apps"] {
            for krate in std::fs::read_dir(root.join(group)).into_iter().flatten().flatten() {
                for f in std::fs::read_dir(krate.path().join("tests")).into_iter().flatten().flatten() {
                    if f.path().extension().is_some_and(|e| e == "rs") {
                        files.push(f.path());
                    }
                }
            }
        }
        assert!(files.iter().any(|f| f.ends_with("gv_engine/tests/e2e.rs")), "{files:?}");
        let mut bad = Vec::new();
        for f in &files {
            let src = std::fs::read_to_string(f).unwrap();
            let mut func = String::new();
            for (i, line) in src.lines().enumerate() {
                if let Some(rest) = line.strip_prefix("fn ").or_else(|| line.strip_prefix("async fn ")) {
                    func = rest.split('(').next().unwrap_or("").to_string();
                }
                let golden_value = line.replace("GV_UPDATE_GOLDEN", "").contains("GOLDEN");
                if line.trim_start().starts_with("assert") && golden_value && !func.contains("golden") {
                    bad.push(format!("{}:{} in fn {func}", f.display(), i + 1));
                }
            }
        }
        assert!(bad.is_empty(), "golden assertions outside a *golden* test (invisible to `cargo xtask golden`): {bad:?}");
    }
}
