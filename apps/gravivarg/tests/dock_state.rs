//! Stage 6 of ADR 0009, part A: where docks and watches live (docs/systems/dock.md and
//! sense.md, "State"). Every method callable between ticks under principle 5; a session that
//! docks, pulls out, turns off, deletes and watches gives the same hashes and signals after a
//! restore at every tick, through `project.save` / `project.open`, and with frames; machines
//! with sockets are copied, moved, saved and spawned; a world at rest with docks and watches
//! writes nothing; what the systems cost by the per-system clock. Natively and as wasm under
//! node.
use gravivarg::dock::{Plug, Socket};
use gravivarg::sense::Watch;
use gv_core::{App, Entity, Value, json};
use gv_engine::Engine;
use std::f32::consts::FRAC_PI_2;

mod stress;
use stress::*;
mod docks;
use docks::*;

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

// ------------------------------------------------------------------------------------ principle 5

/// A world with a docked pair, a free socket with a free plug in reach of `dock.plug`, a cap on
/// a sprung slide and a block: (host, socket, plug, socket 2, plug 2, slide, block).
fn little_world(app: &mut App) -> [Entity; 7] {
    let (_, s) = host(app, [0.0, 0.1], 1);
    let h = app.world.get::<Socket>(s).unwrap().host;
    let p = plug_over(app, [0.0, 0.1], 1, 0.0005);
    let (_, s2) = host(app, [0.1, 0.1], 1);
    let p2 = plug_at(app, [0.13, 0.1], 1, 0.0);
    let post = post_at(app, [-0.2, 0.2]);
    let cap = spawn(app, "block", [-0.2, 0.2225], 1);
    let slide = make(
        app,
        json!({"kind": "slide", "a": cap, "b": post, "at": [-0.2, 0.2225], "axis": [0.0, 1.0], "travel": [-0.004, 0.0], "spring": {"stiffness": 5.0, "damping": 0.3}}),
    );
    let block = spawn(app, "block", [0.3, 0.2], 1);
    step(app, 20);
    [h, s, p, s2, p2, slide, block]
}

/// Principle 5: each method that writes, called between ticks; a snapshot; 30 ticks and a hash;
/// restored, the same 30 ticks give the same hash (and what was said is the same).
#[test]
fn dock_and_sense_methods_between_ticks_restore_to_the_same_hashes() {
    let mut e = dock_engine("p5", false);
    let app = &mut e.app;
    let heard = ears(app, &["docked", "undocked", "rise", "fall", "pressed", "released", "joint_broke"]);
    let [_, s, p, s2, p2, slide, block] = little_world(app);
    let calls: Vec<(&str, Value)> = vec![
        ("dock.plug", json!({"plug": p2, "socket": s2})),
        ("dock.unplug", json!({"plug": p})),
        ("dock.unplug", json!({"socket": s})),
        ("dock.set", json!({"entity": s, "on": false})),
        ("dock.set", json!({"entity": s, "strength": 0.0005})),
        ("dock.set", json!({"entity": p2, "armed": false})),
        (
            "sense.watch",
            json!({"entity": slide, "source": {"joint": "position"}, "op": "<", "value": -0.001, "signal": ["pressed", "released"]}),
        ),
        (
            "sense.watch",
            json!({"entity": block, "source": {"component": "core.Transform2D", "pointer": "/pos/1"}, "op": "<", "value": 0.1, "sets": {"component": "render.Visual", "pointer": "/visible"}}),
        ),
        (
            "sense.watch",
            json!({"entity": s, "source": {"component": "dock.Socket", "pointer": "/on"}, "op": "==", "value": 1.0, "on": false}),
        ),
    ];
    let base = app.snapshot().unwrap();
    for (m, q) in &calls {
        app.restore(&base).unwrap();
        call(app, m, q.clone());
        let image = app.snapshot().unwrap();
        heard.borrow_mut().clear();
        step(app, 30);
        let (h1, said1) = (app.state_hash_hex(), heard.borrow().clone());
        app.restore(&image).unwrap();
        heard.borrow_mut().clear();
        step(app, 30);
        assert_eq!(app.state_hash_hex(), h1, "{m} {q}");
        assert_eq!(*heard.borrow(), said1, "{m} {q}: what was said");
        eprintln!("P5 {m}: {} signals in 30 ticks", said1.len());
        // sense.clear of the watch just made, the same way.
        if *m == "sense.watch" {
            app.restore(&image).unwrap();
            call(app, "sense.clear", json!({"entity": q["entity"]}));
            let image = app.snapshot().unwrap();
            step(app, 30);
            let h1 = app.state_hash_hex();
            app.restore(&image).unwrap();
            step(app, 30);
            assert_eq!(app.state_hash_hex(), h1, "sense.clear after {q}");
        }
    }
}

