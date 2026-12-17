//! Every method of the groups agents use most (entity, physics, build, body, effect, audio,
//! sim, snapshot, scene, dock, sense, power, machine, joint, tool), `render.draw` and
//! `render.stats` of the render group, and `editor.state` (its read-outs), declares its
//! result type (`MethodSpec::returns`: `rpc.discover` shows it as `result`, agent
//! programs as the Luau return type), and returns exactly that: each method is called with its
//! example on a small workshop, and the reply must fit the declared schema with every field
//! declared (`gv_core::conform`, strict). Runs natively and as wasm under node
//! (`cargo wtest -p gravivarg`).
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};

const DT: f64 = 1.0 / 60.0;
const GROUPS: [&str; 15] = [
    "audio", "body", "build", "dock", "effect", "entity", "joint", "machine", "physics", "power", "scene", "sense", "sim", "snapshot",
    "tool",
];
/// Methods of other groups that declare their result (the rest of `render` and `editor` do not
/// yet; tests/readout_rules.rs holds `editor.state` for every kind of selection).
const METHODS: [&str; 3] = ["render.draw", "render.stats", "editor.state"];

fn packages() -> String {
    format!("{}/../../packages", env!("CARGO_MANIFEST_DIR"))
}

/// A paused nogpu engine like the game's, with an empty world, loaded.
fn engine() -> Engine {
    let args: Vec<String> =
        ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", "--scene=none", &format!("--packages={}", packages())]
            .iter()
            .map(|s| s.to_string())
            .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        if i > 2 && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    e
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32, rot: f32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer, "rot": rot}))["entity"])
}

