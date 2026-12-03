//! # gv_assets — packages (mods), VFS, async loading + streaming, asset cache
//!
//! **Status: minimal working stub** (in-memory cache + synchronous native file reads). The full
//! system (package manifests + override stack, GVPK paks, async IO on native threads and
//! emscripten fetch with Range requests, priorities/streaming budgets, hot reload, GLB + collider
//! decoders, `assets.*` API) replaces the internals behind the same public surface.
//!
//! ## CONTRACT (other crates build against this — extend, don't break)
//! - [`types`]: `AssetId`, `AssetPath`, `LoadState`, `Priority`, `Vertex`, `SubMesh`, `MeshData`,
//!   `Collider2D`, `PartDef`.
//! - [`Assets`] (a *runtime* resource in `app.world`): `request`, `state`, `bytes`, `mesh`,
//!   `collider`, `insert_bytes`, `insert_mesh`, `insert_collider`, `generation`, `path_of`,
//!   `sim_pending`, `poll`.
//! - [`AssetsPlugin`]: inserts `Assets`, polls IO in the `Frame` stage.
//!
//! Package layout on disk: `<root>/<package-id>/package.toml` + files. Default root: `packages/`.
pub mod types;
pub use types::*;

use gv_core::{App, Plugin, Stage};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

pub struct AssetsPlugin {
    /// Directories that contain package folders (`<root>/<id>/package.toml`). Earlier = lower
    /// priority; mods dirs come after the base game.
    pub roots: Vec<PathBuf>,
}
impl Default for AssetsPlugin {
    fn default() -> Self {
        AssetsPlugin { roots: vec![PathBuf::from("packages")] }
    }
}
impl Plugin for AssetsPlugin {
    fn name(&self) -> &'static str {
        "assets"
    }
    fn build(&self, app: &mut App) {
        app.world.insert_runtime(Assets::new(self.roots.clone()));
        app.add_system(Stage::Frame, "assets.poll", -1000, |app| {
            if let Some(mut a) = app.world.runtime_mut::<Assets>() {
                a.poll();
            }
        });
    }
}

#[derive(Clone)]
pub enum AssetData {
    Bytes(Arc<[u8]>),
    Mesh(Arc<MeshData>),
    Collider(Arc<Collider2D>),
}

struct Entry {
    path: String,
    state: LoadState,
    data: Option<AssetData>,
    generation: u64,
    priority: Priority,
}

/// The asset cache. Lives in `app.world` as a runtime resource:
/// `app.world.runtime_mut::<gv_assets::Assets>()`.
pub struct Assets {
    roots: Vec<PathBuf>,
    entries: BTreeMap<AssetId, Entry>,
}

impl Assets {
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Assets { roots, entries: BTreeMap::new() }
    }

    /// Start loading (no-op if known). Returns the id immediately; check [`Assets::state`].
    pub fn request(&mut self, path: &str, priority: Priority) -> Result<AssetId, String> {
        let p = AssetPath::parse(path)?;
        let id = p.id();
        if self.entries.contains_key(&id) {
            return Ok(id);
        }
        // STUB: synchronous read from the first root that has `<root>/<package>/<path>`.
        let state_data = self
            .roots
            .iter()
            .map(|r| r.join(&p.package).join(p.path.trim_start_matches('/')))
            .find(|f| f.is_file())
            .ok_or_else(|| format!("asset '{p}' not found in roots {:?}", self.roots))
            .and_then(|f| std::fs::read(&f).map_err(|e| format!("read {}: {e}", f.display())));
        let (state, data) = match state_data {
            Ok(bytes) => (LoadState::Ready, Some(AssetData::Bytes(bytes.into()))),
            Err(e) => (LoadState::Failed(e), None),
        };
        self.entries.insert(id, Entry { path: p.to_string(), state, data, generation: 1, priority });
        Ok(id)
    }
    pub fn state(&self, id: AssetId) -> LoadState {
        self.entries.get(&id).map_or(LoadState::Unknown, |e| e.state.clone())
    }
    pub fn bytes(&self, id: AssetId) -> Option<Arc<[u8]>> {
        match self.entries.get(&id)?.data.as_ref()? {
            AssetData::Bytes(b) => Some(b.clone()),
            _ => None,
        }
    }
    pub fn mesh(&self, id: AssetId) -> Option<Arc<MeshData>> {
        match self.entries.get(&id)?.data.as_ref()? {
            AssetData::Mesh(m) => Some(m.clone()),
            _ => None,
        }
    }
    pub fn collider(&self, id: AssetId) -> Option<Arc<Collider2D>> {
        match self.entries.get(&id)?.data.as_ref()? {
            AssetData::Collider(c) => Some(c.clone()),
            _ => None,
        }
    }
    fn insert(&mut self, path: &str, data: AssetData) -> Result<AssetId, String> {
        let p = AssetPath::parse(path)?;
        let id = p.id();
        let generation = self.entries.get(&id).map_or(1, |e| e.generation + 1);
        self.entries
            .insert(id, Entry { path: p.to_string(), state: LoadState::Ready, data: Some(data), generation, priority: Priority::Normal });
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
    /// Increments whenever the asset's data is replaced (hot reload) so consumers re-upload.
    pub fn generation(&self, id: AssetId) -> u64 {
        self.entries.get(&id).map_or(0, |e| e.generation)
    }
    pub fn path_of(&self, id: AssetId) -> Option<&str> {
        self.entries.get(&id).map(|e| e.path.as_str())
    }
    /// Number of `Priority::Critical` assets still queued/loading. The engine must not tick while > 0.
    pub fn sim_pending(&self) -> usize {
        self.entries
            .values()
            .filter(|e| e.priority == Priority::Critical && matches!(e.state, LoadState::Queued | LoadState::Loading))
            .count()
    }
    /// Drive IO completions / hot reload. STUB: nothing to do (reads are synchronous).
    pub fn poll(&mut self) {}
}
