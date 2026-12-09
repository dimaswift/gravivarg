//! What measuring the joint loads and reporting impacts cost in the workshop. Measurements,
//! ignored by default (like crates/gv_physics/tests/perf.rs; the numbers are in
//! docs/systems/physics.md, "Performance"):
//!
//! ```text
//! cargo test -p gravivarg --test perf -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Scenes: the rover on the marble pile of tests/workshop.rs (`rover_run`, the largest scene the
//! workshop tests simulate: 120 bodies, 192 contact pairs, 13 joints) and a workshop at its part
//! limit holding ropes only (85 ropes: 1020 parts, 935 joints).
//!
//! Method: the same simulation, bit for bit (asserted), stepped with `gv_physics::step` in
//! variants that differ only in the work under test; every variant is built afresh and timed
//! several times, interleaved, and the fastest run of each is compared. One variant is always
//! run twice (the control): the difference between the two is the noise of the measurement.
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_physics::{Joint, PhysicsState};

mod oracle;

const DT: f64 = 1.0 / 60.0;

fn packages() -> String {
    format!("{}/../../packages", env!("CARGO_MANIFEST_DIR"))
}

/// Paused nogpu engine set up like the game executable, loaded (tests/workshop.rs `engine`).
fn engine(scene: Option<&str>) -> Engine {
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=error", &format!("--packages={}", packages())]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend(scene.map(|s| format!("--scene={s}")));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        let ready = scene == Some("none") || !e.app.world.find_by_name("bench").is_empty();
        if i > 2 && ready && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    e
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

/// The rover scene of tests/workshop.rs (`pour_marbles`, `build_rover`, `rover_run`) at the
/// moment the rover starts to drive over the pile.
fn rover_scene() -> Engine {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 90);
    for row in 0..3 {
        for i in 0..29 - (row % 2) {
            let at = [-0.238 + 0.0165 * i as f32 + (row % 2) as f32 * 0.00825, 0.012 + 0.02 * row as f32];
            spawn(app, "marble", at, 3);
        }
    }
    step(app, 150);
    let at = [-0.12, 0.085];
    spawn(app, "rod_11", at, 2);
    let mut pins = Vec::new();
    for dx in [-0.05, 0.05] {
        let axle = [at[0] + dx, at[1]];
        let item = spawn(app, "motor", axle, 3);
        let wheel = spawn(app, "wheel", axle, 4);
        let pin = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
        assert_eq!(call(app, "build.snap", json!({"entity": wheel, "delta": -1}))["locked"], json!([pin]));
        pins.push(pin);
    }
    step(app, 60);
    for pin in pins {
        call(app, "build.motor", json!({"anchor": pin, "on": true, "speed": -5.0, "max_torque": 0.02}));
    }
    step(app, 1);
    e
}

/// A workshop at its part limit that holds ropes only: 85 ropes (12 segments each) dropped on a
/// floor, with the workshop scene's physics settings (tests/workshop.rs `floor`).
fn rope_scene() -> Engine {
    let mut e = engine(Some("none"));
    let app = &mut e.app;
    let path = format!("{}/core/scenes/workshop.scene.json", packages());
    let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    call(app, "physics.settings", scene["resources"]["physics.Settings"].clone());
    let c = json!({
        "core.Transform2D": {"pos": [0.0, -0.01]},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.01]}}, "friction": 0.8},
    });
    call(app, "entity.spawn", json!({"name": "floor", "components": c}));
    for i in 0..85 {
        let (col, layer, row) = (i % 7, (i / 7) % 8, i / 56);
        let at = [-0.36 + 0.12 * col as f32, 0.01 + 0.012 * row as f32];
        call(app, "build.spawn", json!({"kind": "rope", "pos": at, "layer": layer}));
    }
    step(app, 1);
    e
}

fn joint_entities(app: &App) -> Vec<Entity> {
    let mut v = app.world.store::<Joint>().entities().to_vec();
    v.sort_unstable();
    v
}

/// Every `physics.Joint` removed, synced away and put back: gv_physics knows the joints (and
/// measures their load). The rapier joints are made anew, in entity order.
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
    assert_eq!(app.world.resource::<PhysicsState>().world.impulse_joints.len(), ents.len());
    ents.len()
}

/// The same rapier joints, made anew in the same order, but put into the rapier world directly:
/// gv_physics does not know them, so its step measures nothing. No sync may follow.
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
    assert_eq!(st.world.impulse_joints.len(), ents.len());
    ents.len()
}

/// Every collider gets `patch` merged into its `physics.Collider` (an edit: it wakes its body).
fn edit_colliders(app: &mut App, patch: &Value) -> usize {
    let mut ents = app.world.store::<gv_physics::Collider>().entities().to_vec();
    ents.sort_unstable();
    for e in &ents {
        let mut c = app.world.get_json(*e, "physics.Collider").expect("collider");
        for (k, v) in patch.as_object().unwrap() {
            c[k] = v.clone();
        }
        call(app, "entity.set", json!({"entity": e, "components": {"physics.Collider": c}}));
    }
    gv_physics::sync_world(&mut app.world);
    ents.len()
}

/// Pose bits of every body, straight from rapier (the timing loops run no write-back).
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

fn awake(app: &App) -> usize {
    app.world.resource::<PhysicsState>().world.islands.active_bodies().count()
}

