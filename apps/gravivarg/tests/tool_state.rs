//! Stage 7 of ADR 0009, part A: where tools live (docs/systems/tool.md, "State"). Every method
//! a tool adds, called between ticks, under principle 5; a session in which hands and agents
//! work every test tool gives the same hashes and signals after a restore at every tick,
//! through `project.save` / `project.open`, and with frames; a world at rest with tools writes
//! nothing; what the tool systems cost by the per-system clock. Natively and as wasm under node.
mod stress;
mod tooling;
use gravivarg::tool::{Kit, Shown, Spent, Tool};
use gv_core::{App, Entity, Value, json};
use gv_engine::Engine;
use stress::*;
use tooling::*;

// ------------------------------------------------------------------------------------ principle 5

/// What principle 5 and the session work on: player 1 holds a loaded welder at a seam; a driver
/// with screws over two stacked plates; a cutter at a weld; a maker in the open; the wand by a
/// plate; a welder lying loose by a rod.
struct Little {
    welder: Entity,
    driver: Entity,
    cutter: Entity,
    maker: Entity,
    wand: Entity,
    loose: Entity,
    rod: Entity,
}

fn little_world(app: &mut App) -> Little {
    let seam = [0.1, 0.1];
    plates(app, seam, 0);
    let welder = tool_at(app, "test_welder", [0.08, 0.2], 0, 0.0);
    call(app, "tool.load", json!({"tool": welder, "kind": "test_rod", "count": 2}));
    let at = [0.1, -0.1];
    spawn(app, "test_plate", at, 1);
    spawn(app, "test_plate", at, 0);
    let driver = tool_at(app, "test_driver", at, 2, 0.0);
    call(app, "tool.load", json!({"tool": driver, "kind": "test_screw", "count": 2}));
    let (p, q) = plates(app, [0.3, 0.1], 1);
    make(app, json!({"kind": "weld", "a": p, "b": q, "at": [0.292, 0.1]}));
    let cutter = tool_at(app, "test_cutter", seam_tip([0.3, 0.1]), 1, 0.0);
    let maker = tool_at(app, "test_maker", [0.3, -0.2], 1, 0.0);
    spawn(app, "test_plate", [0.512, -0.2], 1);
    let wand = tool_at(app, "test_wand", [0.5, -0.2], 1, 0.0);
    let rod = spawn(app, "test_rod", [0.1, -0.4], 1);
    let loose = tool_at(app, "test_welder", [0.09, -0.4], 1, 0.0);
    step(app, 1);
    take(app, 1, [0.037, 0.2], 0);
    carry_tip(app, 1, "test_welder", seam_tip(seam));
    Little { welder, driver, cutter, maker, wand, loose, rod }
}

