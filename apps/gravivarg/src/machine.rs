//! The `machine` plugin (ADR 0009 §5, stage 5 part B; docs/systems/machine.md): what a machine
//! is, who belongs to it, and its scripts.
//!
//! A machine is a `bound` set ([`build::Rule::Bound`]): the bodies joined by welds, screws,
//! bolts, links, slides, springs and hinges, not through the ground. It needs no component to
//! be one. It gets a **root** when it has to hold something: an entity with [`Machine`] (kind,
//! name, pivot, the costly signals its members send) whose `core.Transform2D` follows the pivot
//! ([`follow`], Tick 540). Its bodies and its script entities carry [`Member`].
//!
//! - Membership follows connectivity: [`track`] (Tick 532, and from `build::tidy` inside a
//!   tick) lets loose bodies bound to a member join, members no longer bound to the pivot
//!   body leave, moves a pivot whose body is gone, and takes a root without bodies away. It
//!   does nothing unless a store it reads was written since its last pass.
//! - Scripts: `machine.script` spawns a script entity of the root; the relay
//!   ([`gv_script::set_relay`]) makes every script entity of a machine hear what is sent to
//!   any member, with `member` in the data.
//! - API: `machine.info / list / members / bounds / root / pivot / name / script` ([`api`]);
//!   the machine as a whole: `machine.move / shift / copy / delete / save` ([`whole`]).
//!
//! Everything a machine is lives in these two components; the member index ([`Index`]) and
//! the tracker's cache are runtime, rebuilt from the components after a restore.
use crate::build::{self, Anchor, BOUNDS, Fastener, MAX_SET};
use crate::connect::Cable;
use gv_core::{App, Component, Deserialize, Entity, JsonSchema, Plugin, Serialize, Signal, Stage, Transform2D, World};
use gv_physics::{Collider, Joint, RigidBody};
use std::collections::BTreeMap;

pub mod api;
mod track;
pub mod whole;
pub use track::{Graph, Pass, forget, passes, track};

/// The most bodies one machine holds: as many as a set lists ([`MAX_SET`]). A machine bound to
/// more (only data can make one) keeps the lowest and lets the rest go (`why: "full"`).
pub const MAX_MEMBERS: usize = MAX_SET;
/// The longest name or kind, bytes.
pub const MAX_TEXT: usize = 64;
/// How far a pivot may be from its body's origin, m (the distance: [`pivot_fits`]).
pub const MAX_LOCAL: f32 = 2.0 * BOUNDS;

/// A pivot's point in its body's frame is finite and within [`MAX_LOCAL`] of the body's origin.
pub fn pivot_fits(l: [f32; 2]) -> bool {
    l[0].is_finite() && l[1].is_finite() && l[0] * l[0] + l[1] * l[1] <= MAX_LOCAL * MAX_LOCAL
}
/// Tick order of [`track`] as a system: after `joint.stress` (530) broke what was overloaded.
pub const TRACK_ORDER: i32 = 532;
/// Tick order of [`follow`]: after the track, the root goes where its pivot is.
pub const FOLLOW_ORDER: i32 = 540;

/// A signal a machine's members send only when it asks (each costs something to make).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Listen {
    /// `impact` {other, point, normal, force, impulse}: a hit harder than the member's impact
    /// threshold (`physics.Collider.impact_signal`).
    Impact,
    /// `contact_begin`, `contact_end`, `sensor_enter`, `sensor_exit`
    /// (`physics.Collider.signals`; on for the catalog's parts already).
    Contact,
}

impl Listen {
    pub const ALL: [Listen; 2] = [Listen::Impact, Listen::Contact];
    pub fn name(self) -> &'static str {
        match self {
            Listen::Impact => "impact",
            Listen::Contact => "contact",
        }
    }
    /// Is it on for this collider?
    pub fn on(self, c: &Collider) -> bool {
        match self {
            Listen::Impact => c.impact_signal,
            Listen::Contact => c.signals,
        }
    }
    pub(crate) fn set(self, c: &mut Collider, on: bool) {
        match self {
            Listen::Impact => c.impact_signal = on,
            Listen::Contact => c.signals = on,
        }
    }
}

