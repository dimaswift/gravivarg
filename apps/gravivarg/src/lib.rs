//! gravivarg game crate: the plugins the executable (`src/main.rs`) adds to the engine. A library
//! so integration tests (`tests/`) can build the same app.
pub mod body;
pub mod build;
pub mod catalog;
pub mod connect;
pub mod dock;
pub mod editor;
pub mod effect;
pub mod hand;
pub mod joint;
pub mod machine;
pub mod modes;
pub mod power;
pub mod project;
pub mod results;
pub mod sandbox;
pub mod sense;
pub mod tool;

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

/// Every game plugin, in order: the sandbox extras, bodies and materials, effects (what hits
/// and destruction sound like), building (parts, tools, connectors), machines (who belongs to
/// what, roots and their scripts), docks (sockets and plugs), watches, power (circuits of
/// batteries, lamps, motors and switches), the players' ghost hands, tools (what a hand holds
/// works at its tip), the editor (stasis / hand, its edit modes, selection, start / reset) and
/// projects.
/// `scene` is the scene the engine will boot (`EngineConfig::scene`; None = the package's own
/// start scene, the showcase): the showcase gets its player marker.
pub fn add_plugins_for(app: &mut gv_core::App, mode: &'static str, scene: Option<&str>) {
    let marker = scene.is_none_or(|s| s == SHOWCASE_SCENE);
    app.add_plugin(sandbox::SandboxPlugin { mode, marker })
        .add_plugin(body::BodyPlugin)
        .add_plugin(effect::EffectPlugin)
        .add_plugin(build::BuildPlugin)
        .add_plugin(joint::JointPlugin)
        .add_plugin(machine::MachinePlugin)
        .add_plugin(dock::DockPlugin)
        .add_plugin(sense::SensePlugin)
        .add_plugin(power::PowerPlugin)
        .add_plugin(hand::HandPlugin)
        .add_plugin(tool::ToolPlugin)
        .add_plugin(editor::EditorPlugin)
        .add_plugin(project::ProjectPlugin { scene: new_project_scene(scene) });
}

/// The scene `project.new` starts from: the one the engine boots (None: the package's start
/// scene, the showcase; "none": nothing).
fn new_project_scene(scene: Option<&str>) -> Option<String> {
    match scene {
        Some("none") => None,
        Some(s) => Some(s.to_string()),
        None => Some(SHOWCASE_SCENE.to_string()),
    }
}

/// [`add_plugins_for`] the package's own start scene (the showcase).
pub fn add_plugins(app: &mut gv_core::App, mode: &'static str) {
    add_plugins_for(app, mode, None);
}
