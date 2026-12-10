//! Scenes (`*.scene.json`) and prefabs (`*.prefab.json`): levels and templates as data.
//!
//! ```json
//! // scenes/sandbox.scene.json
//! {"format": "gv-scene/1",
//!  "entities": [
//!    {"name": "anchor", "components": {"core.Transform2D": {"pos": [0, 0]}}},
//!    {"name": "arm",    "components": {"core.Transform2D": {"pos": [1, 0]}, "mymod.Link": {"target": "@anchor"}}},
//!    {"prefab": "/prefabs/marker.prefab.json", "name": "m1", "vars": {"x": 2},
//!     "components": {"core.Transform2D": {"rot": 0.5}}}      // JSON merge-patch over the prefab root
//!  ]}
//! // prefabs/marker.prefab.json — one entity (or "entities": [...] with the root first)
//! {"vars": {"x": 0, "y": 0, "label": "marker"},             // defaults; null = required
//!  "name": "{{label}}",
//!  "components": {"core.Transform2D": {"pos": ["{{x}}", "{{y}}"]}}}
//! ```
//! - Every entity spawns with its components by NAME (any registered component works).
//! - `"@name"` strings anywhere in component values become entity ids (`"12v0"`), resolved in
//!   two passes (spawn all, then set components): prefab-local names first, then the scene's,
//!   then a unique `core.Name` in the world. `"@@x"` is the literal string `"@x"`.
//! - `"{{var}}"` (whole string) is replaced by the var's JSON value (numbers stay numbers);
//!   inside longer strings it is interpolated as text. Unknown vars are errors.
//! - A prefab's optional `"meta": {...}` is free JSON for whoever reads the prefab (a game's
//!   catalog, a tool): the engine never interprets it, `scene.prefab_info` returns it.
//! - A scene's optional `"resources": {"<plugin>.<Type>": <json>}` merge-patches (RFC 7386)
//!   registered, JSON-inspectable resources by NAME (sorted), e.g. `{"physics.Settings":
//!   {"length_unit": 0.05}}`; unknown names fail with `similar`.
//! - Loads are all-or-nothing: a failure despawns what was spawned and restores the resources
//!   already patched; `clear` despawns the old entities only after the new ones spawned and the
//!   resources were set successfully.
//! - Determinism: entities spawn in file order, components in name order; placement uses
//!   `libm` sin/cos. Inside a tick (scripts) only already-loaded files are used (prefabs are
//!   preloaded), so results never depend on IO timing.
use crate::{
    AssetPath, Assets,
    api::{asset_err, assets_mut, parse_path},
};
use gv_core::{ApiError, App, Entity, JsonSchema, Name, Transform2D, api::spec, json};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{collections::BTreeMap, sync::Arc};

/// Scene file (`*.scene.json`).
#[derive(Deserialize, Serialize, JsonSchema, Clone, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct SceneFile {
    /// Format marker, `"gv-scene/1"` (optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Free-form description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    /// Resource NAME -> JSON merge patch (RFC 7386) applied onto the resource's current value
    /// when the scene is instantiated, e.g. `{"physics.Settings": {"length_unit": 0.05}}`.
    /// `"@name"` references work as in components. All-or-nothing with the entities.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub resources: Map<String, Value>,
    pub entities: Vec<SceneEntity>,
}

/// One entity of a scene (or of a multi-entity prefab).
#[derive(Deserialize, Serialize, JsonSchema, Clone, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct SceneEntity {
    /// Becomes `core.Name`; the target of `"@name"` references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Instantiate this prefab here; `components` then merge-patch the prefab's root entity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefab: Option<String>,
    /// Prefab variables (only with `prefab`).
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub vars: Map<String, Value>,
    /// Component NAME -> value (see `world.schemas`).
    #[serde(default)]
    pub components: Map<String, Value>,
}

/// Prefab file (`*.prefab.json`): a single entity (`name` + `components`) or several
/// (`entities`, root first), with `{{var}}` placeholders.
#[derive(Deserialize, Serialize, JsonSchema, Clone, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct PrefabFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    /// Declared variables with defaults (`null` = required).
    #[serde(default)]
    pub vars: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub components: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entities: Vec<SceneEntity>,
    /// Named points in the root entity's local frame, [x, y] metres. Informational (not
    /// instantiated): e.g. the hole centres of a cooked part, to place `physics.Joint` anchors.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub anchors: BTreeMap<String, [f64; 2]>,
    /// Free JSON for whoever reads the prefab (a game's catalog entry, a tool's notes). The
    /// engine never interprets it and nothing of it is instantiated; `scene.prefab_info` returns
    /// it. Every other key of a prefab file is checked (unknown ones are errors).
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub meta: Map<String, Value>,
}

/// Where to place a prefab instance: the root's pose; child poses are transformed with it.
#[derive(Deserialize, Serialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    /// [x, y] in metres.
    #[serde(default)]
    pub pos: [f32; 2],
    /// Radians, counter-clockwise.
    #[serde(default)]
    pub rot: f32,
}

// ------------------------------------------------------------------------------------------ errors

fn file_err(path: &str, what: &str, e: impl std::fmt::Display) -> ApiError {
    ApiError::invalid(format!("{path}: {what}: {e}"))
        .hint("fix the file (schema in docs/systems/assets.md, 'Scenes'); assets.info shows its content")
}

// ------------------------------------------------------------------------------------------ fetching

/// Bytes of a scene/prefab: from the cache, a synchronous read (control plane, sync backends)
/// or a Critical request (`Ok(None)` = pending; browser, or packages still mounting). Inside a
/// tick only the cache is used. A read that failed is an error, never "pending": the caller
/// reports it instead of holding the loading gate forever.
fn fetch(app: &App, path: &str, in_tick: bool) -> Result<Option<Arc<[u8]>>, ApiError> {
    let mut a = assets_mut(app)?;
    if !in_tick {
        // Control plane: pick up an edit on disk even with hot reload off (no-op in the browser).
        a.refresh_if_changed(path);
    }
    if let Some(b) = a.ready_bytes(path) {
        return Ok(Some(b));
    }
    if in_tick {
        return Err(ApiError::bad_state(format!("'{path}' is not loaded; inside a tick only already-loaded files can be used"))
            .hint("load it before ticking (assets.request {\"path\": ..., \"priority\": \"critical\"}); package scenes and prefabs are preloaded at mount"));
    }
    let not_found = |msg: &str, hint: Option<String>, similar: &[String]| {
        let mut e = ApiError::not_found("file", format!("'{path}'"))
            .with("reason", json!(msg))
            .hint(hint.unwrap_or_else(|| "scene.list shows available scenes/prefabs; assets.reload {path} retries a failed read".into()));
        if !similar.is_empty() {
            e = e.with("similar", json!(similar));
        }
        e
    };
    if a.has_sync_io() && a.is_mounted() {
        // A synchronous read is final: it either has the bytes or the reason they are missing.
        return match a.load_now(path) {
            Ok(_) => Ok(a.ready_bytes(path)),
            Err(e) => Err(not_found(&e.message, Some(e.hint.clone()).filter(|h| !h.is_empty()), &e.similar)),
        };
    }
    // Async backend (browser) or packages still mounting: request; pending until it arrives.
    let id = a.request(path, crate::Priority::Critical).map_err(ApiError::invalid)?;
    if let crate::LoadState::Failed(msg) = a.state(id) {
        let (hint, similar) = a.entry(id).map(|en| (en.hint.clone(), en.similar.clone())).unwrap_or_default();
        return Err(not_found(&msg, hint, &similar));
    }
    Ok(a.ready_bytes(path))
}

// ------------------------------------------------------------------------------------------ expansion

#[derive(Clone, Debug)]
struct Spec {
    name: Option<String>,
    components: Map<String, Value>,
    scope: usize,
    label: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Scope {
    names: BTreeMap<String, Vec<usize>>,
    parent: Option<usize>,
}

/// What a prefab file says about itself beside its entities.
#[derive(Default)]
struct Header {
    doc: Option<String>,
    meta: Map<String, Value>,
    anchors: BTreeMap<String, [f64; 2]>,
}

struct Builder<'a> {
    app: &'a App,
    in_tick: bool,
    specs: Vec<Spec>,
    scopes: Vec<Scope>,
    pending: Vec<String>,
    /// Every prefab file asked for (read, still loading or failed), in the order of first use.
    files: Vec<String>,
    /// The outermost prefab file's header (for [`resolve_prefab`]).
    top: Option<Header>,
}

