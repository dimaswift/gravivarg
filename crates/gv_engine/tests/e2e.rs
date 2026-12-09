//! gv_engine end-to-end tests in nogpu mode. Run natively (`cargo test -p gv_engine`) and as
//! wasm under node (`cargo wtest -p gv_engine`): the golden hashes must match on both. The
//! golden tests are named `golden_*` so `cargo xtask golden` selects them.
use gv_core::{App, Component, Deserialize, JsonSchema, Plugin, Serialize, Stage, Time, Transform2D, Value, json};
use gv_engine::{Engine, EngineConfig, InputState, RunMode, Step, exit};

/// `--mode=nogpu --ticks=300` with [`TestGame`] and no input.
const GOLDEN_RUN_HASH: &str = "e6691a38650e5b8d";
/// The scripted input session of `golden_input_record_and_replay`.
const GOLDEN_INPUT_HASH: &str = "0e62e24f4c24c502";
/// The session of `golden_camera_follow_input_record_and_replay` (mouse through a perspective camera
/// that follows the mover: libm tan, native == wasm).
const GOLDEN_CAMERA_INPUT_HASH: &str = "1631f41db3d1f9f1";

/// Moves with the arrow keys, follows the mouse while the left button is held, counts jumps.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
struct Mover {
    /// Jumps (space presses) so far.
    jumps: u32,
    /// Wheel notches accumulated.
    wheel: f32,
}
impl Component for Mover {
    const NAME: &'static str = "test.Mover";
}

struct TestGame;
impl Plugin for TestGame {
    fn name(&self) -> &'static str {
        "test_game"
    }
    fn build(&self, app: &mut App) {
        app.world.register::<Mover>("test mover");
        app.add_system(Stage::Startup, "test.setup", 0, |app| {
            let e = app.world.spawn_named("mover");
            app.world.insert(e, Transform2D { pos: [0.0, 0.0], rot: 0.0 });
            app.world.insert(e, Mover::default());
            let s = app.world.spawn_named("drifter");
            app.world.insert(s, Transform2D { pos: [1.0, 1.0], rot: 0.0 });
        });
        app.add_system(Stage::Tick, "test.move", 200, |app| {
            let dt = app.world.resource::<Time>().dt;
            let inp = app.world.resource::<InputState>().clone();
            let movers: Vec<_> = app.world.store::<Mover>().entities().to_vec();
            for e in movers {
                let mut t = app.world.get_mut::<Transform2D>(e).unwrap();
                t.pos[0] += inp.axis("left", "right") * 2.0 * dt;
                t.pos[1] += inp.axis("down", "up") * 2.0 * dt;
                if inp.mouse.buttons.iter().any(|b| b == "left") {
                    t.pos[0] += (inp.mouse.pos[0] - t.pos[0]) * 0.1;
                    t.pos[1] += (inp.mouse.pos[1] - t.pos[1]) * 0.1;
                }
                t.rot += inp.text.len() as f32 * 0.01;
                drop(t);
                let mut m = app.world.get_mut::<Mover>(e).unwrap();
                m.jumps += inp.just_pressed("space") as u32;
                m.wheel += inp.mouse.wheel[1];
            }
            // something that moves without input, using the RNG
            let r = app.world.resource_mut::<gv_core::Rng>().range_f32(-0.01, 0.01);
            for e in app.world.find_by_name("drifter") {
                app.world.get_mut::<Transform2D>(e).unwrap().pos[0] += r;
            }
        });
    }
}

fn nogpu(extra: &[&str]) -> EngineConfig {
    let mut args: Vec<String> = vec!["--mode=nogpu".into(), "--audio=off".into(), "--packages=".into()];
    args.extend(extra.iter().map(|s| s.to_string()));
    EngineConfig::from_args_and_env(&args, &|_| None).unwrap()
}

