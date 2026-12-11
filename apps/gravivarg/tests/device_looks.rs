//! The devices of packages/core as a player sees them: what is drawn of each device's sockets
//! meets the plugs docked in them. Natively and as wasm under node (`cargo wtest -p gravivarg
//! --test device_looks`).
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};

mod stress;
use stress::*;

// ------------------------------------------------------------------------------------ helpers

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

struct Device {
    entities: Vec<Entity>,
}

impl Device {
    fn named(&self, app: &App, name: &str) -> Entity {
        *self
            .entities
            .iter()
            .find(|e| app.world.get::<gv_core::Name>(**e).is_some_and(|n| n.0 == name))
            .unwrap_or_else(|| panic!("no entity named {name} among {:?}", self.entities))
    }
}

fn device(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Device {
    let r = call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}));
    Device { entities: ents(&r["entities"]) }
}

/// The workshop as the game opens it (bench, kit, camera, panels), paused.
fn game() -> Engine {
    let roots = [packages().display().to_string()];
    let args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", &format!("--packages={}", roots.join(","))]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        if i > 2
            && !e.app.world.find_by_name("bench").is_empty()
            && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0)
        {
            break;
        }
    }
    call(&mut e.app, "ui.tree", json!({}));
    for _ in 0..3 {
        assert_eq!(e.frame(DT), Step::Continue);
    }
    e
}

fn docked_in(app: &App, plug: Entity) -> Option<Entity> {
    app.world.get::<gravivarg::dock::Plug>(plug).and_then(|p| p.socket)
}

/// Dock `plug` in `socket` by the API (10 mm off, then `dock.plug`): it docks in the next tick.
fn api_plug(app: &mut App, plug: Entity, socket: Entity) {
    let at = pos(app, socket);
    call(app, "entity.set", json!({"entity": plug, "components": {"core.Transform2D": {"pos": [at[0], at[1] + 0.01], "rot": 0.0}}}));
    call(app, "dock.plug", json!({"plug": plug, "socket": socket}));
}

// ------------------------------------------------------------------------------------ the look

/// The half extents of a `builtin:/prim/box?w=..&h=..` mesh.
fn box_half(mesh: &str) -> [f32; 2] {
    let q = mesh.split('?').nth(1).unwrap_or_else(|| panic!("no params in {mesh}"));
    let get = |k: &str| q.split('&').find_map(|kv| kv.strip_prefix(&format!("{k}="))).unwrap().parse::<f32>().unwrap();
    [get("w") / 2.0, get("h") / 2.0]
}

/// How far `p` is from the drawn box of `socket` (its pose, its render.Visual's offset and box).
fn off_drawn(app: &mut App, socket: Entity, p: [f32; 2]) -> f32 {
    let t = tf(app, socket);
    let v = component(app, socket, "render.Visual");
    let half = box_half(v["mesh"].as_str().unwrap());
    let o = [f(&v["offset"][0]), f(&v["offset"][1])];
    let (c, s) = (t.rot.cos(), t.rot.sin());
    let centre = [t.pos[0] + c * o[0] - s * o[1], t.pos[1] + s * o[0] + c * o[1]];
    let d = [p[0] - centre[0], p[1] - centre[1]];
    let local = [c * d[0] + s * d[1], -s * d[0] + c * d[1]];
    let out = [(local[0].abs() - half[0]).max(0.0), (local[1].abs() - half[1]).max(0.0)];
    out[0].hypot(out[1])
}

/// Every power socket of the five devices with a wire's plug docked and seated: the plug's tip
/// (its +x end, which points into the socket) touches what is drawn of the socket, so a player
/// sees the plug in it. (Stage 6 review: the lamp's socket point is 3 mm outside its glass
/// body, and its base was drawn 12 mm wide under the bulb: the plug hung 3 mm off it in the
/// air. The base is 21 mm now, its left end under the plug.)
#[test]
fn a_docked_plug_touches_its_sockets_drawn_look() {
    let mut e = game();
    let app = &mut e.app;
    let battery = device(app, "battery", [-0.15, 0.0161], 2);
    let motor = device(app, "electric_motor", [-0.07, 0.0121], 2);
    let button = device(app, "button", [0.02, 0.0061], 2);
    let lamp = device(app, "lamp", [0.1, 0.0151], 2);
    let sockets = [
        ("battery terminal", battery.named(app, "terminal")),
        ("motor socket", motor.named(app, "socket")),
        ("button in", button.named(app, "in")),
        ("button out", button.named(app, "out")),
        ("lamp base", lamp.named(app, "base")),
    ];
    let mut plugs = Vec::new();
    for (i, (_, s)) in sockets.iter().enumerate() {
        let w = device(app, "wire", [-0.15 + 0.1 * i as f32, 0.12], 2);
        let p = w.named(app, "plug_a");
        api_plug(app, p, *s);
        plugs.push(p);
    }
    step(app, 30);
    let mut bad = Vec::new();
    for ((name, s), p) in sockets.iter().zip(&plugs) {
        assert_eq!(docked_in(app, *p), Some(*s), "{name}: docked");
        let t = tf(app, *p);
        let tip = [t.pos[0] + 0.003 * t.rot.cos(), t.pos[1] + 0.003 * t.rot.sin()];
        let gap = off_drawn(app, *s, tip);
        eprintln!("{name}: the plug's tip {tip:?} is {:.2} mm off the socket's look", gap * 1000.0);
        if gap > 0.0005 {
            bad.push(format!("{name}: {:.2} mm", gap * 1000.0));
        }
    }
    assert!(bad.is_empty(), "a docked plug hangs off what is drawn of its socket: {bad:?}");
}
