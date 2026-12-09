//! What the `build.*` methods return, declared for `rpc.discover` (`result`) and agent programs
//! (the Luau return types of `help("build")`). The handlers build these replies as JSON; debug
//! builds check every reply against its type, and `tests/api_results.rs` calls each method with its
//! example and checks the reply too.
use crate::build::{FastenerKind, PinMotor};
use gv_core::{Entity, JsonSchema};

/// A part kind's rope (`build.catalog`).
#[derive(JsonSchema)]
pub struct CatalogRope {
    /// Segments of a new rope.
    pub segments: usize,
    /// Length of a segment, m.
    pub pitch: f32,
    /// Its radius, m.
    pub radius: f32,
}

/// A kind `build.spawn` makes.
#[derive(JsonSchema)]
pub struct CatalogKind {
    /// Its name (`build.spawn {kind}`).
    pub kind: String,
    /// What it is.
    pub doc: String,
    /// A tool item (`build.use` applies it).
    pub tool: bool,
    /// Its sockets (holes, a bore, a hub), part-local [x, y] m.
    pub sockets: Vec<[f32; 2]>,
    /// Bounding radius about its origin, m.
    pub radius: f32,
    /// A long part: [x0, x1, r], a bar of half-width r along local X (the room it needs).
    pub bar: Option<(f32, f32, f32)>,
    /// A box-shaped part: half extents, m (the room it needs).
    #[serde(rename = "box")]
    pub boxed: Option<[f32; 2]>,
    /// Where that box's centre is in the part's frame, [x, y] m, when it is not the origin (a
    /// room derived from an off-centre collider).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub box_center: Option<[f32; 2]>,
    /// A rope: its segments.
    pub rope: Option<CatalogRope>,
    /// Where the kind comes from: its kind file ("core:/prefabs/kinds/gear_20.prefab.json";
    /// `scene.prefab_info` describes it), or "builtin" for a kind made in code (the rope).
    pub source: String,
    /// The package of that file (null for a built-in kind).
    pub package: Option<String>,
}

/// A kind file that is not a kind (`build.catalog`).
#[derive(JsonSchema)]
pub struct CatalogSkipped {
    /// The file.
    pub file: String,
    /// Why it was skipped.
    pub reason: String,
}

/// `build.catalog`.
#[derive(JsonSchema)]
pub struct Catalog {
    /// The kinds.
    pub kinds: Vec<CatalogKind>,
    /// Most parts in the world.
    pub max_parts: usize,
    /// Most pins, screws, welds and ropes.
    pub max_connectors: usize,
    /// Most bodies `force: true` may push a part into.
    pub max_forced_overlap: usize,
    /// Parts stay within ±bounds m.
    pub bounds: f32,
    /// Kind files that were skipped (malformed, no body, a missing nested prefab, numbers out
    /// of range), each with why; left out when there are none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Vec<CatalogSkipped>>,
}

/// `build.spawn`.
#[derive(JsonSchema)]
pub struct Spawned {
    /// The part (or tool item).
    pub entity: Entity,
    /// Every entity it is made of (a rope: its segments), `entity` first.
    pub entities: Vec<Entity>,
    /// Its kind.
    pub kind: String,
    /// Its depth layer.
    pub layer: i32,
}

/// A pin (`build.Anchor`): `build.motor`, `build.state`.
#[derive(JsonSchema)]
pub struct Pin {
    /// The pin entity.
    pub entity: Entity,
    /// The body it is fixed to (null: the board).
    pub host: Option<Entity>,
    /// The layer it sticks into: parts on it lock onto it.
    pub layer: i32,
    /// Where it is, world [x, y] m.
    pub pos: Option<[f32; 2]>,
    /// Its drive, for a motor pin.
    pub motor: Option<PinMotor>,
    /// The part locked on it: {part, joint, socket}.
    pub lock: Option<crate::build::Lock>,
}

/// `build.delete`.
#[derive(JsonSchema)]
pub struct Deleted {
    /// Every entity it removed (with what hung on it).
    pub deleted: Vec<Entity>,
}

/// A part (`build.state`).
#[derive(JsonSchema)]
pub struct PartState {
    /// The part.
    pub entity: Entity,
    /// Its kind.
    pub kind: String,
    /// Its depth layer.
    pub layer: Option<i32>,
    /// Where it is, [x, y] m.
    pub pos: Option<[f32; 2]>,
    /// Its rotation, rad.
    pub rot: Option<f32>,
}

