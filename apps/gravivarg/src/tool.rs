//! Tools (docs/systems/tool.md, ADR 0009 §6): a body a hand holds that does work at its tip
//! while the player holds `work`.
//!
//! - `tool.Tool {def, loaded, progress, target, working, note, left, on}` on the tool's body;
//!   `def` names a `tool.ToolDef` of the resource `tool.Kit`, which every world gets from the
//!   `tables/tools.json` of the packages (a mod's row adds or replaces one by name).
//! - A def says where the tip is, how far it reaches, where a hand holds it (a grab snaps it
//!   there), which consumables it holds and its **verbs** ([`verb`]): `load`, `join`, `unjoin`,
//!   `spawn`, `destroy`, `signal`. Each tick of work the first verb that applies runs; when none
//!   does, the tool's `note` says why. A verb done goes through a callable method
//!   (`joint.make`, `build.delete`, `build.spawn`), with that method's checks.
//! - Work comes from a hand (the held control `work`, F) or from `tool.use {tool, on, ticks}`.
//! - Signals `tool_started`, `tool_done`, `tool_refused` and a signal verb's `tool_work` go to
//!   the tool: its own script hears them, and through the relay its machine's scripts.
//!
//! No Rust names a tool or a consumable: torches, screwdrivers, rods and screws are files.
//! Everything a tool is lives in components and the kit; the table read from the packages is
//! runtime (what a world without a kit gets), never state.
use crate::body::{self, Body, Materials};
use crate::build::{self, Anchor, Fastener, PIN_RADIUS, Part, layer_z};
use crate::catalog::Skipped;
use crate::connect::Cable;
use crate::effect::Stream;
use crate::hand::Hand;
use gv_assets::{AssetId, AssetPath, Assets};
use gv_core::{
    App, Component, Deserialize, Entity, JsonSchema, Plugin, Resource, Serialize, Signal, Stage, Transform2D, Value, World, json,
};
use gv_engine::Players;
use gv_physics::{BodyKind, Collider, PhysicsState, RigidBody, Velocity, layers, sync_world};
use gv_render::Visual;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

mod api;
pub mod verb;
pub use verb::{MAX_NAME, MAX_TICKS, Verb, Verbs, spoken};

/// `tool.work` runs in Tick at this order: after `hand.update` (200) set what is worked, before
/// `dock.update` (205) and physics.
pub const WORK_ORDER: i32 = 202;
/// `tool.follow` runs in Tick at this order: after `build.follow` (520) moved the parts.
pub const FOLLOW_ORDER: i32 = 521;
/// The packages' tools: `<package>:/tables/tools.json`.
pub const TABLE_FILE: &str = "/tables/tools.json";
/// The most tools a kit holds.
pub const MAX_TOOLS: usize = 256;
/// The most consumable kinds a tool holds, and the most of one.
pub const MAX_HOLDS: usize = 16;
pub const MAX_CAPACITY: u32 = 999;
/// How near the tip a tool finds what it works on, m.
pub const MIN_REACH: f32 = 0.0005;
pub const MAX_REACH: f32 = 0.05;
/// How far from its origin a tip, a grip or a shown consumable may be, m.
pub const MAX_LOCAL: f32 = 0.5;
/// The most bodies a target lists (a signal verb's bodies at the tip).
pub const MAX_TARGETS: usize = 8;
/// The longest note, bytes.
pub const MAX_NOTE: usize = 256;
/// Emissions a second of the effect stream a verb puts on a tool.
pub const STREAM_RATE: f32 = 20.0;
/// How far in front of its tool a shown consumable is drawn, m (a layer is 8 mm deep).
pub const SHOWN_Z: f32 = 0.002;

// ------------------------------------------------------------------------------------ the kit

/// Where a hand holds a tool: a grab puts this point of the tool on the hand, turned by `angle`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct GripDef {
    /// The point of the tool the hand holds, [x, y] m in its frame (default its origin).
    #[serde(default)]
    pub at: [f32; 2],
    /// The tool's angle to the hand, rad (default 0).
    #[serde(default)]
    pub angle: f32,
}

/// How a loaded consumable is drawn on the tool.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Look {
    /// A mesh (a `render.Visual` mesh: "builtin:/prim/cylinder?r=0.001&h=0.03").
    pub mesh: String,
    /// A material key ("pm/steel_brushed"; empty: the mesh's own).
    #[serde(default)]
    pub material: String,
    /// Where on the tool, [x, y] m in its frame.
    #[serde(default)]
    pub at: [f32; 2],
    /// Its angle on the tool, rad.
    #[serde(default)]
    pub angle: f32,
}

/// A row of `tables/tools.json`: what a tool of this name is and does.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ToolDef {
    /// What it is, for people (512 bytes at most).
    #[serde(default)]
    pub doc: String,
    /// Where it works: [x, y] m in its body's frame, within 0.5 m of its origin.
    pub tip: [f32; 2],
    /// How far from the tip it finds what it works on, m (0.0005..=0.05). A stacked join looks
    /// within 3.5 mm at most (a screw goes in under the tip).
    pub reach: f32,
    /// Where a hand holds it.
    #[serde(default)]
    pub grip: GripDef,
    /// The consumable kinds it holds (part kinds), each with how many at most (1..=999), 16
    /// kinds at most.
    #[serde(default)]
    pub holds: BTreeMap<String, u32>,
    /// What it does, in order (16 at most).
    pub verbs: Verbs,
    /// How a loaded consumable is drawn on it, by kind (one it holds). Left out: not drawn.
    #[serde(default)]
    pub shows: BTreeMap<String, Look>,
}

fn local_ok(p: [f32; 2]) -> bool {
    p.iter().all(|x| x.is_finite() && x.abs() <= MAX_LOCAL)
}

