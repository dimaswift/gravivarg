//! The `power` plugin (ADR 0009 §7, stage 6 part B; docs/systems/power.md): circuits of
//! batteries, lamps, electric motors and switches, joined by wires docked in sockets.
//!
//! Mechanisms only: a battery, a lamp, a motor, a button and a wire are kind files that put
//! these components on plain parts; no code here names a device.
//!
//! - [`Port`] on a `dock.Socket` entity: the socket joins the circuit node `node`.
//! - [`Wire`]: two plugs of a cable; each plug docked in a socket with a port joins the wire to
//!   that port's node.
//! - [`Source`] (a battery, a generator's store), [`Load`] (a lamp, a heater), [`Motor`] (on a
//!   motor pin: `build.Anchor`) and [`Switch`] (closed it joins nodes `a` and `b`).
//! - [`solve`] (Tick 210, before the step): the nets (nodes joined by docked wires and closed
//!   switches, by union in entity order), one bus voltage per net (Millman's theorem over the
//!   sources, the loads and the motors' back-EMF), every motor pin's drive written (the only
//!   writer of a powered pin's drive), `power_on` / `power_off` at 10 % of rated, `switched`,
//!   the click of a switch and the spark of a plug pulled out under current.
//! - [`book`] (Tick 515, after the step): the same nets solved with the speeds the step ended
//!   at: each device's volts and current, batteries drained (or charged), the currents of
//!   switches and wires (the drive is implicit in the step: booked so, energy is not created).
//! - API: `power.info / nets / set / wire` ([`register`]).
//!
//! The model: every device stands between its node and one common return (a two-pin plug
//! carries both): devices on a net are in parallel. Not modelled: series circuits, the
//! resistance of wires and switches (zero), short circuits (a net of zero resistance draws what
//! its sources' own resistance lets it), inductance and capacitance.
//!
//! Everything a circuit is lives in the components; what the systems keep between ticks (the
//! nets they derived, the versions of the columns they read) only spares them work and is
//! rebuilt after a restore.
use crate::build::{self, Anchor, PinMotor};
use crate::dock::{Plug, Socket};
use crate::effect::{self, Emit};
use crate::sense::{Field, Watch};
use gv_core::{App, Component, Deserialize, Entity, JsonSchema, Plugin, Serialize, Signal, Stage, Time, Value, World, json};
use gv_physics::{Joint, JointKind, Motor as JointMotor, MotorModel, PhysicsState};

/// Tick order of [`solve`]: after the docks (205) and the watches (207), before physics (490).
pub const ORDER: i32 = 210;
/// Tick order of [`book`]: after the step and its write-back (510), before `build.follow` (520)
/// and the joints' stress (530: a dock pulled out in this step carried current in it).
pub const BOOK_ORDER: i32 = 515;
/// The least resistance a source, load or motor is taken to have, Ω: what a resistance of
/// less (still above 0) is floored to before it is divided by.
pub const R_MIN: f64 = 1.0e-3;
/// The most resistance, Ω (validated).
pub const R_MAX: f64 = 1.0e9;
/// The most volts a source or a rating may state, V.
pub const MAX_VOLTS: f64 = 1000.0;
/// The most charge a source may hold, C (A·s).
pub const MAX_CAPACITY: f64 = 1.0e9;
/// A motor's torque constant, V·s/rad (= N·m/A): within K_MIN..=K_MAX.
pub const K_MIN: f64 = 1.0e-3;
pub const K_MAX: f64 = 1000.0;
/// A net whose conductance is no more than this, S, has no voltage: it is skipped (0 V).
pub const G_MIN: f64 = 1.0e-12;
/// Currents smaller than this, A, are 0 (the sums of a balanced net leave rounding).
pub const I_EPS: f64 = 1.0e-12;
/// A load or a motor is powered at this fraction of its rated volts.
pub const ON_FRACTION: f64 = 0.1;
/// Ticks in a row a load or motor must be on the other side of [`ON_FRACTION`] to flip.
pub const HOLD: u16 = 3;
/// A powered pin's drive is rewritten only when its target speed moved more than this, rad/s
/// (or its gain more than [`GAIN_SLOP`] of itself): a stalled motor can sleep.
pub const SLOP: f32 = 0.01;
pub const GAIN_SLOP: f32 = 1.0e-3;
/// The fastest target a powered pin is driven at, rad/s (the most `build.motor` sets).
pub const MAX_SPEED: f64 = 100.0;
/// A plug pulled out of a port while its wire carried more than this, A, sparks.
pub const SPARK: f64 = 0.02;
/// A source's EMF against its charge: full (1) gives `voltage`, the knee (0.1) gives
/// [`FLAT`] × `voltage` (linear in between), and below the knee it falls linearly to 0 at empty.
pub const KNEE: f64 = 0.1;
pub const FLAT: f64 = 0.85;
/// How near a hand must be to a switch to flip it with `use`, m (as to a motor pin).
pub const SWITCH_REACH: f32 = build::PIN_REACH;

fn yes() -> f64 {
    1.0
}

// ------------------------------------------------------------------------------------ components

/// `power.Port`: on a `dock.Socket` entity, the socket of a device: a wire whose plug is docked
/// in it joins its node.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Port {
    /// The circuit node it joins (any entity: a label; the device's entity by custom, e.g. the
    /// battery body whose `power.Source` names the same node).
    pub node: Entity,
}

impl Component for Port {
    const NAME: &'static str = "power.Port";
}

/// `power.Wire`: a cable of two plugs. Each plug docked in a socket with a `power.Port` joins
/// the wire to that port's node: a wire docked at both ends joins two nodes.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Wire {
    /// One plug (a body with `dock.Plug`).
    pub a: Entity,
    /// The other plug (not `a`).
    pub b: Entity,
    /// State: the current it carried in the last tick, A (≥ 0): what flows from one end to the
    /// other; 0 in a loop of wires (zero resistance: how it shares is not modelled).
    #[serde(default)]
    pub current: f64,
}

impl Component for Wire {
    const NAME: &'static str = "power.Wire";
    fn check_invariants(&self) -> Result<(), String> {
        if self.a == self.b {
            return Err(format!("a and b are both {}: a wire has two plugs", self.a));
        }
        if !(self.current.is_finite() && self.current >= 0.0) {
            return Err(format!("current {} must be a finite number of amperes, ≥ 0", self.current));
        }
        Ok(())
    }
}

/// `power.Source`: a battery (or a generator's store): an EMF behind a resistance, holding a
/// charge.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// Its EMF full, V (0..=1000). It falls as it drains ([`emf`]): 85 % of this at a tenth
    /// of its charge, linear between; below that it falls to 0 at empty.
    pub voltage: f64,
    /// Its internal resistance, Ω (> 0, ≤ 1e9; taken as at least 1e-3).
    pub resistance: f64,
    /// What it holds full, C (coulombs, A·s: 3600 C = 1 A·h), > 0, ≤ 1e9.
    pub capacity: f64,
    /// State: what it holds now, C (0..=capacity). Delivering `current` takes current × dt
    /// a tick; a current into it (charging) adds, up to `capacity`.
    pub charge: f64,
    /// The node it stands on.
    pub node: Entity,
    /// State: the volts at its terminals in the last tick, V (its net's voltage).
    #[serde(default)]
    pub volts: f64,
    /// State: the current it gave in the last tick, A (+ delivering, - being charged).
    #[serde(default)]
    pub current: f64,
}