// ------------------------------------------------------------------------------------ the session

const SESSION_TICKS: u64 = 120;

type Action = Box<dyn Fn(&mut App)>;

/// The session (gravity, the workshop's solver settings): a plug docks over a fixed block (1);
/// another falls into the socket of a block on the floor (docks on the way); watches on the
/// first socket's `on`, the second plug's height and a sprung cap's slide, a machine script on
/// the cap; the first plug is unplugged (10), plugged again (20), its socket turned off (30) and
/// on, the plug asked in again (40); the second socket's strength set below its plug's weight:
/// the plug is pulled out by its own weight (50); the cap is pushed in (60 to 70) and let go;
/// the first plug is deleted (90).
fn session(app: &mut App) -> Vec<(u64, Action)> {
    floor(app, -0.5, 0.5, 0.0);
    let (_, a) = host(app, [0.0, 0.1], 0);
    let p1 = plug_over(app, [0.0, 0.1], 0, 0.0005);
    let (hb, b) = host(app, [0.1, 0.0121], 0);
    call(app, "entity.patch", json!({"entity": hb, "component": "physics.RigidBody", "pointer": "/kind", "value": "dynamic"}));
    let p2 = plug_at(app, [0.1, 0.0121 + TOP + 0.012], 0, -FRAC_PI_2);
    let post = post_at(app, [-0.2, 0.2]);
    let cap = spawn(app, "block", [-0.2, 0.2225], 0);
    let slide = make(
        app,
        json!({"kind": "slide", "a": cap, "b": post, "at": [-0.2, 0.2225], "axis": [0.0, 1.0], "travel": [-0.004, 0.0], "spring": {"stiffness": 5.0, "damping": 0.3}}),
    );
    call(app, "machine.script", json!({"entity": cap, "src": "dk:/scripts/ear.lua"}));
    call(
        app,
        "sense.watch",
        json!({"entity": a, "source": {"component": "dock.Socket", "pointer": "/on"}, "op": "==", "value": 0.0, "signal": ["off", "on"]}),
    );
    call(
        app,
        "sense.watch",
        json!({"entity": p2, "source": {"component": "core.Transform2D", "pointer": "/pos/1"}, "op": "<", "value": 0.0121 + TOP + 0.004, "hold": 2, "signal": ["near", "far"]}),
    );
    call(
        app,
        "sense.watch",
        json!({"entity": slide, "source": {"joint": "position"}, "op": "<", "value": -0.002, "hold": 2, "signal": ["pressed", "released"]}),
    );
    let mut plan: Vec<(u64, Action)> = vec![
        (10, Box::new(move |app: &mut App| drop(call(app, "dock.unplug", json!({"plug": p1}))))),
        (20, Box::new(move |app: &mut App| drop(call(app, "dock.plug", json!({"plug": p1, "socket": a}))))),
        (30, Box::new(move |app: &mut App| drop(call(app, "dock.set", json!({"entity": a, "on": false}))))),
        (
            40,
            Box::new(move |app: &mut App| {
                call(app, "dock.set", json!({"entity": a, "on": true}));
                call(app, "dock.plug", json!({"plug": p1, "socket": a}));
            }),
        ),
        (50, Box::new(move |app: &mut App| drop(call(app, "dock.set", json!({"entity": b, "strength": 0.0005}))))),
        (90, Box::new(move |app: &mut App| drop(call(app, "build.delete", json!({"entity": p1}))))),
    ];
    for t in 60..70 {
        plan.push((
            t,
            Box::new(move |app: &mut App| {
                drop(call(app, "physics.set_velocity", json!({"entity": cap, "linvel": [0.0, -0.3], "angvel": 0.0})))
            }),
        ));
    }
    plan
}

