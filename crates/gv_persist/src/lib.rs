//! # gv_persist — save games, settings, storage backends
//!
//! Read `docs/systems/persistence.md` first. In short:
//! - A save ([`format`]) = header (magic `GVSAVE`, format version, engine version, package
//!   ids + versions, tick, state hash, unix time, label, optional PNG thumbnail) + the
//!   `App::snapshot()` bytes. Loading verifies the hash, restores the snapshot (atomic: the old
//!   state comes back on failure) and warns about package differences; data of mods that are not
//!   loaded survives as orphan columns and is written back by the next save.
//! - Storage ([`storage`]): native directory (`$GV_DATA_DIR`, `.gravivarg/` in dev; atomic
//!   temp + rename), browser IDBFS (`FS.syncfs`), in-memory (tests).
//! - Snapshots are only taken between ticks: `save.write` called from a tick system and
//!   autosaves are executed by the `persist.frame` system (Frame stage). `save.load` is
//!   control-plane only (restoring mid-tick would tear the tick apart).
//! - Settings: a JSON object in `settings.json` (non-simulation: volume, quality, key bindings).
//!
//! CONTRACT: [`PersistPlugin`] (fields may be added).
pub mod api;
pub mod format;
pub mod storage;

use format::{PackageRef, SaveFile, SaveHeader};
use gv_core::{ApiError, App, Plugin, Stage, json};
use serde::Serialize;
use serde_json::{Map, Value};
use std::path::PathBuf;
pub use storage::{DirStorage, MemoryStorage, Storage, StorageError, StoredFile, default_data_dir, default_storage};

/// Adds the [`Persist`] runtime resource, the `persist.frame` system and the `save.*` /
/// `settings.*` API.
pub struct PersistPlugin {
    /// Override the data directory (default: $GV_DATA_DIR or .gravivarg/ in dev; `/gravivarg`
    /// IDBFS mount in the browser).
    pub data_dir: Option<PathBuf>,
    /// Keep saves and settings in memory only (tests, tools).
    pub memory: bool,
    /// Autosave every N ticks (0 = off). Change at runtime with `save.autosave`.
    pub autosave_every_ticks: u64,
    /// Autosave slots kept (`autosave`, `autosave-1`, ...). At least 1.
    pub autosave_keep: usize,
}
impl Default for PersistPlugin {
    fn default() -> Self {
        PersistPlugin { data_dir: None, memory: false, autosave_every_ticks: 0, autosave_keep: 3 }
    }
}

impl Plugin for PersistPlugin {
    fn name(&self) -> &'static str {
        "persist"
    }
    fn build(&self, app: &mut App) {
        // An engine/test may pre-insert a `Persist` with a custom storage; keep it.
        if !app.world.has_runtime::<Persist>() {
            let storage: Box<dyn Storage> =
                if self.memory { Box::new(MemoryStorage::new()) } else { default_storage(self.data_dir.clone()) };
            app.world.insert_runtime(Persist::new(storage));
        }
        {
            let mut p = app.world.runtime_mut::<Persist>().expect("inserted");
            if self.autosave_every_ticks > 0 {
                p.autosave_every_ticks = self.autosave_every_ticks;
            }
            p.autosave_keep = self.autosave_keep.max(1);
            p.last_autosave_tick = Some(app.world.tick);
            log::info!(target: "persist", "storage: {} ({})", p.storage.name(), p.storage.location());
        }
        app.add_system(Stage::Frame, "persist.frame", 900, frame);
        api::register(app);
    }
}

/// A save to write (Rust API; `save.write` builds one).
#[derive(Clone, Debug, Default)]
pub struct SaveRequest {
    pub name: String,
    pub label: String,
    /// PNG; `None` uses the latest [`set_thumbnail`] image, if any.
    pub thumbnail: Option<Vec<u8>>,
    autosave: bool,
}
impl SaveRequest {
    pub fn new(name: &str) -> Self {
        SaveRequest { name: name.into(), ..Default::default() }
    }
    pub fn label(mut self, label: &str) -> Self {
        self.label = label.into();
        self
    }
}

