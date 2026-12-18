//! What the `build.*` methods return, declared for `rpc.discover` (`result`) and agent programs
//! (the Luau return types of `help("build")`). The handlers build these replies as JSON; debug
//! builds check every reply against its type, and `tests/api_results.rs` calls each method with its
//! example and checks the reply too.
use crate::build::{FastenerKind, PinMotor};
use gv_core::{Entity, JsonSchema, Serialize};
use std::collections::BTreeMap;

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
    /// An item: `build.use` (a hand's use) applies it and it is used up, as the anchor and the
    /// motor are. Not a tool: a tool is a body a hand works (`kit`).
    pub item: bool,
    /// The key (a-z, 0-9) that spawns one at the local player's hand (`meta.kind.key`).
    pub key: Option<String>,
    /// A tool kind: the `tool.Kit` def its body works as (`tool.kit` lists the defs).
    pub kit: Option<String>,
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
    /// A machine kind (several bodies and their connectors, `machine.save` writes one): what it
    /// is made of and the room each body needs. Left out for a part.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<CatalogMachine>,
}

/// A machine kind of the catalog.
#[derive(JsonSchema)]
pub struct CatalogMachine {
    /// Its bodies, each a part (`build.spawn` answers with the first).
    pub bodies: usize,
    /// Its connectors as `max_connectors` counts them (pins and fasteners).
    pub connectors: usize,
    /// Its script entities.
    pub scripts: usize,
    /// It has a root (`machine.Machine`, its kind this kind's name).
    pub root: bool,
    /// How many layers it spans, from the one it is spawned on up.
    pub layers: i32,
    /// The room each body needs: its layer above the one the kind is spawned on, and a box
    /// (half extents, about `center` in the kind's frame) that turns with the kind.
    pub rooms: Vec<CatalogRoom>,
}

/// The room one body of a machine kind needs.
#[derive(JsonSchema)]
pub struct CatalogRoom {
    /// Its layer above the one the kind is spawned on.
    pub layer: i32,
    /// The box's centre in the kind's frame, [x, y] m.
    pub center: [f32; 2],
    /// The box's half extents, m.
    #[serde(rename = "box")]
    pub boxed: [f32; 2],
}

/// A file of a package that was left out, with why: a kind file that is not a kind
/// (`build.catalog`), a materials table that cannot be used (`body.materials`).
#[derive(Serialize, JsonSchema)]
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
    /// Most connectors: pins, ropes and every fastener but a rope's links (screws, welds,
    /// bolts, slides, springs, docks).
    pub max_connectors: usize,
    /// Most bodies `force: true` may push a part into.
    pub max_forced_overlap: usize,
    /// Parts stay within ±bounds m.
    pub bounds: f32,
    /// How many of the kinds are machine kinds (`machine` set: several bodies); left out when
    /// there are none (the reply is what it was before machine kinds).
    #[serde(default, skip_serializing_if = "none_yet")]
    pub machines: usize,
    /// Kind files that were skipped (malformed, no body, a missing nested prefab, numbers out
    /// of range; a kind file of a bundle: bundles add no kinds), each with why; left out when
    /// there are none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Vec<CatalogSkipped>>,
}

fn none_yet(n: &usize) -> bool {
    *n == 0
}

/// `build.spawn`.
#[derive(JsonSchema)]
pub struct Spawned {
    /// The part (or tool item).
    pub entity: Entity,
    /// Every entity it is made of (a rope: its segments; a machine: its bodies, then its
    /// connectors, root and scripts), `entity` first.
    pub entities: Vec<Entity>,
    /// Its kind.
    pub kind: String,
    /// Its depth layer (a machine's lowest).
    pub layer: i32,
    /// A machine kind's root (left out for a part, and for a machine kind without one).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<Entity>,
    /// A machine kind's entities by role (`core.Name`): the first entity of each name in the
    /// order of `entities`, e.g. a battery's `{"battery", "terminal"}`, an electric motor's
    /// `{"housing", "pin", "socket"}`, a button's `{"housing", "cap", "slide", "in", "out"}`.
    /// Left out for a part kind (a rope's segments share one name) and when none has a name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub names: Option<BTreeMap<String, Entity>>,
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
    /// Its drive, for a motor pin (an electric one: what a part locked on it gets at once:
    /// held when it is braked, else free).
    pub motor: Option<PinMotor>,
    /// The part locked on it: {part, joint, socket}.
    pub lock: Option<crate::build::Lock>,
    /// An electric motor's (power.Motor): its throttle, volts, current, speed.
    pub power: Option<PowerPin>,
}