/// The world the examples run in, and what their placeholder ids stand for: two rods crossed
/// at the examples' point (0.1, 0.05) on layers 0 and 1, a wheel on a running motor (its pin and
/// lock joint, a revolute joint with a motor: a parked motor's lock is a fixed joint), a weight
/// on a rope, a gear alone on layer 2, an anchor item one layer in front of the rods, two
/// blocks with a socket each on their top edge, one with a marble docked in it (a plug), the
/// other with a free marble 2 cm above it, a watch on the first rod's height, power (the docked
/// socket's block a battery, its socket a port; a switch from it to a lamp; two more free
/// sockets with ports and two free marble plugs for power.wire), a tool (a rod with `tool.Tool`
/// of a def put into the world's kit in place of the packages' torch and screwdriver), a
/// snapshot slot "before", and three looping voices (the audio examples' voice 3 is the third).
struct Fixture {
    ids: Vec<(&'static str, Entity)>,
    item: Entity,
}

fn fixture(app: &mut App) -> Fixture {
    call(app, "physics.settings", json!({"length_unit": 0.05, "substeps": 8, "num_solver_iterations": 1, "contact_frequency": 400.0}));
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let rod = spawn(app, "rod_7", [0.1, 0.05], 0, 0.0);
    spawn(app, "rod_7", [0.1, 0.05], 1, std::f32::consts::FRAC_PI_2);
    spawn(app, "wheel", [-0.1, 0.15], 0, 0.0);
    let pin = ent(&call(app, "build.axle", json!({"at": [-0.1, 0.15], "motor": true, "speed": 1.0}))["pin"]);
    let weight = spawn(app, "weight", [-0.25, 0.1], 1, 0.0);
    let rope = ent(&call(app, "build.rope", json!({"from": [-0.25, 0.2], "to": [-0.25, 0.106]}))["cable"]);
    let gear = spawn(app, "gear_20", [0.3, 0.3], 2, 0.0);
    // A tool item that pins the rod of layer 1 (a screw item until stage 7).
    let item = spawn(app, "anchor", [0.1, 0.05], 2, 0.0);
    // Docks: a socket with a plug in it, and a free socket with a free plug in reach of dock.plug.
    let socket_and_plug = |app: &mut App, x: f32| {
        let host = spawn(app, "block", [x, -0.2], 0, 0.0);
        let s = json!({"dock.Socket": {"host": host, "local": [0.0, 0.012], "dir": [0.0, 1.0], "accepts": "power"}});
        let socket = ent(&call(app, "entity.spawn", json!({"components": s}))["entity"]);
        let plug = spawn(app, "marble", [x, -0.16], 0, 0.0);
        call(app, "entity.set", json!({"entity": plug, "components": {"dock.Plug": {"tag": "power"}}}));
        (socket, plug)
    };
    let (docked, plug) = socket_and_plug(app, 0.2);
    call(app, "dock.plug", json!({"plug": plug, "socket": docked}));
    let (free_socket, free_plug) = socket_and_plug(app, 0.3);
    // Power: the docked socket's block a battery, a switch from it to a lamp, two free sockets
    // with ports and two free plugs.
    let battery = call(app, "entity.get", json!({"entity": docked}))["components"]["dock.Socket"]["host"].clone();
    let battery = ent(&battery);
    call(
        app,
        "entity.set",
        json!({"entity": battery, "components": {"power.Source": {"voltage": 9.0, "resistance": 1.0, "capacity": 100.0, "charge": 100.0, "node": battery}}}),
    );
    call(app, "entity.set", json!({"entity": docked, "components": {"power.Port": {"node": battery}}}));
    let lamp = spawn(app, "block", [0.4, -0.2], 0, 0.0);
    call(app, "entity.set", json!({"entity": lamp, "components": {"power.Load": {"resistance": 89.0, "rated": 9.0, "node": lamp}}}));
    let switch = ent(&call(app, "entity.spawn", json!({"components": {"power.Switch": {"a": battery, "b": lamp}}}))["entity"]);
    let (wire_a, wire_pa) = socket_and_plug(app, 0.5);
    let (wire_b, wire_pb) = socket_and_plug(app, 0.6);
    for s in [wire_a, wire_b] {
        call(app, "entity.set", json!({"entity": s, "components": {"power.Port": {"node": s}}}));
    }
    call(
        app,
        "sense.watch",
        json!({"entity": rod, "source": {"component": "core.Transform2D", "pointer": "/pos/1"}, "op": "<", "value": 0.0}),
    );
    // A tool: its def in the kit, a rod that is it.
    call(
        app,
        "world.set_resource",
        json!({"name": "tool.Kit", "value": {"tools": {"probe": {"tip": [0.02, 0.0], "reach": 0.004, "holds": {"weld_rod": 2}, "verbs": [{"load": {"kinds": ["weld_rod"]}}]}}}}),
    );
    let tool = spawn(app, "rod_5", [0.5, 0.3], 3, 0.0);
    call(app, "entity.set", json!({"entity": tool, "components": {"tool.Tool": {"def": "probe"}}}));
    call(app, "sim.step", json!({"ticks": 2}));
    assert_eq!(call(app, "dock.list", json!({}))["docked"], 1, "the fixture's dock");
    let lock = call(app, "build.state", json!({}))["anchors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| ent(&a["entity"]) == pin)
        .map(|a| ent(&a["lock"]["joint"]))
        .expect("the wheel locks onto its pin");
    call(app, "snapshot.save", json!({"slot": "before"}));
    // The mixer is not simulation state: these play on through every restore below.
    let voices: Vec<Value> =
        (0..3).map(|_| call(app, "audio.play", json!({"sound": "synth:motor", "loop": true, "volume": 0.1}))["voice"].clone()).collect();
    assert_eq!(voices, [json!(1), json!(2), json!(3)]);
    let _ = weight;
    Fixture {
        ids: vec![
            ("0v0", rod),
            ("3v0", rod),
            ("5v0", lock),
            ("9v0", gear),
            ("12v0", pin),
            ("20v0", docked),
            ("22v0", free_plug),
            ("23v0", free_socket),
            ("24v0", rod),
            ("40v0", rope),
            ("50v0", battery),
            ("53v0", switch),
            ("54v0", wire_a),
            ("55v0", wire_pa),
            ("56v0", wire_b),
            ("57v0", wire_pb),
            ("60v0", tool),
        ],
        item,
    }
}

/// The example with its placeholder entity ids replaced by the fixture's (build.use's item is the
/// screw).
fn params(f: &Fixture, method: &str, v: &Value) -> Value {
    match v {
        Value::String(s) => match f.ids.iter().find(|(k, _)| k == s) {
            Some(_) if method == "build.use" => json!(f.item),
            Some((_, e)) => json!(e),
            None => v.clone(),
        },
        Value::Array(a) => Value::Array(a.iter().map(|x| params(f, method, x)).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), params(f, method, x))).collect()),
        _ => v.clone(),
    }
}

