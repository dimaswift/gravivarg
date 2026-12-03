//! # gv_engine — composition root
//!
//! Builds the App with every engine plugin ([`build_app`]) and drives it ([`run`]) in one of
//! three modes (docs/ARCHITECTURE.md §11, docs/systems/engine.md):
//! - `windowed`: gv_platform window (sokol_app) + gv_gfx rendering + audio device; native & web.
//! - `headless`: no window; offscreen GPU rendering when available (screenshots), else no GPU.
//! - `nogpu`: pure simulation. With `--ticks=N` runs as fast as possible and exits.
//!
//! Frame loop ([`Engine::frame`]):
//! ```text
//! control.pump → startup/scene → loading gate (Assets::sim_pending) → app.update(real_dt)
//!   (fast mode: ≤64 ticks + Frame) → exit checks → render (windowed/headless)
//! ```
//! Input is deterministic ([`input`]): platform events and `input.*` calls are queued and folded
//! into the serialized `input.State` resource at the start of each tick (PreTick -1000).
//!
//! CONTRACT: [`EngineConfig`] (`package_roots`, `seed`, …; `Default`), [`build_app`], [`run`].
pub mod config;
pub mod engine;
pub mod input;

pub use config::{AudioMode, ConfigError, EngineConfig, RunMode, usage};
pub use engine::{Engine, EngineCtl, EnginePlugin, Step, exit, run};
pub use input::{InputPlugin, InputState};

use gv_core::App;

/// The App with every engine plugin, in dependency order. Games add their plugins after this.
pub fn build_app(cfg: &EngineConfig) -> App {
    let mut app = App::new();
    app.add_plugin(gv_assets::AssetsPlugin { roots: cfg.package_roots.clone() })
        .add_plugin(gv_persist::PersistPlugin::default())
        .add_plugin(InputPlugin)
        .add_plugin(gv_physics::PhysicsPlugin::default())
        .add_plugin(gv_script::ScriptPlugin::default())
        .add_plugin(gv_audio::AudioPlugin::default())
        .add_plugin(gv_render::RenderPlugin::default())
        .add_plugin(EnginePlugin { mode: cfg.mode, fast: cfg.fast(), ticks_target: cfg.ticks, args: cfg.args.clone() });
    app.seed(cfg.seed);
    app
}
