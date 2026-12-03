//! `gv_cook cook` / `gv_cook check`: discovery, the SolidCraft run cache, up-to-date checks and
//! writing the cooked files (mesh, collider, part.json and the part's scene prefab).
//!
//! Hashes (all SHA-256 over canonical JSON, recorded in `part.json` → `source`):
//! - `cli_key` = (design bytes, `[params]`, generated script incl. bodies + quality, SolidCraft
//!   version) — names the cache entry `.gravivarg/cook-cache/<cli_key>/{model.glb,results.json}`.
//! - `cook_hash` = (`cli_key`, [`crate::CONVERTER_VERSION`], converter settings from cook.toml).
//! - `part_sha256` = the part.json itself (canonical JSON without this key): mass, COM,
//!   inertia, anchors and the rest of `source`, so a hand edit of the generated file is caught.
//!   A part is up to date when its `part.json` records the current `cook_hash`, matches its
//!   `part_sha256` and the mesh / collider files still have the recorded SHA-256.
use crate::cad::{self, CadData, SolidCraft};
use crate::config::{CookToml, PartConfig};
use crate::convert::{ConvertReport, ConvertSettings, convert};
use crate::prefab::prefab_text;
use crate::{CONVERTER_VERSION, CookError, GV_COOK_VERSION, Result, canonical_json, json_hash, sha256_hex};
use gv_assets::PartDef;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Bodies never cooked by default (helper geometry in designs).
pub const EXCLUDED_BODY_PREFIXES: [&str; 3] = ["col.", "collider_", "ref_"];

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Repository root (contains `packages/`); default: search upward from the current dir.
    pub root: Option<PathBuf>,
    pub package: Option<String>,
    /// Part name, or a design name (cooks the design's base part and all its variants).
    pub only: Option<String>,
    /// Re-convert even if up to date (reuses the cached SolidCraft run).
    pub force: bool,
    /// Also re-run solidcraft-cli instead of using `.gravivarg/cook-cache`.
    pub no_cache: bool,
    /// Explicit solidcraft-cli path (else `$GV_SOLIDCRAFT_CLI`, PATH, the app bundle).
    pub solidcraft: Option<PathBuf>,
}

pub fn find_root(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(r) = explicit {
        return if r.join("packages").is_dir() {
            Ok(r.to_path_buf())
        } else {
            Err(CookError::new(format!("{} has no packages/ directory", r.display())).hint("--root must be the repository root"))
        };
    }
    let cwd = std::env::current_dir().map_err(|e| CookError::new(format!("current dir: {e}")))?;
    cwd.ancestors()
        .find(|d| d.join("packages").is_dir() && d.join("Cargo.toml").is_file())
        .or_else(|| cwd.ancestors().find(|d| d.join("packages").is_dir()))
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            CookError::new("no packages/ directory found above the current directory")
                .hint("run inside the repository or pass --root <repo>")
        })
}

#[derive(Clone, Debug)]
pub struct Package {
    pub id: String,
    pub dir: PathBuf,
}

fn read_dir_sorted(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    v.sort();
    v
}

pub fn packages(root: &Path) -> Result<Vec<Package>> {
    let mut out = Vec::new();
    for dir in read_dir_sorted(&root.join("packages")) {
        let manifest = dir.join("package.toml");
        if !manifest.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&manifest).map_err(|e| CookError::new(format!("{}: {e}", manifest.display())))?;
        let v: toml::Table = toml::from_str(&text).map_err(|e| CookError::new(format!("{}: {e}", manifest.display())))?;
        let id = v.get("package").and_then(|p| p.get("id")).and_then(|i| i.as_str()).map(str::to_string);
        let id = id.unwrap_or_else(|| dir.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default());
        out.push(Package { id, dir });
    }
    Ok(out)
}