impl Component for Source {
    const NAME: &'static str = "power.Source";
    fn check_invariants(&self) -> Result<(), String> {
        if !(self.voltage.is_finite() && (0.0..=MAX_VOLTS).contains(&self.voltage)) {
            return Err(format!("voltage {} must be within 0..={MAX_VOLTS} V", self.voltage));
        }
        ohms("resistance", self.resistance)?;
        if !(self.capacity.is_finite() && self.capacity > 0.0 && self.capacity <= MAX_CAPACITY) {
            return Err(format!("capacity {} must be within (0, {MAX_CAPACITY}] C (coulombs: 3600 C = 1 A·h)", self.capacity));
        }
        if !(self.charge.is_finite() && (0.0..=self.capacity).contains(&self.charge)) {
            return Err(format!("charge {} must be within 0..=capacity ({}) C", self.charge, self.capacity));
        }
        finite("volts", self.volts)?;
        finite("current", self.current)
    }
}

/// `power.Load`: a lamp, a heater: a resistance, rated at some volts.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Load {
    /// Its resistance, Ω (> 0, ≤ 1e9; taken as at least 1e-3).
    pub resistance: f64,
    /// The volts it is made for, V (> 0, ≤ 1000): it is on (`power_on`) at a tenth of them.
    pub rated: f64,
    /// The node it stands on.
    pub node: Entity,
    /// State: the volts across it in the last tick, V.
    #[serde(default)]
    pub volts: f64,
    /// State: the current through it in the last tick, A (volts / resistance).
    #[serde(default)]
    pub current: f64,
    /// State: powered (|volts| ≥ rated / 10, held 3 ticks): `power_on` / `power_off` when it flips.
    #[serde(default)]
    pub on: bool,
    /// State: ticks in a row it has been on the other side of rated / 10.
    #[serde(default)]
    pub count: u16,
}

impl Component for Load {
    const NAME: &'static str = "power.Load";
    fn check_invariants(&self) -> Result<(), String> {
        ohms("resistance", self.resistance)?;
        rated(self.rated)?;
        finite("volts", self.volts)?;
        finite("current", self.current)
    }
}

/// What an electric motor does when it has no drive to give: throttle 0, nothing to draw from,
/// or (hold) under a tenth of its rated volts.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Idle {
    /// It holds its part still at the angle it is at (a parked lock, as a self-powered motor
    /// at speed 0): a hoist does not let its load down when its wire is pulled out, nor when
    /// its battery is run down. On a net without a source (a lamp alone) it is not held: turned,
    /// it is a generator braked by what it powers.
    #[default]
    Hold,
    /// Its part turns freely; turned with throttle not 0 and something on its net to drive, it
    /// is a generator (it brakes as it gives current).
    Free,
}

impl Idle {
    pub fn name(self) -> &'static str {
        match self {
            Idle::Hold => "hold",
            Idle::Free => "free",
        }
    }
}

/// `power.Motor`: on a motor pin (`build.Anchor`), an electric motor of torque constant `k`
/// and winding resistance `resistance`: it drives the part locked on the pin, by its net's
/// volts.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Motor {
    /// Torque constant, V·s/rad (= N·m/A; 1e-3..=1000): back-EMF k × speed, torque k × current.
    /// No-load speed V / k, stall torque k × V / resistance.
    pub k: f64,
    /// Winding resistance, Ω (> 0, ≤ 1e9; taken as at least 1e-3).
    pub resistance: f64,
    /// The volts it is made for, V (> 0, ≤ 1000): powered (`power_on`) when the rest of its
    /// net gives it a tenth of them (its own back-EMF does not power it).
    pub rated: f64,
    /// Its controller, -1..=1 (default 1): the share of the net's volts it is given, the sign
    /// its way (+: counter-clockwise). 0: idle.
    #[serde(default = "yes")]
    pub throttle: f64,
    /// What it does with nothing to drive: hold (default) or free.
    #[serde(default)]
    pub idle: Idle,
    /// The node it stands on.
    pub node: Entity,
    /// State: its net's volts in the last tick, V.
    #[serde(default)]
    pub volts: f64,
    /// State: the current it drew from its net in the last tick, A (+ motoring, - generating).
    #[serde(default)]
    pub current: f64,
    /// State: its part's speed against the pin's host in the last tick, rad/s (CCW +).
    #[serde(default)]
    pub speed: f64,
    /// State: powered (the rest of its net's volts, its own terms left out, |V| ≥ rated / 10,
    /// held 3 ticks): `power_on` / `power_off` when it flips. A motor alone on its net, turned,
    /// has its back-EMF across it but is not powered.
    #[serde(default)]
    pub on: bool,
    /// State: ticks in a row it has been on the other side of rated / 10.
    #[serde(default)]
    pub count: u16,
}

impl Component for Motor {
    const NAME: &'static str = "power.Motor";
    fn check_invariants(&self) -> Result<(), String> {
        if !(self.k.is_finite() && (K_MIN..=K_MAX).contains(&self.k)) {
            return Err(format!("k {} must be within {K_MIN}..={K_MAX} V·s/rad (N·m/A)", self.k));
        }
        ohms("resistance", self.resistance)?;
        rated(self.rated)?;
        if !(self.throttle.is_finite() && (-1.0..=1.0).contains(&self.throttle)) {
            return Err(format!("throttle {} must be within -1..=1", self.throttle));
        }
        finite("volts", self.volts)?;
        finite("current", self.current)?;
        finite("speed", self.speed)
    }
}

/// `power.Switch`: closed, it joins nodes `a` and `b` (a wire of zero resistance).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Switch {
    /// One node.
    pub a: Entity,
    /// The other node (not `a`).
    pub b: Entity,
    /// It joins them (default false). A watch's `sets` can write it (a button, a fuse); a
    /// hand's `use` flips one no watch sets (a rocker); `power.set` writes it.
    #[serde(default)]
    pub closed: bool,
    /// State: the current through it in the last tick, A (≥ 0; 0 open, and 0 in a loop).
    #[serde(default)]
    pub current: f64,
    /// State: `closed` as the last tick saw it (null: not seen yet, taken as it is without a
    /// signal): when they differ the tick says `switched` and clicks.
    #[serde(default)]
    pub seen: Option<bool>,
}

impl Component for Switch {
    const NAME: &'static str = "power.Switch";
    fn check_invariants(&self) -> Result<(), String> {
        if self.a == self.b {
            return Err(format!("a and b are both {}: a switch joins two nodes", self.a));
        }
        if !(self.current.is_finite() && self.current >= 0.0) {
            return Err(format!("current {} must be a finite number of amperes, ≥ 0", self.current));
        }
        Ok(())
    }
}

fn ohms(field: &str, r: f64) -> Result<(), String> {
    if !(r.is_finite() && r > 0.0 && r <= R_MAX) {
        return Err(format!("{field} {r} must be within (0, {R_MAX}] Ω"));
    }
    Ok(())
}

fn rated(v: f64) -> Result<(), String> {
    if !(v.is_finite() && v > 0.0 && v <= MAX_VOLTS) {
        return Err(format!("rated {v} must be within (0, {MAX_VOLTS}] V"));
    }
    Ok(())
}

fn finite(field: &str, x: f64) -> Result<(), String> {
    if !x.is_finite() {
        return Err(format!("{field} {x} must be a finite number"));
    }
    Ok(())
}

/// A source's EMF at `charge` of `capacity`, V: `voltage` full, [`FLAT`] × `voltage` at the
/// [`KNEE`] (linear in between), falling linearly to 0 at empty below it.
pub fn emf(voltage: f64, charge: f64, capacity: f64) -> f64 {
    let s = if capacity > 0.0 { (charge / capacity).clamp(0.0, 1.0) } else { 0.0 };
    if s >= KNEE { voltage * (FLAT + (1.0 - FLAT) * (s - KNEE) / (1.0 - KNEE)) } else { voltage * FLAT * s / KNEE }
}

