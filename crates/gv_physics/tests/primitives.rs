//! The primitives a game keeps its own checks and indexes with (docs/systems/physics.md): the
//! agreement and a sync of what was written (`agreement`, `sync_written`), the log of what
//! moved (`Moves`), what a copy would be inside (`layers::copy_blockers_at`); and a world at
//! rest leaves the `physics.Velocity` column alone. Natively and `cargo wtest -p gv_physics`.
mod common;
use common::*;
use gv_core::{App, Entity, Transform2D, Value, json};
use gv_physics::{PhysicsRuntime, PhysicsState, Velocity, agreement, layers, sync_world, sync_written};

/// A dynamic box 0.2 × 0.2 at `at`, on `layer` (None: on every layer), with a velocity column.
fn block(app: &mut App, name: &str, at: [f32; 2], layer: Option<i32>) -> Entity {
    let mut c = json!({"core.Transform2D": {"pos": at}, "physics.RigidBody": {}, "physics.Velocity": {},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.1, 0.1]}}}});
    if let Some(l) = layer {
        c["physics.DepthLayer"] = json!({"index": l});
    }
    spawn(app, name, c)
}

/// A fixed floor on every layer, its top at y = 0.
fn floor(app: &mut App) -> Entity {
    spawn(
        app,
        "floor",
        json!({"core.Transform2D": {"pos": [0.0, -0.5]}, "physics.RigidBody": {"kind": "fixed"},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [20.0, 0.5]}}}}),
    )
}

fn joint(app: &mut App, a: Entity, b: Entity, kind: Value) -> Entity {
    spawn(app, "joint", json!({"physics.Joint": {"a": a, "b": b, "kind": kind}}))
}

/// Where rapier has the body of `e`.
fn rapier_pos(app: &App, e: Entity) -> [f32; 2] {
    let st = app.world.resource::<PhysicsState>();
    let t = st.world.bodies[st.body_handle(e).expect("a body")].translation();
    [t.x, t.y]
}

fn moves(app: &App) -> (u64, u64) {
    let rt = app.world.runtime::<PhysicsRuntime>().expect("the physics runtime");
    (rt.moves.id(), rt.moves.end())
}

fn moved_since(app: &App, seq: u64) -> Option<Vec<Entity>> {
    app.world.runtime::<PhysicsRuntime>().expect("the physics runtime").moves.since(seq).map(<[Entity]>::to_vec)
}

/// `agreement` is Some after a tick; `sync_written` of a teleported body and an edited joint
/// brings in those alone (false: no whole sync), the same as a whole `sync_world` would, so a
/// `sync_world` after it changes nothing (no body moves, the state hash stays). A write of any
/// other column a sync reads makes it a whole sync (true), as does no agreement.
#[test]
fn sync_written_brings_in_what_was_written_as_sync_world_would() {
    let mut app = app();
    let (a, b) = (block(&mut app, "a", [0.0, 1.0], None), block(&mut app, "b", [0.5, 1.0], None));
    let j = joint(&mut app, a, b, json!({"revolute": {"anchor_a": [0.25, 0.0], "anchor_b": [-0.25, 0.0]}}));
    run(&mut app, 1);
    let agreed = agreement(&app.world).expect("after a tick the physics world agrees with the components");
    let to = Transform2D { pos: [2.0, 3.0], rot: 0.25 };
    app.world.insert(a, to);
    app.world.get_mut::<gv_physics::Joint>(j).expect("the joint").contacts_enabled = false;
    let (id, seq) = moves(&app);
    assert!(!sync_written(&mut app.world, Some(agreed), &[a], &[j]), "only a transform and a joint were written: no whole sync");
    assert!(dist(rapier_pos(&app, a), to.pos) < 1e-6, "the teleport is in the physics world: {:?}", rapier_pos(&app, a));
    assert_eq!(moved_since(&app, seq), Some(vec![a]), "the teleported body is logged");
    let hash = app.state_hash();
    let (_, end) = moves(&app);
    sync_world(&mut app.world);
    assert_eq!((app.state_hash(), moves(&app)), (hash, (id, end)), "a whole sync after it has nothing left to do");
    // Another column written since the agreement: a whole sync.
    run(&mut app, 1);
    let agreed = agreement(&app.world).expect("agrees again after a tick");
    app.world.get_mut::<gv_physics::Collider>(b).expect("a collider").friction = 0.25;
    assert!(agreement(&app.world).is_none(), "a collider written: the physics world no longer agrees");
    assert!(sync_written(&mut app.world, Some(agreed), &[a], &[]), "a collider was written too: a whole sync");
    assert!(sync_written(&mut app.world, None, &[a], &[]), "no agreement: a whole sync");
}