/// Every part (base + variants) of the selected packages, sorted by package then file name.
pub fn discover(root: &Path, opts: &Options) -> Result<Vec<PartConfig>> {
    let pkgs = packages(root)?;
    if let Some(p) = &opts.package
        && !pkgs.iter().any(|k| &k.id == p)
    {
        let ids: Vec<&str> = pkgs.iter().map(|k| k.id.as_str()).collect();
        return Err(CookError::new(format!("no package '{p}'")).hint(format!("packages: {ids:?}")));
    }
    let mut parts = Vec::new();
    let mut names = BTreeSet::new();
    for pkg in pkgs.iter().filter(|k| opts.package.as_ref().is_none_or(|p| &k.id == p)) {
        for f in read_dir_sorted(&pkg.dir.join("src").join("parts")) {
            let Some(fname) = f.file_name().and_then(|n| n.to_str()) else { continue };
            if !fname.ends_with(".cook.toml") {
                continue;
            }
            let text = std::fs::read_to_string(&f).map_err(|e| CookError::new(format!("{}: {e}", f.display())))?;
            for p in CookToml::parse(&text, &f)?.parts(&f, &pkg.id, &pkg.dir)? {
                if !names.insert((p.package.clone(), p.name.clone())) {
                    return Err(CookError::new(format!("part name '{}' is defined twice in package '{}'", p.name, p.package))
                        .hint("rename the variant or the cook.toml"));
                }
                parts.push(p);
            }
        }
    }
    if let Some(only) = &opts.only {
        let all: Vec<String> = parts.iter().map(|p| p.name.clone()).collect();
        parts.retain(|p| &p.name == only || &p.source == only);
        if parts.is_empty() {
            return Err(CookError::new(format!("no part named '{only}'")).hint(format!("parts: {all:?}")));
        }
    }
    Ok(parts)
}

fn asset_of(part: &PartConfig, path: &Path) -> String {
    match path.strip_prefix(&part.package_dir) {
        Ok(rel) => format!("{}:/{}", part.package, rel.to_string_lossy().replace('\\', "/")),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

pub fn cache_dir(root: &Path) -> PathBuf {
    root.join(".gravivarg").join("cook-cache")
}

/// The hashed identity of one SolidCraft run.
pub fn cli_key(design_sha: &str, part: &PartConfig, bodies: &[String], solidcraft: &str) -> String {
    let script = cad::cook_script(bodies, part.mesh.quality, cad::GLB_PLACEHOLDER);
    json_hash(&json!({ "design_sha256": design_sha, "params": part.params, "script": script, "solidcraft": solidcraft }))
}

pub fn cook_hash(cli_key: &str, part: &PartConfig) -> String {
    json_hash(&json!({ "cli_key": cli_key, "converter": CONVERTER_VERSION, "settings": part.settings_json() }))
}

/// Existing `part.json`, if it parses.
pub fn read_part(path: &Path) -> Option<std::result::Result<PartDef, String>> {
    let text = std::fs::read_to_string(path).ok()?;
    Some(serde_json::from_str::<PartDef>(&text).map_err(|e| e.to_string()))
}

fn src_str<'a>(p: &'a PartDef, key: &str) -> Option<&'a str> {
    p.source.get(key).and_then(Value::as_str)
}

/// `source.part_sha256` of a parsed part.json: SHA-256 of its canonical JSON without that key.
fn part_sha256_of(v: &Value) -> String {
    let mut v = v.clone();
    if let Some(src) = v.get_mut("source").and_then(Value::as_object_mut) {
        src.remove("part_sha256");
    }
    json_hash(&v)
}

/// `p` with `source.part_sha256` recorded, hashed from the text it is written as (so the check
/// reads back exactly what was hashed).
pub fn with_part_sha256(p: &PartDef) -> PartDef {
    let mut p = p.clone();
    if let Some(src) = p.source.as_object_mut() {
        src.remove("part_sha256");
    }
    let written: Value = serde_json::from_str(&part_json_text(&p)).unwrap_or(Value::Null);
    let sha = part_sha256_of(&written);
    if let Some(src) = p.source.as_object_mut() {
        src.insert("part_sha256".into(), json!(sha));
    }
    p
}