fn floor_r(r: f64) -> f64 {
    if r.is_finite() { r.max(R_MIN) } else { R_MAX }
}

fn snap(i: f64) -> f64 {
    if i.abs() < I_EPS { 0.0 } else { i }
}

// ------------------------------------------------------------------------------------ nets

/// One edge of the circuit graph: a wire's end docked in a port, or a closed switch.
#[derive(Clone, Debug)]
struct Edge {
    a: usize,
    b: usize,
    /// The wire or switch it is.
    owner: Entity,
    /// When it is a bridge (no loop runs through it): the vertex below it in the search tree,
    /// whose subtree's current is what it carries.
    child: Option<usize>,
}

/// One net: a connected set of nodes, with what stands on them.
#[derive(Clone, Debug)]
pub(crate) struct Net {
    /// Its lowest vertex entity: its name.
    pub id: Entity,
    /// Its vertices in search order, with the parent of each (usize::MAX: the root).
    order: Vec<(usize, usize)>,
    pub sources: Vec<(Entity, usize)>,
    pub loads: Vec<(Entity, usize)>,
    pub motors: Vec<(Entity, usize)>,
    /// Its nodes (vertices that are not wires), sorted.
    pub nodes: Vec<Entity>,
    /// The wires and closed switches that join it, sorted.
    pub wires: Vec<Entity>,
    pub switches: Vec<Entity>,
}

/// A wire as the topology holds it: (wire, its plugs with whether each joins a port now, its
/// edges).
type WireEdges = (Entity, [(Entity, bool); 2], Vec<usize>);

/// The nets of a world, derived from its components (never state).
#[derive(Clone, Debug, Default)]
pub(crate) struct Topo {
    /// Every vertex: the nodes named by ports, devices and switches, and the wires; sorted.
    verts: Vec<Entity>,
    edges: Vec<Edge>,
    pub nets: Vec<Net>,
    /// Each wire: (wire, its plugs with whether each joins a port now, its edges).
    wires: Vec<WireEdges>,
    /// Each switch: (switch, its edge when closed and joining two nodes).
    switches: Vec<(Entity, Option<usize>)>,
}

impl Topo {
    fn vi(&self, e: Entity) -> Option<usize> {
        self.verts.binary_search(&e).ok()
    }
    /// The net the node `e` is in.
    pub fn net_of(&self, e: Entity) -> Option<&Net> {
        let v = self.vi(e)?;
        self.nets.iter().find(|n| n.order.iter().any(|(x, _)| *x == v))
    }
}

/// The node of the port the plug `p` is docked in, when it is (the pair consistent: the plug
/// names the socket and the socket the plug).
pub(crate) fn port_node(world: &World, p: Entity) -> Option<Entity> {
    let s = world.get::<Plug>(p)?.socket?;
    if world.get::<Socket>(s)?.plug != Some(p) {
        return None;
    }
    world.get::<Port>(s).map(|x| x.node)
}

/// The nets as the components join them now: vertices in entity order, edges in entity order
/// (wires, then switches), each net's search from its lowest vertex.
pub(crate) fn topology(world: &World) -> Topo {
    let mut verts: Vec<Entity> = Vec::new();
    let mut sources: Vec<(Entity, Entity)> = world.store::<Source>().iter().map(|(e, x)| (e, x.node)).collect();
    let mut loads: Vec<(Entity, Entity)> = world.store::<Load>().iter().map(|(e, x)| (e, x.node)).collect();
    let mut motors: Vec<(Entity, Entity)> = world.store::<Motor>().iter().map(|(e, x)| (e, x.node)).collect();
    let mut switches: Vec<(Entity, Switch)> = world.store::<Switch>().iter().map(|(e, x)| (e, x.clone())).collect();
    let mut wires: Vec<(Entity, Wire)> = world.store::<Wire>().iter().map(|(e, x)| (e, x.clone())).collect();
    sources.sort_unstable_by_key(|x| x.0);
    loads.sort_unstable_by_key(|x| x.0);
    motors.sort_unstable_by_key(|x| x.0);
    switches.sort_unstable_by_key(|x| x.0);
    wires.sort_unstable_by_key(|x| x.0);
    verts.extend(world.store::<Port>().iter().map(|(_, x)| x.node));
    verts.extend(sources.iter().chain(&loads).chain(&motors).map(|x| x.1));
    for (_, s) in &switches {
        verts.push(s.a);
        verts.push(s.b);
    }
    verts.extend(wires.iter().map(|x| x.0));
    verts.sort_unstable();
    verts.dedup();
    let mut t = Topo { verts, ..Topo::default() };
    for (w, wire) in &wires {
        let wv = t.vi(*w).unwrap_or(0);
        let mut ends = [(wire.a, false), (wire.b, false)];
        let mut mine = Vec::new();
        for end in ends.iter_mut() {
            if let Some(n) = port_node(world, end.0)
                && let Some(nv) = t.vi(n)
            {
                end.1 = true;
                mine.push(t.edges.len());
                t.edges.push(Edge { a: wv, b: nv, owner: *w, child: None });
            }
        }
        t.wires.push((*w, ends, mine));
    }
    for (s, sw) in &switches {
        let edge = match (sw.closed, t.vi(sw.a), t.vi(sw.b)) {
            (true, Some(a), Some(b)) if a != b => {
                t.edges.push(Edge { a, b, owner: *s, child: None });
                Some(t.edges.len() - 1)
            }
            _ => None,
        };
        t.switches.push((*s, edge));
    }
    // Adjacency in edge order; a search from each lowest unvisited vertex (iterative Tarjan:
    // the bridges, the edges no loop runs through, are the ones whose current is known).
    let n = t.verts.len();
    let mut adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n];
    for (i, e) in t.edges.iter().enumerate() {
        adj[e.a].push((e.b, i));
        adj[e.b].push((e.a, i));
    }
    const NONE: usize = usize::MAX;
    let (mut disc, mut low) = (vec![NONE; n], vec![0usize; n]);
    let mut net_of = vec![NONE; n];
    let mut timer = 0usize;
    for root in 0..n {
        if disc[root] != NONE {
            continue;
        }
        let mut net = Net {
            id: t.verts[root],
            order: Vec::new(),
            sources: Vec::new(),
            loads: Vec::new(),
            motors: Vec::new(),
            nodes: Vec::new(),
            wires: Vec::new(),
            switches: Vec::new(),
        };
        let ni = t.nets.len();
        disc[root] = timer;
        low[root] = timer;
        timer += 1;
        net.order.push((root, NONE));
        net_of[root] = ni;
        let mut stack: Vec<(usize, usize, usize)> = vec![(root, NONE, 0)];
        while let Some(top) = stack.last_mut() {
            let (v, pe, i) = *top;
            if i < adj[v].len() {
                top.2 += 1;
                let (u, e) = adj[v][i];
                if e == pe {
                    continue;
                }
                if disc[u] == NONE {
                    disc[u] = timer;
                    low[u] = timer;
                    timer += 1;
                    net.order.push((u, v));
                    net_of[u] = ni;
                    stack.push((u, e, 0));
                } else {
                    low[v] = low[v].min(disc[u]);
                }
            } else {
                stack.pop();
                if let Some(&(p, _, _)) = stack.last() {
                    low[p] = low[p].min(low[v]);
                    if low[v] > disc[p] {
                        t.edges[pe].child = Some(v);
                    }
                }
            }
        }
        t.nets.push(net);
    }
    for (e, node) in &sources {
        if let Some(v) = t.vi(*node) {
            t.nets[net_of[v]].sources.push((*e, v));
        }
    }
    for (e, node) in &loads {
        if let Some(v) = t.vi(*node) {
            t.nets[net_of[v]].loads.push((*e, v));
        }
    }
    for (e, node) in &motors {
        if let Some(v) = t.vi(*node) {
            t.nets[net_of[v]].motors.push((*e, v));
        }
    }
    let wire_set: Vec<Entity> = wires.iter().map(|x| x.0).collect();
    for net in t.nets.iter_mut() {
        net.nodes = net.order.iter().map(|(v, _)| t.verts[*v]).filter(|e| wire_set.binary_search(e).is_err()).collect();
        net.nodes.sort_unstable();
    }
    for e in &t.edges {
        let ni = net_of[e.a];
        let list = if wire_set.binary_search(&e.owner).is_ok() { &mut t.nets[ni].wires } else { &mut t.nets[ni].switches };
        list.push(e.owner);
    }
    for net in t.nets.iter_mut() {
        // A wire docked at both ends owns two edges.
        net.wires.sort_unstable();
        net.wires.dedup();
        net.switches.sort_unstable();
    }
    // A net worth solving or listing has a device or an edge.
    t.nets.retain(|n| !(n.sources.is_empty() && n.loads.is_empty() && n.motors.is_empty() && n.wires.is_empty() && n.switches.is_empty()));
    t
}

