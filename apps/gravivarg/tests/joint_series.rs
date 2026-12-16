//! Bends in series (docs/systems/joint.md, "Bends in series" and "What the system costs"): a
//! chain of blocks hanging from a post on welds that all yield, the gravity turned to the side.
//! Each weld's side holds the sides of all the welds below it; the bends of one tick are made
//! together, each body moved once. What a tick of them costs grows with the chain, not with the
//! sum of the sides (the square of the chain). Natively and as wasm under node
//! (`cargo wtest -p gravivarg --test joint_series`).
use gravivarg::joint::Stress;
use gv_core::{App, Entity, Stage, Transform2D, json};
use gv_engine::{Engine, Step};
use gv_physics::Velocity;

mod stress;
use stress::*;

fn frame(e: &mut Engine) {
    assert_eq!(e.frame(DT), Step::Continue);
}

/// A chain of `n` blocks under a post (24.5 mm a block, the post's top 1 m over the middle of
/// the chain, at 9.9 m at most: the workshop's bounds), settled for 30 ticks; then the gravity
/// is turned to [g, -g] and every weld yields at once (`yield_torque` 1e-9 N·m, 1 rad/s, no
/// quiet ticks).
fn series(n: usize) -> (Engine, Chain) {
    let rig = Rig::Workshop;
    let mut e = engine(rig);
    let app = &mut e.app;
    let top = (0.0245 * n as f32 * 0.5).clamp(0.5, 9.9);
    let c = chain(app, n, None, top);
    step(app, 30);
    call(app, "physics.set_gravity", json!({"gravity": [rig.g(), -rig.g()]}));
    for w in &c.welds {
        call(app, "joint.set", json!({"joint": w, "stress": {"yield_torque": 1e-9, "bend_rate": 1.0, "quiet": 0}}));
    }
    (e, c)
}

/// [`series`], with the limits given from the bottom weld up (the bends are asked for in that
/// order).
fn series_from_below(n: usize) -> (Engine, Chain) {
    let rig = Rig::Workshop;
    let mut e = engine(rig);
    let app = &mut e.app;
    let c = chain(app, n, None, (0.0245 * n as f32 * 0.5).clamp(0.5, 9.9));
    step(app, 30);
    call(app, "physics.set_gravity", json!({"gravity": [rig.g(), -rig.g()]}));
    for w in c.welds.iter().rev() {
        call(app, "joint.set", json!({"joint": w, "stress": {"yield_torque": 1e-9, "bend_rate": 1.0, "quiet": 0}}));
    }
    (e, c)
}

fn gauge(e: &Engine, name: &str) -> f64 {
    e.app.perf.gauges.get(name).copied().unwrap_or(f64::NAN)
}

/// What the ticks cost, ms (the per-system clock, as tests/perf.rs reads it): `joint.stress`
/// and the whole tick, each the median of 60 running frames, the least of three such medians
/// (a busy machine slows some frames, never speeds one up); and of those frames the fewest
/// bends made in series in a tick and the most series made one by one.
fn costs(e: &mut Engine) -> (f64, f64, f64, f64) {
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    call(&mut e.app, "sim.resume", json!({}));
    // The first tick reads the loads of the turned gravity, the second bends the first few
    // welds (the others are not over their yield yet), from the third on every weld bends.
    for _ in 0..2 {
        frame(e);
    }
    let (mut own, mut all, mut fewest, mut most) = (f64::MAX, f64::MAX, f64::MAX, 0.0f64);
    for _ in 0..3 {
        let (mut o, mut a) = (Vec::new(), Vec::new());
        for _ in 0..60 {
            frame(e);
            o.push(e.app.perf.systems.get("joint.stress").map_or(0.0, |p| p.last_ms));
            a.push(e.app.perf.systems.values().map(|p| p.last_ms).sum::<f64>());
            fewest = fewest.min(gauge(e, "joint.bends_in_series"));
            most = most.max(gauge(e, "joint.series_one_by_one"));
        }
        (own, all) = (own.min(median(o)), all.min(median(a)));
    }
    call(&mut e.app, "sim.pause", json!({}));
    (own, all, fewest, most)
}

