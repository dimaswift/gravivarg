//! How a fixed connector bends, and how fixed connectors that hold the same two bodies share
//! their load (docs/systems/joint.md, "Bending" and "Fixings that share a load").
//!
//! **A bend is a rigid turn.** The side of the connector that hangs on it alone (what is joined
//! to that body by fixed joints, hinges and slides, the connector left out: no rope, no
//! spring) turns about the connector's point by the step, at once, and the joint's rest angle
//! moves with it: every joint inside that side stays as it was, the connector is satisfied
//! where it is, and the solver has nothing to correct. So a bend brings no blow and no energy:
//! the load of the next tick is the one the new angle holds, whatever the rate. When both sides
//! are held (a closed loop, a body fixed twice, a hand or a fixed body on each side) nothing
//! can turn: the connector does not bend, and holds or breaks.
//!
//! **A bend does not push what it turns into the body it is welded to** (their contacts are
//! off): when the turn about the weld's point would put the turning body deeper into its
//! partner, it turns about the point of it that would go deepest instead (the edge it presses
//! on), and the connector's point on it moves (the weld tears open on the other side). Nor
//! into anything else: a step that would push the side deeper into another body is halved,
//! up to [`HALVINGS`] times, and not made when it still does.
//!
//! **Shared load.** Fixed connectors (welds, screws, bolts) that join the same two bodies (every
//! body that does not move counting as one, the ground) are one group: the solver's split of a
//! load between joints that hold the same thing twice is arbitrary (one of them may read all of
//! it and the other nothing), so each is judged by its share of the group's whole load, the
//! split in which each takes a part in proportion to its strength (the least sum of the
//! squares of what each carries over its limits). They do not bend (both sides are held).
use super::stress::{Carried, Stress, arm};
use crate::build::{self, Fastener, FastenerKind, MAX_SET};
use crate::hand::Hand;
use gv_core::{Entity, Transform2D, World};
use gv_physics::{BodyKind, Joint, JointKind, PhysicsState, RigidBody, layers};
use std::collections::{BTreeMap, BTreeSet};

/// How deep a bend may push a body into another, m, when they were not deeper in each other
/// before it: what is closer than this is touching. Bodies that are deeper in each other (made
/// so) may stay as deep, not go deeper: a bend never sinks one into another bit by bit.
pub const CLEAR: f32 = 1.0e-4;
/// What a depth within [`CLEAR`] may come out over it by in a turn (rounding), m.
const ROUNDING: f32 = 1.0e-7;

/// A turn takes two bodies that were `was` deep in each other to `now`: deeper than a bend
/// may. Within [`CLEAR`] it may go to `CLEAR`; deeper than that (the solver put them there) it
/// may not go deeper at all, so that turns of a body resting on an edge never sink it bit by
/// bit (a bend of a rod rolling on its post adds a few millionths of a radian a tick for
/// hundreds of ticks).
fn deeper(now: f32, was: f32) -> bool {
    now > was.max(CLEAR) + ROUNDING
}
/// A step that would push a body into another is tried at half, a quarter, ... this many times.
pub const HALVINGS: u32 = 4;
/// How far a turn about the edge a body presses on may take the body away from the
/// connector's point, m: the seam opens on the far side this far, and a step that would open
/// it further tears the connector (it breaks, `why: "bent"`). Half of a 20 mm part: a beam
/// with round ends rolls on the post it is welded to through every sag (60 degrees and
/// more), a 24 mm block turns about 1 rad on the edge before it tears.
pub const TEAR: f32 = 0.01;
/// `joint.set {bent}` turns in steps of at most this, rad (a tick's step at 1 rad/s).
pub const SET_STEP: f32 = 1.0 / 60.0;

// ------------------------------------------------------------------------------------ the sides

/// The joints of a world by body: (a body, a body it is joined to, the joint), sorted. Fixed
/// joints, hinges and slides: what holds a body where it is against a turn. Not ropes, which
/// only pull, and not springs, which give.
pub(super) struct Links {
    /// Where the rows of the body with each entity index start (and the next one's end).
    starts: Vec<u32>,
    /// By body (entity index), then in the order of the joints.
    rows: Vec<(Entity, Entity, Entity)>,
}

