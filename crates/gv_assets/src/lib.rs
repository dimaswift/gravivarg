//! # gv_assets — packages (mods), VFS, async loading + streaming, asset cache, scenes
//!
//! Read `docs/systems/assets.md` first. In short:
//! - **Packages**: `<root>/<id>/package.toml` folders and `<root>/<id>.gvpk` archives
//!   ([`package`], [`gvpk`]). Deterministic dependency resolution and load order; disabled /
//!   failed packages are reported with hints (`assets.packages`).
//! - **VFS** ([`vfs`]): `"pkg:/path"` reads one package; `"/path"` resolves through the override
//!   stack (topmost package wins); `[overrides]` in package.toml redirect explicit paths.
//! - **Async IO** ([`io`]): native worker threads (read + decode off the main thread), a sync
//!   fallback on wasm (MEMFS / NODERAWFS), and an opt-in browser `fetch()` backend
//!   (`js/gv_io.js`). Completions are applied in [`Assets::poll`] once per frame.
//! - **Cache** ([`Assets`]): priorities, per-frame decode budget, cancellation, memory budget
//!   with LRU eviction of unpinned assets, generations, native hot reload.
//!   `Priority::Critical` + [`Assets::sim_pending`] = the loading gate (no ticks while > 0).
//! - **Decoders** ([`decode`]): `.gvmesh`, `.gvcol`, `.part.json`, `.glb` (SolidCraft), bytes.
//! - **Scenes** ([`scene`]): `*.scene.json` / `*.prefab.json`, `"@name"` references,
//!   `{{var}}` substitution; `scene.load|save|spawn|list`.
//! - **Bundles** ([`bundle`], docs/systems/bundles.md): a package archive that travels between
//!   engines as one untrusted file (`bundle.new|write|export|import|download`), mounted from
//!   memory under bundle rules (namespaced, size-limited, integrity-checked).
//!
//! ## CONTRACT (other crates build against this — extend, don't break)
//! - [`types`]: `AssetId`, `AssetPath`, `LoadState`, `Priority`, `Vertex`, `SubMesh`, `MeshData`,
//!   `Collider2D`, `PartDef`, `encode/decode_mesh`, `encode/decode_collider`.
//! - [`Assets`] (a *runtime* resource in `app.world`): `request`, `state`, `bytes`, `mesh`,
//!   `collider`, `insert_bytes`, `insert_mesh`, `insert_collider`, `generation`, `path_of`,
//!   `sim_pending`, `poll`.
//! - [`AssetsPlugin`]: inserts `Assets`, polls IO in the `Frame` stage.
//!
//! ## Engine integration
//! ```ignore
//! app.add_plugin(gv_assets::AssetsPlugin { roots: vec!["packages".into()] });
//! #[cfg(target_os = "emscripten")]   // browser: async fetch (link js/gv_io.js, see docs)
//! app.world.runtime_mut::<gv_assets::Assets>().unwrap().set_io_backend(gv_assets::io::web_fetch_backend(""));
//! // every frame, before deciding whether to tick:
//! gv_assets::pump(&mut app);
//! let gate_closed = gv_assets::sim_pending(&app) > 0;   // don't run ticks while true
//! ```
pub mod api;
pub mod bundle;
mod cache;
pub mod decode;
pub mod glb;
pub mod gvpk;
pub mod io;
pub mod package;
pub mod scene;
pub mod types;
pub mod version;
pub mod vfs;

pub use cache::{AssetError, AssetStats, Assets, AssetsConfig, EntryInfo};
pub use decode::{AssetData, DecodeKind};
pub use types::*;

use gv_core::{App, Plugin, Stage};
use std::path::PathBuf;

pub struct AssetsPlugin {
    /// Directories that contain package folders (`<root>/<id>/package.toml`) and `.gvpk`
    /// archives. Earlier = lower priority; mods dirs come after the base game.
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
        // An engine may pre-insert a configured `Assets` (custom backend/config); keep it.
        if !app.world.has_runtime::<Assets>() {
            app.world.insert_runtime(Assets::new(self.roots.clone()));
        }
        app.world.insert_runtime(GateWarned(false));
        app.add_system(Stage::Frame, "assets.poll", -1000, pump);
        app.add_system(Stage::PreTick, "assets.gate_check", i32::MIN, gate_check);
        // Mounting, critical asset loads and pending scene loads hold API ticks (sim.step).
        app.add_loading_gate("assets", sim_pending);
        api::register(app);
        bundle::api::register(app);
        scene::register(app);
    }
}

/// Poll IO, apply pending scene loads and update perf gauges. The `assets.poll` Frame system
/// calls it; engines whose loading gate skips `App::update` must call it themselves each frame.
pub fn pump(app: &mut App) {
    let Some(mut a) = app.world.runtime_mut::<Assets>() else { return };
    a.poll();
    drop(a);
    // Finished bundle downloads mount here, between ticks (docs/systems/bundles.md).
    bundle::api::install_downloads(app);
    let Some(a) = app.world.runtime::<Assets>() else { return };
    let s = a.stats();
    drop(a);
    scene::apply_pending(app);
    app.perf.gauge("assets.sim_pending", s.sim_pending as f64);
    app.perf.gauge("assets.in_flight", s.in_flight as f64);
    app.perf.gauge("assets.queued", s.queued as f64);
    app.perf.gauge("assets.bytes_cached", s.bytes_cached as f64);
    app.perf.gauge("assets.decode_ms", s.decode_ms_last_poll);
}

/// `Assets::sim_pending` of the app's cache (0 without the plugin), plus pending scene loads.
pub fn sim_pending(app: &App) -> usize {
    let a = app.world.runtime::<Assets>().map_or(0, |a| a.sim_pending());
    a + scene::pending_count(app)
}

struct GateWarned(bool);

/// Warn (once per episode) when ticks run while simulation-critical assets are still loading:
/// whatever reads them this tick sees them missing, which breaks determinism across platforms.
fn gate_check(app: &mut App) {
    let n = sim_pending(app);
    let mut warned = app.world.runtime_mut::<GateWarned>().expect("inserted by plugin");
    if n > 0 && !warned.0 {
        warned.0 = true;
        log::warn!(target: "assets", "tick {} runs while {n} critical asset(s)/scene load(s) are pending: the loading gate was bypassed (sim.step during loading?); results may differ from a gated run", app.world.tick);
    } else if n == 0 {
        warned.0 = false;
    }
}