/// [`costs`] of a chain of `n` in which every weld but the last bent in series in every tick
/// (none was made one by one; the last turns its block alone).
fn cost(e: &mut Engine, n: usize) -> (f64, f64) {
    let (own, all, fewest, most) = costs(e);
    assert_eq!((fewest, most), ((n - 1) as f64, 0.0), "{n} welds: the fewest bends in series in a tick, the most series one by one");
    (own, all)
}

fn bent(app: &App, weld: Entity) -> f32 {
    app.world.get::<Stress>(weld).map_or(0.0, |s| s.bent)
}

/// The cost of a tick's bends grows with the bodies they move, not with the sum of their sides:
/// a chain of 256 blocks costs about 4 times one of 64 (each body moved once), not 16 times
/// (each moved by every weld above it, stage 4: 0.75 ms at 32 blocks, 10.4 ms at 128, 39 ms
/// at 256). Asserted: the 256 tick costs under 8 times the 64 tick (half way to the square in
/// powers: a doubling of the work per body, which a loaded machine does not bring to every
/// frame of three medians of 60), and under 10 ms (about 6 times what it measures natively;
/// stage 4's chain of 256 took 39). The chains do bend (in series, every tick: [`cost`]).
#[test]
fn bends_in_series_cost_what_they_move() {
    let mut measured = Vec::new();
    for n in [64usize, 256] {
        let (mut e, c) = series(n);
        let (own, all) = cost(&mut e, n);
        let bent_on = c.welds.iter().filter(|w| bent(&e.app, **w) != 0.0).count();
        assert!(bent_on > n / 2, "{n} blocks: {bent_on} welds bent");
        assert!(c.welds.iter().all(|w| e.app.world.is_alive(*w)), "{n} blocks: nothing broke");
        eprintln!("COST series of {n}: joint.stress {own:.4} ms of a tick of {all:.3} ms; {bent_on} welds bent");
        measured.push(own);
    }
    let (small, big) = (measured[0], measured[1]);
    assert!(big < 8.0 * small, "256 blocks: {big:.4} ms a tick, 64 blocks: {small:.4} ms (linear: 4 times, the square: 16)");
    assert!(big < 10.0, "256 blocks: {big:.4} ms a tick");
}

/// Bends in series are found whichever bend is asked for first: here the bottom weld (the
/// structure is then rooted at the bottom block, and the side of each weld is the part of it
/// that is not above the weld).
#[test]
fn bends_asked_for_from_below_are_made_in_series_too() {
    let n = 32;
    let (mut e, _) = series_from_below(n);
    let (own, _) = cost(&mut e, n);
    assert!(own > 0.0);
}

/// A chain of 16 bending in series (its top weld turns all of it), a beam that sags alone, a
/// rod that swings on a pin and a block on a spring, from the turn of the gravity on.
fn busy() -> (Engine, Chain) {
    let (mut e, c) = series(16);
    let app = &mut e.app;
    let rod = spawn(app, "rod_11", [1.0, 0.5], 0);
    call(app, "joint.make", json!({"kind": "hinge", "a": rod, "at": [0.95, 0.5]}));
    let block = spawn(app, "block", [-1.0, 0.3], 1);
    make(app, json!({"kind": "spring", "a": block, "at": [-1.0, 0.3], "at_b": [-1.0, 0.4], "stiffness": 2.0, "damping": 0.05}));
    let b = beam(app, Rig::Workshop, 2.0, json!({}));
    call(app, "joint.set", json!({"joint": b.weld, "stress": {"yield_torque": 0.5 * b.torque, "bend_rate": 0.5, "quiet": 0}}));
    (e, c)
}

