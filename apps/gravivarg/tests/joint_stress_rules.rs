//! Stage 4 of ADR 0009, part B: the rule against false breaks and what it is measured on, the
//! overloads that must break (a hand, a motor, a blow), what a break leaves behind, sleep, and
//! the API with its hostile input (docs/systems/joint.md, "Stress"). With the workshop's
//! solver settings and with the defaults. Runs natively and as wasm under node. The analytic
//! gate is tests/joint_stress.rs.
use gravivarg::joint::Stress;
use gravivarg::joint::stress::{BREAK_STRENGTH, DEFAULT_HOLD, MAX_BEND_RATE, QUIET_TICKS, SLIDE_ARM};
use gv_core::{App, Entity, Value, codes, json};
use std::path::Path;

mod stress;
use stress::*;

/// Limits a tenth over a static load.
fn tenth_over(force: f32, torque: f32) -> Value {
    json!({"break_force": 1.1 * force, "break_torque": 1.1 * torque})
}

// ------------------------------------------------------------------------------------ no false breaks

/// What a connector read while it was watched, against its static load.
#[derive(Debug, Clone)]
struct Read {
    /// The largest force and torque, as multiples of the static ones.
    worst: [f32; 2],
    /// The ticks (the first is 1) in which either was more than a tenth over.
    over: Vec<u64>,
    /// The largest `over` its Stress held.
    counted: u16,
}

/// Watch connectors for `ticks` ticks: each (connector, static force, static torque; a hinge
/// is read by force alone). None of them breaks.
#[track_caller]
fn watch(app: &mut App, heard: &Heard, what: &[(Entity, f32, Option<f32>)], ticks: u64) -> Vec<Read> {
    let mut out = vec![Read { worst: [0.0; 2], over: Vec::new(), counted: 0 }; what.len()];
    for tick in 1..=ticks {
        step(app, 1);
        for (r, (c, fs, ts)) in out.iter_mut().zip(what) {
            let s = stress_of(app, *c).unwrap_or_else(|| panic!("{c} has no Stress"));
            let (f, t) = (s.load.force / fs, ts.map_or(0.0, |ts| s.load.torque / ts));
            r.worst = [r.worst[0].max(f), r.worst[1].max(t)];
            if f > 1.1 || t > 1.1 {
                r.over.push(tick);
            }
            r.counted = r.counted.max(s.over);
        }
    }
    assert!(heard.borrow().is_empty(), "a false break: {:?}", heard.borrow());
    for (c, ..) in what {
        assert!(alive(app, *c));
    }
    out
}

const LANDING: &str = "set down from 0.2 mm with a weld on it (a landing)";

/// One row of the table of docs/systems/joint.md, "No false breaks".
fn row(rows: &mut Vec<(String, Rig, Read)>, name: &str, rig: Rig, r: &Read) {
    eprintln!(
        "TABLE | {name} | {rig:?} | F {:.3} | T {:.3} | over +10 % in ticks {:?} | counted {}",
        r.worst[0], r.worst[1], r.over, r.counted
    );
    rows.push((name.to_string(), rig, r.clone()));
}

/// A rod on a floor with a short rod welded to its end past the floor's edge: the weld
/// carries the short rod. Returns (the rod on the floor, the weld, static force and torque).
fn over_the_edge(app: &mut App, rig: Rig, limits: Value) -> (Entity, Entity, f32, f32) {
    floor(app, -0.111, 0.111, 0.1);
    let rod = spawn(app, "rod_11", [HALF, 0.1057], 1);
    let tip = spawn(app, "rod_5", [2.0 * HALF + HALF_5, 0.1057], 1);
    let m = mass(app, tip);
    let (fs, ts) = (m * rig.g(), m * rig.g() * HALF_5);
    let mut p = json!({"kind": "weld", "a": rod, "b": tip, "at": [2.0 * HALF, 0.1057]});
    if !limits.is_null() {
        p["stress"] = if limits == json!("tenth") { tenth_over(fs, ts) } else { limits };
    }
    let weld = make(app, p);
    (rod, weld, fs, ts)
}

/// A rod held level by a parked motor at its first hole, a short rod welded to its far end.
/// Returns (rod, pin, weld, the weight of both, the short rod's weight and its moment when
/// the rod is level).
fn on_a_parked_motor(app: &mut App, rig: Rig) -> (Entity, Entity, Entity, f32, f32, f32) {
    let rod = spawn(app, "rod_11", [HALF, 0.3], 1);
    let pin = make(app, json!({"kind": "hinge", "a": rod, "at": [0.0055, 0.3], "motor": true}));
    let tip = spawn(app, "rod_5", [2.0 * HALF + HALF_5, 0.3], 1);
    let weld = make(app, json!({"kind": "weld", "a": rod, "b": tip, "at": [2.0 * HALF, 0.3]}));
    let (m, mt) = (mass(app, rod), mass(app, tip));
    (rod, pin, weld, (m + mt) * rig.g(), mt * rig.g(), mt * rig.g() * HALF_5)
}

/// A package whose `tool`'s join that makes `kind` states `stress` and takes one tick of work
/// (its row replaces the base game's; until stage 7 the `screw` and `welder` items' kind files
/// stated a Stress).
fn stressed_tool(root: &Path, tool: &str, kind: &str, stress: Value) {
    package(root, "stressed", &[("tables/tools.json", stressed_tool_table(tool, kind, stress))]);
}