fn session_engine(name: &str) -> Engine {
    let mut e = dock_engine(name, true);
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    e
}

fn run_plan(e: &mut Engine, plan: &[(u64, Action)], to: u64, frames: bool, mut each: impl FnMut(&mut App)) {
    while e.app.world.tick < to {
        let t = e.app.world.tick;
        for (at, act) in plan {
            if *at == t {
                act(&mut e.app);
            }
        }
        step(&mut e.app, 1);
        assert_eq!(e.app.last_panic, None, "a system panicked at tick {}", e.app.world.tick);
        if frames {
            assert_eq!(e.frame(DT), gv_engine::Step::Continue);
        }
        each(&mut e.app);
    }
}

/// The docks and watches as the API shows them (the derived state included).
fn docks_now(app: &mut App) -> String {
    format!("{} {}", call(app, "dock.list", json!({"limit": 2048})), call(app, "sense.list", json!({"limit": 2048})))
}

/// The session's state hashes and what it said, with frames or without.
fn session_run(name: &str, frames: bool) -> (Vec<String>, Vec<String>) {
    let mut e = session_engine(name);
    let heard = ears(&mut e.app, &["docked", "undocked", "off", "on", "near", "far", "pressed", "released", "joint_broke"]);
    let plan = session(&mut e.app);
    let mut hashes = vec![e.app.state_hash_hex()];
    run_plan(&mut e, &plan, SESSION_TICKS, frames, |app| hashes.push(app.state_hash_hex()));
    let said: Vec<String> = heard.borrow().iter().map(|x| format!("{} {} {} {}", x.0, x.1, x.2, x.3)).collect();
    (hashes, said)
}

/// The session says what it is meant to, and the same with frames between its ticks.
#[test]
fn the_dock_session_says_what_it_should_with_and_without_frames() {
    let (hashes, said) = session_run("session_plain", false);
    let (with_frames, said_f) = session_run("session_frames", true);
    assert_eq!(hashes, with_frames, "frames change nothing");
    assert_eq!(said, said_f);
    let has = |what: &str| said.iter().filter(|s| s.contains(what)).count();
    eprintln!("SESSION said:\n  {}", said.join("\n  "));
    for (what, n) in [
        (" docked ", 4),
        ("\"why\":\"asked\"", 2),
        ("\"why\":\"off\"", 2),
        ("\"why\":\"pulled\"", 2),
        ("\"why\":\"deleted\"", 1),
        (" off ", 1),
        (" on ", 1),
        (" near ", 1),
        (" pressed ", 1),
        (" released ", 1),
    ] {
        assert!(has(what) >= n, "{what}: {} of {n}:\n{}", has(what), said.join("\n"));
    }
    eprintln!("SESSION final hash {}", hashes.last().unwrap());
}

