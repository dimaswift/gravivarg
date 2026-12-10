//! Hooks, vars persistence, signals, mods, hot reload and the script.* API.
//! Runs natively (`cargo test -p gv_script`) and under node (`cargo wtest -p gv_script`).
mod common;
use common::*;
use gv_core::{Entity, Name, Signal, Transform2D, codes, json};
use gv_script::{Mods, ScriptPlugin};
use serde_json::Value;
use std::borrow::Cow;

#[test]
fn spinner_hooks_run_and_vars_persist() {
    let mut app = app();
    let e = spawn(&mut app, "core:/scripts/spinner.lua", json!({"speed": 3.0}));
    app.step(1);
    let s = script(&app, e);
    assert!(s.started, "on_spawn ran");
    assert!(s.enabled && s.error.is_none(), "{:?}", s.error);
    assert_eq!(vars(&app, e), json!({"speed": 3, "turns": 0}));

    // 3 rad/s for 200 ticks of 1/60 s = 10 rad: one full turn, then 10 - 2π.
    app.step(199);
    let v = vars(&app, e);
    assert_eq!(v["turns"], json!(1), "{v}");
    let rot = app.world.get::<Transform2D>(e).unwrap().rot;
    assert!((rot - (10.0 - std::f32::consts::TAU)).abs() < 1e-3, "rot = {rot}");

    // Vars written from outside are seen by the next hook.
    app.call("entity.patch", json!({"entity": e, "component": "script.Script", "pointer": "/vars/speed", "value": 0})).unwrap();
    app.step(10);
    assert_eq!(app.world.get::<Transform2D>(e).unwrap().rot, rot);
}

#[test]
fn on_spawn_runs_once_and_can_be_rearmed() {
    let mut app = app();
    put(&mut app, "test:/count.lua", "function on_spawn(self) self.vars.spawns = (self.vars.spawns or 0) + 1 end");
    let e = spawn(&mut app, "test:/count.lua", json!({}));
    app.step(5);
    assert_eq!(vars(&app, e)["spawns"], json!(1));
    app.world.get_mut::<gv_script::Script>(e).unwrap().started = false;
    app.step(1);
    assert_eq!(vars(&app, e)["spawns"], json!(2));
}

#[test]
fn hooks_may_live_in_a_returned_module_table() {
    let mut app = app();
    put(&mut app, "test:/module.lua", "local M = {}\nfunction M.on_tick(self, dt) self.vars.n = (self.vars.n or 0) + 1 end\nreturn M");
    let e = spawn(&mut app, "test:/module.lua", json!({}));
    app.step(3);
    assert_eq!(vars(&app, e)["n"], json!(3));
}

#[test]
fn vars_round_trip_json_shapes() {
    let mut app = app();
    put(&mut app, "test:/shapes.lua", "function on_tick(self) self.vars.n += 1 end");
    let init = json!({"n": 0, "list": [1, 2, 3], "empty_list": [], "empty_map": {}, "nested": {"a": [true, "x", 1.5]}, "big": 9007199254740991_i64});
    let e = spawn(&mut app, "test:/shapes.lua", init.clone());
    app.step(2);
    let mut want = init;
    want["n"] = json!(2);
    assert_eq!(vars(&app, e), want);
}

#[test]
fn signals_reach_on_name_then_on_signal_and_cascade_between_scripts() {
    let mut app = app();
    let a = spawn(&mut app, "core:/scripts/echo.lua", json!({"max": 4}));
    let b = spawn(&mut app, "core:/scripts/echo.lua", json!({"max": 4}));
    // Outside a tick: delivered immediately (including the ping-pong cascade it causes).
    let r = app.call("script.signal", json!({"entity": a, "name": "ping", "data": {"n": 0, "from": b.to_string()}})).unwrap();
    assert_eq!(r["delivered"], json!(5), "{r}"); // n = 0..4
    assert_eq!(vars(&app, a)["pings"], json!(3));
    assert_eq!(vars(&app, b)["pings"], json!(2));
    assert!(app.events::<Signal>().is_empty(), "event queue stays empty between ticks");

    // A signal without its own handler goes to on_signal(self, name, data).
    app.call("script.signal", json!({"entity": a, "name": "hello", "data": [1, 2]})).unwrap();
    assert_eq!(vars(&app, a)["heard"], json!(1));
    assert_eq!(vars(&app, a)["last"], json!("hello"));

    // Inside a tick: core.Signal events sent by Rust systems are dispatched at PostTick 900.
    app.add_system(gv_core::Stage::Tick, "test.poke", 500, move |app| {
        if app.world.tick == 3 {
            app.send_event(Signal { entity: a, name: Cow::Borrowed("poke"), data: json!({"x": 1}) });
        }
    });
    app.step(5);
    assert_eq!(vars(&app, a)["last"], json!("poke"));
    assert_eq!(vars(&app, a)["heard"], json!(2));
}