fn engine(extra: &[&str]) -> Engine {
    Engine::new(nogpu(extra), |app| {
        app.add_plugin(TestGame);
    })
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn err(app: &mut App, m: &str, p: Value) -> gv_core::ApiError {
    match app.call(m, p) {
        Ok(v) => panic!("{m} should fail, got {v}"),
        Err(e) => {
            assert!(e.data.get("hint").is_some(), "{m}: error without hint: {e}");
            e
        }
    }
}

#[test]
fn golden_nogpu_run_hash() {
    let mut a = engine(&["--ticks=300", "--seed=42"]);
    assert_eq!(a.cfg.mode, RunMode::NoGpu);
    assert!(a.cfg.fast());
    assert_eq!(a.run_to_exit(), exit::OK);
    assert_eq!(a.app.world.tick, 300);
    let mut b = engine(&["--ticks=300", "--seed=42"]);
    b.run_to_exit();
    assert_eq!(a.app.state_hash_hex(), b.app.state_hash_hex());
    let mut c = engine(&["--ticks=300", "--seed=43"]);
    c.run_to_exit();
    assert_ne!(a.app.state_hash_hex(), c.app.state_hash_hex(), "seed must matter");
    assert_eq!(a.app.state_hash_hex(), GOLDEN_RUN_HASH, "nogpu run hash changed (native vs wasm drift, or a sim change)");
}

/// Scripted input session: returns (hash, recording).
fn input_session(app: &mut App) -> (String, Value) {
    call(app, "input.record", json!({"action": "start", "name": "session"}));
    for t in 0..120u64 {
        match t {
            5 => {
                call(app, "input.press", json!({"key": "right", "ticks": 30}));
            }
            8 => {
                // tap within one tick: pressed + released, never held
                call(app, "input.press", json!({"key": "space"}));
                call(app, "input.release", json!({"key": "space"}));
            }
            20 => {
                call(app, "input.set_mouse", json!({"world": [2.0, 1.5], "buttons": ["left"]}));
            }
            25 => {
                call(app, "input.press", json!({"key": "KeyW"}));
                call(app, "input.set_mouse", json!({"wheel": [0.0, 2.0]}));
                gv_engine::input::queue(app, gv_engine::input::PendingInput::Text("hi".into()));
            }
            40 => {
                call(app, "input.release", json!({"key": "w"}));
                call(app, "input.press", json!({"key": "up", "ticks": 10}));
            }
            60 => {
                call(app, "input.set_mouse", json!({"screen": [0.25, 0.75], "buttons": []}));
                call(app, "input.press", json!({"key": "space"}));
            }
            90 => {
                call(app, "input.release", json!({"all": true}));
            }
            _ => {}
        }
        app.tick();
    }
    let rec = call(app, "input.record", json!({"action": "stop", "include": true}));
    (app.state_hash_hex(), rec["recording"].clone())
}

#[test]
fn golden_input_record_and_replay() {
    let mut e = engine(&[]);
    let app = &mut e.app;
    app.startup();
    let s0 = app.snapshot().unwrap();
    let (h1, rec) = input_session(app);
    let mover = app.world.find_by_name("mover")[0];
    let m = app.world.get_json(mover, "test.Mover").unwrap();
    assert_eq!(m["jumps"], 2, "tap at 8 and press at 60: {m}");
    assert_eq!(m["wheel"], 2.0);
    let st = call(app, "input.state", json!({}));
    assert_eq!(st["state"]["keys"], json!([]), "{st}");
    assert!(rec["frames"].as_array().unwrap().len() < 60, "only changed ticks are stored");
    assert_eq!(rec["ticks"], 120);

    // same session again from the same snapshot → same hash
    app.restore(&s0).unwrap();
    let (h2, _) = input_session(app);
    assert_eq!(h1, h2, "input injection is not deterministic");

    // replay by name into the restored state
    app.restore(&s0).unwrap();
    let r = call(app, "input.replay", json!({"name": "session"}));
    assert_eq!(r["end_tick"], 120);
    err(app, "input.press", json!({"key": "a"})); // live input refused while replaying
    app.step(120);
    assert_eq!(app.state_hash_hex(), h1, "named replay diverged");
    assert_eq!(call(app, "input.state", json!({}))["replaying"], Value::Null);

    // inline replay in a fresh engine
    let mut f = engine(&[]);
    f.app.startup();
    f.app.restore(&s0).unwrap();
    call(&mut f.app, "input.replay", json!({"recording": rec}));
    f.app.step(120);
    assert_eq!(f.app.state_hash_hex(), h1, "inline replay in a fresh app diverged");

    assert_eq!(h1, GOLDEN_INPUT_HASH, "input session hash changed (native vs wasm drift?)");
}

#[test]
fn timed_press_holds_exactly_n_ticks() {
    let mut e = engine(&[]);
    let app = &mut e.app;
    app.startup();
    call(app, "input.press", json!({"key": "right", "ticks": 3}));
    let mut held = Vec::new();
    for _ in 0..5 {
        app.tick();
        held.push(app.world.resource::<InputState>().held("right"));
    }
    assert_eq!(held, vec![true, true, true, false, false]);
}

#[test]
fn input_api_errors_are_structured() {
    let mut e = engine(&[]);
    let app = &mut e.app;
    let x = err(app, "input.press", json!({"key": "spcae"}));
    assert_eq!(x.data["similar"][0], "space", "{x}");
    err(app, "input.press", json!({"key": "a", "ticks": 0}));
    err(app, "input.press", json!({"key": "a", "tick": 3}));
    err(app, "input.release", json!({}));
    err(app, "input.release", json!({"key": "a", "all": true}));
    err(app, "input.set_mouse", json!({}));
    err(app, "input.set_mouse", json!({"screen": [0.5, 0.5], "world": [0.0, 0.0]}));
    err(app, "input.set_mouse", json!({"screen": [9.0, 0.5]}));
    err(app, "input.set_mouse", json!({"buttons": ["thumb"]}));
    err(app, "input.record", json!({"action": "pause"}));
    err(app, "input.record", json!({"action": "stop"}));
    let x = err(app, "input.replay", json!({"name": "nothing"}));
    assert!(x.message.contains("not found"), "{x}");
    err(app, "input.replay", json!({"stop": true}));
    err(app, "input.replay", json!({"recording": {"start_tick": 0, "ticks": 2, "frames": [[5, {}]]}}));
    call(app, "input.record", json!({"action": "start"}));
    err(app, "input.record", json!({"action": "start"}));
    err(app, "input.replay", json!({}));
}

/// agent-friction 7: `engine.mode.args` is readable by any client (Lua, logs, agents), so the
/// bridge token never appears there, in any spelling.
#[test]
fn engine_mode_args_hide_the_control_token() {
    let args: Vec<String> =
        ["--mode=nogpu", "--control-token=s3cret-token", "--Control_Token", "s3cret-token", "--seed=3"].map(String::from).to_vec();
    let cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    assert_eq!(cfg.control.token.as_deref(), Some("s3cret-token"), "the hub still gets it");
    let mut app = gv_engine::build_app(&cfg);
    let m = call(&mut app, "engine.mode", json!({}));
    let shown = m["args"].to_string();
    assert!(!shown.contains("s3cret"), "{shown}");
    assert_eq!(m["args"], json!(["--mode=nogpu", "--control-token=<redacted>", "--Control_Token", "<redacted>", "--seed=3"]));
    let lua = call(&mut app, "script.eval", json!({"code": "return gv.call('engine.mode', {}).args[2]"}));
    assert!(!lua.to_string().contains("s3cret"), "{lua}");
}

#[test]
fn engine_quit_and_mode() {
    let mut e = engine(&[]);
    assert!(!e.cfg.fast());
    let m = call(&mut e.app, "engine.mode", json!({}));
    assert_eq!(m["mode"], "nogpu");
    assert_eq!(m["fast"], false);
    assert_eq!(m["gpu"], false);
    assert_eq!(m["platform"], if cfg!(target_os = "emscripten") { "web" } else { "native" });
    assert_eq!(e.frame(1.0 / 60.0), Step::Continue);
    assert_eq!(e.frame(1.0 / 60.0), Step::Continue);
    assert!(e.app.world.tick >= 1, "real-time frames tick");
    assert_eq!(m["page_visible"], true);
    assert_eq!(m["panic"], if cfg!(panic = "abort") { "abort" } else { "unwind" });
    // exit codes the OS cannot carry are refused (256 would read as 0, -1 as 255)
    for bad in [256, -1, 126, 255] {
        let x = err(&mut e.app, "engine.quit", json!({"code": bad}));
        assert_eq!(x.code, gv_core::codes::INVALID_PARAMS, "{bad}: {x}");
    }
    assert_eq!(e.frame(1.0 / 60.0), Step::Continue, "a refused quit does not quit");
    call(&mut e.app, "engine.quit", json!({"code": 7}));
    assert_eq!(e.frame(1.0 / 60.0), Step::Exit(7));
    assert_eq!(e.finish(7), 7);
    assert!(e.app.api.info("engine.quit").is_some_and(|i| !i.scriptable), "engine.quit is control-only");
}

/// The methods a script hook (or mod code) may call through `gv.call`. They read or change
/// simulation state only. Everything else is `host` (wall clock, files, saves, settings,
/// platform, runtime diagnostics: allowed from script.eval and the control plane) or
/// control-only. A new method lands here only on purpose: hooks that read host state make
/// replays, saves and native vs web runs diverge, and mods must not touch the user's files.
const SCRIPT_CALLABLE: &[&str] = &[
    // Sound effects are fire-and-forget output (the simulation never reads audio state).
    "audio.play",
    "audio.set_bus",
    "audio.set_voice",
    "audio.stop",
    "audio.synths",
    "entity.despawn",
    "entity.find",
    "entity.get",
    "entity.patch",
    "entity.remove",
    "entity.set",
    "entity.spawn",
    "physics.apply_impulse",
    "physics.body",
    "physics.contacts",
    "physics.debug_shapes",
    "physics.joint",
    "physics.joint_motor",
    "physics.overlaps",
    "physics.query_aabb",
    "physics.query_circle",
    "physics.query_point",
    "physics.raycast",
    "physics.set_gravity",
    "physics.set_velocity",
    "physics.settings",
    "physics.snap_layer",
    // View output (camera follow, debug drawing); the simulation does not read it back.
    "render.camera",
    "render.debug",
    "render.draw",
    "render.materials",
    "render.prims",
    "render.settings",
    // Prefab reads inside a tick use the same deterministic fetch as scene.spawn (no part files).
    "scene.load",
    "scene.prefab_info",
    "scene.spawn",
    "sim.seed",
    "world.query",
    "world.resource",
    "world.schemas",
    "world.set_resource",
    "world.stats",
];

#[test]
fn script_callable_surface_is_an_explicit_allowlist() {
    let e = engine(&[]);
    let scriptable: Vec<&str> = e.app.api.infos().filter(|i| i.scriptable).map(|i| i.name).collect();
    assert_eq!(
        scriptable, SCRIPT_CALLABLE,
        "scriptable methods changed: mark host/diagnostic methods .host(), or extend the allowlist on purpose"
    );
    for m in [
        "scene.save",
        "scene.list",
        "save.write",
        "save.delete",
        "save.rename",
        "save.list",
        "save.autosave",
        "settings.set",
        "settings.get",
        "perf.stats",
        "engine.mode",
        "engine.info",
        "physics.stats",
        "assets.reload",
        "assets.info",
        "log.tail",
        "snapshot.list",
        "script.stats",
        "audio.status",
        "render.stats",
        "input.press",
        "log.mark",
    ] {
        let i = e.app.api.info(m).unwrap_or_else(|| panic!("{m} registered"));
        assert!(i.host && !i.scriptable, "{m} must be host-only");
    }
    for i in e.app.api.infos() {
        assert!(!(i.host && i.scriptable), "{}: host methods are never scriptable", i.name);
    }
}

#[test]
fn paused_engine_does_not_tick_but_serves_requests() {
    let mut e = engine(&["--paused"]);
    for _ in 0..5 {
        assert_eq!(e.frame(0.1), Step::Continue);
    }
    assert_eq!(e.app.world.tick, 0);
    call(&mut e.app, "sim.step", json!({"ticks": 3}));
    assert_eq!(e.app.world.tick, 3);
}

/// An agent program (`agent.run`, docs/systems/agent.md) runs across engine frames: the engine
/// pumps it every frame in time slices, nothing ticks on its own meanwhile (the simulation is
/// held, although it runs in real time), and the program's steps give the same state as one
/// `sim.step` call.
#[test]
fn an_agent_program_runs_across_engine_frames_and_holds_the_simulation() {
    let mut e = engine(&["--paused"]);
    e.frame(0.0); // startup
    call(&mut e.app, "sim.resume", json!({}));
    gv_script::set_agent_slice(&mut e.app, 0.0002); // a few ticks per frame
    let t0 = e.app.world.tick;
    let code = "local t0 = gv.tick()\nlocal s = gv.step(1500)\nreturn {t0 = t0, ran = s.ticks_run, tick = gv.tick(), hash = gv.hash()}";
    let tok = match e.app.dispatch("agent.run", json!({"code": code}), true) {
        gv_core::Reply::Deferred(t) => t,
        gv_core::Reply::Now(r) => panic!("{r:?}"),
    };
    let mut frames = 0;
    let reply = loop {
        if let Some((_, r)) = e.app.api.take_completed().into_iter().find(|(t, _)| *t == tok) {
            break r.unwrap_or_else(|e| panic!("program failed: {e} {}", e.data));
        }
        assert!(gv_script::agent_running(&e.app));
        assert_eq!(e.app.call("sim.status", json!({})).unwrap()["held_by"], "agent.run");
        assert_eq!(e.frame(0.1), Step::Continue);
        frames += 1;
        assert!(frames < 100_000, "the program never finished");
    };
    let r = &reply["result"];
    assert_eq!((r["t0"].as_u64(), r["ran"].as_u64(), r["tick"].as_u64()), (Some(t0), Some(1500), Some(t0 + 1500)), "{reply}");
    assert!(frames > 1, "it spanned frames ({frames})");
    assert_eq!(reply["ticks_run"], 1500);
    // Released: real time ticks again.
    assert!(!gv_script::agent_running(&e.app));
    e.frame(0.1);
    assert!(e.app.world.tick > t0 + 1500, "real time ticks again after the program");
    // The same ticks by one sim.step give the same state.
    let mut b = engine(&["--paused"]);
    b.frame(0.0);
    call(&mut b.app, "sim.step", json!({"ticks": t0 + 1500}));
    assert_eq!(r["hash"].as_str(), Some(b.app.state_hash_hex().as_str()));
}

/// A paused fast run (`--paused --ticks`, waiting for an agent) waits between idle frames
/// instead of spinning a core (engine_tools-15). Natively only: under node the idle wait is
/// skipped (sleeping would busy-wait anyway).
#[cfg(not(target_os = "emscripten"))]
#[test]
fn paused_fast_run_does_not_spin() {
    let mut e = engine(&["--ticks=100", "--paused", "--exit-after=0.3"]);
    assert!(e.cfg.fast());
    assert_eq!(e.run_to_exit(), exit::OK);
    assert_eq!(e.app.world.tick, 0);
    assert!(e.frames() < 1000, "{} frames in 0.3 s: the idle loop spins", e.frames());
}

#[test]
fn panic_in_fast_mode_exits_with_panic_code() {
    let mut e = Engine::new(nogpu(&["--ticks=100"]), |app| {
        app.add_system(Stage::Tick, "test.boom", 0, |app| {
            if app.world.tick == 10 {
                panic!("boom at tick 10");
            }
        });
    });
    assert_eq!(e.run_to_exit(), exit::PANIC);
    assert!(e.app.world.tick <= 11);
}

/// `--scene` that does not load exits 4 before any tick (docs_tests-8).
#[test]
fn failing_scene_is_an_error_exit() {
    let mut e = engine(&["--ticks=5", "--scene=core:/nothing.scene.json"]);
    assert_eq!(e.run_to_exit(), exit::LOADING);
    assert_eq!(e.app.world.tick, 0);
    let tail = call(&mut e.app, "log.tail", json!({"level": "error", "limit": 500}));
    assert!(tail.to_string().contains("nothing.scene.json"), "the error names the scene: {tail}");

    // a scene file that is not a scene: also exit 4, with the parse error in the log
    let dir = scratch_dir("bad_scene");
    std::fs::create_dir_all(dir.join("testpkg/scenes")).unwrap();
    std::fs::write(dir.join("testpkg/package.toml"), "[package]\nid = \"testpkg\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::write(dir.join("testpkg/scenes/broken.scene.json"), "{ this is not json").unwrap();
    let mut e = engine(&["--ticks=5", &format!("--packages={}", dir.display()), "--scene=testpkg:/scenes/broken.scene.json"]);
    assert_eq!(e.run_to_exit(), exit::LOADING);
    assert_eq!(e.app.world.tick, 0);
    let tail = call(&mut e.app, "log.tail", json!({"level": "error", "limit": 500}));
    assert!(tail.to_string().contains("broken.scene.json"), "{tail}");
}

/// `ui.load` reads panel files again: an edited panel shows up without a file watcher (a
/// headless engine has none), and a new file is found.
#[test]
fn ui_load_reads_edited_and_new_panel_files() {
    let dir = scratch_dir("ui_load");
    std::fs::create_dir_all(dir.join("testpkg/ui")).unwrap();
    std::fs::write(dir.join("testpkg/package.toml"), "[package]\nid = \"testpkg\"\nversion = \"0.1.0\"\n").unwrap();
    let panel = |text: &str| {
        json!({"format": "gv-ui/1", "name": "hello", "root": {"type": "window", "children": [{"type": "text", "id": "hello.text", "text": text}]}}).to_string()
    };
    std::fs::write(dir.join("testpkg/ui/hello.ui.json"), panel("one")).unwrap();
    let mut e = engine(&[&format!("--packages={}", dir.display())]);
    let text = |e: &mut Engine, id: &str| {
        let t = call(&mut e.app, "ui.tree", json!({}));
        let views = t["views"].to_string();
        let i = views.find(&format!("\"id\":\"{id}\""));
        i.map(|_| {
            t["views"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|v| v["children"].as_array().cloned().unwrap_or_default())
                .find(|c| c["id"] == id)
                .map(|c| c["text"].clone())
        })
    };
    // A panel is read on an IO thread when it is read again (`ui.load` reloads it at normal
    // priority), and a busy machine takes its time: frames are stepped until the text is the
    // one waited for, a minute at most, instead of a fixed number of them (friction #70).
    let wait_for = |e: &mut Engine, id: &str, want: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            e.frame(1.0 / 60.0);
            let got = text(e, id);
            if got == Some(Some(json!(want))) || std::time::Instant::now() > deadline {
                return got;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    assert_eq!(wait_for(&mut e, "hello.text", "one"), Some(Some(json!("one"))));
    std::fs::write(dir.join("testpkg/ui/hello.ui.json"), panel("two")).unwrap();
    std::fs::write(
        dir.join("testpkg/ui/more.ui.json"),
        json!({"name": "more", "root": {"type": "window", "children": [{"type": "text", "id": "more.text", "text": "new"}]}}).to_string(),
    )
    .unwrap();
    call(&mut e.app, "ui.load", json!({}));
    assert_eq!(wait_for(&mut e, "hello.text", "two"), Some(Some(json!("two"))), "the edited file was read again");
    assert_eq!(wait_for(&mut e, "more.text", "new"), Some(Some(json!("new"))), "the new file was found");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A package root that cannot be read exits 4 instead of running an empty world with a
/// valid-looking hash (engine_tools-12). `--packages=` (no roots) stays valid.
#[test]
fn unreadable_package_root_is_an_error_exit() {
    let missing = scratch_dir("no_such_root").join("missing");
    let mut e = engine(&["--ticks=5", &format!("--packages={}", missing.display())]);
    assert_eq!(e.run_to_exit(), exit::LOADING);
    assert_eq!(e.app.world.tick, 0);
    let tail = call(&mut e.app, "log.tail", json!({"level": "error", "limit": 500})).to_string();
    assert!(tail.contains("--packages="), "the error says how to fix it: {tail}");
    let mut ok = engine(&["--ticks=5"]);
    assert_eq!(ok.run_to_exit(), exit::OK);
}

/// An empty directory for a test's files (unique per test and process, under the target dir
/// so it is visible natively and to the wasm build under node).
fn scratch_dir(name: &str) -> std::path::PathBuf {
    let d = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("gv_engine_e2e_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Spawn a `render.Camera` through the API (JSON by NAME, like an agent or a scene would).
fn spawn_camera(app: &mut App, camera: Value) -> gv_core::Entity {
    let r = call(app, "entity.spawn", json!({"name": "camera", "components": {"render.Camera": camera}}));
    serde_json::from_value(r["entity"].clone()).unwrap_or_else(|e| panic!("entity.spawn reply {r}: {e}"))
}

/// The camera the renderer uses for the current state (alpha 1: no interpolation).
fn rendered_camera(app: &mut App) -> gv_render::CameraFrame {
    let paused = app.control.paused;
    app.control.paused = true;
    app.run_stage(Stage::Frame);
    app.control.paused = paused;
    app.world.runtime::<gv_render::RenderFrame>().expect("render.extract ran").camera
}

fn mouse(app: &App) -> InputState {
    app.world.resource::<InputState>().clone()
}

#[test]
fn mouse_world_position_is_the_plane_point_under_the_cursor() {
    let mut e = engine(&[]);
    let app = &mut e.app;
    app.startup();
    // no camera: the fixed 10 m orthographic fallback (centre of the screen = origin)
    call(app, "input.set_mouse", json!({"screen": [0.5, 0.5]}));
    app.tick();
    assert_eq!(mouse(app).mouse.pos, [0.0, 0.0]);
    assert_eq!(mouse(app).viewport, [1280.0, 720.0], "the viewport is folded into input.State");
    assert_eq!(call(app, "input.state", json!({}))["camera"], Value::Null);

    let cameras = [
        json!({"projection": {"perspective": {"fov_y": 0.7}}, "position": [1.0, 2.0, 8.0], "target": [1.0, 2.0, 0.0]}),
        json!({"projection": {"perspective": {"fov_y": 0.9}}, "position": [-2.0, -6.0, 5.0], "target": [0.5, 0.5, 0.0], "zoom": 1.5}),
        json!({"projection": {"ortho": {"height": 6.0}}, "position": [3.0, 1.0, 20.0], "target": [3.0, 1.0, 0.0], "zoom": 2.0}),
        json!({"projection": {"perspective": {"fov_y": 0.6}}, "position": [0.0, -1.0, 12.0], "target": [0.0, 0.0, 0.0], "follow": "@mover"}),
    ];
    let mover = app.world.find_by_name("mover")[0];
    app.world.get_mut::<Transform2D>(mover).unwrap().pos = [2.5, -1.0];
    for cam in cameras {
        let cam = match cam["follow"].as_str() {
            Some(_) => {
                let mut c = cam.clone();
                c["follow"] = json!(mover);
                c
            }
            None => cam,
        };
        let c = spawn_camera(app, cam.clone());
        assert_eq!(call(app, "input.state", json!({}))["camera"], json!(c));
        let frame = rendered_camera(app);
        for s in [[0.5f32, 0.5f32], [0.25, 0.75], [0.9, 0.1], [0.0, 1.0]] {
            call(app, "input.set_mouse", json!({"screen": s}));
            app.tick();
            let p = mouse(app).mouse.pos;
            // the renderer draws that plane point exactly under the cursor
            let (px, _) = frame.project([p[0], p[1], 0.0].into(), 1280.0, 720.0).expect("in front of the camera");
            let back = [px.x / 1280.0, px.y / 720.0];
            assert!((back[0] - s[0]).abs() < 1e-4 && (back[1] - s[1]).abs() < 1e-4, "{cam}: screen {s:?} → {p:?} → {back:?}");
        }
        // world → screen → world through the same camera
        let target = [frame.target.x + 0.3, frame.target.y - 0.2];
        call(app, "input.set_mouse", json!({"world": target}));
        app.tick();
        let p = mouse(app).mouse.pos;
        assert!((p[0] - target[0]).abs() < 1e-3 && (p[1] - target[1]).abs() < 1e-3, "{cam}: set_mouse world {target:?} → {p:?}");
        call(app, "entity.despawn", json!({"entity": c}));
    }

    // a point behind a perspective camera cannot be pointed at
    spawn_camera(app, json!({"projection": {"perspective": {"fov_y": 0.6}}, "position": [0.0, -10.0, 1.0], "target": [0.0, 10.0, 1.0]}));
    let x = err(app, "input.set_mouse", json!({"world": [0.0, -20.0]}));
    assert!(x.message.contains("behind"), "{x}");
    // the highest-priority active camera wins
    let top = spawn_camera(
        app,
        json!({"projection": {"ortho": {"height": 4.0}}, "position": [7.0, 7.0, 10.0], "target": [7.0, 7.0, 0.0], "priority": 5}),
    );
    spawn_camera(app, json!({"projection": {"ortho": {"height": 4.0}}, "priority": 9, "active": false}));
    call(app, "input.set_mouse", json!({"screen": [0.5, 0.5]}));
    app.tick();
    assert_eq!(call(app, "input.state", json!({}))["camera"], json!(top));
    assert_eq!(mouse(app).mouse.pos, [7.0, 7.0]);
}

/// Camera follows the mover; the mover chases the mouse world position (a feedback loop through
/// the camera mapping), keys move it, touches are mapped too. Recorded and replayed.
fn camera_session(app: &mut App) -> (String, Value) {
    call(app, "input.record", json!({"action": "start", "name": "cam"}));
    for t in 0..150u64 {
        match t {
            3 => {
                call(app, "input.set_mouse", json!({"screen": [0.8, 0.3], "buttons": ["left"]}));
            }
            30 => {
                call(app, "input.press", json!({"key": "left", "ticks": 40}));
                gv_engine::input::queue(app, gv_engine::input::PendingInput::Touches(vec![(7, [0.2, 0.6], false)]));
            }
            60 => {
                call(app, "input.set_mouse", json!({"screen": [0.1, 0.9]}));
                gv_engine::input::set_viewport(app, 900.0, 900.0); // a resize: aspect 1
            }
            90 => {
                // a world point next to the (moving) mover, converted through the camera now
                let mover = app.world.find_by_name("mover")[0];
                let p = app.world.get::<Transform2D>(mover).unwrap().pos;
                call(app, "input.set_mouse", json!({"world": [p[0] - 1.0, p[1] + 0.5]}));
                gv_engine::input::queue(app, gv_engine::input::PendingInput::Touches(vec![(7, [0.2, 0.6], true)]));
            }
            120 => {
                call(app, "input.set_mouse", json!({"buttons": []}));
            }
            _ => {}
        }
        app.tick();
    }
    let rec = call(app, "input.record", json!({"action": "stop", "include": true}));
    (app.state_hash_hex(), rec["recording"].clone())
}

#[test]
fn golden_camera_follow_input_record_and_replay() {
    let mut e = engine(&[]);
    let app = &mut e.app;
    app.startup();
    let mover = app.world.find_by_name("mover")[0];
    spawn_camera(
        app,
        json!({"projection": {"perspective": {"fov_y": 0.8}}, "position": [0.0, -3.0, 9.0], "target": [0.0, 0.0, 0.0], "follow": mover, "zoom": 1.25}),
    );
    let s0 = app.snapshot().unwrap();
    let (h1, rec) = camera_session(app);
    let st = mouse(app);
    assert_eq!(st.viewport, [900.0, 900.0]);
    let pos = app.world.get::<Transform2D>(mover).unwrap().pos;
    assert!(pos[0].abs() > 0.5 && pos.iter().all(|x| x.is_finite()), "the mover chased the mouse: {pos:?}");
    assert!(rec["frames"].as_array().unwrap().len() > 100, "the followed camera moves: pos changes nearly every tick");

    // same calls from the same snapshot (viewport back to 1280×720 as at the start)
    app.restore(&s0).unwrap();
    gv_engine::input::set_viewport(app, 1280.0, 720.0);
    let (h2, _) = camera_session(app);
    assert_eq!(h1, h2, "camera-mapped input is not deterministic");

    // named replay, with a different window size: the recorded states win
    app.restore(&s0).unwrap();
    gv_engine::input::set_viewport(app, 333.0, 777.0);
    call(app, "input.replay", json!({"name": "cam"}));
    app.step(150);
    assert_eq!(app.state_hash_hex(), h1, "named replay diverged");

    // inline replay in a fresh engine
    let mut f = engine(&[]);
    f.app.startup();
    f.app.restore(&s0).unwrap();
    call(&mut f.app, "input.replay", json!({"recording": rec}));
    f.app.step(150);
    assert_eq!(f.app.state_hash_hex(), h1, "inline replay in a fresh app diverged");

    assert_eq!(h1, GOLDEN_CAMERA_INPUT_HASH, "camera input session hash changed (native vs wasm drift?)");
}

/// Pending work for a game-registered loading gate (runtime resource; gate fns cannot capture).
struct GamePending(usize);

/// A game gate holds API ticks; `engine.wait_ready` replies once every gate is open, or times
/// out with what is still loading; it answers at once when nothing loads.
#[test]
fn loading_gate_and_wait_ready() {
    use gv_core::{Reply, codes};
    let mut e = Engine::new(nogpu(&["--paused"]), |app| {
        app.add_plugin(TestGame);
        app.world.insert_runtime(GamePending(3));
        app.add_loading_gate("game", |a| a.world.runtime::<GamePending>().map_or(0, |p| p.0));
    });
    // Before the first frame the content is not booted yet: both gates hold.
    let err = e.app.call("sim.step", json!({"ticks": 1})).unwrap_err();
    assert_eq!(err.code, codes::BAD_STATE, "{err}");
    assert_eq!(err.data["loading"], json!({"boot": 1, "game": 3}), "{err}");

    let Reply::Deferred(waiting) = e.app.dispatch("engine.wait_ready", json!({}), true) else {
        panic!("wait_ready must defer while loading")
    };
    let Reply::Deferred(short) = e.app.dispatch("engine.wait_ready", json!({"timeout_s": 1e-6}), true) else { panic!("defer") };
    let Reply::Now(Err(bad)) = e.app.dispatch("engine.wait_ready", json!({"timeout_s": -1}), true) else {
        panic!("bad timeout must fail now")
    };
    assert_eq!(bad.code, codes::INVALID_PARAMS);
    assert!(bad.hint_text().is_some());

    assert_eq!(e.frame(0.016), Step::Continue);
    let done = e.app.api.take_completed();
    assert_eq!(done.len(), 1, "only the short wait times out: {done:?}");
    assert_eq!(done[0].0, short);
    let err = done[0].1.as_ref().unwrap_err();
    assert_eq!(err.code, codes::BAD_STATE);
    assert_eq!(err.data["loading"], json!({"game": 3}), "booted after the first frame: {err}");
    let mode = call(&mut e.app, "engine.mode", json!({}));
    assert_eq!(mode["loading"], 3);
    assert_eq!(mode["loading_gates"], json!({"game": 3}));
    assert_eq!(e.app.world.tick, 0);

    e.app.world.runtime_mut::<GamePending>().unwrap().0 = 0;
    assert_eq!(e.frame(0.016), Step::Continue);
    let done = e.app.api.take_completed();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].0, waiting);
    let v = done[0].1.as_ref().unwrap();
    assert_eq!(v["ready"], true, "{v}");
    assert_eq!(v["tick"], 0, "paused: waiting never ticks");

    // Nothing loading: the reply is immediate (completed during dispatch), and sim.step works.
    let Reply::Deferred(now) = e.app.dispatch("engine.wait_ready", json!({}), true) else { panic!("defer") };
    let done = e.app.api.take_completed();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].0, now);
    assert_eq!(call(&mut e.app, "sim.step", json!({"ticks": 2}))["ticks_run"], 2);
}

/// gap3-6: wasm links the shadow stack first (`-Wl,--stack-first` in .cargo/config.toml), so an
/// overflow runs below address 0 and traps at once instead of overwriting the statics and the
/// allocator above it, and it is 4 MB (deeper than the old 1 MB). Native stacks have guard pages.
#[cfg(target_os = "emscripten")]
#[test]
fn wasm_stack_sits_below_static_data() {
    static DATA: [u8; 4] = [1, 2, 3, 4];
    let local = std::hint::black_box([0u8; 256]); // address taken: on the shadow stack
    let stack = std::hint::black_box(&local) as *const [u8; 256] as usize;
    let data = std::hint::black_box(&DATA) as *const [u8; 4] as usize;
    assert!(stack < data, "stack at {stack:#x} is above static data at {data:#x}: link with -Wl,--stack-first");
    assert!(stack > (1 << 20) + (512 << 10), "stack top {stack:#x}: expected -sSTACK_SIZE=4MB");
}

/// render-3: fast headless mode never renders per frame, but queued `render.screenshot`
/// requests are still rendered and answered (they used to wait for the 120 s timeout).
#[cfg(target_os = "macos")]
#[test]
fn fast_headless_mode_answers_screenshots() {
    let args: Vec<String> = ["--mode=headless", "--audio=off", "--packages=", "--ticks=1000"].map(String::from).to_vec();
    let cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    assert!(cfg.fast());
    let mut e = Engine::new(cfg, |app| {
        app.add_plugin(TestGame);
    });
    e.start_headless_gpu();
    assert!(e.gfx.is_some(), "headless Metal");
    let h = e.app.handle_json(r#"{"jsonrpc":"2.0","id":1,"method":"render.screenshot","params":{"width":64,"height":48}}"#);
    assert!(h.response.is_none(), "{:?}", h.response);
    assert_eq!(e.frame(0.016), Step::Continue);
    e.render_headless();
    let done = e.app.api.take_completed();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].1.as_ref().unwrap()["width"], 64);
    assert_eq!(e.finish(exit::OK), exit::OK);
}