/// NO FALSE BREAKS. Every way a connector comes to carry a load without anything having
/// hit it: made (`joint.make`, two at once, a tool whose row states the limits, a scene
/// file), restored, woken, moved to another layer (awake and asleep), moved and turned
/// by the editor in stasis and played, the workshop's scale changed, a lock made anew on a
/// pin. In each the limits are a tenth over the static load, the load is read in every tick,
/// and nothing breaks. The rows are the table of docs/systems/joint.md.
#[test]
fn nothing_breaks_that_was_only_made_moved_restored_or_woken() {
    let mut rows: Vec<(String, Rig, Read)> = Vec::new();
    for rig in RIGS {
        // Made by joint.make.
        {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let (post, rod) = beam_parts(app, 0.1, 1);
            let m = mass(app, rod);
            let (fs, ts) = (m * rig.g(), m * rig.g() * HALF);
            let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": seam(0.1), "stress": tenth_over(fs, ts)}));
            keep_awake(app, rod);
            let r = watch(app, &heard, &[(weld, fs, Some(ts))], 120);
            row(&mut rows, "joint.make: a weld", rig, &r[0]);
        }
        // Two welds made in one go: a beam with a weight on its end.
        {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let (post, rod) = beam_parts(app, 0.1, 1);
            let d = 2.0 * HALF + 0.0005 + 0.01;
            let weight = spawn(app, "weight", [d, 0.1], 1);
            let (m, big) = (mass(app, rod), mass(app, weight));
            let (fs, ts) = ((m + big) * rig.g(), (m * HALF + big * d) * rig.g());
            let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": seam(0.1), "stress": tenth_over(fs, ts)}));
            make(app, json!({"kind": "weld", "a": rod, "b": weight, "at": [2.0 * HALF, 0.1]}));
            keep_awake(app, rod);
            let r = watch(app, &heard, &[(weld, fs, Some(ts))], 120);
            row(&mut rows, "joint.make: two welds at once", rig, &r[0]);
        }
        // A hinge made with a part on it, and a weld on a part a parked motor holds.
        {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let (rod, pin, weld, both, fs, ts) = on_a_parked_motor(app, rig);
            call(app, "joint.set", json!({"joint": pin, "strength": 1.1 * both}));
            call(app, "joint.set", json!({"joint": weld, "stress": tenth_over(fs, ts)}));
            keep_awake(app, rod);
            let r = watch(app, &heard, &[(pin, both, None), (weld, fs, Some(ts))], 120);
            row(&mut rows, "joint.make: a hinge on a parked motor", rig, &r[0]);
            row(&mut rows, "joint.make: a weld on what the motor holds", rig, &r[1]);
        }
        // A tool whose row states the limits: the screwdriver's screw between two layers (a
        // screw item whose kind file stated them until stage 7).
        {
            let (fs, ts) = (ROD_5_KG * rig.g(), ROD_5_KG * rig.g() * 0.02);
            let root = tmp(&format!("kind_{rig:?}"));
            stressed_tool(&root, "screwdriver", "screw", tenth_over(fs, ts));
            let mut e = engine_over(rig, &[&root]);
            let app = &mut e.app;
            let heard = ear(app);
            let b = beam(app, rig, 0.1, json!({}));
            let hole = [HALF + 0.05, 0.1];
            let arm = spawn(app, "rod_5", [hole[0] + 0.02, 0.1], 2);
            assert!((mass(app, arm) - ROD_5_KG).abs() < 1e-7);
            // The screwdriver on layer 3, its tip (30 mm along it) on the hole, worked a tick.
            let p = json!({"kind": "screwdriver", "pos": [hole[0] - 0.03, hole[1]], "layer": 3, "force": true});
            let driver = ent(&call(app, "build.spawn", p)["entity"]);
            call(app, "tool.load", json!({"tool": driver, "kind": "screw"}));
            call(app, "tool.use", json!({"tool": driver, "on": arm}));
            step(app, 1);
            let info = call(app, "tool.info", json!({"tool": driver}));
            let screws: Vec<Value> = call(app, "joint.list", json!({"entity": arm}))["connectors"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["kind"] == "screw")
                .cloned()
                .collect();
            assert_eq!((screws.len(), &info["loaded"]), (1, &json!({})), "{info}");
            let screw = ent(&screws[0]["connector"]);
            call(app, "build.delete", json!({"entity": driver}));
            let s = stress_of(app, screw).expect("the screw has the Stress of the tool's row");
            // Made in the tick, before the solver: one of its quiet ticks is gone.
            assert_eq!((s.break_force, s.break_torque, s.quiet, s.over), (Some(1.1 * fs), Some(1.1 * ts), QUIET_TICKS - 1, 0));
            assert!(alive(app, b.weld));
            keep_awake(app, arm);
            let r = watch(app, &heard, &[(screw, fs, Some(ts))], 120);
            row(&mut rows, "a tool's row: the screwdriver's screw", rig, &r[0]);
        }
        // A scene file: the beam saved, its Stress cut down to the limits a file would state.
        {
            let mut a = engine(rig);
            let b = beam(&mut a.app, rig, 0.1, json!({}));
            call(&mut a.app, "joint.set", json!({"joint": b.weld, "stress": tenth_over(b.force, b.torque)}));
            step(&mut a.app, 10);
            let saved = call(&mut a.app, "scene.save", json!({"path": "core:/scenes/beam.scene.json", "dry_run": true}));
            let mut scene = saved["scene"].clone();
            let mut found = 0;
            for ent in scene["entities"].as_array_mut().unwrap() {
                if let Some(s) = ent["components"].get_mut("joint.Stress") {
                    *s = json!({"break_force": s["break_force"], "break_torque": s["break_torque"]});
                    found += 1;
                }
            }
            assert_eq!(found, 1, "{saved}");
            let root = tmp(&format!("scene_{rig:?}"));
            package(&root, "saved", &[("scenes/beam.scene.json", scene.to_string())]);
            let mut e = engine_over(rig, &[&root]);
            let app = &mut e.app;
            let heard = ear(app);
            call(app, "scene.load", json!({"path": "saved:/scenes/beam.scene.json", "clear": true}));
            apply_rig(app, rig);
            let list = call(app, "joint.list", json!({}));
            assert_eq!(list["count"], 1, "{list}");
            let weld = ent(&list["connectors"][0]["connector"]);
            assert_eq!(stress_of(app, weld).unwrap().quiet, QUIET_TICKS, "a Stress read from a file is new");
            let rod = ent(&list["connectors"][0]["b"]);
            keep_awake(app, rod);
            let r = watch(app, &heard, &[(weld, b.force, Some(b.torque))], 120);
            row(&mut rows, "a scene file loaded", rig, &r[0]);
        }
        // Restored.
        {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let b = beam(app, rig, 0.1, json!({}));
            call(app, "joint.set", json!({"joint": b.weld, "stress": tenth_over(b.force, b.torque)}));
            keep_awake(app, b.rod);
            step(app, 30);
            let image = app.snapshot().unwrap();
            step(app, 5);
            app.restore(&image).unwrap();
            let r = watch(app, &heard, &[(b.weld, b.force, Some(b.torque))], 120);
            row(&mut rows, "restored", rig, &r[0]);
        }
        // Woken.
        {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let b = beam(app, rig, 0.1, json!({}));
            call(app, "joint.set", json!({"joint": b.weld, "stress": tenth_over(b.force, b.torque)}));
            step(app, 200);
            assert!(sleeping(app, b.rod), "{rig:?}");
            call(app, "physics.apply_impulse", json!({"entity": b.rod, "impulse": [0.0, 1e-9]}));
            let r = watch(app, &heard, &[(b.weld, b.force, Some(b.torque))], 120);
            assert!(r[0].worst[0] > 0.99, "it was read again");
            row(&mut rows, "woken", rig, &r[0]);
        }
        // Moved to another layer, awake and asleep.
        {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let (rod, weld, fs, ts) = over_the_edge(app, rig, json!("tenth"));
            // The rod is set down from 0.2 mm: a landing, which is a blow and no artefact. With
            // the workshop's settings it is one tick of three times the load; with the defaults
            // the rod bounces for a third of a second.
            let r = watch(app, &heard, &[(weld, fs, Some(ts))], 60);
            row(&mut rows, LANDING, rig, &r[0]);
            let moved = call(app, "build.snap", json!({"entity": rod, "delta": 1}));
            assert_eq!(moved["moved"].as_array().unwrap().len(), 2, "{moved}");
            let r = watch(app, &heard, &[(weld, fs, Some(ts))], 120);
            row(&mut rows, "layer change, awake", rig, &r[0]);
            step(app, 200);
            assert!(sleeping(app, rod), "{rig:?}");
            call(app, "build.snap", json!({"entity": rod, "delta": 1}));
            let r = watch(app, &heard, &[(weld, fs, Some(ts))], 120);
            row(&mut rows, "layer change, asleep", rig, &r[0]);
        }
        // Moved and turned by the editor in stasis, then played. The rod is turned up first,
        // so that the weld carries less than its limits when it gets them, and is turned level
        // and moved once they have been counted for half a second.
        {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let (rod, pin, weld, both, fs, ts) = on_a_parked_motor(app, rig);
            call(app, "editor.move", json!({"entity": rod, "turn": 0.731}));
            call(app, "joint.set", json!({"joint": pin, "strength": 1.1 * both}));
            call(app, "joint.set", json!({"joint": weld, "stress": tenth_over(fs, ts)}));
            keep_awake(app, rod);
            step(app, 30);
            let s = stress_of(app, weld).unwrap();
            assert_eq!((s.quiet, s.over), (0, 0));
            near("the moment of a rod turned up", s.load.torque, ts * libm::cosf(0.731), 0.03);
            call(app, "editor.move", json!({"entity": rod, "by": [0.137, -0.0531], "turn": -0.731}));
            let r = watch(app, &heard, &[(pin, both, None), (weld, fs, Some(ts))], 120);
            row(&mut rows, "editor.move and turn, then play: the hinge", rig, &r[0]);
            row(&mut rows, "editor.move and turn, then play: the weld", rig, &r[1]);
            let s = stress_of(app, weld).unwrap();
            near("level again", s.load.torque, ts, 0.03);
        }
        // The workshop's scale changed: gravity doubles, to what the limits are a tenth over.
        {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let scale = 9.81 / rig.g();
            call(app, "build.workshop", json!({"scale": 2.0 * scale}));
            let b = beam(app, rig, 0.1, json!({}));
            call(app, "joint.set", json!({"joint": b.weld, "stress": tenth_over(b.force, b.torque)}));
            step(app, 200);
            assert!(sleeping(app, b.rod));
            near("at half the gravity", stress_of(app, b.weld).unwrap().load.force, 0.5 * b.force, 0.01);
            call(app, "build.workshop", json!({"scale": scale}));
            let r = watch(app, &heard, &[(b.weld, b.force, Some(b.torque))], 120);
            assert!(r[0].worst[0] > 0.99, "{rig:?}: the new weight is carried: {r:?}");
            row(&mut rows, "the workshop's scale changed", rig, &r[0]);
        }
        // A lock made anew on a pin with a Stress: a rod hanging from a hinge on the board is
        // taken a layer forward and put back, in stasis; and the same on a parked motor.
        for motor in [false, true] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let (rod, at) = if motor {
                (spawn(app, "rod_11", [0.05, 0.3], 1), [0.0, 0.3])
            } else {
                (spawn_turned(app, "rod_11", [0.0, 0.25], 1, -std::f32::consts::FRAC_PI_2), [0.0, 0.3])
            };
            let fs = mass(app, rod) * rig.g();
            let pin = make(app, json!({"kind": "hinge", "a": rod, "at": at, "motor": motor, "strength": 1.1 * fs}));
            keep_awake(app, rod);
            step(app, 60);
            let before = info(app, pin)["joint"].clone();
            let off = call(app, "build.snap", json!({"entity": rod, "delta": 1}));
            assert!(info(app, pin)["b"].is_null(), "{off}");
            let on = call(app, "build.snap", json!({"entity": rod, "delta": -1}));
            assert_eq!(on["locked"], json!([pin]), "{on}");
            let i = info(app, pin);
            assert!(i["b"] == json!(rod) && i["joint"] != before, "a new lock: {i}");
            let r = watch(app, &heard, &[(pin, fs, None)], 120);
            assert_eq!(info(app, pin)["b"], json!(rod));
            row(&mut rows, if motor { "a lock made anew on a parked motor" } else { "a lock made anew on a hinge" }, rig, &r[0]);
        }
    }
    // What the rule is chosen from. With the workshop's settings nothing reads over its static
    // load at all. With the defaults a connector made next to another reads up to 1.4 times
    // its load in its first three ticks (the quiet ticks pass over them) and a weld the editor
    // turned reads that for one tick (one tick under twice the limit is not `hold`).
    for (name, rig, r) in &rows {
        let worst = r.worst[0].max(r.worst[1]);
        assert!(r.counted < DEFAULT_HOLD, "{name} {rig:?}: {r:?}");
        if name == LANDING {
            // A blow of under twice the limits a tick at a time: `hold` passes over it.
            assert!((2.0..3.2).contains(&worst) && r.over.windows(2).all(|w| w[1] > w[0] + 1), "{rig:?}: {r:?}");
            continue;
        }
        match rig {
            Rig::Workshop => assert!(worst < 1.02 && r.over.is_empty(), "{name}: {r:?}"),
            Rig::Defaults => {
                assert!(worst < 1.45, "{name}: {r:?}");
                let late: Vec<u64> = r.over.iter().copied().filter(|t| *t > QUIET_TICKS as u64).collect();
                assert!(late.windows(2).all(|w| w[1] > w[0] + 1), "{name}: two ticks in a row over, after the quiet ticks: {r:?}");
            }
        }
    }
    assert_eq!(rows.len(), 2 * 16);
}

/// What the quiet ticks do NOT cover, said plainly (docs/systems/joint.md, "No false breaks"
/// and "Known limits"): a long chain made in one go under gravity. The solver cannot hold 64
/// links in series rigid in a tick, so the chain gives like something elastic, and a load
/// put on something elastic all at once reaches twice its static value. That is what its
/// links read: up to twice what hangs on them, swinging for a good second and at rest within
/// two with the workshop's settings, for longer than ten seconds with the defaults.
/// With limits a tenth over what hangs on each link such a chain breaks; with `quiet` stated
/// for as long as it settles (the workshop's settings) it hangs. How long a chain the four
/// quiet ticks do cover is measured too: sixteen links with the workshop's settings, four
/// with the defaults.
#[test]
fn a_long_chain_made_in_one_go_reads_up_to_twice_its_load_while_it_settles() {
    for rig in RIGS {
        // What the links read: the worst as a multiple of what hangs on them, the ticks in
        // which a link read more than a tenth over, the last tick one was 2 % off.
        let mut e = engine(rig);
        let app = &mut e.app;
        let c = chain(app, 64, None, 3.0);
        let (mut worst, mut first_over, mut last_over, mut last_off) = (0.0f32, 0, 0, 0);
        for tick in 1..=600u64 {
            step(app, 1);
            for (i, w) in c.welds.iter().enumerate() {
                let (force, _, solved) = load(app, *w);
                let r = force / (c.below[i] * rig.g());
                worst = worst.max(r);
                if solved && r > 1.1 {
                    first_over = if first_over == 0 { tick } else { first_over };
                    last_over = tick;
                }
                if solved && (r - 1.0).abs() > 0.02 {
                    last_off = tick;
                }
            }
        }
        eprintln!(
            "CHAIN IN ONE GO {rig:?}: the worst link reads {worst:.3} of what hangs on it; a link is more than 10 % over from tick {first_over} to tick {last_over}; the last tick a link is 2 % off: {last_off}"
        );
        assert!((1.8..2.05).contains(&worst), "{rig:?}: {worst}");
        match rig {
            // Measured: over from tick 5 to tick 74 (it swings), within 2 % from tick 108.
            Rig::Workshop => {
                assert!(first_over > QUIET_TICKS as u64 && last_over < 110 && last_off < 150, "{first_over} {last_over} {last_off}")
            }
            Rig::Defaults => assert!(last_off > 500, "it has not come to rest in ten seconds: {last_off}"),
        }

        // With limits a tenth over what hangs on each link: it breaks, unless it is given the
        // quiet ticks it settles in.
        let run = |n: usize, quiet: Option<u16>| {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let c = chain(app, n, None, 3.0);
            for (i, w) in c.welds.iter().enumerate() {
                let mut limits = json!({"break_force": 1.1 * c.below[i] * rig.g()});
                if let Some(q) = quiet {
                    limits["quiet"] = json!(q);
                }
                call(app, "joint.set", json!({"joint": w, "stress": limits}));
                keep_awake(app, c.bodies[i]);
            }
            step(app, 600);
            let broke = c.welds.iter().filter(|w| !alive(app, **w)).count();
            let first = heard.borrow().first().map(|h| h.0);
            (broke, first)
        };

        // How it grows with the length of the chain: the worst a link reads in 600 ticks, the
        // ticks in which one reads more than a tenth over, and how many links of a chain with
        // limits a tenth over (and the four quiet ticks of a new Stress) break.
        let mut by_length = Vec::new();
        for n in [2usize, 4, 8, 16, 32] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let c = chain(app, n, None, 3.0);
            let (mut worst, mut first_over, mut last_over) = (0.0f32, 0, 0);
            for tick in 1..=600u64 {
                step(app, 1);
                for (i, w) in c.welds.iter().enumerate() {
                    let r = load(app, *w).0 / (c.below[i] * rig.g());
                    worst = worst.max(r);
                    if r > 1.1 {
                        first_over = if first_over == 0 { tick } else { first_over };
                        last_over = tick;
                    }
                }
            }
            let (broke, _) = run(n, None);
            eprintln!(
                "CHAIN IN ONE GO {rig:?}: {n} links: the worst reads {worst:.3}, over a tenth from tick {first_over} to {last_over}; with limits a tenth over {broke} break"
            );
            by_length.push((n, worst, broke));
        }
        assert!(by_length.windows(2).all(|w| w[1].1 >= w[0].1 - 0.01), "a longer chain reads no less: {by_length:?}");
        let none_break_up_to = by_length.iter().take_while(|x| x.2 == 0).map(|x| x.0).last().unwrap_or(0);
        match rig {
            // Up to eight in series the workshop's solver holds rigid (within 2 %); sixteen read
            // 1.48 in ticks 2 and 3, which the quiet ticks pass over; thirty-two break.
            Rig::Workshop => {
                assert!(by_length[..3].iter().all(|x| x.1 < 1.1) && by_length[3].1 > 1.2, "{by_length:?}");
                assert_eq!(none_break_up_to, 16, "{by_length:?}");
            }
            // The defaults hold four through their quiet ticks (1.40 in ticks 1 and 2); eight
            // break.
            Rig::Defaults => {
                assert!(by_length[2].1 > 1.5, "{by_length:?}");
                assert_eq!(none_break_up_to, 4, "{by_length:?}");
            }
        }

        let (broke, first) = run(64, None);
        eprintln!(
            "CHAIN IN ONE GO {rig:?}: with limits a tenth over and 4 quiet ticks {broke} of 64 links break, the first in tick {first:?}"
        );
        assert!(broke > 0, "{rig:?}: a tenth over is under what a chain made in one go reads");
        if rig == Rig::Workshop {
            let (broke, _) = run(64, Some(150));
            assert_eq!(broke, 0, "with `quiet: 150` it hangs");
        }
    }
}

