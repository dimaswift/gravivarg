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
const GOLDEN: &str = "65ad99aae483cfc8";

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
    assert!(err.data["hint"].as_str().unwrap_or("").contains("repeatedly"), "{err:?}");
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
