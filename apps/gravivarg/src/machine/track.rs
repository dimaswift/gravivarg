//! `machine::track`: membership follows connectivity (docs/systems/machine.md, "Tracking").
//!
//! One pass, when a store it reads was written since the last one (else it returns at once):
//! 1. a `machine.Machine` on a body or a connector comes off, a `machine.Member` on a root too;
//! 2. members that are no machine's (dead root, no root, itself) are repaired: a body is let go,
//!    a script entity goes; a member that cannot move any more leaves (`why: "fixed"`);
//! 3. each root's pivot is checked: a loose pivot body is claimed, one that is gone (or taken
//!    by another root) moves to the lowest body left, keeping its world point; a root without
//!    bodies goes with its scripts;
//! 4. the members not bound to their pivot body leave (`why: "unbound"`); a machine of more
//!    than [`MAX_MEMBERS`] bodies lets its highest go (`why: "full"`);
//! 5. loose bodies bound to a member join, the nearest member's machine first (hops through
//!    loose bodies; a tie goes to the lower root);
//! 6. the members' colliders send what their machine's `listen` asks for.
//!
//! Every root hears `member_added {member}` and `member_removed {member, why}`. A second pass
//! over what a pass left changes nothing.
use super::{Listen, MAX_MEMBERS, Machine, Member, Pivot, is_body, is_connector};
use crate::build::{self, Anchor, Fastener, FastenerKind};
use crate::connect::Cable;
use gv_core::{App, Entity, Signal, Store, Transform2D, World, json};
use gv_physics::{BodyKind, Collider, Joint, RigidBody};
use std::cell::Ref;
use std::collections::BTreeMap;

/// Runtime (never state): the versions of the stores the last pass read, after its writes.
#[derive(Default)]
pub(crate) struct Tracked {
    key: Option<Key>,
    /// The version of `physics.Joint` when [`Tracked::pairs`] was taken.
    joint_version: u64,
    /// Every fastener with the two bodies its joint names (None: no joint), in the order of
    /// the fastener store: all a pass reads of `physics.Joint`. A bend, a hand's grip or a
    /// motor writes joints without changing these: no pass then.
    pairs: Vec<(Entity, Option<(Entity, Entity)>)>,
    /// The last pass found no root and no member: until a store of the key is written, a change
    /// of the joints changes nothing either.
    idle: bool,
    /// Passes run so far in this app (not state: a measure of the cost).
    passes: u64,
}

/// The versions of every store a pass reads but `physics.Joint`, which [`Tracked::pairs`]
/// stands for. A pass gives the same answer while none of them was written and the pairs are
/// the same, and a restore writes them all, so the pass after a restore runs (and changes
/// nothing).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Key([u64; 7]);

impl Key {
    fn of(world: &World) -> Key {
        Key([
            world.store_version::<Machine>(),
            world.store_version::<Member>(),
            world.store_version::<Fastener>(),
            world.store_version::<Anchor>(),
            world.store_version::<Cable>(),
            world.store_version::<RigidBody>(),
            world.store_version::<Collider>(),
        ])
    }
}

/// What a pass reads of the joints: each fastener and its joint's two bodies, in store order
/// (the order is the same while the fastener store was not written, and the key holds its
/// version).
fn pairs(world: &World) -> Vec<(Entity, Option<(Entity, Entity)>)> {
    let joints = world.store::<Joint>();
    world.store::<Fastener>().iter().map(|(j, _)| (j, joints.get(j).map(|x| (x.a, x.b)))).collect()
}

/// What a pass did.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Pass {
    /// Bodies that joined a machine (pivot bodies claimed included).
    pub joined: usize,
    /// Bodies that left one, alive (`member_removed`).
    pub left: usize,
    /// Pivots that moved to another body.
    pub pivots_moved: usize,
    /// Roots that went (no bodies left).
    pub roots_gone: usize,
    /// Components that were not what they say, repaired (each warned about).
    pub repaired: usize,
    /// Colliders whose signals were turned on or off for `listen`.
    pub switched: usize,
}

impl Pass {
    /// It wrote nothing.
    pub fn idle(&self) -> bool {
        *self == Pass::default()
    }
}

