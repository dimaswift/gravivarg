//! Stage 6 of ADR 0009, part A: watches (docs/systems/sense.md). A watch of each source, with
//! its rise and its fall: the position of a slide (a cap pushed in and let go), a field of a
//! component by pointer (a block's height, a socket's `on`), the force a weld carries (a fuse
//! that opens), the angle and speed of a part on a running motor's pin; `hold`, `sets`, the
//! relay to machine scripts; the methods; hostile data refused or repaired. Natively and as
//! wasm under node.
use gravivarg::sense::Watch;
use gv_core::{App, Entity, codes, json};

mod stress;
use stress::*;
mod docks;
use docks::*;

fn watch(app: &mut App, p: gv_core::Value) -> gv_core::Value {
    call(app, "sense.watch", p)
}

fn state(app: &App, e: Entity) -> (bool, u16) {
    let w = app.world.get::<Watch>(e).unwrap_or_else(|| panic!("{e} has no watch"));
    (w.on, w.count)
}

/// (tick, signal) of what `e` was said.
fn heard_by(s: &Said, e: Entity) -> Vec<(u64, String)> {
    s.borrow().iter().filter(|x| x.1 == e).map(|x| (x.0, x.2.clone())).collect()
}

/// A cap on a sprung slide over a fixed post, 4 mm of travel down from where it is made: (post,
/// cap, slide). No gravity: the spring holds it up.
fn cap(app: &mut App) -> (Entity, Entity, Entity) {
    let post = post_at(app, [0.0, 0.0]);
    let cap = spawn(app, "block", [0.0, 0.0225], 1);
    let slide = make(
        app,
        json!({"kind": "slide", "a": cap, "b": post, "at": [0.0, 0.0225], "axis": [0.0, 1.0], "travel": [-0.004, 0.0],
               "spring": {"stiffness": 5.0, "damping": 0.3}}),
    );
    (post, cap, slide)
}

/// A cap pushed in (2 mm and more, for 2 ticks): `pressed`; let go, the spring pushes it out:
/// `released`. The watch is on the slide; the data says what it read. A machine script hears
/// both through the relay.
#[test]
fn a_slide_watch_sees_a_cap_pushed_in_and_let_go() {
    let mut e = dock_engine("sense_slide", false);
    let app = &mut e.app;
    let heard = ears(app, &["pressed", "released"]);
    let (_, cap, slide) = cap(app);
    let script = call(app, "machine.script", json!({"entity": cap, "src": "dk:/scripts/ear.lua"}));
    let r = watch(
        app,
        json!({"entity": slide, "source": {"joint": "position"}, "op": "<", "value": -0.002, "hold": 2, "signal": ["pressed", "released"]}),
    );
    assert_eq!(
        (r["replaced"].clone(), r["watch"]["on"].clone(), r["watch"]["holds"].clone()),
        (json!(false), json!(false), json!(false)),
        "{r}"
    );
    assert!(f(&r["watch"]["reading"]).abs() < 1.0e-6, "{r}");
    step(app, 10);
    assert!(heard.borrow().is_empty(), "at rest, nothing");
    // Pushed down.
    let mut pressed = None;
    for _ in 0..30 {
        call(app, "physics.set_velocity", json!({"entity": cap, "linvel": [0.0, -0.3], "angvel": 0.0}));
        step(app, 1);
        if pressed.is_none() && state(app, slide).0 {
            pressed = Some(app.world.tick);
        }
    }
    let pressed = pressed.expect("pressed");
    let info = call(app, "sense.info", json!({"entity": slide}));
    assert!(f(&info["reading"]) < -0.0035, "pushed to the end of its travel: {info}");
    let h = heard_by(&heard, slide);
    assert_eq!(h, vec![(pressed, "pressed".to_string())], "{h:?}");
    let data = heard.borrow()[0].3.clone();
    assert!(f(&data["value"]) < -0.002 && data["on"] == true && data["op"] == "<", "{data}");
    // Let go.
    step(app, 120);
    let h = heard_by(&heard, slide);
    assert_eq!(h.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), vec!["pressed", "released"], "{h:?}");
    assert_eq!(state(app, slide), (false, 0));
    let sc = component(app, ent(&script["script"]), "script.Script");
    assert_eq!((sc["vars"]["heard"]["pressed"].clone(), sc["vars"]["heard"]["released"].clone()), (json!(1), json!(1)), "the relay: {sc}");
}

