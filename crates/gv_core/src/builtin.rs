//! Built-in API methods every App has: engine.*, app.*, sim.*, world.*, entity.*, snapshot.*,
//! log.*, perf.*. Subsystem plugins add their own groups (physics.*, script.*, assets.*, ...).
use crate::{
    ApiError, App, Entity, JsonSchema, Time,
    api::spec,
    snapshot::{fnv1a, hash_hex},
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, rc::Rc};

// ------------------------------------------------------------------------------------------ params

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepParams {
    /// Fixed ticks to run (default 1, max 100000).
    #[serde(default = "one")]
    pub ticks: u64,
    /// Include the state hash after stepping.
    #[serde(default)]
    pub hash: bool,
}
fn one() -> u64 {
    1
}

/// Comparison of a `sim.step_until` condition.
#[derive(Deserialize, Serialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    /// field < value (numbers)
    Lt,
    /// field <= value (numbers)
    Le,
    /// field > value (numbers)
    Gt,
    /// field >= value (numbers)
    Ge,
    /// field == value (numbers compare numerically, anything else as JSON)
    Eq,
    /// field != value
    Ne,
    /// the entity has the component (and the pointer resolves)
    Exists,
    /// the entity, the component or the pointed field is gone
    Missing,
}

#[derive(Deserialize, JsonSchema, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    /// Entity to watch; must exist when the call starts (except for op "missing").
    pub entity: Entity,
    /// Component name, e.g. "core.Transform2D".
    pub component: String,
    /// JSON pointer inside the component, e.g. "/pos/1". Empty = whole value.
    #[serde(default)]
    pub pointer: String,
    pub op: Op,
    /// Value to compare with (a number for lt/le/gt/ge; ignored by exists/missing).
    #[serde(default)]
    pub value: Value,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepUntilParams {
    pub until: Condition,
    /// Give up after this many ticks (default 600 = 10 s at 60 Hz; at most 100000 per call, like
    /// sim.step: call it again to keep waiting).
    #[serde(default = "default_max_ticks")]
    pub max_ticks: u64,
}
fn default_max_ticks() -> u64 {
    600
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimSetParams {
    /// Real-time multiplier for the windowed loop (0.0..=16.0).
    pub timescale: Option<f64>,
    /// Fixed step in seconds (simulation state! changes results).
    pub dt: Option<f32>,
    pub max_ticks_per_update: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SeedParams {
    pub seed: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusParams {
    /// Include the state hash (costs a full snapshot encode).
    #[serde(default)]
    pub hash: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SchemasParams {
    /// Only these component names (default: all).
    pub names: Option<Vec<String>>,
    /// Include resource schemas too.
    #[serde(default)]
    pub resources: bool,
    /// Also show each component's Rust type name (an implementation detail for engine
    /// debugging; never use it as an identifier).
    #[serde(default)]
    pub debug: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceParams {
    pub name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetResourceParams {
    pub name: String,
    pub value: Value,
    /// If set, replace only this JSON pointer inside the resource.
    pub pointer: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryParams {
    /// Entities must have all of these components.
    #[serde(default)]
    pub with: Vec<String>,
    /// ... and none of these.
    #[serde(default)]
    pub without: Vec<String>,
    /// Only entities whose core.Name equals this.
    pub name: Option<String>,
    /// Component values to include per entity (["*"] = all). Default: none (ids + names only).
    #[serde(default)]
    pub include: Vec<String>,
    /// Max entities returned (default 100, at most 10000). Integers are u64 on every platform.
    #[serde(default = "default_limit")]
    pub limit: u64,
    /// Skip this many matches first (paging; `total` says how many there are).
    #[serde(default)]
    pub offset: u64,
}
fn default_limit() -> u64 {
    100
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpawnParams {
    /// Component name → value, e.g. {"core.Transform2D": {"pos": [0, 1]}}.
    #[serde(default)]
    pub components: Map<String, Value>,
    /// Shorthand for the core.Name component.
    pub name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntityParams {
    pub entity: Entity,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetParams {
    pub entity: Entity,
    /// Only these components (default: all).
    pub components: Option<Vec<String>>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetParams {
    pub entity: Entity,
    /// Component name → full value. Inserts or replaces. All-or-nothing.
    pub components: Map<String, Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PatchParams {
    pub entity: Entity,
    pub component: String,
    /// RFC 6901 pointer, e.g. "/pos/0".
    pub pointer: String,
    pub value: Value,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveParams {
    pub entity: Entity,
    pub components: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindParams {
    pub name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SlotParams {
    /// In-memory slot name (lost when the process exits; use save.* for disk).
    pub slot: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiffParams {
    /// Slot name, or "current" (default).
    #[serde(default = "current")]
    pub a: String,
    /// Slot name, or "current" (default).
    #[serde(default = "current")]
    pub b: String,
    /// Numbers closer than this are equal (default 0 = exact).
    #[serde(default)]
    pub eps: f64,
    /// Most field changes reported, and most entities per spawned/despawned/added/removed list
    /// (default 200, 1..=10000); `truncated` says when something was left out.
    #[serde(default = "default_max_changes")]
    pub max_changes: u64,
}
fn current() -> String {
    "current".into()
}
fn default_max_changes() -> u64 {
    200
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportParams {
    /// Slot to export (default: current state).
    pub slot: Option<String>,
    /// "json" (readable, opaque resources elided unless full=true) or "postcard" (base64, exact).
    #[serde(default = "json_fmt")]
    pub format: String,
    /// JSON only: include opaque resources (can be large).
    #[serde(default)]
    pub full: bool,
}
fn json_fmt() -> String {
    "json".into()
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportParams {
    /// "json" or "postcard" (base64 string).
    pub format: String,
    pub data: Value,
    /// Store into this slot instead of replacing the current state.
    pub slot: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TailParams {
    /// Only records with seq > after (use the returned cursor). Omit for the latest `limit`.
    pub after: Option<u64>,
    /// Max records (default 50, 1..=1000).
    #[serde(default = "default_tail")]
    pub limit: u64,
    /// Minimum level: error|warn|info|debug|trace (default info).
    #[serde(default = "info")]
    pub level: String,
    /// Target prefix filter, e.g. "physics" or "script".
    pub target: Option<String>,
}
fn default_tail() -> u64 {
    50
}
fn info() -> String {
    "info".into()
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MarkParams {
    pub text: String,
}

// ------------------------------------------------------------------------------------------ runtime

/// In-memory snapshot slots (runtime, not serialized). Cheap to clone: an atomic `rpc.batch`
/// keeps a copy to roll back to.
#[derive(Default, Clone)]
pub struct SnapshotSlots(pub BTreeMap<String, Rc<Vec<u8>>>);

/// An in-memory snapshot slot.
#[derive(Serialize, JsonSchema)]
struct SlotInfo {
    /// Its name.
    slot: String,
    /// The tick it holds.
    tick: u64,
    /// Size of the image.
    bytes: usize,
    /// Hash of the image (not the state hash).
    hash: String,
}

// ------------------------------------------------------------------------------------------ results

/// Where the simulation is (`sim.status`, and the start of every `sim.*` reply).
#[derive(Serialize, JsonSchema)]
pub struct SimStatus {
    /// Ticks run since the world began (part of the state: restores bring it back).
    pub tick: u64,
    /// Real-time ticking is paused (sim.step still works).
    pub paused: bool,
    /// Real-time speed (1 = real time).
    pub timescale: f64,
    /// Seconds per tick.
    pub dt: f32,
    /// Live entities.
    pub entities: usize,
    /// The last system panic (sim.resume clears it).
    pub last_panic: Option<String>,
    /// Simulation-critical loads still pending, by loading gate (empty: none; no tick runs
    /// until they are done).
    pub loading: BTreeMap<String, usize>,
    /// Who holds the simulation right now (`agent.run`): nobody else may change it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_by: Option<String>,
    /// State hash (equal hashes = identical state), when asked for (and after a restore).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
}

/// `sim.step`: the status after the ticks, and how many ran.
#[derive(Serialize, JsonSchema)]
pub struct StepResult {
    #[serde(flatten)]
    pub status: SimStatus,
    /// Ticks run by this call.
    pub ticks_run: u64,
    /// Wall time of the call, ms.
    pub wall_ms: f64,
    /// Why it stopped before running every tick: "loading" or "panic" (null: it ran them all).
    pub stopped: Option<crate::Stopped>,
    /// What to do after stopping early.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// `sim.step_until`: whether the condition was met, after how many ticks.
#[derive(Serialize, JsonSchema)]
pub struct StepUntilResult {
    #[serde(flatten)]
    pub status: SimStatus,
    /// The condition held (before the first tick or after the last one).
    pub met: bool,
    /// Ticks run by this call.
    pub ticks_run: u64,
    /// Why it stopped early: "loading" or "panic" (null: met, or max_ticks ran).
    pub stopped: Option<crate::Stopped>,
    /// What to do after stopping early.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// The watched value, when met.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// The watched value at the last tick, when not met (null: entity, component or field gone).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_value: Option<Value>,
}

/// A restore (`snapshot.load`, `snapshot.import`): the status with the hash, and what the
/// restore had to do beyond a plain load.
#[derive(Serialize, JsonSchema)]
pub struct Restored {
    #[serde(flatten)]
    pub status: SimStatus,
    /// Rows dropped, data kept as orphans, resources reset, plugin rebuilds (empty: none).
    pub notes: Vec<String>,
}

/// `snapshot.import` into a slot.
#[derive(Serialize, JsonSchema)]
struct SlotImported {
    #[serde(flatten)]
    slot: SlotInfo,
    /// What decoding the image had to do (dropped rows, orphan data...).
    notes: Vec<String>,
}

/// `snapshot.import`: into a slot, or into the current state.
#[derive(Serialize, JsonSchema)]
#[serde(untagged)]
enum Imported {
    Slot(SlotImported),
    Current(Restored),
}

/// `snapshot.export` as postcard.
#[derive(Serialize, JsonSchema)]
struct PostcardExport {
    /// "postcard".
    format: String,
    /// Size of the image.
    bytes: usize,
    /// Hash of the image.
    hash: String,
    /// The image, base64.
    data: String,
}

/// `snapshot.export`: the JSON image (`{format, tick, alloc, components, resources, ...}`), or
/// the postcard one.
#[derive(Serialize, JsonSchema)]
#[serde(untagged)]
enum Exported {
    Postcard(PostcardExport),
    Json(Value),
}

/// `snapshot.hash`.
#[derive(Serialize, JsonSchema)]
struct HashResult {
    /// The current tick.
    tick: u64,
    /// State hash (equal hashes = identical state).
    hash: String,
}

/// `snapshot.delete`.
#[derive(Serialize, JsonSchema)]
struct Deleted {
    /// There was such a slot.
    deleted: bool,
}

/// `sim.seed`.
#[derive(Serialize, JsonSchema)]
struct Seeded {
    /// The new seed.
    seed: u64,
}

/// `entity.spawn`, `entity.set`: the entity and the components it has now.
#[derive(Serialize, JsonSchema)]
struct EntityComponents {
    /// The entity.
    entity: Entity,
    /// Names of all its components, sorted.
    components: Vec<String>,
}

/// `entity.get`.
#[derive(Serialize, JsonSchema)]
struct EntityValues {
    /// The entity.
    entity: Entity,
    /// Component name → value (all of them, or the ones asked for).
    components: BTreeMap<String, Value>,
}

/// `entity.patch`.
#[derive(Serialize, JsonSchema)]
struct Patched {
    /// The entity.
    entity: Entity,
    /// The component.
    component: String,
    /// The whole component after the change.
    value: Value,
}

/// `entity.remove`.
#[derive(Serialize, JsonSchema)]
struct Removed {
    /// The entity.
    entity: Entity,
    /// The components it had and lost (names it did not have are not listed).
    removed: Vec<String>,
}

/// `entity.despawn`.
#[derive(Serialize, JsonSchema)]
struct Despawned {
    /// The entity, now gone.
    despawned: Entity,
}

/// `entity.find`.
#[derive(Serialize, JsonSchema)]
struct Found {
    /// Entities with that name, in store order.
    entities: Vec<Entity>,
}

fn entity_components(app: &App, e: Entity) -> EntityComponents {
    EntityComponents { entity: e, components: app.world.components_of(e).into_iter().map(String::from).collect() }
}

fn slot_info(app: &App, slot: &str, bytes: &[u8]) -> SlotInfo {
    let tick = app.world.decode_postcard(bytes).map(|w| w.tick).unwrap_or(0);
    SlotInfo { slot: slot.into(), tick, bytes: bytes.len(), hash: hash_hex(fnv1a(bytes)) }
}

fn get_slot(app: &App, slot: &str) -> Result<Rc<Vec<u8>>, ApiError> {
    let slots = app.world.runtime::<SnapshotSlots>();
    match slots.as_ref().and_then(|s| s.0.get(slot)) {
        Some(b) => Ok(b.clone()),
        None => {
            let known: Vec<String> = slots.map(|s| s.0.keys().cloned().collect()).unwrap_or_default();
            Err(ApiError::not_found("snapshot slot", format!("'{slot}'"))
                .with("slots", json!(known))
                .hint("snapshot.save {\"slot\": \"name\"} first"))
        }
    }
}

fn not_in_stage(app: &App, what: &str) -> Result<(), ApiError> {
    match app.running_stage() {
        Some(st) => Err(ApiError::bad_state(format!("{what} cannot run inside a system ({st:?} stage)"))
            .hint("call it from the control plane between ticks, not from a script/system")),
        None => Ok(()),
    }
}

/// Refuse a condition that can never be met before running any tick: unknown component,
/// malformed pointer, non-numeric value for an ordering op, or an entity that does not exist
/// (unless the op is `missing`).
pub fn check_condition(app: &App, c: &Condition) -> Result<(), ApiError> {
    if app.world.registry().info(&c.component).is_none() {
        return Err(crate::ReflectError::UnknownComponent {
            name: c.component.clone(),
            similar: app.world.registry().similar_components(&c.component),
        }
        .into());
    }
    if !c.pointer.is_empty() && !c.pointer.starts_with('/') {
        return Err(ApiError::invalid(format!("pointer '{}' must be empty (whole value) or start with '/'", c.pointer))
            .with("field", json!("until.pointer"))
            .hint("JSON pointer into the component, e.g. \"/pos/1\"; entity.get shows the value"));
    }
    if matches!(c.op, Op::Lt | Op::Le | Op::Gt | Op::Ge) && !c.value.is_number() {
        return Err(ApiError::invalid(format!("op {:?} compares numbers; value is {}", c.op, c.value))
            .with("field", json!("until.value"))
            .hint("give a number, or use eq/ne to compare other JSON values"));
    }
    if c.op != Op::Missing && !app.world.is_alive(c.entity) {
        return Err(crate::ReflectError::NoSuchEntity(c.entity).into());
    }
    Ok(())
}

/// The watched field's current value (`None`: entity, component or pointer missing).
fn condition_field(app: &App, c: &Condition) -> Result<Option<Value>, ApiError> {
    let v = match app.world.get_json(c.entity, &c.component) {
        Ok(v) => v,
        Err(crate::ReflectError::MissingComponent { .. }) | Err(crate::ReflectError::NoSuchEntity(_)) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    Ok(if c.pointer.is_empty() { Some(v) } else { v.pointer(&c.pointer).cloned() })
}

/// Evaluate a step_until condition.
pub fn eval_condition(app: &App, c: &Condition) -> Result<bool, ApiError> {
    let field = condition_field(app, c)?;
    match c.op {
        Op::Exists => return Ok(field.is_some()),
        Op::Missing => return Ok(field.is_none()),
        _ => {}
    }
    let Some(field) = field else { return Ok(false) };
    if matches!(c.op, Op::Eq | Op::Ne) && !(field.is_number() && c.value.is_number()) {
        let eq = field == c.value;
        return Ok(if c.op == Op::Eq { eq } else { !eq });
    }
    let (Some(x), Some(y)) = (field.as_f64(), c.value.as_f64()) else {
        return Err(ApiError::invalid(format!("condition op {:?} needs numbers; the field is {field}", c.op))
            .hint("point at a numeric field (entity.get shows the value) or use eq/ne"));
    };
    Ok(match c.op {
        Op::Lt => x < y,
        Op::Le => x <= y,
        Op::Gt => x > y,
        Op::Ge => x >= y,
        Op::Eq => x == y,
        Op::Ne | Op::Exists | Op::Missing => x != y,
    })
}

/// `sim.step` for callers that run the rest in later frames (agent programs): up to `ticks`
/// ticks (at most 100000), refused like the method while content loads, stopping early like it
/// and also once the wall clock passes `deadline` after a tick (see
/// [`App::step_checked_until`]). Replies like `sim.step` (without the hash).
pub fn step_for(app: &mut App, ticks: u64, deadline: f64) -> Result<Value, ApiError> {
    not_in_stage(app, "sim.step")?;
    gate_open(app, "sim.step")?;
    if ticks > 100_000 {
        return Err(ApiError::invalid("ticks must be <= 100000 per call").hint("call sim.step repeatedly"));
    }
    let t0 = crate::perf::now();
    let (ran, stopped) = app.step_checked_until(ticks, deadline);
    Ok(to_json(step_result(app, false, ran, t0, stopped)))
}

fn step_result(app: &App, hash: bool, ran: u64, t0: f64, stopped: Option<crate::Stopped>) -> StepResult {
    StepResult {
        status: status(app, hash),
        ticks_run: ran,
        wall_ms: ((crate::perf::now() - t0) * 1e5).round() / 100.0,
        stopped,
        hint: stopped_hint(stopped),
    }
}

fn to_json<T: Serialize>(v: T) -> Value {
    serde_json::to_value(v).unwrap_or_default()
}

/// `sim.step_until`, also for callers that continue in later frames: stops once the wall clock
/// passes `deadline` after a tick (unmet, no `stopped` reason: call again for the rest). With
/// `check: false` the condition is not checked up front (a continuation: its entity may have
/// gone since, which only makes it unmet), so a run cut into parts equals one call.
pub fn step_until_for(app: &mut App, until: &Condition, max_ticks: u64, deadline: f64, check: bool) -> Result<Value, ApiError> {
    step_until(app, until, max_ticks, deadline, check).map(to_json)
}

fn step_until(app: &mut App, until: &Condition, max_ticks: u64, deadline: f64, check: bool) -> Result<StepUntilResult, ApiError> {
    not_in_stage(app, "sim.step_until")?;
    gate_open(app, "sim.step_until")?;
    if check {
        check_condition(app, until)?;
    }
    let mut met = eval_condition(app, until)?;
    let mut stopped = None;
    let mut ran_total = 0;
    while !met && ran_total < max_ticks {
        // step_checked reports only a panic raised by this tick: a stale last_panic
        // (e.g. after recovering with snapshot.load) does not stop the run.
        let (ran, why) = app.step_checked(1);
        ran_total += ran;
        if ran == 0 || why == Some(crate::Stopped::Panic) {
            stopped = why.or(Some(crate::Stopped::Panic));
            break;
        }
        met = eval_condition(app, until)?;
        if !met && why.is_some() {
            stopped = why;
            break;
        }
        if crate::perf::now() > deadline {
            break;
        }
    }
    let field = condition_field(app, until)?.unwrap_or(Value::Null);
    // Why it was not met: the watched value at the last tick.
    let (value, last_value) = if met { (Some(field), None) } else { (None, Some(field)) };
    Ok(StepUntilResult { status: status(app, false), met, ticks_run: ran_total, stopped, hint: stopped_hint(stopped), value, last_value })
}

fn loading_json(app: &App) -> Value {
    Value::Object(app.loading().into_iter().map(|(name, n)| (name.to_string(), json!(n))).collect())
}

/// Refuse API ticks while a loading gate holds the simulation (see `App::add_loading_gate`).
/// The prefetchers run first, so whatever the control plane just introduced (an entity with a
/// script or collider asset, a restored world) is requested and gated before any tick.
fn gate_open(app: &App, method: &str) -> Result<(), ApiError> {
    app.prefetch();
    let loading = app.loading();
    if loading.is_empty() {
        return Ok(());
    }
    let total: usize = loading.iter().map(|(_, n)| n).sum();
    let list = loading.iter().map(|(g, n)| format!("{g}: {n}")).collect::<Vec<_>>().join(", ");
    Err(ApiError::bad_state(format!(
        "{method}: {total} simulation-critical load(s) still pending ({list}); ticking now would make the result depend on IO timing"
    ))
    .hint("call engine.wait_ready (replies once loading is done), or retry after the next frame; sim.status shows `loading`")
    .with("loading", loading_json(app)))
}

/// After stopping early ("loading" or "panic"): how to continue.
fn stopped_hint(stopped: Option<crate::Stopped>) -> Option<String> {
    Some(match stopped? {
        crate::Stopped::Loading => "a tick started a simulation-critical load (see `loading`); the batch stopped there so the result does not depend on IO timing. Call engine.wait_ready, then step again for the remaining ticks",
        crate::Stopped::Panic => "a system panicked during this call (see last_panic and log.tail); the sim is paused. Fix the cause, then sim.resume, or go back with snapshot.load",
    }.to_string())
}

/// Reply of a restore: status with hash, plus `notes` (what the restore had to do beyond a plain
/// load: dropped rows, orphan data, resources reset and rebuilt...).
fn restored(app: &App) -> Restored {
    Restored { status: status(app, true), notes: app.world.restore_notes().to_vec() }
}

fn status(app: &App, hash: bool) -> SimStatus {
    SimStatus {
        tick: app.world.tick,
        paused: app.control.paused,
        timescale: app.control.timescale,
        dt: app.world.resource::<Time>().dt,
        entities: app.world.entity_count(),
        last_panic: app.last_panic.clone(),
        loading: app.loading().into_iter().map(|(name, n)| (name.to_string(), n)).collect(),
        held_by: app.control.hold.map(|h| h.owner.to_string()),
        hash: hash.then(|| app.state_hash_hex()),
    }
}

// ------------------------------------------------------------------------------------------ registration

pub(crate) fn register(app: &mut App) {
    let api = &mut app.api;

    // ---------------------------------------------------------------- engine / app
    api.add("engine.info", spec("engine", "Engine version, protocol, platform, plugins, method count").host(), |app, _: NoParams| {
        Ok(json!({
            "engine_version": crate::ENGINE_VERSION,
            "protocol": crate::app::PROTOCOL,
            "platform": { "os": std::env::consts::OS, "arch": std::env::consts::ARCH, "debug": cfg!(debug_assertions) },
            "plugins": app.plugins(),
            "methods": app.api.len(),
            "tick": app.world.tick,
        }))
    });
    api.add("app.systems", spec("app", "Ordered list of systems per stage (what runs each tick)").host(), |app, _: NoParams| {
        Ok(app.systems())
    });

    // ---------------------------------------------------------------- sim
    api.add(
        "sim.status",
        spec("sim", "Tick, paused, timescale, dt, entity count, last system panic, loading gates")
            .host()
            .returns::<SimStatus>()
            .example(json!({"hash": true})),
        |app, p: StatusParams| Ok(status(app, p.hash)),
    );
    api.add(
        "sim.pause",
        spec("sim", "Pause real-time ticking (sim.step still works)").mutates().control_only().returns::<SimStatus>().example(json!({})),
        |app, _: NoParams| {
            app.control.paused = true;
            Ok(status(app, false))
        },
    );
    api.add(
        "sim.resume",
        spec("sim", "Resume real-time ticking; clears last_panic").mutates().control_only().returns::<SimStatus>().example(json!({})),
        |app, _: NoParams| {
            app.control.paused = false;
            app.control.accumulator = 0.0;
            app.last_panic = None;
            Ok(status(app, false))
        },
    );
    api.add(
        "sim.step",
        spec(
            "sim",
            "Run N fixed ticks now (works while paused; refused while content loads). Stops early (`stopped`) on a panic or when a tick starts a critical load",
        )
        .mutates()
        .control_only()
        .returns::<StepResult>()
        .example(json!({"ticks": 60, "hash": true})),
        |app, p: StepParams| {
            not_in_stage(app, "sim.step")?;
            gate_open(app, "sim.step")?;
            if p.ticks > 100_000 {
                return Err(ApiError::invalid("ticks must be <= 100000 per call").hint("call sim.step repeatedly"));
            }
            let t0 = crate::perf::now();
            let (ran, stopped) = app.step_checked(p.ticks);
            Ok(step_result(app, p.hash, ran, t0, stopped))
        },
    );
    api.add(
        "sim.step_until",
        spec("sim", "Step until a component field meets a condition, or max_ticks")
            .mutates()
            .control_only()
            .returns::<StepUntilResult>()
            .example(json!({"until": {"entity": "3v0", "component": "core.Transform2D", "pointer": "/pos/1", "op": "lt", "value": 0.5}, "max_ticks": 600})),
        |app, p: StepUntilParams| {
            if p.max_ticks > 100_000 {
                not_in_stage(app, "sim.step_until")?;
                return Err(ApiError::invalid(format!("max_ticks must be <= 100000 per call, got {}", p.max_ticks))
                    .with("field", json!("max_ticks"))
                    .hint("the engine cannot answer anything else while it steps; call sim.step_until again to continue"));
            }
            step_until(app, &p.until, p.max_ticks, f64::INFINITY, true)
        },
    );
    api.add(
        "sim.set",
        spec("sim", "Set timescale / dt / max_ticks_per_update")
            .mutates()
            .control_only()
            .returns::<SimStatus>()
            .example(json!({"timescale": 0.25})),
        |app, p: SimSetParams| {
            // Validate everything first: a refused call changes nothing.
            if let Some(t) = p.timescale
                && !(0.0..=16.0).contains(&t)
            {
                return Err(ApiError::invalid(format!("timescale must be within 0..=16, got {t}"))
                    .hint("1 = real time, 0.25 = quarter speed; sim.pause stops real-time ticking"));
            }
            if let Some(dt) = p.dt {
                crate::time::check_dt(dt).map_err(|m| ApiError::invalid(m).hint("sim.status shows the current dt"))?;
            }
            if let Some(t) = p.timescale {
                app.control.timescale = t;
            }
            if let Some(dt) = p.dt {
                app.world.resource_mut::<Time>().dt = dt;
            }
            if let Some(m) = p.max_ticks_per_update {
                app.control.max_ticks_per_update = m.clamp(1, 64);
            }
            Ok(status(app, false))
        },
    );
    api.add(
        "sim.seed",
        spec("sim", "Re-seed the deterministic RNG (core.Rng)").mutates().returns::<Seeded>().example(json!({"seed": 7})),
        |app, p: SeedParams| {
            app.seed(p.seed);
            Ok(Seeded { seed: p.seed })
        },
    );

    // ---------------------------------------------------------------- world
    api.add(
        "world.stats",
        spec("world", "Entity count, per-component counts, resources, orphaned (unloaded mod) columns"),
        |app, _: NoParams| {
            Ok(json!({
                "tick": app.world.tick,
                "entities": app.world.entity_count(),
                "components": app.world.component_counts(),
                "resources": app.world.registry().resource_names().collect::<Vec<_>>(),
                "orphans": app.world.orphan_names(),
            "orphan_resources": app.world.orphan_resource_names(),
            }))
        },
    );
    api.add(
        "world.schemas",
        spec("world", "JSON schema + doc of components (and resources) by name").example(json!({"names": ["core.Transform2D"]})),
        |app, p: SchemasParams| {
            let reg = app.world.registry();
            if let Some(names) = &p.names {
                for n in names {
                    if reg.info(n).is_none() && reg.resource_info(n).is_none() {
                        return Err(crate::ReflectError::UnknownComponent { name: n.clone(), similar: reg.similar_components(n) }.into());
                    }
                }
            }
            let mut out = json!({"components": reg.schemas_json(p.names.as_deref(), p.debug)});
            if p.resources || p.names.is_some() {
                let mut res = Map::new();
                for n in reg.resource_names() {
                    if p.names.as_ref().is_some_and(|f| !f.iter().any(|x| x == n)) {
                        continue;
                    }
                    let i = reg.resource_info(n).unwrap();
                    res.insert(n.into(), json!({"doc": &*i.doc, "inspectable": i.inspect, "schema": i.schema()}));
                }
                out["resources"] = Value::Object(res);
            }
            Ok(out)
        },
    );
    api.add("world.resource", spec("world", "Read a resource as JSON").example(json!({"name": "core.Time"})), |app, p: ResourceParams| {
        Ok(app.world.resource_json(&p.name)?)
    });
    api.add(
        "world.set_resource",
        spec("world", "Replace a resource (or one field via pointer)")
            .mutates()
            .example(json!({"name": "core.Time", "pointer": "/dt", "value": 0.008333})),
        |app, p: SetResourceParams| {
            let v = match &p.pointer {
                Some(ptr) => {
                    let mut cur = app.world.resource_json(&p.name)?;
                    match cur.pointer_mut(ptr) {
                        Some(slot) => *slot = p.value,
                        None => return Err(crate::ReflectError::bad_pointer(&p.name, ptr, &cur).into()),
                    }
                    cur
                }
                None => p.value,
            };
            app.world.set_resource_json(&p.name, v)?;
            Ok(app.world.resource_json(&p.name)?)
        },
    );
    api.add(
        "world.query",
        spec("world", "Find entities by components/name; optionally include component values")
            .example(json!({"with": ["core.Transform2D"], "include": ["core.Transform2D"], "limit": 20})),
        |app, p: QueryParams| {
            let with: Vec<&str> = p.with.iter().map(String::as_str).collect();
            let without: Vec<&str> = p.without.iter().map(String::as_str).collect();
            let mut ents = app.world.query_names(&with, &without)?;
            if let Some(n) = &p.name {
                let named = app.world.find_by_name(n);
                ents.retain(|e| named.contains(e));
            }
            let total = ents.len();
            let all = p.include.iter().any(|s| s == "*");
            for n in &p.include {
                if n != "*" && app.world.registry().info(n).is_none() {
                    return Err(crate::ReflectError::UnknownComponent {
                        name: n.clone(),
                        similar: app.world.registry().similar_components(n),
                    }
                    .into());
                }
            }
            let rows: Vec<Value> = ents
                .into_iter()
                .skip(usize::try_from(p.offset).unwrap_or(usize::MAX))
                .take(p.limit.min(10_000) as usize)
                .map(|e| {
                    let mut row = json!({"entity": e});
                    if let Some(name) = app.world.get::<crate::Name>(e) {
                        row["name"] = json!(name.0);
                    }
                    if all {
                        row["components"] = app.world.entity_json(e, None).unwrap_or(Value::Null);
                    } else if !p.include.is_empty() {
                        row["components"] = app.world.entity_json(e, Some(&p.include)).unwrap_or(Value::Null);
                    }
                    row
                })
                .collect();
            Ok(json!({"total": total, "offset": p.offset, "entities": rows}))
        },
    );

    // ---------------------------------------------------------------- entity
    api.add(
        "entity.spawn",
        spec("entity", "Spawn an entity with components (all-or-nothing)")
            .mutates()
            .returns::<EntityComponents>()
            .example(json!({"name": "crate", "components": {"core.Transform2D": {"pos": [0.0, 2.0]}}})),
        |app, p: SpawnParams| {
            let e = app.world.spawn();
            let mut res: Result<(), ApiError> = Ok(());
            if let Some(n) = p.name {
                app.world.insert(e, crate::Name(n));
            }
            for (name, v) in p.components {
                if let Err(err) = app.world.set_json(e, &name, v) {
                    res = Err(err.into());
                    break;
                }
            }
            match res {
                Ok(()) => Ok(entity_components(app, e)),
                Err(err) => {
                    // Exact undo: the allocator (and so the state hash and later ids) is as before.
                    app.world.unspawn(e);
                    Err(err)
                }
            }
        },
    );
    api.add(
        "entity.despawn",
        spec("entity", "Despawn an entity and all its components").mutates().returns::<Despawned>().example(json!({"entity": "3v0"})),
        |app, p: EntityParams| {
            if !app.world.despawn(p.entity) {
                return Err(crate::ReflectError::NoSuchEntity(p.entity).into());
            }
            Ok(Despawned { despawned: p.entity })
        },
    );
    api.add(
        "entity.get",
        spec("entity", "All (or selected) component values of an entity").returns::<EntityValues>().example(json!({"entity": "0v0"})),
        |app, p: GetParams| {
            if let Some(names) = &p.components {
                for n in names {
                    if app.world.registry().info(n).is_none() {
                        return Err(crate::ReflectError::UnknownComponent {
                            name: n.clone(),
                            similar: app.world.registry().similar_components(n),
                        }
                        .into());
                    }
                }
            }
            let components = match app.world.entity_json(p.entity, p.components.as_deref())? {
                Value::Object(m) => m.into_iter().collect(),
                _ => BTreeMap::new(),
            };
            Ok(EntityValues { entity: p.entity, components })
        },
    );
    api.add(
        "entity.set",
        spec("entity", "Insert/replace components with full values (all-or-nothing)")
            .mutates()
            .returns::<EntityComponents>()
            .example(json!({"entity": "0v0", "components": {"core.Transform2D": {"pos": [1.0, 2.0], "rot": 0.0}}})),
        |app, p: SetParams| {
            // Keep previous values so a failure leaves the entity untouched.
            let mut prev: Vec<(String, Option<Value>)> = Vec::new();
            for (name, v) in p.components {
                let old = match app.world.get_json(p.entity, &name) {
                    Ok(v) => Some(v),
                    Err(crate::ReflectError::MissingComponent { .. }) => None,
                    Err(e) => {
                        rollback(app, p.entity, prev);
                        return Err(e.into());
                    }
                };
                if let Err(e) = app.world.set_json(p.entity, &name, v) {
                    rollback(app, p.entity, prev);
                    return Err(e.into());
                }
                prev.push((name, old));
            }
            Ok(entity_components(app, p.entity))
        },
    );
    api.add(
        "entity.patch",
        spec("entity", "Set one field of a component by JSON pointer")
            .mutates()
            .returns::<Patched>()
            .example(json!({"entity": "0v0", "component": "core.Transform2D", "pointer": "/pos/1", "value": 5.0})),
        |app, p: PatchParams| {
            app.world.patch_json(p.entity, &p.component, &p.pointer, p.value)?;
            let value = app.world.get_json(p.entity, &p.component)?;
            Ok(Patched { entity: p.entity, component: p.component, value })
        },
    );
    api.add(
        "entity.remove",
        spec("entity", "Remove components from an entity (all-or-nothing)")
            .mutates()
            .returns::<Removed>()
            .example(json!({"entity": "3v0", "components": ["core.Name"]})),
        |app, p: RemoveParams| {
            // Validate the entity and every name first: an error never follows a partial removal.
            for n in &p.components {
                app.world.has_component_named(p.entity, n)?;
            }
            if !app.world.is_alive(p.entity) {
                return Err(crate::ReflectError::NoSuchEntity(p.entity).into());
            }
            let mut removed = Vec::new();
            for n in &p.components {
                if app.world.remove_by_name(p.entity, n)? {
                    removed.push(n.clone());
                }
            }
            Ok(Removed { entity: p.entity, removed })
        },
    );
    api.add(
        "entity.find",
        spec("entity", "Entities whose core.Name equals `name`").returns::<Found>().example(json!({"name": "crate"})),
        |app, p: FindParams| Ok(Found { entities: app.world.find_by_name(&p.name) }),
    );

    // ---------------------------------------------------------------- snapshot
    api.add(
        "snapshot.hash",
        spec("snapshot", "FNV-1a hash of the full simulation state (determinism checks)").host().returns::<HashResult>().example(json!({})),
        |app, _: NoParams| Ok(HashResult { tick: app.world.tick, hash: app.state_hash_hex() }),
    );
    api.add(
        "snapshot.save",
        spec("snapshot", "Save current state into an in-memory slot")
            .control_only()
            .returns::<SlotInfo>()
            .example(json!({"slot": "before"})),
        |app, p: SlotParams| {
            let bytes = app.snapshot()?;
            let info = slot_info(app, &p.slot, &bytes);
            app.world.runtime_or_default::<SnapshotSlots>().0.insert(p.slot, Rc::new(bytes));
            Ok(info)
        },
    );
    api.add(
        "snapshot.load",
        spec("snapshot", "Restore state from an in-memory slot")
            .mutates()
            .control_only()
            .returns::<Restored>()
            .example(json!({"slot": "before"})),
        |app, p: SlotParams| {
            not_in_stage(app, "snapshot.load")?;
            let bytes = get_slot(app, &p.slot)?;
            app.restore(&bytes)?;
            Ok(restored(app))
        },
    );
    api.add(
        "snapshot.list",
        spec("snapshot", "In-memory snapshot slots").host().returns::<Vec<SlotInfo>>().example(json!({})),
        |app, _: NoParams| {
            let slots: Vec<(String, Rc<Vec<u8>>)> =
                app.world.runtime::<SnapshotSlots>().map(|s| s.0.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
            Ok(slots.iter().map(|(k, v)| slot_info(app, k, v)).collect::<Vec<_>>())
        },
    );
    api.add(
        "snapshot.delete",
        spec("snapshot", "Delete an in-memory slot").control_only().returns::<Deleted>().example(json!({"slot": "before"})),
        |app, p: SlotParams| {
            let deleted = app.world.runtime_mut::<SnapshotSlots>().is_some_and(|mut s| s.0.remove(&p.slot).is_some());
            Ok(Deleted { deleted })
        },
    );
    api.add(
        "snapshot.diff",
        spec("snapshot", "What changed between two slots (or a slot and 'current')")
            .host()
            .returns::<crate::diff::WorldDiff>()
            .example(json!({"a": "before", "b": "current", "eps": 1e-6})),
        |app, p: DiffParams| {
            let load = |app: &App, name: &str| -> Result<Option<crate::World>, ApiError> {
                if name == "current" { Ok(None) } else { Ok(Some(app.world.decode_postcard(&get_slot(app, name)?)?)) }
            };
            let wa = load(app, &p.a)?;
            let wb = load(app, &p.b)?;
            let d = crate::diff::world_diff(
                wa.as_ref().unwrap_or(&app.world),
                wb.as_ref().unwrap_or(&app.world),
                p.eps,
                p.max_changes.clamp(1, 10_000) as usize,
            )?;
            Ok(d)
        },
    );
    api.add(
        "snapshot.export",
        spec("snapshot", "Export current state or a slot as JSON (readable) or postcard (base64, exact)")
            .host()
            .returns::<Exported>()
            .example(json!({"format": "postcard"})),
        |app, p: ExportParams| {
            let w = match &p.slot {
                Some(s) => Some(app.world.decode_postcard(&get_slot(app, s)?)?),
                None => None,
            };
            let w = w.as_ref().unwrap_or(&app.world);
            match p.format.as_str() {
                "json" => Ok(Exported::Json(w.to_json(!p.full)?)),
                "postcard" => {
                    let bytes = w.to_postcard()?;
                    Ok(Exported::Postcard(PostcardExport {
                        format: "postcard".into(),
                        bytes: bytes.len(),
                        hash: hash_hex(fnv1a(&bytes)),
                        data: base64::engine::general_purpose::STANDARD.encode(&bytes),
                    }))
                }
                f => Err(ApiError::invalid(format!("unknown format '{f}'; use json|postcard"))),
            }
        },
    );
    api.add(
        "snapshot.import",
        spec("snapshot", "Import state from JSON or base64 postcard (into current state or a slot)")
            .mutates()
            .control_only()
            .returns::<Imported>(),
        |app, p: ImportParams| {
            not_in_stage(app, "snapshot.import")?;
            let bytes = match p.format.as_str() {
                "postcard" => {
                    let s = p.data.as_str().ok_or_else(|| ApiError::invalid("postcard data must be a base64 string"))?;
                    base64::engine::general_purpose::STANDARD.decode(s).map_err(|e| ApiError::invalid(format!("bad base64: {e}")))?
                }
                "json" => {
                    // Decoded and validated detached from the live world: a refused image changes nothing.
                    let w = app.world.decode_json(&p.data)?;
                    return match p.slot {
                        Some(slot) => {
                            let bytes = w.to_postcard()?;
                            let info = SlotImported { slot: slot_info(app, &slot, &bytes), notes: w.restore_notes().to_vec() };
                            app.world.runtime_or_default::<SnapshotSlots>().0.insert(slot, Rc::new(bytes));
                            Ok(Imported::Slot(info))
                        }
                        None => {
                            app.restore_decoded(w);
                            Ok(Imported::Current(restored(app)))
                        }
                    };
                }
                f => {
                    return Err(ApiError::invalid(format!("unknown format '{f}'; use json|postcard")));
                }
            };
            match p.slot {
                Some(slot) => {
                    let w = app.world.decode_postcard(&bytes)?; // validate
                    let info = SlotImported { slot: slot_info(app, &slot, &bytes), notes: w.restore_notes().to_vec() };
                    app.world.runtime_or_default::<SnapshotSlots>().0.insert(slot, Rc::new(bytes));
                    Ok(Imported::Slot(info))
                }
                None => {
                    app.restore(&bytes)?;
                    Ok(Imported::Current(restored(app)))
                }
            }
        },
    );

    // ---------------------------------------------------------------- log / perf
    api.add(
        "log.tail",
        spec("log", "Recent log records (cursor-based; pass the returned cursor as `after`)")
            .host()
            .example(json!({"after": 0, "level": "warn"})),
        |_app, p: TailParams| {
            let lvl = crate::log::parse_level(&p.level).ok_or_else(|| ApiError::invalid("level must be error|warn|info|debug|trace"))?;
            Ok(crate::log::tail(p.after, p.limit.clamp(1, 1000) as usize, lvl, p.target.as_deref()))
        },
    );
    api.add("log.mark", spec("log", "Write a marker line into the log (target 'agent')").host(), |app, p: MarkParams| {
        log::info!(target: "agent", "{}", p.text);
        Ok(json!({"tick": app.world.tick, "cursor": crate::log::cursor()}))
    });
    api.add("perf.stats", spec("perf", "Tick/frame/system timings (ms) and gauges").host(), |app, _: NoParams| Ok(app.perf.to_json()));
    api.add("perf.reset", spec("perf", "Reset timing stats (keeps gauges)").host(), |app, _: NoParams| {
        app.perf.reset();
        Ok(json!({"reset": true}))
    });
}

fn rollback(app: &mut App, e: Entity, prev: Vec<(String, Option<Value>)>) {
    for (name, old) in prev.into_iter().rev() {
        match old {
            Some(v) => {
                let _ = app.world.set_json(e, &name, v);
            }
            None => {
                let _ = app.world.remove_by_name(e, &name);
            }
        }
    }
}