/// Membership follows connectivity: one pass when anything it reads changed since the last
/// one, else nothing (None). Called at Tick 532 and by `build::tidy` inside a tick; between
/// ticks the next tick does it (the signals it sends belong to a tick).
pub fn track(app: &mut App) -> Option<Pass> {
    let key = Key::of(&app.world);
    let jv = app.world.store_version::<Joint>();
    if let Some(mut t) = app.world.runtime_mut::<Tracked>()
        && t.key == Some(key)
    {
        if t.idle || t.joint_version == jv {
            return None;
        }
        // Joints were written (a bend, a grip): a pass only if a fastener joins other bodies.
        let now = pairs(&app.world);
        t.joint_version = jv;
        if now == t.pairs {
            return None;
        }
    }
    let idle = app.world.store::<Machine>().is_empty() && app.world.store::<Member>().is_empty();
    let pass = if idle { Pass::default() } else { run(app) };
    let key = Key::of(&app.world);
    let jv = app.world.store_version::<Joint>();
    let now = if idle { Vec::new() } else { pairs(&app.world) };
    if let Some(mut t) = app.world.runtime_mut::<Tracked>() {
        t.key = Some(key);
        t.joint_version = jv;
        t.pairs = now;
        t.idle = idle;
        t.passes += u64::from(!idle);
    }
    Some(pass)
}

/// How many passes [`track`] ran in this app (runtime, not state): what a world at rest must
/// not add to.
pub fn passes(app: &App) -> u64 {
    app.world.runtime::<Tracked>().map_or(0, |t| t.passes)
}

/// The next [`track`] runs a pass whatever changed (tests: a pass over what a pass left).
pub fn forget(app: &mut App) {
    if let Some(mut t) = app.world.runtime_mut::<Tracked>() {
        t.key = None;
    }
}

// ------------------------------------------------------------------------------------ the graph

/// The stores a pass asks about every entity, borrowed once: what [`super::is_connector`],
/// [`super::is_body`] and [`super::machine_body`] answer, without a lookup by type for each
/// question (a pass asks a few for every member and every fastener).
struct Look<'w> {
    rigid: Ref<'w, Store<RigidBody>>,
    collider: Ref<'w, Store<Collider>>,
    anchor: Ref<'w, Store<Anchor>>,
    fastener: Ref<'w, Store<Fastener>>,
    cable: Ref<'w, Store<Cable>>,
    machine: Ref<'w, Store<Machine>>,
}

impl<'w> Look<'w> {
    fn new(w: &'w World) -> Self {
        Look {
            rigid: w.store::<RigidBody>(),
            collider: w.store::<Collider>(),
            anchor: w.store::<Anchor>(),
            fastener: w.store::<Fastener>(),
            cable: w.store::<Cable>(),
            machine: w.store::<Machine>(),
        }
    }
    fn connector(&self, e: Entity) -> bool {
        self.anchor.contains(e) || self.fastener.contains(e) || self.cable.contains(e)
    }
    fn body(&self, e: Entity) -> bool {
        self.rigid.contains(e) || self.collider.contains(e)
    }
    /// A body that can be a member: one that can move, no connector.
    fn movable(&self, e: Entity) -> bool {
        self.rigid.get(e).is_some_and(|rb| rb.kind == BodyKind::Dynamic) && !self.connector(e)
    }
    fn root(&self, e: Entity) -> bool {
        self.machine.contains(e)
    }
}

/// The bodies that can be members and how `bound` joins them: the fasteners but docks and the
/// pins whose host and part both can move. Built in one pass over the connectors (their number,
/// times its logarithm) as an adjacency list over the bodies, sorted, then asked as often as
/// needed: what `build::connected_set(.., Rule::Bound)` answers for one body, for all of them at
/// once.
pub struct Graph {
    /// The bodies bound to at least one other, sorted.
    nodes: Vec<Entity>,
    /// Where the neighbours of `nodes[i]` start in `adj` (one more entry than `nodes`).
    start: Vec<usize>,
    /// The neighbours, as indices into `nodes`, sorted for each body.
    adj: Vec<usize>,
}