// ------------------------------------------------------------------------------------ solving

/// A motor as the solve sees it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MotorTerms {
    /// It has a part on its pin.
    pub part: bool,
    /// Its part's speed against the pin's host, rad/s.
    pub speed: f64,
    /// Its conductance and current source on the bus (throttle² / R, throttle × k × speed / R).
    pub g: f64,
    pub j: f64,
}

/// A net solved: its voltage and what each device does.
#[derive(Clone, Debug, Default)]
pub(crate) struct Solved {
    /// Its voltage, V (0 when skipped).
    pub volts: f64,
    /// Its conductance, S, and the sum of its current sources, A.
    pub g: f64,
    pub j: f64,
    /// It had conductance: solved, not skipped.
    pub live: bool,
    /// Each source: (EMF, current); load: current; motor: (terms, current).
    pub sources: Vec<(f64, f64)>,
    pub loads: Vec<f64>,
    pub motors: Vec<(MotorTerms, f64)>,
}

/// The speed of the part on motor pin `pin` against the pin's host, rad/s (0 without a part, or
/// before physics has its body).
pub(crate) fn pin_speed(world: &World, st: &PhysicsState, pin: Entity) -> Option<f64> {
    let a = world.get::<Anchor>(pin)?;
    let l = a.lock?;
    let body = a.host.unwrap_or(pin);
    let w = |e: Entity| st.body_handle(e).and_then(|h| st.world.bodies.get(h)).map_or(0.0, |b| b.angvel());
    Some((w(l.part) - w(body)) as f64)
}

fn motor_terms(world: &World, st: &PhysicsState, pin: Entity, m: &Motor) -> MotorTerms {
    let Some(speed) = pin_speed(world, st, pin) else { return MotorTerms::default() };
    let r = floor_r(m.resistance);
    let t = m.throttle;
    MotorTerms { part: true, speed, g: t * t / r, j: t * m.k * speed / r }
}

/// Solve one net (Millman): V = Σ(E/R + t·k·ω/R) / Σ(1/R + t²/R).
pub(crate) fn solve_net(world: &World, st: &PhysicsState, net: &Net) -> Solved {
    let mut s = Solved::default();
    let srcs: Vec<Option<Source>> = net.sources.iter().map(|(e, _)| world.get_cloned::<Source>(*e)).collect();
    let lds: Vec<Option<Load>> = net.loads.iter().map(|(e, _)| world.get_cloned::<Load>(*e)).collect();
    let mts: Vec<MotorTerms> =
        net.motors.iter().map(|(e, _)| world.get::<Motor>(*e).map(|m| motor_terms(world, st, *e, &m)).unwrap_or_default()).collect();
    for x in srcs.iter().flatten() {
        let r = floor_r(x.resistance);
        s.g += 1.0 / r;
        s.j += emf(x.voltage, x.charge, x.capacity) / r;
    }
    for x in lds.iter().flatten() {
        s.g += 1.0 / floor_r(x.resistance);
    }
    for m in &mts {
        s.g += m.g;
        s.j += m.j;
    }
    s.live = s.g > G_MIN && s.g.is_finite() && s.j.is_finite();
    s.volts = if s.live { s.j / s.g } else { 0.0 };
    if !s.volts.is_finite() {
        s.volts = 0.0;
        s.live = false;
    }
    let v = s.volts;
    for x in &srcs {
        s.sources.push(match x {
            Some(x) => {
                let e = emf(x.voltage, x.charge, x.capacity);
                (e, if s.live { snap((e - v) / floor_r(x.resistance)) } else { 0.0 })
            }
            None => (0.0, 0.0),
        });
    }
    for x in &lds {
        s.loads.push(match x {
            Some(x) if s.live => snap(v / floor_r(x.resistance)),
            _ => 0.0,
        });
    }
    for m in mts {
        let i = if s.live { snap(m.g * v - m.j) } else { 0.0 };
        s.motors.push((m, i));
    }
    s
}

/// What a powered pin's lock is made to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Drive {
    /// Held still at the angle it is at (a parked lock).
    Brake,
    /// Turning freely.
    Free,
    /// Driven: a velocity motor of `gain` N·m·s towards `target` rad/s: the motor's torque
    /// k × I for the speed the step ends at (the rest of the net seen as its Thevenin source).
    Run { target: f32, gain: f32 },
}

/// What the rest of a net gives a motor whose own terms are `own`, V: its Thevenin voltage
/// (0 when nothing else on the net conducts).
pub(crate) fn supply(g: f64, j: f64, own: &MotorTerms) -> f64 {
    let (g_o, j_o) = (g - own.g, j - own.j);
    if g_o > G_MIN && g_o.is_finite() && j_o.is_finite() { j_o / g_o } else { 0.0 }
}

/// The drive of motor `m` on a net of conductance `g` and current sources `j` (its own terms
/// `own` included), `on` its powered state now, `sourced` its net has a `power.Source`.
///
/// Held (idle hold) it brakes when nothing else on its net conducts (its wire pulled out) and
/// when its net has a source too weak to power it (a battery run down); on a net without a
/// source (a lamp alone) it is driven towards 0 by what it powers: turned by hand, it is a
/// generator braked by the lamp it lights.
pub(crate) fn drive_for(m: &Motor, own: &MotorTerms, g: f64, j: f64, on: bool, sourced: bool) -> Drive {
    let idle = match m.idle {
        Idle::Hold => Drive::Brake,
        Idle::Free => Drive::Free,
    };
    let (g_o, j_o) = (g - own.g, j - own.j);
    if !own.part || m.throttle == 0.0 || g_o <= G_MIN || !g_o.is_finite() {
        return idle;
    }
    if m.idle == Idle::Hold && !on && sourced {
        return Drive::Brake;
    }
    let t = m.throttle;
    let r = floor_r(m.resistance);
    // The rest of the net: V_o = j_o / g_o behind 1 / g_o; through the throttle the motor sees
    // t·V_o behind t² / g_o: I = (t·V_o - k·ω) / (R + t² / g_o), torque k·I.
    let target = (t * (j_o / g_o) / m.k).clamp(-MAX_SPEED, MAX_SPEED);
    let gain = m.k * m.k / (r + t * t / g_o);
    if !(target.is_finite() && gain.is_finite()) {
        return idle;
    }
    Drive::Run { target: target as f32, gain: gain as f32 }
}

