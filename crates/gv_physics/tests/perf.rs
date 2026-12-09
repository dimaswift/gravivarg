//! Performance measurement (ignored by default; numbers go to docs/systems/physics.md):
//!
//! ```text
//! cargo test  -p gv_physics --test perf -- --ignored --nocapture --test-threads=1            # native debug
//! cargo test  -p gv_physics --test perf --release -- --ignored --nocapture --test-threads=1  # native release
//! cargo wtest -p gv_physics --test perf --release -- --ignored --nocapture                   # wasm (node)
//! ```
//!
//! `perf_500_bodies`: step, sync, write-back, queries and snapshots of a bin of 500 bodies.
//! `perf_joint_sampling` and `sleeping_joints_cost_under_5_percent_of_the_step`: what measuring
//! the joint loads costs, as an A/B of the same simulation with and without it.
mod common;
use common::*;
use gv_core::{App, Entity, Value, json};
use gv_physics::{Joint, PhysicsPlugin, PhysicsRuntime, PhysicsState};

/// 500 dynamic bodies (boxes, balls, triangles) dropped into a walled bin.
fn bin(can_sleep: bool) -> App {
    gv_core::log::set_echo(None);
    let mut app = App::new();
    app.add_plugin(gv_assets::AssetsPlugin { roots: vec![] });
    app.add_plugin(PhysicsPlugin::default());
    spawn(
        &mut app,
        "floor",
        json!({"core.Transform2D": {"pos": [0.0, -0.5]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [12.0, 0.5]}}}}),
    );
    for (name, x) in [("wall_l", -12.5), ("wall_r", 12.5)] {
        spawn(
            &mut app,
            name,
            json!({"core.Transform2D": {"pos": [x, 20.0]}, "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 20.0]}}}}),
        );
    }
    for i in 0..500 {
        let x = -10.0 + (i % 25) as f32 * 0.8 + if (i / 25) % 2 == 0 { 0.0 } else { 0.3 };
        let y = 1.0 + (i / 25) as f32 * 0.9;
        let shape = match i % 3 {
            0 => json!({"cuboid": {"half_extents": [0.3, 0.3]}}),
            1 => json!({"circle": {"radius": 0.3}}),
            _ => json!({"polygon": {"points": [[-0.3, -0.25], [0.3, -0.25], [0.0, 0.3]]}}),
        };
        spawn(
            &mut app,
            &format!("b{i}"),
            json!({"core.Transform2D": {"pos": [x, y]}, "physics.RigidBody": {"can_sleep": can_sleep}, "physics.Collider": {"shape": shape}}),
        );
    }
    app
}

struct Report {
    step_avg: f64,
    step_p95: f64,
    step_max: f64,
    sync_avg: f64,
    writeback_avg: f64,
    tick_avg: f64,
}

fn measure(app: &mut App, ticks: usize) -> Report {
    let (mut step, mut sync, mut wb) = (Vec::new(), Vec::new(), Vec::new());
    let t0 = gv_core::perf::now();
    for _ in 0..ticks {
        run(app, 1);
        let rt = app.world.runtime::<PhysicsRuntime>().unwrap();
        step.push(rt.last_step_ms);
        sync.push(rt.last_sync_ms);
        wb.push(rt.last_writeback_ms);
    }
    let wall = (gv_core::perf::now() - t0) * 1000.0;
    let avg = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let mut sorted = step.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    Report {
        step_avg: avg(&step),
        step_p95: sorted[sorted.len() * 95 / 100],
        step_max: sorted[sorted.len() - 1],
        sync_avg: avg(&sync),
        writeback_avg: avg(&wb),
        tick_avg: wall / ticks as f64,
    }
}

#[test]
#[ignore]
fn perf_500_bodies() {
    let build = if cfg!(debug_assertions) { "debug (deps opt-level 3)" } else { "release" };
    let target = if cfg!(target_arch = "wasm32") { "wasm32/node" } else { std::env::consts::ARCH };
    for can_sleep in [false, true] {
        let mut app = bin(can_sleep);
        let r = measure(&mut app, 600);
        let stats = app.call("physics.stats", json!({})).unwrap();
        eprintln!(
            "PERF [{target} {build}] 500 bodies, can_sleep={can_sleep}, 600 ticks: step avg {:.3} ms p95 {:.3} max {:.3}; sync {:.3} ms; writeback {:.3} ms; whole tick {:.3} ms; awake at end {}, contact pairs {}",
            r.step_avg, r.step_p95, r.step_max, r.sync_avg, r.writeback_avg, r.tick_avg, stats["awake"], stats["contact_pairs"]
        );
        assert_eq!(stats["bodies"], json!(503));
        if !can_sleep {
            // A sync with nothing to do (pure change detection over 503 entities).
            let q0 = gv_core::perf::now();
            for _ in 0..100 {
                gv_physics::sync_world(&mut app.world);
            }
            let noop_sync_ms = (gv_core::perf::now() - q0) * 1000.0 / 100.0;
            eprintln!("PERF [{target} {build}] no-op sync over 503 entities: {noop_sync_ms:.3} ms");
            // Query and snapshot costs on the settled pile.
            let q0 = gv_core::perf::now();
            for i in 0..1000 {
                let x = -10.0 + (i % 100) as f32 * 0.2;
                app.call("physics.raycast", json!({"origin": [x, 40.0], "dir": [0.0, -1.0]})).unwrap();
            }
            let ray_us = (gv_core::perf::now() - q0) * 1e6 / 1000.0;
            let q0 = gv_core::perf::now();
            for i in 0..1000 {
                let x = -10.0 + (i % 100) as f32 * 0.2;
                app.call("physics.query_aabb", json!({"min": [x, 0.0], "max": [x + 1.0, 1.0]})).unwrap();
            }
            let aabb_us = (gv_core::perf::now() - q0) * 1e6 / 1000.0;
            let q0 = gv_core::perf::now();
            let snap = app.snapshot().unwrap();
            let snap_ms = (gv_core::perf::now() - q0) * 1000.0;
            let q0 = gv_core::perf::now();
            app.restore(&snap).unwrap();
            let restore_ms = (gv_core::perf::now() - q0) * 1000.0;
            eprintln!(
                "PERF [{target} {build}] queries over 503 colliders: raycast {ray_us:.1} us, query_aabb {aabb_us:.1} us; snapshot {} KiB: save {snap_ms:.2} ms, restore {restore_ms:.2} ms",
                snap.len() / 1024
            );
        }
    }
}

// ------------------------------------------------------------------------------------ joint loads

/// The workshop's `physics.Settings` (packages/core/scenes/workshop.scene.json).
fn workshop_settings() -> Value {
    json!({"length_unit": 0.05, "substeps": 8, "num_solver_iterations": 1, "num_internal_pgs_iterations": 4,
           "num_internal_stabilization_iterations": 8, "contact_frequency": 400.0})
}

fn joint_entities(app: &App) -> Vec<Entity> {
    let mut v = app.world.store::<Joint>().entities().to_vec();
    v.sort_unstable();
    v
}

/// Remove every `physics.Joint`, sync (the rapier joints go), and put them back as components:
/// gv_physics knows the joints and measures their load.
fn reattach_joints(app: &mut App) -> usize {
    let ents = joint_entities(app);
    let specs: Vec<Joint> = ents.iter().map(|e| app.world.get_cloned::<Joint>(*e).expect("joint")).collect();
    for e in &ents {
        app.world.remove::<Joint>(*e);
    }
    gv_physics::sync_world(&mut app.world);
    for (e, s) in ents.iter().zip(specs) {
        app.world.insert(*e, s);
    }
    gv_physics::sync_world(&mut app.world);
    ents.len()
}

/// The same rapier joints, in the same order, but put into the rapier world directly:
/// gv_physics does not know them, so `physics.step` reads no load (the step does nothing per
/// joint). No sync may follow.
fn detach_joints(app: &mut App) -> usize {
    let ents = joint_entities(app);
    let saved: Vec<_> = {
        let st = app.world.resource::<PhysicsState>();
        ents.iter()
            .map(|e| {
                let h = st.joint_handle(*e).expect("joint handle");
                let j = st.world.impulse_joints.get(h).expect("rapier joint");
                (j.body1(), j.body2(), j.data)
            })
            .collect()
    };
    for e in &ents {
        app.world.remove::<Joint>(*e);
    }
    gv_physics::sync_world(&mut app.world);
    let mut st = app.world.resource_mut::<PhysicsState>();
    assert_eq!(st.world.impulse_joints.len(), 0);
    for (b1, b2, data) in saved {
        st.world.insert_impulse_joint(b1, b2, data);
    }
    ents.len()
}

/// Pose bits of every body, straight from rapier (no write-back is run in the timing loops).
fn poses(app: &App) -> Vec<(Entity, [u32; 3])> {
    let st = app.world.resource::<PhysicsState>();
    let mut v: Vec<(Entity, [u32; 3])> = st
        .body_entities()
        .map(|e| {
            let b = &st.world.bodies[st.body_handle(e).unwrap()];
            (e, [b.translation().x.to_bits(), b.translation().y.to_bits(), b.rotation().angle().to_bits()])
        })
        .collect();
    v.sort();
    v
}

/// `ticks` calls of `gv_physics::step` (the signal queue emptied after each, as the engine
/// does), milliseconds per call.
fn time_steps(app: &mut App, ticks: usize) -> f64 {
    let t0 = gv_core::perf::now();
    for _ in 0..ticks {
        gv_physics::step(app);
        app.events_mut::<gv_core::Signal>().0.clear();
    }
    (gv_core::perf::now() - t0) * 1000.0 / ticks as f64
}

/// Interleaved rounds of A (joints known to gv_physics: sampled) and B (the same rapier joints
/// unknown to it: not sampled). Returns the fastest and the median round of each, ms per tick:
/// (min A, min B, median A, median B).
fn ab(a: &mut App, b: &mut App, rounds: usize, ticks: usize) -> (f64, f64, f64, f64) {
    let (mut ta, mut tb) = (Vec::new(), Vec::new());
    for r in 0..rounds {
        if r % 2 == 0 {
            ta.push(time_steps(a, ticks));
            tb.push(time_steps(b, ticks));
        } else {
            tb.push(time_steps(b, ticks));
            ta.push(time_steps(a, ticks));
        }
    }
    assert!(poses(a) == poses(b), "A and B are the same simulation, bit for bit");
    ta.sort_by(|x, y| x.total_cmp(y));
    tb.sort_by(|x, y| x.total_cmp(y));
    (ta[0], tb[0], ta[ta.len() / 2], tb[tb.len() / 2])
}

/// `n` bodies, each jointed to a fixed wall and touching nothing. `kind`: "weld" (a cantilever
/// beam), "hinge" (a pendulum let go level, so it swings), "spring" (a weight on a spring).
/// `can_sleep`: by the body's number.
fn jointed(settings: &Value, n: usize, kind: &str, can_sleep: fn(usize) -> bool) -> App {
    gv_core::log::set_echo(None);
    let mut app = app();
    app.call("physics.settings", settings.clone()).unwrap();
    let s = settings["length_unit"].as_f64().unwrap_or(1.0) as f32;
    let wall = spawn(&mut app, "wall", json!({"core.Transform2D": {"pos": [0.0, 0.0]}, "physics.RigidBody": {"kind": "fixed"}}));
    for i in 0..n {
        let x = (i % 40) as f32 * 3.0 * s;
        let y = (i / 40) as f32 * 3.0 * s;
        let b = spawn(
            &mut app,
            &format!("b{i}"),
            json!({"core.Transform2D": {"pos": [x + s, y]}, "physics.RigidBody": {"can_sleep": can_sleep(i)},
                   "physics.Collider": {"shape": {"cuboid": {"half_extents": [s, 0.1 * s]}}, "density": 800.0, "mask": 0}}),
        );
        let k = match kind {
            "weld" => json!({"fixed": {"anchor_a": [x, y], "anchor_b": [-s, 0.0]}}),
            "hinge" => json!({"revolute": {"anchor_a": [x, y], "anchor_b": [-s, 0.0]}}),
            "spring" => {
                json!({"spring": {"anchor_a": [x, y + s], "anchor_b": [0.0, 0.0], "rest_length": s, "stiffness": 50.0, "damping": 0.5}})
            }
            other => panic!("{other}"),
        };
        spawn(&mut app, &format!("j{i}"), json!({"physics.Joint": {"a": wall, "b": b, "kind": k}}));
    }
    run(&mut app, 2);
    app
}

/// The pair of worlds of one measurement: A with its joints sampled, B with the same rapier
/// joints not sampled, both `settle` ticks old. Returns (A, B, bodies awake).
fn pair(settings: &Value, n: usize, kind: &str, can_sleep: fn(usize) -> bool, settle: usize) -> (App, App, usize) {
    let mut a = jointed(settings, n, kind, can_sleep);
    let mut b = jointed(settings, n, kind, can_sleep);
    assert_eq!((reattach_joints(&mut a), detach_joints(&mut b)), (n, n));
    assert_eq!(a.world.resource::<PhysicsState>().world.impulse_joints.len(), n);
    assert_eq!(b.world.resource::<PhysicsState>().world.impulse_joints.len(), n);
    if settle > 0 {
        time_steps(&mut a, settle);
        time_steps(&mut b, settle);
    }
    let awake = a.world.resource::<PhysicsState>().world.islands.active_bodies().count();
    assert_eq!(awake, b.world.resource::<PhysicsState>().world.islands.active_bodies().count());
    // A's joints are measured, B's are unknown to gv_physics.
    assert!(a.world.resource::<PhysicsState>().joint_load(joint_entities(&a)[0]).is_some());
    (a, b, awake)
}

fn report(what: &str, joints: usize, awake: usize, r: (f64, f64, f64, f64)) {
    let (a, b, am, bm) = r;
    eprintln!(
        "PERF [{}] {what}: {joints} joints, {awake} bodies awake: step with sampling {a:.4} ms (median {am:.4}), without {b:.4} ms (median {bm:.4}); sampling = {:.4} ms = {:+.1} % of the step (medians: {:+.1} %); {:.0} ns per joint per tick",
        if cfg!(debug_assertions) { "debug (deps opt-level 3)" } else { "release" },
        a - b,
        100.0 * (a - b) / b,
        100.0 * (am - bm) / bm,
        (a - b) * 1e6 / joints.max(1) as f64
    );
}

/// What measuring the joint loads costs: the same scene stepped with its joints known to
/// gv_physics and with the same rapier joints unknown to it, 1000 joints each. Awake welds,
/// hinges and springs; welds that all sleep; and 990 sleeping welds beside 10 that never do.
#[test]
#[ignore = "timing: run alone"]
fn perf_joint_sampling() {
    let never: fn(usize) -> bool = |_| false;
    let always: fn(usize) -> bool = |_| true;
    let most: fn(usize) -> bool = |i| i % 100 != 0;
    for (name, settings) in [("workshop settings", workshop_settings()), ("default settings", json!({}))] {
        for (kind, what, can_sleep, settle) in [
            ("weld", "awake", never, 0),
            ("hinge", "awake", never, 0),
            ("spring", "awake", never, 0),
            ("weld", "asleep", always, 400),
            ("weld", "990 asleep", most, 400),
        ] {
            let (mut a, mut b, awake) = pair(&settings, 1000, kind, can_sleep, settle);
            let r = ab(&mut a, &mut b, 9, 60);
            report(&format!("{name}, {kind}s, {what}"), 1000, awake, r);
        }
    }
}

/// A joint whose bodies sleep is not solved and the step does not look at it: it reads only
/// the joints of bodies that are awake. 1000 welded beams asleep with the workshop's settings:
/// the step may cost at most 5 % more than with the same joints unknown to gv_physics. (It
/// cost 56 % more when every joint was visited in every physics step.)
#[test]
#[ignore = "timing: run alone"]
fn sleeping_joints_cost_under_5_percent_of_the_step() {
    let (mut a, mut b, awake) = pair(&workshop_settings(), 1000, "weld", |_| true, 400);
    assert_eq!(awake, 0, "everything sleeps");
    let r = ab(&mut a, &mut b, 15, 60);
    report("workshop settings, welds, asleep", 1000, awake, r);
    let (with, without, ..) = r;
    assert!(
        with <= without * 1.05,
        "the step of a sleeping world costs {:.0} % more with the joint loads ({with:.4} ms against {without:.4} ms)",
        100.0 * (with - without) / without
    );
}
