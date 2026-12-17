//! The editor: hand and stasis modes, selection, free moves, spawning and the run controls
//! (docs/systems/editor.md).
//!
//! - **Hand mode**: the simulation runs and the players' hands build ([`crate::hand`]).
//! - **Stasis mode**: the simulation is paused (`sim.paused`): nothing moves by itself, and any
//!   part, pin or tool item can be moved, turned, put on another layer, duplicated or deleted.
//!   A move takes along everything joined to what moves (screws, welds, rope links, pins and the
//!   parts locked on them) and is checked against bounding boxes only ([`Check::Boxes`]): it may
//!   not push a box deeper into another box of its layer.
//! - **Start** (`editor.start`) remembers the world (the checkpoint) and runs it; **Reset**
//!   (`editor.reset`) puts the checkpoint back, in stasis. Starting again after a pause keeps the
//!   checkpoint unless something was edited in between.
//!
//! In stasis the editor has the scene's mouse and keys ([`gv_engine::ui_input::claim_scene`]):
//! in the Select edit mode the left button picks and drags, the wheel and R / T turn, Q / E
//! change layer, D duplicates, Delete deletes, Escape lets go, Space starts. V / A / M / F / B /
//! S / G / C pick the edit modes (select, axle, motor, fix, bolt, slide, spring, rope:
//! [`crate::modes`]); Ctrl/Cmd+Z undoes an edit and Ctrl/Cmd+Shift+Z (or Ctrl+Y) redoes it. In
//! hand mode Space pauses and the game has the rest.
//!
//! The editor is host state (selection, edit mode, checkpoint, drag, undo history): never saved or
//! hashed. It edits the world as API calls do, between ticks, with the same component writes
//! every time.
use crate::build::{
    self, BOUNDS, Fastener, FastenerKind, LAYER_SPACING, MAX_LAYER, MIN_LAYER, PIN_RADIUS, Part, layer_z, to_local, to_world,
};
use crate::connect::{self, Cable, RopePoint};
use crate::hand::TURN_STEP;
use crate::machine::whole;
use crate::modes::{self, Aim, Mode};
use gv_core::{ApiError, App, Deserialize, Entity, JsonSchema, Plugin, Serialize, Stage, Transform2D, Value, World, json, spec};
use gv_engine::input::InputView;
use gv_engine::ui_input::{claim_scene, take_scene_events};
use gv_engine::view::{active_camera_view, sane_aspect};
use gv_physics::layers;
use gv_physics::{BodyKind, Collider, DepthLayer, PhysicsState, RigidBody, Shape, sync_world};
use gv_platform::{InputEvent, MouseButton, TouchPhase};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

mod readout;
pub use readout::{COMPONENTS, MAX_ATTACHED, READS, Read, Readouts};

/// A move may not push a body's box (or shape) deeper into another's than this (m), or deeper
/// than it already is: parts resting on each other sink a fraction of a millimetre.
pub const OVERLAP_TOLERANCE: f32 = 0.0005;
/// Halvings a sliding move takes to find how far it gets.
pub const SLIDE_STEPS: u32 = 12;
/// A sliding move (a drag) is checked along its way at least this often (m and rad), so it
/// stops at a thin part instead of jumping over it; at most [`MAX_SLIDE_SAMPLES`] times.
pub const SLIDE_SAMPLE: f32 = 0.0015;
pub const SLIDE_SAMPLE_TURN: f32 = 0.05;
pub const MAX_SLIDE_SAMPLES: usize = 512;
/// A pin is picked within this distance of the pointer (m).
pub const PIN_PICK: f32 = 0.005;
/// Rings of spots `editor.spawn` tries around the place asked for.
pub const SPAWN_RINGS: u32 = 24;
/// Bodies one move takes along at most.
pub const MAX_SET: usize = build::MAX_SET;
/// Edits the editor can undo.
pub const HISTORY_MAX: usize = 64;
/// In stasis the world is looked at for an edit to remember at most this many frames apart.
pub const HISTORY_EVERY: u32 = 6;

/// What a move in stasis is checked against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    /// Bounding boxes turned with their bodies (coarse: two meshing gears' boxes overlap).
    #[default]
    Boxes,
    /// The colliders' shapes (what the physics sees).
    Shapes,
    /// Nothing but the workshop's bounds.
    None,
}

struct Checkpoint {
    bytes: Rc<Vec<u8>>,
    tick: u64,
}

/// A world state the editor can go back to: its hash and snapshot.
type Saved = (u64, Rc<Vec<u8>>);

/// Undo and redo in stasis: whole-world snapshots, one per edit (an edit is whatever changed the
/// world between two looks, [`HISTORY_EVERY`] frames apart; a drag is one edit).
#[derive(Default)]
struct History {
    undo: Vec<Saved>,
    redo: Vec<Saved>,
    /// The world as last looked at in stasis.
    base: Option<Saved>,
    frames: u32,
}

#[derive(Clone)]
struct Drag {
    root: Entity,
    /// It drags the selected machine: `offset` is its pivot minus the grabbed point.
    machine: bool,
    /// The plane the pointer moves the root on.
    layer: i32,
    /// Root position minus the grabbed point.
    offset: [f32; 2],
}

/// Host state of the editor (runtime; never saved).
#[derive(Default)]
pub struct Editor {
    /// The selected part, pin or fastener.
    pub selected: Option<Entity>,
    /// The selection is the machine of the selected part (a second click on it, or
    /// `editor.select {machine: true}`): a move, turn, layer change, duplicate or delete acts on
    /// the whole machine (docs/systems/machine.md, "A machine as a whole").
    pub machine: bool,
    pub check: Check,
    /// The layer `editor.spawn` uses when it is not given one.
    pub layer: i32,
    /// Outcome of the last edit ("moved 3 bodies", "blocked by 9v0"). It goes away once the
    /// simulation has run [`NOTE_TICKS`] past it.
    pub note: String,
    /// The note when it was last seen, and the tick it was first seen at.
    note_seen: String,
    note_tick: u64,
    /// What the last move was blocked by (drawn red).
    pub blocked: Vec<Entity>,
    checkpoint: Option<Checkpoint>,
    /// State hash when the simulation last paused: Start keeps the checkpoint when it is unchanged.
    paused_hash: Option<u64>,
    was_paused: Option<bool>,
    drag: Option<Drag>,
    /// Normalized screen position of the pointer over the scene.
    pointer: Option<[f32; 2]>,
    /// A new project's scene placeholders are made into parts while in stasis.
    pub(crate) expand_kits: bool,
    /// The edit mode: what a click on the scene does in stasis.
    pub mode: Mode,
    /// The force (N) what Fix, Bolt, Slide and Spring make breaks at (`editor.mode
    /// {strength}`); None: it never breaks.
    pub strength: Option<f32>,
    /// The points laid so far by a mode of two clicks or more (Slide, Spring, Rope).
    points: Vec<RopePoint>,
    /// What the pointer is over, for the edit mode.
    hover: Option<Aim>,
    history: History,
    /// The last `joint_broke` of each part, pin and connector it named (`joint`, `a`, `b`),
    /// whatever was selected then: `editor.state`'s `broke` is the selection's, so a part
    /// selected after its weld broke still says why. At most [`MAX_BREAKS`], the oldest go.
    breaks: BTreeMap<Entity, Broke>,
    /// The limits the last read-outs showed, by connector (a broken connector is gone, and its
    /// note compares the load with them).
    limits: BTreeMap<Entity, Value>,
}

/// A break the inspector tells of: what `joint_broke` said, when, and the limits the
/// inspector last showed for the connector.
#[derive(Clone)]
struct Broke {
    tick: u64,
    data: Value,
    limits: Value,
}

/// The most breaks the editor keeps for `editor.state`'s `broke` (each under the entities its
/// signal names): past it, the oldest are forgotten.
pub const MAX_BREAKS: usize = 256;

fn editor(app: &App) -> std::cell::RefMut<'_, Editor> {
    app.world.runtime_mut::<Editor>().expect("the editor plugin inserts its state")
}

/// The points laid so far (a slide's or a spring's first click, a rope's points).
pub(crate) fn laid_points(app: &App) -> Vec<RopePoint> {
    editor(app).points.clone()
}
pub(crate) fn lay_point(app: &App, p: RopePoint) {
    editor(app).points.push(p);
}
pub(crate) fn clear_laid_points(app: &App) {
    editor(app).points.clear();
}

/// Pick an edit mode (the points laid are dropped).
fn set_mode(app: &App, m: Mode) {
    let mut ed = editor(app);
    ed.mode = m;
    ed.points.clear();
    ed.drag = None;
    ed.note = m.how().to_string();
}

pub fn stasis(app: &App) -> bool {
    app.control.paused
}

fn mode_name(app: &App) -> &'static str {
    if stasis(app) { "stasis" } else { "hand" }
}

// ------------------------------------------------------------------------------------ what is what

/// What an entity is to the editor: "part", "tool" (a body a hand works: `tool.Tool`, the
/// torch, the screwdriver), "item" (an anchor or a motor item, used up where a hand uses it),
/// "pin", a fastener by its kind ("screw", "weld", "bolt", "slide", "spring", "dock"), "rope"
/// or None (not editable: hands, the bench, rope links).
pub fn what(world: &World, e: Entity) -> Option<&'static str> {
    if world.has::<Cable>(e) {
        return Some("rope");
    }
    if world.has::<Part>(e) {
        return Some(if build::is_tool(world, e) {
            "item"
        } else if world.has::<crate::tool::Tool>(e) {
            "tool"
        } else {
            "part"
        });
    }
    if world.has::<build::Anchor>(e) {
        return Some("pin");
    }
    match world.get::<Fastener>(e).map(|f| f.kind) {
        Some(FastenerKind::Link) | None => None,
        Some(k) => Some(k.name()),
    }
}

/// How a part is held by a fastener of `kind`, as the inspector says it ("Welded to 9v0").
fn held_how(kind: FastenerKind) -> &'static str {
    match kind {
        FastenerKind::Screw => "Screwed",
        FastenerKind::Weld => "Welded",
        FastenerKind::Bolt => "Bolted",
        FastenerKind::Slide => "On a slide",
        FastenerKind::Spring => "On a spring",
        FastenerKind::Dock => "Docked",
        FastenerKind::Link => "Linked",
    }
}

fn layer_of(world: &World, e: Entity) -> Option<i32> {
    if let Some(a) = world.get::<build::Anchor>(e) {
        return Some(a.layer);
    }
    world.get::<DepthLayer>(e).map(|l| l.index)
}

/// The JSON the editor reports for an entity.
pub fn describe(world: &World, e: Entity) -> Value {
    let t = build::pose(world, e).unwrap_or_default();
    let mut v = json!({
        "entity": e,
        "what": what(world, e),
        "layer": layer_of(world, e),
        "pos": t.pos,
        "rot": t.rot,
        "deg": t.rot.to_degrees(),
        "name": world.get::<gv_core::Name>(e).map(|n| n.0.clone()),
    });
    if let Some(p) = world.get::<Part>(e) {
        v["kind"] = json!(p.kind);
    }
    if let Some(a) = world.get::<build::Anchor>(e) {
        v["host"] = json!(a.host);
        v["motor"] = json!(a.motor);
        v["locked"] = json!(a.lock.as_ref().map(|l| l.part));
        v["axles"] = json!([axle_json(world, e, &a)]);
    }
    if world.has::<Part>(e) {
        let axles: Vec<Value> = build::anchors(world)
            .into_iter()
            .filter(|(_, a)| a.lock.is_some_and(|l| l.part == e))
            .map(|(p, a)| axle_json(world, p, &a))
            .collect();
        // By entity: the order of the store changes when another fixing is deleted, and the
        // inspector's rows must not jump.
        let mut held: Vec<_> =
            build::fasteners(world).into_iter().filter(|(_, k, a, b)| *k != FastenerKind::Link && (*a == e || *b == e)).collect();
        held.sort_unstable_by_key(|(j, ..)| *j);
        let fixed: Vec<Value> = held
            .into_iter()
            .map(|(j, k, a, b)| {
                // A slide or a spring to the board: its other end is a point made for it.
                let to = if a == e { b } else { a };
                let board = build::is_board_point(world, to);
                // What it holds to, as a player reads it: its kind ("block"), else its name ("bench").
                let to_kind = (!board)
                    .then(|| world.get::<Part>(to).map(|p| p.kind.clone()).or_else(|| world.get::<gv_core::Name>(to).map(|n| n.0.clone())))
                    .flatten();
                json!({"entity": j, "kind": k.name(), "how": held_how(k), "to": if board { json!("the board") } else { json!(to) }, "to_kind": to_kind})
            })
            .collect();
        v["axles"] = json!(axles);
        v["fixed"] = json!(fixed);
        v["ropes"] = json!(connect::ropes_on(world, e).into_iter().map(|(r, _)| r).collect::<Vec<_>>());
    }
    if let Some(f) = world.get::<Fastener>(e)
        && let Some(j) = world.get::<gv_physics::Joint>(e)
    {
        // A fastener: what it joins, and what a slide or a spring is set to.
        v["kind"] = json!(f.kind.name());
        v["bodies"] = json!([j.a, j.b]);
        match &j.kind {
            gv_physics::JointKind::Prismatic { limits, motor, .. } => {
                v["travel"] = json!(limits);
                v["sprung"] = json!(motor.as_ref().map(|m| json!({"stiffness": m.stiffness, "damping": m.damping, "rest": m.target_pos})));
            }
            gv_physics::JointKind::Spring { rest_length, stiffness, damping, .. } => {
                v["rest_length"] = json!(rest_length);
                v["stiffness"] = json!(stiffness);
                v["damping"] = json!(damping);
            }
            _ => {}
        }
    }
    if let Some(c) = world.get::<Cable>(e) {
        let j = connect::cable_json(world, e, &c);
        for k in ["ties", "length", "hang", "drum", "drum_part", "layer"] {
            v[k] = j[k].clone();
        }
    }
    v
}

