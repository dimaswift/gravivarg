//! Game-side additions to the showcase scene (`core:/scenes/sandbox.scene.json`, the `core`
//! package's start scene: gear train, slider-crank, loose parts, camera, lights, listener, motor
//! script). The game itself boots the workshop (`crate::START_SCENE`).
//! The scene is data; this plugin only adds what data cannot express yet:
//! - a player marker moved by the arrow keys / WASD (via the deterministic `input.State`) in
//!   front of the machine, which clanks when it reaches the edge of its area (input demo);
//! - render settings for a centimetre-scale bench (backdrop close behind the parts);
//! - `sandbox.Spinner` (rotates any entity at `speed`; available to scenes and agents).
use gv_audio::Emitter;
use gv_core::{App, Component, Deserialize, JsonSchema, Plugin, Serialize, Signal, Stage, Time, Transform2D, json};
use gv_engine::InputState;
use gv_render::Visual;
use std::collections::BTreeMap;

/// Rotates the entity at `speed` rad/s.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Spinner {
    /// Angular speed, rad/s (counter-clockwise).
    pub speed: f32,
}
impl Component for Spinner {
    const NAME: &'static str = "sandbox.Spinner";
}

/// Moved by arrow keys / WASD inside `[-bounds, bounds]`; sends `bump` signals at the edges and
/// `jump` on space.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Player {
    /// Speed, m/s.
    pub speed: f32,
    /// Arena half-size [x, y] in metres (the sign is ignored; a non-finite value means no
    /// limit on that axis).
    pub bounds: [f32; 2],
}
impl Component for Player {
    const NAME: &'static str = "sandbox.Player";
}

pub struct SandboxPlugin {
    /// Shown in the banner (run mode).
    pub mode: &'static str,
    /// Spawn the showcase's player marker at startup (not in the workshop, where every player
    /// has a hand instead).
    pub marker: bool,
}

/// Startup (before the start scene loads): the player marker and render settings. The scene
/// brings the machine, camera, lights and the `audio.Listener`.
fn setup(app: &mut App, marker: bool) {
    if app.api.info("render.settings").is_some() {
        // The parts are centimetres: keep the backdrop (and the shadows on it) 4 cm behind the
        // frame plate instead of 60 cm, with a 5 cm grid. Runtime settings: not simulation state.
        if let Err(e) = app.call("render.settings", json!({"backdrop_z": -0.04, "grid_spacing": 0.05})) {
            log::warn!(target: "sandbox", "render.settings: {e}");
        }
    }
    if !marker || !app.world.find_by_name("player").is_empty() {
        return; // not the showcase, or a scene already provided one
    }
    // A small red marker in front of the machine (z = 3 cm), 12 cm/s, in a 44 x 40 cm area.
    let p = app.world.spawn_named("player");
    app.world.insert(p, Transform2D { pos: [-0.2, 0.19], rot: 0.0 });
    app.world.insert(p, Player { speed: 0.12, bounds: [0.22, 0.2] });
    app.world.insert(
        p,
        Visual {
            mesh: "builtin:/prim/sphere?r=0.006&seg=24".into(),
            material: "pm/plastic?tint=#c8382c".into(),
            z: 0.03,
            ..Default::default()
        },
    );
    let sounds = BTreeMap::from([
        ("bump".to_string(), "synth:clank?freq=420&decay=0.25".to_string()),
        ("jump".to_string(), "synth:ratchet?clicks=4&rate=30".to_string()),
    ]);
    app.world.insert(p, Emitter { sounds, volume_from: Some("/impulse".into()), volume_scale: 3.0, spatial: true, ..Default::default() });
}

fn spin(app: &mut App) {
    let dt = app.world.resource::<Time>().dt;
    let spinners: Vec<_> = app.world.store::<Spinner>().iter().map(|(e, s)| (e, s.speed)).collect();
    for (e, speed) in spinners {
        if let Some(mut t) = app.world.get_mut::<Transform2D>(e) {
            // wrap without fmod: plain IEEE ops only in simulation code
            let mut r = t.rot + speed * dt;
            if r >= std::f32::consts::TAU {
                r -= std::f32::consts::TAU;
            } else if r < 0.0 {
                r += std::f32::consts::TAU;
            }
            t.rot = r;
        }
    }
}

fn move_player(app: &mut App) {
    let dt = app.world.resource::<Time>().dt;
    let (dx, dy, jump) = {
        let inp = app.world.resource::<InputState>();
        let dx = inp.axis("left", "right") + inp.axis("a", "d");
        let dy = inp.axis("down", "up") + inp.axis("s", "w");
        (dx.clamp(-1.0, 1.0), dy.clamp(-1.0, 1.0), inp.just_pressed("space"))
    };
    let players: Vec<_> = app.world.store::<Player>().iter().map(|(e, p)| (e, p.clone())).collect();
    for (e, p) in players {
        let Some(mut t) = app.world.get_mut::<Transform2D>(e) else { continue };
        let old = t.pos;
        let nx = t.pos[0] + dx * p.speed * dt;
        let ny = t.pos[1] + dy * p.speed * dt;
        // bounds come from scenes and agents: a negative one means the same box, a non-finite
        // one (NaN, inf) no limit on that axis (f32::clamp panics on min > max or NaN)
        let b = [p.bounds[0].abs(), p.bounds[1].abs()];
        let clamp = |v: f32, b: f32| if b.is_finite() { v.clamp(-b, b) } else { v };
        t.pos = [clamp(nx, b[0]), clamp(ny, b[1])];
        // a bump is the tick the player reaches an edge, not every tick it pushes against it
        let bumped = (t.pos[0] != nx && old[0].abs() < b[0]) || (t.pos[1] != ny && old[1].abs() < b[1]);
        drop(t);
        if bumped {
            app.send_event(Signal { entity: e, name: "bump".into(), data: json!({"impulse": p.speed}) });
        }
        if jump {
            app.send_event(Signal { entity: e, name: "jump".into(), data: json!({"impulse": 0.1}) });
        }
    }
}

impl Plugin for SandboxPlugin {
    fn name(&self) -> &'static str {
        "sandbox"
    }
    fn build(&self, app: &mut App) {
        app.world
            .register::<Spinner>("Rotates the entity at `speed` rad/s (sandbox).")
            .register::<Player>("Moved by arrow keys / WASD within `bounds`; signals `bump` at edges and `jump` on space (sandbox).");
        let (mode, marker) = (self.mode, self.marker);
        app.add_system(Stage::Startup, "sandbox.setup", 0, move |app| {
            setup(app, marker);
            let banner = format!(
                "gravivarg {} — sandbox ({mode}, {}): {} API methods, {} entities, plugins {:?}",
                gv_core::ENGINE_VERSION,
                if gv_platform_is_web() { "web" } else { "native" },
                app.api.len(),
                app.world.entity_count(),
                app.plugins()
            );
            println!("{banner}");
            log::info!(target: "sandbox", "{banner}");
        });
        app.add_system(Stage::Tick, "sandbox.player", 200, move_player);
        app.add_system(Stage::Tick, "sandbox.spin", 210, spin);
    }
}

fn gv_platform_is_web() -> bool {
    cfg!(target_os = "emscripten")
}