/// An electric motor pin (`power.Motor`) as `build.motor`, `build.motors` and `build.state`
/// show it.
#[derive(Serialize, JsonSchema)]
pub struct PowerPin {
    /// Its controller, -1..=1 (`build.motor {throttle}`; 0: idle).
    pub throttle: f64,
    /// What it does with nothing to drive: hold (its part held still) or free.
    pub idle: crate::power::Idle,
    /// Torque constant, V·s/rad (N·m/A).
    pub k: f64,
    /// Winding resistance, Ω.
    pub resistance: f64,
    /// The volts it is made for, V.
    pub rated: f64,
    /// Its net's volts in the last tick, V.
    pub volts: f64,
    /// The current it drew, A (+ motoring, - generating).
    pub current: f64,
    /// Its part's speed against the pin's host, rad/s.
    pub speed: f64,
    /// Powered: at least a tenth of its rated volts.
    pub on: bool,
    /// Its drive runs (neither held nor free).
    pub running: bool,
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

/// A fastener (`build.state`): a screw, weld, bolt, slide, spring or dock (a rope's own links
/// are not listed).
#[derive(JsonSchema)]
pub struct FastenerState {
    /// Its joint entity (`build.delete` removes it; `joint.info` reads its load).
    pub entity: Entity,
    /// "screw", "weld", "bolt", "slide", "spring" or "dock".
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
    /// The gravity the steps run with, m/s²: 9.81 / scale with a scale (from the first tick on,
    /// also when a scene set it and no tick has run yet), else `physics.set_gravity`'s.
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
    /// The `joint.Stress` it was given (`strength`); left out: none, it never breaks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stress: Option<StressShown>,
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
    /// An electric motor's (power.Motor): its throttle, volts, current, speed.
    pub power: Option<PowerPin>,
}

/// `build.motors`.
#[derive(JsonSchema)]
pub struct Motors {
    /// The motor pins.
    pub motors: Vec<MotorState>,
}

// ------------------------------------------------------------------------------------ body.*

/// `body.materials`.
#[derive(Serialize, JsonSchema)]
pub struct MaterialTable {
    /// The material of a body that states none, or one the table does not have.
    pub default: String,
    /// The materials by name.
    pub materials: BTreeMap<String, crate::body::Material>,
    /// Most materials of a table.
    pub max_materials: usize,
    /// Table files that were left out (malformed, numbers out of range; the table file of a
    /// bundle: bundles add no materials), each with why; left out when there are none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Vec<CatalogSkipped>>,
}

/// `body.define_material`.
#[derive(Serialize, JsonSchema)]
pub struct Defined {
    /// The material.
    pub name: String,
    /// A material of that name was there and is replaced.
    pub replaced: bool,
    /// How many bodies are made of it.
    pub bodies: usize,
    /// How many of them changed (mass, friction, restitution).
    pub changed: usize,
    /// Bodies whose mass could not follow: density × volume is not a mass physics takes
    /// (`body.info` says why). They keep the mass they had.
    pub refused: Vec<Entity>,
}

/// `body.info`, `body.set`: what a body is made of and what that gives it.
#[derive(Serialize, JsonSchema)]
pub struct BodyInfo {
    /// The body.
    pub entity: Entity,
    /// It has a `body.Body`. A collider without one counts as the default material; nothing
    /// of it is written.
    pub body: bool,
    /// The material its `body.Body` states (null without one).
    pub material: Option<String>,
    /// The material it is made of: the stated one when the table has it, else the default.
    pub resolved: String,
    /// The table has the stated material (false: the default stands in for it).
    pub known: bool,
    /// The density of that material, kg/m³.
    pub density: f32,
    /// Its volume, m³ (null: it states none and its physics.MassProps stand as written).
    pub volume: Option<f32>,
    /// Its mass, kg: what the physics world has, else what its physics.MassProps state.
    pub mass: Option<f32>,
    /// Its moment of inertia about its centre of mass, kg·m² (from the same place).
    pub inertia: Option<f32>,
    /// Its centre of mass in its own frame, [x, y] m (from the same place).
    pub center: Option<[f32; 2]>,
    /// The friction of its collider.
    pub friction: f32,
    /// The restitution of its collider.
    pub restitution: f32,
    /// How hard a hit on it must be to be reported (and heard), newtons: the impact threshold
    /// of its collider (null: none; a pair of bodies takes the lower of their two).
    pub impact_threshold: Option<f32>,
    /// The material of its render.Visual ("": the ones baked into its mesh, or no visual).
    pub look: String,
    /// The tags of its material, sorted.
    pub tags: Vec<String>,
    /// The effects its material plays, by event ("impact", "destroy"...): how it sounds when it
    /// is hit and when it breaks up (`effect.info` names what each is).
    pub effects: BTreeMap<String, String>,
    /// What it states itself instead of taking it from its material or its weight: volume,
    /// friction, restitution, look, impact_threshold.
    pub overrides: Vec<String>,
    /// It is marked for destruction (`body.destroy`): the next tick removes it.
    pub destroying: bool,
    /// Why its mass does not follow its volume (density × volume is not a mass physics takes);
    /// left out when everything applies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// `body.destroy`.
#[derive(Serialize, JsonSchema)]
pub struct Destroying {
    /// The body: marked, and removed by the next tick after its `destroyed` signal.
    pub entity: Entity,
    /// The effect it will be announced with: the one given, else its material's `destroy` effect.
    pub effect: Option<String>,
    /// It was marked before this call (which then changed nothing).
    pub already: bool,
}

/// `body.copy`.
#[derive(Serialize, JsonSchema)]
pub struct Copied {
    /// The copy: a new body, at rest, joined to nothing.
    pub entity: Entity,
    /// The body it is a copy of.
    pub of: Entity,
    /// Its kind (`build.Part.kind`).
    pub kind: String,
    /// Its origin, [x, y] in metres.
    pub pos: [f32; 2],
    /// Its rotation, radians CCW: the original's and the turn.
    pub rot: f32,
    /// Its depth layer.
    pub layer: i32,
    /// What the copy does not hold of the original's references to other entities (a part of
    /// the catalog holds none). Its script's `vars` are copied as they are and are not listed.
    pub dropped: Vec<CopyDropped>,
}

/// A reference to another entity that `body.copy` left out of the copy.
#[derive(Serialize, JsonSchema)]
pub struct CopyDropped {
    /// The component NAME.
    pub component: String,
    /// JSON pointer of the field in the component.
    pub pointer: String,
    /// The id it held.
    pub id: String,
    /// "field" (set to null), "element" (taken out of its list) or "component" (the copy has
    /// no such component: it takes no value without that reference).
    pub dropped: String,
}

// ------------------------------------------------------------------------------------ effect.*

/// `effect.emit`.
#[derive(Serialize, JsonSchema)]
pub struct Emitted {
    /// Always true. The reply is the same whatever the effect is and whether anything is heard:
    /// the effects table and the sound are not simulation state, so a script cannot branch on
    /// them. `effect.recent` says what became of the burst.
    pub emitted: bool,
}

/// One effect of `effect.list`.
#[derive(Serialize, JsonSchema)]
pub struct EffectRow {
    /// Its name.
    pub name: String,
    /// What it is, for people.
    pub doc: String,
    /// The file it was read from ("api": defined with effect.define).
    pub file: String,
    /// The package of that file ("": none).
    pub package: String,
    /// How many variants its sound has (0: it has no sound).
    pub variants: usize,
    /// How many particle recipes it has.
    pub particles: usize,
    /// The sound of its loop, as a canonical key (null: it has none; only a stream plays it).
    #[serde(rename = "loop")]
    pub looped: Option<String>,
}

/// `effect.list`.
#[derive(Serialize, JsonSchema)]
pub struct EffectList {
    /// The effects, by name.
    pub effects: Vec<EffectRow>,
    /// How a hit becomes a burst.
    pub impact: crate::effect::ImpactSettings,
    /// Most effects of a table.
    pub max_effects: usize,
    /// Table files that were left out (malformed, a number out of range, a sound that does not
    /// exist; the table file of a bundle: bundles add no effects), each with why; left out
    /// when there are none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Vec<CatalogSkipped>>,
}

/// `effect.info`.
#[derive(Serialize, JsonSchema)]
pub struct EffectInfo {
    /// Its name.
    pub name: String,
    /// What it is, for people.
    pub doc: String,
    /// The file it was read from ("api": defined with effect.define).
    pub file: String,
    /// The package of that file ("": none).
    pub package: String,
    /// Its sound, the variants by their canonical keys (null: silent).
    pub sound: Option<crate::effect::SoundDef>,
    /// Its particle recipes, in the order they are drawn (the last one on top).
    pub particles: Vec<crate::effect::ParticleDef>,
    /// Its loop, the sound by its canonical key (null: none). Only an `effect.Stream` plays it.
    #[serde(rename = "loop")]
    pub looped: Option<crate::effect::LoopDef>,
    /// How soft what sounds like this is, 0..1 (0: hard): what a hit on a material whose
    /// `impact` effect this is takes from the `hard` particle recipes of what hit it.
    pub soft: f32,
    /// The materials of this world that name it, as `<material>.<event>` ("steel.impact").
    pub used_by: Vec<String>,
    /// What it did so far.
    pub stats: EffectCounters,
}

/// `effect.define`.
#[derive(Serialize, JsonSchema)]
pub struct EffectDefined {
    /// An effect of that name was there and is replaced.
    pub replaced: bool,
    /// The effect as it is now.
    pub effect: EffectInfo,
}

/// What became of a burst.
#[derive(Serialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BurstOutcome {
    /// Not decided yet: the next frame starts the sounds.
    Pending,
    /// Its sound was started.
    Played,
    /// Its sound was handed to the mixer and starts when its file is loaded.
    Loading,
    /// The same sound was started for a louder burst in the same frame.
    Merged,
    /// More sounds than a frame starts: the louder ones were.
    Capped,
    /// Older than the ticks a frame hears when one came (a fast-forward; `max_ticks_per_update`
    /// ticks back, 8 by default): not heard.
    TooOld,
    /// There is no audio, or its output is suspended.
    NoAudio,
    /// Nobody would hear it: out of the listener's range, or at volume 0.
    Inaudible,
    /// The effect has no sound.
    Silent,
    /// The table has no effect of that name.
    Unknown,
    /// The mixer did not take it (a sound that failed to load, a full queue).
    Failed,
    /// It gave way to a stronger burst while it waited (more than 64 waiting between ticks).
    Dropped,
    /// A hit of the ticks a scene's parts settle in after it was loaded
    /// (`impact.settle_ticks`): not played.
    Settling,
}

/// One burst of `effect.recent`.
#[derive(Serialize, JsonSchema, Clone, Debug)]
pub struct BurstRecord {
    /// Its number: bursts are numbered as they are kept (pass the last one as `after`).
    pub seq: u64,
    /// The tick it was emitted in (between ticks: the tick that runs next).
    pub tick: u64,
    /// The effect.
    pub effect: String,
    /// Where, world [x, y] m.
    pub pos: [f32; 2],
    /// Its depth layer.
    pub layer: i32,
    /// How strong, 0..1.
    pub strength: f32,
    /// The pitch it was emitted with (a light part is higher).
    pub pitch: f32,
    /// Its direction, a unit vector ([0, 0]: none).
    pub dir: [f32; 2],
    /// What emitted it: impact | destroyed | api | stream_start (a stream seen to turn on: the
    /// sound of its effect, once), or the name game code gave. The emissions of running
    /// streams are not listed here (`effect.streams` counts them).
    pub source: String,
    /// The entity it is about (the part that hit, the body destroyed).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity: Option<Entity>,
    /// An impact: what the entity hit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other: Option<Entity>,
    /// The table had the effect when it was emitted.
    pub known: bool,
    /// The particles it made: for every particle recipe whose `from` its strength reaches,
    /// count × strength, rounded up (0: its effect has none, its strength is under the `from`
    /// of every recipe, it is a hit of a scene that settles, or it is a stream's start).
    pub particles: u32,
    /// What became of its sound.
    pub outcome: BurstOutcome,
    /// The sound chosen for it (canonical key), once a frame decided.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound: Option<String>,
    /// The volume it was played at, before the listener's distance: recipe volume × strength.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<f32>,
    /// The pitch it was played at: recipe pitch × its pitch × jitter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub played_pitch: Option<f32>,
    /// The gain the listener's distance gave, 0..1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gain: Option<f32>,
    /// The mixer voice that plays it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice: Option<u32>,
}

/// `effect.recent`.
#[derive(Serialize, JsonSchema)]
pub struct EffectRecent {
    /// The bursts, oldest first.
    pub bursts: Vec<BurstRecord>,
    /// Pass it as `after` to get only what came later.
    pub next: u64,
    /// Bursts after `after` that are no longer kept (256 are).
    pub missed: u64,
    /// Bursts whose sound the next frame decides.
    pub waiting: usize,
    /// The world's tick now.
    pub tick: u64,
}

/// Counters of bursts. Every burst that was emitted is counted once under exactly one of the
/// others (`particles` aside), except the ones still waiting for a frame.
#[derive(Serialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EffectCounters {
    /// Bursts emitted.
    pub emitted: u64,
    /// Not kept: more than 64 in one tick (the emissions of streams give way first, then the
    /// weakest), more than 64 waiting between ticks, or still waiting for a frame when the
    /// world was restored or replaced.
    pub dropped: u64,
    /// Hits of the ticks a scene's parts settle in after it was loaded: not played.
    pub settling: u64,
    /// Sounds started.
    pub played: u64,
    /// Sounds handed to the mixer that start when their file is loaded.
    pub loading: u64,
    /// The same sound was started for a louder burst in the same frame.
    pub merged: u64,
    /// Over the 12 sounds a frame starts.
    pub capped: u64,
    /// Older than the ticks a frame hears when one came (`max_ticks_per_update` back, 8 by default).
    pub too_old: u64,
    /// No audio, or its output suspended.
    pub no_audio: u64,
    /// Out of the listener's range, or at volume 0.
    pub inaudible: u64,
    /// Effects without a sound.
    pub silent: u64,
    /// Names the table does not have.
    pub unknown: u64,
    /// The mixer did not take the sound.
    pub failed: u64,
    /// Emissions of running streams: particles only, never a sound of their own (what a stream
    /// sounds like is its loop), and not listed in `effect.recent`.
    pub streamed: u64,
    /// Particles its bursts made: counted when a burst is kept, in a tick or between ticks, so
    /// the same with and without frames.
    pub particles: u64,
}