/// Principle 5: each method that writes, called between ticks; a snapshot; 40 ticks and a hash;
/// restored, the same 40 ticks give the same hash and say the same. A hand's methods queue
/// input (`input.player`: host input, like a key, not world state) that lands in the next tick:
/// for them the snapshot is taken after that tick.
#[test]
fn tool_methods_between_ticks_restore_to_the_same_hashes() {
    let mut e = tool_engine("p5");
    let app = &mut e.app;
    let heard = ears(app, TOOL_SIGNALS);
    let w = little_world(app);
    let calls: Vec<(&str, Value)> = vec![
        ("hand.work", json!({"on": true})),
        ("tool.use", json!({"tool": w.welder, "ticks": 10})),
        ("tool.use", json!({"tool": w.driver})),
        ("tool.use", json!({"tool": w.cutter})),
        ("tool.use", json!({"tool": w.maker})),
        ("tool.use", json!({"tool": w.wand})),
        ("tool.use", json!({"tool": w.loose, "on": w.rod})),
        ("tool.load", json!({"tool": w.driver, "kind": "test_bolt", "count": 2})),
        ("tool.load", json!({"tool": w.loose, "kind": "test_rod"})),
        ("hand.grab", json!({"on": false})),
    ];
    let base = app.snapshot().unwrap();
    for (m, q) in &calls {
        app.restore(&base).unwrap();
        heard.borrow_mut().clear();
        call(app, m, q.clone());
        if m.starts_with("hand.") {
            step(app, 1);
        }
        let said0 = heard.borrow().len();
        let image = app.snapshot().unwrap();
        step(app, 40);
        let h1 = app.state_hash_hex();
        let (said_all, said1) = (heard.borrow().clone(), heard.borrow()[said0..].to_vec());
        app.restore(&image).unwrap();
        heard.borrow_mut().clear();
        step(app, 40);
        assert_eq!(app.state_hash_hex(), h1, "{m} {q}");
        assert_eq!(*heard.borrow(), said1, "{m} {q}: what was said");
        let said1 = said_all;
        eprintln!("P5 {m} {q}: {} signals in 40 ticks", said1.len());
        assert!(!said1.is_empty() || *m == "tool.load" || *m == "hand.grab", "{m} {q} did something");
    }
    // A hand's work let go between ticks, and the grab of a tool (it snaps to the grip).
    app.restore(&base).unwrap();
    call(app, "hand.work", json!({"on": true}));
    step(app, 10);
    for (m, q) in [("hand.work", json!({"on": false})), ("hand.grab", json!({"on": false}))] {
        let image = app.snapshot().unwrap();
        call(app, m, q.clone());
        step(app, 1);
        let mid = app.snapshot().unwrap();
        step(app, 30);
        let h1 = app.state_hash_hex();
        app.restore(&mid).unwrap();
        step(app, 30);
        assert_eq!(app.state_hash_hex(), h1, "{m} {q} mid-work");
        app.restore(&image).unwrap();
    }
}

// ------------------------------------------------------------------------------------ the session

const SESSION_TICKS: u64 = 140;

/// The session's last state hash: the same natively and as wasm under node. It was
/// 708000afab394b18 until part B of stage 7 gave the core package its tools: the world's
/// `tool.Kit` holds the torch and the screwdriver next to the test tools since; and
/// a2721d95820cc8c9 until stage 7's review, which changed the core kit's table (the torch's
/// load got a point, the screwdriver's verbs an effect) and made `tool.use` hold the tool it
/// works still (`tool.Steady`: the driver, the wand, the maker, the cutter and the loose
/// welder are kinematic while they work) and refused the welder's second join at its own weld
/// before it starts.
const SESSION_HASH: &str = "e2e073bc3aaddc38";

type Action = Box<dyn Fn(&mut App)>;

/// The session: player 1 works its welder at the seam (5), lets go at 15 (the progress lost),
/// holds again at 20 (welded at 49); the driver screws its plates (tool.use at 10, 20 ticks)
/// and takes the screw out again (40); the wand works at 30; the maker makes a pellet (60) and
/// removes it (70); the cutter cuts the stock weld (80); the loose welder loads its rod (85);
/// player 1 works again at 95 and drops the welder at 105 (the work stops).
fn session(app: &mut App) -> Vec<(u64, Action)> {
    let w = little_world(app);
    let t0 = app.world.tick;
    let Little { driver, cutter, maker, wand, loose, .. } = w;
    let work = |on: bool| -> Action { Box::new(move |app: &mut App| drop(call(app, "hand.work", json!({"on": on})))) };
    let using = |tool: Entity| -> Action { Box::new(move |app: &mut App| drop(call(app, "tool.use", json!({"tool": tool})))) };
    vec![
        (5, work(true)),
        (10, using(driver)),
        (15, work(false)),
        (20, work(true)),
        (30, using(wand)),
        (40, using(driver)),
        (60, using(maker)),
        (70, using(maker)),
        (80, using(cutter)),
        (85, using(loose)),
        (90, work(false)),
        (95, work(true)),
        (105, Box::new(|app: &mut App| drop(call(app, "hand.grab", json!({"on": false}))))),
    ]
    .into_iter()
    .map(|(at, act)| (t0 + at, act))
    .collect()
}

fn session_engine(name: &str) -> Engine {
    let mut e = tool_engine(name);
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    e
}