/// Runs `ticks` frames; after each, a whole `sync_world` changes nothing: the physics world
/// agrees with the components, whether the bends brought in only what they wrote or all of it.
/// Returns in how many ticks bends were made in series, and in how many the bends' sync was
/// the whole world's.
fn agrees_after_every_tick(e: &mut Engine, ticks: usize) -> (usize, usize) {
    call(&mut e.app, "sim.resume", json!({}));
    let (mut in_series, mut all) = (0, 0);
    for _ in 0..ticks {
        let before = e.app.perf.gauges.get("joint.bend_sync_all").copied();
        frame(e);
        let h = e.app.state_hash_hex();
        gv_physics::sync_world(&mut e.app.world);
        assert_eq!(e.app.state_hash_hex(), h, "a sync after tick {} changed the world", e.app.world.tick);
        in_series += (gauge(e, "joint.bends_in_series") > 0.0) as usize;
        all += (before.is_some() && gauge(e, "joint.bend_sync_all") == 1.0) as usize;
    }
    call(&mut e.app, "sim.pause", json!({}));
    (in_series, all)
}

/// The bends of a tick bring into the physics world only what they wrote (gv_physics
/// `sync_written`): the poses they turned and the joints they bent. Nothing else was written
/// since the write-back (build.follow, in between, moves the marks of the welds, the pin and the
/// spring, which are not bodies), so a whole sync after the tick changes nothing.
#[test]
fn the_bends_bring_in_what_they_wrote_and_the_physics_world_agrees() {
    let (mut e, c) = busy();
    let (in_series, all) = agrees_after_every_tick(&mut e, 90);
    assert!(in_series > 60, "{in_series} ticks bent in series");
    assert_eq!(all, 0, "the bends synced the whole world in {all} ticks");
    let turned: f32 = c.welds.iter().map(|w| bent(&e.app, *w)).sum();
    assert!(turned.abs() > 0.5, "the chain turned by {turned} rad");
}

/// When something else wrote what the physics world is built from since the write-back (here a
/// system between it and the bends pushes a block every tick: physics.Velocity), the bends' sync
/// is the whole world's, and the world agrees after every tick all the same.
#[test]
fn after_another_write_the_bends_sync_the_whole_world() {
    let (mut e, _) = busy();
    let pushed = spawn(&mut e.app, "block", [-2.0, 0.3], 1);
    e.app.add_system(Stage::Tick, "test.push", 525, move |app| {
        if let Some(mut v) = app.world.get_mut::<Velocity>(pushed) {
            v.linvel[0] += 0.001;
        }
    });
    let (in_series, all) = agrees_after_every_tick(&mut e, 60);
    assert!(in_series > 30, "{in_series} ticks bent in series");
    assert!(all > 30, "the bends synced the whole world in {all} ticks");
}

/// A chain bending in series is the same after a restore (the joints by body, the boxes and the
/// agreement of the physics world are kept beside the state, never in it, and built again).
#[test]
fn bends_in_series_are_the_same_after_a_restore() {
    let (mut e, _) = series(48);
    let app = &mut e.app;
    step(app, 12);
    call(app, "snapshot.save", json!({"slot": "series"}));
    let mut hashes = Vec::new();
    for _ in 0..2 {
        step(app, 40);
        hashes.push(app.state_hash_hex());
        assert!(app.perf.gauges.get("joint.bends_in_series").is_some_and(|n| *n > 0.0));
        call(app, "snapshot.load", json!({"slot": "series"}));
    }
    assert_eq!(hashes[0], hashes[1]);
}

/// A series whose move would push its end into something is made one by one, as bends were
/// made before there were series: here a wall to the side the gravity pulls the chain to. The
/// chain bends towards it and stays clear of it, and it does so the same after a restore.
#[test]
fn a_series_that_would_push_into_something_is_made_one_by_one() {
    let (mut e, c) = series(12);
    let app = &mut e.app;
    // The wall: from the 4th block down, 2 mm right of the chain.
    let face = 0.0125 + 0.002;
    let wall = json!({
        "core.Transform2D": {"pos": [face + 0.01, 0.5 - 0.0245 * 3.0 - 0.15]},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.01, 0.15]}}, "friction": 0.8},
    });
    call(app, "entity.spawn", json!({"name": "wall", "components": wall}));
    step(app, 2);
    call(app, "snapshot.save", json!({"slot": "wall"}));
    let mut runs = Vec::new();
    for _ in 0..2 {
        let mut one_by_one = 0;
        for _ in 0..120 {
            step(app, 1);
            one_by_one += (app.perf.gauges.get("joint.series_one_by_one").copied() == Some(1.0)) as usize;
        }
        assert!(one_by_one > 0, "no series was made one by one");
        for b in &c.bodies[3..] {
            let x = app.world.get_cloned::<Transform2D>(*b).unwrap().pos[0];
            assert!(x < face - 0.0115, "block {b} at x = {x}: into the wall at {face}");
        }
        runs.push((app.state_hash_hex(), one_by_one));
        call(app, "snapshot.load", json!({"slot": "wall"}));
    }
    assert_eq!(runs[0], runs[1]);
    assert!(c.welds.iter().any(|w| bent(app, *w) != 0.0), "nothing bent");
}

