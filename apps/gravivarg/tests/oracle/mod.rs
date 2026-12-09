//! The two functions `build::connected_set` replaced in stage 4 (ADR 0009 §3), kept here word
//! for word as oracles: `build::group_of` (what changed layer together) and
//! `editor::rigid_set` (what moved together in stasis). On every scene the tests build,
//! `fastened` gives what `group_of` gave and `tied` gives what `rigid_set` gave
//! ([`agrees`]). The differences are stated there: a pin and a fastener are connectors of a
//! set now, not bodies of it.
#![allow(dead_code)]
use gravivarg::build::{self, Rule};
use gravivarg::connect::Cable;
use gravivarg::hand::Hand;
use gv_core::{App, Entity, Transform2D, World};
use gv_physics::{BodyKind, RigidBody};
use std::collections::BTreeSet;

/// `editor::MAX_SET` as it was.
const MAX_SET: usize = 2048;

fn is_dynamic(world: &World, e: Entity) -> bool {
    world.get::<RigidBody>(e).is_some_and(|rb| rb.kind == BodyKind::Dynamic)
}

/// `build::group_of` as it was before stage 4: bodies fastened to `root` (screws, welds, rope
/// links), `root` included, sorted.
pub fn group_of(world: &World, root: Entity) -> Vec<Entity> {
    let links = build::fasteners(world);
    let mut group = BTreeSet::from([root]);
    let mut todo = vec![root];
    while let Some(e) = todo.pop() {
        for (_, _, a, b) in &links {
            let other = if *a == e {
                *b
            } else if *b == e {
                *a
            } else {
                continue;
            };
            if group.insert(other) {
                todo.push(other);
            }
        }
    }
    group.into_iter().collect()
}

/// `editor::rigid_set` as it was before stage 4: everything that moves with `root`: bodies
/// fastened to it (screws, welds, rope links), pins on them and the parts locked on those pins,
/// the pins a part is locked on, and hands that hold any of it. Sorted.
pub fn rigid_set(world: &World, root: Entity) -> Vec<Entity> {
    let links = build::fasteners(world);
    let pins = build::anchors(world);
    let hands: Vec<(Entity, Entity)> = world.store::<Hand>().iter().filter_map(|(e, h)| h.grip.as_ref().map(|g| (e, g.target))).collect();
    // Ropes join the parts they tie (not the bench or the board: a move pays rope out instead).
    let ropes: Vec<Vec<Entity>> =
        world.store::<Cable>().iter().map(|(_, c)| c.ties.iter().map(|t| t.body).filter(|b| is_dynamic(world, *b)).collect()).collect();
    let mut set = BTreeSet::new();
    let mut todo = vec![root];
    while let Some(e) = todo.pop() {
        if set.len() >= MAX_SET || !set.insert(e) {
            continue;
        }
        for (_, _, a, b) in &links {
            if *a == e {
                todo.push(*b);
            } else if *b == e {
                todo.push(*a);
            }
        }
        for (pe, a) in &pins {
            let locked = a.lock.as_ref().map(|l| l.part);
            if a.host == Some(e) || locked == Some(e) {
                todo.push(*pe);
            }
            if *pe == e {
                todo.extend(a.host);
                todo.extend(locked);
            }
        }
        todo.extend(hands.iter().filter(|(_, t)| *t == e).map(|(h, _)| *h));
        for r in ropes.iter().filter(|r| r.contains(&e)) {
            todo.extend(r.iter().copied());
        }
    }
    set.into_iter().collect()
}

/// What [`agrees`] compared.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Compared {
    /// Entities asked about (every entity with a pose).
    pub roots: usize,
    /// Of them, with something fastened to them (a group of more than one).
    pub fastened: usize,
    /// Of them, with something that moves with them (a set of more than one).
    pub tied: usize,
    /// The largest set.
    pub largest: usize,
}

