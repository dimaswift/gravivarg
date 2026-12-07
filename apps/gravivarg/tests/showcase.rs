//! The start scene (packages/core/scenes/sandbox.scene.json) as a working machine, checked
//! through the engine API like an agent would: a paused nogpu engine with the repo packages and
//! the sandbox plugin, stepped with `sim.step` and inspected with `physics.body`,
//! `physics.joint`, `physics.stats` and `entity.get`. Native only (the binary's nogpu hash is
//! compared with wasm/node separately, see docs/systems/physics.md "Showcase").
use gv_core::{App, Value, json};
use gv_engine::{Engine, EngineConfig, Step};

const DT: f64 = 1.0 / 60.0;
/// Motor speed (rad/s) and reversal period (ticks) set in the scene.
const SPEED: f64 = 6.0;
const PERIOD: u64 = 240;
/// z12 pinion → z32 gear.
const RATIO: f64 = 12.0 / 32.0;
/// Fixed axle positions in the scene (metres).
const PINION_AXLE: [f64; 2] = [-0.084, 0.12];
const GEAR_AXLE: [f64; 2] = [-0.04, 0.12];
/// Inline slider-crank: crank 40 mm, con-rod 100 mm → slider x in [axle + 60 mm, axle + 140 mm].
const SLIDER_MIN: f64 = GEAR_AXLE[0] + 0.06;
const SLIDER_MAX: f64 = GEAR_AXLE[0] + 0.14;

fn packages() -> String {
    format!("{}/../../packages", env!("CARGO_MANIFEST_DIR"))
}

/// Paused nogpu engine with the sandbox plugin, booted: start scene loaded, colliders loaded.
fn booted() -> Engine {
    let args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", &format!("--packages={}", packages())]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    let mut e = Engine::new(cfg, |app| {
        app.add_plugin(gravivarg::sandbox::SandboxPlugin { mode: "test", marker: true });
    });
    for _ in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        let loaded = !e.app.world.find_by_name("pinion").is_empty();
        if loaded && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    assert!(!e.app.world.find_by_name("pinion").is_empty(), "the start scene did not load");
    assert_eq!(e.app.world.tick, 0, "paused: no ticks before the test steps");
    e
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn ent(app: &App, name: &str) -> Value {
    let v = app.world.find_by_name(name);
    assert_eq!(v.len(), 1, "one entity named {name}");
    serde_json::to_value(v[0]).unwrap()
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}"))
}

fn dist(a: &Value, b: &[f64; 2]) -> f64 {
    ((f(&a[0]) - b[0]).powi(2) + (f(&a[1]) - b[1]).powi(2)).sqrt()
}

/// One sample of the machine.
#[derive(Debug, Clone)]
struct Sample {
    tick: u64,
    pinion_rot: f64,
    pinion_w: f64,
    gear_rot: f64,
    gear_w: f64,
    slider_x: f64,
    slider_y: f64,
    /// Largest anchor separation over all joints (m).
    joint_gap: f64,
    /// Axle drift of the pinion and the gear (m).
    axle_drift: f64,
    /// Fastest linear speed of any machine part (m/s).
    max_speed: f64,
}

fn body(app: &mut App, name: &str) -> Value {
    let e = ent(app, name);
    call(app, "physics.body", json!({ "entity": e }))
}

fn sample(app: &mut App) -> Sample {
    let (p, g, s) = (body(app, "pinion"), body(app, "crank_gear"), body(app, "slider"));
    let parts: Vec<Value> = ["pinion", "crank_gear", "crank", "conrod", "slider"].iter().map(|n| body(app, n)).collect();
    let max_speed = parts.iter().map(|b| (f(&b["linvel"][0]).powi(2) + f(&b["linvel"][1]).powi(2)).sqrt()).fold(0.0, f64::max);
    let mut joint_gap: f64 = 0.0;
    for j in ["motor", "crank_gear_axle", "crank_weld", "crank_pin", "wrist_pin"] {
        let je = ent(app, j);
        let st = call(app, "physics.joint", json!({ "joint": je }));
        assert_eq!(st["active"], true, "{j}: {st:#}");
        assert!(st["error"].is_null(), "{j}: {st:#}");
        let a = &st["anchors_world"];
        joint_gap = joint_gap.max(dist(&a[0], &[f(&a[1][0]), f(&a[1][1])]));
    }
    Sample {
        tick: app.world.tick,
        pinion_rot: f(&p["rot"]),
        pinion_w: f(&p["angvel"]),
        gear_rot: f(&g["rot"]),
        gear_w: f(&g["angvel"]),
        slider_x: f(&s["pos"][0]),
        slider_y: f(&s["pos"][1]),
        joint_gap,
        axle_drift: dist(&p["pos"], &PINION_AXLE).max(dist(&g["pos"], &GEAR_AXLE)),
        max_speed,
    }
}

