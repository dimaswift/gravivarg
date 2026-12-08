//! `--bundle=<file|url>` (docs/systems/bundles.md, engine.md): an engine builds and exports a
//! bundle through the API; other engines boot with it. Its mod loads with the packages' mods and
//! its scene is the start scene; the state after N ticks is the same from a file, from a slow
//! download and natively vs node (golden). A bundle that cannot be read or verified ends the run
//! with `exit::LOADING`. Native and `cargo wtest -p gv_engine` (downloads: native only; under
//! node a test thread never yields to the JS event loop that `fetch` needs).
use gv_core::{Value, json};
use gv_engine::{Engine, EngineConfig, Step, exit};
use std::path::PathBuf;

const N: u64 = 40;
/// State hash after N ticks booted with the `lib` bundle, natively and under node.
const GOLDEN_BUNDLE_BOOT_HASH: &str = "3590796ab799e9df";

const MAIN: &str = r#"
api = {}
-- Turn an entity by `speed` rad/s for one step; the state lives in the entity.
function api.turn(id, dt)
	local t = gv.get(id, "core.Transform2D")
	local s = gv.get(id, "script.Script").vars.speed or 1
	t.rot += s * dt
	gv.set(id, "core.Transform2D", t)
end
function api.add(a, b) return a + b end
function on_load(self) self.vars.loaded_at = gv.tick() end
"#;
const USER: &str = r#"
function on_tick(self, dt)
	local lib = gv.import("lib")
	lib.turn(self.entity, dt)
	self.vars.n = lib.add(self.vars.n or 0, 1)
end
"#;
const SCENE: &str = r#"{"entities": [
  {"name": "wheel", "components": {"core.Transform2D": {"pos": [1.0, 2.0]},
    "script.Script": {"src": "lib:/scripts/user.lua", "vars": {"speed": 1.5}}}}
]}"#;

fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gv_engine_bundles").join(target).join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn cfg(extra: &[&str]) -> EngineConfig {
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--seed=3", "--log=off", "--packages="].map(String::from).to_vec();
    args.extend(extra.iter().map(|s| s.to_string()));
    EngineConfig::from_args_and_env(&args, &|_| None).unwrap()
}

fn ready(e: &mut Engine) {
    for _ in 0..20_000 {
        assert_eq!(e.frame(0.0), Step::Continue);
        if e.booted() && e.app.loading_total() == 0 {
            return;
        }
    }
    panic!("never ready: {:?}", e.app.loading());
}

/// Engine A: draft, try, export. Returns (file, sha256).
fn export(dir: &std::path::Path) -> (PathBuf, String) {
    let mut a = Engine::new(cfg(&["--paused"]), |_| {});
    ready(&mut a);
    a.app.call("bundle.new", json!({"id": "lib", "version": "1.0.0", "main": "scripts/main.lua"})).unwrap();
    for (path, text) in
        [("scripts/main.lua", MAIN), ("scripts/user.lua", USER), ("scenes/demo.scene.json", SCENE), ("README.md", "# lib\n")]
    {
        a.app.call("bundle.write", json!({"path": format!("lib:/{path}"), "text": text})).unwrap();
    }
    a.app.call("script.load_mod", json!({"package": "lib", "src": "lib:/scripts/main.lua"})).unwrap();
    a.app.call("scene.load", json!({"path": "lib:/scenes/demo.scene.json"})).unwrap();
    a.app.call("sim.step", json!({"ticks": 3})).unwrap();
    let w = a.app.world.find_by_name("wheel")[0];
    assert_eq!(a.app.world.get_json(w, "script.Script").unwrap()["vars"]["n"], json!(3), "it works in the authoring engine");
    let file = dir.join("lib.gvpk");
    let r = a.app.call("bundle.export", json!({"id": "lib", "path": file.to_str().unwrap()})).unwrap();
    (file, r["sha256"].as_str().unwrap().to_string())
}

/// Engine B: boot with `--bundle=src`, run N ticks; (exit code, hash, wheel vars, mod vars).
fn boot(src: &str) -> (i32, String, Value, Value) {
    let mut b = Engine::new(cfg(&[&format!("--bundle={src}"), "--scene=lib:/scenes/demo.scene.json", &format!("--ticks={N}")]), |_| {});
    let code = b.run_to_exit();
    let app = &b.app;
    let wheel = app.world.find_by_name("wheel").first().map(|w| app.world.get_json(*w, "script.Script").unwrap()["vars"].clone());
    let mods = app.world.resource_json("script.Mods").unwrap()["mods"].clone();
    (code, app.state_hash_hex(), wheel.unwrap_or(Value::Null), mods)
}

#[test]
fn golden_engines_boot_with_a_bundle_file() {
    let dir = tmp("file");
    let (file, sha) = export(&dir);
    let (code, hash, wheel, mods) = boot(&format!("{}#sha256={sha}", file.display()));
    assert_eq!(code, exit::OK);
    assert_eq!(wheel["n"], json!(N), "{wheel}");
    assert_eq!((mods[0]["package"].clone(), mods[0]["vars"]["loaded_at"].clone()), (json!("lib"), json!(0)), "{mods}");
    assert_eq!(hash, GOLDEN_BUNDLE_BOOT_HASH, "golden (native and node must agree)");
    // Without the pin: the same.
    assert_eq!(boot(file.to_str().unwrap()).1, hash);
}

#[test]
fn a_bundle_that_cannot_be_used_ends_the_run() {
    let dir = tmp("bad");
    let (file, _) = export(&dir);
    let wrong = "0".repeat(64);
    assert_eq!(boot(&format!("{}#sha256={wrong}", file.display())).0, exit::LOADING, "integrity");
    assert_eq!(boot(dir.join("missing.gvpk").to_str().unwrap()).0, exit::LOADING, "missing file");
    std::fs::write(dir.join("junk.gvpk"), b"GVPK not really").unwrap();
    assert_eq!(boot(dir.join("junk.gvpk").to_str().unwrap()).0, exit::LOADING, "corrupt");
}

#[cfg(not(target_os = "emscripten"))]
#[test]
fn a_slow_download_boots_at_the_same_tick_with_the_same_state() {
    use std::io::{Read, Write};
    let dir = tmp("url");
    let (file, sha) = export(&dir);
    let body = std::fs::read(&file).unwrap();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut req = Vec::new();
        let mut buf = [0u8; 1024];
        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
            match s.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => req.extend_from_slice(&buf[..n]),
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200)); // the network is slow
        write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
        s.write_all(&body).unwrap();
        String::from_utf8_lossy(&req).into_owned()
    });
    let from_file = boot(file.to_str().unwrap());
    let from_url = boot(&format!("http://127.0.0.1:{port}/lib.gvpk#sha256={sha}"));
    let req = server.join().unwrap();
    assert!(req.starts_with("GET /lib.gvpk HTTP/1.1"), "{req}");
    assert_eq!(from_url, from_file);

    // A server that is not there: the run ends with LOADING (after the connection fails).
    let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = gone.local_addr().unwrap().port();
    drop(gone);
    assert_eq!(boot(&format!("http://127.0.0.1:{port}/lib.gvpk")).0, exit::LOADING);
}