/// `Moves`: a reader that keeps (id, end) is told what moved since; a body asleep logs nothing;
/// a restore starts another log (another id), whose reader builds its index again.
#[test]
fn the_moves_log_tells_a_reader_what_moved_since() {
    let mut app = app();
    floor(&mut app);
    let a = block(&mut app, "a", [0.0, 0.1], None);
    let fallen = block(&mut app, "fallen", [1.0, 0.5], None);
    run(&mut app, 1);
    let (id, seq) = moves(&app);
    run(&mut app, 1);
    let since = moved_since(&app, seq).expect("the same log");
    assert!(since.contains(&fallen), "a falling body is logged by the write-back: {since:?}");
    // Asleep on the floor: nothing more is logged.
    for _ in 0..600 {
        run(&mut app, 1);
    }
    let (_, rest) = moves(&app);
    run(&mut app, 30);
    assert_eq!(moved_since(&app, rest), Some(vec![]), "bodies at rest log nothing");
    app.world.insert(a, Transform2D { pos: [-1.0, 0.1], rot: 0.0 });
    run(&mut app, 1);
    assert!(moved_since(&app, rest).expect("the same log").contains(&a), "a teleport is logged");
    let image = app.snapshot().expect("snapshot");
    app.restore(&image).expect("restore");
    let (id2, _) = moves(&app);
    assert_ne!(id2, id, "a restore starts another log");
}

/// `layers::copy_blockers_at`: what a copy of a body's collider at a pose would be inside by
/// more than the tolerance, with how deep: the original where it is, colliders on every layer
/// and on the copy's layer, not those on other layers; a body jointed to the original (whose
/// contacts the joint turns off) counts, since a copy is joined to nothing; sensors do not.
#[test]
fn copy_blockers_at_names_what_a_copy_would_be_inside() {
    let mut app = app();
    floor(&mut app);
    let a = block(&mut app, "a", [0.0, 0.1], Some(1));
    let other_layer = block(&mut app, "other_layer", [1.0, 0.1], Some(2));
    let jointed = block(&mut app, "jointed", [0.15, 0.3], Some(1));
    joint(&mut app, a, jointed, json!({"fixed": {"anchor_a": [0.0, 0.1], "anchor_b": [-0.15, -0.1]}, }));
    app.world.get_mut::<gv_physics::Joint>(*app.world.find_by_name("joint").first().unwrap()).unwrap().contacts_enabled = false;
    spawn(
        &mut app,
        "sensor",
        json!({"core.Transform2D": {"pos": [-1.0, 0.1]}, "physics.RigidBody": {"kind": "fixed"},
               "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.1, 0.1]}}, "sensor": true}}),
    );
    run(&mut app, 1);
    let st = app.world.resource::<PhysicsState>();
    let names = |hits: &[(Entity, f32)]| hits.iter().map(|(e, _)| *e).collect::<Vec<_>>();
    let at = |x: f32, y: f32| Transform2D { pos: [x, y], rot: 0.0 };
    // Where it is: itself, and the body jointed to it (blocker_depths_at leaves that one out).
    let here = layers::copy_blockers_at(&st, a, &at(0.0, 0.15), 1, 0.001);
    assert!(names(&here).contains(&a) && names(&here).contains(&jointed), "{here:?}");
    assert!(!layers::blockers_at(&st, a, Some(&at(0.0, 0.15)), 1, 0.001).contains(&jointed), "a move leaves the jointed body out");
    // On the other block (layer 2): it counts on layer 2, not on layer 1.
    assert_eq!(names(&layers::copy_blockers_at(&st, a, &at(1.0, 0.15), 2, 0.001)), vec![other_layer]);
    assert!(layers::copy_blockers_at(&st, a, &at(1.0, 0.15), 1, 0.001).is_empty());
    // Into the floor (on every layer) by 50 mm: named with its depth; under the tolerance not.
    let deep = layers::copy_blockers_at(&st, a, &at(3.0, 0.05), 3, 0.001);
    assert_eq!(deep.len(), 1, "{deep:?}");
    assert!((deep[0].1 - 0.05).abs() < 1e-3, "50 mm deep: {deep:?}");
    assert!(layers::copy_blockers_at(&st, a, &at(3.0, 0.05), 3, 0.06).is_empty(), "within the tolerance");
    // A sensor is in nobody's way.
    assert!(layers::copy_blockers_at(&st, a, &at(-1.0, 0.15), 1, 0.001).is_empty());
}

/// A world at rest writes no velocity: once every body sleeps, the `physics.Velocity` column's
/// write version stays as it is (the write-back and the sync write a velocity only where it
/// changed); a body that moves writes it.
#[test]
fn a_world_at_rest_leaves_the_velocity_column_alone() {
    let mut app = app();
    floor(&mut app);
    let blocks: Vec<Entity> = (0..10).map(|i| block(&mut app, &format!("b{i}"), [i as f32 * 0.5, 0.1], None)).collect();
    let mut asleep = false;
    for _ in 0..600 {
        run(&mut app, 1);
        let st = app.world.resource::<PhysicsState>();
        asleep = blocks.iter().all(|b| st.body_handle(*b).and_then(|h| st.world.bodies.get(h)).is_some_and(|x| x.is_sleeping()));
        if asleep {
            break;
        }
    }
    assert!(asleep, "the blocks fall asleep on the floor");
    let v = app.world.store_version::<Velocity>();
    run(&mut app, 120);
    assert_eq!(app.world.store_version::<Velocity>(), v, "120 ticks at rest: physics.Velocity not written");
    app.call("physics.set_velocity", json!({"entity": blocks[0], "linvel": [0.0, 2.0]})).expect("set_velocity");
    run(&mut app, 1);
    assert_ne!(app.world.store_version::<Velocity>(), v, "a body that moves writes its velocity");
    assert!(app.world.get::<Velocity>(blocks[0]).is_some_and(|x| x.linvel[1] > 1.0));
}
