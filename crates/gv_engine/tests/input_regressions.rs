//! Input recorder / replay / queue regressions (native and wasm: `cargo wtest -p gv_engine`).
use gv_core::{App, Value, codes, json};
use gv_engine::input::{MAX_PENDING, PendingInput, queue};
use gv_engine::{Engine, EngineConfig, InputState};

fn engine() -> Engine {
    let args: Vec<String> = ["--mode=nogpu", "--audio=off", "--packages=", "--paused"].iter().map(|s| s.to_string()).collect();
    let mut e = Engine::new(EngineConfig::from_args_and_env(&args, &|_| None).unwrap(), |_| {});
    e.app.startup();
    e
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn state(app: &App) -> InputState {
    app.world.resource::<InputState>().clone()
}

/// Run `ticks` ticks, calling `input(app, offset)` before each; returns the state of every tick.
fn run(app: &mut App, ticks: u64, mut input: impl FnMut(&mut App, u64)) -> Vec<InputState> {
    (0..ticks)
        .map(|t| {
            input(app, t);
            app.tick();
            state(app)
        })
        .collect()
}

/// The same edge on consecutive ticks (wheel, text) is a change replay cannot reconstruct: the
/// recorder must store both ticks (determinism-4).
#[test]
fn identical_edges_on_consecutive_ticks_replay_exactly() {
    let mut e = engine();
    let app = &mut e.app;
    let s0 = app.snapshot().unwrap();
    call(app, "input.record", json!({"action": "start", "name": "edges"}));
    let live = run(app, 8, |app, t| {
        if (2..=4).contains(&t) {
            call(app, "input.set_mouse", json!({"wheel": [0.0, 1.0]}));
            queue(app, PendingInput::Text("x".into()));
        }
    });
    call(app, "input.record", json!({"action": "stop"}));
    assert_eq!(live[3].mouse.wheel, [0.0, 1.0]);
    assert_eq!(live[3].text, "x");
    app.restore(&s0).unwrap();
    call(app, "input.replay", json!({"name": "edges"}));
    let replayed = run(app, 8, |_, _| {});
    assert_eq!(replayed, live, "replay dropped repeated edges");
}

/// A timed hold recorded late in a session releases after the same number of ticks when the
/// recording is replayed from tick 0 (determinism-6, gap2-9: holds were absolute ticks).
#[test]
fn timed_hold_replayed_at_another_tick_releases_on_time() {
    let mut e = engine();
    let app = &mut e.app;
    let s0 = app.snapshot().unwrap();
    app.step(1000);
    call(app, "input.record", json!({"action": "start", "name": "late"}));
    call(app, "input.press", json!({"key": "right", "ticks": 30}));
    app.step(10); // stop while the hold is still running
    let rec = call(app, "input.record", json!({"action": "stop", "include": true}))["recording"].clone();
    assert_eq!(rec["version"], 2, "recordings carry player frames since version 2");
    let live_release = (0..40).find(|_| {
        app.tick();
        !state(app).held("right")
    });
    assert_eq!(live_release, Some(20), "live: held ticks 1000..1029, released at 1030");

    app.restore(&s0).unwrap();
    call(app, "input.replay", json!({"recording": rec}));
    let held: Vec<bool> = (0..40)
        .map(|_| {
            app.tick();
            state(app).held("right")
        })
        .collect();
    assert_eq!(held.iter().filter(|h| **h).count(), 30, "held exactly 30 ticks after replay: {held:?}");
    assert!(held[..30].iter().all(|h| *h) && !held[30], "{held:?}");
    assert!(state(app).hold.is_empty());

    // recordings from before the fix (no version: absolute release ticks) are converted
    app.restore(&s0).unwrap();
    let mut legacy = rec.clone();
    legacy.as_object_mut().unwrap().remove("version");
    legacy["frames"][0][1]["hold"] = json!({"right": 1030});
    call(app, "input.replay", json!({"recording": legacy}));
    let held: Vec<bool> = (0..40)
        .map(|_| {
            app.tick();
            state(app).held("right")
        })
        .collect();
    assert!(held[..30].iter().all(|h| *h) && !held[30], "legacy recording: {held:?}");
}

/// A restore while recording rewinds the recording: the abandoned branch is dropped and replay
/// reproduces the timeline that was kept (determinism-7, engine_tools-14, gap2-8).
#[test]
fn restore_while_recording_keeps_the_surviving_timeline() {
    let mut e = engine();
    let app = &mut e.app;
    let s0 = app.snapshot().unwrap();
    call(app, "input.record", json!({"action": "start", "name": "branch"}));
    let mut kept = run(app, 10, |app, t| {
        if t == 2 {
            call(app, "input.press", json!({"key": "a"}));
        }
    });
    call(app, "snapshot.save", json!({"slot": "mid"}));
    // an abandoned branch: different input
    run(app, 10, |app, t| {
        if t == 1 {
            call(app, "input.press", json!({"key": "b", "ticks": 3}));
            call(app, "input.set_mouse", json!({"screen": [0.9, 0.1], "buttons": ["left"]}));
        }
    });
    call(app, "snapshot.load", json!({"slot": "mid"}));
    assert_eq!(app.world.tick, 10);
    kept.extend(run(app, 10, |app, t| {
        if t == 3 {
            call(app, "input.release", json!({"key": "a"}));
            call(app, "input.set_mouse", json!({"wheel": [0.0, -1.0]}));
        }
    }));
    let rec = call(app, "input.record", json!({"action": "stop", "include": true}))["recording"].clone();
    assert_eq!(rec["ticks"], 20);
    let offsets: Vec<u64> = rec["frames"].as_array().unwrap().iter().map(|f| f[0].as_u64().unwrap()).collect();
    assert!(offsets.windows(2).all(|w| w[0] < w[1]), "frame offsets must increase: {offsets:?}");

    app.restore(&s0).unwrap();
    call(app, "input.replay", json!({"name": "branch"}));
    let replayed = run(app, 20, |_, _| {});
    assert_eq!(replayed, kept, "replay must reproduce the surviving timeline");

    // a restore to before the recording's start restarts it there
    app.restore(&s0).unwrap();
    app.step(5);
    call(app, "input.record", json!({"action": "start", "name": "restart"}));
    app.step(5);
    app.restore(&s0).unwrap();
    app.step(3);
    let r = call(app, "input.record", json!({"action": "stop"}));
    assert_eq!((r["saved"]["start_tick"].as_u64(), r["saved"]["ticks"].as_u64()), (Some(0), Some(3)), "{r}");
}

/// A restore during a replay re-seeks it: the states after the restore are the recorded ones
/// (engine_tools-14).
#[test]
fn restore_during_replay_reseeks() {
    let mut e = engine();
    let app = &mut e.app;
    let s0 = app.snapshot().unwrap();
    call(app, "input.record", json!({"action": "start", "name": "r"}));
    let live = run(app, 20, |app, t| match t {
        2 => {
            call(app, "input.press", json!({"key": "left", "ticks": 12}));
        }
        7 => {
            call(app, "input.set_mouse", json!({"screen": [0.3, 0.3], "buttons": ["right"]}));
        }
        15 => {
            call(app, "input.release", json!({"all": true}));
        }
        _ => {}
    });
    call(app, "input.record", json!({"action": "stop"}));

    app.restore(&s0).unwrap();
    call(app, "input.replay", json!({"name": "r"}));
    let mut replayed = run(app, 10, |_, _| {});
    let s10 = app.snapshot().unwrap();
    run(app, 5, |_, _| {}); // replayed ticks 10..14, then thrown away
    app.restore(&s10).unwrap();
    replayed.extend(run(app, 10, |_, _| {}));
    assert_eq!(replayed, live, "replay after a restore diverged");
    assert_eq!(call(app, "input.state", json!({}))["replaying"], Value::Null, "the replay finished");

    // a restore outside the replay's range stops it
    app.restore(&s0).unwrap();
    app.step(4);
    call(app, "input.replay", json!({"name": "r"}));
    app.restore(&s0).unwrap();
    assert_eq!(call(app, "input.state", json!({}))["replaying"], Value::Null);
    call(app, "input.press", json!({"key": "a"})); // live input accepted again
}

/// set_mouse diffs buttons against the queued input, so a click before one tick is a tap
/// (engine_tools-3).
#[test]
fn set_mouse_buttons_respect_queued_input() {
    let mut e = engine();
    let app = &mut e.app;
    call(app, "input.set_mouse", json!({"screen": [0.5, 0.5], "buttons": ["left"]}));
    call(app, "input.set_mouse", json!({"buttons": []}));
    app.tick();
    let st = state(app);
    assert_eq!(st.mouse.buttons, Vec::<String>::new(), "left button stuck");
    assert_eq!((st.mouse.pressed.clone(), st.mouse.released.clone()), (vec!["left".to_string()], vec!["left".to_string()]));
    app.step(2);
    assert!(state(app).mouse.buttons.is_empty());

    // mirror: a press and a release are queued, then set_mouse asks for the button held
    call(app, "input.press", json!({"key": "mouse_left"}));
    call(app, "input.release", json!({"key": "mouse_left"}));
    call(app, "input.set_mouse", json!({"buttons": ["left"]}));
    app.tick();
    assert_eq!(state(app).mouse.buttons, vec!["left"]);
    call(app, "input.set_mouse", json!({"buttons": []}));
    app.tick();
    assert!(state(app).mouse.buttons.is_empty());

    // set_mouse holding a button that a timed press holds keeps it held past the timer
    call(app, "input.press", json!({"key": "mouse_right", "ticks": 2}));
    app.tick();
    call(app, "input.set_mouse", json!({"buttons": ["right"]}));
    app.step(5);
    assert_eq!(state(app).mouse.buttons, vec!["right"], "set_mouse holds until changed");
    assert!(state(app).hold.is_empty());
}

/// Absurd recordings are refused with a structured error, not a panic (engine_tools-5).
#[test]
fn replay_validates_recording_length() {
    let mut e = engine();
    let app = &mut e.app;
    app.step(1);
    let err = app.call("input.replay", json!({"recording": {"start_tick": 0, "ticks": u64::MAX, "frames": []}})).unwrap_err();
    assert_eq!(err.code, codes::INVALID_PARAMS, "{err}");
    assert!(err.hint_text().is_some());
    let err = app.call("input.replay", json!({"recording": {"version": 9, "start_tick": 0, "ticks": 2, "frames": []}})).unwrap_err();
    assert_eq!(err.code, codes::INVALID_PARAMS, "{err}");
    let empty = serde_json::to_value(InputState::default()).unwrap();
    let r = call(app, "input.replay", json!({"recording": {"start_tick": 0, "ticks": 3, "frames": [[0, empty]]}}));
    assert_eq!(r["end_tick"], 4);
}

/// A full queue never drops a release, reports what it dropped and refuses new presses with a
/// hint (engine_tools-16).
#[test]
fn full_queue_keeps_releases() {
    let mut e = engine();
    let app = &mut e.app;
    call(app, "input.press", json!({"key": "mouse_left"}));
    app.tick();
    // the verifier's repro: many moves and wheel steps coalesce
    for i in 0..5000 {
        call(app, "input.set_mouse", json!({"screen": [0.1 + (i as f32) * 1e-5, 0.5]}));
    }
    for _ in 0..4100 {
        call(app, "input.set_mouse", json!({"wheel": [0.0, 1.0]}));
    }
    assert_eq!(call(app, "input.state", json!({}))["pending"], 2);
    // fill it with events that do not coalesce
    for _ in 0..MAX_PENDING + 100 {
        queue(app, PendingInput::Text("x".into()));
    }
    let err = app.call("input.press", json!({"key": "a"})).unwrap_err();
    assert_eq!(err.code, codes::BAD_STATE, "{err}");
    assert!(err.hint_text().is_some());
    call(app, "input.release", json!({"key": "mouse_left"}));
    let st = call(app, "input.state", json!({}));
    assert_eq!(st["pending"], MAX_PENDING, "{}", st["pending"]);
    assert!(st["dropped"].as_u64().unwrap() > 100, "{}", st["dropped"]);
    app.tick();
    let s = state(app);
    assert!(s.mouse.buttons.is_empty(), "the release was dropped: {:?}", s.mouse.buttons);
    assert_eq!(s.mouse.wheel, [0.0, 4100.0]);
    // the queue drained: input is accepted again
    call(app, "input.press", json!({"key": "a"}));
}

/// A hidden page never delivers the key-up events, so hiding it releases everything (gap3-3).
#[test]
fn hidden_page_releases_input() {
    let mut e = engine();
    let app = &mut e.app;
    call(app, "input.press", json!({"key": "right"}));
    call(app, "input.set_mouse", json!({"screen": [0.5, 0.5], "buttons": ["left"]}));
    app.tick();
    assert!(state(app).held("right"));
    gv_engine::input::queue_platform_event(app, &gv_platform::InputEvent::VisibilityChanged { visible: false });
    app.tick();
    let s = state(app);
    assert!(s.keys.is_empty() && s.mouse.buttons.is_empty(), "{s:?}");
    assert_eq!(s.released, vec!["right"]);
}
