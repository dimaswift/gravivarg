//! What docks, watches and power cost (docs/systems/dock.md, sense.md, power.md, "Cost"), by
//! the per-system clock in the test profile: at rest while a machine runs elsewhere, while
//! currents change, and in the rover and rope scenes against the workshop before the stage;
//! and worlds without docks, watches or power hash the same with the stage's plugins and
//! without them. Natively and as wasm under node (`cargo wtest -p gravivarg --test
//! circuit_cost`).
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};

mod stress;
use stress::*;
mod docks;
use docks::*;
mod powers;
use powers::*;

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

/// `n` nets of a battery wired to a hub (a socket block), a switch from the hub to a lamp's node
/// (closed or open), a watch on each lamp's `on` (power_state.rs's world with watches). Returns
/// the plugs and the lamps.
fn nets_of_three(app: &mut App, n: usize, closed: bool) -> (Vec<Entity>, Vec<Entity>) {
    let (mut plugs, mut lamps) = (Vec::new(), Vec::new());
    for i in 0..n {
        let (layer, col) = ((i % 8) as i32, (i / 8) as f32);
        let x = -9.0 + col * 0.15;
        let (_, bs) = battery(app, [x, 0.0121], layer, 9.0, 1.0, 1000.0, 1000.0);
        let (hub, hs) = device(app, [x + 0.06, 0.0121], layer, None);
        let (_, p) = wire(app, bs, hs);
        let node = thing(app, "node", json!({}));
        let l = thing(
            app,
            "lamp",
            json!({"power.Load": {"resistance": 89.0, "rated": 9.0, "node": node},
                   "sense.Watch": {"source": {"component": "power.Load", "pointer": "/on"}, "op": "==", "value": 1.0, "signal": ["lit", "dark"]}}),
        );
        thing(app, "switch", json!({"power.Switch": {"a": hub, "b": node, "closed": closed}}));
        plugs.extend(p);
        lamps.push(l);
    }
    (plugs, lamps)
}

fn rest_world(name: &str, power: Option<bool>) -> (Engine, Vec<Entity>) {
    let mut e = power_engine(name, true);
    let app = &mut e.app;
    floor(app, -10.0, 10.0, 0.0);
    let bodies = match power {
        None => (0..200).map(|i| spawn(app, "block", [-9.0 + (i / 8) as f32 * 0.075, 0.0121], i % 8)).collect(),
        Some(closed) => nets_of_three(app, 100, closed).0,
    };
    let mut t = 0;
    while !bodies.iter().all(|b| sleeping(app, *b)) {
        step(app, 10);
        t += 10;
        assert!(t <= 2000, "asleep");
    }
    step(app, 5);
    (e, bodies)
}

// ------------------------------------------------------------------------------------ cost

/// The mean of `frames` frames of the per-system clock of `names` (and the whole tick).
fn clock(e: &mut Engine, frames: usize, names: &[&str]) -> Vec<f64> {
    let mut sum = vec![0.0; names.len() + 1];
    for _ in 0..frames {
        assert_eq!(e.frame(DT), Step::Continue);
        for (k, n) in names.iter().enumerate() {
            sum[k] += e.app.perf.systems.get(*n).map_or(0.0, |p| p.last_ms);
        }
        sum[names.len()] += e.app.perf.tick.last_ms;
    }
    sum.iter().map(|s| s / frames as f64).collect()
}

fn lowest(e: &mut Engine, names: &[&str]) -> Vec<f64> {
    let runs: Vec<Vec<f64>> = (0..3).map(|_| clock(e, 60, names)).collect();
    (0..=names.len()).map(|k| runs.iter().map(|r| r[k]).fold(f64::INFINITY, f64::min)).collect()
}

const NEW: [&str; 5] = ["dock.update", "dock.out", "sense.update", "power.solve", "power.book"];