/// `ticks` physics steps (`gv_physics::step`: no game systems, no sync, no write-back), the
/// tick-local queues emptied after each as the engine does. Returns (ms per tick, impacts).
fn time_steps(app: &mut App, ticks: usize) -> (f64, usize) {
    let mut impacts = 0;
    let t0 = gv_core::perf::now();
    for _ in 0..ticks {
        gv_physics::step(app);
        let mut q = app.events_mut::<gv_physics::Impact>();
        impacts += q.0.len();
        q.0.clear();
        drop(q);
        app.events_mut::<gv_core::Signal>().0.clear();
    }
    ((gv_core::perf::now() - t0) * 1000.0 / ticks as f64, impacts)
}

struct Timing {
    /// Fastest run, ms per tick.
    best: f64,
    median: f64,
    impacts: usize,
    awake_after: usize,
}

/// Every variant built afresh and timed over `ticks` steps, `reps` times, interleaved (the
/// order rotates). All variants must end in the same poses.
fn compare(variants: &[(&str, &dyn Fn() -> Engine)], reps: usize, ticks: usize) -> Vec<Timing> {
    let n = variants.len();
    let mut runs: Vec<Vec<f64>> = vec![Vec::new(); n];
    let mut out: Vec<(usize, usize)> = vec![(0, 0); n];
    for rep in 0..reps {
        let mut reference: Option<Vec<(Entity, [u32; 3])>> = None;
        for k in 0..n {
            let i = (k + rep) % n;
            let mut e = (variants[i].1)();
            let (ms, impacts) = time_steps(&mut e.app, ticks);
            runs[i].push(ms);
            out[i] = (impacts, awake(&e.app));
            let p = poses(&e.app);
            match &reference {
                None => reference = Some(p),
                Some(r) => assert!(*r == p, "{}: not the same simulation as the other variants", variants[i].0),
            }
        }
    }
    runs.into_iter()
        .zip(out)
        .map(|(mut v, (impacts, awake_after))| {
            v.sort_by(|a, b| a.total_cmp(b));
            Timing { best: v[0], median: v[v.len() / 2], impacts, awake_after }
        })
        .collect()
}

fn print(scene: &str, variants: &[(&str, &dyn Fn() -> Engine)], t: &[Timing], base: usize) {
    for (i, (name, _)) in variants.iter().enumerate() {
        eprintln!(
            "PERF [debug (deps opt-level 3)] {scene}: {name}: step {:.4} ms (median {:.4}), {:+.2} % (medians {:+.2} %) against \"{}\"; impacts {}, awake after {}",
            t[i].best,
            t[i].median,
            100.0 * (t[i].best - t[base].best) / t[base].best,
            100.0 * (t[i].median - t[base].median) / t[base].median,
            variants[base].0,
            t[i].impacts,
            t[i].awake_after
        );
    }
}

fn scene_stats(app: &mut App) -> String {
    let s = call(app, "physics.stats", json!({}));
    format!(
        "bodies {}, colliders {}, joints {}, contact pairs {}, awake {}",
        s["bodies"], s["colliders"], s["joints"], s["contact_pairs"], s["awake"]
    )
}

/// Joint sampling on the rover scene: its 13 joints known to gv_physics (sampled, twice: the
/// second is the control) against the same rapier joints unknown to it (not sampled).
#[test]
#[ignore]
fn perf_joint_sampling_on_the_rover_scene() {
    eprintln!("PERF rover scene: {}", scene_stats(&mut rover_scene().app));
    let sampled = || {
        let mut e = rover_scene();
        reattach_joints(&mut e.app);
        e
    };
    let unsampled = || {
        let mut e = rover_scene();
        detach_joints(&mut e.app);
        e
    };
    let variants: [(&str, &dyn Fn() -> Engine); 3] =
        [("joints not sampled", &unsampled), ("joints sampled", &sampled), ("joints sampled (control)", &sampled)];
    let t = compare(&variants, 9, 120);
    print("rover on the marble pile, 120 ticks", &variants, &t, 0);
}

/// The impact handler on the rover scene: no thresholds (twice: the control; every collider is
/// edited in every variant, so all start awake alike), a threshold nothing reaches, one that only
/// hits reach, and one every touching pair is above. The parts come with the threshold of
/// their weight (`body::apply`), so the variants without one take it off: the timing loop
/// runs `gv_physics::step` alone, and nothing puts it back.
#[test]
#[ignore]
fn perf_impacts_on_the_rover_scene() {
    let with = |patch: Value| {
        move || {
            let mut e = rover_scene();
            assert!(edit_colliders(&mut e.app, &patch) > 90);
            e
        }
    };
    let none = with(json!({"impact_signal": true, "impact_threshold": null}));
    let never = with(json!({"impact_signal": true, "impact_threshold": 1e18}));
    let hits = with(json!({"impact_signal": true, "impact_threshold": 0.5}));
    let hits_quiet = with(json!({"impact_threshold": 0.5}));
    let all = with(json!({"impact_signal": true, "impact_threshold": 1e-6}));
    let variants: [(&str, &dyn Fn() -> Engine); 6] = [
        ("no thresholds", &none),
        ("no thresholds (control)", &none),
        ("threshold 1e18 N on every collider (never reached)", &never),
        ("threshold 0.5 N on every collider, with the signal", &hits),
        ("threshold 0.5 N on every collider, events only", &hits_quiet),
        ("threshold 1e-6 N on every collider (every touching pair above it)", &all),
    ];
    let t = compare(&variants, 9, 120);
    print("rover on the marble pile, 120 ticks", &variants, &t, 0);
}