/// Counters for `save.list` / perf.
#[derive(Clone, Debug, Default, Serialize)]
pub struct PersistStats {
    pub saves_written: u64,
    pub autosaves: u64,
    pub saves_loaded: u64,
    pub failures: u64,
    pub last_save_ms: f64,
    pub last_load_ms: f64,
    pub last_save_bytes: u64,
}

/// Runtime resource (not part of snapshots): storage, autosave policy, queued saves, settings.
pub struct Persist {
    storage: Box<dyn Storage>,
    /// Autosave every N ticks (0 = off).
    pub autosave_every_ticks: u64,
    /// Autosave slots kept.
    pub autosave_keep: usize,
    last_autosave_tick: Option<u64>,
    queued: Vec<SaveRequest>,
    settings: Option<Map<String, Value>>,
    thumbnail: Option<Vec<u8>>,
    pub stats: PersistStats,
}

impl Persist {
    pub fn new(storage: Box<dyn Storage>) -> Self {
        Persist {
            storage,
            autosave_every_ticks: 0,
            autosave_keep: 3,
            last_autosave_tick: None,
            queued: Vec::new(),
            settings: None,
            thumbnail: None,
            stats: PersistStats::default(),
        }
    }
    pub fn storage(&mut self) -> &mut dyn Storage {
        self.storage.as_mut()
    }
    pub fn storage_name(&self) -> &'static str {
        self.storage.name()
    }
    pub fn storage_location(&self) -> String {
        self.storage.location()
    }
    /// Saves requested inside a tick, written by the next `persist.frame`.
    pub fn queued(&self) -> Vec<String> {
        self.queued.iter().map(|q| q.name.clone()).collect()
    }
    fn ensure_ready(&mut self) -> Result<(), ApiError> {
        if self.storage.ready() {
            Ok(())
        } else {
            Err(ApiError::bad_state("save storage is still loading (browser IndexedDB)").hint("retry after the next frame"))
        }
    }
}

// ------------------------------------------------------------------------------------ helpers

fn persist(app: &App) -> Result<std::cell::RefMut<'_, Persist>, ApiError> {
    app.world.runtime_mut::<Persist>().ok_or_else(|| {
        ApiError::bad_state("persistence is not running").hint("add gv_persist::PersistPlugin to the app (gv_engine does this)")
    })
}

fn storage_err(e: StorageError) -> ApiError {
    ApiError::internal(e.message).hint(e.hint)
}

/// Save names: 1-64 chars of `[A-Za-z0-9_-]`.
pub fn validate_name(name: &str) -> Result<(), ApiError> {
    let ok = !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if ok {
        Ok(())
    } else {
        Err(ApiError::invalid(format!("bad save name '{name}'"))
            .hint("use 1-64 characters from A-Z a-z 0-9 _ - (e.g. \"slot1\", \"before-boss\")"))
    }
}

