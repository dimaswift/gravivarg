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
//! into the serialized `input.State` resource at the start of each tick (PreTick -1000); the
//! mouse world position is the z = 0 point under the cursor through the active `render.Camera`
//! ([`view`]).
//! The UI (gv_ui) sees every platform event first; the game does not see what it takes
//! ([`ui_input`]).
//!
//! CONTRACT: [`EngineConfig`] (`package_roots`, `seed`, …; `Default`), [`build_app`], [`run`].
pub mod config;
mod debug_overlay;
pub mod engine;
pub mod input;
pub mod players;
pub mod ui_input;
pub mod view;

pub use config::{AudioMode, ConfigError, EngineConfig, RunMode, usage};
pub use engine::{Engine, EngineCtl, EnginePlugin, Step, exit, run};
pub use input::{InputPlugin, InputState};
pub use players::{PlayerAction, PlayerChange, PlayerInput, Players};

use gv_core::App;

/// The App with every engine plugin, in dependency order. Games add their plugins after this.
pub fn build_app(cfg: &EngineConfig) -> App {
    let mut app = App::new();
    #[cfg(target_os = "emscripten")]
    if !gv_platform::web::is_node() {
        // Browser: packages are fetched over HTTP relative to the page (<root>/index.json, then
        // the files; written by `cargo xtask web`). Installed before AssetsPlugin so the first
        // mount already uses it. Node keeps the default sync std::fs backend over the NODEFS
        // mount of the host working directory (same files and results as native).
        app.world.insert_runtime(gv_assets::Assets::with_backend(
            cfg.package_roots.clone(),
            gv_assets::io::web_fetch_backend(""),
            gv_assets::AssetsConfig::default(),
        ));
    }
    app.add_plugin(gv_assets::AssetsPlugin { roots: cfg.package_roots.clone() });
    // wasm: bundle downloads through js/gv_bundle.js (linked by web_link_args.rs).
    gv_assets::bundle::net::enable_web_downloads();
    if let Some(mut a) = app.world.runtime_mut::<gv_assets::Assets>() {
        let mut c = a.config().clone();
        c.hot_reload = cfg.hot_reload();
        a.configure(c);
    }
    app.add_plugin(gv_persist::PersistPlugin::default())
        .add_plugin(InputPlugin)
        .add_plugin(gv_physics::PhysicsPlugin::default())
        .add_plugin(gv_script::ScriptPlugin::default())
        .add_plugin(gv_audio::AudioPlugin::default())
        .add_plugin(gv_render::RenderPlugin::default())
        // drawn wherever there may be a GPU; `nogpu` keeps ui.tree / ui.act (agents)
        .add_plugin(gv_ui::UiPlugin {
            backend: if cfg.mode == RunMode::NoGpu { gv_ui::BackendKind::None } else { gv_ui::BackendKind::Imgui },
        })
        .add_plugin(EnginePlugin { mode: cfg.mode, fast: cfg.fast(), ticks_target: cfg.ticks, args: cfg.args.clone() });
    app.seed(cfg.seed);
    app
}