/// The new systems at rest while something unrelated moves: 100 nets at rest as in the test
/// above (200 docked plugs, 100 open switches, 100 field watches, and 100 joint watches on the
/// batteries' docks), and a welded arm turned by a
/// self-powered hinge elsewhere (its weld's `joint.Stress` is written in every tick, as any
/// running machine with a weld writes it). Docs (dock.md, sense.md, power.md "Cost") state
/// what each costs at rest: dock.update 0.026 ms, sense.update 0.12 ms (200 watches),
/// power.solve and power.book 0.006 ms each. Measured, by the per-system clock, the lowest
/// of three runs of 60 frames. (Stage 6 review: dock.update ran every pass while any loaded
/// joint wrote its Stress, 0.4 ms.)
#[test]
fn the_new_systems_at_rest_cost_what_the_docs_say_while_a_machine_runs_elsewhere() {
    let mut got = Vec::new();
    // The arm: none, welded with a strength (a joint.Stress), welded without (no Stress); or a
    // socket block turned on a motor pin with a plug docked in it (a dock's Stress, as a cart
    // that carries its battery wired to its motor has).
    for (arm, strength) in [(false, true), (true, true), (true, false), (false, false)] {
        let spinning_dock = !arm && !strength;
        let (mut e, _) = rest_world(&format!("cc_cost_arm_{arm}_{strength}"), Some(false));
        let app = &mut e.app;
        // A watch on the force of each battery's dock (100 joint watches, at rest).
        let joints: Vec<Entity> = app
            .world
            .store::<gravivarg::dock::Socket>()
            .iter()
            .filter(|(_, s)| app.world.has::<gravivarg::power::Source>(s.host))
            .filter_map(|(_, s)| s.joint)
            .collect();
        assert_eq!(joints.len(), 100);
        for j in joints {
            call(app, "sense.watch", json!({"entity": j, "source": {"joint": "force"}, "op": ">", "value": 100.0}));
        }
        step(app, 5);
        if arm {
            let rod = spawn(app, "rod_11", [5.0, 0.3], 1);
            call(app, "joint.make", json!({"kind": "hinge", "a": rod, "at": [5.0, 0.3], "motor": true, "speed": 3.0, "max_torque": 5.0}));
            let tip = spawn(app, "rod_5", [5.0 + 0.0555 + 0.0255 + 0.0005, 0.3], 1);
            let mut p = json!({"kind": "weld", "a": rod, "b": tip, "at": [5.0 + 0.0555, 0.3]});
            if strength {
                p["strength"] = json!(1000.0);
            }
            call(app, "joint.make", p);
            step(app, 30);
            let v = app.world.store_version::<gravivarg::joint::Stress>();
            step(app, 1);
            assert_eq!(
                v != app.world.store_version::<gravivarg::joint::Stress>(),
                strength,
                "the arm's weld writes its Stress in every tick (when it has one)"
            );
        }
        if spinning_dock {
            let blk = ents(&call(app, "build.spawn", json!({"kind": "socket_block", "pos": [5.0, 0.3], "layer": 1}))["entities"]);
            call(app, "build.axle", json!({"at": [5.0, 0.3], "part": blk[0], "motor": true, "speed": 3.0, "max_torque": 5.0}));
            let p = plug_over(app, [5.0, 0.3], 1, 0.0);
            step(app, 30);
            assert_eq!(pair(app, blk[1]).0, Some(p), "the plug docked in the turning block");
            let v = app.world.store_version::<gravivarg::joint::Stress>();
            step(app, 1);
            assert_ne!(v, app.world.store_version::<gravivarg::joint::Stress>(), "the turning dock writes its Stress in every tick");
        }
        call(app, "sim.resume", json!({}));
        let ms = lowest(&mut e, &NEW);
        eprintln!(
            "COST at rest, arm {arm} (its weld has a Stress: {strength}; a turning dock instead: {spinning_dock}): {:?} (tick {:.3} ms)",
            NEW.iter().zip(&ms).collect::<Vec<_>>(),
            ms[NEW.len()]
        );
        got.push(ms);
    }
    // About ten times the documented at-rest costs (the docs' own bound: dock.out 0.0003 ms,
    // dock.md); power.solve and power.book 0.006 ms each, native and wasm.
    let bounds = [0.26, 0.003, 1.2, 0.06, 0.06];
    let mut over = Vec::new();
    for (k, name) in NEW.iter().enumerate() {
        for (j, what) in [(1, "an arm with a stressed weld"), (2, "an arm with a plain weld"), (3, "a block with a docked plug turning")] {
            if got[j][k] > bounds[k] {
                over.push(format!(
                    "{name}: {:.4} ms at rest while {what} runs elsewhere (asleep world {:.4} ms; ten times the docs: {} ms)",
                    got[j][k], got[0][k], bounds[k]
                ));
            }
        }
    }
    assert!(over.is_empty(), "{}", over.join("\n"));
}