/// The pin's look and what a part locked on it gets at once: held (a parked motor) when
/// braked, else free (the solve gives a running drive in the same tick).
pub const HELD: PinMotor = PinMotor { on: true, speed: 0.0, max_torque: build::MOTOR_TORQUE };
pub const LOOSE: PinMotor = PinMotor { on: false, speed: 0.0, max_torque: build::MOTOR_TORQUE };

/// Give powered pin `pin` the drive `d`: its lock's joint and `build.Anchor.motor`, written only
/// when they differ (a running drive only past [`SLOP`]). Whether it wrote.
pub(crate) fn apply_drive(app: &mut App, pin: Entity, d: Drive) -> bool {
    let Some(a) = app.world.get_cloned::<Anchor>(pin) else { return false };
    let hint = if d == Drive::Brake { HELD } else { LOOSE };
    let mut wrote = false;
    let joint = a.lock.and_then(|l| app.world.get_cloned::<Joint>(l.joint).map(|j| (l.joint, j)));
    let free_kind = |k: &JointKind| matches!(k, JointKind::Revolute { motor: None, limits: None, .. });
    let set_ok = a.motor == Some(hint);
    match d {
        Drive::Brake => {
            let fixed = joint.as_ref().is_none_or(|(_, j)| matches!(j.kind, JointKind::Fixed { .. }));
            if !set_ok || !fixed {
                build::set_drive(app, pin, Some(HELD));
                wrote = true;
            }
        }
        Drive::Free => {
            let free = joint.as_ref().is_none_or(|(_, j)| free_kind(&j.kind));
            if !set_ok || !free {
                build::set_drive(app, pin, Some(LOOSE));
                wrote = true;
            }
        }
        Drive::Run { target, gain } => {
            if !set_ok {
                build::set_drive(app, pin, Some(LOOSE));
                wrote = true;
            }
            let Some((j, _)) = joint else { return wrote };
            let Some(now) = app.world.get_cloned::<Joint>(j) else { return wrote };
            let (anchor_a, anchor_b) = match now.kind {
                JointKind::Revolute { anchor_a, anchor_b, .. } | JointKind::Fixed { anchor_a, anchor_b, .. } => (anchor_a, anchor_b),
                _ => return wrote,
            };
            let keep = match &now.kind {
                JointKind::Revolute { limits: None, motor: Some(m), .. } => {
                    m.model == MotorModel::Force
                        && m.max_force.is_none()
                        && m.stiffness == 0.0
                        && m.target_pos == 0.0
                        && (m.target_vel - target).abs() <= SLOP
                        && (m.damping - gain).abs() <= GAIN_SLOP * gain.abs()
                }
                _ => false,
            };
            if !keep {
                let motor = JointMotor {
                    target_vel: target,
                    target_pos: 0.0,
                    stiffness: 0.0,
                    damping: gain,
                    max_force: None,
                    model: MotorModel::Force,
                };
                if let Some(mut jt) = app.world.get_mut::<Joint>(j) {
                    jt.kind = JointKind::Revolute { anchor_a, anchor_b, limits: None, motor: Some(motor) };
                }
                wrote = true;
            }
        }
    }
    wrote
}

/// The joint a powered pin's drive would have now, for reading: the drive it has.
pub(crate) fn drive_of(world: &World, pin: Entity) -> Option<Drive> {
    let a = world.get::<Anchor>(pin)?;
    let j = world.get::<Joint>(a.lock?.joint)?;
    Some(match &j.kind {
        JointKind::Fixed { .. } => Drive::Brake,
        JointKind::Revolute { motor: Some(m), .. } => Drive::Run { target: m.target_vel, gain: m.damping },
        _ => Drive::Free,
    })
}

// ------------------------------------------------------------------------------------ the system

/// Runtime (never state): the nets derived from the components and the versions of the columns
/// they were derived from (a pass's own writes join or part no net, so it keeps them across
/// those), and each pass's memo: the versions as it left them and whether it left nothing to
/// do. A pass skips only when running would write nothing: its memo matches, it was quiet and
/// no motor turns now (the speeds are the one input outside the columns).
#[derive(Default)]
struct Cache {
    topo_key: Option<[u64; 10]>,
    topo: Topo,
    solve: Option<([u64; 10], bool)>,
    book: Option<([u64; 10], bool)>,
}

/// The two passes of a tick: [`solve`] before the step, [`book`] after it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    Solve,
    Book,
}

/// The nets for `pass`, or None when it may skip (above).
fn begin(app: &mut App, pass: Pass) -> Option<Topo> {
    if empty(&app.world) {
        return None;
    }
    let k = key(&app.world);
    let valid = {
        let c = app.world.runtime::<Cache>();
        let memo = c.as_ref().and_then(|c| if pass == Pass::Solve { c.solve } else { c.book });
        let valid = c.as_ref().is_some_and(|c| c.topo_key == Some(k));
        if valid && memo == Some((k, true)) {
            let st = app.world.resource::<PhysicsState>();
            let turning = c.as_ref().is_some_and(|c| {
                c.topo.nets.iter().flat_map(|n| &n.motors).any(|(m, _)| pin_speed(&app.world, &st, *m).is_some_and(|w| w != 0.0))
            });
            if !turning {
                return None;
            }
        }
        valid
    };
    let mut topo = app.world.runtime_mut::<Cache>().map(|mut c| std::mem::take(&mut c.topo)).unwrap_or_default();
    if !valid {
        repair(app);
        topo = topology(&app.world);
        let k = key(&app.world);
        if let Some(mut c) = app.world.runtime_mut::<Cache>() {
            c.topo_key = Some(k);
        }
    }
    Some(topo)
}

/// What `pass` read, as it left it.
fn end(app: &mut App, pass: Pass, topo: Topo, quiet: bool) {
    let after = key(&app.world);
    if let Some(mut c) = app.world.runtime_mut::<Cache>() {
        c.topo_key = Some(after);
        c.topo = topo;
        match pass {
            Pass::Solve => c.solve = Some((after, quiet)),
            Pass::Book => c.book = Some((after, quiet)),
        }
    }
}

fn key(world: &World) -> [u64; 10] {
    [
        world.store_version::<Port>(),
        world.store_version::<Wire>(),
        world.store_version::<Source>(),
        world.store_version::<Load>(),
        world.store_version::<Motor>(),
        world.store_version::<Switch>(),
        world.store_version::<Plug>(),
        world.store_version::<Socket>(),
        world.store_version::<Anchor>(),
        world.store_version::<Joint>(),
    ]
}

fn empty(world: &World) -> bool {
    world.store::<Port>().is_empty()
        && world.store::<Wire>().is_empty()
        && world.store::<Source>().is_empty()
        && world.store::<Load>().is_empty()
        && world.store::<Motor>().is_empty()
        && world.store::<Switch>().is_empty()
}

fn signal(app: &App, to: Entity, name: &'static str, data: Value) {
    if app.world.is_alive(to) {
        app.send_event(Signal { entity: to, name: name.into(), data });
    }
}

/// Where an entity of the circuit is and its layer: its own pose and layer; a socket: its
/// host's layer; a joint (a button's slide): where it holds its first body, and that body's
/// layer.
pub(crate) fn place(world: &World, e: Entity) -> Option<([f32; 2], i32)> {
    let joint = world.get::<Joint>(e).map(|j| j.a);
    let pos = build::pose(world, e).map(|t| t.pos).or_else(|| joint.and_then(|_| build::joint_point(world, e)))?;
    let layer = build::layer_of(world, e)
        .or_else(|| world.get::<Socket>(e).and_then(|s| build::layer_of(world, s.host)))
        .or_else(|| joint.and_then(|a| build::layer_of(world, a)))?;
    Some((pos, layer))
}