/// What the hits of the simulation came to (`effect.stats`).
#[derive(Serialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImpactCounters {
    /// Impacts physics reported (`physics.Impact`).
    pub seen: u64,
    /// Slower than `min_speed`: nothing.
    pub soft: u64,
    /// The pair made a burst less than `refractory_ticks` ago and this hit was not twice as strong.
    pub chatter: u64,
    /// Neither of the two names an impact effect.
    pub mute: u64,
    /// Impacts that made bursts (one for each of the two that names an effect).
    pub heard: u64,
}

/// `effect.stats`.
#[derive(Serialize, JsonSchema)]
pub struct EffectStats {
    /// All bursts since the start.
    pub total: EffectCounters,
    /// Emits refused before they became bursts: a position, strength or pitch that is no
    /// number, a position beyond 1e6 m, a name longer than 64 bytes.
    pub refused: u64,
    /// The same per effect of the table (an unknown name counts under `total.unknown` only).
    pub effects: BTreeMap<String, EffectCounters>,
    /// What the hits came to.
    pub impacts: ImpactCounters,
    /// The particles: records alive, made, drawn in the last frame.
    pub particles: ParticleStats,
    /// The streams: how many, how many are on, their emissions.
    pub streams: StreamStats,
    /// Bursts whose sound the next frame decides.
    pub waiting: usize,
    /// Bursts `effect.recent` holds.
    pub recent: usize,
    /// Pairs remembered for the chatter rule.
    pub pairs: usize,
    /// on | suspended | absent: whether sounds can be started.
    pub audio: String,
    /// Bursts kept per tick, strongest first.
    pub max_bursts_per_tick: usize,
    /// Sounds started per frame, loudest first.
    pub max_sounds_per_frame: usize,
}

/// The particles of `effect.stats`. `records`, `made`, `records_made` and `records_dropped` are
/// counted in ticks (the same with and without frames, natively and in wasm); `drawn`,
/// `thinned` and `frames` are what the frames did.
#[derive(Serialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParticleStats {
    /// Records alive now: bursts whose particles a frame at this tick could still draw.
    pub records: usize,
    /// Of them, records of the bursts of streams.
    pub stream_records: usize,
    /// Most records alive at once in each half of the pool: this many of the bursts of
    /// streams and this many of all other bursts. In each the oldest gives way.
    pub max_records: usize,
    /// Particles made since the start (the sum of `particles` over the bursts).
    pub made: u64,
    /// Records made since the start: bursts that made particles.
    pub records_made: u64,
    /// Records that gave way while they were alive (more than `max_records` in their half).
    pub records_dropped: u64,
    /// Sprites the last frame that drew particles fed to the renderer.
    pub drawn: usize,
    /// Particles that frame left out to stay within `max_drawn`: the recipes with the most
    /// particles give way first, and a recipe draws the same ones of its particles as long as
    /// they live (so such a frame draws `max_drawn` less those whose own life is over).
    pub thinned: usize,
    /// Of `drawn`, the sprites of `held` recipes: what the streams that are on hold at their
    /// places (the glow of an arc).
    pub held: usize,
    /// Most particles a frame draws.
    pub max_drawn: usize,
    /// Frames that drew particles (0 without a renderer: nothing per particle is computed).
    pub frames: u64,
}

/// The streams of `effect.stats`.
#[derive(Serialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamStats {
    /// Entities with an `effect.Stream`.
    pub streams: usize,
    /// Of them, on.
    pub on: usize,
    /// Emissions since the start (each a burst of particles; the same number in every mode).
    pub emissions: u64,
    /// Emissions left out because a stream would have made more than 4 in one tick.
    pub over_rate: u64,
    /// Streams seen to turn on since the start (each played the sound of its effect once).
    pub started: u64,
    /// Readings of a drive that found no number (an unknown component, a pointer that leads
    /// nowhere or to something that is not a number): the level counted as 0. Counted by the
    /// frames that hold loops.
    pub drive_faults: u64,
}

/// What the loop of a stream does (`effect.streams`).
#[derive(Serialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LoopState {
    /// The stream is not on.
    Off,
    /// The simulation is paused: loops are not held (they fade out, and come back when it runs).
    Paused,
    /// The entity has no `core.Transform2D`: it is nowhere.
    Unplaced,
    /// Beyond the listener's range.
    OutOfEarshot,
    /// Its volume is 0 (the stream's strength, the loop's volume or the drive's).
    Silent,
    /// More loops in earshot than are played: the louder ones are (16 voices; the drive is read
    /// for the 32 loudest before it).
    Capped,
    /// Held, and no voice sounds for it yet: the next frame starts it, or its sound is loading.
    Waiting,
    /// A voice sounds for it.
    Held,
    /// No audio, or its output is suspended.
    NoAudio,
}

/// The drive of a stream as it reads now (`effect.streams`).
#[derive(Serialize, JsonSchema, Clone, Debug)]
pub struct DriveRow {
    /// The component it reads, by name.
    pub component: String,
    /// The JSON pointer of the number in it.
    pub pointer: String,
    /// |the number| × scale, kept within 0..1 (0 when there is no number).
    pub level: f32,
    /// What the opacity of its glow (its effect's `held` recipes) is multiplied by now: the
    /// drive's volume factor at `level`, 0..4 (a lamp driven by its volts: 0 dark, 1 at 9 V).
    pub glow: f32,
    /// Why there is no number, when there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fault: Option<String>,
}

/// The loop of a stream (`effect.streams`).
#[derive(Serialize, JsonSchema, Clone, Debug)]
pub struct LoopRow {
    /// Its sound (canonical key).
    pub sound: String,
    /// What it does now.
    pub state: LoopState,
    /// What it would do with the simulation running and the audio on, by what the state says:
    /// off | unplaced | out_of_earshot | silent | capped | held.
    pub would: LoopState,
    /// The volume it is held at: loop volume × the stream's strength × the drive's volume,
    /// and for a loop that asks for a voice × what the level budget leaves (`budget / asked`
    /// when the loops ask for more than the budget).
    pub volume: f32,
    /// The pitch it is held at: loop pitch × the stream's pitch × the drive's pitch.
    pub pitch: f32,
    /// The gain the listener's distance gives, 0..1.
    pub gain: f32,
    /// The mixer voice that sounds for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice: Option<u32>,
}

/// One stream of `effect.streams`.
#[derive(Serialize, JsonSchema, Clone, Debug)]
pub struct StreamRow {
    /// The entity that has the `effect.Stream`.
    pub entity: Entity,
    /// Its effect.
    pub effect: String,
    /// The table has that effect.
    pub known: bool,
    /// It is on.
    pub on: bool,
    /// Its strength, 0..1.
    pub strength: f32,
    /// Its pitch.
    pub pitch: f32,
    /// Its emissions a second.
    pub rate: f32,
    /// Where it emits, world [x, y] m: the entity's pose with the offset (null: the entity has
    /// no `core.Transform2D`).
    pub pos: Option<[f32; 2]>,
    /// Its direction in the world, a unit vector ([0, 0]: none).
    pub dir: [f32; 2],
    /// Its depth layer.
    pub layer: i32,
    /// Its emissions since the pool was last emptied (a restore, a scene that replaced the world).
    pub emissions: u64,
    /// Its drive as it reads now (absent: it has none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drive: Option<DriveRow>,
    /// Its loop (absent: its effect has none, or the table lacks the effect).
    #[serde(rename = "loop", skip_serializing_if = "Option::is_none")]
    pub looped: Option<LoopRow>,
}

/// `effect.streams`.
#[derive(Serialize, JsonSchema)]
pub struct EffectStreams {
    /// The streams, by entity.
    pub streams: Vec<StreamRow>,
    /// Entities with an `effect.Stream` (the list holds `limit` at most).
    pub total: usize,
    /// Of them, on.
    pub on: usize,
    /// Loops a voice sounds for now.
    pub held: usize,
    /// The simulation is paused: no loop is held.
    pub paused: bool,
    /// on | suspended | absent: whether loops can sound.
    pub audio: String,
    /// Most loops that sound at once (gv_audio's held voices).
    pub max_held: usize,
    /// Most loops whose drive a frame reads: the loudest in earshot before the drive.
    pub max_driven: usize,
    /// What the loops that can have a voice ask for together: the sum of volume × gain over
    /// the `max_held` loudest, before the budget.
    pub asked: f32,
    /// What they may add up to. Over it, every loop is held quieter by the same factor
    /// (`budget / asked`).
    pub budget: f32,
    /// The world's tick now.
    pub tick: u64,
}