/// A field by pointer: a block's height as it falls (gravity) past 5 cm (`low` / `high`), and
/// `sets` writes the state into its `render.Visual /visible`; a boolean field read as 1 and 0 (a
/// socket's `on`).
#[test]
fn a_field_watch_reads_numbers_and_booleans_and_sets_a_boolean() {
    let mut e = dock_engine("sense_field", true);
    let app = &mut e.app;
    let heard = ears(app, &["low", "high", "rise", "fall"]);
    floor(app, -0.5, 0.5, 0.0);
    let b = spawn(app, "block", [0.2, 0.1], 1);
    call(app, "entity.patch", json!({"entity": b, "component": "render.Visual", "pointer": "/visible", "value": false}));
    watch(
        app,
        json!({"entity": b, "source": {"component": "core.Transform2D", "pointer": "/pos/1"}, "op": "<", "value": 0.05,
               "signal": ["low", "high"], "sets": {"component": "render.Visual", "pointer": "/visible"}}),
    );
    step(app, 180);
    let h = heard_by(&heard, b);
    assert_eq!(h.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), vec!["low"], "{h:?}");
    assert_eq!(component(app, b, "render.Visual")["visible"], true, "sets: on");
    call(app, "entity.patch", json!({"entity": b, "component": "core.Transform2D", "pointer": "/pos/1", "value": 0.3}));
    step(app, 1);
    let h = heard_by(&heard, b);
    assert_eq!(h.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), vec!["low", "high"], "{h:?}");
    assert_eq!(component(app, b, "render.Visual")["visible"], false, "sets: off");
    // A boolean: a socket's `on`, == 0 (off).
    let (_, s) = host(app, [-0.2, 0.1], 1);
    let r = watch(app, json!({"entity": s, "source": {"component": "dock.Socket", "pointer": "/on"}, "op": "==", "value": 0.0}));
    assert_eq!((r["watch"]["reading"].clone(), r["watch"]["on"].clone()), (json!(1.0), json!(false)), "{r}");
    call(app, "dock.set", json!({"entity": s, "on": false}));
    step(app, 1);
    assert_eq!(heard_by(&heard, s).iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), vec!["rise"]);
    call(app, "dock.set", json!({"entity": s, "on": true}));
    step(app, 1);
    assert_eq!(heard_by(&heard, s).iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), vec!["rise", "fall"]);
}

/// A fuse: a weld that holds a block under a post, watched for force over 0.004 N (the block
/// weighs 0.0059 N with the workshop's gravity): `loaded` once it hangs. Gravity off:
/// `unloaded`. A 40 g weight welded under the block, gravity on: over the fuse's 0.02 N it
/// opens (breaks); the watch goes with its connector, with no panic.
#[test]
fn a_force_watch_sees_a_fuse_loaded_and_it_opens() {
    let mut e = dock_engine("sense_force", true);
    let app = &mut e.app;
    let heard = ears(app, &["loaded", "unloaded", "joint_broke"]);
    let top = 0.2;
    let post = ent(&call(
        app,
        "entity.spawn",
        json!({"components": {
            "core.Transform2D": {"pos": [0.0, top + 0.01]},
            "physics.RigidBody": {"kind": "fixed"},
            "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.02, 0.01]}}, "friction": 0.8}
        }}),
    )["entity"]);
    let block = spawn(app, "block", [0.0, top - 0.0125], 1);
    let fuse = make(app, json!({"kind": "weld", "a": post, "b": block, "at": [0.0, top - 0.00025], "strength": 0.02}));
    let r = watch(
        app,
        json!({"entity": fuse, "source": {"joint": "force"}, "op": ">", "value": 0.004, "hold": 3, "signal": ["loaded", "unloaded"]}),
    );
    eprintln!("FORCE watch made: {r}");
    step(app, 30);
    let said_fuse = heard_by(&heard, fuse);
    assert_eq!(said_fuse.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), vec!["loaded"], "{said_fuse:?}");
    let info = call(app, "sense.info", json!({"entity": fuse}));
    near("the reading is the block's weight", f(&info["reading"]), 0.006 * 0.981, 0.05);
    near("the reading is the Stress's load", f(&info["reading"]), stress_of(app, fuse).unwrap().load.force, 1.0e-6);
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    keep_awake(app, block);
    step(app, 30);
    assert_eq!(heard_by(&heard, fuse).iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), vec!["loaded", "unloaded"]);
    // The weight: the fuse opens.
    let weight = spawn(app, "weight", [0.0, top - 0.0335], 1);
    make(app, json!({"kind": "weld", "a": block, "b": weight, "at": [0.0, top - 0.025]}));
    call(app, "physics.set_gravity", json!({"gravity": [0.0, -0.981]}));
    step(app, 30);
    assert!(!alive(app, fuse), "the fuse opened");
    assert!(said(&heard, "joint_broke").iter().any(|x| x.2["joint"] == json!(fuse)));
    let said_fuse = heard_by(&heard, fuse);
    assert!(said_fuse.iter().filter(|x| x.1 == "loaded").count() <= 2, "{said_fuse:?}");
    step(app, 10);
    assert_eq!(app.last_panic, None);
    assert_eq!(call(app, "sense.list", json!({}))["count"], 0, "the watch went with its connector");
}