fn play(app: &App, name: &'static str, e: Entity, strength: f32, pitch: f32) {
    if let Some((pos, layer)) = place(&app.world, e) {
        effect::emit(
            app,
            Emit { effect: name, pos, layer, strength, dir: [0.0, 0.0], pitch, soft: 0.0, source: effect::Source::Game("power", Some(e)) },
        );
    }
}

/// Hostile data repaired, with one warning each: a motor on what is no pin, a port on what is
/// no socket. Whether it took one.
fn repair(app: &mut App) -> bool {
    let mut bad_motors: Vec<Entity> =
        app.world.store::<Motor>().iter().filter(|(e, _)| !app.world.has::<Anchor>(*e)).map(|(e, _)| e).collect();
    let mut bad_ports: Vec<Entity> =
        app.world.store::<Port>().iter().filter(|(e, _)| !app.world.has::<Socket>(*e)).map(|(e, _)| e).collect();
    bad_motors.sort_unstable();
    bad_ports.sort_unstable();
    for e in &bad_motors {
        log::warn!(target: "power", "power.Motor on {e}, which is no pin (build.Anchor): removed (a motor goes on a motor pin)");
        app.world.remove::<Motor>(*e);
    }
    for e in &bad_ports {
        log::warn!(target: "power", "power.Port on {e}, which is no socket (dock.Socket): removed (a port goes on a socket entity)");
        app.world.remove::<Port>(*e);
    }
    !(bad_motors.is_empty() && bad_ports.is_empty())
}

/// A load's or motor's powered state after this tick: (on, count, flipped). `count` is state
/// with no invariant (any u16 an agent writes): it saturates, so a count at its largest flips
/// at once and never overflows.
fn hold_on(on: bool, count: u16, want: bool) -> (bool, u16, bool) {
    let next = count.saturating_add(1);
    if want == on {
        (on, 0, false)
    } else if next >= HOLD {
        (want, 0, true)
    } else {
        (on, next, false)
    }
}

/// Tick 210, before the step: the nets solved with the speeds the step starts at, for what the
/// step needs: each powered pin's drive, each load's and motor's powered state (`on`, `count`,
/// `power_on` / `power_off`), a switch's flip seen (`switched`, a click) and the spark of a plug
/// pulled out under current. What flows is booked after the step ([`book`]). Skipped while
/// running would write nothing ([`Cache`]).
pub fn solve(app: &mut App) {
    let Some(topo) = begin(app, Pass::Solve) else { return };
    let solved: Vec<Solved> = {
        let st = app.world.resource::<PhysicsState>();
        topo.nets.iter().map(|n| solve_net(&app.world, &st, n)).collect()
    };
    let mut quiet = true;
    let mut drives: Vec<(Entity, Drive)> = Vec::new();
    let mut flips: Vec<(Entity, bool, f64)> = Vec::new();
    for (net, s) in topo.nets.iter().zip(&solved) {
        for (e, _) in &net.loads {
            let Some(x) = app.world.get_cloned::<Load>(*e) else { continue };
            let want = s.live && s.volts.abs() >= ON_FRACTION * x.rated;
            let (on, count, flipped) = hold_on(x.on, x.count, want);
            quiet &= count == 0;
            if flipped {
                flips.push((*e, on, s.volts));
            }
            if (x.on != on || x.count != count)
                && let Some(mut y) = app.world.get_mut::<Load>(*e)
            {
                y.on = on;
                y.count = count;
            }
        }
        for ((e, _), (terms, _)) in net.motors.iter().zip(&s.motors) {
            let Some(x) = app.world.get_cloned::<Motor>(*e) else { continue };
            let want = s.live && supply(s.g, s.j, terms).abs() >= ON_FRACTION * x.rated;
            let (on, count, flipped) = hold_on(x.on, x.count, want);
            quiet &= count == 0 && terms.speed == 0.0;
            if flipped {
                flips.push((*e, on, s.volts));
            }
            drives.push((*e, drive_for(&x, terms, s.g, s.j, on, !net.sources.is_empty())));
            if (x.on != on || x.count != count)
                && let Some(mut y) = app.world.get_mut::<Motor>(*e)
            {
                y.on = on;
                y.count = count;
            }
        }
    }
    // Switches: a flip seen.
    for (s, _) in &topo.switches {
        let Some(x) = app.world.get_cloned::<Switch>(*s) else { continue };
        if x.seen == Some(x.closed) {
            continue;
        }
        let flipped = x.seen.is_some();
        if let Some(mut y) = app.world.get_mut::<Switch>(*s) {
            y.seen = Some(x.closed);
        }
        if flipped {
            signal(app, *s, "switched", json!({"closed": x.closed}));
            play(app, "switch", *s, if x.closed { 0.8 } else { 0.6 }, if x.closed { 1.0 } else { 0.85 });
        }
    }
    // Wires: a spark for a plug pulled out under the current booked after the last step.
    for (w, ends, _) in &topo.wires {
        let Some(x) = app.world.get_cloned::<Wire>(*w) else { continue };
        let joined = ends.iter().filter(|e| e.1).count();
        if x.current > SPARK && joined < 2 {
            quiet = false;
            for (p, live) in ends {
                if !live && app.world.is_alive(*p) {
                    let strength = (x.current / 1.0).clamp(0.2, 1.0) as f32;
                    play(app, "power_spark", *p, strength, 1.0);
                }
            }
        }
    }
    for (e, on, volts) in flips {
        signal(app, e, if on { "power_on" } else { "power_off" }, json!({"volts": volts}));
    }
    for (pin, d) in drives {
        apply_drive(app, pin, d);
    }
    end(app, Pass::Solve, topo, quiet);
}