/// A pin as the inspector shows it: what turns on it, on what, and its drive.
fn axle_json(world: &World, pin: Entity, a: &build::Anchor) -> Value {
    json!({"pin": pin, "part": a.lock.map(|l| l.part), "host": a.host, "pos": build::pin_pos(world, a), "motor": a.motor, "power": crate::power::pin_json(world, pin)})
}

/// Everything that moves with `root` in stasis: the bodies and the pins of its `tied` set
/// ([`build::connected_set`]: what is fastened to it, hinges both ways, ropes, docks and the
/// hands that hold any of it), sorted; and whether the set was cut at [`MAX_SET`]. A fastener
/// or a rope is alone: it goes where its bodies go.
pub fn moving_set(world: &World, root: Entity) -> (Vec<Entity>, bool) {
    if world.has::<Fastener>(root) || world.has::<Cable>(root) {
        return (vec![root], false);
    }
    let set = build::connected_set(world, root, build::Rule::Tied);
    (set.bodies_and_pins(world), set.cut)
}

/// The refusal of a move whose set was cut: nothing is moved in part.
fn too_many(root: Entity) -> ApiError {
    ApiError::bad_state(format!("more than {MAX_SET} bodies or connectors are joined to {root}: too many to move as one"))
        .hint("take some of them apart first (editor.delete a fixing or an axle): joint.connected {rule: \"tied\"} lists what is joined")
}

// ------------------------------------------------------------------------------------ moving

/// One thing a move puts somewhere else.
pub(crate) struct Mover {
    pub(crate) e: Entity,
    pub(crate) from: Transform2D,
    /// Its depth layer, when it has a collider to check.
    pub(crate) check_on: Option<i32>,
    /// A pin fixed to the world: its `local` is its world position.
    pub(crate) world_pin: bool,
}

/// Where `from` goes when the root goes from `r0` to `r`.
pub(crate) fn carried(r0: &Transform2D, r: &Transform2D, from: &Transform2D) -> Transform2D {
    let rel = to_local(r0, from.pos);
    Transform2D { pos: to_world(r, rel), rot: from.rot + (r.rot - r0.rot) }
}

fn lerp(a: &Transform2D, b: &Transform2D, t: f32) -> Transform2D {
    Transform2D { pos: [a.pos[0] + (b.pos[0] - a.pos[0]) * t, a.pos[1] + (b.pos[1] - a.pos[1]) * t], rot: a.rot + (b.rot - a.rot) * t }
}

/// What moves with `root`, or why it cannot move.
fn movers(world: &World, root: Entity) -> Result<Vec<Mover>, ApiError> {
    let (set, cut) = moving_set(world, root);
    if cut {
        return Err(too_many(root));
    }
    let mut out = Vec::new();
    for e in set {
        let anchor = world.get::<build::Anchor>(e).map(|a| a.host);
        if let Some(Some(_)) = anchor {
            continue; // a pin on a body goes where its body goes
        }
        let Some(from) = build::pose(world, e) else { continue };
        // A point of the board made for a slide or a spring goes along, as a pin of the board
        // does: it is where its connector holds, not something that stands in the room.
        let fixed = world.get::<RigidBody>(e).is_some_and(|rb| rb.kind == BodyKind::Fixed) && !build::is_board_point(world, e);
        if fixed && anchor.is_none() {
            let name = world.get::<gv_core::Name>(e).map_or_else(|| e.to_string(), |n| format!("{} {e}", n.0));
            return Err(ApiError::bad_state(format!("it is joined to {name}, which is fixed"))
                .hint("delete the connector that holds it there (editor.delete: a screw, weld, bolt, slide or spring), then move it")
                .with("fixed", json!(e)));
        }
        let check_on = world.has::<Collider>(e).then(|| world.get::<DepthLayer>(e).map(|l| l.index)).flatten();
        out.push(Mover { e, from, check_on, world_pin: anchor.is_some() });
    }
    Ok(out)
}

/// Something a mover overlaps: how deep, as checked (boxes or shapes), how deep their shapes
/// are inside each other, and how much of their bounding outlines they share (which keeps
/// growing on the way in after a depth stops growing: a bar going into a wheel).
#[derive(Clone, Copy, Debug)]
struct Hit {
    other: Entity,
    depth: f32,
    shape: f32,
    area: f32,
}

/// What a move of the set `set` can run into, for the many checks of one edit (each of its
/// bodies at each sample of the way): the boxes of the world's bodies where they are, on a grid
/// ([`layers::Boxes`]), so a check costs what is near the body, not the world. The set's own
/// bodies are left out (they move along, and [`fits`] never counts them).
struct Near<'a> {
    boxes: layers::Boxes,
    set: &'a BTreeSet<Entity>,
}