/// A pin's lock joint: the angle of a wheel on a running motor (over 1 rad: `rise`, round past
/// pi to -pi: `fall`) and its speed (about the motor's 1 rad/s; parked: `slow`). A pin without
/// a part reads nothing and waits.
#[test]
fn a_pin_watch_reads_the_angle_and_speed_of_the_part_on_it() {
    let mut e = dock_engine("sense_pin", false);
    let app = &mut e.app;
    let heard = ears(app, &["rise", "fall", "fast", "slow"]);
    let wheel = spawn(app, "wheel", [0.0, 0.1], 1);
    let pin = ent(&call(app, "build.axle", json!({"at": [0.0, 0.1], "motor": true, "speed": 1.0}))["pin"]);
    step(app, 1);
    watch(app, json!({"entity": pin, "source": {"joint": "position"}, "op": ">", "value": 1.0}));
    let speed_watcher = ent(&call(app, "entity.spawn", json!({"components": {}}))["entity"]);
    let refused_here = app.call("sense.watch", json!({"entity": speed_watcher, "source": {"joint": "speed"}, "op": ">", "value": 0.5}));
    assert_eq!(refused_here.unwrap_err().code, codes::BAD_STATE, "an entity that is no joint");
    step(app, 120);
    let at_pin = heard_by(&heard, pin);
    assert!(at_pin.first().is_some_and(|x| x.1 == "rise"), "{at_pin:?}");
    let first_rise = at_pin[0].0;
    near("over 1 rad after about 1 s", first_rise as f32, 60.0 + 1.0, 0.25);
    // Its speed: about 1 rad/s; it starts as the comparison is (on: no signal), and the motor
    // parked, it falls (`slow`).
    watch(app, json!({"entity": pin, "source": {"joint": "speed"}, "op": ">", "value": 0.5, "signal": ["fast", "slow"]}));
    let info = call(app, "sense.info", json!({"entity": pin}));
    near("the pin's speed", f(&info["reading"]), 1.0, 0.1);
    assert_eq!(info["on"], true, "it starts as the comparison is: no signal");
    call(app, "build.motor", json!({"anchor": pin, "speed": 0.0}));
    step(app, 10);
    assert!(heard_by(&heard, pin).iter().any(|x| x.1 == "slow"), "{:?}", heard_by(&heard, pin));
    assert!(!heard_by(&heard, pin).iter().any(|x| x.1 == "fast"));
    call(app, "build.motor", json!({"anchor": pin, "speed": 1.0}));
    // Round past pi: the angle wraps to -pi and the watch falls.
    watch(app, json!({"entity": pin, "source": {"joint": "position"}, "op": ">", "value": 1.0}));
    step(app, 300);
    let names: Vec<String> = heard_by(&heard, pin).into_iter().map(|x| x.1).collect();
    assert!(names.contains(&"fall".to_string()), "{names:?}");
    // The part taken off: the pin reads nothing, the watch waits.
    call(app, "build.delete", json!({"entity": wheel}));
    step(app, 5);
    let info = call(app, "sense.info", json!({"entity": pin}));
    assert!(info["reading"].is_null() && info["count"] == 0, "{info}");
}