/// The angle of the line from the top of a chain to the middle of its last block, from straight
/// down (rad; positive: towards +x).
fn hangs_at(app: &App, c: &Chain, top: [f32; 2]) -> f32 {
    let end = app.world.get_cloned::<Transform2D>(*c.bodies.last().unwrap()).unwrap().pos;
    libm::atan2f(end[0] - top[0], top[1] - end[1])
}

/// The statics of a chain on welds that yield at almost nothing: it comes to rest where no
/// weld carries a moment, hanging straight along the gravity (turned by π/4), and the bends of
/// its welds add up to that turn. Its end still sways a little about it (16 welds that the
/// solver holds a little soft), so both are taken as means over 2 s, from the 4th second on.
#[test]
fn a_chain_on_welds_that_yield_comes_to_hang_along_the_gravity() {
    let n = 16;
    let (mut e, c) = series(n);
    let app = &mut e.app;
    let top = [0.0, (0.0245 * n as f32 * 0.5).clamp(0.5, 9.9) - 0.00025];
    step(app, 180);
    let (mut hangs, mut turned) = (0.0, 0.0);
    for _ in 0..120 {
        step(app, 1);
        hangs += hangs_at(app, &c, top) / 120.0;
        turned += c.welds.iter().map(|w| bent(app, *w)).sum::<f32>() / 120.0;
    }
    let quarter = std::f32::consts::FRAC_PI_4;
    assert!((hangs - quarter).abs() < 0.01, "it hangs at {hangs} rad from straight down, the gravity at {quarter}");
    assert!((turned - quarter).abs() < 0.03, "its bends add up to {turned} rad");
}

/// The numbers of docs/systems/joint.md, "What the system costs": chains of 32 to 512 blocks.
/// 512 is the longest power of two the workshop holds as the chain turns: it comes to hang
/// along the gravity, at 45°, within two ticks, and a part further than 10 m to the side leaves
/// the workshop (`build.prepare` removes it), so 577 blocks (14.1 m) at most; a chain of 800
/// loses its last 208 blocks in its fourth tick, made in series or one by one. `cargo test -p
/// gravivarg --test joint_series -- --ignored --nocapture`.
#[test]
#[ignore]
fn measure_series() {
    for n in [32usize, 64, 128, 256, 512] {
        let (mut e, c) = series(n);
        let (own, all, fewest, most) = costs(&mut e);
        let bent_on = c.welds.iter().filter(|w| bent(&e.app, **w) != 0.0).count();
        let whole = c.bodies.iter().all(|b| e.app.world.is_alive(*b));
        eprintln!(
            "COST series of {n}: joint.stress {own:.4} ms ({:.2} us a block) of a tick of {all:.3} ms; {bent_on} welds bent; in series {fewest} at least, one by one {most} at most; whole: {whole}",
            own * 1000.0 / n as f64,
        );
    }
}

