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
//! **A step goes down in energy** ([`Bender::aim`]). The bodies a turn moves keep their motion,
//! so a turn that lifts them would make energy unless something pays for it. A step is made as
//! far as the side's weight takes it down ([`to_the_bottom`]), and beyond that (up, or past
//! the bottom) only as far as what pushes the side pays for it and for the work of bending:
//! the springs with an end on it and the solid hands that press on it ([`Lift`]). The
//! solver's give, the side's swing, a blow or a motor through the weld pay for nothing.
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
use crate::hand::{self, Hand};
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
/// only pull, and not springs, which give. Joints whose bodies are not both alive are left out
/// when they are asked for ([`Links::of_body`]): built from the joints alone, the rows stay
/// right while no joint is written ([`Bender`] keeps them between ticks).
#[derive(Default)]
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
            v.push((joint.a, joint.b, j));
            v.push((joint.b, joint.a, j));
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
    /// The rows of body `e` whose bodies are both alive.
    fn of_body<'a>(&'a self, w: &'a World, e: Entity) -> impl Iterator<Item = &'a (Entity, Entity, Entity)> {
        let i = e.index as usize;
        let (from, to) = match (self.starts.get(i), self.starts.get(i + 1)) {
            (Some(a), Some(b)) => (*a as usize, *b as usize),
            _ => (0, 0),
        };
        self.rows[from..to].iter().filter(move |r| r.0 == e && w.is_alive(r.0) && w.is_alive(r.1))
    }
}

/// A number for each body a search meets, by entity index, forgotten all at once by
/// [`Slots::clear`] (a new stamp): O(1) to ask and to set, whatever the size of the world.
/// Kept between ticks (in [`Bender`]): it grows to the largest entity index met, once.
#[derive(Default)]
pub(super) struct Slots {
    stamp: u32,
    at: Vec<(u32, u32)>,
}

impl Slots {
    fn clear(&mut self) {
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.at.fill((0, 0));
            self.stamp = 1;
        }
    }
    fn get(&self, e: Entity) -> Option<u32> {
        self.at.get(e.index as usize).filter(|(s, _)| *s == self.stamp).map(|(_, v)| *v)
    }
    fn set(&mut self, e: Entity, v: u32) {
        let i = e.index as usize;
        if i >= self.at.len() {
            self.at.resize(i + 1, (0, 0));
        }
        self.at[i] = (self.stamp, v);
    }
}

/// The side of a fixed joint that turns: its bodies in the order they were reached from the
/// body of the joint that turns (the first), each with the body and the joint it was reached
/// through and where that body is in the tree.
pub(super) struct Side {
    /// Its bodies, sorted.
    members: Vec<Entity>,
    tree: Vec<(Entity, Option<Reached>)>,
}

/// How a body of a [`Side`] was reached: the body and the joint it was reached through, and
/// where that body is in the tree.
type Reached = (Entity, Entity, usize);

impl Side {
    fn moved(&self) -> Entity {
        self.tree[0].0
    }
}

/// An asked bend's two bodies (a, b) and their pieces (a's, b's).
type Ends = ((Entity, Entity), (u32, u32));

/// The side of joint `except` that `from` is on: `from` and every body joined to it by
/// [`Links`] but `except`. None when it is held: it reaches `other` (the joint's other body: a
/// closed loop), a body that does not move (fixed, kinematic, a point of the board), a hand, a
/// body without a pose, or more than [`MAX_SET`] bodies.
fn free_side(w: &World, links: &Links, seen: &mut Slots, from: Entity, except: Entity, other: Entity) -> Option<Side> {
    search(w, links, seen, from, except, other, None).unwrap_or(None)
}

/// It meets another bend asked for in this tick ([`search`]).
struct Meets;

/// [`free_side`], given up (`Meets`) where it meets a joint `asked` holds (another bend asked
/// for in this tick).
fn search(
    w: &World,
    links: &Links,
    seen: &mut Slots,
    from: Entity,
    except: Entity,
    other: Entity,
    asked: Option<&Slots>,
) -> Result<Option<Side>, Meets> {
    seen.clear();
    seen.set(from, 0);
    let mut tree = vec![(from, None)];
    let mut i = 0;
    while i < tree.len() {
        let e = tree[i].0;
        let at = i;
        i += 1;
        if held(w, e) || e == other || tree.len() > MAX_SET {
            return Ok(None);
        }
        for (_, next, j) in links.of_body(w, e) {
            if *j == except {
                continue;
            }
            if asked.is_some_and(|asked| asked.get(*j).is_some()) {
                return Err(Meets);
            }
            if seen.get(*next).is_none() {
                seen.set(*next, tree.len() as u32);
                tree.push((*next, Some((e, *j, at))));
            }
        }
    }
    let mut members: Vec<Entity> = tree.iter().map(|(e, _)| *e).collect();
    members.sort_unstable();
    Ok(Some(Side { members, tree }))
}

/// Body `e` holds whatever is joined to it where it is: it does not move (fixed, kinematic, a
/// point of the board), a hand holds it, or it has no pose.
fn held(w: &World, e: Entity) -> bool {
    !build::is_dynamic(w, e) || w.has::<Hand>(e) || build::pose(w, e).is_none()
}

