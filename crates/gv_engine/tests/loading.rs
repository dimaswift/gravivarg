//! Content loading vs determinism, end to end (ARCHITECTURE §11/§14). A package on disk whose
//! start scene has a spawner script that, mid-run, spawns an entity with a script nothing used
//! before and a body with an asset collider, plus a `[scripts] main` mod. The state after N
//! ticks must not depend on how the ticks were driven: fast `--ticks`, one `sim.step {N}`,
//! N × `sim.step {1}`, real-time frames of 1/2/4/5 ticks, or a snapshot restored into a fresh
//! engine. Runs natively (`cargo test -p gv_engine`) and as wasm under node (`cargo wtest`).
use gv_assets::io::{IoBackend, IoCompletion, IoId, IoRequest, SyncBackend};
use gv_core::{App, Stage, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step, exit};
use std::path::{Path, PathBuf};

const N: u64 = 90;
const SPAWN_TICK: u64 = 5;
/// State hash after N ticks of the acceptance package (seed 7), natively and under node.
const GOLDEN_LOADING_HASH: &str = "2e823be55d2ebcf7";

const SPAWNER: &str = r#"
function on_tick(self)
    if gv.tick() == 5 and not self.vars.done then
        self.vars.done = true
        gv.spawn({ name = "child", components = { ["script.Script"] = { src = "acc:/scripts/child.lua" } } })
        gv.spawn({ name = "gear", components = {
            ["core.Transform2D"] = { pos = { 0.1, 1.0 } },
            ["physics.RigidBody"] = { kind = "dynamic" },
            ["physics.Collider"] = { shape = { asset = { path = "acc:/colliders/gear.gvcol" } } } } })
    end
end
"#;
const CHILD: &str = r#"
function on_spawn(self) self.vars.spawned_at = gv.tick() end
function on_tick(self) self.vars.n = (self.vars.n or 0) + 1 end
"#;
const MAIN: &str = r#"
function on_load(self) self.vars.loaded_at = gv.tick() end
function on_tick(self) self.vars.ticks = (self.vars.ticks or 0) + 1 end
"#;
const SCENE: &str = r#"{"entities": [
  {"name": "ground", "components": {"core.Transform2D": {"pos": [0.0, -0.5]},
    "physics.Collider": {"shape": {"cuboid": {"half_extents": [5.0, 0.5]}}}}},
  {"name": "spawner", "components": {"script.Script": {"src": "acc:/scripts/spawner.lua"}}}
]}"#;
const GEAR: &[u8] = include_bytes!("../../../packages/core/colliders/spur_gear.gvcol");

/// `<tmp>/<name>/acc/...`: the acceptance package (a corrupt gear collider with `corrupt`).
fn package_root(name: &str, corrupt: bool) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gv_engine").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    let d = root.join("acc");
    for sub in ["scripts", "scenes", "colliders"] {
        std::fs::create_dir_all(d.join(sub)).unwrap();
    }
    std::fs::write(
        d.join("package.toml"),
        "[package]\nid = \"acc\"\nversion = \"1.0.0\"\n\n[scenes]\nstart = \"scenes/main.scene.json\"\n\n[scripts]\nmain = \"scripts/main.lua\"\n",
    )
    .unwrap();
    std::fs::write(d.join("scripts/spawner.lua"), SPAWNER).unwrap();
    std::fs::write(d.join("scripts/child.lua"), CHILD).unwrap();
    std::fs::write(d.join("scripts/main.lua"), MAIN).unwrap();
    std::fs::write(d.join("scenes/main.scene.json"), SCENE).unwrap();
    std::fs::write(d.join("colliders/gear.gvcol"), if corrupt { &b"GVCOL001garbage"[..] } else { GEAR }).unwrap();
    root
}

fn cfg(root: &Path, extra: &[&str]) -> EngineConfig {
    let mut args: Vec<String> =
        vec!["--mode=nogpu".into(), "--audio=off".into(), "--seed=7".into(), "--log=off".into(), format!("--packages={}", root.display())];
    args.extend(extra.iter().map(|s| s.to_string()));
    EngineConfig::from_args_and_env(&args, &|_| None).unwrap()
}