/// `hold`: a comparison that comes out the other way for fewer ticks than the hold flips
/// nothing, and the count starts again; at the hold it flips. `on` given to sense.watch is the
/// state it starts in (a different one flips in the first tick that agrees with the hold).
#[test]
fn hold_counts_ticks_in_a_row() {
    let mut e = dock_engine("sense_hold", false);
    let app = &mut e.app;
    let heard = ears(app, &["rise", "fall"]);
    let b = spawn(app, "block", [0.0, 0.1], 1);
    watch(app, json!({"entity": b, "source": {"component": "core.Transform2D", "pointer": "/pos/0"}, "op": ">", "value": 0.05, "hold": 5}));
    let set_x = |app: &mut App, x: f32| {
        drop(call(app, "entity.patch", json!({"entity": b, "component": "core.Transform2D", "pointer": "/pos/0", "value": x})))
    };
    set_x(app, 0.1);
    step(app, 4);
    assert_eq!(state(app, b), (false, 4));
    set_x(app, 0.0);
    step(app, 1);
    assert_eq!(state(app, b), (false, 0), "the count starts again");
    set_x(app, 0.1);
    step(app, 4);
    assert!(heard.borrow().is_empty());
    step(app, 1);
    assert_eq!(state(app, b), (true, 0));
    assert_eq!(heard_by(&heard, b), vec![(10, "rise".to_string())]);
    // Given `on`: it starts so; the world disagrees, and after the hold it flips.
    watch(
        app,
        json!({"entity": b, "source": {"component": "core.Transform2D", "pointer": "/pos/0"}, "op": ">", "value": 0.05, "hold": 2, "on": false, "signal": ["", "off"]}),
    );
    step(app, 2);
    assert_eq!(state(app, b), (true, 0));
    assert_eq!(heard_by(&heard, b).len(), 1, "\"\": no signal for that edge");
    set_x(app, 0.0);
    step(app, 2);
    assert_eq!(state(app, b), (false, 0));
}

// ------------------------------------------------------------------------------------ hostile

