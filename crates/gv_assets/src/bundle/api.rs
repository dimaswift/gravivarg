//! `bundle.*` API methods (docs/systems/bundles.md "Lifecycle and API").
use super::{
    BundleError, FileKind,
    net::split_url,
    store::{ImportOptions, ImportReport, StoredBundle},
};
use crate::{
    AssetPath, Assets,
    api::{assets_mut, parse_path},
    gvpk::unpack,
    package::{Manifest, PackageInfo, Scenes, Scripts},
};
use base64::Engine as _;
use gv_core::{ApiError, App, JsonSchema, api::ReplyToken, api::spec, codes, json};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// Map a refusal to an API error: `data.check` names the rule, other fields what broke it.
pub(crate) fn bundle_err(e: BundleError) -> ApiError {
    let code = match e.check {
        "not_found" => codes::NOT_FOUND,
        "conflict" | "busy" | "read_only" | "dependency" | "network" | "timeout" | "io" => codes::BAD_STATE,
        "unsupported" => codes::UNSUPPORTED,
        _ => codes::INVALID_PARAMS,
    };
    let mut err = ApiError::new(code, e.message).with("check", json!(e.check));
    for (k, v) in e.data {
        err = err.with(&k, v);
    }
    if e.hint.is_empty() { err } else { err.hint(e.hint) }
}

