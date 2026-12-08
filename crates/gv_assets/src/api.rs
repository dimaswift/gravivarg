//! `assets.*` API methods (agents, Lua, tests).
use crate::{
    AssetData, AssetError, AssetPath, Assets, LoadState, Priority,
    cache::state_str,
    vfs::{MountSource, VfsFile},
};
use gv_core::{ApiError, App, JsonSchema, api::spec, json};
use serde::Deserialize;
use serde_json::Value;
use std::cell::RefMut;

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    /// Path prefix, e.g. "/scenes/" (through the override stack) or "core:/meshes/" (one package,
    /// including files other packages override). Default: everything.
    #[serde(default)]
    pub prefix: String,
    /// Only items in this state: unloaded | queued | loading | ready | failed.
    pub state: Option<String>,
    /// "files" (default): files visible through the VFS with their cache state.
    /// "cache": only assets that were requested or inserted (including in-memory ones).
    #[serde(default = "files")]
    pub source: String,
    /// Max items (default 200, max 5000).
    #[serde(default = "default_limit")]
    pub limit: u64,
    #[serde(default)]
    pub offset: u64,
}
fn files() -> String {
    "files".into()
}
fn default_limit() -> u64 {
    200
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PathParams {
    /// Asset path: "pkg:/dir/file.ext" (one package) or "/dir/file.ext" (override stack).
    pub path: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestParams {
    /// Asset path: "pkg:/dir/file.ext" or "/dir/file.ext".
    pub path: String,
    /// low | normal (default) | high | critical. Critical assets gate the simulation (no ticks
    /// until loaded) and are never evicted.
    #[serde(default)]
    pub priority: Priority,
    /// Load synchronously before replying (native / sync IO only; errors on the web backend).
    #[serde(default)]
    pub wait: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReloadParams {
    /// Reload just this asset. Omit to rescan packages and reload every asset whose file changed.
    pub path: Option<String>,
    /// With no path: reload every loaded asset even if unchanged.
    #[serde(default)]
    pub force: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnableParams {
    /// Package id (see assets.packages).
    pub id: String,
    /// true to enable (default), false to disable. Dependents of a disabled package fail to load.
    #[serde(default = "yes")]
    pub enabled: bool,
}
fn yes() -> bool {
    true
}

pub(crate) fn assets_mut(app: &App) -> Result<RefMut<'_, Assets>, ApiError> {
    app.world.runtime_mut::<Assets>().ok_or_else(|| {
        ApiError::bad_state("the asset system is not running").hint("add gv_assets::AssetsPlugin to the app (gv_engine does this)")
    })
}

pub(crate) fn asset_err(e: AssetError) -> ApiError {
    let code = if e.message.contains("not found") || e.message.contains("unknown") || e.message.starts_with("no loaded package") {
        gv_core::codes::NOT_FOUND
    } else {
        gv_core::codes::BAD_STATE
    };
    let mut err = ApiError::new(code, e.message);
    if !e.hint.is_empty() {
        err = err.hint(e.hint);
    }
    if !e.similar.is_empty() {
        err = err.with("similar", json!(e.similar));
    }
    err
}

pub(crate) fn parse_path(p: &str) -> Result<AssetPath, ApiError> {
    AssetPath::parse(p)
        .map_err(|e| ApiError::invalid(e).hint("paths look like \"core:/scenes/sandbox.scene.json\" or \"/prefabs/marker.prefab.json\""))
}

fn state_matches(filter: &Option<String>, s: &str) -> bool {
    filter.as_deref().is_none_or(|f| f == s)
}

fn packages_json(a: &Assets) -> Value {
    let v = a.vfs();
    json!({
        "mounted": a.is_mounted(),
        "roots": v.roots,
        "load_order": v.mounts.iter().map(|m| format!("{}@{}", m.id, m.version())).collect::<Vec<_>>(),
        "packages": v.statuses,
        "overrides": v.overrides.values().collect::<Vec<_>>(),
        "warnings": v.warnings,
        "root_errors": v.root_errors,
        "start_scene": a.start_scene(),
        "main_scripts": a.main_scripts(),
        "config": a.config().packages,
    })
}

fn details(d: &AssetData) -> Value {
    match d {
        AssetData::Bytes(b) => {
            let preview = std::str::from_utf8(&b[..b.len().min(512)]).ok().map(|s| s.to_string());
            json!({"kind": "bytes", "len": b.len(), "text_preview": preview})
        }
        AssetData::Mesh(m) => json!({
            "kind": "mesh",
            "vertices": m.vertices.len(),
            "indices": m.indices.len(),
            "triangles_lod0": m.triangle_count(0),
            "lods": m.lods.len(),
            "materials": m.lods.first().map(|l| l.iter().map(|s| s.material.clone()).collect::<Vec<_>>()).unwrap_or_default(),
            "aabb": m.aabb,
        }),
        AssetData::Collider(c) => json!({
            "kind": "collider",
            "convex_parts": c.convex_parts.len(),
            "points": c.convex_parts.iter().map(Vec::len).sum::<usize>(),
            "outlines": c.outlines.len(),
            "area": c.area,
            "z_range": c.z_range,
        }),
        AssetData::Part(p) => json!({"kind": "part", "part": serde_json::to_value(p.as_ref()).unwrap_or(Value::Null)}),
    }
}

pub(crate) fn register(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "assets.packages",
        spec("assets", "Packages found in the roots: state (loaded/disabled/failed/shadowed), load order, errors with hints, overrides")
            .host(),
        |app, _: NoParams| Ok(packages_json(&*assets_mut(app)?)),
    );

    api.add(
        "assets.list",
        spec("assets", "List files visible through the VFS (or requested assets) with their load state")
            .host()
            .example(json!({"prefix": "/scenes/", "state": "ready"})),
        |app, p: ListParams| {
            let a = assets_mut(app)?;
            if let Some(s) = &p.state
                && !["unloaded", "queued", "loading", "ready", "failed"].contains(&s.as_str())
            {
                return Err(ApiError::invalid(format!("unknown state '{s}'")).hint("use unloaded | queued | loading | ready | failed"));
            }
            let mut rows: Vec<Value> = Vec::new();
            match p.source.as_str() {
                "files" => {
                    let files: Vec<VfsFile> = a.vfs().list(&p.prefix);
                    for f in files {
                        let id = AssetPath::parse(&f.path).map(|x| x.id()).ok();
                        let info = id.and_then(|id| a.info(id));
                        let state = info.as_ref().map_or("unloaded", |i| i.state);
                        if !state_matches(&p.state, state) {
                            continue;
                        }
                        let mut row = json!({"path": f.path, "package": f.package, "size": f.size, "state": state});
                        if !f.shadows.is_empty() {
                            row["overrides"] = json!(f.shadows);
                        }
                        if let Some(to) = &f.redirected_to {
                            row["redirected_to"] = json!(to);
                        }
                        if let Some(i) = info {
                            row["generation"] = json!(i.generation);
                        }
                        rows.push(row);
                    }
                }
                "cache" => {
                    for i in a.entries() {
                        if !i.path.starts_with(&p.prefix) || !state_matches(&p.state, i.state) {
                            continue;
                        }
                        rows.push(serde_json::to_value(i).unwrap_or(Value::Null));
                    }
                }
                other => return Err(ApiError::invalid(format!("unknown source '{other}'")).hint("use \"files\" or \"cache\"")),
            }
            let total = rows.len();
            let items: Vec<Value> =
                rows.into_iter().skip(usize::try_from(p.offset).unwrap_or(usize::MAX)).take(p.limit.min(5000) as usize).collect();
            Ok(json!({"total": total, "offset": p.offset, "items": items}))
        },
    );

    api.add(
        "assets.info",
        spec("assets", "How a path resolves (package, file/archive range, overrides, providers) and its cache entry + decoded summary")
            .host()
            .example(json!({"path": "/prefabs/marker.prefab.json"})),
        |app, p: PathParams| {
            let ap = parse_path(&p.path)?;
            let mut a = assets_mut(app)?;
            let resolution = match a.resolve_fresh(&ap) {
                Ok(r) => {
                    let m = &a.vfs().mounts[r.mount];
                    json!({
                        "canonical": r.canonical.to_string(),
                        "package": m.id,
                        "package_version": m.version(),
                        "source": m.source,
                        "location": r.location,
                        "range": r.range,
                        "size": r.size,
                        "overrides_applied": r.via,
                        "providers": a.vfs().providers(&r.canonical.path),
                    })
                }
                Err(e) => json!({"error": e.message, "hint": e.hint, "similar": e.similar}),
            };
            let id = ap.id();
            let entry = a.info(id);
            let mut out = json!({"path": ap.to_string(), "id": format!("{:016x}", id.0), "resolution": resolution, "entry": entry});
            if let Some(e) = a.entry(id) {
                if let Some(h) = &e.hint {
                    out["hint"] = json!(h);
                }
                if !e.similar.is_empty() {
                    out["similar"] = json!(e.similar);
                }
            }
            if let Some(d) = a.data(id) {
                out["data"] = details(&d);
            }
            Ok(out)
        },
    );

    api.add(
        "assets.request",
        spec("assets", "Start loading an asset (priority low|normal|high|critical); wait=true loads synchronously where possible")
            .host()
            .mutates()
            .example(json!({"path": "core:/scenes/sandbox.scene.json", "priority": "critical"})),
        |app, p: RequestParams| {
            parse_path(&p.path)?;
            if p.wait {
                not_in_stage(app, "assets.request {wait: true}")?;
            }
            let mut a = assets_mut(app)?;
            let id = if p.wait {
                if app.running_stage().is_none() {
                    // Control plane: a file edited on disk since it was loaded is re-read (also
                    // with hot reload off); inside a stage the cached data stays (determinism).
                    a.refresh_if_changed(&p.path);
                }
                a.request(&p.path, p.priority).map_err(ApiError::invalid)?;
                a.load_now(&p.path).map_err(asset_err)?
            } else {
                let id = a.request(&p.path, p.priority).map_err(ApiError::invalid)?;
                // An explicit request retries a failed load (internal re-requests never do).
                if matches!(a.state(id), LoadState::Failed(_)) {
                    a.reload(id).map_err(asset_err)?;
                }
                id
            };
            let info = a.info(id);
            let mut out = json!({"id": format!("{:016x}", id.0), "entry": info, "sim_pending": a.sim_pending()});
            if let LoadState::Failed(e) = a.state(id) {
                out["error"] = json!(e);
                if let Some(en) = a.entry(id) {
                    out["hint"] = json!(en.hint);
                    out["similar"] = json!(en.similar);
                }
            }
            Ok(out)
        },
    );

    api.add(
        "assets.cancel",
        spec("assets", "Cancel a pending load or drop a cached asset (it can be requested again)").host().mutates(),
        |app, p: PathParams| {
            let ap = parse_path(&p.path)?;
            not_in_stage(app, "assets.cancel")?;
            let existed = assets_mut(app)?.cancel(ap.id());
            Ok(json!({"path": ap.to_string(), "removed": existed}))
        },
    );

    api.add(
        "assets.reload",
        spec("assets", "Reload one asset, or rescan packages and reload changed files (force=true: all)")
            .host()
            .mutates()
            .no_rollback()
            .example(json!({"path": "core:/prefabs/marker.prefab.json"})),
        |app, p: ReloadParams| {
            not_in_stage(app, "assets.reload")?;
            let mut a = assets_mut(app)?;
            match p.path {
                Some(path) => {
                    let ap = parse_path(&path)?;
                    a.reload(ap.id()).map_err(asset_err)?;
                    if a.backend_name() != "web_fetch" {
                        a.block_until_idle(10.0);
                    }
                    Ok(json!({"reloaded": [ap.to_string()], "entry": a.info(ap.id())}))
                }
                None => {
                    let n = a.reload_all(p.force);
                    Ok(json!({"reloads_started": n, "packages": a.vfs().mounts.len(), "mounted": a.is_mounted()}))
                }
            }
        },
    );

    api.add(
        "assets.stats",
        spec("assets", "Cache/IO counters: states, bytes cached vs budget, in flight, decode time, evictions, hot reloads").host(),
        |app, _: NoParams| Ok(assets_mut(app)?.stats()),
    );

    api.add(
        "assets.enable_package",
        spec("assets", "Enable or disable a package (remounts; assets that resolve differently are reloaded)")
            .mutates()
            .no_rollback()
            .control_only()
            .example(json!({"id": "test_mod", "enabled": true})),
        |app, p: EnableParams| {
            not_in_stage(app, "assets.enable_package")?;
            let mut a = assets_mut(app)?;
            a.set_package_enabled(&p.id, p.enabled).map_err(asset_err)?;
            let status = a.vfs().statuses.iter().rev().find(|s| s.id == p.id).cloned();
            Ok(json!({"package": status, "packages": packages_json(&a)}))
        },
    );
}

/// Remounting, reloading, cancelling or loading synchronously inside a system would change which
/// bytes resolve mid-simulation (and block on IO natively but not on the web): refuse it.
fn not_in_stage(app: &App, what: &str) -> Result<(), ApiError> {
    match app.running_stage() {
        Some(st) => Err(ApiError::bad_state(format!("{what} cannot run inside a system ({st:?})"))
            .hint("call it from the control plane (or script.eval) between ticks; scripts get their assets through the loading gate")),
        None => Ok(()),
    }
}

/// For docs/tests: the source kind of a mount (`"dir"` / `"archive"`).
pub fn source_kind(s: &MountSource) -> &'static str {
    match s {
        MountSource::Dir { .. } => "dir",
        MountSource::Archive { .. } => "archive",
        MountSource::Bundle { draft: false, .. } => "bundle",
        MountSource::Bundle { draft: true, .. } => "draft",
    }
}

#[doc(hidden)]
pub fn _state_str(s: &LoadState) -> &'static str {
    state_str(s)
}