#[test]
fn every_method_returns_what_it_declares() {
    let mut e = engine();
    let app = &mut e.app;
    let f = fixture(app);
    let image = app.snapshot().unwrap();
    let infos: Vec<_> = app.api.infos().filter(|i| GROUPS.contains(&i.group) || METHODS.contains(&i.name)).cloned().collect();
    assert_eq!(infos.iter().filter(|i| METHODS.contains(&i.name)).count(), METHODS.len());
    let undeclared: Vec<&str> = infos.iter().filter(|i| i.result.is_null()).map(|i| i.name).collect();
    assert!(undeclared.is_empty(), "these methods declare no result type (MethodSpec::returns): {undeclared:?}");
    let mut checked = 0;
    for i in &infos {
        // snapshot.import takes an image: the one snapshot.export makes, into the current state
        // and into a slot.
        let calls: Vec<Value> = if i.name == "snapshot.import" {
            let data = call(app, "snapshot.export", json!({"format": "postcard"}))["data"].clone();
            vec![json!({"format": "postcard", "data": data}), json!({"format": "postcard", "data": data, "slot": "copy"})]
        } else {
            assert!(!i.example.is_null(), "{} needs an example", i.name);
            vec![params(&f, i.name, &i.example)]
        };
        for p in calls {
            let reply = app.call(i.name, p.clone()).unwrap_or_else(|err| panic!("{} {p}: {err}", i.name));
            let wrong = gv_core::conform::mismatches(&i.result, &reply, true);
            assert!(
                wrong.is_empty(),
                "{} {p} returned what its result type does not say:\n  {}\nreply: {reply}",
                i.name,
                wrong.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n  ")
            );
            checked += 1;
            // Back to the fixture (slots are not simulation state: snapshot.delete took one).
            app.restore(&image).unwrap();
            call(app, "snapshot.save", json!({"slot": "before"}));
        }
    }
    assert_eq!(checked, infos.len() + 1, "every method once, snapshot.import twice");
    assert!(infos.len() >= 60, "{}", infos.len());
    // The union replies come in each of their forms: snapshot.export as JSON too.
    let reply = call(app, "snapshot.export", json!({"format": "json"}));
    assert!(gv_core::conform::mismatches(&app.api.info("snapshot.export").unwrap().result, &reply, true).is_empty());
}

#[test]
fn discover_shows_the_result_type() {
    let mut e = engine();
    let r = call(&mut e.app, "rpc.discover", json!({"method": "entity.spawn"}));
    let m = &r["methods"][0];
    assert_eq!(m["result"]["properties"]["entity"]["$ref"], "#/$defs/Entity", "{m}");
    assert_eq!(m["result"]["required"], json!(["entity", "components"]), "{m}");
    // A method without a declared result has no `result` key.
    let r = call(&mut e.app, "rpc.discover", json!({"method": "rpc.batch"}));
    assert!(r["methods"][0].get("result").is_none(), "{r}");
}

/// Friction #55: a rope point that fits neither form (`[x, y]` or `{at, body}`) used to be refused
/// with only "data did not match any variant of untagged enum RopePoint" (or, with a misspelt
/// field next to `at`, taken without it). The error names the closest form and what is wrong there.
#[test]
fn a_rope_point_that_fits_no_form_names_the_closest_one() {
    let mut e = engine();
    let app = &mut e.app;
    let f = fixture(app);
    let rod = f.ids[0].1;
    let e = app.call("build.rope", json!({"from": {"at": [0.0, 0.1], "entity": rod}, "to": [0.1, 0.05]})).unwrap_err();
    assert_eq!(e.code, gv_core::codes::INVALID_PARAMS);
    assert!(
        e.message.starts_with("build.rope: `from` fits none of the 2 forms of RopePoint; the closest is form 2 (The point on a given body"),
        "{e:?}"
    );
    assert!(e.message.ends_with("which fails at from.entity: unknown field `entity` (known: at, body)"), "{e:?}");
    assert_eq!((e.data["field"].clone(), e.data["form"].clone()), (json!("from"), json!(2)), "{e:?}");
    assert_eq!(e.data["closest"]["required"], json!(["at"]), "{e:?}");
    let e = app.call("build.rope", json!({"from": [0.0, 0.1], "via": [[0.1]], "to": [0.1, 0.05]})).unwrap_err();
    assert!(e.message.ends_with("the closest is form 1 ([x, y] in metres: the topmost body there (the bench and boards too), else the board), which fails at via[0]: expected 2 items, got 1"), "{e:?}");
    // Both forms still work.
    call(app, "build.rope", json!({"from": {"at": [0.0, 0.1]}, "to": {"at": [0.1, 0.05], "body": rod}}));
}