#[test]
fn signal_cascades_are_bounded_per_tick() {
    let mut app = app();
    let a = spawn(&mut app, "core:/scripts/echo.lua", json!({"max": 1000}));
    let b = spawn(&mut app, "core:/scripts/echo.lua", json!({"max": 1000}));
    let r = app.call("script.signal", json!({"entity": a, "name": "ping", "data": {"n": 0, "from": b.to_string()}})).unwrap();
    // Default script.Settings.max_signal_rounds = 8: the first signal + 7 echo rounds.
    assert_eq!(r["delivered"], json!(8), "{r}");
    let stats = app.call("script.stats", json!({})).unwrap();
    assert_eq!(stats["dropped_signals"], json!(1), "{stats}");
    app.step(1);
    assert!(app.events::<Signal>().is_empty());
}

#[test]
fn scripts_use_gv_api_and_queries() {
    let mut app = app();
    put(
        &mut app,
        "test:/api.lua",
        r#"
function on_spawn(self)
    local child = gv.spawn({ name = "child", components = { ["core.Transform2D"] = { pos = { 1, 2 } } } })
    self.vars.child = child
    self.vars.found = #gv.find("child")
    self.vars.has_t = gv.has(child, "core.Transform2D")
    self.vars.pos = gv.get(child, "core.Transform2D").pos
    gv.patch(child, "core.Transform2D", "/rot", 0.5)
    self.vars.rot = gv.get(child, "core.Transform2D").rot
    self.vars.with_t = #gv.query({ with = { "core.Transform2D" }, without = { "script.Script" } })
    local r = gv.call("entity.get", { entity = child })
    self.vars.via_call = r.components["core.Name"]
    local ok, err = gv.try_call("sim.step", { ticks = 1 })
    self.vars.step_err = err.message
    local _, err2 = gv.try_call("entity.spwan", {})
    self.vars.typo_similar = err2.data.similar[1]
    self.vars.tick = gv.tick()
    self.vars.dt = gv.dt()
end
function on_tick(self)
    if gv.exists(self.vars.child) then gv.despawn(self.vars.child) end
end
"#,
    );
    let e = spawn(&mut app, "test:/api.lua", json!({}));
    app.step(1);
    let s = script(&app, e);
    assert!(s.error.is_none(), "{:?}", s.error);
    let v = vars(&app, e);
    let child: Entity = v["child"].as_str().unwrap().parse().unwrap();
    assert_eq!(v["found"], json!(1));
    assert_eq!(v["has_t"], json!(true));
    assert_eq!(v["pos"], json!([1, 2]));
    assert_eq!(v["rot"], json!(0.5));
    assert_eq!(v["with_t"], json!(1));
    assert_eq!(v["via_call"], json!("child"));
    assert!(v["step_err"].as_str().unwrap().contains("control-plane only"), "{v}");
    assert_eq!(v["typo_similar"], json!("entity.spawn"));
    assert_eq!(v["tick"], json!(0));
    assert!((v["dt"].as_f64().unwrap() - 1.0 / 60.0).abs() < 1e-6);
    assert!(!app.world.is_alive(child), "despawned by on_tick");
}