fn engine(root: &Path, extra: &[&str]) -> Engine {
    Engine::new(cfg(root, extra), |_| {})
}

/// Frames without time passing until content is booted and every loading gate is open.
fn ready(e: &mut Engine) {
    for _ in 0..20_000 {
        assert_eq!(e.frame(0.0), Step::Continue);
        if e.booted() && e.app.loading_total() == 0 {
            return;
        }
        #[cfg(not(target_os = "emscripten"))]
        std::thread::sleep(std::time::Duration::from_micros(100));
    }
    panic!("never ready: {:?}", e.app.loading());
}

/// `sim.step` in chunks of `chunk` up to `n`; refused or stopped steps wait (engine.wait_ready).
fn step_to(e: &mut Engine, n: u64, chunk: u64) {
    let mut calls = 0;
    while e.app.world.tick < n {
        match e.app.call("sim.step", json!({"ticks": chunk.min(n - e.app.world.tick)})) {
            Ok(r) if r["stopped"].is_null() => {}
            Ok(r) => {
                assert_eq!(r["stopped"], "loading", "{r}");
                ready(e);
            }
            Err(err) => {
                assert_eq!(err.code, codes::BAD_STATE, "{err}");
                ready(e);
            }
        }
        calls += 1;
        assert!(calls < 10_000);
    }
}

fn find(app: &App, name: &str) -> gv_core::Entity {
    let v = app.world.find_by_name(name);
    assert_eq!(v.len(), 1, "one {name}: {v:?}");
    v[0]
}

fn vars(app: &App, name: &str) -> Value {
    let e = find(app, name);
    app.world.get_json(e, "script.Script").unwrap()["vars"].clone()
}

fn mod_vars(app: &App) -> Value {
    app.world.resource_json("script.Mods").unwrap()["mods"][0]["vars"].clone()
}

fn collider_status(app: &mut App) -> Value {
    let g = find(app, "gear");
    app.call("physics.body", json!({"entity": g})).unwrap()["collider"]["status"].clone()
}

#[test]
fn golden_state_after_n_ticks_does_not_depend_on_how_ticks_are_driven() {
    let root = package_root("accept", false);

    // Fast CLI-style run (`--ticks=N`).
    let mut fast = engine(&root, &[&format!("--ticks={N}")]);
    assert_eq!(fast.run_to_exit(), exit::OK);
    assert_eq!(fast.app.world.tick, N);
    let h = fast.app.state_hash_hex();
    assert_eq!(h, GOLDEN_LOADING_HASH, "acceptance run hash changed (native vs wasm drift, or a sim change)");
    // The [scripts] main mod loaded at boot and ran on_load at tick 0 (gap1-1 / script-2).
    assert_eq!(mod_vars(&fast.app), json!({"loaded_at": 0, "ticks": N}), "mod");
    assert_eq!(vars(&fast.app, "child"), json!({"spawned_at": SPAWN_TICK + 1, "n": N - SPAWN_TICK - 1}));
    assert_eq!(collider_status(&mut fast.app), "ready");
    let gear_y = fast.app.world.get::<gv_core::Transform2D>(find(&fast.app, "gear")).unwrap().pos[1];
    assert!(gear_y < 0.5, "the gear fell onto the ground with its collider: y = {gear_y}");

    // One sim.step {N}; N × sim.step {1}; odd chunks.
    for chunk in [N, 1, 7] {
        let mut e = engine(&root, &["--paused"]);
        ready(&mut e);
        step_to(&mut e, N, chunk);
        assert_eq!(e.app.state_hash_hex(), h, "sim.step chunks of {chunk}");
    }

    // Real-time frames running k ticks each (never past N).
    for k in [1u64, 2, 4, 5] {
        let mut e = engine(&root, &[]);
        ready(&mut e);
        let dt = e.app.world.resource::<gv_core::Time>().dt as f64;
        let mut frames = 0;
        while e.app.world.tick < N {
            let want = k.min(N - e.app.world.tick);
            assert_eq!(e.frame(dt * want as f64 + dt * 1e-4), Step::Continue);
            frames += 1;
            assert!(frames < 10_000);
        }
        assert_eq!(e.app.world.tick, N);
        assert_eq!(e.app.state_hash_hex(), h, "real time, {k} ticks per frame");
    }

    // Snapshots restored into fresh engines: before the spawn (the scripts and the collider
    // were never used by the fresh engine) and after it.
    for (t, before_boot) in [(SPAWN_TICK - 2, true), (SPAWN_TICK - 2, false), (40, true), (40, false)] {
        let mut src = engine(&root, &["--paused"]);
        ready(&mut src);
        step_to(&mut src, t, t);
        let snap = src.app.snapshot().unwrap();
        let mut fresh = engine(&root, &["--paused"]);
        if before_boot {
            fresh.app.restore(&snap).unwrap(); // the restored state stands: no start scene, no mod boot
        } else {
            ready(&mut fresh); // booted with the start scene, then replaced
            fresh.app.restore(&snap).unwrap();
        }
        ready(&mut fresh);
        assert_eq!(fresh.app.world.tick, t);
        step_to(&mut fresh, N, N);
        assert_eq!(fresh.app.state_hash_hex(), h, "restored at tick {t} (before boot: {before_boot}) into a fresh engine");
    }
}

