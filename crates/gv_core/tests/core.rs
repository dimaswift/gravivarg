//! gv_core contract tests. Run natively (`cargo test -p gv_core`) AND under node
//! (`cargo wtest -p gv_core`): the golden hash must match on both.
use gv_core::{App, Component, Entity, JsonSchema, Plugin, Rng, Stage, Transform2D, codes, json};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
struct Velocity {
    v: [f32; 2],
}
impl Component for Velocity {
    const NAME: &'static str = "test.Velocity";
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
struct Fuel(f32);
impl Component for Fuel {
    const NAME: &'static str = "mod.Fuel";
}

/// Integrates velocity, adds deterministic jitter, spawns/despawns to exercise the allocator.
struct Motion;
impl Plugin for Motion {
    fn name(&self) -> &'static str {
        "test.motion"
    }
    fn build(&self, app: &mut App) {
        app.world.register::<Velocity>("test velocity");
        app.add_system(Stage::Tick, "test.integrate", 500, |app| {
            let dt = app.world.resource::<gv_core::Time>().dt;
            let mut rng = app.world.resource_mut::<Rng>();
            let vel = app.world.store::<Velocity>();
            let mut tr = app.world.store_mut::<Transform2D>();
            for (e, v) in vel.iter() {
                if let Some(t) = tr.get_mut(e) {
                    t.pos[0] += v.v[0] * dt + rng.range_f32(-1e-3, 1e-3);
                    t.pos[1] += v.v[1] * dt;
                    t.rot += 0.1 * dt;
                }
            }
        });
        app.add_system(Stage::PostTick, "test.churn", 0, |app| {
            let t = app.world.tick;
            if t % 7 == 3 {
                let e = app.world.spawn();
                app.world.insert(e, Transform2D { pos: [t as f32, 0.0], rot: 0.0 });
                app.world.insert(e, Velocity { v: [0.5, -1.0] });
            }
            if t % 11 == 5 {
                let victim = app.world.entities().nth(1);
                if let Some(e) = victim {
                    app.world.despawn(e);
                }
            }
        });
    }
}

fn demo_app() -> App {
    gv_core::log::set_echo(None);
    let mut app = App::new();
    app.add_plugin(Motion);
    app.seed(42);
    for i in 0..10 {
        app.call(
            "entity.spawn",
            json!({"name": format!("b{i}"), "components": {
                "core.Transform2D": {"pos": [i as f32, 1.0]},
                "test.Velocity": {"v": [1.0, i as f32 * 0.1]}
            }}),
        )
        .unwrap();
    }
    app
}

fn err_code(r: Result<Value, gv_core::ApiError>) -> i32 {
    r.expect_err("expected an error").code
}

#[test]
fn snapshot_restore_continues_bit_identically() {
    let mut a = demo_app();
    a.step(50);
    let snap = a.snapshot().unwrap();
    a.step(50);
    let h_straight = a.state_hash();

    let mut b = demo_app();
    b.restore(&snap).unwrap();
    assert_eq!(b.snapshot().unwrap(), snap, "re-snapshot after restore must be byte-identical");
    b.step(50);
    assert_eq!(b.state_hash(), h_straight, "restored run diverged");
    assert_eq!(b.world.tick, 100);
}

/// Golden: the same value must come out on aarch64-apple-darwin and wasm32-unknown-emscripten.
/// If you change the demo or the snapshot format on purpose, update it (and say so in the commit).
#[test]
fn golden_state_hash_matches_across_platforms() {
    let mut a = demo_app();
    a.step(240);
    let h = a.state_hash_hex();
    eprintln!("golden hash = {h}");
    assert_eq!(h, GOLDEN, "state hash changed: determinism broken or demo changed");
}
const GOLDEN: &str = "d3d65eb9f9495d25";

#[test]
fn json_export_import_roundtrip_is_exact() {
    let mut a = demo_app();
    a.step(30);
    let h = a.state_hash_hex();
    let j = a.call("snapshot.export", json!({"format": "json", "full": true})).unwrap();
    a.step(5);
    a.call("snapshot.import", json!({"format": "json", "data": j})).unwrap();
    assert_eq!(a.state_hash_hex(), h);

    let p = a.call("snapshot.export", json!({"format": "postcard"})).unwrap();
    let mut b = demo_app();
    b.call("snapshot.import", json!({"format": "postcard", "data": p["data"]})).unwrap();
    assert_eq!(b.state_hash_hex(), h);
}