/// Does a part.json's text still match its recorded `source.part_sha256`?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartIntegrity {
    Ok,
    /// Written before gv_cook recorded `part_sha256`.
    Unrecorded,
    /// Edited after the cook (or not JSON).
    Edited,
}

pub fn part_integrity(text: &str) -> PartIntegrity {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return PartIntegrity::Edited };
    match v.get("source").and_then(|s| s.get("part_sha256")).map(Value::as_str) {
        None => PartIntegrity::Unrecorded,
        Some(Some(sha)) if sha == part_sha256_of(&v) => PartIntegrity::Ok,
        Some(_) => PartIntegrity::Edited,
    }
}

/// Material keys the renderer does not know (it would draw them as the magenta checker), with
/// the renderer's own error (which suggests similar preset ids).
pub fn unknown_materials<'a>(materials: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let bad: Vec<String> = materials.into_iter().filter_map(|m| gv_render::material::parse(m).err()).map(|e| e.to_string()).collect();
    (!bad.is_empty()).then(|| bad.join("; "))
}

/// The mesh material keys a part.json records (`source.materials`).
fn recorded_materials(p: &PartDef) -> Vec<String> {
    p.source.get("materials").and_then(|m| serde_json::from_value(m.clone()).ok()).unwrap_or_default()
}

const MATERIAL_HINT: &str = "set `material = \"pm/<preset>\"` in the cook.toml (or the variant), or name the SolidCraft appearance after a preset (render.materials lists them)";

/// `why` = how the edit shows ("it does not match its source.part_sha256").
fn edited_part_message(part: &PartConfig, why: &str) -> String {
    format!("{} was edited by hand ({why}); tuning (mass, density, material, anchors) belongs in the cook.toml", part.part_file().display())
}
const SHA_MISMATCH: &str = "it does not match its source.part_sha256";
const LEGACY_MISMATCH: &str = "it records no source.part_sha256 and does not match its prefab";