#[test]
fn script_errors_disable_only_that_entity_and_reload_recovers() {
    let mut app = app();
    put(
        &mut app,
        "test:/bad.lua",
        "function on_tick(self)\n  local t = nil\n  self.vars.n = (self.vars.n or 0) + 1\n  if self.vars.n == 3 then return t.x end\nend",
    );
    let bad = spawn(&mut app, "test:/bad.lua", json!({}));
    let good = spawn(&mut app, "core:/scripts/spinner.lua", json!({}));
    app.step(5);
    let s = script(&app, bad);
    assert!(!s.enabled);
    let msg = s.error.unwrap();
    assert!(msg.starts_with("test:/bad.lua:4:"), "chunk name + line: {msg}");
    assert_eq!(vars(&app, bad)["n"], json!(2), "vars of the failing hook are not written back");
    assert!(script(&app, good).enabled);
    assert!(app.world.get::<Transform2D>(good).unwrap().rot > 0.0);

    let errs = errors(&mut app);
    assert_eq!(errs.len(), 1, "{errs:?}");
    let e = &errs[0];
    assert_eq!(e["kind"], json!("runtime"));
    assert_eq!(e["hook"], json!("on_tick"));
    assert_eq!(e["entity"], json!(bad.to_string()));
    assert_eq!(e["tick"], json!(2));
    assert!(e["traceback"][0].as_str().unwrap().starts_with("test:/bad.lua:4"), "{e}");
    assert!(!e["hint"].as_str().unwrap().is_empty());

    // Fix + hot reload: the asset generation changes, the script recompiles and is re-enabled.
    put(&mut app, "test:/bad.lua", "function on_tick(self) self.vars.n = (self.vars.n or 0) + 10 end");
    app.step(1);
    let s = script(&app, bad);
    assert!(s.enabled && s.error.is_none());
    assert_eq!(vars(&app, bad)["n"], json!(12), "vars survive the reload");
}

#[test]
fn hot_reload_keeps_vars_and_survives_syntax_errors() {
    let mut app = app();
    put(&mut app, "test:/counter.lua", "function on_tick(self) self.vars.n = (self.vars.n or 0) + 1 end");
    let e = spawn(&mut app, "test:/counter.lua", json!({}));
    app.step(3);
    assert_eq!(vars(&app, e)["n"], json!(3));

    put(&mut app, "test:/counter.lua", "function on_tick(self) self.vars.n += 100 end end");
    app.step(2);
    assert_eq!(vars(&app, e)["n"], json!(3), "broken version does not run");
    let errs = errors(&mut app);
    assert_eq!(errs.last().unwrap()["kind"], json!("syntax"));
    assert!(errs.last().unwrap()["message"].as_str().unwrap().starts_with("test:/counter.lua:1:"), "{errs:?}");
    let list = app.call("script.list", json!({})).unwrap();
    let info = list["scripts"].as_array().unwrap().iter().find(|s| s["src"] == "test:/counter.lua").unwrap().clone();
    assert_eq!(info["status"], json!("error"));
    assert_eq!(info["generation"], json!(2));

    put(&mut app, "test:/counter.lua", "function on_tick(self) self.vars.n += 100 end");
    app.step(1);
    assert_eq!(vars(&app, e)["n"], json!(103));
    let r = app.call("script.reload", json!({"src": "test:/counter.lua"})).unwrap();
    assert_eq!(r["reloaded"], json!(["test:/counter.lua"]));
}

#[test]
fn missing_script_is_reported_not_fatal() {
    let mut app = app();
    let e = spawn(&mut app, "core:/scripts/nope.lua", json!({}));
    app.step(2);
    let errs = errors(&mut app);
    assert_eq!(errs.len(), 1, "reported once: {errs:?}");
    assert_eq!(errs[0]["kind"], json!("load"));
    // The entity says why it does nothing (and is not retried every tick).
    let s = script(&app, e);
    assert!(!s.enabled, "an entity whose script cannot load is disabled");
    assert!(s.error.as_deref().unwrap_or("").contains("cannot load"), "{s:?}");
    let bad = app.call("script.reload", json!({"src": "nopackage.lua"})).unwrap_err();
    assert_eq!(bad.code, codes::INVALID_PARAMS);
    assert!(bad.data["hint"].is_string());
}

