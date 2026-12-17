//! The inspector's read-outs as the rules of ADR 0009 want them (docs/systems/editor.md,
//! "Read-outs"): a read-out is derived, never state (a long session hashes the same with the
//! inspector open as with no panel, and frames at rest write no column), what it reads an agent
//! reads through a method, from MCP and from Lua, and `editor.state` returns what it declares.
//! Natively and as wasm under node (`cargo wtest -p gravivarg --test readout_rules`).
mod stress;
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::FRAC_PI_2;
use stress::*;

/// The workshop as the game opens it (bench, kit, camera, panels), paused and loaded.
fn game() -> Engine {
    let args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", &format!("--packages={}", packages().display())]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        if i > 2
            && !e.app.world.find_by_name("bench").is_empty()
            && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0)
        {
            break;
        }
    }
    assert_eq!(e.app.world.tick, 0);
    e
}

/// The game's panels drawn by ImGui (laid out on the CPU, no GPU): every shown panel reads its
/// data sources every frame, as in the windowed game.
fn with_panels(e: &mut Engine) {
    let backend = gv_ui::imgui::ImguiBackend::new().expect("an ImGui context (no GPU needed)");
    e.app.world.insert_runtime(gv_ui::Ui::new(Some(Box::new(backend))));
    for _ in 0..2 {
        assert_eq!(e.frame(DT), Step::Continue);
    }
    assert_eq!(call(&mut e.app, "ui.list", json!({}))["backend"], "imgui");
}

/// What the session selects, in turn: an entity, as a machine or not.
struct Scene {
    picks: Vec<(Entity, bool)>,
    weld: Entity,
    /// The rod the weld holds.
    rod: Entity,
    battery: Entity,
    lamp_battery: Entity,
    torch: Entity,
}