impl<'a> Near<'a> {
    fn new(st: &PhysicsState, set: &'a BTreeSet<Entity>) -> Near<'a> {
        let mut boxes = layers::Boxes::new(st);
        for e in set {
            boxes.leave_out(*e);
        }
        Near { boxes, set }
    }

    /// The bodies not of the set whose box comes near `e`'s at `at`: every one it could be
    /// inside (a box, or an outline, lies within its collider's box; the margin covers rounding).
    fn around(&self, st: &PhysicsState, e: Entity, at: &Transform2D) -> Vec<Entity> {
        self.boxes.near(st, e, Some(at), OVERLAP_TOLERANCE)
    }
}

/// What `e` at `at` on `layer` is inside, with how deep: among the bodies `near` gives (none of
/// its set), or every body of the world without it.
fn blockers(st: &PhysicsState, check: Check, e: Entity, at: &Transform2D, layer: i32, near: Option<&Near>) -> Vec<Hit> {
    let among = near.map(|n| n.around(st, e, at));
    let hits = match check {
        Check::Boxes => match &among {
            Some(a) => layers::box_blocker_depths_among(st, e, Some(at), layer, 0.0, a),
            None => layers::box_blocker_depths_at(st, e, Some(at), layer, 0.0),
        }
        .into_iter()
        .map(|(other, depth)| (other, depth, layers::overlap_depth_at(st, e, Some(at), other)))
        .collect(),
        Check::Shapes => match &among {
            Some(a) => layers::blocker_depths_among(st, e, Some(at), layer, 0.0, a),
            None => layers::blocker_depths_at(st, e, Some(at), layer, 0.0),
        }
        .into_iter()
        .map(|(other, depth)| (other, depth, depth))
        .collect(),
        Check::None => Vec::new(),
    };
    if hits.is_empty() {
        return Vec::new();
    }
    let mine = layers::box_outline_at(st, e, Some(at));
    hits.into_iter()
        .map(|(other, depth, shape)| {
            let area = match (&mine, layers::box_outline_at(st, other, None)) {
                (Some(a), Some(b)) => layers::box_overlap_area(a, &b),
                _ => 0.0,
            };
            Hit { other, depth, shape, area }
        })
        .collect()
}

/// Whether a mover at its new pose goes further into `hit` than it was (`before`). A new
/// overlap deeper than the tolerance blocks. Where they overlapped already (meshing gears'
/// boxes, a bar across a wheel) the shapes decide: moving out, along or turning is fine until
/// the shapes meet; shapes already inside each other may only come apart (their depth stops
/// growing early, so the outlines' shared area must not grow either).
fn deeper(hit: &Hit, before: &[Hit]) -> bool {
    if hit.depth <= OVERLAP_TOLERANCE {
        return false;
    }
    match before.iter().find(|b| b.other == hit.other) {
        Some(was) if was.depth > OVERLAP_TOLERANCE => {
            if was.shape > OVERLAP_TOLERANCE {
                hit.shape > was.shape + 1e-5 || hit.area > was.area * (1.0 + 1e-6) + 1e-9
            } else {
                hit.shape > OVERLAP_TOLERANCE
            }
        }
        _ => true,
    }
}

/// Whether the movers fit at the root pose `r` (from `r0`): inside the workshop and no box (or
/// shape) pushed further into one that does not move. Err = what is in the way.
fn fits(
    app: &App,
    ms: &[Mover],
    near: &Near,
    now: &[Vec<Hit>],
    r0: &Transform2D,
    r: &Transform2D,
    check: Check,
) -> Result<(), Vec<Entity>> {
    let st = app.world.resource::<PhysicsState>();
    let mut blocked = BTreeSet::new();
    for (m, before) in ms.iter().zip(now) {
        let to = carried(r0, r, &m.from);
        if !(build::inside(to.pos) && to.rot.is_finite()) {
            blocked.insert(m.e);
            continue;
        }
        let Some(layer) = m.check_on else { continue };
        for hit in blockers(&st, check, m.e, &to, layer, Some(near)) {
            if !near.set.contains(&hit.other) && deeper(&hit, before) {
                blocked.insert(hit.other);
            }
        }
    }
    if blocked.is_empty() { Ok(()) } else { Err(blocked.into_iter().collect()) }
}

/// How far along the way from `r0` to `to` the movers get (0..1) before something is in the
/// way, and what. The way is checked every [`SLIDE_SAMPLE`] (and [`SLIDE_SAMPLE_TURN`]), then
/// the last step is halved [`SLIDE_STEPS`] times.
fn slide_along(
    app: &App,
    ms: &[Mover],
    near: &Near,
    now: &[Vec<Hit>],
    r0: &Transform2D,
    to: &Transform2D,
    check: Check,
) -> (f32, Vec<Entity>) {
    let way = build::dist(r0.pos, to.pos) / SLIDE_SAMPLE;
    let turn = (to.rot - r0.rot).abs() / SLIDE_SAMPLE_TURN;
    let n = (way.max(turn).ceil() as usize).clamp(1, MAX_SLIDE_SAMPLES);
    let mut lo = 0.0f32;
    for i in 1..=n {
        let t = i as f32 / n as f32;
        if let Err(b) = fits(app, ms, near, now, r0, &lerp(r0, to, t), check) {
            let mut hi = t;
            for _ in 0..SLIDE_STEPS {
                let mid = (lo + hi) * 0.5;
                if fits(app, ms, near, now, r0, &lerp(r0, to, mid), check).is_ok() { lo = mid } else { hi = mid }
            }
            return (lo, b);
        }
        lo = t;
    }
    (1.0, Vec::new())
}

/// The outcome of [`move_root`].
#[derive(Serialize, Debug)]
pub struct Moved {
    /// The entity asked for.
    pub entity: Entity,
    /// Everything that moved with it.
    pub moved: Vec<Entity>,
    /// How much of the way it went (1 = all; less when a sliding move stopped at something).
    pub fraction: f32,
    pub pos: [f32; 2],
    pub rot: f32,
    /// What stopped it (or the bodies that would leave the workshop).
    pub blocked_by: Vec<Entity>,
}

/// Move `root` (with everything joined to it) to pose `to`, checked with `check`. Without
/// `slide` it is put there if it fits there (a placement: what lies between does not matter);
/// with `slide` it goes along the way and stops at the first thing in it (a drag). Stasis only.
pub fn move_root(app: &mut App, root: Entity, to: Transform2D, check: Check, slide: bool) -> Result<Moved, ApiError> {
    if !stasis(app) {
        return Err(ApiError::bad_state("editor.move works in stasis (the simulation paused)")
            .hint("editor.pause first; in hand mode the hands move things"));
    }
    if what(&app.world, root).is_none() {
        return Err(ApiError::bad_state(format!("{root} is not a part, tool, item or pin"))
            .hint("editor.state lists the selection; build.state lists parts and pins"));
    }
    if !(to.pos[0].is_finite() && to.pos[1].is_finite() && to.rot.is_finite()) {
        return Err(ApiError::invalid("editor.move: the pose must be finite").hint("pos in metres, rot in radians"));
    }
    if !build::inside(to.pos) {
        return Err(ApiError::invalid(format!("editor.move: {:?} is outside the workshop (|x|, |y| <= {BOUNDS} m)", to.pos))
            .hint("parts that leave the workshop are removed"));
    }
    if app.world.has::<Fastener>(root) {
        return Err(ApiError::bad_state(format!(
            "{root} is a {}: it goes where its bodies go",
            what(&app.world, root).unwrap_or("fastener")
        ))
        .hint("move one of the bodies it joins"));
    }
    if app.world.has::<Cable>(root) {
        return Err(ApiError::bad_state(format!("{root} is a rope: it goes where what it ties goes"))
            .hint("move a part it is tied to; build.cable makes it longer or shorter"));
    }
    sync_world(&mut app.world);
    let r0 = build::pose(&app.world, root).ok_or_else(|| ApiError::bad_state(format!("{root} has no pose")).hint("pick another entity"))?;
    let ms = movers(&app.world, root)?;
    let set: BTreeSet<Entity> = moving_set(&app.world, root).0.into_iter().collect();
    let (t, blocked_by) = match way(app, &ms, &set, &r0, &to, check, slide) {
        Ok(w) => w,
        Err(b) => {
            return Err(ApiError::bad_state(format!("editor.move: {} in the way", names(&app.world, &b)))
                .hint("move what is in the way, go around it, pass slide: true to go as far as it fits, or check: \"shapes\" (meshing gears' boxes overlap)")
                .with("blocked_by", json!(b)));
        }
    };
    let r = lerp(&r0, &to, t);
    let mut out = Moved { entity: root, moved: Vec::new(), fraction: t, pos: r.pos, rot: r.rot, blocked_by };
    if t > 0.0 {
        out.moved = put(app, &ms, &r0, &r);
        settle(app, &out.moved);
    }
    Ok(out)
}

/// How far `ms` get when the root goes from `r0` towards `to` (`set`: everything that moves,
/// which blocks none of them): with `slide`, the fraction of the way before something is in it
/// and what; without, all of it or Err(what is in the way at `to`).
pub(crate) fn way(
    app: &App,
    ms: &[Mover],
    set: &BTreeSet<Entity>,
    r0: &Transform2D,
    to: &Transform2D,
    check: Check,
    slide: bool,
) -> Result<(f32, Vec<Entity>), Vec<Entity>> {
    // Built once for every check of the edit (the world does not move during it).
    let (near, now) = {
        let st = app.world.resource::<PhysicsState>();
        let near = Near::new(&st, set);
        let now: Vec<Vec<Hit>> =
            ms.iter().map(|m| m.check_on.map(|l| blockers(&st, check, m.e, &m.from, l, Some(&near))).unwrap_or_default()).collect();
        (near, now)
    };
    if slide {
        Ok(slide_along(app, ms, &near, &now, r0, to, check))
    } else {
        fits(app, ms, &near, &now, r0, to, check).map(|()| (1.0, Vec::new()))
    }
}

/// Put `ms` where the root going from `r0` to `r` takes them (a pin of the board keeps its
/// `local` there too). What was put, in order.
pub(crate) fn put(app: &mut App, ms: &[Mover], r0: &Transform2D, r: &Transform2D) -> Vec<Entity> {
    let mut moved = Vec::with_capacity(ms.len());
    for m in ms {
        let p = carried(r0, r, &m.from);
        if let Some(mut tf) = app.world.get_mut::<Transform2D>(m.e) {
            *tf = p;
        }
        if m.world_pin
            && let Some(mut a) = app.world.get_mut::<build::Anchor>(m.e)
        {
            a.local = p.pos;
        }
        moved.push(m.e);
    }
    moved
}

/// A pose `t` of the way from `a` to `b`.
pub(crate) fn along(a: &Transform2D, b: &Transform2D, t: f32) -> Transform2D {
    lerp(a, b, t)
}

/// After an edit: every body is what its `body.Body` says (in stasis no tick applies what was
/// written raw), pins and fastener marks follow their bodies, the moved bodies stand still, and
/// the physics world has it all.
pub(crate) fn settle(app: &mut App, moved: &[Entity]) {
    crate::body::apply_all(app);
    connect::pay_out(app);
    build::follow(app);
    sync_world(&mut app.world);
    for e in moved {
        if build::is_dynamic(&app.world, *e) {
            let _ = app.call("physics.set_velocity", json!({"entity": e, "linvel": [0.0, 0.0], "angvel": 0.0}));
        }
    }
    sync_world(&mut app.world);
}

fn names(world: &World, es: &[Entity]) -> String {
    let n: Vec<String> = es
        .iter()
        .take(4)
        .map(|e| match (world.get::<Part>(*e).map(|p| p.kind.clone()), world.get::<gv_core::Name>(*e).map(|n| n.0.clone())) {
            (Some(k), _) => format!("{k} {e}"),
            (None, Some(n)) => format!("{n} {e}"),
            _ => e.to_string(),
        })
        .collect();
    let more = es.len().saturating_sub(4);
    if more > 0 { format!("{} and {more} more", n.join(", ")) } else { n.join(", ") }
}

// ------------------------------------------------------------------------------------ picking

/// The aspect ratio of the scene's view (framebuffer width / height).
pub fn aspect(app: &App) -> f32 {
    let v = app.world.runtime::<InputView>().map_or([1280.0, 720.0], |v| v.viewport);
    sane_aspect(v[0] / v[1])
}

/// The point of layer `layer`'s plane under the normalized screen position.
pub fn screen_to_layer(world: &World, screen: [f32; 2], aspect: f32, layer: i32) -> Option<[f32; 2]> {
    let (_, view) = active_camera_view(world)?;
    let p = view.screen_to_plane_z(screen, aspect, layer_z(layer));
    (p[0].is_finite() && p[1].is_finite()).then_some(p)
}

/// Is normalized screen position `s` on the screen ([0, 1] both ways)?
fn on_screen(s: [f32; 2]) -> bool {
    s.iter().all(|x| (0.0..=1.0).contains(x))
}

/// Where world point `p` of layer `layer`'s plane appears: a normalized screen position
/// (0..1 inside the view, top-left origin).
pub fn layer_to_screen(world: &World, p: [f32; 2], aspect: f32, layer: i32) -> Option<[f32; 2]> {
    let (_, view) = active_camera_view(world)?;
    view.plane_to_screen_z(p, aspect, layer_z(layer)).filter(|s| s[0].is_finite() && s[1].is_finite())
}

/// The editable thing at world point `p` on `layer`: a pin of that layer within [`PIN_PICK`],
/// else a rope drawn on that layer within [`connect::ROPE_PICK`], else a part whose collider
/// holds the point.
pub fn pick_at(app: &mut App, p: [f32; 2], layer: i32) -> Option<Entity> {
    let pin = build::anchors(&app.world)
        .into_iter()
        .filter(|(_, a)| a.layer == layer)
        .filter_map(|(e, a)| build::pin_pos(&app.world, &a).map(|pp| (build::dist(pp, p), e)))
        .filter(|(d, _)| *d <= PIN_PICK)
        .min_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((_, e)) = pin {
        return Some(e);
    }
    if !(MIN_LAYER..=MAX_LAYER).contains(&layer) {
        return None;
    }
    if let Some(r) = connect::rope_at(&app.world, p, layer) {
        return Some(r);
    }
    build::near(app, p, 0.0002, layer, true, &[]).into_iter().map(|(e, _)| e).find(|e| what(&app.world, *e).is_some())
}

/// The topmost editable thing under the normalized screen position, with its layer and the
/// point of its layer's plane under the pointer.
pub fn pick_screen(app: &mut App, screen: [f32; 2]) -> Option<(Entity, i32, [f32; 2])> {
    let aspect = aspect(app);
    for layer in (MIN_LAYER..=MAX_LAYER + 1).rev() {
        let Some(p) = screen_to_layer(&app.world, screen, aspect, layer) else { continue };
        if let Some(e) = pick_at(app, p, layer) {
            return Some((e, layer, p));
        }
    }
    None
}

// ------------------------------------------------------------------------------------ edits

fn target(app: &App, entity: Option<Entity>, method: &str) -> Result<Entity, ApiError> {
    let e = entity.or(editor(app).selected).ok_or_else(|| {
        ApiError::invalid(format!("{method}: nothing is selected"))
            .hint("pass entity, or select one first (editor.select, a click in stasis)")
    })?;
    if !app.world.is_alive(e) {
        return Err(ApiError::not_found("entity", e).hint(format!("{method}: build.state lists parts and pins")));
    }
    Ok(e)
}

/// Whether an edit of `e` acts on the selected machine: the selection is a machine and `e` is
/// its selected part.
fn machine_selected(app: &App, e: Entity) -> bool {
    let ed = editor(app);
    ed.machine && ed.selected == Some(e)
}

/// The machine of `e` as the editor edits it (`machine.move` and the others take the same).
fn machine_of(app: &App, method: &str, e: Entity) -> Result<whole::Whole, ApiError> {
    whole::whole(app, method, e)
}

/// Move the selected machine of `e` (rigid, about its pivot) to `to`, checked with `check`;
/// stasis only, as [`move_root`].
fn move_machine(
    app: &mut App,
    e: Entity,
    to: impl FnOnce(&Transform2D) -> Transform2D,
    check: Check,
    slide: bool,
) -> Result<Moved, ApiError> {
    const M: &str = "editor.move";
    if !stasis(app) {
        return Err(ApiError::bad_state("editor.move works in stasis (the simulation paused)")
            .hint("editor.pause first; machine.move moves a machine in a running simulation"));
    }
    sync_world(&mut app.world);
    let w = machine_of(app, M, e)?;
    let to = to(&w.pivot);
    let m = whole::move_whole(app, M, &w, to, check, slide)?;
    settle(app, &m.moved);
    Ok(Moved { entity: e, moved: m.moved, fraction: m.fraction, pos: m.pos, rot: m.rot, blocked_by: m.blocked_by })
}

/// What the inspector shows of a selected machine, over the description of its selected part:
/// `what` "machine", its pivot's pose, its lowest layer, and `machine` {root, name, kind,
/// bodies, scripts, members, connectors, pivot_body}.
fn describe_machine(app: &App, e: Entity, d: &mut Value) {
    let Ok(w) = machine_of(app, "editor.state", e) else { return };
    let world = &app.world;
    let m = w.root.and_then(|r| world.get::<crate::machine::Machine>(r).map(|m| m.clone()));
    let (name, kind) = (m.as_ref().and_then(|m| m.name.clone()), m.as_ref().and_then(|m| m.kind.clone()));
    d["part"] = d["kind"].clone();
    d["what"] = json!("machine");
    d["kind"] = json!(name.clone().or(kind.clone()).unwrap_or_else(|| "machine".into()));
    d["pos"] = json!(w.pivot.pos);
    d["rot"] = json!(w.pivot.rot);
    d["deg"] = json!(w.pivot.rot.to_degrees());
    d["layer"] = json!(w.bodies.iter().filter_map(|b| layer_of(world, *b)).min());
    d["axles"] = json!([]);
    d["fixed"] = json!([]);
    d["ropes"] = json!([]);
    d["set"] = json!(w.bodies.len());
    d["machine"] = json!({
        "root": w.root, "name": name, "kind": kind, "bodies": w.bodies.len(), "scripts": w.scripts.len(),
        "members": w.bodies.len() + w.scripts.len(), "connectors": w.fasteners.len() + w.grounded.len() + w.pins.len(),
        "pivot_body": w.pivot_body,
    });
}

/// Places to try for a new `kind` near `near`: `near` itself, then rings around it.
fn spots(kind: &build::KindDef, near: [f32; 2]) -> Vec<[f32; 2]> {
    let step = kind.spread();
    let mut tries = vec![near];
    for ring in 1..=SPAWN_RINGS {
        let n = 6 * ring;
        for i in 0..n {
            let a = std::f32::consts::TAU * i as f32 / n as f32;
            tries.push([near[0] + ring as f32 * step * libm::cosf(a), near[1] + ring as f32 * step * libm::sinf(a)]);
        }
    }
    tries.retain(|p| build::inside(*p));
    tries
}

/// A free spot for a new `kind` near `near` on `layer` (its shape touches nothing there).
pub fn free_spot(app: &mut App, kind: &build::KindDef, near: [f32; 2], rot: f32, layer: i32) -> Option<[f32; 2]> {
    spots(kind, near).into_iter().find(|p| build::spawn_blockers(app, kind, *p, rot, layer).is_empty())
}

/// Move the just-spawned `es` (first = the part), spawned at `tries[0]`, to the first of `tries`
/// where the editor's check finds it clear too, so that it can be moved and turned at once (a
/// spot clear for its shape may be inside another's box). False when there is none.
fn clear_for_check(app: &mut App, kind: &build::KindDef, es: &[Entity], tries: &[[f32; 2]], rot: f32, layer: i32, check: Check) -> bool {
    let (Some(_), Some(&at)) = (es.first(), tries.first()) else { return false };
    if check == Check::None {
        return true;
    }
    // Every body spawned (a machine kind has several, each on its layer), where it would be.
    let bodies: Vec<(Entity, Transform2D, i32)> = es
        .iter()
        .filter(|x| app.world.has::<Collider>(**x))
        .filter_map(|x| Some((*x, build::pose(&app.world, *x)?, layer_of(&app.world, *x).unwrap_or(layer))))
        .collect();
    for p in tries {
        let d = [p[0] - at[0], p[1] - at[1]];
        let clear = {
            let st = app.world.resource::<PhysicsState>();
            bodies.iter().all(|(b, t, l)| {
                blockers(&st, check, *b, &Transform2D { pos: [t.pos[0] + d[0], t.pos[1] + d[1]], rot: t.rot }, *l, None)
                    .iter()
                    .all(|h| h.depth <= OVERLAP_TOLERANCE || es.contains(&h.other))
            })
        };
        if !clear || !build::spawn_blockers(app, kind, *p, rot, layer).iter().all(|b| es.contains(b)) {
            continue;
        }
        if d != [0.0, 0.0] {
            for x in es {
                if let Some(mut tf) = app.world.get_mut::<Transform2D>(*x) {
                    tf.pos = [tf.pos[0] + d[0], tf.pos[1] + d[1]];
                }
            }
            settle(app, es);
        }
        return true;
    }
    false
}

/// Where the view's centre is on `layer` (a spawn's default place).
fn view_centre(app: &App, layer: i32) -> [f32; 2] {
    screen_to_layer(&app.world, [0.5, 0.5], aspect(app), layer).filter(|p| build::inside(*p)).unwrap_or([0.0, 0.1])
}

/// Spawn a catalog `kind` at a free spot near `near` (default: the middle of the view) and
/// select it.
pub fn spawn_near(app: &mut App, kind_name: &str, layer: i32, near: Option<[f32; 2]>, rot: f32) -> Result<Value, ApiError> {
    let k = build::kind(app, "editor.spawn", kind_name)?;
    let k = &*k;
    if !(MIN_LAYER..=MAX_LAYER).contains(&layer) {
        return Err(ApiError::invalid(format!("editor.spawn: layer {layer} is outside {MIN_LAYER}..={MAX_LAYER}"))
            .hint("layer 0 is nearest the board"));
    }
    if !rot.is_finite() || near.is_some_and(|p| !(p[0].is_finite() && p[1].is_finite())) {
        return Err(ApiError::invalid("editor.spawn: near and rot must be finite").hint("near is [x, y] in metres"));
    }
    let near = near.unwrap_or_else(|| view_centre(app, layer));
    let tries = spots(k, near);
    let Some(first) = tries.iter().position(|p| build::spawn_blockers(app, k, *p, rot, layer).is_empty()) else {
        return Err(ApiError::bad_state(format!("editor.spawn: no room for a {kind_name} near {near:?} on layer {layer}"))
            .hint("try another layer or place, or delete something"));
    };
    let es = build::spawn(app, kind_name, tries[first], rot, layer, None, build::Room::Clear)?;
    sync_world(&mut app.world);
    let check = editor(app).check;
    let clear = clear_for_check(app, k, &es, &tries[first..], rot, layer, check);
    let at = build::pose(&app.world, es[0]).map_or(tries[first], |t| t.pos);
    let mut ed = editor(app);
    ed.selected = es.first().copied();
    // A machine kind is selected as the machine it is.
    ed.machine = k.machine.is_some();
    ed.note = if clear {
        format!("spawned {kind_name} {}", es[0])
    } else {
        format!("spawned {kind_name} {} (its box overlaps another's)", es[0])
    };
    Ok(json!({"entity": es[0], "entities": es, "kind": kind_name, "pos": at, "layer": layer, "box_clear": clear}))
}

fn start(app: &mut App) -> Result<Value, ApiError> {
    if !stasis(app) {
        return Ok(json!({"mode": "hand", "already": true}));
    }
    look_now(app);
    let h = app.state_hash();
    let keep = {
        let ed = editor(app);
        ed.checkpoint.is_some() && ed.paused_hash == Some(h)
    };
    if !keep {
        let bytes = app.snapshot().map_err(|e| ApiError::internal(format!("editor.start: snapshot failed: {e}")))?;
        editor(app).checkpoint = Some(Checkpoint { bytes: Rc::new(bytes), tick: app.world.tick });
    }
    app.control.paused = false;
    app.control.accumulator = 0.0;
    app.last_panic = None;
    let mut ed = editor(app);
    ed.drag = None;
    ed.points.clear();
    ed.hover = None;
    ed.was_paused = Some(false);
    ed.note = if keep { "running (from the same checkpoint)".into() } else { "running".into() };
    Ok(json!({"mode": "hand", "checkpoint_tick": ed.checkpoint.as_ref().map(|c| c.tick), "kept_checkpoint": keep}))
}

fn pause(app: &mut App) -> Value {
    if !stasis(app) {
        app.control.paused = true;
        let h = app.state_hash();
        let mut ed = editor(app);
        ed.paused_hash = Some(h);
        ed.was_paused = Some(true);
        ed.note = "stasis".into();
    }
    json!({"mode": "stasis", "tick": app.world.tick})
}

fn reset(app: &mut App) -> Result<Value, ApiError> {
    if app.running_stage().is_some() {
        return Err(
            ApiError::bad_state("editor.reset cannot run inside a stage").hint("call it between frames (the API and UI actions do)")
        );
    }
    let Some(bytes) = editor(app).checkpoint.as_ref().map(|c| c.bytes.clone()) else {
        return Err(ApiError::bad_state("editor.reset: nothing to go back to").hint("editor.start remembers the world before it runs"));
    };
    app.restore(&bytes).map_err(|e| ApiError::internal(format!("editor.reset: {e}")))?;
    app.control.paused = true;
    let h = app.state_hash();
    let tick = app.world.tick;
    let alive = |e: &Entity| app.world.is_alive(*e);
    let selected = editor(app).selected.filter(alive);
    let mut ed = editor(app);
    ed.selected = selected;
    ed.paused_hash = Some(h);
    ed.was_paused = Some(true);
    ed.drag = None;
    ed.blocked.clear();
    ed.points.clear();
    ed.history.base = None;
    ed.note = format!("reset to tick {tick}");
    Ok(json!({"mode": "stasis", "tick": tick}))
}

fn delete(app: &mut App, e: Entity) -> Result<Value, ApiError> {
    if machine_selected(app, e) {
        return delete_machine(app, e);
    }
    if what(&app.world, e).is_none() {
        return Err(ApiError::bad_state(format!(
            "editor.delete: {e} is not a part, a pin, a fastener (screw, weld, bolt, slide, spring) or a rope"
        ))
        .hint("entity.despawn removes anything else"));
    }
    let gone = build::delete(app, e);
    sync_world(&mut app.world);
    let mut ed = editor(app);
    if ed.selected.is_some_and(|s| gone.contains(&s) || s == e) {
        ed.selected = None;
        ed.machine = false;
    }
    ed.note = format!("deleted {}", gone.len().max(1));
    Ok(json!({"deleted": gone}))
}

/// Delete the selected machine (`machine.delete`): every body, the connectors between them, its
/// pins, root and scripts. The editor deletes at once, as it deletes a part (no tick runs in
/// stasis): what `machine.delete` marked is removed now, without signals.
fn delete_machine(app: &mut App, e: Entity) -> Result<Value, ApiError> {
    const M: &str = "editor.delete";
    let w = machine_of(app, M, e)?;
    let marked = whole::delete_whole(app, M, &w)?;
    let mut gone = Vec::new();
    for x in marked.bodies.iter().chain(&marked.with) {
        if app.world.is_alive(*x) {
            gone.extend(build::delete(app, *x));
        }
    }
    crate::hand::drop_lost_grips(app);
    sync_world(&mut app.world);
    gone.sort_unstable();
    gone.dedup();
    let mut ed = editor(app);
    ed.selected = None;
    ed.machine = false;
    ed.note = format!("deleted the machine: {} parts", w.bodies.len());
    Ok(json!({"deleted": gone, "machine": marked.root, "bodies": marked.bodies}))
}

fn change_layer(app: &mut App, e: Entity, delta: i32) -> Result<Value, ApiError> {
    if delta != 1 && delta != -1 {
        return Err(ApiError::invalid(format!("editor.layer: delta must be 1 or -1, got {delta}")).hint("call it once per layer"));
    }
    if machine_selected(app, e) {
        let w = machine_of(app, "editor.layer", e)?;
        let s = whole::shift_whole(app, "editor.layer", &w, delta)?;
        build::follow(app);
        sync_world(&mut app.world);
        editor(app).note = format!("machine on layers {}..={}", s.layers[0], s.layers[1]);
        return Ok(serde_json::to_value(s).unwrap_or(Value::Null));
    }
    if app.world.has::<Cable>(e) || app.world.has::<Fastener>(e) {
        return Err(ApiError::bad_state(format!("editor.layer: {e} is a rope or a fixing: it goes where what it joins goes"))
            .hint("move a part it joins to another layer"));
    }
    let root = match app.world.get::<build::Anchor>(e).map(|a| (a.host, a.lock.as_ref().map(|l| l.part))) {
        Some((Some(h), _)) => h,
        Some((None, Some(p))) => p,
        Some((None, None)) => {
            return Err(ApiError::bad_state(format!("editor.layer: pin {e} is fixed to the board with nothing on it"))
                .hint("delete it and put a new one where you want it"));
        }
        None => e,
    };
    let r = build::shift(app, root, delta, None).map_err(|r| {
        ApiError::bad_state(format!("editor.layer: {}", r.reason))
            .hint("move what is in the way first")
            .with("blocked_by", json!(r.blocked_by))
    })?;
    build::follow(app);
    sync_world(&mut app.world);
    editor(app).note = format!("layer {}", layer_of(&app.world, e).unwrap_or_default());
    Ok(serde_json::to_value(r).unwrap_or(Value::Null))
}

fn turn(app: &mut App, e: Entity, by: f32, slide: bool) -> Result<Moved, ApiError> {
    let check = editor(app).check;
    if machine_selected(app, e) {
        // A machine turns about its pivot.
        return move_machine(app, e, |p| Transform2D { pos: p.pos, rot: p.rot + by }, check, slide);
    }
    let t = build::pose(&app.world, e).unwrap_or_default();
    move_root(app, e, Transform2D { pos: t.pos, rot: t.rot + by }, check, slide)
}

fn duplicate(app: &mut App, e: Entity) -> Result<Value, ApiError> {
    if machine_selected(app, e) {
        return duplicate_machine(app, e);
    }
    let Some(kind) = app.world.get::<Part>(e).map(|p| p.kind.clone()) else {
        return Err(ApiError::bad_state(format!("editor.duplicate: {e} is not a part, tool or item"))
            .hint("pins and fasteners are made in the edit modes (editor.mode), with build.axle / build.fix or joint.make"));
    };
    let t = build::pose(&app.world, e).unwrap_or_default();
    let layer = layer_of(&app.world, e).unwrap_or(0);
    let k = build::kind(app, "editor.duplicate", &kind)?;
    let near = [t.pos[0] + k.spread() * 2.0, t.pos[1]];
    spawn_near(app, &kind, layer, Some(near), t.rot)
}

/// Another of the selected machine (`machine.copy`) beside it: to the right, the left, below or
/// above, a machine's width (or height) and a centimetre away, then twice and three times as
/// far; the copy is selected as a machine.
fn duplicate_machine(app: &mut App, e: Entity) -> Result<Value, ApiError> {
    const M: &str = "editor.duplicate";
    let w = machine_of(app, M, e)?;
    let [wx, hy] = whole::extent(app, &w);
    let mut last = None;
    for k in 1..=3 {
        let (dx, dy) = (k as f32 * (wx + 0.01), k as f32 * (hy + 0.01));
        for by in [[dx, 0.0], [-dx, 0.0], [0.0, -dy], [0.0, dy]] {
            let at = [w.pivot.pos[0] + by[0], w.pivot.pos[1] + by[1]];
            match whole::copy_whole(app, M, &w, at, 0.0, None) {
                Ok(c) => {
                    let mine = c.map.iter().find(|[o, _]| *o == e).map(|[_, c]| *c).or(c.bodies.first().copied());
                    let mut ed = editor(app);
                    ed.selected = mine;
                    ed.machine = true;
                    ed.note = format!("duplicated the machine: {} parts", c.bodies.len());
                    return Ok(serde_json::to_value(c).unwrap_or(Value::Null));
                }
                // No room there (or outside the workshop): the next place.
                Err(err) if err.data.get("blocked_by").is_some() || err.code == gv_core::codes::INVALID_PARAMS => last = Some(err),
                Err(err) => return Err(err),
            }
        }
    }
    Err(last
        .unwrap_or_else(|| ApiError::bad_state(format!("{M}: no room for a copy of the machine")))
        .hint("make room beside it, or copy it with machine.copy {entity, at | by, layer} where there is room"))
}

/// A new world (a project opened or started): no checkpoint, selection or drag of the old one.
pub(crate) fn forget(app: &App) {
    let mut ed = editor(app);
    ed.checkpoint = None;
    ed.paused_hash = None;
    ed.selected = None;
    ed.machine = false;
    ed.drag = None;
    ed.blocked.clear();
    ed.was_paused = Some(true);
    ed.note.clear();
    ed.points.clear();
    ed.hover = None;
    ed.history = History::default();
    ed.breaks.clear();
    ed.limits.clear();
}

// ------------------------------------------------------------------------------------ undo

fn push_saved(stack: &mut Vec<Saved>, s: Saved) {
    if stack.last().is_some_and(|top| top.0 == s.0) {
        return;
    }
    stack.push(s);
    if stack.len() > HISTORY_MAX {
        stack.remove(0);
    }
}

/// Frame system part: in stasis, remember the world before each edit. Leaving stasis remembers
/// the world as it was (undo after a run goes back to it, as Reset does).
fn track_history(app: &mut App, paused: bool) {
    if !paused {
        let mut ed = editor(app);
        if let Some(b) = ed.history.base.take() {
            push_saved(&mut ed.history.undo, b);
            ed.history.redo.clear();
        }
        return;
    }
    if editor(app).drag.is_some() || app.loading_total() > 0 {
        return;
    }
    {
        let mut ed = editor(app);
        ed.history.frames += 1;
        if ed.history.base.is_some() && ed.history.frames < HISTORY_EVERY {
            return;
        }
        ed.history.frames = 0;
    }
    let h = app.state_hash();
    let was = editor(app).history.base.as_ref().map(|b| b.0);
    if was == Some(h) {
        return;
    }
    let Ok(bytes) = app.snapshot() else { return };
    let mut ed = editor(app);
    if let Some(old) = ed.history.base.replace((h, Rc::new(bytes))) {
        push_saved(&mut ed.history.undo, old);
        ed.history.redo.clear();
    }
}

/// Remember an edit made since the last look at once (before an undo, or a start).
fn look_now(app: &mut App) {
    editor(app).history.frames = HISTORY_EVERY;
    track_history(app, true);
}

/// Go back one edit (or forward one with `redo`). Stasis only, between frames.
fn undo(app: &mut App, redo: bool) -> Result<Value, ApiError> {
    let m = if redo { "editor.redo" } else { "editor.undo" };
    if app.running_stage().is_some() {
        return Err(ApiError::bad_state(format!("{m} cannot run inside a stage")).hint("call it between frames (the API and keys do)"));
    }
    if !stasis(app) {
        return Err(ApiError::bad_state(format!("{m} works in stasis")).hint("editor.pause first"));
    }
    look_now(app);
    let h = app.state_hash();
    let target = {
        let mut ed = editor(app);
        let stack = if redo { &mut ed.history.redo } else { &mut ed.history.undo };
        let mut t = stack.pop();
        while t.as_ref().is_some_and(|s| s.0 == h) {
            t = stack.pop();
        }
        t
    };
    let Some((th, bytes)) = target else {
        return Err(ApiError::bad_state(format!("{m}: nothing to {}", if redo { "redo" } else { "undo" }))
            .hint("edits in stasis can be undone (Ctrl/Cmd+Z), undone edits redone (Ctrl/Cmd+Shift+Z)"));
    };
    let now = app.snapshot().map_err(|e| ApiError::internal(format!("{m}: snapshot failed: {e}")))?;
    app.restore(&bytes).map_err(|e| ApiError::internal(format!("{m}: {e}")))?;
    app.control.paused = true;
    let alive = |e: &Entity| app.world.is_alive(*e);
    let selected = editor(app).selected.filter(alive);
    let mut ed = editor(app);
    let other = if redo { &mut ed.history.undo } else { &mut ed.history.redo };
    push_saved(other, (h, Rc::new(now)));
    ed.history.base = Some((th, bytes));
    ed.history.frames = 0;
    ed.selected = selected;
    ed.drag = None;
    ed.blocked.clear();
    ed.points.clear();
    ed.note = if redo { "redone".into() } else { "undone".into() };
    Ok(json!({"undo": ed.history.undo.len(), "redo": ed.history.redo.len(), "tick": app.world.tick}))
}

/// A new project's scene placeholders become parts at once in stasis (a tick would do it).
pub(crate) fn expand_kits_in_stasis(app: &App) {
    editor(app).expand_kits = true;
}

// ------------------------------------------------------------------------------------ the scene

/// Frame system: the editor's mouse and keys on the scene (stasis), mode changes, scene kits.
/// A note goes away once the simulation has run this many ticks past it (3 s at 60 Hz).
pub const NOTE_TICKS: u64 = 180;

/// Notes are about the last edit: one the simulation has run [`NOTE_TICKS`] past is stale.
fn age_note(ed: &mut Editor, tick: u64) {
    if ed.note != ed.note_seen {
        ed.note_seen = ed.note.clone();
        ed.note_tick = tick;
    } else if !ed.note.is_empty() && tick >= ed.note_tick.saturating_add(NOTE_TICKS) {
        ed.note.clear();
        ed.note_seen.clear();
    }
}

fn scene(app: &mut App) {
    let paused = stasis(app);
    let was = editor(app).was_paused;
    if paused && was == Some(false) {
        let h = app.state_hash();
        editor(app).paused_hash = Some(h);
    }
    // Scene placeholders (a starter kit) become parts in stasis at once, as soon as the content
    // is loaded: what is on the bench is there to be built around before the first tick.
    let kits = editor(app).expand_kits || app.world.store::<build::Kit>().iter().next().is_some();
    if kits && paused && app.loading_total() == 0 {
        build::expand_kits(app);
        build::follow(app);
        sync_world(&mut app.world);
        editor(app).expand_kits = false;
    }
    {
        let mut ed = editor(app);
        ed.was_paused = Some(paused);
        age_note(&mut ed, app.world.tick);
        if ed.selected.is_some_and(|s| !app.world.is_alive(s)) {
            ed.selected = None;
        }
        if !paused {
            ed.drag = None;
            ed.points.clear();
            ed.hover = None;
        }
    }
    claim_scene(app, paused);
    let events = take_scene_events(app);
    let mut dragged_to = None;
    for ev in events {
        match ev {
            InputEvent::MouseMove { norm, .. } => {
                editor(app).pointer = Some(norm);
                dragged_to = Some(norm);
            }
            InputEvent::MouseLeave => {
                let mut ed = editor(app);
                ed.pointer = None;
                ed.hover = None;
            }
            InputEvent::MouseDown { button: MouseButton::Left, norm, mods, .. } if paused => press(app, norm, mods.shift),
            InputEvent::MouseDown { button: MouseButton::Right, .. } if paused => {
                let r = cancel(app);
                note_result(app, Ok::<String, ApiError>(r));
            }
            InputEvent::MouseUp { button: MouseButton::Left, norm, .. } if paused => {
                drag_to(app, norm);
                release(app);
                dragged_to = None;
            }
            InputEvent::Touch { phase, touches } if paused => {
                let Some(t) = touches.iter().find(|t| t.changed) else { continue };
                match phase {
                    TouchPhase::Began => press(app, t.norm, false),
                    TouchPhase::Moved => dragged_to = Some(t.norm),
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        drag_to(app, t.norm);
                        release(app);
                        dragged_to = None;
                    }
                }
            }
            InputEvent::MouseWheel { delta, .. } if paused => {
                let sel = editor(app).selected;
                if let Some(e) = sel
                    && delta[1] != 0.0
                    && delta[1].is_finite()
                {
                    let by = TURN_STEP * delta[1].signum();
                    let r = turn(app, e, by, true).map(|m| format!("turned {}", m.moved.len()));
                    note_result(app, r);
                }
            }
            InputEvent::KeyDown { key, repeat, mods } if !(mods.ctrl || mods.super_key) => key_down(app, key.name(), repeat, paused),
            InputEvent::KeyDown { key, repeat: false, mods } if paused => {
                let redo = match key.name() {
                    "z" => mods.shift,
                    "y" => true,
                    _ => continue,
                };
                app.defer(move |app| {
                    let r = undo(app, redo).map(|_| if redo { "redone".to_string() } else { "undone".to_string() });
                    note_result(app, r);
                });
            }
            _ => {}
        }
    }
    if let Some(n) = dragged_to {
        drag_to(app, n);
    }
    let (mode, pointer) = {
        let ed = editor(app);
        (ed.mode, ed.pointer)
    };
    let hover = match (paused, mode, pointer) {
        (true, m, Some(s)) if m != Mode::Select => modes::aim(app, s, m),
        _ => None,
    };
    editor(app).hover = hover;
    track_history(app, paused);
}