/// The new systems while currents change: 100 lit nets, one net of a battery and 999 lamps
/// (power.md's net of 1000 devices), and 100 lit nets whose switches are all flipped in every
/// tick; power.solve and power.book together against the bounds of power_state.rs's
/// `what_power_costs_a_tick` (about ten times what power.md says; tests/powers/mod.rs).
#[test]
fn the_new_systems_cost_what_the_docs_say_while_currents_change() {
    let names = NEW;
    let mut lines = Vec::new();
    // 100 lit.
    let (mut e, _) = rest_world("cc_cost_lit", Some(true));
    call(&mut e.app, "sim.resume", json!({}));
    let lit = lowest(&mut e, &names);
    lines.push(("100 lit nets", lit[3] + lit[4], BOUND_LIT, lit.clone()));
    // 100 flipped in every tick.
    let switches: Vec<Entity> = e.app.world.store::<gravivarg::power::Switch>().iter().map(|(s, _)| s).collect();
    let mut flipped = vec![f64::INFINITY; names.len() + 1];
    for _ in 0..3 {
        let mut sum = vec![0.0; names.len() + 1];
        for k in 0..60 {
            for s in &switches {
                call(&mut e.app, "power.set", json!({"switch": s, "closed": k % 2 == 0}));
            }
            assert_eq!(e.frame(DT), Step::Continue);
            for (j, n) in names.iter().enumerate() {
                sum[j] += e.app.perf.systems.get(*n).map_or(0.0, |p| p.last_ms);
            }
            sum[names.len()] += e.app.perf.tick.last_ms;
        }
        for j in 0..sum.len() {
            flipped[j] = flipped[j].min(sum[j] / 60.0);
        }
    }
    lines.push(("100 lit nets flipped every tick", flipped[3] + flipped[4], BOUND_CHANGING, flipped.clone()));
    // One net of 1000.
    let mut e = power_engine("cc_cost_big", false);
    let app = &mut e.app;
    let (b, _) = battery(app, [0.0, 0.1], 1, 9.0, 1.0, 1e6, 1e6);
    for _ in 0..999 {
        thing(app, "lamp", json!({"power.Load": {"resistance": 8900.0, "rated": 9.0, "node": b}}));
    }
    step(app, 5);
    call(app, "sim.resume", json!({}));
    let big = lowest(&mut e, &names);
    lines.push(("one net of 1000", big[3] + big[4], BOUND_BIG, big.clone()));
    let mut over = Vec::new();
    for (what, ms, bound, all) in &lines {
        eprintln!(
            "COST {what}: {:?} (tick {:.3} ms)",
            names.iter().zip(all.iter()).map(|(n, v)| format!("{n} {v:.4}")).collect::<Vec<_>>(),
            all[names.len()]
        );
        if ms > bound {
            over.push(format!("{what}: power.solve and power.book {ms:.3} ms, over {bound} ms"));
        }
    }
    assert!(over.is_empty(), "{}", over.join("\n"));
}

/// An engine set up like the game executable but without the stage's plugins (dock, sense,
/// power): the workshop as it was before the stage, for comparison. The `tool` plugin of stage 7
/// is in both: the workshop's kit has a torch and a screwdriver, which need it.
fn engine_without_stage(scene: Option<&str>, stage: bool) -> Engine {
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=error", &format!("--packages={}", packages().display())]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend(scene.map(|s| format!("--scene={s}")));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| {
        if stage {
            gravivarg::add_plugins_for(app, "test", boots.as_deref());
            return;
        }
        let marker = boots.as_deref().is_none_or(|s| s == gravivarg::SHOWCASE_SCENE);
        let project = match boots.as_deref() {
            Some("none") => None,
            Some(s) => Some(s.to_string()),
            None => Some(gravivarg::SHOWCASE_SCENE.to_string()),
        };
        app.add_plugin(gravivarg::sandbox::SandboxPlugin { mode: "test", marker })
            .add_plugin(gravivarg::body::BodyPlugin)
            .add_plugin(gravivarg::effect::EffectPlugin)
            .add_plugin(gravivarg::build::BuildPlugin)
            .add_plugin(gravivarg::joint::JointPlugin)
            .add_plugin(gravivarg::machine::MachinePlugin)
            .add_plugin(gravivarg::hand::HandPlugin)
            .add_plugin(gravivarg::tool::ToolPlugin)
            .add_plugin(gravivarg::editor::EditorPlugin)
            .add_plugin(gravivarg::project::ProjectPlugin { scene: project });
    });
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        let ready = scene == Some("none") || !e.app.world.find_by_name("bench").is_empty();
        if i > 2 && ready && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    e
}