#[test]
fn top_level_code_is_read_only() {
    // Top-level code runs again on hot reload and when a save is loaded into a fresh engine: it
    // may define constants and functions only. Reading the world there would bake a value that
    // depends on *when* the chunk compiled (script-6), so reads are refused like writes.
    let mut app = app();
    put(&mut app, "test:/toplevel.lua", "local e = gv.spawn({})\nfunction on_tick(self) end");
    put(&mut app, "test:/toplevel_rng.lua", "local r = math.random()\nfunction on_tick(self) end");
    put(&mut app, "test:/toplevel_read.lua", "local n = #gv.query('core.Transform2D')\nfunction on_tick(self) end");
    put(&mut app, "test:/toplevel_tick.lua", "START = gv.tick()\nfunction on_tick(self) end");
    put(&mut app, "test:/toplevel_call.lua", "local w = gv.call('world.stats')\nfunction on_tick(self) end");
    put(
        &mut app,
        "test:/toplevel_ok.lua",
        "local SPEED = 3\nlocal function twice(x) return 2 * x end\nprint('loaded')\nfunction on_tick(self) self.vars.ok = twice(SPEED) end",
    );
    let bad: Vec<Entity> = ["toplevel", "toplevel_rng", "toplevel_read", "toplevel_tick", "toplevel_call"]
        .iter()
        .map(|n| spawn(&mut app, &format!("test:/{n}.lua"), json!({})))
        .collect();
    let c = spawn(&mut app, "test:/toplevel_ok.lua", json!({}));
    let before = app.world.entities().count();
    app.step(1);
    assert_eq!(app.world.entities().count(), before);
    let errs = errors(&mut app);
    assert_eq!(errs.len(), 5, "{errs:?}");
    for e in &errs {
        assert_eq!(e["hook"], json!("chunk"));
        assert!(e["message"].as_str().unwrap().contains("top-level code may only define constants and functions"), "{e}");
    }
    for e in bad {
        assert!(!script(&app, e).enabled, "a chunk that fails to load disables its entities");
    }
    assert_eq!(vars(&app, c)["ok"], json!(6));
}

#[test]
fn script_globals_are_frozen_after_load() {
    let mut app = app();
    put(&mut app, "test:/glob.lua", "counter = 0\nfunction on_tick(self) counter = counter + 1 end");
    let e = spawn(&mut app, "test:/glob.lua", json!({}));
    app.step(1);
    let s = script(&app, e);
    assert!(!s.enabled);
    assert!(s.error.as_deref().unwrap().contains("readonly"), "{s:?}");
    let errs = errors(&mut app);
    assert!(errs[0]["hint"].as_str().unwrap().contains("self.vars"), "{errs:?}");
}

#[test]
fn bad_vars_are_reported() {
    let mut app = app();
    put(&mut app, "test:/badvars.lua", "function on_tick(self) self.vars.f = function() end end");
    let e = spawn(&mut app, "test:/badvars.lua", json!({"keep": 1}));
    app.step(1);
    let s = script(&app, e);
    assert!(!s.enabled);
    assert_eq!(errors(&mut app)[0]["kind"], json!("vars"));
    assert_eq!(vars(&app, e), json!({"keep": 1}));
}

#[test]
fn mods_load_tick_and_see_signals() {
    let mut app = app_with(ScriptPlugin::default().with_mod("core", "core:/scripts/main.lua"));
    put(
        &mut app,
        "core:/scripts/uses_core.lua",
        "function on_tick(self) self.vars.v = CORE.version; self.vars.c = CORE.clamp(5, 0, 2) end",
    );
    let e = spawn(&mut app, "core:/scripts/uses_core.lua", json!({}));
    let echo = spawn(&mut app, "core:/scripts/echo.lua", json!({}));
    app.step(3);
    assert_eq!(vars(&app, e), json!({"v": "0.1", "c": 2}));
    app.call("script.signal", json!({"entity": echo, "name": "hello"})).unwrap();
    let m = app.world.resource::<Mods>().mods[0].clone();
    assert!(m.loaded && m.enabled && m.error.is_none(), "{m:?}");
    assert_eq!(Value::Object(m.vars.0), json!({"loaded_at": 0, "ticks": 3, "signals": {"hello": 1}}));

    // Other packages cannot see core's globals.
    put(&mut app, "other:/peek.lua", "function on_tick(self) self.vars.sees = CORE ~= nil end");
    let p = spawn(&mut app, "other:/peek.lua", json!({}));
    app.step(1);
    assert_eq!(vars(&app, p)["sees"], json!(false));

    let r = app.call("script.unload_mod", json!({"package": "core"})).unwrap();
    assert_eq!(r["unloaded"], json!("core"));
    app.step(1);
    assert!(!script(&app, e).enabled, "CORE is gone after unload");
    let r = app.call("script.load_mod", json!({"package": "core", "src": "core:/scripts/main.lua"})).unwrap();
    assert!(r["hooks"].as_array().unwrap().contains(&json!("on_load")));
    app.call("script.reload", json!({})).unwrap();
    app.step(1);
    assert!(script(&app, e).enabled);
    assert_eq!(app.world.resource::<Mods>().mods[0].vars.0["ticks"], json!(1), "on_load ran again");

    let bad = app.call("script.load_mod", json!({"package": "core", "src": "other:/peek.lua"})).unwrap_err();
    assert_eq!(bad.code, codes::INVALID_PARAMS);
    let bad = app.call("script.unload_mod", json!({"package": "nope"})).unwrap_err();
    assert_eq!(bad.code, codes::NOT_FOUND);
}