/// Every kind of thing the inspector reads, busy: a battery driving a motor that turns a crank
/// (draining), a battery, a button and a lamp (a marble drops on the cap later), a weld under a
/// hung weight that yields and bends to its break, a torch loaded and welding two rods, and a
/// rooted machine with a script.
fn scene(app: &mut App) -> Scene {
    // A battery drives a motor pinned by two axles; a crank on its pin.
    let (x, y) = (-0.10, 0.075);
    let m = call(app, "build.spawn", json!({"kind": "electric_motor", "pos": [x, y], "layer": 1}));
    let housing = ent(&m["entity"]);
    call(app, "build.axle", json!({"at": [x - 0.018, y], "part": housing}));
    call(app, "build.axle", json!({"at": [x - 0.004, y], "part": housing}));
    let pin = ent(&m["names"]["pin"]);
    let crank = ent(&call(app, "build.spawn", json!({"kind": "crank", "pos": pos(app, pin), "layer": 2, "rot": FRAC_PI_2}))["entity"]);
    call(app, "build.axle", json!({"at": pos(app, pin), "part": crank}));
    let b1 = call(app, "build.spawn", json!({"kind": "battery", "pos": [-0.17, 0.016], "layer": 1}));
    let battery = ent(&b1["entity"]);
    let terminal = ent(&b1["names"]["terminal"]);
    call(app, "power.wire", json!({"a": terminal, "b": m["names"]["socket"], "kind": "wire"}));
    // A battery, a button and a lamp.
    let b2 = call(app, "build.spawn", json!({"kind": "battery", "pos": [-0.01, 0.016], "layer": 1}));
    let btn = call(app, "build.spawn", json!({"kind": "button", "pos": [0.045, 0.006], "layer": 1}));
    let lamp = call(app, "build.spawn", json!({"kind": "lamp", "pos": [0.105, 0.015], "layer": 1}));
    call(app, "power.wire", json!({"a": b2["names"]["terminal"], "b": btn["names"]["in"], "kind": "wire"}));
    call(app, "power.wire", json!({"a": btn["names"]["out"], "b": lamp["names"]["base"], "kind": "wire"}));
    // A rod welded to a fixed block, a 40 g weight screwed to its end.
    let post = spawn(app, "block", [-0.08, 0.17], 1);
    call(app, "entity.patch", json!({"entity": post, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    let rod = spawn(app, "rod_11", [-0.012, 0.17], 1);
    let weld = make(
        app,
        json!({"kind": "weld", "a": post, "b": rod, "at": [-0.0675, 0.17], "stress": {"break_force": 4.0, "break_torque": 0.009}}),
    );
    let weight = spawn(app, "weight", [0.04, 0.17], 2);
    make(app, json!({"kind": "screw", "a": weight, "b": rod, "at": [0.038, 0.17]}));
    // Two rods on layer 3 and the torch over their seam, loaded and working.
    let (x0, l) = (-0.12, 3);
    let base1 = ent(&call(app, "build.spawn", json!({"kind": "rod_11", "pos": [x0, 0.006], "layer": l}))["entity"]);
    let base2 = ent(&call(app, "build.spawn", json!({"kind": "rod_5", "pos": [x0 + 0.0812, 0.006], "layer": l}))["entity"]);
    let torch =
        ent(&call(app, "build.spawn", json!({"kind": "torch", "pos": [x0 + 0.0556, 0.061], "layer": l, "rot": -FRAC_PI_2}))["entity"]);
    call(app, "tool.load", json!({"tool": torch, "kind": "weld_rod", "count": 1}));
    // It works where it is, held still (tool.Steady), from the first tick.
    call(app, "tool.use", json!({"tool": torch}));
    // A machine: the motor's housing rooted, with a script.
    call(app, "machine.root", json!({"entity": housing, "name": "drive", "kind": "review"}));
    step(app, 10);
    // The weld yields under its load from now on: it bends, slowly, to its break.
    let moment = f(&info(app, weld)["stress"]["load"]["torque"]);
    assert!(moment > 0.0, "the weight hangs on the weld: {}", info(app, weld));
    call(
        app,
        "joint.set",
        json!({"joint": weld, "stress": {"break_force": 4.0, "break_torque": 0.009, "yield_torque": 0.8 * moment, "bend_rate": 0.5, "max_bend": 0.5}}),
    );
    let ents = |v: &Value| -> Vec<Entity> { v["entities"].as_array().unwrap().iter().map(ent).collect() };
    let plugs: Vec<Entity> = app.world.query_names(&["dock.Plug"], &[]).unwrap();
    let mut picks: Vec<(Entity, bool)> = vec![
        (weld, false),
        (rod, false),
        (battery, false),
        (housing, false),
        (pin, false),
        (crank, false),
        (terminal, false),
        (torch, false),
        (base1, false),
        (housing, true),
    ];
    picks.extend(plugs.iter().take(2).map(|p| (*p, false)));
    picks.extend(ents(&btn).into_iter().map(|p| (p, false)));
    picks.extend(ents(&lamp).into_iter().take(1).map(|p| (p, false)));
    picks.extend(ents(&b2).into_iter().map(|p| (p, false)));
    picks.push((base2, false));
    let lamp_battery = ent(&b2["entity"]);
    Scene { picks, weld, rod, battery, lamp_battery, torch }
}

/// What a session saw: the state hash at every 50th tick, and (with the panels) what the
/// read-outs held.
#[derive(Default)]
struct Seen {
    hashes: BTreeMap<u64, String>,
    keys: BTreeSet<String>,
    bent: f32,
    drained: f32,
    worked: bool,
    built: u64,
}

const TICKS: u64 = 600;

/// Run the session from the current tick to `until`: frames of the running world, a new
/// selection every 25 ticks, and the same calls at the same ticks between them (a marble on the
/// button at 100, the torch used again at 250, the first battery run down at 400).
fn run(e: &mut Engine, s: &Scene, panels: bool, until: u64, seen: &mut Seen) {
    let mut handled = None;
    let charge = |app: &mut App| {
        f(&component(app, s.battery, "power.Source")["charge"]) + f(&component(app, s.lamp_battery, "power.Source")["charge"])
    };
    let charge0 = charge(&mut e.app);
    while e.app.world.tick < until {
        let t = e.app.world.tick;
        if handled != Some(t) {
            handled = Some(t);
            let app = &mut e.app;
            if t.is_multiple_of(25) {
                let (sel, machine) = s.picks[(t / 25) as usize % s.picks.len()];
                let _ = app.call("editor.select", json!({"entity": sel, "machine": machine}));
            }
            match t {
                100 => {
                    call(app, "build.spawn", json!({"kind": "marble", "pos": [0.045, 0.045], "layer": 1}));
                }
                250 => {
                    let _ = app.call("tool.load", json!({"tool": s.torch, "kind": "weld_rod", "count": 1}));
                    let _ = app.call("tool.use", json!({"tool": s.torch}));
                }
                400 => {
                    call(
                        app,
                        "entity.patch",
                        json!({"entity": s.battery, "component": "power.Source", "pointer": "/charge", "value": 180.0}),
                    );
                }
                _ => {}
            }
        }
        assert_eq!(e.frame(DT), Step::Continue);
        let app = &mut e.app;
        assert!(app.world.tick <= t + 1, "a frame ran more than one tick: {t} to {}", app.world.tick);
        let now = app.world.tick;
        if now.is_multiple_of(50) && now != t {
            seen.hashes.insert(now, app.state_hash_hex());
        }
        if panels && now != t {
            // What the inspector holds now (the same read it made this frame).
            let i = call(app, "editor.state", json!({"inspect": true}))["inspect"].clone();
            for r in i["reads"].as_array().into_iter().flatten() {
                for k in r.as_object().unwrap().keys() {
                    seen.keys.insert(k.clone());
                }
            }
            if !i["machine"].is_null() {
                seen.keys.insert("machine".into());
            }
        }
        if app.world.is_alive(s.weld)
            && let Some(st) = stress_of(app, s.weld)
        {
            seen.bent = seen.bent.max(st.bent.abs());
        }
        if app.world.get::<gravivarg::tool::Tool>(s.torch).is_some() {
            seen.worked |= call(app, "tool.info", json!({"tool": s.torch}))["working"] == json!(true);
        }
        if now < 400 {
            seen.drained = seen.drained.max(charge0 - charge(app));
        }
    }
    seen.built = e.app.world.runtime::<gravivarg::editor::Readouts>().map_or(0, |r| r.built);
}

/// ADR 0009 principle 4 and editor.md "Read-outs": a read-out is derived, never state. A long
/// session with every panel drawn and the inspector reading every kind of thing (a weld bending
/// to its break, batteries draining, a tool working, a button, a machine) reaches the same state
/// hash at every 50th tick as the same session with no panel; restored mid-session from a
/// snapshot, it reaches them again; and natively and in wasm it ends at the same hash.
#[test]
fn golden_a_long_session_hashes_the_same_with_the_inspector_open_as_with_no_panel() {
    // With the panels.
    let mut a = game();
    let sa = scene(&mut a.app);
    with_panels(&mut a);
    call(&mut a.app, "editor.start", json!({}));
    let mut seen = Seen::default();
    run(&mut a, &sa, true, 300, &mut seen);
    let snap = a.app.snapshot().unwrap();
    let at = a.app.world.tick;
    run(&mut a, &sa, true, TICKS, &mut seen);
    eprintln!(
        "SESSION with panels: {} hashes {:?}, read-outs built {}, keys {:?}, bent {:.3}, drained {:.3} C, torch worked {}",
        seen.hashes.len(),
        seen.hashes,
        seen.built,
        seen.keys,
        seen.bent,
        seen.drained,
        seen.worked
    );
    // It was the session it says.
    for k in ["body", "joint", "power", "dock", "tool", "watch", "spent", "machine"] {
        assert!(seen.keys.contains(k), "the inspector never read a {k}: {:?}", seen.keys);
    }
    assert!(seen.bent > 0.05, "the weld bent: {}", seen.bent);
    assert!(!a.app.world.is_alive(sa.weld), "the weld broke at its bend");
    assert!(seen.drained > 0.1, "the batteries drained: {} C", seen.drained);
    assert!(seen.worked, "the torch worked");
    assert!(seen.built >= TICKS, "the inspector read every frame: {}", seen.built);
    assert_eq!(seen.hashes.len(), (TICKS / 50) as usize);

    // Restored mid-session (the panels still drawn, the selections going on): the same hashes.
    a.app.restore(&snap).unwrap();
    assert_eq!(a.app.world.tick, at);
    let mut again = Seen::default();
    run(&mut a, &sa, true, TICKS, &mut again);
    for (t, h) in &again.hashes {
        assert_eq!(Some(h), seen.hashes.get(t), "restored at {at}: tick {t}");
    }
    assert_eq!(again.hashes.len(), ((TICKS - at) / 50) as usize);

    // With no panel: nothing drawn, the inspector hidden.
    let mut b = game();
    let sb = scene(&mut b.app);
    call(&mut b.app, "ui.set", json!({"path": "state.show.inspector", "value": false}));
    call(&mut b.app, "editor.start", json!({}));
    let mut none = Seen::default();
    run(&mut b, &sb, false, TICKS, &mut none);
    assert_eq!(none.built, 0, "no panel: no read-out built");
    let differ: Vec<_> =
        seen.hashes.iter().filter(|(t, h)| none.hashes.get(t) != Some(h)).map(|(t, h)| (t, h, none.hashes.get(t))).collect();
    assert!(differ.is_empty(), "the panels changed the state hash at (tick, with panels, without): {differ:?}");
    // Natively and in wasm (`cargo wtest`) the same session ends at the same hash.
    assert_eq!(seen.hashes.get(&TICKS).map(String::as_str), Some(GOLDEN_READOUT_SESSION), "the session's hash at tick {TICKS}");
}

/// The state hash of the session above at its last tick, natively and in wasm (measured on
/// both at 40dd1e2, before stage 8's review fixes, and the same after them: the read-outs
/// change no state).
const GOLDEN_READOUT_SESSION: &str = "fbbd7501a226dea3";

/// Every component column's write version, and every resource as it is: what a frame wrote.
fn columns(app: &App) -> BTreeMap<String, Value> {
    let w = &app.world;
    let mut out = BTreeMap::new();
    let names: Vec<String> = w.registry().names().map(str::to_string).collect();
    for n in names {
        out.insert(n.clone(), json!(w.store_version_named(&n)));
    }
    let res: Vec<&str> = w.registry().resource_names().collect();
    for r in res {
        out.insert(format!("resource {r}"), w.resource_json(r).unwrap_or(Value::Null));
    }
    out.insert("entities".into(), json!(w.entity_count()));
    out
}

/// A world at rest costs nothing and a read-out writes nothing: in stasis, with the panels
/// drawn and the inspector shown on each kind of thing in turn, frames write no component
/// column and change no resource (the same frames with the inspector hidden are the control).
#[test]
fn at_rest_the_shown_inspector_writes_no_column() {
    let mut e = game();
    let s = scene(&mut e.app);
    step(&mut e.app, 60);
    with_panels(&mut e);
    let mut written = Vec::new();
    let mut hidden_written = Vec::new();
    for (sel, machine) in s.picks.clone() {
        if e.app.call("editor.select", json!({"entity": sel, "machine": machine})).is_err() {
            continue;
        }
        for shown in [true, false] {
            call(&mut e.app, "ui.set", json!({"path": "state.show.inspector", "value": shown}));
            for _ in 0..3 {
                assert_eq!(e.frame(DT), Step::Continue);
            }
            let before = columns(&e.app);
            let hash = e.app.state_hash_hex();
            let built = e.app.world.runtime::<gravivarg::editor::Readouts>().unwrap().built;
            for _ in 0..5 {
                assert_eq!(e.frame(DT), Step::Continue);
            }
            let after = columns(&e.app);
            let now = e.app.world.runtime::<gravivarg::editor::Readouts>().unwrap().built;
            assert_eq!(e.app.state_hash_hex(), hash, "{sel}: a frame at rest changed the state");
            let changed: Vec<String> = after.iter().filter(|(k, v)| before.get(*k) != Some(v)).map(|(k, _)| k.clone()).collect();
            if shown {
                assert!(now >= built + 5, "{sel}: the shown inspector read every frame ({built} then {now})");
                written.extend(changed.into_iter().map(|c| format!("{sel}: {c}")));
            } else {
                assert_eq!(now, built, "{sel}: hidden, it read");
                hidden_written.extend(changed.into_iter().map(|c| format!("{sel}: {c}")));
            }
        }
    }
    assert!(written.is_empty(), "frames at rest with the inspector shown wrote: {written:?} (hidden: {hidden_written:?})");
    assert!(hidden_written.is_empty(), "frames at rest with the inspector hidden wrote: {hidden_written:?}");
}

/// Principle 3 and CLAUDE.md rule 3: what the inspector reads, an agent reads through a method,
/// from MCP and from Lua: `editor.state {inspect: true}` from a Luau program (`script.eval`,
/// what `agent.run` runs) is the same reply, and the methods it gathers are read-only (a data
/// source may not mutate).
#[test]
fn the_read_outs_are_reachable_from_lua_and_read_only() {
    let mut e = game();
    let s = scene(&mut e.app);
    step(&mut e.app, 20);
    let app = &mut e.app;
    call(app, "editor.select", json!({"entity": s.battery}));
    let direct = call(app, "editor.state", json!({"inspect": true}))["inspect"].clone();
    let lua = call(app, "script.eval", json!({"code": "return gv.call('editor.state', {inspect = true}).inspect"}));
    // Lua tables keep no nulls, and its numbers are floats: the same reply otherwise.
    fn plain(v: &Value) -> Value {
        match v {
            Value::Object(o) => Value::Object(o.iter().filter(|(_, x)| !x.is_null()).map(|(k, x)| (k.clone(), plain(x))).collect()),
            Value::Array(a) => Value::Array(a.iter().map(plain).collect()),
            Value::Number(n) => json!(n.as_f64().unwrap()),
            _ => v.clone(),
        }
    }
    assert!(direct["reads"].as_array().is_some_and(|r| r.len() >= 2), "{direct}");
    assert_eq!(plain(&lua["result"]), plain(&direct), "{lua}");
    for r in gravivarg::editor::READS {
        let i = app.api.info(r.method).unwrap_or_else(|| panic!("{} is a method", r.method));
        assert!(!i.mutates && !i.deferred, "{} is read by the inspector but mutates", r.method);
    }
    for m in ["machine.info", "machine.bounds", "machine.members", "editor.state"] {
        let i = app.api.info(m).unwrap();
        assert!(!i.mutates && !i.deferred, "{m}");
    }
}

/// CLAUDE.md rule 3: `editor.state` declares its result (results.rs `EditorState`: `rpc.discover`
/// shows it, code mode types it) and returns exactly that, strictly (every field declared), for
/// every kind of thing the inspector shows: a part, a pin, a motor's housing, a fastener, a weld
/// that broke (`broke`), a tool at work, a plug, a socket, a button, a lamp, a battery, a
/// machine; with and without `inspect` and `viewport`, an edit mode's points laid, and nothing
/// selected. Stage 8's review: it declared nothing, so the read-outs it gained (`inspect`,
/// `broke`, `tool_note`, `tool_note_at`) were typed `any` and checked by no test.
#[test]
fn editor_state_returns_what_it_declares_for_every_kind_of_selection() {
    let mut e = game();
    let s = scene(&mut e.app);
    let app = &mut e.app;
    let d = call(app, "rpc.discover", json!({"method": "editor.state"}));
    let props = &d["methods"][0]["result"]["properties"];
    let missing: Vec<&str> =
        ["selected", "inspect", "broke", "tool_note", "tool_note_at", "overlay"].into_iter().filter(|k| props.get(*k).is_none()).collect();
    assert!(missing.is_empty(), "editor.state declares no {missing:?} in its result: {d}");
    let declared = app.api.info("editor.state").unwrap().result.clone();
    let mut wrong = Vec::new();
    let mut seen = BTreeSet::new();
    let mut checked = 0;
    let mut check = |app: &mut App, what: &str| {
        for p in [json!({"inspect": true, "viewport": [1280.0, 720.0]}), json!({}), json!({"inspect": true})] {
            let reply = call(app, "editor.state", p.clone());
            for m in gv_core::conform::mismatches(&declared, &reply, true) {
                wrong.push(format!("{what} {p}: {m}"));
            }
            for k in ["selected", "broke", "tool_note_at", "hover"] {
                if !reply[k].is_null() {
                    seen.insert(k.to_string());
                }
            }
            for r in reply["inspect"]["reads"].as_array().into_iter().flatten() {
                seen.extend(r.as_object().unwrap().keys().cloned());
            }
            if !reply["inspect"]["machine"].is_null() {
                seen.insert("machine".into());
            }
            if reply["points"].as_array().is_some_and(|p| !p.is_empty()) {
                seen.insert("points".into());
            }
            checked += 1;
        }
    };
    check(app, "nothing selected");
    for (i, (sel, machine)) in s.picks.iter().enumerate() {
        // A socket or a device's other bodies are no editor selection (read with their part).
        if app.call("editor.select", json!({"entity": sel, "machine": machine})).is_err() {
            continue;
        }
        step(app, if i % 3 == 0 { 25 } else { 1 });
        check(app, &format!("{sel} (machine: {machine})"));
    }
    // The weld bends to its break; the rod it held, selected afterwards, says why.
    let mut t = 0;
    while alive(app, s.weld) && app.world.has::<gravivarg::build::Fastener>(s.weld) {
        step(app, 10);
        t += 10;
        assert!(t < 3000, "the weld breaks at its bend: {}", info(app, s.weld));
    }
    call(app, "editor.select", json!({"entity": s.rod}));
    check(app, "the rod after its weld broke");
    // An edit mode with a point laid (a rope's first click; the world is paused: stasis).
    call(app, "editor.mode", json!({"mode": "rope", "click": [0.5, 0.4]}));
    check(app, "a rope's first point");
    call(app, "editor.mode", json!({"mode": "select"}));
    for k in ["selected", "broke", "body", "joint", "power", "dock", "tool", "watch", "spent", "machine", "points"] {
        assert!(seen.contains(k), "the session never returned a {k}: {seen:?}");
    }
    assert!(wrong.is_empty(), "editor.state returned what its result type does not say:\n  {}", wrong.join("\n  "));
    // Nothing, 17 selections of the scene's picks, the rod after the break, a rope's point.
    assert!(checked >= 3 * 18, "{checked} replies");
}