// ------------------------------------------------------------------------------------ joint.*

/// What `joint.make` made.
#[derive(JsonSchema)]
pub struct Made {
    /// The kind made: "weld", "screw", "bolt", "hinge", "slide", "spring" or "rope".
    pub made: String,
    /// The connector: a fastener's joint entity, a hinge's pin, a rope (`build.delete` removes
    /// it, `joint.info` reads it).
    pub connector: Entity,
    /// The bodies it joins (one for a hinge, a slide, a spring or a rope end on the board).
    pub bodies: Vec<Entity>,
    /// Where it holds, [x, y] m.
    pub pos: [f32; 2],
    /// What happened, in a line.
    pub note: String,
    /// The `joint.Stress` it was given (`strength`, `stress`); left out: none, it never breaks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stress: Option<StressShown>,
}

/// What a connector carried: sizes (`joint.Stress`).
#[derive(JsonSchema)]
pub struct CarriedShown {
    /// The size of the force, N.
    pub force: f32,
    /// The size of the torque about the connector's point, N·m.
    pub torque: f32,
}

/// The `joint.Stress` of a connector: its limits and what the stress system keeps of its load
/// (`joint.info`, `joint.list`, `joint.set`, `joint.make`).
#[derive(JsonSchema)]
pub struct StressShown {
    /// The force it breaks at, N (null: no force breaks it).
    pub break_force: Option<f32>,
    /// The torque it breaks at, N·m (null: no torque breaks it; never counted for a hinge or
    /// a spring).
    pub break_torque: Option<f32>,
    /// The ticks in a row the load must be over a limit (a tick at k times the limit counts k).
    pub hold: u16,
    /// The effect a break plays instead of `break_<kind>` (null: that one).
    pub effect: Option<String>,
    /// What it carried in the last tick the solver worked on it (a sleeping joint keeps it).
    pub load: CarriedShown,
    /// The largest of each since it was made or `joint.set {reset_peak}`.
    pub peak: CarriedShown,
    /// Ticks in a row over a limit so far; at `hold` the next tick breaks it.
    pub over: u16,
    /// Solved ticks left in which the load is read and not counted (a new Stress, a hinge
    /// whose part was just put on).
    pub quiet: u16,
    /// The torque a weld, a screw or a bolt starts to bend at, N·m (null: it does not bend).
    pub yield_torque: Option<f32>,
    /// The fastest it bends, rad/s: at twice the yield torque or more (0: it does not bend).
    pub bend_rate: f32,
    /// The bend it breaks at, rad (null: bending never breaks it).
    pub max_bend: Option<f32>,
    /// How far it has bent, rad: the sum of the steps its rest angle made. It stays when the
    /// load goes; `joint.set {bent}` puts it elsewhere.
    pub bent: f32,
    /// Its last solved tick made a step: it is bending now.
    pub bending: bool,
    /// How near it is to breaking, as a share of the limit it is nearest (0..; 1 is a limit):
    /// the largest of load.force / break_force, load.torque / break_torque (where the torque
    /// counts) and |bent| / max_bend. 0 without limits. The inspector's gauge and the hint
    /// drawn on a strained connector read it.
    pub strain: f32,
}

/// What `joint.set` left on the connector.
#[derive(JsonSchema)]
pub struct StressSet {
    /// The connector (the pin, when a lock joint was named).
    pub connector: Entity,
    /// Its kind: "weld", "screw", "bolt", "hinge", "slide" or "spring".
    pub kind: String,
    /// Its Stress now; null: none, it never breaks.
    pub stress: Option<StressShown>,
}

/// What `joint.break` wrote: the connector is over its limit, the next tick breaks it.
#[derive(JsonSchema)]
pub struct Breaking {
    /// The connector (the pin, when a lock joint was named).
    pub connector: Entity,
    /// Its kind.
    pub kind: String,
    /// Its count, now equal to `hold`.
    pub over: u16,
    /// The count it breaks at.
    pub hold: u16,
}

/// What a joint applied in the last tick (`joint.info`).
#[derive(JsonSchema)]
pub struct Load {
    /// The force on the second body, [x, y] N (the first gets the opposite).
    pub force: [f32; 2],
    /// Its size, N. For a rope: the tension.
    pub magnitude: f32,
    /// The torque on the second body about the joint's point on it, N·m.
    pub torque: f32,
    /// The value is of the last tick (false: the joint sleeps and keeps an older value, was
    /// just made, or has no joint in the physics world).
    pub solved: bool,
}

/// A connector, or a joint that is none (`joint.info`).
#[derive(JsonSchema)]
pub struct JointInfo {
    /// The connector the entity stands for: itself, the pin of a lock joint, the rope of a
    /// stretch of its drawing. A joint that is no connector is itself.
    pub connector: Entity,
    /// "weld", "screw", "bolt", "hinge", "slide", "spring", "rope", "dock", "link"; "grip" for
    /// the joint of a hand that holds something; "raw" for a `physics.Joint` nothing here made.
    pub kind: String,
    /// The `physics.Joint` entity that carries its load (a hinge with nothing on it has none).
    pub joint: Option<Entity>,
    /// That joint's kind: "fixed", "revolute", "prismatic", "spring" or "rope".
    pub physics: Option<String>,
    /// The first body (a hinge: what the pin is on, null = the board; a slide: what carries
    /// the rail).
    pub a: Option<Entity>,
    /// The second body (a hinge: the part on the pin, null = none; a slide: what slides).
    pub b: Option<Entity>,
    /// Which of `a` and `b` is the board: a point of the board made for the connector (a
    /// rope's, a slide's or a spring's end there), or a hinge's `a` when its pin is the board's.
    pub board: [bool; 2],
    /// What `a` and `b` are, as the inspector names them: the part kind ("block"), else the
    /// body's name ("bench"); null for the board or no body.
    pub kinds: [Option<String>; 2],
    /// Where it holds its first body now, [x, y] m (a hinge: the pin).
    pub pos: Option<[f32; 2]>,
    /// Depth layers of `a` and `b` (null: on every layer, or no body).
    pub layers: [Option<i32>; 2],
    /// What it applied in the last tick.
    pub load: Load,
    /// Its `joint.Stress` (the connector's); left out: none, it never breaks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stress: Option<StressShown>,
}

/// A connector in a list (`joint.list`).
#[derive(JsonSchema)]
pub struct ConnectorRow {
    /// The connector entity.
    pub connector: Entity,
    /// "weld", "screw", "bolt", "hinge", "slide", "spring", "rope" or "dock".
    pub kind: String,
    /// Its first body (a hinge: the host of the pin, null = the board; a rope: where it
    /// starts, null = the board).
    pub a: Option<Entity>,
    /// Its second body (a hinge: the part on the pin; a rope: where it ends).
    pub b: Option<Entity>,
    /// Where it is, [x, y] m.
    pub pos: Option<[f32; 2]>,
    /// Its `joint.Stress`; left out: none, it never breaks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stress: Option<StressShown>,
}

/// The connectors of the world or of one body (`joint.list`).
#[derive(JsonSchema)]
pub struct ConnectorList {
    /// Pins (hinges), fasteners and ropes; a rope's own links are not listed.
    pub connectors: Vec<ConnectorRow>,
    /// Connectors in the whole world, as the limit counts them.
    pub count: usize,
    /// The most there can be.
    pub max: usize,
}

/// What is joined to an entity (`joint.connected`).
#[derive(JsonSchema)]
pub struct ConnectedSet {
    /// The rule asked for.
    pub rule: crate::build::Rule,
    /// The bodies of the set, sorted (the entity itself, unless it is a connector).
    pub bodies: Vec<Entity>,
    /// The connectors the rule followed, sorted (and the entity, when it is one).
    pub connectors: Vec<Entity>,
    /// The set was cut at `max` bodies or connectors: there is more than is listed.
    pub cut: bool,
    /// The most bodies, and the most connectors, a set lists.
    pub max: usize,
}

// ------------------------------------------------------------------------------------ machine

/// A machine's pivot.
#[derive(Serialize, JsonSchema)]
pub struct MachinePivot {
    /// The body it is on.
    pub body: Entity,
    /// The point in that body's frame, [x, y] m.
    pub local: [f32; 2],
    /// Where it is in the world, [x, y] m (null when the body has no pose).
    pub at: Option<[f32; 2]>,
}