#[test]
fn list_stats_and_errors_api() {
    let mut app = app();
    let a = spawn(&mut app, "core:/scripts/spinner.lua", json!({}));
    app.world.insert(a, Name("wheel".into()));
    spawn(&mut app, "core:/scripts/echo.lua", json!({}));
    app.step(2);
    let l = app.call("script.list", json!({"src": "core:/scripts/spinner.lua"})).unwrap();
    assert_eq!(l["total"], json!(1));
    assert_eq!(l["entities"][0]["name"], json!("wheel"));
    let spinner = l["scripts"].as_array().unwrap().iter().find(|s| s["src"] == "core:/scripts/spinner.lua").unwrap().clone();
    assert_eq!(spinner["hooks"], json!(["on_spawn", "on_tick"]));
    let echo = l["scripts"].as_array().unwrap().iter().find(|s| s["src"] == "core:/scripts/echo.lua").unwrap().clone();
    assert_eq!(echo["hooks"], json!(["on_signal", "on_ping"]));

    let s = app.call("script.stats", json!({"reset": true})).unwrap();
    assert_eq!(s["scripted_entities"], json!(2));
    assert!(s["memory_bytes"].as_u64().unwrap() > 0);
    let tick = s["hooks"].as_array().unwrap().iter().find(|h| h["hook"] == "on_tick").unwrap().clone();
    assert_eq!(tick["calls"], json!(2));
    assert_eq!(app.call("script.stats", json!({})).unwrap()["hooks"], json!([]));

    // Paging over errors with a cursor.
    put(&mut app, "test:/boom.lua", "function on_tick(self) error('boom ' .. gv.tick()) end");
    for _ in 0..3 {
        spawn(&mut app, "test:/boom.lua", json!({}));
    }
    app.step(1);
    let page = app.call("script.errors", json!({"limit": 2, "after": 0})).unwrap();
    assert_eq!(page["errors"].as_array().unwrap().len(), 2);
    let cursor = page["cursor"].clone();
    let rest = app.call("script.errors", json!({"after": cursor, "clear": true})).unwrap();
    assert_eq!(rest["errors"].as_array().unwrap().len(), 1);
    assert!(rest["errors"][0]["message"].as_str().unwrap().contains("boom 2"));
    assert_eq!(app.call("script.errors", json!({})).unwrap()["errors"], json!([]));

    let bad = app.call("script.list", json!({"bogus": 1})).unwrap_err();
    assert_eq!(bad.code, codes::INVALID_PARAMS);
}

#[test]
fn eval_from_a_script_is_rejected() {
    let mut app = app();
    put(&mut app, "test:/evil.lua", "function on_tick(self) gv.call('script.eval', {code = '1'}) end");
    let e = spawn(&mut app, "test:/evil.lua", json!({}));
    app.step(1);
    assert!(script(&app, e).error.unwrap().contains("control-plane only"));
}

#[test]
fn heap_addresses_never_reach_serialized_state() {
    let run = || {
        let mut app = app();
        put(&mut app, "test:/addr.lua", "function on_tick(self) local t = {} error('bad ' .. tostring(t)) end");
        let e = spawn(&mut app, "test:/addr.lua", json!({}));
        app.step(1);
        (script(&app, e).error.unwrap(), app.state_hash())
    };
    let (msg, hash) = run();
    assert!(msg.contains("bad table: 0x?"), "{msg}");
    // Another VM allocates at other addresses; the state must not notice.
    let _warm = (0..3).map(|_| app()).collect::<Vec<_>>();
    assert_eq!(run().1, hash);
}