// ------------------------------------------------------------------------------------ real overloads

/// The limits a tool's row states are limits: a torch whose welds hold a tenth less than the
/// rod it welds on breaks them. (Until stage 7 a welder item whose kind file stated them.)
#[test]
fn a_weld_of_a_weak_torch_breaks_under_the_rod() {
    for rig in RIGS {
        let (fs, ts) = (ROD_5_KG * rig.g(), ROD_5_KG * rig.g() * HALF_5);
        let root = tmp(&format!("welder_{rig:?}"));
        stressed_tool(&root, "torch", "weld", json!({"break_force": 1.1 * fs, "break_torque": 0.9 * ts, "effect": "destroy_glass"}));
        let mut e = engine_over(rig, &[&root]);
        let app = &mut e.app;
        let heard = ear(app);
        let b = beam(app, rig, 0.1, json!({}));
        let tip = spawn(app, "rod_5", [2.0 * HALF + HALF_5 + 0.0005, 0.1], 1);
        keep_awake(app, tip);
        // The torch points down at the seam with a rod in its jaw and is worked a tick: it
        // welds before physics steps, and goes.
        let p = json!({"kind": "torch", "pos": [2.0 * HALF, 0.1 + 0.055], "rot": -std::f32::consts::FRAC_PI_2, "layer": 1, "force": true});
        let torch = ent(&call(app, "build.spawn", p)["entity"]);
        call(app, "tool.load", json!({"tool": torch, "kind": "weld_rod"}));
        call(app, "tool.use", json!({"tool": torch, "on": tip}));
        step(app, 1);
        let welds: Vec<Value> = call(app, "joint.list", json!({"entity": tip}))["connectors"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["kind"] == "weld")
            .cloned()
            .collect();
        assert_eq!(welds.len(), 1, "{:?}: {}", rig, call(app, "tool.info", json!({"tool": torch})));
        let weld = ent(&welds[0]["connector"]);
        call(app, "build.delete", json!({"entity": torch}));
        let mut broke = None;
        for _ in 0..29 {
            step(app, 1);
            if !alive(app, weld) {
                broke = Some(app.world.tick);
                break;
            }
        }
        let tick = broke.unwrap_or_else(|| panic!("{rig:?}: the weld of a weak welder holds"));
        assert!((6..=9).contains(&tick), "{rig:?}: tick {tick}");
        let h = heard.borrow();
        // Told to both, in the weld's order: the torch used `on` the tip makes it its `a`.
        assert_eq!((h.len(), h[0].1, h[1].1), (2, tip, b.rod), "{h:?}");
        near("torque", f(&h[0].2["torque"]), ts, if rig == Rig::Workshop { 0.03 } else { 0.4 });
        assert_eq!(break_effects(app)[0].1, "destroy_glass", "the effect its Stress states");
    }
}

/// Player 1's hand comes down over `part` and grips it (tests/body.rs `pick`).
fn pick(app: &mut App, part: Entity) {
    let c = pos(app, part);
    let layer = app.world.get::<gv_physics::DepthLayer>(part).map(|l| l.index);
    let mut y = c[1] + 0.08;
    loop {
        assert!(y > c[1] - 0.08, "nothing of {part} under x = {}", c[0]);
        let q = json!({"center": [c[0], y - 0.0005], "radius": gravivarg::hand::HAND_RADIUS + 0.0005, "depth_layer": layer});
        if call(app, "physics.query_circle", q)["hits"].as_array().unwrap().iter().any(|h| h["entity"] == json!(part)) {
            break;
        }
        y -= 0.0005;
    }
    call(app, "hand.move", json!({"player": 1, "to": [c[0], y + 0.02]}));
    step(app, 1);
    call(app, "hand.materialize", json!({"player": 1}));
    step(app, 2);
    call(app, "hand.move", json!({"player": 1, "to": [c[0], y]}));
    step(app, 30);
    call(app, "hand.grab", json!({"player": 1}));
    step(app, 1);
    let h = call(app, "hand.state", json!({"player": 1}))["hands"][0].clone();
    assert_eq!(h["grip"]["target"], json!(part), "the hand grips {part}: {h}");
}

/// A hand pulls with 5 N at most. It pulls a rod off a weld that holds 2 N; a weld that holds
/// 100 N keeps the rod, and reads the hand's pull.
#[test]
fn a_hand_pulls_a_part_off_a_weld_weaker_than_its_pull() {
    for (strength, breaks) in [(2.0f32, true), (100.0, false)] {
        let mut e = engine(Rig::Workshop);
        let app = &mut e.app;
        let heard = ear(app);
        let (post, rod) = beam_parts(app, 0.1, 0);
        let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": seam(0.1), "strength": strength}));
        step(app, 10);
        pick(app, rod);
        assert!(alive(app, weld) && heard.borrow().is_empty(), "gripping breaks nothing");
        let x0 = pos(app, rod)[0];
        // Along the rod, away from the post.
        let hand_at = call(app, "hand.state", json!({"player": 1}))["hands"][0]["pos"].clone();
        call(app, "hand.move", json!({"player": 1, "to": [f(&hand_at[0]) + 0.15, f(&hand_at[1])]}));
        step(app, 120);
        if breaks {
            assert!(!alive(app, weld), "a weld of {strength} N holds against the hand");
            let h = heard.borrow();
            assert_eq!((h.len(), h[0].1, h[1].1), (2, post, rod), "{h:?}");
            let force = f(&h[0].2["force"]);
            assert!(force > strength && force <= gravivarg::hand::MAX_FORCE * 1.1, "it broke at {force} N");
            assert!(pos(app, rod)[0] > x0 + 0.1, "the hand took the rod away: {:?}", pos(app, rod));
            eprintln!("HAND a weld of {strength} N: pulled off at {force:.2} N in tick {}", h[0].0);
        } else {
            assert!(alive(app, weld) && heard.borrow().is_empty());
            assert!((pos(app, rod)[0] - x0).abs() < 0.001, "the rod stays: {:?}", pos(app, rod));
            let s = stress_of(app, weld).unwrap();
            assert!(s.load.force > 4.0 && s.peak.force <= gravivarg::hand::MAX_FORCE * 1.1, "the weld reads the hand's pull: {s:?}");
            eprintln!("HAND a weld of {strength} N: holds, reading {:.2} N (peak {:.2} N)", s.load.force, s.peak.force);
        }
    }
}

/// A motor turns a rod whose far end is welded to a post. What the weld carries is read with
/// a gauge first, and is what the moments about the pin say: the weld's force at its arm
/// (105.5 mm) less the weld's own torque is the motor's torque less the moment of the rod's
/// weight. A weld with half of that as its limits breaks and the rod turns, one with twice
/// that holds and the motor stalls.
#[test]
fn a_motor_breaks_the_weld_it_turns_against() {
    for rig in RIGS {
        let run = |limits: Option<[f32; 2]>| {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let rod = spawn(app, "rod_11", [HALF, 0.3], 1);
            let post = post_at(app, [2.0 * HALF + 0.0105, 0.3]);
            let stress = limits.map_or(json!({}), |l| json!({"break_force": l[0], "break_torque": l[1]}));
            let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": [2.0 * HALF, 0.3], "stress": stress}));
            make(app, json!({"kind": "hinge", "a": rod, "at": [0.0055, 0.3], "motor": true, "speed": 3.0, "max_torque": 0.02}));
            keep_awake(app, rod);
            step(app, 120);
            let turned = tf(app, rod).rot.abs();
            let said = heard.borrow().len();
            (alive(app, weld), stress_of(app, weld), turned, said)
        };
        let (held, gauge, turned, said) = run(None);
        let gauge = gauge.unwrap();
        assert!(held && said == 0 && turned < 0.01, "{rig:?}: a gauge breaks nothing");
        assert!(gauge.load.force > 0.05, "{rig:?}: the motor loads the weld: {gauge:?}");
        eprintln!(
            "MOTOR {rig:?}: 0.02 N·m against a weld 105.5 mm away: the weld carries {:.4} N and {:.5} N·m (peak {:.4} N, {:.5} N·m)",
            gauge.load.force, gauge.load.torque, gauge.peak.force, gauge.peak.torque
        );
        let about_the_pin = gauge.load.force * (2.0 * HALF - 0.0055) - gauge.load.torque;
        near("the moments about the pin", about_the_pin, 0.02 - ROD_11_KG * rig.g() * (HALF - 0.0055), 0.01);
        let (held, _, turned, said) = run(Some([0.5 * gauge.load.force, 0.5 * gauge.load.torque.max(1e-6)]));
        assert!(!held && said == 2 && turned > 1.0, "{rig:?}: half of it breaks, and the rod turns ({turned} rad)");
        let (held, s, turned, said) = run(Some([2.0 * gauge.peak.force, 2.0 * gauge.peak.torque.max(1e-6)]));
        assert!(held && said == 0 && turned < 0.01, "{rig:?}: twice of it holds, and the motor stalls: {s:?}");
    }
}

// ------------------------------------------------------------------------------------ blows

/// A beam on a post and a weight of 40 g dropped on its end from `height`. Returns (app's
/// engine, weld, the weight); the weld has the limits given.
fn dropped_on(rig: Rig, height: f32, stress: Value) -> (gv_engine::Engine, Heard, Entity, Entity) {
    let mut e = engine(rig);
    let heard = ear(&mut e.app);
    let b = beam(&mut e.app, rig, 0.1, json!({"stress": stress}));
    step(&mut e.app, 10);
    let weight = spawn(&mut e.app, "weight", [2.0 * HALF - 0.012, 0.1 + 0.0055 + 0.008 + height], 1);
    (e, heard, b.weld, weight)
}

