//! A tiny deterministic sandbox so the binary has something alive to show and hash while the
//! real game content is built: a spinner, a player moved by the arrow keys / WASD (via the
//! deterministic `input.State`) that clanks when it hits the arena edge, and a listener.
//! Uses only finished engine pieces (core components, input, audio emitters).
use gv_audio::{Emitter, Listener};
use gv_core::{App, Component, Deserialize, JsonSchema, Plugin, Serialize, Signal, Stage, Time, Transform2D, json};
use gv_engine::InputState;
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

/// Moved by arrow keys / WASD inside the arena; sends `bump` signals at the edges and `jump`
/// on space.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Player {
    /// Speed, m/s.
    pub speed: f32,
    /// Arena half-size [x, y] in metres.
    pub bounds: [f32; 2],
}
impl Component for Player {
    const NAME: &'static str = "sandbox.Player";
}

pub struct SandboxPlugin {
    /// Shown in the banner (run mode).
    pub mode: &'static str,
}

fn setup(app: &mut App) {
    if !app.world.find_by_name("player").is_empty() {
        return; // a scene already provided one
    }
    let s = app.world.spawn_named("spinner");
    app.world.insert(s, Transform2D { pos: [0.0, 1.5], rot: 0.0 });
    app.world.insert(s, Spinner { speed: 1.2 });

    let p = app.world.spawn_named("player");
    app.world.insert(p, Transform2D { pos: [0.0, -1.0], rot: 0.0 });
    app.world.insert(p, Player { speed: 3.0, bounds: [8.0, 4.0] });
    let sounds = BTreeMap::from([
        ("bump".to_string(), "synth:clank?freq=420&decay=0.25".to_string()),
        ("jump".to_string(), "synth:ratchet?clicks=4&rate=30".to_string()),
    ]);
    app.world.insert(p, Emitter { sounds, volume_from: Some("/impulse".into()), volume_scale: 0.4, spatial: true, ..Default::default() });

    let ears = app.world.spawn_named("ears");
    app.world.insert(ears, Transform2D::default());
    app.world.insert(ears, Listener::default());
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
        t.pos = [nx.clamp(-p.bounds[0], p.bounds[0]), ny.clamp(-p.bounds[1], p.bounds[1])];
        // a bump is the tick the player reaches an edge, not every tick it pushes against it
        let bumped = (t.pos[0] != nx && old[0].abs() < p.bounds[0]) || (t.pos[1] != ny && old[1].abs() < p.bounds[1]);
        drop(t);
        if bumped {
            app.send_event(Signal { entity: e, name: "bump".into(), data: json!({"impulse": p.speed}) });
        }
        if jump {
            app.send_event(Signal { entity: e, name: "jump".into(), data: json!({"impulse": 2.5}) });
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
        let mode = self.mode;
        app.add_system(Stage::Startup, "sandbox.setup", 0, move |app| {
            setup(app);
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