#[test]
fn api_methods_are_documented_and_flagged() {
    let app = app();
    let infos: Vec<_> = app.api.infos().filter(|i| i.group == "script").collect();
    let names: Vec<&str> = infos.iter().map(|i| i.name).collect();
    assert_eq!(
        names,
        [
            "script.call",
            "script.errors",
            "script.eval",
            "script.list",
            "script.load_mod",
            "script.reload",
            "script.signal",
            "script.stats",
            "script.unload_mod"
        ]
    );
    for i in &infos {
        assert!(!i.example.is_null(), "{} needs an example", i.name);
        assert!(i.params["additionalProperties"] == json!(false), "{} params must deny unknown fields", i.name);
        let control =
            ["script.call", "script.eval", "script.reload", "script.signal", "script.load_mod", "script.unload_mod"].contains(&i.name);
        // script.list/errors/stats are runtime diagnostics (hook timings, Lua heap size, error
        // ring): `host`, so hooks cannot branch on them; script.eval can read them.
        assert!(!i.scriptable, "{}: no script.* method is callable from hooks", i.name);
        assert_eq!(i.host, !control, "{}", i.name);
        assert_eq!(i.mutates, control, "{}", i.name);
    }
}

#[test]
fn a_broken_mod_is_reported_once_and_marked_in_its_state() {
    // A mod whose hot-reloaded source fails used to recompile (and log) on every tick while
    // script.Mods still said it was healthy.
    let mut app = app_with(ScriptPlugin::default().with_mod("core", "core:/scripts/main.lua"));
    app.step(2);
    put(&mut app, "core:/scripts/main.lua", "function on_tick(self) end end");
    app.step(50);
    let errs = errors(&mut app);
    assert_eq!(errs.iter().filter(|e| e["hook"] == "chunk").count(), 1, "compiled once per change: {errs:?}");
    let m = app.world.resource::<Mods>().mods[0].clone();
    assert!(!m.enabled && m.error.as_deref().unwrap_or("").contains("main.lua"), "{m:?}");

    // A top-level endless loop is not re-run (a full budget burned) every tick either.
    put(&mut app, "core:/scripts/main.lua", "while true do end");
    app.step(20);
    assert_eq!(errors(&mut app).iter().filter(|e| e["kind"] == "budget").count(), 1);

    // Fixing the file re-enables it.
    put(&mut app, "core:/scripts/main.lua", MAIN);
    app.step(1);
    let m = app.world.resource::<Mods>().mods[0].clone();
    assert!(m.enabled && m.error.is_none(), "{m:?}");
}

#[test]
fn fixed_init_hooks_run_again_after_reload() {
    let mut app = app_with(ScriptPlugin::default().with_mod("core", "core:/scripts/boot.lua"));
    put(
        &mut app,
        "core:/scripts/sp.lua",
        "function on_spawn(self) self.vars.speed = nil + 1 end\nfunction on_tick(self) self.vars.v = self.vars.speed * 2 end",
    );
    put(
        &mut app,
        "core:/scripts/boot.lua",
        "function on_load(self) self.vars.x = nil + 1 end\nfunction on_tick(self) self.vars.y = self.vars.x * 2 end",
    );
    let e = spawn(&mut app, "core:/scripts/sp.lua", json!({}));
    app.step(1);
    let s = script(&app, e);
    assert!(!s.enabled && !s.started, "a failed on_spawn is retried once re-enabled: {s:?}");
    let m = app.world.resource::<Mods>().mods[0].clone();
    assert!(!m.enabled && !m.loaded, "{m:?}");

    put(
        &mut app,
        "core:/scripts/sp.lua",
        "function on_spawn(self) self.vars.speed = 2 end\nfunction on_tick(self) self.vars.v = self.vars.speed * 2 end",
    );
    put(
        &mut app,
        "core:/scripts/boot.lua",
        "function on_load(self) self.vars.x = 3 end\nfunction on_tick(self) self.vars.y = self.vars.x * 2 end",
    );
    app.call("script.reload", json!({})).unwrap();
    app.step(1);
    let s = script(&app, e);
    assert!(s.enabled && s.started, "{s:?}");
    assert_eq!(vars(&app, e), json!({"speed": 2, "v": 4}));
    let m = app.world.resource::<Mods>().mods[0].clone();
    assert!(m.enabled && m.loaded, "{m:?}");
    assert_eq!(Value::Object(m.vars.0), json!({"x": 3, "y": 6}));
}

