//! gv_engine end-to-end tests in nogpu mode. Run natively (`cargo test -p gv_engine`) and as
//! wasm under node (`cargo wtest -p gv_engine`): the golden hashes must match on both.
use gv_core::{App, Component, Deserialize, JsonSchema, Plugin, Serialize, Stage, Time, Transform2D, Value, json};
use gv_engine::{Engine, EngineConfig, InputState, RunMode, Step, exit};

/// `--mode=nogpu --ticks=300` with [`TestGame`] and no input.
const GOLDEN_RUN_HASH: &str = "6cd03fdadc197e52";
/// The scripted input session of `input_injection_record_and_replay`.
const GOLDEN_INPUT_HASH: &str = "a692d57bf1a6bf55";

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
fn nogpu_ticks_run_fast_and_hash_is_stable() {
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
fn input_injection_record_and_replay() {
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
    call(&mut e.app, "engine.quit", json!({"code": 7}));
    assert_eq!(e.frame(1.0 / 60.0), Step::Exit(7));
    assert_eq!(e.finish(7), 7);
    assert!(e.app.api.info("engine.quit").is_some_and(|i| !i.scriptable), "engine.quit is control-only");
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

#[test]
fn missing_scene_loader_is_an_error_exit() {
    let mut e = engine(&["--ticks=5", "--scene=core:/nothing.scene.json"]);
    if e.app.api.info("scene.load").is_none() {
        assert_eq!(e.run_to_exit(), exit::LOADING);
    }
}