/// 1200 ticks (20 s): the pinion turns at the motor speed, the z32 counter-rotates at 12/32 of
/// it through the involute teeth (no slip), the slider reciprocates over the full stroke, the
/// script reverses the motor every 4 s, nothing explodes or tunnels, loose parts settle.
#[test]
fn showcase_machine_works() {
    let mut e = booted();
    let app = &mut e.app;
    call(app, "sim.step", json!({"ticks": 1}));

    // The scene's resource patch reached rapier.
    let st = call(app, "physics.stats", json!({}));
    assert!((f(&st["integration"]["applied"]["length_unit"]) - 0.05).abs() < 1e-6, "{st:#}");
    assert_eq!(st["integration"]["applied"]["num_solver_iterations"], 8);
    assert_eq!(st["settings_pending"], false);
    assert_eq!(st["collider_errors"], json!([]), "{st:#}");
    assert_eq!(st["joint_errors"], json!([]), "{st:#}");
    assert_eq!(st["pending_colliders"], json!([]), "{st:#}");

    let mut samples = vec![sample(app)];
    while app.world.tick < 1200 {
        call(app, "sim.step", json!({"ticks": 1}));
        samples.push(sample(app));
    }
    let at = |t: u64| samples.iter().find(|s| s.tick == t).unwrap().clone();

    // No explosion, no joint separation, axles stay put (meshing distance kept).
    for s in &samples {
        assert!(s.joint_gap < 1e-3, "joint anchors {:.2} mm apart at tick {}", s.joint_gap * 1e3, s.tick);
        assert!(s.axle_drift < 5e-4, "axle drift {:.2} mm at tick {}", s.axle_drift * 1e3, s.tick);
        assert!(s.max_speed < 1.0, "part speed {:.2} m/s at tick {}", s.max_speed, s.tick);
        assert!((s.slider_y - 0.12).abs() < 5e-4, "slider left its rail at tick {}: y = {}", s.tick, s.slider_y);
        assert!(s.slider_x > SLIDER_MIN - 0.002 && s.slider_x < SLIDER_MAX + 0.002, "slider x {} at tick {}", s.slider_x, s.tick);
    }

    // Each motor phase (skipping 30 ticks of spin-up after a reversal): the pinion turns at the
    // motor speed in the commanded direction, the gear the other way at 12/32 of the angle.
    for phase in 0..5u64 {
        let dir = if phase % 2 == 0 { 1.0 } else { -1.0 };
        let (t0, t1) = (phase * PERIOD + 30, phase * PERIOD + PERIOD - 10);
        let (a, b) = (at(t0), at(t1));
        let dp = b.pinion_rot - a.pinion_rot;
        let dg = b.gear_rot - a.gear_rot;
        let w = dp / ((t1 - t0) as f64 * DT);
        assert!((w - dir * SPEED).abs() < 0.1 * SPEED, "phase {phase}: pinion averages {w:.3} rad/s, want {}", dir * SPEED);
        let ratio = -dg / dp;
        assert!((ratio - RATIO).abs() < 0.01 * RATIO, "phase {phase}: gear/pinion angle ratio {ratio:.4}, want -{RATIO} (teeth slipped?)");
        let window = samples.iter().filter(|s| s.tick >= t0 && s.tick < t1);
        let (n, sum_g, sum_p) = window.fold((0.0, 0.0, 0.0), |(n, g, p), s| (n + 1.0, g + s.gear_w, p + s.pinion_w));
        assert!(sum_g / n * dir < 0.0, "phase {phase}: the gear must counter-rotate ({})", sum_g / n);
        assert!((sum_p / n - dir * SPEED).abs() < 0.15 * SPEED, "phase {phase}: mean pinion speed {}", sum_p / n);
    }

    // The slider reciprocates over the full 80 mm stroke, many times.
    let (lo, hi) = samples.iter().fold((f64::MAX, f64::MIN), |(lo, hi), s| (lo.min(s.slider_x), hi.max(s.slider_x)));
    assert!((lo - SLIDER_MIN).abs() < 0.002 && (hi - SLIDER_MAX).abs() < 0.002, "stroke {lo:.4}..{hi:.4}");
    let mut turns = 0;
    for w in samples.windows(3) {
        let at_end = (w[1].slider_x - SLIDER_MIN).min(SLIDER_MAX - w[1].slider_x) < 0.005;
        if (w[1].slider_x - w[0].slider_x) * (w[2].slider_x - w[1].slider_x) < 0.0 && at_end {
            turns += 1;
        }
    }
    assert!(turns >= 8, "slider turned around {turns} times at the stroke ends");

    // The motor script reversed it at ticks 240, 480, 720, 960 and 1200.
    let motor = ent(app, "motor");
    let got = call(app, "entity.get", json!({"entity": motor}));
    let script = &got["components"]["script.Script"];
    assert_eq!(script["enabled"], true, "{got:#}");
    assert_eq!(script["vars"]["reversals"], 5, "{got:#}");
    assert_eq!(script["vars"]["dir"], -1, "{got:#}");

    // Loose parts fell onto the bench, stayed between the stops and came to rest.
    for name in ["loose_gear", "loose_beam", "loose_beam_5", "loose_pinion", "loose_beam_11"] {
        let b = body(app, name);
        let (x, y) = (f(&b["pos"][0]), f(&b["pos"][1]));
        let v = (f(&b["linvel"][0]).powi(2) + f(&b["linvel"][1]).powi(2)).sqrt();
        assert!(y > 0.0 && y < 0.06 && x.abs() < 0.24, "{name} at ({x:.3}, {y:.3})");
        assert!(b["sleeping"] == true || v < 0.01, "{name} still moving at {v:.4} m/s");
    }
}