impl ToolDef {
    /// Every rule a def keeps (the same on every write: a table file, `world.set_resource`, a
    /// save).
    pub fn check(&self) -> Result<(), String> {
        if self.doc.len() > 512 {
            return Err(format!("doc is {} bytes, 512 at most", self.doc.len()));
        }
        if !local_ok(self.tip) {
            return Err(format!("tip {:?} must be finite and within {MAX_LOCAL} m of the tool's origin", self.tip));
        }
        if !(self.reach.is_finite() && (MIN_REACH..=MAX_REACH).contains(&self.reach)) {
            return Err(format!("reach {} must be within {MIN_REACH}..={MAX_REACH} m", self.reach));
        }
        if !local_ok(self.grip.at) || !self.grip.angle.is_finite() || self.grip.angle.abs() > 7.0 {
            return Err(format!(
                "grip {{at: {:?}, angle: {}}}: at within {MAX_LOCAL} m of the origin, angle finite (radians, within ±7)",
                self.grip.at, self.grip.angle
            ));
        }
        if self.holds.len() > MAX_HOLDS {
            return Err(format!("holds names {} kinds, {MAX_HOLDS} at most", self.holds.len()));
        }
        for (k, n) in &self.holds {
            verb::check_name("holds", k)?;
            if !(1..=MAX_CAPACITY).contains(n) {
                return Err(format!("holds {n} of '{k}': 1..={MAX_CAPACITY}"));
            }
        }
        for (i, v) in self.verbs.0.iter().enumerate() {
            v.check(&self.holds, &crate::joint::limits_ok).map_err(|why| format!("verbs[{i}]: {why}"))?;
            if let Some(at) = v.at()
                && !local_ok(at)
            {
                return Err(format!("verbs[{i}]: {}: at {at:?} must be finite and within {MAX_LOCAL} m of the tool's origin", v.name()));
            }
        }
        for (k, look) in &self.shows {
            if !self.holds.contains_key(k) {
                return Err(format!("shows '{}', which it does not hold", verb::clip(k)));
            }
            if look.mesh.is_empty() || look.mesh.len() > 256 || look.material.len() > 256 {
                return Err(format!("shows '{k}': mesh 1..=256 bytes, material 256 at most"));
            }
            if !local_ok(look.at) || !look.angle.is_finite() {
                return Err(format!("shows '{k}': at within {MAX_LOCAL} m of the origin, angle finite"));
            }
        }
        Ok(())
    }

    /// The most ticks one of its verbs takes (1 without verbs).
    pub fn longest(&self) -> u32 {
        self.verbs.0.iter().map(Verb::ticks).max().unwrap_or(1).max(1)
    }
}

/// `tool.Kit`: the tools of this world by name. Empty: the world gets the packages' kit before
/// the first tick it holds a tool in (and keeps it: a save keeps its kit). Sparse: left out of
/// images while empty, so a world without tools hashes as it did before there were any.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Kit {
    /// The defs by name (256 at most).
    pub tools: BTreeMap<String, ToolDef>,
}

impl Resource for Kit {
    const NAME: &'static str = "tool.Kit";
    const SPARSE: bool = true;
    fn check_invariants(&self) -> Result<(), String> {
        if self.tools.len() > MAX_TOOLS {
            return Err(format!("{} tools, {MAX_TOOLS} at most", self.tools.len()));
        }
        for (name, def) in &self.tools {
            verb::check_name("tool", name)?;
            def.check().map_err(|why| format!("tool '{name}': {why}"))?;
        }
        Ok(())
    }
}

// ------------------------------------------------------------------------------------ components

/// What the work is on: the verb and the bodies it found.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Target {
    /// The verb's index in the def.
    pub verb: u32,
    /// The bodies (or the connector) it works on, 8 at most.
    pub bodies: Vec<Entity>,
}

/// `tool.Tool`: this body is a tool. Put it on a part (its kind file says so); a hand that
/// grabs it holds it by its grip, and `work` (F) or `tool.use` makes it work at its tip.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    /// Its def: a name of `tool.Kit` (`tool.kit` lists them).
    pub def: String,
    /// Consumables in it, by kind (each 0..=999).
    #[serde(default)]
    pub loaded: BTreeMap<String, u32>,
    /// Ticks of work done on the target so far.
    #[serde(default)]
    pub progress: u32,
    /// What the work is on (null: nothing yet). Another target starts the work again.
    #[serde(default)]
    pub target: Option<Target>,
    /// It is worked: a hand holds `work` on it, or `tool.use` asked for ticks of work.
    #[serde(default)]
    pub working: bool,
    /// Why the last tick of work did nothing ("" when it did something).
    #[serde(default)]
    pub note: String,
    /// Ticks of work `tool.use` still asks for (0: a hand's `work` drives it).
    #[serde(default)]
    pub left: u32,
    /// The body `tool.use {on}` named: the work is only on what includes it.
    #[serde(default)]
    pub on: Option<Entity>,
}
impl Component for Tool {
    const NAME: &'static str = "tool.Tool";
    fn check_invariants(&self) -> Result<(), String> {
        verb::check_name("def", &self.def)?;
        if self.loaded.len() > MAX_HOLDS {
            return Err(format!("loaded names {} kinds, {MAX_HOLDS} at most", self.loaded.len()));
        }
        for (k, n) in &self.loaded {
            verb::check_name("loaded", k)?;
            if *n > MAX_CAPACITY {
                return Err(format!("loaded {n} of '{k}': {MAX_CAPACITY} at most"));
            }
        }
        if self.progress > MAX_TICKS || self.left > MAX_TICKS {
            return Err(format!("progress {} and left {} are ticks of work: {MAX_TICKS} at most", self.progress, self.left));
        }
        if self.target.as_ref().is_some_and(|t| t.bodies.len() > MAX_TARGETS || t.verb as usize >= verb::MAX_LIST) {
            return Err(format!("target: a verb index below {} and {MAX_TARGETS} bodies at most", verb::MAX_LIST));
        }
        if self.note.len() > MAX_NOTE {
            return Err(format!("note is {} bytes, {MAX_NOTE} at most", self.note.len()));
        }
        Ok(())
    }
}

/// `tool.Spent`: what a tool's join used up, on the connector it made: an `unjoin {returns:
/// loaded}` gives exactly that back.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Spent {
    /// By kind (1..=999 each, 16 kinds at most).
    pub uses: BTreeMap<String, u32>,
}
impl Component for Spent {
    const NAME: &'static str = "tool.Spent";
    fn check_invariants(&self) -> Result<(), String> {
        if self.uses.len() > MAX_HOLDS {
            return Err(format!("uses names {} kinds, {MAX_HOLDS} at most", self.uses.len()));
        }
        for (k, n) in &self.uses {
            verb::check_name("uses", k)?;
            if !(1..=MAX_CAPACITY).contains(n) {
                return Err(format!("uses {n} of '{k}': 1..={MAX_CAPACITY}"));
            }
        }
        Ok(())
    }
}

/// `tool.Shown`: a loaded consumable drawn on its tool (an entity of its own with a pose and a
/// visual, no body). `tool.follow` makes, moves and removes it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Shown {
    /// The tool it is on.
    pub tool: Entity,
    /// The consumable kind it shows.
    pub kind: String,
}
impl Component for Shown {
    const NAME: &'static str = "tool.Shown";
    fn check_invariants(&self) -> Result<(), String> {
        verb::check_name("kind", &self.kind)
    }
}

/// `tool.Steady`: `tool.use` holds this tool still where it is while it works it, no hand
/// holding it: its body, dynamic before, is `kinematic_position` until the work ends; then it is
/// dynamic again and the component goes. (A tool that is not dynamic is worked as it is.)
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct Steady {}
impl Component for Steady {
    const NAME: &'static str = "tool.Steady";
}

