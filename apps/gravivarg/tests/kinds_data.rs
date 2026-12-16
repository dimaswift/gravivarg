//! The part catalog and the materials table as data (stage 1 of ADR 0009): nothing moved when
//! the kinds became files, and the data is pleasant and safe to author (a mod's kinds and
//! materials without Rust, hostile kind files and tables, rooms derived from colliders, one
//! registry natively and in wasm). tests/kinds.rs compares with the recording alone; this file
//! also with the old code itself.
//!
//! `mod old` is the catalog, the builders and the room check of the commit before the stage
//! (1a65921, apps/gravivarg/src/build.rs), written out again by hand from that source. The
//! tests compare it with what the engine makes now, and with tests/data/kinds_v0.json.
//!
//! Stage 7 retired two of the old kinds, the `screw` and `welder` items ([`RETIRED`]: the
//! screwdriver and the torch do their work now, and `screw` names a consumable). The old code
//! still makes them, and the fixture still holds what it made (`the_fixture_is_what_the_old_code_made`
//! compares all seventeen); the engine is compared with the old code on the other fifteen.
use gravivarg::build::{Fastener, FastenerKind, Part};
use gv_assets::scene::{Placement, spawn_prefab};
use gv_core::{App, Entity, Transform2D, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use gv_physics::layers::{self, CircleQuery};
use gv_physics::{Collider, DepthLayer, Joint, JointKind, MassMode, MassProps, PhysicsState, RigidBody, Shape, sync_world};
use gv_render::Visual;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const FIXTURE: &str = include_str!("data/kinds_v0.json");

// ------------------------------------------------------------------------------------ harness

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gravivarg_kinds_data").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

fn package(root: &Path, id: &str, files: &[(String, String)]) {
    let dir = root.join(id);
    write(&dir.join("package.toml"), &format!("[package]\nid = \"{id}\"\nversion = \"1.0.0\"\n\n[dependencies]\ncore = \">=0.1\"\n"));
    for (rel, text) in files {
        write(&dir.join(rel), text);
    }
}

/// A kind file of one body with `collider`; `more` adds or replaces top-level keys.
fn kind_file(collider: Value, more: Value) -> String {
    let mut v = json!({"components": {
        "physics.RigidBody": {"kind": "dynamic"},
        "physics.Collider": collider,
        "physics.MassProps": {"mass": 0.004},
        "render.Visual": {"mesh": "builtin:/prim/box?w=0.01&h=0.01&d=0.006", "material": "pm/wood"},
    }});
    for (k, x) in more.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::to_string_pretty(&v).unwrap()
}

fn kind_path(name: &str) -> String {
    format!("prefabs/kinds/{name}.prefab.json")
}

fn ready(e: &mut Engine) -> bool {
    for _ in 0..3000 {
        assert_eq!(e.frame(0.0), Step::Continue);
        if e.booted() && e.app.loading_total() == 0 {
            assert_eq!(e.frame(0.0), Step::Continue);
            return true;
        }
    }
    false
}

/// Paused nogpu engine set up like the game, loaded: the repository's packages and `roots`.
/// `scene`: None = the workshop, "none" = an empty world.
fn engine(roots: &[&Path], scene: Option<&str>) -> Engine {
    let repo = packages();
    let mut all: Vec<String> = vec![repo.display().to_string()];
    all.extend(roots.iter().map(|r| r.display().to_string()));
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--log=off", "--paused", &format!("--packages={}", all.join(","))]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend(scene.map(|s| format!("--scene={s}")));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    let ok = ready(&mut e);
    assert!(ok, "never ready: {:?}", e.app.loading());
    assert_eq!(e.app.world.tick, 0);
    e
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
    assert!(r["last_panic"].is_null(), "a system panicked: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v}: {e}"))
}

/// Log lines since `cursor` that contain `about`. (The log is one per process and native tests
/// run side by side: every test looks at the lines about its own packages only.)
fn logs(app: &mut App, cursor: u64, level: &str, target: &str, about: &str) -> Vec<String> {
    let tail = call(app, "log.tail", json!({"after": cursor, "level": level, "target": target, "limit": 1000}));
    assert_ne!(tail["truncated"], json!(true), "{tail}");
    tail["records"].as_array().unwrap().iter().map(|r| r["msg"].as_str().unwrap().to_string()).filter(|m| m.contains(about)).collect()
}

/// JSON with sorted keys and every float as the f32 it stands for (`{:e}` prints the shortest
/// text of the f32, and -0 as -0): two values have the same text exactly when they hold the
/// same f32 bits.
fn canon(v: &Value) -> String {
    fn go(v: &Value, out: &mut String) {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                out.push('{');
                for (i, k) in keys.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&serde_json::to_string(k).unwrap());
                    out.push(':');
                    go(&m[*k], out);
                }
                out.push('}');
            }
            Value::Array(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    go(x, out);
                }
                out.push(']');
            }
            Value::Number(n) if n.is_f64() => out.push_str(&format!("{:e}", n.as_f64().unwrap() as f32)),
            other => out.push_str(&serde_json::to_string(other).unwrap()),
        }
    }
    let mut s = String::new();
    go(v, &mut s);
    s
}

/// The workshop scene's `physics.Settings`, for the empty worlds below.
fn shop_physics() -> Value {
    let path = packages().join("core/scenes/workshop.scene.json");
    let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let s = scene["resources"]["physics.Settings"].clone();
    assert!(s.is_object());
    s
}

/// Empty world without gravity: parts stay where they are put.
fn space(roots: &[&Path]) -> Engine {
    let mut e = engine(roots, Some("none"));
    call(&mut e.app, "physics.settings", shop_physics());
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

/// Empty world with gravity and a floor on every layer (top at y = 0).
fn floor(roots: &[&Path]) -> Engine {
    let mut e = engine(roots, Some("none"));
    call(&mut e.app, "physics.settings", shop_physics());
    let c = json!({
        "core.Transform2D": {"pos": [0.0, -0.01]},
        "physics.RigidBody": {"kind": "fixed"},
        "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.5, 0.01]}}, "friction": 0.8},
    });
    call(&mut e.app, "entity.spawn", json!({"name": "floor", "components": c}));
    e
}

/// Every component of every entity `make` adds to the world, in entity order.
fn made(app: &mut App, make: impl FnOnce(&mut App)) -> Vec<(Entity, Value)> {
    let before: BTreeSet<Entity> = app.world.entities().collect();
    make(app);
    let mut new: Vec<Entity> = app.world.entities().filter(|e| !before.contains(e)).collect();
    new.sort();
    new.into_iter().map(|e| (e, app.world.entity_json(e, None).unwrap())).collect()
}

/// Pose and velocity of every entity, one line each: equal texts are equal bits.
fn motion(app: &App) -> Vec<String> {
    let mut es: Vec<Entity> = app.world.entities().collect();
    es.sort();
    es.iter()
        .map(|e| {
            let t = app.world.get_json(*e, "core.Transform2D").map(|v| canon(&v)).unwrap_or_default();
            let v = app.world.get_json(*e, "physics.Velocity").map(|v| canon(&v)).unwrap_or_default();
            format!("{e} {t} {v}")
        })
        .collect()
}

fn fnv(text: &str) -> String {
    format!("{:016x}", text.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3)))
}

// ------------------------------------------------------------------------------------ the old code

/// The catalog, the builders and the room check as they were before the stage.
mod old {
    use super::*;

    pub const LAYER_SPACING: f32 = 0.008;
    pub const BOUNDS: f32 = 10.0;
    pub const MAX_PARTS: usize = 1024;
    pub const MAX_CONNECTORS: usize = 1024;
    pub const MAX_FORCED_OVERLAP: usize = 8;
    pub const PIN_RADIUS: f32 = 0.0035;
    pub const SOFT_CCD: f32 = 0.085;
    pub const MARBLE_RADIUS: f32 = 0.008;
    pub const DRUM_RADIUS: f32 = 0.009;
    pub const BLOCK_HALF: [f32; 2] = [0.012, 0.012];
    pub const WEIGHT_HALF: [f32; 2] = [0.01, 0.008];
    pub const WELDER_HALF: [f32; 2] = [0.004, 0.004];
    pub const SPAWN_TOUCH: f32 = 0.0002;
    pub const ROPE_SEGMENTS: usize = 12;
    pub const ROPE_PITCH: f32 = 0.008;
    pub const ROPE_RADIUS: f32 = 0.0015;
    pub const ROPE_SEGMENT_MASS: f32 = 0.008;
    pub const GEAR_DENSITY: f32 = 1410.0;
    pub const ROD_DENSITY: f32 = 7850.0;

    pub fn rotate(v: [f32; 2], rot: f32) -> [f32; 2] {
        let (s, c) = (libm::sinf(rot), libm::cosf(rot));
        [c * v[0] - s * v[1], s * v[0] + c * v[1]]
    }
    pub fn layer_z(layer: i32) -> f32 {
        layer as f32 * LAYER_SPACING
    }

    pub struct Kind {
        pub name: &'static str,
        pub doc: &'static str,
        pub cooked: Option<&'static str>,
        pub sockets: &'static [[f32; 2]],
        pub radius: f32,
        pub bar: Option<(f32, f32, f32)>,
        pub boxed: Option<[f32; 2]>,
        pub tool: bool,
    }

    const BORE: &[[f32; 2]] = &[[0.0, 0.0]];
    const HOLES_5: &[[f32; 2]] = &[[-0.02, 0.0], [-0.01, 0.0], [0.0, 0.0], [0.01, 0.0], [0.02, 0.0]];
    const HOLES_7: &[[f32; 2]] = &[[-0.03, 0.0], [-0.02, 0.0], [-0.01, 0.0], [0.0, 0.0], [0.01, 0.0], [0.02, 0.0], [0.03, 0.0]];
    const HOLES_11: &[[f32; 2]] = &[
        [-0.05, 0.0],
        [-0.04, 0.0],
        [-0.03, 0.0],
        [-0.02, 0.0],
        [-0.01, 0.0],
        [0.0, 0.0],
        [0.01, 0.0],
        [0.02, 0.0],
        [0.03, 0.0],
        [0.04, 0.0],
        [0.05, 0.0],
    ];
    const CRANK: &[[f32; 2]] = &[[0.0, 0.0], [0.04, 0.0]];

    const fn part(name: &'static str, doc: &'static str, cooked: Option<&'static str>, sockets: &'static [[f32; 2]], radius: f32) -> Kind {
        Kind { name, doc, cooked, sockets, radius, bar: None, boxed: None, tool: false }
    }
    const fn rod(name: &'static str, doc: &'static str, cooked: &'static str, sockets: &'static [[f32; 2]], half: f32) -> Kind {
        Kind { name, doc, cooked: Some(cooked), sockets, radius: half + 0.006, bar: Some((-half, half, 0.0055)), boxed: None, tool: false }
    }
    const fn block(name: &'static str, doc: &'static str, half: [f32; 2], radius: f32) -> Kind {
        Kind { name, doc, cooked: None, sockets: &[], radius, bar: None, boxed: Some(half), tool: false }
    }
    const fn tool(name: &'static str, doc: &'static str, radius: f32) -> Kind {
        Kind { name, doc, cooked: None, sockets: &[], radius, bar: None, boxed: None, tool: true }
    }

    pub const CATALOG: &[Kind] = &[
        part("gear_12", "Spur gear, 12 teeth, module 2 mm (pitch radius 12 mm); socket: bore", Some("spur_gear_z12"), BORE, 0.0145),
        part("gear_20", "Spur gear, 20 teeth, module 2 mm (pitch radius 20 mm); socket: bore", Some("spur_gear"), BORE, 0.0225),
        part("gear_32", "Spur gear, 32 teeth, module 2 mm (pitch radius 32 mm); socket: bore", Some("spur_gear_z32"), BORE, 0.0345),
        rod("rod_5", "Perforated rod, 5 holes at 10 mm pitch; sockets: the holes", "perforated_beam_5", HOLES_5, 0.02),
        rod("rod_7", "Perforated rod, 7 holes at 10 mm pitch; sockets: the holes", "perforated_beam", HOLES_7, 0.03),
        rod("rod_11", "Perforated rod, 11 holes at 10 mm pitch; sockets: the holes", "perforated_beam_11", HOLES_11, 0.05),
        Kind {
            name: "crank",
            doc: "Crank arm, 40 mm throw; sockets: pivot [0, 0] and crank pin [0.04, 0]",
            cooked: Some("crank_arm"),
            sockets: CRANK,
            radius: 0.047,
            bar: Some((0.0, 0.037, 0.0095)),
            boxed: None,
            tool: false,
        },
        part("wheel", "Rubber wheel, radius 20 mm; socket: hub", None, BORE, 0.02),
        part("marble", "Glass marble, radius 8 mm; no sockets", None, &[], MARBLE_RADIUS),
        part(
            "drum",
            "Rope drum, radius 9 mm: a rope tied to it (build.rope) winds on as it turns counter-clockwise and off clockwise; put it on a motor axle for a winch; socket: hub",
            None,
            BORE,
            DRUM_RADIUS + 0.0015,
        ),
        block(
            "block",
            "Wooden block, 24 x 24 mm, 6 g: a load, a spacer, a cab; no sockets (an axle or a fixing goes where you point)",
            BLOCK_HALF,
            0.017,
        ),
        block("weight", "Steel weight, 20 x 16 mm, 40 g: a counterweight or a load; no sockets", WEIGHT_HALF, 0.013),
        part(
            "rope",
            "Chain rope: 12 linked segments (each a part), 96 mm along X; sockets: the outer end of the first and of the last segment. A rope that winds on a drum is made with the Rope tool (build.rope)",
            None,
            &[],
            0.05,
        ),
        tool("screw", "Tool item. Use it above two bodies on adjacent layers: fixes them together where it is", 0.003),
        tool(
            "anchor",
            "Tool item. Use it above a body (or the bare board): leaves a pin there; parts snapped onto the pin's layer lock on it",
            0.004,
        ),
        tool("motor", "Tool item. Like an anchor, but its pin drives the part locked on it", 0.006),
        Kind {
            name: "welder",
            doc: "Tool item (not used up). Use it between two bodies on its own layer: welds them together",
            cooked: None,
            sockets: &[],
            radius: 0.0057,
            bar: None,
            boxed: Some(WELDER_HALF),
            tool: true,
        },
    ];