impl Builder<'_> {
    fn new_scope(&mut self, parent: Option<usize>) -> usize {
        self.scopes.push(Scope { names: BTreeMap::new(), parent });
        self.scopes.len() - 1
    }
    fn push(&mut self, name: Option<String>, components: Map<String, Value>, scope: usize, label: String) -> usize {
        let i = self.specs.len();
        if let Some(n) = &name {
            self.scopes[scope].names.entry(n.clone()).or_default().push(i);
        }
        self.specs.push(Spec { name, components, scope, label });
        i
    }

    /// Expand a list of scene entities into specs within `scope`.
    fn entities(&mut self, list: &[SceneEntity], scope: usize, origin: &str, depth: usize) -> Result<(), ApiError> {
        for (i, ent) in list.iter().enumerate() {
            let label = format!("{origin} entities[{i}]{}", ent.name.as_ref().map(|n| format!(" '{n}'")).unwrap_or_default());
            match &ent.prefab {
                None => {
                    if !ent.vars.is_empty() {
                        return Err(
                            ApiError::invalid(format!("{label}: 'vars' without 'prefab'")).hint("vars only apply to prefab instances")
                        );
                    }
                    self.push(ent.name.clone(), ent.components.clone(), scope, label);
                }
                Some(p) => {
                    self.prefab(p, &ent.vars, ent.name.clone(), &ent.components, scope, &label, depth + 1)?;
                }
            }
        }
        Ok(())
    }

    /// Expand a prefab instance; returns the index of its root spec.
    #[allow(clippy::too_many_arguments)]
    fn prefab(
        &mut self,
        path: &str,
        vars: &Map<String, Value>,
        name: Option<String>,
        patch: &Map<String, Value>,
        parent_scope: usize,
        label: &str,
        depth: usize,
    ) -> Result<Option<usize>, ApiError> {
        if depth > 8 {
            return Err(ApiError::invalid(format!("{label}: prefabs nested deeper than 8 levels (recursive prefab?)")));
        }
        parse_path(path)?;
        if !self.files.iter().any(|f| f == path) {
            self.files.push(path.to_string());
        }
        let Some(bytes) = fetch(self.app, path, self.in_tick)? else {
            self.pending.push(path.to_string());
            return Ok(None);
        };
        let pf: PrefabFile = serde_json::from_slice(&bytes).map_err(|e| file_err(path, "not a prefab", e))?;
        if self.top.is_none() {
            self.top = Some(Header { doc: pf.doc.clone(), meta: pf.meta.clone(), anchors: pf.anchors.clone() });
        }
        if !pf.entities.is_empty() && (!pf.components.is_empty() || pf.name.is_some()) {
            return Err(ApiError::invalid(format!(
                "{path}: use either 'name'+'components' (one entity) or 'entities' (several), not both"
            )));
        }
        // vars: declared defaults + provided values
        let mut values = pf.vars.clone();
        for (k, v) in vars {
            if !pf.vars.contains_key(k) {
                let declared: Vec<&String> = pf.vars.keys().collect();
                return Err(ApiError::invalid(format!("{label}: prefab {path} has no var '{k}'"))
                    .with("declared_vars", json!(declared))
                    .hint("pass only declared vars (the prefab's \"vars\" object)"));
            }
            values.insert(k.clone(), v.clone());
        }
        if let Some((k, _)) = values.iter().find(|(_, v)| v.is_null()) {
            return Err(
                ApiError::invalid(format!("{label}: prefab {path} requires var '{k}'")).hint(format!("pass vars: {{\"{k}\": ...}}"))
            );
        }
        let template: Vec<SceneEntity> = if pf.entities.is_empty() {
            vec![SceneEntity { name: pf.name.clone(), prefab: None, vars: Map::new(), components: pf.components.clone() }]
        } else {
            pf.entities.clone()
        };
        let mut expanded = Vec::with_capacity(template.len());
        for (i, t) in template.into_iter().enumerate() {
            let subst = |v: &Value| {
                substitute(v, &values).map_err(|e| {
                    ApiError::invalid(format!("{path} entities[{i}]: {e}")).hint("declare every {{var}} in the prefab's \"vars\"")
                })
            };
            let name = match &t.name {
                Some(n) => match subst(&Value::String(n.clone()))? {
                    Value::String(s) => Some(s),
                    other => Some(other.to_string()),
                },
                None => None,
            };
            let mut comps = Map::new();
            for (k, v) in &t.components {
                comps.insert(k.clone(), subst(v)?);
            }
            let mut tv = Map::new();
            for (k, v) in &t.vars {
                tv.insert(k.clone(), subst(v)?);
            }
            expanded.push(SceneEntity { name, prefab: t.prefab.clone(), vars: tv, components: comps });
        }
        // root overrides
        if let Some(root) = expanded.first_mut() {
            if name.is_some() {
                root.name = name;
            }
            for (k, v) in patch {
                let target = root.components.entry(k.clone()).or_insert(Value::Null);
                merge_patch(target, v);
            }
            root.components.retain(|_, v| !v.is_null());
        }
        let scope = self.new_scope(Some(parent_scope));
        let first = self.specs.len();
        let origin = format!("{label} -> prefab {path}");
        // the root is registered in the parent scope too, so the scene can reference it by name
        let before = self.specs.len();
        self.entities(&expanded, scope, &origin, depth)?;
        if self.specs.len() > before
            && let Some(n) = self.specs[first].name.clone()
        {
            self.scopes[parent_scope].names.entry(n).or_default().push(first);
        }
        Ok((self.specs.len() > before).then_some(first))
    }
}

/// RFC 7386 JSON merge patch.
pub fn merge_patch(target: &mut Value, patch: &Value) {
    match patch {
        Value::Object(p) => {
            if !target.is_object() {
                *target = Value::Object(Map::new());
            }
            let t = target.as_object_mut().expect("object");
            for (k, v) in p {
                if v.is_null() {
                    t.remove(k);
                } else {
                    merge_patch(t.entry(k.clone()).or_insert(Value::Null), v);
                }
            }
        }
        other => *target = other.clone(),
    }
}

/// `{{var}}` substitution (see module docs).
pub fn substitute(v: &Value, vars: &Map<String, Value>) -> Result<Value, String> {
    Ok(match v {
        Value::String(s) => {
            if let Some(inner) = s.strip_prefix("{{").and_then(|r| r.strip_suffix("}}"))
                && !inner.contains("{{")
                && !inner.contains("}}")
            {
                let k = inner.trim();
                return vars.get(k).cloned().ok_or_else(|| unknown_var(k, vars));
            }
            if !s.contains("{{") {
                return Ok(v.clone());
            }
            let mut out = String::new();
            let mut rest = s.as_str();
            while let Some(start) = rest.find("{{") {
                out.push_str(&rest[..start]);
                let after = &rest[start + 2..];
                let end = after.find("}}").ok_or_else(|| format!("unterminated '{{{{' in \"{s}\""))?;
                let k = after[..end].trim();
                match vars.get(k) {
                    Some(Value::String(x)) => out.push_str(x),
                    Some(other) => out.push_str(&other.to_string()),
                    None => return Err(unknown_var(k, vars)),
                }
                rest = &after[end + 2..];
            }
            out.push_str(rest);
            Value::String(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| substitute(x, vars)).collect::<Result<_, _>>()?),
        Value::Object(o) => {
            let mut m = Map::new();
            for (k, x) in o {
                m.insert(k.clone(), substitute(x, vars)?);
            }
            Value::Object(m)
        }
        other => other.clone(),
    })
}
fn unknown_var(k: &str, vars: &Map<String, Value>) -> String {
    format!("unknown var '{{{{{k}}}}}' (declared: {})", vars.keys().cloned().collect::<Vec<_>>().join(", "))
}

/// Replace `"@name"` strings (recursively) using `lookup`; `"@@x"` -> `"@x"`.
fn resolve_refs(v: &mut Value, lookup: &mut dyn FnMut(&str) -> Result<Entity, String>) -> Result<(), String> {
    match v {
        Value::String(s) => {
            if let Some(lit) = s.strip_prefix("@@") {
                *s = format!("@{lit}");
            } else if let Some(name) = s.strip_prefix('@') {
                let e = lookup(name)?;
                *s = e.to_string();
            }
        }
        Value::Array(a) => {
            for x in a {
                resolve_refs(x, lookup)?;
            }
        }
        Value::Object(o) => {
            for (_, x) in o.iter_mut() {
                resolve_refs(x, lookup)?;
            }
        }
        _ => {}
    }
    Ok(())
}

// ------------------------------------------------------------------------------------------ instantiate

/// Spawned entities of one instantiation, in spawn order.
#[derive(Clone, Debug, Serialize)]
pub struct Spawned {
    pub entities: Vec<SpawnedEntity>,
}
/// An entity a scene or prefab made.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct SpawnedEntity {
    /// Its id.
    pub entity: Entity,
    /// Its name in the file (`core.Name`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `exclude` (sorted): existing entities invisible to `"@name"` world lookups (they are about