/// Is `e` a tool (it has `tool.Tool`)?
pub fn is_tool(world: &World, e: Entity) -> bool {
    world.is_registered::<Tool>() && world.has::<Tool>(e)
}

/// Is `e` a tool or what a tool shows loaded? Neither is buildable.
pub fn is_tool_body(world: &World, e: Entity) -> bool {
    world.is_registered::<Tool>() && (world.has::<Tool>(e) || world.has::<Shown>(e))
}

/// The def of the tool `e` (None: no tool, or a def the kit does not have).
pub fn def_of(world: &World, e: Entity) -> Option<ToolDef> {
    let name = world.get::<Tool>(e)?.def.clone();
    world.resource::<Kit>().tools.get(&name).cloned()
}

// ------------------------------------------------------------------------------------ the table

/// The tools of the packages as they were last read, and what they were read from.
#[derive(Default)]
pub(crate) struct Registry {
    tools: Arc<BTreeMap<String, ToolDef>>,
    /// Which file each tool came from.
    files: BTreeMap<String, String>,
    built: bool,
    mounted: Option<u64>,
    sources: Vec<(AssetId, u64)>,
    skipped: Vec<Skipped>,
}

/// A `tables/tools.json`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TableFile {
    /// For people.
    #[serde(default)]
    #[allow(dead_code)]
    doc: Option<String>,
    /// Tools this package adds or replaces, by name.
    #[serde(default)]
    tools: serde_json::Map<String, Value>,
}

/// Why a table file of a bundle is not read (`tool.kit` lists it with this).
pub const BUNDLE_TABLE_REASON: &str =
    "a bundle adds no tools (docs/systems/bundles.md): what a tool does is a package's to say; a world's tool.Kit is its own";

fn up_to_date(reg: &Registry, assets: &Assets) -> bool {
    assets.is_mounted()
        && reg.built
        && reg.mounted == Some(assets.mount_generation())
        && reg.sources.iter().all(|(id, generation)| assets.generation(*id) == *generation)
}

fn table_files(assets: &Assets) -> (Vec<String>, Vec<Skipped>) {
    let (mut files, mut left_out) = (Vec::new(), Vec::new());
    for m in assets.vfs().mounts.iter().filter(|m| m.files.contains_key(TABLE_FILE)) {
        let file = format!("{}:{TABLE_FILE}", m.id);
        if m.is_bundle() {
            left_out.push(Skipped { file, reason: BUNDLE_TABLE_REASON.into() });
        } else {
            files.push(file);
        }
    }
    (files, left_out)
}

/// The tools of one file over `tools`, or why the file is left out (a file is read whole: a
/// bad row leaves the file out and names the row).
fn merged(tools: &BTreeMap<String, ToolDef>, bytes: &[u8]) -> Result<BTreeMap<String, ToolDef>, String> {
    let file: TableFile = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let mut next = tools.clone();
    for (name, row) in file.tools {
        verb::check_name("tool", &name)?;
        let def: ToolDef = serde_json::from_value(row).map_err(|e| format!("tool '{name}': {e}"))?;
        def.check().map_err(|why| format!("tool '{name}': {why}"))?;
        next.insert(name, def);
    }
    if next.len() > MAX_TOOLS {
        return Err(format!("{} tools with the packages below it, {MAX_TOOLS} at most", next.len()));
    }
    Ok(next)
}

/// Bring the packages' kit up to date. True when it is the one the mounted packages give; never
/// reads inside a tick.
pub(crate) fn refresh(app: &App) -> bool {
    let (mounted, (files, mut skipped), warned) = {
        let Some(mut reg) = app.world.runtime_mut::<Registry>() else { return true };
        if body::in_tick(app) {
            return reg.built;
        }
        let Some(assets) = app.world.runtime::<Assets>() else {
            reg.built = true;
            return true;
        };
        if up_to_date(&reg, &assets) {
            return true;
        }
        if !assets.is_mounted() {
            return false;
        }
        (assets.mount_generation(), table_files(&assets), reg.skipped.clone())
    };
    let (mut tools, mut from, mut used) = (BTreeMap::new(), BTreeMap::new(), 0);
    for path in &files {
        let next = match body::read(app, path) {
            Ok(Some(bytes)) => merged(&tools, &bytes),
            Ok(None) => return false,
            Err(why) => Err(why),
        };
        match next {
            Ok(next) => {
                for name in next.keys().filter(|n| tools.get(*n) != next.get(*n)) {
                    from.insert(name.clone(), path.clone());
                }
                tools = next;
                used += 1;
            }
            Err(reason) => skipped.push(Skipped { file: path.clone(), reason }),
        }
    }
    let generations: Vec<(AssetId, u64)> = {
        let Some(assets) = app.world.runtime::<Assets>() else { return false };
        if !assets.is_mounted() || assets.mount_generation() != mounted {
            return false;
        }
        let mut ids = BTreeSet::new();
        for path in &files {
            let Ok(p) = AssetPath::parse(path) else { continue };
            ids.insert(p.id());
            if let Ok(r) = assets.vfs().resolve(&p) {
                ids.insert(r.canonical.id());
            }
        }
        ids.into_iter().map(|id| (id, assets.generation(id))).collect()
    };
    for s in skipped.iter().filter(|s| !warned.contains(s)) {
        log::warn!(target: "tool", "tools table {} left out: {}", s.file, s.reason);
    }
    if !files.is_empty() {
        log::info!(target: "tool", "tools table: {} tool(s) from {used} file(s)", tools.len());
    }
    let Some(mut reg) = app.world.runtime_mut::<Registry>() else { return true };
    reg.tools = Arc::new(tools);
    reg.files = from;
    reg.sources = generations;
    reg.skipped = skipped;
    reg.built = true;
    reg.mounted = Some(mounted);
    true
}

/// The packages' kit as it was last read.
pub fn packaged(world: &World) -> Arc<BTreeMap<String, ToolDef>> {
    world.runtime::<Registry>().map_or_else(Default::default, |r| r.tools.clone())
}

/// Give a world with an empty kit that holds a tool the packages' kit. A world without a tool
/// keeps its kit empty, left out of its image (it hashes as it did before the packages had
/// tools); the first tool that comes, by a spawn, a scene or a script, brings the kit before
/// the next tick. Never inside a tick.
pub(crate) fn fill(app: &App) {
    if body::in_tick(app) || !refresh(app) || !app.world.resource::<Kit>().tools.is_empty() || app.world.store::<Tool>().is_empty() {
        return;
    }
    let tools = packaged(&app.world);
    if !tools.is_empty() {
        app.world.resource_mut::<Kit>().tools = (*tools).clone();
    }
}

/// A new world: its kit is empty again, and it takes the packages' with its first tool
/// (`project.new`). Returns the kit it had.
pub(crate) fn reset(app: &App) -> Kit {
    std::mem::take(&mut *app.world.resource_mut::<Kit>())
}