/// What a watch cannot be is refused by `sense.watch` with a hint and changes nothing: an
/// unknown component, a component the entity lacks, a pointer to no number (an array, a
/// string, nothing), NaN, hold 0 and a million, `sets` to a field that is no boolean, a joint
/// source on an entity that is no joint, a dead entity. Written as data (`entity.set`), what
/// the component check can judge is refused; the rest is repaired in the tick with a warning
/// (the watch removed, or its `sets` dropped). A watch whose joint goes (the connector
/// deleted) goes with it; a pin that loses its part waits.
#[test]
fn hostile_watches_are_refused_or_repaired_without_a_panic() {
    let mut e = dock_engine("sense_hostile", false);
    let app = &mut e.app;
    let (_, cap, slide) = cap(app);
    let dead = spawn(app, "block", [0.3, 0.1], 1);
    call(app, "build.delete", json!({"entity": dead}));
    let src = |c: &str, p: &str| json!({"component": c, "pointer": p});
    for (p, code) in [
        (json!({"entity": cap, "source": src("nope.Thing", "/x"), "op": ">", "value": 1.0}), codes::INVALID_PARAMS),
        (json!({"entity": cap, "source": src("dock.Socket", "/reach"), "op": ">", "value": 1.0}), codes::BAD_STATE),
        (json!({"entity": cap, "source": src("core.Transform2D", "/pos"), "op": ">", "value": 1.0}), codes::INVALID_PARAMS),
        (json!({"entity": cap, "source": src("build.Part", "/kind"), "op": ">", "value": 1.0}), codes::INVALID_PARAMS),
        (json!({"entity": cap, "source": src("core.Transform2D", "/pos/7"), "op": ">", "value": 1.0}), codes::INVALID_PARAMS),
        (json!({"entity": cap, "source": src("core.Transform2D", "pos"), "op": ">", "value": 1.0}), codes::INVALID_PARAMS),
        (json!({"entity": cap, "source": src("core.Transform2D", "/rot"), "op": ">", "value": f64::NAN}), codes::INVALID_PARAMS),
        (json!({"entity": cap, "source": src("core.Transform2D", "/rot"), "op": ">", "value": 1.0e39}), codes::INVALID_PARAMS),
        (json!({"entity": cap, "source": src("core.Transform2D", "/rot"), "op": ">", "value": 1.0, "hold": 0}), codes::INVALID_PARAMS),
        (
            json!({"entity": cap, "source": src("core.Transform2D", "/rot"), "op": ">", "value": 1.0, "hold": 1000000}),
            codes::INVALID_PARAMS,
        ),
        (json!({"entity": cap, "source": src("core.Transform2D", "/rot"), "op": "=>", "value": 1.0}), codes::INVALID_PARAMS),
        (
            json!({"entity": cap, "source": src("core.Transform2D", "/rot"), "op": ">", "value": 1.0, "signal": ["Up", ""]}),
            codes::INVALID_PARAMS,
        ),
        (
            json!({"entity": cap, "source": src("core.Transform2D", "/rot"), "op": ">", "value": 1.0, "sets": src("core.Transform2D", "/rot")}),
            codes::INVALID_PARAMS,
        ),
        (
            json!({"entity": cap, "source": src("core.Transform2D", "/rot"), "op": ">", "value": 1.0, "sets": src("sense.Watch", "/on")}),
            codes::INVALID_PARAMS,
        ),
        (json!({"entity": cap, "source": src("sense.Watch", "/value"), "op": ">", "value": 1.0}), codes::INVALID_PARAMS),
        (json!({"entity": cap, "source": {"joint": "force"}, "op": ">", "value": 1.0}), codes::BAD_STATE),
        (json!({"entity": cap, "source": {"joint": "pressure"}, "op": ">", "value": 1.0}), codes::INVALID_PARAMS),
        (json!({"entity": dead, "source": {"joint": "force"}, "op": ">", "value": 1.0}), codes::NOT_FOUND),
        (json!({"entity": slide, "source": {"joint": "force"}, "op": ">", "value": 1.0, "extra": 1}), codes::INVALID_PARAMS),
    ] {
        let err = refused(app, "sense.watch", p.clone(), code);
        eprintln!("REFUSED {}: {}", p["source"], err.message);
    }
    refused(app, "sense.info", json!({"entity": cap}), codes::BAD_STATE);
    refused(app, "sense.clear", json!({"entity": cap}), codes::BAD_STATE);
    refused(app, "sense.list", json!({"limit": 0}), codes::INVALID_PARAMS);
    // As data: refused where written.
    let set = |app: &mut App, e: Entity, w: gv_core::Value| app.call("entity.set", json!({"entity": e, "components": {"sense.Watch": w}}));
    for bad in [
        json!({"source": {"joint": "force"}, "op": ">", "value": f64::NAN}),
        json!({"source": {"joint": "force"}, "op": ">", "value": 1.0, "hold": 0}),
        json!({"source": {"joint": "force"}, "op": ">", "value": 1.0, "hold": 4000}),
        json!({"source": {"joint": "force"}, "op": ">", "value": 1.0, "count": 5}),
        json!({"source": {"joint": "force"}, "op": ">", "value": 1.0, "signal": ["A", ""]}),
        json!({"source": {"component": "", "pointer": "/x"}, "op": ">", "value": 1.0}),
    ] {
        assert!(set(app, cap, bad.clone()).is_err(), "{bad}");
    }
    // As data: repaired in the tick.
    let b = |app: &mut App, x: f32| spawn(app, "block", [x, 0.3], 1);
    let unknown = b(app, -0.3);
    let no_number = b(app, -0.2);
    let not_joint = b(app, -0.1);
    let bad_sets = b(app, 0.1);
    let missing = b(app, 0.2);
    for (e, w) in [
        (unknown, json!({"source": src("nope.Thing", "/x"), "op": ">", "value": 1.0})),
        (no_number, json!({"source": src("core.Transform2D", "/pos"), "op": ">", "value": 1.0})),
        (not_joint, json!({"source": {"joint": "speed"}, "op": ">", "value": 1.0})),
        (bad_sets, json!({"source": src("core.Transform2D", "/pos/0"), "op": ">", "value": 0.0, "sets": src("core.Transform2D", "/rot")})),
        (missing, json!({"source": src("dock.Socket", "/reach"), "op": ">", "value": 1.0})),
    ] {
        set(app, e, w).unwrap();
    }
    step(app, 2);
    for (what, e) in [("unknown component", unknown), ("no number", no_number), ("no joint", not_joint)] {
        assert!(!app.world.has::<Watch>(e), "{what}: removed");
    }
    let w = app.world.get::<Watch>(bad_sets).unwrap().clone();
    assert!(w.sets.is_none() && w.on, "a sets that is no boolean is dropped when it would be written: {w:?}");
    assert!(app.world.has::<Watch>(missing), "a component the entity lacks: it waits");
    // The joint goes: the watch with it. A pin without its part: it waits.
    watch(app, json!({"entity": slide, "source": {"joint": "position"}, "op": "<", "value": -0.002}));
    call(app, "build.delete", json!({"entity": slide}));
    step(app, 2);
    assert!(!alive(app, slide));
    let wheel = spawn(app, "wheel", [0.0, -0.2], 1);
    let pin = ent(&call(app, "build.axle", json!({"at": [0.0, -0.2]}))["pin"]);
    step(app, 2);
    watch(app, json!({"entity": pin, "source": {"joint": "torque"}, "op": ">", "value": 1.0}));
    call(app, "entity.remove", json!({"entity": pin, "components": ["build.Anchor"]}));
    step(app, 2);
    assert!(!app.world.has::<Watch>(pin), "no joint and no pin any more: removed");
    let _ = wheel;
    for _ in 0..20 {
        step(app, 1);
    }
    assert_eq!(app.last_panic, None);
    all_finite(app);
}