/// For every entity of the world that has a pose: `connected_set(e, fastened)` is what
/// `group_of` gave and `connected_set(e, tied)` (bodies and pins) is what `rigid_set` gave, and
/// the editor's `moving_set` is `rigid_set` for every one of them.
///
/// The stated differences, checked too:
/// - a pin is a connector of a set, not a body of it: asked about a pin, `group_of` gave the
///   pin alone, `fastened` gives no body and the pin as its only connector;
/// - asked about a fastener or a rope, both old functions gave the entity alone;
///   `connected_set` starts from what it joins (so `joint.connected` of a weld gives both
///   bodies). The editor still moves and selects it alone (`moving_set`).
pub fn agrees(app: &App, scene: &str) -> Compared {
    let w = &app.world;
    let roots: Vec<Entity> = w.store::<Transform2D>().iter().map(|(e, _)| e).collect();
    let mut seen = Compared::default();
    for e in roots {
        let (old_group, old_set) = (group_of(w, e), rigid_set(w, e));
        let fastened = build::connected_set(w, e, Rule::Fastened);
        let tied = build::connected_set(w, e, Rule::Tied);
        assert!(!fastened.cut && !tied.cut, "{scene}: {e}");
        let connector = w.has::<build::Fastener>(e) || w.has::<Cable>(e);
        assert_eq!(gravivarg::editor::moving_set(w, e), (old_set.clone(), false), "{scene}: what moves with {e}");
        if connector {
            assert_eq!((old_group.as_slice(), old_set.as_slice()), ([e].as_slice(), [e].as_slice()), "{scene}: {e}");
            assert!(fastened.connectors.contains(&e) && tied.connectors.contains(&e), "{scene}: {e} is a connector of its set");
            assert!(!fastened.bodies.contains(&e) && !tied.bodies.contains(&e), "{scene}: {e} is no body of its set");
        } else if w.has::<build::Anchor>(e) {
            assert_eq!(old_group, [e], "{scene}: {e}");
            assert_eq!((fastened.bodies.as_slice(), fastened.connectors.as_slice()), ([].as_slice(), [e].as_slice()), "{scene}: pin {e}");
            assert_eq!(tied.bodies_and_pins(w), old_set, "{scene}: tied of pin {e}");
        } else {
            assert_eq!(fastened.bodies, old_group, "{scene}: fastened of {e}");
            assert_eq!(tied.bodies_and_pins(w), old_set, "{scene}: tied of {e}");
        }
        seen.roots += 1;
        seen.fastened += usize::from(old_group.len() > 1);
        seen.tied += usize::from(old_set.len() > 1);
        seen.largest = seen.largest.max(old_set.len());
    }
    seen
}

// ------------------------------------------------------------------------------------ the saved bytes

/// The layout fingerprint of `build.Fastener` before stage 4, when its kinds were screw, weld
/// and link (recorded on the commit before: `type_fingerprint::<Fastener>()`).
pub const FASTENER_BEFORE_STAGE_4: u64 = 0xc7b5_a661_5bb5_e7b0;

/// A u64 as postcard writes it.
fn varint(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// The state hash this world had before stage 4, were it saved then: the snapshot's bytes with
/// the one thing the stage changed in them put back, the layout fingerprint stored next to the
/// `build.Fastener` column (a snapshot names every column and stores the fingerprint of its
/// layout; stage 4 added four kinds to the enum, at its end, so every stored kind keeps its
/// number). When this is the old golden hash, every other byte of the state is what it was:
/// every pose, every velocity, every joint. A world without a fastener has no such column: its
/// hash did not change, and this is it.
pub fn hash_before_stage_4(app: &App) -> String {
    let bytes = app.snapshot().unwrap();
    let key = b"\x0ebuild.Fastener\x01";
    let now = gv_core::registry::type_fingerprint::<build::Fastener>();
    let needle: Vec<u8> = key.iter().copied().chain(varint(now)).collect();
    let found: Vec<usize> = bytes.windows(needle.len()).enumerate().filter(|(_, w)| *w == needle.as_slice()).map(|(i, _)| i).collect();
    assert!(found.len() <= 1, "the column is stored once");
    let Some(at) = found.first().copied() else {
        return gv_core::snapshot::hash_hex(gv_core::snapshot::fnv1a(&bytes));
    };
    let mut before = bytes[..at].to_vec();
    before.extend(key);
    before.extend(varint(FASTENER_BEFORE_STAGE_4));
    before.extend(&bytes[at + needle.len()..]);
    gv_core::snapshot::hash_hex(gv_core::snapshot::fnv1a(&before))
}