/// physics-2 / gap1-2: a corrupt collider asset fails: the gate opens, the run completes, and
/// the body reports collider.status "error".
#[test]
fn corrupt_collider_asset_opens_the_gate_and_reports_an_error() {
    let root = package_root("accept_corrupt", true);
    let mut e = engine(&root, &[&format!("--ticks={N}")]);
    assert_eq!(e.run_to_exit(), exit::OK);
    assert_eq!(e.app.world.tick, N);
    assert_eq!(collider_status(&mut e.app), "error");
    let mut p = engine(&root, &["--paused"]);
    ready(&mut p);
    let r = p.app.call("sim.step", json!({"ticks": N})).unwrap();
    assert_eq!(r["ticks_run"], N, "{r}");
    let gv_core::Reply::Deferred(_) = p.app.dispatch("engine.wait_ready", json!({}), true) else { panic!("deferred") };
    let done = p.app.api.take_completed();
    assert!(done.len() == 1 && done[0].1.is_ok(), "ready at once: a failed asset is not loading: {done:?}");
}

/// engine_tools-4: a panic decides the exit code of runs that end by themselves, also on the
/// last tick and in real-time `--exit-after` runs (which used to exit 0).
#[test]
fn panics_exit_with_the_panic_code() {
    let boom = |at: u64| {
        move |app: &mut App| {
            app.add_system(Stage::Tick, "test.boom", 0, move |app| {
                if app.world.tick == at {
                    panic!("boom at tick {at}");
                }
            });
        }
    };
    let mut last = Engine::new(cfg(Path::new(""), &["--packages=", "--ticks=10"]), boom(9));
    assert_eq!(last.run_to_exit(), exit::PANIC, "panic on the last tick");
    let mut rt = Engine::new(cfg(Path::new(""), &["--packages=", "--exit-after=600"]), boom(2));
    let mut code = None;
    for _ in 0..1000 {
        if let Step::Exit(c) = rt.frame(1.0 / 60.0) {
            code = Some(c);
            break;
        }
    }
    assert_eq!(code, Some(exit::PANIC), "real-time --exit-after run, nobody attached: exits at once");
}

/// The browser's IO on any platform: completions only in poll, no synchronous reads.
struct AsyncFs(SyncBackend);
impl IoBackend for AsyncFs {
    fn name(&self) -> &'static str {
        "async_fs"
    }
    fn submit(&mut self, id: IoId, req: IoRequest) {
        self.0.submit(id, req)
    }
    fn cancel(&mut self, id: IoId) {
        self.0.cancel(id)
    }
    fn poll(&mut self, out: &mut Vec<IoCompletion>) {
        self.0.poll(out)
    }
    fn is_sync(&self) -> bool {
        false
    }
}

fn async_engine(root: &Path, extra: &[&str]) -> Engine {
    std::fs::write(root.join("index.json"), gv_assets::io::build_root_index(root).unwrap()).unwrap();
    Engine::new(cfg(root, extra), |app| {
        app.world.runtime_mut::<gv_assets::Assets>().unwrap().set_io_backend(Box::new(AsyncFs(SyncBackend::new())));
    })
}