/// What `hold: 2` does to a blow. A weight dropped 5 cm on the end of a welded beam loads the
/// weld for one tick with many times what it carries at rest (read with a gauge: the peak).
/// A tick at k times the limit counts k, so:
/// - a limit of a third of the blow: it breaks in the tick of the blow (three times over);
/// - a limit of two thirds of the blow: the blow counts one tick, the next tick is under the
///   limit, and the weld holds (the weight bounces: every later blow is weaker);
/// - the same limit with `hold: 1`: it breaks in the tick of the blow.
#[test]
fn a_blow_of_twice_the_limit_breaks_at_once_and_a_weaker_one_only_with_hold_1() {
    for rig in RIGS {
        // The blow, read with a gauge.
        let (mut e, heard, weld, _) = dropped_on(rig, 0.05, json!({}));
        let (mut blow, mut at, mut series) = (0.0f32, 0, Vec::new());
        for tick in 1..=240u64 {
            step(&mut e.app, 1);
            let s = stress_of(&e.app, weld).unwrap();
            if s.load.force > blow {
                (blow, at) = (s.load.force, tick);
            }
            series.push(s.load.force);
        }
        let weight_of_rod = series[0];
        assert!(heard.borrow().is_empty() && blow > 10.0 * weight_of_rod, "{rig:?}: {blow}");
        assert_eq!(stress_of(&e.app, weld).unwrap().peak.force, blow, "the peak is the blow");
        let after: Vec<String> =
            series[at as usize - 1..(at as usize + 7).min(series.len())].iter().map(|x| format!("{:.1}", x / weight_of_rod)).collect();
        eprintln!(
            "BLOW {rig:?}: 40 g dropped 5 cm: tick {at} reads {:.1} rod weights; from that tick: {}",
            blow / weight_of_rod,
            after.join(" ")
        );
        let breaks_at = |stress: Value| {
            let (mut e, heard, weld, _) = dropped_on(rig, 0.05, stress);
            for tick in 1..=240u64 {
                step(&mut e.app, 1);
                if !alive(&e.app, weld) {
                    let force = f(&heard.borrow()[0].2["force"]);
                    return Some((tick, force));
                }
            }
            None
        };
        // Three times over: in the tick of the blow, and the signal carries the blow.
        assert_eq!(breaks_at(json!({"break_force": blow / 3.0})), Some((at, blow)), "{rig:?}");
        // One and a half times over.
        assert_eq!(breaks_at(json!({"break_force": blow / 1.5})), None, "{rig:?}: one tick at 1.5 times the limit is not `hold: 2`");
        assert_eq!(breaks_at(json!({"break_force": blow / 1.5, "hold": 1})), Some((at, blow)), "{rig:?}: hold 1");
        // Just under twice: held; just over: gone.
        assert_eq!(breaks_at(json!({"break_force": blow / 1.98})), None, "{rig:?}");
        assert_eq!(breaks_at(json!({"break_force": blow / 2.02})), Some((at, blow)), "{rig:?}");
    }
}

// ------------------------------------------------------------------------------------ what a break leaves

/// Parts do not fly apart. After a break under a static load (a structure at rest whose
/// connector is given a limit a tenth under what it carries) the freed part falls as gravity
/// alone makes it: its speed k ticks later is g·k/60 (the load that was carried, m·g, over the
/// part's mass, for k ticks) and it does not spin; what held it does not move.
#[test]
fn a_break_under_a_static_load_lets_go_and_throws_nothing() {
    for rig in RIGS {
        for case in ["weld", "weld with a weight", "screw", "hinge"] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            // (what falls, what stays, the connector, what it carries): made without limits
            // and left to come to rest.
            let (falls, stays, connector, force): (Vec<Entity>, Vec<Entity>, Entity, f32) = match case {
                "weld" => {
                    let b = beam(app, rig, 0.1, json!({}));
                    (vec![b.rod], vec![], b.weld, b.force)
                }
                "weld with a weight" => {
                    let (post, rod) = beam_parts(app, 0.1, 1);
                    let weight = spawn(app, "weight", [2.0 * HALF + 0.0105, 0.1], 1);
                    let force = (mass(app, rod) + mass(app, weight)) * rig.g();
                    let weld = make(app, json!({"kind": "weld", "a": post, "b": rod, "at": seam(0.1)}));
                    make(app, json!({"kind": "weld", "a": rod, "b": weight, "at": [2.0 * HALF, 0.1]}));
                    (vec![rod, weight], vec![], weld, force)
                }
                "screw" => {
                    let b = beam(app, rig, 0.1, json!({}));
                    let hole = [HALF + 0.05, 0.1];
                    let arm = spawn(app, "rod_5", [hole[0] + 0.02, 0.1], 2);
                    let screw = make(app, json!({"kind": "screw", "a": arm, "b": b.rod, "at": hole}));
                    keep_awake(app, b.rod);
                    (vec![arm], vec![b.rod], screw, ROD_5_KG * rig.g())
                }
                _ => {
                    let rod = spawn_turned(app, "rod_11", [0.0, 0.25], 1, -std::f32::consts::FRAC_PI_2);
                    let pin = make(app, json!({"kind": "hinge", "a": rod, "at": [0.0, 0.3]}));
                    (vec![rod], vec![], pin, ROD_11_KG * rig.g())
                }
            };
            for b in &falls {
                keep_awake(app, *b);
            }
            step(app, 60);
            for b in &falls {
                assert!(speed(app, *b).0 < 1e-5, "{rig:?} {case}: at rest");
            }
            call(app, "joint.set", json!({"joint": connector, "stress": {"break_force": 0.9 * force}}));
            let mut broke = None;
            for _ in 0..30 {
                step(app, 1);
                if !heard.borrow().is_empty() {
                    broke = Some(app.world.tick);
                    break;
                }
            }
            assert!(broke.is_some(), "{rig:?} {case}: it breaks");
            let (mut worst, mut spin, mut kept) = (0.0f32, 0.0f32, 0.0f32);
            for k in 1..=30 {
                step(app, 1);
                let free_fall = rig.g() * k as f32 / 60.0;
                for b in &falls {
                    let (v, w) = speed(app, *b);
                    worst = worst.max(v / free_fall);
                    spin = spin.max(w);
                    assert!(
                        v <= 1.02 * free_fall + 1e-5,
                        "{rig:?} {case}: {v} m/s {k} ticks after the break, gravity alone gives {free_fall}"
                    );
                }
                for b in &stays {
                    kept = kept.max(speed(app, *b).0);
                }
            }
            eprintln!(
                "APART {rig:?} {case}: speed at most {worst:.4} of free fall, spin at most {spin:.5} rad/s; what held it moved at most {kept:.6} m/s"
            );
            assert!(worst > 0.9, "{rig:?} {case}: it falls");
            assert!(spin < 0.05 && kept < 0.002, "{rig:?} {case}: spin {spin}, the holder {kept}");
        }
    }
}

/// What a `rod_11` weighs, kg (its kind file).
const ROD_11_KG: f32 = 0.021810625;

/// A sleeping joint is not read, not counted and not written: over 600 ticks of a world at
/// rest the store of `joint.Stress` is not touched, and the load it shows is the last one
/// solved. A break that was asked for happens asleep all the same.
#[test]
fn a_connector_at_rest_writes_nothing() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let heard = ear(app);
        let b = beam(app, rig, 0.2, json!({"stress": tenth_over(ROD_11_KG * rig.g(), ROD_11_KG * rig.g() * HALF)}));
        // A gauge on a second beam (under the first: it will fall), and a hinge with a strength.
        let (post2, rod2) = beam_parts(app, 0.1, 1);
        let gauge = make(app, json!({"kind": "weld", "a": post2, "b": rod2, "at": seam(0.1), "stress": {}}));
        let hung = spawn_turned(app, "rod_11", [0.3, 0.25], 1, -std::f32::consts::FRAC_PI_2);
        let pin = make(app, json!({"kind": "hinge", "a": hung, "at": [0.3, 0.3], "strength": 1.0}));
        step(app, 200);
        assert!(
            sleeping(app, b.rod) && sleeping(app, rod2) && sleeping(app, hung),
            "{rig:?}: {:?}",
            [b.rod, rod2, hung].map(|x| sleeping(app, x))
        );
        let version = app.world.store_version::<Stress>();
        let before: Vec<Stress> = [b.weld, gauge, pin].iter().map(|c| stress_of(app, *c).unwrap()).collect();
        step(app, 600);
        assert_eq!(app.world.store_version::<Stress>(), version, "{rig:?}: the store was written at rest");
        let after: Vec<Stress> = [b.weld, gauge, pin].iter().map(|c| stress_of(app, *c).unwrap()).collect();
        assert_eq!(before, after);
        near("the load it went to sleep with", after[0].load.force, b.force, 0.01);
        near("the gauge", after[1].load.torque, b.torque, 0.02);
        near("the hinge", after[2].load.force, b.force, 0.01);
        assert!(!load(app, b.weld).2, "not solved: asleep");
        // Asked to break, asleep: it does, in the next tick, and the rod wakes and falls.
        let before = app.state_hash_hex();
        call(app, "joint.break", json!({"joint": gauge}));
        assert_ne!(app.state_hash_hex(), before);
        assert!(sleeping(app, rod2));
        step(app, 1);
        assert!(!alive(app, gauge) && heard.borrow().len() == 2);
        step(app, 10);
        assert!(pos(app, rod2)[1] < 0.1 - 1e-4 && sleeping(app, b.rod), "{rig:?}");
    }
}

/// Connectors that break in one tick break the most overloaded first: that is the order of
/// the signals and of the effects, whatever order they were made in. And the effect is as
/// strong as the load was over: 0.7 at the limit, 1 from twice the limit.
#[test]
fn the_most_overloaded_breaks_first_and_loudest() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let heard = ear(app);
    let (force, torque) = (ROD_11_KG * 0.981, ROD_11_KG * 0.981 * HALF);
    let mut welds = Vec::new();
    for (i, over) in [1.2f32, 3.0, 1.5, 1.05].into_iter().enumerate() {
        let y = 0.1 + 0.05 * i as f32;
        let (post, rod) = beam_parts(app, y, 1);
        let stress = json!({"break_force": 10.0 * force, "break_torque": torque / over});
        welds.push((make(app, json!({"kind": "weld", "a": post, "b": rod, "at": seam(y), "stress": stress})), over));
    }
    step(app, QUIET_TICKS as u64 + 1);
    // Three times over counts double: alone in the first counted tick.
    let said: Vec<Entity> = heard.borrow().iter().step_by(2).map(|h| ent(&h.2["joint"])).collect();
    assert_eq!(said, [welds[1].0]);
    step(app, 1);
    let said: Vec<Entity> = heard.borrow().iter().step_by(2).map(|h| ent(&h.2["joint"])).collect();
    assert_eq!(said, [welds[1].0, welds[2].0, welds[0].0, welds[3].0], "3 times over, then 1.5, 1.2, 1.05");
    let fx = break_effects(app);
    let strengths: Vec<(Value, f32)> = fx.iter().map(|x| (x.3.clone(), x.2)).collect();
    for ((weld, over), (of, strength)) in [welds[1], welds[2], welds[0], welds[3]].iter().zip(&strengths) {
        assert_eq!(of, &json!(weld));
        let expected = BREAK_STRENGTH + (1.0 - BREAK_STRENGTH) * (over - 1.0).clamp(0.0, 1.0);
        assert!((strength - expected).abs() < 0.01, "{over} times over: strength {strength}, expected {expected}");
    }
}