/// Same machine, same ticks, same hash (no hidden state); a snapshot restored mid-run continues
/// byte-identically.
#[test]
fn showcase_is_deterministic() {
    let mut a = booted();
    let mut b = booted();
    call(&mut a.app, "sim.step", json!({"ticks": 300}));
    let snap = a.app.snapshot().unwrap();
    call(&mut a.app, "sim.step", json!({"ticks": 300}));
    call(&mut b.app, "sim.step", json!({"ticks": 600}));
    assert_eq!(a.app.state_hash_hex(), b.app.state_hash_hex(), "two runs diverged");
    let h = a.app.state_hash_hex();
    a.app.restore(&snap).unwrap();
    call(&mut a.app, "sim.step", json!({"ticks": 300}));
    assert_eq!(a.app.state_hash_hex(), h, "snapshot continuation diverged");
}

/// Prints a trace for tuning the scene: `cargo test -p gravivarg --test showcase -- --ignored --nocapture`.
#[test]
#[ignore]
fn showcase_trace() {
    let mut e = booted();
    let app = &mut e.app;
    for k in 0..=40 {
        call(app, "sim.step", json!({"ticks": if k == 0 { 1 } else { 30 }}));
        let s = sample(app);
        println!(
            "t={:4} pinion rot {:8.3} w {:7.3} | gear rot {:8.3} w {:7.3} | slider x {:.4} | gap {:.2} mm | drift {:.3} mm | vmax {:.3}",
            s.tick,
            s.pinion_rot,
            s.pinion_w,
            s.gear_rot,
            s.gear_w,
            s.slider_x,
            s.joint_gap * 1e3,
            s.axle_drift * 1e3,
            s.max_speed
        );
    }
}