fn run_plan(e: &mut Engine, plan: &[(u64, Action)], to: u64, frames: bool, mut each: impl FnMut(&mut App)) {
    while e.app.world.tick < to {
        let t = e.app.world.tick;
        for (at, act) in plan {
            if *at == t {
                act(&mut e.app);
            }
        }
        step(&mut e.app, 1);
        assert_eq!(e.app.last_panic, None, "a system panicked at tick {}", e.app.world.tick);
        if frames {
            assert_eq!(e.frame(DT), gv_engine::Step::Continue);
        }
        each(&mut e.app);
    }
}

/// The tools as the API shows them.
fn tools_now(app: &mut App) -> String {
    let list = call(app, "tool.list", json!({"limit": 2048}));
    format!("{list} {}", call(app, "joint.list", json!({})))
}

fn session_run(name: &str, frames: bool) -> (Vec<String>, Vec<String>, u64) {
    let mut e = session_engine(name);
    let heard = ears(&mut e.app, TOOL_SIGNALS);
    let plan = session(&mut e.app);
    let start = e.app.world.tick;
    let mut hashes = vec![e.app.state_hash_hex()];
    run_plan(&mut e, &plan, start + SESSION_TICKS, frames, |app| hashes.push(app.state_hash_hex()));
    let said: Vec<String> = heard.borrow().iter().map(|x| format!("{} {} {} {}", x.0 - start, x.1, x.2, x.3)).collect();
    (hashes, said, start)
}

/// The session says what it is meant to, and the same with frames between its ticks.
#[test]
fn the_tool_session_says_what_it_should_with_and_without_frames() {
    let (hashes, said, _) = session_run("session_plain", false);
    let (with_frames, said_f, _) = session_run("session_frames", true);
    assert_eq!(hashes, with_frames, "frames change nothing");
    assert_eq!(said, said_f);
    assert_eq!(hashes.last().unwrap(), SESSION_HASH, "natively and in wasm");
    eprintln!("SESSION said:\n  {}", said.join("\n  "));
    let has = |name: &str, what: &str| said.iter().filter(|s| s.split(' ').nth(2) == Some(name) && s.contains(what)).count();
    for (name, what, n) in [
        ("tool_done", "\"verb\":\"join\"", 2),
        ("tool_done", "\"kind\":\"weld\",\"made\"", 1),
        ("tool_done", "\"verb\":\"unjoin\"", 2),
        ("tool_done", "\"verb\":\"spawn\"", 1),
        ("tool_done", "\"verb\":\"destroy\"", 1),
        ("tool_done", "\"verb\":\"load\"", 1),
        ("tool_done", "\"verb\":\"signal\"", 1),
        ("tool_work", "probe", 3),
        // Let go at 15 and held again at 20: started again. Held again at 95 at the seam it
        // welded at 50: refused before it starts (since stage 7's review; it used to start and
        // be dropped at 105, never done, as `joint.make` would have refused it at the end).
        ("tool_started", "\"verb\":\"join\"", 3),
        ("tool_refused", "", 1),
        ("tool_refused", "\"note\":\"the two parts are already fixed together here\"", 1),
    ] {
        assert_eq!(has(name, what), n, "{name} {what}:\n{}", said.join("\n"));
    }
    let weld = said.iter().find(|s| s.contains("\"kind\":\"weld\",\"made\"")).unwrap();
    assert!(weld.starts_with("50 "), "welded 30 ticks after the hold at 20: {weld}");
    eprintln!("SESSION final hash {}", hashes.last().unwrap());
}

