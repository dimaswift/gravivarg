//! gravivarg game crate: the plugins the executable (`src/main.rs`) adds to the engine. A library
//! so integration tests (`tests/`) can build the same app.
pub mod build;
pub mod hand;
pub mod sandbox;

/// The scene the game boots when `--scene` is not given: the workshop (a bench, a starter kit
/// of parts and tools, one ghost hand per player). It needs this crate's plugins.
pub const START_SCENE: &str = "core:/scenes/workshop.scene.json";

/// The mechanical showcase: the `core` package's own start scene, which needs engine plugins
/// only (it is what engine-only apps and the engine's tests boot). `--scene=` selects it here.
pub const SHOWCASE_SCENE: &str = "core:/scenes/sandbox.scene.json";

/// The game's defaults on top of the engine's: the workshop as the start scene.
pub fn configure(cfg: &mut gv_engine::EngineConfig) {
    if cfg.scene.is_none() {
        cfg.scene = Some(START_SCENE.into());
    }
}

/// Every game plugin, in order: the sandbox extras, building (parts, tools, connectors) and the
/// players' ghost hands. `scene` is the scene the engine will boot (`EngineConfig::scene`; None =
/// the package's own start scene, the showcase): the showcase gets its player marker.
pub fn add_plugins_for(app: &mut gv_core::App, mode: &'static str, scene: Option<&str>) {
    let marker = scene.is_none_or(|s| s == SHOWCASE_SCENE);
    app.add_plugin(sandbox::SandboxPlugin { mode, marker }).add_plugin(build::BuildPlugin).add_plugin(hand::HandPlugin);
}

/// [`add_plugins_for`] the package's own start scene (the showcase).
pub fn add_plugins(app: &mut gv_core::App, mode: &'static str) {
    add_plugins_for(app, mode, None);
}