fn not_in_stage(app: &App, what: &str) -> Result<(), ApiError> {
    match app.running_stage() {
        Some(st) => Err(ApiError::bad_state(format!("{what} cannot run inside a system ({st:?})"))
            .hint("call it from the control plane (MCP, code mode, script.eval) between ticks")),
        None => Ok(()),
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewParams {
    /// Package id of the bundle: `[a-z][a-z0-9_]*`. Its files are `"<id>:/path"`, its Lua
    /// components `<id>.<Type>`.
    pub id: String,
    /// Display name.
    #[serde(default)]
    pub name: String,
    /// MAJOR.MINOR.PATCH (default "0.1.0"). Bump it for every release you share.
    #[serde(default = "first_version")]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub authors: Vec<String>,
    /// Hard dependencies: package id -> version requirement (e.g. {"core": ">=0.1"}).
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    /// Mod main script, package-relative (e.g. "scripts/main.lua"); write it with bundle.write.
    pub main: Option<String>,
    /// Markdown instructions, package-relative (default: README.md when the bundle has one).
    pub readme: Option<String>,
}
fn first_version() -> String {
    "0.1.0".into()
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteParams {
    /// File of a draft: "<id>:/scripts/clock.lua", "<id>:/package.toml", ...
    pub path: String,
    /// New content as text (Lua, JSON, Markdown, package.toml).
    pub text: Option<String>,
    /// New content as base64 (meshes, sounds, images).
    pub base64: Option<String>,
    /// Delete the file instead.
    #[serde(default)]
    pub delete: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportParams {
    /// Draft, imported bundle or any loaded package to pack.
    pub id: String,
    /// Write the bundle to this file (native and node; must end in .gvpk). Replaces it.
    pub path: Option<String>,
    /// Return the bundle bytes as base64 in `data` (the browser, or to pass it on).
    #[serde(default)]
    pub data: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportParams {
    /// A .gvpk file to read (native and node).
    pub path: Option<String>,
    /// The bundle bytes as base64 (instead of path).
    pub base64: Option<String>,
    /// Expected SHA-256 of the file (64 hex digits, as bundle.export reported): refused if it
    /// differs.
    pub sha256: Option<String>,
    /// Replace a draft, the same version with other content, or a newer version (downgrade).
    #[serde(default)]
    pub replace: bool,
    /// Load the bundle's mod main script (script.load_mod) after mounting it (default true).
    #[serde(default = "yes")]
    pub load_mod: bool,
}
fn yes() -> bool {
    true
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DownloadParams {
    /// http(s):// URL of a .gvpk (relative URLs work in the browser). A "#sha256=<hex>" fragment
    /// pins the content like `sha256`.
    pub url: String,
    /// Expected SHA-256 of the file (64 hex digits).
    pub sha256: Option<String>,
    /// As for bundle.import.
    #[serde(default)]
    pub replace: bool,
    /// Load the bundle's mod main script after mounting it (default true).
    #[serde(default = "yes")]
    pub load_mod: bool,
    /// Stop reading past this many bytes (default and maximum: the bundle file limit, 64 MiB).
    pub max_bytes: Option<u64>,
    /// Give up after this many seconds (default 30, max 600).
    #[serde(default = "default_timeout")]
    pub timeout_s: f64,
}
fn default_timeout() -> f64 {
    30.0
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IdParams {
    /// Bundle (or draft) id.
    pub id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadParams {
    /// Package-qualified file, e.g. "clockwork:/README.md".
    pub path: String,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

fn has_method(app: &App, m: &str) -> bool {
    app.api.info(m).is_some()
}

/// After an import: (re)load the bundle's mod (an upgrade or replace starts it fresh).
fn load_mod(app: &mut App, r: &ImportReport) -> Value {
    let Some(src) = &r.main_script else { return Value::Null };
    if !has_method(app, "script.load_mod") {
        return json!({"skipped": "no script system in this engine"});
    }
    if matches!(r.status, "upgraded" | "replaced") && has_method(app, "script.unload_mod") {
        let _ = app.call("script.unload_mod", json!({"package": r.id}));
    }
    match app.call("script.load_mod", json!({"package": r.id, "src": src})) {
        Ok(v) => v,
        Err(e) => json!({"error": e.message, "hint": e.hint_text()}),
    }
}

fn import_reply(app: &mut App, r: ImportReport, load: bool) -> Value {
    let mut out = serde_json::to_value(&r).unwrap_or(Value::Null);
    if load {
        out["mod"] = load_mod(app, &r);
    }
    if !r.broke.is_empty() {
        out["mods_unloaded"] = json!(unload_mods(app, &r.broke));
    }
    out
}

/// Unload the mods of packages that stopped loading: their files are gone, so their code must
/// not keep running (or serving `gv.import`) from what was compiled before. Returns those that
/// had a mod.
fn unload_mods(app: &mut App, packages: &[String]) -> Vec<String> {
    if !has_method(app, "script.unload_mod") {
        return Vec::new();
    }
    packages.iter().filter(|p| app.call("script.unload_mod", json!({"package": p})).is_ok()).cloned().collect()
}

fn decode_b64(b64: &str, max: u64) -> Result<Vec<u8>, ApiError> {
    // Refuse before decoding: base64 is 4 chars per 3 bytes.
    if (b64.len() as u64) / 4 * 3 > max + 3 {
        return Err(bundle_err(
            BundleError::new("too_large", format!("the base64 data is larger than the {max}-byte bundle limit"), "ship a smaller bundle")
                .with("limit", max),
        ));
    }
    base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|e| ApiError::invalid(format!("base64: {e}")).hint("standard base64 with padding, as bundle.export {data: true} returns"))
}

/// Read a file with the size limit checked first (native and node only).
fn read_file(path: &str, max: u64) -> Result<Vec<u8>, ApiError> {
    let meta = std::fs::metadata(path).map_err(|e| {
        ApiError::new(codes::NOT_FOUND, format!("cannot read '{path}': {e}")).hint(if cfg!(target_os = "emscripten") {
            "in the browser, pass the bytes as base64 or use bundle.download {url}"
        } else {
            "check the path (relative paths start at the engine's working directory)"
        })
    })?;
    if !meta.is_file() {
        return Err(ApiError::invalid(format!("'{path}' is not a file")).hint("pass a .gvpk file"));
    }
    if meta.len() > max {
        return Err(bundle_err(
            BundleError::new("too_large", format!("'{path}' is {} bytes; the bundle limit is {max}", meta.len()), "is it the right file?")
                .with("limit", max),
        ));
    }
    std::fs::read(path).map_err(|e| ApiError::bad_state(format!("read '{path}': {e}")))
}

fn write_file_atomic(path: &str, bytes: &[u8]) -> Result<(), ApiError> {
    if !path.to_ascii_lowercase().ends_with(".gvpk") {
        return Err(
            ApiError::invalid(format!("'{path}' does not end in .gvpk")).hint("bundles are .gvpk files, e.g. \"out/clockwork.gvpk\"")
        );
    }
    let p = std::path::Path::new(path);
    if p.is_dir() {
        return Err(ApiError::invalid(format!("'{path}' is a directory")).hint("name the file, e.g. \"out/clockwork.gvpk\""));
    }
    if let Some(parent) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| ApiError::bad_state(format!("create {}: {e}", parent.display())).hint("check the path"))?;
    }
    let tmp = format!("{path}.tmp-{}", std::process::id());
    let _ = std::fs::remove_file(&tmp);
    let r = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    r.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        ApiError::bad_state(format!("write '{path}': {e}")).hint(if cfg!(target_os = "emscripten") {
            "the browser cannot write files: use {\"data\": true}"
        } else {
            "check permissions and disk space"
        })
    })
}

/// Read one file of a mounted package as bytes (bundle store, or a root with sync IO).
pub(crate) fn read_package_file(a: &mut Assets, p: &AssetPath) -> Result<Vec<u8>, ApiError> {
    let r = a.resolve_fresh(p).map_err(crate::api::asset_err)?;
    if let Some(read) = a.store_read(&r.location, r.range, r.hash, r.inflate) {
        return read.map_err(|e| ApiError::bad_state(e.to_string()));
    }
    if !a.has_sync_io() {
        return Err(ApiError::unsupported(format!("'{p}' is in a package root this backend reads only asynchronously"))
            .hint("assets.request it, then read it with assets.info; bundles and drafts read here everywhere"));
    }
    let stored = a.io.read_now(&r.location, r.range).map_err(|e| ApiError::bad_state(e.to_string()))?;
    unpack(stored, r.hash, r.inflate).map_err(|e| ApiError::bad_state(format!("{p}: {e}")).hint("re-pack the archive"))
}

fn text_or_b64(bytes: Vec<u8>) -> Value {
    match String::from_utf8(bytes) {
        Ok(t) => json!({"text": t}),
        Err(e) => json!({"base64": base64::engine::general_purpose::STANDARD.encode(e.into_bytes())}),
    }
}

/// Start a download for `bundle.download` (also used by the engine's `--bundle=<url>`).
pub fn start_download(app: &mut App, p: DownloadParams, token: Option<ReplyToken>) -> Result<u64, ApiError> {
    let (url, frag_sha) = split_url(&p.url).map_err(bundle_err)?;
    let sha256 = match (p.sha256.as_deref().map(super::parse_sha256).transpose().map_err(bundle_err)?, frag_sha) {
        (Some(a), Some(b)) if a != b => {
            return Err(ApiError::invalid("the sha256 param and the URL's #sha256= fragment differ").hint("pass one of them"));
        }
        (a, b) => a.or(b),
    };
    if !(p.timeout_s > 0.0 && p.timeout_s <= 600.0) {
        return Err(ApiError::invalid(format!("timeout_s {} is outside (0, 600]", p.timeout_s)).hint("seconds, e.g. 30"));
    }
    let mut a = assets_mut(app)?;
    let limit = a.bundle_store().limits.max_file_bytes;
    let max = p.max_bytes.unwrap_or(limit).min(limit);
    let opts = ImportOptions { sha256, replace: p.replace, source: url.clone() };
    log::info!(target: "assets", "downloading bundle {url} (at most {max} bytes)");
    Ok(a.store.downloads.start(url, opts, p.load_mod, token, max, p.timeout_s))
}

/// Install finished downloads (called by `gv_assets::pump` between ticks). Only when content may
/// change the world now (`SimControl::content_may_apply`): never in the middle of an agent
/// program's work, so a download lands at the same tick however long the network took.
pub(crate) fn install_downloads(app: &mut App) {
    if !app.control.content_may_apply() || app.running_stage().is_some_and(|s| s != gv_core::Stage::Frame) {
        return;
    }
    let done = match app.world.runtime_mut::<Assets>() {
        Some(mut a) if a.store.downloads.list.values().any(|d| d.result.is_some()) && a.is_mounted() => a.store.downloads.take_finished(),
        _ => return,
    };
    for (id, d) in done {
        let secs = gv_core::perf::now() - d.started;
        let result = match d.result.expect("finished") {
            Err(e) => {
                log::warn!(target: "assets", "download of {} failed: {}", d.url, e.message);
                if let Some(mut a) = app.world.runtime_mut::<Assets>() {
                    a.store.note_failure(&format!("download {}", d.url), &e);
                }
                Err(bundle_err(e))
            }
            Ok(bytes) => {
                let n = bytes.len();
                let r = app.world.runtime_mut::<Assets>().map(|mut a| a.import_bundle(bytes, &d.opts));
                match r {
                    Some(Ok(rep)) => {
                        let mut v = import_reply(app, rep, d.load_mod);
                        v["url"] = json!(d.url);
                        v["download_bytes"] = json!(n);
                        v["seconds"] = json!((secs * 1000.0).round() / 1000.0);
                        Ok(v)
                    }
                    Some(Err(e)) => Err(bundle_err(e).with("url", json!(d.url))),
                    None => Err(ApiError::bad_state("the asset system is gone")),
                }
            }
        };
        if let Err(e) = &result {
            log::warn!(target: "assets", "bundle download {}: {}", d.url, e.message);
        }
        if let Some(tok) = d.token {
            app.api.complete(tok, result);
        } else if let Some(mut a) = app.world.runtime_mut::<Assets>() {
            a.store.outcomes.insert(id, result);
        }
    }
}

pub(crate) fn register(app: &mut App) {
    let api = &mut app.api;

    api.add(
        "bundle.new",
        spec("bundle", "Start a draft bundle in memory (a package mounted under bundle rules); fill it with bundle.write, ship it with bundle.export")
            .mutates()
            .control_only()
            .no_rollback()
            .example(json!({"id": "clockwork", "name": "Clockwork", "main": "scripts/main.lua", "dependencies": {"core": ">=0.1"}})),
        |app, p: NewParams| {
            not_in_stage(app, "bundle.new")?;
            let m = Manifest {
                package: PackageInfo {
                    id: p.id.clone(),
                    name: p.name,
                    version: p.version,
                    engine: "*".into(),
                    description: p.description,
                    authors: p.authors,
                    enabled: true,
                    load_after: vec![],
                    readme: p.readme,
                },
                dependencies: p.dependencies,
                overrides: BTreeMap::new(),
                scripts: Scripts { main: p.main },
                scenes: Scenes::default(),
            };
            let mut a = assets_mut(app)?;
            a.new_draft(&m).map_err(bundle_err)?;
            Ok(json!({
                "id": p.id,
                "manifest": m,
                "next": format!("bundle.write {{\"path\": \"{}:/scripts/main.lua\", \"text\": \"...\"}}; scene.save {{\"path\": \"{}:/prefabs/x.prefab.json\"}} works too", p.id, p.id),
            }))
        },
    );

    api.add(
        "bundle.write",
        spec("bundle", "Write (or delete) one file of a draft bundle; it is checked by kind and mounted at once (Lua hot-reloads)")
            .mutates()
            .control_only()
            .no_rollback()
            .example(json!({"path": "clockwork:/README.md", "text": "# Clockwork\n..."})),
        |app, p: WriteParams| {
            not_in_stage(app, "bundle.write")?;
            let ap = parse_path(&p.path)?;
            if ap.package.is_empty() {
                return Err(ApiError::invalid(format!("'{}' names no bundle", p.path))
                    .hint("write \"<draft id>:/path\", e.g. \"clockwork:/scripts/main.lua\""));
            }
            let bytes = match (p.text, p.base64, p.delete) {
                (Some(t), None, false) => Some(t.into_bytes()),
                (None, Some(b), false) => {
                    let max = assets_mut(app)?.bundle_store().limits.max_entry_bytes;
                    Some(decode_b64(&b, max)?)
                }
                (None, None, true) => None,
                _ => {
                    return Err(ApiError::invalid("pass exactly one of text, base64 or delete: true")
                        .hint("text for Lua/JSON/Markdown, base64 for binary files"));
                }
            };
            let n = bytes.as_ref().map(Vec::len);
            let mut a = assets_mut(app)?;
            a.write_draft(&ap.package, &ap.path, bytes).map_err(bundle_err)?;
            let files = match a.bundle_store().bundles.get(&ap.package) {
                Some(StoredBundle::Draft(d)) => d.files.len(),
                _ => 0,
            };
            Ok(json!({"path": ap.to_string(), "bytes": n, "deleted": n.is_none(), "files": files}))
        },
    );

    api.add(
        "bundle.export",
        spec("bundle", "Pack a draft, bundle or loaded package into one verified .gvpk bundle: write it to path and/or return it as base64; reports sha256 and lint warnings")
            .host()
            .control_only()
            .example(json!({"id": "clockwork", "path": "out/clockwork.gvpk"})),
        |app, p: ExportParams| {
            not_in_stage(app, "bundle.export")?;
            let (bytes, v, warnings) = assets_mut(app)?.export_bundle(&p.id).map_err(bundle_err)?;
            if let Some(path) = &p.path {
                write_file_atomic(path, &bytes)?;
                log::info!(target: "assets", "exported bundle '{}' {} to {path} ({} bytes, sha256 {})", p.id, v.manifest.package.version, bytes.len(), v.sha256);
            }
            let mut out = super::summary(&v);
            out["files"] = json!(v.files);
            out["warnings"] = json!(warnings);
            if let Some(path) = p.path {
                out["path"] = json!(path);
            }
            if p.data {
                out["data"] = json!(base64::engine::general_purpose::STANDARD.encode(&bytes));
            }
            if out.get("path").is_none() && !p.data {
                out["note"] = json!("verified only: pass path (a .gvpk file) or data: true to get the bundle");
            }
            Ok(out)
        },
    );

    api.add(
        "bundle.import",
        spec("bundle", "Verify an untrusted bundle (.gvpk file or base64), install it in memory, mount it and load its mod")
            .mutates()
            .control_only()
            .no_rollback()
            .host()
            .example(json!({"path": "out/clockwork.gvpk", "sha256": "<64 hex digits from bundle.export>"})),
        |app, p: ImportParams| {
            not_in_stage(app, "bundle.import")?;
            let max = assets_mut(app)?.bundle_store().limits.max_file_bytes;
            let (bytes, source) = match (&p.path, &p.base64) {
                (Some(path), None) => (read_file(path, max)?, path.clone()),
                (None, Some(b)) => (decode_b64(b, max)?, "base64".to_string()),
                _ => {
                    return Err(
                        ApiError::invalid("pass exactly one of path or base64").hint("bundle.download {url} fetches a bundle from the web")
                    );
                }
            };
            let opts = ImportOptions { sha256: p.sha256, replace: p.replace, source };
            let r = assets_mut(app)?.import_bundle(bytes, &opts).map_err(bundle_err)?;
            Ok(import_reply(app, r, p.load_mod))
        },
    );

    api.add_deferred(
        "bundle.download",
        spec("bundle", "Download a bundle (http/https; fetch in the browser) and import it; replies once it is mounted. Ticks wait meanwhile (loading gate)")
            .mutates()
            .control_only()
            .no_rollback()
            .example(json!({"url": "http://127.0.0.1:8000/clockwork.gvpk#sha256=<hex>"})),
        |app, p: DownloadParams, tok| {
            not_in_stage(app, "bundle.download")?;
            start_download(app, p, Some(tok))?;
            // A program or link may wait minutes on a slow server.
            app.api.set_lifetime(tok, 660.0);
            Ok(())
        },
    );

    api.add(
        "bundle.list",
        spec("bundle", "Imported bundles and drafts (state, version, sha256, source), downloads in flight, recent refusals with hints").host(),
        |app, _: NoParams| {
            let a = assets_mut(app)?;
            let now = gv_core::perf::now();
            let st = a.bundle_store();
            let downloads: Vec<Value> = st
                .downloads
                .list
                .values()
                .map(|d| json!({"url": d.url, "seconds": ((now - d.started) * 10.0).round() / 10.0, "finished": d.result.is_some(), "max_bytes": d.max_bytes}))
                .collect();
            Ok(json!({
                "bundles": a.bundle_infos(),
                "downloads": downloads,
                "failures": st.failures,
                "failures_total": st.failures_total,
                "limits": st.limits,
            }))
        },
    );

    api.add(
        "bundle.info",
        spec("bundle", "One bundle or draft: manifest, state, files (kind, sizes), sha256, dependents and its README text")
            .host()
            .example(json!({"id": "clockwork"})),
        |app, p: IdParams| {
            let mut a = assets_mut(app)?;
            let Some(b) = a.bundle_store().bundles.get(&p.id).cloned() else {
                return Err(bundle_err(a.unknown_bundle(&p.id)));
            };
            let manifest = b.manifest();
            let files: Vec<Value> = match &b {
                StoredBundle::Installed(i) => i.files.iter().map(|f| json!(f)).collect(),
                StoredBundle::Draft(d) => {
                    d.files.iter().map(|(path, bytes)| json!({"path": path, "kind": FileKind::of(path), "size": bytes.len()})).collect()
                }
            };
            let info = a.bundle_infos().into_iter().find(|i| i.id == p.id);
            let dependents: Vec<String> =
                a.vfs().statuses.iter().filter(|s| s.dependencies.contains_key(&p.id)).map(|s| s.id.clone()).collect();
            let readme_path =
                manifest.as_ref().ok().and_then(|m| m.package.readme.clone()).and_then(|r| crate::package::rel_path(&r).ok()).or_else(
                    || {
                        let has = match &b {
                            StoredBundle::Installed(i) => i.archive.index.entries.contains_key("/README.md"),
                            StoredBundle::Draft(d) => d.files.contains_key("/README.md"),
                        };
                        has.then(|| "/README.md".to_string())
                    },
                );
            let readme = readme_path.as_ref().and_then(|r| {
                let ap = AssetPath { package: p.id.clone(), path: r.clone() };
                read_package_file(&mut a, &ap).ok().and_then(|b| String::from_utf8(b).ok())
            });
            let sha = a.bundle_sha256(&p.id);
            Ok(json!({
                "id": p.id,
                "info": info,
                "manifest": manifest.as_ref().ok(),
                "manifest_error": manifest.as_ref().err(),
                "files": files,
                "sha256": sha,
                "dependents": dependents,
                "readme_path": readme_path.map(|r| format!("{}:{r}", p.id)),
                "readme": readme,
            }))
        },
    );

    api.add(
        "bundle.read",
        spec("bundle", "Read one file of a loaded package or bundle (text, or base64 for binary files)")
            .host()
            .example(json!({"path": "clockwork:/README.md"})),
        |app, p: ReadParams| {
            let ap = parse_path(&p.path)?;
            if ap.package.is_empty() {
                return Err(
                    ApiError::invalid(format!("'{}' names no package", p.path)).hint("read \"<id>:/path\", e.g. \"clockwork:/README.md\"")
                );
            }
            let mut a = assets_mut(app)?;
            let bytes = read_package_file(&mut a, &ap)?;
            let mut out = text_or_b64(bytes.clone());
            out["path"] = json!(ap.to_string());
            out["size"] = json!(bytes.len());
            out["bundle"] = json!(a.vfs().mount(&ap.package).is_some_and(|m| m.is_bundle()));
            Ok(out)
        },
    );

    api.add(
        "bundle.remove",
        spec("bundle", "Unload a bundle's mod and unmount it (imported bundle or draft); lists bundles that stop loading")
            .mutates()
            .control_only()
            .no_rollback()
            .example(json!({"id": "clockwork"})),
        |app, p: IdParams| {
            not_in_stage(app, "bundle.remove")?;
            {
                let a = assets_mut(app)?;
                if !a.bundle_store().bundles.contains_key(&p.id) {
                    return Err(bundle_err(a.unknown_bundle(&p.id)));
                }
            }
            let unloaded = has_method(app, "script.unload_mod") && app.call("script.unload_mod", json!({"package": p.id})).is_ok();
            let broke = assets_mut(app)?.remove_bundle(&p.id).map_err(bundle_err)?;
            let mods_unloaded = unload_mods(app, &broke);
            Ok(json!({"removed": p.id, "mod_unloaded": unloaded, "broke": broke, "mods_unloaded": mods_unloaded}))
        },
    );
}

/// For engines (`--bundle=`): import a file or start a download without a reply token.
pub fn import_at_boot(app: &mut App, src: &str) -> Result<Value, ApiError> {
    let src = src.trim();
    let (path, sha) = match src.rsplit_once("#sha256=") {
        Some((p, h)) => (p, Some(h.to_string())),
        None => (src, None),
    };
    let lower = src.to_ascii_lowercase();
    // wasm: what is not a file is a URL relative to the page (the browser has no files); the
    // pin is not part of the file name.
    let is_url = lower.starts_with("http://")
        || lower.starts_with("https://")
        || (cfg!(target_os = "emscripten") && !std::path::Path::new(path).is_file());
    if is_url {
        let p = DownloadParams { url: src.to_string(), sha256: None, replace: false, load_mod: false, max_bytes: None, timeout_s: 60.0 };
        let id = start_download(app, p, None)?;
        return Ok(json!({"download": id, "url": src}));
    }
    let max = assets_mut(app)?.bundle_store().limits.max_file_bytes;
    let bytes = read_file(path, max)?;
    let r = assets_mut(app)?
        .import_bundle(bytes, &ImportOptions { sha256: sha, replace: false, source: path.to_string() })
        .map_err(bundle_err)?;
    Ok(serde_json::to_value(r).unwrap_or(Value::Null))
}