/// tests/perf.rs's rover scene: a rover on two self-powered motors over a pile of 85 marbles.
fn rover(e: &mut Engine) {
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
}

/// tests/perf.rs's rope scene: 85 ropes (12 segments each) dropped on a floor.
fn ropes(e: &mut Engine) {
    let app = &mut e.app;
    let path = packages().join("core/scenes/workshop.scene.json");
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
}

/// A tick of the rover scene and of the rope scene with the stage's plugins and without them
/// (the workshop as it was before the stage): the whole tick, the lowest of three runs of 60
/// frames, interleaved twice. What the stage adds to a world without docks, watches or power is what its systems
/// cost when they have nothing to do, and what `build.follow` and the hand pay for them.
#[test]
fn a_tick_of_the_rover_and_the_rope_scenes_against_the_workshop_before_the_stage() {
    let mut lines = Vec::new();
    for (name, scene) in [("rover", None), ("ropes", Some("none"))] {
        let mut best = [f64::INFINITY; 2];
        let mut news = vec![0.0; NEW.len()];
        let mut follow = [f64::INFINITY; 2];
        for _round in 0..2 {
            for (k, stage) in [true, false].into_iter().enumerate() {
                let mut e = engine_without_stage(scene, stage);
                if name == "rover" {
                    rover(&mut e)
                } else {
                    ropes(&mut e)
                }
                assert_eq!(e.app.last_panic, None, "{name} stage {stage}");
                call(&mut e.app, "sim.resume", json!({}));
                let mut names = NEW.to_vec();
                names.push("build.follow");
                let ms = lowest(&mut e, &names);
                best[k] = best[k].min(ms[names.len()]);
                follow[k] = follow[k].min(ms[NEW.len()]);
                if stage {
                    news.copy_from_slice(&ms[..NEW.len()]);
                }
            }
        }
        let line = format!(
            "{name}: tick {:.3} ms with the stage, {:.3} ms without ({:+.1} %); build.follow {:.4} / {:.4} ms; the new systems {:?}",
            best[0],
            best[1],
            100.0 * (best[0] / best[1] - 1.0),
            follow[0],
            follow[1],
            NEW.iter().zip(&news).map(|(n, v)| format!("{n} {v:.4}")).collect::<Vec<_>>()
        );
        eprintln!("SCENE {line}");
        lines.push((name, best, news));
    }
    for (name, _, news) in &lines {
        let sum: f64 = news.iter().sum();
        assert!(sum < 0.02, "{name}: the new systems cost {sum} ms a tick with nothing to do");
    }
}

/// Old worlds run with their old hashes: the rover scene and the rope scene (no dock, watch or
/// power in them) give the same state hash at every 10th tick with the stage's plugins and
/// without them (the workshop as it was before the stage), and a snapshot of the world without
/// them restores into the world with them and runs on with the same hashes.
#[test]
fn worlds_without_docks_watches_or_power_hash_the_same_with_the_stage_and_without() {
    for (name, scene) in [("rover", None), ("ropes", Some("none"))] {
        let mut runs = Vec::new();
        let mut engines = Vec::new();
        for stage in [true, false] {
            let mut e = engine_without_stage(scene, stage);
            if name == "rover" {
                rover(&mut e)
            } else {
                ropes(&mut e)
            }
            let mut hashes = vec![e.app.state_hash_hex()];
            for _ in 0..12 {
                step(&mut e.app, 10);
                hashes.push(e.app.state_hash_hex());
            }
            assert_eq!(e.app.last_panic, None);
            runs.push(hashes);
            engines.push(e);
        }
        eprintln!("OLD {name}: with the stage {:?}, without {:?}", &runs[0][..3], &runs[1][..3]);
        assert_eq!(runs[0], runs[1], "{name}: the stage's plugins change the hashes of a world without docks, watches or power");
        let image = engines[1].app.snapshot().unwrap();
        let (with, without) = engines.split_at_mut(1);
        with[0].app.restore(&image).unwrap();
        for _ in 0..6 {
            step(&mut with[0].app, 10);
            step(&mut without[0].app, 10);
            assert_eq!(with[0].app.state_hash_hex(), without[0].app.state_hash_hex(), "{name}: restored into the stage's world");
        }
    }
}