#[test]
fn a_script_created_after_first_use_compiles() {
    // The failed slot used to record generation 1 for a never-loaded asset, the same as the
    // file's first real generation, so it was never retried.
    let mut app = app();
    let e = spawn(&mut app, "core:/scripts/later.lua", json!({}));
    app.step(2);
    assert!(script(&app, e).error.is_some());
    put(&mut app, "core:/scripts/later.lua", "function on_tick(self) self.vars.n = (self.vars.n or 0) + 1 end");
    app.step(3);
    let s = script(&app, e);
    assert!(s.enabled && s.error.is_none(), "{s:?}");
    assert_eq!(vars(&app, e)["n"], json!(3));
    let list = app.call("script.list", json!({})).unwrap();
    let info = list["scripts"].as_array().unwrap().iter().find(|s| s["src"] == "core:/scripts/later.lua").unwrap().clone();
    assert_eq!(info["status"], json!("ok"), "{info}");
}

#[test]
fn nulls_in_arrays_round_trip_through_hooks_and_gv_call() {
    let mut app = app();
    put(&mut app, "test:/noop.lua", "function on_tick(self) end");
    put(
        &mut app,
        "test:/nulls.lua",
        "function on_tick(self) local r = gv.call('entity.get', {entity = self.entity}) local s = r.components['script.Script'].vars.slots self.vars.len = #s self.vars.second_is_null = s[2] == gv.null end",
    );
    let a = spawn(&mut app, "test:/noop.lua", json!({"slots": [1, null, null]}));
    let mut grid = vec![Value::Null; 10];
    grid.push(json!(1));
    let b = spawn(&mut app, "test:/noop.lua", json!({"grid": grid.clone(), "mid": [1, null, 3]}));
    let c = spawn(&mut app, "test:/nulls.lua", json!({"slots": [1, null, null]}));
    app.step(2);
    assert_eq!(vars(&app, a), json!({"slots": [1, null, null]}), "trailing nulls are kept");
    let sb = script(&app, b);
    assert!(sb.enabled, "{:?}", sb.error);
    assert_eq!(vars(&app, b), json!({"grid": grid, "mid": [1, null, 3]}));
    let vc = vars(&app, c);
    assert_eq!(vc["len"], json!(3), "{vc}");
    assert_eq!(vc["second_is_null"], json!(true));
    assert_eq!(eval_as(&mut app, a, "return #self.vars.slots").unwrap(), json!(3));
}

#[test]
fn many_distinct_signal_names_reach_on_signal() {
    let mut app = app();
    let e = spawn(&mut app, "core:/scripts/echo.lua", json!({}));
    put(&mut app, "test:/gen.lua", &format!("function on_tick(self) gv.signal('{e}', 'evt_' .. gv.tick(), {{}}) end"));
    spawn(&mut app, "test:/gen.lua", json!({}));
    app.step(50);
    assert_eq!(vars(&app, e)["last"], json!("evt_49"));
    assert!(script(&app, e).enabled);
}

/// A hook that leaves its vars as they were writes nothing: scripts at rest (an `on_tick` that
/// only reads, one that started long ago) leave the `script.Script` column's write version
/// alone; a hook that changes a var writes it.
#[test]
fn hooks_that_change_no_var_leave_the_script_column_alone() {
    let mut app = app();
    put(
        &mut app,
        "test:/scripts/still.lua",
        "function on_spawn(self) self.vars.started = true end\nfunction on_tick(self) local n = self.vars.n end",
    );
    put(&mut app, "test:/scripts/count.lua", "function on_tick(self) if self.vars.go then self.vars.n = self.vars.n + 1 end end");
    let still = spawn(&mut app, "test:/scripts/still.lua", json!({"n": 0}));
    let count = spawn(&mut app, "test:/scripts/count.lua", json!({"n": 0, "go": false}));
    app.step(2);
    assert_eq!(vars(&app, still), json!({"n": 0, "started": true}), "on_spawn wrote its var");
    let v = app.world.store_version::<gv_script::Script>();
    app.step(120);
    assert_eq!(app.world.store_version::<gv_script::Script>(), v, "120 ticks of hooks that change nothing: script.Script not written");
    app.call("entity.patch", json!({"entity": count, "component": "script.Script", "pointer": "/vars/go", "value": true})).unwrap();
    app.step(3);
    assert_eq!(vars(&app, count)["n"], json!(3), "a hook that changes a var writes it");
    assert!(script(&app, still).enabled && script(&app, count).enabled);
}
