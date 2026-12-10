//! Stage 5 of ADR 0009, part A, item 3: a copy of a welded chain at rest carries its load from
//! its first tick. Chains of 16, 32 and 64 blocks are settled, given limits a tenth over each
//! link's static load, captured (`gv_assets::scene::capture_entities`) and spawned beside
//! themselves (`spawn_resolved`): the copy reads within 2 % of static from its first solved
//! tick and nothing breaks in 600 ticks; with the workshop's solver settings and with the
//! defaults. What it starts with is in the poses it was captured in: the same value with its
//! blocks put back where `joint.make` made them (unstretched) breaks. Runs natively and as
//! wasm under node (`cargo wtest -p gravivarg`); docs/systems/joint.md, "A copy carries its
//! load".
use gv_assets::scene::{CaptureOptions, Placement, capture_entities, spawn_resolved};
use gv_core::{App, Entity, json};
use gv_physics::Joint;

mod stress;
use stress::*;

/// Where the copy hangs, and the one put back to the made poses, from the original (m).
const BESIDE: f32 = 0.1;
const MADE: f32 = 0.2;
/// The layer the copy in the made poses swings on: it touches nothing of the others.
const MADE_LAYER: i32 = 3;
/// The chain's top.
const TOP: f32 = 3.0;

/// What one copy did over its ticks.
#[derive(Debug, Default)]
struct Read {
    /// The tick after the spawn its welds were first solved in (1: the first tick).
    first: Option<u64>,
    /// The largest difference of a weld from its static load, as a fraction of it, over every
    /// solved tick.
    off: f32,
    /// Welds that broke, with the tick after the spawn.
    broke: Vec<(u64, usize)>,
}

fn read(app: &App, rig: Rig, welds: &[Entity], below: &[f32], tick: u64, r: &mut Read) {
    let mut solved = false;
    for (i, w) in welds.iter().enumerate() {
        if !alive(app, *w) {
            if !r.broke.iter().any(|(_, b)| *b == i) {
                r.broke.push((tick, i));
            }
            continue;
        }
        let (force, _, now) = load(app, *w);
        if now {
            solved = true;
            r.off = r.off.max((force / (below[i] * rig.g()) - 1.0).abs());
        }
    }
    if solved && r.first.is_none() {
        r.first = Some(tick);
    }
}

/// A settled chain of `n` with its limits, its copy beside it and the copy put back to the
/// made poses: 600 ticks.
fn copies(rig: Rig, n: usize) -> (Read, Read) {
    let mut e = engine(rig);
    let app = &mut e.app;
    let heard = ear(app);
    let c = chain(app, n, None, TOP);
    let post = app.world.get::<Joint>(c.welds[0]).unwrap().a;
    settle(app, rig, &c);
    for (i, w) in c.welds.iter().enumerate() {
        call(app, "joint.set", json!({"joint": w, "stress": {"break_force": 1.1 * c.below[i] * rig.g()}}));
    }
    // The quiet ticks of the new limits go by: every link is judged and holds.
    step(app, 10);
    assert!(chain_off(app, rig, &c) < 0.005, "{rig:?} {n}: the original at rest");
    let stress = stress_of(app, c.welds[n - 1]).unwrap();
    assert_eq!((stress.quiet, stress.over), (0, 0), "the limits are counted from now on");

    let list: Vec<Entity> = std::iter::once(post).chain(c.bodies.iter().copied()).chain(c.welds.iter().copied()).collect();
    let (value, report) = capture_entities(app, &list, &CaptureOptions::default()).unwrap();
    assert!(report.dropped.is_empty(), "{report:?}");
    let welds_of = |spawned: &gv_assets::scene::Spawned| -> Vec<Entity> { spawned.entities[1 + n..].iter().map(|s| s.entity).collect() };
    let copy = welds_of(&spawn_resolved(app, &value, Some(Placement { pos: [BESIDE, 0.0], rot: 0.0 }), None).unwrap());

    // The same value, its blocks where `joint.make` made them: half a millimetre apart, the
    // welds unstretched.
    let mut made = value.clone();
    let mut y = TOP;
    for i in 0..n {
        let comps = &mut made.entities[1 + i].components;
        comps["core.Transform2D"] = json!({"pos": [0.0, y - 0.0005 - 0.012], "rot": 0.0});
        comps["physics.DepthLayer"] = json!({"index": MADE_LAYER});
        y -= 0.0245;
    }
    let unstretched = welds_of(&spawn_resolved(app, &made, Some(Placement { pos: [MADE, 0.0], rot: 0.0 }), None).unwrap());

    let (mut held, mut fell) = (Read::default(), Read::default());
    for t in 1..=600 {
        step(app, 1);
        read(app, rig, &copy, &c.below, t, &mut held);
        read(app, rig, &unstretched, &c.below, t, &mut fell);
    }
    // The original was not touched by either.
    assert!(c.welds.iter().all(|w| alive(app, *w)), "{rig:?} {n}: the original holds");
    assert!(chain_off(app, rig, &c) < 0.005, "{rig:?} {n}: the original at rest");
    let heard = heard.borrow();
    let ours: Vec<_> = heard.iter().filter(|(_, _, d)| c.welds.contains(&ent(&d["joint"])) || copy.contains(&ent(&d["joint"]))).collect();
    assert!(ours.is_empty(), "{rig:?} {n}: {ours:?}");
    drop(heard);
    (held, fell)
}

/// The gate: the copy holds from its first tick, and the copy in the made poses breaks.
#[test]
fn a_copy_of_a_chain_at_rest_carries_its_load_from_its_first_tick() {
    for rig in RIGS {
        for n in [16, 32, 64] {
            let (held, fell) = copies(rig, n);
            eprintln!("COPY {rig:?} {n}: copy {held:?}; in the made poses {fell:?}");
            assert_eq!(held.first, Some(1), "{rig:?} {n}: solved in its first tick");
            assert!(held.off <= 0.02, "{rig:?} {n}: the copy reads {:.2} % off its static load", held.off * 100.0);
            assert!(held.broke.is_empty(), "{rig:?} {n}: {held:?}");
            assert!(!fell.broke.is_empty(), "{rig:?} {n}: the copy in the made poses breaks: {fell:?}");
        }
    }
}