/// The side a bend of fixed joint `j` (between `a` and `b`) turns: b's when it is free, else
/// a's. None: both are held.
fn turning_side(w: &World, links: &Links, seen: &mut Slots, j: Entity, a: Entity, b: Entity) -> Option<Side> {
    free_side(w, links, seen, b, j, a).or_else(|| free_side(w, links, seen, a, j, b))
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
/// to `halvings` times when it would push something into something or tear the connector, or
/// (`paid`: a step part of which lifts the side, [`Lift`]) when what pushes the side would not
/// pay for it.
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
    paid: Option<&Lift>,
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
        if let Some(q) = pivot(st, moved, partner, &pm, &pp, p, d, welded_meet.then_some(was))
            && paid.is_none_or(|lift| lift.fits(q, d))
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

/// What body `moved` (at `pm`) turns about by `d` against `partner` (at `pp`), the connector's
/// point being `p`: that point, or, when the turn would put it deeper into its partner than it
/// was (`was`; None: their layers do not meet), the point of it that would go deepest (the edge
/// it presses on), as it is now. None: it goes deeper either way.
#[allow(clippy::too_many_arguments)]
fn pivot(
    st: &PhysicsState,
    moved: Entity,
    partner: Entity,
    pm: &Transform2D,
    pp: &Transform2D,
    p: [f32; 2],
    d: f32,
    was: Option<f32>,
) -> Option<[f32; 2]> {
    let Some(was) = was else { return Some(p) };
    let trial = about(pm, p, d);
    if !deeper(layers::overlap_depth_between(st, moved, Some(&trial), partner, Some(pp)), was) {
        return Some(p);
    }
    layers::deepest_point_between(st, moved, Some(&trial), partner, Some(pp)).and_then(|(c, _)| {
        // Where that point of the turning body is now.
        let r = build::rotate([c[0] - p[0], c[1] - p[1]], -d);
        let q = [p[0] + r[0], p[1] + r[1]];
        let trial = about(pm, q, d);
        (!deeper(layers::overlap_depth_between(st, moved, Some(&trial), partner, Some(pp)), was)).then_some(q)
    })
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
        if let Some((parent, j, k)) = from {
            by = shift[*k];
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
/// colliders, kept up to date with the turns made. Kept between ticks (a runtime resource of
/// the world, never state): the joints are built again when a joint was written by anything
/// but a bend ([`World::store_version`]), the boxes are brought up to date with the bodies that
/// moved since ([`gv_physics::Moves`]) and built again after a restore. So a tick's bends cost
/// what they turn and what moved, not the world (docs/systems/joint.md, "What the system
/// costs").
#[derive(Default)]
pub(super) struct Bender {
    links: Links,
    /// The version of the joints' column [`Bender::links`] was built at.
    joints: Option<u64>,
    boxes: layers::Boxes,
    /// The log of moves and the entry of it [`Bender::boxes`] are up to date with.
    moves: Option<(u64, u64)>,
    seen: Slots,
    /// [`Bender::plan`]: the piece of each body, the want of each joint asked to bend; and
    /// [`Bender::series`]: the node of each body.
    pieces: Slots,
    wanted: Slots,
    nodes: Slots,
    /// The bodies whose boxes [`Bender::boxes_now`] last brought up to date (all of them when
    /// it built them again; perf.stats shows it).
    pub(super) refreshed: usize,
    /// The fixed connectors that may hold the same two bodies ([`shares`]), and the versions
    /// of the fasteners' and the bodies' columns they were found at.
    groups: Vec<(Nodes, Vec<Entity>)>,
    grouped_at: Option<(u64, u64)>,
    /// The springs of the world by body: (a body, the spring joint), sorted (built with
    /// [`Bender::links`]): what pulls a side besides its weight ([`Lift`]).
    springs: Vec<(Entity, Entity)>,
    /// The solid hands that press on bodies in this tick ([`Bender::pushes_now`]).
    hands: Hands,
}

/// How near a hand (or what it grips) must be to a body to press on it, m: its drive keeps it
/// against what it pushes, but the solver's last sub-step of a tick may have just pushed them a
/// hair apart (measured: up to a millimetre in the workshop).
const PRESS_GAP: f32 = 0.002;

/// The solid hands that press on bodies in a tick, bare or through what they grip, and with
/// what push (`hand::push`, along the normal of the contact): what pays for a bend that lifts
/// the side they press on ([`Lift`]). A hand pays for one bend a tick.
#[derive(Default)]
pub(super) struct Hands {
    /// (body pressed on, the hand (an index into `used`), the contact point, the push on the
    /// body, N), sorted by body.
    presses: Vec<(Entity, usize, [f32; 2], [f32; 2])>,
    used: Vec<bool>,
}

impl Bender {
    /// The bender of the world, taken out of it (put it back with [`Bender::keep`]), its joints
    /// by body up to date with the world (its boxes: [`Bender::boxes_now`]).
    pub(super) fn take(w: &mut World) -> Bender {
        let mut b = w.take_runtime::<Bender>().unwrap_or_default();
        let version = w.store_version::<Joint>();
        b.refreshed = 0;
        let columns = (w.store_version::<Fastener>(), w.store_version::<RigidBody>());
        if b.joints != Some(version) || b.grouped_at != Some(columns) {
            b.groups = groups(w);
            b.grouped_at = Some(columns);
        }
        if b.joints != Some(version) {
            b.links = Links::of(w);
            b.springs = springs_of(w);
            b.joints = Some(version);
        }
        b.hands = Hands::default();
        b
    }

    /// The solid hands that press on bodies now ([`Hands`]): read once in a tick that bends,
    /// before any bend of it moved a body (the contacts are those of the physics step).
    pub(super) fn pushes_now(&mut self, w: &World) {
        let st = w.resource::<PhysicsState>();
        let mut hands = Hands::default();
        for (e, h) in w.store::<Hand>().iter() {
            let Some(push) = hand::push(w, e) else { continue };
            let i = hands.used.len();
            hands.used.push(false);
            // Bare, and through what it grips.
            for by in std::iter::once(e).chain(h.grip.map(|g| g.target)) {
                for t in layers::touching(&st, by, PRESS_GAP) {
                    let along = push[0] * t.normal[0] + push[1] * t.normal[1];
                    if along > 0.0 && along.is_finite() && !w.has::<Hand>(t.other) {
                        hands.presses.push((t.other, i, t.point, [along * t.normal[0], along * t.normal[1]]));
                    }
                }
            }
        }
        hands.presses.sort_by_key(|p| (p.0, p.1));
        self.hands = hands;
    }

    /// Something besides its weight pushes body `e` in this tick: a spring with an end on it, or
    /// a hand that presses on it.
    fn pushed(&self, e: Entity) -> bool {
        self.springs.get(self.springs.partition_point(|r| r.0 < e)).is_some_and(|r| r.0 == e)
            || self.hands.presses.get(self.hands.presses.partition_point(|p| p.0 < e)).is_some_and(|p| p.0 == e)
    }

    /// The groups of [`shares`] ([`Bender::take`]).
    pub(super) fn groups(&self) -> &[(Nodes, Vec<Entity>)] {
        &self.groups
    }

    /// Put back for the next tick. Nothing but the bends made since [`Bender::take`] wrote a
    /// joint, and they wrote the joints they bent (their anchors and rest angles, not which
    /// bodies they join): the joints by body are still right.
    pub(super) fn keep(mut self, w: &mut World) {
        if self.joints.is_some() {
            self.joints = Some(w.store_version::<Joint>());
        }
        w.insert_runtime(self);
    }

    /// The boxes of the colliders brought up to date with the bodies that moved since they
    /// last were ([`gv_physics::Moves`]), or built again (after a restore, or more moves than
    /// the log keeps).
    pub(super) fn boxes_now(&mut self, w: &World) {
        let st = w.resource::<PhysicsState>();
        let rt = w.runtime::<gv_physics::PhysicsRuntime>();
        let log = rt.as_ref().map(|rt| &rt.moves);
        let since = match (log, self.moves) {
            (Some(log), Some((id, seq))) if log.id() == id => log.since(seq),
            _ => None,
        };
        match since {
            Some(moved) => {
                for e in moved {
                    self.boxes.refresh(&st, *e);
                }
                self.refreshed = moved.len();
            }
            None => {
                self.boxes = layers::Boxes::new(&st);
                self.refreshed = st.body_entities().count();
            }
        }
        self.moves = log.map(|log| (log.id(), log.end()));
    }

    /// The step of the bend of fixed connector `j` by `bend` rad in this tick, worked out, or
    /// why it is not made (even at a sixteenth). `side`: the side it turns, when it was found
    /// already ([`Bender::plan`]); `yield_torque`: the connector's, N·m.
    /// A step goes down in energy ([`Bender::aim`]): downhill in the weight of the side, to the
    /// bottom at most ([`to_the_bottom`]), and beyond that (up, or past the bottom) only as far
    /// as the springs and the hands that push the side pay for it ([`Lift`]). Not at all:
    /// `Stop::Held`.
    pub(super) fn turn(
        &mut self,
        w: &World,
        st: &PhysicsState,
        j: Entity,
        bend: f32,
        side: Option<Side>,
        yield_torque: f32,
    ) -> Result<Turn, Stop> {
        let joint = w.get_cloned::<Joint>(j).ok_or(Stop::Held)?;
        let side = match side {
            Some(side) => side,
            None => turning_side(w, &self.links, &mut self.seen, j, joint.a, joint.b).ok_or(Stop::Held)?,
        };
        let aim = self.aim(w, st, &joint, &side, bend, yield_torque).ok_or(Stop::Held)?;
        let made = step(w, st, &self.boxes, &joint, &joint.kind.clone(), &side, &BTreeMap::new(), aim.bend, HALVINGS, aim.lift.as_ref());
        // A hand paid for the step when it went past the weight's part.
        if let (Ok(t), Some(lift)) = (&made, &aim.lift)
            && t.bent.abs() > lift.done.abs()
        {
            for h in &lift.hands {
                if let Some(used) = self.hands.used.get_mut(h.0) {
                    *used = true;
                }
            }
        }
        made
    }

    /// How side `side` of fixed connector `joint` may turn for a bend of `bend` rad (of b against
    /// a): as far as [`to_the_bottom`] takes it in its weight (all of it without gravity), and
    /// the rest of `bend` (a step that lifts the side, or the part past the bottom) as far as
    /// [`Lift`] finds it paid for, halved up to [`HALVINGS`] times. A side that something
    /// besides its weight pushes (a spring, a hand) takes even its weight's part only as far as
    /// that lowers the energy of all of them: a weight that sinks by stretching a spring further
    /// than its height pays for, or against a hand that holds it up, does not sink (stage 7
    /// review: a sprung weld sagged by its weight, flipped back by the spring's pull, for ever).
    /// None: not at all.
    fn aim(&self, w: &World, st: &PhysicsState, joint: &Joint, side: &Side, bend: f32, yield_torque: f32) -> Option<Aim> {
        let Some(down) = to_the_bottom(w, st, joint, side, bend) else {
            // No weight takes part (no gravity, or the weight at the connector's point): the
            // step is made whole, as it always was.
            return (bend != 0.0).then_some(Aim { bend, lift: None });
        };
        let Some(lift) = self.lift(w, st, joint, side, down, yield_torque) else {
            // Nothing but its weight pushes the side: its weight's part, downhill.
            return (down != 0.0).then_some(Aim { bend: down, lift: None });
        };
        let sign = if side.moved() == joint.b { 1.0 } else { -1.0 };
        // In the moved body's turn: the rest past the weight's part, halved...
        if down != bend {
            let mut e = sign * (bend - down);
            for _ in 0..=HALVINGS {
                let d = sign * down + e;
                if lift.fits(lift.p, d) {
                    return Some(Aim { bend: sign * d, lift: Some(lift) });
                }
                e *= 0.5;
            }
        }
        // ...else the weight's part, halved, as far as it lowers the energy.
        let mut d = sign * down;
        for _ in 0..=HALVINGS {
            if d != 0.0 && lift.fits(lift.p, d) {
                return Some(Aim { bend: sign * d, lift: Some(lift) });
            }
            d *= 0.5;
        }
        None
    }

    /// What pushes side `side` of fixed connector `joint` besides its weight, when anything
    /// does (a spring with one end on it, a hand that presses on it and has not paid for a bend
    /// in this tick): the energy a turn of it costs ([`Lift`]). `down`: the part of the bend its
    /// weight takes (rad, of b against a).
    fn lift(&self, w: &World, st: &PhysicsState, joint: &Joint, side: &Side, down: f32, yield_torque: f32) -> Option<Lift> {
        let JointKind::Fixed { anchor_a, anchor_b, .. } = joint.kind else { return None };
        if !side.members.iter().any(|e| self.pushed(*e)) {
            return None;
        }
        let moved = side.moved();
        let tfs = w.store::<Transform2D>();
        let p = build::to_world(tfs.get(moved)?, if moved == joint.a { anchor_a } else { anchor_b });
        let g = st.gravity();
        let (mut m, mut mx, mut my) = (0.0f64, 0.0f64, 0.0f64);
        let mut springs = Vec::new();
        let mut hands = Vec::new();
        let joints = w.store::<Joint>();
        for e in &side.members {
            let Some(t) = tfs.get(*e) else { continue };
            if let Some((mass, local)) = st.weight_of(*e) {
                let c = build::to_world(t, local);
                m += mass as f64;
                mx += mass as f64 * c[0] as f64;
                my += mass as f64 * c[1] as f64;
            }
            let from = self.springs.partition_point(|r| r.0 < *e);
            for (_, s) in self.springs[from..].iter().take_while(|r| r.0 == *e) {
                let Some(spring) = joints.get(*s) else { continue };
                let JointKind::Spring { anchor_a, anchor_b, rest_length, stiffness, .. } = spring.kind else { continue };
                let (on, off, at_on, at_off) =
                    if spring.a == *e { (spring.a, spring.b, anchor_a, anchor_b) } else { (spring.b, spring.a, anchor_b, anchor_a) };
                if on == off || side.members.binary_search(&off).is_ok() {
                    continue;
                }
                let Some(t_off) = tfs.get(off) else { continue };
                springs.push((build::to_world(t, at_on), build::to_world(t_off, at_off), stiffness, rest_length));
            }
            let from = self.hands.presses.partition_point(|r| r.0 < *e);
            for (_, h, at, push) in self.hands.presses[from..].iter().take_while(|r| r.0 == *e) {
                if !self.hands.used.get(*h).copied().unwrap_or(true) {
                    hands.push((*h, *at, *push));
                }
            }
        }
        if springs.is_empty() && hands.is_empty() {
            return None;
        }
        let weight = if m > 0.0 { [m * g[0] as f64, m * g[1] as f64] } else { [0.0; 2] };
        let centre = if m > 0.0 { [mx / m, my / m] } else { [p[0] as f64, p[1] as f64] };
        let sign = if moved == joint.b { 1.0 } else { -1.0 };
        let mut lift = Lift { p, done: sign * down, yield_torque: yield_torque.max(0.0), weight, centre, springs, hands, now: 0.0 };
        lift.now = lift.energy(p, 0.0);
        lift.now.is_finite().then_some(lift)
    }

    /// Turn `t` is about to be made: its bodies are where it puts them from now on.
    pub(super) fn made(&mut self, st: &PhysicsState, t: &Turn) {
        for (e, pose) in &t.poses {
            self.boxes.put(st, *e, pose);
        }
    }
}

/// How a side turns in a tick ([`Bender::aim`]): the bend (of b against a, rad), and what pays
/// for the part of it its weight does not take, when there is one.
struct Aim {
    bend: f32,
    lift: Option<Lift>,
}

/// What pushes a side besides its weight, and what a turn of it costs (`Bender::lift`): the
/// potential energy of the side in the gravity, of the springs with one end on it, and of the
/// hands that press on it (each a constant push at its point of contact: what its drive keeps
/// up as it follows). A turn by `d` (the moved body's, rad) about a point `q` **fits** when it
/// lowers that energy by at least the work of bending the part of it beyond what its weight
/// takes ([`to_the_bottom`]): the yield torque times that angle. So a step that lifts a side is
/// paid for by what pushes it, and the bend's own work besides; a step its weight takes may
/// not raise the energy of the springs and the hands more than its height falls; and no step
/// makes energy: a side nothing but its weight pushes is never lifted (the stage-4 pump:
/// joint.md, "How it moves").
pub(super) struct Lift {
    /// The connector's point (what a turn of the weight alone is about), world.
    p: [f32; 2],
    /// The part of the turn the weight takes, rad (the moved body's).
    done: f32,
    yield_torque: f32,
    /// The weight of the side, N (m·g), and its centre of mass, world.
    weight: [f64; 2],
    centre: [f64; 2],
    /// (its end on the side, its other end, both world; stiffness N/m; rest length m).
    springs: Vec<([f32; 2], [f32; 2], f32, f32)>,
    /// (the hand, the point it presses at, world, its push on the side, N).
    hands: Vec<(usize, [f32; 2], [f32; 2])>,
    /// The energy as the side is, J.
    now: f64,
}

impl Lift {
    /// The energy of the side turned by `d` about `q`, J (to an arbitrary zero).
    fn energy(&self, q: [f32; 2], d: f32) -> f64 {
        let q = [q[0] as f64, q[1] as f64];
        let turn = |x: [f64; 2]| {
            let r = rotate64([x[0] - q[0], x[1] - q[1]], d as f64);
            [q[0] + r[0], q[1] + r[1]]
        };
        let c = turn(self.centre);
        // Height: −m·g·(where the centre goes).
        let mut e = -(self.weight[0] * (c[0] - self.centre[0]) + self.weight[1] * (c[1] - self.centre[1]));
        for (on, off, k, rest) in &self.springs {
            let x = turn([on[0] as f64, on[1] as f64]);
            let len = (x[0] - off[0] as f64).hypot(x[1] - off[1] as f64);
            let s = len - *rest as f64;
            e += 0.5 * *k as f64 * s * s;
        }
        // A hand does the work of its push along the way its point goes (the least of the
        // points it presses at, for a hand that presses at several).
        let mut i = 0;
        while i < self.hands.len() {
            let h = self.hands[i].0;
            let mut least = f64::INFINITY;
            while i < self.hands.len() && self.hands[i].0 == h {
                let (_, at, push) = self.hands[i];
                let x = turn([at[0] as f64, at[1] as f64]);
                least = least.min(push[0] as f64 * (x[0] - at[0] as f64) + push[1] as f64 * (x[1] - at[1] as f64));
                i += 1;
            }
            e -= least;
        }
        e
    }

    /// A turn by `d` about `q` fits ([`Lift`]).
    fn fits(&self, q: [f32; 2], d: f32) -> bool {
        let work = self.yield_torque as f64 * (d.abs() - self.done.abs()).max(0.0) as f64;
        self.energy(q, d) - self.now + work <= 0.0
    }
}

/// The springs of a world by body: (a body, the spring), both ends, sorted.
fn springs_of(w: &World) -> Vec<(Entity, Entity)> {
    let mut v = Vec::new();
    for (j, joint) in w.store::<Joint>().iter() {
        if matches!(joint.kind, JointKind::Spring { .. }) && joint.a != joint.b {
            v.push((joint.a, j));
            v.push((joint.b, j));
        }
    }
    v.sort_unstable();
    v
}

/// `bend` (rad, as `Stress::bent` counts it), as much of it as takes the weight of the side
/// down, in the gravity of the moment: the part of a step the weight makes, downhill and no
/// further than the bottom (the side's centre of mass straight below the connector's point);
/// 0 for a step that would lift the side. The rest is made only as far as something else
/// pays for it ([`Lift`]): the bodies a step turns keep their motion, and the solver stops
/// them as it did before the step, so a step that lifts them unpaid makes energy from nowhere
/// (stage 4 review: a rod with a 40 g weight whose weld yields at 0.3 % of their moment sagged
/// a step past straight down, sprang back on the solver's give and was lifted a step by it,
/// over and over, its energy rising by 2.1e-4 J in a tick at 5 rad/s, by 4e-5 J at 2 rad/s).
/// Without gravity, or with the weight at the connector's point, no weight takes part: None,
/// and a step is made whole.
fn to_the_bottom(w: &World, st: &PhysicsState, joint: &Joint, side: &Side, bend: f32) -> Option<f32> {
    let g = st.gravity();
    let JointKind::Fixed { anchor_a, anchor_b, .. } = joint.kind else { return None };
    let moved = side.moved();
    let tfs = w.store::<Transform2D>();
    let pm = tfs.get(moved)?;
    let p = build::to_world(pm, if moved == joint.a { anchor_a } else { anchor_b });
    let (mut m, mut mx, mut my) = (0.0f32, 0.0f32, 0.0f32);
    for e in &side.members {
        let (Some((mass, local)), Some(t)) = (st.weight_of(*e), tfs.get(*e)) else { continue };
        let c = build::to_world(t, local);
        m += mass;
        mx += mass * c[0];
        my += mass * c[1];
    }
    let r = [mx / m - p[0], my / m - p[1]];
    if !(m > 0.0 && (g[0] != 0.0 || g[1] != 0.0)) || (r[0] == 0.0 && r[1] == 0.0) {
        return None;
    }
    let sign = if moved == joint.b { 1.0 } else { -1.0 };
    Some(downhill(r, g, sign, bend))
}

/// [`to_the_bottom`] of a side whose centre of mass is `r` from the connector's point, turned by
/// `sign` × `bend`.
fn downhill(r: [f32; 2], g: [f32; 2], sign: f32, bend: f32) -> f32 {
    if r[0] == 0.0 && r[1] == 0.0 {
        return bend;
    }
    // The turn of the moved body (counter-clockwise +) that points `r` along the gravity.
    let to_bottom = libm::atan2f(r[0] * g[1] - r[1] * g[0], r[0] * g[0] + r[1] * g[1]);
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
    let side = turning_side(w, &links, &mut Slots::default(), j, joint.a, joint.b).ok_or(Stuck::Held)?;
    let n = (bend.abs() / SET_STEP).ceil().max(1.0) as u32;
    let each = bend / n as f32;
    let mut poses = BTreeMap::new();
    let mut kind = joint.kind.clone();
    let mut done = 0.0f32;
    for _ in 0..n {
        let t = step(w, st, &boxes, &joint, &kind, &side, &poses, each, 0, None).map_err(|why| Stuck::Blocked(why, done))?;
        poses.extend(t.poses);
        kind = t.kind;
        done += t.bent;
    }
    Ok(Turn { poses: poses.into_iter().collect(), kind, bent: done })
}

/// Make the turn: the poses (a teleport for physics: the bodies are woken) and the joint.
pub(super) fn make(w: &mut World, j: Entity, t: Turn, written: &mut Written) {
    for (e, pose) in t.poses {
        w.insert(e, pose);
        written.bodies.push(e);
    }
    if let Some(mut joint) = w.get_mut::<Joint>(j) {
        joint.kind = t.kind;
        written.joints.push(j);
    }
}

/// What the bends of a tick wrote: the poses of these bodies and the kinds of these joints
/// (nothing else), for [`gv_physics::sync_written`].
#[derive(Default)]
pub(super) struct Written {
    pub(super) bodies: Vec<Entity>,
    pub(super) joints: Vec<Entity>,
}

// ------------------------------------------------------------------------------------ in series

/// A body that is in no piece the bends of a tick can turn ([`Bender::plan`]): it does not
/// move, or a piece of more than [`MAX_SET`] bodies, or one that touches such a body.
const GROUND: u32 = u32::MAX;

/// How the bends a tick asks for are made, in the order of their first want (the order of the
/// `joint.Stress` column). The bends of a structure in which one bend turns a side that holds
/// other bends that turn ("in series", a chain hanging on welds that all yield) are worked out
/// together and made at once ([`Bender::series`]); every other bend is made alone, as it was
/// before ([`Bender::turn`]).
pub(super) enum Plan {
    /// Want `k` turns alone ([`Bender::turn`]), the side it turns found already or not.
    One(usize, Option<Side>),
    /// Want `k` cannot turn: both its sides are held.
    Held(usize),
    /// Bends in series.
    Series(Series),
}

/// Bends in series: the side of the first ("the outermost") holds the sides of all the others.
pub(super) struct Series {
    /// Its wants, in their order.
    pub(super) wants: Vec<usize>,
    /// The bodies of the outermost side, each after the body it hangs on.
    nodes: Vec<Node>,
}

struct Node {
    e: Entity,
    /// The node it hangs on and the joint it hangs by (None: the first, the outermost bend's
    /// body).
    up: Option<(usize, Entity)>,
    /// The want whose side starts at this body (the joint it hangs by bends).
    want: Option<usize>,
}

/// Bends in series worked out: where every body of them goes, the joints that bent as they are
/// then, and what each want made (the bend of b against a, rad) or why it made none.
pub(super) struct Made {
    poses: Vec<(Entity, Transform2D)>,
    joints: Vec<(Entity, JointKind)>,
    pub(super) results: Vec<(usize, Result<f32, Stop>)>,
}

/// One piece of [`Bender::plan`]: (its bodies, held).
type Piece = (u32, bool);

/// The piece of the bodies joined to `e` by joints that are not asked to bend in this tick, or
/// [`GROUND`].
fn piece_of(w: &World, links: &Links, of_piece: &mut Slots, wanted: &Slots, pieces: &mut Vec<Piece>, e: Entity) -> u32 {
    if !w.is_alive(e) || held(w, e) {
        return GROUND;
    }
    let id = match of_piece.get(e) {
        Some(id) => id,
        None => {
            let id = pieces.len() as u32;
            of_piece.set(e, id);
            let (mut queue, mut i, mut is_held) = (vec![e], 0, false);
            while i < queue.len() {
                let x = queue[i];
                i += 1;
                if queue.len() > MAX_SET {
                    is_held = true;
                    break;
                }
                for (_, next, j) in links.of_body(w, x) {
                    if wanted.get(*j).is_some() {
                        continue;
                    }
                    match of_piece.get(*next) {
                        // Another piece: one cut short at MAX_SET, of which this is a part.
                        Some(p) => is_held |= p != id,
                        None if held(w, *next) => is_held = true,
                        None => {
                            of_piece.set(*next, id);
                            queue.push(*next);
                        }
                    }
                }
            }
            pieces.push((queue.len() as u32, is_held));
            id
        }
    };
    if pieces[id as usize].1 { GROUND } else { id }
}

impl Bender {
    /// How the bends `asks` asks for ((connector, bend of b against a, rad; 0: none)) are made.
    /// Two or more of them: the sides each would turn are worked out for all of them at once, in
    /// a time that grows with the bodies and the joints they hold, not with the sum of their
    /// sides. Every body joined to an asked bend by joints that are not asked to bend is in one
    /// piece with it; the asked bends join the pieces. Where the pieces of a structure and its
    /// bends make a tree, a bend's two sides are the two parts of the tree it joins: its side
    /// is b's when b's part holds no body that does not move (and has at most [`MAX_SET`]
    /// bodies), else a's, else it is held: what [`turning_side`] finds for it alone. Where they
    /// do not make a tree (a closed loop of bends), or two bends would turn sides that overlap
    /// without one holding the other, every bend of that structure is made alone.
    pub(super) fn plan(&mut self, w: &World, asks: &[(Entity, f32)]) -> Vec<Plan> {
        let mut asked: Vec<usize> = (0..asks.len()).filter(|k| asks[*k].1 != 0.0).collect();
        if asked.len() < 2 {
            return (0..asks.len()).map(|k| Plan::One(k, None)).collect();
        }
        let Bender { links, seen, pieces: of_piece, wanted, nodes: of_node, .. } = self;
        wanted.clear();
        for &k in &asked {
            wanted.set(asks[k].0, k as u32);
        }
        let joints = w.store::<Joint>();
        // First each bend's side as [`turning_side`] finds it, given up where it meets another
        // asked bend: a bend that meets none turns alone (most do: a cost that grows with the
        // bends, not with the sum of their sides), the others are planned together.
        let mut plans: Vec<(usize, Plan)> = (0..asks.len()).filter(|k| asks[*k].1 == 0.0).map(|k| (k, Plan::One(k, None))).collect();
        asked.retain(|&k| {
            let Some(joint) = joints.get(asks[k].0) else {
                plans.push((k, Plan::Held(k)));
                return false;
            };
            let found = match search(w, links, seen, joint.b, asks[k].0, joint.a, Some(&*wanted)) {
                Ok(None) => search(w, links, seen, joint.a, asks[k].0, joint.b, Some(&*wanted)),
                found => found,
            };
            match found {
                Ok(Some(side)) => plans.push((k, Plan::One(k, Some(side)))),
                Ok(None) => plans.push((k, Plan::Held(k))),
                Err(Meets) => return true,
            }
            false
        });
        if asked.len() < 2 {
            plans.extend(asked.iter().map(|k| (*k, Plan::One(*k, None))));
            plans.sort_by_key(|(k, _)| *k);
            return plans.into_iter().map(|(_, p)| p).collect();
        }
        // The bends that turn alone hold their sides as other joints do.
        wanted.clear();
        for &k in &asked {
            wanted.set(asks[k].0, k as u32);
        }
        of_piece.clear();
        let mut pieces: Vec<Piece> = Vec::new();
        // Each asked bend: its bodies (a, b) and their pieces (a's, b's). None: no joint.
        let mut ends: Vec<Option<Ends>> = vec![None; asks.len()];
        for &k in &asked {
            if let Some(j) = joints.get(asks[k].0) {
                let pb = piece_of(w, links, of_piece, wanted, &mut pieces, j.b);
                let pa = piece_of(w, links, of_piece, wanted, &mut pieces, j.a);
                ends[k] = Some(((j.a, j.b), (pa, pb)));
            }
        }
        // The pieces joined by the bends; the bends from a piece to the ground.
        let np = pieces.len();
        let mut adj: Vec<Vec<(u32, usize)>> = vec![Vec::new(); np];
        let mut anchors = vec![0u32; np];
        for &k in &asked {
            if let Some((_, (pa, pb))) = ends[k] {
                match (pa, pb) {
                    (GROUND, GROUND) => {}
                    (x, y) if x == y => {}
                    (GROUND, x) | (x, GROUND) => anchors[x as usize] += 1,
                    (x, y) => {
                        adj[x as usize].push((y, k));
                        adj[y as usize].push((x, k));
                    }
                }
            }
        }
        // The structures: each a tree of pieces (rooted at its first piece) or not.
        const NONE: u32 = u32::MAX;
        let mut comp = vec![NONE; np];
        let mut up: Vec<Option<(u32, usize)>> = vec![None; np];
        let (mut size, mut anchored): (Vec<u32>, Vec<u32>) = (pieces.iter().map(|p| p.0).collect(), anchors.clone());
        // Each structure: (a tree, its bodies, its bends to the ground).
        let mut comps: Vec<(bool, u32, u32)> = Vec::new();
        for p0 in 0..np {
            if comp[p0] != NONE || pieces[p0].1 {
                continue;
            }
            let c = comps.len() as u32;
            comp[p0] = c;
            let (mut order, mut i, mut edges) = (vec![p0], 0, 0usize);
            while i < order.len() {
                let p = order[i];
                i += 1;
                edges += adj[p].len();
                for &(q, k) in &adj[p] {
                    if comp[q as usize] == NONE {
                        comp[q as usize] = c;
                        up[q as usize] = Some((p as u32, k));
                        order.push(q as usize);
                    }
                }
            }
            for &p in order.iter().skip(1).rev() {
                let (q, _) = up[p].unwrap_or((p as u32, 0));
                size[q as usize] += size[p];
                anchored[q as usize] += anchored[p];
            }
            comps.push((edges / 2 + 1 == order.len(), size[p0], anchored[p0]));
        }
        // Each asked bend: held, alone, or the piece it turns, the piece it turns against and
        // the bodies of the side it turns.
        enum Verdict {
            Held,
            Alone,
            Turns(u32, u32, u32),
        }
        let side = |end: u32, other: u32, k: usize| -> Option<(u32, u32)> {
            if end == GROUND {
                return None;
            }
            let (_, total, ground) = comps[comp[end as usize] as usize];
            if other == GROUND {
                return Some((total, ground - 1));
            }
            // The piece below the bend (rooted as the structure is).
            let below = if up[end as usize].is_some_and(|(_, j)| j == k) { end } else { other };
            Some(if below == end {
                (size[end as usize], anchored[end as usize])
            } else {
                (total - size[below as usize], ground - anchored[below as usize])
            })
        };
        let free = |s: Option<(u32, u32)>| s.is_some_and(|(n, ground)| ground == 0 && n as usize <= MAX_SET);
        let mut verdicts: Vec<Option<Verdict>> = (0..asks.len()).map(|_| None).collect();
        let mut movers = vec![0u32; np];
        for &k in &asked {
            let Some((_, (pa, pb))) = ends[k] else {
                verdicts[k] = Some(Verdict::Held);
                continue;
            };
            let at = if pa != GROUND { pa } else { pb };
            verdicts[k] = Some(if pa == pb {
                Verdict::Held
            } else if !comps[comp[at as usize] as usize].0 {
                Verdict::Alone
            } else if let Some((n, _)) = side(pb, pa, k).filter(|s| free(Some(*s))) {
                movers[pb as usize] += 1;
                Verdict::Turns(pb, pa, n)
            } else if let Some((n, _)) = side(pa, pb, k).filter(|s| free(Some(*s))) {
                movers[pa as usize] += 1;
                Verdict::Turns(pa, pb, n)
            } else {
                Verdict::Held
            });
        }
        // A piece two bends would turn: their sides overlap and neither holds the other. Every
        // bend of that structure is made alone.
        let mut tangled = vec![false; comps.len()];
        for p in 0..np {
            if movers[p] > 1 {
                tangled[comp[p] as usize] = true;
            }
        }
        // The bend that turns each piece; each turning bend's outermost bend.
        let mut mover = vec![usize::MAX; np];
        let mut moved: Vec<Option<Entity>> = vec![None; asks.len()];
        for &k in &asked {
            if let (Some(Verdict::Turns(x, _, _)), Some(((a, b), (_, pb)))) = (&verdicts[k], ends[k]) {
                if tangled[comp[*x as usize] as usize] {
                    verdicts[k] = Some(Verdict::Alone);
                } else {
                    mover[*x as usize] = k;
                    moved[k] = Some(if pb == *x { b } else { a });
                }
            }
        }
        let mut outer = vec![usize::MAX; asks.len()];
        for &k in &asked {
            if outer[k] != usize::MAX || !matches!(verdicts[k], Some(Verdict::Turns(..))) {
                continue;
            }
            let mut path = vec![k];
            let root = loop {
                let last = path[path.len() - 1];
                if outer[last] != usize::MAX {
                    break outer[last];
                }
                let Some(Verdict::Turns(_, y, _)) = verdicts[last] else { break last };
                if y == GROUND || mover[y as usize] == usize::MAX {
                    break last;
                }
                path.push(mover[y as usize]);
            };
            for k in path {
                outer[k] = root;
            }
        }
        // The plans, by their first want.
        let mut members: Vec<Vec<usize>> = vec![Vec::new(); asks.len()];
        for &k in &asked {
            if outer[k] != usize::MAX {
                members[outer[k]].push(k);
            }
        }
        for &k in &asked {
            match verdicts[k] {
                None | Some(Verdict::Alone) => plans.push((k, Plan::One(k, None))),
                Some(Verdict::Held) => plans.push((k, Plan::Held(k))),
                Some(Verdict::Turns(..)) if outer[k] != k => {}
                Some(Verdict::Turns(..)) if members[k].len() < 2 => plans.push((k, Plan::One(k, None))),
                Some(Verdict::Turns(_, _, n)) => {
                    let wants = std::mem::take(&mut members[k]);
                    let first = wants[0];
                    match series_of(w, links, wanted, of_node, &outer, &moved, asks[k].0, k, n) {
                        Some(nodes) => plans.push((first, Plan::Series(Series { wants, nodes }))),
                        None => plans.extend(wants.into_iter().map(|k| (k, Plan::One(k, None)))),
                    }
                }
            }
        }
        plans.sort_by_key(|(k, _)| *k);
        plans.into_iter().map(|(_, p)| p).collect()
    }
}

/// The bodies of the side outermost bend `k` (connector `j`) turns, from its body on (`moved`
/// holds the body each asked bend turns), each after the body it hangs on, with the bends whose
/// sides start at them. None when that is not the side the plan found (`n` bodies, every bend
/// asked in it one of `k`'s series and turning the part beyond it): its bends are then made
/// alone.
#[allow(clippy::too_many_arguments)]
fn series_of(
    w: &World,
    links: &Links,
    wanted: &Slots,
    of_node: &mut Slots,
    outer: &[usize],
    moved: &[Option<Entity>],
    j: Entity,
    k: usize,
    n: u32,
) -> Option<Vec<Node>> {
    let first = moved[k]?;
    of_node.clear();
    of_node.set(first, 0);
    let mut nodes = vec![Node { e: first, up: None, want: Some(k) }];
    let mut i = 0;
    while i < nodes.len() {
        let e = nodes[i].e;
        for (_, next, joint) in links.of_body(w, e) {
            if *joint == j || of_node.get(*next).is_some() {
                continue;
            }
            let want = wanted.get(*joint).map(|k| k as usize);
            if want.is_some_and(|want| outer[want] != k || moved[want] != Some(*next)) || held(w, *next) || nodes.len() >= n as usize {
                return None;
            }
            of_node.set(*next, nodes.len() as u32);
            nodes.push(Node { e: *next, up: Some((i, *joint)), want });
        }
        i += 1;
    }
    (nodes.len() == n as usize).then_some(nodes)
}

/// One bend of a series ([`Bender::series`]): fixed connector `j`, whose body `moved` is at
/// `pm` and its partner at `pp`, asked to bend by `bend` (of b against a, rad); `below` is the
/// centre of mass of its side (None: no weight, or no gravity), where it is now, and `above`
/// the turn the bends above it make in this tick. Its step (the turn of `moved`), the point it
/// turns about, the joint as it is then and the bend it makes; or why it makes none.
#[allow(clippy::too_many_arguments)]
fn step_in_series(
    w: &World,
    st: &PhysicsState,
    j: Entity,
    moved: Entity,
    pm: Transform2D,
    pp: Option<Transform2D>,
    bend: f32,
    below: Option<[f32; 2]>,
    above: f32,
) -> Result<(f32, [f32; 2], JointKind, f32), Stop> {
    let joint = w.get::<Joint>(j).ok_or(Stop::Held)?;
    let JointKind::Fixed { anchor_a, anchor_b, angle } = joint.kind else { return Err(Stop::Held) };
    let partner = if moved == joint.b { joint.a } else { joint.b };
    let pp = pp.ok_or(Stop::Held)?;
    let p = build::to_world(&pm, if moved == joint.a { anchor_a } else { anchor_b });
    let sign = if moved == joint.b { 1.0 } else { -1.0 };
    // Downhill only, to the bottom at most, as the bends above leave the side.
    let bend = match below {
        Some(c) => downhill(build::rotate([c[0] - p[0], c[1] - p[1]], above), st.gravity(), sign, bend),
        None => bend,
    };
    if bend == 0.0 {
        return Err(Stop::Held);
    }
    let welded_meet = meet(st, moved, partner);
    let was = if welded_meet { layers::overlap_depth_between(st, moved, Some(&pm), partner, Some(&pp)) } else { 0.0 };
    let mut d = sign * bend;
    let mut tore = false;
    for _ in 0..=HALVINGS {
        if !(d.is_finite() && d != 0.0) {
            break;
        }
        if let Some(q) = pivot(st, moved, partner, &pm, &pp, p, d, welded_meet.then_some(was)) {
            let (mut a, mut b) = (anchor_a, anchor_b);
            if q != p {
                let now = about(&pm, q, d);
                let off = |t: &Transform2D| layers::point_distance_at(st, moved, Some(t), p).unwrap_or(f32::INFINITY);
                if off(&now) > off(&pm).max(TEAR) {
                    tore = true;
                    d *= 0.5;
                    continue;
                }
                let local = build::to_local(&now, p);
                *(if moved == joint.a { &mut a } else { &mut b }) = local;
            }
            return Ok((d, q, JointKind::Fixed { anchor_a: a, anchor_b: b, angle: angle + sign * d }, sign * d));
        }
        d *= 0.5;
    }
    Err(if tore { Stop::Tears } else { Stop::Pushes })
}

/// Make bends in series ([`Bender::series`]): the poses (a teleport for physics) and the
/// joints. What each want made.
pub(super) fn make_series(w: &mut World, made: Made, written: &mut Written) -> Vec<(usize, Result<f32, Stop>)> {
    for (e, pose) in made.poses {
        w.insert(e, pose);
        written.bodies.push(e);
    }
    for (j, kind) in made.joints {
        if let Some(mut joint) = w.get_mut::<Joint>(j) {
            joint.kind = kind;
            written.joints.push(j);
        }
    }
    made.results
}

/// A pose that is finite.
fn finite(t: &Transform2D) -> bool {
    t.pos[0].is_finite() && t.pos[1].is_finite() && t.rot.is_finite()
}

/// `v` turned by `a` (f64: a pose turned by every bend above it).
fn rotate64(v: [f64; 2], a: f64) -> [f64; 2] {
    let (s, c) = (libm::sin(a), libm::cos(a));
    [c * v[0] - s * v[1], s * v[0] + c * v[1]]
}

impl Bender {
    /// Bends in series, worked out together and checked once: every bend's step is worked out
    /// from the outermost in (each against the gravity as the bends above it leave its side:
    /// [`to_the_bottom`] with the side's centre of mass turned by them; the edge it presses
    /// on and the tear against its partner as [`step`] has them, the step halved up to
    /// [`HALVINGS`] times for them); then each body is moved once, by the turns of the bends
    /// above it, composed (outermost first), the joints between them keeping the gap they have
    /// under their load (as [`clear_of_the_rest`] keeps it); then each body that moves is
    /// checked once against what is near where it goes: it may not go deeper than [`CLEAR`]
    /// into a body that does not move with it (the partner of the bend it hangs by apart), as
    /// a bend alone may not. None when one would, or when something besides the weight pushes
    /// a body of it (a spring, a hand: [`Lift`]): the caller makes the bends one by one instead
    /// ([`Bender::turn`], in their order). The boxes hold where the bodies go.
    pub(super) fn series(&mut self, w: &World, st: &PhysicsState, s: &Series, asks: &[(Entity, f32)]) -> Option<Made> {
        let tfs = w.store::<Transform2D>();
        let nodes = &s.nodes;
        // Something besides the weight pushes a body of it (a spring, a hand): what pays for a
        // step that lifts is worked out for one bend at a time ([`Bender::turn`]).
        if nodes.iter().any(|node| self.pushed(node.e)) {
            return None;
        }
        let n = nodes.len();
        let mut start = Vec::with_capacity(n);
        self.nodes.clear();
        for (i, node) in nodes.iter().enumerate() {
            start.push(tfs.get(node.e).copied()?);
            self.nodes.set(node.e, i as u32);
        }
        let parent = |i: usize| nodes[i].up.map(|(p, _)| p);
        // The weight of each body's side (its body and all below it): mass, mass × centre.
        let (mut m, mut mx, mut my) = (vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n]);
        for i in 0..n {
            if let Some((mass, local)) = st.weight_of(nodes[i].e) {
                let c = build::to_world(&start[i], local);
                (m[i], mx[i], my[i]) = (mass, mass * c[0], mass * c[1]);
            }
        }
        for i in (1..n).rev() {
            if let Some(p) = parent(i) {
                m[p] += m[i];
                mx[p] += mx[i];
                my[p] += my[i];
            }
        }
        let g = st.gravity();
        // From the outermost in: each bend's step (d, about q, where its body is now).
        let mut above = vec![0.0f32; n];
        let mut steps: Vec<Option<(f32, [f32; 2])>> = vec![None; n];
        let mut joints = Vec::new();
        let mut results = Vec::with_capacity(s.wants.len());
        for i in 0..n {
            if let Some(p) = parent(i) {
                above[i] = above[p] + steps[p].map_or(0.0, |(d, _)| d);
            }
            let Some(k) = nodes[i].want else { continue };
            let (j, bend) = asks[k];
            let partner_at = match parent(i) {
                Some(p) => Some(start[p]),
                None => w.get::<Joint>(j).and_then(|joint| tfs.get(if joint.b == nodes[i].e { joint.a } else { joint.b }).copied()),
            };
            let below = (m[i] > 0.0 && (g[0] != 0.0 || g[1] != 0.0)).then(|| [mx[i] / m[i], my[i] / m[i]]);
            let made = step_in_series(w, st, j, nodes[i].e, start[i], partner_at, bend, below, above[i]);
            match made {
                Ok((d, q, kind, bent)) => {
                    steps[i] = Some((d, q));
                    joints.push((j, kind));
                    results.push((k, Ok(bent)));
                }
                Err(why) => results.push((k, Err(why))),
            }
        }
        // Each body moved once: v -> R(turn) v + by, f64.
        let mut motion: Vec<(f64, [f64; 2])> = vec![(0.0, [0.0; 2]); n];
        // The turn each body moves with (the nearest bend above it that turns; NONE: none).
        const NONE: usize = usize::MAX;
        let mut part = vec![NONE; n];
        for i in 0..n {
            let (mut turn, mut by) = (0.0f64, [0.0f64; 2]);
            if let Some((p, joint)) = nodes[i].up {
                (turn, by) = motion[p];
                part[i] = part[p];
                let at = |e: Entity| if e == nodes[i].e { Some(start[i]) } else { (e == nodes[p].e).then_some(start[p]) };
                if turn != 0.0
                    && let Some(gap) = gap(w, &at, joint, nodes[i].e, nodes[p].e)
                {
                    let gap = [gap[0] as f64, gap[1] as f64];
                    let r = rotate64(gap, turn);
                    by = [by[0] + gap[0] - r[0], by[1] + gap[1] - r[1]];
                }
            }
            if let Some((d, q)) = steps[i] {
                let r = rotate64([q[0] as f64, q[1] as f64], turn);
                let q = [r[0] + by[0], r[1] + by[1]];
                let d = d as f64;
                let r = rotate64([by[0] - q[0], by[1] - q[1]], d);
                (turn, by) = (turn + d, [r[0] + q[0], r[1] + q[1]]);
                part[i] = i;
            }
            motion[i] = (turn, by);
        }
        let then: Vec<Transform2D> = (0..n)
            .map(|i| {
                if part[i] == NONE {
                    return start[i];
                }
                let (turn, by) = motion[i];
                let r = rotate64([start[i].pos[0] as f64, start[i].pos[1] as f64], turn);
                Transform2D { pos: [(r[0] + by[0]) as f32, (r[1] + by[1]) as f32], rot: (start[i].rot as f64 + turn) as f32 }
            })
            .collect();
        // Checked once, each body that moves where it goes against what is near it there.
        let moving: Vec<usize> = (0..n).filter(|i| part[*i] != NONE).collect();
        for &i in &moving {
            self.boxes.put(st, nodes[i].e, &then[i]);
        }
        let root_partner = nodes[0].want.and_then(|k| w.get::<Joint>(asks[k].0)).map(|j| if j.b == nodes[0].e { j.a } else { j.b });
        let mut clear = moving.iter().all(|i| finite(&then[*i]));
        'bodies: for &i in &moving {
            if !clear {
                break;
            }
            let x = nodes[i].e;
            for y in self.boxes.near(st, x, Some(&then[i]), CLEAR) {
                let (y_now, y_then) = match self.nodes.get(y).map(|v| v as usize) {
                    Some(o) => {
                        // With it, or the two bodies of a bend (its edge and its tear see to
                        // them), or checked from the other one.
                        let hinge = |a: usize, b: usize| nodes[a].up.is_some_and(|(p, _)| p == b) && steps[a].is_some();
                        if part[o] == part[i] || hinge(i, o) || hinge(o, i) || (part[o] != NONE && y < x) {
                            continue;
                        }
                        (Some(start[o]), Some(then[o]))
                    }
                    None => {
                        if i == 0 && Some(y) == root_partner {
                            continue;
                        }
                        let at = tfs.get(y).copied();
                        (at, at)
                    }
                };
                let deep = layers::push_depth_between(st, x, Some(&then[i]), y, y_then.as_ref());
                if deep > CLEAR && deeper(deep, layers::push_depth_between(st, x, Some(&start[i]), y, y_now.as_ref())) {
                    clear = false;
                    break 'bodies;
                }
            }
        }
        if !clear {
            for &i in &moving {
                self.boxes.put(st, nodes[i].e, &start[i]);
            }
            return None;
        }
        let poses = moving.iter().map(|i| (nodes[*i].e, then[*i])).collect();
        Some(Made { poses, joints, results })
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

/// The two nodes a fixed connector that can be in a group joins ([`shares`]), the lesser
/// first; None: it cannot be in one.
fn nodes_of(
    w: &World,
    fasteners: &gv_core::Store<Fastener>,
    joints: &gv_core::Store<Joint>,
    rbs: &gv_core::Store<RigidBody>,
    j: Entity,
) -> Option<Nodes> {
    if !matches!(fasteners.get(j)?.kind, FastenerKind::Weld | FastenerKind::Screw | FastenerKind::Bolt) {
        return None;
    }
    let joint = joints.get(j)?;
    if !matches!(joint.kind, JointKind::Fixed { .. }) || !w.is_alive(joint.a) || !w.is_alive(joint.b) {
        return None;
    }
    // A body that moves is a node of its own; everything else is the ground (None).
    let node = |e: Entity| rbs.get(e).is_some_and(|rb| rb.kind == BodyKind::Dynamic).then_some(e);
    let (x, y) = (node(joint.a), node(joint.b));
    (x != y).then_some(if x < y { (x, y) } else { (y, x) })
}

/// The fixed connectors of the world that join the same two nodes, two or more, by their
/// nodes, each group by entity ([`Bender::take`] keeps them: nothing joins a group but a write
/// of a fastener, of a joint's bodies or kind, or of a body's kind).
fn groups(w: &World) -> Vec<(Nodes, Vec<Entity>)> {
    let (fasteners, joints, rbs) = (w.store::<Fastener>(), w.store::<Joint>(), w.store::<RigidBody>());
    let mut members: Vec<(Nodes, Entity)> =
        fasteners.iter().filter_map(|(j, _)| nodes_of(w, &fasteners, &joints, &rbs, j).map(|key| (key, j))).collect();
    members.sort_unstable();
    let mut out = Vec::new();
    let mut i = 0;
    while i < members.len() {
        let key = members[i].0;
        let n = members[i..].iter().take_while(|(k, _)| *k == key).count();
        if n > 1 {
            out.push((key, members[i..i + n].iter().map(|(_, j)| *j).collect()));
        }
        i += n;
    }
    out
}

/// What each fixed connector of a group (two or more joining the same two bodies, a Stress on
/// one of them at least) is judged by: its share of the group's load. Groups whose joints the
/// solver did not all work on in this tick are left out (their members read their own load).
/// Every member of a group is in the second list (they do not bend). `groups`: what may be one
/// ([`Bender::groups`]), each checked again here: what it costs a tick grows with the
/// connectors that hold the same two bodies, not with the world.
pub(super) fn shares(w: &World, st: &PhysicsState, groups: &[(Nodes, Vec<Entity>)]) -> (BTreeMap<Entity, Carried>, BTreeSet<Entity>) {
    let (fasteners, joints, stresses, rbs) = (w.store::<Fastener>(), w.store::<Joint>(), w.store::<Stress>(), w.store::<RigidBody>());
    let (mut out, mut grouped) = (BTreeMap::new(), BTreeSet::new());
    let mut group = Vec::new();
    for (key, may) in groups {
        group.clear();
        group.extend(may.iter().copied().filter(|j| nodes_of(w, &fasteners, &joints, &rbs, *j) == Some(*key)));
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

    /// A side of 20 g whose centre is 5 cm right of the connector at the origin, in a gravity
    /// of 9.81, yielding at 1e-3 N·m, nothing of its turn taken by its weight.
    fn lifted(springs: Vec<([f32; 2], [f32; 2], f32, f32)>, hands: Vec<(usize, [f32; 2], [f32; 2])>) -> Lift {
        let mut l = Lift {
            p: [0.0, 0.0],
            done: 0.0,
            yield_torque: 1e-3,
            weight: [0.0, -0.02 * 9.81],
            centre: [0.05, 0.0],
            springs,
            hands,
            now: 0.0,
        };
        l.now = l.energy(l.p, 0.0);
        l
    }

    /// The rule of [`Lift`] on numbers worked by hand: a turn up (counter-clockwise) lifts the
    /// centre by 0.05·sin(d), m·g·Δh = 9.81e-3·sin(d) J, and costs 1e-3·d J of bending.
    #[test]
    fn a_lift_is_made_only_as_far_as_what_pushes_pays_for_it() {
        let d = 0.05f32;
        let (lift, bending) = (0.02 * 9.81 * 0.05 * libm::sin(d as f64), 1e-3 * d as f64);
        // Its weight alone lifts nothing, however little; down is its weight's part.
        let alone = lifted(Vec::new(), Vec::new());
        assert!(!alone.fits([0.0, 0.0], d) && !alone.fits([0.0, 0.0], 1e-6));
        assert!((alone.energy([0.0, 0.0], d) - alone.now - lift).abs() < 1e-12);
        // A hand pushing up at 10 cm: its push times the way its point goes up pays for the
        // height and the bending, or not.
        let point = [0.1f32, 0.0];
        let rise = 0.1 * libm::sin(d as f64);
        let enough = ((lift + bending) / rise * 1.001) as f32;
        assert!(lifted(Vec::new(), vec![(0, point, [0.0, enough])]).fits([0.0, 0.0], d));
        assert!(!lifted(Vec::new(), vec![(0, point, [0.0, 0.99 * enough])]).fits([0.0, 0.0], d));
        // Pushing the other way pays nothing.
        assert!(!lifted(Vec::new(), vec![(0, point, [0.0, -enough])]).fits([0.0, 0.0], d));
        // A hand pressing at two points pays with the one that goes least far.
        let two = lifted(Vec::new(), vec![(0, point, [0.0, enough]), (0, [0.02, 0.0], [0.0, enough])]);
        assert!(!two.fits([0.0, 0.0], d));
        // A spring of 4 N/m from 10 cm out to a point 5 cm above it (0.02 N·m about the
        // connector, twice the weight's) pulls the side up as far as its energy falls by more
        // than the height and the bending cost: 0.05 rad (−9.5e-4 J against 5.4e-4 J), not
        // 0.5 rad (−4.7e-3 J against 5.2e-3 J).
        let k = 4.0;
        let sprung = lifted(vec![(point, [0.1, 0.05], k, 0.0)], Vec::new());
        assert!(sprung.fits([0.0, 0.0], 0.05));
        assert!(!sprung.fits([0.0, 0.0], 0.5), "past its pull's end: the spring gives less than the height costs");
        // A turn no further than the weight's part needs nothing but its fall.
        let mut down = lifted(Vec::new(), Vec::new());
        down.done = -0.1;
        assert!(down.fits([0.0, 0.0], -0.05));
        // A spring that pulls the side up (as above) takes more than the weight's fall back
        // from a turn of the weight's part: the weight does not stretch it for free.
        let mut held = lifted(vec![(point, [0.1, 0.05], k, 0.0)], Vec::new());
        held.done = -0.1;
        assert!(held.energy([0.0, 0.0], -0.05) > held.now && !held.fits([0.0, 0.0], -0.05));
        // Hanging straight down, its weight takes nothing: a turn either way lifts it (the
        // stage-4 pump: a step past the bottom, then steps back up).
        let mut hanging = lifted(Vec::new(), Vec::new());
        hanging.centre = [0.0, -0.05];
        hanging.now = hanging.energy([0.0, 0.0], 0.0);
        assert!(!hanging.fits([0.0, 0.0], 0.01) && !hanging.fits([0.0, 0.0], -0.01));
    }
}