// ------------------------------------------------------------------------------------ each kind

/// The first tick in which a break is heard, stepping at most `max` ticks.
fn first_break(app: &mut App, heard: &Heard, max: u64) -> Option<u64> {
    let before = heard.borrow().len();
    for _ in 0..max {
        step(app, 1);
        if heard.borrow().len() > before {
            return Some(app.world.tick);
        }
    }
    None
}

/// A hinge that breaks lets its part go and keeps its pin with its limits. Nothing takes the
/// part back, in the tick of the break (its hole is still on the pin) or later; the next part
/// put on the pin is held by the same limits, counted anew.
#[test]
fn a_hinge_that_breaks_keeps_its_pin_and_its_limits() {
    for rig in RIGS {
        let mut e = engine(rig);
        let app = &mut e.app;
        let heard = ear(app);
        let down = -std::f32::consts::FRAC_PI_2;
        let rod = spawn_turned(app, "rod_11", [0.0, 0.25], 1, down);
        let weight = ROD_11_KG * rig.g();
        let pin = make(app, json!({"kind": "hinge", "a": rod, "at": [0.0, 0.3], "strength": 0.9 * weight}));
        keep_awake(app, rod);
        let pin_at = pos(app, pin);
        let breaks_at = (QUIET_TICKS + DEFAULT_HOLD) as u64;
        assert_eq!(first_break(app, &heard, 12), Some(breaks_at), "{rig:?}");
        // In the tick of the break the rod has hardly moved: its hole is on the pin, and the
        // pin holds nothing.
        assert!(dist(pos(app, rod), [0.0, 0.25]) < 1e-3);
        let i = info(app, pin);
        assert!(alive(app, pin) && i["b"].is_null() && i["joint"].is_null() && i["kind"] == "hinge", "{i}");
        let s = stress_of(app, pin).unwrap();
        assert_eq!((s.break_force, s.break_torque, s.over, s.joint), (Some(0.9 * weight), None, 0, None), "its limits stay");
        {
            // The board is no body: the part is the one that is told.
            let h = heard.borrow();
            assert_eq!((h.len(), h[0].1), (1, rod), "{h:?}");
            let d = &h[0].2;
            assert_eq!((&d["joint"], &d["kind"], &d["a"], &d["b"]), (&json!(pin), &json!("hinge"), &Value::Null, &json!(rod)), "{d}");
            assert!(dist([f(&d["pos"][0]), f(&d["pos"][1])], [0.0, 0.3]) < 1e-4, "{d}");
            near("the force it broke at", f(&d["force"]), weight, 0.02);
        }
        let fx = break_effects(app);
        assert_eq!((fx.len(), fx[0].1.as_str(), &fx[0].3), (1, "break_hinge", &json!(pin)));
        for _ in 0..40 {
            step(app, 1);
            assert!(info(app, pin)["b"].is_null(), "{rig:?}: the pin took a part back");
        }
        assert_eq!(pos(app, pin), pin_at, "the pin stays where it is");
        assert!(pos(app, rod)[1] < 0.25 - 0.05 && heard.borrow().len() == 1, "the rod fell away");
        // The next part, a layer in front and then put on the pin.
        let next = spawn_turned(app, "rod_11", [0.0, 0.25], 2, down);
        let on = call(app, "build.snap", json!({"entity": next, "delta": -1}));
        assert_eq!(on["locked"], json!([pin]), "{on}");
        keep_awake(app, next);
        let t0 = app.world.tick;
        assert_eq!(first_break(app, &heard, 12).map(|t| t - t0), Some(breaks_at), "{rig:?}: counted anew, quiet ticks first");
        assert_eq!(heard.borrow()[1].1, next);
        // And with limits over its weight it stays.
        call(app, "joint.set", json!({"joint": pin, "strength": 1.1 * weight}));
        step(app, 40);
        let third = spawn_turned(app, "rod_11", [0.0, 0.25], 2, down);
        let on = call(app, "build.snap", json!({"entity": third, "delta": -1}));
        assert_eq!(on["locked"], json!([pin]), "{on}");
        keep_awake(app, third);
        step(app, 120);
        assert!(heard.borrow().len() == 2 && info(app, pin)["b"] == json!(third), "{rig:?}");
        near("what the pin carries", stress_of(app, pin).unwrap().load.force, weight, 0.02);
    }
}

/// A spring breaks by the force along it and a slide by what its rail carries. A spring plays
/// `break_spring`; a slide, for which the table has no effect of its own, the common `break`.
#[test]
fn a_spring_and_a_slide_break_by_force() {
    for rig in RIGS {
        for (factor, breaks) in [(0.5f32, true), (2.5, false)] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let weight = spawn(app, "weight", [0.0, 0.1], 1);
            let m = mass(app, weight);
            let w = m * rig.g();
            // 5 mm of stretch under the weight, damped to 0.3 of critical: it overshoots to
            // 1.37 times the weight and comes to rest at it.
            let k = w / 0.005;
            let c = 2.0 * 0.3 * (k * m).sqrt();
            let p = json!({"kind": "spring", "a": weight, "at": [0.0, 0.106], "at_b": [0.0, 0.2], "stiffness": k, "damping": c, "strength": factor * w});
            let spring = make(app, p);
            keep_awake(app, weight);
            let s = stress_of(app, spring).unwrap();
            assert_eq!((s.break_force, s.break_torque), (Some(factor * w), None), "a spring's strength is a force");
            if breaks {
                let tick = first_break(app, &heard, 60).unwrap_or_else(|| panic!("{rig:?}: the spring holds"));
                let h = heard.borrow();
                assert_eq!((h.len(), h[0].1, &h[0].2["kind"], &h[0].2["b"]), (1, weight, &json!("spring"), &Value::Null), "{h:?}");
                let force = f(&h[0].2["force"]);
                assert!(force > 0.5 * w && force < 1.4 * w, "{rig:?}: it broke at {force} N of a weight of {w} N");
                assert!(!alive(app, spring));
                let fx = break_effects(app);
                assert_eq!((fx.len(), fx[0].1.as_str()), (1, "break_spring"));
                eprintln!("SPRING {rig:?}: half the weight as its strength: broke in tick {tick} at {:.2} of the weight", force / w);
            } else {
                step(app, 360);
                assert!(heard.borrow().is_empty() && alive(app, spring));
                let s = stress_of(app, spring).unwrap();
                near("the spring carries the weight", s.load.force, w, 0.02);
                assert!(s.peak.force > 1.2 * w && s.peak.force < 1.6 * w && s.load.torque == 0.0, "{rig:?}: {s:?}");
                eprintln!("SPRING {rig:?}: peak {:.3} of the weight, at rest {:.3}", s.peak.force / w, s.load.force / w);
            }
        }
        for (factor, breaks) in [(0.9f32, true), (1.1, false)] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let block = spawn(app, "block", [0.3, 0.1], 1);
            let w = mass(app, block) * rig.g();
            let p = json!({"kind": "slide", "a": block, "at": [0.3, 0.1], "axis": [1, 0], "travel": [-0.02, 0.02], "strength": factor * w});
            let slide = make(app, p);
            keep_awake(app, block);
            let s = stress_of(app, slide).unwrap();
            assert_eq!((s.break_force, s.break_torque), (Some(factor * w), Some(factor * w * SLIDE_ARM)));
            if breaks {
                assert_eq!(first_break(app, &heard, 12), Some((QUIET_TICKS + DEFAULT_HOLD) as u64), "{rig:?}");
                let h = heard.borrow();
                assert_eq!((h.len(), h[0].1, &h[0].2["kind"]), (1, block, &json!("slide")), "{h:?}");
                near("the weight on the rail", f(&h[0].2["force"]), w, 0.02);
                assert_eq!(break_effects(app)[0].1, "break", "no break_slide in the table: the common one");
            } else {
                step(app, 120);
                assert!(heard.borrow().is_empty() && alive(app, slide), "{rig:?}");
                near("the weight on the rail", stress_of(app, slide).unwrap().load.force, w, 0.02);
            }
        }
    }
}

/// A rope does not break. Limits on one are refused by `joint.make`, `joint.set` and
/// `joint.break`, each with where its tension is read; `joint.info` reads the tension; and a
/// Stress written on a rope by hand is never read.
#[test]
fn a_rope_takes_no_limits_and_shows_its_tension() {
    let rig = Rig::Workshop;
    let mut e = engine(rig);
    let app = &mut e.app;
    let heard = ear(app);
    let weight = spawn(app, "weight", [0.0, 0.1], 1);
    let rope_of = |limits: Value| {
        let mut p = json!({"kind": "rope", "a": weight, "at": [0.0, 0.106], "at_b": [0.0, 0.2]});
        for (k, v) in limits.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    };
    for limits in [json!({"strength": 1.0}), json!({"stress": {"break_force": 1.0}}), json!({"stress": {}})] {
        let err = refused(app, "joint.make", rope_of(limits), codes::INVALID_PARAMS);
        assert!(err.message.contains("a rope does not break"), "{err:?}");
        assert!(err.data["hint"].as_str().unwrap().contains("joint.info reads a rope's tension"), "{err:?}");
    }
    assert_eq!(call(app, "joint.list", json!({}))["count"], 0, "nothing was made");
    let rope = make(app, rope_of(json!({})));
    let stretch = app.world.get::<gravivarg::connect::Cable>(rope).unwrap().segments[0];
    for of in [rope, stretch] {
        for p in [
            json!({"joint": of, "strength": 1.0}),
            json!({"joint": of, "stress": {"break_force": 1.0}}),
            json!({"joint": of, "stress": {}}),
            json!({"joint": of, "stress": null}),
        ] {
            let err = refused(app, "joint.set", p, codes::BAD_STATE);
            assert!(err.message.contains("does not break"), "{err:?}");
            assert!(err.data["hint"].as_str().unwrap().contains("tension"), "{err:?}");
        }
        let err = refused(app, "joint.break", json!({"joint": of}), codes::BAD_STATE);
        assert!(err.message.contains("a rope does not break"), "{err:?}");
        refused(app, "joint.set", json!({"joint": of, "reset_peak": true}), codes::BAD_STATE);
    }
    step(app, 240);
    let i = info(app, rope);
    near("the rope's tension", f(&i["load"]["magnitude"]), mass(app, weight) * rig.g(), 0.03);
    assert!(i.get("stress").is_none(), "{i}");
    // By hand, with a limit a thousand times under its tension: it is a component like any
    // other, and nothing reads it.
    call(app, "entity.set", json!({"entity": rope, "components": {"joint.Stress": {"break_force": 1e-5, "quiet": 0}}}));
    call(app, "physics.apply_impulse", json!({"entity": weight, "impulse": [1e-6, 0.0]}));
    let written = stress_of(app, rope).unwrap();
    step(app, 120);
    assert!(alive(app, rope) && heard.borrow().is_empty());
    assert_eq!(stress_of(app, rope).unwrap(), written, "never read, never counted");
}

// ------------------------------------------------------------------------------------ the API