/// The machine an entity belongs to (`machine.info`).
#[derive(Serialize, JsonSchema)]
pub struct MachineInfo {
    /// Its root: the entity with machine.Machine (null: it has none yet; machine.root,
    /// machine.name, machine.pivot or machine.script give it one).
    pub root: Option<Entity>,
    /// Its name (null: none).
    pub name: Option<String>,
    /// Its kind (null: none).
    pub kind: Option<String>,
    /// Its pivot (null without a root).
    pub pivot: Option<MachinePivot>,
    /// The pivot body's angle, radians CCW: the root's rotation (null without a root).
    pub rot: Option<f32>,
    /// The costly signals its members send.
    pub listen: Vec<crate::machine::Listen>,
    /// Its bodies, sorted: the members of its root, or (no root) the bodies bound to the entity.
    pub bodies: Vec<Entity>,
    /// Its script entities, sorted.
    pub scripts: Vec<Entity>,
    /// The connectors that belong to it, sorted (a pin: its host's machine, else its part's; a
    /// fastener: the lower root of its two bodies).
    pub connectors: Vec<Entity>,
    /// Plugs riding in its sockets, sorted: bodies docked in a socket of its bodies, bound to
    /// nothing, on a rope, whose ropes tie only it and such plugs (a wire with both plugs in its
    /// sockets).
    /// Not members; `machine.copy` and `machine.save` take them along with their cables.
    pub riders: Vec<Entity>,
    /// How many bodies are bound to it, with those of the machines joined to it.
    pub bound: usize,
    /// The roots of the machines among those bodies (two machines welded together: both).
    pub roots: Vec<Entity>,
    /// The bound set was cut at 2 048 bodies.
    pub cut: bool,
}

/// One machine of `machine.list`.
#[derive(Serialize, JsonSchema)]
pub struct MachineEntry {
    /// Its root (null: bodies bound together that have none).
    pub root: Option<Entity>,
    /// Its name (null: none).
    pub name: Option<String>,
    /// Its kind (null: none).
    pub kind: Option<String>,
    /// Its lowest body: any machine.* method takes it.
    pub body: Entity,
    /// How many bodies it has.
    pub bodies: usize,
    /// How many script entities it has.
    pub scripts: usize,
}

/// The machines of the world (`machine.list`).
#[derive(Serialize, JsonSchema)]
pub struct MachineList {
    /// Those with a root by root, then those without by their lowest body.
    pub machines: Vec<MachineEntry>,
    /// How many there are (more than listed when `truncated`).
    pub count: usize,
    /// The list stopped at `limit`.
    pub truncated: bool,
}

/// A member of a machine (`machine.members`).
#[derive(Serialize, JsonSchema)]
pub struct MachineMember {
    /// The entity.
    pub entity: Entity,
    /// Its name (`core.Name`): its role in the machine.
    pub name: Option<String>,
    /// Its catalog kind (`build.Part.kind`), when it is a part.
    pub kind: Option<String>,
    /// A body (false: a script entity).
    pub body: bool,
    /// The script it runs (`script.Script.src`), when it has one.
    pub script: Option<String>,
    /// Why that script was stopped (`script.Script.error`: an error or a hook over its budget;
    /// null while it runs, and for a body).
    pub error: Option<String>,
}

/// The members of a machine (`machine.members`).
#[derive(Serialize, JsonSchema)]
pub struct MachineMembers {
    /// Its root (null: none; the members are the bodies bound to the entity).
    pub root: Option<Entity>,
    /// The members that fit the filters, sorted.
    pub members: Vec<MachineMember>,
    /// How many.
    pub count: usize,
}

/// The world box around a machine (`machine.bounds`).
#[derive(Serialize, JsonSchema)]
pub struct MachineBounds {
    /// Its root (null: none).
    pub root: Option<Entity>,
    /// Lower-left corner, [x, y] m.
    pub min: [f32; 2],
    /// Upper-right corner, [x, y] m.
    pub max: [f32; 2],
    /// How many bodies the box holds.
    pub bodies: usize,
    /// Bodies without a box (no collider, or its shape is still loading).
    pub without: Vec<Entity>,
    /// The lowest and the highest depth layer of its bodies (null: none has one).
    pub layers: Option<[i32; 2]>,
}

/// `machine.root`.
#[derive(Serialize, JsonSchema)]
pub struct MachineRooted {
    /// The new root.
    pub root: Entity,
    /// Its name.
    pub name: Option<String>,
    /// Its kind.
    pub kind: Option<String>,
    /// Its pivot.
    pub pivot: MachinePivot,
    /// How many bodies became members.
    pub bodies: usize,
}

/// `machine.pivot`.
#[derive(Serialize, JsonSchema)]
pub struct MachinePivotSet {
    /// The machine's root.
    pub root: Entity,
    /// The machine had no root and got one.
    pub rooted: bool,
    /// The pivot now.
    pub pivot: MachinePivot,
}

/// `machine.name`.
#[derive(Serialize, JsonSchema)]
pub struct MachineNamed {
    /// The machine's root.
    pub root: Entity,
    /// The machine had no root and got one.
    pub rooted: bool,
    /// Its name now.
    pub name: Option<String>,
    /// Its kind now.
    pub kind: Option<String>,
}

/// `machine.script`.
#[derive(Serialize, JsonSchema)]
pub struct MachineScript {
    /// The machine's root.
    pub root: Entity,
    /// The machine had no root and got one.
    pub rooted: bool,
    /// The new script entity (a member of the machine, no body): its `on_spawn` runs next tick.
    pub script: Entity,
    /// Its script.
    pub src: String,
    /// Its name (`core.Name`).
    pub name: String,
    /// The machine's listen now.
    pub listen: Vec<crate::machine::Listen>,
}

/// `machine.write_script`.
#[derive(Serialize, JsonSchema)]
pub struct MachineScriptWritten {
    /// The machine's root (null: a dry run of a machine that has none yet).
    pub root: Option<Entity>,
    /// The machine had no root and got one.
    pub rooted: bool,
    /// The script entity that runs the code (a member of the machine, no body); null on a dry
    /// run.
    pub script: Option<Entity>,
    /// A new script entity (its `on_spawn` runs next tick); false: the machine's script of that
    /// name runs the new code from its next hook, with its vars (`on_spawn` does not run again).
    pub added: bool,
    /// The file, `<package>:/scripts/machines/<machine>_<name>.lua`: its `script.Script` src,
    /// which `machine.save` writes into the kind.
    pub src: String,
    /// The package it is in.
    pub package: String,
    /// The script's name (`core.Name`).
    pub name: String,
    /// The machine's listen now.
    pub listen: Vec<crate::machine::Listen>,
    /// The file was written (false: dry_run).
    pub written: bool,
    /// A file was there and the code replaced it (on a dry run: would replace).
    pub replaced: bool,
    /// The hooks the code defines (`on_tick`, `on_<signal>`...).
    pub hooks: Vec<String>,
    /// The other script entities that run the file (copies, spawned kinds, `replace`d
    /// machines): they run the new code too.
    pub others: Vec<Entity>,
}

/// `machine.move`.
#[derive(Serialize, JsonSchema)]
pub struct MachineMoved {
    /// The machine's root (null: it has none).
    pub root: Option<Entity>,
    /// What was put somewhere else: its bodies, its pins of the board and the points of the board
    /// its slides and springs hold, sorted (empty when a sliding move could not start).
    pub moved: Vec<Entity>,
    /// How much of the way it went: 1 all of it, less when a sliding move stopped at something.
    pub fraction: f32,
    /// Where its pivot is now, world [x, y] m.
    pub pos: [f32; 2],
    /// The pivot body's angle now, radians CCW.
    pub rot: f32,
    /// What stopped a sliding move (empty: nothing).
    pub blocked_by: Vec<Entity>,
    /// Bodies whose velocity turned with it (a machine moving in a running simulation).
    pub turned: usize,
}

/// `machine.shift`.
#[derive(Serialize, JsonSchema)]
pub struct MachineShifted {
    /// The machine's root (null: it has none).
    pub root: Option<Entity>,
    /// Its bodies, each one `delta` layers further, sorted.
    pub moved: Vec<Entity>,
    /// Its pins of the board, which changed layer with it.
    pub pins: Vec<Entity>,
    /// The layers it spans now, [lowest, highest].
    pub layers: [i32; 2],
    /// Pins its parts locked onto on the new layers.
    pub locked: Vec<Entity>,
    /// Pins that let a part of it go (it left their layer).
    pub released: Vec<Entity>,
}

/// `machine.copy`.
#[derive(Serialize, JsonSchema)]
pub struct MachineCopied {
    /// The copy's root (null: the original has none, and neither has the copy).
    pub root: Option<Entity>,
    /// The original's root.
    pub of: Option<Entity>,
    /// The copy's bodies, in the order of the original's (`map` pairs them).
    pub bodies: Vec<Entity>,
    /// Every entity copied, [original, copy]: bodies, connectors, the joints that hold parts on
    /// pins, ropes whose every tie is on one of its bodies (with their drawing), roots and
    /// script entities.
    pub map: Vec<[Entity; 2]>,
    /// Ropes tied to one of its bodies and to something that is not (a load, the board), and
    /// docks between one of its sockets and a plug that is not of it (or the other way): a rope
    /// and a dock bind nothing, so they are not copied.
    pub left: Vec<Entity>,
    /// Points of the board made for what held the original to the ground (a weld to the bench
    /// holds the copy to a point of the board at the copied place).
    pub board: Vec<Entity>,
    /// Where the copy's pivot is, world [x, y] m.
    pub pos: [f32; 2],
    /// The copy's pivot body's angle, radians CCW.
    pub rot: f32,
    /// The copy's lowest layer.
    pub layer: i32,
    /// References the copy does not hold (to what is not copied: a rope, a hand); its scripts'
    /// `vars` are copied as they are and not listed.
    pub dropped: Vec<CopyDropped>,
}

