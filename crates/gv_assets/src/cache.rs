//! The asset cache ([`Assets`], a runtime resource): requests, priorities, IO scheduling,
//! decode budget, memory budget with LRU eviction, generations, hot reload, package mounting.
//!
//! Lifecycle of an entry: `request` → `Queued` (waits for mount / an IO slot, highest priority
//! first) → `Loading` (IO in flight, then decode) → `Ready` | `Failed(msg)`. Reloads keep the old
//! data visible (`Ready`) until the new version is decoded, then swap it and bump `generation`.
//! Evicted entries disappear (state `Unknown`); their generation counter survives.
use crate::{
    AssetId, AssetPath, LoadState, Priority,
    bundle::{BundleError, store::BundleStore, store::is_store_location},
    decode::{AssetData, DecodeKind, decode_guarded},
    io::{FileStamp, IoBackend, IoCompletion, IoError, IoId, IoPayload, IoRequest, RootListing, default_backend, inflate_read},
    types::{Collider2D, MeshData, PartDef},
    version::Version,
    vfs::{self, MountCache, Need, ReadKey, ResolveError, Resolved, Vfs},
};
use serde::Serialize;
use std::{
    cell::Cell,
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

/// Tunables. Change with [`Assets::configure`] (or `config_mut`) at any time.
#[derive(Clone, Debug, Serialize)]
pub struct AssetsConfig {
    /// Bytes of decoded asset data kept in memory before LRU eviction of unpinned assets.
    pub memory_budget: usize,
    /// Main-thread decode time per `poll` (ms). Critical assets ignore it; at least one decode
    /// always runs so loading makes progress.
    pub decode_budget_ms: f64,
    /// Max IO requests in flight (0 = backend default: 8 native, 6 web).
    pub max_in_flight: usize,
    /// Poll mtimes of loaded loose files and reload changed ones (native / sync backends).
    pub hot_reload: bool,
    /// Seconds between hot-reload mtime sweeps.
    pub hot_reload_interval_s: f64,
    /// After every mount, load every simulation-relevant file of the loaded packages
    /// ([`PRELOAD_SUFFIXES`]: scripts, colliders, parts, scenes, prefabs) as `Critical` and
    /// pinned: synchronously on sync backends (native, node), through the loading gate on the
    /// browser. A tick that first uses a package file then finds it in memory on every platform,
    /// whatever this process loaded before (cache warmth never changes results).
    pub preload: bool,
    /// Package id -> enabled, overriding each manifest's `enabled` default.
    pub packages: BTreeMap<String, bool>,
}

impl Default for AssetsConfig {
    fn default() -> Self {
        AssetsConfig {
            memory_budget: 256 << 20,
            decode_budget_ms: 4.0,
            max_in_flight: 0,
            hot_reload: cfg!(debug_assertions) && !cfg!(target_os = "emscripten"),
            hot_reload_interval_s: 0.5,
            preload: true,
            packages: BTreeMap::new(),
        }
    }
}

/// Package files the simulation reads inside ticks (`AssetsConfig::preload`): Luau sources,
/// cooked colliders, part definitions, scenes and prefabs. Small (≈ 70 KB for packages/core).
pub const PRELOAD_SUFFIXES: &[&str] = &[".lua", ".gvcol", ".part.json", ".scene.json", ".prefab.json"];

/// Is `path` a file [`AssetsConfig::preload`] loads at mount?
pub fn is_preloaded_kind(path: &str) -> bool {
    let l = path.to_ascii_lowercase();
    PRELOAD_SUFFIXES.iter().any(|s| l.ends_with(s))
}

/// Result of a synchronous resolve + read + decode ([`Assets::read_sync`]).
struct SyncRead {
    resolved: Option<Resolved>,
    stamp: Option<FileStamp>,
    result: Result<AssetData, AssetError>,
}

/// Error from [`Assets`] operations that agents see (mapped to `ApiError` by the API layer).
#[derive(Clone, Debug, PartialEq)]
pub struct AssetError {
    pub message: String,
    pub hint: String,
    pub similar: Vec<String>,
}
impl AssetError {
    pub fn new(message: impl Into<String>, hint: impl Into<String>) -> Self {
        AssetError { message: message.into(), hint: hint.into(), similar: vec![] }
    }
}
impl From<ResolveError> for AssetError {
    fn from(e: ResolveError) -> Self {
        AssetError { message: e.message, hint: e.hint, similar: e.similar }
    }
}
impl std::fmt::Display for AssetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)?;
        if !self.hint.is_empty() {
            write!(f, " (hint: {})", self.hint)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct Entry {
    pub path: String,
    pub req: AssetPath,
    pub kind: DecodeKind,
    pub state: LoadState,
    pub data: Option<AssetData>,
    pub size: usize,
    pub priority: Priority,
    pub pinned: bool,
    /// Inserted from memory (procedural/test data): never read from disk, evicted or reloaded.
    pub memory: bool,
    pub resolved: Option<Resolved>,
    pub io: Option<IoId>,
    pub reloading: bool,
    /// Last error (also kept when a reload failed and the previous version stays).
    pub error: Option<String>,
    pub hint: Option<String>,
    pub similar: Vec<String>,
    pub stamp: Option<FileStamp>,
    pub last_used: Cell<u64>,
    pub seq: u64,
    pub started: f64,
    pub load_ms: Option<f64>,
    pub loads: u32,
}

/// Public view of an entry (`assets.info`, `assets.list`).
#[derive(Clone, Debug, Serialize)]
pub struct EntryInfo {
    pub path: String,
    pub id: String,
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub generation: u64,
    pub priority: Priority,
    pub pinned: bool,
    pub in_memory: bool,
    pub reloading: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<&'static str>,
    pub bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_ms: Option<f64>,
    pub loads: u32,
}

pub(crate) fn state_str(s: &LoadState) -> &'static str {
    match s {
        LoadState::Unknown => "unknown",
        LoadState::Queued => "queued",
        LoadState::Loading => "loading",
        LoadState::Ready => "ready",
        LoadState::Failed(_) => "failed",
    }
}

/// Counters for `assets.stats` / perf gauges.
#[derive(Clone, Debug, Default, Serialize)]
pub struct AssetStats {
    pub backend: &'static str,
    pub mounted: bool,
    pub packages_loaded: usize,
    pub entries: usize,
    pub queued: usize,
    pub loading: usize,
    pub ready: usize,
    pub failed: usize,
    pub in_flight: usize,
    pub decode_queue: usize,
    pub sim_pending: usize,
    pub bytes_cached: usize,
    pub memory_budget: usize,
    pub pinned: usize,
    pub loads_completed: u64,
    pub load_failures: u64,
    pub bytes_read_total: u64,
    pub evictions: u64,
    pub hot_reloads: u64,
    pub decodes_main_thread: u64,
    pub decode_ms_last_poll: f64,
    pub decode_ms_total: f64,
    pub avg_load_ms: f64,
    pub max_load_ms: f64,
    pub polls: u64,
}

struct MountState {
    cache: MountCache,
    /// IO id -> what it fetches (`None` key root = index.json of that root).
    pending: BTreeMap<IoId, MountRead>,
}
enum MountRead {
    Index(String),
    Read(ReadKey),
}

struct Decode {
    id: AssetId,
    io: IoId,
    bytes: Vec<u8>,
    stamp: Option<FileStamp>,
}

/// The asset cache. Lives in `app.world` as a runtime resource:
/// `app.world.runtime_mut::<gv_assets::Assets>()`.
pub struct Assets {
    roots: Vec<String>,
    pub(crate) io: Box<dyn IoBackend>,
    config: AssetsConfig,
    pub(crate) vfs: Vfs,
    mount: Option<MountState>,
    /// Listings and reads of the last complete mount of the roots: the bundle store remounts
    /// from them without IO (`remount_store`), so an import mounts at once in the browser too.
    last_scan: Option<MountCache>,
    /// Imported bundles, drafts and downloads (docs/systems/bundles.md).
    pub(crate) store: BundleStore,
    pub(crate) entries: BTreeMap<AssetId, Entry>,
    generations: BTreeMap<AssetId, u64>,
    queue: BTreeSet<(Reverse<Priority>, u64, AssetId)>,
    inflight: BTreeMap<IoId, AssetId>,
    decodes: Vec<Decode>,
    next_io: IoId,
    next_seq: u64,
    clock: Cell<u64>,
    /// `clock` at the previous eviction pass: entries used after it are in use (not evicted).
    evict_mark: u64,
    /// The in-use set alone exceeds the memory budget (warned once until it fits again).
    over_budget_warned: bool,
    stats: AssetStats,
    last_hot_check: f64,
    engine: Version,
    /// Completed mounts so far ([`Assets::mount_generation`]).
    mount_generation: u64,
}