/// Undo a [`reset`].
pub(crate) fn put_back(app: &App, kit: Kit) {
    *app.world.resource_mut::<Kit>() = kit;
}

// ------------------------------------------------------------------------------------ the hand

/// A hand that grabs tool `tool` holds it by its grip: the tool is put so that its grip point is
/// on the hand, turned by the grip's angle. Returns the grip (point in the tool's frame, angle to
/// the hand) when it was put there; None when the tool has no def, or the pose is taken by
/// something else (the hand then holds it where it touched it).
pub(crate) fn snap(app: &mut App, tool: Entity, hand: Entity, hand_pose: Transform2D) -> Option<([f32; 2], f32)> {
    let grip = def_of(&app.world, tool)?.grip;
    let layer = build::layer_of(&app.world, tool)?;
    let rot = hand_pose.rot + grip.angle;
    let rot = rot - std::f32::consts::TAU * libm::roundf(rot / std::f32::consts::TAU);
    let off = build::rotate(grip.at, rot);
    let to = Transform2D { pos: [hand_pose.pos[0] - off[0], hand_pose.pos[1] - off[1]], rot };
    if !to.pos.iter().all(|x| x.is_finite()) {
        return None;
    }
    sync_world(&mut app.world);
    let blocked = {
        let st = app.world.resource::<PhysicsState>();
        layers::blockers_at(&st, tool, Some(&to), layer, crate::editor::OVERLAP_TOLERANCE)
    };
    if blocked.iter().any(|b| *b != hand && *b != tool) {
        return None;
    }
    app.world.insert(tool, to);
    app.world.insert(tool, Velocity::default());
    Some((grip.at, grip.angle))
}

/// The hand that holds `tool` presses `work` (start: the work begins again) or no longer holds
/// it (stop: the progress is lost, unless another hand that holds the tool holds work). Called
/// by `hand.update` for the tool a hand holds.
pub(crate) fn from_hand(app: &mut App, tool: Entity, pressed: bool, held: bool) {
    let Some(mut t) = app.world.get_cloned::<Tool>(tool) else { return };
    let before = t.clone();
    if pressed {
        t.working = true;
        t.left = 0;
        t.on = None;
        t.progress = 0;
        t.target = None;
    } else if !held && t.working && t.left == 0 && !worked_by_a_hand(&app.world, tool) {
        let def = def_of(&app.world, tool);
        stop(app, tool, &mut t, def.as_ref());
    }
    if t != before {
        app.world.insert(tool, t);
    }
}

/// Does a hand that holds `tool` hold `work` (its player's) in this tick? Two hands may hold one
/// tool: the work goes on while one of them does.
fn worked_by_a_hand(w: &World, tool: Entity) -> bool {
    let Some(players) = w.try_resource::<Players>() else { return false };
    w.store::<Hand>()
        .iter()
        .any(|(_, h)| h.grip.is_some_and(|g| g.target == tool) && players.get(h.player).is_some_and(|i| i.is_held("work")))
}

/// Tool → the hand that holds it (the first by entity).
fn holders(world: &World) -> BTreeMap<Entity, Entity> {
    let mut out = BTreeMap::new();
    for (e, h) in world.store::<Hand>().iter() {
        if let Some(g) = h.grip {
            out.entry(g.target).and_modify(|x: &mut Entity| *x = (*x).min(e)).or_insert(e);
        }
    }
    out
}

/// The hand that holds tool `e`.
pub fn holder(world: &World, e: Entity) -> Option<Entity> {
    holders(world).get(&e).copied()
}

// ------------------------------------------------------------------------------------ the work

/// Where a tool works this tick (`tip`: where the verb at hand works).
#[derive(Clone, Copy)]
struct Ctx {
    tool: Entity,
    holder: Option<Entity>,
    tip: [f32; 2],
    layer: i32,
    rot: f32,
    reach: f32,
    on: Option<Entity>,
}

/// Why a verb does not apply: how far it got (0 nothing for it at the tip, 1 not all of it,
/// 2 everything there but something in the way) and what to tell the player.
type No = (u8, String);

/// A body a tool works on: alive, with a shape and a pose, buildable, not a connector.
fn workable(w: &World, e: Entity) -> bool {
    w.is_alive(e)
        && (w.has::<RigidBody>(e) || w.has::<Collider>(e))
        && build::pose(w, e).is_some()
        && build::buildable(w, e)
        && !w.has::<Anchor>(e)
        && !w.has::<Fastener>(e)
        && !w.has::<Cable>(e)
        && !build::is_board_point(w, e)
}

/// Where the bodies are, for the tools' questions in a tick (what is at a tip): the boxes of
/// the solid colliders, brought up to date with the bodies that moved since they were last read
/// ([`gv_physics::Moves`]) and built again after a restore. Runtime and derived, never state:
/// the work of a tool costs what is near its tip, not the world (docs/systems/tool.md,
/// "Cost").
#[derive(Default)]
struct Near {
    boxes: layers::Boxes,
    /// The log of moves and the entry of it the boxes are up to date with.
    moves: Option<(u64, u64)>,
    /// Physics agrees with the world and the boxes with physics: since the first question of
    /// the tick, no verb was done (a verb goes through a method that may add, remove or move
    /// bodies).
    fresh: bool,
}

impl Near {
    /// Physics in step with the world (a sync only when something it reads was written since
    /// it last agreed), the boxes with physics.
    fn now(&mut self, w: &mut World) {
        if self.fresh {
            return;
        }
        if !gv_physics::in_sync(w) {
            sync_world(w);
        }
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
            }
            None => self.boxes = layers::Boxes::new(&st),
        }
        self.moves = log.map(|log| (log.id(), log.end()));
        self.fresh = true;
    }
}

/// What is within `radius` of the tip on `layer` that a tool works on, nearest first (as far as
/// each other: in entity order).
fn at_tip(app: &mut App, near: &mut Near, c: &Ctx, radius: f32, layer: i32, layered_only: bool) -> Vec<Entity> {
    near.now(&mut app.world);
    let mut not: Vec<Entity> = vec![c.tool];
    not.extend(c.holder);
    let hits = {
        let st = app.world.resource::<PhysicsState>();
        let q = layers::CircleQuery { layer: Some(layer), layered_only, mask: None, exclude: &not, sensors: false };
        let among = near.boxes.near_point(c.tip, radius);
        let mut hits = layers::circle_hits_among(&st, c.tip, radius, &q, &among);
        hits.sort_by(|a, b| a.distance.total_cmp(&b.distance));
        hits
    };
    hits.into_iter().map(|h| h.entity).filter(|e| workable(&app.world, *e)).collect()
}

