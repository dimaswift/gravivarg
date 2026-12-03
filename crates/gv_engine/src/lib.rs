//! # gv_engine — composition root
//!
//! **Status: stub** (builds the App; no run loops yet). To implement (docs/ARCHITECTURE.md §3,
//! §11): `EngineConfig` from CLI args/env; modes `windowed` (gv_platform + gv_gfx),
//! `headless` (Metal offscreen, screenshots work), `nogpu` (pure simulation, fastest; tests and
//! CI); the frame loop `control.pump → loading gate → app.update → render → audio`; input
//! mapping into the deterministic input resource; `input.*` API; scene loading on startup.
use gv_core::App;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub package_roots: Vec<PathBuf>,
    pub seed: u64,
}
impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig { package_roots: vec![PathBuf::from("packages")], seed: 0 }
    }
}

/// The App with every engine plugin, in dependency order. Games add their plugins after this.
pub fn build_app(cfg: &EngineConfig) -> App {
    let mut app = App::new();
    app.add_plugin(gv_assets::AssetsPlugin { roots: cfg.package_roots.clone() })
        .add_plugin(gv_persist::PersistPlugin::default())
        .add_plugin(gv_physics::PhysicsPlugin::default())
        .add_plugin(gv_script::ScriptPlugin::default())
        .add_plugin(gv_audio::AudioPlugin::default())
        .add_plugin(gv_render::RenderPlugin::default());
    app.seed(cfg.seed);
    app
}