impl Links {
    pub(super) fn of(w: &World) -> Links {
        let mut v = Vec::new();
        for (j, joint) in w.store::<Joint>().iter() {
            if matches!(joint.kind, JointKind::Rope { .. } | JointKind::Spring { .. }) || joint.a == joint.b {
                continue;
            }
            if w.is_alive(joint.a) && w.is_alive(joint.b) {
                v.push((joint.a, joint.b, j));
                v.push((joint.b, joint.a, j));
            }
        }
        // A counting sort by the body's index (one live entity has an index): no comparisons.
        let n = v.iter().map(|r| r.0.index as usize + 1).max().unwrap_or(0);
        let mut starts = vec![0u32; n + 1];
        for r in &v {
            starts[r.0.index as usize + 1] += 1;
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        let mut next = starts.clone();
        let none = Entity::from_bits(0);
        let mut rows = vec![(none, none, none); v.len()];
        for r in v {
            let at = &mut next[r.0.index as usize];
            rows[*at as usize] = r;
            *at += 1;
        }
        Links { starts, rows }
    }
    fn of_body(&self, e: Entity) -> impl Iterator<Item = &(Entity, Entity, Entity)> {
        let i = e.index as usize;
        let (from, to) = match (self.starts.get(i), self.starts.get(i + 1)) {
            (Some(a), Some(b)) => (*a as usize, *b as usize),
            _ => (0, 0),
        };
        self.rows[from..to].iter().filter(move |r| r.0 == e)
    }
}

/// The side of a fixed joint that turns: its bodies in the order they were reached from the
/// body of the joint that turns (the first), each with the body and the joint it was reached
/// through.
pub(super) struct Side {
    /// Its bodies, sorted.
    members: Vec<Entity>,
    tree: Vec<(Entity, Option<(Entity, Entity)>)>,
}

impl Side {
    fn moved(&self) -> Entity {
        self.tree[0].0
    }
}

/// The side of joint `except` that `from` is on: `from` and every body joined to it by
/// [`Links`] but `except`. None when it is held: it reaches `other` (the joint's other body: a
/// closed loop), a body that does not move (fixed, kinematic, a point of the board), a hand, a
/// body without a pose, or more than [`MAX_SET`] bodies.
fn free_side(w: &World, links: &Links, from: Entity, except: Entity, other: Entity) -> Option<Side> {
    // What is in the tree, sorted (most sides are a body or two).
    let mut seen = vec![from];
    let mut tree = vec![(from, None)];
    let mut i = 0;
    while i < tree.len() {
        let e = tree[i].0;
        i += 1;
        if e == other || !build::is_dynamic(w, e) || w.has::<Hand>(e) || build::pose(w, e).is_none() || tree.len() > MAX_SET {
            return None;
        }
        for (_, next, j) in links.of_body(e) {
            if *j != except
                && let Err(k) = seen.binary_search(next)
            {
                seen.insert(k, *next);
                tree.push((*next, Some((e, *j))));
            }
        }
    }
    Some(Side { members: seen, tree })
}

/// The side a bend of fixed joint `j` (between `a` and `b`) turns: b's when it is free, else
/// a's. None: both are held.
fn turning_side(w: &World, links: &Links, j: Entity, a: Entity, b: Entity) -> Option<Side> {
    free_side(w, links, b, j, a).or_else(|| free_side(w, links, a, j, b))
}

/// How far joint `j` is from holding `child` where `parent` puts it: the point of it on `child`
/// less its point on `parent`, world. None for a slide (it moves along its axis) and a joint
/// without anchors.
fn gap(w: &World, at: &dyn Fn(Entity) -> Option<Transform2D>, j: Entity, child: Entity, parent: Entity) -> Option<[f32; 2]> {
    let joint = w.get::<Joint>(j)?;
    let (anchor_a, anchor_b) = match joint.kind {
        JointKind::Fixed { anchor_a, anchor_b, .. } | JointKind::Revolute { anchor_a, anchor_b, .. } => (anchor_a, anchor_b),
        _ => return None,
    };
    let (on_child, on_parent) = if joint.a == parent { (anchor_b, anchor_a) } else { (anchor_a, anchor_b) };
    let (c, p) = (build::to_world(&at(child)?, on_child), build::to_world(&at(parent)?, on_parent));
    Some([c[0] - p[0], c[1] - p[1]])
}

// ------------------------------------------------------------------------------------ the turn

fn about(t: &Transform2D, q: [f32; 2], d: f32) -> Transform2D {
    let r = build::rotate([t.pos[0] - q[0], t.pos[1] - q[1]], d);
    Transform2D { pos: [q[0] + r[0], q[1] + r[1]], rot: t.rot + d }
}

/// The two layers meet: the bodies push each other apart when nothing joins them.
fn meet(st: &PhysicsState, x: Entity, y: Entity) -> bool {
    match (layers::applied_layer(st, x), layers::applied_layer(st, y)) {
        (Some(p), Some(q)) => p == q,
        _ => true,
    }
}

/// A turn worked out and not yet made: the new poses of the turning side and the joint as it is
/// then.
pub(super) struct Turn {
    poses: Vec<(Entity, Transform2D)>,
    kind: JointKind,
    /// The bend it makes, rad: of the joint's second body against its first.
    pub(super) bent: f32,
}

/// Why a step of a bend is not made.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Stop {
    /// Both sides are held.
    Held,
    /// It would push a body into another.
    Pushes,
    /// Its body presses on the part the connector holds it to, and turning on that edge would
    /// take it further than [`TEAR`] from the connector's point: the connector tears open.
    Tears,
}