#[test]
fn unknown_method_and_bad_params_are_actionable() {
    let mut app = demo_app();
    let e = app.call("entity.spwan", json!({})).unwrap_err();
    assert_eq!(e.code, codes::METHOD_NOT_FOUND);
    assert!(e.data["similar"].as_array().unwrap().iter().any(|s| s == "entity.spawn"), "{e:?}");

    let e = app.call("sim.step", json!({"tiks": 3})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    assert!(e.data["params_schema"]["properties"]["ticks"].is_object(), "{e:?}");

    let e = app.call("entity.spawn", json!({"components": {"core.Transfrom2D": {"pos": [0, 0]}}})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    assert!(e.data["similar"].as_array().unwrap().iter().any(|s| s == "core.Transform2D"), "{e:?}");

    let e = app.call("entity.get", json!({"entity": "999v0"})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
}

#[test]
fn spawn_and_set_are_all_or_nothing() {
    let mut app = demo_app();
    let n = app.world.entity_count();
    let r = app.call("entity.spawn", json!({"components": {"core.Transform2D": {"pos": [0, 0]}, "test.Velocity": {"v": "fast"}}}));
    assert_eq!(err_code(r), codes::INVALID_PARAMS);
    assert_eq!(app.world.entity_count(), n, "failed spawn must not leave an entity behind");

    let e: Entity = app.world.find_by_name("b3")[0];
    let before = app.call("entity.get", json!({"entity": e})).unwrap();
    let r = app.call("entity.set", json!({"entity": e, "components": {"core.Transform2D": {"pos": [9, 9]}, "test.Velocity": {"nope": 1}}}));
    assert!(r.is_err());
    assert_eq!(app.call("entity.get", json!({"entity": e})).unwrap(), before, "failed set must not change the entity");
}

#[test]
fn atomic_batch_rolls_back() {
    let mut app = demo_app();
    let h = app.state_hash();
    let r = app
        .call(
            "rpc.batch",
            json!({"atomic": true, "calls": [
                {"method": "entity.spawn", "params": {"name": "x"}},
                {"method": "entity.patch", "params": {"entity": "0v0", "component": "core.Transform2D", "pointer": "/pos/0", "value": 100.0}},
                {"method": "entity.despawn", "params": {"entity": "777v0"}}
            ]}),
        )
        .unwrap();
    assert_eq!(r["failed"], 1);
    assert_eq!(r["rolled_back"], true);
    assert_eq!(app.state_hash(), h);

    let r = app.call("rpc.batch", json!({"calls": [{"method": "sim.status"}, {"method": "world.stats"}]})).unwrap();
    assert_eq!(r["failed"], 0);
}

#[test]
fn step_until_condition() {
    let mut app = demo_app();
    let e = app.world.find_by_name("b0")[0];
    let r = app
        .call("sim.step_until", json!({"until": {"entity": e, "component": "core.Transform2D", "pointer": "/pos/0", "op": "ge", "value": 0.5}, "max_ticks": 1000}))
        .unwrap();
    assert_eq!(r["met"], true, "{r}");
    let ticks = r["ticks_run"].as_u64().unwrap();
    assert!((29..=31).contains(&ticks), "x=0 + 1 m/s needs ~30 ticks, got {ticks}");
}

#[test]
fn step_until_max_ticks_is_capped_like_step() {
    // One request blocks the single-threaded engine: a never-met condition with a huge max_ticks
    // must be refused up front, not run for an hour.
    let mut app = demo_app();
    let e = app.world.find_by_name("b0")[0];
    let t0 = app.world.tick;
    let until = json!({"entity": e, "component": "core.Transform2D", "pointer": "/pos/0", "op": "lt", "value": -1e9});
    let err = app.call("sim.step_until", json!({"until": until, "max_ticks": 10_000_000})).unwrap_err();
    assert_eq!(err.code, codes::INVALID_PARAMS, "{err:?}");
    assert!(err.message.contains("100000"), "{}", err.message);
    assert!(err.data["hint"].as_str().unwrap_or("").contains("call sim.step_until again"), "{err:?}");
    assert_eq!(app.world.tick, t0, "nothing ran");
    // The cap itself is accepted (a condition already met returns at once).
    let met_now = json!({"entity": e, "component": "core.Transform2D", "pointer": "/pos/0", "op": "gt", "value": -1e9});
    let r = app.call("sim.step_until", json!({"until": met_now, "max_ticks": 100_000})).unwrap();
    assert_eq!(r["met"], true, "{r}");
}

#[test]
fn host_methods_are_flagged_and_not_scriptable() {
    let mut app = demo_app();
    for m in [
        "perf.stats",
        "perf.reset",
        "log.tail",
        "log.mark",
        "snapshot.list",
        "snapshot.diff",
        "snapshot.export",
        "snapshot.hash",
        "engine.info",
        "sim.status",
    ] {
        let i = app.api.info(m).unwrap_or_else(|| panic!("{m} registered"));
        assert!(i.host && !i.scriptable, "{m}: host={} scriptable={}", i.host, i.scriptable);
    }
    for m in ["world.query", "entity.get", "entity.set", "world.set_resource", "sim.seed"] {
        let i = app.api.info(m).unwrap();
        assert!(i.scriptable && !i.host, "{m} stays scriptable");
    }
    // control_only wins: never reported as host.
    let i = app.api.info("sim.step").unwrap();
    assert!(!i.scriptable && !i.host);
    let d = app.call("rpc.discover", json!({"method": "perf.stats"})).unwrap();
    assert_eq!(d["methods"][0]["host"], true, "rpc.discover shows the flag: {d}");
}

#[test]
fn system_panic_pauses_and_reports() {
    let mut app = demo_app();
    app.add_system(Stage::Tick, "test.bomb", 0, |app| {
        if app.world.tick == 3 {
            panic!("boom at three");
        }
    });
    let r = app.call("sim.step", json!({"ticks": 10})).unwrap();
    assert_eq!(r["ticks_run"], 4, "{r}");
    assert_eq!(r["paused"], true);
    assert!(r["last_panic"].as_str().unwrap().contains("boom at three"));
    let tail = app.call("log.tail", json!({"level": "error", "limit": 10})).unwrap();
    assert!(tail["records"].as_array().unwrap().iter().any(|r| r["msg"].as_str().unwrap().contains("boom")), "{tail}");
    app.call("sim.resume", json!({})).unwrap();
    assert!(app.last_panic.is_none());
}

#[test]
fn snapshot_slots_and_diff() {
    let mut app = demo_app();
    app.call("snapshot.save", json!({"slot": "a"})).unwrap();
    app.step(10);
    let d = app.call("snapshot.diff", json!({"a": "a", "b": "current"})).unwrap();
    assert_eq!(d["identical"], false);
    assert!(d["components"]["core.Transform2D"].is_object(), "{d}");
    assert_eq!(d["tick_b"], 10);
    let same = app.call("snapshot.diff", json!({"a": "current", "b": "current"})).unwrap();
    assert_eq!(same["identical"], true);

    app.call("snapshot.load", json!({"slot": "a"})).unwrap();
    assert_eq!(app.world.tick, 0);
    let list = app.call("snapshot.list", json!({})).unwrap();
    assert_eq!(list[0]["slot"], "a");
    assert_eq!(err_code(app.call("snapshot.load", json!({"slot": "zzz"}))), codes::NOT_FOUND);
}

#[test]
fn unloaded_mod_data_survives_save_load() {
    // Save from an app that has the mod component...
    let mut with_mod = demo_app();
    with_mod.world.register::<Fuel>("fuel");
    let e = with_mod.world.find_by_name("b1")[0];
    with_mod.world.insert(e, Fuel(7.5));
    let bytes = with_mod.snapshot().unwrap();

    // ...load into one without it: data kept as an orphan column, re-saved verbatim.
    let mut without = demo_app();
    without.restore(&bytes).unwrap();
    assert_eq!(without.world.orphan_names(), vec!["mod.Fuel".to_string()]);
    let resaved = without.snapshot().unwrap();
    assert_eq!(resaved, bytes);

    // Registering later adopts the orphan.
    without.world.register::<Fuel>("fuel");
    assert_eq!(without.world.get_cloned::<Fuel>(e), Some(Fuel(7.5)));
    assert!(without.world.orphan_names().is_empty());
}

#[test]
fn discover_is_summary_first() {
    let mut app = demo_app();
    let d = app.call("rpc.discover", json!({})).unwrap();
    assert_eq!(d["protocol"], gv_core::app::PROTOCOL);
    let m = d["methods"].as_array().unwrap();
    assert!(m.len() > 20);
    assert!(m.iter().all(|x| x.get("params").is_none()), "summary must not include schemas");
    assert!(d["component_names"].as_array().unwrap().iter().any(|n| n == "test.Velocity"));

    let one = app.call("rpc.discover", json!({"method": "entity.patch"})).unwrap();
    assert_eq!(one["methods"].as_array().unwrap().len(), 1);
    assert!(one["methods"][0]["params"]["properties"]["pointer"].is_object());
}

#[test]
fn query_include_and_paging() {
    let mut app = demo_app();
    let r = app.call("world.query", json!({"with": ["test.Velocity"], "include": ["core.Transform2D"], "limit": 3, "offset": 2})).unwrap();
    assert_eq!(r["total"], 10);
    let rows = r["entities"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["name"], "b2");
    assert!(rows[0]["components"]["core.Transform2D"]["pos"].is_array());
    assert!(rows[0]["components"].get("test.Velocity").is_none());
}

#[test]
fn rng_is_stable() {
    let mut r = Rng::seeded(1);
    let v: Vec<u32> = (0..4).map(|_| r.next_u32()).collect();
    let mut r2 = Rng::seeded(1);
    assert_eq!(v, (0..4).map(|_| r2.next_u32()).collect::<Vec<_>>());
    let mut r3 = Rng::seeded(9);
    for _ in 0..10_000 {
        let x = r3.below(7);
        assert!(x < 7);
        let f = r3.next_f32();
        assert!((0.0..1.0).contains(&f));
    }
}

#[test]
fn update_accumulates_fixed_ticks() {
    let mut app = demo_app();
    let dt = app.world.resource::<gv_core::Time>().dt as f64;
    assert_eq!(app.update(dt * 0.5), 0);
    assert_eq!(app.update(dt * 0.5), 1);
    assert_eq!(app.update(1.0), 8, "spiral-of-death guard caps ticks per update");
    app.control.paused = true;
    assert_eq!(app.update(1.0), 0);
    assert!(app.alpha() >= 0.0);
}

#[test]
fn events_are_tick_local() {
    #[derive(Debug, PartialEq)]
    struct Ping(u64);
    let mut app = demo_app();
    app.add_event::<Ping>();
    app.add_system(Stage::Tick, "test.send", 0, |app| app.send_event(Ping(app.world.tick)));
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let s2 = seen.clone();
    app.add_system(Stage::PostTick, "test.recv", 10, move |app| s2.borrow_mut().extend(app.events::<Ping>().iter().map(|p| p.0)));
    app.step(3);
    assert_eq!(*seen.borrow(), vec![0, 1, 2]);
    assert!(app.events::<Ping>().is_empty(), "queues must be empty between ticks");
}

#[test]
fn defer_runs_at_end_of_tick_in_order() {
    let mut app = demo_app();
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let l = log.clone();
    app.add_system(Stage::Tick, "test.defer", 0, move |app| {
        let t = app.world.tick;
        l.borrow_mut().push(format!("sys{t}"));
        let l2 = l.clone();
        app.defer(move |app| l2.borrow_mut().push(format!("deferred{t}@{}", app.world.tick)));
    });
    app.step(2);
    assert_eq!(*log.borrow(), vec!["sys0", "deferred0@1", "sys1", "deferred1@2"]);
    // outside a stage: runs immediately
    let l3 = log.clone();
    app.defer(move |_| l3.borrow_mut().push("now".into()));
    assert_eq!(log.borrow().last().unwrap(), "now");
    assert_eq!(app.deferred_len(), 0);
}

#[test]
fn unloaded_mod_resources_survive_and_compact_json_keeps_opaque() {
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
    struct ModState {
        level: u32,
    }
    impl gv_core::Resource for ModState {
        const NAME: &'static str = "mod.State";
    }
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
    struct Blob {
        x: u64,
    }
    impl gv_core::Resource for Blob {
        const NAME: &'static str = "test.Blob";
        const INSPECT: bool = false;
    }
    let mut with_mod = demo_app();
    with_mod.world.register_resource::<ModState>("mod state");
    with_mod.world.resource_mut::<ModState>().level = 7;
    let bytes = with_mod.snapshot().unwrap();

    let mut without = demo_app();
    without.restore(&bytes).unwrap();
    assert_eq!(without.world.orphan_resource_names(), vec!["mod.State".to_string()]);
    assert_eq!(without.snapshot().unwrap(), bytes, "orphan resource must be written back verbatim");
    without.world.register_resource::<ModState>("mod state");
    assert_eq!(without.world.resource::<ModState>().level, 7);
    assert!(without.world.try_resource::<ModState>().is_some());
    assert!(without.world.has_resource("mod.State"));

    // compact JSON (opaque elided) → import keeps the current opaque value
    let mut a = demo_app();
    a.world.register_resource::<Blob>("opaque");
    a.world.resource_mut::<Blob>().x = 99;
    let h = a.state_hash_hex();
    let j = a.call("snapshot.export", json!({"format": "json"})).unwrap();
    assert_eq!(j["resources"]["test.Blob"], "<opaque>");
    a.call("snapshot.import", json!({"format": "json", "data": j})).unwrap();
    assert_eq!(a.world.resource::<Blob>().x, 99);
    assert_eq!(a.state_hash_hex(), h);
}

/// A sparse resource (`Resource::SPARSE`) is left out of images while it is at its default:
/// registering one changes no image, hash or JSON export of a world that does not use it, an
/// image without it restores it to `Default` without a note, and once it is used it is written
/// and restored like any other.
#[test]
fn a_sparse_resource_at_its_default_is_left_out_of_images() {
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
    struct Kit {
        tools: std::collections::BTreeMap<String, u32>,
    }
    impl gv_core::Resource for Kit {
        const NAME: &'static str = "test.Kit";
        const SPARSE: bool = true;
    }
    let plain = demo_app();
    let mut kit = demo_app();
    kit.world.register_resource::<Kit>("a sparse resource");
    assert!(kit.world.registry().resource_info("test.Kit").unwrap().sparse);
    // At its default: the same image, hash and JSON as a world without it.
    let bytes = plain.snapshot().unwrap();
    assert_eq!(kit.snapshot().unwrap(), bytes);
    assert_eq!(kit.state_hash_hex(), plain.state_hash_hex());
    let j = kit.call("snapshot.export", json!({"format": "json"})).unwrap();
    assert!(j["resources"].get("test.Kit").is_none(), "{}", j["resources"]);
    // An image without it: Default, and no note says it was missing.
    kit.world.resource_mut::<Kit>().tools.insert("torch".into(), 1);
    kit.restore(&bytes).unwrap();
    assert_eq!(*kit.world.resource::<Kit>(), Kit::default());
    assert!(kit.world.restore_notes().iter().all(|n| !n.contains("test.Kit")), "{:?}", kit.world.restore_notes());
    // Used: written, hashed and restored like any resource, in both formats.
    kit.world.resource_mut::<Kit>().tools.insert("torch".into(), 2);
    let used = kit.snapshot().unwrap();
    assert_ne!(used, bytes);
    assert_ne!(kit.state_hash_hex(), plain.state_hash_hex());
    let j = kit.call("snapshot.export", json!({"format": "json"})).unwrap();
    assert_eq!(j["resources"]["test.Kit"], json!({"tools": {"torch": 2}}));
    kit.world.resource_mut::<Kit>().tools.clear();
    kit.restore(&used).unwrap();
    assert_eq!(kit.world.resource::<Kit>().tools.get("torch"), Some(&2));
    kit.world.resource_mut::<Kit>().tools.clear();
    kit.call("snapshot.import", json!({"format": "json", "data": j})).unwrap();
    assert_eq!(kit.world.resource::<Kit>().tools.get("torch"), Some(&2));
    // Back at its default, it leaves the image again.
    kit.world.resource_mut::<Kit>().tools.clear();
    assert_eq!(kit.snapshot().unwrap(), bytes);
    // A resource that is not sparse is written at its default too, and noted when missing.
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
    struct Dense {
        tools: std::collections::BTreeMap<String, u32>,
    }
    impl gv_core::Resource for Dense {
        const NAME: &'static str = "test.Dense";
    }
    let mut dense = demo_app();
    dense.world.register_resource::<Dense>("not sparse");
    assert_ne!(dense.snapshot().unwrap(), bytes);
    dense.restore(&bytes).unwrap();
    assert!(dense.world.restore_notes().iter().any(|n| n.contains("test.Dense")), "{:?}", dense.world.restore_notes());
}

/// Pending work for the test loading gate (a runtime resource: gate fns cannot capture).
struct Pending(usize);

#[test]
fn loading_gates_refuse_api_ticks_until_open() {
    let mut app = App::new();
    app.world.insert_runtime(Pending(2));
    app.add_loading_gate("test", |a| a.world.runtime::<Pending>().map_or(0, |p| p.0));
    assert_eq!(app.loading(), vec![("test", 2)]);
    assert_eq!(app.loading_total(), 2);

    let e = app.call("sim.step", json!({"ticks": 5})).unwrap_err();
    assert_eq!(e.code, codes::BAD_STATE, "{e}");
    assert_eq!(e.data["loading"]["test"], 2, "{e}");
    assert!(e.hint_text().is_some_and(|h| h.contains("engine.wait_ready")), "{e}");
    let e = app
        .call(
            "sim.step_until",
            json!({"until": {"entity": "0v0", "component": "core.Transform2D", "pointer": "/pos/0", "op": "gt", "value": 1}}),
        )
        .unwrap_err();
    assert_eq!(e.code, codes::BAD_STATE, "{e}");
    assert_eq!(app.world.tick, 0, "a refused step must not tick");
    assert_eq!(app.call("sim.status", json!({})).unwrap()["loading"], json!({"test": 2}));

    app.world.runtime_mut::<Pending>().unwrap().0 = 0;
    assert!(app.loading().is_empty());
    let r = app.call("sim.step", json!({"ticks": 5})).unwrap();
    assert_eq!(r["ticks_run"], 5);
    assert_eq!(r["loading"], json!({}));

    // Re-registering a name replaces the gate.
    app.add_loading_gate("test", |_| 1);
    assert_eq!(app.loading(), vec![("test", 1)]);
    assert_eq!(app.control.gates.len(), 1);
}

/// A component naming a simulation-critical "file" the entity needs (test loader below).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
struct Needs {
    file: String,
    /// Ticks this entity ran with its file loaded.
    #[serde(default)]
    used: u32,
    /// Ticks it ran without (a determinism leak if drivers disagree).
    #[serde(default)]
    missed: u32,
}
impl Component for Needs {
    const NAME: &'static str = "test.Needs";
}

/// Fake asset loader: requests complete only in [`io_poll`] (between frames/calls), like
/// gv_assets completions in `poll`.
#[derive(Default)]
struct Loader {
    requested: std::collections::BTreeSet<String>,
    ready: std::collections::BTreeSet<String>,
}

fn io_poll(app: &App) {
    let mut l = app.world.runtime_mut::<Loader>().unwrap();
    let r = std::mem::take(&mut l.requested);
    l.ready.extend(r);
}

/// Uses `Needs` files inside ticks (requesting missing ones, like a lazy in-tick load), spawns
/// one entity with a never-used file in the PostTick of tick 3 (the 4th tick), and registers the loader's gate and
/// prefetcher.
fn loader_app() -> App {
    gv_core::log::set_echo(None);
    let mut app = App::new();
    app.world.register::<Needs>("test: needs a file");
    app.world.insert_runtime(Loader::default());
    app.add_loading_gate("loader", |a| a.world.runtime::<Loader>().map_or(0, |l| l.requested.len()));
    app.add_prefetch("loader", |a| {
        let files: Vec<String> = a.world.store::<Needs>().iter().map(|(_, n)| n.file.clone()).collect();
        let mut l = a.world.runtime_mut::<Loader>().unwrap();
        for f in files {
            if !l.ready.contains(&f) {
                l.requested.insert(f);
            }
        }
    });
    app.add_system(Stage::Tick, "test.use", 0, |app| {
        let ents: Vec<Entity> = app.world.store::<Needs>().entities().to_vec();
        for e in ents {
            let file = app.world.get::<Needs>(e).unwrap().file.clone();
            let ready = app.world.runtime::<Loader>().unwrap().ready.contains(&file);
            if !ready {
                app.world.runtime_mut::<Loader>().unwrap().requested.insert(file);
            }
            let mut n = app.world.get_mut::<Needs>(e).unwrap();
            if ready { n.used += 1 } else { n.missed += 1 }
        }
    });
    app.add_system(Stage::PostTick, "test.spawner", 0, |app| {
        if app.world.tick == 3 {
            let e = app.world.spawn_named("late");
            app.world.insert(e, Needs { file: "late.bin".into(), ..Default::default() });
        }
    });
    let e = app.world.spawn_named("early");
    app.world.insert(e, Needs { file: "early.bin".into(), ..Default::default() });
    app
}

/// Drive `app` to tick `n` with `sim.step {ticks}` calls of at most `chunk`, polling IO whenever
/// a step is refused or stops early (what an agent does with engine.wait_ready). Returns the
/// early stops.
fn drive_api(app: &mut App, n: u64, chunk: u64) -> Vec<Value> {
    let mut stops = Vec::new();
    while app.world.tick < n {
        let want = chunk.min(n - app.world.tick);
        match app.call("sim.step", json!({"ticks": want})) {
            Ok(r) => {
                if !r["stopped"].is_null() {
                    assert!(r["hint"].as_str().is_some_and(|h| h.contains("engine.wait_ready")), "{r}");
                    stops.push(json!({"tick": r["tick"], "stopped": r["stopped"]}));
                    io_poll(app);
                }
            }
            Err(e) => {
                assert_eq!(e.code, codes::BAD_STATE, "{e}");
                io_poll(app);
            }
        }
    }
    stops
}

/// determinism-2 / core-4 / gap4-3: a critical load started inside a tick (or right after it)
/// ends the batch there, so one sim.step of N, N steps of 1 and real-time frames run the same
/// ticks with the same content.
#[test]
fn a_tick_that_starts_a_load_ends_the_batch_for_every_driver() {
    const N: u64 = 20;
    let mut one = loader_app();
    let stops = drive_api(&mut one, N, N);
    // The first call is refused (its prefetch requested early.bin); the resumed batch stops
    // right after the tick that spawned the late entity.
    assert_eq!(json!(stops), json!([{"tick": 4, "stopped": "loading"}]));
    let h = one.state_hash_hex();
    let late = one.world.find_by_name("late")[0];
    let n = one.world.get::<Needs>(late).unwrap().clone();
    assert_eq!((n.used, n.missed), (N as u32 - 4, 0), "the late file was loaded before the late entity's first tick");
    let early = one.world.find_by_name("early")[0];
    assert_eq!(one.world.get::<Needs>(early).unwrap().missed, 0);

    for chunk in [1, 2, 3, 7] {
        let mut a = loader_app();
        drive_api(&mut a, N, chunk);
        assert_eq!(a.state_hash_hex(), h, "sim.step chunks of {chunk}");
    }

    // App::step_checked directly: same stop, same ticks.
    let mut d = loader_app();
    d.prefetch();
    io_poll(&d);
    let (ran, why) = d.step_checked(N);
    assert_eq!((ran, why), (4, Some(gv_core::Stopped::Loading)));
    io_poll(&d);
    assert_eq!(d.step_checked(N - 4), (N - 4, None));
    assert_eq!(d.state_hash_hex(), h);

    // Real-time update with k ticks per frame, IO polled after every frame: a gate closed by
    // a tick ends the frame's batch and drops the accumulated time.
    for k in [1u32, 2, 4, 5, 8] {
        let mut u = loader_app();
        let dt = u.world.resource::<gv_core::Time>().dt as f64;
        let mut frames = 0;
        while u.world.tick < N {
            let ran = u.update(dt * k as f64 + dt * 0.01);
            assert!(ran <= k);
            if u.loading_total() > 0 {
                assert_eq!(u.control.accumulator, 0.0, "gated: no time banked for later");
            }
            io_poll(&u);
            frames += 1;
            assert!(frames < 1000);
        }
        // the last frame may pass N: compare with an API run to the same tick
        let mut c = loader_app();
        drive_api(&mut c, u.world.tick, 1);
        assert_eq!(u.state_hash_hex(), c.state_hash_hex(), "update with {k} ticks per frame");
        assert_eq!(u.world.get::<Needs>(u.world.find_by_name("late")[0]).unwrap().missed, 0);
    }

    // sim.step_until stops the same way.
    let mut s = loader_app();
    let until = json!({"until": {"entity": "0v0", "component": "test.Needs", "pointer": "/used", "op": "ge", "value": 10}});
    let e = s.call("sim.step_until", until.clone()).unwrap_err();
    assert_eq!(e.code, codes::BAD_STATE, "prefetch before the first tick: {e}");
    io_poll(&s);
    let r = s.call("sim.step_until", until.clone()).unwrap();
    assert_eq!((&r["met"], &r["stopped"], &r["tick"]), (&json!(false), &json!("loading"), &json!(4)), "{r}");
    io_poll(&s);
    let r = s.call("sim.step_until", until).unwrap();
    assert_eq!((&r["met"], &r["stopped"], &r["tick"]), (&json!(true), &json!(null), &json!(10)), "{r}");
}

/// determinism-1 / gap4-1 / gap2-3: what the control plane introduces (entity.spawn, a
/// restore) is requested before the next tick, so `[spawn, step]` in one batch and a restore
/// into a fresh app are gated like separate calls.
#[test]
fn control_plane_changes_and_restores_are_prefetched_before_ticks() {
    let mut app = loader_app();
    app.prefetch();
    io_poll(&app);
    assert_eq!(app.loading_total(), 0);
    let r = app
        .call(
            "rpc.batch",
            json!({"calls": [
                {"method": "entity.spawn", "params": {"name": "agent", "components": {"test.Needs": {"file": "agent.bin"}}}},
                {"method": "sim.step", "params": {"ticks": 2}}
            ]}),
        )
        .unwrap();
    assert!(r.to_string().contains("agent.bin") || r.to_string().contains("loading"), "the step is refused while agent.bin loads: {r}");
    assert_eq!(app.world.tick, 0);
    io_poll(&app);
    app.call("sim.step", json!({"ticks": 2})).unwrap();
    let agent = app.world.find_by_name("agent")[0];
    assert_eq!(app.world.get::<Needs>(agent).unwrap().missed, 0);

    // A restore requests what the restored state references (a fresh app has nothing loaded).
    let snap = app.snapshot().unwrap();
    let mut fresh = loader_app();
    fresh.restore(&snap).unwrap();
    assert!(fresh.loading_total() > 0, "restored entities' files are requested at once");
    assert_eq!(fresh.call("sim.step", json!({"ticks": 1})).unwrap_err().code, codes::BAD_STATE);
    io_poll(&fresh);
    fresh.call("sim.step", json!({"ticks": 1})).unwrap();
    app.call("sim.step", json!({"ticks": 1})).unwrap();
    assert_eq!(fresh.state_hash_hex(), app.state_hash_hex(), "restored into a fresh app and continued");
}

// ------------------------------------------------------------------------------ snapshot hardening

/// Raw postcard shape of a format-2 snapshot, to craft corrupt/foreign images in tests.
type RawParts = std::collections::BTreeMap<String, (Option<u64>, Vec<u8>)>;
type RawSnap = (u32, u64, (Vec<u32>, Vec<bool>, Vec<u32>), RawParts, RawParts);

fn raw(bytes: &[u8]) -> RawSnap {
    postcard::from_bytes(bytes).expect("format-2 snapshot")
}
fn unraw(s: &RawSnap) -> Vec<u8> {
    postcard::to_stdvec(s).unwrap()
}

/// Expect a refused import/restore with INVALID_PARAMS naming `part`, and no state change.
fn assert_refused(app: &mut App, params: Value, part: &str) -> gv_core::ApiError {
    let h = app.state_hash_hex();
    let e = app.call("snapshot.import", params).expect_err("corrupt image must be refused");
    assert_eq!(e.code, codes::INVALID_PARAMS, "{e}");
    assert_eq!(e.data["part"], part, "{e} {}", e.data);
    assert!(e.hint_text().is_some(), "{e}");
    assert_eq!(app.state_hash_hex(), h, "a refused image must not change anything");
    e
}

/// core-1, gap2-2: corrupt allocators, ticks, rows and huge entity indices are refused by name
/// (no aliasing, no panics, no 12 GB sparse arrays), through JSON and postcard alike.
#[test]
fn corrupt_snapshots_are_refused_without_changing_state() {
    let mut app = demo_app();
    app.step(10);
    let good = app.call("snapshot.export", json!({"format": "json"})).unwrap();
    let import = |v: &Value| json!({"format": "json", "data": v});

    let mut j = good.clone();
    j["alloc"]["alive"].as_array_mut().unwrap().pop();
    assert_refused(&mut app, import(&j), "alloc");
    let mut j = good.clone();
    let live = j["alloc"]["alive"].as_array().unwrap().iter().position(|a| a == true).unwrap();
    j["alloc"]["free"].as_array_mut().unwrap().push(json!(live));
    assert_refused(&mut app, import(&j), "alloc");
    let mut j = good.clone();
    j["tick"] = json!(1u64 << 60);
    assert_refused(&mut app, import(&j), "tick");
    let mut j = good.clone();
    j["components"]["test.Velocity"].as_array_mut().unwrap().push(json!(["3000000000v0", {"v": [0.0, 0.0]}]));
    let e = assert_refused(&mut app, import(&j), "column");
    assert_eq!(e.data["name"], "test.Velocity");
    let mut j = good.clone();
    let first = j["components"]["test.Velocity"][0].clone();
    j["components"]["test.Velocity"].as_array_mut().unwrap().push(first);
    assert_refused(&mut app, import(&j), "column");
    let mut j = good.clone();
    j["extra"] = json!(1);
    assert_refused(&mut app, import(&j), "envelope");

    // Postcard: a row whose entity index is 3e9 used to resize the sparse array to 12 GB.
    let bytes = app.snapshot().unwrap();
    let mut s = raw(&bytes);
    let col: Vec<(u64, (f32, f32))> = vec![(3_000_000_000, (0.0, 0.0))];
    s.3.get_mut("test.Velocity").unwrap().1 = postcard::to_stdvec(&col).unwrap();
    let b64 = |b: &[u8]| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b);
    let e = assert_refused(&mut app, json!({"format": "postcard", "data": b64(&unraw(&s))}), "column");
    assert_eq!(e.data["row"], 0);
    // Leftover bytes after the last row mean another layout wrote the column.
    let mut s = raw(&bytes);
    s.3.get_mut("test.Velocity").unwrap().1.push(0);
    assert_refused(&mut app, json!({"format": "postcard", "data": b64(&unraw(&s))}), "column");
    // A truncated envelope or a corrupt allocator: refused too, App::restore included.
    assert!(app.restore(&bytes[..bytes.len() - 3]).is_err());
    let mut s = raw(&bytes);
    s.2.2.push(0);
    assert!(app.restore(&unraw(&s)).is_err());
    assert_eq!(app.snapshot().unwrap(), bytes);
}

/// gap2-1: postcard is positional; a column written with another layout of the type (reordered,
/// removed field) is refused by name instead of being silently misdecoded.
#[test]
fn layout_changes_are_refused_by_name() {
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
    struct HeatV1 {
        temp: f32,
        limit: f32,
    }
    impl Component for HeatV1 {
        const NAME: &'static str = "mod.Heat";
    }
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
    struct HeatReordered {
        limit: f32,
        temp: f32,
    }
    impl Component for HeatReordered {
        const NAME: &'static str = "mod.Heat";
    }
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
    struct HeatRemoved {
        temp: f32,
    }
    impl Component for HeatRemoved {
        const NAME: &'static str = "mod.Heat";
    }
    let mut a = demo_app();
    a.world.register::<HeatV1>("heat");
    let e = a.world.find_by_name("b1")[0];
    a.world.insert(e, HeatV1 { temp: 20.0, limit: 90.0 });
    let bytes = a.snapshot().unwrap();

    let mut b = demo_app();
    b.world.register::<HeatReordered>("heat");
    let h = b.state_hash_hex();
    let err = b.restore(&bytes).expect_err("reordered fields must not misdecode");
    assert!(err.to_string().contains("mod.Heat") && err.to_string().contains("different layout"), "{err}");
    assert_eq!(b.state_hash_hex(), h);

    let mut c = demo_app();
    c.world.register::<HeatRemoved>("heat");
    assert!(c.restore(&bytes).is_err(), "a removed field must not misdecode");

    // Unchanged layout (doc edits do not matter) loads fine.
    let mut d = demo_app();
    d.world.register::<HeatV1>("heat, with a better doc");
    d.restore(&bytes).unwrap();
    assert_eq!(d.world.get_cloned::<HeatV1>(e), Some(HeatV1 { temp: 20.0, limit: 90.0 }));

    // An orphan column with another layout is not adopted later: kept and reported instead.
    let mut f = demo_app();
    f.restore(&bytes).unwrap();
    f.world.register::<HeatReordered>("heat");
    assert_eq!(f.world.orphan_names(), vec!["mod.Heat".to_string()]);
    assert!(f.world.restore_notes().iter().any(|n| n.contains("mod.Heat")), "{:?}", f.world.restore_notes());
}

/// core-7, gap2-6: rows a mod left behind for entities despawned while it was not loaded are
/// dropped (and reported) on adoption, not attached to dead or reused entities.
#[test]
fn orphan_rows_of_despawned_entities_do_not_become_ghosts() {
    let mut with_mod = demo_app();
    with_mod.world.register::<Fuel>("fuel");
    let e = with_mod.world.find_by_name("b1")[0];
    with_mod.world.insert(e, Fuel(7.5));
    let bytes = with_mod.snapshot().unwrap();

    let mut without = demo_app();
    without.restore(&bytes).unwrap();
    without.call("entity.despawn", json!({"entity": e})).unwrap();
    let reused = without.world.spawn();
    assert_eq!(reused.index, e.index, "the index is reused with a new generation");
    let saved = without.snapshot().unwrap();

    let mut later = demo_app();
    later.world.register::<Fuel>("fuel");
    let r = later
        .call(
            "snapshot.import",
            json!({"format": "postcard", "data": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &saved)}),
        )
        .unwrap();
    assert!(r["notes"].to_string().contains("mod.Fuel"), "{r}");
    assert!(!later.world.has::<Fuel>(reused), "no ghost component on the reused entity");
    assert_eq!(later.world.store::<Fuel>().len(), 0);
    later.world.insert(reused, Fuel(1.0)); // used to trip the stale-row debug assertion
    assert_eq!(later.world.get_cloned::<Fuel>(reused), Some(Fuel(1.0)));
}

/// core-6, gap2-7, gap2-15: unloaded-mod columns and resources survive JSON export → import, and
/// JSON-sourced orphans are adopted once the type is registered (binary loads included).
#[test]
fn orphans_survive_json_round_trips_and_are_adopted() {
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
    struct ModState {
        level: u32,
    }
    impl gv_core::Resource for ModState {
        const NAME: &'static str = "mod.State";
    }
    let mut with_mod = demo_app();
    with_mod.world.register::<Fuel>("fuel");
    with_mod.world.register_resource::<ModState>("mod state");
    let e = with_mod.world.find_by_name("b2")[0];
    with_mod.world.insert(e, Fuel(3.25));
    with_mod.world.resource_mut::<ModState>().level = 9;
    let bytes = with_mod.snapshot().unwrap();

    // binary orphans → JSON export → JSON import → binary → adopted
    let mut without = demo_app();
    without.restore(&bytes).unwrap();
    let j = without.call("snapshot.export", json!({"format": "json"})).unwrap();
    assert!(j["orphan_columns"]["mod.Fuel"].is_object(), "{}", j["orphan_columns"]);
    assert!(j["orphan_resources"]["mod.State"].is_object());
    let mut other = demo_app();
    other.call("snapshot.import", json!({"format": "json", "data": j})).unwrap();
    assert_eq!(other.world.orphan_names(), vec!["mod.Fuel".to_string()]);
    assert_eq!(other.world.orphan_resource_names(), vec!["mod.State".to_string()]);
    assert_eq!(other.snapshot().unwrap(), bytes, "orphans written back verbatim");

    // JSON-sourced orphans (exported where the mod was loaded, imported where it is not)...
    let j = with_mod.call("snapshot.export", json!({"format": "json"})).unwrap();
    let mut json_orphans = demo_app();
    json_orphans.call("snapshot.import", json!({"format": "json", "data": j})).unwrap();
    assert_eq!(json_orphans.world.orphan_names(), vec!["mod.Fuel".to_string()]);
    let via_bin = json_orphans.snapshot().unwrap();
    // ...are adopted on a binary load into a build that has the mod.
    let mut adopt = demo_app();
    adopt.world.register::<Fuel>("fuel");
    adopt.world.register_resource::<ModState>("mod state");
    adopt.restore(&via_bin).unwrap();
    assert_eq!(adopt.world.get_cloned::<Fuel>(e), Some(Fuel(3.25)));
    assert_eq!(adopt.world.resource::<ModState>().level, 9);
    assert!(adopt.world.orphan_names().is_empty() && adopt.world.orphan_resource_names().is_empty());
    assert_eq!(adopt.state_hash(), with_mod.state_hash());
}

/// agent_ux-3, gap4-4, gap2-10: a compact image ("<opaque>") imported into an engine whose opaque
/// value differs resets it (the plugin rebuilds it) and says so, instead of grafting the
/// importing engine's own state onto the image.
#[test]
fn compact_import_does_not_keep_a_foreign_opaque_resource() {
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
    struct Blob {
        x: u64,
    }
    impl gv_core::Resource for Blob {
        const NAME: &'static str = "test.Blob";
        const INSPECT: bool = false;
    }
    let mut a = demo_app();
    a.world.register_resource::<Blob>("opaque");
    a.world.resource_mut::<Blob>().x = 99;
    let j = a.call("snapshot.export", json!({"format": "json"})).unwrap();
    assert!(j["opaque"]["test.Blob"].is_string());

    let mut b = demo_app();
    b.world.register_resource::<Blob>("opaque");
    b.world.resource_mut::<Blob>().x = 5;
    let r = b.call("snapshot.import", json!({"format": "json", "data": j})).unwrap();
    assert_eq!(b.world.resource::<Blob>().x, 0, "reset to Default, not b's own value");
    assert!(r["notes"].to_string().contains("test.Blob"), "{r}");
}

/// core-14, agent_ux-9, docs_tests-12, core-3: world.set_resource (and Lua, scenes, imports)
/// enforce the same invariants as sim.set / sim.seed: no dt of 0, negative, milliseconds or
/// non-finite, and no core.Rng state that makes Rng::below loop forever.
#[test]
fn resource_writes_cannot_break_time_or_rng() {
    let mut app = demo_app();
    let h = app.state_hash_hex();
    for dt in [json!(0.0), json!(-0.01), json!(16.6), json!(1e30)] {
        let e = app.call("world.set_resource", json!({"name": "core.Time", "pointer": "/dt", "value": dt})).unwrap_err();
        assert_eq!(e.code, codes::INVALID_PARAMS, "{e}");
        assert!(e.message.contains("milliseconds") && e.hint_text().is_some(), "{e}");
    }
    let e = app.call("world.set_resource", json!({"name": "core.Rng", "value": {"state": 0, "inc": 0}})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS, "{e}");
    assert!(e.message.contains("sim.seed"), "{e}");
    assert_eq!(app.state_hash_hex(), h, "refused writes change nothing");
    // The same checks guard snapshot imports.
    let mut j = app.call("snapshot.export", json!({"format": "json"})).unwrap();
    j["resources"]["core.Time"]["dt"] = json!(0.0);
    assert_eq!(err_code(app.call("snapshot.import", json!({"format": "json", "data": j}))), codes::INVALID_PARAMS);
    // sim.set is all-or-nothing and says what it expects.
    let e = app.call("sim.set", json!({"timescale": 2.0, "dt": 16.0})).unwrap_err();
    assert!(e.message.contains("milliseconds"), "{e}");
    assert_eq!(app.control.timescale, 1.0);
    // Valid writes still work; a degenerate generator can no longer hang below().
    app.call("world.set_resource", json!({"name": "core.Time", "pointer": "/dt", "value": 0.008})).unwrap();
    let mut rng = Rng::seeded(1);
    assert_eq!(rng.below(0), 0);
    let mut stuck: Rng = serde_json::from_value(json!({"state": 0, "inc": 0})).unwrap();
    let _ = stuck.below(7); // terminates (bounded rejection loop)
    assert!(app.alpha().is_finite());
}

/// core-5, X-friction-1: sim.step_until is bounded and refuses conditions it can never meet up
/// front (typo'd op, dead entity, unknown component, non-numeric bound) instead of running every
/// tick; an unmet run reports the last value it saw.
#[test]
fn step_until_refuses_impossible_conditions_and_is_bounded() {
    let mut app = demo_app();
    let e = app.world.find_by_name("b0")[0];
    let until =
        |op: &str, value: Value| json!({"entity": e, "component": "core.Transform2D", "pointer": "/pos/0", "op": op, "value": value});
    let call = |app: &mut App, p: Value| app.call("sim.step_until", p);

    let r = call(&mut app, json!({"until": until("ge", json!(0.5)), "max_ticks": 1u64 << 40}));
    assert_eq!(err_code(r), codes::INVALID_PARAMS);
    let r = call(&mut app, json!({"until": until("below", json!(0.5))}));
    assert_eq!(err_code(r), codes::INVALID_PARAMS, "a typo'd op is a params error");
    let r = call(&mut app, json!({"until": until("lt", json!("x"))}));
    assert_eq!(err_code(r), codes::INVALID_PARAMS);
    let mut dead = until("ge", json!(0.5));
    dead["entity"] = json!("999v1");
    let e404 = call(&mut app, json!({"until": dead})).unwrap_err();
    assert_eq!(e404.code, codes::NOT_FOUND);
    assert!(e404.hint_text().unwrap().contains("entity.find"), "{e404}");
    let mut typo = until("ge", json!(0.5));
    typo["component"] = json!("core.Transfrom2D");
    assert_eq!(err_code(call(&mut app, json!({"until": typo}))), codes::INVALID_PARAMS);
    assert_eq!(app.world.tick, 0, "nothing ran");

    let r = call(&mut app, json!({"until": until("lt", json!(-100.0)), "max_ticks": 5})).unwrap();
    assert_eq!(r["met"], false);
    assert_eq!(r["ticks_run"], 5);
    assert!(r["last_value"].is_number(), "{r}");
}

/// core-11: a stale last_panic (e.g. after recovering with snapshot.load) does not stop
/// sim.step_until after one tick; a new panic still does, with a hint.
#[test]
fn step_until_ignores_a_stale_panic_but_stops_on_a_new_one() {
    let mut app = demo_app();
    app.add_system(Stage::Tick, "test.bomb", 0, |app| {
        if app.world.tick == 2 || app.world.tick == 40 {
            panic!("boom");
        }
    });
    app.call("snapshot.save", json!({"slot": "s"})).unwrap();
    app.call("sim.step", json!({"ticks": 5})).unwrap();
    assert!(app.last_panic.is_some());
    app.call("snapshot.load", json!({"slot": "s"})).unwrap();
    app.world.tick = 3; // past the first bomb; last_panic is still set
    let e = app.world.find_by_name("b0")[0];
    let r = app
        .call("sim.step_until", json!({"until": {"entity": e, "component": "core.Transform2D", "pointer": "/pos/0", "op": "ge", "value": 1.5}, "max_ticks": 1000}))
        .unwrap();
    assert!(r["ticks_run"].as_u64().unwrap() > 1, "{r}");
    assert_eq!(r["met"], false, "the new panic at tick 40 stops it: {r}");
    assert_eq!(r["stopped"], "panic");
    assert!(r["hint"].is_string());
}

/// core-16, agent_ux-7, core-12: failed all-or-nothing calls leave the state hash (allocator
/// included) and later entity ids untouched; entity.remove validates before removing.
#[test]
fn failed_spawn_and_remove_change_nothing() {
    let mut app = demo_app();
    let h = app.state_hash_hex();
    let bad = json!({"name": "x", "components": {"core.Transform2D": {"pos": [0, 0]}, "test.Velocity": {"v": "fast"}}});
    assert_eq!(err_code(app.call("entity.spawn", bad.clone())), codes::INVALID_PARAMS);
    assert_eq!(app.state_hash_hex(), h, "fresh slot popped exactly");
    // A reused (free-list) slot is put back exactly too.
    let victim = app.world.find_by_name("b4")[0];
    app.call("entity.despawn", json!({"entity": victim})).unwrap();
    let h = app.state_hash_hex();
    assert_eq!(err_code(app.call("entity.spawn", bad)), codes::INVALID_PARAMS);
    assert_eq!(app.state_hash_hex(), h, "reused slot returned to the free list");
    let next = app.call("entity.spawn", json!({"name": "y"})).unwrap();
    assert_eq!(next["entity"], json!(format!("{}v{}", victim.index, victim.generation + 1)), "ids did not shift");

    let e = app.world.find_by_name("b3")[0];
    let h = app.state_hash_hex();
    let r = app.call("entity.remove", json!({"entity": e, "components": ["test.Velocity", "core.Transfrom2D"]}));
    assert_eq!(err_code(r), codes::INVALID_PARAMS);
    assert_eq!(app.state_hash_hex(), h, "no partial removal behind an error");
    assert!(app.world.has::<Velocity>(e));
}

/// core-13: a panic in PostTick (before the clear systems) and a restore never let events leak
/// into another tick.
#[test]
fn events_do_not_survive_a_panicking_post_tick_or_a_restore() {
    struct Ping;
    let mut app = demo_app();
    app.add_event::<Ping>();
    app.add_system(Stage::Tick, "test.send", 0, |app| app.send_event(Ping));
    app.add_system(Stage::PostTick, "test.bomb", 5, |app| {
        if app.world.tick == 1 {
            panic!("boom in PostTick");
        }
    });
    app.step(3);
    assert!(app.last_panic.is_some());
    assert!(app.events::<Ping>().is_empty(), "cleared even though PostTick stopped early");
    let snap = app.snapshot().unwrap();
    app.send_event(Ping); // from the control plane, between ticks
    app.restore(&snap).unwrap();
    assert!(app.events::<Ping>().is_empty(), "a restore drops in-flight events");
}

/// core-17: app.systems works from inside a stage (a script calling gv.call during a tick).
#[test]
fn app_systems_is_complete_inside_a_stage() {
    let mut app = demo_app();
    let seen = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let s2 = seen.clone();
    app.add_system(Stage::Tick, "test.ask", 0, move |app| {
        let r = app.call("app.systems", json!({})).unwrap();
        s2.set(r.as_array().unwrap().len());
    });
    let outside = app.call("app.systems", json!({})).unwrap().as_array().unwrap().len();
    app.step(1);
    assert!(outside > 0);
    assert_eq!(seen.get(), outside, "the same list inside a stage");
}

type Counter = std::rc::Rc<std::cell::Cell<u32>>;

/// An app with a no_rollback method (counts its effects), a deferred one, and a count of
/// PostRestore runs.
fn batch_app() -> (App, Counter, Counter) {
    #[derive(Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct NoParams {}
    let mut app = demo_app();
    let written = Counter::default();
    let w = written.clone();
    app.api.add("test.write_file", gv_core::spec("test", "An effect outside the world").mutates().no_rollback(), move |_, _: NoParams| {
        w.set(w.get() + 1);
        Ok(json!({}))
    });
    app.api.add_deferred("test.later", gv_core::spec("test", "Replies later"), |_, _: NoParams, _| Ok(()));
    let restores = Counter::default();
    let r = restores.clone();
    app.add_system(Stage::PostRestore, "test.count_restores", 0, move |_| r.set(r.get() + 1));
    (app, written, restores)
}

/// core-8, docs_tests-4, core-9: rpc.batch params are typed, and a batch it cannot run (nested,
/// deferred, or an atomic batch with a method a rollback cannot undo) is refused before anything
/// runs.
#[test]
fn rpc_batch_refuses_up_front_what_it_cannot_run_or_undo() {
    let (mut app, written, _) = batch_app();
    let h = app.state_hash();
    let spawn = json!({"method": "entity.spawn", "params": {"name": "probe"}});
    let refused = |app: &mut App, p: Value| app.call("rpc.batch", p).expect_err("refused");

    let e = refused(&mut app, json!({"atomic": true, "calls": [spawn, {"method": "rpc.batch", "params": {"calls": []}}]}));
    assert_eq!((e.code, e.data["index"].clone()), (codes::INVALID_PARAMS, json!(1)), "{e:?}");
    assert!(e.hint_text().unwrap().contains("nothing was run"), "{e:?}");
    let e = refused(&mut app, json!({"calls": [spawn, {"method": "test.later"}]}));
    assert_eq!((e.code, e.data["index"].clone()), (codes::BAD_STATE, json!(1)), "{e:?}");
    let e = refused(&mut app, json!({"atomic": true, "calls": [spawn, {"method": "test.write_file"}]}));
    assert_eq!((e.code, e.data["method"].clone()), (codes::INVALID_PARAMS, json!("test.write_file")), "{e:?}");
    assert!(e.message.contains("rollback cannot undo"), "{e:?}");

    // Typos and wrong types are errors, not silently non-atomic batches.
    let e = refused(&mut app, json!({"atomc": true, "calls": [spawn]}));
    assert_eq!((e.code, e.data["field"].clone()), (codes::INVALID_PARAMS, json!("atomc")), "{e:?}");
    assert_eq!(e.data["similar"], json!(["atomic"]), "{e:?}");
    let e = refused(&mut app, json!({"atomic": "true", "calls": [spawn]}));
    assert_eq!(e.data["field"], "atomic", "{e:?}");
    let e = refused(&mut app, json!({"calls": [{"method": "entity.spawn", "parms": {}}]}));
    assert_eq!(e.code, codes::INVALID_PARAMS, "{e:?}");

    assert_eq!(written.get(), 0);
    assert!(app.world.find_by_name("probe").is_empty(), "no call ran");
    assert_eq!(app.state_hash(), h);

    // Outside an atomic batch the method runs; unknown methods stay per-call failures.
    let r =
        app.call("rpc.batch", json!({"stop_on_error": false, "calls": [{"method": "test.write_file"}, {"method": "nope.nope"}]})).unwrap();
    assert_eq!((written.get(), r["failed"].clone()), (1, json!(1)), "{r}");
}

/// core-10, docs_tests-1: an atomic rollback also undoes sim control, last_panic and snapshot
/// slots; a batch whose first call fails does not even restore (PostRestore does not run).
#[test]
fn atomic_rollback_undoes_control_state_and_slots() {
    let (mut app, _, restores) = batch_app();
    app.call("snapshot.save", json!({"slot": "keep"})).unwrap();
    let slots = app.call("snapshot.list", json!({})).unwrap();
    app.last_panic = Some("an earlier panic".into());
    let (paused, timescale, max_ticks) = (app.control.paused, app.control.timescale, app.control.max_ticks_per_update);
    let h = app.state_hash();
    let r = app
        .call(
            "rpc.batch",
            json!({"atomic": true, "calls": [
                {"method": "sim.set", "params": {"timescale": 0.0, "max_ticks_per_update": 1}},
                {"method": "sim.resume"},
                {"method": "sim.pause"},
                {"method": "snapshot.delete", "params": {"slot": "keep"}},
                {"method": "snapshot.save", "params": {"slot": "new"}},
                {"method": "sim.step", "params": {"ticks": 3}},
                {"method": "entity.get", "params": {"entity": "999v0"}}
            ]}),
        )
        .unwrap();
    assert_eq!((r["failed"].clone(), r["rolled_back"].clone()), (json!(1), json!(true)), "{r}");
    assert_eq!(app.state_hash(), h);
    assert_eq!((app.control.paused, app.control.timescale, app.control.max_ticks_per_update), (paused, timescale, max_ticks));
    assert_eq!(app.last_panic.as_deref(), Some("an earlier panic"));
    assert_eq!(app.call("snapshot.list", json!({})).unwrap(), slots, "slot 'keep' is back, 'new' is gone");
    assert_eq!(restores.get(), 1);

    let r = app.call("rpc.batch", json!({"atomic": true, "calls": [{"method": "entity.get", "params": {"entity": "999v0"}}]})).unwrap();
    assert_eq!(r["rolled_back"], true);
    assert_eq!(restores.get(), 1, "nothing ran, so nothing was restored");
}

/// X-friction-3, core-9: the discover summary shows the exceptional flags; unknown names and
/// keys are errors with suggestions; the built-ins have schemas too.
#[test]
fn discover_flags_errors_and_builtins() {
    let (mut app, _, _) = batch_app();
    let d = app.call("rpc.discover", json!({})).unwrap();
    let entry = |name: &str| d["methods"].as_array().unwrap().iter().find(|m| m["name"] == name).cloned().unwrap();
    assert_eq!(entry("sim.step")["control_only"], true);
    assert_eq!(entry("test.later")["deferred"], true);
    assert_eq!(entry("test.write_file")["no_rollback"], true);
    let get = entry("entity.get");
    assert!(get.get("control_only").is_none() && get.get("deferred").is_none() && get.get("no_rollback").is_none(), "{get}");
    assert!(d["groups"].as_array().unwrap().iter().any(|g| g == "rpc"));

    let e = app.call("rpc.discover", json!({"method": "entity.spawm"})).unwrap_err();
    assert_eq!(e.code, codes::METHOD_NOT_FOUND);
    assert!(e.data["similar"].as_array().unwrap().iter().any(|s| s == "entity.spawn"), "{e:?}");
    let e = app.call("rpc.discover", json!({"group": "entty"})).unwrap_err();
    assert_eq!((e.code, e.data["similar"].clone()), (codes::INVALID_PARAMS, json!(["entity"])), "{e:?}");
    let e = app.call("rpc.discover", json!({"grup": "entity"})).unwrap_err();
    assert_eq!((e.code, e.data["field"].clone()), (codes::INVALID_PARAMS, json!("grup")), "{e:?}");

    let b = app.call("rpc.discover", json!({"method": "rpc.batch"})).unwrap();
    assert!(b["methods"][0]["params"]["properties"]["atomic"]["description"].is_string(), "{b}");
    let rpc = app.call("rpc.discover", json!({"group": "rpc"})).unwrap();
    assert_eq!(rpc["methods"].as_array().unwrap().len(), 2);
}

/// X-friction-5: a wrong or missing field is named with only its own schema (plus the
/// definitions it refers to); an unknown field keeps the full schema and gets suggestions.
#[test]
fn param_errors_name_the_field() {
    let mut app = demo_app();
    let e = app.call("sim.step", json!({"ticks": "many"})).unwrap_err();
    assert_eq!((e.code, e.data["field"].clone()), (codes::INVALID_PARAMS, json!("ticks")), "{e:?}");
    assert!(e.data["field_schema"].is_object() && e.data.get("params_schema").is_none(), "{e:?}");

    let e = app.call("sim.step", json!({"tiks": 3})).unwrap_err();
    assert_eq!((e.data["field"].clone(), e.data["similar"].clone()), (json!("tiks"), json!(["ticks"])), "{e:?}");

    let e = app.call("entity.get", json!({})).unwrap_err();
    assert_eq!(e.data["field"], "entity", "{e:?}");

    let bad_op = json!({"until": {"entity": "0v0", "component": "core.Transform2D", "pointer": "/pos/0", "op": "below", "value": 1}});
    let e = app.call("sim.step_until", bad_op).unwrap_err();
    assert_eq!(e.data["field"], "until", "{e:?}");
    assert!(e.data["field_schema"]["$defs"].is_object(), "the field's schema stands alone: {e:?}");
    assert!(e.hint_text().unwrap().contains("rpc.discover {\"method\":\"sim.step_until\"}"), "{e:?}");
}

/// X-friction-2: a NOT_FOUND for a dead id suggests the live entity with the same index.
#[test]
fn not_found_entity_errors_suggest_the_live_id() {
    let mut app = demo_app();
    let old = app.call("entity.spawn", json!({"name": "a"})).unwrap()["entity"].clone();
    app.call("entity.despawn", json!({"entity": old})).unwrap();
    let new = app.call("entity.spawn", json!({"name": "a"})).unwrap()["entity"].clone();
    assert_ne!(old, new);
    let e = app.call("entity.get", json!({"entity": old})).unwrap_err();
    assert_eq!((e.code, e.data["similar"].clone()), (codes::NOT_FOUND, json!([new])), "{e:?}");
    assert!(e.hint_text().unwrap().contains("entity.find"), "{e:?}");
    let e = app.call("entity.get", json!({"entity": "99999v0"})).unwrap_err();
    assert!(e.data.get("similar").is_none(), "{e:?}");
}

/// core-15: snapshot.diff is `identical` only when the hashes are; it reports allocator and
/// orphan differences that the JSON image does not show.
#[test]
fn snapshot_diff_sees_the_allocator_and_orphans() {
    let mut app = demo_app();
    app.call("snapshot.save", json!({"slot": "a"})).unwrap();
    let e = app.call("entity.spawn", json!({"name": "tmp"})).unwrap()["entity"].clone();
    app.call("entity.despawn", json!({"entity": e})).unwrap();
    app.call("snapshot.save", json!({"slot": "b"})).unwrap();
    let d = app.call("snapshot.diff", json!({"a": "a", "b": "b"})).unwrap();
    assert_eq!((d["identical"].clone(), d["change_count"].clone(), d["spawned_count"].clone()), (json!(false), json!(0), json!(0)), "{d}");
    assert_ne!(d["hash_a"], d["hash_b"]);
    assert_eq!(d["allocator"]["next_spawn_a"], e, "{d}");
    assert_ne!(d["allocator"]["next_spawn_b"], e, "{d}");
    let same = app.call("snapshot.diff", json!({"a": "b", "b": "current"})).unwrap();
    assert_eq!((same["identical"].clone(), same.get("allocator")), (json!(true), None), "{same}");

    // Orphan data (a component this build does not have) that differs.
    let mut with_mod = demo_app();
    with_mod.world.register::<Fuel>("fuel");
    let b1 = with_mod.world.find_by_name("b1")[0];
    with_mod.world.insert(b1, Fuel(1.0));
    let one = with_mod.snapshot().unwrap();
    with_mod.world.insert(b1, Fuel(2.0));
    let two = with_mod.snapshot().unwrap();
    let mut without = demo_app();
    without.restore(&one).unwrap();
    without.call("snapshot.save", json!({"slot": "one"})).unwrap();
    without.restore(&two).unwrap();
    let d = without.call("snapshot.diff", json!({"a": "one", "b": "current"})).unwrap();
    assert_eq!((d["identical"].clone(), d["orphan_columns"].clone()), (json!(false), json!(["mod.Fuel"])), "{d}");
}

/// agent_ux-13: entity lists are bounded by max_changes, with totals and `truncated`.
#[test]
fn snapshot_diff_bounds_entity_lists() {
    let mut app = demo_app();
    app.call("snapshot.save", json!({"slot": "pre"})).unwrap();
    for i in 0..30 {
        app.call("entity.spawn", json!({"name": format!("n{i}")})).unwrap();
    }
    let d = app.call("snapshot.diff", json!({"a": "pre", "b": "current", "max_changes": 5})).unwrap();
    assert_eq!((d["spawned"].as_array().unwrap().len(), d["spawned_count"].clone()), (5, json!(30)), "{d}");
    assert_eq!(d["truncated"], true);
    let back = app.call("snapshot.diff", json!({"a": "current", "b": "pre", "max_changes": 5})).unwrap();
    assert_eq!((back["despawned"].as_array().unwrap().len(), back["despawned_count"].clone()), (5, json!(30)), "{back}");
}

/// gap3-11: integer params are u64 everywhere, so a huge limit/offset behaves the same natively
/// and in wasm (usize is 32-bit there).
#[test]
fn huge_integer_params_work_on_every_platform() {
    let mut app = demo_app();
    let r = app.call("world.query", json!({"limit": 4294967296u64})).unwrap();
    assert_eq!(r["entities"].as_array().unwrap().len(), 10);
    let r = app.call("world.query", json!({"offset": 4294967296u64})).unwrap();
    assert_eq!((r["entities"].as_array().unwrap().len(), r["offset"].clone()), (0, json!(4294967296u64)));
    app.call("log.tail", json!({"limit": 9999999999u64})).unwrap();
    app.call("snapshot.diff", json!({"max_changes": 9999999999u64})).unwrap();
}

// ------------------------------------------------------------------------- holds and claims

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

/// A held simulation (an agent program owns it, `agent.run`) ticks only when its holder steps it,
/// and the control link refuses changes from everyone else, before anything runs.
#[test]
fn a_held_simulation_runs_no_ticks_of_its_own_and_refuses_outside_changes() {
    let mut app = demo_app();
    app.control.hold = Some(gv_core::Hold { owner: "test.holder", allow: &["sim.pause"], hint: "wait for the holder" });
    let rpc = |app: &mut App, method: &str, params: Value| -> Value {
        let raw = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
        serde_json::from_str(&app.handle_json(&raw).response.unwrap()).unwrap()
    };
    assert_eq!(app.update(1.0), 0, "no real-time ticks while held");
    assert_eq!(app.world.tick, 0);

    let r = rpc(&mut app, "sim.step", json!({"ticks": 3}));
    assert_eq!(r["error"]["code"], codes::BAD_STATE, "{r}");
    assert_eq!(r["error"]["data"]["held_by"], "test.holder");
    assert_eq!(r["error"]["data"]["hint"], "wait for the holder");
    assert_eq!(app.world.tick, 0);

    // Reads pass; a batch with one change is refused before any of its calls runs.
    assert!(rpc(&mut app, "world.stats", json!({}))["result"].is_object());
    let n = app.world.entity_count();
    let r = rpc(
        &mut app,
        "rpc.batch",
        json!({"calls": [{"method": "entity.spawn", "params": {"name": "x"}}, {"method": "sim.step", "params": {}}]}),
    );
    assert!(r["error"]["message"].as_str().unwrap().contains("rpc.batch (its call 'entity.spawn')"), "{r}");
    assert_eq!(app.world.entity_count(), n);
    assert!(rpc(&mut app, "rpc.batch", json!({"calls": [{"method": "world.stats"}]}))["result"].is_object());

    // The allow list passes; the holder (calls inside the engine) is not affected.
    assert!(rpc(&mut app, "sim.pause", json!({}))["result"].is_object());
    assert_eq!(app.call("sim.status", json!({})).unwrap()["held_by"], "test.holder");
    app.call("sim.step", json!({"ticks": 2})).unwrap();
    assert_eq!(app.world.tick, 2);

    app.control.hold = None;
    app.control.paused = false;
    assert!(app.call("sim.status", json!({})).unwrap().get("held_by").is_none());
    assert!(app.update(1.0) > 0, "released: real time ticks again");
}

#[test]
fn claimed_replies_go_to_the_claimer_and_dropped_ones_to_nobody() {
    let mut app = demo_app();
    app.api.add_deferred("test.later", gv_core::spec("test", "reply later"), |_, _: NoParams, _| Ok(()));
    let later = |app: &mut App| match app.dispatch("test.later", json!({}), true) {
        gv_core::Reply::Deferred(t) => t,
        gv_core::Reply::Now(r) => panic!("{r:?}"),
    };
    // Claimed: the reply waits for take_claimed and never reaches the control link.
    let t = later(&mut app);
    app.api.claim(t);
    assert!(app.api.take_claimed(t).is_none(), "not there yet");
    app.api.complete(t, Ok(json!(1)));
    assert!(app.api.take_completed().is_empty());
    assert_eq!(app.api.take_claimed(t).unwrap().unwrap(), json!(1));
    assert!(app.api.take_claimed(t).is_none(), "taken once");
    // Dropped before or after it arrives: nobody gets it, nothing is kept.
    let t = later(&mut app);
    app.api.claim(t);
    app.api.drop_claim(t);
    app.api.complete(t, Ok(json!(2)));
    assert!(app.api.take_completed().is_empty() && app.api.take_claimed(t).is_none());
    let t = later(&mut app);
    app.api.claim(t);
    app.api.complete(t, Ok(json!(3)));
    app.api.drop_claim(t);
    assert!(app.api.take_claimed(t).is_none());
    // Not claimed: the control link gets it as before. Completing forgets lifetime and abandon.
    let t = later(&mut app);
    app.api.set_lifetime(t, 300.0);
    app.api.abandon(t);
    assert_eq!((app.api.lifetime(t), app.api.is_abandoned(t)), (Some(300.0), true));
    app.api.complete(t, Ok(json!(4)));
    assert_eq!((app.api.lifetime(t), app.api.is_abandoned(t)), (None, false));
    let done = app.api.take_completed();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].1.as_ref().unwrap(), &json!(4));
}