/// The point a machine turns and is placed about: a point on one of its bodies.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Pivot {
    /// The body (a member of the machine).
    pub body: Entity,
    /// The point in that body's frame, [x, y] m (within 20 m of its origin).
    pub local: [f32; 2],
}

/// `machine.Machine`: on a machine's root, an entity of its own (no body) whose
/// `core.Transform2D` is the pivot's world point and the pivot body's angle.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    /// What it is (a catalog kind's name when it was spawned as one), or null. 64 bytes at most.
    #[serde(default)]
    pub kind: Option<String>,
    /// What it is called, or null. 64 bytes at most.
    #[serde(default)]
    pub name: Option<String>,
    /// The point it turns about: a body of the machine and a point on it.
    pub pivot: Pivot,
    /// The costly signals its members send while they are members: "impact", "contact".
    #[serde(default)]
    pub listen: Vec<Listen>,
}

fn text(field: &str, v: &Option<String>) -> Result<(), String> {
    match v {
        Some(s) if s.len() > MAX_TEXT => Err(format!("{field} is {} bytes long: {MAX_TEXT} at most", s.len())),
        Some(s) if s.chars().any(char::is_control) => Err(format!("{field} has a control character: plain text only")),
        _ => Ok(()),
    }
}

impl Component for Machine {
    const NAME: &'static str = "machine.Machine";
    fn check_invariants(&self) -> Result<(), String> {
        let l = self.pivot.local;
        if !pivot_fits(l) {
            return Err(format!(
                "pivot.local {l:?} must be finite and within {MAX_LOCAL} m of the body's origin: a point on the body, [x, y] in its frame"
            ));
        }
        text("name", &self.name)?;
        text("kind", &self.kind)?;
        let mut seen = self.listen.clone();
        seen.sort();
        seen.dedup();
        if seen.len() != self.listen.len() {
            return Err("listen names a signal twice: name each once (\"impact\", \"contact\")".into());
        }
        Ok(())
    }
}

/// `machine.Member`: on a body of a machine and on its script entities.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Member {
    /// The machine's root (the entity with machine.Machine).
    pub machine: Entity,
    /// What the machine turned on in this body's collider for its `listen` (and turns off when
    /// the body leaves). Written by machine.track.
    #[serde(default)]
    pub turned_on: Vec<Listen>,
}

impl Component for Member {
    const NAME: &'static str = "machine.Member";
}

// ------------------------------------------------------------------------------------ what is what

/// A connector: a pin, a fastener, a rope.
pub fn is_connector(world: &World, e: Entity) -> bool {
    world.has::<Anchor>(e) || world.has::<Fastener>(e) || world.has::<Cable>(e)
}

/// A body: an entity with a rigid body or a collider (a script entity has neither).
pub fn is_body(world: &World, e: Entity) -> bool {
    world.has::<RigidBody>(e) || world.has::<Collider>(e)
}

/// A body that can be a member: alive, one that can move, no connector.
pub fn machine_body(world: &World, e: Entity) -> bool {
    build::is_dynamic(world, e) && !is_connector(world, e)
}

/// The root `e` names when it is one: alive, with machine.Machine.
fn is_root(world: &World, e: Entity) -> bool {
    world.has::<Machine>(e)
}

/// The root of a member (its `machine.Member`, when that names a live root other than itself).
pub fn root_of_member(world: &World, e: Entity) -> Option<Entity> {
    let r = world.get::<Member>(e)?.machine;
    (r != e && is_root(world, r)).then_some(r)
}

/// Is `e` the pivot body of its machine (a member whose root's pivot is on it)? A hand that
/// holds it takes the whole machine when it hops a layer.
pub fn is_pivot_body(world: &World, e: Entity) -> bool {
    root_of_member(world, e).and_then(|r| world.get::<Machine>(r).map(|m| m.pivot.body)) == Some(e)
}