/// Escape / right click: drop the points laid (a rope, a slide or a spring begun), else go
/// back to the Select edit mode, else let go of the selection.
fn cancel(app: &App) -> String {
    let mut ed = editor(app);
    ed.drag = None;
    if !ed.points.is_empty() {
        ed.points.clear();
        return format!("{} dropped", ed.mode.name());
    }
    if ed.mode != Mode::Select {
        ed.mode = Mode::Select;
        return "select".into();
    }
    // From a machine back to its part, then to nothing.
    if ed.machine && ed.selected.is_some() {
        ed.machine = false;
        return "part selected".into();
    }
    ed.selected = None;
    ed.machine = false;
    "nothing selected".into()
}

fn note_result<T>(app: &App, r: Result<T, ApiError>) -> Option<T>
where
    T: Into<String> + Clone,
{
    match r {
        Ok(v) => {
            editor(app).note = v.clone().into();
            Some(v)
        }
        Err(e) => {
            // What is in the way, or the parts that would leave the workshop.
            let blocked: Vec<Entity> = e
                .data
                .get("blocked_by")
                .or_else(|| e.data.get("outside"))
                .and_then(|b| serde_json::from_value(b.clone()).ok())
                .unwrap_or_default();
            let mut ed = editor(app);
            ed.note = e.message.clone();
            ed.blocked = blocked;
            None
        }
    }
}