/// to be cleared). `at`: the placement, the root's index, and whether a root without a
/// `core.Transform2D` gets one there (a prefab file's root does; a capture's keeps having none).
fn spawn_specs(
    app: &mut App,
    specs: Vec<Spec>,
    scopes: &[Scope],
    at: Option<(Placement, usize, bool)>,
    exclude: &[Entity],
) -> Result<Spawned, ApiError> {
    // 1. validate component names before touching the world
    for s in &specs {
        for k in s.components.keys() {
            if app.world.registry().info(k).is_none() {
                return Err(ApiError::invalid(format!("{}: unknown component '{k}'", s.label))
                    .with("similar", json!(app.world.registry().similar_components(k)))
                    .hint("world.schemas lists registered components; mod components exist only while their mod is loaded"));
            }
        }
    }
    // 2. spawn all (ids known for references)
    let ents: Vec<Entity> = specs
        .iter()
        .map(|s| {
            let e = app.world.spawn();
            if let Some(n) = &s.name {
                app.world.insert(e, Name(n.clone()));
            }
            e
        })
        .collect();
    let undo = |app: &mut App, ents: &[Entity]| {
        for &e in ents.iter().rev() {
            app.world.unspawn(e); // exact undo: ids and state hash as if never spawned
        }
    };
    // 3. resolve refs and set components
    for (i, s) in specs.iter().enumerate() {
        for (k, v) in &s.components {
            let mut v = v.clone();
            let world = &app.world;
            let mut lookup = |name: &str| -> Result<Entity, String> {
                let mut sc = Some(s.scope);
                while let Some(si) = sc {
                    if let Some(idx) = scopes[si].names.get(name) {
                        let mut uniq: Vec<usize> = idx.clone();
                        uniq.dedup();
                        return match uniq.as_slice() {
                            [one] => Ok(ents[*one]),
                            many => Err(format!("'@{name}' is ambiguous: {} entities have that name here", many.len())),
                        };
                    }
                    sc = scopes[si].parent;
                }
                let found: Vec<Entity> =
                    world.find_by_name(name).into_iter().filter(|e| !ents.contains(e) && exclude.binary_search(e).is_err()).collect();
                match found.as_slice() {
                    [one] => Ok(*one),
                    [] => {
                        let mut known: Vec<&String> = scopes.iter().flat_map(|s| s.names.keys()).collect();
                        known.sort();
                        known.dedup();
                        Err(format!(
                            "unresolved reference '@{name}' (names here: {}); use '@@' for a literal '@'",
                            known.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
                        ))
                    }
                    many => Err(format!("'@{name}' matches {} entities in the world; give it a unique name", many.len())),
                }
            };
            if let Err(e) = resolve_refs(&mut v, &mut lookup) {
                undo(app, &ents);
                return Err(ApiError::invalid(format!("{} component '{k}': {e}", s.label))
                    .hint("references are \"@<name>\" of an entity in this scene/prefab or a uniquely named world entity"));
            }
            if let Err(e) = app.world.set_json(ents[i], k, v) {
                undo(app, &ents);
                let mut err: ApiError = e.into();
                err.message = format!("{}: {}", s.label, err.message);
                return Err(err);
            }
        }
    }
    // 4. placement of a prefab instance (root index given)
    if let Some((pl, root, pose_root)) = at {
        let (s, c) = (libm::sinf(pl.rot), libm::cosf(pl.rot));
        let mut tr = app.world.store_mut::<Transform2D>();
        for (i, &e) in ents.iter().enumerate().skip(root) {
            if let Some(t) = tr.get_mut(e) {
                let [x, y] = t.pos;
                t.pos = [c * x - s * y + pl.pos[0], s * x + c * y + pl.pos[1]];
                t.rot += pl.rot;
            } else if i == root && pose_root {
                tr.insert(e, Transform2D { pos: pl.pos, rot: pl.rot });
            }
        }
    }
    Ok(Spawned { entities: ents.iter().zip(&specs).map(|(&entity, s)| SpawnedEntity { entity, name: s.name.clone() }).collect() })
}

fn in_tick(app: &App) -> bool {
    app.running_stage().is_some_and(|s| s != gv_core::Stage::Frame)
}

/// Outcome of [`load_scene`].
pub enum SceneLoad {
    Done {
        spawned: Spawned,
        cleared: usize,
        /// Resources the scene set (sorted NAMEs).
        resources: Vec<String>,
    },
    /// Files are still loading (async backend); retried every frame by [`pump`](crate::pump).
    Pending(Vec<String>),
}

/// Load and instantiate a scene. `clear` despawns every entity first (control plane only).
pub fn load_scene(app: &mut App, path: &str, clear: bool) -> Result<SceneLoad, ApiError> {
    parse_path(path)?;
    let tick = in_tick(app);
    if clear && tick {
        return Err(
            ApiError::bad_state("scene.load {clear: true} cannot run inside a tick").hint("call it from the control plane between ticks")
        );
    }
    let Some(bytes) = fetch(app, path, tick)? else {
        return Ok(SceneLoad::Pending(vec![path.to_string()]));
    };
    let scene: SceneFile = serde_json::from_slice(&bytes).map_err(|e| file_err(path, "not a scene", e))?;
    let mut b = Builder { app, in_tick: tick, specs: Vec::new(), scopes: Vec::new(), pending: Vec::new(), files: Vec::new(), top: None };
    let root = b.new_scope(None);
    b.entities(&scene.entities, root, path, 0)?;
    if !b.pending.is_empty() {
        return Ok(SceneLoad::Pending(b.pending));
    }
    let (specs, scopes) = (b.specs, b.scopes);
    // Resources are checked (names, opacity) before anything is spawned.
    let res_names = check_resources(app, &scene.resources, path)?;
    // clear: spawn the new entities first, then despawn the old ones only on success, so a
    // failed load leaves the world as it was (no snapshot/restore, which can't run in a stage).
    let mut old: Vec<Entity> = if clear { app.world.entities().collect() } else { Vec::new() };
    old.sort();
    let spawned = spawn_specs(app, specs, &scopes, None, &old)?;
    if let Err(e) = apply_resources(app, &scene.resources, &res_names, &scopes, &spawned, &old, path) {
        for se in spawned.entities.iter().rev() {
            app.world.despawn(se.entity);
        }
        return Err(e);
    }
    for &e in &old {
        app.world.despawn(e);
    }
    if !tick && let Some(mut loads) = app.world.runtime_mut::<SceneLoads>() {
        loads.loaded += 1;
        loads.cleared += u64::from(clear);
    }
    log::info!(
        target: "assets",
        "scene {path}: spawned {} entities{}{}",
        spawned.entities.len(),
        if clear { format!(" (cleared {})", old.len()) } else { String::new() },
        if res_names.is_empty() { String::new() } else { format!(", set resources {}", res_names.join(", ")) }
    );
    Ok(SceneLoad::Done { spawned, cleared: old.len(), resources: res_names })
}

/// Sorted resource names of a scene's `"resources"` section; each must be registered and
/// JSON-inspectable. Nothing is changed.
fn check_resources(app: &App, patches: &Map<String, Value>, path: &str) -> Result<Vec<String>, ApiError> {
    let mut names: Vec<String> = patches.keys().cloned().collect();
    names.sort();
    let reg = app.world.registry();
    for n in &names {
        match reg.resource_info(n) {
            None => {
                return Err(ApiError::invalid(format!("{path} resources: unknown resource '{n}'"))
                    .with("similar", json!(gv_core::registry::similar(n, reg.resource_names())))
                    .hint("resources are given by NAME (\"<plugin>.<Type>\"); world.stats lists registered resources, world.resource {\"name\": ...} shows one"));
            }
            Some(info) if !info.inspect => {
                return Err(ApiError::invalid(format!("{path} resources: resource '{n}' is opaque (not JSON-settable)"))
                    .hint("set it through its plugin's API methods instead (e.g. physics.set_gravity for physics.World)"));
            }
            Some(_) => {}
        }
    }
    Ok(names)
}

/// Apply a scene's resource merge patches (by NAME, sorted), all-or-nothing: on a failure the
/// resources set so far get their previous value back. `"@name"` strings resolve against the
/// scene's top-level names, then uniquely named world entities (not the ones being cleared).
fn apply_resources(
    app: &mut App,
    patches: &Map<String, Value>,
    names: &[String],
    scopes: &[Scope],
    spawned: &Spawned,
    cleared: &[Entity],
    path: &str,
) -> Result<(), ApiError> {
    let mut plan: Vec<(&str, Value, Value)> = Vec::with_capacity(names.len());
    for n in names {
        let current = app.world.resource_json(n)?;
        let mut patch = patches[n.as_str()].clone();
        let world = &app.world;
        let mut lookup = |name: &str| -> Result<Entity, String> {
            if let Some(idx) = scopes.first().and_then(|s| s.names.get(name)) {
                let mut uniq = idx.clone();
                uniq.dedup();
                return match uniq.as_slice() {
                    [one] => Ok(spawned.entities[*one].entity),
                    many => Err(format!("'@{name}' is ambiguous: {} entities have that name in the scene", many.len())),
                };
            }
            let ours: Vec<Entity> = spawned.entities.iter().map(|s| s.entity).collect();
            let found: Vec<Entity> =
                world.find_by_name(name).into_iter().filter(|e| !ours.contains(e) && cleared.binary_search(e).is_err()).collect();
            match found.as_slice() {
                [one] => Ok(*one),
                [] => Err(format!("unresolved reference '@{name}'; use '@@' for a literal '@'")),
                many => Err(format!("'@{name}' matches {} entities in the world; give it a unique name", many.len())),
            }
        };
        if let Err(e) = resolve_refs(&mut patch, &mut lookup) {
            return Err(ApiError::invalid(format!("{path} resources '{n}': {e}"))
                .hint("references are \"@<name>\" of a top-level scene entity or a uniquely named world entity"));
        }
        let mut next = current.clone();
        merge_patch(&mut next, &patch);
        plan.push((n.as_str(), current, next));
    }
    for i in 0..plan.len() {
        let (name, _, next) = &plan[i];
        if let Err(e) = app.world.set_resource_json(name, next.clone()) {
            for (prev, before, _) in plan[..i].iter().rev() {
                if let Err(re) = app.world.set_resource_json(prev, before.clone()) {
                    log::error!(target: "assets", "{path}: could not restore resource '{prev}' after a failed scene load: {re}");
                }
            }
            let mut err: ApiError = e.into();
            err.message = format!("{path} resources: {}", err.message);
            return Err(err.with("resource", json!(name)));
        }
    }
    Ok(())
}