/// A screw or weld (`build.state`).
#[derive(JsonSchema)]
pub struct FastenerState {
    /// Its joint entity (`build.delete` removes it).
    pub entity: Entity,
    /// "screw" or "weld".
    pub kind: FastenerKind,
    /// The first body.
    pub a: Entity,
    /// The second body.
    pub b: Entity,
    /// Where it is drawn, [x, y] m.
    pub pos: Option<[f32; 2]>,
}

/// Where a rope is tied or runs over.
#[derive(JsonSchema)]
pub struct RopeTie {
    /// The body.
    pub body: Entity,
    /// The point, world [x, y] m.
    pub pos: Option<[f32; 2]>,
    /// A point of the board made for this rope.
    pub board: bool,
}

/// A rope (`build.state` `cables`, `build.cable`).
#[derive(JsonSchema)]
pub struct Rope {
    /// The rope (`build.cable {cable}`).
    pub entity: Entity,
    /// Its points, in order: where it starts (a drum winds it), runs over, and ends (the load).
    pub ties: Vec<RopeTie>,
    /// Rope out, m.
    pub length: f32,
    /// What hangs from the last point over the run, m.
    pub hang: f32,
    /// The drum's radius when it starts on a drum, m.
    pub drum: Option<f32>,
    /// The drum part.
    pub drum_part: Option<Entity>,
    /// The layer it is drawn on.
    pub layer: i32,
}

/// `build.state`.
#[derive(JsonSchema)]
pub struct State {
    /// The parts.
    pub parts: Vec<PartState>,
    /// The pins (axles and motors).
    pub anchors: Vec<Pin>,
    /// Screws and welds.
    pub fasteners: Vec<FastenerState>,
    /// The ropes.
    pub cables: Vec<Rope>,
    /// [lowest, highest] depth layer.
    pub layers: [i32; 2],
    /// Distance between layers, m.
    pub layer_spacing: f32,
    /// How big the parts feel (build.workshop).
    pub scale: Option<f32>,
}

/// `build.workshop`.
#[derive(JsonSchema)]
pub struct Workshop {
    /// Parts behave as if this many times their size (null: gravity left alone).
    pub scale: Option<f32>,
    /// The gravity now, m/s².
    pub gravity: [f32; 2],
}

/// `build.axle`.
#[derive(JsonSchema)]
pub struct Axle {
    /// "axle" or "motor".
    pub made: String,
    /// The pin (`build.motor {anchor}` runs a motor).
    pub pin: Entity,
    /// The part that turns on it.
    pub part: Entity,
    /// What it turns on (null: the board).
    pub host: Option<Entity>,
    /// Where, [x, y] m (the socket it went through).
    pub pos: [f32; 2],
    /// The part's layer.
    pub layer: i32,
    /// What was done.
    pub note: String,
}

/// `build.fix`.
#[derive(JsonSchema)]
pub struct Fixed {
    /// "screw" or "weld".
    pub made: String,
    /// The fastener's joint entity (`build.delete` removes it).
    pub joint: Entity,
    /// The part and what it is fixed to.
    pub bodies: [Entity; 2],
    /// Where, [x, y] m.
    pub pos: [f32; 2],
    /// What was done.
    pub note: String,
}

/// `build.rope`: the rope, as `build.cable` reads it.
#[derive(JsonSchema)]
pub struct Tied {
    #[serde(flatten)]
    pub rope: Rope,
    /// The rope (`build.cable {cable}`), = `entity`.
    pub cable: Entity,
    /// What was done.
    pub note: String,
}

/// A motor (`build.motors`).
#[derive(JsonSchema)]
pub struct MotorState {
    /// The motor pin (`build.motor {anchor}`).
    pub pin: Entity,
    /// The part it drives.
    pub part: Option<Entity>,
    /// That part's kind.
    pub kind: Option<String>,
    /// What the pin is fixed to (null: the board).
    pub host: Option<Entity>,
    /// Where, [x, y] m.
    pub pos: Option<[f32; 2]>,
    /// Its drive.
    pub motor: PinMotor,
    /// Ropes its part winds (a drum).
    pub winds: Vec<Entity>,
}

/// `build.motors`.
#[derive(JsonSchema)]
pub struct Motors {
    /// The motor pins.
    pub motors: Vec<MotorState>,
}