/// Principle 5 of ADR 0009 for a method called between ticks: what it wrote is state. From
/// here: snapshot, `ticks` ticks; restored, the same ticks give the same hash after each and
/// the same `joint_broke`. Returns the hashes and how many signals there were.
fn same_after_a_restore(app: &mut App, heard: &Heard, ticks: u64) -> (Vec<String>, usize) {
    let image = app.snapshot().unwrap();
    let run = |app: &mut App| {
        heard.borrow_mut().clear();
        let hashes: Vec<String> = (0..ticks)
            .map(|_| {
                step(app, 1);
                app.state_hash_hex()
            })
            .collect();
        (hashes, heard.borrow().clone())
    };
    let first = run(app);
    app.restore(&image).unwrap();
    let again = run(app);
    assert_eq!(first.0, again.0, "the hashes after a restore");
    assert_eq!(first.1, again.1, "the signals after a restore");
    (first.0, first.1.len())
}

/// Every method of this part, called between ticks, then: snapshot, step, hash; restore,
/// step, the same hash. What each of them leaves is checked on the way: limits a tenth under
/// the load on a connector that had none break it in tick 6 (four quiet ticks, then `hold`),
/// half the load as its strength in tick 5 (twice over counts double), `joint.set` on a
/// connector that has a Stress two ticks later, `joint.break` in the next tick; `stress: null`
/// and limits over the load break nothing.
#[test]
fn what_the_methods_write_between_ticks_is_state() {
    for rig in RIGS {
        let (force, torque) = (ROD_11_KG * rig.g(), ROD_11_KG * rig.g() * HALF);
        let under = json!({"break_force": 0.9 * force, "break_torque": 0.9 * torque});
        let over = tenth_over(force, torque);
        // (what is called once the beam is made and has run 30 ticks, the break's tick from
        // then or none, and the beam's own limits)
        let cases: [(&str, Value, Value, Option<u64>); 9] = [
            ("joint.make strength", json!({"strength": 0.5 * force}), Value::Null, None),
            (
                "joint.make stress",
                json!({"stress": {"break_force": 0.9 * force, "hold": 5, "quiet": 1, "effect": "break"}}),
                Value::Null,
                None,
            ),
            ("joint.set strength", json!({}), json!({"strength": 0.5 * force}), Some(5)),
            ("joint.set stress, the first", json!({}), json!({"stress": under}), Some(6)),
            ("joint.set stress, lowered", json!({"stress": over}), json!({"stress": under}), Some(2)),
            ("joint.set stress, hold 7", json!({"stress": over}), json!({"stress": {"break_torque": 0.9 * torque, "hold": 7}}), Some(7)),
            ("joint.set stress: null", json!({"stress": over}), json!({"stress": null}), None),
            ("joint.set reset_peak", json!({"stress": over}), json!({"reset_peak": true}), None),
            ("joint.break", json!({}), Value::Null, Some(1)),
        ];
        for (name, made_with, then, breaks) in cases {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let b = beam(app, rig, 0.1, made_with.clone());
            keep_awake(app, b.rod);
            if name.starts_with("joint.make") {
                // Made, not yet stepped.
                let (_, said) = same_after_a_restore(app, &heard, 20);
                let tick = heard.borrow().first().map(|h| h.0);
                // Twice over its strength counts double: one tick after the four quiet ones.
                // A tenth over, with one quiet tick and a hold of five: tick 6.
                let expected = if name.ends_with("strength") { 5 } else { 1 + 5 };
                assert_eq!((said, tick), (2, Some(expected)), "{rig:?} {name}");
                continue;
            }
            step(app, 30);
            assert!(heard.borrow().is_empty());
            let before = app.state_hash_hex();
            let reply = if name == "joint.break" {
                call(app, "joint.break", json!({"joint": b.weld}))
            } else {
                let mut p = then.clone();
                p["joint"] = json!(b.weld);
                call(app, "joint.set", p)
            };
            assert_ne!(app.state_hash_hex(), before, "{rig:?} {name}: it wrote nothing ({reply})");
            match name {
                "joint.break" => {
                    assert_eq!((&reply["over"], &reply["hold"], &reply["kind"]), (&json!(2), &json!(2), &json!("weld")), "{reply}")
                }
                "joint.set stress: null" => assert!(reply["stress"].is_null() && stress_of(app, b.weld).is_none(), "{reply}"),
                "joint.set reset_peak" => {
                    assert_eq!(reply["stress"]["peak"], json!({"force": 0.0, "torque": 0.0}), "{reply}");
                    near("its load stays", f(&reply["stress"]["load"]["force"]), force, 0.01);
                }
                _ => assert_eq!((&reply["connector"], &reply["stress"]["over"]), (&json!(b.weld), &json!(0)), "{reply}"),
            }
            let t0 = app.world.tick;
            let (_, said) = same_after_a_restore(app, &heard, 20);
            let tick = heard.borrow().first().map(|h| h.0 - t0);
            assert_eq!((said, tick), (if breaks.is_some() { 2 } else { 0 }, breaks), "{rig:?} {name}");
            assert_eq!(alive(app, b.weld), breaks.is_none(), "{rig:?} {name}");
            if name == "joint.set reset_peak" {
                near("the peak starts from the load", stress_of(app, b.weld).unwrap().peak.force, force, 0.01);
            }
        }
        // A hinge: `joint.break` frees the part, in the next tick; and the same of `joint.set`.
        for method in ["joint.break", "joint.set"] {
            let mut e = engine(rig);
            let app = &mut e.app;
            let heard = ear(app);
            let rod = spawn_turned(app, "rod_11", [0.0, 0.25], 1, -std::f32::consts::FRAC_PI_2);
            let pin = make(app, json!({"kind": "hinge", "a": rod, "at": [0.0, 0.3]}));
            keep_awake(app, rod);
            step(app, 30);
            // The lock joint of a pin answers as the pin.
            let lock = ent(&info(app, pin)["joint"]);
            let (reply, expected) = if method == "joint.break" {
                (call(app, method, json!({"joint": lock})), 1)
            } else {
                (call(app, method, json!({"joint": lock, "strength": 0.9 * force})), 6)
            };
            assert_eq!((&reply["connector"], &reply["kind"]), (&json!(pin), &json!("hinge")), "{reply}");
            let t0 = app.world.tick;
            let (_, said) = same_after_a_restore(app, &heard, 20);
            assert_eq!((said, heard.borrow()[0].0 - t0), (1, expected), "{rig:?} {method} on a hinge");
            assert!(alive(app, pin) && info(app, pin)["b"].is_null());
        }
    }
}

// ------------------------------------------------------------------------------------ hostile input

/// A write of `joint.Stress` that is refused: the code, a message that names the field, and
/// the state as it was.
#[track_caller]
fn bad_stress(app: &mut App, on: Entity, value: Value, names: &str) {
    let before = app.state_hash_hex();
    let p = json!({"entity": on, "components": {"joint.Stress": value}});
    let e = app.call("entity.set", p.clone()).expect_err(&format!("entity.set {p} should be refused"));
    assert_eq!(e.code, codes::INVALID_PARAMS, "{p}: {e:?}");
    assert!(e.message.contains(names), "{p}: the message does not name {names:?}: {}", e.message);
    assert_eq!(app.state_hash_hex(), before, "{p}: a refusal changed the state");
}

/// Every field of a Stress is checked when it is read, whoever writes it: a limit that is no
/// number would never be reached, one that is zero would break at rest, a count past its
/// range would never end. The ends of every range are taken; and a Stress on something that
/// is no connector is a component nothing reads.
#[test]
fn a_stress_out_of_its_ranges_is_refused_and_the_ends_are_taken() {
    let rig = Rig::Workshop;
    let mut e = engine(rig);
    let app = &mut e.app;
    let heard = ear(app);
    let b = beam(app, rig, 0.1, json!({"strength": 1.0}));
    keep_awake(app, b.rod);
    step(app, 10);
    let long = "x".repeat(65);
    let cases: Vec<(Value, &str)> = vec![
        (json!({"break_force": 0.0}), "break_force"),
        (json!({"break_force": -1.0}), "break_force"),
        (json!({"break_force": 1e-10}), "break_force"),
        (json!({"break_force": 1.1e6}), "break_force"),
        (json!({"break_force": 1e39}), "break_force"),
        (json!({"break_force": "strong"}), "expected f32"),
        (json!({"break_torque": 0.0}), "break_torque"),
        (json!({"break_torque": -0.5}), "break_torque"),
        (json!({"break_torque": 1e39}), "break_torque"),
        (json!({"yield_torque": 0.0}), "yield_torque"),
        (json!({"yield_torque": -3.0}), "yield_torque"),
        (json!({"bend_rate": -0.1}), "bend_rate"),
        (json!({"bend_rate": MAX_BEND_RATE + 0.5}), "bend_rate"),
        (json!({"bend_rate": 30.0}), "bend_rate"),
        (json!({"bend_rate": null}), "expected f32"),
        (json!({"max_bend": 0.0}), "max_bend"),
        (json!({"max_bend": 7.0}), "max_bend"),
        (json!({"bent": 7.0}), "bent"),
        (json!({"bent": -7.0}), "bent"),
        (json!({"hold": 0}), "hold"),
        (json!({"hold": 601}), "hold"),
        (json!({"hold": -1}), "expected u16"),
        (json!({"hold": 1.5}), "expected u16"),
        (json!({"hold": 70000}), "expected u16"),
        (json!({"quiet": 601}), "quiet"),
        (json!({"quiet": -1}), "expected u16"),
        (json!({"over": 601}), "over"),
        (json!({"effect": ""}), "effect"),
        (json!({"effect": long}), "effect"),
        (json!({"effect": 3}), "expected"),
        (json!({"load": {"force": -1.0}}), "force"),
        (json!({"load": {"force": 1e13}}), "force"),
        (json!({"load": {"torque": -1.0}}), "torque"),
        (json!({"peak": {"torque": 1e39}}), "torque"),
        (json!({"peak": {"force": 1.0, "size": 2.0}}), "size"),
        (json!({"joint": "nobody"}), ""),
        (json!({"strength": 1.0}), "strength"),
        (json!("strong"), "expected"),
    ];
    for (value, names) in &cases {
        bad_stress(app, b.weld, value.clone(), names);
    }
    // The same through a JSON pointer.
    let before = app.state_hash_hex();
    for (pointer, value) in [("/hold", json!(0)), ("/break_force", json!(-1.0)), ("/quiet", json!(601)), ("/load/force", json!(-1.0))] {
        let p = json!({"entity": b.weld, "component": "joint.Stress", "pointer": pointer, "value": value});
        let err = app.call("entity.patch", p.clone()).expect_err(&format!("entity.patch {p} should be refused"));
        assert_eq!(err.code, codes::INVALID_PARAMS, "{p}: {err:?}");
    }
    assert_eq!(app.state_hash_hex(), before);
    // And from a script: what is no number in Luau is no number here.
    let code = format!("gv.set('{}', 'joint.Stress', {{break_force = 0/0, break_torque = 1/0, hold = 2}})", b.weld);
    let said = app.call("script.eval", json!({"code": code}));
    let s = stress_of(app, b.weld).unwrap();
    assert!(s.break_force.is_none_or(f32::is_finite) && s.break_torque.is_none_or(f32::is_finite), "{said:?}: {s:?}");
    step(app, 5);
    assert!(alive(app, b.weld) && heard.borrow().is_empty(), "nothing of this broke it: {:?}", stress_of(app, b.weld));

    // The ends of the ranges: all of them at once, on a beam of its own (under the first: its
    // rod will fall).
    let b2 = beam(app, rig, -0.1, json!({}));
    keep_awake(app, b2.rod);
    let ends = json!({
        "break_force": 1e-9, "break_torque": 1e6, "yield_torque": 1e6, "bend_rate": MAX_BEND_RATE, "max_bend": std::f32::consts::TAU, "bent": -std::f32::consts::TAU,
        "hold": 600, "quiet": 600, "over": 0, "effect": "x".repeat(64), "load": {"force": 1e12, "torque": 1e12}, "peak": {"force": 0.0, "torque": 0.0},
    });
    call(app, "entity.set", json!({"entity": b2.weld, "components": {"joint.Stress": ends}}));
    step(app, 30);
    let s = stress_of(app, b2.weld).unwrap();
    assert_eq!((s.quiet, s.over, s.hold), (570, 0, 600), "600 quiet ticks are 600 quiet ticks: {s:?}");
    near("what it reads meanwhile", s.load.force, b2.force, 0.01);
    assert!(alive(app, b2.weld) && heard.borrow().is_empty());
    // A count at `hold` is what `joint.break` writes: it goes in the next tick, with an
    // effect nobody knows (which plays nothing and is counted as unknown).
    call(app, "entity.patch", json!({"entity": b2.weld, "component": "joint.Stress", "pointer": "/over", "value": 600}));
    step(app, 1);
    assert!(!alive(app, b2.weld) && heard.borrow().len() == 2);
    let fx = break_effects(app);
    assert_eq!((fx.len(), fx[0].1.as_str()), (1, "x".repeat(64).as_str()));

    // On something that is no connector (a rod, a fixed post) and on a pin without a part.
    let hung = spawn_turned(app, "rod_11", [0.3, 0.25], 1, -std::f32::consts::FRAC_PI_2);
    let pin = make(app, json!({"kind": "hinge", "a": hung, "at": [0.3, 0.3]}));
    call(app, "build.snap", json!({"entity": hung, "delta": 1}));
    assert!(info(app, pin)["b"].is_null());
    let lone = stress_of(app, b.weld).unwrap();
    for on in [b2.rod, b.post] {
        call(app, "entity.set", json!({"entity": on, "components": {"joint.Stress": {"break_force": 1e-9, "over": 600, "quiet": 0}}}));
    }
    call(app, "entity.set", json!({"entity": pin, "components": {"joint.Stress": {"break_force": 1e-9, "over": 2, "quiet": 0}}}));
    let said = heard.borrow().len();
    step(app, 30);
    assert_eq!(heard.borrow().len(), said, "a Stress on what is no connector breaks nothing: {:?}", heard.borrow());
    assert!(alive(app, b2.rod) && alive(app, b.post) && alive(app, pin) && alive(app, b.weld));
    assert_eq!(stress_of(app, b2.rod).unwrap().over, 600, "and nothing writes it");
    assert_eq!(stress_of(app, pin).unwrap().over, 2, "a pin that holds nothing has nothing to break");
    near("the first beam meanwhile", stress_of(app, b.weld).unwrap().load.force, lone.load.force, 0.01);
}