/// Tick [`BOOK_ORDER`], after the step: what flowed in it, booked with the speeds the step
/// ended at: each net's volts, each device's current (a motor's speed), batteries drained or
/// charged by current × dt, the currents of switches and wires. The motor drive is implicit in
/// the step (its torque is the one for the speed the step ends at), so this is the current that
/// torque was made of: a generator stopped within one step gives its lamp what it had, never
/// more (booked with the speed the step started at, a rotor flicked to 10 rad/s that stopped in
/// the step lit its lamp for the whole tick, 80 times the energy it had). Skipped while running
/// would write nothing ([`Cache`]).
pub fn book(app: &mut App) {
    let Some(topo) = begin(app, Pass::Book) else { return };
    let dt = app.world.try_resource::<Time>().map(|t| t.dt as f64).filter(|d| d.is_finite() && *d > 0.0).unwrap_or(1.0 / 60.0);
    let solved: Vec<Solved> = {
        let st = app.world.resource::<PhysicsState>();
        topo.nets.iter().map(|n| solve_net(&app.world, &st, n)).collect()
    };
    let mut quiet = true;
    let mut inj = vec![0.0f64; topo.verts.len()];
    for (net, s) in topo.nets.iter().zip(&solved) {
        for ((e, v), (_, i)) in net.sources.iter().zip(&s.sources) {
            inj[*v] += *i;
            let Some(x) = app.world.get_cloned::<Source>(*e) else { continue };
            let charge = (x.charge - i * dt).clamp(0.0, x.capacity);
            quiet &= *i == 0.0;
            if (x.volts.to_bits() != s.volts.to_bits() || x.current.to_bits() != i.to_bits() || x.charge.to_bits() != charge.to_bits())
                && let Some(mut y) = app.world.get_mut::<Source>(*e)
            {
                y.volts = s.volts;
                y.current = *i;
                y.charge = charge;
            }
        }
        for ((e, v), i) in net.loads.iter().zip(&s.loads) {
            inj[*v] -= *i;
            let Some(x) = app.world.get_cloned::<Load>(*e) else { continue };
            quiet &= *i == 0.0;
            if (x.volts.to_bits() != s.volts.to_bits() || x.current.to_bits() != i.to_bits())
                && let Some(mut y) = app.world.get_mut::<Load>(*e)
            {
                y.volts = s.volts;
                y.current = *i;
            }
        }
        for ((e, v), (terms, i)) in net.motors.iter().zip(&s.motors) {
            inj[*v] -= *i;
            let Some(x) = app.world.get_cloned::<Motor>(*e) else { continue };
            quiet &= *i == 0.0 && terms.speed == 0.0;
            if (x.volts.to_bits() != s.volts.to_bits() || x.current.to_bits() != i.to_bits() || x.speed.to_bits() != terms.speed.to_bits())
                && let Some(mut y) = app.world.get_mut::<Motor>(*e)
            {
                y.volts = s.volts;
                y.current = *i;
                y.speed = terms.speed;
            }
        }
    }
    // The currents of the bridges: what the devices below each one put in.
    for net in &topo.nets {
        for (v, p) in net.order.iter().rev() {
            if *p != usize::MAX {
                let x = inj[*v];
                inj[*p] += x;
            }
        }
    }
    let flow = |e: usize| topo.edges[e].child.map_or(0.0, |c| snap(inj[c].abs()));
    for (s, edge) in &topo.switches {
        let i = edge.map_or(0.0, flow);
        quiet &= i == 0.0;
        if app.world.get::<Switch>(*s).is_some_and(|x| x.current.to_bits() != i.to_bits())
            && let Some(mut y) = app.world.get_mut::<Switch>(*s)
        {
            y.current = i;
        }
    }
    for (w, _, edges) in &topo.wires {
        let i = edges.iter().map(|e| flow(*e)).fold(0.0f64, f64::max);
        quiet &= i == 0.0;
        if app.world.get::<Wire>(*w).is_some_and(|x| x.current.to_bits() != i.to_bits())
            && let Some(mut y) = app.world.get_mut::<Wire>(*w)
        {
            y.current = i;
        }
    }
    end(app, Pass::Book, topo, quiet);
}

// ------------------------------------------------------------------------------------ helpers

/// Pin `pin` is driven by power (it has a `power.Motor`).
pub fn is_powered(world: &World, pin: Entity) -> bool {
    world.is_registered::<Motor>() && world.has::<Motor>(pin)
}

/// A switch some watch on its entity sets (`sets` = power.Switch /closed): a button, a fuse.
pub fn watched(world: &World, s: Entity) -> bool {
    world
        .get::<Watch>(s)
        .is_some_and(|w| w.sets.as_ref().is_some_and(|f| *f == Field { component: Switch::NAME.into(), pointer: "/closed".into() }))
}

/// The next throttle of a powered pin for a hand's `use`: forward → reversed → stopped →
/// forward (full).
pub fn next_throttle(t: f64) -> f64 {
    if t > 0.0 {
        -t
    } else if t < 0.0 {
        0.0
    } else {
        1.0
    }
}

/// A hand's `use` at `pos` on `layer`, before the motor pins: the nearest switch within
/// [`SWITCH_REACH`] that no watch sets is flipped; else when the nearest motor pin within reach
/// is powered its throttle goes on ([`next_throttle`]). The note of what it did (None: nothing:
/// a self-powered motor pin, or nothing in reach).
pub fn use_near(app: &mut App, pos: [f32; 2], layer: i32) -> Option<String> {
    if !app.world.is_registered::<Switch>() {
        return None;
    }
    let w = &app.world;
    let mut best: Option<(f32, Entity)> = None;
    {
        let mut list: Vec<Entity> = w.store::<Switch>().iter().map(|(e, _)| e).collect();
        list.sort_unstable();
        for s in list {
            if watched(w, s) {
                continue;
            }
            let Some((at, l)) = place(w, s) else { continue };
            let d = build::dist(at, pos);
            if l == layer && d <= SWITCH_REACH && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, s));
            }
        }
    }
    if let Some((_, s)) = best {
        let closed = {
            let mut x = app.world.get_mut::<Switch>(s)?;
            x.closed = !x.closed;
            x.closed
        };
        return Some(format!("use: switch {s} {}", if closed { "closed" } else { "open" }));
    }
    // The motor pin cycle_motor_near would take.
    let mut near: Option<(f32, Entity)> = None;
    for (pe, a) in build::anchors(w) {
        if a.motor.is_none() || a.layer != layer {
            continue;
        }
        let Some(pp) = build::pin_pos(w, &a) else { continue };
        let d = build::dist(pp, pos);
        if d <= build::PIN_REACH && near.is_none_or(|(bd, _)| d < bd) {
            near = Some((d, pe));
        }
    }
    let (_, pe) = near?;
    if !is_powered(w, pe) {
        return None;
    }
    let t = {
        let mut m = app.world.get_mut::<Motor>(pe)?;
        m.throttle = next_throttle(m.throttle);
        m.throttle
    };
    Some(format!("use: motor {pe} throttle {t}"))
}

/// What `build.motor`, `build.motors`, `build.state` and the editor show of a powered pin.
pub fn pin_row(world: &World, pin: Entity) -> Option<crate::results::PowerPin> {
    if !world.is_registered::<Motor>() {
        return None;
    }
    let m = world.get::<Motor>(pin)?.clone();
    Some(crate::results::PowerPin {
        throttle: m.throttle,
        idle: m.idle,
        k: m.k,
        resistance: m.resistance,
        rated: m.rated,
        volts: m.volts,
        current: m.current,
        speed: m.speed,
        on: m.on,
        running: matches!(drive_of(world, pin), Some(Drive::Run { .. })),
    })
}

/// [`pin_row`] as JSON (null: no electric motor).
pub fn pin_json(world: &World, pin: Entity) -> Value {
    pin_row(world, pin).map_or(Value::Null, |r| serde_json::to_value(r).unwrap_or(Value::Null))
}

/// A copy of power devices starts unpowered (`machine.copy`, the editor's duplicate): no volts,
/// no current, not on, a switch not seen (no click for what it was copied as).
pub(crate) fn reset_copied(app: &mut App, made: &[Entity]) {
    if !app.world.is_registered::<Source>() {
        return;
    }
    for e in made {
        if let Some(mut x) = app.world.get_mut::<Source>(*e)
            && (x.volts != 0.0 || x.current != 0.0)
        {
            x.volts = 0.0;
            x.current = 0.0;
        }
        if let Some(mut x) = app.world.get_mut::<Load>(*e)
            && (x.volts != 0.0 || x.current != 0.0 || x.on || x.count != 0)
        {
            x.volts = 0.0;
            x.current = 0.0;
            x.on = false;
            x.count = 0;
        }
        if let Some(mut x) = app.world.get_mut::<Motor>(*e)
            && (x.volts != 0.0 || x.current != 0.0 || x.speed != 0.0 || x.on || x.count != 0)
        {
            x.volts = 0.0;
            x.current = 0.0;
            x.speed = 0.0;
            x.on = false;
            x.count = 0;
        }
        if let Some(mut x) = app.world.get_mut::<Switch>(*e)
            && (x.current != 0.0 || x.seen.is_some())
        {
            x.current = 0.0;
            x.seen = None;
        }
        if let Some(mut x) = app.world.get_mut::<Wire>(*e)
            && x.current != 0.0
        {
            x.current = 0.0;
        }
    }
}