fn run_frames(e: &mut Engine) -> i32 {
    for _ in 0..20_000 {
        if let Step::Exit(c) = e.frame(1.0 / 60.0) {
            return c;
        }
        #[cfg(not(target_os = "emscripten"))]
        std::thread::sleep(std::time::Duration::from_micros(50));
    }
    panic!("no exit");
}

/// The same content through asynchronous IO (the browser): preloaded behind the gate, same
/// state. And engine_tools-13: a start scene whose read fails ends the run (LOADING) instead of
/// logging and exiting 0.
#[test]
fn async_io_gives_the_same_state_and_a_failed_start_scene_exits_loading() {
    let root = package_root("accept_async", false);
    let mut fast = engine(&root, &[&format!("--ticks={N}")]);
    assert_eq!(fast.run_to_exit(), exit::OK);
    let mut a = async_engine(&root, &[&format!("--ticks={N}")]);
    assert_eq!(a.run_to_exit(), exit::OK);
    assert_eq!(a.app.state_hash_hex(), fast.app.state_hash_hex(), "async IO, same state");
    assert_eq!(mod_vars(&a.app)["loaded_at"], 0);

    let root = package_root("accept_async_gone", false);
    std::fs::write(root.join("index.json"), gv_assets::io::build_root_index(&root).unwrap()).unwrap();
    std::fs::remove_file(root.join("acc/scenes/main.scene.json")).unwrap(); // listed, 404 now
    let mut e = Engine::new(cfg(&root, &[]), |app| {
        app.world.runtime_mut::<gv_assets::Assets>().unwrap().set_io_backend(Box::new(AsyncFs(SyncBackend::new())));
    });
    assert_eq!(run_frames(&mut e), exit::LOADING, "the start scene failed");

    // Another scene failing in a run that ends by itself, nobody attached: LOADING too.
    let root = package_root("accept_async_other", false);
    std::fs::write(root.join("acc/scenes/other.scene.json"), SCENE).unwrap();
    let mut e = async_engine(&root, &["--ticks=100000", "--scene=none"]);
    ready(&mut e);
    std::fs::remove_file(root.join("acc/scenes/other.scene.json")).unwrap();
    e.app
        .world
        .runtime_mut::<gv_assets::Assets>()
        .unwrap()
        .cancel(gv_assets::AssetPath::parse("acc:/scenes/other.scene.json").unwrap().id());
    let r = e.app.call("scene.load", json!({"path": "acc:/scenes/other.scene.json"})).unwrap();
    assert_eq!(r["pending"], true, "{r}");
    assert_eq!(run_frames(&mut e), exit::LOADING);
}

/// gap1-5: hot reload is off unless a person runs the game interactively (or asks for it), so
/// file edits never land at wall-clock-dependent ticks of hashed, scripted or agent runs.
#[test]
fn hot_reload_defaults_off_for_scripted_runs() {
    let root = package_root("accept_hot", false);
    let mode = |extra: &[&str]| {
        let mut e = engine(&root, extra);
        let m = e.app.call("engine.mode", json!({})).unwrap();
        assert_eq!(m["hot_reload"], json!(e.app.world.runtime::<gv_assets::Assets>().unwrap().config().hot_reload));
        m["hot_reload"].as_bool().unwrap()
    };
    assert!(!mode(&["--ticks=5"]), "fast runs");
    assert!(!mode(&["--paused"]), "agent-stepped runs");
    assert!(!mode(&["--exit-after=1"]), "timed runs");
    assert!(mode(&["--ticks=5", "--hot-reload=on"]), "asked for");
    assert!(!mode(&["--hot-reload=off"]));
    assert_eq!(mode(&[]), cfg!(debug_assertions) && !cfg!(target_os = "emscripten"), "interactive native debug runs");
    let bad = EngineConfig::from_args_and_env(&["--hot-reload=maybe".to_string()], &|_| None).unwrap_err();
    assert!(bad.message.contains("on or off"), "{bad}");
    let env = EngineConfig::from_args_and_env(&[], &|k| (k == "GV_HOT_RELOAD").then(|| "on".to_string())).unwrap();
    assert!(env.hot_reload());
}