/// A deferred method may reply inside its own handler; claiming it afterwards still takes the
/// reply away from the control link (agent programs claim after dispatch).
#[test]
fn a_reply_that_came_before_its_claim_goes_to_the_claimer() {
    let mut app = App::new();
    app.api.add_deferred("test.sync", gv_core::spec("test", "replies at once"), |app, _: NoParams, tok| {
        app.api.complete(tok, Ok(json!(7)));
        Ok(())
    });
    let tok = match app.dispatch("test.sync", json!({}), true) {
        gv_core::Reply::Deferred(t) => t,
        gv_core::Reply::Now(r) => panic!("{r:?}"),
    };
    app.api.claim(tok);
    assert_eq!(app.api.take_claimed(tok).unwrap().unwrap(), json!(7));
    assert!(app.api.take_completed().is_empty());
}

/// A point that is a pair or a point on a body (an untagged enum, like the workshop's RopePoint).
#[derive(Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[allow(dead_code)]
enum Spot {
    /// [x, y].
    At([f32; 2]),
    /// A point on a body.
    On {
        at: [f32; 2],
        #[serde(default)]
        body: Option<Entity>,
    },
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct TieParams {
    from: Spot,
    #[serde(default)]
    via: Vec<Spot>,
}

/// Friction #55: a value that fits none of an untagged enum's forms used to say only "data did
/// not match any variant of untagged enum Spot". It names the form it came closest to, where that
/// form fails, and gives the form's schema.
#[test]
fn untagged_enum_errors_name_the_closest_form() {
    let mut app = demo_app();
    app.api.add("test.tie", gv_core::spec("test", "Tie"), |_, _: TieParams| Ok(json!({})));
    assert!(app.call("test.tie", json!({"from": [0.0, 1.0], "via": [{"at": [1.0, 1.0], "body": "1v0"}]})).is_ok());

    let e = app.call("test.tie", json!({"from": {"at": [0.0, 1.0], "entity": "3v0"}})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    assert!(!e.message.contains("did not match any variant"), "{e:?}");
    assert_eq!(
        e.message,
        "test.tie: `from` fits none of the 2 forms of Spot; the closest is form 2 (A point on a body), which fails at from.entity: unknown field `entity` (known: at, body)"
    );
    assert_eq!((e.data["field"].clone(), e.data["path"].clone()), (json!("from"), json!("from.entity")), "{e:?}");
    assert_eq!((e.data["form"].clone(), e.data["forms"].clone()), (json!(2), json!(2)), "{e:?}");
    assert_eq!(e.data["closest"]["required"], json!(["at"]), "the closest form's schema: {e:?}");
    assert!(e.data["closest"]["$defs"]["Entity"].is_object(), "it stands alone: {e:?}");
    assert!(e.hint_text().unwrap().contains("rpc.discover {\"method\":\"test.tie\"}"), "{e:?}");

    // Too short a pair is closest to the pair; a body without `at`, in a list, to the other form.
    let e = app.call("test.tie", json!({"from": [0.5]})).unwrap_err();
    assert!(e.message.ends_with("the closest is form 1 ([x, y]), which fails at from: expected 2 items, got 1"), "{e:?}");
    let e = app.call("test.tie", json!({"from": [0.0, 0.0], "via": [[0.0, 0.0], {"body": "1v0", "pos": [1, 2]}]})).unwrap_err();
    assert_eq!((e.data["field"].clone(), e.data["path"].clone()), (json!("via"), json!("via[1].at")), "{e:?}");
    assert!(e.message.contains("`via[1]` fits none of the 2 forms of Spot"), "{e:?}");
    assert!(e.message.ends_with("via[1].at: missing field `at`; via[1].pos: unknown field `pos` (known: at, body)"), "{e:?}");
}

/// `World::check_json` answers what `set_json` would, for typed and runtime-defined components,
/// without an entity and without changing the world.
#[test]
fn check_json_validates_a_component_without_touching_the_world() {
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
    #[serde(deny_unknown_fields)]
    struct Load {
        kg: f32,
    }
    impl Component for Load {
        const NAME: &'static str = "test.Load";
        fn check_invariants(&self) -> Result<(), String> {
            if self.kg >= 0.0 { Ok(()) } else { Err(format!("kg must be >= 0, got {}", self.kg)) }
        }
    }
    let mut app = demo_app();
    app.world.register::<Load>("a load");
    app.world.register_dynamic("mod.Tag", "a tag", json!({"type": "object"})).unwrap();
    let h = app.state_hash_hex();
    let w = &app.world;
    assert!(w.check_json("test.Load", json!({"kg": 2.5})).is_ok());
    assert!(w.check_json("core.Transform2D", json!({"pos": [1.0, 2.0]})).is_ok());
    assert!(w.check_json("mod.Tag", json!({"any": ["thing"]})).is_ok());
    let e = w.check_json("test.Load", json!({"kg": "heavy"})).unwrap_err();
    assert!(matches!(e, gv_core::ReflectError::Deserialize { .. }), "{e:?}");
    let e = w.check_json("test.Load", json!({"kg": 1.0, "lb": 2.0})).unwrap_err();
    assert!(matches!(e, gv_core::ReflectError::Deserialize { .. }), "{e:?}");
    let e = w.check_json("test.Load", json!({"kg": -1.0})).unwrap_err();
    assert!(matches!(&e, gv_core::ReflectError::Invalid { msg, .. } if msg.contains(">= 0")), "{e:?}");
    let e = w.check_json("test.Laod", json!({"kg": 1.0})).unwrap_err();
    assert!(matches!(&e, gv_core::ReflectError::UnknownComponent { similar, .. } if similar.contains(&"test.Load".to_string())), "{e:?}");
    assert_eq!(app.world.count_named("test.Load").unwrap(), 0, "nothing was inserted");
    assert_eq!(app.state_hash_hex(), h, "the world did not change");
}

/// `World::store_version` / `resource_version`: the same number while nothing of the column
/// (the resource) was written, a new one after every way of writing it: a mutable borrow, a
/// typed insert or remove, a reflected write, a despawn that took a row, a restore. Reads, and
/// writes to other columns, leave it alone. It is not state: the hash does not know it.
#[test]
fn versions_change_when_a_column_or_a_resource_may_have_been_written() {
    use gv_core::{Name, Time};
    let mut app = demo_app();
    let e = app.world.entities().next().unwrap();
    let other = app.world.entities().nth(1).unwrap();
    let v =
        |app: &App| (app.world.store_version::<Velocity>(), app.world.store_version::<Transform2D>(), app.world.resource_version::<Time>());
    let hash = app.state_hash_hex();
    let seen = v(&app);
    // Reading changes nothing.
    assert!(app.world.get::<Velocity>(e).is_some() && !app.world.store::<Velocity>().is_empty());
    let _ = (app.world.resource::<Time>().dt, app.world.get_json(e, "test.Velocity").unwrap(), app.snapshot().unwrap());
    app.call("entity.get", json!({"entity": e})).unwrap();
    app.call("world.resource", json!({"name": "core.Time"})).unwrap();
    assert!(app.world.check_json("test.Velocity", json!({"v": [1.0, 2.0]})).is_ok());
    assert_eq!((v(&app), app.state_hash_hex()), (seen, hash.clone()), "reads");
    // Another column or resource written: these stay.
    app.world.insert(e, Name("first".into()));
    app.world.resource_mut::<Rng>().range_f32(0.0, 1.0);
    assert_eq!(v(&app), seen, "other columns");
    let hash = app.state_hash_hex();

    // Every way of writing a column gives it a new version, and only it.
    let mut last = seen;
    let mut wrote = |app: &mut App, what: &str, column: usize, f: &mut dyn FnMut(&mut App)| {
        f(app);
        let now = v(app);
        let (was, is) = ([last.0, last.1, last.2], [now.0, now.1, now.2]);
        for i in 0..3 {
            assert_eq!(was[i] != is[i], i == column, "{what}: version {i} was {} and is {}", was[i], is[i]);
        }
        last = now;
    };
    wrote(&mut app, "get_mut", 0, &mut |app| drop(app.world.get_mut::<Velocity>(e)));
    wrote(&mut app, "store_mut", 0, &mut |app| drop(app.world.store_mut::<Velocity>()));
    wrote(&mut app, "insert", 0, &mut |app| {
        app.world.insert(e, Velocity { v: [3.0, 4.0] });
    });
    wrote(&mut app, "remove", 0, &mut |app| {
        app.world.remove::<Velocity>(other);
    });
    wrote(&mut app, "set_json", 0, &mut |app| app.world.set_json(other, "test.Velocity", json!({"v": [0.0, 1.0]})).unwrap());
    wrote(&mut app, "entity.set", 0, &mut |app| {
        drop(app.call("entity.set", json!({"entity": e, "components": {"test.Velocity": {"v": [5.0, 6.0]}}})).unwrap())
    });
    wrote(&mut app, "entity.patch", 0, &mut |app| {
        app.call("entity.patch", json!({"entity": e, "component": "test.Velocity", "pointer": "/v/0", "value": 7.0})).unwrap();
    });
    wrote(&mut app, "remove_by_name", 0, &mut |app| {
        let _ = app.world.remove_by_name(other, "test.Velocity").unwrap();
    });
    wrote(&mut app, "store_mut of the other", 1, &mut |app| drop(app.world.store_mut::<Transform2D>()));
    wrote(&mut app, "resource_mut", 2, &mut |app| app.world.resource_mut::<Time>().dt = 0.01);
    wrote(&mut app, "insert_resource", 2, &mut |app| app.world.insert_resource(Time::default()));
    wrote(&mut app, "world.set_resource", 2, &mut |app| {
        app.call("world.set_resource", json!({"name": "core.Time", "pointer": "/dt", "value": 0.02})).unwrap();
    });
    // A despawn gives a new version to the columns the entity had a row in, and to no other.
    let lone = app.world.spawn();
    app.world.insert(lone, Transform2D::default());
    let before = v(&app);
    app.world.despawn(lone);
    let after = v(&app);
    assert_eq!((before.0 == after.0, before.1 == after.1, before.2 == after.2), (true, false, true), "despawn");
    // A restore replaces everything: every version is new, also when the state is the same.
    let image = app.snapshot().unwrap();
    let before = v(&app);
    app.restore(&image).unwrap();
    let after = v(&app);
    assert!(before.0 != after.0 && before.1 != after.1 && before.2 != after.2, "restore: {before:?} {after:?}");
    assert_eq!(app.snapshot().unwrap(), image, "versions are not state");
    assert_ne!(app.state_hash_hex(), hash, "the writes above are");
    // No two worlds share a version.
    let b = demo_app();
    assert!(v(&b).0 != after.0 && v(&b).1 != after.1 && v(&b).2 != after.2);
    // By NAME: the same number as the typed one; none for a name nobody registered.
    assert_eq!(app.world.store_version_named("test.Velocity"), Some(app.world.store_version::<Velocity>()));
    assert_eq!(app.world.store_version_named(Transform2D::NAME), Some(app.world.store_version::<Transform2D>()));
    assert_eq!(app.world.store_version_named("test.Nothing"), None);
    let named = app.world.store_version_named("test.Velocity");
    drop(app.world.get_mut::<Velocity>(e));
    assert_ne!(app.world.store_version_named("test.Velocity"), named, "a write is seen by name too");
}