/// The machine `e` belongs to: itself when it is a root, its root when it is a member; a pin
/// belongs to the machine of its host, else of its part; a socket (`dock.Socket`) to the
/// machine of its host; a fastener to the lower root of its two bodies. None: a loose body,
/// the ground, anything else.
pub fn machine_of(world: &World, e: Entity) -> Option<Entity> {
    if is_root(world, e) {
        return Some(e);
    }
    if let Some(r) = root_of_member(world, e) {
        return Some(r);
    }
    if let Some(h) = crate::dock::host_of(world, e) {
        return root_of_member(world, h);
    }
    if let Some(a) = world.get::<Anchor>(e) {
        let part = a.lock.map(|l| l.part);
        return a.host.and_then(|h| root_of_member(world, h)).or_else(|| part.and_then(|p| root_of_member(world, p)));
    }
    if world.has::<Fastener>(e)
        && let Some(j) = world.get::<Joint>(e)
    {
        let (a, b) = (root_of_member(world, j.a), root_of_member(world, j.b));
        return match (a, b) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    None
}

// ------------------------------------------------------------------------------------ the index

/// Runtime (never state): the members of every root, sorted, rebuilt from `machine.Member`
/// when a store it reads was written (so after every restore). The relay and the API read it.
#[derive(Default)]
pub struct Index {
    key: Option<[u64; 7]>,
    /// Root → (its bodies, its other members: script entities), each sorted.
    by_root: BTreeMap<Entity, (Vec<Entity>, Vec<Entity>)>,
}

/// The versions of every store the index reads (members, roots, bodies, connectors): the same
/// stores, the same answer, whatever was asked before.
fn index_key(world: &World) -> [u64; 7] {
    [
        world.store_version::<Member>(),
        world.store_version::<Machine>(),
        world.store_version::<RigidBody>(),
        world.store_version::<Collider>(),
        world.store_version::<Anchor>(),
        world.store_version::<Fastener>(),
        world.store_version::<Cable>(),
    ]
}

impl Index {
    fn refresh(&mut self, world: &World) {
        let key = index_key(world);
        if self.key == Some(key) {
            return;
        }
        self.by_root.clear();
        let mut rows: Vec<(Entity, Entity)> = world.store::<Member>().iter().map(|(e, m)| (m.machine, e)).collect();
        rows.sort_unstable();
        for (r, e) in rows {
            if r == e || !is_root(world, r) || is_connector(world, e) {
                continue;
            }
            let entry = self.by_root.entry(r).or_default();
            if is_body(world, e) { entry.0.push(e) } else { entry.1.push(e) }
        }
        self.key = Some(key);
    }
}

/// The bodies and the script entities of root `r`, sorted (as `machine.Member` says now).
pub fn members(world: &World, r: Entity) -> (Vec<Entity>, Vec<Entity>) {
    let Some(mut ix) = world.runtime_mut::<Index>() else {
        let mut ix = Index::default();
        ix.refresh(world);
        return ix.by_root.get(&r).cloned().unwrap_or_default();
    };
    ix.refresh(world);
    ix.by_root.get(&r).cloned().unwrap_or_default()
}

/// The script entities of root `r` (its members that are no body).
fn scripts_of(world: &World, r: Entity) -> Vec<Entity> {
    let Some(mut ix) = world.runtime_mut::<Index>() else { return members(world, r).1 };
    ix.refresh(world);
    ix.by_root.get(&r).map(|m| m.1.clone()).unwrap_or_default()
}

// ------------------------------------------------------------------------------------ the relay

/// gv_script's relay: a signal sent to a member (or the root, or a connector of the machine)
/// is heard by the root and every script entity of the machine too, with `member` in the data
/// (gv_script keeps a `member` the data names itself: `member_added`). Nothing without roots.
fn relay(app: &App, sig: &Signal) -> Vec<Entity> {
    let world = &app.world;
    if world.store::<Machine>().is_empty() {
        return Vec::new();
    }
    let Some(r) = machine_of(world, sig.entity) else { return Vec::new() };
    let mut out = scripts_of(world, r);
    out.push(r);
    out
}

// ------------------------------------------------------------------------------------ follow

/// Where the root of a machine is: the pivot's world point and its body's angle. None when the
/// pivot body has no pose.
pub fn root_pose(world: &World, pivot: &Pivot) -> Option<Transform2D> {
    let t = build::pose(world, pivot.body)?;
    Some(Transform2D { pos: build::to_world(&t, pivot.local), rot: t.rot })
}

/// Tick 540: every root goes where its pivot is. It compares and writes only what differs, so
/// a machine at rest writes nothing; it costs a look at each root.
pub fn follow(app: &mut App) {
    let world = &app.world;
    if world.store::<Machine>().is_empty() {
        return;
    }
    // Read first: a borrow for writing counts as a write (the column's version), and a machine
    // at rest writes nothing.
    let mut off = Vec::new();
    {
        let machines = world.store::<Machine>();
        let poses = world.store::<Transform2D>();
        for (r, m) in machines.iter() {
            let Some(body) = poses.get(m.pivot.body) else { continue };
            let want = Transform2D { pos: build::to_world(body, m.pivot.local), rot: body.rot };
            if !(want.pos[0].is_finite() && want.pos[1].is_finite() && want.rot.is_finite()) {
                continue;
            }
            if poses.get(r).is_none_or(|t| !same(t, &want)) {
                off.push((r, want));
            }
        }
    }
    for (r, t) in off {
        app.world.insert(r, t);
    }
}

fn same(a: &Transform2D, b: &Transform2D) -> bool {
    a.pos[0].to_bits() == b.pos[0].to_bits() && a.pos[1].to_bits() == b.pos[1].to_bits() && a.rot.to_bits() == b.rot.to_bits()
}

/// Tick 532: [`track`].
fn track_system(app: &mut App) {
    track(app);
}

// ------------------------------------------------------------------------------------ plugin

/// The `machine` plugin: `machine.Machine`, `machine.Member`, the track (Tick 532) and the
/// root's follow (Tick 540), the relay and the `machine.*` methods.
pub struct MachinePlugin;

impl Plugin for MachinePlugin {
    fn name(&self) -> &'static str {
        "machine"
    }
    fn build(&self, app: &mut App) {
        app.world
            .register::<Machine>(
                "A machine's root (an entity of its own, no body): {kind, name, pivot {body, local}, listen}. Its core.Transform2D follows the pivot; machine.root makes one.",
            )
            .register::<Member>(
                "On a body of a machine and on its script entities: {machine} = the root, {turned_on} = the signals the machine turned on in its collider. machine.track keeps it: membership follows what is bound.",
            );
        app.world.insert_runtime(Index::default());
        app.world.insert_runtime(track::Tracked::default());
        app.add_system(Stage::Tick, "machine.track", TRACK_ORDER, track_system);
        app.add_system(Stage::Tick, "machine.follow", FOLLOW_ORDER, follow);
        gv_script::set_relay(app, relay);
        api::register(app);
        whole::register(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_refuses_what_it_cannot_hold() {
        let ok = Machine {
            kind: None,
            name: Some("crane".into()),
            pivot: Pivot { body: Entity::from_bits(3), local: [0.0, 0.1] },
            listen: vec![],
        };
        assert!(ok.check_invariants().is_ok());
        for bad in [
            Machine { pivot: Pivot { local: [f32::NAN, 0.0], ..ok.pivot }, ..ok.clone() },
            Machine { pivot: Pivot { local: [0.0, f32::INFINITY], ..ok.pivot }, ..ok.clone() },
            Machine { pivot: Pivot { local: [MAX_LOCAL * 2.0, 0.0], ..ok.pivot }, ..ok.clone() },
            Machine { name: Some("x".repeat(MAX_TEXT + 1)), ..ok.clone() },
            Machine { kind: Some("a\nb".into()), ..ok.clone() },
            Machine { listen: vec![Listen::Impact, Listen::Impact], ..ok.clone() },
        ] {
            let e = bad.check_invariants().expect_err(&format!("{bad:?}"));
            assert!(!e.is_empty());
        }
    }
}