/// One step of the bend of fixed joint `j` by `bend` rad (of b against a), with the turning side
/// at `poses` (where they are when not listed) and the joint as `kind`; the step is halved up
/// to `halvings` times when it would push something into something or tear the connector.
#[allow(clippy::too_many_arguments)]
fn step(
    w: &World,
    st: &PhysicsState,
    boxes: &layers::Boxes,
    joint: &Joint,
    kind: &JointKind,
    side: &Side,
    poses: &BTreeMap<Entity, Transform2D>,
    bend: f32,
    halvings: u32,
) -> Result<Turn, Stop> {
    let JointKind::Fixed { anchor_a, anchor_b, angle } = *kind else { return Err(Stop::Held) };
    let moved = side.moved();
    let partner = if moved == joint.b { joint.a } else { joint.b };
    let tfs = w.store::<Transform2D>();
    let at = |e: Entity| poses.get(&e).copied().or_else(|| tfs.get(e).copied());
    let (Some(pm), Some(pp)) = (at(moved), at(partner)) else { return Err(Stop::Held) };
    // The connector's point on the body that turns, where it is: the turn keeps it there, so
    // the joint is to the solver what it was (its error included), turned.
    let p = build::to_world(&pm, if moved == joint.a { anchor_a } else { anchor_b });
    // The body that turns turns by `d`: a's turn is the bend the other way.
    let sign = if moved == joint.b { 1.0 } else { -1.0 };
    let welded_meet = meet(st, moved, partner);
    let was = if welded_meet { layers::overlap_depth_between(st, moved, Some(&pm), partner, Some(&pp)) } else { 0.0 };
    let mut d = sign * bend;
    let mut tore = false;
    for _ in 0..=halvings {
        if !(d.is_finite() && d != 0.0) {
            break;
        }
        // About the connector's point, or about the edge it presses on.
        let mut pivot = Some(p);
        if welded_meet {
            let trial = about(&pm, p, d);
            if deeper(layers::overlap_depth_between(st, moved, Some(&trial), partner, Some(&pp)), was) {
                pivot = layers::deepest_point_between(st, moved, Some(&trial), partner, Some(&pp)).and_then(|(c, _)| {
                    // Where that point of the turning body is now.
                    let r = build::rotate([c[0] - p[0], c[1] - p[1]], -d);
                    let q = [p[0] + r[0], p[1] + r[1]];
                    let trial = about(&pm, q, d);
                    (!deeper(layers::overlap_depth_between(st, moved, Some(&trial), partner, Some(&pp)), was)).then_some(q)
                });
            }
        }
        if let Some(q) = pivot
            && let Some(turned) = clear_of_the_rest(w, st, boxes, side, partner, &at, q, d)
        {
            let mut kind = JointKind::Fixed { anchor_a, anchor_b, angle: angle + sign * d };
            if q != p {
                // The connector's point stays where it was: its point on the body that turned
                // moves (the weld tears open on the other side), by up to [`TEAR`] off the body.
                let Some(now) = turned.iter().find(|(e, _)| *e == moved).map(|(_, t)| *t) else { break };
                let off = |t: &Transform2D| layers::point_distance_at(st, moved, Some(t), p).unwrap_or(f32::INFINITY);
                if off(&now) > off(&pm).max(TEAR) {
                    tore = true;
                    d *= 0.5;
                    continue;
                }
                let local = build::to_local(&now, p);
                if let JointKind::Fixed { anchor_a, anchor_b, .. } = &mut kind {
                    *(if moved == joint.a { anchor_a } else { anchor_b }) = local;
                }
            }
            return Ok(Turn { poses: turned, kind, bent: sign * d });
        }
        d *= 0.5;
    }
    Err(if tore { Stop::Tears } else { Stop::Pushes })
}