impl Graph {
    pub fn of(world: &World) -> Graph {
        let look = Look::new(world);
        let mut at = Vec::with_capacity(2 * look.fastener.len());
        {
            let joints = world.store::<Joint>();
            for (j, f) in look.fastener.iter() {
                if f.kind == FastenerKind::Dock {
                    continue;
                }
                if let Some(x) = joints.get(j)
                    && x.a != x.b
                    && look.movable(x.a)
                    && look.movable(x.b)
                {
                    at.push((x.a, x.b));
                    at.push((x.b, x.a));
                }
            }
        }
        for (_, a) in look.anchor.iter() {
            if let (Some(h), Some(l)) = (a.host, a.lock)
                && h != l.part
                && look.movable(h)
                && look.movable(l.part)
            {
                at.push((h, l.part));
                at.push((l.part, h));
            }
        }
        at.sort_unstable();
        at.dedup();
        let mut nodes: Vec<Entity> = at.iter().map(|(e, _)| *e).collect();
        nodes.dedup();
        let mut start = Vec::with_capacity(nodes.len() + 1);
        let mut adj = Vec::with_capacity(at.len());
        for (k, (e, n)) in at.iter().enumerate() {
            if k == 0 || at[k - 1].0 != *e {
                start.push(adj.len());
            }
            // Every neighbour is a node: the pairs go both ways.
            adj.push(nodes.binary_search(n).unwrap_or_default());
        }
        start.push(adj.len());
        Graph { nodes, start, adj }
    }

    /// The index of body `e` among the bodies bound to another.
    fn index(&self, e: Entity) -> Option<usize> {
        self.nodes.binary_search(&e).ok()
    }

    /// The neighbours of the body of index `i`, as indices.
    fn around(&self, i: usize) -> &[usize] {
        &self.adj[self.start[i]..self.start[i + 1]]
    }

    /// The bodies `e` is bound to directly, sorted.
    pub fn next(&self, e: Entity) -> impl Iterator<Item = Entity> + '_ {
        let around = self.index(e).map_or(&[][..], |i| self.around(i));
        around.iter().map(|n| self.nodes[*n])
    }

    /// Everything bound to `e`, with it, sorted (`e` alone when nothing is).
    pub fn component(&self, e: Entity) -> Vec<Entity> {
        let Some(i) = self.index(e) else { return vec![e] };
        let mut seen = vec![false; self.nodes.len()];
        seen[i] = true;
        let mut todo = vec![i];
        while let Some(x) = todo.pop() {
            for &n in self.around(x) {
                if !seen[n] {
                    seen[n] = true;
                    todo.push(n);
                }
            }
        }
        seen.iter().enumerate().filter(|(_, s)| **s).map(|(k, _)| self.nodes[k]).collect()
    }

    /// The bodies bound to at least one other, sorted.
    pub fn bodies(&self) -> Vec<Entity> {
        self.nodes.clone()
    }
}

// ------------------------------------------------------------------------------------ the pass

/// Repairs of data that was not what it says: one warning each kind a pass.
#[derive(Default)]
struct Said {
    not_a_root: Vec<Entity>,
    member_on_root: Vec<Entity>,
    on_connector: Vec<Entity>,
    orphan_body: Vec<Entity>,
    orphan_script: Vec<Entity>,
    pivot_taken: Vec<Entity>,
    no_body: Vec<Entity>,
    full: Vec<Entity>,
}

fn some(v: &[Entity]) -> String {
    let mut s: Vec<String> = v.iter().take(8).map(|e| e.to_string()).collect();
    if v.len() > 8 {
        s.push(format!("and {} more", v.len() - 8));
    }
    s.join(", ")
}

impl Said {
    fn count(&self) -> usize {
        self.not_a_root.len()
            + self.member_on_root.len()
            + self.on_connector.len()
            + self.orphan_body.len()
            + self.orphan_script.len()
            + self.pivot_taken.len()
            + self.no_body.len()
            + self.full.len()
    }
    fn warn(&self) {
        let w = |v: &[Entity], what: &str| {
            if !v.is_empty() {
                log::warn!(target: "machine", "{what}: {}", some(v));
            }
        };
        w(
            &self.not_a_root,
            "machine.Machine on a body or a connector (a root is an entity of its own; machine.root makes one): removed from",
        );
        w(&self.member_on_root, "machine.Member on a root (a root belongs to no machine): removed from");
        w(&self.on_connector, "machine.Member on a connector (pins and fasteners belong to the machine of their bodies): removed from");
        w(&self.orphan_body, "machine.Member naming no machine (a dead root, no root, itself): removed from the bodies");
        w(&self.orphan_script, "machine.Member naming no machine (a dead root, no root, itself): despawned the script entities");
        w(
            &self.pivot_taken,
            "machine pivot on a body that is not the machine's (another machine's, or no body): moved to its lowest body, for the roots",
        );
        w(&self.no_body, "machine roots whose pivot is no body that can move and that have no bodies: removed, with their script entities");
        w(
            &self.full,
            &format!("machines bound to more than {MAX_MEMBERS} bodies: the highest let go (member_removed, why \"full\"), for the roots"),
        );
    }
}