/// The session restored at every tick runs on with the same hashes, says the same, and lists
/// the same tools right after the restore; the same through `project.save` / `project.open` at
/// every 10th tick.
#[test]
fn the_tool_session_is_the_same_after_a_restore_at_every_tick_and_a_project_save_and_open() {
    let mut e = session_engine("session_restore");
    let heard = ears(&mut e.app, TOOL_SIGNALS);
    let plan = session(&mut e.app);
    let start = e.app.world.tick;
    let to = start + SESSION_TICKS;
    let mut images: Vec<(u64, Vec<u8>, String, String)> =
        vec![(e.app.world.tick, e.app.snapshot().unwrap(), e.app.state_hash_hex(), tools_now(&mut e.app))];
    run_plan(&mut e, &plan, to, false, |app| {
        let d = tools_now(app);
        images.push((app.world.tick, app.snapshot().unwrap(), app.state_hash_hex(), d));
    });
    let said_all = heard.borrow().clone();
    let hashes: Vec<String> = images.iter().map(|i| i.2.clone()).collect();
    let mut bad = Vec::new();
    for (k, image) in images[..images.len() - 1].iter().enumerate() {
        heard.borrow_mut().clear();
        e.app.restore(&image.1).unwrap();
        if tools_now(&mut e.app) != image.3 {
            bad.push(format!("the tools right after a restore at tick {}", image.0));
        }
        let mut i = k;
        let mut wrong = None;
        run_plan(&mut e, &plan, to, false, |app| {
            i += 1;
            if wrong.is_none() && app.state_hash_hex() != hashes[i] {
                wrong = Some(app.world.tick);
            }
        });
        if let Some(t) = wrong {
            bad.push(format!("restored at tick {}: tick {t} has another hash", image.0));
        }
        let expected: Vec<_> = said_all.iter().filter(|s| s.0 > image.0).cloned().collect();
        if *heard.borrow() != expected {
            bad.push(format!("restored at tick {}: something else was said", image.0));
        }
    }
    for at in (1..SESSION_TICKS as usize).step_by(10) {
        e.app.restore(&images[at].1).unwrap();
        let name = format!("tools{at}");
        call(&mut e.app, "project.save", json!({"name": name}));
        e.app.restore(&images[0].1).unwrap();
        call(&mut e.app, "project.open", json!({"name": name}));
        assert_eq!(e.app.world.tick, images[at].0, "project opened at {at}");
        if e.app.state_hash_hex() != hashes[at] {
            bad.push(format!("project saved and opened at tick {at}: another hash"));
        }
        if tools_now(&mut e.app) != images[at].3 {
            bad.push(format!("project saved and opened at tick {at}: other tools"));
        }
        let mut i = at;
        let mut wrong = None;
        run_plan(&mut e, &plan, to, false, |app| {
            i += 1;
            if wrong.is_none() && app.state_hash_hex() != hashes[i] {
                wrong = Some(app.world.tick);
            }
        });
        if let Some(t) = wrong {
            bad.push(format!("project saved and opened at tick {at}: tick {t} has another hash"));
        }
    }
    eprintln!("restore: {} images, {} signals", images.len(), said_all.len());
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------------------------ at rest

/// The write version of the columns tools touch, and of the kit.
fn versions(app: &App) -> Vec<(&'static str, u64)> {
    let w = &app.world;
    vec![
        ("tool.Tool", w.store_version::<Tool>()),
        ("tool.Shown", w.store_version::<Shown>()),
        ("tool.Spent", w.store_version::<Spent>()),
        ("tool.Steady", w.store_version::<gravivarg::tool::Steady>()),
        ("tool.Kit", w.resource_version::<Kit>()),
        ("effect.Stream", w.store_version::<gravivarg::effect::Stream>()),
        ("render.Visual", w.store_version::<gv_render::components::Visual>()),
        ("build.Fastener", w.store_version::<gravivarg::build::Fastener>()),
        ("physics.Joint", w.store_version::<gv_physics::Joint>()),
    ]
}

/// Tools lying on a floor, asleep: loaded ones (their consumables drawn on them), one worked to
/// its end (its arc off again), a weld one made: 600 ticks write none of these columns, and
/// nothing is said; after a restore, the same.
#[test]
fn tools_at_rest_write_nothing() {
    let mut e = tool_engine("rest");
    let app = &mut e.app;
    call(app, "physics.set_gravity", json!({"gravity": [0.0, -9.81]}));
    let heard = ears(app, TOOL_SIGNALS);
    floor(app, -2.0, 2.0, 0.0);
    let mut tools = Vec::new();
    for i in 0..20 {
        let kind = ["test_welder", "test_driver", "test_cutter", "test_maker", "test_wand"][i % 5];
        let x = -1.5 + i as f32 * 0.1;
        let t = tool_at(app, kind, [x + 0.015, 0.0031], (i % 4) as i32, 0.0);
        tools.push(t);
    }
    for t in tools.iter().step_by(5) {
        call(app, "tool.load", json!({"tool": t, "kind": "test_rod", "count": 2}));
    }
    // A weld made by the first welder on two plates on the floor (its arc runs and stops).
    spawn(app, "test_plate", [1.0, 0.0051], 0);
    spawn(app, "test_plate", [1.0, 0.0151], 0);
    let w = tool_at(app, "test_welder", [0.988, 0.0101], 0, 0.0);
    call(app, "entity.patch", json!({"entity": w, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    call(app, "tool.load", json!({"tool": w, "kind": "test_rod"}));
    step(app, 1);
    call(app, "tool.use", json!({"tool": w}));
    step(app, 30);
    assert_eq!(connectors(app, "weld").len(), 1, "{}", tool_info(app, w));
    let mut t = 0;
    while !tools.iter().all(|b| sleeping(app, *b)) {
        step(app, 10);
        t += 10;
        assert!(t <= 1500, "asleep");
    }
    step(app, 2);
    assert_eq!(app.world.store::<Shown>().len(), 4, "the rods drawn on the loaded welders");
    heard.borrow_mut().clear();
    let before = versions(app);
    let image = app.snapshot().unwrap();
    step(app, 600);
    let after = versions(app);
    let written: Vec<&str> = before.iter().zip(&after).filter(|(a, b)| a.1 != b.1).map(|(a, _)| a.0).collect();
    assert!(written.is_empty(), "written at rest: {written:?}");
    assert!(heard.borrow().is_empty(), "{:?}", heard.borrow());
    app.restore(&image).unwrap();
    step(app, 2);
    let before = versions(app);
    step(app, 100);
    assert_eq!(versions(app), before, "at rest after a restore");
}

// ------------------------------------------------------------------------------------ cost

/// The mean per-system time of `names` over `frames` frames, ms, and last the whole tick's.
fn cost(e: &mut Engine, frames: usize, names: &[&str], between: &mut dyn FnMut(&mut App)) -> Vec<f64> {
    let mut own = vec![0.0; names.len() + 1];
    for _ in 0..frames {
        between(&mut e.app);
        assert_eq!(e.frame(DT), gv_engine::Step::Continue);
        for (i, n) in names.iter().enumerate() {
            own[i] += e.app.perf.systems.get(*n).map_or(0.0, |p| p.last_ms);
        }
        own[names.len()] += e.app.perf.tick.last_ms;
    }
    own.into_iter().map(|x| x / frames as f64).collect()
}

/// What tools cost a tick (the test profile, the per-system clock): `tool.work` (202) and
/// `tool.follow` (521), and their share of the tick. With no tool (100 blocks); and with ten
/// players, each holding a driver over two stacked plates with `work` held, pressed again
/// whenever a verb ends: a screw driven in (20 ticks) and taken out (10), over and over, every
/// tool worked in every tick, the screws drawn... The lowest of three runs of 60 frames. The
/// numbers are printed (docs/systems/tool.md has them); the bounds asserted are about ten times
/// the largest measured, natively and in wasm.
#[test]
fn what_tools_cost_a_tick() {
    const SYSTEMS: [&str; 3] = ["tool.work", "tool.follow", "hand.update"];
    let mut lines = Vec::new();
    let mut got: Vec<(&str, Vec<f64>, f64)> = Vec::new();
    for scenario in ["none", "10 working"] {
        let mut e = tool_engine(&format!("cost_{}", scenario.replace(' ', "_")));
        let app = &mut e.app;
        let heard = ears(app, TOOL_SIGNALS);
        let mut drivers = Vec::new();
        if scenario == "none" {
            for i in 0..100 {
                spawn(app, "block", [-1.0 + (i / 8) as f32 * 0.05, (i % 8) as f32 * 0.05], 0);
            }
        } else {
            for i in 0..10u32 {
                let at = [-0.5 + i as f32 * 0.1, 0.0];
                spawn(app, "test_plate", at, 1);
                spawn(app, "test_plate", at, 0);
                let d = tool_at(app, "test_driver", at, 2, 0.0);
                call(app, "tool.load", json!({"tool": d, "kind": "test_screw", "count": 4}));
                drivers.push((i + 1, d));
            }
            step(app, 1);
            for (player, d) in &drivers {
                let p = pos(app, *d);
                take(app, *player, [p[0] - 0.023, p[1]], 2);
                assert_eq!(hand(app, *player)["grip"]["target"], json!(d), "{}", hand(app, *player));
                call(app, "hand.work", json!({"player": player, "on": true}));
            }
        }
        step(app, 60);
        call(app, "sim.resume", json!({}));
        heard.borrow_mut().clear();
        let tick0 = e.app.world.tick;
        let (mut worked, mut ticks) = (0u64, 0u64);
        let mut between = |app: &mut App| {
            ticks += 1;
            for (player, d) in &drivers {
                if app.world.get::<Tool>(*d).is_some_and(|t| t.working) {
                    worked += 1;
                } else {
                    call(app, "hand.work", json!({"player": player, "on": false}));
                    call(app, "hand.work", json!({"player": player, "on": true}));
                    worked += 1;
                }
            }
        };
        let best = (0..3).map(|_| cost(&mut e, 60, &SYSTEMS, &mut between)).min_by(|a, b| (a[0] + a[1]).total_cmp(&(b[0] + b[1]))).unwrap();
        let share = if best[3] > 0.0 { (best[0] + best[1]) / best[3] } else { 0.0 };
        // The work done in the ticks measured (179 or 180: a frame may run none): a screw in (20
        // ticks) and out (10), again and again, in every tick of every tool.
        let done = said(&heard, "tool_done").len();
        let run = e.app.world.tick - tick0;
        let refused = said(&heard, "tool_refused").len();
        if drivers.is_empty() {
            assert_eq!(done + refused, 0);
        } else {
            assert_eq!(worked, ticks * drivers.len() as u64);
            eprintln!("COST 10 working: {done} verbs done in {run} ticks, {ticks} frames");
            // In phase (all pressed at once): a verb every 15 ticks on average, 11 or 12 each
            // in a window of 179 or 180 ticks.
            let least = (run as usize / 30) * 2 * drivers.len();
            assert!(
                (least..=least + 2 * drivers.len()).contains(&done) && refused == 0,
                "{done} verbs done, {refused} refused in {run} ticks"
            );
        }
        lines.push(format!(
            "{scenario}: tool.work {:.4}, tool.follow {:.4}, hand.update {:.4} ms, tick {:.3} ms, tools {:.1}% of it",
            best[0],
            best[1],
            best[2],
            best[3],
            share * 100.0
        ));
        got.push((scenario, best, share));
    }
    eprintln!("COST tools: {}", lines.join("; "));
    let (none, working) = (&got[0], &got[1]);
    assert!(none.1[0] < BOUND_NONE && none.1[1] < BOUND_NONE, "none: {:?}", none.1);
    assert!(working.1[0] < BOUND_WORK, "10 working: {:?}", working.1);
    assert!(working.1[1] < BOUND_FOLLOW, "10 working: {:?}", working.1);
}

/// The bounds of `what_tools_cost_a_tick`, ms: about ten times the larger of what was measured
/// natively and in wasm (docs/systems/tool.md, "Cost"). Measured, native / wasm: no tool
/// 0.0002 / 0.0004 (tool.work), 0.0002 / 0.0006 (tool.follow): the bound is the clock's floor,
/// not ten times that; ten drivers worked in every tick, tool.work 0.31 / 0.43 (55 % of the
/// tick of that small world), tool.follow 0.005 / 0.007.
const BOUND_NONE: f64 = 0.01;
const BOUND_WORK: f64 = 4.5;
const BOUND_FOLLOW: f64 = 0.1;