/// The turning side turned by `d` about `q`: its new poses, or None when that pushes one of
/// them deeper into a body outside it (the partner of the connector apart: [`step`] sees to it)
/// by more than [`CLEAR`]. What the joints inside it give under their load (how far each is
/// from holding its body where the body it hangs on puts it) stays as it is in the world: the
/// turn is of what they hold, not of how they sag under it, or each would spring back.
#[allow(clippy::too_many_arguments)]
fn clear_of_the_rest(
    w: &World,
    st: &PhysicsState,
    boxes: &layers::Boxes,
    side: &Side,
    partner: Entity,
    at: &dyn Fn(Entity) -> Option<Transform2D>,
    q: [f32; 2],
    d: f32,
) -> Option<Vec<(Entity, Transform2D)>> {
    let moved = side.moved();
    let mut out: Vec<(Entity, Transform2D)> = Vec::with_capacity(side.tree.len());
    // How far each body is moved besides the turn, world (in the order of the tree).
    let mut shift: Vec<[f32; 2]> = Vec::with_capacity(side.tree.len());
    for (x, from) in &side.tree {
        let x = *x;
        let now = at(x)?;
        let mut by = [0.0f32; 2];
        if let Some((parent, j)) = from {
            let k = side.tree.iter().position(|(e, _)| e == parent)?;
            by = shift[k];
            if let Some(g) = gap(w, at, *j, x, *parent) {
                let r = build::rotate(g, d);
                by = [by[0] + g[0] - r[0], by[1] + g[1] - r[1]];
            }
        }
        shift.push(by);
        let mut then = about(&now, q, d);
        then.pos = [then.pos[0] + by[0], then.pos[1] + by[1]];
        if !(then.pos[0].is_finite() && then.pos[1].is_finite() && then.rot.is_finite()) {
            return None;
        }
        // What is near where it goes (where it is now, the turns made in this tick in).
        for y in boxes.near(st, x, Some(&then), CLEAR) {
            if side.members.binary_search(&y).is_ok() || (x == moved && y == partner) {
                continue;
            }
            let y_at = at(y);
            let deep = layers::push_depth_between(st, x, Some(&then), y, y_at.as_ref());
            if deep > CLEAR && deeper(deep, layers::push_depth_between(st, x, Some(&now), y, y_at.as_ref())) {
                return None;
            }
        }
        out.push((x, then));
    }
    Some(out)
}

/// What the bends of a tick look things up in: the joints by body and the boxes of the
/// colliders, kept up to date with the turns made.
pub(super) struct Bender {
    links: Links,
    boxes: layers::Boxes,
}

impl Bender {
    pub(super) fn of(w: &World) -> Bender {
        let st = w.resource::<PhysicsState>();
        Bender { links: Links::of(w), boxes: layers::Boxes::new(&st) }
    }

    /// The step of the bend of fixed connector `j` by `bend` rad in this tick, worked out, or
    /// why it is not made (even at a sixteenth).
    /// A step goes downhill only, to the bottom at most ([`to_the_bottom`]); one that would lift
    /// the side is not made (`Stop::Held`).
    pub(super) fn turn(&self, w: &World, st: &PhysicsState, j: Entity, bend: f32) -> Result<Turn, Stop> {
        let joint = w.get_cloned::<Joint>(j).ok_or(Stop::Held)?;
        let side = turning_side(w, &self.links, j, joint.a, joint.b).ok_or(Stop::Held)?;
        let bend = to_the_bottom(w, st, &joint, &side, bend);
        if bend == 0.0 {
            return Err(Stop::Held);
        }
        step(w, st, &self.boxes, &joint, &joint.kind.clone(), &side, &BTreeMap::new(), bend, HALVINGS)
    }

    /// Turn `t` is about to be made: its bodies are where it puts them from now on.
    pub(super) fn made(&mut self, st: &PhysicsState, t: &Turn) {
        for (e, pose) in &t.poses {
            self.boxes.put(st, *e, pose);
        }
    }
}