fn now() -> f64 {
    gv_core::perf::now()
}

impl Assets {
    /// Cache over package `roots` with the platform's default IO backend. Native mounting is
    /// synchronous (packages are available on return); on the web it completes in `poll`.
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Self::with_backend(roots, default_backend(), AssetsConfig::default())
    }

    pub fn with_backend(roots: Vec<PathBuf>, io: Box<dyn IoBackend>, config: AssetsConfig) -> Self {
        let roots: Vec<String> = roots.iter().map(|r| r.to_string_lossy().replace('\\', "/")).collect();
        let mut a = Assets {
            roots,
            io,
            config,
            vfs: Vfs::default(),
            mount: None,
            last_scan: None,
            store: BundleStore::default(),
            entries: BTreeMap::new(),
            generations: BTreeMap::new(),
            queue: BTreeSet::new(),
            inflight: BTreeMap::new(),
            decodes: Vec::new(),
            next_io: 1,
            next_seq: 0,
            clock: Cell::new(0),
            evict_mark: 0,
            over_budget_warned: false,
            stats: AssetStats::default(),
            last_hot_check: now(),
            engine: Version::parse(gv_core::ENGINE_VERSION).unwrap_or(Version::new(0, 0, 0)),
            mount_generation: 0,
        };
        a.remount();
        a
    }

    // ------------------------------------------------------------------ configuration

    pub fn config(&self) -> &AssetsConfig {
        &self.config
    }
    /// Replace the configuration. Package enable flags take effect via a remount.
    pub fn configure(&mut self, c: AssetsConfig) {
        let remount = c.packages != self.config.packages;
        self.config = c;
        if remount {
            self.remount();
        }
    }
    /// Swap the IO backend (e.g. `gv_assets::io::web_fetch_backend("")` in the browser build).
    /// In-flight loads are re-queued and packages are re-mounted through the new backend.
    pub fn set_io_backend(&mut self, io: Box<dyn IoBackend>) {
        for (_, aid) in std::mem::take(&mut self.inflight) {
            if let Some(e) = self.entries.get_mut(&aid) {
                e.io = None;
                if e.state == LoadState::Loading {
                    e.state = LoadState::Queued;
                }
                self.queue.insert((Reverse(e.priority), e.seq, aid));
            }
        }
        self.decodes.clear();
        self.io = io;
        self.remount();
    }
    pub fn backend_name(&self) -> &'static str {
        self.io.name()
    }
    pub fn roots(&self) -> &[String] {
        &self.roots
    }
    pub fn set_roots(&mut self, roots: Vec<PathBuf>) {
        self.roots = roots.iter().map(|r| r.to_string_lossy().replace('\\', "/")).collect();
        self.remount();
    }

    // ------------------------------------------------------------------ packages

    /// True once packages are mounted (always true natively after `new`).
    pub fn is_mounted(&self) -> bool {
        self.mount.is_none()
    }
    pub fn vfs(&self) -> &Vfs {
        &self.vfs
    }
    /// How many mounts have completed: it changes whenever the mounted packages or their file
    /// lists may have (start, `remount`, a package enabled or disabled, a bundle imported or
    /// removed), and never in between. What is derived from the set of package files (a game's
    /// catalog read from a folder of every package) compares it to know when to read again.
    pub fn mount_generation(&self) -> u64 {
        self.mount_generation
    }
    /// `(id, version)` of loaded packages, load order (save headers).
    pub fn package_versions(&self) -> Vec<(String, String)> {
        self.vfs.package_versions()
    }
    /// Enable/disable a package (overrides its manifest default) and remount.
    pub fn set_package_enabled(&mut self, id: &str, enabled: bool) -> Result<(), AssetError> {
        if !self.vfs.statuses.iter().any(|s| s.id == id) {
            let ids: Vec<&str> = self.vfs.statuses.iter().map(|s| s.id.as_str()).collect();
            return Err(AssetError {
                message: format!("unknown package '{id}'"),
                hint: "assets.packages lists discovered packages".into(),
                similar: gv_core::registry::similar(id, ids.into_iter()),
            });
        }
        self.config.packages.insert(id.to_string(), enabled);
        self.remount();
        Ok(())
    }
    /// Scene to load at startup: `[scenes] start` of the topmost package that sets it,
    /// as a package-qualified path.
    pub fn start_scene(&self) -> Option<String> {
        // Bundles never pick the start scene (docs/systems/bundles.md).
        self.vfs.mounts.iter().rev().filter(|m| !m.is_bundle()).find_map(|m| {
            let s = m.manifest.scenes.start.as_ref()?;
            Some(format!("{}:{}", m.id, crate::package::rel_path(s).ok()?))
        })
    }
    /// `[scripts] main` of every loaded package in load order: `(package, "pkg:/path")`.
    pub fn main_scripts(&self) -> Vec<(String, String)> {
        self.vfs
            .mounts
            .iter()
            .filter_map(|m| {
                let s = m.manifest.scripts.main.as_ref()?;
                Some((m.id.clone(), format!("{}:{}", m.id, crate::package::rel_path(s).ok()?)))
            })
            .collect()
    }

    /// Re-scan the package roots (picks up new/removed packages and files, enable flags).
    /// Loaded assets whose resolution changed are reloaded; ones that no longer resolve fail.
    pub fn remount(&mut self) {
        self.mount = Some(MountState { cache: MountCache::default(), pending: BTreeMap::new() });
        self.advance_mount();
    }

    /// Remount after the bundle store changed. Sync backends rescan the roots (files written
    /// since the last mount stay visible); async ones (the browser) reuse the last listings and
    /// reads, so the bundle is mounted when this returns on every platform. While a full mount
    /// is running it picks the store up when it completes.
    pub(crate) fn remount_store(&mut self) {
        if self.mount.is_some() {
            return;
        }
        if self.io.is_sync() || self.last_scan.is_none() {
            self.remount();
            return;
        }
        let cache = self.last_scan.take().expect("checked");
        let (mut needs, mut root_errors) = (Vec::new(), Vec::new());
        match vfs::scan(&self.roots, &cache, &mut needs, &mut root_errors) {
            Some(mut scanned) => {
                scanned.extend(self.store.scanned());
                self.vfs = vfs::build(&self.roots, scanned, &self.config.packages, &self.engine, root_errors);
                self.last_scan = Some(cache);
                self.after_mount();
            }
            None => self.remount(),
        }
    }

    fn advance_mount(&mut self) {
        loop {
            let Some(ms) = self.mount.as_mut() else { return };
            let mut needs = Vec::new();
            let mut root_errors = Vec::new();
            if let Some(mut scanned) = vfs::scan(&self.roots, &ms.cache, &mut needs, &mut root_errors) {
                scanned.extend(self.store.scanned());
                let vfs = vfs::build(&self.roots, scanned, &self.config.packages, &self.engine, root_errors);
                let ms = self.mount.take().expect("mounting");
                self.last_scan = Some(ms.cache);
                self.vfs = vfs;
                self.after_mount();
                return;
            }
            let mut progressed = false;
            let sync = self.io.is_sync();
            for need in needs {
                let ms = self.mount.as_mut().expect("mounting");
                match need {
                    Need::List(root) => {
                        if sync {
                            let l = self.io.list_root(&root).unwrap_or_else(|| Err("backend cannot list".into()));
                            ms.cache.lists.insert(root, l);
                            progressed = true;
                        } else if !ms.pending.values().any(|p| matches!(p, MountRead::Index(r) if *r == root)) {
                            let id = self.next_io;
                            self.next_io += 1;
                            let location = if root.is_empty() {
                                "index.json".to_string()
                            } else {
                                format!("{}/index.json", root.trim_end_matches('/'))
                            };
                            ms.pending.insert(id, MountRead::Index(root));
                            self.io.submit(id, IoRequest { location, range: None, decode: None, expect_hash: None, inflate: None });
                        }
                    }
                    Need::Read(key) => {
                        if sync {
                            let r = self.io.read_now(&key.location, key.range).map_err(|e| e.to_string());
                            ms.cache.reads.insert(key, r);
                            progressed = true;
                        } else if !ms.pending.values().any(|p| matches!(p, MountRead::Read(k) if *k == key)) {
                            let id = self.next_io;
                            self.next_io += 1;
                            let req = IoRequest {
                                location: key.location.clone(),
                                range: key.range,
                                decode: None,
                                expect_hash: None,
                                inflate: None,
                            };
                            ms.pending.insert(id, MountRead::Read(key));
                            self.io.submit(id, req);
                        }
                    }
                }
            }
            if !progressed {
                return;
            }
        }
    }

    fn mount_completion(&mut self, c: IoCompletion) {
        let Some(ms) = self.mount.as_mut() else { return };
        let Some(what) = ms.pending.remove(&c.id) else { return };
        let bytes = match c.result {
            Ok(IoPayload::Raw(b)) => Ok(b),
            Ok(IoPayload::Decoded(_)) => Err("unexpected decoded payload".to_string()),
            Err(e) => Err(e.to_string()),
        };
        match what {
            MountRead::Index(root) => {
                let l = bytes
                    .map_err(|e| format!("package root '{root}': cannot read index.json ({e}); the web build needs <root>/index.json (gv_assets::io::build_root_index)"))
                    .and_then(|b| RootListing::from_index_json(&b));
                ms.cache.lists.insert(root, l);
            }
            MountRead::Read(key) => {
                ms.cache.reads.insert(key, bytes);
            }
        }
        if ms.pending.is_empty() {
            self.advance_mount();
        }
    }

    fn after_mount(&mut self) {
        self.mount_generation += 1;
        let loaded = self.vfs.mounts.len();
        log::info!(target: "assets", "mounted {loaded} package(s) via {}: {}", self.io.name(),
            self.vfs.mounts.iter().map(|m| format!("{}@{}", m.id, m.version())).collect::<Vec<_>>().join(", "));
        let sync = self.io.is_sync();
        // Critical entries to (re)load synchronously below (sync backends).
        let mut load_sync: Vec<AssetId> = Vec::new();
        // Re-resolve what we have.
        let ids: Vec<AssetId> = self.entries.keys().copied().collect();
        for id in ids {
            let e = self.entries.get_mut(&id).expect("listed");
            if e.memory {
                continue;
            }
            match self.vfs.resolve(&e.req) {
                Ok(r) => {
                    let changed = match &e.resolved {
                        Some(old) => old.location != r.location || old.range != r.range || old.hash != r.hash,
                        None => true,
                    };
                    let moved = e.resolved.is_some() && changed;
                    if moved && let Some(io) = e.io.take() {
                        // A load or reload is in flight against the old provider: its bytes must
                        // not land. Cancel it and read again from the new resolution.
                        log::info!(target: "assets", "'{}' now resolves to {} (packages changed); restarting its load", e.path, r.canonical);
                        if self.inflight.remove(&io).is_some() {
                            self.io.cancel(io);
                        }
                        self.decodes.retain(|d| d.io != io);
                        if e.state == LoadState::Loading {
                            e.state = LoadState::Queued;
                        }
                        self.queue.insert((Reverse(e.priority), e.seq, id));
                    } else if e.state == LoadState::Ready && changed && !e.reloading {
                        log::info!(target: "assets", "'{}' now resolves to {} (packages changed); reloading", e.path, r.canonical);
                        if (sync || is_store_location(&r.location)) && e.priority == Priority::Critical {
                            load_sync.push(id);
                        } else {
                            Self::start_reload_entry(&mut self.queue, e);
                        }
                    } else if matches!(e.state, LoadState::Failed(_)) && changed {
                        // A failed load is retried when the packages change what it resolves to
                        // (a mod providing a missing file), never on a plain re-request.
                        log::info!(target: "assets", "'{}' now resolves to {} (packages changed); retrying the failed load", e.path, r.canonical);
                        if (sync || is_store_location(&r.location)) && e.priority == Priority::Critical {
                            load_sync.push(id);
                        } else {
                            e.state = LoadState::Queued;
                            e.started = now();
                            self.queue.insert((Reverse(e.priority), e.seq, id));
                        }
                    }
                }
                Err(err) => {
                    // Whatever is in flight reads a file that no longer resolves: drop it.
                    if let Some(io) = e.io.take() {
                        if self.inflight.remove(&io).is_some() {
                            self.io.cancel(io);
                        }
                        self.decodes.retain(|d| d.io != io);
                        if e.state == LoadState::Loading {
                            // First load: re-queue; pump_queue fails it with the resolve error.
                            e.state = LoadState::Queued;
                            self.queue.insert((Reverse(e.priority), e.seq, id));
                        }
                    }
                    if e.reloading {
                        e.reloading = false;
                        self.queue.remove(&(Reverse(e.priority), e.seq, id));
                    }
                    if matches!(e.state, LoadState::Ready) {
                        log::warn!(target: "assets", "'{}' no longer resolves after remount: {}", e.path, err.message);
                        e.state = LoadState::Failed(err.message.clone());
                        e.data = None;
                        e.size = 0;
                        e.error = Some(err.message);
                        e.hint = Some(err.hint);
                        e.resolved = None;
                    }
                }
            }
        }
        for id in load_sync {
            self.load_entry_sync(id);
        }
        if self.config.preload {
            self.preload_packages();
        }
        self.pump_queue();
    }

    /// [`AssetsConfig::preload`]: every simulation-relevant file of the loaded packages becomes
    /// a pinned `Critical` entry. Sync backends (native, node) load it right here, recording
    /// failures (a corrupt collider is `Failed` from the start, it never holds the gate); the
    /// browser requests it, and the loading gate holds ticks until it is ready or failed.
    fn preload_packages(&mut self) {
        let t0 = now();
        let files: Vec<(String, bool)> = self
            .vfs
            .mounts
            .iter()
            .flat_map(|m| m.files.keys().filter(|p| is_preloaded_kind(p)).map(move |p| (format!("{}:{p}", m.id), m.is_bundle())))
            .collect();
        let io_sync = self.io.is_sync();
        let (mut failed, mut bytes) = (0, 0usize);
        for (path, from_store) in &files {
            // Bundle store files are in memory: synchronous on every backend.
            let sync = io_sync || *from_store;
            let Ok(p) = AssetPath::parse(path) else { continue };
            let Ok(id) = self.checked_id(&p) else {
                failed += 1;
                continue;
            };
            match self.entries.get_mut(&id) {
                Some(e) => {
                    if e.memory {
                        continue;
                    }
                    if e.priority < Priority::Critical {
                        self.queue.remove(&(Reverse(e.priority), e.seq, id));
                        e.priority = Priority::Critical;
                        if e.state == LoadState::Queued || (e.reloading && e.io.is_none()) {
                            self.queue.insert((Reverse(e.priority), e.seq, id));
                        }
                    }
                    e.pinned = true;
                    // Loads already started elsewhere finish now on sync backends.
                    if sync && (matches!(e.state, LoadState::Queued | LoadState::Loading) || e.reloading) {
                        self.load_entry_sync(id);
                    }
                }
                None if sync => {
                    self.ensure_entry(&p, Priority::Critical);
                    self.load_entry_sync(id);
                }
                None => {
                    let _ = self.request(path, Priority::Critical);
                }
            }
            match self.state(id) {
                LoadState::Failed(_) => failed += 1,
                LoadState::Ready => bytes += self.entries.get(&id).map_or(0, |e| e.size),
                _ => {}
            }
        }
        if io_sync {
            log::info!(target: "assets", "preloaded {} simulation file(s) ({} KiB decoded, {failed} failed) in {:.1} ms",
                files.len(), bytes / 1024, (now() - t0) * 1000.0);
        } else {
            log::info!(target: "assets", "preloading {} simulation file(s) (the loading gate holds ticks until they arrive)", files.len());
        }
    }

    /// Resolve, read and decode `p` synchronously (sync backends only).
    fn read_sync(&mut self, p: &AssetPath) -> SyncRead {
        let r = match self.resolve_fresh(p) {
            Ok(r) => r,
            Err(e) => return SyncRead { resolved: None, stamp: None, result: Err(e) },
        };
        if let Some(read) = self.store_read(&r.location, r.range, r.hash, r.inflate) {
            let result =
                read.map_err(|e| AssetError::new(e.to_string(), "bundle.info shows the bundle; import it again")).and_then(|bytes| {
                    decode_guarded(DecodeKind::for_path(&p.path), bytes)
                        .map_err(|e| AssetError::new(format!("{p}: {e}"), "fix the file (bundle.write replaces a draft's file)"))
                });
            return SyncRead { resolved: Some(r), stamp: None, result };
        }
        let stamp = if r.range.is_none() { self.io.stamp(&r.location) } else { None };
        let bytes = match self.io.read_now(&r.location, r.range) {
            Ok(b) => b,
            Err(e) => {
                let err = AssetError::new(e.to_string(), "check the file exists and is readable; assets.reload {path} retries");
                return SyncRead { resolved: Some(r), stamp, result: Err(err) };
            }
        };
        if let Some(h) = r.hash
            && gv_core::snapshot::fnv1a(&bytes) != h
        {
            let err = AssetError::new(format!("hash mismatch reading {}", r.location), "re-pack the archive");
            return SyncRead { resolved: Some(r), stamp, result: Err(err) };
        }
        self.stats.bytes_read_total += bytes.len() as u64;
        let bytes = match inflate_read(&r.location, bytes, r.inflate) {
            Ok(b) => b,
            Err(e) => return SyncRead { resolved: Some(r), stamp, result: Err(AssetError::new(e.to_string(), "re-pack the archive")) },
        };
        let result = decode_guarded(DecodeKind::for_path(&p.path), bytes)
            .map_err(|e| AssetError::new(format!("{p}: {e}"), "fix the file; assets.info shows details, assets.reload {path} retries"));
        SyncRead { resolved: Some(r), stamp, result }
    }

    /// Create the entry for `p` (state `Queued`, in the queue) without starting IO. With
    /// [`AssetsConfig::preload`], simulation files ([`is_preloaded_kind`]) are always `Critical`
    /// whoever asks first (e.g. `load_now` for a stack path), so their reloads are gated too.
    /// `p`'s id, refused when an entry of another path holds it (a 64-bit FNV-1a collision): the
    /// cache never serves one path's bytes for another. A bundle could otherwise name a file so
    /// that it collides with a root asset and is served in its place.
    fn checked_id(&self, p: &AssetPath) -> Result<AssetId, String> {
        let id = p.id();
        match self.entries.get(&id) {
            Some(e) if e.req != *p => {
                Err(format!("'{p}' and '{}' have the same asset id ({:016x}); the cache keeps the first, so '{p}' is refused", e.req, id.0))
            }
            _ => Ok(id),
        }
    }

    fn ensure_entry(&mut self, p: &AssetPath, priority: Priority) -> AssetId {
        let id = p.id();
        if self.entries.contains_key(&id) {
            return id;
        }
        let priority = if self.config.preload && is_preloaded_kind(&p.path) { Priority::Critical } else { priority };
        let seq = self.next_seq;
        self.next_seq += 1;
        let clock = self.tick_clock();
        self.entries.insert(
            id,
            Entry {
                path: p.to_string(),
                req: p.clone(),
                kind: DecodeKind::for_path(&p.path),
                state: LoadState::Queued,
                data: None,
                size: 0,
                priority,
                pinned: priority == Priority::Critical,
                memory: false,
                resolved: None,
                io: None,
                reloading: false,
                error: None,
                hint: None,
                similar: vec![],
                stamp: None,
                last_used: Cell::new(clock),
                seq,
                started: now(),
                load_ms: None,
                loads: 0,
            },
        );
        self.queue.insert((Reverse(priority), seq, id));
        id
    }

    /// Load an existing (non-memory) entry synchronously and record the outcome like an IO
    /// completion: `Ready`, or `Failed` with the reason (a failed reload keeps the old data).
    fn load_entry_sync(&mut self, id: AssetId) {
        let Some(e) = self.entries.get(&id) else { return };
        if e.memory {
            return;
        }
        let req = e.req.clone();
        let read = self.read_sync(&req);
        let e = self.entries.get_mut(&id).expect("checked");
        if let Some(io) = e.io.take() {
            self.inflight.remove(&io);
            self.io.cancel(io);
        }
        self.queue.remove(&(Reverse(e.priority), e.seq, id));
        self.decodes.retain(|d| d.id != id);
        if e.state == LoadState::Ready {
            e.reloading = true;
        } else if !e.reloading {
            e.state = LoadState::Loading;
        }
        e.started = now();
        if read.resolved.is_some() {
            e.resolved = read.resolved;
        }
        match read.result {
            Ok(data) => self.finish(id, Ok(data), read.stamp),
            Err(err) => {
                e.hint = Some(err.hint);
                e.similar = err.similar;
                self.finish(id, Err(err.message), read.stamp);
            }
        }
    }

    /// Does the IO backend have synchronous helpers (native thread pool, node)? Then package
    /// files load at mount and `load_now` works; the browser's fetch backend has none.
    pub fn has_sync_io(&self) -> bool {
        self.io.is_sync()
    }

    // ------------------------------------------------------------------ requests

    /// Start loading (no-op if known; raises priority). Returns the id immediately; check
    /// [`Assets::state`]. `Err` only for malformed paths.
    ///
    /// A `Failed` entry stays failed: requesting it again (every frame, by a prefetcher) neither
    /// re-reads the file nor logs again. It is retried by [`Assets::reload`] (`assets.reload`),
    /// the hot-reload sweep or `assets.reload {}` when its file changed, a remount that changes
    /// what it resolves to, or an insert.
    ///
    /// A new stack path (`"/x"`) whose provider's package-qualified entry is ready (e.g.
    /// preloaded) starts ready with the same data, so it never waits for IO.
    pub fn request(&mut self, path: &str, priority: Priority) -> Result<AssetId, String> {
        let p = AssetPath::parse(path)?;
        let id = self.checked_id(&p)?;
        let clock = self.tick_clock();
        match self.entries.get_mut(&id) {
            Some(e) => {
                if priority > e.priority {
                    self.queue.remove(&(Reverse(e.priority), e.seq, id));
                    e.priority = priority;
                    if priority == Priority::Critical {
                        e.pinned = true;
                    }
                    if e.state == LoadState::Queued || (e.reloading && e.io.is_none()) {
                        self.queue.insert((Reverse(priority), e.seq, id));
                    }
                }
                e.last_used.set(clock);
            }
            None => {
                self.ensure_entry(&p, priority);
                self.alias_ready(id);
            }
        }
        self.pump_queue();
        Ok(id)
    }

    /// A just-created entry whose path resolves to a ready (or failed), file-backed entry under
    /// another key (stack path vs package-qualified path) takes over its outcome instead of
    /// reading the same file again (and logging the same failure twice).
    fn alias_ready(&mut self, id: AssetId) {
        let Some(e) = self.entries.get(&id) else { return };
        let Ok(r) = self.vfs.resolve(&e.req) else { return };
        let Ok(cid) = self.checked_id(&r.canonical) else { return };
        if cid == id {
            return;
        }
        let Some(c) = self.entries.get(&cid) else { return };
        let same_file = c.resolved.as_ref().is_some_and(|cr| cr.location == r.location && cr.range == r.range && cr.hash == r.hash);
        let failed = matches!(c.state, LoadState::Failed(_));
        if !(c.state == LoadState::Ready || failed) || c.memory || c.reloading || !same_file {
            return;
        }
        let (state, data, size, stamp) = (c.state.clone(), c.data.clone(), c.size, c.stamp);
        let (error, hint, similar) = (c.error.clone(), c.hint.clone(), c.similar.clone());
        if !failed {
            self.bump_generation(id);
        }
        let e = self.entries.get_mut(&id).expect("checked");
        self.queue.remove(&(Reverse(e.priority), e.seq, id));
        e.state = state;
        e.data = data;
        e.size = size;
        e.stamp = stamp;
        e.error = error;
        e.hint = hint;
        e.similar = similar;
        e.resolved = Some(r);
        if !failed {
            e.load_ms = Some(0.0);
            e.loads += 1;
        }
    }

    fn tick_clock(&self) -> u64 {
        let c = self.clock.get() + 1;
        self.clock.set(c);
        c
    }

    /// Forget an asset: cancel its pending load or drop its cached data. Returns whether it existed.
    pub fn cancel(&mut self, id: AssetId) -> bool {
        let Some(e) = self.entries.remove(&id) else { return false };
        self.queue.remove(&(Reverse(e.priority), e.seq, id));
        if let Some(io) = e.io {
            self.inflight.remove(&io);
            self.io.cancel(io);
        }
        self.decodes.retain(|d| d.id != id);
        true
    }

    /// Pin (never evicted) or unpin an asset. `Critical` assets are pinned automatically.
    pub fn pin(&mut self, id: AssetId, pinned: bool) -> bool {
        self.entries.get_mut(&id).map(|e| e.pinned = pinned).is_some()
    }

    /// Reload one asset from its source (keeps the current data until the new one is ready).
    pub fn reload(&mut self, id: AssetId) -> Result<(), AssetError> {
        let e =
            self.entries.get_mut(&id).ok_or_else(|| AssetError::new(format!("asset {id:?} is not loaded"), "assets.request it first"))?;
        if e.memory {
            return Err(AssetError::new(format!("'{}' was inserted from memory and has no file to reload", e.path), "insert it again"));
        }
        let now_sync = self.io.is_sync() && e.priority == Priority::Critical;
        match e.state {
            LoadState::Ready | LoadState::Failed(_) if now_sync => {
                self.load_entry_sync(id);
                return Ok(());
            }
            LoadState::Ready => Self::start_reload_entry(&mut self.queue, e),
            LoadState::Failed(_) => {
                e.state = LoadState::Queued;
                self.queue.insert((Reverse(e.priority), e.seq, id));
            }
            _ => {}
        }
        self.pump_queue();
        Ok(())
    }

    /// Re-scan packages and reload every loaded asset whose file changed (or all with `force`).
    /// Returns the number of reloads started.
    pub fn reload_all(&mut self, force: bool) -> usize {
        self.remount();
        let mut n = 0;
        let sync = self.io.is_sync();
        let mut load_sync: Vec<AssetId> = Vec::new();
        let ids: Vec<AssetId> = self.entries.keys().copied().collect();
        for id in ids {
            let e = self.entries.get_mut(&id).expect("listed");
            if !e.memory && matches!(e.state, LoadState::Failed(_)) {
                // Failed loads are retried when forced, when the path resolves differently (or at
                // all) now, or when the file changed since it failed.
                let retry = force
                    || match self.vfs.resolve(&e.req) {
                        Err(_) => false,
                        Ok(r) => {
                            e.resolved.as_ref().is_none_or(|o| o.location != r.location || o.range != r.range || o.hash != r.hash)
                                || (r.range.is_none() && sync && self.io.stamp(&r.location) != e.stamp)
                        }
                    };
                if retry {
                    if sync && e.priority == Priority::Critical {
                        load_sync.push(id); // simulation files: now, between ticks
                    } else {
                        e.state = LoadState::Queued;
                        e.started = now();
                        self.queue.insert((Reverse(e.priority), e.seq, id));
                    }
                    n += 1;
                }
                continue;
            }
            if e.memory || e.state != LoadState::Ready || e.reloading {
                if e.reloading {
                    n += 1;
                }
                continue;
            }
            let changed = match (&e.resolved, self.io.is_sync()) {
                (Some(r), true) if r.range.is_none() => self.io.stamp(&r.location) != e.stamp,
                _ => false,
            };
            if force || changed {
                if sync && e.priority == Priority::Critical {
                    load_sync.push(id); // simulation files: now, between ticks
                } else {
                    Self::start_reload_entry(&mut self.queue, e);
                }
                n += 1;
            }
        }
        for id in load_sync {
            self.load_entry_sync(id);
        }
        self.pump_queue();
        n
    }

    fn start_reload_entry(queue: &mut BTreeSet<(Reverse<Priority>, u64, AssetId)>, e: &mut Entry) {
        e.reloading = true;
        queue.insert((Reverse(e.priority), e.seq, e.req.id()));
    }

    /// Resolve and read an asset synchronously (control plane, tools, tests). Uses the cache when
    /// ready. Fails on async-only backends (browser): use `request` + the loading gate there.
    pub fn load_now(&mut self, path: &str) -> Result<AssetId, AssetError> {
        let p = AssetPath::parse(path)
            .map_err(|e| AssetError::new(e, "paths look like 'core:/scenes/a.scene.json' or '/scenes/a.scene.json'"))?;
        let id = self.checked_id(&p).map_err(|e| AssetError::new(e, "rename one of the two files"))?;
        if self.entries.get(&id).is_some_and(|e| e.state == LoadState::Ready) {
            return Ok(id);
        }
        let in_store = self.vfs.resolve(&p).is_ok_and(|r| is_store_location(&r.location));
        if !self.io.is_sync() && !in_store {
            return Err(AssetError::new(
                format!("cannot load '{path}' synchronously with the '{}' IO backend", self.io.name()),
                "request it (assets.request {priority: critical}) and wait for the loading gate",
            ));
        }
        if !self.is_mounted() {
            return Err(AssetError::new("packages are still mounting", "call again after the next frame"));
        }
        let read = self.read_sync(&p);
        let data = read.result?;
        let (r, stamp) = (read.resolved.expect("read ok"), read.stamp);
        // Make sure an entry exists, then finish it like an IO completion.
        self.ensure_entry(&p, Priority::Normal);
        let e = self.entries.get_mut(&id).expect("just created");
        if let Some(io) = e.io.take() {
            self.inflight.remove(&io);
            self.io.cancel(io);
        }
        self.queue.remove(&(Reverse(e.priority), e.seq, id));
        e.resolved = Some(r);
        e.state = LoadState::Loading;
        self.finish(id, Ok(data), stamp);
        Ok(id)
    }

    /// Control plane, sync backends: re-read `path` now if its loose file changed on disk since
    /// it was loaded (also the package-qualified entry it resolves to). Works with hot reload
    /// off (release native, wasm/node), so an agent's edit is seen by the next `scene.load`,
    /// `assets.request {wait}` or `script.reload`. A broken edit keeps the previous data and
    /// records the error, like hot reload. Never call it inside a tick (file timing is not
    /// deterministic). Returns how many entries were re-read.
    pub fn refresh_if_changed(&mut self, path: &str) -> usize {
        let Ok(p) = AssetPath::parse(path) else { return 0 };
        let mut ids = vec![p.id()];
        if let Ok(r) = self.vfs.resolve(&p)
            && r.canonical.id() != p.id()
        {
            ids.push(r.canonical.id());
        }
        ids.into_iter().filter(|&id| self.reread_if_changed(id)).count()
    }

    fn reread_if_changed(&mut self, id: AssetId) -> bool {
        let Some(e) = self.entries.get(&id) else { return false };
        if !self.io.is_sync() || e.memory || e.state != LoadState::Ready {
            return false;
        }
        let Some(r) = e.resolved.clone() else { return false };
        if r.range.is_some() {
            return false;
        }
        let stamp = self.io.stamp(&r.location);
        if stamp.is_none() || stamp == e.stamp {
            return false;
        }
        let kind = e.kind;
        log::info!(target: "assets", "{} changed on disk; re-reading", e.path);
        let result = match self.io.read_now(&r.location, None) {
            Ok(bytes) => {
                self.stats.bytes_read_total += bytes.len() as u64;
                decode_guarded(kind, bytes)
            }
            Err(err) => Err(err.to_string()),
        };
        let e = self.entries.get_mut(&id).expect("checked");
        if let Some(io) = e.io.take()
            && self.inflight.remove(&io).is_some()
        {
            self.io.cancel(io);
        }
        self.queue.remove(&(Reverse(e.priority), e.seq, id));
        self.decodes.retain(|d| d.id != id);
        e.reloading = true;
        e.started = now();
        self.finish(id, result, stamp);
        true
    }

    /// Resolve through the VFS. On sync backends, a loose file created after mounting is picked
    /// up (added to its package's file table) so agents can write a file and load it at once.
    /// Only files the mount walk would list qualify: no hidden ('.') segment, no symlink on the
    /// way (it could point outside the package folder), a regular file at the end.
    pub fn resolve_fresh(&mut self, p: &AssetPath) -> Result<Resolved, AssetError> {
        match self.vfs.resolve(p) {
            Ok(r) => Ok(r),
            Err(e) => {
                if self.io.is_sync() && crate::io::visible_rel_path(&p.path) {
                    let candidates: Vec<usize> = if p.package.is_empty() {
                        (0..self.vfs.mounts.len()).rev().collect()
                    } else {
                        self.vfs.mount_index(&p.package).into_iter().collect()
                    };
                    for mi in candidates {
                        let m = &self.vfs.mounts[mi];
                        if let vfs::MountSource::Dir { path } = &m.source
                            && let Some(st) = crate::io::fs_plain_file(path, &p.path)
                        {
                            self.vfs.mounts[mi].files.insert(p.path.clone(), vfs::FileEntry { size: st.size, stamp: Some(st), pak: None });
                            return self.vfs.resolve(p).map_err(Into::into);
                        }
                    }
                }
                Err(e.into())
            }
        }
    }

    // ------------------------------------------------------------------ in-memory assets

    fn insert(&mut self, path: &str, data: AssetData) -> Result<AssetId, String> {
        let p = AssetPath::parse(path)?;
        let id = self.checked_id(&p)?;
        if let Some(old) = self.entries.get(&id) {
            self.queue.remove(&(Reverse(old.priority), old.seq, id));
            if let Some(io) = old.io {
                self.inflight.remove(&io);
                self.io.cancel(io);
            }
        }
        self.decodes.retain(|d| d.id != id);
        let generation = self.bump_generation(id);
        let size = data.approx_bytes();
        let seq = self.next_seq;
        self.next_seq += 1;
        self.entries.insert(
            id,
            Entry {
                path: p.to_string(),
                kind: DecodeKind::for_path(&p.path),
                req: p,
                state: LoadState::Ready,
                data: Some(data),
                size,
                priority: Priority::Normal,
                pinned: true,
                memory: true,
                resolved: None,
                io: None,
                reloading: false,
                error: None,
                hint: None,
                similar: vec![],
                stamp: None,
                last_used: Cell::new(self.tick_clock()),
                seq,
                started: now(),
                load_ms: Some(0.0),
                loads: generation as u32,
            },
        );
        Ok(id)
    }
    /// Register in-memory data (procedural assets, tests). Replacing bumps `generation`.
    pub fn insert_bytes(&mut self, path: &str, bytes: Vec<u8>) -> Result<AssetId, String> {
        self.insert(path, AssetData::Bytes(bytes.into()))
    }
    pub fn insert_mesh(&mut self, path: &str, mesh: MeshData) -> Result<AssetId, String> {
        mesh.validate()?;
        self.insert(path, AssetData::Mesh(Arc::new(mesh)))
    }
    pub fn insert_collider(&mut self, path: &str, c: Collider2D) -> Result<AssetId, String> {
        self.insert(path, AssetData::Collider(Arc::new(c)))
    }
    pub fn insert_part(&mut self, path: &str, p: PartDef) -> Result<AssetId, String> {
        self.insert(path, AssetData::Part(Arc::new(p)))
    }

    fn bump_generation(&mut self, id: AssetId) -> u64 {
        let g = self.generations.entry(id).or_insert(0);
        *g += 1;
        *g
    }

    // ------------------------------------------------------------------ queries

    pub fn state(&self, id: AssetId) -> LoadState {
        self.entries.get(&id).map_or(LoadState::Unknown, |e| e.state.clone())
    }
    fn touch(&self, e: &Entry) {
        e.last_used.set(self.tick_clock());
    }
    /// Decoded data of a ready asset (any kind).
    pub fn data(&self, id: AssetId) -> Option<AssetData> {
        let e = self.entries.get(&id)?;
        self.touch(e);
        e.data.clone()
    }
    pub fn bytes(&self, id: AssetId) -> Option<Arc<[u8]>> {
        match self.data(id)? {
            AssetData::Bytes(b) => Some(b),
            _ => None,
        }
    }
    pub fn mesh(&self, id: AssetId) -> Option<Arc<MeshData>> {
        match self.data(id)? {
            AssetData::Mesh(m) => Some(m),
            _ => None,
        }
    }
    pub fn collider(&self, id: AssetId) -> Option<Arc<Collider2D>> {
        match self.data(id)? {
            AssetData::Collider(c) => Some(c),
            _ => None,
        }
    }
    pub fn part(&self, id: AssetId) -> Option<Arc<PartDef>> {
        match self.data(id)? {
            AssetData::Part(p) => Some(p),
            _ => None,
        }
    }
    /// Increments whenever the asset's data is replaced (hot reload) so consumers re-upload.
    /// 0 = never loaded. Survives eviction.
    pub fn generation(&self, id: AssetId) -> u64 {
        self.generations.get(&id).copied().unwrap_or(0)
    }
    pub fn path_of(&self, id: AssetId) -> Option<&str> {
        self.entries.get(&id).map(|e| e.path.as_str())
    }
    /// Bytes of a ready asset by path, also trying the path's resolved (package-qualified) form.
    /// Never does IO (safe inside ticks).
    pub fn ready_bytes(&self, path: &str) -> Option<Arc<[u8]>> {
        let p = AssetPath::parse(path).ok()?;
        if let Some(b) = self.bytes(p.id()) {
            return Some(b);
        }
        let r = self.vfs.resolve(&p).ok()?;
        self.bytes(r.canonical.id())
    }
    /// Number of `Priority::Critical` assets still queued/loading/reloading, plus 1 while packages
    /// are mounting, plus bundle downloads not installed yet. The engine must not tick while > 0
    /// (the loading gate).
    pub fn sim_pending(&self) -> usize {
        let mounting = usize::from(self.mount.is_some());
        mounting
            + self.store.downloads.pending()
            + self
                .entries
                .values()
                .filter(|e| e.priority == Priority::Critical && (matches!(e.state, LoadState::Queued | LoadState::Loading) || e.reloading))
                .count()
    }
    /// Anything queued, in flight or waiting for decode?
    pub fn is_idle(&self) -> bool {
        self.mount.is_none() && self.queue.is_empty() && self.inflight.is_empty() && self.decodes.is_empty()
    }

    pub fn info(&self, id: AssetId) -> Option<EntryInfo> {
        let e = self.entries.get(&id)?;
        Some(EntryInfo {
            path: e.path.clone(),
            id: format!("{:016x}", id.0),
            state: state_str(&e.state),
            error: e.error.clone(),
            generation: self.generation(id),
            priority: e.priority,
            pinned: e.pinned,
            in_memory: e.memory,
            reloading: e.reloading,
            kind: e.data.as_ref().map(AssetData::kind),
            bytes: e.size,
            resolved: e.resolved.as_ref().map(|r| r.canonical.to_string()),
            load_ms: e.load_ms,
            loads: e.loads,
        })
    }
    pub(crate) fn entry(&self, id: AssetId) -> Option<&Entry> {
        self.entries.get(&id)
    }
    /// Every cache entry, sorted by path.
    pub fn entries(&self) -> Vec<EntryInfo> {
        let mut v: Vec<EntryInfo> = self.entries.keys().filter_map(|id| self.info(*id)).collect();
        v.sort_by(|a, b| a.path.cmp(&b.path));
        v
    }

    pub fn stats(&self) -> AssetStats {
        let mut s = self.stats.clone();
        s.backend = self.io.name();
        s.mounted = self.is_mounted();
        s.packages_loaded = self.vfs.mounts.len();
        s.entries = self.entries.len();
        s.queued = self.entries.values().filter(|e| e.state == LoadState::Queued).count();
        s.loading = self.entries.values().filter(|e| e.state == LoadState::Loading).count();
        s.ready = self.entries.values().filter(|e| e.state == LoadState::Ready).count();
        s.failed = self.entries.values().filter(|e| matches!(e.state, LoadState::Failed(_))).count();
        s.in_flight = self.inflight.len();
        s.decode_queue = self.decodes.len();
        s.sim_pending = self.sim_pending();
        s.bytes_cached = self.bytes_cached();
        s.memory_budget = self.config.memory_budget;
        s.pinned = self.entries.values().filter(|e| e.pinned).count();
        s
    }
    pub fn bytes_cached(&self) -> usize {
        self.entries.values().filter(|e| e.data.is_some()).map(|e| e.size).sum()
    }

    // ------------------------------------------------------------------ the frame pump

    /// Drive IO completions, decoding (budgeted), new submissions, hot reload and eviction.
    /// Called once per frame by the `assets.poll` system (Frame stage) and by `gv_assets::pump`.
    pub fn poll(&mut self) {
        self.stats.polls += 1;
        self.store.downloads.poll();
        let mut done = Vec::new();
        self.io.poll(&mut done);
        for c in done {
            if self.mount.as_ref().is_some_and(|m| m.pending.contains_key(&c.id)) {
                self.mount_completion(c);
                continue;
            }
            self.asset_completion(c);
        }
        self.run_decodes();
        self.pump_queue();
        self.hot_reload_check();
        self.evict();
    }

    fn asset_completion(&mut self, c: IoCompletion) {
        let Some(aid) = self.inflight.remove(&c.id) else { return };
        let Some(e) = self.entries.get_mut(&aid) else { return };
        if e.io != Some(c.id) {
            return; // stale (cancelled / superseded)
        }
        self.stats.bytes_read_total += c.bytes_read as u64;
        match c.result {
            Err(IoError::Cancelled) => {}
            Err(err) => {
                e.io = None;
                let hint = match &err {
                    IoError::NotFound(_) => "the file disappeared since mounting; assets.reload {} rescans packages",
                    _ => "check the file / server; assets.info shows the resolved location",
                };
                e.hint = Some(hint.into());
                self.finish(aid, Err(err.to_string()), c.stamp);
            }
            Ok(IoPayload::Decoded(r)) => {
                e.io = None;
                self.finish(aid, r, c.stamp);
            }
            Ok(IoPayload::Raw(bytes)) => {
                if e.kind == DecodeKind::Bytes {
                    e.io = None;
                    self.finish(aid, Ok(AssetData::Bytes(bytes.into())), c.stamp);
                } else {
                    self.decodes.push(Decode { id: aid, io: c.id, bytes, stamp: c.stamp });
                }
            }
        }
    }

    fn run_decodes(&mut self) {
        if self.decodes.is_empty() {
            self.stats.decode_ms_last_poll = 0.0;
            return;
        }
        let entries = &self.entries;
        self.decodes
            .sort_by_key(|d| entries.get(&d.id).map(|e| (Reverse(e.priority), e.seq)).unwrap_or((Reverse(Priority::Low), u64::MAX)));
        let t0 = now();
        let mut spent = 0.0;
        let mut ran = 0;
        let mut rest = Vec::new();
        for d in std::mem::take(&mut self.decodes) {
            let Some(e) = self.entries.get(&d.id) else { continue };
            if e.io != Some(d.io) {
                continue;
            }
            let critical = e.priority == Priority::Critical;
            if ran > 0 && !critical && spent >= self.config.decode_budget_ms {
                rest.push(d);
                continue;
            }
            let kind = e.kind;
            let t = now();
            let r = decode_guarded(kind, d.bytes);
            spent += (now() - t) * 1000.0;
            ran += 1;
            self.stats.decodes_main_thread += 1;
            if let Some(e) = self.entries.get_mut(&d.id) {
                e.io = None;
            }
            self.finish(d.id, r, d.stamp);
        }
        self.decodes = rest;
        self.stats.decode_ms_last_poll = (now() - t0) * 1000.0;
        self.stats.decode_ms_total += self.stats.decode_ms_last_poll;
    }

    fn finish(&mut self, id: AssetId, r: Result<AssetData, String>, stamp: Option<FileStamp>) {
        let generation = match &r {
            Ok(_) => self.bump_generation(id),
            Err(_) => self.generation(id),
        };
        let clock = self.tick_clock();
        let Some(e) = self.entries.get_mut(&id) else { return };
        let ms = (now() - e.started) * 1000.0;
        match r {
            Ok(data) => {
                if e.reloading {
                    self.stats.hot_reloads += 1;
                    log::info!(target: "assets", "reloaded {} (generation {generation})", e.path);
                }
                e.size = data.approx_bytes();
                e.data = Some(data);
                e.state = LoadState::Ready;
                e.error = None;
                e.hint = None;
                e.similar.clear();
                e.stamp = stamp.or(e.resolved.as_ref().and_then(|r| r.stamp));
                e.load_ms = Some(ms);
                e.loads += 1;
                e.last_used.set(clock);
                self.stats.loads_completed += 1;
                self.stats.max_load_ms = self.stats.max_load_ms.max(ms);
                let n = self.stats.loads_completed as f64;
                self.stats.avg_load_ms += (ms - self.stats.avg_load_ms) / n;
            }
            Err(msg) => {
                self.stats.load_failures += 1;
                if e.reloading && e.data.is_some() {
                    log::warn!(target: "assets", "reload of {} failed: {msg}; keeping the previous version", e.path);
                    e.error = Some(msg);
                    e.stamp = stamp.or(e.stamp); // don't retry the same broken file every sweep
                } else {
                    log::warn!(target: "assets", "failed to load {}: {msg}", e.path);
                    e.state = LoadState::Failed(msg.clone());
                    e.error = Some(msg);
                    e.data = None;
                    e.size = 0;
                    // Remember which version failed: hot reload and `assets.reload {}` retry
                    // once the file changes.
                    e.stamp = stamp.or(e.resolved.as_ref().and_then(|r| r.stamp));
                    if e.hint.is_none() {
                        e.hint = Some(format!(
                            "fix the file, then assets.reload {{\"path\": \"{}\"}} (hot reload and assets.reload {{}} also retry it once the file changes)",
                            e.path
                        ));
                    }
                }
            }
        }
        e.reloading = false;
    }

    fn pump_queue(&mut self) {
        if self.mount.is_some() {
            return;
        }
        let max = if self.config.max_in_flight == 0 { self.io.default_max_in_flight() } else { self.config.max_in_flight };
        while self.inflight.len() < max {
            let Some(first) = self.queue.pop_first() else { break };
            let id = first.2;
            let Some(e) = self.entries.get(&id) else { continue };
            if e.io.is_some() || !(e.state == LoadState::Queued || e.reloading) {
                continue;
            }
            let req = e.req.clone();
            let resolved = self.resolve_fresh(&req);
            let e = self.entries.get_mut(&id).expect("exists");
            match resolved {
                Err(err) => {
                    e.similar = err.similar.clone();
                    e.hint = Some(err.hint.clone());
                    self.finish(id, Err(err.message), None);
                }
                // The bundle store is memory: read and decode right here, on every backend.
                Ok(r) if is_store_location(&r.location) => {
                    if !e.reloading {
                        e.state = LoadState::Loading;
                    }
                    e.started = now();
                    let kind = e.kind;
                    e.resolved = Some(r.clone());
                    let result = match self.store_read(&r.location, r.range, r.hash, r.inflate) {
                        Some(Ok(bytes)) => {
                            self.stats.bytes_read_total += bytes.len() as u64;
                            decode_guarded(kind, bytes)
                        }
                        Some(Err(e)) => Err(e.to_string()),
                        None => Err(format!("{} is not in the bundle store", r.location)),
                    };
                    self.finish(id, result, None);
                }
                Ok(r) => {
                    let io = self.next_io;
                    self.next_io += 1;
                    let off_thread = self.io.decodes_off_thread() && e.kind != DecodeKind::Bytes;
                    let ioreq = IoRequest {
                        location: r.location.clone(),
                        range: r.range,
                        decode: off_thread.then_some(e.kind),
                        expect_hash: r.hash,
                        inflate: r.inflate,
                    };
                    if !e.reloading {
                        e.state = LoadState::Loading;
                    }
                    e.started = now();
                    e.io = Some(io);
                    e.resolved = Some(r);
                    self.inflight.insert(io, id);
                    self.io.submit(io, ioreq);
                }
            }
        }
    }

    fn hot_reload_check(&mut self) {
        if !self.config.hot_reload || !self.io.is_sync() {
            return;
        }
        let t = now();
        if t - self.last_hot_check < self.config.hot_reload_interval_s {
            return;
        }
        self.last_hot_check = t;
        self.hot_reload_sweep();
    }

    /// Check mtimes of loaded loose files now; start reloads of changed ones. Returns how many.
    pub fn hot_reload_sweep(&mut self) -> usize {
        if !self.io.is_sync() {
            return 0;
        }
        let mut n = 0;
        let mut load_sync: Vec<AssetId> = Vec::new();
        for (id, e) in self.entries.iter_mut() {
            let failed = matches!(e.state, LoadState::Failed(_));
            if e.memory || e.reloading || !(e.state == LoadState::Ready || failed) {
                continue;
            }
            let Some(r) = &e.resolved else { continue };
            if r.range.is_some() {
                continue;
            }
            let cur = self.io.stamp(&r.location);
            if cur.is_some() && cur != e.stamp {
                log::info!(target: "assets", "hot reload: {} changed on disk", e.path);
                e.stamp = cur;
                if e.priority == Priority::Critical {
                    // simulation files reload right here, between ticks (poll runs in Frame)
                    load_sync.push(*id);
                } else if failed {
                    // a failed load is retried once its file changes
                    e.state = LoadState::Queued;
                    e.started = now();
                    self.queue.insert((Reverse(e.priority), e.seq, *id));
                } else {
                    Self::start_reload_entry(&mut self.queue, e);
                }
                n += 1;
            }
        }
        for id in load_sync {
            self.load_entry_sync(id);
        }
        if n > 0 {
            self.pump_queue();
        }
        n
    }

    /// LRU eviction down to `memory_budget`. Entries used (requested, read or finished loading)
    /// since the previous pass are in use and never evicted: a consumer touching more data than
    /// the budget every frame would otherwise reload it forever (and an asset larger than the
    /// budget would vanish in the poll that loaded it).
    fn evict(&mut self) {
        let mark = self.evict_mark;
        self.evict_mark = self.clock.get();
        let mut used = self.bytes_cached();
        if used <= self.config.memory_budget {
            self.over_budget_warned = false;
            return;
        }
        let mut cands: Vec<(u64, AssetId, usize)> = self
            .entries
            .iter()
            .filter(|(_, e)| {
                e.state == LoadState::Ready
                    && !e.pinned
                    && !e.memory
                    && !e.reloading
                    && e.priority != Priority::Critical
                    && e.last_used.get() <= mark
            })
            .map(|(id, e)| (e.last_used.get(), *id, e.size))
            .collect();
        cands.sort();
        for (_, id, size) in cands {
            if used <= self.config.memory_budget {
                break;
            }
            if let Some(e) = self.entries.remove(&id) {
                log::debug!(target: "assets", "evicted {} ({size} bytes, LRU)", e.path);
                used -= size;
                self.stats.evictions += 1;
            }
        }
        if used > self.config.memory_budget && !self.over_budget_warned {
            self.over_budget_warned = true;
            log::warn!(target: "assets",
                "memory budget exceeded by assets in use (pinned, critical or used since the last frame): {used} > {} bytes; raise AssetsConfig::memory_budget",
                self.config.memory_budget);
        }
    }

    /// Poll until nothing is pending or `timeout_s` passes (tools/tests; native and sync
    /// backends). Returns true when idle. Never use inside the frame loop.
    pub fn block_until_idle(&mut self, timeout_s: f64) -> bool {
        let t0 = now();
        loop {
            self.poll();
            if self.is_idle() {
                return true;
            }
            if now() - t0 > timeout_s {
                return false;
            }
            #[cfg(not(target_os = "emscripten"))]
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
    }

    /// Write a loose file into a mounted package folder (dev tools: `scene.save`). Native/sync
    /// backends only; archives are read-only. Atomic (temp file + rename). Updates the file
    /// table and the cache entry (generation bump) for the package-qualified path.
    pub fn write_file(&mut self, path: &str, bytes: &[u8]) -> Result<String, AssetError> {
        let p = AssetPath::parse(path).map_err(|e| AssetError::new(e, "use 'pkg:/dir/file'"))?;
        if p.package.is_empty() {
            return Err(AssetError::new(
                format!("'{path}' has no package"),
                "write to a package-qualified path, e.g. 'core:/scenes/x.scene.json'",
            ));
        }
        if let Some(m) = self.vfs.mount(&p.package)
            && let vfs::MountSource::Bundle { id, draft } = &m.source
        {
            if !*draft {
                return Err(AssetError::new(
                    format!("bundle '{id}' was imported and is read-only"),
                    "write into a draft (bundle.new) or a folder package",
                ));
            }
            let id = id.clone();
            self.write_draft(&id, &p.path, Some(bytes.to_vec())).map_err(|e: BundleError| AssetError::new(e.message, e.hint))?;
            return Ok(format!("{}{id}{}", crate::bundle::STORE_SCHEME, p.path));
        }
        if !self.io.is_sync() {
            return Err(AssetError::new(
                format!("cannot write files with the '{}' IO backend", self.io.name()),
                "use dry_run to get the content, run natively, or write into a draft bundle (bundle.new)",
            ));
        }
        let mi = self
            .vfs
            .mount_index(&p.package)
            .ok_or_else(|| AssetError::new(format!("package '{}' is not loaded", p.package), "assets.packages lists loaded packages"))?;
        let dir = match &self.vfs.mounts[mi].source {
            vfs::MountSource::Dir { path } => path.clone(),
            vfs::MountSource::Archive { path } => {
                return Err(AssetError::new(
                    format!("package '{}' is an archive ({path}) and read-only", p.package),
                    "save into a folder package",
                ));
            }
            vfs::MountSource::Bundle { .. } => unreachable!("handled above"),
        };
        let loc = format!("{dir}{}", p.path);
        // Stay inside the package folder: no hidden segments, never through a symlinked folder
        // (checked before and after creating the missing folders).
        let outside = |e: String| {
            AssetError::new(
                format!("cannot write '{path}': {e}"),
                "write to a plain (non-hidden, non-symlinked) path inside the package folder",
            )
        };
        crate::io::fs_check_write_target(&dir, &p.path).map_err(outside)?;
        let target = std::path::Path::new(&loc);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| AssetError::new(format!("create {}: {e}", parent.display()), "check permissions"))?;
        }
        crate::io::fs_check_write_target(&dir, &p.path).map_err(outside)?;
        let tmp = format!("{loc}.tmp-{}", std::process::id());
        let write_tmp = || -> std::io::Result<()> {
            use std::io::Write;
            // A stale temp file (or a link planted at its name) is removed, never written
            // through: create_new refuses anything that exists.
            let _ = std::fs::remove_file(&tmp);
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            f.write_all(bytes)
        };
        if let Err(e) = write_tmp() {
            let _ = std::fs::remove_file(&tmp);
            return Err(AssetError::new(format!("write {tmp}: {e}"), "check permissions / disk space"));
        }
        std::fs::rename(&tmp, &loc).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            AssetError::new(format!("rename {tmp} -> {loc}: {e}"), "check permissions")
        })?;
        let stamp = self.io.stamp(&loc);
        self.vfs.mounts[mi].files.insert(p.path.clone(), vfs::FileEntry { size: bytes.len() as u64, stamp, pak: None });
        // Refresh cached copies (pkg-qualified form, and the stack form if this package provides
        // it) right away, so a following read sees the new content (generation bump).
        for key in [p.to_string(), p.path.clone()] {
            let Ok(ap) = AssetPath::parse(&key) else { continue };
            let Ok(id) = self.checked_id(&ap) else { continue };
            let Some(e) = self.entries.get(&id) else { continue };
            if e.memory || e.state != LoadState::Ready {
                continue;
            }
            let kind = e.kind;
            let Ok(r) = self.vfs.resolve(&ap) else { continue };
            if r.canonical.to_string() != p.to_string() {
                continue;
            }
            let e = self.entries.get_mut(&id).expect("checked");
            if let Some(io) = e.io.take() {
                self.inflight.remove(&io);
                self.io.cancel(io);
            }
            e.resolved = Some(r);
            e.reloading = true;
            self.finish(id, decode_guarded(kind, bytes.to_vec()), stamp);
        }
        Ok(loc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review: entries are keyed by a 64-bit FNV-1a hash of the path and a hit never compared the
    /// path, so a crafted bundle file name whose hash equals a root asset's was served for it.
    /// A real collision costs ~2^32 work; the test moves an entry under another path's id.
    #[test]
    fn a_path_whose_id_another_path_holds_is_refused() {
        let mut a = Assets::new(vec![]);
        let ours = AssetPath::parse("evil:/x.json").unwrap();
        let theirs = AssetPath::parse("core:/meshes/gear.gvmesh").unwrap();
        a.insert_bytes("evil:/x.json", b"{}".to_vec()).unwrap();
        let e = a.entries.remove(&ours.id()).unwrap();
        a.entries.insert(theirs.id(), e);
        for r in [a.request("core:/meshes/gear.gvmesh", Priority::Normal), a.insert_bytes("core:/meshes/gear.gvmesh", vec![1])] {
            let err = r.unwrap_err();
            assert!(err.contains("same asset id") && err.contains("evil:/x.json"), "{err}");
        }
        assert!(a.load_now("core:/meshes/gear.gvmesh").unwrap_err().message.contains("same asset id"));
        assert!(a.request("evil:/y.json", Priority::Normal).is_ok(), "other paths are not affected");
    }
}