/// Instantiate a prefab. `None` = still loading (async backend, control plane).
pub fn spawn_prefab(
    app: &mut App,
    path: &str,
    at: Option<Placement>,
    name: Option<String>,
    vars: &Map<String, Value>,
) -> Result<Option<Spawned>, ApiError> {
    let tick = in_tick(app);
    let mut b = Builder { app, in_tick: tick, specs: Vec::new(), scopes: Vec::new(), pending: Vec::new(), files: Vec::new(), top: None };
    let top = b.new_scope(None);
    let root = b.prefab(path, vars, name, &Map::new(), top, "scene.spawn", 1)?;
    if !b.pending.is_empty() {
        return Ok(None);
    }
    let Some(root) = root else {
        return Err(ApiError::invalid(format!("prefab {path} has no entities")));
    };
    let (specs, scopes) = (b.specs, b.scopes);
    spawn_specs(app, specs, &scopes, Some((at.unwrap_or_default(), root, true)), &[]).map(Some)
}

/// An entity of a [`ResolvedPrefab`].
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedEntity {
    /// Its `core.Name` (after `{{vars}}`), if the file gives it one.
    pub name: Option<String>,
    /// Component NAME -> value, as an instantiation would set them: nested prefabs expanded,
    /// `{{vars}}` substituted, patches merged. `"@name"` references are still names.
    pub components: Map<String, Value>,
}

/// A prefab expanded into the entities an instantiation makes, without making them
/// ([`resolve_prefab`]): for code that needs to know what a prefab is before (or instead of)
/// spawning it, e.g. a game's catalog of spawnable things. [`spawn_resolved`] instantiates it.
/// [`capture_entities`] makes one of living entities.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedPrefab {
    /// The prefab file, as it was asked for.
    pub path: String,
    /// The file's `doc`.
    pub doc: Option<String>,
    /// The file's `meta`: free JSON the engine does not interpret.
    pub meta: Map<String, Value>,
    /// The file's `anchors`.
    pub anchors: BTreeMap<String, [f64; 2]>,
    /// The entities in spawn order, the root first.
    pub entities: Vec<ResolvedEntity>,
    /// Every prefab file it was read from (this one first, then nested ones as they are named
    /// in the files).
    pub files: Vec<String>,
    /// Where each entity's `"@name"` references are looked up (parallel to `entities`).
    scope_of: Vec<usize>,
    labels: Vec<String>,
    scopes: Vec<Scope>,
    /// Made by [`capture_entities`]: its references are prefab-local keys, and a root without
    /// a pose keeps having none when it is spawned.
    captured: bool,
}

/// Expand a prefab (nested prefabs and `{{vars}}` included) into its entities without spawning
/// anything. `Ok(None)` = one of its files is still loading (it was requested with priority
/// critical: ask again later). Reads files like [`spawn_prefab`] does: inside a tick only what is
/// already loaded.
pub fn resolve_prefab(app: &App, path: &str, vars: &Map<String, Value>) -> Result<Option<ResolvedPrefab>, ApiError> {
    resolve_prefab_reading(app, path, vars, &mut Vec::new())
}

/// [`resolve_prefab`] that also says which prefab files it went through: `files` receives every
/// one it asked for, in the order of first use, also when it fails or a file is still loading.
/// For a caller that keeps the result and wants to know when to ask again: when one of these
/// files is read again (`Assets::generation`), the answer may be another, an error included.
pub fn resolve_prefab_reading(
    app: &App,
    path: &str,
    vars: &Map<String, Value>,
    files: &mut Vec<String>,
) -> Result<Option<ResolvedPrefab>, ApiError> {
    let tick = in_tick(app);
    let mut b = Builder { app, in_tick: tick, specs: Vec::new(), scopes: Vec::new(), pending: Vec::new(), files: Vec::new(), top: None };
    let top = b.new_scope(None);
    let root = b.prefab(path, vars, None, &Map::new(), top, "prefab", 1);
    files.clone_from(&b.files);
    let root = root?;
    if !b.pending.is_empty() {
        return Ok(None);
    }
    if root.is_none() {
        return Err(ApiError::invalid(format!("prefab {path} has no entities")));
    }
    let Header { doc, meta, anchors } = b.top.unwrap_or_default();
    let (mut entities, mut scope_of, mut labels) = (Vec::new(), Vec::new(), Vec::new());
    for s in b.specs {
        entities.push(ResolvedEntity { name: s.name, components: s.components });
        scope_of.push(s.scope);
        labels.push(s.label);
    }
    Ok(Some(ResolvedPrefab {
        path: path.to_string(),
        doc,
        meta,
        anchors,
        entities,
        files: b.files,
        scope_of,
        labels,
        scopes: b.scopes,
        captured: false,
    }))
}

/// Instantiate a [`ResolvedPrefab`] as [`spawn_prefab`] would the file it came from, with the
/// components its entities have now (the caller may have changed them): the same entities in the
/// same order, placed by `at`. `name` names the root (`core.Name`); `"@name"` references inside
/// the prefab keep resolving by the names in its files (a capture's by its prefab-local keys).
/// All-or-nothing, like every instantiation.
pub fn spawn_resolved(app: &mut App, prefab: &ResolvedPrefab, at: Option<Placement>, name: Option<String>) -> Result<Spawned, ApiError> {
    let mut specs: Vec<Spec> = prefab
        .entities
        .iter()
        .enumerate()
        .map(|(i, e)| Spec {
            name: e.name.clone(),
            components: e.components.clone(),
            scope: prefab.scope_of.get(i).copied().unwrap_or(0),
            label: prefab.labels.get(i).cloned().unwrap_or_else(|| format!("prefab {} entities[{i}]", prefab.path)),
        })
        .collect();
    let Some(root) = specs.first_mut() else {
        return Err(ApiError::invalid(format!("prefab {} has no entities", prefab.path)));
    };
    if name.is_some() {
        root.name = name;
    }
    spawn_specs(app, specs, &prefab.scopes, Some((at.unwrap_or_default(), 0, !prefab.captured)), &[])
}

/// The scenes the control plane loaded (between ticks: the start scene, `scene.load` of an
/// agent or the game; a load a script does inside a tick is not counted): how many, and how
/// many of them replaced the world (`clear`). Runtime, never state, and it only grows: what a
/// plugin that remembers something of the world outside the state (the game's effect pool)
/// compares with what it last saw, to know that a world was loaded or replaced. No stage runs
/// for a scene load (`Stage::PostRestore` is for a world put back).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SceneLoads {
    /// Scenes instantiated between ticks.
    pub loaded: u64,
    /// Those of them that replaced every entity.
    pub cleared: u64,
}

/// Pending scene loads (async backends), applied by [`apply_pending`]. Control-plane state:
/// a restore (snapshot.load/import, save.load, rpc.batch rollback) drops them.
#[derive(Default)]
pub struct PendingScenes(pub Vec<(String, bool)>);

pub(crate) fn pending_count(app: &App) -> usize {
    app.world.runtime::<PendingScenes>().map_or(0, |p| p.0.len())
}

/// A pending scene load that failed when its files arrived (or could not be read).
#[derive(Clone, Debug, serde::Serialize, JsonSchema)]
pub struct SceneLoadError {
    /// The scene.
    pub path: String,
    /// What went wrong.
    pub error: String,
    /// What to do about it.
    pub hint: Option<String>,
}

/// Failed pending scene loads: the most recent ones (shown by `scene.list` as `failed_loads`)
/// and a running total, so engine drivers can react to new failures (`total` grows).
#[derive(Default)]
pub struct SceneErrors {
    pub recent: Vec<SceneLoadError>,
    pub total: u64,
}
const RECENT_SCENE_ERRORS: usize = 16;