/// The methods: list, info, clear, replace.
#[test]
fn the_sense_methods_list_show_replace_and_clear() {
    let mut e = dock_engine("sense_methods", false);
    let app = &mut e.app;
    let (_, cap, slide) = cap(app);
    watch(app, json!({"entity": slide, "source": {"joint": "position"}, "op": "<", "value": -0.002}));
    let r = watch(app, json!({"entity": cap, "source": {"component": "core.Transform2D", "pointer": "/pos/1"}, "op": ">", "value": 0.0}));
    assert_eq!((r["replaced"].clone(), r["watch"]["on"].clone()), (json!(false), json!(true)), "{r}");
    let r = watch(app, json!({"entity": cap, "source": {"component": "core.Transform2D", "pointer": "/pos/1"}, "op": "<", "value": 0.0}));
    assert_eq!((r["replaced"].clone(), r["watch"]["on"].clone()), (json!(true), json!(false)), "{r}");
    let l = call(app, "sense.list", json!({}));
    assert_eq!((u(&l["count"]), u(&l["on"])), (2, 0), "{l}");
    let ents: Vec<Entity> = l["watches"].as_array().unwrap().iter().map(|w| ent(&w["entity"])).collect();
    let mut sorted = ents.clone();
    sorted.sort();
    assert_eq!(ents, sorted, "by entity");
    assert_eq!(call(app, "sense.list", json!({"limit": 1}))["watches"].as_array().unwrap().len(), 1);
    let was = call(app, "sense.clear", json!({"entity": cap}));
    assert_eq!(was["entity"], json!(cap));
    assert_eq!(call(app, "sense.list", json!({}))["count"], 1);
}

/// A watch of each form goes through a binary snapshot (postcard: it cannot tell the forms of
/// a source apart by their fields, so they are tagged there) and `snapshot.export` as JSON
/// (full: with the physics world) and postcard: restored, they are what they were. (Restoring
/// a watch failed before: "Serde Deserialization Error" in the sense.Watch column.)
#[test]
fn watches_of_both_forms_go_through_snapshots() {
    let mut e = dock_engine("sense_snap", false);
    let app = &mut e.app;
    let (_, cap, slide) = cap(app);
    watch(app, json!({"entity": slide, "source": {"joint": "position"}, "op": "<", "value": -0.002, "hold": 4, "signal": ["a", ""]}));
    watch(
        app,
        json!({"entity": cap, "source": {"component": "core.Transform2D", "pointer": "/pos/1"}, "op": ">=", "value": 0.01, "sets": {"component": "render.Visual", "pointer": "/visible"}}),
    );
    step(app, 2);
    let before = call(app, "sense.list", json!({}));
    let hash = app.state_hash_hex();
    let image = app.snapshot().unwrap();
    step(app, 5);
    app.restore(&image).unwrap();
    assert_eq!(call(app, "sense.list", json!({})), before);
    assert_eq!(app.state_hash_hex(), hash);
    for format in ["json", "postcard"] {
        let reply = call(app, "snapshot.export", json!({"format": format, "full": format == "json"}));
        // JSON: the image itself; postcard: base64 in `data`.
        let data = if format == "json" { reply } else { reply["data"].clone() };
        step(app, 3);
        call(app, "snapshot.import", json!({"format": format, "data": data}));
        assert_eq!(call(app, "sense.list", json!({})), before, "{format}");
        assert_eq!(app.state_hash_hex(), hash, "{format}");
    }
}
