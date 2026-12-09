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
    /// Most pins, screws, welds and ropes.
    pub max_connectors: usize,
    /// Most bodies `force: true` may push a part into.
    pub max_forced_overlap: usize,
    /// Parts stay within ±bounds m.
    pub bounds: f32,
    /// Kind files that were skipped (malformed, no body, a missing nested prefab, numbers out
    /// of range; a kind file of a bundle: bundles add no kinds), each with why; left out when
    /// there are none.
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
    /// Its particle recipes (counted, not drawn yet).
    pub particles: Vec<crate::effect::ParticleDef>,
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
    /// What emitted it: impact | destroyed | api, or the name game code gave.
    pub source: String,
    /// The entity it is about (the part that hit, the body destroyed).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity: Option<Entity>,
    /// An impact: what the entity hit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other: Option<Entity>,
    /// The table had the effect when it was emitted.
    pub known: bool,
    /// What became of it.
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
/// others, except the ones still waiting for a frame.
#[derive(Serialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EffectCounters {
    /// Bursts emitted.
    pub emitted: u64,
    /// Not kept: more than 64 in one tick (the strongest are kept), more than 64 waiting
    /// between ticks, or still waiting for a frame when the world was restored or replaced.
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
    /// Particles its recipes would have made (count × strength, rounded up; drawn from stage 3).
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