/// `bend` (rad, as `Stress::bent` counts it), as much of it as takes the weight of the side
/// down, in the gravity of the moment: a load bends a connector downhill only, and no further
/// than the bottom (the side's centre of mass straight below the connector's point); 0 for a
/// step that would lift the side. The bodies a step turns keep their motion, and the solver
/// stops them as it did before the step: a step that lifts them makes energy from nowhere
/// (stage 4 review: a rod with a 40 g weight whose weld yields at 0.3 % of their moment sagged
/// a step past straight down, sprang back on the solver's give and was lifted a step by it,
/// over and over, its energy rising by 2.1e-4 J in a tick at 5 rad/s, by 4e-5 J at 2 rad/s).
/// Without gravity, or with the weight at the connector's point, a step is made whole.
fn to_the_bottom(w: &World, st: &PhysicsState, joint: &Joint, side: &Side, bend: f32) -> f32 {
    let g = st.gravity();
    let JointKind::Fixed { anchor_a, anchor_b, .. } = joint.kind else { return bend };
    let moved = side.moved();
    let tfs = w.store::<Transform2D>();
    let Some(pm) = tfs.get(moved) else { return bend };
    let p = build::to_world(pm, if moved == joint.a { anchor_a } else { anchor_b });
    let (mut m, mut mx, mut my) = (0.0f32, 0.0f32, 0.0f32);
    for e in &side.members {
        let (Some((mass, local)), Some(t)) = (st.weight_of(*e), tfs.get(*e)) else { continue };
        let c = build::to_world(t, local);
        m += mass;
        mx += mass * c[0];
        my += mass * c[1];
    }
    if !(m > 0.0 && (g[0] != 0.0 || g[1] != 0.0)) {
        return bend;
    }
    let r = [mx / m - p[0], my / m - p[1]];
    if r[0] == 0.0 && r[1] == 0.0 {
        return bend;
    }
    // The turn of the moved body (counter-clockwise +) that points `r` along the gravity.
    let to_bottom = libm::atan2f(r[0] * g[1] - r[1] * g[0], r[0] * g[0] + r[1] * g[1]);
    let sign = if moved == joint.b { 1.0 } else { -1.0 };
    let d = sign * bend;
    if d * to_bottom < 0.0 {
        0.0
    } else if d.abs() > to_bottom.abs() {
        sign * to_bottom
    } else {
        bend
    }
}

/// Why `joint.set {bent}` cannot turn a connector.
pub(super) enum Stuck {
    /// Both sides are held.
    Held,
    /// The turn would push a body into another, or tear the connector open ([`Stop`]): how far
    /// it got, rad.
    Blocked(Stop, f32),
}

/// The whole bend `bend` (rad) of fixed connector `j`, in steps of at most [`SET_STEP`], each
/// as a tick's step is made (no halving): what `joint.set {bent}` makes, or why not.
pub(super) fn set_turn(w: &World, st: &PhysicsState, j: Entity, bend: f32) -> Result<Turn, Stuck> {
    let joint = w.get_cloned::<Joint>(j).ok_or(Stuck::Held)?;
    let links = Links::of(w);
    let boxes = layers::Boxes::new(st);
    let side = turning_side(w, &links, j, joint.a, joint.b).ok_or(Stuck::Held)?;
    let n = (bend.abs() / SET_STEP).ceil().max(1.0) as u32;
    let each = bend / n as f32;
    let mut poses = BTreeMap::new();
    let mut kind = joint.kind.clone();
    let mut done = 0.0f32;
    for _ in 0..n {
        let t = step(w, st, &boxes, &joint, &kind, &side, &poses, each, 0).map_err(|why| Stuck::Blocked(why, done))?;
        poses.extend(t.poses);
        kind = t.kind;
        done += t.bent;
    }
    Ok(Turn { poses: poses.into_iter().collect(), kind, bent: done })
}

/// Make the turn: the poses (a teleport for physics: the bodies are woken) and the joint.
pub(super) fn make(w: &mut World, j: Entity, t: Turn) {
    for (e, pose) in t.poses {
        w.insert(e, pose);
    }
    if let Some(mut joint) = w.get_mut::<Joint>(j) {
        joint.kind = t.kind;
    }
}

// ------------------------------------------------------------------------------------ shares