fn key(name: &str) -> String {
    format!("saves/{name}.gvsave")
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// `true` while a simulation stage (or Startup/PostRestore) runs: the world may be mid-update.
fn mid_tick(app: &App) -> bool {
    app.running_stage().is_some_and(|s| s != Stage::Frame)
}

fn current_packages(app: &App) -> Vec<PackageRef> {
    app.world
        .runtime::<gv_assets::Assets>()
        .map(|a| a.package_versions().into_iter().map(|(id, version)| PackageRef { id, version }).collect())
        .unwrap_or_default()
}

fn save_names(p: &Persist) -> Vec<String> {
    p.storage
        .list("saves")
        .unwrap_or_default()
        .into_iter()
        .filter_map(|f| f.key.strip_prefix("saves/").and_then(|k| k.strip_suffix(".gvsave")).map(str::to_string))
        .collect()
}

fn not_found(p: &Persist, name: &str) -> ApiError {
    let names = save_names(p);
    ApiError::not_found("save", format!("'{name}'"))
        .with("similar", json!(gv_core::registry::similar(name, names.iter().map(String::as_str))))
        .with("saves", json!(names))
        .hint("save.list shows existing saves")
}

// ------------------------------------------------------------------------------------ saving

/// Result of a write.
#[derive(Clone, Debug, Serialize)]
pub struct SaveSummary {
    pub name: String,
    pub kind: String,
    pub label: String,
    pub tick: u64,
    pub state_hash: String,
    pub bytes: u64,
    pub snapshot_bytes: u64,
    pub entities: u64,
    pub packages: Vec<PackageRef>,
    pub location: String,
    pub ms: f64,
}

/// Write a save now. Must run between ticks (control plane or the Frame stage); inside a tick
/// use `save.write`, which queues it.
pub fn write_save(app: &mut App, req: SaveRequest) -> Result<SaveSummary, ApiError> {
    validate_name(&req.name)?;
    if mid_tick(app) {
        return Err(ApiError::bad_state("cannot snapshot inside a tick")
            .hint("use save.write (it queues the save until the tick is over) or call between ticks"));
    }
    let t0 = gv_core::perf::now();
    let snapshot = app.snapshot()?;
    let packages = current_packages(app);
    let entities = app.world.entity_count() as u64;
    let tick = app.world.tick;
    let mut p = persist(app)?;
    p.ensure_ready()?;
    let thumbnail = req.thumbnail.clone().or_else(|| p.thumbnail.clone());
    let header = SaveHeader {
        engine_version: gv_core::ENGINE_VERSION.to_string(),
        packages: packages.clone(),
        tick,
        state_hash: gv_core::snapshot::hash_hex(gv_core::snapshot::fnv1a(&snapshot)),
        unix_time: unix_now(),
        label: req.label.clone(),
        kind: if req.autosave { "autosave".into() } else { "manual".into() },
        entities,
    };
    let snapshot_bytes = snapshot.len() as u64;
    let file = SaveFile { header: header.clone(), thumbnail, snapshot };
    let bytes = file.encode();
    if req.autosave {
        // autosave-(k-2) -> autosave-(k-1), ..., autosave -> autosave-1
        let keep = p.autosave_keep.max(1);
        for i in (1..keep).rev() {
            let from = if i == 1 { req.name.clone() } else { format!("{}-{}", req.name, i - 1) };
            p.storage.rename(&key(&from), &key(&format!("{}-{i}", req.name))).map_err(storage_err)?;
        }
    }
    if let Err(e) = p.storage.write(&key(&req.name), &bytes) {
        p.stats.failures += 1;
        return Err(storage_err(e));
    }
    let ms = (gv_core::perf::now() - t0) * 1000.0;
    p.stats.saves_written += 1;
    p.stats.autosaves += u64::from(req.autosave);
    p.stats.last_save_ms = ms;
    p.stats.last_save_bytes = bytes.len() as u64;
    let location = format!("{}/{}", p.storage.location(), key(&req.name));
    drop(p);
    log::info!(target: "persist", "saved '{}' (tick {tick}, {} bytes, {ms:.1} ms)", req.name, bytes.len());
    Ok(SaveSummary {
        name: req.name,
        kind: header.kind,
        label: header.label,
        tick,
        state_hash: header.state_hash,
        bytes: bytes.len() as u64,
        snapshot_bytes,
        entities,
        packages,
        location,
        ms,
    })
}

/// Use this PNG as the thumbnail of following saves that don't pass one (a renderer can call it
/// with a small capture every few seconds).
pub fn set_thumbnail(app: &App, png: Option<Vec<u8>>) {
    if let Some(mut p) = app.world.runtime_mut::<Persist>() {
        p.thumbnail = png.filter(|b| format::is_png(b));
    }
}

// ------------------------------------------------------------------------------------ loading

/// What a load did and what differs from the save.
#[derive(Clone, Debug, Serialize)]
pub struct LoadReport {
    pub name: String,
    pub label: String,
    pub tick: u64,
    pub state_hash: String,
    /// Packages in the save that are not loaded now (their data is kept as orphans).
    pub missing_packages: Vec<PackageRef>,
    /// `(id, saved version, current version)`.
    pub version_mismatches: Vec<(String, String, String)>,
    /// Packages loaded now that the save did not have.
    pub added_packages: Vec<PackageRef>,
    /// Saved component columns whose type is not registered (kept verbatim, re-saved).
    pub orphans: Vec<String>,
    pub warnings: Vec<String>,
    pub ms: f64,
}

/// Restore a save. Control plane only (not inside any stage). Atomic: on failure the previous
/// state is restored.
pub fn load_save(app: &mut App, name: &str) -> Result<LoadReport, ApiError> {
    validate_name(name)?;
    if let Some(s) = app.running_stage() {
        return Err(ApiError::bad_state(format!("save.load cannot run inside a system ({s:?})"))
            .hint("call it from the control plane between frames; scripts can ask the game shell to load"));
    }
    let t0 = gv_core::perf::now();
    let bytes = {
        let mut p = persist(app)?;
        p.ensure_ready()?;
        match p.storage.read(&key(name)).map_err(storage_err)? {
            Some(b) => b,
            None => return Err(not_found(&p, name)),
        }
    };
    let file = SaveFile::decode(&bytes).map_err(|e| {
        ApiError::invalid(format!("save '{name}' is unreadable: {e}"))
            .hint("the file is corrupt or from an incompatible engine; save.list shows the others")
    })?;
    let h = &file.header;
    let mut warnings = Vec::new();
    if h.engine_version != gv_core::ENGINE_VERSION {
        warnings.push(format!("save was written by engine {}, this is {}", h.engine_version, gv_core::ENGINE_VERSION));
    }
    let now = current_packages(app);
    let mut missing = Vec::new();
    let mut mismatches = Vec::new();
    for sp in &h.packages {
        match now.iter().find(|c| c.id == sp.id) {
            None => missing.push(sp.clone()),
            Some(c) if c.version != sp.version => mismatches.push((sp.id.clone(), sp.version.clone(), c.version.clone())),
            Some(_) => {}
        }
    }
    let added: Vec<PackageRef> = now.iter().filter(|c| !h.packages.iter().any(|s| s.id == c.id)).cloned().collect();

    let backup = app.snapshot()?;
    if let Err(e) = app.restore(&file.snapshot) {
        let restored = app.restore(&backup).is_ok();
        persist(app)?.stats.failures += 1;
        let err: ApiError = e.into();
        return Err(ApiError::invalid(format!("save '{name}' could not be restored: {}", err.message))
            .with("world_restored", json!(restored))
            .hint("the snapshot does not match this engine build (rapier/format change?); the previous state was kept"));
    }
    let orphans = app.world.orphan_names();
    for m in &missing {
        let cols: Vec<&String> = orphans.iter().filter(|o| o.starts_with(&format!("{}.", m.id))).collect();
        warnings.push(format!(
            "package '{}' v{} is not loaded: {} of its component column(s) kept as orphans ({}) and written back by the next save; enable it (assets.enable_package {{\"id\": \"{}\"}}) and load again to use them",
            m.id,
            m.version,
            cols.len(),
            cols.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "),
            m.id
        ));
    }
    for (id, was, is) in &mismatches {
        warnings.push(format!("package '{id}' was v{was} when saved and is v{is} now; its data may not match"));
    }
    for a in &added {
        warnings.push(format!("package '{}' v{} is loaded but was not when this save was made", a.id, a.version));
    }
    let rehash = app.state_hash_hex();
    if rehash != h.state_hash {
        warnings.push(format!("restored state hashes to {rehash}, save says {} (a mod component changed shape?)", h.state_hash));
    }
    for w in &warnings {
        log::warn!(target: "persist", "load '{name}': {w}");
    }
    let ms = (gv_core::perf::now() - t0) * 1000.0;
    {
        let mut p = persist(app)?;
        p.stats.saves_loaded += 1;
        p.stats.last_load_ms = ms;
        p.last_autosave_tick = Some(h.tick);
    }
    log::info!(target: "persist", "loaded '{name}' (tick {}, {} bytes, {ms:.1} ms)", h.tick, bytes.len());
    Ok(LoadReport {
        name: name.to_string(),
        label: h.label.clone(),
        tick: h.tick,
        state_hash: h.state_hash.clone(),
        missing_packages: missing,
        version_mismatches: mismatches,
        added_packages: added,
        orphans,
        warnings,
        ms,
    })
}

// ------------------------------------------------------------------------------------ listing

/// `save.list` / `save.info` entry.
#[derive(Clone, Debug, Serialize)]
pub struct SaveInfo {
    pub name: String,
    /// File size.
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<SaveHeader>,
    pub thumbnail_bytes: u64,
    pub snapshot_bytes: u64,
    /// Why the header could not be read (corrupt / foreign file).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn info_from(p: &Persist, f: &StoredFile, name: &str) -> SaveInfo {
    let mut info = SaveInfo { name: name.to_string(), bytes: f.size, header: None, thumbnail_bytes: 0, snapshot_bytes: 0, error: None };
    let r = (|| -> Result<_, String> {
        let pre = p.storage.read_prefix(&f.key, format::PREAMBLE_LEN).map_err(|e| e.message)?.ok_or("vanished")?;
        let pa = format::parse_preamble(&pre).map_err(|e| e.0)?;
        let b = p.storage.read_prefix(&f.key, format::PREAMBLE_LEN + pa.header_len).map_err(|e| e.message)?.ok_or("vanished")?;
        let (pa, h) = format::parse_header(&b).map_err(|e| e.0)?;
        if pa.total_len() != f.size {
            return Err(format!("truncated ({} of {} bytes)", f.size, pa.total_len()));
        }
        Ok((pa, h))
    })();
    match r {
        Ok((pa, h)) => {
            info.thumbnail_bytes = pa.thumb_len as u64;
            info.snapshot_bytes = pa.snapshot_len;
            info.header = Some(h);
        }
        Err(e) => info.error = Some(e),
    }
    info
}

/// Every save (newest first, then by name). Unreadable files are listed with `error`.
pub fn list_saves(app: &App) -> Result<Vec<SaveInfo>, ApiError> {
    let mut p = persist(app)?;
    p.ensure_ready()?;
    let files = p.storage.list("saves").map_err(storage_err)?;
    let mut out: Vec<SaveInfo> = files
        .iter()
        .filter_map(|f| {
            let name = f.key.strip_prefix("saves/")?.strip_suffix(".gvsave")?;
            Some(info_from(&p, f, name))
        })
        .collect();
    out.sort_by(|a, b| {
        let t = |i: &SaveInfo| i.header.as_ref().map_or(0, |h| h.unix_time);
        t(b).cmp(&t(a)).then_with(|| a.name.cmp(&b.name))
    });
    Ok(out)
}

/// One save's header (and optionally its thumbnail PNG).
pub fn save_info(app: &App, name: &str, with_thumbnail: bool) -> Result<(SaveInfo, Option<Vec<u8>>), ApiError> {
    validate_name(name)?;
    let mut p = persist(app)?;
    p.ensure_ready()?;
    let k = key(name);
    let f = p.storage.list("saves").map_err(storage_err)?.into_iter().find(|f| f.key == k).ok_or_else(|| not_found(&p, name))?;
    let info = info_from(&p, &f, name);
    let mut thumb = None;
    if with_thumbnail && info.thumbnail_bytes > 0 {
        let bytes = p.storage.read(&k).map_err(storage_err)?.unwrap_or_default();
        if let Ok(pa) = format::parse_preamble(&bytes) {
            let t0 = format::PREAMBLE_LEN + pa.header_len;
            thumb = bytes.get(t0..t0 + pa.thumb_len).map(<[u8]>::to_vec);
        }
    }
    Ok((info, thumb))
}

/// Delete a save. Returns whether it existed.
pub fn delete_save(app: &App, name: &str) -> Result<bool, ApiError> {
    validate_name(name)?;
    let mut p = persist(app)?;
    p.ensure_ready()?;
    let existed = p.storage.delete(&key(name)).map_err(storage_err)?;
    if existed {
        log::info!(target: "persist", "deleted save '{name}'");
    }
    Ok(existed)
}

// ------------------------------------------------------------------------------------ settings

const SETTINGS_KEY: &str = "settings.json";

fn load_settings(p: &mut Persist) -> Result<(), ApiError> {
    if p.settings.is_some() {
        return Ok(());
    }
    p.ensure_ready()?;
    let map = match p.storage.read(SETTINGS_KEY).map_err(storage_err)? {
        None => Map::new(),
        Some(b) => match serde_json::from_slice::<Value>(&b) {
            Ok(Value::Object(m)) => m,
            other => {
                let why = other.err().map_or_else(|| "not a JSON object".to_string(), |e| e.to_string());
                log::warn!(target: "persist", "settings.json is unreadable ({why}); keeping a copy as settings.json.bad and starting empty");
                let _ = p.storage.write("settings.json.bad", &b);
                Map::new()
            }
        },
    };
    p.settings = Some(map);
    Ok(())
}

fn split_key(key: &str) -> Result<Vec<&str>, ApiError> {
    let parts: Vec<&str> = key.split('.').collect();
    if key.is_empty() || parts.iter().any(|s| s.is_empty()) {
        return Err(ApiError::invalid(format!("bad settings key '{key}'")).hint("use dotted names like \"audio.master_volume\""));
    }
    Ok(parts)
}

/// All settings, or the value at a dotted key (`"audio.master_volume"`); `None` if unset.
pub fn get_setting(app: &App, key: Option<&str>) -> Result<Option<Value>, ApiError> {
    let mut p = persist(app)?;
    load_settings(&mut p)?;
    let root = Value::Object(p.settings.clone().unwrap_or_default());
    let Some(key) = key else { return Ok(Some(root)) };
    let mut cur = &root;
    for part in split_key(key)? {
        match cur.get(part) {
            Some(v) => cur = v,
            None => return Ok(None),
        }
    }
    Ok(Some(cur.clone()))
}

/// Set a dotted key (`null` removes it) and write `settings.json` (atomic).
pub fn set_setting(app: &App, key: &str, value: Value) -> Result<Value, ApiError> {
    let parts = split_key(key)?;
    let mut p = persist(app)?;
    load_settings(&mut p)?;
    let mut root = Value::Object(p.settings.clone().unwrap_or_default());
    let mut cur = &mut root;
    for part in &parts[..parts.len() - 1] {
        if !cur.get(*part).is_some_and(Value::is_object) {
            if value.is_null() {
                return Ok(Value::Null); // removing something that isn't there
            }
            cur[*part] = json!({});
        }
        cur = cur.get_mut(*part).expect("object");
    }
    let last = parts[parts.len() - 1];
    let old = cur.get(last).cloned().unwrap_or(Value::Null);
    if value.is_null() {
        if let Some(o) = cur.as_object_mut() {
            o.remove(last);
        }
    } else {
        cur[last] = value;
    }
    let text = serde_json::to_vec_pretty(&root).map_err(|e| ApiError::internal(e.to_string()))?;
    p.storage.write(SETTINGS_KEY, &text).map_err(storage_err)?;
    p.settings = root.as_object().cloned();
    Ok(old)
}

// ------------------------------------------------------------------------------------ frame

/// `persist.frame` (Frame stage, order 900): storage warnings, queued saves, autosave, flush.
pub fn frame(app: &mut App) {
    let (queued, autosave) = {
        let Some(mut p) = app.world.runtime_mut::<Persist>() else { return };
        for w in p.storage.take_warnings() {
            log::warn!(target: "persist", "{w}");
        }
        if !p.storage.ready() {
            return;
        }
        let queued = std::mem::take(&mut p.queued);
        let tick = app.world.tick;
        let every = p.autosave_every_ticks;
        let last = *p.last_autosave_tick.get_or_insert(tick);
        (queued, every > 0 && tick >= last + every)
    };
    for req in queued {
        let name = req.name.clone();
        if let Err(e) = write_save(app, req) {
            log::error!(target: "persist", "queued save '{name}' failed: {e}");
        }
    }
    if autosave {
        let tick = app.world.tick;
        match write_save(
            app,
            SaveRequest { name: "autosave".into(), label: format!("autosave at tick {tick}"), thumbnail: None, autosave: true },
        ) {
            Ok(_) => {}
            Err(e) => log::error!(target: "persist", "autosave failed: {e}"),
        }
        if let Some(mut p) = app.world.runtime_mut::<Persist>() {
            p.last_autosave_tick = Some(tick);
        }
    }
    if let Some(mut p) = app.world.runtime_mut::<Persist>()
        && let Err(e) = p.storage.flush()
    {
        log::warn!(target: "persist", "flush failed: {e}");
    }
}