/// Do the cooked files match what `existing` records? Returns the problem, if any.
pub fn verify_outputs(part: &PartConfig, existing: &PartDef) -> Option<String> {
    if existing.mesh != part.mesh_asset() {
        return Some(format!("mesh path {} != {}", existing.mesh, part.mesh_asset()));
    }
    let check = |file: PathBuf, key: &str, decode: &dyn Fn(&[u8]) -> std::result::Result<(), String>| -> Option<String> {
        let bytes = match std::fs::read(&file) {
            Ok(b) => b,
            Err(_) => return Some(format!("{} is missing", file.display())),
        };
        if src_str(existing, key) != Some(sha256_hex(&bytes).as_str()) {
            return Some(format!("{} does not match {key} in the part.json", file.display()));
        }
        decode(&bytes).err().map(|e| format!("{}: {e}", file.display()))
    };
    if let Some(e) = check(part.mesh_file(), "mesh_sha256", &|b| gv_assets::decode_mesh(b).map(|_| ())) {
        return Some(e);
    }
    match (&existing.collider, part.collider.enabled) {
        (Some(c), true) if *c == part.collider_asset() => {
            check(part.collider_file(), "collider_sha256", &|b| gv_assets::decode_collider(b).map(|_| ()))
        }
        (None, false) => None,
        (c, _) => Some(format!("collider entry {c:?} does not match cook.toml (enabled = {})", part.collider.enabled)),
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PartOutcome {
    pub name: String,
    pub package: String,
    /// "cooked" | "up_to_date" | "failed"
    pub status: &'static str,
    /// "ran" | "cached" | "skipped"
    pub cli: &'static str,
    pub cli_seconds: f64,
    pub convert_seconds: f64,
    pub files_written: Vec<String>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    pub report: Option<ConvertReport>,
}

/// Lazily located solidcraft-cli (only needed when something must be (re)built).
pub struct Cli {
    explicit: Option<PathBuf>,
    found: Option<Result<SolidCraft>>,
}
impl Cli {
    pub fn new(explicit: Option<PathBuf>) -> Cli {
        Cli { explicit, found: None }
    }
    pub fn get(&mut self) -> Result<&SolidCraft> {
        if self.found.is_none() {
            self.found = Some(SolidCraft::locate(self.explicit.as_deref()));
        }
        match self.found.as_ref() {
            Some(Ok(sc)) => Ok(sc),
            Some(Err(e)) => Err(e.clone()),
            None => unreachable!(),
        }
    }
}

fn write_if_changed(path: &Path, bytes: &[u8], written: &mut Vec<String>) -> Result<()> {
    if std::fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| CookError::new(format!("create {}: {e}", dir.display())))?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|e| CookError::new(format!("write {}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, path).map_err(|e| CookError::new(format!("rename {}: {e}", path.display())))?;
    written.push(path.display().to_string());
    Ok(())
}

fn default_bodies(listed: Vec<String>) -> Vec<String> {
    listed.into_iter().filter(|b| !EXCLUDED_BODY_PREFIXES.iter().any(|p| b.starts_with(p))).collect()
}

/// Run (or reuse) the SolidCraft step. Returns (glb, results, ran?).
fn run_cli(
    root: &Path,
    sc: &SolidCraft,
    part: &PartConfig,
    bodies: &[String],
    key: &str,
    no_cache: bool,
) -> Result<(Vec<u8>, Value, bool)> {
    let dir = cache_dir(root).join(key);
    let (glb_p, res_p) = (dir.join("model.glb"), dir.join("results.json"));
    let ran = no_cache || !(glb_p.is_file() && res_p.is_file());
    if ran {
        let tmp = cache_dir(root).join(format!("{key}.tmp{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).map_err(|e| CookError::new(format!("create {}: {e}", tmp.display())))?;
        let tmp_abs = tmp.canonicalize().unwrap_or(tmp.clone());
        let script = cad::cook_script(bodies, part.mesh.quality, &tmp_abs.join("model.glb").to_string_lossy());
        let script_p = tmp_abs.join("script.json");
        std::fs::write(&script_p, serde_json::to_vec_pretty(&script).unwrap_or_default())
            .map_err(|e| CookError::new(format!("write {}: {e}", script_p.display())))?;
        if let Err(e) = sc.run(&script_p, &part.design, &part.params, &tmp_abs.join("results.json")) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
        if !tmp_abs.join("model.glb").is_file() {
            return Err(
                CookError::new("solidcraft-cli did not write the GLB").hint("run the script in .gravivarg/cook-cache by hand to see why")
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::rename(&tmp, &dir).map_err(|e| CookError::new(format!("rename {}: {e}", dir.display())))?;
    }
    let glb = std::fs::read(&glb_p).map_err(|e| CookError::new(format!("read {}: {e}", glb_p.display())))?;
    let text = std::fs::read_to_string(&res_p).map_err(|e| CookError::new(format!("read {}: {e}", res_p.display())))?;
    let results: Value = serde_json::from_str(&text).map_err(|e| CookError::new(format!("{}: {e}", res_p.display())))?;
    Ok((glb, results, ran))
}

fn list_bodies(root: &Path, sc: &SolidCraft, part: &PartConfig, design_sha: &str) -> Result<Vec<String>> {
    let key = json_hash(
        &json!({"design_sha256": design_sha, "params": part.params, "script": cad::list_bodies_script(), "solidcraft": sc.version}),
    );
    let cached = cache_dir(root).join(format!("bodies-{key}.json"));
    if let Ok(t) = std::fs::read_to_string(&cached)
        && let Ok(v) = serde_json::from_str::<Vec<String>>(&t)
    {
        return Ok(v);
    }
    std::fs::create_dir_all(cache_dir(root)).map_err(|e| CookError::new(format!("create cache: {e}")))?;
    let script_p = cache_dir(root).join(format!("bodies-{key}.script.json"));
    let res_p = cache_dir(root).join(format!("bodies-{key}.results.json"));
    std::fs::write(&script_p, cad::list_bodies_script().to_string()).map_err(|e| CookError::new(format!("write script: {e}")))?;
    sc.run(&script_p, &part.design, &part.params, &res_p)?;
    let text = std::fs::read_to_string(&res_p).map_err(|e| CookError::new(format!("read {}: {e}", res_p.display())))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| CookError::new(format!("{}: {e}", res_p.display())))?;
    let bodies = default_bodies(cad::parse_body_list(&v)?);
    std::fs::write(&cached, serde_json::to_string(&bodies).unwrap_or_default())
        .map_err(|e| CookError::new(format!("write {}: {e}", cached.display())))?;
    Ok(bodies)
}

/// What identifies one cook (all recorded in `part.json` → `source`).
struct RunId<'a> {
    design_sha: &'a str,
    bodies: &'a [String],
    solidcraft: &'a str,
    cli_key: &'a str,
    cook_hash: &'a str,
}

fn source_json(part: &PartConfig, id: &RunId, cad: &CadData, c: &crate::convert::Converted) -> Value {
    let params: serde_json::Map<String, Value> =
        cad.parameters.iter().map(|(k, (_, v, unit))| (k.clone(), json!({ "value": v, "unit": unit }))).collect();
    let m = &c.report.mass;
    canonical_json(&json!({
        "design": part.design_asset(),
        "design_sha256": id.design_sha,
        "cook_toml": asset_of(part, &part.cook_toml),
        "variant": part.variant,
        "params": part.params,
        "parameters": params,
        "bodies": id.bodies,
        "quality": part.mesh.quality.as_str(),
        "solidcraft": id.solidcraft,
        "converter": CONVERTER_VERSION,
        "gv_cook": GV_COOK_VERSION,
        "cli_key": id.cli_key,
        "cook_hash": id.cook_hash,
        "mesh_sha256": sha256_hex(&c.mesh_bytes),
        "collider_sha256": c.collider_bytes.as_deref().map(sha256_hex),
        "materials": c.report.mesh.materials,
        "material_params": c.report.material_params,
        "mass_source": m.source,
        "density_kg_m3": m.density,
        "volume_m3": m.volume,
        "collider_layer": part.collider.layer,
    }))
}

/// Pretty JSON of a PartDef (declaration field order; `source` keys sorted) + newline.
pub fn part_json_text(p: &PartDef) -> String {
    let mut p = p.clone();
    p.source = canonical_json(&p.source);
    let mut s = serde_json::to_string_pretty(&p).unwrap_or_default();
    s.push('\n');
    s
}

fn cook_part(root: &Path, cli: &mut Cli, part: &PartConfig, opts: &Options) -> Result<PartOutcome> {
    let mut out = PartOutcome {
        name: part.name.clone(),
        package: part.package.clone(),
        status: "up_to_date",
        cli: "skipped",
        cli_seconds: 0.0,
        convert_seconds: 0.0,
        files_written: vec![],
        warnings: vec![],
        error: None,
        report: None,
    };
    let design = std::fs::read(&part.design).map_err(|e| {
        CookError::new(format!("design {}: {e}", part.design.display()))
            .hint("save the SolidCraft design next to the cook.toml (or set `design = \"…\"`)")
    })?;
    let design_sha = sha256_hex(&design);
    let existing = read_part(&part.part_file()).and_then(|r| r.ok());
    let recorded = |key: &str| existing.as_ref().and_then(|p| src_str(p, key)).map(str::to_string);
    // The SolidCraft version: the installed one, else (offline) the recorded one.
    let sc_version = match cli.get() {
        Ok(sc) => sc.version.clone(),
        Err(e) => recorded("solidcraft").ok_or(e)?,
    };
    let bodies = match &part.bodies {
        Some(b) => b.clone(),
        None => match cli.get() {
            Ok(sc) => list_bodies(root, sc, part, &design_sha)?,
            Err(e) => existing
                .as_ref()
                .and_then(|p| p.source.get("bodies"))
                .and_then(|b| serde_json::from_value::<Vec<String>>(b.clone()).ok())
                .ok_or(e)?,
        },
    };
    if bodies.is_empty() {
        return Err(CookError::new("no bodies to cook").hint("set `bodies = [\"…\"]` in the cook.toml"));
    }
    let key = cli_key(&design_sha, part, &bodies, &sc_version);
    let hash = cook_hash(&key, part);
    let mut edited = None;
    if !(opts.force || opts.no_cache)
        && let Some(ex) = &existing
        && recorded("cook_hash").as_deref() == Some(hash.as_str())
        && verify_outputs(part, ex).is_none()
    {
        let text = std::fs::read_to_string(part.part_file()).unwrap_or_default();
        let ex = match part_integrity(&text) {
            PartIntegrity::Ok => Some(ex.clone()),
            // cooked before part_sha256 existed: record it (no SolidCraft needed), but only for
            // a file exactly as gv_cook writes it whose prefab (written by the same cook) agrees
            PartIntegrity::Unrecorded
                if part_json_text(ex) == text && std::fs::read_to_string(part.prefab_file()).ok() == Some(prefab_text(part, ex)) =>
            {
                let stamped = with_part_sha256(ex);
                write_if_changed(&part.part_file(), part_json_text(&stamped).as_bytes(), &mut out.files_written)?;
                Some(stamped)
            }
            PartIntegrity::Unrecorded => {
                edited = Some(LEGACY_MISMATCH);
                None
            }
            PartIntegrity::Edited => {
                edited = Some(SHA_MISMATCH);
                None
            }
        };
        if let Some(ex) = ex {
            // The prefab is derived from the part.json: (re)write it if it is missing or old.
            write_if_changed(&part.prefab_file(), prefab_text(part, &ex).as_bytes(), &mut out.files_written)?;
            if let Some(e) = unknown_materials(recorded_materials(&ex).iter().map(String::as_str)) {
                out.warnings.push(format!("mesh material: {e}; {MATERIAL_HINT}"));
            }
            return Ok(out);
        }
        // a hand-edited part.json is re-converted like a corrupted mesh
        if let Some(why) = edited {
            out.warnings.push(format!("{}; re-converting", edited_part_message(part, why)));
        }
    }
    let sc = cli.get().map_err(|e| match edited {
        Some(why) => CookError::new(format!("{}, and re-converting needs solidcraft-cli: {}", edited_part_message(part, why), e.message))
            .hint("restore the file (`git checkout` it) and put the change in the cook.toml, or install SolidCraft"),
        None => e,
    })?;
    let t0 = Instant::now();
    let (glb, results, ran) = run_cli(root, sc, part, &bodies, &key, opts.no_cache)?;
    out.cli = if ran { "ran" } else { "cached" };
    out.cli_seconds = t0.elapsed().as_secs_f64();
    let t1 = Instant::now();
    let cad = cad::parse_results(&results, &bodies)?;
    let mut conv = convert(&glb, Some(&cad), &ConvertSettings::from_part(part, &bodies))?;
    if let Some(e) = unknown_materials(conv.report.mesh.materials.iter().map(String::as_str)) {
        return Err(CookError::new(format!("mesh material: {e}")).hint(MATERIAL_HINT));
    }
    let id = RunId { design_sha: &design_sha, bodies: &bodies, solidcraft: &sc_version, cli_key: &key, cook_hash: &hash };
    conv.part.source = source_json(part, &id, &cad, &conv);
    conv.part = with_part_sha256(&conv.part);
    out.convert_seconds = t1.elapsed().as_secs_f64();
    write_if_changed(&part.mesh_file(), &conv.mesh_bytes, &mut out.files_written)?;
    if let Some(cb) = &conv.collider_bytes {
        write_if_changed(&part.collider_file(), cb, &mut out.files_written)?;
    }
    write_if_changed(&part.part_file(), part_json_text(&conv.part).as_bytes(), &mut out.files_written)?;
    write_if_changed(&part.prefab_file(), prefab_text(part, &conv.part).as_bytes(), &mut out.files_written)?;
    out.status = "cooked";
    out.warnings.extend(conv.report.warnings.iter().cloned());
    out.report = Some(conv.report);
    Ok(out)
}

/// Cook every selected part. Per-part failures are reported in the outcomes (status "failed").
pub fn cook(opts: &Options) -> Result<Vec<PartOutcome>> {
    let root = find_root(opts.root.as_deref())?;
    let parts = discover(&root, opts)?;
    let mut cli = Cli::new(opts.solidcraft.clone());
    let mut outcomes = Vec::new();
    for part in &parts {
        match cook_part(&root, &mut cli, part, opts) {
            Ok(o) => outcomes.push(o),
            Err(e) => outcomes.push(PartOutcome {
                name: part.name.clone(),
                package: part.package.clone(),
                status: "failed",
                cli: "skipped",
                cli_seconds: 0.0,
                convert_seconds: 0.0,
                files_written: vec![],
                warnings: vec![],
                error: Some(e.context(&part.name).to_string()),
                report: None,
            }),
        }
    }
    Ok(outcomes)
}

#[derive(Clone, Debug, Serialize)]
pub struct CheckItem {
    pub name: String,
    pub package: String,
    /// "ok" | "stale" | "missing" | "invalid"
    pub status: &'static str,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CheckReport {
    pub items: Vec<CheckItem>,
    pub warnings: Vec<String>,
}
impl CheckReport {
    pub fn ok(&self) -> bool {
        self.items.iter().all(|i| i.status == "ok")
    }
}

fn check_part(part: &PartConfig) -> (&'static str, Option<String>) {
    let ex = match read_part(&part.part_file()) {
        None => {
            return ("missing", Some(format!("{} does not exist; run `gv_cook cook --only {}`", part.part_file().display(), part.name)));
        }
        Some(Err(e)) => return ("invalid", Some(format!("{}: {e}", part.part_file().display()))),
        Some(Ok(p)) => p,
    };
    let integrity = part_integrity(&std::fs::read_to_string(part.part_file()).unwrap_or_default());
    if integrity == PartIntegrity::Edited {
        return (
            "invalid",
            Some(format!(
                "{}; restore it (`git checkout`) or run `gv_cook cook --only {} --force` (needs SolidCraft or the cook cache)",
                edited_part_message(part, SHA_MISMATCH),
                part.name
            )),
        );
    }
    let design = match std::fs::read(&part.design) {
        Ok(d) => d,
        Err(e) => return ("invalid", Some(format!("design {}: {e}", part.design.display()))),
    };
    let design_sha = sha256_hex(&design);
    let Some(sc_version) = src_str(&ex, "solidcraft") else {
        return ("invalid", Some("part.json has no source.solidcraft".into()));
    };
    let bodies = match &part.bodies {
        Some(b) => b.clone(),
        None => match ex.source.get("bodies").and_then(|b| serde_json::from_value::<Vec<String>>(b.clone()).ok()) {
            Some(b) => b,
            None => return ("invalid", Some("part.json has no source.bodies".into())),
        },
    };
    let key = cli_key(&design_sha, part, &bodies, sc_version);
    let hash = cook_hash(&key, part);
    if src_str(&ex, "cook_hash") != Some(hash.as_str()) {
        let why = if src_str(&ex, "design_sha256") != Some(design_sha.as_str()) {
            "the design (.sc) changed".to_string()
        } else if ex.source.get("params") != Some(&json!(part.params)) {
            "[params] changed".to_string()
        } else if src_str(&ex, "converter") != Some(CONVERTER_VERSION) {
            format!("converter version changed ({} → {CONVERTER_VERSION})", src_str(&ex, "converter").unwrap_or("?"))
        } else {
            "cook.toml settings (bodies, mesh, collider, mass, anchors) changed".to_string()
        };
        return ("stale", Some(format!("{why}; run `gv_cook cook --only {}`", part.name)));
    }
    if let Some(e) = verify_outputs(part, &ex) {
        return ("invalid", Some(format!("{e}; run `gv_cook cook --only {} --force`", part.name)));
    }
    if let Some(e) = unknown_materials(recorded_materials(&ex).iter().map(String::as_str)) {
        return ("invalid", Some(format!("mesh material: {e}; {MATERIAL_HINT}, then run `gv_cook cook --only {}`", part.name)));
    }
    match std::fs::read_to_string(part.prefab_file()) {
        Err(_) => ("missing", Some(format!("{} does not exist; run `gv_cook cook --only {}`", part.prefab_file().display(), part.name))),
        Ok(t) if t != prefab_text(part, &ex) => (
            "stale",
            Some(format!(
                "{} does not match the part.json ({} edited by hand?); run `gv_cook cook --only {}`",
                part.prefab_file().display(),
                if integrity == PartIntegrity::Ok { "the prefab was" } else { "the prefab or the part.json was" },
                part.name
            )),
        ),
        Ok(_) if integrity == PartIntegrity::Unrecorded => (
            "stale",
            Some(format!(
                "{} has no source.part_sha256 (cooked by an older gv_cook); run `gv_cook cook --only {}` (no SolidCraft needed)",
                part.part_file().display(),
                part.name
            )),
        ),
        Ok(_) => ("ok", None),
    }
}

/// Verify that every cooked asset is up to date (no SolidCraft needed).
pub fn check(opts: &Options) -> Result<CheckReport> {
    let root = find_root(opts.root.as_deref())?;
    let parts = discover(&root, opts)?;
    let mut items = Vec::new();
    let mut warnings = Vec::new();
    let mut versions = BTreeSet::new();
    for part in &parts {
        let (status, reason) = check_part(part);
        if let Some(Ok(p)) = read_part(&part.part_file())
            && let Some(v) = src_str(&p, "solidcraft")
        {
            versions.insert(v.to_string());
        }
        items.push(CheckItem { name: part.name.clone(), package: part.package.clone(), status, reason });
    }
    if let Ok(sc) = SolidCraft::locate(opts.solidcraft.as_deref()) {
        for v in versions.iter().filter(|v| **v != sc.version) {
            warnings.push(format!(
                "assets were cooked with SolidCraft {v}, installed is {} (`gv_cook cook` re-cooks with the installed version)",
                sc.version
            ));
        }
    }
    // orphans: cooked files without a cook.toml part
    if opts.only.is_none() {
        for pkg in packages(&root)?.iter().filter(|k| opts.package.as_ref().is_none_or(|p| &k.id == p)) {
            let known: BTreeSet<&str> = parts.iter().filter(|p| p.package == pkg.id).map(|p| p.name.as_str()).collect();
            for (sub, ext) in [("meshes", ".gvmesh"), ("colliders", ".gvcol"), ("parts", ".part.json"), ("prefabs/parts", ".prefab.json")] {
                for f in read_dir_sorted(&pkg.dir.join(sub)) {
                    let fname = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    if let Some(stem) = fname.strip_suffix(ext)
                        && !known.contains(stem)
                    {
                        warnings.push(format!("{} has no cook.toml part (orphan)", f.display()));
                    }
                }
            }
        }
    }
    Ok(CheckReport { items, warnings })
}