/// The session restored at every tick runs on with the same hashes, says the same, and lists
/// the same docks and watches right after the restore; the same through `project.save` /
/// `project.open` at every 10th tick.
#[test]
fn the_dock_session_is_the_same_after_a_restore_at_every_tick_and_a_project_save_and_open() {
    let mut e = session_engine("session_restore");
    let heard = ears(&mut e.app, &["docked", "undocked", "off", "on", "near", "far", "pressed", "released", "joint_broke"]);
    let plan = session(&mut e.app);
    let mut images: Vec<(u64, Vec<u8>, String, String)> =
        vec![(e.app.world.tick, e.app.snapshot().unwrap(), e.app.state_hash_hex(), docks_now(&mut e.app))];
    run_plan(&mut e, &plan, SESSION_TICKS, false, |app| {
        let d = docks_now(app);
        images.push((app.world.tick, app.snapshot().unwrap(), app.state_hash_hex(), d));
    });
    let said_all: Vec<(u64, Entity, String, Value)> = heard.borrow().clone();
    let hashes: Vec<String> = images.iter().map(|i| i.2.clone()).collect();
    let mut bad = Vec::new();
    for (k, image) in images[..images.len() - 1].iter().enumerate() {
        heard.borrow_mut().clear();
        e.app.restore(&image.1).unwrap();
        if docks_now(&mut e.app) != image.3 {
            bad.push(format!("the docks right after a restore at tick {}", image.0));
        }
        let mut i = k;
        let mut wrong = None;
        run_plan(&mut e, &plan, SESSION_TICKS, false, |app| {
            i += 1;
            if wrong.is_none() && app.state_hash_hex() != hashes[i] {
                wrong = Some(app.world.tick);
            }
        });
        if let Some(t) = wrong {
            bad.push(format!("restored at tick {}: tick {t} has another hash", image.0));
        }
        let expected: Vec<_> = said_all.iter().filter(|s| s.0 > image.0).cloned().collect();
        if *heard.borrow() != expected {
            bad.push(format!("restored at tick {}: something else was said", image.0));
        }
    }
    for at in (1..SESSION_TICKS).step_by(10) {
        e.app.restore(&images[at as usize].1).unwrap();
        let name = format!("docks{at}");
        call(&mut e.app, "project.save", json!({"name": name}));
        e.app.restore(&images[0].1).unwrap();
        call(&mut e.app, "project.open", json!({"name": name}));
        assert_eq!(e.app.world.tick, at, "project opened at {at}");
        if e.app.state_hash_hex() != hashes[at as usize] {
            bad.push(format!("project saved and opened at tick {at}: another hash"));
        }
        if docks_now(&mut e.app) != images[at as usize].3 {
            bad.push(format!("project saved and opened at tick {at}: other docks"));
        }
        let mut i = at as usize;
        let mut wrong = None;
        run_plan(&mut e, &plan, SESSION_TICKS, false, |app| {
            i += 1;
            if wrong.is_none() && app.state_hash_hex() != hashes[i] {
                wrong = Some(app.world.tick);
            }
        });
        if let Some(t) = wrong {
            bad.push(format!("project saved and opened at tick {at}: tick {t} has another hash"));
        }
    }
    eprintln!("restore: {} images, {} signals", images.len(), said_all.len());
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------------------------ machines

/// A machine whose body hosts a socket with another machine's plug in it: `machine.copy` makes
/// its socket anew, free (the dock is left: `left` names it); `machine.move` carries the plug
/// along, docked; `machine.save` writes the socket free, and the saved kind spawns with a free
/// socket that docks a plug in reach; `machine.delete` takes the socket with it and the plug
/// is out (`deleted`): the machine goes at the end of the next tick, the plug is out in the one
/// after.
#[test]
fn machines_with_sockets_copy_move_save_and_delete() {
    let mut e = dock_engine("machines", false);
    let app = &mut e.app;
    let heard = ears(app, &["undocked"]);
    let (h, s) = host(app, [0.0, 0.1], 1);
    call(app, "entity.patch", json!({"entity": h, "component": "physics.RigidBody", "pointer": "/kind", "value": "dynamic"}));
    let p = plug_over(app, [0.0, 0.1], 1, 0.0005);
    call(app, "machine.root", json!({"entity": h, "name": "lamp"}));
    step(app, 20);
    let j = pair(app, s).1.unwrap();
    // The socket is of the host's machine; the plug is not (a dock binds nothing).
    let m = call(app, "machine.info", json!({"entity": s}));
    let bodies = ents(&m["bodies"]);
    assert!(bodies.contains(&h) && !bodies.contains(&p), "{m}");
    // Copy.
    let r = call(app, "machine.copy", json!({"entity": h, "by": [0.0, 0.1]}));
    assert_eq!(ents(&r["left"]), vec![j], "the dock is left: {r}");
    let made: Vec<Entity> = r["map"].as_array().unwrap().iter().map(|m| ent(&m[1])).collect();
    let s_copy = made.iter().copied().find(|x| app.world.has::<Socket>(*x)).unwrap_or_else(|| panic!("a socket in the copy: {r}"));
    let sc = app.world.get::<Socket>(s_copy).unwrap().clone();
    assert!(sc.plug.is_none() && sc.joint.is_none() && sc.host != h && made.contains(&sc.host), "{sc:?}");
    step(app, 2);
    assert_eq!(pair(app, s).0, Some(p), "the original keeps its plug");
    assert_eq!(pair(app, s_copy), (None, None));
    let hc = pos(app, sc.host);
    assert!(dist(pos(app, s_copy), [hc[0], hc[1] + TOP]) < 1.0e-5, "the copy's socket is on the copy: {:?}", pos(app, s_copy));
    // Move: the plug comes along, docked.
    let before = pos(app, p);
    call(app, "machine.move", json!({"entity": h, "by": [0.05, 0.0]}));
    assert!(dist(pos(app, p), [before[0] + 0.05, before[1]]) < 1.0e-5, "carried along: {:?}", pos(app, p));
    step(app, 5);
    assert_eq!(pair(app, s).0, Some(p));
    assert!(heard.borrow().is_empty(), "{:?}", heard.borrow());
    // Save: the socket free.
    let r = call(app, "machine.save", json!({"entity": h, "name": "lamp_base", "package": "dk"}));
    let file = &r["file"];
    let socks: Vec<&Value> = file["entities"].as_array().unwrap().iter().filter(|x| x["components"].get("dock.Socket").is_some()).collect();
    assert_eq!(socks.len(), 1, "{file}");
    let sj = &socks[0]["components"]["dock.Socket"];
    assert!(sj["plug"].is_null() && sj["joint"].is_null() && sj["host"].as_str().is_some_and(|x| x.starts_with('@')), "{sj}");
    assert!(!file.to_string().contains("dock.Plug"), "the plug is not of it");
    let cat = call(app, "build.catalog", json!({}));
    assert!(cat["kinds"].as_array().unwrap().iter().any(|k| k["kind"] == "lamp_base"), "{cat}");
    let r = call(app, "build.spawn", json!({"kind": "lamp_base", "pos": [0.3, 0.1], "layer": 1}));
    let s_new = ents(&r["entities"]).into_iter().find(|x| app.world.has::<Socket>(*x)).expect("a socket in the spawn");
    let q = plug_over(app, [0.3, 0.1], 1, 0.0005);
    step(app, 1);
    assert_eq!(pair(app, s_new).0, Some(q), "the saved kind's socket docks");
    // Delete the original: its socket goes, its plug is out.
    heard.borrow_mut().clear();
    call(app, "machine.delete", json!({"entity": h}));
    step(app, 1);
    assert!(!alive(app, h) && !alive(app, s) && !alive(app, j), "removed at the end of the tick, the socket and the dock with the host");
    step(app, 1);
    let out = said(&heard, "undocked");
    assert_eq!(out.iter().map(|x| (x.1, x.2["why"].clone())).collect::<Vec<_>>(), vec![(p, json!("deleted"))], "{out:?}");
    assert_eq!(app.world.get::<Plug>(p).unwrap().socket, None);
}

/// A machine kind of the catalog with a socket (the test package's `socket_block`): listed as a
/// machine kind; a kind whose socket names no body of the file, or comes docked, is left out
/// with the reason.
#[test]
fn a_machine_kind_carries_its_sockets_and_bad_ones_are_left_out() {
    let root = dock_package("kinds");
    let bad_host = SOCKET_BLOCK.replace("\"host\": \"@body\"", "\"host\": \"@nobody\"");
    let docked = SOCKET_BLOCK.replace("\"accepts\": \"power\"}", "\"accepts\": \"power\", \"plug\": \"@body\"}");
    package(&root, "dkbad", &[("prefabs/kinds/bad_host.prefab.json", bad_host), ("prefabs/kinds/came_docked.prefab.json", docked)]);
    let mut e = engine_over(Rig::Workshop, &[&root]);
    let cat = call(&mut e.app, "build.catalog", json!({}));
    let k = cat["kinds"].as_array().unwrap().iter().find(|k| k["kind"] == "socket_block").cloned().unwrap_or_else(|| panic!("{cat}"));
    assert_eq!(k["machine"]["bodies"], 1, "{k}");
    let skipped = cat["skipped"].to_string();
    assert!(skipped.contains("bad_host") && skipped.contains("came_docked"), "{skipped}");
    assert!(skipped.contains("a kind's socket is free"), "{skipped}");
    eprintln!("KINDS skipped: {skipped}");
}

// ------------------------------------------------------------------------------------ at rest

/// The write version of the columns docks and watches touch.
fn versions(app: &App) -> Vec<(&'static str, u64)> {
    let w = &app.world;
    vec![
        ("dock.Socket", w.store_version::<Socket>()),
        ("dock.Plug", w.store_version::<Plug>()),
        ("sense.Watch", w.store_version::<Watch>()),
        ("build.Fastener", w.store_version::<gravivarg::build::Fastener>()),
        ("physics.Joint", w.store_version::<gv_physics::Joint>()),
        ("joint.Stress", w.store_version::<gravivarg::joint::Stress>()),
        ("render.Visual", w.store_version::<gv_render::components::Visual>()),
        ("script.Script", w.store_version::<gv_script::Script>()),
    ]
}

/// Many docked pairs, free plugs and free sockets out of each other's reach, watches of fields
/// and joints, all asleep (gravity, on a floor): 600 ticks write none of these columns, and
/// nothing is said.
#[test]
fn docks_and_watches_at_rest_write_nothing() {
    let mut e = dock_engine("rest", true);
    let app = &mut e.app;
    let heard = ears(app, &["docked", "undocked", "rise", "fall"]);
    let world = big_world(app, 40, false);
    let mut t = 0;
    while !world.plugs.iter().chain(&world.free_plugs).all(|b| sleeping(app, *b)) {
        step(app, 10);
        t += 10;
        assert!(t <= 1500, "asleep");
    }
    step(app, 2);
    heard.borrow_mut().clear();
    let before = versions(app);
    let image = app.snapshot().unwrap();
    step(app, 600);
    let after = versions(app);
    let written: Vec<&str> = before.iter().zip(&after).filter(|(a, b)| a.1 != b.1).map(|(a, _)| a.0).collect();
    assert!(written.is_empty(), "written at rest: {written:?}");
    assert!(heard.borrow().is_empty(), "{:?}", heard.borrow());
    // And after a restore (no cache), the same.
    app.restore(&image).unwrap();
    step(app, 2);
    let before = versions(app);
    step(app, 100);
    assert_eq!(versions(app), before, "at rest after a restore");
}

/// `n` fixed socket blocks with a plug docked in each, `n` free socket blocks and `n` free plugs
/// lying out of their reach, a watch on each docked pair's connector (force), on each free plug
/// (its height) and, for `changing`, on a block per pair whose x is moved to and fro (it flips
/// in every tick).
struct Big {
    sockets: Vec<Entity>,
    plugs: Vec<Entity>,
    free_plugs: Vec<Entity>,
    flippers: Vec<Entity>,
}

fn big_world(app: &mut App, n: usize, changing: bool) -> Big {
    floor(app, -10.0, 10.0, 0.0);
    let (mut sockets, mut plugs, mut free_plugs, mut flippers) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for i in 0..n {
        let (layer, col) = ((i % 8) as i32, (i / 8) as f32);
        let x = -9.0 + col * 0.15;
        let (_, s) = host(app, [x, 0.0121], layer);
        let p = plug_at(app, [x, 0.0121 + TOP + 0.02], layer, -FRAC_PI_2);
        call(app, "dock.plug", json!({"plug": p, "socket": s}));
        let (hf, _) = host(app, [x + 0.05, 0.0121], layer);
        call(app, "entity.patch", json!({"entity": hf, "component": "physics.RigidBody", "pointer": "/kind", "value": "dynamic"}));
        let fp = plug_at(app, [x + 0.1, 0.0016], layer, 0.0);
        call(
            app,
            "sense.watch",
            json!({"entity": fp, "source": {"component": "core.Transform2D", "pointer": "/pos/1"}, "op": ">", "value": 1.0}),
        );
        if changing {
            let b = spawn(app, "block", [x, 0.5], layer);
            call(app, "entity.patch", json!({"entity": b, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
            call(
                app,
                "sense.watch",
                json!({"entity": b, "source": {"component": "core.Transform2D", "pointer": "/pos/0"}, "op": ">", "value": x + 0.005}),
            );
            flippers.push(b);
        }
        sockets.push(s);
        plugs.push(p);
        free_plugs.push(fp);
    }
    step(app, 1);
    for s in &sockets {
        let j = pair(app, *s).1.expect("docked");
        call(app, "sense.watch", json!({"entity": j, "source": {"joint": "force"}, "op": ">", "value": 100.0}));
    }
    Big { sockets, plugs, free_plugs, flippers }
}

fn cost(e: &mut Engine, frames: usize, names: &[&str], between: &mut dyn FnMut(&mut App)) -> Vec<f64> {
    let mut own = vec![0.0; names.len()];
    for _ in 0..frames {
        between(&mut e.app);
        assert_eq!(e.frame(DT), gv_engine::Step::Continue);
        for (i, n) in names.iter().enumerate() {
            own[i] += e.app.perf.systems.get(*n).map_or(0.0, |p| p.last_ms);
        }
    }
    own.into_iter().map(|x| x / frames as f64).collect()
}

/// What docks and watches cost a tick (the test profile, the per-system clock): `dock.update`
/// (205), `dock.out` (531), `sense.update` (207), and `build.follow` (520, which draws the
/// sockets where their hosts are). With no socket, plug or watch; 100 docked pairs, 100 free
/// sockets, 100 free plugs and 200 watches at rest; and the same with every pair unplugged and
/// plugged again by turns (50 docks and 50 undocks a tick) and 100 more watches flipping in
/// every tick. At rest: every plug asleep. The lowest of three runs of 60 frames. The numbers
/// are printed (docs/systems/dock.md and sense.md have them); the bounds asserted are about
/// ten times the largest measured, natively and in wasm.
#[test]
fn what_docks_and_watches_cost_a_tick() {
    const SYSTEMS: [&str; 4] = ["dock.update", "dock.out", "sense.update", "build.follow"];
    let mut lines = Vec::new();
    let mut got: Vec<(&str, Vec<f64>)> = Vec::new();
    for scenario in ["none", "100 at rest", "100 changing"] {
        let mut e = dock_engine(&format!("cost_{}", scenario.replace(' ', "_")), true);
        let app = &mut e.app;
        let big = if scenario == "none" {
            floor(app, -10.0, 10.0, 0.0);
            for i in 0..100 {
                spawn(app, "block", [-9.0 + (i / 8) as f32 * 0.15, 0.0121], i % 8);
            }
            None
        } else {
            Some(big_world(app, 100, scenario == "100 changing"))
        };
        step(app, 300);
        if let Some(big) = big.as_ref().filter(|_| scenario == "100 at rest") {
            // At rest: every plug asleep.
            let mut t = 0;
            while !big.plugs.iter().chain(&big.free_plugs).all(|b| sleeping(app, *b)) {
                step(app, 10);
                t += 10;
                assert!(t <= 3000, "asleep");
            }
        }
        call(app, "sense.list", json!({}));
        call(app, "sim.resume", json!({}));
        let mut turn = 0u64;
        let mut between = |app: &mut App| {
            let Some(big) = &big else { return };
            if scenario != "100 changing" {
                return;
            }
            turn += 1;
            for (i, (s, p)) in big.sockets.iter().zip(&big.plugs).enumerate() {
                let docked = app.world.get::<Socket>(*s).is_some_and(|x| x.plug.is_some());
                let asked = app.world.get::<Plug>(*p).is_some_and(|x| x.to.is_some());
                if (i as u64 + turn).is_multiple_of(2) {
                    if docked {
                        call(app, "dock.unplug", json!({"plug": p}));
                    } else if !asked {
                        call(app, "dock.plug", json!({"plug": p, "socket": s}));
                    }
                }
            }
            for b in &big.flippers {
                let x = pos(app, *b)[0];
                let to = if turn.is_multiple_of(2) { x + 0.01 } else { x - 0.01 };
                call(app, "entity.patch", json!({"entity": b, "component": "core.Transform2D", "pointer": "/pos/0", "value": to}));
            }
        };
        let best = (0..3)
            .map(|_| cost(&mut e, 60, &SYSTEMS, &mut between))
            .min_by(|a, b| a.iter().take(3).sum::<f64>().total_cmp(&b.iter().take(3).sum::<f64>()))
            .unwrap();
        lines.push(format!(
            "{scenario}: dock.update {:.4}, dock.out {:.4}, sense.update {:.4}, build.follow {:.4} ms",
            best[0], best[1], best[2], best[3]
        ));
        got.push((scenario, best));
    }
    eprintln!("COST docks and watches: {}", lines.join("; "));
    let g = |k: &str| got.iter().find(|x| x.0 == k).unwrap().1.clone();
    let (none, rest, changing) = (g("none"), g("100 at rest"), g("100 changing"));
    assert!(none[0] < BOUND_NONE && none[1] < BOUND_NONE && none[2] < BOUND_NONE, "none: {none:?}");
    assert!(rest[0] < BOUND_REST_DOCK && rest[1] < BOUND_NONE, "docks at rest: {rest:?}");
    assert!(rest[2] < BOUND_REST_SENSE, "watches at rest: {rest:?}");
    assert!(rest[3] < BOUND_REST_FOLLOW, "the sockets drawn at rest: {rest:?}");
    assert!(changing[0] + changing[1] < BOUND_CHANGING_DOCK, "docks changing: {changing:?}");
    assert!(changing[2] < BOUND_CHANGING_SENSE, "watches changing: {changing:?}");
}

/// The bounds of `what_docks_and_watches_cost_a_tick`, ms: about ten times the larger of what
/// was measured natively and in wasm (docs/systems/dock.md and sense.md, "Cost"). Measured,
/// native / wasm: no socket or watch 0.0003 / 0.0006 (dock.update), 0.0001 / 0.0003
/// (dock.out), 0.0001 / 0.0004 (sense.update): the bound is the clock's floor, not ten times
/// that; at rest dock.update 0.026 / 0.030, sense.update 0.12 / 0.14, build.follow 0.16 /
/// 0.19; changing dock.update + dock.out 1.64 / 1.90, sense.update 0.16 / 0.21.
const BOUND_NONE: f64 = 0.01;
const BOUND_REST_DOCK: f64 = 0.3;
const BOUND_REST_SENSE: f64 = 1.5;
const BOUND_REST_FOLLOW: f64 = 2.0;
const BOUND_CHANGING_DOCK: f64 = 20.0;
const BOUND_CHANGING_SENSE: f64 = 2.0;