/// `machine.delete`.
#[derive(Serialize, JsonSchema)]
pub struct MachineDeleting {
    /// The machine's root (null: it has none).
    pub root: Option<Entity>,
    /// Its bodies, marked (`body.Destroy`): the next tick sends each its `destroyed` signal and
    /// removes it with what hangs on it (fasteners, the pins in it, ropes tied to it).
    pub bodies: Vec<Entity>,
    /// What goes with them at the end of that tick, without a signal: its pins of the board
    /// (and the pins in the ground that hold it), its roots and their script entities.
    pub with: Vec<Entity>,
    /// Its fasteners, which go with their bodies.
    pub connectors: Vec<Entity>,
    /// Bodies that were marked already.
    pub already: Vec<Entity>,
}

/// `machine.save`.
#[derive(Serialize, JsonSchema)]
pub struct MachineSaved {
    /// The kind it is saved as (`build.spawn {kind}` makes it).
    pub kind: String,
    /// The kind file, e.g. "mygame:/prefabs/kinds/cart.prefab.json".
    pub path: String,
    /// The file was written (false: dry_run).
    pub written: bool,
    /// Its bodies (each a `build.Part`).
    pub bodies: usize,
    /// Its connectors (fasteners, pins and the ropes between its bodies; the joints that hold
    /// parts on pins come with them).
    pub connectors: usize,
    /// Its script entities.
    pub scripts: usize,
    /// Ropes tied to one of its bodies and to something that is not (a load, the board), and
    /// docks to plugs that are not of it: not in the kind.
    pub left: Vec<Entity>,
    /// The kind file of that name it writes over (`replace: true`; with `dry_run`, would write
    /// over); null: a new kind.
    pub replaced: Option<String>,
    /// The file's content.
    pub file: serde_json::Value,
}

/// A socket as the `dock.*` methods show it.
#[derive(Serialize, JsonSchema)]
pub struct DockSocket {
    /// The socket entity.
    pub socket: Entity,
    /// The part it is on.
    pub host: Entity,
    /// Where it is, world [x, y] m (null: its host has no pose).
    pub at: Option<[f32; 2]>,
    /// The way out of it, a world unit vector.
    pub dir: Option<[f32; 2]>,
    /// Its host's depth layer: plugs on that layer dock.
    pub layer: Option<i32>,
    /// The tag of the plugs it takes.
    pub accepts: String,
    /// How near a plug must come to dock, m.
    pub reach: f32,
    /// How hard it holds a plug, N.
    pub strength: f32,
    /// It takes plugs.
    pub on: bool,
    /// The plug docked in it (null: free).
    pub plug: Option<Entity>,
    /// The dock connector that holds the plug.
    pub joint: Option<Entity>,
    /// The plug is home (the connector has drawn it to its seat).
    pub seated: bool,
    /// The force the connector carried in the last tick the solver worked on it, N
    /// (`joint.Stress.load.force`; null: free).
    pub load: Option<f32>,
}

/// A plug as the `dock.*` methods show it.
#[derive(Serialize, JsonSchema)]
pub struct DockPlug {
    /// The plug body.
    pub plug: Entity,
    /// What it is: sockets that accept this tag take it.
    pub tag: String,
    /// It docks when it comes within reach.
    pub armed: bool,
    /// Its origin, world [x, y] m.
    pub at: Option<[f32; 2]>,
    /// Its depth layer.
    pub layer: Option<i32>,
    /// The socket it is docked in.
    pub socket: Option<Entity>,
    /// The socket `dock.plug` asked it into (the next tick docks it).
    pub to: Option<Entity>,
    /// The socket it came out of: it docks again once it has been farther than that socket's
    /// reach.
    pub from: Option<Entity>,
}

/// The socket nearest a free plug that takes its tag.
#[derive(Serialize, JsonSchema)]
pub struct DockNearest {
    /// The socket.
    pub socket: Entity,
    /// From the plug's origin to the socket's point, m.
    pub distance: f32,
    /// Why the plug does not dock there in the next tick (null: it does).
    pub why: Option<String>,
}

/// `dock.info`.
#[derive(Serialize, JsonSchema)]
pub struct DockInfo {
    /// The socket asked about, or the one the plug (the connector) is in.
    pub socket: Option<DockSocket>,
    /// The plug asked about, or the one in the socket.
    pub plug: Option<DockPlug>,
    /// For a free plug: the nearest socket of its tag.
    pub nearest: Option<DockNearest>,
}

/// `dock.list`.
#[derive(Serialize, JsonSchema)]
pub struct DockList {
    /// The sockets, by entity (at most `limit`).
    pub sockets: Vec<DockSocket>,
    /// The plugs, by entity (at most `limit`).
    pub plugs: Vec<DockPlug>,
    /// How many sockets the filter kept.
    pub socket_count: usize,
    /// How many plugs the filter kept.
    pub plug_count: usize,
    /// How many plugs are docked in the world.
    pub docked: usize,
}

/// `dock.plug`.
#[derive(Serialize, JsonSchema)]
pub struct DockPlugging {
    /// The plug: at its seat now, asked in (it docks in the next tick).
    pub plug: Entity,
    /// The socket.
    pub socket: Entity,
    /// How far it was moved, m.
    pub moved: f32,
    /// Where its origin is now, world [x, y] m (the socket's point).
    pub at: [f32; 2],
    /// Its angle now, radians CCW (its +x into the socket).
    pub rot: f32,
}

/// `dock.unplug`.
#[derive(Serialize, JsonSchema)]
pub struct DockUnplugging {
    /// The plug.
    pub plug: Entity,
    /// Its socket.
    pub socket: Option<Entity>,
    /// The dock connector asked to break: the next tick breaks it (null: the plug was only
    /// asked in by `dock.plug`, and is no longer).
    pub joint: Option<Entity>,
    /// The connector was asked to break (false: a request of `dock.plug` was taken back).
    pub asked: bool,
}

/// `dock.set`.
#[derive(Serialize, JsonSchema)]
pub struct DockSet {
    /// The entity set.
    pub entity: Entity,
    /// It, when it is a socket.
    pub socket: Option<DockSocket>,
    /// It, when it is a plug.
    pub plug: Option<DockPlug>,
}

/// A watch as the `sense.*` methods show it, with what it reads now.
#[derive(Serialize, JsonSchema)]
pub struct SenseWatch {
    /// The entity it watches and signals.
    pub entity: Entity,
    /// What it reads.
    pub source: crate::sense::Source,
    /// How the reading is compared with `value`.
    pub op: crate::sense::Op,
    /// What it is compared with.
    pub value: f32,
    /// Ticks in a row the comparison must come out the other way before it flips.
    pub hold: u16,
    /// [the signal when it becomes true, when it becomes false] ("": none).
    pub signal: [String; 2],
    /// The boolean field it writes its state into when it flips.
    pub sets: Option<crate::sense::Field>,
    /// Its state: the comparison as the watch has it.
    pub on: bool,
    /// Ticks in a row the comparison has come out the other way.
    pub count: u16,
    /// What it reads now (null: nothing to read).
    pub reading: Option<f32>,
    /// The comparison now (null: nothing to read): the watch flips after `hold` ticks of this
    /// differing from `on`.
    pub holds: Option<bool>,
}

/// `sense.watch`.
#[derive(Serialize, JsonSchema)]
pub struct SenseWatched {
    /// The watch as it is now.
    pub watch: SenseWatch,
    /// The entity had a watch, which this one replaced.
    pub replaced: bool,
}

/// `sense.list`.
#[derive(Serialize, JsonSchema)]
pub struct SenseList {
    /// The watches, by entity (at most `limit`).
    pub watches: Vec<SenseWatch>,
    /// How many watches there are.
    pub count: usize,
    /// How many of them are on.
    pub on: usize,
}

/// A net as the `power.*` methods show it, solved as it is joined now (the sources' charges as
/// they are, the motors' speeds as physics has them).
#[derive(Serialize, JsonSchema)]
pub struct PowerNet {
    /// Its name: its lowest node or wire entity.
    pub net: Entity,
    /// Its voltage, V (0 when it has no conductance: nothing on it conducts).
    pub volts: f64,
    /// It has conductance (a source, a load or a running motor): solved, not skipped.
    pub live: bool,
    /// The current its loads and motoring motors draw, A.
    pub current: f64,
    /// Its nodes (the entities ports and devices name), sorted.
    pub nodes: Vec<Entity>,
    /// Its sources (power.Source), loads, motor pins, by entity.
    pub sources: Vec<Entity>,
    pub loads: Vec<Entity>,
    pub motors: Vec<Entity>,
    /// The wires docked into it and the closed switches that join it.
    pub wires: Vec<Entity>,
    pub switches: Vec<Entity>,
}

/// `power.nets`.
#[derive(Serialize, JsonSchema)]
pub struct PowerNets {
    /// The nets (with a device, a docked wire or a closed switch), by name (at most `limit`).
    pub nets: Vec<PowerNet>,
    /// How many nets there are.
    pub count: usize,
    /// How many of each power component the world has.
    pub sources: usize,
    pub loads: usize,
    pub motors: usize,
    pub switches: usize,
    pub wires: usize,
}