/// A world of `bodies` bodies that rest on ten fixed shelves 1 m apart: half of them welded
/// in pairs of workshop blocks side by side (no Stress; the workshop holds 1024 parts), the
/// other half loose 24.5 mm boxes (`entity.spawn`), settled until they sleep. Then a rod welded
/// to a post above them yields at half its moment and bends at 0.02 rad/s at most: one weld
/// that sags, for a long while. Returns the engine and the weld.
fn sag_among(bodies: usize) -> (Engine, Entity) {
    let rig = Rig::Workshop;
    let mut e = engine(rig);
    let app = &mut e.app;
    let pairs = bodies / 4;
    let loose = bodies - 2 * pairs;
    let per_shelf = (pairs + loose).div_ceil(10).max(1);
    let (mut paired, mut boxed) = (0, 0);
    for shelf in 0..10 {
        let top = -8.0 + 1.0 * shelf as f32;
        floor(app, -9.8, 9.8, top);
        for i in 0..per_shelf {
            let x = -9.6 + 19.0 * i as f32 / per_shelf as f32;
            let y = top + 0.0005 + 0.01225;
            if paired < pairs && (i % 2 == 0 || boxed == loose) {
                let l = spawn(app, "block", [x, y], 1);
                let r = spawn(app, "block", [x + 0.0245, y], 1);
                make(app, json!({"kind": "weld", "a": l, "b": r, "at": [x + 0.01225, y]}));
                paired += 1;
            } else if boxed < loose {
                let c = json!({
                    "core.Transform2D": {"pos": [x, y]},
                    "physics.RigidBody": {"kind": "dynamic"},
                    "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.01225, 0.01225]}}, "friction": 0.8},
                });
                call(app, "entity.spawn", json!({"name": "box", "components": c}));
                boxed += 1;
            }
        }
    }
    assert_eq!((2 * paired + boxed), bodies);
    for _ in 0..40 {
        step(app, 30);
        if app.perf.gauges.get("physics.awake").copied() == Some(0.0) {
            break;
        }
    }
    let b = beam(app, rig, 9.5, json!({}));
    call(app, "joint.set", json!({"joint": b.weld, "stress": {"yield_torque": 0.5 * b.torque, "bend_rate": 0.02, "quiet": 0}}));
    (e, b.weld)
}

/// What one sagging weld costs a tick among `bodies` resting bodies: `joint.stress`, the
/// whole tick (both the least of three medians of 60 frames), the bodies whose boxes the bends
/// brought up to date in a tick (the most of the frames), the bodies awake. Asserts on the way
/// that the bends' sync is never the whole world's.
fn sag_cost(bodies: usize) -> (f64, f64, f64, f64) {
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let (mut e, weld) = sag_among(bodies);
    call(&mut e.app, "sim.resume", json!({}));
    for _ in 0..3 {
        frame(&mut e);
    }
    let (mut own, mut all, mut read) = (f64::MAX, f64::MAX, 0.0f64);
    let before = bent(&e.app, weld);
    for _ in 0..3 {
        let (mut o, mut a) = (Vec::new(), Vec::new());
        for _ in 0..60 {
            frame(&mut e);
            o.push(e.app.perf.systems.get("joint.stress").map_or(0.0, |p| p.last_ms));
            a.push(e.app.perf.systems.values().map(|p| p.last_ms).sum::<f64>());
            read = read.max(gauge(&e, "joint.bend_boxes_refreshed"));
            assert_eq!(gauge(&e, "joint.bend_sync_all"), 0.0, "tick {}", e.app.world.tick);
        }
        (own, all) = (own.min(median(o)), all.min(median(a)));
    }
    assert!(bent(&e.app, weld) < before - 0.02, "{bodies} bodies: the weld sagged from {before} to {}", bent(&e.app, weld));
    (own, all, read, gauge(&e, "physics.awake"))
}

/// One weld that sags among 2000 bodies that rest reads its side, not the world: in a tick its
/// bend brings the boxes of 2 bodies up to date (the rod it turned, which the step then moved),
/// and the physics world takes in only what it wrote. Asserted with the per-system clock too:
/// under 0.25 ms (natively it measures 0.04 ms, 0.017 ms in an empty world; a sync of the whole
/// world after the bend, as at stage 4, costs 0.26 ms of its own and the groups of welds read
/// from every fastener 0.24 ms).
#[test]
fn one_sagging_weld_reads_its_side_not_the_world() {
    let (own, all, read, awake) = sag_cost(2000);
    eprintln!("COST one sagging weld among 2000 resting bodies: joint.stress {own:.4} ms of a tick of {all:.3} ms");
    assert_eq!((read, awake), (2.0, 1.0));
    assert!(own < 0.25, "joint.stress {own:.4} ms a tick");
}

