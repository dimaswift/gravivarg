//! # gv_persist — save games, settings, storage backends
//!
//! **Status: stub.** To implement (see docs/ARCHITECTURE.md §8 and docs/systems/persistence.md):
//! - Save file = header (magic `GVSAVE`, format version, engine version, package ids+versions,
//!   tick, state hash, wall-clock timestamp, optional PNG thumbnail, user label) + `App::snapshot()`
//!   bytes. Load validates header, warns on package mismatch (orphan columns keep mod data).
//! - Storage backends behind one trait: native = `$GV_DATA_DIR` or `.gravivarg/` (dev) /
//!   `~/Library/Application Support/gravivarg` (dist); web = IDBFS mount + `FS.syncfs` flush.
//!   Atomic writes (temp + rename), rotation for autosaves.
//! - API: `save.write {name, label?}`, `save.load {name}`, `save.list`, `save.delete {name}`,
//!   `save.info {name}`; settings: `settings.get/set` (non-simulation, JSON).
//!
//! CONTRACT: [`PersistPlugin`] (fields may be added).
#[derive(Default)]
pub struct PersistPlugin {
    /// Override the data directory (default: $GV_DATA_DIR or .gravivarg/ in dev).
    pub data_dir: Option<std::path::PathBuf>,
}
impl gv_core::Plugin for PersistPlugin {
    fn name(&self) -> &'static str {
        "persist"
    }
    fn build(&self, _app: &mut gv_core::App) {
        log::debug!(target: "persist", "PersistPlugin: stub (not implemented yet)");
    }
}