/// Is `e` joined to anything (a fastener, a pin, a hand's grip)?
fn jointed(app: &mut App, near: &mut Near, e: Entity) -> bool {
    near.now(&mut app.world);
    layers::jointed(&app.world.resource::<PhysicsState>(), e)
}

fn kind_of(w: &World, e: Entity) -> Option<String> {
    w.get::<Part>(e).map(|p| p.kind.clone())
}

fn nothing() -> No {
    (0, "nothing at the tip".to_string())
}

/// The first of `found`, or `on` when it is among them.
fn pick(found: &[Entity], on: Option<Entity>) -> Result<Entity, No> {
    match on {
        Some(on) if found.contains(&on) => Ok(on),
        Some(on) if !found.is_empty() => Err((1, format!("{on} is not at the tip"))),
        _ => found.first().copied().ok_or_else(nothing),
    }
}

fn uses_ok(t: &Tool, uses: &BTreeMap<String, u32>) -> Result<(), No> {
    for (k, n) in uses {
        let have = t.loaded.get(k).copied().unwrap_or(0);
        if have < *n {
            let note = if have == 0 { format!("no {} loaded", spoken(k)) } else { format!("{n} {} needed, {have} loaded", spoken(k)) };
            return Err((2, note));
        }
    }
    Ok(())
}

fn has_tag(w: &World, e: Entity, tag: &str) -> bool {
    let stated = w.get::<Body>(e).map(|b| b.material.clone()).unwrap_or_default();
    w.resource::<Materials>().resolve(&stated).is_some_and(|r| r.material.tags.contains(tag))
}

/// Two bodies side by side at the tip: a dynamic one (or `on`) and the nearest other.
fn touching(app: &mut App, near: &mut Near, c: &Ctx) -> Result<Vec<Entity>, No> {
    let found = at_tip(app, near, c, c.reach, c.layer, false);
    match found.len() {
        0 => return Err(nothing()),
        1 => return Err((1, "only one part at the tip: a join holds two that touch".into())),
        _ => {}
    }
    let w = &app.world;
    let dynamic = |e: Entity| build::is_dynamic(w, e);
    let pair = match c.on {
        Some(on) if !found.contains(&on) => return Err((1, format!("{on} is not at the tip"))),
        Some(on) => found.iter().find(|x| **x != on && (dynamic(on) || dynamic(**x))).map(|o| (on, *o)),
        // In entity order: two parts as near the tip as each other are one target whichever is
        // the nearer in a tick (a tip that wavers across the seam keeps its progress).
        None => found.iter().copied().find(|x| dynamic(*x)).and_then(|a| found.iter().find(|x| **x != a).map(|b| (a.min(*b), a.max(*b)))),
    };
    pair.map(|(a, b)| vec![a, b]).ok_or_else(|| (2, "neither part can move".into()))
}

/// Two bodies stacked under the tip: on the two layers behind the tool, else in front of it.
fn stacked(app: &mut App, near: &mut Near, c: &Ctx) -> Result<Vec<Entity>, No> {
    let r = c.reach.min(PIN_RADIUS);
    // In i64: a tool's layer is data (a component), and may be any i32.
    let on_board = |l: i64| (build::MIN_LAYER as i64..=build::MAX_LAYER as i64).contains(&l);
    let l0 = c.layer as i64;
    let mut partial = false;
    for (l1, l2) in [(l0 - 1, l0 - 2), (l0 + 1, l0 + 2)] {
        let front = if on_board(l1) { at_tip(app, near, c, r, l1 as i32, true).first().copied() } else { None };
        let back = if on_board(l2) { at_tip(app, near, c, r, l2 as i32, true).first().copied() } else { None };
        match (front, back) {
            (Some(f), Some(b)) => {
                if let Some(on) = c.on
                    && on != f
                    && on != b
                {
                    partial = true;
                    continue;
                }
                if !build::is_dynamic(&app.world, f) && !build::is_dynamic(&app.world, b) {
                    return Err((2, "neither part can move".into()));
                }
                return Ok(vec![f, b]);
            }
            (None, None) => {}
            _ => partial = true,
        }
    }
    Err(if partial { (1, "only one part under the tip: a join holds two stacked".into()) } else { nothing() })
}

/// The connector of one of `kinds` nearest the tip, within reach, on the tool's layer or within
/// two of it.
fn connector_at(app: &App, c: &Ctx, kinds: &[String]) -> Result<Entity, No> {
    let w = &app.world;
    let mut best: Option<(f32, Entity)> = None;
    for (j, k, a, b) in build::fasteners(w) {
        if !kinds.iter().any(|x| x == k.name()) {
            continue;
        }
        if let Some(on) = c.on
            && on != j
            && on != a
            && on != b
        {
            continue;
        }
        let near = [a, b].iter().any(|e| build::layer_of(w, *e).is_none_or(|l| (l as i64 - c.layer as i64).abs() <= 2));
        let Some(p) = build::pose(w, j) else { continue };
        let d = build::dist(p.pos, c.tip);
        if near && d <= c.reach && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, j));
        }
    }
    best.map(|(_, j)| j).ok_or_else(nothing)
}

