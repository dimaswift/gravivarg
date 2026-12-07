//! Per-player input (`input.Players`): several players at once through `input.player`, the
//! local devices through a binder, record/replay and snapshots. Native and wasm
//! (`cargo wtest -p gv_engine`): the golden hash must match on both.
use gv_core::{App, Component, Deserialize, Entity, JsonSchema, Plugin, Serialize, Stage, Transform2D, Value, codes, json};
use gv_engine::input::{InputQueue, MAX_PENDING, PendingInput};
use gv_engine::players::{self, PlayerChange, Players};
use gv_engine::{Engine, EngineConfig, InputState};

/// The scripted two-player session of `golden_player_input_record_and_replay`.
const GOLDEN_PLAYER_INPUT_HASH: &str = "b35abb16cecd394d";

/// One per player: follows the player's cursor while "grab" is held, counts presses and hops.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
struct Pawn {
    player: u32,
    /// "grab" presses so far.
    grabs: u32,
    /// Sum of the "hop" action values so far.
    hops: f32,
    /// Text of the last "say" action.
    said: String,
}
impl Component for Pawn {
    const NAME: &'static str = "test.Pawn";
}

struct PawnGame;
impl Plugin for PawnGame {
    fn name(&self) -> &'static str {
        "pawn_game"
    }
    fn build(&self, app: &mut App) {
        app.world.register::<Pawn>("test pawn");
        players::declare_player_controls(
            app,
            &[("grab", "drag the pawn to the cursor"), ("boost", "move faster")],
            &[("hop", "count value hops"), ("say", "remember the text")],
        );
        // Local devices: the mouse is the cursor, the left button grabs, e / q hop up / down.
        players::set_player_binder(
            app,
            Box::new(|world, device, _player| {
                let prev = world.resource::<InputState>();
                let mut out = Vec::new();
                // only a mouse that is in the window and moved (or whose world point moved)
                // steers: an idle or absent mouse leaves the cursor to input.player
                let moved = device.mouse.screen != prev.mouse.screen || device.mouse.pos != prev.mouse.pos || !prev.mouse.inside;
                if device.mouse.inside && moved {
                    out.push(PlayerChange::Cursor(device.mouse.pos));
                }
                if device.mouse.pressed.iter().any(|b| b == "left") {
                    out.push(PlayerChange::Down("grab".into()));
                }
                if device.mouse.released.iter().any(|b| b == "left") {
                    out.push(PlayerChange::Up("grab".into()));
                }
                for (key, value) in [("e", 1.0), ("q", -1.0)] {
                    if device.just_pressed(key) {
                        out.push(PlayerChange::Action(players::PlayerAction { name: "hop".into(), value, text: String::new() }));
                    }
                }
                out
            }),
        );
        app.add_system(Stage::Tick, "test.pawns", 200, |app| {
            let input = app.world.resource::<Players>().clone();
            let pawns: Vec<(Entity, u32)> = {
                let store = app.world.store::<Pawn>();
                let mut v: Vec<(Entity, u32)> = store.entities().iter().map(|e| (*e, store.get(*e).unwrap().player)).collect();
                v.sort();
                v
            };
            // players that left lose their pawn; new players get one
            for (e, player) in &pawns {
                if input.get(*player).is_none() {
                    app.world.despawn(*e);
                }
            }
            for (id, pl) in &input.players {
                let e = match pawns.iter().find(|(_, p)| p == id) {
                    Some((e, _)) => *e,
                    None => {
                        let e = app.world.spawn_named(&format!("pawn{id}"));
                        app.world.insert(e, Transform2D { pos: [0.0, 0.0], rot: 0.0 });
                        app.world.insert(e, Pawn { player: *id, ..Pawn::default() });
                        e
                    }
                };
                if pl.is_held("grab") {
                    let k = if pl.is_held("boost") { 0.5 } else { 0.1 };
                    let mut t = app.world.get_mut::<Transform2D>(e).unwrap();
                    t.pos[0] += (pl.cursor[0] - t.pos[0]) * k;
                    t.pos[1] += (pl.cursor[1] - t.pos[1]) * k;
                }
                let mut pawn = app.world.get_mut::<Pawn>(e).unwrap();
                pawn.grabs += pl.just_pressed("grab") as u32;
                pawn.hops += pl.actions_named("hop").map(|a| a.value).sum::<f32>();
                if let Some(a) = pl.actions_named("say").last() {
                    pawn.said = a.text.clone();
                }
            }
        });
    }
}