/// Retry pending scene loads whose files have arrived (called by [`crate::pump`]). A load that
/// fails is dropped, logged and recorded in [`SceneErrors`]. Waits while an agent program holds
/// the simulation and is not waiting for content (`SimControl::content_may_apply`).
pub fn apply_pending(app: &mut App) {
    if !app.control.content_may_apply() {
        return; // an agent program holds the simulation and is not waiting for content
    }
    let list = match app.world.runtime_mut::<PendingScenes>() {
        Some(mut p) if !p.0.is_empty() => std::mem::take(&mut p.0),
        _ => return,
    };
    let mut keep = Vec::new();
    for (path, clear) in list {
        match load_scene(app, &path, clear) {
            Ok(SceneLoad::Pending(_)) => keep.push((path, clear)),
            Ok(SceneLoad::Done { .. }) => {}
            Err(e) => {
                log::error!(target: "assets", "pending scene load {path} failed: {e}");
                if let Some(mut errs) = app.world.runtime_mut::<SceneErrors>() {
                    errs.total += 1;
                    let hint = e.data.get("hint").and_then(Value::as_str).map(String::from);
                    errs.recent.push(SceneLoadError { path, error: e.message.clone(), hint });
                    let n = errs.recent.len();
                    if n > RECENT_SCENE_ERRORS {
                        errs.recent.drain(..n - RECENT_SCENE_ERRORS);
                    }
                }
            }
        }
    }
    if let Some(mut p) = app.world.runtime_mut::<PendingScenes>() {
        keep.append(&mut p.0);
        p.0 = keep;
    }
}

/// `PostRestore`: pending scene loads belong to the state that was replaced; applying them
/// later would spawn (or with `clear`, wipe) on top of the restored world.
pub(crate) fn drop_pending_on_restore(app: &mut App) {
    let Some(mut p) = app.world.runtime_mut::<PendingScenes>() else { return };
    for (path, clear) in std::mem::take(&mut p.0) {
        log::warn!(target: "assets", "restore: dropped the pending scene load {path} (clear: {clear}); call scene.load again if it is still wanted");
    }
}

// ------------------------------------------------------------------------------------------ save

fn looks_like_entity(s: &str) -> bool {
    s.split_once('v').is_some_and(|(a, b)| {
        !a.is_empty() && !b.is_empty() && a.bytes().all(|c| c.is_ascii_digit()) && b.bytes().all(|c| c.is_ascii_digit())
    })
}

/// Serialize entities to a [`SceneFile`]. `with`: only entities having all these components;
/// `exclude`: components to leave out; `resources`: resource NAMEs to include (their full JSON
/// value, applied as a merge patch when the scene is loaded). Entity references become
/// `"@name"`; referenced entities without a unique name get one (`"<name>_<index>"` or
/// `"entity_<index>"`). References to entities outside the saved set stay raw ids; see
/// [`capture_scene_checked`] to pull them in or get them reported.
pub fn capture_scene(app: &App, with: &[String], exclude: &[String], resources: &[String]) -> Result<SceneFile, ApiError> {
    capture_scene_checked(app, with, exclude, resources, false).map(|(scene, _)| scene)
}

/// A reference that `scene.save` could not turn into `"@name"`: it points at an entity outside
/// the saved set (or a dead one), so the file keeps the raw id, which binds to whatever entity
/// has that id when the scene is loaded.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct DanglingRef {
    /// Saved entity (its id in the live world) holding the reference; absent for resources.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity: Option<String>,
    /// Its name in the file, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Component NAME holding the reference (or the resource NAME).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    /// JSON pointer inside the component / resource value.
    pub pointer: String,
    /// The referenced id as written.
    pub id: String,
    /// Whether that entity exists in the live world (false: the reference was already dead).
    pub alive: bool,
}

/// [`capture_scene`] that can also save every live entity the saved ones reference
/// (`include_referenced`, transitively), and reports the references that stay raw ids.
pub fn capture_scene_checked(
    app: &App,
    with: &[String],
    exclude: &[String],
    resources: &[String],
    include_referenced: bool,
) -> Result<(SceneFile, Vec<DanglingRef>), ApiError> {
    let with_s: Vec<&str> = with.iter().map(String::as_str).collect();
    for n in with.iter().chain(exclude) {
        if app.world.registry().info(n).is_none() {
            return Err(
                gv_core::ReflectError::UnknownComponent { name: n.clone(), similar: app.world.registry().similar_components(n) }.into()
            );
        }
    }
    let mut res_values: BTreeMap<String, Value> = BTreeMap::new();
    for n in resources {
        let reg = app.world.registry();
        match reg.resource_info(n) {
            None => {
                return Err(ApiError::invalid(format!("scene.save: unknown resource '{n}'"))
                    .with("similar", json!(gv_core::registry::similar(n, reg.resource_names())))
                    .hint("resources are given by NAME; world.stats lists registered resources"));
            }
            Some(info) if !info.inspect => {
                return Err(ApiError::invalid(format!("scene.save: resource '{n}' is opaque and cannot be saved in a scene"))
                    .hint("leave it out; opaque resources (e.g. physics.World) are rebuilt from components or snapshots"));
            }
            Some(_) => {}
        }
        res_values.insert(n.clone(), app.world.resource_json(n)?);
    }
    let mut ents: Vec<Entity> = if with.is_empty() { app.world.entities().collect() } else { app.world.query_names(&with_s, &[])? };
    ents.sort(); // index order: saved files are stable and reload with the same relative order
    // Every entity-id string in a JSON value.
    fn ids_in(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) if looks_like_entity(s) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|x| ids_in(x, out)),
            Value::Object(o) => o.values().for_each(|x| ids_in(x, out)),
            _ => {}
        }
    }
    let mut in_set: std::collections::BTreeSet<Entity> = ents.iter().copied().collect();
    let mut pull = |refs: Vec<String>, ents: &mut Vec<Entity>| {
        for r in refs {
            if let Ok(t) = r.parse::<Entity>()
                && app.world.is_alive(t)
                && in_set.insert(t)
            {
                ents.push(t);
            }
        }
    };
    if include_referenced {
        let mut refs = Vec::new();
        res_values.values().for_each(|v| ids_in(v, &mut refs));
        pull(refs, &mut ents);
    }
    let mut comps: Vec<(Entity, Option<String>, Map<String, Value>)> = Vec::new();
    let mut i = 0;
    while i < ents.len() {
        let e = ents[i];
        i += 1;
        let name = app.world.get::<Name>(e).map(|n| n.0.clone());
        let mut m = match app.world.entity_json(e, None)? {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        m.remove(<Name as gv_core::Component>::NAME);
        for x in exclude {
            m.remove(x);
        }
        if include_referenced {
            // Pull live referenced entities into the file (transitively), so references become
            // "@name" instead of raw ids.
            let mut refs = Vec::new();
            m.values().for_each(|v| ids_in(v, &mut refs));
            pull(refs, &mut ents);
        }
        comps.push((e, name, m));
    }
    comps.sort_by_key(|(e, _, _)| *e);
    // which saved entities are referenced?
    let ids: BTreeMap<String, usize> = comps.iter().enumerate().map(|(i, (e, _, _))| (e.to_string(), i)).collect();
    let mut referenced = vec![false; comps.len()];
    fn scan(v: &Value, ids: &BTreeMap<String, usize>, hit: &mut [bool]) {
        match v {
            Value::String(s) if looks_like_entity(s) => {
                if let Some(&i) = ids.get(s) {
                    hit[i] = true;
                }
            }
            Value::Array(a) => a.iter().for_each(|x| scan(x, ids, hit)),
            Value::Object(o) => o.values().for_each(|x| scan(x, ids, hit)),
            _ => {}
        }
    }
    for (_, _, m) in &comps {
        for v in m.values() {
            scan(v, &ids, &mut referenced);
        }
    }
    for v in res_values.values() {
        scan(v, &ids, &mut referenced);
    }
    let mut count: BTreeMap<String, usize> = BTreeMap::new();
    for (_, n, _) in &comps {
        if let Some(n) = n {
            *count.entry(n.clone()).or_default() += 1;
        }
    }
    let mut names: Vec<Option<String>> = comps.iter().map(|(_, n, _)| n.clone()).collect();
    for i in 0..comps.len() {
        if referenced[i] && names[i].as_ref().is_none_or(|n| count[n] > 1) {
            let base = names[i].clone().unwrap_or_else(|| "entity".into());
            let mut cand = format!("{base}_{}", comps[i].0.index);
            while count.contains_key(&cand) {
                cand.push('_');
            }
            count.insert(cand.clone(), 1);
            names[i] = Some(cand);
        }
    }
    fn rewrite(v: &mut Value, ids: &BTreeMap<String, usize>, names: &[Option<String>]) {
        match v {
            Value::String(s) => {
                if s.starts_with('@') {
                    *s = format!("@{s}");
                } else if let Some(&i) = ids.get(s.as_str())
                    && looks_like_entity(s)
                    && let Some(n) = &names[i]
                {
                    *s = format!("@{n}");
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|x| rewrite(x, ids, names)),
            Value::Object(o) => o.values_mut().for_each(|x| rewrite(x, ids, names)),
            _ => {}
        }
    }
    // Entity-id strings left after rewriting, with their JSON pointers.
    fn raw_ids(v: &Value, ptr: &str, out: &mut Vec<(String, String)>) {
        match v {
            Value::String(s) if looks_like_entity(s) => out.push((ptr.to_string(), s.clone())),
            Value::Array(a) => a.iter().enumerate().for_each(|(k, x)| raw_ids(x, &format!("{ptr}/{k}"), out)),
            Value::Object(o) => o.iter().for_each(|(k, x)| raw_ids(x, &format!("{ptr}/{}", k.replace('~', "~0").replace('/', "~1")), out)),
            _ => {}
        }
    }
    let alive = |id: &str| id.parse::<Entity>().is_ok_and(|t| app.world.is_alive(t));
    let mut dangling = Vec::new();
    let mut out = SceneFile { format: Some("gv-scene/1".into()), doc: None, resources: Map::new(), entities: Vec::new() };
    for (n, mut v) in res_values {
        rewrite(&mut v, &ids, &names);
        let mut raw = Vec::new();
        raw_ids(&v, "", &mut raw);
        for (pointer, id) in raw {
            let alive = alive(&id);
            dangling.push(DanglingRef { entity: None, name: None, component: None, resource: Some(n.clone()), pointer, id, alive });
        }
        out.resources.insert(n, v);
    }
    for (i, (e, _, mut m)) in comps.into_iter().enumerate() {
        for v in m.values_mut() {
            rewrite(v, &ids, &names);
        }
        let before = dangling.len();
        for (c, v) in &m {
            let mut raw = Vec::new();
            raw_ids(v, "", &mut raw);
            for (pointer, id) in raw {
                let alive = alive(&id);
                dangling.push(DanglingRef {
                    entity: Some(e.to_string()),
                    name: names[i].clone(),
                    component: Some(c.clone()),
                    resource: None,
                    pointer,
                    id,
                    alive,
                });
            }
        }
        if dangling.len() > before {
            log::warn!(target: "assets", "scene.save: entity {e} references entities outside the saved set; ids kept verbatim");
        }
        out.entities.push(SceneEntity { name: names[i].clone(), prefab: None, vars: Map::new(), components: m });
    }
    Ok((out, dangling))
}

// ------------------------------------------------------------------------------------------ capture

/// How [`capture_entities`] captures.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CaptureOptions {
    /// The frame the captured poses are relative to. An entity at pose `p` is captured at
    /// `origin⁻¹ · p`, and [`spawn_resolved`] at placement `at` puts it at `at · origin⁻¹ · p`:
    /// spawned at `origin`, every entity is where it was captured.
    pub origin: Placement,
    /// Components (NAMEs) left out of every entity.
    pub exclude: Vec<String>,
}