/// The bodies (or the connector) verb `v` would work on now, or why it does not apply.
fn find(app: &mut App, near: &mut Near, c: &Ctx, t: &Tool, def: &ToolDef, v: &Verb) -> Result<Vec<Entity>, No> {
    match v {
        Verb::Load(l) => {
            let of_kind: Vec<Entity> = at_tip(app, near, c, c.reach, c.layer, false)
                .into_iter()
                .filter(|e| build::is_dynamic(&app.world, *e) && kind_of(&app.world, *e).is_some_and(|k| l.kinds.contains(&k)))
                .collect();
            // A consumable joined to something (welded into a frame, on a pin, in a hand) is
            // part of the work: the tool takes only a loose one.
            let mut found = Vec::new();
            let mut fixed = None;
            for e in of_kind {
                if jointed(app, near, e) {
                    fixed = fixed.or(Some(e));
                } else {
                    found.push(e);
                }
            }
            if let (true, Some(f)) = (found.is_empty(), fixed)
                && c.on.is_none_or(|on| on == f)
            {
                let kind = kind_of(&app.world, f).unwrap_or_default();
                return Err((2, format!("the {} at the tip is joined to something: the tool takes a loose one", spoken(&kind))));
            }
            let e = pick(&found, c.on)?;
            let kind = kind_of(&app.world, e).unwrap_or_default();
            let (cap, have) = (def.holds.get(&kind).copied().unwrap_or(0), t.loaded.get(&kind).copied().unwrap_or(0));
            if have >= cap {
                return Err((2, format!("the tool is full: it holds {cap} {}", spoken(&kind))));
            }
            Ok(vec![e])
        }
        Verb::Join(j) => {
            let pair = match j.targets {
                verb::Targets::Touching => touching(app, near, c)?,
                verb::Targets::Stacked => stacked(app, near, c)?,
            };
            if let Some(tag) = &j.needs
                && !pair.iter().all(|e| has_tag(&app.world, *e, tag))
            {
                return Err((2, format!("the parts are not {tag}")));
            }
            // What it needs first (an empty torch says so, wherever it is held).
            uses_ok(t, &j.uses)?;
            // joint.make would refuse it at the end of the work: said before it starts.
            if crate::connect::fixed_together_at(&app.world, pair[0], pair[1], c.tip).is_some() {
                return Err((2, "the two parts are already fixed together here".into()));
            }
            Ok(pair)
        }
        Verb::Unjoin(u) => {
            let j = connector_at(app, c, &u.kinds)?;
            if u.returns == verb::Returns::Loaded
                && let Some(s) = app.world.get::<Spent>(j)
            {
                for (k, n) in &s.uses {
                    let (cap, have) = (def.holds.get(k).copied().unwrap_or(0), t.loaded.get(k).copied().unwrap_or(0));
                    if have + n > cap {
                        return Err((2, format!("no room in the tool for {n} {}", spoken(k))));
                    }
                }
            }
            Ok(vec![j])
        }
        Verb::Spawn(s) => {
            if build::known_catalog(&app.world).get(&s.kind).is_none() {
                return Err((2, format!("there is no part kind '{}' to make", s.kind)));
            }
            uses_ok(t, &s.uses)?;
            Ok(Vec::new())
        }
        Verb::Destroy(d) => {
            let found: Vec<Entity> = at_tip(app, near, c, c.reach, c.layer, false)
                .into_iter()
                .filter(|e| kind_of(&app.world, *e).is_some_and(|k| d.kinds.contains(&k)))
                .collect();
            Ok(vec![pick(&found, c.on)?])
        }
        Verb::Signal(_) => {
            let mut found = at_tip(app, near, c, c.reach, c.layer, false);
            if let Some(on) = c.on
                && !found.contains(&on)
            {
                return Err((1, format!("{on} is not at the tip")));
            }
            found.truncate(MAX_TARGETS);
            Ok(found)
        }
    }
}

/// A method a verb goes through; its refusal is the note (without the method's name).
fn call(app: &mut App, method: &str, params: Value) -> Result<Value, String> {
    app.call(method, params).map_err(|e| e.message.trim_start_matches(&format!("{method}: ")).to_string())
}

fn take(t: &mut Tool, uses: &BTreeMap<String, u32>) {
    for (k, n) in uses {
        if let Some(have) = t.loaded.get_mut(k) {
            *have = have.saturating_sub(*n);
            if *have == 0 {
                t.loaded.remove(k);
            }
        }
    }
}

/// Do verb `v` on `targets`: what `tool_done` says, or why it could not be done.
fn apply(app: &mut App, c: &Ctx, t: &mut Tool, def: &ToolDef, v: &Verb, targets: &[Entity]) -> Result<Value, String> {
    match v {
        Verb::Load(_) => {
            let e = targets[0];
            let kind = kind_of(&app.world, e).unwrap_or_default();
            call(app, "build.delete", json!({"entity": e}))?;
            let n = t.loaded.entry(kind.clone()).or_insert(0);
            *n += 1;
            Ok(json!({"verb": "load", "loaded": kind, "count": *n, "from": e}))
        }
        Verb::Join(j) => {
            let mut p = json!({"kind": j.makes.kind, "a": targets[0], "b": targets[1], "at": c.tip});
            if let Some(s) = j.makes.strength {
                p["strength"] = json!(s);
            }
            if let Some(s) = &j.makes.stress {
                p["stress"] = s.clone();
            }
            let r = call(app, "joint.make", p)?;
            let Ok(made) = serde_json::from_value::<Entity>(r["connector"].clone()) else {
                return Err("joint.make returned no connector".into());
            };
            take(t, &j.uses);
            if !j.uses.is_empty() {
                app.world.insert(made, Spent { uses: j.uses.clone() });
            }
            Ok(json!({"verb": "join", "made": made, "kind": j.makes.kind, "bodies": targets, "used": j.uses}))
        }
        Verb::Unjoin(u) => {
            let j = targets[0];
            let kind = app.world.get::<Fastener>(j).map(|f| f.kind.name()).unwrap_or("");
            let spent = if u.returns == verb::Returns::Loaded { app.world.get_cloned::<Spent>(j) } else { None };
            call(app, "build.delete", json!({"entity": j}))?;
            let mut returned = BTreeMap::new();
            for (k, n) in spent.map(|s| s.uses).unwrap_or_default() {
                let cap = def.holds.get(&k).copied().unwrap_or(0);
                let have = t.loaded.entry(k.clone()).or_insert(0);
                let back = n.min(cap.saturating_sub(*have));
                *have += back;
                if *have == 0 {
                    t.loaded.remove(&k);
                }
                if back > 0 {
                    returned.insert(k, back);
                }
            }
            Ok(json!({"verb": "unjoin", "removed": j, "kind": kind, "returned": returned}))
        }
        Verb::Spawn(s) => {
            let r = call(app, "build.spawn", json!({"kind": s.kind, "pos": c.tip, "layer": c.layer, "rot": c.rot}))?;
            take(t, &s.uses);
            Ok(json!({"verb": "spawn", "made": r["entity"], "kind": s.kind, "used": s.uses}))
        }
        Verb::Destroy(_) => {
            let e = targets[0];
            let kind = kind_of(&app.world, e).unwrap_or_default();
            call(app, "build.delete", json!({"entity": e}))?;
            Ok(json!({"verb": "destroy", "removed": e, "kind": kind}))
        }
        Verb::Signal(s) => Ok(json!({"verb": "signal", "name": s.name})),
    }
}

fn tell(app: &App, tool: Entity, name: &'static str, data: Value) {
    app.send_event(Signal { entity: tool, name: name.into(), data });
}

/// The effect stream of a verb on the tool: `want` on at `at` (the point in the tool's frame
/// where the verb works; put on the tool if it has none of that effect), or every stream of
/// the def's verbs off. Writes only what changes.
fn set_stream(app: &mut App, e: Entity, def: &ToolDef, want: Option<&str>, at: [f32; 2]) {
    let cur = app.world.get_cloned::<Stream>(e);
    let len = (at[0] * at[0] + at[1] * at[1]).sqrt();
    let dir = if len > 1e-6 { [at[0] / len, at[1] / len] } else { [0.0, 1.0] };
    match (want, cur) {
        (Some(effect), Some(s)) if s.effect == effect && s.on && s.offset == at => {}
        (Some(effect), Some(mut s)) if s.effect == effect => {
            s.on = true;
            s.offset = at;
            s.dir = dir;
            app.world.insert(e, s);
        }
        (Some(effect), _) => {
            app.world.insert(
                e,
                Stream { effect: effect.to_string(), on: true, strength: 1.0, pitch: 1.0, rate: STREAM_RATE, offset: at, dir, drive: None },
            );
        }
        (None, Some(mut s)) if s.on && def.verbs.0.iter().any(|v| v.effect() == Some(s.effect.as_str())) => {
            s.on = false;
            app.world.insert(e, s);
        }
        (None, _) => {}
    }
}