fn press(app: &mut App, screen: [f32; 2], shift: bool) {
    editor(app).pointer = Some(screen);
    let (mode, strength) = {
        let ed = editor(app);
        (ed.mode, ed.strength)
    };
    if mode != Mode::Select {
        editor(app).blocked.clear();
        match modes::click(app, mode, screen, shift, strength) {
            Ok(done) => {
                sync_world(&mut app.world);
                let mut ed = editor(app);
                if done.select.is_some() {
                    ed.selected = done.select;
                    ed.machine = false;
                }
                ed.note = done.note;
            }
            Err(e) => {
                note_result::<String>(app, Err(e));
            }
        }
        return;
    }
    match pick_screen(app, screen) {
        Some((e, layer, at)) => {
            // A second click on the selected part selects its machine; a click on a member of
            // the selected machine keeps it (and drags it by its pivot); a click elsewhere goes
            // back to selecting parts.
            let (sel, machine) = {
                let ed = editor(app);
                (ed.selected.filter(|s| app.world.is_alive(*s)), ed.machine)
            };
            let w = match sel {
                Some(s) if machine || s == e => machine_of(app, "editor", s).ok().filter(|w| w.bodies.binary_search(&e).is_ok()),
                _ => None,
            };
            if let (Some(w), Some(s)) = (w, sel) {
                let mut ed = editor(app);
                ed.selected = Some(s);
                ed.machine = true;
                ed.blocked.clear();
                ed.drag = Some(Drag { root: s, machine: true, layer, offset: [w.pivot.pos[0] - at[0], w.pivot.pos[1] - at[1]] });
                return;
            }
            let root_pos = build::pose(&app.world, e).map_or(at, |t| t.pos);
            let rope = app.world.has::<Cable>(e);
            let mut ed = editor(app);
            ed.selected = Some(e);
            ed.machine = false;
            ed.blocked.clear();
            // A rope is picked, not dragged: it goes where what it ties goes.
            ed.drag = (!rope).then_some(Drag { root: e, machine: false, layer, offset: [root_pos[0] - at[0], root_pos[1] - at[1]] });
        }
        None => {
            let mut ed = editor(app);
            ed.selected = None;
            ed.machine = false;
            ed.drag = None;
            ed.blocked.clear();
        }
    }
}