    pub fn kind(name: &str) -> &'static Kind {
        CATALOG.iter().find(|k| k.name == name).unwrap_or_else(|| panic!("no old kind {name}"))
    }

    /// The reply of the old `build.catalog`.
    pub fn catalog_reply() -> Value {
        let kinds: Vec<Value> = CATALOG
            .iter()
            .map(|k| {
                let rope = (k.name == "rope").then(|| json!({"segments": ROPE_SEGMENTS, "pitch": ROPE_PITCH, "radius": ROPE_RADIUS}));
                json!({"kind": k.name, "doc": k.doc, "tool": k.tool, "sockets": k.sockets, "radius": k.radius, "bar": k.bar, "box": k.boxed, "rope": rope})
            })
            .collect();
        json!({"kinds": kinds, "max_parts": MAX_PARTS, "max_connectors": MAX_CONNECTORS, "max_forced_overlap": MAX_FORCED_OVERLAP, "bounds": BOUNDS})
    }

    fn rope_point(pos: [f32; 2], rot: f32, i: usize) -> [f32; 2] {
        let x = (i as f32 - (ROPE_SEGMENTS as f32 - 1.0) * 0.5) * ROPE_PITCH;
        let r = rotate([x, 0.0], rot);
        [pos[0] + r[0], pos[1] + r[1]]
    }

    pub fn footprint(k: &Kind, pos: [f32; 2], rot: f32) -> Vec<([f32; 2], f32)> {
        if k.name == "rope" {
            return (0..ROPE_SEGMENTS).map(|i| (rope_point(pos, rot, i), ROPE_PITCH * 0.5 + ROPE_RADIUS)).collect();
        }
        let Some((x0, x1, r)) = k.bar else { return vec![(pos, k.radius)] };
        let n = ((x1 - x0) / (0.9 * r)).ceil().max(1.0) as usize;
        (0..=n)
            .map(|i| {
                let p = rotate([x0 + (x1 - x0) * i as f32 / n as f32, 0.0], rot);
                ([pos[0] + p[0], pos[1] + p[1]], r)
            })
            .collect()
    }

    pub fn spawn_blockers(app: &mut App, k: &Kind, pos: [f32; 2], rot: f32, layer: i32) -> Vec<Entity> {
        sync_world(&mut app.world);
        let st = app.world.resource::<PhysicsState>();
        let q = CircleQuery { layer: Some(layer), layered_only: false, mask: None, exclude: &[], sensors: false };
        let mut out = BTreeSet::new();
        if let Some(half) = k.boxed {
            out.extend(layers::box_hits(&st, pos, half, rot, SPAWN_TOUCH, &q));
            return out.into_iter().collect();
        }
        for (c, r) in footprint(k, pos, rot) {
            out.extend(layers::circle_hits(&st, c, r, &q).into_iter().map(|h| h.entity));
        }
        out.into_iter().collect()
    }

    pub fn material_scale(kind: &str) -> f32 {
        const STEEL: f32 = 7850.0;
        const ALUMINIUM: f32 = 2700.0;
        match kind {
            "gear_12" | "gear_20" | "gear_32" => GEAR_DENSITY / STEEL,
            "rod_5" | "rod_7" | "rod_11" => ROD_DENSITY / ALUMINIUM,
            _ => 1.0,
        }
    }

    struct BodySpec {
        shape: Shape,
        mass: f32,
        friction: f32,
        bits: (u32, u32),
        damping: (f32, f32),
        mesh: String,
        material: &'static str,
    }

    const ALL: (u32, u32) = (1, u32::MAX);
    const ROPE_BITS: (u32, u32) = (2, !2);

    #[allow(clippy::too_many_arguments)]
    fn spawn_body(
        app: &mut App,
        name: &str,
        kind: &Kind,
        pos: [f32; 2],
        rot: f32,
        layer: i32,
        sockets: Vec<[f32; 2]>,
        b: BodySpec,
    ) -> Entity {
        let e = app.world.spawn_named(name);
        app.world.insert(e, Transform2D { pos, rot });
        app.world
            .insert(e, RigidBody { linear_damping: b.damping.0, angular_damping: b.damping.1, soft_ccd: SOFT_CCD, ..RigidBody::default() });
        let mut c = Collider::new(b.shape);
        c.friction = b.friction;
        (c.layer, c.mask) = b.bits;
        app.world.insert(e, c);
        app.world.insert(e, MassProps { mass: b.mass, center: Some([0.0, 0.0]), inertia: None, mode: MassMode::Replace });
        app.world.insert(e, DepthLayer { index: layer });
        app.world.insert(e, Visual { mesh: b.mesh, material: b.material.into(), z: layer_z(layer), ..Default::default() });
        app.world.insert(e, Part { kind: kind.name.into(), sockets });
        e
    }

    /// The old `build::spawn` after its checks (bounds, layer, limit, room).
    pub fn spawn(app: &mut App, kind_name: &str, pos: [f32; 2], rot: f32, layer: i32, name: Option<&str>) -> Vec<Entity> {
        let k = kind(kind_name);
        let name = name.unwrap_or(k.name);
        if let Some(stem) = k.cooked {
            let path = format!("core:/prefabs/parts/{stem}.prefab.json");
            let sp = spawn_prefab(app, &path, Some(Placement { pos, rot }), Some(name.to_string()), &serde_json::Map::new())
                .unwrap_or_else(|e| panic!("{path}: {e}"))
                .unwrap_or_else(|| panic!("{path} is still loading"));
            let root = sp.entities.first().map(|s| s.entity).unwrap();
            app.world.insert(root, DepthLayer { index: layer });
            app.world.insert(root, Part { kind: k.name.into(), sockets: k.sockets.to_vec() });
            // harden
            if let Some(mut rb) = app.world.get_mut::<RigidBody>(root) {
                rb.soft_ccd = SOFT_CCD;
            }
            if let Some(mut c) = app.world.get_mut::<Collider>(root)
                && let Shape::Asset { solid, .. } = &mut c.shape
            {
                *solid = true;
            }
            let scale = material_scale(k.name);
            if scale != 1.0
                && let Some(mut m) = app.world.get_mut::<MassProps>(root)
            {
                m.mass *= scale;
                m.inertia = m.inertia.map(|i| i * scale);
            }
            if let Some(mut v) = app.world.get_mut::<Visual>(root) {
                v.z = layer_z(layer);
            }
            return sp.entities.iter().map(|s| s.entity).collect();
        }
        let cyl = |r: f32, h: f32| format!("builtin:/prim/cylinder?r={r}&h={h}&seg=32&bevel=0.0004");
        let circle = |radius: f32, mass: f32, friction: f32, mesh: String, material: &'static str| BodySpec {
            shape: Shape::Circle { radius },
            mass,
            friction,
            bits: ALL,
            damping: (0.0, 0.0),
            mesh,
            material,
        };
        let cuboid = |half: [f32; 2], mass: f32, friction: f32, mesh: &str, material: &'static str| BodySpec {
            shape: Shape::Cuboid { half_extents: half },
            mass,
            friction,
            bits: ALL,
            damping: (0.0, 0.0),
            mesh: mesh.into(),
            material,
        };
        let b = match k.name {
            "wheel" => circle(0.02, 0.03, 1.0, cyl(0.02, 0.006), "pm/rubber"),
            "marble" => circle(MARBLE_RADIUS, 0.0054, 0.4, format!("builtin:/prim/sphere?r={MARBLE_RADIUS}"), "pm/glass"),
            "drum" => circle(
                DRUM_RADIUS + 0.0015,
                0.008,
                0.6,
                format!("builtin:/prim/tube?r={}&inner={}&h=0.007&seg=8", DRUM_RADIUS + 0.0015, PIN_RADIUS + 0.0005),
                "pm/brass",
            ),
            "block" => cuboid(BLOCK_HALF, 0.006, 0.7, "builtin:/prim/box?w=0.024&h=0.024&d=0.007&bevel=0.0008", "pm/wood"),
            "weight" => {
                cuboid(WEIGHT_HALF, 0.04, 0.6, "builtin:/prim/box?w=0.02&h=0.016&d=0.007&bevel=0.0008", "pm/steel_painted?tint=#3c4046")
            }
            "screw" => circle(0.003, 0.002, 0.5, cyl(0.003, 0.005), "pm/steel_brushed"),
            "anchor" => circle(0.004, 0.004, 0.5, cyl(0.004, 0.007), "pm/brass"),
            "motor" => circle(0.006, 0.02, 0.5, cyl(0.006, 0.007), "pm/steel_painted?tint=#d0731a"),
            "welder" => {
                cuboid(WELDER_HALF, 0.02, 0.5, "builtin:/prim/box?w=0.008&h=0.008&d=0.006&bevel=0.0008", "pm/steel_painted?tint=#c8382c")
            }
            "rope" => return spawn_rope(app, name, k, pos, rot, layer),
            other => panic!("kind '{other}' has no builder"),
        };
        vec![spawn_body(app, name, k, pos, rot, layer, k.sockets.to_vec(), b)]
    }

    fn spawn_rope(app: &mut App, name: &str, k: &Kind, pos: [f32; 2], rot: f32, layer: i32) -> Vec<Entity> {
        let half = ROPE_PITCH * 0.5;
        let seg_rot = rot - std::f32::consts::FRAC_PI_2;
        let mut segs = Vec::with_capacity(ROPE_SEGMENTS);
        for i in 0..ROPE_SEGMENTS {
            let sockets = match i {
                0 => vec![[0.0, -half]],
                i if i + 1 == ROPE_SEGMENTS => vec![[0.0, half]],
                _ => Vec::new(),
            };
            let b = BodySpec {
                shape: Shape::Capsule { half_height: half - ROPE_RADIUS * 0.5, radius: ROPE_RADIUS },
                mass: ROPE_SEGMENT_MASS,
                friction: 0.6,
                bits: ROPE_BITS,
                damping: (1.0, 4.0),
                mesh: format!(
                    "builtin:/prim/box?w={}&h={}&d={}&bevel=0.0005",
                    ROPE_RADIUS * 2.0,
                    ROPE_PITCH + ROPE_RADIUS,
                    ROPE_RADIUS * 2.0
                ),
                material: "pm/plastic?tint=#c9a064",
            };
            segs.push(spawn_body(app, name, k, rope_point(pos, rot, i), seg_rot, layer, sockets, b));
        }
        for w in segs.windows(2) {
            let j = app.world.spawn_named("rope_link");
            let kind = JointKind::Revolute { anchor_a: [0.0, half], anchor_b: [0.0, -half], limits: None, motor: None };
            app.world.insert(j, Joint { a: w[0], b: w[1], kind, contacts_enabled: false });
            app.world.insert(j, Fastener { kind: FastenerKind::Link });
        }
        segs
    }
}

// ------------------------------------------------------------------------------------ nothing moved

/// The old kinds that stage 7 retired: the `screw` item (a consumable kind file has the name
/// now) and the `welder` item (the torch welds).
const RETIRED: [&str; 2] = ["screw", "welder"];

/// The kinds the core package added in stage 7, last in toolbox order: the tools and what they
/// use up.
const KIT: [&str; 6] = ["torch", "weld_rod", "screwdriver", "screw", "bolt", "nut"];

/// The old kinds the engine still has as they were: all but the [`RETIRED`] ones.
fn kept() -> impl Iterator<Item = &'static old::Kind> {
    old::CATALOG.iter().filter(|k| !RETIRED.contains(&k.name))
}

/// (pos, rot, layer, name): the three poses of kinds_v0.json, and one more.
const POSES: [([f32; 2], f32, i32, Option<&str>); 4] = [
    ([0.123, 0.071], 0.37, 1, None),
    ([-0.2, 0.05], 0.0, 0, Some("named_one")),
    ([-0.0, -0.15], -0.0, 2, None),
    ([0.4, 0.3], -2.5, 7, Some("far")),
];

fn spawn_new(app: &mut App, kind: &str, pose: ([f32; 2], f32, i32, Option<&str>)) -> Value {
    let (pos, rot, layer, name) = pose;
    call(app, "build.spawn", json!({"kind": kind, "pos": pos, "rot": rot, "layer": layer, "name": name}))
}

/// An entity's components without what a body adds: its `body.Body` and the impact threshold
/// the body gives its collider (3.5 times the part's weight on Earth, at least 0.05 N:
/// checked here), and nothing else.
fn strip_body(comps: &Value) -> (Value, Option<Value>) {
    let mut c = comps.clone();
    let body = c.as_object_mut().unwrap().remove("body.Body");
    if body.is_some() {
        let mass = c["physics.MassProps"]["mass"].as_f64().expect("a part states its mass") as f32;
        let threshold =
            c["physics.Collider"].as_object_mut().expect("a body has a collider").insert("impact_threshold".into(), Value::Null);
        assert_eq!(threshold, Some(json!((3.5 * 9.81 * mass).max(0.05))), "the impact threshold of a part of {mass} kg");
    }
    (c, body)
}