/// Joint sampling in a workshop at its part limit that holds ropes only (935 joints): while the
/// ropes fall and settle, and once they lie still.
#[test]
#[ignore]
fn perf_joint_sampling_in_a_workshop_full_of_ropes() {
    eprintln!("PERF rope scene: {}", scene_stats(&mut rope_scene().app));
    let sampled = || {
        let mut e = rope_scene();
        assert_eq!(reattach_joints(&mut e.app), 85 * 11);
        e
    };
    let unsampled = || {
        let mut e = rope_scene();
        assert_eq!(detach_joints(&mut e.app), 85 * 11);
        e
    };
    let variants: [(&str, &dyn Fn() -> Engine); 3] =
        [("joints not sampled", &unsampled), ("joints sampled", &sampled), ("joints sampled (control)", &sampled)];
    let t = compare(&variants, 5, 60);
    print("85 ropes falling, 60 ticks", &variants, &t, 0);
    // Lying still: settle each variant once, then time the same resting state in rounds.
    let mut engines: Vec<Engine> = variants.iter().map(|(_, make)| make()).collect();
    let mut settled = 0;
    while settled < 3000 && engines.iter().any(|e| awake(&e.app) > 0) {
        for e in engines.iter_mut() {
            time_steps(&mut e.app, 100);
        }
        settled += 100;
    }
    let awake_now: Vec<usize> = engines.iter().map(|e| awake(&e.app)).collect();
    let mut runs: Vec<Vec<f64>> = vec![Vec::new(); 3];
    for r in 0..15 {
        for k in 0..3 {
            let i = (k + r) % 3;
            runs[i].push(time_steps(&mut engines[i].app, 40).0);
        }
    }
    assert!(poses(&engines[0].app) == poses(&engines[1].app) && poses(&engines[1].app) == poses(&engines[2].app));
    let best: Vec<f64> = runs.iter().map(|v| v.iter().copied().fold(f64::MAX, f64::min)).collect();
    for (i, (name, _)) in variants.iter().enumerate() {
        eprintln!(
            "PERF [debug (deps opt-level 3)] 85 ropes after {settled} ticks (awake {}): {name}: step {:.4} ms, {:+.2} % against \"{}\"",
            awake_now[i],
            best[i],
            100.0 * (best[i] - best[0]) / best[0],
            variants[0].0
        );
    }
}

/// What keeping every body applied costs: the `body.apply` system (Tick 185) as a share of the
/// whole tick, timed by the engine's own per-system clock (`App::perf`) over real ticks. The
/// system asks every body only when a column or the table it reads may have been written
/// (`World::store_version`), and the bodies that state a look when only a visual was
/// (`build.follow` writes a part's visual when its depth changes, not every tick). Four
/// scenes: the rover, the rover with a look on every part, the part limit in ropes, and the
/// part limit with a look on every part (`body.set {material}` gives a body its material's
/// look: the most bodies that can state one). It must stay under 1 % of the tick
/// (docs/systems/body.md, "Cost"). `GV_PERF_SYSTEMS=1` also prints the costliest systems of
/// each scene.
#[test]
#[ignore]
fn perf_body_apply_share_of_the_tick() {
    // Every part with a look of its own.
    let looked = || {
        let mut e = rover_scene();
        let parts: Vec<Entity> = e.app.world.store::<gravivarg::build::Part>().iter().map(|(p, _)| p).collect();
        for p in parts {
            call(&mut e.app, "body.set", json!({"entity": p, "look": "pm/steel_brushed"}));
        }
        e
    };
    // The part limit made of copper: 1020 bodies that state a look. While `build.follow` wrote
    // every part's visual every tick, each of them was asked every tick: 1.65 % of the tick.
    let copper = || {
        let mut e = rope_scene();
        let parts: Vec<Entity> = e.app.world.store::<gravivarg::build::Part>().iter().map(|(p, _)| p).collect();
        for p in parts {
            let r = call(&mut e.app, "body.set", json!({"entity": p, "material": "copper"}));
            assert_eq!(r["look"], json!("pm/copper"), "{r}");
        }
        e
    };
    let scenes: [(&str, &dyn Fn() -> Engine, u64); 4] = [
        ("rover on the marble pile", &rover_scene, 600),
        ("rover on the marble pile, every part with a look", &looked, 600),
        ("85 ropes on a floor (the part limit)", &rope_scene, 300),
        ("85 ropes on a floor, every part made of copper (a look on every part)", &copper, 300),
    ];
    for (name, scene, ticks) in scenes {
        let mut shares = Vec::new();
        let mut line = String::new();
        for _ in 0..5 {
            let mut e = scene();
            let app = &mut e.app;
            step(app, 30);
            app.perf.reset();
            step(app, ticks);
            let apply = app.perf.systems.get("body.apply").expect("body.apply ran").clone();
            let tick = app.perf.tick.clone();
            assert_eq!((apply.count, tick.count), (ticks, ticks));
            shares.push(apply.total_ms / tick.total_ms);
            if std::env::var("GV_PERF_SYSTEMS").is_ok() && shares.len() == 1 {
                let mut all: Vec<(&String, &gv_core::perf::Stat)> = app.perf.systems.iter().collect();
                all.sort_by(|a, b| b.1.total_ms.total_cmp(&a.1.total_ms));
                for (name, s) in all.iter().take(14) {
                    eprintln!("    {name}: {:.5} ms per tick, {:.2} %", s.total_ms / ticks as f64, 100.0 * s.total_ms / tick.total_ms);
                }
            }
            let bodies = app.world.store::<gravivarg::body::Body>().len();
            line = format!(
                "{bodies} bodies ({}): body.apply {:.5} ms of a {:.3} ms tick",
                scene_stats(app),
                apply.total_ms / ticks as f64,
                tick.total_ms / ticks as f64
            );
        }
        shares.sort_by(|a, b| a.total_cmp(b));
        eprintln!(
            "PERF [debug (deps opt-level 3)] {name}, {ticks} ticks: {line}; share of the tick {:.3} % (best of 5; median {:.3} %, worst {:.3} %)",
            100.0 * shares[0],
            100.0 * shares[2],
            100.0 * shares[4]
        );
        assert!(shares[2] < 0.01, "{name}: body.apply takes {:.3} % of the tick (median of 5)", 100.0 * shares[2]);
    }
}