/// The capacity a connector is shared by: (force, torque), from its limits.
fn capacity(s: Option<&Stress>, kind: &str) -> Option<(f64, f64)> {
    let s = s?;
    let arm = arm(kind)? as f64;
    match (s.break_force, s.break_torque) {
        (Some(f), Some(t)) => Some((f as f64, t as f64)),
        (Some(f), None) => Some((f as f64, f as f64 * arm)),
        (None, Some(t)) => Some((t as f64 / arm, t as f64)),
        (None, None) => None,
    }
}

/// The two nodes a fixed connector joins, the lesser first: a body that moves, or the ground
/// (None) for everything else.
type Nodes = (Option<Entity>, Option<Entity>);

/// What each fixed connector of a group (two or more joining the same two bodies, a Stress on
/// one of them at least) is judged by: its share of the group's load. Groups whose joints the
/// solver did not all work on in this tick are left out (their members read their own load).
/// Every member of a group is in the second list (they do not bend).
pub(super) fn shares(w: &World, st: &PhysicsState) -> (BTreeMap<Entity, Carried>, BTreeSet<Entity>) {
    let (fasteners, joints, stresses) = (w.store::<Fastener>(), w.store::<Joint>(), w.store::<Stress>());
    // A body that moves is a node of its own; everything else is the ground (None).
    let rbs = w.store::<RigidBody>();
    let node = |e: Entity| rbs.get(e).is_some_and(|rb| rb.kind == BodyKind::Dynamic).then_some(e);
    let mut members: Vec<(Nodes, Entity)> = Vec::new();
    for (j, f) in fasteners.iter() {
        if !matches!(f.kind, FastenerKind::Weld | FastenerKind::Screw | FastenerKind::Bolt) {
            continue;
        }
        let Some(joint) = joints.get(j) else { continue };
        if !matches!(joint.kind, JointKind::Fixed { .. }) || !w.is_alive(joint.a) || !w.is_alive(joint.b) {
            continue;
        }
        let (x, y) = (node(joint.a), node(joint.b));
        if x == y {
            continue;
        }
        members.push((if x < y { (x, y) } else { (y, x) }, j));
    }
    members.sort_unstable();
    let (mut out, mut grouped) = (BTreeMap::new(), BTreeSet::new());
    let mut i = 0;
    while i < members.len() {
        let key = members[i].0;
        let n = members[i..].iter().take_while(|(k, _)| *k == key).count();
        let group: Vec<Entity> = members[i..i + n].iter().map(|(_, j)| *j).collect();
        i += n;
        if group.len() < 2 || !group.iter().any(|j| stresses.contains(*j)) {
            continue;
        }
        grouped.extend(group.iter().copied());
        // The body the group holds (the one that moves; of two, the later one).
        let Some(y) = key.1 else { continue };
        if let Some(split) = split(w, st, &group, y, &fasteners, &joints, &stresses) {
            out.extend(split);
        }
    }
    (out, grouped)
}