/// What [`capture_entities`] took out of the value.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct CaptureReport {
    /// Every reference to an entity outside the list (or to a dead one): in list order, then
    /// component NAME order, then the order of the fields.
    pub dropped: Vec<DroppedRef>,
}

/// How a reference to an entity outside the list left a captured value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Dropped {
    /// The field is `null` in the value (an optional reference is none).
    Field,
    /// The element is taken out of its array.
    Element,
    /// The whole component is left out: it does not take the value without the reference
    /// (a joint between a listed body and one outside the list).
    Component,
}

/// A reference [`capture_entities`] took out.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct DroppedRef {
    /// Position in the list of the entity that holds it.
    pub index: usize,
    /// That entity (its id in the live world).
    pub entity: Entity,
    /// The component NAME.
    pub component: String,
    /// JSON pointer of the field inside the component, as the component was read.
    pub pointer: String,
    /// The id it held.
    pub id: String,
    /// Whether that entity is alive (false: the reference was already dead).
    pub alive: bool,
    /// What was taken out.
    pub dropped: Dropped,
}

/// The prefab-local key of the `i`th captured entity (what its references become: `"@#i"`).
fn capture_key(i: usize) -> String {
    format!("#{i}")
}

/// Take the references to entities that are not `local` out of `v` (see [`Dropped`]); each
/// one taken out is pushed as (pointer, id, how).
fn drop_outside(v: &mut Value, ptr: &str, local: &BTreeMap<String, usize>, out: &mut Vec<(String, String, Dropped)>) {
    let outside = |s: &str| looks_like_entity(s) && !local.contains_key(s);
    if let Value::String(s) = v
        && outside(s)
    {
        out.push((ptr.to_string(), s.clone(), Dropped::Field));
        *v = Value::Null;
        return;
    }
    match v {
        Value::Array(a) => {
            let mut k = 0;
            a.retain_mut(|x| {
                let p = format!("{ptr}/{k}");
                k += 1;
                if let Value::String(s) = x
                    && outside(s)
                {
                    out.push((p, s.clone(), Dropped::Element));
                    return false;
                }
                drop_outside(x, &p, local, out);
                true
            });
        }
        Value::Object(o) => {
            for (key, x) in o.iter_mut() {
                drop_outside(x, &format!("{ptr}/{}", key.replace('~', "~0").replace('/', "~1")), local, out);
            }
        }
        _ => {}
    }
}