/// What `joint.make`, `joint.set` and `joint.break` refuse, each with a hint and the state as
/// it was: both forms of the limits at once, numbers out of range, a torque limit for a kind
/// judged by force, what is no connector, a pin that holds nothing, nothing to set.
#[test]
fn the_methods_refuse_what_they_cannot_do_with_a_hint() {
    let rig = Rig::Workshop;
    let mut e = engine(rig);
    let app = &mut e.app;
    let (post, rod) = beam_parts(app, 0.1, 1);
    let weld_of = |limits: Value| {
        let mut p = json!({"kind": "weld", "a": post, "b": rod, "at": seam(0.1)});
        for (k, v) in limits.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    };
    // joint.make: checked before anything is made.
    for (limits, says) in [
        (json!({"strength": 1.0, "stress": {"break_force": 1.0}}), "both state the limits"),
        (json!({"strength": 0.0}), "strength must be"),
        (json!({"strength": -1.0}), "strength must be"),
        (json!({"strength": 1e-7}), "strength must be"),
        (json!({"strength": 1e7}), "strength must be"),
        (json!({"strength": 1e39}), "strength must be"),
        (json!({"stress": {"break_force": 0.0}}), "break_force"),
        (json!({"stress": {"break_torque": -1.0}}), "break_torque"),
        (json!({"stress": {"break_force": 1e39}}), "break_force"),
        (json!({"stress": {"hold": 0}}), "hold"),
        (json!({"stress": {"hold": 601}}), "hold"),
        (json!({"stress": {"quiet": 601}}), "quiet"),
        (json!({"stress": {"effect": ""}}), "effect"),
        (json!({"stress": {"effect": "x".repeat(65)}}), "effect"),
    ] {
        let err = refused(app, "joint.make", weld_of(limits), codes::INVALID_PARAMS);
        assert!(err.message.contains(says), "{err:?}");
    }
    // A field nobody knows, a number that is none: refused by the parameters' own types.
    for limits in [json!({"stress": {"yield": 1.0}}), json!({"stress": {"hold": 1.5}}), json!({"strength": "much"}), json!({"stress": 3})] {
        let before = app.state_hash_hex();
        let err = app.call("joint.make", weld_of(limits.clone())).expect_err("refused");
        assert_eq!((err.code, app.state_hash_hex()), (codes::INVALID_PARAMS, before), "{limits}: {err:?}");
    }
    // A hinge and a spring are judged by force only, and say why.
    let hung = spawn_turned(app, "rod_11", [0.3, 0.25], 1, -std::f32::consts::FRAC_PI_2);
    let err = refused(
        app,
        "joint.make",
        json!({"kind": "hinge", "a": hung, "at": [0.3, 0.3], "stress": {"break_force": 1.0, "break_torque": 1.0}}),
        codes::INVALID_PARAMS,
    );
    assert!(
        err.message.contains("break_torque is refused for a hinge") && err.message.contains("a parked motor holds whatever torque"),
        "{err:?}"
    );
    let weight = spawn(app, "weight", [0.5, 0.1], 1);
    let spring =
        json!({"kind": "spring", "a": weight, "at": [0.5, 0.106], "at_b": [0.5, 0.2], "stiffness": 20.0, "stress": {"break_torque": 1.0}});
    let err = refused(app, "joint.make", spring, codes::INVALID_PARAMS);
    assert!(err.message.contains("break_torque is refused for a spring"), "{err:?}");
    assert_eq!(call(app, "joint.list", json!({}))["count"], 0, "nothing was made");

    // joint.set.
    let weld = make(app, weld_of(json!({})));
    let pin = make(app, json!({"kind": "hinge", "a": hung, "at": [0.3, 0.3]}));
    let taken = spawn_turned(app, "rod_11", [0.6, 0.25], 1, -std::f32::consts::FRAC_PI_2);
    let bare = make(app, json!({"kind": "hinge", "a": taken, "at": [0.6, 0.3]}));
    call(app, "build.snap", json!({"entity": taken, "delta": 1}));
    let raw = ent(&call(
        app,
        "entity.spawn",
        json!({"components": {"physics.Joint": {"a": post, "b": weight, "kind": {"rope": {"length": 0.9}}}}}),
    )["entity"]);
    step(app, 2);
    let gone = spawn(app, "block", [0.8, 0.1], 1);
    call(app, "build.delete", json!({"entity": gone}));
    for (p, code, says) in [
        (json!({"joint": gone, "strength": 1.0}), codes::NOT_FOUND, ""),
        (json!({"joint": rod, "strength": 1.0}), codes::BAD_STATE, "is not a connector"),
        (json!({"joint": raw, "strength": 1.0}), codes::BAD_STATE, "raw joint, not a connector"),
        (json!({"joint": weld}), codes::INVALID_PARAMS, "nothing to set"),
        (json!({"joint": weld, "reset_peak": true}), codes::BAD_STATE, "has no Stress"),
        (json!({"joint": weld, "strength": 1.0, "stress": {}}), codes::INVALID_PARAMS, "both state the limits"),
        (json!({"joint": weld, "strength": 1.0, "stress": null}), codes::INVALID_PARAMS, "takes them away"),
        (json!({"joint": weld, "strength": 0.0}), codes::INVALID_PARAMS, "strength must be"),
        (json!({"joint": weld, "stress": {"break_force": -2.0}}), codes::INVALID_PARAMS, "break_force"),
        (json!({"joint": weld, "stress": {"hold": 0}}), codes::INVALID_PARAMS, "hold"),
        (json!({"joint": pin, "stress": {"break_torque": 1.0}}), codes::INVALID_PARAMS, "break_torque is refused for a hinge"),
    ] {
        let err = refused(app, "joint.set", p, code);
        assert!(err.message.contains(says), "{err:?}");
    }
    // A pin that holds nothing takes limits (for the part that comes), and has nothing to break.
    let r = call(app, "joint.set", json!({"joint": bare, "strength": 0.5}));
    assert_eq!(
        (&r["kind"], &r["stress"]["break_force"], &r["stress"]["break_torque"]),
        (&json!("hinge"), &json!(0.5), &Value::Null),
        "{r}"
    );
    // joint.break.
    for (p, code, says) in [
        (json!({"joint": gone}), codes::NOT_FOUND, ""),
        (json!({"joint": rod}), codes::BAD_STATE, "is not a connector"),
        (json!({"joint": raw}), codes::BAD_STATE, "raw joint, not a connector"),
        (json!({"joint": bare}), codes::BAD_STATE, "holds nothing"),
    ] {
        let err = refused(app, "joint.break", p, code);
        assert!(err.message.contains(says), "{err:?}");
    }
    let before = app.state_hash_hex();
    let err = app.call("joint.break", json!({"joint": weld, "now": true})).expect_err("an unknown field");
    assert_eq!((err.code, app.state_hash_hex()), (codes::INVALID_PARAMS, before), "{err:?}");
    // A hand's grip is the hand's (hands work on layer 0).
    let (post0, rod0) = beam_parts(app, 0.5, 0);
    make(app, json!({"kind": "weld", "a": post0, "b": rod0, "at": seam(0.5)}));
    pick(app, rod0);
    let grip = ent(&call(app, "hand.state", json!({"player": 1}))["hands"][0]["grip"]["joint"]);
    for m in ["joint.set", "joint.break"] {
        let p = if m == "joint.set" { json!({"joint": grip, "strength": 1.0}) } else { json!({"joint": grip}) };
        let err = refused(app, m, p, codes::BAD_STATE);
        assert!(err.message.contains("grip joint, not a connector") && err.data["hint"].as_str().unwrap().contains("hand.grab"), "{err:?}");
    }
    step(app, 5);
    assert!(alive(app, weld) && alive(app, pin));
}

// ------------------------------------------------------------------------------------ scripts

/// On a body: counts the breaks it is told of, and keeps the last one and its tick.
const COUNTER: &str = r#"
function on_joint_broke(self, data)
	self.vars.count = (self.vars.count or 0) + 1
	self.vars.tick = gv.tick()
	self.vars.last = data
end
"#;

/// At its `vars.wait`-th tick from now (0: the next one) it breaks `vars.joint`, from inside
/// the tick (`on_tick` runs in the Tick stage, before `joint.stress`). What came of it stays
/// in its vars.
const BREAKER: &str = r#"
function on_tick(self, dt)
	local wait = self.vars.wait
	if wait == nil then return end
	if wait > 0 then
		self.vars.wait = wait - 1
		return
	end
	self.vars.wait = nil
	local result, err = gv.try_call("joint.break", { joint = self.vars.joint })
	self.vars.ok = err == nil
	if err ~= nil then self.vars.error = err.message end
	self.vars.result = result
	self.vars.ran = gv.tick()