/// The components of an entity of a saved kind with its power state cleared (as
/// [`reset_copied`]): a kind starts unpowered.
pub(crate) fn free_json(c: &mut serde_json::Map<String, Value>) {
    let clear = |c: &mut serde_json::Map<String, Value>, name: &str, fields: &[(&str, Value)]| {
        if let Some(Value::Object(x)) = c.get_mut(name) {
            for (k, v) in fields {
                if x.contains_key(*k) {
                    x.insert((*k).into(), v.clone());
                }
            }
        }
    };
    let zero = || json!(0.0);
    clear(c, Source::NAME, &[("volts", zero()), ("current", zero())]);
    clear(c, Load::NAME, &[("volts", zero()), ("current", zero()), ("on", json!(false)), ("count", json!(0))]);
    clear(c, Motor::NAME, &[("volts", zero()), ("current", zero()), ("speed", zero()), ("on", json!(false)), ("count", json!(0))]);
    clear(c, Switch::NAME, &[("current", zero()), ("seen", Value::Null)]);
    clear(c, Wire::NAME, &[("current", zero())]);
}

// ------------------------------------------------------------------------------------ API

mod api;
pub use api::register;

// ------------------------------------------------------------------------------------ plugin

/// The `power` plugin: `power.Port`, `power.Wire`, `power.Source`, `power.Load`, `power.Motor`,
/// `power.Switch`, `power.solve` (Tick 210) and the `power.*` methods.
pub struct PowerPlugin;

impl Plugin for PowerPlugin {
    fn name(&self) -> &'static str {
        "power"
    }
    fn build(&self, app: &mut App) {
        app.world
            .register::<Port>("On a dock.Socket entity: the circuit node {node} a wire docked in it joins.")
            .register::<Wire>("A cable of two plugs {a, b; current A}: each docked in a socket with a power.Port joins that port's node.")
            .register::<Source>(
                "A battery: {voltage V, resistance Ω, capacity C, charge C, node; volts, current A}. Drains by current × dt; its EMF falls as it empties (85 % at a tenth).",
            )
            .register::<Load>("A lamp, a heater: {resistance Ω, rated V, node; volts, current, on, count}. power_on / power_off at a tenth of rated.")
            .register::<Motor>(
                "On a motor pin: an electric motor {k V·s/rad, resistance Ω, rated V, throttle -1..1, idle hold|free, node; volts, current, speed, on, count}.",
            )
            .register::<Switch>("Joins nodes {a, b} while closed; {current, seen}: switched and a click when it flips.");
        app.world.insert_runtime(Cache::default());
        app.add_system(Stage::Tick, "power.solve", ORDER, solve);
        app.add_system(Stage::Tick, "power.book", BOOK_ORDER, book);
        api::register(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_emf_falls_as_it_drains() {
        assert_eq!(emf(9.0, 10.0, 10.0), 9.0);
        assert!((emf(9.0, 1.0, 10.0) - 9.0 * 0.85).abs() < 1e-12);
        assert!((emf(9.0, 5.5, 10.0) - 9.0 * 0.925).abs() < 1e-12);
        assert!((emf(9.0, 0.5, 10.0) - 9.0 * 0.425).abs() < 1e-12);
        assert_eq!(emf(9.0, 0.0, 10.0), 0.0);
    }

    #[test]
    fn components_refuse_what_they_cannot_be() {
        let n = Entity::from_bits(3);
        let src = Source { voltage: 9.0, resistance: 1.0, capacity: 10.0, charge: 10.0, node: n, volts: 0.0, current: 0.0 };
        assert!(src.check_invariants().is_ok());
        for bad in [
            Source { voltage: -1.0, ..src.clone() },
            Source { voltage: 2000.0, ..src.clone() },
            Source { resistance: 0.0, ..src.clone() },
            Source { resistance: f64::NAN, ..src.clone() },
            Source { capacity: 0.0, ..src.clone() },
            Source { charge: 11.0, ..src.clone() },
            Source { charge: -0.1, ..src.clone() },
            Source { current: f64::INFINITY, ..src.clone() },
        ] {
            assert!(bad.check_invariants().is_err(), "{bad:?}");
        }
        let m = Motor {
            k: 1.0,
            resistance: 10.0,
            rated: 9.0,
            throttle: 1.0,
            idle: Idle::Hold,
            node: n,
            volts: 0.0,
            current: 0.0,
            speed: 0.0,
            on: false,
            count: 0,
        };
        assert!(m.check_invariants().is_ok());
        for bad in [Motor { k: 0.0, ..m.clone() }, Motor { throttle: 1.5, ..m.clone() }, Motor { rated: 0.0, ..m.clone() }] {
            assert!(bad.check_invariants().is_err(), "{bad:?}");
        }
        assert!(Switch { a: n, b: n, closed: true, current: 0.0, seen: None }.check_invariants().is_err());
        assert!(Wire { a: n, b: n, current: 0.0 }.check_invariants().is_err());
    }

    #[test]
    fn a_motor_on_a_stiff_source_is_driven_at_its_no_load_speed_with_k2_over_r() {
        let n = Entity::from_bits(3);
        let m = Motor {
            k: 3.0,
            resistance: 135.0,
            rated: 9.0,
            throttle: 1.0,
            idle: Idle::Hold,
            node: n,
            volts: 0.0,
            current: 0.0,
            speed: 0.0,
            on: true,
            count: 0,
        };
        let own = MotorTerms { part: true, speed: 0.0, g: 1.0 / 135.0, j: 0.0 };
        // A battery of 9 V behind 1 Ω.
        let (g, j) = (1.0 + own.g, 9.0);
        match drive_for(&m, &own, g, j, true, true) {
            Drive::Run { target, gain } => {
                assert!((target - 3.0).abs() < 1e-6, "{target}");
                assert!((gain as f64 - 9.0 / 136.0).abs() < 1e-6, "{gain}");
            }
            d => panic!("{d:?}"),
        }
        assert_eq!(drive_for(&m, &own, g, j, false, true), Drive::Brake, "hold: unpowered by its battery it brakes");
        assert_eq!(drive_for(&Motor { throttle: 0.0, ..m.clone() }, &own, g, j, true, true), Drive::Brake);
        assert_eq!(drive_for(&Motor { idle: Idle::Free, throttle: 0.0, ..m.clone() }, &own, g, j, true, true), Drive::Free);
        assert_eq!(drive_for(&m, &own, own.g, 0.0, true, false), Drive::Brake, "nothing else on its net");
    }

    /// Held (idle hold), on a net of a lamp only (no source): nothing powers it, but it is not
    /// held: turned, it is a generator braked by what it lights (k² / (R + R_lamp) N·m·s
    /// towards 0). A lamp of 90 Ω.
    #[test]
    fn a_held_motor_on_a_net_without_a_source_turns_as_a_generator() {
        let n = Entity::from_bits(3);
        let m = Motor {
            k: 1.5,
            resistance: 3374.0,
            rated: 9.0,
            throttle: 1.0,
            idle: Idle::Hold,
            node: n,
            volts: 0.0,
            current: 0.0,
            speed: 0.0,
            on: false,
            count: 0,
        };
        let own = MotorTerms { part: true, speed: 2.0, g: 1.0 / 3374.0, j: 1.5 * 2.0 / 3374.0 };
        let (g, j) = (own.g + 1.0 / 90.0, own.j);
        match drive_for(&m, &own, g, j, false, false) {
            Drive::Run { target, gain } => {
                assert_eq!(target, 0.0);
                assert!((gain as f64 - 2.25 / 3464.0).abs() < 1e-9, "{gain}");
            }
            d => panic!("a generator, not a brake: {d:?}"),
        }
    }
}