/// Why members left their machines, in the log: one line per machine and reason (eight
/// members named at most). Only the root's scripts that listen hear `member_removed`; an agent
/// reads it here (`log.tail`). Nothing at rest: a pass in which nobody left says nothing.
fn told(gone: &[(Entity, &'static str, Entity)]) {
    let mut by: BTreeMap<(Entity, &'static str), Vec<Entity>> = BTreeMap::new();
    for (r, why, m) in gone {
        by.entry((*r, *why)).or_default().push(*m);
    }
    for ((r, why), ms) in by {
        let because = match why {
            "unbound" => "no longer bound to its pivot body",
            "fixed" => "it cannot move any more",
            _ => "the machine holds no more bodies",
        };
        log::info!(target: "machine", "machine {r}: {} left (why \"{why}\": {because})", some(&ms));
    }
}

fn sorted(mut v: Vec<Entity>) -> Vec<Entity> {
    v.sort_unstable();
    v
}

fn added(r: Entity, m: Entity) -> Signal {
    Signal { entity: r, name: "member_added".into(), data: json!({"member": m}) }
}

fn removed(r: Entity, m: Entity, why: &str) -> Signal {
    Signal { entity: r, name: "member_removed".into(), data: json!({"member": m, "why": why}) }
}

/// Body `m` leaves its machine: what the machine turned on in its collider goes off, and its
/// `machine.Member` comes off.
fn leave(world: &mut World, m: Entity) {
    let turned: Vec<Listen> = world.get::<Member>(m).map(|x| x.turned_on.clone()).unwrap_or_default();
    if !turned.is_empty()
        && world.get::<Collider>(m).is_some_and(|c| turned.iter().any(|l| l.on(&c)))
        && let Some(mut c) = world.get_mut::<Collider>(m)
    {
        for l in &turned {
            l.set(&mut c, false);
        }
    }
    world.remove::<Member>(m);
}

fn run(app: &mut App) -> Pass {
    let mut pass = Pass::default();
    let mut said = Said::default();
    let mut signals: Vec<Signal> = Vec::new();
    // (root, why, member) of every body that left: the signals' and the log's.
    let mut gone: Vec<(Entity, &'static str, Entity)> = Vec::new();

    // 1. Roots: entities of their own.
    let mut roots = sorted(app.world.store::<Machine>().entities().to_vec());
    for &r in &roots {
        if is_body(&app.world, r) || is_connector(&app.world, r) {
            app.world.remove::<Machine>(r);
            said.not_a_root.push(r);
        } else if app.world.has::<Member>(r) {
            app.world.remove::<Member>(r);
            said.member_on_root.push(r);
        }
    }
    roots.retain(|r| app.world.has::<Machine>(*r));

    // 2. Members that are no machine's, and members that cannot move any more: each told
    // apart first (the stores borrowed once), then repaired.
    enum Fate {
        OnConnector,
        OrphanBody,
        OrphanScript,
        Script,
        Fixed,
        Keep,
    }
    let fates: Vec<(Entity, Entity, Fate)> = {
        let mut rows: Vec<(Entity, Entity)> = app.world.store::<Member>().iter().map(|(e, m)| (e, m.machine)).collect();
        rows.sort_unstable();
        let look = Look::new(&app.world);
        rows.into_iter()
            .map(|(m, r)| {
                let fate = if look.connector(m) {
                    Fate::OnConnector
                } else if r == m || !look.root(r) {
                    if look.body(m) { Fate::OrphanBody } else { Fate::OrphanScript }
                } else if !look.body(m) {
                    Fate::Script
                } else if !look.movable(m) {
                    Fate::Fixed
                } else {
                    Fate::Keep
                };
                (m, r, fate)
            })
            .collect()
    };
    // Body → its root, as they stand after the repairs.
    let mut owner: BTreeMap<Entity, Entity> = BTreeMap::new();
    for (m, r, fate) in fates {
        match fate {
            Fate::OnConnector => {
                leave(&mut app.world, m);
                said.on_connector.push(m);
            }
            Fate::OrphanBody => {
                leave(&mut app.world, m);
                said.orphan_body.push(m);
            }
            Fate::OrphanScript => {
                app.world.despawn(m);
                said.orphan_script.push(m);
            }
            Fate::Script => {}
            Fate::Fixed => {
                leave(&mut app.world, m);
                signals.push(removed(r, m, "fixed"));
                gone.push((r, "fixed", m));
                pass.left += 1;
            }
            Fate::Keep => {
                owner.insert(m, r);
            }
        }
    }

    // 3. Pivots. The lowest root first: a loose pivot body is claimed by the first root that
    // names it; one taken (or gone) moves to the root's lowest body.
    let mut by_root: BTreeMap<Entity, Vec<Entity>> = BTreeMap::new();
    for (b, r) in &owner {
        by_root.entry(*r).or_default().push(*b);
    }
    for &r in &roots {
        let Some(pivot) = app.world.get::<Machine>(r).map(|m| m.pivot) else { continue };
        let p = pivot.body;
        let claimed = owner.get(&p).copied();
        if super::machine_body(&app.world, p) && claimed.is_none_or(|o| o == r) {
            if claimed.is_none() {
                app.world.insert(p, Member { machine: r, turned_on: Vec::new() });
                owner.insert(p, r);
                let list = by_root.entry(r).or_default();
                let at = list.partition_point(|b| *b < p);
                list.insert(at, p);
                signals.push(added(r, p));
                pass.joined += 1;
            }
            continue;
        }
        match by_root.get(&r).and_then(|b| b.first()).copied() {
            Some(q) => {
                let point = app.world.get::<Transform2D>(r).map(|t| t.pos);
                let local = match (point, build::pose(&app.world, q)) {
                    (Some(pt), Some(t)) => build::to_local(&t, pt),
                    _ => [0.0, 0.0],
                };
                let fits = super::pivot_fits(local);
                let local = if fits { local } else { [0.0, 0.0] };
                if let Some(mut m) = app.world.get_mut::<Machine>(r) {
                    m.pivot = Pivot { body: q, local };
                }
                pass.pivots_moved += 1;
                if app.world.is_alive(p) && (claimed.is_some() || !is_body(&app.world, p)) {
                    said.pivot_taken.push(r);
                }
            }
            None => {
                // No bodies left: the root goes, and its script entities with it.
                let scripts = sorted(app.world.store::<Member>().iter().filter(|(_, m)| m.machine == r).map(|(e, _)| e).collect());
                for s in &scripts {
                    app.world.despawn(*s);
                }
                app.world.despawn(r);
                pass.roots_gone += 1;
                if app.world.is_alive(p) {
                    said.no_body.push(r);
                } else {
                    log::info!(target: "machine", "machine {r}: no bodies left: gone, with {} script entities", scripts.len());
                }
            }
        }
    }
    roots.retain(|r| app.world.has::<Machine>(*r));

    // 4. The members not bound to their pivot body leave. Each body bound to a pivot is
    // labelled with the first root (lowest) whose pivot reached it; a member stays when its
    // label is its own pivot's.
    let graph = Graph::of(&app.world);
    let mut label: Vec<Option<Entity>> = vec![None; graph.nodes.len()];
    // Pivot bodies bound to nothing, labelled apart.
    let mut alone: BTreeMap<Entity, Entity> = BTreeMap::new();
    let mut comp: BTreeMap<Entity, Entity> = BTreeMap::new();
    for &r in &roots {
        let Some(p) = app.world.get::<Machine>(r).map(|m| m.pivot.body) else { continue };
        let at = graph.index(p);
        if let Some(l) = at.map_or_else(|| alone.get(&p).copied(), |i| label[i]) {
            comp.insert(r, l);
            continue;
        }
        comp.insert(r, r);
        let Some(i) = at else {
            alone.insert(p, r);
            continue;
        };
        label[i] = Some(r);
        let mut todo = vec![i];
        while let Some(x) = todo.pop() {
            for &n in graph.around(x) {
                if label[n].is_none() {
                    label[n] = Some(r);
                    todo.push(n);
                }
            }
        }
    }
    let label_of = |b: Entity| graph.index(b).map_or_else(|| alone.get(&b).copied(), |i| label[i]);
    let stray: Vec<(Entity, Entity)> =
        owner.iter().filter(|(b, r)| label_of(**b).is_none() || label_of(**b) != comp.get(*r).copied()).map(|(b, r)| (*b, *r)).collect();
    for (b, r) in stray {
        leave(&mut app.world, b);
        owner.remove(&b);
        signals.push(removed(r, b, "unbound"));
        gone.push((r, "unbound", b));
        pass.left += 1;
    }
    let mut count: BTreeMap<Entity, usize> = BTreeMap::new();
    for r in owner.values() {
        *count.entry(*r).or_default() += 1;
    }
    let full: Vec<Entity> = count.iter().filter(|(_, n)| **n > MAX_MEMBERS).map(|(r, _)| *r).collect();
    for r in full {
        let mine: Vec<Entity> = owner.iter().filter(|(_, o)| **o == r).map(|(b, _)| *b).collect();
        let p = app.world.get::<Machine>(r).map(|m| m.pivot.body);
        let extra: Vec<Entity> = sorted(mine.iter().rev().copied().filter(|b| Some(*b) != p).take(mine.len() - MAX_MEMBERS).collect());
        for b in extra {
            leave(&mut app.world, b);
            owner.remove(&b);
            signals.push(removed(r, b, "full"));
            gone.push((r, "full", b));
            pass.left += 1;
        }
        count.insert(r, MAX_MEMBERS);
        said.full.push(r);
    }

    // 5. Loose bodies join the nearest member's machine: a search from every member at once,
    // a level at a time, the lower root first within a level (then the lower body).
    let mut own: Vec<Option<Entity>> = vec![None; graph.nodes.len()];
    let mut frontier: Vec<(Entity, usize)> = Vec::new();
    for (b, r) in &owner {
        if let Some(i) = graph.index(*b) {
            own[i] = Some(*r);
            frontier.push((*r, i));
        }
    }
    frontier.sort_unstable();
    let mut joined: Vec<(Entity, Entity)> = Vec::new();
    while !frontier.is_empty() {
        let mut next = Vec::new();
        for &(r, x) in &frontier {
            for &n in graph.around(x) {
                if own[n].is_some() {
                    continue;
                }
                let c = count.entry(r).or_default();
                if *c >= MAX_MEMBERS {
                    continue;
                }
                *c += 1;
                own[n] = Some(r);
                owner.insert(graph.nodes[n], r);
                next.push((r, n));
                joined.push((r, graph.nodes[n]));
            }
        }
        next.sort_unstable();
        frontier = next;
    }
    for (r, n) in joined {
        app.world.insert(n, Member { machine: r, turned_on: Vec::new() });
        signals.push(added(r, n));
        pass.joined += 1;
    }

    // 6. What the machines listen for.
    let listen: BTreeMap<Entity, Vec<Listen>> =
        roots.iter().filter_map(|r| app.world.get::<Machine>(*r).map(|m| (*r, m.listen.clone()))).collect();
    for (b, r) in &owner {
        let want = listen.get(r).map(Vec::as_slice).unwrap_or(&[]);
        pass.switched += usize::from(switch(&app.world, *b, want));
    }

    pass.repaired = said.count();
    said.warn();
    told(&gone);
    for s in signals {
        app.send_event(s);
    }
    pass
}

/// The collider of member `b` sends what `want` names; what the machine turned on that it no
/// longer names goes off. Reads the flags in place and writes only what differs (no copy of
/// the collider: a pass looks at every member); true when it wrote.
fn switch(world: &World, b: Entity, want: &[Listen]) -> bool {
    let (on, flips) = {
        let Some(m) = world.get::<Member>(b) else { return false };
        if want.is_empty() && m.turned_on.is_empty() {
            return false;
        }
        let Some(c) = world.get::<Collider>(b) else { return false };
        let mut on = m.turned_on.clone();
        let mut flips: Vec<(Listen, bool)> = Vec::new();
        for l in Listen::ALL {
            if want.contains(&l) {
                if !l.on(&c) {
                    flips.push((l, true));
                    if !on.contains(&l) {
                        on.push(l);
                    }
                }
            } else if on.contains(&l) {
                if l.on(&c) {
                    flips.push((l, false));
                }
                on.retain(|x| *x != l);
            }
        }
        on.sort_unstable();
        if flips.is_empty() && on == m.turned_on {
            return false;
        }
        (on, flips)
    };
    if !flips.is_empty()
        && let Some(mut c) = world.get_mut::<Collider>(b)
    {
        for (l, v) in flips {
            l.set(&mut c, v);
        }
    }
    let changed = world.get::<Member>(b).is_some_and(|m| m.turned_on != on);
    if changed && let Some(mut m) = world.get_mut::<Member>(b) {
        m.turned_on = on;
    }
    true
}
