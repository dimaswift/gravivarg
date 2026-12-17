//! The `tool.*` methods (docs/systems/tool.md, "API"). The reads answer from the components and
//! the kit; `tool.use` and `tool.load` write state only (principle 5): the next tick works the
//! tool and draws what it holds.
use super::{Kit, MAX_CAPACITY, MAX_TICKS, Registry, Tool, def_of, holders, spoken, verb::Verb};
use crate::build;
use crate::results;
use gv_core::{ApiError, App, Deserialize, Entity, JsonSchema, World, json, spec};
use std::collections::BTreeMap;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UseParams {
    /// The tool (a body with `tool.Tool`; `tool.list` lists them).
    tool: Entity,
    /// The body the work is on: the verbs only take what includes it (it must be at the tip
    /// in the ticks of work). Left out: whatever is at the tip.
    #[serde(default)]
    on: Option<Entity>,
    /// Ticks of work, 1..=600 (default: the longest verb of its def). The work ends sooner when
    /// a verb is done.
    #[serde(default)]
    #[schemars(range(min = 1, max = 600))]
    ticks: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LoadParams {
    /// The tool.
    tool: Entity,
    /// A consumable kind it holds (its def's `holds`).
    kind: String,
    /// How many to put in, 1..=999 (default 1); no more than it has room for.
    #[serde(default)]
    #[schemars(range(min = 1, max = 999))]
    count: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InfoParams {
    /// The tool.
    tool: Entity,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {
    /// true: only tools being worked; false: only idle ones. Default: all.
    #[serde(default)]
    working: Option<bool>,
    /// The most rows (default 256, 1..=2048); `count` says how many there are.
    #[serde(default)]
    #[schemars(range(min = 1, max = 2048))]
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct KitParams {}

/// The tool `e`, or the error that says what it is not.
fn tool_of(w: &World, method: &str, e: Entity) -> Result<Tool, ApiError> {
    if !w.is_alive(e) {
        return Err(ApiError::not_found("tool", e).hint("tool.list lists the tools"));
    }
    w.get_cloned::<Tool>(e).ok_or_else(|| {
        ApiError::bad_state(format!("{method}: {e} is no tool"))
            .hint("a tool is a body with tool.Tool (its kind file gives it one): tool.list lists them")
    })
}

fn unknown_def(w: &World, method: &str, def: &str) -> ApiError {
    let names: Vec<String> = w.resource::<Kit>().tools.keys().cloned().collect();
    let hint = if names.is_empty() {
        "this world has no kit yet: it takes the packages' (tool.kit) before the next tick, now that it holds a tool: step once (sim.step), then ask again"
    } else {
        "tool.kit lists the defs (tables/tools.json of the packages); set the tool's def to one of them"
    };
    ApiError::bad_state(format!("{method}: the tool's def '{def}' is not in this world's kit"))
        .hint(hint)
        .with("similar", json!(gv_core::registry::similar(def, names.iter().map(String::as_str))))
        .with("defs", json!(names))
}

/// A tool as the methods show it.
pub(super) fn state(w: &World, e: Entity, t: &Tool, holder: Option<Entity>) -> results::ToolState {
    let def = w.resource::<Kit>().tools.get(&t.def).cloned();
    let verb = t.target.as_ref().and_then(|x| def.as_ref()?.verbs.0.get(x.verb as usize));
    let pose = build::pose(w, e);
    results::ToolState {
        tool: e,
        def: t.def.clone(),
        known: def.is_some(),
        loaded: t.loaded.clone(),
        holds: def.as_ref().map(|d| d.holds.clone()).unwrap_or_default(),
        working: t.working,
        progress: t.progress,
        verb: verb.map(|v| v.name().to_string()),
        ticks: verb.map(|v| v.ticks()),
        target: t.target.as_ref().map(|x| x.bodies.clone()).unwrap_or_default(),
        left: t.left,
        on: t.on,
        note: t.note.clone(),
        tip: match (&def, pose) {
            (Some(d), Some(p)) => Some(build::to_world(&p, d.tip)),
            _ => None,
        },
        load_at: match (&def, pose) {
            (Some(d), Some(p)) => {
                let mut at = BTreeMap::new();
                for v in &d.verbs.0 {
                    if let Verb::Load(l) = v {
                        for k in &l.kinds {
                            at.entry(k.clone()).or_insert_with(|| build::to_world(&p, l.at.unwrap_or(d.tip)));
                        }
                    }
                }
                at
            }
            _ => BTreeMap::new(),
        },
        layer: build::layer_of(w, e),
        holder,
        verbs: def.as_ref().map(|d| d.verbs.0.iter().map(|v| v.name().to_string()).collect()).unwrap_or_default(),
    }
}

fn use_tool(app: &mut App, p: UseParams) -> Result<results::ToolUsed, ApiError> {
    const M: &str = "tool.use";
    let w = &app.world;
    let mut t = tool_of(w, M, p.tool)?;
    let Some(def) = def_of(w, p.tool) else { return Err(unknown_def(w, M, &t.def)) };
    if let Some(on) = p.on
        && !w.is_alive(on)
    {
        return Err(ApiError::not_found("entity", on).hint("on: a body at the tool's tip (build.state lists the parts), or leave it out"));
    }
    if def.verbs.0.is_empty() {
        return Err(ApiError::bad_state(format!("{M}: tool '{}' has no verbs: it does nothing", t.def))
            .hint("give its def verbs (tables/tools.json, docs/systems/tool.md)"));
    }
    let ticks = p.ticks.unwrap_or_else(|| def.longest());
    if !(1..=MAX_TICKS).contains(&ticks) {
        return Err(ApiError::invalid(format!("{M}: ticks {ticks} must be 1..={MAX_TICKS}"))
            .hint("ticks of work (60 a second); leave it out for the longest verb of the tool"));
    }
    t.working = true;
    t.left = ticks;
    t.on = p.on;
    t.progress = 0;
    t.target = None;
    app.world.insert(p.tool, t.clone());
    // No hand holds it: it stays where it is while it works (it does not fall off the work).
    let still = super::hold_still(app, p.tool) || app.world.has::<super::Steady>(p.tool);
    Ok(results::ToolUsed {
        tool: p.tool,
        def: t.def,
        ticks,
        on: p.on,
        note: format!(
            "works for up to {ticks} tick(s) from the next tick{}; tool.info shows its progress and note",
            if still { ", held still where it is until the work ends" } else { "" }
        ),
    })
}

fn load(app: &mut App, p: LoadParams) -> Result<results::ToolLoaded, ApiError> {
    const M: &str = "tool.load";
    let w = &app.world;
    let mut t = tool_of(w, M, p.tool)?;
    let Some(def) = def_of(w, p.tool) else { return Err(unknown_def(w, M, &t.def)) };
    let Some(cap) = def.holds.get(&p.kind).copied() else {
        let held: Vec<&String> = def.holds.keys().collect();
        return Err(ApiError::invalid(format!("{M}: tool '{}' holds no {}", t.def, spoken(&p.kind)))
            .hint(if held.is_empty() { "it holds nothing".to_string() } else { "kind: one of holds".to_string() })
            .with("holds", json!(def.holds))
            .with("similar", json!(gv_core::registry::similar(&p.kind, held.iter().map(|s| s.as_str())))));
    };
    let count = p.count.unwrap_or(1);
    if !(1..=MAX_CAPACITY).contains(&count) {
        return Err(ApiError::invalid(format!("{M}: count {count} must be 1..={MAX_CAPACITY}")).hint("how many to put in"));
    }
    let have = t.loaded.get(&p.kind).copied().unwrap_or(0);
    if have + count > cap {
        return Err(ApiError::bad_state(format!(
            "{M}: tool {} holds {have} of {cap} {}: no room for {count} more",
            p.tool,
            spoken(&p.kind)
        ))
        .hint(format!("put in {} at most", cap.saturating_sub(have)))
        .with("loaded", json!(have))
        .with("holds", json!(cap)));
    }
    t.loaded.insert(p.kind.clone(), have + count);
    app.world.insert(p.tool, t);
    Ok(results::ToolLoaded { tool: p.tool, kind: p.kind, loaded: have + count, holds: cap })
}

fn info(app: &mut App, p: InfoParams) -> Result<results::ToolState, ApiError> {
    let w = &app.world;
    let t = tool_of(w, "tool.info", p.tool)?;
    Ok(state(w, p.tool, &t, holders(w).get(&p.tool).copied()))
}

fn list(app: &mut App, p: ListParams) -> Result<results::ToolList, ApiError> {
    let limit = p.limit.unwrap_or(256);
    if !(1..=2048).contains(&limit) {
        return Err(ApiError::invalid(format!("tool.list: limit {limit} must be 1..=2048")).hint("count says how many there are"));
    }
    let w = &app.world;
    let held = holders(w);
    let mut rows: Vec<(Entity, Tool)> =
        w.store::<Tool>().iter().filter(|(_, t)| p.working.is_none_or(|x| x == t.working)).map(|(e, t)| (e, t.clone())).collect();
    rows.sort_by_key(|(e, _)| *e);
    let count = rows.len();
    let tools = rows.iter().take(limit).map(|(e, t)| state(w, *e, t, held.get(e).copied())).collect();
    Ok(results::ToolList { tools, count })
}

fn kit(app: &mut App, _: KitParams) -> Result<results::ToolKit, ApiError> {
    super::refresh(app);
    let w = &app.world;
    let own = w.resource::<Kit>().tools.clone();
    let taken = !own.is_empty();
    let reg = w.runtime::<Registry>();
    // A world without a kit yet shows the one it takes with its first tool.
    let tools = if taken { own } else { reg.as_deref().map(|r| (*r.tools).clone()).unwrap_or_default() };
    let (packaged, files, skipped) = match reg.as_deref() {
        Some(r) => (
            r.tools.keys().cloned().collect(),
            r.files.clone(),
            r.skipped.iter().map(|s| results::CatalogSkipped { file: s.file.clone(), reason: s.reason.clone() }).collect(),
        ),
        None => (Vec::new(), BTreeMap::new(), Vec::new()),
    };
    Ok(results::ToolKit { tools, taken, packaged, files, skipped })
}

pub fn register(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "tool.use",
        spec("tool", "Work a tool at its tip for some ticks, as a hand holding work would (on: only on that body), held still where it is; the next tick works it")
            .mutates()
            .returns::<results::ToolUsed>()
            .example(json!({"tool": "60v0", "ticks": 30})),
        use_tool,
    );
    api.add(
        "tool.load",
        spec("tool", "Put consumables into a tool without bodies (up to what it holds): a scene's or an agent's set-up")
            .mutates()
            .returns::<results::ToolLoaded>()
            .example(json!({"tool": "60v0", "kind": "weld_rod", "count": 1})),
        load,
    );
    api.add(
        "tool.info",
        spec("tool", "A tool: its def, what it holds, the work (verb, target, progress), its note, tip and holder")
            .returns::<results::ToolState>()
            .example(json!({"tool": "60v0"})),
        info,
    );
    api.add(
        "tool.list",
        spec("tool", "The tools of the world (working: true for those being worked)").returns::<results::ToolList>().example(json!({})),
        list,
    );
    api.add(
        "tool.kit",
        spec("tool", "This world's tools by name (tool.Kit; before its first tool, the packages' it will take), and the packages' table files and the ones left out")
            .returns::<results::ToolKit>()
            .example(json!({})),
        kit,
    );
}