/// tests/data/kinds_v0.json holds what the code before the stage made: its catalog reply, every
/// component of every kind at three poses, and where each kind lies 90 ticks after a drop, are
/// what the old source says, worked out here from that source and not from the fixture.
#[test]
fn the_fixture_is_what_the_old_code_made() {
    let fx: Value = serde_json::from_str(FIXTURE).unwrap();
    assert_eq!(canon(&fx["catalog"]), canon(&old::catalog_reply()), "the catalog reply");
    assert_eq!(fx["kinds"].as_object().unwrap().len(), old::CATALOG.len());
    let mut wrong = Vec::new();
    for k in old::CATALOG {
        let mut e = space(&[]);
        let app = &mut e.app;
        for (i, slot) in ["spawn", "named", "negzero"].iter().enumerate() {
            let (pos, rot, layer, name) = POSES[i];
            let mine = made(app, |app| {
                old::spawn(app, k.name, pos, rot, layer, name);
            });
            let theirs = fx["kinds"][k.name][slot]["entities"].as_array().unwrap();
            if theirs.len() != mine.len() {
                wrong.push(format!("{} {slot}: {} entities recorded, the old code makes {}", k.name, theirs.len(), mine.len()));
                continue;
            }
            for (t, (id, comps)) in theirs.iter().zip(&mine) {
                if t["entity"] != json!(id) || canon(&t["components"]) != canon(comps) {
                    wrong.push(format!("{} {slot} {id}:\n   recorded {}\n   old code {}", k.name, canon(&t["components"]), canon(comps)));
                }
            }
        }
        let mut e = floor(&[]);
        let app = &mut e.app;
        let root = old::spawn(app, k.name, [0.05, 0.08], 0.37, 1, None)[0];
        step(app, 90);
        let pose = app.world.get_json(root, "core.Transform2D").unwrap();
        if canon(&pose) != canon(&fx["kinds"][k.name]["dropped"]["pose"]) {
            wrong.push(format!(
                "{} dropped: recorded {}, the old code's part lies at {}",
                k.name,
                canon(&fx["kinds"][k.name]["dropped"]["pose"]),
                canon(&pose)
            ));
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// A catalog reply of before stage 7's review as it reads since: the `tool` flag of every row is
/// `item` (a tool is what a hand works, tool.md), and the anchor's and the motor's docs say
/// what they are instead of "Tool item.".
fn items_since_stage_7(reply: &mut Value) {
    for k in reply["kinds"].as_array_mut().unwrap() {
        let k = k.as_object_mut().unwrap();
        let flag = k.remove("tool").expect("a reply of before has the flag `tool`");
        k.insert("item".into(), flag);
        let doc = match k["kind"].as_str().unwrap() {
            "anchor" => {
                "Anchor pin, an item used up where it is used: above a body (or the bare board) it leaves a pin there; parts \
                         snapped onto the pin's layer lock on it"
            }
            "motor" => "Motor pin, an item used up where it is used: like an anchor, but its pin drives the part locked on it",
            _ => continue,
        };
        k.insert("doc".into(), json!(doc));
    }
}

/// `build.catalog` answers what the old code answered, to the last bit and in the same order
/// (but the two kinds stage 7 retired, and the rope's doc, which names the Rope mode since);
/// what is new is where each kind comes from and the spawn key it states, nothing is skipped,
/// and after the old kinds come the five devices of stage 6 C (machine kinds, counted in
/// `machines`) and the kit of stage 7.
#[test]
fn the_catalog_reply_is_the_old_one_and_says_where_kinds_come_from() {
    let mut e = engine(&[], Some("none"));
    let mut now = call(&mut e.app, "build.catalog", json!({}));
    assert!(skipped_of(&now).is_empty());
    now.as_object_mut().unwrap().remove("skipped");
    let rows = now["kinds"].as_array_mut().unwrap();
    let kit: Vec<Value> = rows.split_off(rows.len() - KIT.len());
    assert_eq!(kit.iter().map(|k| k["kind"].as_str().unwrap()).collect::<Vec<_>>(), KIT);
    let devices = &CORE_ORDER[15..20];
    let added: Vec<Value> = rows.split_off(rows.len() - devices.len());
    assert_eq!(added.iter().map(|k| k["kind"].as_str().unwrap()).collect::<Vec<_>>(), devices);
    assert!(added.iter().all(|k| k["machine"]["root"] == json!(false)), "the devices are rootless machine kinds: {added:?}");
    assert_eq!(now.as_object_mut().unwrap().remove("machines"), Some(json!(devices.len())));
    for k in now["kinds"].as_array_mut().unwrap() {
        let k = k.as_object_mut().unwrap();
        let (source, package) = (k.remove("source").unwrap(), k.remove("package").unwrap_or(Value::Null));
        // Stage 7: the key of `meta.kind.key` (until then a table in the hand's code) and the
        // tool def of a tool kind (none of the old kinds is one).
        let (key, def) = (k.remove("key").unwrap_or(Value::Null), k.remove("kit").unwrap_or(Value::Null));
        assert!(def.is_null(), "{k:?}");
        assert!(key.is_null() || key.as_str().is_some_and(|s| s.len() == 1), "{key}");
        let name = k["kind"].as_str().unwrap();
        if name == "rope" {
            assert_eq!((source.as_str(), package.as_str()), (Some("builtin"), None));
        } else {
            assert_eq!(
                (source.as_str(), package.as_str()),
                (Some(format!("core:/prefabs/kinds/{name}.prefab.json").as_str()), Some("core"))
            );
        }
    }
    let mut was = old::catalog_reply();
    was["kinds"].as_array_mut().unwrap().retain(|k| !RETIRED.contains(&k["kind"].as_str().unwrap()));
    // Stage 7: the editor's tools became edit modes, and the rope's doc says so.
    let rope = was["kinds"].as_array_mut().unwrap().iter_mut().find(|k| k["kind"] == "rope").unwrap();
    let doc = rope["doc"].as_str().unwrap().replace("made with the Rope tool", "made in the Rope mode");
    rope["doc"] = json!(doc);
    // Stage 7's review: "tool" means a body a hand works, so the flag of the items is `item`
    // and their docs no longer begin "Tool item." (the anchor's and the motor's).
    items_since_stage_7(&mut was);
    assert_eq!(canon(&now), canon(&was));
}

/// The mass and the inertia of the cooked kinds, worked out here: the cooked part's numbers (its
/// prefab file, which the stage did not touch) times the old scale, in f32.
#[test]
fn cooked_kinds_weigh_the_cooked_mass_times_the_old_scale() {
    let mut e = space(&[]);
    let app = &mut e.app;
    for (i, k) in kept().filter(|k| k.cooked.is_some()).enumerate() {
        let stem = k.cooked.unwrap();
        let file: Value =
            serde_json::from_str(&std::fs::read_to_string(packages().join(format!("core/prefabs/parts/{stem}.prefab.json"))).unwrap())
                .unwrap();
        let m = &file["components"]["physics.MassProps"];
        let (mass, inertia) = (m["mass"].as_f64().unwrap() as f32, m["inertia"].as_f64().unwrap() as f32);
        let center = [m["center"][0].as_f64().unwrap() as f32, m["center"][1].as_f64().unwrap() as f32];
        let scale = old::material_scale(k.name);
        let (want_mass, want_inertia) = if scale != 1.0 { (mass * scale, inertia * scale) } else { (mass, inertia) };
        let r = call(app, "build.spawn", json!({"kind": k.name, "pos": [0.2 * i as f32, 1.0], "layer": 0}));
        let now = app.world.get::<MassProps>(ent(&r["entity"])).map(|m| m.clone()).unwrap();
        assert_eq!(now.mass.to_bits(), want_mass.to_bits(), "{}: mass {} is not {mass} x {scale} = {want_mass}", k.name, now.mass);
        assert_eq!(
            now.inertia.map(f32::to_bits),
            Some(want_inertia.to_bits()),
            "{}: inertia {:?} is not {want_inertia}",
            k.name,
            now.inertia
        );
        assert_eq!(now.center.map(|c| c.map(f32::to_bits)), Some(center.map(f32::to_bits)), "{}: centre", k.name);
        assert_eq!(now.mode, MassMode::Replace);
        // What physics makes of it (it keeps 1 / mass: the last bit may differ).
        step(app, 1);
        let body = call(app, "physics.body", json!({"entity": r["entity"]}));
        let weighs = body["mass"].as_f64().unwrap() as f32;
        assert!((weighs - want_mass).abs() <= 1e-6 * want_mass, "{}: {body}", k.name);
    }
}

/// Every kind at four poses: `build.spawn` makes, component for component and bit for bit,
/// what the old builders made, and one thing more: the `body.Body` of each part, which says
/// what the components already say.
#[test]
fn every_kind_is_built_as_the_old_code_built_it() {
    let (mut a, mut b) = (space(&[]), space(&[]));
    let table = call(&mut a.app, "body.materials", json!({}));
    let mut wrong = Vec::new();
    for (i, k) in kept().enumerate() {
        for pose in POSES {
            // Each kind in a row of its own (the negative zero of the third pose stays).
            let dy = 0.3 * i as f32;
            let pose = ([pose.0[0], if pose.0[1] < 0.0 { pose.0[1] - dy } else { pose.0[1] + dy }], pose.1, pose.2, pose.3);
            let mut reply = Value::Null;
            let new = made(&mut a.app, |app| reply = spawn_new(app, k.name, pose));
            let mut ids = Vec::new();
            let was = made(&mut b.app, |app| ids = old::spawn(app, k.name, pose.0, pose.1, pose.2, pose.3));
            assert_eq!(reply["entities"], json!(ids), "{}: the entities of the reply", k.name);
            assert_eq!(reply["entity"], json!(ids[0]));
            assert_eq!(new.len(), was.len(), "{}: entities made", k.name);
            for ((ne, nc), (we, wc)) in new.iter().zip(&was) {
                let (plain, body) = strip_body(nc);
                if ne != we || canon(&plain) != canon(wc) {
                    wrong.push(format!("{} at {:?} {ne}/{we}:\n   now {}\n   was {}", k.name, pose.0, canon(&plain), canon(wc)));
                }
                let is_part = wc.get("build.Part").is_some();
                assert_eq!(body.is_some(), is_part, "{}: a body.Body on every part and on nothing else: {nc}", k.name);
                let Some(body) = body else { continue };
                let m = &table["materials"][body["material"].as_str().unwrap()];
                assert!(m.is_object(), "{}: {body} names no material", k.name);
                let f = |v: &Value| v.as_f64().unwrap_or_else(|| panic!("{}: a number, got {v} in {body}", k.name)) as f32;
                let mass = f(&wc["physics.MassProps"]["mass"]);
                assert!((f(&m["density"]) * f(&body["volume"]) - mass).abs() <= 1e-6 * mass, "{}: {body} is not {mass} kg", k.name);
                let friction = if body["friction"].is_null() { f(&m["friction"]) } else { f(&body["friction"]) };
                assert_eq!(friction, f(&wc["physics.Collider"]["friction"]), "{}: {body}", k.name);
                let restitution = if body["restitution"].is_null() { f(&m["restitution"]) } else { f(&body["restitution"]) };
                assert_eq!(restitution, f(&wc["physics.Collider"]["restitution"]), "{}: {body}", k.name);
                assert!(body["look"].is_null(), "{}: {body}", k.name);
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
    // Nothing else is in either world, and both run on alike.
    assert_eq!(a.app.world.entities().count(), b.app.world.entities().count());
    for tick in 0..30 {
        step(&mut a.app, 1);
        step(&mut b.app, 1);
        assert_eq!(motion(&a.app), motion(&b.app), "tick {tick}");
    }
}

fn first_difference(a: &[String], b: &[String]) -> String {
    a.iter()
        .zip(b)
        .find(|(x, y)| x != y)
        .map(|(x, y)| format!("\n   now {x}\n   was {y}"))
        .unwrap_or_else(|| format!("{} / {} entities", a.len(), b.len()))
}

/// Two of every kind dropped in a heap on a floor: the parts of `build.spawn` and the parts of
/// the old builders are at the same place with the same speed, to the bit, at every tick.
#[test]
fn a_heap_of_every_kind_falls_as_it_did() {
    let (mut a, mut b) = (floor(&[]), floor(&[]));
    let mut n = 0;
    for round in 0..2 {
        for (i, k) in kept().enumerate() {
            let pos = [-0.03 + 0.06 * ((i + round) % 2) as f32 + 0.004 * i as f32, 0.06 + 0.075 * n as f32];
            let (rot, layer) = (0.4 * i as f32 - 1.0, 1);
            let r = call(&mut a.app, "build.spawn", json!({"kind": k.name, "pos": pos, "rot": rot, "layer": layer}));
            let ids = old::spawn(&mut b.app, k.name, pos, rot, layer, None);
            assert_eq!(r["entities"], json!(ids));
            n += 1;
        }
    }
    let mut moved = false;
    let start = motion(&a.app);
    for tick in 0..600 {
        step(&mut a.app, 1);
        step(&mut b.app, 1);
        let (ma, mb) = (motion(&a.app), motion(&b.app));
        assert!(ma == mb, "tick {tick}: {}", first_difference(&ma, &mb));
        moved |= ma != start;
    }
    assert!(moved, "the heap fell");
    // It is a heap: parts lie on each other and on the floor.
    let low =
        a.app.world.store::<Part>().iter().filter(|(e, _)| a.app.world.get::<Transform2D>(*e).is_some_and(|t| t.pos[1] < 0.2)).count();
    assert!(low >= 30, "{low} parts came down");
}

/// The workshop's start scene with its kit, a few parts thrown in: with every `body.Body`
/// taken off again before the first tick (the world of before the stage: the same components,
/// no bodies) it moves exactly as with them. And the scene's own bodies kept the friction and
/// the restitution its file states for their colliders.
#[test]
fn the_workshop_scene_moves_as_it_did_without_bodies() {
    let (mut a, mut b) = (engine(&[], None), engine(&[], None));
    let scene: Value = serde_json::from_str(&std::fs::read_to_string(packages().join("core/scenes/workshop.scene.json")).unwrap()).unwrap();
    let mut colliders = 0;
    for ent in scene["entities"].as_array().unwrap() {
        let (Some(name), Some(c)) = (ent["name"].as_str(), ent["components"].get("physics.Collider")) else { continue };
        let e = a.app.world.find_by_name(name);
        assert_eq!(e.len(), 1, "{name}");
        let now = a.app.world.get::<Collider>(e[0]).map(|c| c.clone()).unwrap();
        let want = (c["friction"].as_f64().unwrap_or(0.5) as f32, c["restitution"].as_f64().unwrap_or(0.0) as f32);
        assert_eq!((now.friction, now.restitution), want, "{name}: the collider of the scene file");
        colliders += 1;
    }
    assert!(colliders >= 4, "{colliders} scene bodies looked at");
    let with_body: Vec<Entity> =
        b.app.world.entities().filter(|e| b.app.world.get_json(*e, "body.Body").is_ok_and(|v| !v.is_null())).collect();
    assert!(with_body.len() >= 20, "{} bodies in the workshop", with_body.len());
    for e in &with_body {
        assert!(b.app.world.remove_by_name(*e, "body.Body").unwrap());
    }
    assert_eq!(motion(&a.app), motion(&b.app));
    for tick in 0..300 {
        step(&mut a.app, 1);
        step(&mut b.app, 1);
        let (ma, mb) = (motion(&a.app), motion(&b.app));
        assert!(ma == mb, "tick {tick}: {}", first_difference(&ma, &mb));
    }
    // In a row above the tool shelf (stage 7: until then at 0.11, where the shelf is now).
    for (i, k) in ["gear_20", "rod_7", "marble", "block", "weight", "wheel", "rope", "crank"].iter().enumerate() {
        let (pos, rot) = ([-0.2 + 0.055 * i as f32, 0.16], 0.3 * i as f32);
        let r = call(&mut a.app, "build.spawn", json!({"kind": k, "pos": pos, "rot": rot, "layer": 0}));
        let ids = old::spawn(&mut b.app, k, pos, rot, 0, None);
        assert_eq!(r["entities"], json!(ids), "{k}");
    }
    for tick in 0..300 {
        step(&mut a.app, 1);
        step(&mut b.app, 1);
        let (ma, mb) = (motion(&a.app), motion(&b.app));
        assert!(ma == mb, "tick {tick} after the spawns: {}", first_difference(&ma, &mb));
    }
}

/// A small generator for scattered poses (the same natively and in wasm).
struct Lcg(u32);
impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }
}

/// The workshop with its kit, and two more of every kind scattered over three layers, parts in
/// parts, with a wall, a pin, a line and a sensor: a cluttered world.
fn clutter(app: &mut App) -> usize {
    let mut rng = Lcg(20261209);
    let mut put = 0;
    for round in 0..2 {
        for (i, k) in kept().enumerate() {
            let pos = [-0.26 + 0.52 * rng.next(), 0.005 + 0.11 * rng.next()];
            let rot = 6.2 * rng.next() - 3.1;
            let layer = ((i + round) % 3) as i32;
            if app.call("build.spawn", json!({"kind": k.name, "pos": pos, "rot": rot, "layer": layer, "force": true})).is_ok() {
                put += 1;
            }
        }
    }
    let fixed = |shape: Value, pos: [f32; 2], rot: f32, more: Value| {
        let mut c = json!({
            "core.Transform2D": {"pos": pos, "rot": rot},
            "physics.RigidBody": {"kind": "fixed"},
            "physics.Collider": {"shape": shape},
        });
        for (k, v) in more.as_object().unwrap() {
            c[k] = v.clone();
        }
        c
    };
    for (name, c) in [
        ("wall", fixed(json!({"cuboid": {"half_extents": [0.004, 0.03]}}), [0.21, 0.06], 0.3, json!({}))),
        ("pin", fixed(json!({"circle": {"radius": 0.006}}), [-0.15, 0.09], 0.0, json!({"physics.DepthLayer": {"index": 1}}))),
        (
            "line",
            fixed(
                json!({"polyline": {"points": [[-0.03, 0.0], [0.0, 0.012], [0.03, 0.0]]}}),
                [0.05, 0.1],
                -0.2,
                json!({"physics.DepthLayer": {"index": 2}}),
            ),
        ),
    ] {
        call(app, "entity.spawn", json!({"name": name, "components": c}));
    }
    let mut sensor = fixed(json!({"circle": {"radius": 0.05}}), [0.0, 0.05], 0.0, json!({}));
    sensor["physics.Collider"]["sensor"] = json!(true);
    call(app, "entity.spawn", json!({"name": "zone", "components": sensor}));
    put
}

/// The room check of every kind over a dense grid of places and turns in a cluttered world: the
/// old check (footprint circles, bar, box, from the old source) and `build::spawn_blockers`
/// name the same bodies at every single spot.
#[test]
fn the_room_check_is_the_old_one_at_every_spot() {
    let mut e = engine(&[], None);
    let app = &mut e.app;
    let put = clutter(app);
    assert!(put >= 28, "{put} parts scattered");
    let parts = app.world.store::<Part>().len();
    assert!(parts >= 60, "{parts} parts");
    const NX: usize = 95;
    const NY: usize = 27;
    let rots = [0.0f32, 0.6, std::f32::consts::FRAC_PI_2, -2.2, 3.0];
    let (mut spots, mut blocked, mut differ) = (0usize, 0usize, Vec::new());
    let t0 = std::time::Instant::now();
    for k in kept() {
        let def = gravivarg::build::kind(app, "test", k.name).unwrap_or_else(|e| panic!("{e}"));
        for layer in 0..4 {
            for rot in rots {
                for iy in 0..NY {
                    for ix in 0..NX {
                        let pos = [-0.282 + 0.006 * ix as f32, -0.021 + 0.006 * iy as f32];
                        let was = old::spawn_blockers(app, k, pos, rot, layer);
                        let now = gravivarg::build::spawn_blockers(app, &def, pos, rot, layer);
                        spots += 1;
                        blocked += usize::from(!was.is_empty());
                        if was != now && differ.len() < 20 {
                            differ.push(format!("{} at {pos:?} rot {rot} layer {layer}: was {was:?}, now {now:?}", k.name));
                        }
                    }
                }
            }
        }
    }
    println!("{spots} spots, {blocked} blocked, in {:?}", t0.elapsed());
    assert!(differ.is_empty(), "the room check moved:\n{}", differ.join("\n"));
    assert!(blocked * 10 > spots && blocked * 10 < spots * 9, "the grid sees both free and taken spots: {blocked} of {spots}");
}

/// The room grid of kinds_v0.json (the workshop's start scene, every kind, 49 x 17 places, three
/// turns, two layers) is what the old room check gives there.
#[test]
fn the_room_grid_of_the_fixture_is_the_old_check() {
    let fx: Value = serde_json::from_str(FIXTURE).unwrap();
    let room = &fx["room"];
    let mut e = engine(&[], None);
    let app = &mut e.app;
    let f = |v: &Value| v.as_f64().unwrap() as f32;
    let (gx, gy) = (&room["grid"]["x"], &room["grid"]["y"]);
    let (x0, dx, nx) = (f(&gx[0]), f(&gx[1]), gx[2].as_u64().unwrap() as usize);
    let (y0, dy, ny) = (f(&gy[0]), f(&gy[1]), gy[2].as_u64().unwrap() as usize);
    let sets: Vec<&str> = room["sets"].as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect();
    let (mut cells, mut wrong) = (0usize, Vec::new());
    assert!(RETIRED.iter().all(|k| room["kinds"].get(k).is_none()), "the room was written again without the retired kinds");
    for k in kept() {
        let rows = room["kinds"][k.name].as_array().unwrap_or_else(|| panic!("{} has no rows", k.name));
        let mut row = rows.iter();
        for lay in room["grid"]["layers"].as_array().unwrap() {
            let (layer, every) = (lay[0].as_i64().unwrap() as i32, lay[1].as_u64().unwrap() as usize);
            for rot in room["grid"]["rots"].as_array().unwrap() {
                for iy in (0..ny).step_by(every) {
                    let recorded: Vec<usize> = row
                        .next()
                        .unwrap()
                        .as_str()
                        .unwrap()
                        .split(' ')
                        .flat_map(|run| {
                            let (i, n) = run.split_once('*').map_or((run, 1), |(i, n)| (i, n.parse().unwrap()));
                            std::iter::repeat_n(i.parse::<usize>().unwrap(), n)
                        })
                        .collect();
                    for (cell, ix) in (0..nx).step_by(every).enumerate() {
                        let pos = [x0 + dx * ix as f32, y0 + dy * iy as f32];
                        let was =
                            old::spawn_blockers(app, k, pos, f(rot), layer).iter().map(|e| e.to_string()).collect::<Vec<_>>().join(",");
                        cells += 1;
                        if sets[recorded[cell]] != was && wrong.len() < 20 {
                            wrong.push(format!(
                                "{} at {pos:?} rot {rot} layer {layer}: recorded [{}], the old check [{was}]",
                                k.name, sets[recorded[cell]]
                            ));
                        }
                    }
                }
            }
        }
        assert!(row.next().is_none(), "{}: rows left over", k.name);
    }
    assert!(cells > 40_000, "{cells} cells");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// ------------------------------------------------------------------------------------ authoring

/// A kind file of one body with `collider` and `components` beside it; `more`: top-level keys.
fn kind_with(collider: Value, components: Value, more: Value) -> String {
    let mut v: Value = serde_json::from_str(&kind_file(collider, more)).unwrap();
    for (k, x) in components.as_object().unwrap() {
        if x.is_null() {
            v["components"].as_object_mut().unwrap().remove(k);
        } else {
            v["components"][k] = x.clone();
        }
    }
    serde_json::to_string_pretty(&v).unwrap()
}

fn kind_names(cat: &Value) -> Vec<String> {
    cat["kinds"].as_array().unwrap().iter().map(|k| k["kind"].as_str().unwrap().to_string()).collect()
}

fn kind_entry<'a>(cat: &'a Value, name: &str) -> &'a Value {
    cat["kinds"].as_array().unwrap().iter().find(|k| k["kind"] == name).unwrap_or_else(|| panic!("no kind {name} in the catalog"))
}

fn skipped_of(reply: &Value) -> Vec<(String, String)> {
    reply["skipped"]
        .as_array()
        .map(|a| a.iter().map(|s| (s["file"].as_str().unwrap().to_string(), s["reason"].as_str().unwrap().to_string())).collect())
        .unwrap_or_default()
}

/// The core package's kinds in toolbox order: the old ones (but the two stage 7 retired), the
/// devices of stage 6 C and the kit of stage 7.
const CORE_ORDER: [&str; 26] = [
    "gear_12",
    "gear_20",
    "gear_32",
    "rod_5",
    "rod_7",
    "rod_11",
    "crank",
    "wheel",
    "marble",
    "drum",
    "block",
    "weight",
    "rope",
    "anchor",
    "motor",
    "battery",
    "electric_motor",
    "wire",
    "button",
    "lamp",
    "torch",
    "weld_rod",
    "screwdriver",
    "screw",
    "bolt",
    "nut",
];

/// What a plain engine (the repository's packages alone) answers: the catalog's core kinds and
/// the materials table.
fn plain_registry() -> (Value, Value) {
    let mut e = engine(&[], Some("none"));
    (call(&mut e.app, "build.catalog", json!({})), call(&mut e.app, "body.materials", json!({})))
}

/// A mod with no Rust: a material, kinds with and without `meta.kind`, a compound, a line and
/// an off-centre collider, a tool item, a kind made of the new material, and a kind that
/// replaces a core kind. All of it is in the catalog at its place, without one warning, and
/// spawns, weighs, lies and is refused room as its files say.
#[test]
fn a_modder_adds_kinds_and_a_material_without_rust() {
    let root = tmp("mod_a");
    let ell = json!({"shape": {"convex_parts": {"parts": [
        [[0.0, 0.0], [0.02, 0.0], [0.02, 0.005], [0.0, 0.005]],
        [[0.0, 0.0], [0.005, 0.0], [0.005, 0.02], [0.0, 0.02]],
    ]}}});
    let files = vec![
        (
            "tables/materials.json".to_string(),
            json!({"doc": "A mod's metal", "materials": {"mithril": {"density": 2000.0, "friction": 0.2, "restitution": 0.1, "look": "pm/aluminium", "tags": ["metal"]}}})
                .to_string(),
        ),
        (kind_path("plain_ball"), kind_file(json!({"shape": {"circle": {"radius": 0.006}}}), json!({}))),
        (
            kind_path("paddle"),
            kind_with(
                json!({"shape": {"cuboid": {"half_extents": [0.02, 0.004]}}}),
                json!({"build.Part": {"sockets": [[-0.016, 0.0], [0.016, 0.0]]}}),
                json!({"doc": "A paddle", "meta": {"kind": {"order": 15, "radius": 0.021, "bar": [-0.016, 0.016, 0.004]}}}),
            ),
        ),
        (kind_path("ell"), kind_file(ell, json!({"doc": "An angle bracket"}))),
        (kind_path("zigzag"), kind_file(json!({"shape": {"polyline": {"points": [[-0.012, 0.0], [-0.004, 0.006], [0.004, 0.0], [0.012, 0.006]]}}}), json!({}))),
        (kind_path("offset_disc"), kind_file(json!({"shape": {"circle": {"radius": 0.006}}, "offset": [0.01, 0.003]}), json!({}))),
        (
            kind_path("mithril_bar"),
            kind_with(
                json!({"shape": {"cuboid": {"half_extents": [0.01, 0.005]}}}),
                json!({"body.Body": {"material": "mithril", "volume": 2.0e-6}, "physics.MassProps": null}),
                json!({"doc": "A bar of mithril"}),
            ),
        ),
        (kind_path("pick"), kind_file(json!({"shape": {"circle": {"radius": 0.003}}}), json!({"meta": {"kind": {"item": true, "order": 200}}}))),
        (
            kind_path("wheel"),
            kind_with(
                json!({"shape": {"circle": {"radius": 0.015}}, "friction": 1.0}),
                json!({"build.Part": {"sockets": [[0.0, 0.0]]}}),
                json!({"doc": "Small wheel", "meta": {"kind": {"order": 80, "radius": 0.015}}}),
            ),
        ),
    ];
    package(&root, "mod_a", &files);
    let (plain, _) = plain_registry();
    let cursor = gv_core::log::cursor();
    let mut e = floor(&[&root]);
    let app = &mut e.app;
    assert!(app.loading().is_empty());
    for target in ["build", "body"] {
        assert_eq!(logs(app, cursor, "warn", target, "mod_a"), Vec::<String>::new(), "no warning about good content ({target})");
    }
    let cat = call(app, "build.catalog", json!({}));
    assert!(skipped_of(&cat).is_empty(), "{:?}", skipped_of(&cat));
    let want: Vec<&str> = [
        "gear_12",
        "paddle",
        "gear_20",
        "gear_32",
        "rod_5",
        "rod_7",
        "rod_11",
        "crank",
        "wheel",
        "marble",
        "drum",
        "block",
        "weight",
        "rope",
        "anchor",
        "motor",
        "battery",
        "electric_motor",
        "pick",
        "wire",
        "button",
        "lamp",
        "torch",
        "weld_rod",
        "screwdriver",
        "screw",
        "bolt",
        "nut",
        "ell",
        "mithril_bar",
        "offset_disc",
        "plain_ball",
        "zigzag",
    ]
    .to_vec();
    assert_eq!(kind_names(&cat), want, "toolbox order: by `order`, then the ones without, by name");
    // Core's other kinds are what they are without the mod.
    for k in CORE_ORDER.iter().filter(|k| **k != "wheel") {
        assert_eq!(canon(kind_entry(&cat, k)), canon(kind_entry(&plain, k)), "{k}");
    }
    let f = |v: &Value| v.as_f64().unwrap_or_else(|| panic!("a number, got {v}")) as f32;
    let wheel = kind_entry(&cat, "wheel");
    assert_eq!(
        (wheel["source"].as_str(), wheel["package"].as_str(), wheel["doc"].as_str()),
        (Some("mod_a:/prefabs/kinds/wheel.prefab.json"), Some("mod_a"), Some("Small wheel"))
    );
    assert_eq!(f(&wheel["radius"]), 0.015);
    let ball = kind_entry(&cat, "plain_ball");
    assert_eq!((f(&ball["box"][0]), f(&ball["box"][1])), (0.006, 0.006), "{ball}");
    assert!(ball.get("box_center").is_none_or(Value::is_null), "{ball}");
    assert!((f(&ball["radius"]) - 0.006 * 2f32.sqrt()).abs() < 1e-7, "{ball}");
    assert_eq!((&ball["item"], &ball["sockets"], &ball["bar"]), (&json!(false), &json!([]), &Value::Null));
    let disc = kind_entry(&cat, "offset_disc");
    assert!((f(&disc["box_center"][0]) - 0.01).abs() < 1e-7 && (f(&disc["box_center"][1]) - 0.003).abs() < 1e-7, "{disc}");
    assert!((f(&disc["box"][0]) - 0.006).abs() < 1e-7 && (f(&disc["box"][1]) - 0.006).abs() < 1e-7, "{disc}");
    assert!((f(&disc["radius"]) - (0.016f32 * 0.016 + 0.009 * 0.009).sqrt()).abs() < 1e-6, "{disc}");
    let l = kind_entry(&cat, "ell");
    assert!((f(&l["box"][0]) - 0.01).abs() < 1e-7 && (f(&l["box_center"][1]) - 0.01).abs() < 1e-7, "{l}");
    let paddle = kind_entry(&cat, "paddle");
    assert_eq!(canon(&paddle["bar"]), canon(&json!([-0.016f32, 0.016f32, 0.004f32])), "{paddle}");
    assert_eq!(canon(&paddle["sockets"]), canon(&json!([[-0.016f32, 0.0f32], [0.016f32, 0.0f32]])));
    assert_eq!(kind_entry(&cat, "pick")["item"], json!(true));
    let shown = call(app, "scene.prefab_info", json!({"prefab": kind_entry(&cat, "ell")["source"]}));
    assert!(serde_json::to_string(&shown).unwrap().contains("An angle bracket"), "scene.prefab_info shows the kind file: {shown}");
    // The material.
    let table = call(app, "body.materials", json!({}));
    assert_eq!(table["default"], "steel");
    assert_eq!(
        canon(&table["materials"]["mithril"]),
        canon(
            &json!({"density": 2000.0f32, "friction": 0.2f32, "restitution": 0.1f32, "look": "pm/aluminium", "tags": ["metal"], "effects": {}, "props": {}})
        )
    );
    assert_eq!(table["materials"].as_object().unwrap().len(), 10);
    // Every new kind spawns as a part of its kind, dressed like any part.
    let mut made_parts = Vec::new();
    for (i, k) in ["paddle", "pick", "ell", "mithril_bar", "offset_disc", "plain_ball", "zigzag", "wheel"].iter().enumerate() {
        let layer = (i % 3) as i32;
        let r = call(app, "build.spawn", json!({"kind": k, "pos": [-0.3 + 0.08 * i as f32, 0.05], "rot": 0.2 * i as f32, "layer": layer}));
        let e = ent(&r["entity"]);
        let part = app.world.get::<Part>(e).map(|p| p.clone()).unwrap();
        assert_eq!(part.kind, *k);
        assert_eq!(app.world.get::<DepthLayer>(e).map(|d| d.index), Some(layer), "{k}");
        assert_eq!(app.world.get::<RigidBody>(e).map(|b| b.soft_ccd), Some(0.085), "{k}");
        assert_eq!(app.world.get::<Visual>(e).map(|v| v.z), Some(layer as f32 * 0.008), "{k}");
        made_parts.push((*k, e));
    }
    let bar = made_parts.iter().find(|(k, _)| *k == "mithril_bar").unwrap().1;
    let mass = app.world.get::<MassProps>(bar).map(|m| m.clone()).expect("a body with a volume has a mass");
    assert_eq!(mass.mass, 2000.0f32 * 2.0e-6);
    let col = app.world.get::<Collider>(bar).map(|c| c.clone()).unwrap();
    assert_eq!((col.friction, col.restitution), (0.2, 0.1));
    let info = call(app, "body.info", json!({"entity": bar}));
    assert_eq!((&info["known"], &info["resolved"]), (&json!(true), &json!("mithril")), "{info}");
    let small = made_parts.iter().find(|(k, _)| *k == "wheel").unwrap().1;
    assert_eq!(app.world.get_json(small, "physics.Collider").unwrap()["shape"]["circle"]["radius"].as_f64().map(|r| r as f32), Some(0.015));
    // A new kind that is a tool item has no use of its own, and says so.
    let pick = made_parts.iter().find(|(k, _)| *k == "pick").unwrap().1;
    let refused = app.call("build.use", json!({"item": pick})).expect_err("a pick has no use");
    assert!(refused.to_string().contains("pick"), "{refused}");
    // They fall onto the floor and lie there.
    step(app, 240);
    for (k, e) in &made_parts {
        let t = app.world.get::<Transform2D>(*e).map(|t| *t).unwrap_or_else(|| panic!("{k} is gone"));
        assert!(t.pos[1] > -0.012 && t.pos[1] < 0.03, "{k} lies at {:?}", t.pos);
    }
    assert_eq!(call(app, "physics.overlaps", json!({"min_depth": 0.001}))["count"], 0);
    // Room: a second ball beside the first is fine, one into it is refused and says by what.
    let first = ent(&call(app, "build.spawn", json!({"kind": "plain_ball", "pos": [0.0, 1.0], "layer": 4}))["entity"]);
    call(app, "build.spawn", json!({"kind": "plain_ball", "pos": [0.0125, 1.0], "layer": 4}));
    call(app, "build.spawn", json!({"kind": "plain_ball", "pos": [0.005, 1.0], "layer": 5}));
    let no_room =
        app.call("build.spawn", json!({"kind": "plain_ball", "pos": [-0.011, 1.0], "layer": 4})).expect_err("into the first ball");
    assert_eq!(no_room.data["blocked_by"], json!([first]), "{no_room}");
}

/// Kinds whose `body.Body` states a volume that gives no mass a body can have (1e6 m³ of
/// steel is 7.85e9 kg, 1e-30 m³ is 7.85e-27 kg; physics takes 1e-9..=1e9 kg). Whether a volume
/// gives a mass depends on the world's table, so the files are kinds; a part of one keeps the
/// mass physics gives its collider and says so: one warning per kind (target `build`) that
/// names it, and `problem` of its `body.info`. Never a part that weighs something else than
/// its file says without a word.
#[test]
fn a_kind_whose_volume_gives_no_mass_says_so_when_it_is_spawned() {
    let root = tmp("volumes");
    let body = |volume: f64| {
        kind_with(
            json!({"shape": {"circle": {"radius": 0.005}}}),
            json!({"body.Body": {"material": "steel", "volume": volume}, "physics.MassProps": null}),
            json!({}),
        )
    };
    package(
        &root,
        "volumes",
        &[(kind_path("too_heavy"), body(1.0e6)), (kind_path("too_light"), body(1.0e-30)), (kind_path("fine"), body(1.0e-6))],
    );
    let mut e = space(&[&root]);
    let app = &mut e.app;
    let cat = call(app, "build.catalog", json!({}));
    assert!(skipped_of(&cat).is_empty(), "{:?}", skipped_of(&cat));
    for (i, k) in ["fine", "too_heavy", "too_light"].into_iter().enumerate() {
        let before = gv_core::log::cursor();
        let mut parts = Vec::new();
        for n in 0..3 {
            let r = call(app, "build.spawn", json!({"kind": k, "pos": [0.1 * i as f32, 0.05 * n as f32]}));
            parts.push(ent(&r["entity"]));
        }
        step(app, 2);
        let said = logs(app, before, "warn", "build", &format!("kind '{k}'"));
        let info = call(app, "body.info", json!({"entity": parts[0]}));
        let weighs = call(app, "physics.body", json!({"entity": parts[0]}))["mass"].as_f64().unwrap();
        let stated = info["density"].as_f64().unwrap() * info["volume"].as_f64().unwrap();
        if k == "fine" {
            assert!((weighs - stated).abs() <= 1e-5 * stated, "{k}: weighs {weighs}, its file says {stated}");
            assert!(said.is_empty() && info["problem"].is_null(), "{k}: {said:?} {info}");
            continue;
        }
        assert!((weighs - stated).abs() > 1e-5 * stated, "{k}: weighs {weighs}");
        assert_eq!(said.len(), 1, "{k}: one warning for three parts: {said:?}");
        assert!(said[0].contains("does not weigh what its file says") && said[0].contains("is not a mass a body can have"), "{}", said[0]);
        let problem = info["problem"].as_str().unwrap_or_else(|| panic!("{k}: no problem in {info}"));
        assert!(said[0].ends_with(problem), "the warning says what body.info says: {} / {problem}", said[0]);
        assert_eq!(app.world.get::<MassProps>(parts[0]).map(|m| m.mass), None, "{k}: nothing physics refuses is stored");
    }
}

/// Kind files a careless or hostile author can write, next to one good kind. The names that
/// become kinds anyway (their content is odd, not broken).
const ODD_BUT_KINDS: [&str; 27] = [
    "0",
    "_",
    "bar_point",
    "body_array",
    "body_unknown_material",
    "body_volume_huge",
    "body_volume_tiny",
    "box_tiny",
    "col_polyline_same",
    "col_radius_tiny",
    "col_rot_1e38",
    "dup_collider",
    "good_one",
    "has_anchor",
    "has_destroy",
    "has_fastener",
    "has_layer",
    "has_name",
    "has_script",
    "has_velocity",
    "meta_kind_array",
    "nest_7",
    "order_max",
    "order_min",
    "radius_tiny",
    "sensor",
    "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
];

fn hostile_kind_files() -> Vec<(String, String)> {
    let circle = || json!({"shape": {"circle": {"radius": 0.005}}});
    let entity = |components: Value| serde_json::to_string(&json!({"components": components})).unwrap();
    let body = |more: Value| {
        let mut c = json!({"physics.RigidBody": {"kind": "dynamic"}, "physics.Collider": circle()});
        for (k, x) in more.as_object().unwrap() {
            c[k] = x.clone();
        }
        entity(c)
    };
    let with_meta = |meta: Value| kind_file(circle(), json!({"meta": {"kind": meta}}));
    let col = |shape: Value| kind_file(json!({"shape": shape}), json!({}));
    let files: Vec<(String, String)> = vec![
        ("zero_bytes".into(), String::new()),
        ("spaces_only".into(), "   \n".into()),
        ("json_null".into(), "null".into()),
        ("json_array".into(), "[]".into()),
        ("json_number".into(), "42".into()),
        ("json_string".into(), "\"hello\"".into()),
        ("empty_object".into(), "{}".into()),
        ("bom".into(), format!("\u{feff}{}", kind_file(circle(), json!({})))),
        ("meta_number".into(), kind_file(circle(), json!({"meta": 5}))),
        ("meta_kind_null".into(), kind_file(circle(), json!({"meta": {"kind": null}}))),
        ("meta_kind_array".into(), kind_file(circle(), json!({"meta": {"kind": []}}))),
        ("meta_kind_string".into(), kind_file(circle(), json!({"meta": {"kind": "gear"}}))),
        ("radius_nan_string".into(), with_meta(json!({"radius": "NaN"}))),
        ("radius_inf_string".into(), with_meta(json!({"radius": "Infinity"}))),
        ("radius_1e38".into(), with_meta(json!({"radius": 1e38}))),
        ("radius_1e39".into(), with_meta(json!({"radius": 1e39}))),
        ("radius_neg".into(), with_meta(json!({"radius": -0.01}))),
        ("radius_neg_zero".into(), with_meta(json!({"radius": -0.0}))),
        ("radius_tiny".into(), with_meta(json!({"radius": 1e-45}))),
        ("box_zero".into(), with_meta(json!({"box": [0.0, 0.0]}))),
        ("box_tiny".into(), with_meta(json!({"box": [1e-30, 1e-30]}))),
        ("bar_zero".into(), with_meta(json!({"bar": [0.0, 0.0, 0.0]}))),
        ("bar_point".into(), with_meta(json!({"bar": [0.0, 0.0, 0.005]}))),
        ("bar_nan".into(), with_meta(json!({"bar": ["NaN", 0.0, 0.005]}))),
        ("bar_two".into(), with_meta(json!({"bar": [0.0, 0.01]}))),
        ("bar_tiny_r".into(), with_meta(json!({"bar": [0.0, 1e-30, 1e-38]}))),
        ("order_float".into(), with_meta(json!({"order": 1.5}))),
        ("order_huge".into(), with_meta(json!({"order": 1e30}))),
        ("order_min".into(), with_meta(json!({"order": i64::MIN}))),
        ("order_max".into(), with_meta(json!({"order": i64::MAX}))),
        ("order_u64".into(), with_meta(json!({"order": u64::MAX}))),
        ("item_string".into(), with_meta(json!({"item": "yes"}))),
        ("col_radius_1e38".into(), col(json!({"circle": {"radius": 1e38}}))),
        ("col_radius_1e39".into(), col(json!({"circle": {"radius": 1e39}}))),
        ("col_radius_tiny".into(), col(json!({"circle": {"radius": 1e-40}}))),
        ("col_cuboid_1e38".into(), col(json!({"cuboid": {"half_extents": [1e38, 1e38]}}))),
        ("col_cuboid_3e38".into(), col(json!({"cuboid": {"half_extents": [3e38, 3e38]}}))),
        ("col_poly_1e38".into(), col(json!({"polygon": {"points": [[0.0, 0.0], [1e38, 0.0], [0.0, 1e38]]}}))),
        ("col_poly_3e38".into(), col(json!({"polygon": {"points": [[-3e38, -3e38], [3e38, -3e38], [0.0, 3e38]]}}))),
        ("col_poly_mixed".into(), col(json!({"polygon": {"points": [[0.0, 0.0], [1e-3, 0.0], [0.0, 3e38]]}}))),
        ("col_parts_1e38".into(), col(json!({"convex_parts": {"parts": [[[0.0, 0.0], [1e38, 0.0], [0.0, 1e38]], [[0.0, 0.0], [-1e38, 0.0], [0.0, -1e38]]]}}))),
        ("col_polyline_1e38".into(), col(json!({"polyline": {"points": [[0.0, 0.0], [3e38, 3e38], [-3e38, 3e38]]}}))),
        ("col_polyline_one".into(), col(json!({"polyline": {"points": [[0.0, 0.0]]}}))),
        ("col_polyline_same".into(), col(json!({"polyline": {"points": [[0.0, 0.0], [0.0, 0.0]]}}))),
        ("col_segment_3e38".into(), col(json!({"segment": {"a": [-3e38, 0.0], "b": [3e38, 0.0]}}))),
        ("col_capsule_1e38".into(), col(json!({"capsule": {"half_height": 3e38, "radius": 3e38}}))),
        ("col_offset_1e38".into(), kind_file(json!({"shape": {"circle": {"radius": 0.005}}, "offset": [3e38, 3e38]}), json!({}))),
        ("col_rot_1e38".into(), kind_file(json!({"shape": {"cuboid": {"half_extents": [0.01, 0.002]}}, "rotation": 3e38}), json!({}))),
        ("col_asset_dir".into(), col(json!({"asset": {"path": "core:/colliders"}}))),
        ("col_asset_notcol".into(), col(json!({"asset": {"path": "core:/prefabs/marker.prefab.json"}}))),
        ("col_asset_badpath".into(), col(json!({"asset": {"path": "../../etc/passwd"}}))),
        ("col_asset_empty".into(), col(json!({"asset": {"path": ""}}))),
        ("mass_1e39".into(), body(json!({"physics.MassProps": {"mass": 1e39}}))),
        ("mass_nan".into(), body(json!({"physics.MassProps": {"mass": "NaN"}}))),
        ("mass_zero".into(), body(json!({"physics.MassProps": {"mass": 0.0}}))),
        ("body_volume_zero".into(), body(json!({"body.Body": {"material": "steel", "volume": 0.0}}))),
        ("body_volume_huge".into(), body(json!({"body.Body": {"material": "steel", "volume": 1e6}}))),
        ("body_volume_tiny".into(), body(json!({"body.Body": {"material": "steel", "volume": 1e-30}}))),
        ("body_material_long".into(), body(json!({"body.Body": {"material": "x".repeat(300)}}))),
        ("body_unknown_material".into(), body(json!({"body.Body": {"material": "unobtainium", "volume": 1e-6}}))),
        ("body_array".into(), body(json!({"body.Body": []}))),
        ("has_hand".into(), body(json!({"hand.Hand": {}}))),
        ("has_anchor".into(), body(json!({"build.Anchor": {"local": [0.0, 0.0], "layer": 0}}))),
        ("has_fastener".into(), body(json!({"build.Fastener": {"kind": "weld"}}))),
        ("has_destroy".into(), body(json!({"body.Destroy": {}}))),
        ("has_layer".into(), body(json!({"physics.DepthLayer": {"index": 99}}))),
        ("has_name".into(), body(json!({"core.Name": "the_bench"}))),
        ("has_velocity".into(), body(json!({"physics.Velocity": {"linvel": [1e30, 0.0], "angvel": 0.0}}))),
        ("has_script".into(), body(json!({"script.Script": {"src": "core:/scripts/nope.luau"}}))),
        ("sensor".into(), kind_file(json!({"shape": {"circle": {"radius": 0.005}}, "sensor": true}), json!({}))),
        ("kinematic".into(), entity(json!({"physics.RigidBody": {"kind": "kinematic_velocity"}, "physics.Collider": circle()}))),
        ("vars_required".into(), serde_json::to_string(&json!({"vars": {"x": null}, "components": {"physics.RigidBody": {}, "physics.Collider": circle()}})).unwrap()),
        ("vars_unknown".into(), serde_json::to_string(&json!({"components": {"physics.RigidBody": {}, "physics.Collider": {"shape": {"circle": {"radius": "{{r}}"}}}}})).unwrap()),
        ("ref_unknown".into(), body(json!({"physics.Joint": {"a": "@nobody", "b": "@nobody", "kind": {"fixed": {}}}}))),
        ("unknown_top".into(), serde_json::to_string(&json!({"componentz": {}, "components": {"physics.RigidBody": {}, "physics.Collider": circle()}})).unwrap()),
        ("self_nest".into(), json!({"entities": [{"prefab": "junk2:/prefabs/kinds/self_nest.prefab.json"}]}).to_string()),
        ("nest_missing".into(), json!({"entities": [{"prefab": "junk2:/prefabs/nope.prefab.json"}]}).to_string()),
        ("nest_bad_path".into(), json!({"entities": [{"prefab": "not a path"}]}).to_string()),
        ("nest_9".into(), json!({"entities": [{"prefab": "junk2:/prefabs/deep/d1.prefab.json"}]}).to_string()),
        ("nest_7".into(), json!({"entities": [{"prefab": "junk2:/prefabs/deep/d3.prefab.json"}]}).to_string()),
        ("dup_components".into(), "{\"components\": {\"physics.RigidBody\": {}, \"physics.Collider\": {\"shape\": {\"circle\": {\"radius\": 0.005}}}}, \"components\": {}}".into()),
        ("dup_collider".into(), "{\"components\": {\"physics.RigidBody\": {}, \"physics.Collider\": {\"shape\": {\"circle\": {\"radius\": 0.005}}}, \"physics.Collider\": {\"shape\": {\"circle\": {\"radius\": 0.5}}}}}".into()),
        ("deep_json".into(), format!("{}{}", "[".repeat(5000), "]".repeat(5000))),
        ("UPPER".into(), kind_file(circle(), json!({}))),
        ("with.dot".into(), kind_file(circle(), json!({}))),
        ("with space".into(), kind_file(circle(), json!({}))),
        ("юникод".into(), kind_file(circle(), json!({}))),
        ("x".repeat(200), kind_file(circle(), json!({}))),
        ("x".repeat(64), kind_file(circle(), json!({}))),
        ("x".repeat(65), kind_file(circle(), json!({}))),
        ("0".into(), kind_file(circle(), json!({}))),
        ("_".into(), kind_file(circle(), json!({}))),
        ("gear_20".into(), "garbage".into()),
    ];
    files
}

/// Every broken kind file is skipped with its own reason and exactly one warning that names it;
/// nothing panics, loading is not held, the good kind beside them and core's kinds are there
/// untouched, and the odd files that do become kinds spawn and run.
#[test]
fn hostile_kind_files_are_skipped_one_by_one() {
    let root = tmp("junk2");
    let files = hostile_kind_files();
    let names: Vec<String> = files.iter().map(|(n, _)| n.clone()).collect();
    let mut written: Vec<(String, String)> = files.into_iter().map(|(n, t)| (kind_path(&n), t)).collect();
    // d1 -> d2 -> ... -> d9 (a body): nest_9 goes nine deep, nest_7 seven.
    for i in 1..9 {
        written.push((
            format!("prefabs/deep/d{i}.prefab.json"),
            json!({"entities": [{"prefab": format!("junk2:/prefabs/deep/d{}.prefab.json", i + 1)}]}).to_string(),
        ));
    }
    let good = kind_file(json!({"shape": {"circle": {"radius": 0.005}}}), json!({"doc": "good"}));
    written.push(("prefabs/deep/d9.prefab.json".into(), good.clone()));
    written.push((kind_path("good_one"), good.clone()));
    // A kind file in a folder below prefabs/kinds/: a name with a slash.
    written.push(("prefabs/kinds/sub/in_a_folder.prefab.json".into(), good));
    // Two bodies, half a body, a room of zero.
    let ball = json!({"physics.RigidBody": {"kind": "dynamic"}, "physics.Collider": {"shape": {"circle": {"radius": 0.005}}}});
    written.push((kind_path("two_bodies"), json!({"entities": [{"components": ball.clone()}, {"components": ball.clone()}]}).to_string()));
    written.push((kind_path("no_collider"), json!({"components": {"physics.RigidBody": {"kind": "dynamic"}}}).to_string()));
    written.push((kind_path("no_rigid_body"), json!({"components": {"physics.Collider": ball["physics.Collider"]}}).to_string()));
    written.push((kind_path("radius_zero"), kind_file(ball["physics.Collider"].clone(), json!({"meta": {"kind": {"radius": 0.0}}}))));
    let more = ["sub/in_a_folder", "two_bodies", "no_collider", "no_rigid_body", "radius_zero"];
    package(&root, "junk2", &written);

    let (plain, _) = plain_registry();
    let cursor = gv_core::log::cursor();
    let mut e = space(&[&root]);
    let app = &mut e.app;
    assert!(app.loading().is_empty(), "loading is not held: {:?}", app.loading());
    let cat = call(app, "build.catalog", json!({}));
    let kinds = kind_names(&cat);
    // Core's kinds: all there, in order, each what it is without the junk (junk2's gear_20 is
    // garbage: core's stays).
    let of = |package: bool| -> Vec<&str> {
        cat["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|k| (k["package"] == "junk2") == package)
            .map(|k| k["kind"].as_str().unwrap())
            .collect()
    };
    assert_eq!(of(false), CORE_ORDER);
    for k in CORE_ORDER {
        assert_eq!(canon(kind_entry(&cat, k)), canon(kind_entry(&plain, k)), "{k}");
    }
    assert_eq!(kinds.len(), CORE_ORDER.len() + ODD_BUT_KINDS.len());
    let mine: BTreeSet<&str> = of(true).into_iter().collect();
    assert_eq!(mine, ODD_BUT_KINDS.iter().copied().collect::<BTreeSet<_>>(), "the files that became kinds");
    assert_eq!(kind_entry(&cat, "good_one")["doc"], "good");
    // Every other file: skipped, with a reason, and one warning that names the file.
    let skipped = skipped_of(&cat);
    let warnings = logs(app, cursor, "warn", "build", "junk2:/");
    let mut wrong = Vec::new();
    for n in names.iter().map(String::as_str).chain(more).filter(|n| !ODD_BUT_KINDS.contains(n)) {
        let file = format!("junk2:/{}", kind_path(n));
        let reasons: Vec<&String> = skipped.iter().filter(|(f, _)| *f == file).map(|(_, r)| r).collect();
        let said = warnings.iter().filter(|w| w.contains(&file)).count();
        if reasons.len() != 1 || reasons[0].trim().is_empty() || said != 1 {
            wrong.push(format!("{file}: {} entries in `skipped` ({reasons:?}), {said} warnings", reasons.len()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(warnings.len(), skipped.len(), "one warning per skipped file");
    // A skipped name is an unknown kind, and the error says why its file was skipped.
    let err = app.call("build.spawn", json!({"kind": "radius_neg", "pos": [0.0, 0.0]})).expect_err("radius_neg is no kind");
    assert!(
        err.to_string().contains("unknown kind") && serde_json::to_string(&err.data).unwrap().contains("radius_neg.prefab.json"),
        "{err} {:?}",
        err.data
    );
    let two = skipped.iter().find(|(f, _)| f.ends_with("/two_bodies.prefab.json")).map(|(_, r)| r.as_str()).unwrap_or_default();
    // Two bodies are a machine kind (docs/systems/machine.md, "Machine kinds"): these two are
    // not joined (bound or tied), so they are no machine either.
    assert!(two.contains("is not joined to") && two.contains("a machine kind is one thing"), "{two}");
    // Names no file can have: an error that says so, each time.
    let long = "x".repeat(300);
    for name in [long.as_str(), "../../etc/passwd", "gear_20/../gear_12", "with.dot", "", "gear_20 ", "GEAR_20", "sub/in_a_folder", "NaN"] {
        let err = app.call("build.spawn", json!({"kind": name, "pos": [0.0, 5.0]})).expect_err(name);
        assert!(err.to_string().contains("unknown kind"), "{name}: {err}");
        assert!(
            serde_json::to_string(&err.data).unwrap().len() < 30_000,
            "{name}: an error of {} bytes",
            serde_json::to_string(&err.data).unwrap().len()
        );
    }
    // The odd ones spawn and run.
    for (i, k) in ODD_BUT_KINDS.iter().enumerate() {
        let r = app.call("build.spawn", json!({"kind": k, "pos": [-3.0 + 0.2 * i as f32, 3.0 + 1.5 * (i % 2) as f32], "layer": i % 8}));
        assert!(r.is_ok(), "{k}: {}", r.unwrap_err());
    }
    step(app, 30);
    let state = call(app, "build.state", json!({}));
    assert!(state["parts"].as_array().unwrap().len() >= 25, "{}", state["parts"].as_array().unwrap().len());
    for p in state["parts"].as_array().unwrap() {
        call(app, "build.delete", json!({"entity": p["entity"]}));
    }
    step(app, 2);
    assert_eq!(logs(app, cursor, "warn", "build", "junk2:/").len(), skipped.len(), "no warning is repeated");
}

fn table_of(v: Value) -> String {
    serde_json::to_string(&v).unwrap()
}

fn hostile_tables() -> Vec<(&'static str, String)> {
    let mat = |density: Value| json!({"density": density, "friction": 0.5});
    vec![
        ("b_zero_bytes", String::new()),
        ("b_broken", "{\"materials\": {".into()),
        ("b_null", "null".into()),
        ("b_mats_array", table_of(json!({"materials": []}))),
        ("b_unknown_field", table_of(json!({"materialz": {}}))),
        ("b_default_missing", table_of(json!({"default": "nope"}))),
        ("b_default_empty", table_of(json!({"default": ""}))),
        ("b_default_number", table_of(json!({"default": 5}))),
        ("b_dup_default", "{\"default\": \"steel\", \"default\": \"iron\"}".into()),
        ("b_name_upper", table_of(json!({"materials": {"Steel": mat(json!(1.0))}}))),
        ("b_name_space", table_of(json!({"materials": {"my steel": mat(json!(1.0))}}))),
        ("b_name_empty", table_of(json!({"materials": {"": mat(json!(1.0))}}))),
        ("b_name_long", table_of(json!({"materials": {"x".repeat(300): mat(json!(1.0))}}))),
        ("b_density_nan", table_of(json!({"materials": {"m1": mat(json!("NaN"))}}))),
        ("b_density_neg", table_of(json!({"materials": {"m2": mat(json!(-1.0))}}))),
        ("b_density_zero", table_of(json!({"materials": {"m3": mat(json!(0.0))}}))),
        ("b_density_1e39", table_of(json!({"materials": {"m4": mat(json!(1e39))}}))),
        ("b_density_1e38", table_of(json!({"materials": {"m5": mat(json!(1e38))}}))),
        ("b_friction_neg", table_of(json!({"materials": {"m6": {"density": 1.0, "friction": -0.5}}}))),
        ("b_friction_missing", table_of(json!({"materials": {"m7": {"density": 1.0}}}))),
        ("b_restitution_2", table_of(json!({"materials": {"m8": {"density": 1.0, "friction": 0.5, "restitution": 2.0}}}))),
        ("b_look_long", table_of(json!({"materials": {"m9": {"density": 1.0, "friction": 0.5, "look": "y".repeat(100000)}}}))),
        (
            "b_tags_many",
            table_of(
                json!({"materials": {"m10": {"density": 1.0, "friction": 0.5, "tags": (0..33).map(|i| format!("t{i}")).collect::<Vec<_>>()}}}),
            ),
        ),
        ("b_tag_empty", table_of(json!({"materials": {"m11": {"density": 1.0, "friction": 0.5, "tags": [""]}}}))),
        ("b_props_nan", table_of(json!({"materials": {"m12": {"density": 1.0, "friction": 0.5, "props": {"x": "NaN"}}}}))),
        ("b_props_1e39", table_of(json!({"materials": {"m13": {"density": 1.0, "friction": 0.5, "props": {"x": 1e39}}}}))),
        ("b_effects_empty_key", table_of(json!({"materials": {"m14": {"density": 1.0, "friction": 0.5, "effects": {"": "boom"}}}}))),
        ("b_material_typo", table_of(json!({"materials": {"m15": {"density": 1.0, "friction": 0.5, "frictoin": 0.5}}}))),
        (
            "b_one_bad_among_good",
            table_of(json!({"materials": {"good1": mat(json!(100.0)), "Bad One": mat(json!(100.0)), "good2": mat(json!(100.0))}})),
        ),
        ("b_steel_broken", table_of(json!({"materials": {"steel": {"density": -5.0, "friction": 0.5}}}))),
    ]
}

/// Broken and hostile `tables/materials.json` files, each in a package of its own, between a
/// good mod before them and good mods after: each is left out with one warning that names it,
/// the good ones count, core's materials are what they are without them, nothing waits.
#[test]
fn hostile_material_tables_are_left_out_one_by_one() {
    let root = tmp("tables");
    let many = |n: usize, prefix: &str| -> String {
        let m: serde_json::Map<String, Value> =
            (0..n).map(|i| (format!("{prefix}{i}"), json!({"density": 1000.0 + i as f64, "friction": 0.5}))).collect();
        table_of(json!({"materials": m}))
    };
    let tables = hostile_tables();
    package(
        &root,
        "a_ok",
        &[("tables/materials.json".into(), table_of(json!({"materials": {"mithril": {"density": 2000.0, "friction": 0.2}}})))],
    );
    for (id, text) in &tables {
        package(&root, id, &[("tables/materials.json".into(), text.clone())]);
    }
    // 300 materials in one file are too many; 240 fit; ten more after them do not.
    package(&root, "c_many_300", &[("tables/materials.json".into(), many(300, "q"))]);
    package(&root, "d_many_240", &[("tables/materials.json".into(), many(240, "r"))]);
    package(&root, "e_many_10", &[("tables/materials.json".into(), many(10, "s"))]);
    package(
        &root,
        "f_last",
        &[("tables/materials.json".into(), table_of(json!({"materials": {"adamant": {"density": 9000.0, "friction": 0.7}}})))],
    );
    let bar = kind_with(
        json!({"shape": {"cuboid": {"half_extents": [0.01, 0.005]}}}),
        json!({"body.Body": {"material": "adamant", "volume": 2.0e-6}, "physics.MassProps": null}),
        json!({}),
    );
    package(&root, "z_kinds", &[(kind_path("adamant_bar"), bar)]);

    let (_, plain) = plain_registry();
    let cursor = gv_core::log::cursor();
    let mut e = space(&[&root]);
    let app = &mut e.app;
    assert!(app.loading().is_empty(), "loading is not held: {:?}", app.loading());
    let t = call(app, "body.materials", json!({}));
    let skipped = skipped_of(&t);
    let ids: Vec<String> = tables
        .iter()
        .map(|(id, _)| *id)
        .chain(["a_ok", "c_many_300", "d_many_240", "e_many_10", "f_last"])
        .map(|id| format!("{id}:/"))
        .collect();
    let mine = |app: &mut App| -> Vec<String> {
        logs(app, cursor, "warn", "body", ":/tables/materials.json").into_iter().filter(|w| ids.iter().any(|id| w.contains(id))).collect()
    };
    let warnings = mine(app);
    let mut wrong = Vec::new();
    for id in tables.iter().map(|(id, _)| *id).chain(["c_many_300", "e_many_10"]) {
        let file = format!("{id}:/tables/materials.json");
        let reasons = skipped.iter().filter(|(f, r)| *f == file && !r.trim().is_empty()).count();
        let said = warnings.iter().filter(|w| w.contains(&file)).count();
        if reasons != 1 || said != 1 {
            wrong.push(format!("{file}: {reasons} entries in `skipped`, {said} warnings"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(skipped.len(), tables.len() + 2, "{skipped:?}");
    assert_eq!(warnings.len(), skipped.len(), "one warning per file left out");
    // The good ones count, core's are untouched.
    let mats = t["materials"].as_object().unwrap();
    assert_eq!(t["default"], "steel");
    assert_eq!(mats.len(), 9 + 1 + 240 + 1);
    for (name, m) in plain["materials"].as_object().unwrap() {
        assert_eq!(canon(&mats[name]), canon(m), "{name}");
    }
    assert!(mats.contains_key("mithril") && mats.contains_key("adamant") && mats.contains_key("r239"));
    assert!(!mats.contains_key("good1") && !mats.contains_key("q0") && !mats.contains_key("s0"));
    // A kind of a material stated after all of them weighs as it says; core's weigh as ever.
    let bar = ent(&call(app, "build.spawn", json!({"kind": "adamant_bar", "pos": [0.0, 0.0]}))["entity"]);
    assert_eq!(app.world.get::<MassProps>(bar).map(|m| m.mass), Some(9000.0f32 * 2.0e-6));
    let rod = ent(&call(app, "build.spawn", json!({"kind": "rod_5", "pos": [0.0, 0.1]}))["entity"]);
    assert_eq!(app.world.get::<MassProps>(rod).map(|m| m.mass), Some(0.0033150683f32 * (7850.0f32 / 2700.0)));
    step(app, 5);
    assert_eq!(mine(app).len(), skipped.len(), "no warning is repeated");
}

/// A table that states one material twice (a duplicate key, the commonest slip in a long JSON
/// table; a map would keep the last one without a word) is left out with a reason that names
/// the material, and one warning: never one of the two taken in silence.
#[test]
fn a_table_that_states_a_material_twice_is_left_out() {
    let root = tmp("twice");
    let text = "{\"materials\": {\n  \"bronze\": {\"density\": 8800.0, \"friction\": 0.4},\n  \"tin\": {\"density\": 7300.0, \"friction\": 0.3},\n  \"bronze\": {\"density\": 1.0, \"friction\": 0.9}\n}}";
    package(&root, "twice", &[("tables/materials.json".into(), text.into())]);
    let cursor = gv_core::log::cursor();
    let mut e = space(&[&root]);
    let app = &mut e.app;
    let t = call(app, "body.materials", json!({}));
    let skipped = skipped_of(&t);
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert_eq!(skipped[0].0, "twice:/tables/materials.json");
    assert!(skipped[0].1.contains("material 'bronze' is stated twice"), "{}", skipped[0].1);
    assert_eq!(logs(app, cursor, "warn", "body", "twice:/tables/materials.json").len(), 1);
    // Nothing of the file is in the table: not the tin it states once either.
    assert!(t["materials"].get("bronze").is_none() && t["materials"].get("tin").is_none(), "{t}");
    assert_eq!(t["materials"].as_object().unwrap().len(), 9);
}

/// 500 kind files (half of them nest a cooked part) and 200 broken ones in one package: the
/// catalog has every good one, one warning per broken one, is built once, and loading ends.
#[test]
fn five_hundred_kind_files_load() {
    let root = tmp("many");
    let mut files: Vec<(String, String)> = Vec::new();
    for i in 0..500 {
        let text = if i % 2 == 0 {
            kind_file(
                json!({"shape": {"circle": {"radius": 0.003 + 0.00001 * i as f32}}}),
                json!({"doc": format!("Kind number {i}"), "meta": {"kind": {"order": 1000 - i}}}),
            )
        } else {
            json!({"doc": format!("Gear copy {i}"), "entities": [{"prefab": "core:/prefabs/parts/spur_gear_z32.prefab.json", "components": {"build.Part": {"sockets": [[0.0, 0.0]]}}}]}).to_string()
        };
        files.push((kind_path(&format!("k{i:03}")), text));
    }
    for i in 0..200 {
        files.push((kind_path(&format!("bad{i:03}")), "{\"components\": {".into()));
    }
    package(&root, "many", &files);
    let (plain, _) = plain_registry();
    let cursor = gv_core::log::cursor();
    let t0 = std::time::Instant::now();
    let mut e = space(&[&root]);
    let took = t0.elapsed();
    println!("700 kind files: ready in {took:?}");
    assert!(took.as_secs() < 60, "{took:?}");
    let cat = call(&mut e.app, "build.catalog", json!({}));
    let kinds = kind_names(&cat);
    assert_eq!(kinds.len(), 526);
    assert_eq!(kinds[..26], CORE_ORDER);
    for k in CORE_ORDER {
        assert_eq!(canon(kind_entry(&cat, k)), canon(kind_entry(&plain, k)), "{k}");
    }
    // By order (1000 - i for the even ones: k498 first), then the ones without, by name.
    assert_eq!(
        (kinds[26].as_str(), kinds[27].as_str(), kinds[275].as_str(), kinds[276].as_str(), kinds[525].as_str()),
        ("k498", "k496", "k000", "k001", "k499")
    );
    assert_eq!(skipped_of(&cat).len(), 200);
    for _ in 0..100 {
        assert_eq!(e.frame(1.0 / 60.0), Step::Continue);
    }
    step(&mut e.app, 20);
    assert_eq!(canon(&call(&mut e.app, "build.catalog", json!({}))), canon(&cat));
    assert_eq!(logs(&mut e.app, cursor, "warn", "build", "many:/").len(), 200, "one warning per broken file");
    let built = logs(&mut e.app, cursor, "info", "build", "part catalog: 526 kind(s)").len();
    assert_eq!(built, 1, "the catalog is built once");
    for i in 0..50 {
        call(&mut e.app, "build.spawn", json!({"kind": format!("k{:03}", i * 7), "pos": [-3.0 + 0.1 * i as f32, 2.0], "layer": 3}));
    }
    step(&mut e.app, 10);
    // A rescan gives the same catalog and warns about nothing twice.
    call(&mut e.app, "assets.reload", json!({}));
    assert!(ready(&mut e));
    assert_eq!(canon(&call(&mut e.app, "build.catalog", json!({}))), canon(&cat));
    assert_eq!(logs(&mut e.app, cursor, "warn", "build", "many:/").len(), 200);
}

// ------------------------------------------------------------------------------------ derived rooms

/// Kinds that state no room, of six shapes.
fn roomless_kinds() -> Vec<(String, String)> {
    let k = |name: &str, collider: Value| (kind_path(name), kind_file(collider, json!({})));
    vec![
        k("r_box", json!({"shape": {"cuboid": {"half_extents": [0.012, 0.005]}}})),
        k("r_ball", json!({"shape": {"circle": {"radius": 0.007}}})),
        k("r_off", json!({"shape": {"cuboid": {"half_extents": [0.006, 0.003]}}, "offset": [0.01, 0.004], "rotation": 0.5})),
        k(
            "r_ell",
            json!({"shape": {"convex_parts": {"parts": [
                [[0.0, 0.0], [0.02, 0.0], [0.02, 0.005], [0.0, 0.005]],
                [[0.0, 0.0], [0.005, 0.0], [0.005, 0.02], [0.0, 0.02]],
            ]}}}),
        ),
        k("r_cap", json!({"shape": {"capsule": {"half_height": 0.008, "radius": 0.003}}})),
        k("r_line", json!({"shape": {"polyline": {"points": [[-0.01, 0.0], [0.0, 0.006], [0.01, 0.0]]}}})),
    ]
}

struct Survey {
    kind: &'static str,
    spots: usize,
    /// Refused by the room check, and the body would overlap something there.
    taken: usize,
    /// Refused by the room check although the body would overlap nothing there.
    refused_free: usize,
    /// Let through by the room check although the body would overlap something there.
    let_into: usize,
    example: String,
}

/// Each roomless kind over a grid of places and five turns among bodies of its layer and of
/// every layer: what `build::spawn_blockers` says against what the body itself would overlap
/// there (`gv_physics::layers::blockers_at` of a spawned one of the kind, deeper than the
/// 0.2 mm a part may rest in what it touches). `dir`: the temp folder of the package, one per
/// caller: tests run in parallel, and `tmp` empties its folder first.
fn survey_derived_rooms(dir: &str) -> Vec<Survey> {
    let root = tmp(dir);
    package(&root, "rooms", &roomless_kinds());
    let mut e = space(&[&root]);
    let app = &mut e.app;
    let cat = call(app, "build.catalog", json!({}));
    assert!(skipped_of(&cat).is_empty(), "{:?}", skipped_of(&cat));
    let fixed = |pos: [f32; 2], rot: f32, shape: Value, layer: Option<i32>| {
        let mut c = json!({
            "core.Transform2D": {"pos": pos, "rot": rot},
            "physics.RigidBody": {"kind": "fixed"},
            "physics.Collider": {"shape": shape},
        });
        if let Some(l) = layer {
            c["physics.DepthLayer"] = json!({"index": l});
        }
        json!({"components": c})
    };
    call(app, "entity.spawn", fixed([0.05, 0.0], 0.0, json!({"cuboid": {"half_extents": [0.004, 0.03]}}), Some(1)));
    call(app, "entity.spawn", fixed([-0.04, 0.01], 0.0, json!({"circle": {"radius": 0.01}}), Some(1)));
    call(app, "entity.spawn", fixed([-0.02, -0.03], 0.3, json!({"cuboid": {"half_extents": [0.006, 0.006]}}), None));
    call(app, "entity.spawn", fixed([0.02, 0.03], 0.0, json!({"circle": {"radius": 0.004}}), Some(2)));
    call(app, "build.spawn", json!({"kind": "gear_20", "pos": [0.0, 0.06], "layer": 1}));
    call(app, "build.spawn", json!({"kind": "rod_7", "pos": [0.0, -0.06], "rot": 0.4, "layer": 1}));
    call(app, "build.spawn", json!({"kind": "block", "pos": [0.02, 0.0], "rot": 0.2, "layer": 1}));
    let rots = [0.0f32, 0.5, std::f32::consts::FRAC_PI_2, 2.2, -1.0];
    let mut out = Vec::new();
    for (i, kind) in ["r_box", "r_ball", "r_off", "r_ell", "r_cap", "r_line"].into_iter().enumerate() {
        let entry = kind_entry(&cat, kind);
        assert!(entry["box"].is_array() && entry["bar"].is_null(), "{kind} has the room of its collider's box: {entry}");
        let def = gravivarg::build::kind(app, "test", kind).unwrap_or_else(|e| panic!("{e}"));
        // One of the kind, far away: its collider is what a new one would be.
        let one = ent(&call(app, "build.spawn", json!({"kind": kind, "pos": [5.0, 5.0 + i as f32], "layer": 1}))["entity"]);
        let mut s = Survey { kind, spots: 0, taken: 0, refused_free: 0, let_into: 0, example: String::new() };
        for rot in rots {
            for iy in 0..61 {
                for ix in 0..51 {
                    let pos = [-0.07 + 0.003 * ix as f32, -0.08 + 0.003 * iy as f32];
                    let refused = !gravivarg::build::spawn_blockers(app, &def, pos, rot, 1).is_empty();
                    // How deep the body itself would be in each body it meets there. A compound
                    // or a line has no depth (`f32::MAX` for any intersection): when the room
                    // check lets such a body in, it is "in" another only if the kind's box does
                    // not even touch that one (the body lies within its box, and a box that is
                    // not refused is at most 0.2 mm in anything).
                    let overlaps = {
                        let st = app.world.resource::<PhysicsState>();
                        let depths = layers::blocker_depths_at(&st, one, Some(&Transform2D { pos, rot }), 1, old::SPAWN_TOUCH);
                        let (center, half) = def.room_box().unwrap();
                        let c = old::rotate(center, rot);
                        let q = CircleQuery { layer: Some(1), layered_only: false, mask: None, exclude: &[], sensors: false };
                        let touched = layers::box_hits(&st, [pos[0] + c[0], pos[1] + c[1]], half, rot, 0.0, &q);
                        depths.iter().any(|(other, depth)| *depth < f32::MAX || refused || !touched.contains(other))
                    };
                    s.spots += 1;
                    match (refused, overlaps) {
                        (true, true) => s.taken += 1,
                        (true, false) => {
                            s.refused_free += 1;
                            if s.example.is_empty() {
                                s.example = format!("refused at {pos:?} turned {rot} where it overlaps nothing");
                            }
                        }
                        (false, true) => {
                            s.let_into += 1;
                            s.example = format!("let in at {pos:?} turned {rot} where it overlaps a body");
                        }
                        (false, false) => {}
                    }
                }
            }
        }
        assert!(s.taken > 200 && s.taken < s.spots / 2, "{kind}: the grid sees free and taken places: {} of {}", s.taken, s.spots);
        out.push(s);
    }
    out
}

/// A kind without a stated room is never let into another body of its layer, at any turn.
#[test]
fn a_derived_room_never_lets_a_part_into_another() {
    let wrong: Vec<String> = survey_derived_rooms("rooms_let_in")
        .iter()
        .filter(|s| s.let_into > 0)
        .map(|s| format!("{}: {} of {} spots, e.g. {}", s.kind, s.let_into, s.spots, s.example))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The derived room is the box of the kind's collider, not the body (workshop.md): where the
/// body is its box (`r_box`) the room check refuses what the body would overlap and nothing
/// else; a kind of another shape is also refused where only a corner of its box is in something
/// (a disc fills π/4 of its box), which is why a round kind should state `radius` and a long
/// one `bar`. Measured over 15 555 places each: r_box 1 refused though free (at the rod's
/// faceted end, where the body's own depth, the contact query's, is short of the real one:
/// `gv_physics` `box_hits`), r_ball 663 (of 4875 taken), r_off 824 (4141), r_ell 841 (6231),
/// r_cap 184 (5023), r_line 734 (4373).
#[test]
fn a_derived_room_is_the_box_of_the_collider() {
    let survey = survey_derived_rooms("rooms_box");
    for s in &survey {
        println!(
            "{}: {} spots, {} taken, {} refused though free, {} let into a body",
            s.kind, s.spots, s.taken, s.refused_free, s.let_into
        );
        if s.kind == "r_box" {
            assert!(s.refused_free <= 3, "r_box is its box: refused at {} free places, e.g. {}", s.refused_free, s.example);
        } else {
            // The box is not much more than the body: under a quarter as many places again.
            assert!(s.refused_free * 4 < s.taken, "{}: refused at {} free places, {} taken", s.kind, s.refused_free, s.taken);
        }
    }
}

// ------------------------------------------------------------------------------------ one registry

/// A mod whose numbers are not round: turned and off-centre colliders (their rooms are derived),
/// a cooked part nested and patched, a bar, a table with long fractions and another default,
/// and three files that are skipped.
fn registry_mod(root: &Path) {
    let files = vec![
        (
            kind_path("tilted"),
            kind_file(
                json!({"shape": {"cuboid": {"half_extents": [0.013, 0.004]}}, "offset": [0.003, -0.002], "rotation": 0.7}),
                json!({}),
            ),
        ),
        (
            kind_path("capsule_k"),
            kind_file(json!({"shape": {"capsule": {"half_height": 0.008, "radius": 0.003}}, "rotation": -1.1}), json!({})),
        ),
        (kind_path("spun"), kind_file(json!({"shape": {"cuboid": {"half_extents": [0.01, 0.002]}}, "rotation": 3e38}), json!({}))),
        (
            kind_path("ell_k"),
            kind_file(
                json!({"shape": {"convex_parts": {"parts": [[[0.0, 0.0], [0.0213, 0.0], [0.0213, 0.0051], [0.0, 0.0051]], [[0.0, 0.0], [0.0049, 0.0], [0.0049, 0.0197], [0.0, 0.0197]]]}}, "rotation": 0.123}),
                json!({}),
            ),
        ),
        (
            kind_path("crank2"),
            json!({"doc": "A brass crank", "entities": [{"prefab": "core:/prefabs/parts/crank_arm.prefab.json", "components": {
                "body.Body": {"material": "alloy", "volume": 2.64344e-06},
                "build.Part": {"sockets": [[0.0, 0.0], [0.04, 0.0]]},
            }}]})
            .to_string(),
        ),
        (
            kind_path("barred"),
            kind_file(
                json!({"shape": {"cuboid": {"half_extents": [0.03, 0.0035]}}}),
                json!({"meta": {"kind": {"order": 55, "radius": 0.0501, "bar": [-0.0123, 0.0456, 0.0037]}}}),
            ),
        ),
        (kind_path("bad_radius"), kind_file(json!({"shape": {"circle": {"radius": 0.005}}}), json!({"meta": {"kind": {"radius": 1e38}}}))),
        (kind_path("Bad-Name"), kind_file(json!({"shape": {"circle": {"radius": 0.005}}}), json!({}))),
        (kind_path("broken"), "{".to_string()),
        (
            "tables/materials.json".to_string(),
            json!({"default": "alloy", "materials": {"alloy": {
                "density": 1234.567, "friction": 0.123456789, "restitution": 0.3333333,
                "props": {"k": 0.1, "melts": 933.47}, "tags": ["b", "a"], "effects": {"destroy": "puff"},
            }}})
            .to_string(),
        ),
    ];
    package(root, "regmod", &files);
}

fn registry_text(app: &mut App) -> String {
    let cat = call(app, "build.catalog", json!({}));
    let table = call(app, "body.materials", json!({}));
    let builtin = serde_json::to_value(&*gravivarg::body::builtin(&app.world)).unwrap();
    format!("{}\n{}\n{}\n", canon(&cat), canon(&table), canon(&builtin))
}

/// The catalog and the materials table of the repository's packages with a mod of unround
/// numbers: the text recorded in tests/data/registry_v1.txt (written natively with
/// GV_RECORD_REGISTRY=1), in the same order with the same f32 bits, natively and in wasm. A
/// second engine, a rescan and taking the mod out and in again give that registry again.
#[test]
fn the_registry_is_one_natively_in_wasm_and_after_a_remount() {
    let root = tmp("registry");
    registry_mod(&root);
    let mut e = space(&[&root]);
    let first = registry_text(&mut e.app);
    let cat = call(&mut e.app, "build.catalog", json!({}));
    assert_eq!(kind_names(&cat).len(), CORE_ORDER.len() + 6);
    assert_eq!(skipped_of(&cat).len(), 3);
    for k in ["tilted", "capsule_k", "ell_k", "crank2", "spun"] {
        assert!(kind_entry(&cat, k)["box"].is_array(), "{k} has a derived room");
    }
    let path = PathBuf::from(format!("{}/tests/data/registry_v1.txt", env!("CARGO_MANIFEST_DIR")));
    if std::env::var("GV_RECORD_REGISTRY").is_ok() && !cfg!(target_os = "emscripten") {
        write(&path, &first);
        println!("wrote {} ({})", path.display(), fnv(&first));
    }
    let recorded = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    if recorded != first {
        let at = recorded.bytes().zip(first.bytes()).position(|(a, b)| a != b).unwrap_or(recorded.len().min(first.len()));
        let from = at.saturating_sub(200);
        panic!(
            "the registry is not the recorded one ({} against {}), first at byte {at}:\n recorded ...{}\n now      ...{}",
            fnv(&first),
            fnv(&recorded),
            recorded.get(from..(at + 120).min(recorded.len())).unwrap_or("?"),
            first.get(from..(at + 120).min(first.len())).unwrap_or("?")
        );
    }
    // A second engine.
    let mut e2 = space(&[&root]);
    assert_eq!(registry_text(&mut e2.app), first);
    // A rescan.
    call(&mut e.app, "assets.reload", json!({}));
    assert!(ready(&mut e));
    assert_eq!(registry_text(&mut e.app), first, "after assets.reload");
    // The mod out: its kinds are gone, core's are what a plain engine has; and in again.
    let (plain, _) = plain_registry();
    call(&mut e.app, "assets.enable_package", json!({"id": "regmod", "enabled": false}));
    assert!(ready(&mut e));
    let without = call(&mut e.app, "build.catalog", json!({}));
    assert_eq!(canon(&without["kinds"]), canon(&plain["kinds"]), "without the mod");
    assert!(skipped_of(&without).is_empty());
    call(&mut e.app, "assets.enable_package", json!({"id": "regmod", "enabled": true}));
    assert!(ready(&mut e));
    assert_eq!(registry_text(&mut e.app), first, "after the mod was taken out and put back");
    // Parts of the mod's kinds are the same parts in both engines.
    for (i, k) in ["tilted", "capsule_k", "ell_k", "crank2", "spun", "barred"].iter().enumerate() {
        let p = json!({"kind": k, "pos": [0.1 * i as f32, 0.5], "rot": 0.3, "layer": 2});
        let (a, b) = (call(&mut e.app, "build.spawn", p.clone()), call(&mut e2.app, "build.spawn", p));
        let (ea, eb) = (ent(&a["entity"]), ent(&b["entity"]));
        assert_eq!(canon(&e.app.world.entity_json(ea, None).unwrap()), canon(&e2.app.world.entity_json(eb, None).unwrap()), "{k}");
    }
}

/// One place of the survey above, alone: a rod_7 turned 0.4 rad, and a roomless angle bracket
/// (two convex parts) put with its arm 2 mm into the rod's end. The room check names the rod
/// and `build.spawn` refuses. (The overlap depth of the bracket's box in the rod's faceted end,
/// as the contact query gives it, is under the 0.2 mm a part may rest in what it touches, so
/// the check used to find the place free: `gv_physics::layers::box_hits` now also counts what
/// reaches deeper than that into the box.)
#[test]
fn a_roomless_bracket_is_not_spawned_two_millimetres_into_a_rod() {
    let root = tmp("rooms_one");
    package(&root, "rooms", &roomless_kinds());
    let mut e = space(&[&root]);
    let app = &mut e.app;
    let rod = ent(&call(app, "build.spawn", json!({"kind": "rod_7", "pos": [0.0, -0.06], "rot": 0.4, "layer": 1}))["entity"]);
    let one = ent(&call(app, "build.spawn", json!({"kind": "r_ell", "pos": [5.0, 5.0], "layer": 1}))["entity"]);
    let def = gravivarg::build::kind(app, "test", "r_ell").unwrap();
    let (pos, rot) = ([0.020000003f32, -0.077], 0.5f32);
    let room = gravivarg::build::spawn_blockers(app, &def, pos, rot, 1);
    let (depths, box_touches, box_hits) = {
        let st = app.world.resource::<PhysicsState>();
        let (center, half) = def.room_box().unwrap();
        let c = old::rotate(center, rot);
        let q = CircleQuery { layer: Some(1), layered_only: false, mask: None, exclude: &[], sensors: false };
        let at = [pos[0] + c[0], pos[1] + c[1]];
        (
            layers::blocker_depths_at(&st, one, Some(&Transform2D { pos, rot }), 1, 0.0),
            layers::box_hits(&st, at, half, rot, 0.0, &q),
            layers::box_hits(&st, at, half, rot, old::SPAWN_TOUCH, &q),
        )
    };
    println!(
        "room check {room:?}; the body itself would be in {depths:?}; its box touches {box_touches:?}, is deeper than 0.2 mm in {box_hits:?}"
    );
    assert_eq!((&box_touches, &box_hits), (&vec![rod], &vec![rod]));
    // The body would be 1.95 mm deep in the rod (measured part by part, so at least that).
    assert!(depths.iter().any(|(e, d)| *e == rod && *d > 0.0015), "{depths:?}");
    let spawned = app.call("build.spawn", json!({"kind": "r_ell", "pos": pos, "rot": rot, "layer": 1}));
    let after = spawned.as_ref().ok().map(|_| {
        step(app, 1);
        call(app, "physics.overlaps", json!({"min_depth": 0.0001}))["overlaps"].clone()
    });
    assert!(
        spawned.is_err() && room == [rod],
        "a bracket was spawned {:?} m deep inside rod {rod}: the room check named {room:?} (`box_hits` of its box at 0.2 mm: {:?}), and one tick later physics.overlaps says {}",
        depths.iter().find(|(e, _)| *e == rod).map(|(_, d)| *d),
        box_hits,
        after.unwrap_or_default()
    );
}

/// The same with a core kind that had a box for its room before the stage: a block is a 24 mm
/// square, the rod a 10 mm wide strip with round ends around its line of holes. Where a point
/// 1 mm inside the block is within 3 mm of that line (2 mm inside the rod), the two would be at
/// least 2 mm in each other: the room check must name the rod at every such place.
#[test]
fn a_block_is_not_spawned_into_a_rod() {
    let mut e = space(&[]);
    let app = &mut e.app;
    let (rod_pos, rod_rot) = ([0.0f32, -0.06], 0.4f32);
    let rod = ent(&call(app, "build.spawn", json!({"kind": "rod_7", "pos": rod_pos, "rot": rod_rot, "layer": 1}))["entity"]);
    let def = gravivarg::build::kind(app, "test", "block").unwrap();
    assert_eq!(def.room_box(), Some(([0.0, 0.0], [0.012, 0.012])));
    let axis: Vec<[f32; 2]> = (0..=60)
        .map(|i| {
            let p = old::rotate([-0.03 + 0.001 * i as f32, 0.0], rod_rot);
            [rod_pos[0] + p[0], rod_pos[1] + p[1]]
        })
        .collect();
    let (mut deep, mut holes) = (0usize, Vec::new());
    // Every half millimetre around the rod at twelve turns, and every hundredth of a millimetre
    // where the block's corner comes down by the rod's last hole, turned 0.5.
    let coarse = (0..12).flat_map(|r| {
        (0..140).flat_map(move |iy| (0..160).map(move |ix| ([-0.02 + 0.0005 * ix as f32, -0.09 + 0.0005 * iy as f32], 0.13 * r as f32)))
    });
    let fine = (0..121).flat_map(|iy| (0..121).map(move |ix| ([0.0228 + 0.00001 * ix as f32, -0.0667 + 0.00001 * iy as f32], 0.5f32)));
    {
        {
            for (pos, rot) in coarse.chain(fine) {
                // Distance from the rod's line to the block shrunk by 1 mm.
                let near = axis
                    .iter()
                    .map(|a| {
                        let l = old::rotate([a[0] - pos[0], a[1] - pos[1]], -rot);
                        let (dx, dy) = ((l[0].abs() - 0.011).max(0.0), (l[1].abs() - 0.011).max(0.0));
                        (dx * dx + dy * dy).sqrt()
                    })
                    .fold(f32::MAX, f32::min);
                if near > 0.003 {
                    continue;
                }
                deep += 1;
                let (now, was) =
                    (gravivarg::build::spawn_blockers(app, &def, pos, rot, 1), old::spawn_blockers(app, old::kind("block"), pos, rot, 1));
                assert_eq!(now, was);
                if now != [rod] {
                    holes.push((pos, rot));
                }
            }
        }
    }
    println!("{deep} places where a block would be 2 mm or more in the rod; the room check lets it in at {}", holes.len());
    assert!(deep > 110_000);
    // What happens at the first of them: `build.spawn` (no force) makes the block there.
    let shown = holes.first().map(|(pos, rot)| {
        let r = app
            .call("build.spawn", json!({"kind": "block", "pos": pos, "rot": rot, "layer": 1}))
            .map(|v| v["entity"].clone())
            .map_err(|e| e.to_string());
        let before = call(app, "physics.overlaps", json!({"min_depth": 0.0001}))["overlaps"].clone();
        step(app, 1);
        format!(
            "build.spawn there: {r:?}; physics.overlaps then: {before}, a tick later: {}",
            call(app, "physics.overlaps", json!({"min_depth": 0.0001}))["overlaps"]
        )
    });
    assert!(
        holes.is_empty(),
        "the room check lets a block into the rod at {} of {deep} such places, e.g. {:?}\n{}",
        holes.len(),
        &holes[..holes.len().min(5)],
        shown.unwrap_or_default()
    );
}