end
"#;

/// An engine with the package of the scripts above.
fn scripted(rig: Rig, name: &str) -> gv_engine::Engine {
    let root = tmp(name);
    package(&root, "stresstest", &[("scripts/counter.lua", COUNTER.into()), ("scripts/breaker.lua", BREAKER.into())]);
    engine_over(rig, &[&root])
}

fn counts(app: &mut App, body: Entity) {
    call(app, "entity.set", json!({"entity": body, "components": {"script.Script": {"src": "stresstest:/scripts/counter.lua"}}}));
}

/// The vars of a script that has not failed.
fn vars(app: &mut App, e: Entity) -> Value {
    let s = component(app, e, "script.Script");
    assert_eq!((&s["enabled"], &s["error"]), (&json!(true), &Value::Null), "the script of {e} failed: {s}");
    s["vars"].clone()
}

/// A script on a body counts `joint_broke`: the rod of a beam with a short rod welded to its
/// end is told of both welds when both break, the post and the short rod of one each; the
/// data are the break's.
#[test]
fn a_script_on_a_body_counts_the_breaks_it_is_told_of() {
    for rig in RIGS {
        let mut e = scripted(rig, &format!("counts_{rig:?}"));
        let app = &mut e.app;
        let heard = ear(app);
        let (post, rod) = beam_parts(app, 0.1, 1);
        let tip = spawn(app, "rod_5", [2.0 * HALF + HALF_5 + 0.0005, 0.1], 1);
        for body in [post, rod, tip] {
            counts(app, body);
        }
        // The short rod's weld holds half its weight (twice over: it goes first, in tick 5),
        // the rod's a tenth less than the rod alone weighs (tick 6).
        let first =
            make(app, json!({"kind": "weld", "a": post, "b": rod, "at": seam(0.1), "stress": {"break_force": 0.9 * ROD_11_KG * rig.g()}}));
        let second = make(
            app,
            json!({"kind": "weld", "a": rod, "b": tip, "at": [2.0 * HALF, 0.1], "stress": {"break_force": 0.5 * ROD_5_KG * rig.g()}}),
        );
        keep_awake(app, rod);
        step(app, 12);
        assert!(!alive(app, first) && !alive(app, second), "{rig:?}: {:?}", heard.borrow());
        assert_eq!(heard.borrow().iter().map(|h| h.0).collect::<Vec<_>>(), [5, 5, 6, 6], "{rig:?}");
        let told: Vec<(Entity, Entity)> = heard.borrow().iter().map(|h| (h.1, ent(&h.2["joint"]))).collect();
        for (body, expected) in [(post, 1), (rod, 2), (tip, 1)] {
            let v = vars(app, body);
            assert_eq!(v["count"], json!(expected), "{rig:?}: {body}: {v}");
            let last = told.iter().rev().find(|t| t.0 == body).unwrap().1;
            assert_eq!((&v["last"]["joint"], &v["last"]["kind"]), (&json!(last), &json!("weld")), "{v}");
            assert!(
                f(&v["last"]["force"]) > 0.0 && v["last"]["pos"].is_array() && v["last"]["a"].is_string() && v["last"]["b"].is_string(),
                "{v}"
            );
            // Delivered in the tick of the break (`gv.tick()` counts from 0).
            let tick = heard.borrow().iter().rev().find(|h| h.1 == body).unwrap().0;
            assert_eq!(u(&v["tick"]) + 1, tick, "{v}");
        }
        assert_eq!(told.len(), 4);
    }
}

/// A script breaks a connector from inside a tick: `joint.break` from `on_tick` (Tick 100)
/// is carried out by `joint.stress` of the same tick (530), and the bodies are told in that
/// tick. A weld without a Stress, a hinge; a rope is refused and the script reads why. The
/// same after a restore from before the script ran.
#[test]
fn a_script_breaks_a_connector_from_inside_a_tick() {
    for rig in RIGS {
        let mut e = scripted(rig, &format!("breaks_{rig:?}"));
        let app = &mut e.app;
        let heard = ear(app);
        let b = beam(app, rig, 0.1, json!({}));
        counts(app, b.rod);
        let hung = spawn_turned(app, "rod_11", [0.3, 0.25], 1, -std::f32::consts::FRAC_PI_2);
        let pin = make(app, json!({"kind": "hinge", "a": hung, "at": [0.3, 0.3]}));
        counts(app, hung);
        let weight = spawn(app, "weight", [0.6, 0.1], 1);
        let rope = make(app, json!({"kind": "rope", "a": weight, "at": [0.6, 0.106], "at_b": [0.6, 0.2]}));
        let breaker = |app: &mut App, wait: u32, joint: Entity| {
            let c = json!({"script.Script": {"src": "stresstest:/scripts/breaker.lua", "vars": {"wait": wait, "joint": joint}}});
            ent(&call(app, "entity.spawn", json!({"name": "breaker", "components": c}))["entity"])
        };
        step(app, 5);
        let (of_weld, of_pin, of_rope) = (breaker(app, 3, b.weld), breaker(app, 5, pin), breaker(app, 1, rope));
        let image = app.snapshot().unwrap();
        let run = |app: &mut App| {
            heard.borrow_mut().clear();
            let mut hashes = Vec::new();
            for tick in 1..=10u64 {
                step(app, 1);
                hashes.push(app.state_hash_hex());
                // The weld goes in the script's fourth tick, the hinge's part in its sixth.
                assert_eq!(alive(app, b.weld), tick < 4, "{rig:?}: tick {tick}");
                assert_eq!(info(app, pin)["b"].is_null(), tick >= 6, "{rig:?}: tick {tick}");
            }
            (hashes, heard.borrow().clone())
        };
        let first = run(app);
        let t0 = 5;
        for (script, body, at) in [(of_weld, b.rod, 4u64), (of_pin, hung, 6)] {
            let v = vars(app, script);
            assert_eq!((&v["ok"], &v["result"]["over"], &v["result"]["hold"]), (&json!(true), &json!(2), &json!(2)), "{v}");
            let told = vars(app, body);
            assert_eq!((&told["count"], &told["tick"]), (&json!(1), &v["ran"]), "told in the tick of the call: {told} {v}");
            assert_eq!(u(&v["ran"]) + 1, t0 + at, "{v}");
        }
        let v = vars(app, of_rope);
        assert!(v["ok"] == json!(false) && v["error"].as_str().unwrap().contains("a rope does not break"), "{v}");
        assert!(alive(app, rope) && alive(app, pin));
        // post and rod of the weld, the part of the hinge
        assert_eq!(first.1.len(), 3, "{:?}", first.1);
        app.restore(&image).unwrap();
        let again = run(app);
        assert_eq!(first, again, "{rig:?}: the same after a restore");
    }
}

// ------------------------------------------------------------------------------------ cost

/// 500 blocks hanging on 500 welds under five fixed bars, with the workshop's settings.
/// `strength`: each weld holds ten times its block (None: no Stress in the world). Returns the
/// engine and the blocks.
fn five_hundred(strength: bool, awake: bool) -> (gv_engine::Engine, Vec<Entity>) {
    let rig = Rig::Workshop;
    let mut e = engine(rig);
    let app = &mut e.app;
    let mut blocks = Vec::new();
    for row in 0..5 {
        let y = 1.0 - 0.1 * row as f32;
        let c = json!({
            "core.Transform2D": {"pos": [0.0, y + 0.005]},
            "physics.RigidBody": {"kind": "fixed"},
            "physics.Collider": {"shape": {"cuboid": {"half_extents": [1.6, 0.005]}}, "friction": 0.8},
        });
        let bar = ent(&call(app, "entity.spawn", json!({"name": "bar", "components": c}))["entity"]);
        for col in 0..100 {
            let x = -1.485 + 0.03 * col as f32;
            let block = spawn(app, "block", [x, y - 0.0005 - 0.012], 1);
            let mut p = json!({"kind": "weld", "a": bar, "b": block, "at": [x, y - 0.00025]});
            if strength {
                p["strength"] = json!(10.0 * 0.006 * rig.g());
            }
            make(app, p);
            if awake {
                keep_awake(app, block);
            }
            blocks.push(block);
        }
    }
    (e, blocks)
}

/// The median of `joint.stress` and of the whole tick over `frames` frames of the running
/// game, ms, by the engine's per-system clock (tests/perf.rs).
fn stress_cost(e: &mut gv_engine::Engine, frames: usize) -> (f64, f64) {
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let (mut own, mut all) = (Vec::new(), Vec::new());
    for _ in 0..frames {
        assert_eq!(e.frame(DT), gv_engine::Step::Continue);
        own.push(e.app.perf.systems.get("joint.stress").map_or(0.0, |p| p.last_ms));
        all.push(e.app.perf.systems.values().map(|p| p.last_ms).sum::<f64>());
    }
    (median(own), median(all))
}

/// What `joint.stress` costs a tick (the test profile, the per-system clock): nothing to
/// speak of in a world without a Stress, and with 500 stressed welds a small part of the
/// tick awake and less asleep. The numbers are printed (docs/systems/joint.md has them); the
/// bounds asserted are many times what was measured, so that a loaded machine passes and a
/// system that walks the world for every Stress does not.
#[test]
fn the_stress_system_costs_a_small_part_of_the_tick() {
    let mut line = String::new();
    let mut measured = Vec::new();
    for (name, strength, awake) in [("no Stress", false, true), ("500 awake", true, true), ("500 asleep", true, false)] {
        let (mut e, blocks) = five_hundred(strength, awake);
        step(&mut e.app, if awake { 60 } else { 400 });
        let asleep = blocks.iter().filter(|b| sleeping(&e.app, **b)).count();
        assert_eq!(asleep, if awake { 0 } else { 500 }, "{name}");
        let stressed = e.app.world.store::<Stress>().len();
        assert_eq!(stressed, if strength { 500 } else { 0 });
        let version = e.app.world.store_version::<Stress>();
        call(&mut e.app, "sim.resume", json!({}));
        let t0 = e.app.world.tick;
        let (own, all) = (0..3).map(|_| stress_cost(&mut e, 60)).fold((f64::MAX, f64::MAX), |a, b| (a.0.min(b.0), a.1.min(b.1)));
        let ticks = e.app.world.tick - t0;
        let writes = e.app.world.store_version::<Stress>() - version;
        line += &format!(" {name}: {own:.4} ms of a tick of {all:.3} ms ({writes} writes of the store in {ticks} ticks);");
        measured.push((own, all));
        assert_eq!(e.app.world.store::<gravivarg::build::Fastener>().len(), 500, "{name}: nothing broke");
    }
    eprintln!("COST joint.stress, 500 welds:{line}");
    let (none, awake, asleep) = (measured[0], measured[1], measured[2]);
    // Measured (native / wasm under node): 0.0005 / 0.0011 ms; 0.088 / 0.097 ms of a tick of
    // 6.6 / 7.9 ms (1.3 %); 0.048 / 0.048 ms. The bounds are ten times that and more.
    assert!(none.0 < 0.02, "no Stress in the world: {:.4} ms a tick", none.0);
    assert!(awake.0 < 1.0 && awake.0 < 0.15 * awake.1, "500 welds awake: {:.4} ms of a tick of {:.3} ms", awake.0, awake.1);
    assert!(asleep.0 < 0.6, "500 welds asleep: {:.4} ms a tick", asleep.0);
}