/// The work ends: nothing worked, no progress, no target; a verb's effect stream off; a tool
/// `tool.use` held still ([`Steady`]) is let go.
fn stop(app: &mut App, e: Entity, t: &mut Tool, def: Option<&ToolDef>) {
    t.working = false;
    t.progress = 0;
    t.target = None;
    t.left = 0;
    t.on = None;
    if let Some(d) = def {
        set_stream(app, e, d, None, d.tip);
    }
    let_go(app, e);
}

/// `tool.use` holds tool `e` still while it works it ([`Steady`]): a dynamic body no hand holds
/// is made `kinematic_position` where it is. Returns whether it was.
pub(crate) fn hold_still(app: &mut App, e: Entity) -> bool {
    if holder(&app.world, e).is_some() || app.world.has::<Steady>(e) {
        return false;
    }
    let Some(mut rb) = app.world.get_cloned::<RigidBody>(e).filter(|rb| rb.kind == BodyKind::Dynamic) else { return false };
    rb.kind = BodyKind::KinematicPosition;
    app.world.insert(e, rb);
    app.world.insert(e, Velocity::default());
    app.world.insert(e, Steady {});
    true
}

/// A tool held still by `tool.use` ([`Steady`]) is dynamic again, where it is.
fn let_go(app: &mut App, e: Entity) {
    if app.world.remove::<Steady>(e).is_none() {
        return;
    }
    if let Some(mut rb) = app.world.get_cloned::<RigidBody>(e).filter(|rb| rb.kind == BodyKind::KinematicPosition) {
        rb.kind = BodyKind::Dynamic;
        app.world.insert(e, rb);
    }
}

fn clip_note(mut s: String) -> String {
    if s.len() > MAX_NOTE {
        let mut cut = MAX_NOTE - 3;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push_str("...");
    }
    s
}

/// One tick of tool `e`.
fn step(app: &mut App, near: &mut Near, e: Entity, holder: Option<Entity>) {
    let Some(mut t) = app.world.get_cloned::<Tool>(e) else { return };
    let before = t.clone();
    let def = app.world.resource::<Kit>().tools.get(&t.def).cloned();
    if !t.working {
        // Data left a target behind (or a tool held still): tidy it, once.
        if t.progress != 0 || t.target.is_some() || t.left != 0 || t.on.is_some() || app.world.has::<Steady>(e) {
            stop(app, e, &mut t, def.as_ref());
            near.fresh = false;
        }
    } else if let Some(def) = def {
        work(app, near, e, &mut t, holder, &def);
    } else {
        stop(app, e, &mut t, None);
        t.note = clip_note(format!("unknown tool '{}': tool.kit lists the tools", verb::clip(&t.def)));
    }
    if t != before {
        app.world.insert(e, t);
    }
}

fn work(app: &mut App, near: &mut Near, e: Entity, t: &mut Tool, holder: Option<Entity>, def: &ToolDef) {
    if t.left == 0 && holder.is_none() {
        // A hand's work, and no hand holds the tool any more (it was dropped).
        stop(app, e, t, Some(def));
        near.fresh = false;
        return;
    }
    let (Some(pose), Some(layer)) = (build::pose(&app.world, e), build::layer_of(&app.world, e)) else {
        stop(app, e, t, Some(def));
        near.fresh = false;
        t.note = "the tool is on no layer: it works on its own".into();
        return;
    };
    let c = Ctx { tool: e, holder, tip: build::to_world(&pose, def.tip), layer, rot: pose.rot, reach: def.reach, on: t.on };
    // Where verb `v` works: its own point (`at`), else the tip.
    let at = |v: &Verb| v.at().unwrap_or(def.tip);
    let mut best: Option<No> = None;
    let mut chosen: Option<(usize, Vec<Entity>, Ctx)> = None;
    for (i, v) in def.verbs.0.iter().enumerate() {
        let cv = Ctx { tip: build::to_world(&pose, at(v)), ..c };
        match find(app, near, &cv, t, def, v) {
            Ok(targets) => {
                chosen = Some((i, targets, cv));
                break;
            }
            Err(no) => {
                if best.as_ref().is_none_or(|b| no.0 > b.0) {
                    best = Some(no);
                }
            }
        }
    }
    let refused = |app: &App, t: &mut Tool, note: String| {
        let note = clip_note(note);
        if note != t.note {
            tell(app, e, "tool_refused", json!({"note": note, "tip": c.tip, "layer": c.layer}));
        }
        t.note = note;
    };
    let Some((i, targets, c)) = chosen else {
        t.progress = 0;
        t.target = None;
        set_stream(app, e, def, None, def.tip);
        let note = match best {
            None => "this tool has no verbs".to_string(),
            Some((0, _)) => elsewhere(app, near, &c).unwrap_or_else(|| nothing().1),
            Some((_, note)) => note,
        };
        refused(app, t, note);
        count_down(app, near, e, t, def);
        return;
    };
    let v = def.verbs.0[i].clone();
    let target = Target { verb: i as u32, bodies: targets.clone() };
    if t.target.as_ref() != Some(&target) {
        // Work on another target: what the note said was about something else.
        t.progress = 0;
        t.target = Some(target);
        t.note.clear();
    }
    t.progress += 1;
    if t.progress == 1 {
        tell(app, e, "tool_started", json!({"verb": v.name(), "targets": targets, "ticks": v.ticks()}));
    }
    set_stream(app, e, def, v.effect(), at(&v));
    if let Verb::Signal(s) = &v {
        tell(
            app,
            e,
            "tool_work",
            json!({"name": s.name, "tip": c.tip, "layer": c.layer, "targets": targets, "loaded": t.loaded, "holder": holder,
                   "progress": t.progress, "ticks": s.ticks}),
        );
    }
    if t.progress >= v.ticks() {
        let done = apply(app, &c, t, def, &v, &targets);
        // A verb goes through a method that may add, remove or move bodies.
        near.fresh = false;
        match done {
            Ok(done) => {
                tell(app, e, "tool_done", done);
                stop(app, e, t, Some(def));
                return;
            }
            Err(why) => {
                // Refused at the end: it starts on the same target again (while it is worked)
                // and its note stays until it works on another one or does it.
                t.progress = 0;
                set_stream(app, e, def, None, def.tip);
                refused(app, t, why);
            }
        }
    }
    count_down(app, near, e, t, def);
}