fn engine() -> Engine {
    let args: Vec<String> = ["--mode=nogpu", "--audio=off", "--packages=", "--paused"].iter().map(|s| s.to_string()).collect();
    let mut e = Engine::new(EngineConfig::from_args_and_env(&args, &|_| None).unwrap(), |app| {
        app.add_plugin(PawnGame);
    });
    e.app.startup();
    e
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn err(app: &mut App, m: &str, p: Value, code: i32) -> gv_core::ApiError {
    match app.call(m, p.clone()) {
        Ok(v) => panic!("{m} {p} should fail, got {v}"),
        Err(e) => {
            assert_eq!(e.code, code, "{m} {p}: {e}");
            assert!(e.data.get("hint").and_then(Value::as_str).is_some_and(|h| !h.is_empty()), "{m} {p}: error without hint: {e}");
            e
        }
    }
}

fn pawn(app: &App, player: u32) -> Option<(Pawn, [f32; 2])> {
    let e = *app.world.find_by_name(&format!("pawn{player}")).first()?;
    Some((app.world.get::<Pawn>(e)?.clone(), app.world.get::<Transform2D>(e)?.pos))
}

fn players(app: &App) -> Players {
    app.world.resource::<Players>().clone()
}

#[test]
fn players_are_independent() {
    let mut e = engine();
    let app = &mut e.app;
    call(app, "input.player", json!({"player": 1, "cursor": [2.0, 0.0], "press": ["grab"]}));
    call(
        app,
        "input.player",
        json!({"player": 2, "cursor": [0.0, -4.0], "actions": [{"name": "hop", "value": 3}, {"name": "say", "text": "hi"}]}),
    );
    // default player is 1; a tap is both edges within one tick
    let r = call(app, "input.player", json!({"tap": ["boost"]}));
    assert_eq!(r, json!({"player": 1, "queued": 2, "from_tick": 0}));
    app.tick();
    let pl = players(app);
    let one = pl.get(1).unwrap();
    assert!(
        one.is_held("grab") && one.just_pressed("grab") && one.just_pressed("boost") && one.just_released("boost") && !one.is_held("boost")
    );
    assert_eq!(pl.get(2).unwrap().actions.len(), 2);
    let (p1, pos1) = pawn(app, 1).unwrap();
    let (p2, pos2) = pawn(app, 2).unwrap();
    assert_eq!((p1.grabs, p1.hops), (1, 0.0));
    assert!((pos1[0] - 0.2).abs() < 1e-6, "player 1 is dragged toward its own cursor: {pos1:?}");
    assert_eq!((p2.grabs, p2.hops, p2.said.as_str()), (0, 3.0, "hi"));
    assert_eq!(pos2, [0.0, 0.0], "player 2 holds nothing");
    // next tick: edges and actions are over, the hold and both cursors stay
    app.tick();
    let pl = players(app);
    assert!(pl.get(1).unwrap().is_held("grab") && pl.get(1).unwrap().pressed.is_empty());
    assert!(pl.get(2).unwrap().actions.is_empty());
    assert_eq!(pl.get(2).unwrap().cursor, [0.0, -4.0]);
    assert_eq!(pawn(app, 2).unwrap().0.hops, 3.0, "an action counts once");
    // release and leave
    call(app, "input.player", json!({"player": 1, "release": ["grab"]}));
    call(app, "input.player", json!({"player": 2, "leave": true}));
    app.tick();
    let pl = players(app);
    assert!(pl.get(1).unwrap().just_released("grab") && !pl.get(1).unwrap().is_held("grab"));
    assert!(pl.get(2).is_none() && pawn(app, 2).is_none(), "player 2 left with its pawn");
    // input.state shows the players and the declared vocabulary
    let st = call(app, "input.state", json!({}));
    assert_eq!(st["local_player"], json!(1));
    assert_eq!(st["players"]["1"]["cursor"], json!([2.0, 0.0]), "{st}");
    assert_eq!(st["controls"][0], json!({"name": "boost", "help": "move faster"}), "{st}");
    assert_eq!(st["actions"].as_array().unwrap().len(), 2);
}

#[test]
fn local_devices_drive_the_local_player_through_the_binder() {
    let mut e = engine();
    let app = &mut e.app;
    call(app, "input.set_mouse", json!({"world": [1.0, 2.0], "buttons": ["left"]}));
    call(app, "input.press", json!({"key": "e"}));
    app.tick();
    let pl = players(app);
    let one = pl.get(1).expect("the local player joined");
    assert!((one.cursor[0] - 1.0).abs() < 1e-5 && (one.cursor[1] - 2.0).abs() < 1e-5, "{one:?}");
    assert!(one.is_held("grab"));
    assert_eq!(pawn(app, 1).unwrap().0.hops, 1.0);
    // idle devices change nothing: an agent's input.player for the same player is not fought
    call(app, "input.player", json!({"cursor": [-3.0, 0.0]}));
    app.tick();
    app.tick();
    assert_eq!(players(app).get(1).unwrap().cursor, [-3.0, 0.0]);
    assert!(players(app).get(1).unwrap().is_held("grab"));
    // releasing everything on the device (focus lost) releases the bound control
    call(app, "input.release", json!({"all": true}));
    app.tick();
    assert!(!players(app).get(1).unwrap().is_held("grab"));
    // another local player id
    players::set_local_player(app, 7);
    call(app, "input.press", json!({"key": "q"}));
    app.tick();
    assert_eq!(pawn(app, 7).unwrap().0.hops, -1.0);
    assert_eq!(call(app, "input.state", json!({}))["local_player"], json!(7));
}

/// Two API players and the local devices, mixed: returns (hash, recording).
fn session(app: &mut App) -> (String, Value) {
    call(app, "input.record", json!({"action": "start", "name": "duo"}));
    for t in 0..150u64 {
        match t {
            3 => {
                call(app, "input.player", json!({"player": 1, "cursor": [1.0, 1.0], "press": ["grab"]}));
                call(app, "input.player", json!({"player": 2, "cursor": [-2.0, 0.5]}));
            }
            10 => {
                call(app, "input.player", json!({"player": 2, "press": ["grab", "boost"], "actions": [{"name": "hop", "value": 2}]}));
            }
            11 | 12 => {
                // the same action on consecutive ticks: both must be recorded
                call(app, "input.player", json!({"player": 2, "actions": [{"name": "hop", "value": 2}]}));
            }
            30 => {
                call(app, "input.player", json!({"player": 1, "cursor": [-1.5, 2.25], "tap": ["boost"]}));
                call(app, "input.player", json!({"player": 3, "actions": [{"name": "say", "text": "third"}]}));
            }
            50 => {
                call(app, "input.player", json!({"player": 2, "release": ["grab"]}));
                // the local devices drive player 1 through the binder
                call(app, "input.set_mouse", json!({"world": [3.0, -1.0]}));
                call(app, "input.press", json!({"key": "e", "ticks": 2}));
            }
            80 => {
                call(app, "input.player", json!({"player": 3, "leave": true}));
                call(app, "input.player", json!({"player": 1, "release": ["grab"]}));
            }
            100 => {
                call(app, "input.set_mouse", json!({"screen": [0.2, 0.3], "buttons": ["left"]}));
            }
            120 => {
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
fn golden_player_input_record_and_replay() {
    let mut e = engine();
    let app = &mut e.app;
    let s0 = app.snapshot().unwrap();
    let (h1, rec) = session(app);
    let (p1, pos1) = pawn(app, 1).unwrap();
    let (p2, _) = pawn(app, 2).unwrap();
    assert_eq!((p1.grabs, p1.hops), (2, 1.0), "API grab at 3, mouse grab at 100; one e press: {p1:?}");
    assert_eq!(p2.hops, 6.0, "three hop actions on consecutive ticks");
    assert!(pawn(app, 3).is_none());
    assert!(pos1 != [0.0, 0.0]);
    assert_eq!(rec["version"], json!(2));
    assert_eq!(rec["ticks"], json!(150));
    let frames = rec["player_frames"].as_array().unwrap().len();
    assert!((8..40).contains(&frames), "only changed ticks are stored: {frames}");

    // the same session again from the same snapshot
    app.restore(&s0).unwrap();
    let (h2, _) = session(app);
    assert_eq!(h1, h2, "player input injection is not deterministic");

    // replay by name: no live input at all
    app.restore(&s0).unwrap();
    call(app, "input.replay", json!({"name": "duo"}));
    err(app, "input.player", json!({"press": ["grab"]}), codes::BAD_STATE);
    app.step(150);
    assert_eq!(app.state_hash_hex(), h1, "named replay diverged");

    // inline replay in a fresh engine
    let mut f = engine();
    f.app.restore(&s0).unwrap();
    call(&mut f.app, "input.replay", json!({"recording": rec}));
    f.app.step(150);
    assert_eq!(f.app.state_hash_hex(), h1, "inline replay in a fresh engine diverged");

    assert_eq!(h1, GOLDEN_PLAYER_INPUT_HASH, "player input session hash changed (native vs wasm drift?)");
}

/// A snapshot taken mid-session carries the players: restoring it and feeding the rest of the
/// input gives the same end state.
#[test]
fn players_are_part_of_snapshots() {
    let mut e = engine();
    let app = &mut e.app;
    call(app, "input.player", json!({"player": 4, "cursor": [5.0, 5.0], "press": ["grab"]}));
    app.step(10);
    let mid = app.snapshot().unwrap();
    app.step(10);
    let straight = app.state_hash_hex();
    app.restore(&mid).unwrap();
    assert!(players(app).get(4).unwrap().is_held("grab"), "the hold came back with the snapshot");
    app.step(10);
    assert_eq!(app.state_hash_hex(), straight);
    let mut f = engine();
    f.app.restore(&mid).unwrap();
    f.app.step(10);
    assert_eq!(f.app.state_hash_hex(), straight, "fresh engine continuation diverged");
}

/// A restore while recording rewinds the player frames too: replay reproduces the timeline
/// that was kept.
#[test]
fn restore_while_recording_keeps_the_surviving_player_timeline() {
    let mut e = engine();
    let app = &mut e.app;
    let s0 = app.snapshot().unwrap();
    call(app, "input.record", json!({"action": "start", "name": "branch"}));
    call(app, "input.player", json!({"cursor": [1.0, 0.0], "press": ["grab"]}));
    app.step(5);
    let mid = app.snapshot().unwrap();
    // abandoned branch
    call(app, "input.player", json!({"actions": [{"name": "hop", "value": 9}]}));
    app.step(5);
    app.restore(&mid).unwrap();
    // kept branch
    call(app, "input.player", json!({"actions": [{"name": "hop", "value": 1}], "release": ["grab"]}));
    app.step(5);
    call(app, "input.record", json!({"action": "stop"}));
    let kept = app.state_hash_hex();
    assert_eq!(pawn(app, 1).unwrap().0.hops, 1.0);
    app.restore(&s0).unwrap();
    call(app, "input.replay", json!({"name": "branch"}));
    app.step(10);
    assert_eq!(app.state_hash_hex(), kept, "replay did not reproduce the kept branch");
    assert_eq!(pawn(app, 1).unwrap().0.hops, 1.0);
}

/// A restore during a replay re-seeks the player frames.
#[test]
fn restore_during_replay_reseeks_players() {
    let mut e = engine();
    let app = &mut e.app;
    let s0 = app.snapshot().unwrap();
    call(app, "input.record", json!({"action": "start", "name": "seek"}));
    for t in 0..12u64 {
        if t % 3 == 0 {
            call(app, "input.player", json!({"cursor": [t as f32, 0.0], "actions": [{"name": "hop", "value": 1}]}));
        }
        app.tick();
    }
    call(app, "input.record", json!({"action": "stop"}));
    let end = app.state_hash_hex();
    app.restore(&s0).unwrap();
    call(app, "input.replay", json!({"name": "seek"}));
    app.step(4);
    let at4 = app.snapshot().unwrap();
    app.step(5);
    app.restore(&at4).unwrap();
    app.step(8);
    assert_eq!(app.state_hash_hex(), end, "replay after a restore diverged");
}

/// Recordings made before player input existed (version 1, no `player_frames`) still replay;
/// players keep what they hold meanwhile.
#[test]
fn recordings_without_player_frames_replay() {
    let mut e = engine();
    let app = &mut e.app;
    call(app, "input.player", json!({"cursor": [1.0, 1.0], "press": ["grab"]}));
    app.step(2);
    let old = json!({"version": 1, "start_tick": 0, "ticks": 5, "frames": [[0, {"keys": ["e"], "pressed": ["e"], "released": [], "mouse": {"pos": [0.0, 0.0], "screen": [0.0, 0.0], "buttons": [], "pressed": [], "released": [], "wheel": [0.0, 0.0], "inside": false}, "text": "", "touches": [], "hold": {}}]]});
    call(app, "input.replay", json!({"recording": old}));
    app.step(5);
    let pl = players(app);
    assert!(pl.get(1).unwrap().is_held("grab"), "the hold survived the replay");
    assert_eq!(pawn(app, 1).unwrap().0.hops, 0.0, "the binder does not run on replayed device input");
    assert!(app.world.resource::<InputState>().held("e"));
    // malformed player frames are refused
    let bad = json!({"version": 2, "start_tick": 0, "ticks": 2, "frames": [], "player_frames": [[5, {"players": {}}]]});
    err(app, "input.replay", json!({"recording": bad}), codes::INVALID_PARAMS);
    let newer = json!({"version": 3, "start_tick": 0, "ticks": 2, "frames": []});
    err(app, "input.replay", json!({"recording": newer}), codes::INVALID_PARAMS);
}

#[test]
fn player_api_errors_are_structured() {
    let mut e = engine();
    let app = &mut e.app;
    let x = err(app, "input.player", json!({"press": ["garb"]}), codes::INVALID_PARAMS);
    assert_eq!(x.data["similar"][0], "grab", "{x}");
    assert_eq!(x.data["controls"].as_array().unwrap().len(), 2, "{x}");
    let x = err(app, "input.player", json!({"actions": [{"name": "hopp"}]}), codes::INVALID_PARAMS);
    assert_eq!(x.data["similar"][0], "hop", "{x}");
    err(app, "input.player", json!({"press": ["Grab"]}), codes::INVALID_PARAMS);
    err(app, "input.player", json!({}), codes::INVALID_PARAMS);
    err(app, "input.player", json!({"player": 3}), codes::INVALID_PARAMS);
    err(app, "input.player", json!({"actions": [{"name": "say", "text": "x".repeat(65)}]}), codes::INVALID_PARAMS);
    let many: Vec<Value> = (0..33).map(|_| json!({"name": "hop", "value": 1})).collect();
    err(app, "input.player", json!({"actions": many}), codes::INVALID_PARAMS);
    // serde-level failures still carry the schema hint
    assert!(app.call("input.player", json!({"cursor": [0.0]})).is_err());
    assert!(app.call("input.player", json!({"player": -1, "press": ["grab"]})).is_err());
    assert!(app.call("input.player", json!({"actions": [{"name": "hop", "amount": 1}]})).is_err());
    // nothing was queued by the failures
    assert_eq!(call(app, "input.state", json!({}))["pending"], json!(0));
    app.tick();
    assert!(players(app).players.is_empty());
}

#[test]
fn queue_coalesces_player_cursors_and_keeps_releases() {
    let mut q = InputQueue::default();
    q.push(PendingInput::Player(1, PlayerChange::Cursor([0.0, 0.0])));
    q.push(PendingInput::Player(1, PlayerChange::Cursor([1.0, 1.0])));
    q.push(PendingInput::Player(2, PlayerChange::Cursor([2.0, 2.0])));
    q.push(PendingInput::Player(1, PlayerChange::Cursor([3.0, 3.0])));
    assert_eq!(
        q.events,
        vec![
            PendingInput::Player(1, PlayerChange::Cursor([1.0, 1.0])),
            PendingInput::Player(2, PlayerChange::Cursor([2.0, 2.0])),
            PendingInput::Player(1, PlayerChange::Cursor([3.0, 3.0])),
        ]
    );
    // a full queue: presses are refused, releases and leaves get in
    let mut q = InputQueue::default();
    for _ in 0..MAX_PENDING {
        q.push(PendingInput::Player(1, PlayerChange::Down("grab".into())));
    }
    assert!(!q.push(PendingInput::Player(1, PlayerChange::Down("boost".into()))));
    assert!(q.push(PendingInput::Player(1, PlayerChange::Up("grab".into()))));
    assert!(q.push(PendingInput::Player(1, PlayerChange::Leave)));
    assert_eq!(q.events.len(), MAX_PENDING);
}

/// The API refuses presses for a full queue with a hint, and still accepts releases.
#[test]
fn full_queue_refuses_player_presses_but_takes_releases() {
    let mut e = engine();
    let app = &mut e.app;
    for i in 0..MAX_PENDING {
        gv_engine::input::queue(app, PendingInput::Text(format!("{}", i % 10)));
    }
    err(app, "input.player", json!({"press": ["grab"]}), codes::BAD_STATE);
    call(app, "input.player", json!({"release": ["grab"]}));
    call(app, "input.player", json!({"leave": true}));
}