/// `power.info`.
#[derive(Serialize, JsonSchema)]
pub struct PowerInfo {
    /// The entity asked about.
    pub entity: Entity,
    /// Its power.Source (state: the last tick's volts, current and the charge).
    pub source: Option<crate::power::Source>,
    /// That source's EMF now, V (it falls as it drains).
    pub emf: Option<f64>,
    /// Its power.Load.
    pub load: Option<crate::power::Load>,
    /// Its power.Motor (a powered motor pin).
    pub motor: Option<crate::power::Motor>,
    /// Its power.Switch.
    pub switch: Option<crate::power::Switch>,
    /// A watch on it sets the switch (a button, a fuse): a hand's `use` does not flip it.
    pub watched: bool,
    /// Its power.Port (a socket).
    pub port: Option<crate::power::Port>,
    /// The wire it is, or whose plug it is.
    pub wire_entity: Option<Entity>,
    pub wire: Option<crate::power::Wire>,
    /// The nodes the wire's plugs join now ([a's, b's]; null: not docked in a port).
    pub plug_ports: Option<[Option<Entity>; 2]>,
    /// The net its node is in, solved now (a switch: the net of `a`).
    pub net: Option<PowerNet>,
    /// An open switch: the net of `b`.
    pub other: Option<PowerNet>,
}

/// `power.set`.
#[derive(Serialize, JsonSchema)]
pub struct PowerSet {
    /// The switch.
    pub switch: Entity,
    /// What it is now.
    pub closed: bool,
    /// What it was.
    pub was: bool,
    /// A watch sets it (a button, a fuse).
    pub watched: bool,
    /// What was done.
    pub note: String,
}

/// `power.wire`.
#[derive(Serialize, JsonSchema)]
pub struct PowerWire {
    /// The wire: the rope entity, with power.Wire (`build.delete` removes the rope).
    pub wire: Entity,
    /// Its plugs, [a's, b's]: at their seats, docking in the next tick.
    pub plugs: [Entity; 2],
    /// The sockets.
    pub sockets: [Entity; 2],
    /// The rope's length, m.
    pub length: f32,
    /// The plugs were spawned (of `kind`).
    pub spawned: bool,
    /// What was done.
    pub note: String,
}

/// A tool as the `tool.*` methods show it.
#[derive(Serialize, JsonSchema)]
pub struct ToolState {
    /// The tool body.
    pub tool: Entity,
    /// Its def (a name of `tool.Kit`).
    pub def: String,
    /// The kit has its def (false: it does nothing; `tool.kit` lists the defs).
    pub known: bool,
    /// Consumables in it, by kind.
    pub loaded: BTreeMap<String, u32>,
    /// What its def holds, by kind: how many at most.
    pub holds: BTreeMap<String, u32>,
    /// It is being worked (a hand holds work on it, or tool.use asked).
    pub working: bool,
    /// Ticks of work done on the target.
    pub progress: u32,
    /// The verb it works now (null: none).
    pub verb: Option<String>,
    /// The ticks of work that verb takes.
    pub ticks: Option<u32>,
    /// What the work is on (the two bodies of a join, the connector of an unjoin...).
    pub target: Vec<Entity>,
    /// Ticks of work tool.use still asks for (0: a hand drives it).
    pub left: u32,
    /// The body tool.use named.
    pub on: Option<Entity>,
    /// Why the last tick of work did nothing ("" when it did something).
    pub note: String,
    /// Where its tip is, world [x, y] m (null: no def or no pose).
    pub tip: Option<[f32; 2]>,
    /// Where it takes each kind it loads, world [x, y] m: its load verb's `at` (a torch's jaw,
    /// 30 mm behind the tip), else the tip. Empty: it loads nothing (or no def, no pose).
    pub load_at: BTreeMap<String, [f32; 2]>,
    /// Its depth layer.
    pub layer: Option<i32>,
    /// The hand that holds it.
    pub holder: Option<Entity>,
    /// Its def's verbs, in order.
    pub verbs: Vec<String>,
}

/// `tool.list`.
#[derive(Serialize, JsonSchema)]
pub struct ToolList {
    /// The tools, by entity (at most `limit`).
    pub tools: Vec<ToolState>,
    /// How many tools the filter kept.
    pub count: usize,
}

/// `tool.kit`.
#[derive(Serialize, JsonSchema)]
pub struct ToolKit {
    /// This world's tools by name (`tool.Kit`); a world without a kit yet (no tool came) lists
    /// the packages' ones, which it takes with its first tool.
    pub tools: BTreeMap<String, crate::tool::ToolDef>,
    /// The world has a kit of its own (false: `tools` are the packages', not yet in its state).
    pub taken: bool,
    /// The names the packages' tables give (what a world without a kit gets).
    pub packaged: Vec<String>,
    /// Which table file each of the packages' tools came from.
    pub files: BTreeMap<String, String>,
    /// Table files that were left out, with why.
    pub skipped: Vec<CatalogSkipped>,
}

/// `tool.use`.
#[derive(Serialize, JsonSchema)]
pub struct ToolUsed {
    /// The tool.
    pub tool: Entity,
    /// Its def.
    pub def: String,
    /// Ticks of work asked for.
    pub ticks: u32,
    /// The body the work is on.
    pub on: Option<Entity>,
    /// What happens next.
    pub note: String,
}

/// `tool.load`.
#[derive(Serialize, JsonSchema)]
pub struct ToolLoaded {
    /// The tool.
    pub tool: Entity,
    /// The consumable kind.
    pub kind: String,
    /// How many of it the tool holds now.
    pub loaded: u32,
    /// How many it holds at most.
    pub holds: u32,
}

// ------------------------------------------------------------------------------------ editor

/// `editor.state`: the editor as the panels read it, and with `inspect: true` the selection's
/// read-outs (docs/systems/editor.md, "Read-outs").
#[derive(JsonSchema)]
pub struct EditorState {
    /// "stasis" (paused: parts are moved, the edit modes work) or "hand" (the world runs).
    pub mode: String,
    /// The simulation is paused.
    pub paused: bool,
    /// The simulation tick.
    pub tick: u64,
    /// Simulated time, s (the tick times the step).
    pub time: f64,
    /// Simulation speed (1: real time).
    pub timescale: f64,
    /// The selection (null: nothing).
    pub selected: Option<EditorSelected>,
    /// What `editor.start` remembered and `editor.reset` goes back to (null: nothing).
    pub checkpoint: Option<EditorCheckpoint>,
    /// What stasis moves are checked against.
    pub check: crate::editor::Check,
    /// The layer `editor.spawn` uses when it is not given one.
    pub layer: i32,
    /// The lowest and the highest layer.
    pub layers: [i32; 2],
    /// Distance between two layers' planes, m (drawing only).
    pub layer_spacing: f32,
    /// Outcome of the last edit ("moved 3 bodies", "blocked by 9v0"); "" when none.
    pub note: String,
    /// What the last move was blocked by.
    pub blocked_by: Vec<Entity>,
    /// The root of what the pointer drags (null: nothing).
    pub dragging: Option<Entity>,
    /// The pointer over the scene, normalized [0, 1] from the top left (null: not over it).
    pub pointer: Option<[f32; 2]>,
    /// The edit mode: what a click on the scene does in stasis.
    pub edit_mode: crate::modes::Mode,
    /// How the edit mode is used, in a line.
    pub edit_mode_help: String,
    /// The force (N) what Fix, Bolt, Slide and Spring make breaks at (null: never).
    pub strength: Option<f32>,
    /// The points laid so far by a mode of two clicks or more (a rope's, a slide's or a
    /// spring's first), world [x, y] m.
    pub points: Vec<[f32; 2]>,
    /// What the pointer is over, for the edit mode (null: nothing).
    pub hover: Option<crate::modes::Aim>,
    /// Edits that can be undone.
    pub undo: usize,
    /// Edits that can be redone.
    pub redo: usize,
    /// The workshop's scale (`build.workshop`; null: as the scene left it, 1).
    pub scale: Option<f32>,
    /// The last `joint_broke` of the selection or of a connector that held it, whether or not
    /// it was selected then (null: none, or the connector is made again, or the world went back
    /// to before it).
    pub broke: Option<EditorBroke>,
    /// What the tool in the local player's hand says ("torch: no weld rod loaded"; "" when it
    /// holds no tool or the tool has nothing to say). The status line and the hand panel show it.
    pub tool_note: String,
    /// Where that hand is drawn, normalized [0, 1] from the top left (null: no note, or the
    /// hand is off the screen).
    pub tool_note_at: Option<[f32; 2]>,
    /// With `viewport`: the overlay's shapes (the selection's outline, the edit mode's guides),
    /// in viewport points.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlay: Option<Vec<serde_json::Value>>,
    /// With `inspect: true`: the selection's read-outs (null: nothing is selected).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inspect: Option<Option<EditorInspect>>,
}

/// `editor.state`'s `checkpoint`.
#[derive(JsonSchema)]
pub struct EditorCheckpoint {
    /// The tick it was taken at.
    pub tick: u64,
}