/// Nothing at the tip on the tool's layer: is there something under the tip one layer behind
/// or in front (the hand on the wrong layer)? The note that says so.
fn elsewhere(app: &mut App, near: &mut Near, c: &Ctx) -> Option<String> {
    let on_board = |l: i64| (build::MIN_LAYER as i64..=build::MAX_LAYER as i64).contains(&l);
    for (d, way) in [(-1i64, "hop back: Q"), (1, "hop forward: E")] {
        let l = c.layer as i64 + d;
        if on_board(l) && !at_tip(app, near, c, c.reach, l as i32, true).is_empty() {
            return Some(format!("nothing at the tip on layer {}: there are parts under it on layer {l} ({way})", c.layer));
        }
    }
    None
}

/// `tool.use`'s ticks: one less; none left, the work ends.
fn count_down(app: &mut App, near: &mut Near, e: Entity, t: &mut Tool, def: &ToolDef) {
    if t.working && t.left > 0 {
        t.left -= 1;
        if t.left == 0 {
            stop(app, e, t, Some(def));
            near.fresh = false;
        }
    }
}

/// Tick [`WORK_ORDER`]: every tool that is worked does a tick of work, in entity order. Costs
/// nothing in a world without tools, and writes nothing while no tool is worked.
fn work_all(app: &mut App) {
    let mut tools: Vec<Entity> = {
        let store = app.world.store::<Tool>();
        if store.is_empty() {
            return;
        }
        let mut v: Vec<Entity> = store
            .iter()
            .filter(|(_, t)| t.working || t.progress != 0 || t.target.is_some() || t.left != 0 || t.on.is_some())
            .map(|(e, _)| e)
            .collect();
        v.extend(app.world.store::<Steady>().iter().map(|(e, _)| e).filter(|e| store.contains(*e)));
        v
    };
    if tools.is_empty() {
        return;
    }
    tools.sort_unstable();
    tools.dedup();
    let holders = holders(&app.world);
    let mut near = app.world.take_runtime::<Near>().unwrap_or_default();
    near.fresh = false;
    for e in tools {
        step(app, &mut near, e, holders.get(&e).copied());
    }
    app.world.insert_runtime(near);
}

// ------------------------------------------------------------------------------------ shown

/// Tick [`FOLLOW_ORDER`]: what a tool holds is drawn on it while it holds one (a `tool.Shown`
/// entity per kind its def `shows`), at the tool's pose; one whose tool is gone, or no longer
/// holds that kind, goes. Writes only what changes.
fn follow(app: &mut App) {
    let none_shown = app.world.store::<Shown>().is_empty();
    if none_shown && app.world.store::<Tool>().is_empty() {
        return;
    }
    // (tool, kind) → (look, pose, layer)
    let mut want: BTreeMap<(Entity, String), (Look, Transform2D, i32)> = BTreeMap::new();
    {
        let kit = app.world.resource::<Kit>();
        for (e, t) in app.world.store::<Tool>().iter() {
            if t.loaded.values().all(|n| *n == 0) {
                continue;
            }
            let Some(def) = kit.tools.get(&t.def) else { continue };
            let (Some(pose), Some(layer)) = (build::pose(&app.world, e), build::layer_of(&app.world, e)) else { continue };
            for (kind, look) in &def.shows {
                if t.loaded.get(kind).is_some_and(|n| *n > 0) {
                    want.insert((e, kind.clone()), (look.clone(), pose, layer));
                }
            }
        }
    }
    if want.is_empty() && none_shown {
        return;
    }
    let mut have: Vec<(Entity, Entity, String)> = app.world.store::<Shown>().iter().map(|(s, x)| (s, x.tool, x.kind.clone())).collect();
    have.sort_unstable();
    let mut kept: BTreeSet<(Entity, String)> = BTreeSet::new();
    for (s, tool, kind) in have {
        let key = (tool, kind);
        match want.get(&key) {
            Some((look, pose, layer)) if !kept.contains(&key) => {
                put(app, s, look, *pose, *layer);
                kept.insert(key);
            }
            _ => {
                app.world.despawn(s);
            }
        }
    }
    for ((tool, kind), (look, pose, layer)) in want {
        if kept.contains(&(tool, kind.clone())) {
            continue;
        }
        let s = app.world.spawn_named("shown");
        app.world.insert(s, Shown { tool, kind });
        put(app, s, &look, pose, layer);
    }
}

fn shown_visual(look: &Look, layer: i32) -> Visual {
    Visual {
        mesh: look.mesh.clone(),
        material: look.material.clone(),
        z: layer_z(layer) + SHOWN_Z,
        offset: look.at,
        euler: [0.0, 0.0, look.angle],
        ..Default::default()
    }
}

fn put(app: &mut App, s: Entity, look: &Look, pose: Transform2D, layer: i32) {
    if build::pose(&app.world, s) != Some(pose) {
        app.world.insert(s, pose);
    }
    let v = shown_visual(look, layer);
    if app.world.get::<Visual>(s).is_none_or(|x| *x != v) {
        app.world.insert(s, v);
    }
}

// ------------------------------------------------------------------------------------ plugin

/// Tools. Add after the hand, effect and joint plugins.
pub struct ToolPlugin;

impl Plugin for ToolPlugin {
    fn name(&self) -> &'static str {
        "tool"
    }
    fn build(&self, app: &mut App) {
        app.world
            .register::<Tool>("A tool: {def (a tool.Kit name), loaded {kind: n}, progress, target {verb, bodies}, working, note, left, on}. A hand's work (F) or tool.use works it at its tip.")
            .register::<Spent>("What a tool's join used up, on the connector it made: {uses {kind: n}}. unjoin {returns: loaded} gives it back.")
            .register::<Shown>("A loaded consumable drawn on its tool: {tool, kind}. tool.follow makes, moves and removes it.")
            .register::<Steady>("tool.use holds this tool still while it works it: its body is kinematic_position until the work ends, then dynamic again ({}).");
        app.world.register_resource::<Kit>(
            "The tools of this world by name (tables/tools.json of the packages; an empty kit gets theirs before the first tick the world holds a tool in): {tools {name: {doc, tip, reach, grip, holds, verbs, shows}}}.",
        );
        app.world.insert_runtime(Registry::default());
        app.add_system(Stage::Tick, "tool.work", WORK_ORDER, work_all);
        app.add_system(Stage::Tick, "tool.follow", FOLLOW_ORDER, follow);
        app.add_prefetch("tool", fill);
        app.add_loading_gate("tool", |app| usize::from(app.world.runtime::<Registry>().is_some_and(|r| !r.built)));
        // Where files are read at once (native, node) the world has its kit from the start.
        fill(app);
        api::register(app);
    }
}