/// Turn the ids of `local` entities into their prefab-local references and escape every other
/// string that starts with `@` (`"@@"`), as `scene.save` does.
fn localize(v: &mut Value, local: &BTreeMap<String, usize>) {
    match v {
        Value::String(s) => {
            if s.starts_with('@') {
                s.insert(0, '@');
            } else if let Some(&i) = local.get(s.as_str()) {
                *s = format!("@{}", capture_key(i));
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| localize(x, local)),
        Value::Object(o) => o.values_mut().for_each(|x| localize(x, local)),
        _ => {}
    }
}

/// Capture living entities as a prefab value: what [`spawn_resolved`] makes a copy of, anywhere.
///
/// - The first entity is the root. Every component of every entity is captured by NAME, as
///   [`capture_scene`] writes it (the component's own serialization), except `core.Name` (it
///   is the entity's `name`) and `options.exclude`.
/// - A reference between listed entities (an id string in a component, `physics.Joint.a`)
///   becomes a prefab-local reference that a spawn binds to the new entity. One to an entity
///   outside the list (or a dead one) is taken out and reported ([`DroppedRef`]): a field
///   becomes `null`, an array element goes; a component that then no longer takes its value
///   ([`gv_core::World::check_json`]) is left out whole. No raw id stays in the value.
/// - `core.Transform2D` is captured relative to `options.origin`; spawn the value with a
///   placement to put it anywhere. Nothing else is moved: a world-frame vector in another
///   component (`physics.Velocity.linvel`) is captured as it is, and so is a depth layer
///   (`physics.DepthLayer`): the copy is on the layers of the original unless the caller
///   edits the value (its entities' `components` are public).
/// - Errors (nothing is captured): an empty list, a dead entity (NOT_FOUND, with its `index`),
///   an entity listed twice (both positions), an unknown name in `exclude`, an origin that is
///   not finite, and a component that cannot be written as JSON (UNSUPPORTED, naming it: leave
///   it out with `exclude`).
///
/// Read only; any number of entities (10 000 take a few tens of ms, docs/systems/assets.md).
pub fn capture_entities(app: &App, list: &[Entity], options: &CaptureOptions) -> Result<(ResolvedPrefab, CaptureReport), ApiError> {
    if list.is_empty() {
        return Err(ApiError::invalid("capture: the list is empty")
            .hint("list the entities to capture, the root first (a body and what is fastened to it)"));
    }
    for n in &options.exclude {
        if app.world.registry().info(n).is_none() {
            return Err(
                gv_core::ReflectError::UnknownComponent { name: n.clone(), similar: app.world.registry().similar_components(n) }.into()
            );
        }
    }
    let o = options.origin;
    if !(o.pos.iter().all(|x| x.is_finite()) && o.rot.is_finite()) {
        return Err(ApiError::invalid(format!("capture: the origin {o:?} is not finite"))
            .hint("origin is a pose: pos [x, y] in metres, rot in radians"));
    }
    // Position of each listed entity, by id.
    let mut local: BTreeMap<String, usize> = BTreeMap::new();
    for (i, &e) in list.iter().enumerate() {
        if !app.world.is_alive(e) {
            return Err(ApiError::not_found("entity", e).with("entity", json!(e)).with("index", json!(i)).hint(
                "capture lists living entities: it was despawned (or the id is from before a restore); world.query finds them again",
            ));
        }
        if let Some(&first) = local.get(&e.to_string()) {
            return Err(ApiError::invalid(format!("capture: {e} is listed twice (at {first} and at {i})"))
                .with("entity", json!(e))
                .with("indices", json!([first, i]))
                .hint("list each entity once"));
        }
        local.insert(e.to_string(), i);
    }
    // The origin's inverse, in f64 (libm: the same on every platform).
    let (os, oc) = (libm::sin(f64::from(o.rot)), libm::cos(f64::from(o.rot)));
    let relative = |t: Transform2D| {
        let (dx, dy) = (f64::from(t.pos[0]) - f64::from(o.pos[0]), f64::from(t.pos[1]) - f64::from(o.pos[1]));
        Transform2D { pos: [(oc * dx + os * dy) as f32, (-os * dx + oc * dy) as f32], rot: (f64::from(t.rot) - f64::from(o.rot)) as f32 }
    };
    let name_key = <Name as gv_core::Component>::NAME;
    let pose_key = <Transform2D as gv_core::Component>::NAME;
    let mut scope = Scope::default();
    let (mut entities, mut labels) = (Vec::with_capacity(list.len()), Vec::with_capacity(list.len()));
    let mut report = CaptureReport::default();
    let mut found = Vec::new();
    for (i, &e) in list.iter().enumerate() {
        let name = app.world.get::<Name>(e).map(|n| n.0.clone());
        let mut components = Map::new();
        for c in app.world.components_of(e) {
            if c == name_key || options.exclude.iter().any(|x| x == c) {
                continue;
            }
            let mut v = if c == pose_key {
                let t = app.world.get::<Transform2D>(e).map(|t| *t).unwrap_or_default();
                serde_json::to_value(relative(t)).map_err(|err| ApiError::internal(format!("capture: {pose_key}: {err}")))?
            } else {
                app.world.get_json(e, c).map_err(|err| {
                    ApiError::unsupported(format!("capture: component '{c}' of {e} (entities[{i}]) cannot be written as JSON: {err}"))
                        .with("entity", json!(e))
                        .with("index", json!(i))
                        .with("component", json!(c))
                        .hint(format!("leave it out (CaptureOptions.exclude: [\"{c}\"]); a component that serializes to JSON is captured"))
                })?
            };
            found.clear();
            drop_outside(&mut v, "", &local, &mut found);
            let mut keep = true;
            if !found.is_empty() {
                // With its references inside the list still raw ids, so it is checked as the
                // copy's component will be.
                keep = app.world.check_json(c, v.clone()).is_ok();
                for (pointer, id, how) in found.drain(..) {
                    let alive = id.parse::<Entity>().is_ok_and(|t| app.world.is_alive(t));
                    let dropped = if keep { how } else { Dropped::Component };
                    report.dropped.push(DroppedRef { index: i, entity: e, component: c.to_string(), pointer, id, alive, dropped });
                }
            }
            if keep {
                localize(&mut v, &local);
                components.insert(c.to_string(), v);
            }
        }
        scope.names.insert(capture_key(i), vec![i]);
        labels.push(format!("capture entities[{i}]{}", name.as_ref().map(|n| format!(" '{n}'")).unwrap_or_default()));
        entities.push(ResolvedEntity { name, components });
    }
    let prefab = ResolvedPrefab {
        path: "capture".into(),
        doc: None,
        meta: Map::new(),
        anchors: BTreeMap::new(),
        scope_of: vec![0; entities.len()],
        entities,
        files: Vec::new(),
        labels,
        scopes: vec![scope],
        captured: true,
    };
    Ok((prefab, report))
}

// ------------------------------------------------------------------------------------------ API

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LoadParams {
    /// Scene file, e.g. "core:/scenes/sandbox.scene.json" or "/scenes/sandbox.scene.json".
    pub path: String,
    /// Despawn every existing entity (resources stay) once the scene spawned successfully;
    /// control plane only. A failed load leaves the world unchanged.
    #[serde(default)]
    pub clear: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveParams {
    /// Package-qualified target, e.g. "core:/scenes/my_level.scene.json" (must be a folder package).
    pub path: String,
    /// Only entities that have all of these components (default: every entity).
    #[serde(default)]
    pub with: Vec<String>,
    /// Components to leave out of the file.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Resource NAMEs to save in the scene's "resources" section (full JSON value each, applied
    /// as a merge patch on load), e.g. ["physics.Settings"]. Default: none.
    #[serde(default)]
    pub resources: Vec<String>,
    /// Return the scene JSON without writing (works everywhere, including the browser).
    #[serde(default)]
    pub dry_run: bool,
    /// Also save every live entity the saved ones reference (transitively, e.g. the bodies of a
    /// `physics.Joint`), so references are written as "@name" instead of raw ids that would bind
    /// to unrelated entities when loaded elsewhere. Default: true when `with` is given.
    pub include_referenced: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpawnParams {
    /// Prefab file, e.g. "/prefabs/marker.prefab.json".
    pub prefab: String,
    /// Pose of the prefab root; other entities of the prefab are transformed with it.
    pub at: Option<Placement>,
    /// Name for the root entity (overrides the prefab's).
    pub name: Option<String>,
    /// Values for the prefab's declared {{vars}}.
    #[serde(default)]
    pub vars: Map<String, Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrefabInfoParams {
    /// Prefab file, e.g. "/prefabs/parts/spur_gear_z12.prefab.json".
    pub prefab: String,
}

/// `scene.prefab_info`: what an agent needs to use a prefab without reading files: its doc,
/// declared vars (defaults; `null` = required), anchors, contents, and (outside ticks) for a
/// cooked part the design parameters it was cooked with (`<package>:/parts/<stem>.part.json`,
/// e.g. gear module, tooth count and pitch radius).
fn prefab_info(app: &App, path: &str) -> Result<PrefabInfo, ApiError> {
    let tick = in_tick(app);
    let Some(bytes) = fetch(app, path, tick)? else {
        return Err(ApiError::bad_state(format!("prefab {path} is still loading"))
            .hint("it was requested with priority critical; call scene.prefab_info again after the next frame"));
    };
    let pf: PrefabFile = serde_json::from_slice(&bytes).map_err(|e| file_err(path, "not a valid prefab", e))?;
    let mut a = assets_mut(app)?;
    let canon = canonical(&a, path).unwrap_or_else(|| path.to_string());
    let required: Vec<String> = pf.vars.iter().filter(|(_, v)| v.is_null()).map(|(k, _)| k.clone()).collect();
    let children: Vec<PrefabChild> = pf
        .entities
        .iter()
        .map(|e| PrefabChild { name: e.name.clone(), prefab: e.prefab.clone(), components: e.components.keys().cloned().collect() })
        .collect();
    let mut out = PrefabInfo {
        prefab: canon.clone(),
        doc: pf.doc,
        vars: pf.vars,
        required_vars: required,
        name: pf.name,
        anchors: pf.anchors,
        meta: pf.meta,
        components: pf.components.keys().cloned().collect(),
        entities: children,
        part: None,
    };
    // The cooked part next to it: "<pkg>:/prefabs/.../<stem>.prefab.json" -> "<pkg>:/parts/<stem>.part.json".
    // Control plane only: part files are not preloaded, so inside a tick their presence would
    // depend on IO history (not deterministic).
    if tick {
        return Ok(out);
    }
    let Ok(cp) = AssetPath::parse(&canon) else { return Ok(out) };
    let stem = cp.path.rsplit('/').next().unwrap_or("").trim_end_matches(".prefab.json").to_string();
    let part_path = format!("{}:/parts/{stem}.part.json", cp.package);
    let Ok(pp) = AssetPath::parse(&part_path) else { return Ok(out) };
    if cp.package.is_empty() || a.vfs().resolve(&pp).is_err() {
        return Ok(out);
    }
    let id = pp.id();
    // Read it now (sync backends) or start loading it (browser).
    if a.part(id).is_none() && a.load_now(&part_path).is_err() {
        let _ = a.request(&part_path, crate::Priority::Normal);
    }
    out.part = Some(match a.part(id) {
        Some(d) => json!({
            "path": part_path,
            "name": d.name,
            "mass": d.mass,
            "inertia": d.inertia,
            "center_of_mass": d.center_of_mass,
            "anchors": d.anchors,
            "design": d.source.get("design"),
            "parameters": d.source.get("parameters"),
        }),
        None => json!({"path": part_path, "pending": true, "hint": "loading; call scene.prefab_info again after the next frame"}),
    });
    Ok(out)
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    /// Only paths starting with this (e.g. "/scenes/", "test_mod:/").
    #[serde(default)]
    pub prefix: String,
}

/// The first entities listed in a reply.
const LISTED: usize = 200;

/// `scene.load` once the scene is in the world.
#[derive(Serialize, JsonSchema)]
struct Loaded {
    /// The scene.
    path: String,
    /// Entities it made.
    count: usize,
    /// They, in spawn order (the first 200).
    entities: Vec<SpawnedEntity>,
    /// More than 200 were made.
    truncated: bool,
    /// Entities removed first (clear: true).
    cleared: usize,
    /// Resources the scene set (sorted).
    resources: Vec<String>,
}

/// `scene.load` while its files load (the browser): it is instantiated before the next tick.
#[derive(Serialize, JsonSchema)]
struct LoadPending {
    /// The scene.
    path: String,
    /// Always true.
    pending: bool,
    /// The files it waits for.
    waiting_for: Vec<String>,
    /// What happens next.
    note: String,
}

/// `scene.load`: loaded, or pending.
#[derive(Serialize, JsonSchema)]
#[serde(untagged)]
enum LoadResult {
    Loaded(Loaded),
    Pending(LoadPending),
}

/// `scene.spawn`.
#[derive(Serialize, JsonSchema)]
struct PrefabSpawned {
    /// The root entity (the prefab's own components; null: the prefab made nothing).
    root: Option<Entity>,
    /// Entities it made.
    count: usize,
    /// They, in spawn order, root first (the first 200).
    entities: Vec<SpawnedEntity>,
    /// More than 200 were made.
    truncated: bool,
}

/// `scene.save`.
#[derive(Serialize, JsonSchema)]
struct Saved {
    /// The scene path.
    path: String,
    /// Entities in the scene.
    entities: usize,
    /// It was written (false: dry_run).
    written: bool,
    /// The scene itself (dry_run).
    #[serde(skip_serializing_if = "Option::is_none")]
    scene: Option<SceneFile>,
    /// Where it was written.
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    /// Size of the file.
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<usize>,
    /// References to entities outside the saved set, written as raw ids.
    #[serde(skip_serializing_if = "Option::is_none")]
    dangling: Option<Vec<DanglingRef>>,
    /// What to look at.
    #[serde(skip_serializing_if = "Option::is_none")]
    warnings: Option<Vec<String>>,
}

/// An entity of a prefab (`scene.prefab_info`).
#[derive(Serialize, JsonSchema)]
struct PrefabChild {
    /// Its name.
    name: Option<String>,
    /// A nested prefab it instantiates.
    prefab: Option<String>,
    /// Its component names.
    components: Vec<String>,
}

/// `scene.prefab_info`.
#[derive(Serialize, JsonSchema)]
struct PrefabInfo {
    /// The prefab, package-qualified.
    prefab: String,
    /// What it is.
    doc: Option<String>,
    /// Its variables with their defaults (null = required).
    vars: Map<String, Value>,
    /// The variables it requires.
    required_vars: Vec<String>,
    /// The root's name.
    name: Option<String>,
    /// Named points in the root's frame, [x, y] m (e.g. a part's holes).
    anchors: BTreeMap<String, [f64; 2]>,
    /// The file's `meta`: free JSON for whoever reads the prefab (the engine does not interpret
    /// it), `{}` when it has none.
    meta: Map<String, Value>,
    /// The root's component names.
    components: Vec<String>,
    /// Its other entities.
    entities: Vec<PrefabChild>,
    /// The cooked part next to it (outside ticks): {path, name, mass, inertia, center_of_mass,
    /// anchors, design, parameters}, or {path, pending, hint} while it loads.
    #[serde(skip_serializing_if = "Option::is_none")]
    part: Option<Value>,
}

/// A scene or prefab file (`scene.list`).
#[derive(Serialize, JsonSchema)]
struct ListedFile {
    /// Its path.
    path: String,
    /// The package that serves it.
    package: String,
    /// Packages below it with the same path.
    overrides: Vec<String>,
    /// The file actually served when an `[overrides]` rule redirects it.
    #[serde(skip_serializing_if = "Option::is_none")]
    redirected_to: Option<String>,
}

/// `scene.list`.
#[derive(Serialize, JsonSchema)]
struct SceneList {
    /// *.scene.json files.
    scenes: Vec<ListedFile>,
    /// *.prefab.json files.
    prefabs: Vec<ListedFile>,
    /// The scene the engine boots.
    start_scene: Option<String>,
    /// Scenes waiting for their files.
    pending_loads: Vec<String>,
    /// Recent loads that failed when their files arrived.
    failed_loads: Vec<SceneLoadError>,
}

fn listed(s: &Spawned) -> Vec<SpawnedEntity> {
    s.entities.iter().take(LISTED).cloned().collect()
}

pub(crate) fn register(app: &mut App) {
    app.world.insert_runtime(PendingScenes::default());
    app.world.insert_runtime(SceneErrors::default());
    app.world.insert_runtime(SceneLoads::default());
    app.add_system(gv_core::Stage::PostRestore, "assets.drop_pending_scenes", 0, drop_pending_on_restore);
    let api = &mut app.api;
    api.add(
        "scene.load",
        spec("scene", "Instantiate a *.scene.json (\"@name\" refs, prefab instances, resource patches); clear=true replaces all entities")
            .mutates()
            .returns::<LoadResult>()
            .example(json!({"path": "/scenes/sandbox.scene.json", "clear": true})),
        |app, p: LoadParams| match load_scene(app, &p.path, p.clear)? {
            SceneLoad::Done { spawned, cleared, resources } => Ok(LoadResult::Loaded(Loaded {
                path: p.path,
                count: spawned.entities.len(),
                entities: listed(&spawned),
                truncated: spawned.entities.len() > LISTED,
                cleared,
                resources,
            })),
            SceneLoad::Pending(files) => {
                app.world.runtime_mut::<PendingScenes>().expect("registered").0.push((p.path.clone(), p.clear));
                Ok(LoadResult::Pending(LoadPending {
                    path: p.path,
                    pending: true,
                    waiting_for: files,
                    note: "files are loading (Critical); the scene is instantiated before the next tick".into(),
                }))
            }
        },
    );
    api.add(
        "scene.spawn",
        spec("scene", "Instantiate a *.prefab.json with {{vars}}, optional root pose and name")
            .mutates()
            .returns::<PrefabSpawned>()
            .example(json!({"prefab": "/prefabs/marker.prefab.json", "at": {"pos": [1.0, 2.0], "rot": 0.0}, "name": "m1", "vars": {"label": "hello"}})),
        |app, p: SpawnParams| match spawn_prefab(app, &p.prefab, p.at, p.name, &p.vars)? {
            Some(s) => Ok(PrefabSpawned {
                root: s.entities.first().map(|e| e.entity),
                count: s.entities.len(),
                entities: listed(&s),
                truncated: s.entities.len() > LISTED,
            }),
            None => Err(ApiError::bad_state(format!("prefab {} is still loading", p.prefab))
                .hint("it was requested with priority critical; call scene.spawn again after the next frame")),
        },
    );
    api.add(
        "scene.save",
        spec(
            "scene",
            "Write entities (all, or `with` components) and chosen resources as a *.scene.json into a package folder; dry_run returns it",
        )
        .mutates()
        .no_rollback()
        .host()
        .returns::<Saved>()
        .example(json!({"path": "core:/scenes/my_level.scene.json", "resources": ["physics.Settings"], "dry_run": true})),
        |app, p: SaveParams| {
            let ap = parse_path(&p.path)?;
            if !ap.path.ends_with(".scene.json") {
                return Err(
                    ApiError::invalid(format!("'{}' must end with .scene.json", p.path)).hint("e.g. core:/scenes/my_level.scene.json")
                );
            }
            let include = p.include_referenced.unwrap_or(!p.with.is_empty());
            let (scene, dangling) = capture_scene_checked(app, &p.with, &p.exclude, &p.resources, include)?;
            let text = serde_json::to_string_pretty(&scene).map_err(|e| ApiError::internal(e.to_string()))? + "\n";
            let count = scene.entities.len();
            let mut out = Saved {
                path: p.path.clone(),
                entities: count,
                written: !p.dry_run,
                scene: None,
                file: None,
                bytes: None,
                dangling: None,
                warnings: None,
            };
            if p.dry_run {
                out.scene = Some(scene);
            } else {
                out.file = Some(assets_mut(app)?.write_file(&p.path, text.as_bytes()).map_err(asset_err)?);
                out.bytes = Some(text.len());
            }
            if !dangling.is_empty() {
                let dead = dangling.iter().filter(|d| !d.alive).count();
                let mut w = format!(
                    "{} reference(s) point at entities outside the saved set and were written as raw ids, which bind to whatever entity has that id when the scene is loaded",
                    dangling.len()
                );
                if dead > 0 {
                    w.push_str(&format!(" ({dead} already pointed at dead entities)"));
                }
                if !include {
                    w.push_str("; pass include_referenced: true to save the referenced entities too");
                }
                out.dangling = Some(dangling);
                out.warnings = Some(vec![w]);
            }
            Ok(out)
        },
    );
    api.add(
        "scene.prefab_info",
        spec(
            "scene",
            "A prefab's doc, vars (defaults; null = required), anchors and contents, plus a cooked part's design parameters (gear module, teeth, pitch radius...)",
        )
        .returns::<PrefabInfo>()
        .example(json!({"prefab": "/prefabs/parts/spur_gear_z12.prefab.json"})),
        |app, p: PrefabInfoParams| prefab_info(app, &p.prefab),
    );
    api.add(
        "scene.list",
        spec("scene", "Scenes and prefabs available through the VFS (+ start scene, pending and recently failed loads)")
            .host()
            .returns::<SceneList>()
            .example(json!({"prefix": "/scenes/"})),
        |app, p: ListParams| {
            let a = assets_mut(app)?;
            let files = a.vfs().list(&p.prefix);
            let pick = |suffix: &str| -> Vec<ListedFile> {
                files
                    .iter()
                    .filter(|f| f.path.ends_with(suffix))
                    .map(|f| ListedFile {
                        path: f.path.clone(),
                        package: f.package.clone(),
                        overrides: f.shadows.clone(),
                        redirected_to: f.redirected_to.clone(),
                    })
                    .collect()
            };
            let scenes = pick(".scene.json");
            let prefabs = pick(".prefab.json");
            let start = a.start_scene();
            drop(a);
            let pending: Vec<String> =
                app.world.runtime::<PendingScenes>().map(|p| p.0.iter().map(|x| x.0.clone()).collect()).unwrap_or_default();
            let failed: Vec<SceneLoadError> = app.world.runtime::<SceneErrors>().map(|e| e.recent.clone()).unwrap_or_default();
            Ok(SceneList { scenes, prefabs, start_scene: start, pending_loads: pending, failed_loads: failed })
        },
    );
}

/// Package-qualified path of a VFS path's provider (`"/x"` -> `"core:/x"`), if it resolves.
pub fn canonical(assets: &Assets, path: &str) -> Option<String> {
    let p = AssetPath::parse(path).ok()?;
    assets.vfs().resolve(&p).ok().map(|r| r.canonical.to_string())
}