fn drag_to(app: &mut App, screen: [f32; 2]) {
    let Some((root, layer, offset, machine)) = editor(app).drag.as_ref().map(|d| (d.root, d.layer, d.offset, d.machine)) else { return };
    let aspect = aspect(app);
    let Some(p) = screen_to_layer(&app.world, screen, aspect, layer) else { return };
    // A machine is dragged by its pivot, a part by its origin.
    let t = if machine { machine_of(app, "editor.move", root).ok().map(|w| w.pivot) } else { build::pose(&app.world, root) };
    let Some(t) = t else { return };
    let to = [p[0] + offset[0], p[1] + offset[1]];
    if build::dist(to, t.pos) < 1e-6 {
        return;
    }
    let to = [to[0].clamp(-BOUNDS, BOUNDS), to[1].clamp(-BOUNDS, BOUNDS)];
    let check = editor(app).check;
    let moved = if machine {
        move_machine(app, root, |p| Transform2D { pos: to, rot: p.rot }, check, true)
    } else {
        move_root(app, root, Transform2D { pos: to, rot: t.rot }, check, true)
    };
    match moved {
        Ok(m) => {
            let mut ed = editor(app);
            ed.blocked = m.blocked_by.clone();
            ed.note = if m.blocked_by.is_empty() {
                format!("moved {}", m.moved.len())
            } else {
                format!("stopped by {}", names(&app.world, &m.blocked_by))
            };
        }
        Err(e) => {
            note_result::<String>(app, Err(e));
            editor(app).drag = None;
        }
    }
}

fn release(app: &mut App) {
    editor(app).drag = None;
}

fn key_down(app: &mut App, key: &str, repeat: bool, paused: bool) {
    if !paused {
        if key == "space" && !repeat {
            pause(app);
        }
        return;
    }
    let sel = editor(app).selected;
    if !repeat && let Some(m) = Mode::from_key(key) {
        set_mode(app, m);
        return;
    }
    let r: Result<String, ApiError> = match (key, sel) {
        ("space", _) if !repeat => start(app).map(|_| "running".to_string()),
        ("escape", _) => Ok(cancel(app)),
        ("delete" | "backspace", Some(e)) if !repeat => delete(app, e).map(|_| "deleted".to_string()),
        ("r", Some(e)) => turn(app, e, -TURN_STEP, true).map(|m| format!("turned {}", m.moved.len())),
        ("t", Some(e)) => turn(app, e, TURN_STEP, true).map(|m| format!("turned {}", m.moved.len())),
        ("q", Some(e)) if !repeat => change_layer(app, e, -1).map(|_| "one layer back".to_string()),
        ("e", Some(e)) if !repeat => change_layer(app, e, 1).map(|_| "one layer forward".to_string()),
        ("d", Some(e)) if !repeat => duplicate(app, e).map(|v| format!("duplicated as {}", v["entity"].as_str().unwrap_or("?"))),
        _ => return,
    };
    note_result(app, r);
}

// ------------------------------------------------------------------------------------ overlay

/// Shapes (gv_ui `shapes` items, viewport points) outlining the selection and what blocked the
/// last move, for a viewport of `viewport` points.
pub fn overlay(app: &App, viewport: [f32; 2]) -> Vec<Value> {
    let (vw, vh) = (viewport[0].max(1.0), viewport[1].max(1.0));
    let Some((_, view)) = active_camera_view(&app.world) else { return Vec::new() };
    let aspect = sane_aspect(vw / vh);
    let pt = |p: [f32; 2], z: f32| view.plane_to_screen_z(p, aspect, z).map(|s| [s[0] * vw, s[1] * vh]);
    let st = app.world.resource::<PhysicsState>();
    let ed = editor(app);
    let mut out = Vec::new();
    let outline = |e: Entity, color: &str, thick: f32, out: &mut Vec<Value>| {
        let z = layer_of(&app.world, e).map_or(0.0, layer_z);
        // A round part is outlined round, however it is turned.
        let round = app.world.get::<Collider>(e).and_then(|c| match c.shape {
            Shape::Circle { radius } => Some(radius),
            _ => None,
        });
        if let (Some(r), Some(t)) = (round, build::pose(&app.world, e)) {
            if let (Some(c), Some(edge)) = (pt(t.pos, z), pt([t.pos[0] + r, t.pos[1]], z)) {
                let radius = ((edge[0] - c[0]).powi(2) + (edge[1] - c[1]).powi(2)).sqrt().max(4.0);
                out.push(json!({"circle": [c[0], c[1], radius], "color": color, "thickness": thick}));
            }
        } else if let Some(c) = layers::box_outline_at(&st, e, None) {
            let pts: Vec<[f32; 2]> = c.iter().filter_map(|p| pt(*p, z)).collect();
            if pts.len() == c.len() {
                for i in 0..pts.len() {
                    let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
                    out.push(json!({"line": [a[0], a[1], b[0], b[1]], "color": color, "thickness": thick}));
                }
            }
        } else if let Some(t) = build::pose(&app.world, e)
            && let (Some(c), Some(r)) = (pt(t.pos, z), pt([t.pos[0] + PIN_RADIUS * 1.6, t.pos[1]], z))
        {
            let radius = ((r[0] - c[0]).powi(2) + (r[1] - c[1]).powi(2)).sqrt().max(4.0);
            out.push(json!({"circle": [c[0], c[1], radius], "color": color, "thickness": thick}));
        }
    };
    let ring = |p: [f32; 2], z: f32, r: f32, color: &str, thick: f32, out: &mut Vec<Value>| {
        if let (Some(c), Some(e)) = (pt(p, z), pt([p[0] + r, p[1]], z)) {
            let radius = ((e[0] - c[0]).powi(2) + (e[1] - c[1]).powi(2)).sqrt().max(4.0);
            out.push(json!({"circle": [c[0], c[1], radius], "color": color, "thickness": thick}));
        }
    };
    let polyline = |ps: &[[f32; 2]], z: f32, color: &str, thick: f32, out: &mut Vec<Value>| {
        let s: Vec<[f32; 2]> = ps.iter().filter_map(|p| pt(*p, z)).collect();
        for w in s.windows(2) {
            out.push(json!({"line": [w[0][0], w[0][1], w[1][0], w[1][1]], "color": color, "thickness": thick}));
        }
    };
    let machine = ed.selected.filter(|e| ed.machine && app.world.is_alive(*e)).and_then(|e| machine_of(app, "editor", e).ok());
    if let Some(w) = &machine {
        // A selected machine: every member outlined as the selection is.
        for b in w.bodies.iter().take(1024) {
            outline(*b, "accent", 2.5, &mut out);
        }
    } else if let Some(sel) = ed.selected.filter(|e| app.world.is_alive(*e)) {
        for e in moving_set(&app.world, sel).0.into_iter().take(256) {
            if e != sel && what(&app.world, e).is_some() {
                outline(e, "accent", 1.0, &mut out);
            }
        }
        if let Some(c) = app.world.get::<Cable>(sel) {
            let ps = connect::drawn_points(&app.world, &c);
            let z = layer_z(connect::cable_layer(&app.world, &c)) + LAYER_SPACING * 0.5;
            polyline(&ps, z, "accent", 3.0, &mut out);
        } else {
            outline(sel, "accent", 2.5, &mut out);
        }
    }
    for e in ed.blocked.iter().filter(|e| app.world.is_alive(**e)).take(64) {
        outline(*e, "danger", 2.0, &mut out);
    }
    // The edit mode: what it would act on, where, and the points laid.
    if let Some(h) = ed.hover {
        let z = layer_z(h.layer);
        if let Some(p) = h.part {
            outline(p, "ok", 1.5, &mut out);
        }
        let ps: Vec<[f32; 2]> = ed.points.iter().map(|p| p.at()).chain([h.snap]).collect();
        polyline(&ps, z, "ok", 2.0, &mut out);
        ring(h.snap, z, PIN_RADIUS * 1.2, "ok", 2.0, &mut out);
        let first = ed.points.is_empty();
        let label = match ed.mode {
            Mode::Axle => "axle",
            Mode::Motor => "motor",
            Mode::Fix => "fix",
            Mode::Bolt => "bolt",
            Mode::Slide if first => "slide this",
            Mode::Slide => "slides to here",
            Mode::Spring if first => "spring from here",
            Mode::Spring => "spring to here",
            Mode::Rope if first => "rope from here",
            Mode::Rope => "rope to here (Shift: over)",
            Mode::Select => "",
        };
        if let Some(c) = pt(h.snap, z) {
            out.push(json!({"text": label, "at": [c[0] + 12.0, c[1] - 18.0], "color": "ok"}));
        }
    }
    for p in &ed.points {
        let layer = match p {
            RopePoint::On { body: Some(b), .. } => layer_of(&app.world, *b).unwrap_or(MIN_LAYER),
            _ => MIN_LAYER,
        };
        ring(p.at(), layer_z(layer), PIN_RADIUS * 0.8, "ok", 2.0, &mut out);
    }
    out
}