/// The weighted least-squares split of the wrench the group's joints apply to body `y`.
fn split(
    w: &World,
    st: &PhysicsState,
    group: &[Entity],
    y: Entity,
    fasteners: &gv_core::Store<Fastener>,
    joints: &gv_core::Store<Joint>,
    stresses: &gv_core::Store<Stress>,
) -> Option<Vec<(Entity, Carried)>> {
    // Each member: its point, the force and torque it applied to `y` (about that point), and
    // its capacity.
    let mut rows = Vec::with_capacity(group.len());
    for &j in group {
        let joint = joints.get(j)?;
        let l = st.joint_load(j).filter(|l| l.solved)?;
        let JointKind::Fixed { anchor_b, .. } = joint.kind else { return None };
        let p = build::to_world(&build::pose(w, joint.b)?, anchor_b);
        // The joint applied (force, torque) to b, and the opposite to a.
        let s = if joint.b == y { 1.0 } else { -1.0 };
        let kind = fasteners.get(j)?.kind.name();
        rows.push((
            [p[0] as f64, p[1] as f64],
            [s * l.force[0] as f64, s * l.force[1] as f64],
            s * l.torque as f64,
            capacity(stresses.get(j), kind),
            kind,
        ));
    }
    // Capacities from the limits when every member states them, else alike (the force 1, the
    // torque the kind's arm).
    let all = rows.iter().all(|r| r.3.is_some());
    let caps: Vec<(f64, f64)> =
        rows.iter().map(|r| if all { r.3.unwrap_or((1.0, 1.0)) } else { (1.0, arm(r.4).unwrap_or(0.0) as f64) }).collect();
    let k = rows.len() as f64;
    let o = [rows.iter().map(|r| r.0[0]).sum::<f64>() / k, rows.iter().map(|r| r.0[1]).sum::<f64>() / k];
    // The whole wrench about `o`.
    let (mut fx, mut fy, mut t) = (0.0f64, 0.0f64, 0.0f64);
    for r in &rows {
        let (rx, ry) = (r.0[0] - o[0], r.0[1] - o[1]);
        fx += r.1[0];
        fy += r.1[1];
        t += r.2 + rx * r.1[1] - ry * r.1[0];
    }
    // min Σ |f|²/F² + t²/T² with Σ f = (fx, fy), Σ (t + r × f) = t: f = F²(λx − ry λθ,
    // λy + rx λθ), t = T² λθ, and M λ = (fx, fy, t).
    let mut m = [[0.0f64; 3]; 3];
    for (r, (cf, ct)) in rows.iter().zip(&caps) {
        let (rx, ry) = (r.0[0] - o[0], r.0[1] - o[1]);
        let (f2, t2) = (cf * cf, ct * ct);
        let ux = [1.0, 0.0, -ry];
        let uy = [0.0, 1.0, rx];
        for a in 0..3 {
            for b in 0..3 {
                m[a][b] += f2 * (ux[a] * ux[b] + uy[a] * uy[b]);
            }
        }
        m[2][2] += t2;
    }
    let lam = solve3(m, [fx, fy, t])?;
    let mut out = Vec::with_capacity(rows.len());
    for ((r, (cf, ct)), j) in rows.iter().zip(&caps).zip(group) {
        let (rx, ry) = (r.0[0] - o[0], r.0[1] - o[1]);
        let f = [cf * cf * (lam[0] - ry * lam[2]), cf * cf * (lam[1] + rx * lam[2])];
        let tq = ct * ct * lam[2];
        let force = (f[0] * f[0] + f[1] * f[1]).sqrt();
        if !(force.is_finite() && tq.is_finite()) {
            return None;
        }
        out.push((*j, Carried { force: force as f32, torque: tq.abs() as f32 }));
    }
    Some(out)
}

/// `m x = v` for a symmetric 3×3 `m` (Cramer's rule). None when it is singular.
fn solve3(m: [[f64; 3]; 3], v: [f64; 3]) -> Option<[f64; 3]> {
    let det = |a: [[f64; 3]; 3]| {
        a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
            + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0])
    };
    let d = det(m);
    let scale = m.iter().flatten().fold(0.0f64, |s, x| s.max(x.abs()));
    if !(d.is_finite() && scale > 0.0 && d.abs() > 1e-12 * scale * scale * scale) {
        return None;
    }
    let mut x = [0.0f64; 3];
    for (c, xc) in x.iter_mut().enumerate() {
        let mut a = m;
        for r in 0..3 {
            a[r][c] = v[r];
        }
        *xc = det(a) / d;
    }
    Some(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solve3_solves_and_refuses_a_singular_matrix() {
        let m = [[2.0, 0.0, 1.0], [0.0, 3.0, 0.0], [1.0, 0.0, 4.0]];
        let x = solve3(m, [3.0, 3.0, 5.0]).unwrap();
        for (r, want) in m.iter().zip([3.0, 3.0, 5.0]) {
            let got: f64 = r.iter().zip(&x).map(|(a, b)| a * b).sum();
            assert!((got - want).abs() < 1e-12, "{x:?}");
        }
        assert!(solve3([[1.0, 2.0, 3.0], [2.0, 4.0, 6.0], [0.0, 0.0, 1.0]], [1.0, 1.0, 1.0]).is_none());
    }

    #[test]
    fn a_turn_about_a_point_keeps_the_point() {
        let t = Transform2D { pos: [1.0, 0.0], rot: 0.25 };
        let q = [0.5, 0.5];
        let r = about(&t, q, 0.3);
        assert!((r.rot - 0.55).abs() < 1e-6);
        let d0 = build::dist(t.pos, q);
        let d1 = build::dist(r.pos, q);
        assert!((d0 - d1).abs() < 1e-6, "{d0} {d1}");
    }
}