/// One sagging weld among `bodies` resting bodies ([`sag_among`]) and, with `hand`, player 1's
/// solid hand pressing down on a post of its own 5 m away (a player leaning on something):
/// `joint.stress`'s own time and the whole tick, ms (the least of three medians of 60 frames),
/// and how far the weld sagged meanwhile, rad.
fn sag_with_a_hand(bodies: usize, hand: bool) -> (f64, f64, f32) {
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let (mut e, weld) = sag_among(bodies);
    let app = &mut e.app;
    if hand {
        let p = post_at(app, [5.0, 9.0]);
        let top = pos(app, p)[1] + 0.01;
        call(app, "hand.move", json!({"player": 1, "to": [5.0, top + 0.0065]}));
        step(app, 1);
        call(app, "hand.materialize", json!({"player": 1, "on": true}));
        step(app, 2);
        call(app, "hand.move", json!({"player": 1, "to": [5.0, top - 0.05]}));
        step(app, 5);
        let h = call(app, "hand.state", json!({"player": 1}))["hands"][0].clone();
        assert!(f(&h["pos"][1]) > top + 0.004 && h["solid"] == json!(true), "the hand presses on the post, short of its cursor: {h}");
    }
    let before = bent(&e.app, weld);
    call(&mut e.app, "sim.resume", json!({}));
    for _ in 0..3 {
        frame(&mut e);
    }
    let (mut own, mut all) = (f64::MAX, f64::MAX);
    for _ in 0..3 {
        let (mut o, mut a) = (Vec::new(), Vec::new());
        for _ in 0..60 {
            frame(&mut e);
            o.push(e.app.perf.systems.get("joint.stress").map_or(0.0, |p| p.last_ms));
            a.push(e.app.perf.systems.values().map(|p| p.last_ms).sum::<f64>());
        }
        (own, all) = (own.min(median(o)), all.min(median(a)));
    }
    (own, all, bent(&e.app, weld) - before)
}

/// One sagging weld costs its side, not the world, with a solid hand pressing on something
/// anywhere too: a hand's touches are found near the hand, not over every body of the world
/// (`layers::touching`, read in every tick some weld wants to bend). Kept from stage 7's
/// review (it held there). The bound is the one of [`one_sagging_weld_reads_its_side_not_the_world`],
/// 0.25 ms a tick of `joint.stress`'s own (per-system clock, the test profile).
#[test]
fn one_sagging_weld_costs_its_side_with_a_hand_pressing_elsewhere() {
    let mut rows = Vec::new();
    for (bodies, hand) in [(0usize, false), (0, true), (2000, false), (2000, true)] {
        let (own, all, sagged) = sag_with_a_hand(bodies, hand);
        eprintln!(
            "COST one sagging weld among {bodies} resting bodies, a hand pressing elsewhere: {hand}: joint.stress {own:.4} ms of a tick of \
             {all:.3} ms (sagged {sagged:.4} rad)"
        );
        assert!(sagged < -0.002, "it sagged: {sagged}");
        rows.push(own);
    }
    let (quiet, pressed) = (rows[2], rows[3]);
    assert!(
        pressed < 0.25,
        "among 2 000 bodies with a hand pressing elsewhere: joint.stress {pressed:.4} ms a tick (without it {quiet:.4} ms)"
    );
}

/// The numbers of one sagging weld among resting bodies (docs/systems/joint.md): `cargo test
/// -p gravivarg --test joint_series -- --ignored measure_sag --nocapture`.
#[test]
#[ignore]
fn measure_sag() {
    for bodies in [0usize, 2000] {
        let (own, all, read, awake) = sag_cost(bodies);
        eprintln!(
            "COST one sagging weld among {bodies} resting bodies: joint.stress {own:.4} ms of a tick of {all:.3} ms; boxes brought up to date: {read} at most; {awake} awake"
        );
    }
}