// ------------------------------------------------------------------------------------ API

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct StateParams {
    /// Viewport size in points (the UI's `[ui.width, ui.height]`): the reply then has `overlay`,
    /// shapes outlining the selection for a gv_ui `shapes` node.
    #[serde(default)]
    viewport: Option<[f32; 2]>,
    /// The reply has `inspect`: the read-outs of the selection (each a plugin's own reply, by
    /// the components it has: docs/systems/editor.md, "Read-outs"). The inspector asks while it
    /// is shown; default false (nothing is read).
    #[serde(default)]
    inspect: bool,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct EntityParams {
    /// The entity (default: the selection).
    #[serde(default)]
    entity: Option<Entity>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SelectParams {
    /// A part, a pin, a fastener (screw, weld, bolt, slide, spring) or a rope; null selects
    /// nothing.
    entity: Option<Entity>,
    /// Select the machine of that part (a second click on it does): moves, turns, layers,
    /// duplicate and delete then act on the whole machine (default false).
    #[serde(default)]
    machine: bool,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct MoveParams {
    /// What to move (default: the selection). Everything joined to it moves along.
    #[serde(default)]
    entity: Option<Entity>,
    /// New position [x, y] (m).
    #[serde(default)]
    to: Option<[f32; 2]>,
    /// Or: move by [dx, dy] (m).
    #[serde(default)]
    by: Option<[f32; 2]>,
    /// New angle (rad, CCW).
    #[serde(default)]
    rot: Option<f32>,
    /// Or: turn by this much (rad, CCW).
    #[serde(default)]
    turn: Option<f32>,
    /// What the move is checked against (default: the editor's setting, `boxes`).
    #[serde(default)]
    check: Option<Check>,
    /// Go along the way and stop at the first thing in it, as a drag does (default false: put
    /// it there if it fits there, whatever lies between, or refuse).
    #[serde(default)]
    slide: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SpawnParams {
    /// Catalog kind (build.catalog).
    kind: String,
    /// Depth layer (default: the editor's layer).
    #[serde(default)]
    layer: Option<i32>,
    /// Put it at a free spot near this point [x, y] (m); default: the middle of the view.
    #[serde(default)]
    near: Option<[f32; 2]>,
    /// Angle (rad, CCW).
    #[serde(default)]
    rot: f32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LayerParams {
    /// What to move (default: the selection); a pin moves its host (or the part on it).
    #[serde(default)]
    entity: Option<Entity>,
    /// +1 = one layer toward the camera, -1 = one layer back.
    delta: i32,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct PickParams {
    /// A world point [x, y] (m), with `layer`.
    #[serde(default)]
    pos: Option<[f32; 2]>,
    /// The layer of `pos` (pins: the layer they stick into).
    #[serde(default)]
    layer: Option<i32>,
    /// Or: a normalized screen position [0..1, 0..1] (top-left origin): the topmost thing under it.
    #[serde(default)]
    screen: Option<[f32; 2]>,
}

fn pick(app: &mut App, p: PickParams) -> Result<Value, ApiError> {
    let aspect = aspect(app);
    match (p.pos, p.layer, p.screen) {
        (Some(pos), Some(layer), None) => {
            if !(pos[0].is_finite() && pos[1].is_finite()) {
                return Err(ApiError::invalid("editor.pick: pos must be finite").hint("[x, y] in metres"));
            }
            let hit = pick_at(app, pos, layer);
            let screen = layer_to_screen(&app.world, pos, aspect, layer);
            Ok(json!({"hit": hit.map(|e| picked(app, e, layer)), "screen": screen}))
        }
        (None, None, Some(s)) => {
            if !(s[0].is_finite() && s[1].is_finite()) {
                return Err(ApiError::invalid("editor.pick: screen must be finite").hint("a normalized screen position [0..1, 0..1]"));
            }
            let hit = pick_screen(app, s);
            let mode = editor(app).mode;
            let aim = if mode == Mode::Select { None } else { modes::aim(app, s, mode) };
            let at = hit.map(|(_, l, p)| (p, l)).or_else(|| screen_to_layer(&app.world, s, aspect, MIN_LAYER).map(|p| (p, MIN_LAYER)));
            Ok(json!({
                "hit": hit.map(|(e, l, _)| picked(app, e, l)),
                "at": at.map(|(p, l)| json!({"pos": p, "layer": l})),
                "mode": mode,
                "aim": aim,
            }))
        }
        _ => Err(ApiError::invalid("editor.pick: pass pos and layer, or screen")
            .hint("{\"pos\": [0.1, 0.05], \"layer\": 0} or {\"screen\": [0.5, 0.5]}")),
    }
}

fn picked(app: &App, e: Entity, layer: i32) -> Value {
    let mut d = describe(&app.world, e);
    d["picked_on"] = json!(layer);
    d
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct ModeParams {
    /// The edit mode to pick (omit to keep it).
    #[serde(default)]
    mode: Option<Mode>,
    /// The force (N) what Fix, Bolt, Slide and Spring make from now on breaks at, as
    /// `joint.make {strength}` takes it (1e-6..=1e6); 0: none, it never breaks (the default).
    /// Omit to keep it.
    #[serde(default)]
    strength: Option<f32>,
    /// Click in the mode at a normalized screen position [0..1, 0..1] (top-left origin), as the
    /// mouse does.
    #[serde(default)]
    click: Option<[f32; 2]>,
    /// Or click where world point `at` [x, y] (m) of layer `layer`'s plane is drawn: the click
    /// lands on whatever is drawn there, nearest the camera first, as the mouse's would.
    #[serde(default)]
    at: Option<[f32; 2]>,
    /// The layer of `at`.
    #[serde(default)]
    layer: Option<i32>,
    /// The click is a Shift+click (a point a rope runs over).
    #[serde(default)]
    shift: bool,
}

/// The reply of `editor.mode`.
fn mode_reply(ed: &Editor, clicked: Option<[f32; 2]>) -> Value {
    json!({"mode": ed.mode, "how": ed.mode.how(), "strength": ed.strength, "points": modes::points_json(&ed.points),
        "note": ed.note, "selected": ed.selected, "clicked": clicked})
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct SettingsParams {
    /// What stasis moves are checked against.
    #[serde(default)]
    check: Option<Check>,
    /// The layer editor.spawn uses by default.
    #[serde(default)]
    layer: Option<i32>,
}

fn state(app: &mut App, p: StateParams) -> Result<Value, ApiError> {
    let ed = editor(app);
    let sel = ed.selected.filter(|e| app.world.is_alive(*e));
    let mut v = json!({
        "mode": mode_name(app),
        "paused": app.control.paused,
        "tick": app.world.tick,
        "time": app.world.tick as f64 * app.world.resource::<gv_core::Time>().dt as f64,
        "timescale": app.control.timescale,
        "selected": sel.map(|e| {
            let mut d = describe(&app.world, e);
            let (set, cut) = moving_set(&app.world, e);
            d["set"] = json!(set.len());
            d["set_cut"] = json!(cut);
            // The root of the machine it is a member of (the inspector offers to select it).
            d["machine_root"] = json!(crate::machine::root_of_member(&app.world, e));
            if ed.machine {
                describe_machine(app, e, &mut d);
            }
            d
        }),
        "checkpoint": ed.checkpoint.as_ref().map(|c| json!({"tick": c.tick})),
        "check": ed.check,
        "layer": ed.layer,
        "layers": [MIN_LAYER, MAX_LAYER],
        "layer_spacing": LAYER_SPACING,
        "note": ed.note,
        "blocked_by": ed.blocked,
        "dragging": ed.drag.as_ref().map(|d| d.root),
        "pointer": ed.pointer,
        "edit_mode": ed.mode,
        "edit_mode_help": ed.mode.how(),
        "strength": ed.strength,
        "points": modes::points_json(&ed.points),
        "hover": ed.hover,
        "undo": ed.history.undo.len(),
        "redo": ed.history.redo.len(),
        "scale": app.world.resource::<connect::Workshop>().scale,
        "broke": broke_json(&app.world, &ed),
    });
    let machine = ed.machine;
    drop(ed);
    let (note, at) = held_tool_note(app);
    v["tool_note"] = json!(note);
    v["tool_note_at"] = json!(at);
    if let Some(vp) = p.viewport {
        v["overlay"] = json!(overlay(app, vp));
    }
    if p.inspect {
        let inspect = readout::inspect(app, sel, machine);
        editor(app).limits = readout::limits_seen(&inspect).into_iter().collect();
        v["inspect"] = inspect;
    }
    Ok(v)
}

/// What the tool the local player's hand holds says, for the status line: "torch: no weld rod
/// loaded" (its `tool.Tool.note`, why its last tick of work did nothing), "" when the hand holds
/// no tool or the tool has nothing to say; and where that hand is on the screen (normalized,
/// [0, 1] both ways, top-left origin; null when it says nothing or is off the screen), where
/// the hand panel writes the note too.
fn held_tool_note(app: &App) -> (String, Option<[f32; 2]>) {
    let world = &app.world;
    let local = world.runtime::<gv_engine::players::PlayerBinding>().map_or(1, |b| b.local);
    let hand = world.store::<crate::hand::Hand>().iter().find(|(_, h)| h.player == local).map(|(e, h)| (e, h.layer, h.grip));
    let Some((hand, layer, Some(grip))) = hand else { return (String::new(), None) };
    let Some((def, note)) = world.get::<crate::tool::Tool>(grip.target).map(|t| (t.def.clone(), t.note.clone())) else {
        return (String::new(), None);
    };
    if note.is_empty() {
        return (String::new(), None);
    }
    let at = world.get::<Transform2D>(hand).and_then(|t| layer_to_screen(world, t.pos, aspect(app), layer)).filter(|s| on_screen(*s));
    (format!("{}: {note}", crate::tool::spoken(&def)), at)
}

/// `editor.state`'s `broke`: the last `joint_broke` of the selection or of a connector that
/// held it (the signal's data with `tick` and the `limits` the inspector last showed), whether
/// or not it was selected when it broke, while the world has not gone back to before it and
/// the connector has not been made again. Null otherwise.
fn broke_json(world: &World, ed: &Editor) -> Value {
    let Some(b) = ed.selected.and_then(|s| ed.breaks.get(&s)) else { return Value::Null };
    if world.tick < b.tick || !still_broken(world, &b.data) {
        return Value::Null;
    }
    let mut d = b.data.clone();
    d["tick"] = json!(b.tick);
    d["limits"] = b.limits.clone();
    d
}

/// The connector of a `joint_broke` has not come back: a pin holds nothing, or another part; a
/// fastener is gone and no other fastener joins its two bodies now.
fn still_broken(world: &World, data: &Value) -> bool {
    let Some(c) = entity_in(&data["joint"]) else { return true };
    if let Some(a) = world.get::<build::Anchor>(c) {
        return a.lock.is_none_or(|l| Some(l.part) != entity_in(&data["b"]));
    }
    if world.has::<Fastener>(c) {
        return false;
    }
    let (Some(a), Some(b)) = (entity_in(&data["a"]), entity_in(&data["b"])) else { return true };
    !world
        .store::<Fastener>()
        .iter()
        .any(|(f, _)| world.get::<gv_physics::Joint>(f).is_some_and(|j| (j.a == a && j.b == b) || (j.a == b && j.b == a)))
}

fn entity_in(v: &Value) -> Option<Entity> {
    serde_json::from_value(v.clone()).ok()
}

/// PostTick [`BREAKS_ORDER`]: keeps the last `joint_broke` of every part, pin and connector
/// its signal names, for the inspector to say why when one is selected, now or later. A
/// selected fastener that broke is gone: the selection moves to the part it held (`b`, else
/// `a`), which shows the note. Costs only on a tick with a break (nothing at rest).
fn breaks(app: &mut App) {
    let broke: Vec<Value> = app.events::<gv_core::Signal>().iter().filter(|s| s.name == "joint_broke").map(|s| s.data.clone()).collect();
    if broke.is_empty() || !app.world.has_runtime::<Editor>() {
        return;
    }
    let world = &app.world;
    let tick = world.tick;
    let mut ed = editor(app);
    for data in broke {
        let joint = entity_in(&data["joint"]);
        if let Some(sel) = ed.selected
            && joint == Some(sel)
            && !world.has::<build::Anchor>(sel)
        {
            let part = ["b", "a"].iter().filter_map(|k| entity_in(&data[*k])).find(|p| world.is_alive(*p) && world.has::<build::Part>(*p));
            if let Some(part) = part {
                ed.selected = Some(part);
                ed.machine = false;
            }
        }
        let limits = joint.and_then(|c| ed.limits.get(&c).cloned()).unwrap_or(Value::Null);
        let b = Broke { tick, data, limits };
        for k in ["joint", "a", "b"] {
            if let Some(e) = entity_in(&b.data[k])
                && world.is_alive(e)
            {
                ed.breaks.insert(e, b.clone());
            }
        }
    }
    // The oldest go past the cap (and those of entities gone).
    ed.breaks.retain(|e, _| world.is_alive(*e));
    while ed.breaks.len() > MAX_BREAKS {
        let oldest = ed.breaks.iter().min_by_key(|(e, b)| (b.tick, **e)).map(|(e, _)| *e);
        match oldest {
            Some(e) => ed.breaks.remove(&e),
            None => break,
        };
    }
}

/// PostTick order of [`breaks`]: after the signals are delivered (`script.signals`, 900),
/// before the tick's events are cleared.
pub const BREAKS_ORDER: i32 = 950;

fn register_api(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "editor.state",
        spec(
            "editor",
            "Mode (hand / stasis), tick, speed, the selection, the checkpoint, the move check, the last note; inspect: true adds the selection's read-outs",
        )
        .host()
        .returns::<crate::results::EditorState>()
        .example(json!({"inspect": true})),
        state,
    );
    api.add(
        "editor.start",
        spec("editor", "Hand mode: remember the world (unless unchanged since the last pause) and run it")
            .mutates()
            .no_rollback()
            .control_only(),
        |app, _: NoParams| start(app),
    );
    api.add(
        "editor.pause",
        spec("editor", "Stasis mode: stop the simulation; parts can then be moved freely").mutates().no_rollback().control_only(),
        |app, _: NoParams| Ok(pause(app)),
    );
    api.add(
        "editor.reset",
        spec("editor", "Put back the world editor.start remembered, in stasis").mutates().no_rollback().control_only(),
        |app, _: NoParams| reset(app),
    );
    api.add(
        "editor.select",
        spec("editor", "Select a part, a pin, a fastener (screw, weld, bolt, slide, spring) or a rope (null: nothing); machine: true selects the part's machine")
            .mutates()
            .no_rollback()
            .host()
            .example(json!({"entity": "9v0"})),
        |app, p: SelectParams| {
            if let Some(e) = p.entity {
                if !app.world.is_alive(e) {
                    return Err(ApiError::not_found("entity", e).hint("build.state lists parts and pins"));
                }
                if what(&app.world, e).is_none() {
                    return Err(ApiError::bad_state(format!(
                        "{e} is not a part, a pin, a fastener (screw, weld, bolt, slide, spring) or a rope"
                    ))
                    .hint("build.state lists what the editor can select"));
                }
            }
            if p.machine {
                let Some(e) = p.entity else {
                    return Err(ApiError::invalid("editor.select: machine: true selects the machine of a part: give entity")
                        .hint("{\"entity\": \"9v0\", \"machine\": true}"));
                };
                machine_of(app, "editor.select", e)?;
            }
            let mut ed = editor(app);
            ed.selected = p.entity;
            ed.machine = p.machine;
            ed.blocked.clear();
            drop(ed);
            let selected = p.entity.map(|e| {
                let mut d = describe(&app.world, e);
                if p.machine {
                    describe_machine(app, e, &mut d);
                }
                d
            });
            Ok(json!({"selected": selected, "machine": p.machine}))
        },
    );
    api.add(
        "editor.pick",
        spec(
            "editor",
            "What is at a world point of a layer (and where it is on screen), or under a screen position (the point there, and what the current edit mode would act on)",
        )
        .host()
        .example(json!({"pos": [0.15, 0.02], "layer": 1})),
        pick,
    );
    api.add(
        "editor.move",
        spec("editor", "Stasis: move or turn a part or pin with everything joined to it, checked against bounding boxes")
            .mutates()
            .control_only()
            .example(json!({"entity": "9v0", "by": [0.02, 0.0], "slide": true})),
        |app, p: MoveParams| {
            let e = target(app, p.entity, "editor.move")?;
            if p.to.is_some() && p.by.is_some() || p.rot.is_some() && p.turn.is_some() {
                return Err(ApiError::invalid("editor.move: give to or by, and rot or turn, not both")
                    .hint("{\"by\": [0.01, 0]} or {\"to\": [0.1, 0.05], \"turn\": 0.26}"));
            }
            let check = p.check.unwrap_or(editor(app).check);
            let at = |t: &Transform2D| {
                let pos = p.to.or(p.by.map(|d| [t.pos[0] + d[0], t.pos[1] + d[1]])).unwrap_or(t.pos);
                let rot = p.rot.or(p.turn.map(|d| t.rot + d)).unwrap_or(t.rot);
                Transform2D { pos, rot }
            };
            // The selected machine moves by its pivot; a part by its origin.
            let m = if machine_selected(app, e) {
                move_machine(app, e, at, check, p.slide)?
            } else {
                let t = build::pose(&app.world, e).unwrap_or_default();
                move_root(app, e, at(&t), check, p.slide)?
            };
            let mut ed = editor(app);
            ed.blocked = m.blocked_by.clone();
            ed.note = format!("moved {}", m.moved.len());
            Ok(serde_json::to_value(m).unwrap_or(Value::Null))
        },
    );
    api.add(
        "editor.layer",
        spec("editor", "Move a part (and what is fastened to it) one layer forward or back; pins lock and unlock as on build.snap")
            .mutates()
            .control_only()
            .example(json!({"delta": 1})),
        |app, p: LayerParams| {
            let e = target(app, p.entity, "editor.layer")?;
            change_layer(app, e, p.delta)
        },
    );
    api.add(
        "editor.spawn",
        spec("editor", "Spawn a catalog part at a free spot near a point (default: the middle of the view) and select it")
            .mutates()
            .control_only()
            .example(json!({"kind": "gear_20", "layer": 1})),
        |app, p: SpawnParams| {
            let layer = p.layer.unwrap_or(editor(app).layer);
            spawn_near(app, &p.kind, layer, p.near, p.rot)
        },
    );
    api.add(
        "editor.duplicate",
        spec("editor", "Spawn another of a part beside it, turned the same, and select it").mutates().control_only(),
        |app, p: EntityParams| {
            let e = target(app, p.entity, "editor.duplicate")?;
            duplicate(app, e)
        },
    );
    api.add(
        "editor.delete",
        spec("editor", "Delete a part (a whole rope), a pin, a screw or a weld, with what hung on it").mutates().control_only(),
        |app, p: EntityParams| {
            let e = target(app, p.entity, "editor.delete")?;
            delete(app, e)
        },
    );
    api.add(
        "editor.mode",
        spec(
            "editor",
            "Read or pick the edit mode (what a click does in stasis: select, axle, motor, fix, bolt, slide, spring, rope) and the strength it gives",
        )
        .mutates()
        .no_rollback()
        .host()
        .example(json!({"mode": "fix", "strength": 10.0})),
        |app, mut p: ModeParams| {
            const M: &str = "editor.mode";
            match (p.click, p.at, p.layer) {
                (Some(_), None, None) | (None, None, None) => {}
                (None, Some(at), Some(layer)) => {
                    if !(at[0].is_finite() && at[1].is_finite()) {
                        return Err(ApiError::invalid(format!("{M}: at must be finite")).hint("[x, y] in metres, with layer"));
                    }
                    if !(MIN_LAYER..=MAX_LAYER).contains(&layer) {
                        return Err(ApiError::invalid(format!("{M}: layer {layer} is not one of the board's {MIN_LAYER}..={MAX_LAYER}"))
                            .hint("the layer of the point's plane, as editor.state's layers say"));
                    }
                    let aspect = aspect(app);
                    let s = layer_to_screen(&app.world, at, aspect, layer).filter(|s| on_screen(*s)).ok_or_else(|| {
                        ApiError::bad_state(format!("{M}: {at:?} on layer {layer} is not in view")).hint("move the camera, or click a point in view")
                    })?;
                    p.click = Some(s);
                }
                _ => {
                    return Err(ApiError::invalid(format!("{M}: click at a screen position, or at a world point with its layer"))
                        .hint("{\"mode\": \"fix\", \"click\": [0.5, 0.5]} or {\"mode\": \"fix\", \"at\": [0.0, 0.12], \"layer\": 1}"));
                }
            }
            // The strength is checked as joint.make checks it, before anything changes.
            let strength = match p.strength {
                Some(0.0) => Some(None),
                Some(s) => {
                    crate::joint::strength_ok(M, "weld", s).map_err(|e| {
                        let hint = "the force it breaks at, N (as joint.make {strength}): 10 holds a 14 g rod level by its end with a weld; 0 makes it never break";
                        e.hint(hint)
                    })?;
                    Some(Some(s))
                }
                None => None,
            };
            let mode = p.mode.unwrap_or(editor(app).mode);
            if p.click.is_some() && mode == Mode::Select {
                return Err(ApiError::invalid(format!("{M}: click needs a mode other than select")).hint(
                    "pick one first: {\"mode\": \"axle\", \"click\": [0.5, 0.5]}; build.axle / build.fix / joint.make / build.rope take world points",
                ));
            }
            if let Some(s) = p.click {
                if !stasis(app) {
                    return Err(ApiError::bad_state(format!("{M}: the edit modes work in stasis")).hint("editor.pause first"));
                }
                if !on_screen(s) {
                    return Err(ApiError::invalid(format!("{M}: click {s:?} is not on the screen"))
                        .hint("a normalized screen position [0..1, 0..1] (top-left origin), or at a world point with its layer"));
                }
            }
            // A refused click changes nothing: the mode, the strength and the points laid are
            // put back as they were.
            let was = {
                let ed = editor(app);
                (ed.mode, ed.strength, ed.points.clone(), ed.drag.clone(), ed.note.clone())
            };
            if let Some(m) = p.mode
                && m != editor(app).mode
            {
                set_mode(app, m);
            }
            if let Some(s) = strength {
                editor(app).strength = s;
            }
            if let Some(s) = p.click {
                let strength = editor(app).strength;
                let done = match modes::click(app, mode, s, p.shift, strength) {
                    Ok(done) => done,
                    Err(err) => {
                        let mut ed = editor(app);
                        (ed.mode, ed.strength, ed.points, ed.drag, ed.note) = was;
                        return Err(err);
                    }
                };
                sync_world(&mut app.world);
                let mut ed = editor(app);
                if done.select.is_some() {
                    ed.selected = done.select;
                    ed.machine = false;
                }
                ed.note = done.note;
            }
            Ok(mode_reply(&editor(app), p.click))
        },
    );
    api.add(
        "editor.undo",
        spec("editor", "Stasis: undo the last edit (Ctrl/Cmd+Z)").mutates().no_rollback().control_only(),
        |app, _: NoParams| undo(app, false),
    );
    api.add(
        "editor.redo",
        spec("editor", "Stasis: redo the last undone edit (Ctrl/Cmd+Shift+Z)").mutates().no_rollback().control_only(),
        |app, _: NoParams| undo(app, true),
    );
    api.add(
        "editor.settings",
        spec("editor", "Read or set the editor's settings: what moves are checked against, the spawn layer")
            .mutates()
            .no_rollback()
            .host()
            .example(json!({"check": "shapes"})),
        |app, p: SettingsParams| {
            if let Some(l) = p.layer
                && !(MIN_LAYER..=MAX_LAYER).contains(&l)
            {
                return Err(
                    ApiError::invalid(format!("layer {l} is outside {MIN_LAYER}..={MAX_LAYER}")).hint("layer 0 is nearest the board")
                );
            }
            let mut ed = editor(app);
            if let Some(c) = p.check {
                ed.check = c;
            }
            if let Some(l) = p.layer {
                ed.layer = l;
            }
            Ok(json!({"check": ed.check, "layer": ed.layer}))
        },
    );
}

/// The editor plugin: modes, selection, moves, spawning, start / reset ([`crate::editor`]).
pub struct EditorPlugin;

/// The editor's scene system runs in the `Frame` stage before the UI (gv_ui draws at 800).
pub const SCENE_ORDER: i32 = 700;

impl Plugin for EditorPlugin {
    fn name(&self) -> &'static str {
        "editor"
    }
    fn build(&self, app: &mut App) {
        app.world.insert_runtime(Editor::default());
        app.world.insert_runtime(Readouts::default());
        register_api(app);
        app.add_system(Stage::Frame, "editor.scene", SCENE_ORDER, scene);
        app.add_system(Stage::PostTick, "editor.breaks", BREAKS_ORDER, breaks);
    }
}