/// The selection as `editor.state` describes it: a part, a tool, an item, a pin, a fastener, a
/// rope or (`editor.select {machine: true}`) a machine. Fields that do not apply are left out.
#[derive(JsonSchema)]
pub struct EditorSelected {
    /// The selected entity (a machine: the part it was selected by).
    pub entity: Entity,
    /// "part", "tool", "item", "pin", a fastener's kind ("screw", "weld", "bolt", "slide",
    /// "spring", "dock"), "rope" or "machine".
    pub what: Option<String>,
    /// Its depth layer (a machine: its lowest; null: none).
    pub layer: Option<i32>,
    /// Where it is, world [x, y] m (a machine: its pivot).
    pub pos: [f32; 2],
    /// Its angle, rad, as the simulation has it (a part that turned keeps counting).
    pub rot: f32,
    /// The same in degrees.
    pub deg: f32,
    /// Its `core.Name` (null: none).
    pub name: Option<String>,
    /// A part's kind ("rod_11"), a fastener's kind; a machine's name, else its kind, else
    /// "machine".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// A machine: the kind of the part it was selected by.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// A pin: the body it is on (null: the board).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<Entity>,
    /// A pin: its drive (null: an axle).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub motor: Option<crate::build::PinMotor>,
    /// A pin: the part locked on it (null: none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked: Option<Entity>,
    /// A part: the pins it turns on; a pin: itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub axles: Option<Vec<EditorAxle>>,
    /// A part: the fasteners that hold it, by entity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixed: Option<Vec<EditorFixed>>,
    /// A part: the ropes tied to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ropes: Option<Vec<Entity>>,
    /// A fastener: the two bodies of its joint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bodies: Option<[Entity; 2]>,
    /// A slide: its travel [lo, hi] m (null: unlimited).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub travel: Option<[f32; 2]>,
    /// A slide with a spring: {stiffness, damping, rest} (null: none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sprung: Option<EditorSprung>,
    /// A spring: its rest length, m.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rest_length: Option<f32>,
    /// A spring: N/m.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stiffness: Option<f32>,
    /// A spring: N·s/m.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub damping: Option<f32>,
    /// A rope: where it is tied and runs over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ties: Option<Vec<EditorTie>>,
    /// A rope: its length, m.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<f32>,
    /// A rope: how much hangs from its last point, m.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hang: Option<f32>,
    /// A rope on a drum: the drum's radius, m (null: no drum).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drum: Option<f32>,
    /// A rope on a drum: the drum part (null: no drum).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drum_part: Option<Entity>,
    /// How many bodies and pins move with it in stasis (itself included).
    pub set: usize,
    /// More than the cap are joined to it: it cannot be moved as one.
    pub set_cut: bool,
    /// The root of the machine it is a member of (null: none).
    pub machine_root: Option<Entity>,
    /// A machine: what it is made of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<EditorMachine>,
}

/// A pin as the inspector shows it: what turns on it, on what, and its drive.
#[derive(JsonSchema)]
pub struct EditorAxle {
    /// The pin.
    pub pin: Entity,
    /// The part locked on it (null: none).
    pub part: Option<Entity>,
    /// The body it is on (null: the board).
    pub host: Option<Entity>,
    /// Where it is, world [x, y] m.
    pub pos: Option<[f32; 2]>,
    /// Its drive (null: an axle).
    pub motor: Option<crate::build::PinMotor>,
    /// An electric motor's: its throttle, volts, current, speed (null: not electric).
    pub power: Option<PowerPin>,
}

/// A fastener that holds the selected part.
#[derive(JsonSchema)]
pub struct EditorFixed {
    /// The fastener.
    pub entity: Entity,
    /// "screw", "weld", "bolt", "slide", "spring" or "dock".
    pub kind: String,
    /// How it holds, as the inspector says it: "Screwed", "Welded", "Bolted", "On a slide",
    /// "On a spring", "Docked".
    pub how: String,
    /// The other body ("57v0"), or "the board".
    pub to: String,
    /// What that body is: its kind, else its name; null for the board.
    pub to_kind: Option<String>,
}

/// A slide's spring.
#[derive(JsonSchema)]
pub struct EditorSprung {
    /// N/m.
    pub stiffness: f32,
    /// N·s/m.
    pub damping: f32,
    /// Where it rests along the travel, m.
    pub rest: f32,
}

/// Where a rope is tied or runs over.
#[derive(JsonSchema)]
pub struct EditorTie {
    /// The body.
    pub body: Entity,
    /// The point, world [x, y] m (null: the body has no pose).
    pub pos: Option<[f32; 2]>,
    /// The body is a point of the board made for the rope.
    pub board: bool,
}

/// A selected machine, as `editor.state` describes it.
#[derive(JsonSchema)]
pub struct EditorMachine {
    /// Its root (null: none).
    pub root: Option<Entity>,
    /// Its name (null: none).
    pub name: Option<String>,
    /// Its kind (null: none).
    pub kind: Option<String>,
    /// Its bodies.
    pub bodies: usize,
    /// Its script entities.
    pub scripts: usize,
    /// Bodies and scripts.
    pub members: usize,
    /// Its connectors (fasteners, those to the board or the bench, pins).
    pub connectors: usize,
    /// The body it turns about.
    pub pivot_body: Entity,
}

/// `editor.state`'s `broke`: the `joint_broke` signal's data, when, and the limits the
/// inspector last showed for the connector.
#[derive(JsonSchema)]
pub struct EditorBroke {
    /// The connector that broke (a fastener is gone; a hinge keeps its pin).
    pub joint: Entity,
    /// Its kind ("weld", "screw", "bolt", "hinge", "slide", "spring", "dock").
    pub kind: String,
    /// Where it was, world [x, y] m (null: no point).
    pub pos: Option<[f32; 2]>,
    /// Its first body (null: the board).
    pub a: Option<Entity>,
    /// Its second body (null: none).
    pub b: Option<Entity>,
    /// The force it carried, N.
    pub force: f32,
    /// The torque it carried, N·m.
    pub torque: f32,
    /// Why: "force", "torque", "bent" (it bent to its `max_bend`), or "asked" (`joint.break`).
    pub why: String,
    /// How far it had bent, rad.
    pub bent: f32,
    /// The tick it broke at.
    pub tick: u64,
    /// The limits the inspector last showed for it (null: it was not shown before it broke).
    pub limits: Option<EditorLimits>,
}

/// A connector's limits as the inspector last showed them.
#[derive(JsonSchema)]
pub struct EditorLimits {
    /// N (null: none).
    pub break_force: Option<f32>,
    /// N·m (null: none).
    pub break_torque: Option<f32>,
    /// rad (null: none).
    pub max_bend: Option<f32>,
}

/// `editor.state`'s `inspect`: the selection's read-outs, each a plugin's own reply.
#[derive(JsonSchema)]
pub struct EditorInspect {
    /// The selection they are of.
    pub of: Entity,
    /// The selection's (`role` "self"), then what is read with a part: its pins, sockets and
    /// the connectors that hold it, by entity (at most `MAX_ATTACHED`). Empty for a machine.
    pub reads: Vec<EditorRead>,
    /// Pins, sockets and connectors of the part not read (past `MAX_ATTACHED`).
    pub more: usize,
    /// The rooted machine it is a member of (null: none).
    pub member: Option<EditorMember>,
    /// A selected machine's read-outs (null: the selection is no machine).
    pub machine: Option<EditorMachineReads>,
}

/// One entity's read-outs: each key is there when the entity has a component that calls for
/// it, and is that method's reply.
#[derive(JsonSchema)]
pub struct EditorRead {
    /// The entity read.
    pub entity: Entity,
    /// "self" (the selection), "pin", "socket" or "fixed" (a connector that holds it).
    pub role: String,
    /// What the editor calls it ("part", "pin", "weld"...), "socket", or null.
    pub what: Option<String>,
    /// `body.info {entity}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<BodyInfo>,
    /// `joint.info {joint}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joint: Option<JointInfo>,
    /// `power.info {entity}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power: Option<PowerInfo>,
    /// `dock.info {entity}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dock: Option<DockInfo>,
    /// `tool.info {tool}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolState>,
    /// `sense.info {entity}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch: Option<SenseWatch>,
    /// Its `tool.Spent` (what the tool that made the connector used up).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spent: Option<crate::tool::Spent>,
}

/// The rooted machine a part is a member of.
#[derive(JsonSchema)]
pub struct EditorMember {
    /// Its root.
    pub root: Entity,
    /// Its name (null: none).
    pub name: Option<String>,
    /// Its kind (null: none).
    pub kind: Option<String>,
}

/// A selected machine's read-outs.
#[derive(JsonSchema)]
pub struct EditorMachineReads {
    /// `machine.info {entity}` (null: refused).
    pub info: Option<MachineInfo>,
    /// `machine.bounds {entity}` (null: refused).
    pub bounds: Option<MachineBounds>,
    /// `machine.members {entity, with: ["script.Script"]}`'s `members`, each with its last
    /// error (null: refused).
    pub scripts: Option<Vec<MachineMember>>,
}
