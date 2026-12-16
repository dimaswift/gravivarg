//! The `machine.*` methods (docs/systems/machine.md, "API"). Every one takes any entity of a
//! machine: a body, a connector (pin, weld...), its root or one of its script entities. Reads
//! answer from the components; the methods that change a machine only write state (principle
//! 5): `machine.root` and the methods that root a machine that has none write the root and the
//! members at once, without `member_added` (the bodies were bound already), and the next tick
//! tracks from there.
use super::{
    Graph, Listen, MAX_LOCAL, MAX_TEXT, Machine, Member, Pivot, is_body, is_connector, machine_body, machine_of, members, root_of_member,
    root_pose,
};
use crate::build::{self, Anchor, Connected, Fastener, Part, Rule};
use crate::hand::Hand;
use crate::results;
use gv_core::{ApiError, App, Deserialize, Entity, JsonSchema, Name, Transform2D, Value, World, json, spec};
use gv_physics::{Collider, DepthLayer};

// ------------------------------------------------------------------------------------ params

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EntityParams {
    /// Any entity of the machine: a body, a connector (a pin, a weld...), its root or one of
    /// its script entities.
    entity: Entity,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {
    /// true: only the machines with a root; false: only those without one (bodies bound
    /// together that nobody named yet). Default: both.
    #[serde(default)]
    rooted: Option<bool>,
    /// Only the machines of this name (which have a root).
    #[serde(default)]
    name: Option<String>,
    /// The most to list (default 256, 1..=2048); `count` says how many there are.
    #[serde(default)]
    #[schemars(range(min = 1, max = 2048))]
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MembersParams {
    /// Any entity of the machine.
    entity: Entity,
    /// Only the members of this name (`core.Name`): a part by its role ("boom", "lamp").
    #[serde(default)]
    name: Option<String>,
    /// Only the members that have every one of these components, by NAME (e.g. "build.Part",
    /// "script.Script").
    #[serde(default)]
    with: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RootParams {
    /// Any body of the machine (or a connector between its bodies). Refused when the machine
    /// has a root already.
    entity: Entity,
    /// What it is called (64 bytes at most).
    #[serde(default)]
    name: Option<String>,
    /// What it is, e.g. a catalog kind's name (64 bytes at most).
    #[serde(default)]
    kind: Option<String>,
    /// The body of its pivot (default: its lowest body, by id).
    #[serde(default)]
    pivot: Option<Entity>,
    /// The pivot in that body's frame, [x, y] m (default [0, 0], the body's origin). Give
    /// `local` or `at`.
    #[serde(default)]
    local: Option<[f32; 2]>,
    /// The pivot as a world point, [x, y] m. Give `local` or `at`.
    #[serde(default)]
    at: Option<[f32; 2]>,
    /// The costly signals its members send: "impact", "contact".
    #[serde(default)]
    listen: Vec<Listen>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PivotParams {
    /// Any entity of the machine (one without a root gets one).
    entity: Entity,
    /// The body of the pivot, a body of the machine (default: `entity` when it is one, else the
    /// body the pivot is on).
    #[serde(default)]
    body: Option<Entity>,
    /// The pivot in that body's frame, [x, y] m (default [0, 0]). Give `local` or `at`.
    #[serde(default)]
    local: Option<[f32; 2]>,
    /// The pivot as a world point, [x, y] m. Give `local` or `at`.
    #[serde(default)]
    at: Option<[f32; 2]>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NameParams {
    /// Any entity of the machine (one without a root gets one).
    entity: Entity,
    /// Its new name ("" takes it away; left out: unchanged). 64 bytes at most.
    #[serde(default)]
    name: Option<String>,
    /// Its new kind ("" takes it away; left out: unchanged). 64 bytes at most.
    #[serde(default)]
    kind: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ScriptParams {
    /// Any entity of the machine (one without a root gets one).
    entity: Entity,
    /// The script asset, e.g. "core:/scripts/machine_impacts.lua".
    src: String,
    /// Its initial `self.vars` (a JSON object; default {}).
    #[serde(default)]
    vars: Option<Value>,
    /// The script entity's name (`core.Name`, default "script"): its role, for
    /// machine.members {name}.
    #[serde(default)]
    name: Option<String>,
    /// Signals the script needs that cost something to make, added to the machine's `listen`:
    /// "impact", "contact".
    #[serde(default)]
    listen: Vec<Listen>,
}

// ------------------------------------------------------------------------------------ resolving

/// The machine an entity belongs to.
pub(super) enum Of {
    /// A machine with a root.
    Rooted(Entity),
    /// No root: the bodies bound to the entity. `roots`: those of members among them (the
    /// entity was bound to a rooted machine since the last tick: it joins at the next one).
    Loose { set: Connected, roots: Vec<Entity> },
}

pub(super) fn of(app: &App, method: &str, e: Entity) -> Result<Of, ApiError> {
    let w = &app.world;
    if !w.is_alive(e) {
        return Err(ApiError::not_found("entity", e).hint(format!("{method}: machine.list lists the machines, build.state the parts")));
    }
    if let Some(r) = machine_of(w, e) {
        return Ok(Of::Rooted(r));
    }
    // A socket is of its host's machine.
    let e = crate::dock::host_of(w, e).unwrap_or(e);
    if w.has::<Member>(e) && !is_body(w, e) {
        return Err(ApiError::bad_state(format!("{method}: {e} is a script entity of a machine that is gone"))
            .hint("the next tick takes it away: machine.list lists the machines"));
    }
    if !is_body(w, e) && !is_connector(w, e) {
        return Err(ApiError::bad_state(format!("{method}: {e} is no body, connector or machine"))
            .hint("give a part of the machine (build.state lists the parts) or its root (machine.list)"));
    }
    if is_body(w, e) && !machine_body(w, e) {
        return Err(ApiError::bad_state(format!(
            "{method}: {e} cannot move (the bench, a board point, a fixed body): the ground is no machine"
        ))
        .hint("a machine is the bodies bound to a body that can move: give one of those"));
    }
    let set = build::connected_set(w, e, Rule::Bound);
    if set.bodies.is_empty() {
        return Err(ApiError::bad_state(format!("{method}: {e} joins no body that can move"))
            .hint("a machine is the bodies bound to a body that can move: give one of those"));
    }
    let mut roots: Vec<Entity> = set.bodies.iter().filter_map(|b| root_of_member(w, *b)).collect();
    roots.sort_unstable();
    roots.dedup();
    Ok(Of::Loose { set, roots })
}

/// The bodies a method that changes a machine acts on: a rooted one's members, or the bound
/// set that will get a root.
enum Plan {
    Rooted(Entity),
    New(Vec<Entity>),
}

fn plan(app: &App, method: &str, e: Entity) -> Result<Plan, ApiError> {
    match of(app, method, e)? {
        Of::Rooted(r) => Ok(Plan::Rooted(r)),
        Of::Loose { set, roots } => {
            if let Some(r) = roots.first() {
                return Err(ApiError::bad_state(format!(
                    "{method}: {e} is bound to the machine of root {r} since the last tick and joins it at the next"
                ))
                .hint(format!("sim.step 1 first, or call {method} on {r}")));
            }
            new_machine(app, method, e, &set)?;
            Ok(Plan::New(set.bodies))
        }
    }
}

/// What may get a root: no hand, not more than a set lists.
fn new_machine(app: &App, method: &str, e: Entity, set: &Connected) -> Result<(), ApiError> {
    if let Some(h) = set.bodies.iter().find(|b| app.world.has::<Hand>(**b)) {
        return Err(
            ApiError::bad_state(format!("{method}: {h} is a hand")).hint("a hand is a player's and belongs to no machine: give a part")
        );
    }
    if set.cut {
        return Err(ApiError::bad_state(format!("{method}: more than {} bodies are bound to {e}", build::MAX_SET))
            .hint("a machine holds 2048 bodies at most: break it into smaller ones (joint.break)"));
    }
    Ok(())
}

/// The bodies of the machine a plan acts on, sorted.
fn bodies_of(app: &App, plan: &Plan) -> Vec<Entity> {
    match plan {
        Plan::Rooted(r) => members(&app.world, *r).0,
        Plan::New(b) => b.clone(),
    }
}

fn make_root(app: &mut App, bodies: &[Entity], machine: Machine) -> Entity {
    let r = app.world.spawn();
    let pose = root_pose(&app.world, &machine.pivot).unwrap_or_default();
    app.world.insert(r, pose);
    app.world.insert(r, machine);
    for b in bodies {
        app.world.insert(*b, Member { machine: r, turned_on: Vec::new() });
    }
    r
}

/// The root of a plan: the one it has, or a new one with its lowest body as the pivot.
fn commit(app: &mut App, plan: Plan) -> (Entity, bool) {
    match plan {
        Plan::Rooted(r) => (r, false),
        Plan::New(bodies) => {
            let pivot = Pivot { body: bodies[0], local: [0.0, 0.0] };
            (make_root(app, &bodies, Machine { kind: None, name: None, pivot, listen: Vec::new() }), true)
        }
    }
}

pub(super) fn text(method: &str, field: &str, v: &Option<String>) -> Result<(), ApiError> {
    match v {
        Some(s) if s.len() > MAX_TEXT || s.chars().any(char::is_control) => {
            Err(ApiError::invalid(format!("{method}: {field} must be plain text of {MAX_TEXT} bytes at most"))
                .hint(format!("e.g. \"{field}\": \"crane\"")))
        }
        _ => Ok(()),
    }
}

/// The pivot point on `body` from `local` or `at` (neither: its origin).
fn point(app: &App, method: &str, body: Entity, local: Option<[f32; 2]>, at: Option<[f32; 2]>) -> Result<[f32; 2], ApiError> {
    let l = match (local, at) {
        (Some(_), Some(_)) => {
            return Err(ApiError::invalid(format!("{method}: give local or at, not both"))
                .hint("local is a point in the body's frame, at a point in the world"));
        }
        (Some(l), None) => l,
        (None, Some(a)) => {
            crate::connect::finite(method, a)?;
            let Some(t) = build::pose(&app.world, body) else {
                return Err(ApiError::bad_state(format!("{method}: {body} has no pose")).hint("give local instead of at"));
            };
            build::to_local(&t, a)
        }
        (None, None) => [0.0, 0.0],
    };
    if !super::pivot_fits(l) {
        return Err(ApiError::invalid(format!("{method}: the pivot {l:?} must be finite and within {MAX_LOCAL} m of the body's origin"))
            .hint("a point on the body: [x, y] in its frame (local) or in the world (at)"));
    }
    Ok(l)
}

fn pivot_info(world: &World, p: &Pivot) -> results::MachinePivot {
    results::MachinePivot { body: p.body, local: p.local, at: root_pose(world, p).map(|t| t.pos) }
}

/// The connectors that belong to root `r`, sorted.
fn connectors_of(world: &World, r: Entity) -> Vec<Entity> {
    let mut v: Vec<Entity> = world.store::<Fastener>().entities().iter().chain(world.store::<Anchor>().entities()).copied().collect();
    v.sort_unstable();
    v.dedup();
    v.retain(|c| machine_of(world, *c) == Some(r));
    v
}

// ------------------------------------------------------------------------------------ reads

fn info(app: &mut App, p: EntityParams) -> Result<results::MachineInfo, ApiError> {
    const M: &str = "machine.info";
    let w = &app.world;
    Ok(match of(app, M, p.entity)? {
        Of::Rooted(r) => {
            let m = w.get::<Machine>(r).map(|m| m.clone()).ok_or_else(|| ApiError::not_found("machine", r))?;
            let (bodies, scripts) = members(w, r);
            let from = if machine_body(w, m.pivot.body) { Some(m.pivot.body) } else { bodies.first().copied() };
            let set = from.map(|b| build::connected_set(w, b, Rule::Bound)).unwrap_or_default();
            let mut roots: Vec<Entity> = set.bodies.iter().filter_map(|b| root_of_member(w, *b)).chain([r]).collect();
            roots.sort_unstable();
            roots.dedup();
            results::MachineInfo {
                root: Some(r),
                name: m.name.clone(),
                kind: m.kind.clone(),
                pivot: Some(pivot_info(w, &m.pivot)),
                rot: root_pose(w, &m.pivot).map(|t| t.rot),
                listen: m.listen.clone(),
                bodies,
                scripts,
                connectors: connectors_of(w, r),
                riders: super::whole::riders_of(w, &set.bodies),
                bound: set.bodies.len(),
                roots,
                cut: set.cut,
            }
        }
        Of::Loose { set, roots } => results::MachineInfo {
            root: None,
            name: None,
            kind: None,
            pivot: None,
            rot: None,
            listen: Vec::new(),
            bound: set.bodies.len(),
            riders: super::whole::riders_of(w, &set.bodies),
            bodies: set.bodies,
            scripts: Vec::new(),
            connectors: set.connectors,
            roots,
            cut: set.cut,
        },
    })
}

fn list(app: &mut App, p: ListParams) -> Result<results::MachineList, ApiError> {
    const M: &str = "machine.list";
    let limit = p.limit.unwrap_or(256);
    if !(1..=build::MAX_SET).contains(&limit) {
        return Err(ApiError::invalid(format!("{M}: limit {limit} must be within 1..=2048")).hint("e.g. {\"limit\": 50}"));
    }
    let w = &app.world;
    let mut out = Vec::new();
    if p.rooted != Some(false) {
        let mut roots: Vec<Entity> = w.store::<Machine>().entities().to_vec();
        roots.sort_unstable();
        for r in roots {
            let Some(m) = w.get::<Machine>(r).map(|m| m.clone()) else { continue };
            if p.name.as_ref().is_some_and(|n| m.name.as_ref() != Some(n)) {
                continue;
            }
            let (bodies, scripts) = members(w, r);
            out.push(results::MachineEntry {
                root: Some(r),
                name: m.name,
                kind: m.kind,
                body: bodies.first().copied().unwrap_or(m.pivot.body),
                bodies: bodies.len(),
                scripts: scripts.len(),
            });
        }
    }
    if p.rooted != Some(true) && p.name.is_none() {
        let graph = Graph::of(w);
        let mut seen = std::collections::BTreeSet::new();
        for b in graph.bodies() {
            if seen.contains(&b) {
                continue;
            }
            let comp = graph.component(b);
            seen.extend(comp.iter().copied());
            if comp.iter().any(|x| root_of_member(w, *x).is_some()) {
                continue;
            }
            out.push(results::MachineEntry { root: None, name: None, kind: None, body: comp[0], bodies: comp.len(), scripts: 0 });
        }
    }
    let count = out.len();
    out.truncate(limit);
    Ok(results::MachineList { truncated: count > out.len(), count, machines: out })
}

fn members_of(app: &mut App, p: MembersParams) -> Result<results::MachineMembers, ApiError> {
    const M: &str = "machine.members";
    // Unknown component names are refused with the ones meant.
    for c in &p.with {
        app.world.has_component_named(p.entity, c).map_err(|e| ApiError::from(e).hint("world.schemas lists the component names"))?;
    }
    let w = &app.world;
    let (root, mut all) = match of(app, M, p.entity)? {
        Of::Rooted(r) => {
            let (b, s) = members(w, r);
            (Some(r), [b, s].concat())
        }
        Of::Loose { set, .. } => (None, set.bodies),
    };
    all.sort_unstable();
    let name_of = |e: Entity| w.get::<Name>(e).map(|n| n.0.clone());
    all.retain(|e| p.name.as_ref().is_none_or(|n| name_of(*e).as_ref() == Some(n)));
    all.retain(|e| p.with.iter().all(|c| w.has_component_named(*e, c).unwrap_or(false)));
    let members: Vec<results::MachineMember> = all
        .iter()
        .map(|e| results::MachineMember {
            entity: *e,
            name: name_of(*e),
            kind: w.get::<Part>(*e).map(|p| p.kind.clone()),
            body: is_body(w, *e),
            script: w.get::<gv_script::Script>(*e).map(|s| s.src.clone()),
            error: w.get::<gv_script::Script>(*e).and_then(|s| s.error.clone()),
        })
        .collect();
    Ok(results::MachineMembers { root, count: members.len(), members })
}

fn bounds(app: &mut App, p: EntityParams) -> Result<results::MachineBounds, ApiError> {
    const M: &str = "machine.bounds";
    let (root, bodies) = match of(app, M, p.entity)? {
        Of::Rooted(r) => (Some(r), members(&app.world, r).0),
        Of::Loose { set, .. } => (None, set.bodies),
    };
    let w = &app.world;
    let (mut min, mut max) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    let (mut boxed, mut without, mut layers) = (0usize, Vec::new(), None::<[i32; 2]>);
    for b in &bodies {
        let bb = match (w.get::<Collider>(*b), build::pose(w, *b)) {
            (Some(c), Some(t)) => gv_physics::collider_box(w, &c, &t).ok(),
            _ => None,
        };
        let Some([lo, hi]) = bb else {
            without.push(*b);
            continue;
        };
        boxed += 1;
        for i in 0..2 {
            min[i] = min[i].min(lo[i]);
            max[i] = max[i].max(hi[i]);
        }
        if let Some(l) = w.get::<DepthLayer>(*b).map(|l| l.index) {
            layers = Some(layers.map_or([l, l], |[a, z]| [a.min(l), z.max(l)]));
        }
    }
    if boxed == 0 {
        return Err(ApiError::bad_state(format!("{M}: no body of the machine has a collider ready ({} bodies)", bodies.len()))
            .hint("a collider whose shape is still loading has no box yet: step a tick and ask again"));
    }
    Ok(results::MachineBounds { root, min, max, bodies: boxed, without, layers })
}

// ------------------------------------------------------------------------------------ changes

fn root(app: &mut App, p: RootParams) -> Result<results::MachineRooted, ApiError> {
    const M: &str = "machine.root";
    text(M, "name", &p.name)?;
    text(M, "kind", &p.kind)?;
    let set = match of(app, M, p.entity)? {
        Of::Rooted(r) => {
            return Err(ApiError::bad_state(format!("{M}: {} belongs to the machine of root {r} already", p.entity))
                .hint(format!("machine.info {{\"entity\": \"{r}\"}} shows it; machine.name, machine.pivot and machine.script change it")));
        }
        Of::Loose { roots, .. } if !roots.is_empty() => {
            return Err(ApiError::bad_state(format!(
                "{M}: {} is bound to the machine of root {} already (it joins it at the next tick)",
                p.entity, roots[0]
            ))
            .hint(format!("machine.info {{\"entity\": \"{}\"}} shows it; two machines welded together keep both their roots", roots[0])));
        }
        Of::Loose { set, .. } => set,
    };
    if app.world.has::<Hand>(p.entity) {
        return Err(
            ApiError::bad_state(format!("{M}: {} is a hand", p.entity)).hint("a hand is a player's and belongs to no machine: give a part")
        );
    }
    new_machine(app, M, p.entity, &set)?;
    let body = p.pivot.unwrap_or(set.bodies[0]);
    if set.bodies.binary_search(&body).is_err() {
        return Err(ApiError::invalid(format!("{M}: the pivot {body} is no body of this machine")).hint(format!(
            "give one of its {} bodies, e.g. {}",
            set.bodies.len(),
            set.bodies[0]
        )));
    }
    let local = point(app, M, body, p.local, p.at)?;
    let mut listen = p.listen;
    listen.sort_unstable();
    listen.dedup();
    let pivot = Pivot { body, local };
    let machine = Machine { kind: p.kind.filter(|k| !k.is_empty()), name: p.name.filter(|n| !n.is_empty()), pivot, listen };
    let (name, kind) = (machine.name.clone(), machine.kind.clone());
    let r = make_root(app, &set.bodies, machine);
    Ok(results::MachineRooted { root: r, name, kind, pivot: pivot_info(&app.world, &pivot), bodies: set.bodies.len() })
}

fn pivot(app: &mut App, p: PivotParams) -> Result<results::MachinePivotSet, ApiError> {
    const M: &str = "machine.pivot";
    let plan = plan(app, M, p.entity)?;
    let bodies = bodies_of(app, &plan);
    let current = match &plan {
        Plan::Rooted(r) => app.world.get::<Machine>(*r).map(|m| m.pivot.body),
        Plan::New(b) => b.first().copied(),
    };
    let body = p.body.or_else(|| bodies.binary_search(&p.entity).is_ok().then_some(p.entity)).or(current).unwrap_or(p.entity);
    if bodies.binary_search(&body).is_err() || !machine_body(&app.world, body) {
        return Err(ApiError::invalid(format!("{M}: {body} is no body of this machine"))
            .hint(format!("give one of its {} bodies (machine.members lists them)", bodies.len())));
    }
    let local = point(app, M, body, p.local, p.at)?;
    let (r, rooted) = commit(app, plan);
    let pivot = Pivot { body, local };
    if let Some(mut m) = app.world.get_mut::<Machine>(r) {
        m.pivot = pivot;
    }
    if let Some(t) = root_pose(&app.world, &pivot) {
        app.world.insert::<Transform2D>(r, t);
    }
    Ok(results::MachinePivotSet { root: r, rooted, pivot: pivot_info(&app.world, &pivot) })
}

fn name(app: &mut App, p: NameParams) -> Result<results::MachineNamed, ApiError> {
    const M: &str = "machine.name";
    text(M, "name", &p.name)?;
    text(M, "kind", &p.kind)?;
    if p.name.is_none() && p.kind.is_none() {
        return Err(ApiError::invalid(format!("{M}: give name, kind or both"))
            .hint("e.g. {\"entity\": \"3v0\", \"name\": \"crane\"}; \"\" takes one away"));
    }
    let plan = plan(app, M, p.entity)?;
    let (r, rooted) = commit(app, plan);
    let mut m = app.world.get_mut::<Machine>(r).ok_or_else(|| ApiError::not_found("machine", r))?;
    if let Some(n) = p.name {
        m.name = (!n.is_empty()).then_some(n);
    }
    if let Some(k) = p.kind {
        m.kind = (!k.is_empty()).then_some(k);
    }
    Ok(results::MachineNamed { root: r, rooted, name: m.name.clone(), kind: m.kind.clone() })
}

fn script(app: &mut App, p: ScriptParams) -> Result<results::MachineScript, ApiError> {
    const M: &str = "machine.script";
    let name = p.name.unwrap_or_else(|| "script".into());
    text(M, "name", &Some(name.clone()))?;
    if name.is_empty() {
        return Err(ApiError::invalid(format!("{M}: name must not be empty")).hint("leave it out for \"script\""));
    }
    if p.src.is_empty() || p.src.len() > 256 || !p.src.contains(":/") {
        return Err(ApiError::invalid(format!("{M}: src '{}' is no script asset path", p.src))
            .hint("e.g. \"core:/scripts/machine_impacts.lua\" (script.list lists the loaded ones)"));
    }
    let vars = p.vars.unwrap_or_else(|| json!({}));
    if !vars.is_object() {
        return Err(ApiError::invalid(format!("{M}: vars must be a JSON object")).hint("e.g. {\"vars\": {\"from\": \"button\"}}"));
    }
    let value = json!({"src": p.src, "vars": vars});
    // The script component as a write through reflection would take it (its checks), before
    // anything is written.
    app.world
        .check_json("script.Script", value.clone())
        .map_err(|e| ApiError::invalid(format!("{M}: {e}")).hint("vars: a JSON object of plain data"))?;
    let plan = plan(app, M, p.entity)?;
    let (r, rooted) = commit(app, plan);
    let s = app.world.spawn();
    app.world.insert(s, Name(name.clone()));
    app.world.insert(s, Member { machine: r, turned_on: Vec::new() });
    app.world.set_json(s, "script.Script", value).map_err(|e| ApiError::invalid(format!("{M}: {e}")))?;
    let listen = {
        let mut m = app.world.get_mut::<Machine>(r).ok_or_else(|| ApiError::not_found("machine", r))?;
        if p.listen.iter().any(|l| !m.listen.contains(l)) {
            m.listen.extend(p.listen);
            m.listen.sort_unstable();
            m.listen.dedup();
        }
        m.listen.clone()
    };
    Ok(results::MachineScript { root: r, rooted, script: s, src: p.src, name, listen })
}

// ------------------------------------------------------------------------------------ register

pub(crate) fn register(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "machine.info",
        spec("machine", "What machine an entity belongs to: its root, name, kind, pivot, listen, bodies, scripts, connectors and what else is bound to it")
            .returns::<results::MachineInfo>()
            .example(json!({"entity": "3v0"})),
        info,
    );
    api.add(
        "machine.list",
        spec(
            "machine",
            "The machines of the world: those with a root (name, kind, scripts), then the bodies bound together that have none",
        )
        .returns::<results::MachineList>()
        .example(json!({"rooted": true})),
        list,
    );
    api.add(
        "machine.members",
        spec("machine", "The members of an entity's machine (bodies and script entities), by role: name (core.Name) and with (components)")
            .returns::<results::MachineMembers>()
            .example(json!({"entity": "3v0", "with": ["build.Part"]})),
        members_of,
    );
    api.add(
        "machine.bounds",
        spec(
            "machine",
            "The world box around an entity's machine: the union of its bodies' tight collider boxes, and the depth layers it spans",
        )
        .returns::<results::MachineBounds>()
        .example(json!({"entity": "3v0"})),
        bounds,
    );
    api.add(
        "machine.root",
        spec("machine", "Give the machine an entity belongs to a root: name, kind, pivot (body, local | at; default its lowest body's origin) and listen")
            .mutates()
            .returns::<results::MachineRooted>()
            .example(json!({"entity": "3v0", "name": "crane", "kind": "crane", "listen": ["impact"]})),
        root,
    );
    api.add(
        "machine.pivot",
        spec("machine", "Put a machine's pivot on one of its bodies: local (body frame) or at (world point); the root follows it")
            .mutates()
            .returns::<results::MachinePivotSet>()
            .example(json!({"entity": "3v0", "at": [0.1, 0.05]})),
        pivot,
    );
    api.add(
        "machine.name",
        spec("machine", "Name a machine or say what kind it is (\"\" takes either away); one without a root gets one")
            .mutates()
            .returns::<results::MachineNamed>()
            .example(json!({"entity": "3v0", "name": "crane"})),
        name,
    );
    api.add(
        "machine.script",
        spec(
            "machine",
            "Add a script entity to a machine: it hears what is sent to any member (with member in the data); listen adds costly signals",
        )
        .mutates()
        .returns::<results::MachineScript>()
        .example(json!({"entity": "3v0", "src": "core:/scripts/machine_impacts.lua", "listen": ["impact"]})),
        script,
    );
}