/// What the thresholds that `body::apply` gives every dynamic body cost in `physics.step`:
/// the scene as the game makes it against the same scene with every threshold taken off
/// (twice: the control). Every collider is edited twice in every variant, so all start awake
/// alike. The rover on the marble pile, and the part limit in ropes while they fall.
/// docs/systems/effect.md, "Cost": 5 to 6 % of `physics.step` (rapier sums the contact
/// forces of a pair in every step for a collider that has a threshold), and under 8 %: the
/// median run with the thresholds against the median runs without, on each scene (two runs
/// of the same scene differ by about 1 %).
#[test]
#[ignore]
fn perf_the_thresholds_of_the_bodies() {
    fn variant(scene: fn() -> Engine, thresholds: bool) -> Engine {
        let mut e = scene();
        let with = e.app.world.store::<gv_physics::Collider>().iter().filter(|(_, c)| c.impact_threshold.is_some()).count();
        assert!(with > 90, "{with} colliders with a threshold");
        edit_colliders(&mut e.app, &json!({"impact_signal": true}));
        let patch = if thresholds { json!({"impact_signal": false}) } else { json!({"impact_signal": false, "impact_threshold": null}) };
        edit_colliders(&mut e.app, &patch);
        let left = e.app.world.store::<gv_physics::Collider>().iter().filter(|(_, c)| c.impact_threshold.is_some()).count();
        assert_eq!(left, if thresholds { with } else { 0 });
        e
    }
    /// A scene: its name, how it is made, repetitions and ticks.
    type Scene = (&'static str, fn() -> Engine, usize, usize);
    let scenes: [Scene; 2] =
        [("rover on the marble pile, 120 ticks", rover_scene, 9, 120), ("85 ropes falling, 60 ticks", rope_scene, 5, 60)];
    /// What the thresholds may cost at most, as a part of `physics.step`.
    const THRESHOLDS_COST: f64 = 0.08;
    let mut over = Vec::new();
    for (name, scene, reps, ticks) in scenes {
        eprintln!("PERF {name}: {}", scene_stats(&mut scene().app));
        let without = move || variant(scene, false);
        let with = move || variant(scene, true);
        let variants: [(&str, &dyn Fn() -> Engine); 3] =
            [("no thresholds", &without), ("no thresholds (control)", &without), ("the thresholds of the bodies", &with)];
        let t = compare(&variants, reps, ticks);
        print(name, &variants, &t, 0);
        let base = (t[0].median + t[1].median) / 2.0;
        let cost = (t[2].median - base) / base;
        eprintln!("PERF {name}: the thresholds cost {:.2} % of physics.step (medians)", 100.0 * cost);
        if cost >= THRESHOLDS_COST {
            over.push(format!(
                "{name}: the thresholds cost {:.2} % of physics.step, the bound is {} %",
                100.0 * cost,
                100.0 * THRESHOLDS_COST
            ));
        }
    }
    assert!(over.is_empty(), "{}", over.join("\n"));
}

/// The most the effect systems may take of a tick ([`perf_effect_systems_share_of_the_tick`]).
const EFFECT_SHARE_LIMIT: f64 = 0.015;

/// The effect systems of a tick: `effect.motion` (Tick), then `effect.impacts`,
/// `effect.destroyed`, `effect.streams` and `effect.collect` (PostTick).
const EFFECT_SYSTEMS: [&str; 5] = ["effect.motion", "effect.impacts", "effect.destroyed", "effect.streams", "effect.collect"];

/// What the effect systems cost: `effect.motion` (Tick), `effect.impacts`, `effect.destroyed`,
/// `effect.streams` and `effect.collect` (PostTick) as a share of the whole tick, timed by the engine's own
/// per-system clock over real ticks, on the rover driving over the marble pile (about 100
/// bursts a second) and on the part limit in ropes. Together they must stay under 1.5 % of the
/// tick (docs/systems/effect.md, "Cost"): 1.13..1.20 % is measured on the rover scene in this
/// profile (the game's own code unoptimized against an optimized physics step), 0.26..0.35 %
/// with the ropes. The limit was 1 % before the hits were weighed whole; the memory that rule
/// needs (`effect.motion`) is what was added, and the bound is there to show a regression.
#[test]
#[ignore]
fn perf_effect_systems_share_of_the_tick() {
    let scenes: [(&str, &dyn Fn() -> Engine, u64); 2] =
        [("rover on the marble pile", &rover_scene, 300), ("85 ropes on a floor (the part limit)", &rope_scene, 300)];
    let mut over = Vec::new();
    for (name, scene, ticks) in scenes {
        let mut shares = Vec::new();
        let mut line = String::new();
        for _ in 0..5 {
            let mut e = scene();
            let app = &mut e.app;
            step(app, 30);
            let before = call(app, "effect.stats", json!({}))["total"]["emitted"].as_u64().unwrap();
            app.perf.reset();
            step(app, ticks);
            let tick = app.perf.tick.clone();
            let mut total = 0.0;
            let mut parts = Vec::new();
            for system in EFFECT_SYSTEMS {
                let s = app.perf.systems.get(system).unwrap_or_else(|| panic!("{system} ran")).clone();
                assert_eq!(s.count, ticks);
                total += s.total_ms;
                parts.push(format!("{system} {:.5}", s.total_ms / ticks as f64));
            }
            shares.push(total / tick.total_ms);
            let stats = call(app, "effect.stats", json!({}));
            let bursts = stats["total"]["emitted"].as_u64().unwrap() - before;
            line = format!(
                "{} ms of a {:.3} ms tick ({}), {bursts} bursts in {ticks} ticks (impacts since the scene was made: {})",
                parts.join(", "),
                tick.total_ms / ticks as f64,
                scene_stats(app),
                stats["impacts"]
            );
        }
        shares.sort_by(|a, b| a.total_cmp(b));
        eprintln!(
            "PERF [debug (deps opt-level 3)] {name}, {ticks} ticks: {line}; share of the tick {:.3} % (best of 5; median {:.3} %, worst {:.3} %)",
            100.0 * shares[0],
            100.0 * shares[2],
            100.0 * shares[4]
        );
        if shares[2] >= EFFECT_SHARE_LIMIT {
            over.push(format!("{name}: the effect systems take {:.3} % of the tick (median of 5)", 100.0 * shares[2]));
        }
    }
    assert!(over.is_empty(), "{}", over.join("\n"));
}

/// The most fifty streams at 60 a second may add to a tick, milliseconds
/// ([`perf_fifty_streams_on_the_rover_scene`]). No budget was set for this before it was
/// measured: 0.048 to 0.050 ms is measured in this profile (1 µs a burst, the game's own code
/// unoptimized), which is 6.6 to 7.1 % of the rover scene's 0.72 ms tick and 0.3 % of a frame;
/// the bound is twice the measurement and is there to show a regression.
const STREAMS_COST_LIMIT_MS: f64 = 0.1;

/// What streams cost a tick: the rover scene as it is, and with 50 arcs at 60 a second added
/// (3000 bursts a second, each a record of five particles; the streams' half of the pool is
/// full after 11 ticks). The effect systems of the tick, timed by the engine's per-system
/// clock, median of 5 runs of 300 ticks. The state of the two is not the same (the streams
/// are entities), the physics is: nothing of a stream touches a body.
#[test]
#[ignore]
fn perf_fifty_streams_on_the_rover_scene() {
    let mut rows = Vec::new();
    for streams in [0usize, 50] {
        let mut runs = Vec::new();
        let mut line = String::new();
        for _ in 0..5 {
            let mut e = rover_scene();
            let app = &mut e.app;
            for i in 0..streams {
                let c = json!({
                    "core.Transform2D": {"pos": [-0.24 + 0.01 * i as f32, 0.15 + 0.01 * (i % 5) as f32], "rot": 0.0},
                    "physics.DepthLayer": {"index": 1},
                    "effect.Stream": {"effect": "arc", "on": true, "rate": 60.0, "dir": [0.3, 1.0]},
                });
                call(app, "entity.spawn", json!({"name": "arc", "components": c}));
            }
            step(app, 30);
            app.perf.reset();
            let ticks = 300;
            step(app, ticks);
            let tick = app.perf.tick.total_ms / ticks as f64;
            let mut total = 0.0;
            let mut parts = Vec::new();
            for system in EFFECT_SYSTEMS {
                let s = app.perf.systems.get(system).unwrap_or_else(|| panic!("{system} ran")).clone();
                total += s.total_ms / ticks as f64;
                parts.push(format!("{system} {:.5}", s.total_ms / ticks as f64));
            }
            let st = call(app, "effect.stats", json!({}));
            assert_eq!(st["streams"]["on"], streams);
            if streams > 0 {
                assert_eq!(st["streams"]["emissions"], 50 * 330, "{}", st["streams"]);
                assert_eq!(
                    (&st["particles"]["stream_records"], &st["particles"]["frames"]),
                    (&json!(512), &json!(0)),
                    "{}",
                    st["particles"]
                );
            }
            line = format!("{} ms; particles {}", parts.join(", "), st["particles"]);
            runs.push((total, tick));
        }
        runs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (effects, tick) = runs[2];
        eprintln!(
            "PERF [debug (deps opt-level 3)] rover on the marble pile with {streams} streams at 60/s, 300 ticks: the effect systems {effects:.5} ms of a {tick:.3} ms tick ({:.3} %; best {:.5}, worst {:.5}): {line}",
            100.0 * effects / tick,
            runs[0].0,
            runs[4].0
        );
        rows.push((effects, tick));
    }
    let added = rows[1].0 - rows[0].0;
    let share = added / rows[0].1;
    eprintln!(
        "PERF fifty streams add {added:.5} ms to the effect systems of a tick: {:.3} % of the tick without them ({:.3} µs a burst)",
        100.0 * share,
        1000.0 * added / 50.0
    );
    assert!(added < STREAMS_COST_LIMIT_MS, "fifty streams add {added:.4} ms to a tick, the bound is {STREAMS_COST_LIMIT_MS} ms");
}

/// What a frame's particles cost: `effect.particles` (Frame) with a renderer's flag set (no
/// GPU: what is timed is the closed forms and the feed, not the draw), paused, 200 frames
/// each, the median frame. Three pools:
/// - 16 records of 256 sparks that slide and are drawn out: 4 096 particles alive, all drawn;
/// - 1 024 records of 4 (both halves of the pool full): 4 096 alive, all drawn;
/// - 512 records of 256: 131 072 alive, thinned to 4 096.
#[test]
#[ignore]
fn perf_particles_of_a_frame() {
    let mut e = engine(Some("none"));
    gv_render::set_renderer_active(&mut e.app, "test");
    let spark = |count: u32| json!({"count": count, "life": 10.0, "speed": 0.3, "spread": 3.0, "gravity": 1.0, "drag": 2.0, "size": [0.002, 0.001], "shape": "spark", "blend": "add", "stretch": 2.0, "surface": "slide"});
    call(&mut e.app, "effect.define", json!({"name": "many", "particles": [spark(256)]}));
    call(&mut e.app, "effect.define", json!({"name": "few", "particles": [spark(4)]}));
    for i in 0..64 {
        let c = json!({"core.Transform2D": {"pos": [0.01 * i as f32, 0.0]}, "effect.Stream": {"effect": "few", "on": true, "rate": 60.0}});
        call(&mut e.app, "entity.spawn", json!({"components": c}));
    }
    let image = e.app.snapshot().unwrap();
    let emit = |e: &mut Engine, effect: &str, n: usize| {
        for i in 0..n {
            call(&mut e.app, "effect.emit", json!({"effect": effect, "pos": [0.001 * i as f32, 0.1], "dir": [0.0, 1.0]}));
            if i % 64 == 63 {
                assert_eq!(e.frame(DT), Step::Continue);
            }
        }
    };
    for (name, effect, bursts, with_streams, alive, records) in [
        ("16 records of 256", "many", 16usize, false, 4096u64, 16u64),
        ("1024 records of 4", "few", 512, true, 4096, 1024),
        ("512 records of 256", "many", 512, false, 131_072, 512),
    ] {
        // A restore empties the pool; the streams of the snapshot fill their half in one tick.
        e.app.restore(&image).unwrap();
        if !with_streams {
            let streams: Vec<Entity> = e.app.world.store::<gravivarg::effect::Stream>().entities().to_vec();
            for s in streams {
                call(&mut e.app, "entity.despawn", json!({"entity": s}));
            }
        }
        emit(&mut e, effect, bursts);
        // 64 bursts of a tick are kept: 8 ticks fill the streams' half.
        step(&mut e.app, 8);
        for _ in 0..20 {
            assert_eq!(e.frame(DT), Step::Continue);
        }
        e.app.perf.reset();
        let mut frames = Vec::new();
        for _ in 0..200 {
            assert_eq!(e.frame(DT), Step::Continue);
            frames.push(e.app.perf.systems["effect.particles"].last_ms);
        }
        frames.sort_by(|a, b| a.total_cmp(b));
        let p = call(&mut e.app, "effect.stats", json!({}))["particles"].clone();
        eprintln!(
            "PERF [debug (deps opt-level 3)] effect.particles, {name}: {:.4} ms a frame (median of 200; best {:.4}, worst {:.4}); {p}",
            frames[100], frames[0], frames[199]
        );
        assert_eq!(
            (p["records"].as_u64(), p["drawn"].as_u64(), p["drawn"].as_u64().unwrap() + p["thinned"].as_u64().unwrap()),
            (Some(records), Some(4096), alive),
            "{p}"
        );
        // A sixtieth of a second is 16.7 ms. 4 096 particles take 1.1 to 1.3 ms of it in this
        // profile (the game's own code unoptimized: 0.3 µs a particle); the bound is twice
        // that and is there to show a regression.
        assert!(frames[100] < 2.5, "{name}: {} ms a frame", frames[100]);
    }
}

/// What a frame's loops cost: `effect.loops` (Frame) with the simulation running, 300 frames
/// each, the median frame. The drive of a stream is one number read at a JSON pointer inside
/// a component named by name (`World::get_json_at`: only what the pointer passes through is
/// written out), in frames only and for the 32 loudest loops at most:
/// - 32 streams of `motor_hum` without a drive, and 32 whose drive reads `/angvel` of their
///   `physics.Velocity`: the difference is 32 drives;
/// - 500 streams with drives: 32 of them are read, the others cost what finding the loudest
///   costs;
/// - 32 whose drive reads `/vars/x` of a `script.Script` that keeps a megabyte beside it in
///   `vars` (a mod's own table next to the level of its hum): a drive costs what the pointer
///   passes through, not what the component weighs.
#[test]
#[ignore]
fn perf_loops_of_a_frame() {
    let mut rows = Vec::new();
    let megabyte = "y".repeat(1_000_000);
    for (name, streams, driven, heavy) in [
        ("32 loops", 32usize, false, false),
        ("32 driven loops", 32, true, false),
        ("500 driven loops", 500, true, false),
        ("32 driven loops, a megabyte beside each level", 32, true, true),
    ] {
        let mut e = engine(Some("none"));
        for i in 0..streams {
            let mut stream = json!({"effect": "motor_hum", "on": true, "strength": 0.5 + 0.001 * (i % 400) as f32});
            if driven {
                let (component, pointer) = if heavy { ("script.Script", "/vars/x") } else { ("physics.Velocity", "/angvel") };
                stream["drive"] =
                    json!({"component": component, "pointer": pointer, "scale": 0.1, "pitch": [0.5, 2.0], "volume": [0.4, 1.0]});
            }
            let mut c = json!({
                "core.Transform2D": {"pos": [0.0, 0.01 * (i % 20) as f32]},
                "physics.Velocity": {"linvel": [0.0, 0.0], "angvel": 0.01 * i as f32},
                "effect.Stream": stream,
            });
            if heavy {
                // (a script that is switched off: it keeps its vars and runs nothing)
                c["script.Script"] =
                    json!({"src": "core:/scripts/spinner.lua", "enabled": false, "vars": {"x": 0.01 * i as f32, "table": megabyte}});
            }
            call(&mut e.app, "entity.spawn", json!({"components": c}));
        }
        call(&mut e.app, "sim.resume", json!({}));
        for _ in 0..30 {
            assert_eq!(e.frame(DT), Step::Continue);
        }
        let mut frames = Vec::new();
        for _ in 0..300 {
            assert_eq!(e.frame(DT), Step::Continue);
            frames.push(e.app.perf.systems["effect.loops"].last_ms);
        }
        frames.sort_by(|a, b| a.total_cmp(b));
        let r = call(&mut e.app, "effect.streams", json!({"limit": 1}));
        let st = call(&mut e.app, "effect.stats", json!({}));
        let audio = call(&mut e.app, "audio.status", json!({}));
        eprintln!(
            "PERF [debug (deps opt-level 3)] effect.loops, {name}: {:.4} ms a frame (median of 300; best {:.4}, worst {:.4}); on {}, voices {}, asked {:.2} of {}, drive faults {}",
            frames[150],
            frames[0],
            frames[299],
            r["on"],
            audio["held"]["voices"],
            r["asked"].as_f64().unwrap(),
            r["budget"],
            st["streams"]["drive_faults"]
        );
        assert_eq!(
            (r["on"].as_u64(), audio["held"]["voices"].as_u64(), st["streams"]["drive_faults"].as_u64()),
            (Some(streams as u64), Some(16), Some(0)),
            "{r} {audio}"
        );
        rows.push(frames[150]);
    }
    eprintln!(
        "PERF a drive costs {:.2} µs a frame ((32 driven - 32 plain) / 32); 468 more streams that are not read cost {:.4} ms; a megabyte beside each of 32 levels costs {:+.4} ms",
        1000.0 * (rows[1] - rows[0]) / 32.0,
        rows[2] - rows[1],
        rows[3] - rows[1]
    );
    // A sixtieth of a second is 16.7 ms. Measured in this profile (the game's own code
    // unoptimized): 0.032 ms for 32 driven loops, 0.143 ms for 500 and 0.044 ms for 32 with a
    // megabyte beside each level (docs/systems/effect.md, "Cost"); the bounds are over twice
    // that and are there to show a regression. (Read with the whole component written out,
    // the megabytes cost 32 megabytes of JSON a frame.)
    assert!(rows[1] < 0.1 && rows[2] < 0.35 && rows[3] < 0.12, "{rows:?}");
}

/// Stage 4 of ADR 0009 (docs/systems/joint.md, "Cost"): what the one connectivity rule costs
/// on a chain of welded blocks, up to as many as a workshop holds (1 024 parts, 1 023 welds),
/// and what that many connectors cost the tick.
///
/// - `build::connected_set` from the chain's first block, by each rule: the median of 200
///   calls on the engine's clock (`gv_core::perf::now`). The cost is proportional to bodies +
///   connectors: asserted as "a member of the longest chain costs at most twice what a member
///   of the shortest does" (measured: about the same, see joint.md).
/// - `joint.connected` through the API (the reply's JSON included), and a layer change of the
///   whole chain (`build.snap`: the set, a room check for every member, the move).
/// - The tick, by the per-system clock: `build.prepare` (tidy: every fastener looked at) and
///   `build.follow` (every mark placed) while the chain falls, all of it awake. `build.follow`
///   costs what it did before the stage (1.10 and 1.13 ms a tick with the loop of before the
///   stage put back, 1.14 and 1.12 ms with this one, at 1 024 blocks).
#[test]
#[ignore]
fn perf_connected_set_on_a_welded_chain() {
    use gravivarg::build::{Rule, connected_set};
    const ROW: usize = 500;
    let at = |i: usize| -> [f32; 2] {
        let (row, col) = (i / ROW, i % ROW);
        let col = if row % 2 == 0 { col } else { ROW - 1 - col };
        [-7.5 + 0.03 * col as f32, 2.0 + 0.03 * row as f32]
    };
    let median = |mut t: Vec<f64>| {
        t.sort_by(f64::total_cmp);
        t[t.len() / 2]
    };
    let mut per_member = Vec::new();
    for n in [128usize, 256, 512, 1024] {
        let mut e = engine(Some("none"));
        let app = &mut e.app;
        let path = format!("{}/core/scenes/workshop.scene.json", packages());
        let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        call(app, "physics.settings", scene["resources"]["physics.Settings"].clone());
        call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
        let blocks: Vec<Entity> = (0..n).map(|i| spawn(app, "block", at(i), 1)).collect();
        for i in 1..n {
            let (p, q) = (at(i - 1), at(i));
            call(
                app,
                "joint.make",
                json!({"kind": "weld", "a": blocks[i - 1], "b": blocks[i], "at": [(p[0] + q[0]) * 0.5, (p[1] + q[1]) * 0.5]}),
            );
        }
        step(app, 2);
        let mut line = String::new();
        let mut tied = 0.0;
        for rule in [Rule::Fastened, Rule::Carried, Rule::Bound, Rule::Tied] {
            let us = median(
                (0..200)
                    .map(|_| {
                        let t0 = gv_core::perf::now();
                        let set = connected_set(&app.world, blocks[0], rule);
                        let dt = gv_core::perf::now() - t0;
                        assert_eq!((set.bodies.len(), set.connectors.len(), set.cut), (n, n - 1, false));
                        dt * 1e6
                    })
                    .collect(),
            );
            line += &format!(" {} {us:.0}", rule.name());
            tied = us;
        }
        // The two functions it replaced (tests/oracle: word for word, in this profile too).
        let old = |f: fn(&gv_core::World, Entity) -> Vec<Entity>| {
            median(
                (0..20)
                    .map(|_| {
                        let t0 = gv_core::perf::now();
                        let set = f(&app.world, blocks[0]);
                        let dt = gv_core::perf::now() - t0;
                        assert_eq!(set.len(), n);
                        dt * 1e6
                    })
                    .collect(),
            )
        };
        let (group_of, rigid_set) = (old(oracle::group_of), old(oracle::rigid_set));
        let api = median(
            (0..50)
                .map(|_| {
                    let t0 = gv_core::perf::now();
                    let r = call(app, "joint.connected", json!({"entity": blocks[n / 2], "rule": "tied"}));
                    let dt = gv_core::perf::now() - t0;
                    assert_eq!(r["bodies"].as_array().unwrap().len(), n);
                    dt * 1e6
                })
                .collect(),
        );
        let snap = median(
            (0..6)
                .map(|i| {
                    let t0 = gv_core::perf::now();
                    let r = call(app, "build.snap", json!({"entity": blocks[0], "delta": if i % 2 == 0 { 1 } else { -1 }}));
                    let dt = gv_core::perf::now() - t0;
                    assert_eq!(r["moved"].as_array().unwrap().len(), n);
                    dt * 1e3
                })
                .collect(),
        );
        // The tick while all of it is awake: the chain falls as one.
        call(app, "physics.set_gravity", json!({"gravity": [0.0, -0.981]}));
        step(app, 5);
        app.perf.reset();
        let ticks = 120;
        step(app, ticks);
        let ms = |name: &str| app.perf.systems.get(name).unwrap_or_else(|| panic!("{name} ran")).total_ms / ticks as f64;
        let tick = app.perf.tick.total_ms / ticks as f64;
        let awake = awake(app);
        eprintln!(
            "PERF [debug (deps opt-level 3)] chain of {n} welded blocks ({} connectors): connected_set µs (median of 200):{line}; {:.3} µs a member (tied); before the stage: group_of {group_of:.0} µs, rigid_set {rigid_set:.0} µs; joint.connected {api:.0} µs; build.snap of the chain {snap:.2} ms; awake {awake}: build.prepare {:.4} ms, build.follow {:.4} ms of a {tick:.3} ms tick ({:.2} % and {:.2} %)",
            n - 1,
            tied / (2 * n - 1) as f64,
            ms("build.prepare"),
            ms("build.follow"),
            100.0 * ms("build.prepare") / tick,
            100.0 * ms("build.follow") / tick
        );
        per_member.push(tied / (2 * n - 1) as f64);
    }
    // Proportional to bodies + connectors: eight times the chain, at most sixteen times the cost.
    assert!(per_member[3] < 2.0 * per_member[0], "µs a member at 128, 256, 512, 1024: {per_member:?}");
    // In this profile (the game's own code unoptimized) a workshop full of parts in one set
    // takes about 3.6 ms (the two functions it replaced: 7.6 ms each; at 128 parts 0.36 ms
    // against 0.19 ms); the bound is over twice that and is there to show a regression.
    assert!(per_member[3] * 2047.0 < 10_000.0, "connected_set of 1 024 welded parts: {:.0} µs", per_member[3] * 2047.0);
}
