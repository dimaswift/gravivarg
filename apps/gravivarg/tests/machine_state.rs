//! Machines as state (ADR 0009 stage 5, its review): hostile numbers, entities and data, a save
//! that takes only a package id, a long session of everything machines do (the same with and
//! without frames, after a restore at every tick and through a project save, its digest
//! pinned), a world at rest that writes nothing, a capture of every kind of entity, a loaded
//! chain's copy restored, old worlds unchanged, and what big machines cost. Natively and as wasm
//! under node (`cargo wtest -p gravivarg --test machine_state`).
use gravivarg::build::{Anchor, Fastener, FastenerKind};
use gravivarg::machine::{self, Machine, Member, Pivot};
use gv_core::{App, Entity, Transform2D, Value, codes, json};
use gv_engine::Engine;
use gv_physics::{Joint, JointKind};

mod stress;
use stress::*;

/// From one block of a row to the next, m (tests/machine.rs).
const W: f32 = 0.03;

fn space() -> Engine {
    let mut e = engine(Rig::Workshop);
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

fn space_over(extra: &[&std::path::Path]) -> Engine {
    let mut e = engine_over(Rig::Workshop, extra);
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

fn weld(app: &mut App, a: Entity, b: Entity) -> Entity {
    let (pa, pb) = (pos(app, a), pos(app, b));
    make(app, json!({"kind": "weld", "a": a, "b": b, "at": [(pa[0] + pb[0]) * 0.5, (pa[1] + pb[1]) * 0.5]}))
}

fn row(app: &mut App, n: usize, at: [f32; 2], layer: i32) -> (Vec<Entity>, Vec<Entity>) {
    let blocks: Vec<Entity> = (0..n).map(|i| spawn(app, "block", [at[0] + W * i as f32, at[1]], layer)).collect();
    let welds = (1..n).map(|i| weld(app, blocks[i - 1], blocks[i])).collect();
    (blocks, welds)
}

fn root_of(app: &mut App, e: Entity) -> Entity {
    ent(&call(app, "machine.root", json!({"entity": e}))["root"])
}

fn ents(v: &Value) -> Vec<Entity> {
    v.as_array().unwrap_or_else(|| panic!("not a list: {v}")).iter().map(ent).collect()
}

/// The call answers, or is refused with a structured error that has a hint and changes no
/// state; it never panics.
fn no_panic(app: &mut App, m: &str, p: Value) -> Result<Value, gv_core::ApiError> {
    let before = app.state_hash_hex();
    let r = app.call(m, p.clone());
    assert_eq!(app.last_panic, None, "{m} {p}: a system panicked");
    if let Err(e) = &r {
        assert_ne!(e.code, codes::PANIC, "{m} {p}: it panicked: {e}");
        assert_ne!(e.code, codes::INTERNAL, "{m} {p}: an internal error: {e}");
        assert!(e.data["hint"].as_str().is_some_and(|h| !h.is_empty()), "{m} {p}: no hint in {e:?}");
        assert_eq!(app.state_hash_hex(), before, "{m} {p}: a refusal changed the state");
    }
    r
}

/// Everything stored is finite: poses, velocities, pivots.
fn all_finite(app: &App) {
    for (e, t) in app.world.store::<Transform2D>().iter() {
        assert!(t.pos.iter().all(|v| v.is_finite()) && t.rot.is_finite(), "{e}: {t:?}");
    }
    for (e, v) in app.world.store::<gv_physics::Velocity>().iter() {
        assert!(v.linvel.iter().all(|x| x.is_finite()) && v.angvel.is_finite(), "{e}: {v:?}");
    }
    for (r, m) in app.world.store::<Machine>().iter() {
        assert!(m.pivot.local.iter().all(|v| v.is_finite()), "{r}: {m:?}");
    }
}

// ------------------------------------------------------------------------------------ hostile input

/// Every number a whole-machine method takes, at its extremes: a layer of i32::MAX or i32::MIN
/// for `machine.copy` (and `body.copy`), huge finite moves and turns, deltas past the range.
/// Each is answered or refused with a hint (INVALID_PARAMS / BAD_STATE), never a panic, and
/// nothing non-finite is stored.
#[test]
fn extreme_numbers_in_whole_machine_methods_are_refused_without_a_panic() {
    let mut e = space();
    let app = &mut e.app;
    let (b, _) = row(app, 3, [0.0, 0.2], 1);
    let r = root_of(app, b[0]);
    // A machine on two layers (1 and 2): a block screwed to the one behind it.
    let (s1, s2) = (spawn(app, "block", [0.5, 0.2], 1), spawn(app, "block", [0.5, 0.2], 2));
    make(app, json!({"kind": "screw", "a": s2, "b": s1, "at": [0.5, 0.2]}));
    step(app, 1);
    let cases = vec![
        ("machine.copy", json!({"entity": s1, "by": [0.0, 0.2], "layer": i32::MAX})),
        ("machine.copy", json!({"entity": s1, "by": [0.0, 0.2], "layer": i32::MAX - 1})),
        ("machine.copy", json!({"entity": b[0], "by": [0.0, 0.2], "layer": i32::MAX})),
        ("machine.copy", json!({"entity": b[0], "by": [0.0, 0.2], "layer": i32::MIN})),
        ("machine.copy", json!({"entity": b[0], "by": [0.0, 0.2], "layer": i32::MAX - 1})),
        ("machine.copy", json!({"entity": b[0], "by": [0.0, 0.2], "layer": -1})),
        ("machine.copy", json!({"entity": b[0], "by": [3.0e38, 0.0]})),
        ("machine.copy", json!({"entity": b[0], "by": [0.0, 0.2], "turn": 3.0e38})),
        ("machine.copy", json!({"entity": r, "at": [-3.0e38, 3.0e38]})),
        ("body.copy", json!({"entity": b[0], "by": [0.0, 0.2], "layer": i32::MIN})),
        ("body.copy", json!({"entity": b[0], "by": [0.0, 0.2], "layer": i32::MAX})),
        ("machine.move", json!({"entity": b[0], "by": [3.0e38, 0.0]})),
        ("machine.move", json!({"entity": b[0], "to": [0.0, 3.0e38], "slide": true})),
        ("machine.move", json!({"entity": b[0], "turn": 3.0e38})),
        ("machine.move", json!({"entity": b[0], "rot": -3.0e38, "slide": true})),
        ("machine.shift", json!({"entity": b[0], "delta": i32::MIN})),
        ("machine.shift", json!({"entity": b[0], "delta": i32::MAX})),
        ("machine.pivot", json!({"entity": b[0], "at": [3.0e38, 0.0]})),
        ("machine.root", json!({"entity": b[0], "local": [1.0e30, 0.0]})),
        ("machine.list", json!({"limit": u64::MAX})),
    ];
    let mut panicked = Vec::new();
    for (m, p) in cases {
        let before = app.state_hash_hex();
        let res = app.call(m, p.clone());
        match &res {
            Err(err) if err.code == codes::PANIC => panicked.push(format!("{m} {p}: {}", err.message)),
            Err(err) => {
                assert!(err.data["hint"].as_str().is_some_and(|h| !h.is_empty()), "{m} {p}: no hint in {err:?}");
                assert_eq!(app.state_hash_hex(), before, "{m} {p}: a refusal changed the state");
            }
            Ok(v) => eprintln!("extreme {m} {p}: answered {v}"),
        }
        app.last_panic = None;
        all_finite(app);
    }
    step(app, 2);
    all_finite(app);
    assert!(panicked.is_empty(), "agent input made a method panic:\n{}", panicked.join("\n"));
}

/// `machine.save {package}` takes a package id: a value that is a path ("pkg:/folder",
/// "../x", absolute, empty, a megabyte) is refused with a hint and writes nothing anywhere.
/// So does `machine.write_script`, and its names that are paths.
#[test]
fn machine_save_takes_only_a_package_id() {
    let root = tmp("machine_state_save_package");
    package(&root, "rvpkg", &[]);
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let (b, _) = row(app, 2, [0.0, 0.2], 1);
    root_of(app, b[0]);
    step(app, 1);
    let files = |dir: &std::path::Path| -> Vec<String> {
        fn walk(d: &std::path::Path, out: &mut Vec<String>) {
            for x in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let p = x.path();
                if p.is_dir() {
                    walk(&p, out);
                } else {
                    out.push(p.display().to_string());
                }
            }
        }
        let mut v = Vec::new();
        walk(dir, &mut v);
        v.sort();
        v
    };
    let before = files(&root);
    let big = "p".repeat(1 << 20);
    let mut wrote = Vec::new();
    for pk in ["rvpkg:/elsewhere", "rvpkg:/prefabs/kinds/inner", "../rvpkg", "/tmp", "", "rvpkg/..", big.as_str()] {
        let r = no_panic(app, "machine.save", json!({"entity": b[0], "name": "rvkind", "package": pk}));
        match r {
            Ok(v) => wrote.push(format!("package {:?} -> path {} written {}", &pk[..pk.len().min(40)], v["path"], v["written"])),
            Err(e) => assert!(e.code == codes::INVALID_PARAMS || e.code == codes::BAD_STATE, "{pk:.40}: {e}"),
        }
        let r = no_panic(app, "machine.write_script", json!({"entity": b[0], "code": "function on_tick(self, dt) end", "package": pk}));
        match r {
            Ok(v) => wrote.push(format!("script package {:?} -> {} written {}", &pk[..pk.len().min(40)], v["src"], v["written"])),
            Err(e) => assert!(e.code == codes::INVALID_PARAMS || e.code == codes::BAD_STATE, "{pk:.40}: {e}"),
        }
    }
    // Names that are paths: refused before anything else.
    for name in ["../x", "/abs", "", "a/b", "x:y", big.as_str()] {
        let e = no_panic(app, "machine.save", json!({"entity": b[0], "name": name, "package": "rvpkg"})).expect_err("a bad name");
        assert_eq!(e.code, codes::INVALID_PARAMS, "{name:.40}: {e:.200}");
        let p = json!({"entity": b[0], "name": name, "code": "function on_tick(self, dt) end", "package": "rvpkg"});
        let e = no_panic(app, "machine.write_script", p).expect_err("a bad script name");
        assert_eq!(e.code, codes::INVALID_PARAMS, "{name:.40}: {e:.200}");
    }
    let after = files(&root);
    let new: Vec<&String> = after.iter().filter(|f| !before.contains(f)).collect();
    assert!(
        wrote.is_empty() && new.is_empty(),
        "a package that is no package id was written into:\n{}\nfiles made: {new:?}",
        wrote.join("\n")
    );
}

/// Every `machine.*` method given every kind of entity that is no body of a machine (a dead
/// one, a pin, a weld, a rope and one of its links, a script entity alive and one whose machine
/// is gone, a hand, the ground, a point of the board, an entity of nothing) answers or is
/// refused with a hint, changing nothing, never a panic.
#[test]
fn machine_methods_given_any_entity_never_panic() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let ground = floor(app, -0.5, 0.5, 0.0);
    let (b, w) = row(app, 3, [0.0, 0.2], 1);
    let rs = call(app, "machine.script", json!({"entity": b[0], "src": "core:/scripts/machine_impacts.lua", "listen": ["impact"]}));
    let (r, script) = (ent(&rs["root"]), ent(&rs["script"]));
    let pin = ent(&call(app, "build.axle", json!({"at": pos(app, b[1])}))["pin"]);
    let hung = spawn(app, "weight", [0.3, 0.2], 1);
    let rope = make(app, json!({"kind": "rope", "a": hung, "at": [0.3, 0.208], "at_b": [0.3, 0.35]}));
    // A loose rope (a catalog part of segments) and a machine held to a post, copied: a point
    // of the board.
    let loose_rope = ent(&call(app, "build.spawn", json!({"kind": "rope", "pos": [-0.3, 0.05], "layer": 2}))["entity"]);
    let post = post_at(app, [-0.2, 0.3]);
    let held = spawn(app, "block", [-0.2 + 0.0125 + 0.0105, 0.3], 1);
    make(app, json!({"kind": "weld", "a": post, "b": held, "at": [-0.2 + 0.0105, 0.3]}));
    let copied = call(app, "machine.copy", json!({"entity": held, "by": [0.0, 0.1]}));
    let board = ents(&copied["board"]);
    assert_eq!(board.len(), 1, "{copied}");
    call(app, "hand.move", json!({"player": 1, "to": [0.4, 0.3]}));
    step(app, 1);
    let hand = ent(&call(app, "hand.state", json!({"player": 1}))["hands"][0]["entity"]);
    let orphan = {
        let (o, _) = row(app, 2, [0.3, 0.4], 1);
        let rr = call(app, "machine.script", json!({"entity": o[0], "src": "core:/scripts/machine_impacts.lua"}));
        call(app, "machine.delete", json!({"entity": o[0]}));
        ent(&rr["script"])
    };
    let nothing = ent(&call(app, "entity.spawn", json!({"name": "nothing", "components": {}}))["entity"]);
    let dead = ent(&call(app, "entity.spawn", json!({"components": {}}))["entity"]);
    call(app, "entity.despawn", json!({"entity": dead}));
    step(app, 2);
    let link = app.world.store::<Fastener>().iter().find(|(_, f)| f.kind == FastenerKind::Link).map(|(e, _)| e).expect("a rope has links");
    let seg = app.world.get::<Joint>(link).map(|j| j.b).unwrap();
    let who: Vec<(&str, Entity)> = vec![
        ("dead", dead),
        ("pin", pin),
        ("weld", w[0]),
        ("rope", rope),
        ("link", link),
        ("segment", seg),
        ("loose rope", loose_rope),
        ("script", script),
        ("orphan script", orphan),
        ("hand", hand),
        ("floor", ground),
        ("post", post),
        ("board point", board[0]),
        ("nothing", nothing),
        ("root", r),
    ];
    let mut answered = Vec::new();
    for (what, x) in &who {
        let calls = [
            ("machine.info", json!({"entity": x})),
            ("machine.members", json!({"entity": x, "with": ["build.Part"]})),
            ("machine.bounds", json!({"entity": x})),
            ("machine.root", json!({"entity": x})),
            ("machine.pivot", json!({"entity": x})),
            ("machine.name", json!({"entity": x, "name": "n"})),
            ("machine.script", json!({"entity": x, "src": "core:/scripts/machine_impacts.lua"})),
            ("machine.move", json!({"entity": x, "by": [0.0, 0.01]})),
            ("machine.shift", json!({"entity": x, "delta": 1})),
            ("machine.copy", json!({"entity": x, "by": [0.0, 0.5]})),
            ("machine.save", json!({"entity": x, "name": "rv_any", "dry_run": true})),
            ("machine.write_script", json!({"entity": x, "code": "function on_tick(self, dt) end", "package": "core", "dry_run": true})),
            ("machine.delete", json!({"entity": x})),
            ("body.copy", json!({"entity": x, "by": [0.0, 0.5]})),
        ];
        for (m, p) in calls {
            let image = app.snapshot().unwrap();
            if let Ok(v) = no_panic(app, m, p) {
                answered.push(format!("{what} {m}: {}", &v.to_string()[..v.to_string().len().min(120)]));
            }
            app.restore(&image).unwrap();
        }
    }
    step(app, 3);
    all_finite(app);
    eprintln!("any entity: answered\n  {}", answered.join("\n  "));
}

/// Raw data written all at once between ticks: a root whose pivot body is dead, two roots
/// whose pivots are each other (a cycle), a body claimed by two roots, a member naming a body
/// that is no root, a member naming itself, a Machine on a script entity, a pivot past 20 m
/// and a non-finite one (refused where written). Each tick from there, restored from an image
/// kept after every tick, gives the uninterrupted run's hashes; nothing panics, nothing
/// non-finite is stored, a pass after the repairs changes nothing.
#[test]
fn raw_machine_data_all_at_once_is_repaired_the_same_after_a_restore_at_every_tick() {
    let mut e = space();
    let app = &mut e.app;
    let (a, _) = row(app, 3, [0.0, 0.2], 1);
    let (bb, _) = row(app, 3, [0.0, 0.4], 1);
    let lone = spawn(app, "block", [0.5, 0.2], 1);
    let ra = root_of(app, a[0]);
    step(app, 1);
    let dead = spawn(app, "block", [0.5, 0.5], 1);
    call(app, "build.delete", json!({"entity": dead}));
    step(app, 1);
    let sp = |app: &mut App, c: Value| ent(&call(app, "entity.spawn", json!({"components": c}))["entity"]);
    let r_dead = sp(app, json!({"machine.Machine": {"pivot": {"body": dead, "local": [0.0, 0.0]}}}));
    let c1 = app.world.spawn();
    let c2 = app.world.spawn();
    app.world.insert(c1, Machine { kind: None, name: None, pivot: Pivot { body: c2, local: [0.0, 0.0] }, listen: vec![] });
    app.world.insert(c2, Machine { kind: None, name: None, pivot: Pivot { body: c1, local: [0.0, 0.0] }, listen: vec![] });
    app.world.insert(c1, Member { machine: c2, turned_on: vec![] });
    let t1 = sp(app, json!({"machine.Machine": {"pivot": {"body": lone, "local": [0.0, 0.0]}, "name": "t1"}}));
    let t2 = sp(app, json!({"machine.Machine": {"pivot": {"body": lone, "local": [0.0, 0.0]}, "name": "t2"}}));
    app.world.insert(bb[0], Member { machine: a[1], turned_on: vec![] });
    app.world.insert(bb[1], Member { machine: bb[1], turned_on: vec![] });
    let script = sp(app, json!({"machine.Member": {"machine": ra}}));
    app.world.insert(script, Machine { kind: None, name: None, pivot: Pivot { body: a[2], local: [0.0, 0.0] }, listen: vec![] });
    for bad in [json!({"pivot": {"body": a[0], "local": [25.0, 0.0]}}), json!({"pivot": {"body": a[0], "local": [1e39, 0.0]}})] {
        let r = app.call("entity.spawn", json!({"components": {"machine.Machine": bad}}));
        assert!(r.is_err(), "refused where written: {r:?}");
    }
    let _ = (r_dead, t1, t2);
    let start = app.world.tick;
    let ticks = 6u64;
    let mut images = vec![(app.snapshot().unwrap(), app.state_hash_hex())];
    for _ in 0..ticks {
        step(app, 1);
        assert_eq!(app.last_panic, None);
        all_finite(app);
        images.push((app.snapshot().unwrap(), app.state_hash_hex()));
    }
    let hashes: Vec<String> = images.iter().map(|i| i.1.clone()).collect();
    for (k, (image, _)) in images[..images.len() - 1].iter().enumerate() {
        app.restore(image).unwrap();
        for (t, hash) in hashes.iter().enumerate().skip(k + 1) {
            step(app, 1);
            assert_eq!(&app.state_hash_hex(), hash, "restored after tick {}: tick {} differs", start + k as u64, start + t as u64);
        }
    }
    let before = app.state_hash_hex();
    machine::forget(app);
    let pass = machine::track(app).expect("a pass");
    assert!(pass.idle(), "a pass after the repairs: {pass:?}");
    assert_eq!(app.state_hash_hex(), before);
}

/// A machine kind file whose fastener names an entity outside the file (a raw id, a name of
/// no entity of the file) is skipped at mount with a warning: build.catalog has no such kind
/// and build.spawn of it is refused; nothing panics.
#[test]
fn a_machine_kind_with_a_connector_pointing_outside_it_is_skipped() {
    let root = tmp("machine_state_kind_outside");
    let body = |x: f32| {
        json!({
            "core.Transform2D": {"pos": [x, 0.0]},
            "physics.RigidBody": {"kind": "dynamic"},
            "physics.Collider": {"shape": {"cuboid": {"half_extents": [0.012, 0.012]}}},
            "physics.DepthLayer": {"index": 0},
        })
    };
    let fastener = |b: &str| {
        json!({
            "build.Fastener": {"kind": "weld"},
            "physics.Joint": {"a": "@a", "b": b, "kind": {"fixed": {"anchor_a": [0.015, 0.0], "anchor_b": [-0.015, 0.0], "angle": 0.0}}},
        })
    };
    let file = |b: &str, extra: Option<Value>| {
        let mut entities = vec![json!({"name": "a", "components": body(0.0)}), json!({"name": "b", "components": body(0.03)})];
        entities.push(json!({"name": "w", "components": fastener("@b")}));
        entities.push(json!({"name": "out", "components": fastener(b)}));
        if let Some(x) = extra {
            entities.push(x);
        }
        json!({"doc": "two blocks", "entities": entities}).to_string()
    };
    package(
        &root,
        "rvkinds",
        &[
            ("prefabs/kinds/rv_raw_id.prefab.json", file("5v0", None)),
            ("prefabs/kinds/rv_no_name.prefab.json", file("@nobody", None)),
            (
                "prefabs/kinds/rv_member_outside.prefab.json",
                file("@b", Some(json!({"name": "s", "components": {"machine.Member": {"machine": "7v0"}}}))),
            ),
        ],
    );
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let cat = call(app, "build.catalog", json!({}));
    let kinds: Vec<String> = cat["kinds"].as_array().unwrap().iter().map(|k| k["kind"].as_str().unwrap_or("").to_string()).collect();
    let mut made = Vec::new();
    for k in ["rv_raw_id", "rv_no_name", "rv_member_outside"] {
        let r = no_panic(app, "build.spawn", json!({"kind": k, "pos": [0.0, 0.3], "layer": 1}));
        if let Ok(v) = r {
            made.push(format!("{k}: {v}"));
        }
        assert!(!kinds.contains(&k.to_string()), "{k} is in the catalog: {cat:.300}");
    }
    step(app, 2);
    all_finite(app);
    assert!(made.is_empty(), "spawned: {made:?}");
}

/// A machine bound to more than 2 048 bodies (only data makes one): every whole-machine method
/// and every read is refused or answered with a hint, never a panic; the copy makes nothing.
#[test]
fn a_machine_of_2049_bodies_is_refused_whole_without_a_panic() {
    let mut e = space();
    let app = &mut e.app;
    let n = machine::MAX_MEMBERS + 1;
    let raw_body = |app: &mut App, at: [f32; 2]| -> Entity {
        let e = app.world.spawn();
        app.world.insert(e, Transform2D { pos: at, rot: 0.0 });
        app.world.set_json(e, "physics.RigidBody", json!({"kind": "dynamic"})).unwrap();
        e
    };
    let bodies: Vec<Entity> = (0..n).map(|i| raw_body(app, [-9.0 + 0.008 * i as f32, 9.0])).collect();
    for w in bodies.windows(2) {
        let j = app.world.spawn();
        app.world.insert(
            j,
            Joint {
                a: w[0],
                b: w[1],
                kind: JointKind::Fixed { anchor_a: [0.0; 2], anchor_b: [0.0; 2], angle: 0.0 },
                contacts_enabled: false,
            },
        );
        app.world.insert(j, Fastener { kind: FastenerKind::Weld });
    }
    step(app, 1);
    let count = app.world.entity_count();
    for (m, p) in [
        ("machine.info", json!({"entity": bodies[5]})),
        ("machine.root", json!({"entity": bodies[5]})),
        ("machine.copy", json!({"entity": bodies[5], "by": [0.0, -1.0]})),
        ("machine.move", json!({"entity": bodies[5], "by": [0.0, -1.0]})),
        ("machine.shift", json!({"entity": bodies[5], "delta": 1})),
        ("machine.delete", json!({"entity": bodies[5]})),
        ("machine.save", json!({"entity": bodies[5], "name": "rv_big", "dry_run": true})),
        ("machine.list", json!({})),
    ] {
        let image = app.snapshot().unwrap();
        let r = no_panic(app, m, p);
        eprintln!(
            "2049 {m}: {}",
            r.as_ref().map(|v| v.to_string()).unwrap_or_else(|e| e.to_string()).chars().take(160).collect::<String>()
        );
        app.restore(&image).unwrap();
    }
    assert_eq!(app.world.entity_count(), count);
}

/// A preload is no parameter of `joint.make` (part A built none): a joint given one, NaN-like
/// (1e39) or 1e30, is refused as an unknown field; `joint.set` likewise.
#[test]
fn a_preload_on_a_joint_is_refused_as_no_field() {
    let mut e = space();
    let app = &mut e.app;
    let (b, w) = row(app, 2, [0.0, 0.2], 1);
    let c = spawn(app, "block", [2.0 * W, 0.2], 1);
    for v in [json!(1e30), json!(1e39), json!([1e30, 0.0])] {
        let err = no_panic(app, "joint.make", json!({"kind": "weld", "a": b[1], "b": c, "at": [1.5 * W, 0.2], "preload": v}))
            .expect_err("no preload field");
        assert_eq!(err.code, codes::INVALID_PARAMS, "{err}");
        let err = no_panic(app, "joint.set", json!({"joint": w[0], "preload": v})).expect_err("no preload field");
        assert_eq!(err.code, codes::INVALID_PARAMS, "{err}");
    }
}

#[allow(dead_code)]
fn unused(_: Anchor) {}

// ------------------------------------------------------------------------------------ a long session

/// A script that calls methods from inside its ticks: `calls` [{n, m, p, use?, field?, as?,
/// key?}] (at its n-th tick; `use`: a result kept `as` before, put into `p[field]`).
const MAKER: &str = r#"
function on_tick(self, dt)
	local n = (self.vars.n or 0) + 1
	self.vars.n = n
	for _, c in ipairs(self.vars.calls) do
		if c.n == n then
			local p = c.p
			if c.use ~= nil then p[c.field or "entity"] = self.vars.made[c.use] end
			local r, err = gv.try_call(c.m, p)
			if err ~= nil then
				self.vars.errors = (self.vars.errors or "") .. n .. " " .. c.m .. ": " .. err.message .. "; "
			elseif c.as ~= nil then
				self.vars.made[c.as] = r[c.key or "connector"]
			end
			self.vars.done = (self.vars.done or 0) + 1
		end
	end
end
"#;

/// A machine's script that counts what it hears, by name, and keeps the last member named.
const EAR: &str = r#"
function on_signal(self, name, data)
	local v = self.vars
	v.heard = v.heard or {}
	v.heard[name] = (v.heard[name] or 0) + 1
	if type(data) == "table" and data.member ~= nil then v.member = data.member end
end
"#;

fn session_package(name: &str) -> std::path::PathBuf {
    let root = tmp(&format!("machine_state_session_{name}"));
    package(&root, "rvs", &[("scripts/maker.lua", MAKER.into()), ("scripts/ear.lua", EAR.into())]);
    root
}

fn session_engine(rig: Rig, extra: &std::path::Path) -> Engine {
    let mut e = engine_over(rig, &[extra]);
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    e
}

type Action = Box<dyn Fn(&mut App)>;

/// A cart: a chassis (`rod_11`) on `layer`, two wheels on axles in front, a mast welded on top
/// (tests/machine_whole.rs).
fn cart(app: &mut App, at: [f32; 2], layer: i32) -> (Entity, Vec<Entity>) {
    let chassis = spawn(app, "rod_11", at, layer);
    let wheels = [spawn(app, "wheel", [at[0] - 0.04, at[1]], layer + 1), spawn(app, "wheel", [at[0] + 0.04, at[1]], layer + 1)];
    for w in &wheels {
        call(app, "build.axle", json!({"at": pos(app, *w)}));
    }
    let mast = spawn_turned(app, "rod_7", [at[0], at[1] + 0.0055 + 0.0355 + 0.001], layer, std::f32::consts::FRAC_PI_2);
    make(app, json!({"kind": "weld", "a": chassis, "b": mast, "at": [at[0], at[1] + 0.006]}));
    (chassis, vec![chassis, wheels[0], wheels[1], mast])
}

/// The point over `part` where a hand of radius HAND_RADIUS touches it (from above).
fn over(app: &mut App, part: Entity, layer: i32) -> [f32; 2] {
    let c = pos(app, part);
    let mut y = c[1] + 0.08;
    loop {
        let q = json!({"center": [c[0], y - 0.0005], "radius": gravivarg::hand::HAND_RADIUS + 0.0005, "depth_layer": layer});
        if call(app, "physics.query_circle", q)["hits"].as_array().unwrap().iter().any(|h| h["entity"] == json!(part)) {
            return [c[0], y];
        }
        y -= 0.0005;
        assert!(y > c[1] - 0.08, "no point over {part}");
    }
}

/// Everything stage 5 lets one do with machines, in one workshop under gravity, on a floor:
/// machines made by `joint.make` between ticks and from Luau inside ticks, roots, pivots and
/// names set, scripts that hear their members, welds that break (asked, and by load) and are
/// made again, a weld that bends, moves, turns, shifts, copies, deletes (between ticks and from
/// inside ticks), a save and spawns of the saved kind, a `body.copy`, a hand that drags a
/// member, a Luau `script.eval` between ticks. Returns what is done between ticks, by tick (the
/// actions due at tick t run before tick t + 1).
fn machine_session(app: &mut App) -> Vec<(u64, Action)> {
    floor(app, -0.9, 0.9, 0.0);
    // The cart, rooted, named, two scripts.
    let (chassis, cb) = cart(app, [0.0, 0.0205], 0);
    let cart_bodies = [cb[0], cb[1], cb[2], cb[3]];
    let cr = ent(&call(app, "machine.root", json!({"entity": chassis, "name": "cart", "pivot": chassis}))["root"]);
    call(app, "machine.script", json!({"entity": chassis, "src": "core:/scripts/machine_impacts.lua", "listen": ["impact"]}));
    call(app, "machine.script", json!({"entity": cart_bodies[3], "src": "rvs:/scripts/ear.lua", "name": "ear"}));
    // A row of four blocks on the floor, layer 2, rooted with an ear listening for contacts; a
    // weight welded to its end breaks off under its load; one weld is broken at 60 and made
    // again from inside a tick.
    let (rbv, rwv) = row(app, 4, [-0.4, 0.0121], 2);
    let (rb, rw) = ([rbv[0], rbv[1], rbv[2], rbv[3]], [rwv[0], rwv[1], rwv[2]]);
    call(app, "machine.script", json!({"entity": rb[0], "src": "rvs:/scripts/ear.lua", "name": "ear", "listen": ["contact"]}));
    let heavy = spawn(app, "weight", [-0.4 + 3.0 * W + 0.0125 + 0.01, 0.0181], 2);
    make(
        app,
        json!({"kind": "weld", "a": rb[3], "b": heavy, "at": [-0.4 + 3.0 * W + 0.01225, 0.0181], "stress": {"break_force": 0.02, "break_torque": 0.0002}}),
    );
    // A rod welded to a post that bends (stage 4), rooted alone.
    let post = post_at(app, [0.5, 0.25]);
    let rod = spawn(app, "rod_11", [0.5 + 0.0105 + 0.0005 + HALF, 0.25], 1);
    make(
        app,
        json!({"kind": "weld", "a": post, "b": rod, "at": [0.5 + 0.0105, 0.25], "stress": {"yield_torque": 1e-4, "bend_rate": 0.5, "max_bend": 0.6}}),
    );
    call(app, "machine.root", json!({"entity": rod, "name": "arm"}));
    // Two loose blocks the script welds and roots inside its ticks, and the script's body.
    let l1 = spawn(app, "block", [0.25, 0.0121], 3);
    let l2 = spawn(app, "block", [0.25 + W, 0.0121], 3);
    let lone = spawn(app, "block", [-0.7, 0.0121], 1);
    let spare = spawn(app, "block", [-0.6, 0.0121], 1);
    let calls = json!([
        {"n": 15, "m": "joint.make", "p": {"kind": "weld", "a": l1, "b": l2, "at": [0.25 + W * 0.5, 0.0121]}},
        {"n": 16, "m": "machine.script", "p": {"entity": l1, "src": "rvs:/scripts/ear.lua", "name": "ear", "listen": ["impact"]}, "as": "l", "key": "root"},
        {"n": 45, "m": "machine.move", "p": {"by": [0.0, 0.03], "turn": 0.1}, "use": "l"},
        {"n": 90, "m": "joint.make", "p": {"kind": "weld", "a": rb[1], "b": rb[2], "at": [-0.4 + 1.5 * W, 0.0121]}},
        {"n": 120, "m": "machine.copy", "p": {"by": [0.0, 0.12], "layer": 4}, "use": "l", "as": "lc", "key": "root"},
        {"n": 130, "m": "body.copy", "p": {"entity": spare, "by": [0.0, 0.1]}, "as": "bc", "key": "entity"},
        {"n": 140, "m": "machine.shift", "p": {"delta": 1}, "use": "lc"},
        {"n": 170, "m": "machine.delete", "p": {}, "use": "lc"},
        {"n": 180, "m": "build.spawn", "p": {"kind": "rvcart", "pos": [-0.2, 0.15], "layer": 6}, "as": "sk", "key": "root"},
        {"n": 182, "m": "machine.name", "p": {"name": "spawned"}, "use": "sk"},
    ]);
    call(
        app,
        "entity.set",
        json!({"entity": lone, "components": {"script.Script": {"src": "rvs:/scripts/maker.lua", "vars": {"calls": calls, "made": {"none": ""}}}}}),
    );
    let mut plan: Vec<(u64, Action)> = Vec::new();
    let copies = move |app: &mut App| -> Vec<Entity> {
        let l = call(app, "machine.list", json!({"name": "cart"}));
        l["machines"].as_array().unwrap().iter().map(|m| ent(&m["root"])).filter(|r| *r != cr).collect()
    };
    // `replace`: the session is run again from its images (and from tick 0 with frames), and
    // each run saves over the kind the first one wrote.
    plan.push((
        5,
        Box::new(move |app: &mut App| {
            drop(call(app, "machine.save", json!({"entity": chassis, "name": "rvcart", "package": "rvs", "replace": true})))
        }),
    ));
    plan.push((10, Box::new(|app: &mut App| drop(call(app, "build.spawn", json!({"kind": "rvcart", "pos": [0.4, 0.15], "layer": 5}))))));
    plan.push((
        20,
        Box::new(move |app: &mut App| drop(call(app, "machine.move", json!({"entity": cart_bodies[1], "by": [0.05, 0.02], "turn": 0.2})))),
    ));
    plan.push((30, Box::new(move |app: &mut App| drop(call(app, "machine.copy", json!({"entity": cr, "by": [-0.15, 0.06], "layer": 4}))))));
    plan.push((
        40,
        Box::new(|app: &mut App| {
            let l = call(app, "machine.list", json!({"rooted": true}));
            let k = l["machines"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["kind"] == "rvcart")
                .map(|m| ent(&m["root"]))
                .expect("the spawned kind");
            call(app, "machine.shift", json!({"entity": k, "delta": -1}));
        }),
    ));
    plan.push((60, Box::new(move |app: &mut App| drop(call(app, "joint.break", json!({"joint": rw[1]}))))));
    plan.push((
        75,
        Box::new(move |app: &mut App| drop(call(app, "machine.pivot", json!({"entity": rb[0], "body": rb[1], "local": [0.002, 0.0]})))),
    ));
    plan.push((
        100,
        Box::new(move |app: &mut App| {
            let c = copies(app);
            call(app, "machine.delete", json!({"entity": c[0]}));
        }),
    ));
    // The hand drags the row's first block: over it at 104, solid at 105, down at 107, grips at
    // 137, pulls at 138; a move of the row while it holds is refused; it lets go at 160.
    plan.push((
        104,
        Box::new(move |app: &mut App| {
            let at = over(app, rb[0], 2);
            call(app, "hand.move", json!({"player": 1, "to": [at[0], at[1] + 0.02]}));
        }),
    ));
    let hop = |app: &mut App| {
        let h = call(app, "hand.state", json!({"player": 1}))["hands"][0]["layer"].as_i64().unwrap_or(0);
        if h < 2 {
            call(app, "hand.hop", json!({"player": 1, "delta": 1}));
        }
    };
    plan.push((105, Box::new(hop)));
    plan.push((106, Box::new(hop)));
    plan.push((107, Box::new(|app: &mut App| drop(call(app, "hand.materialize", json!({"player": 1}))))));
    plan.push((
        108,
        Box::new(move |app: &mut App| {
            let at = over(app, rb[0], 2);
            call(app, "hand.move", json!({"player": 1, "to": at}));
        }),
    ));
    plan.push((137, Box::new(|app: &mut App| drop(call(app, "hand.grab", json!({"player": 1}))))));
    plan.push((
        138,
        Box::new(move |app: &mut App| {
            let h = call(app, "hand.state", json!({"player": 1}))["hands"][0].clone();
            assert_eq!(h["grip"]["target"], json!(rb[0]), "the hand grips the row's first block: {h}");
            call(app, "hand.move", json!({"player": 1, "to": [f(&h["pos"][0]) - 0.1, f(&h["pos"][1]) + 0.03]}));
        }),
    ));
    plan.push((
        145,
        Box::new(move |app: &mut App| {
            let r = app.call("machine.move", json!({"entity": rb[2], "by": [0.0, 0.05]}));
            let err = r.expect_err("a held machine is not moved");
            assert!(err.code == codes::BAD_STATE && err.data["hand"].is_string(), "{err}");
        }),
    ));
    plan.push((160, Box::new(|app: &mut App| drop(call(app, "hand.grab", json!({"player": 1, "on": false}))))));
    plan.push((
        150,
        Box::new(move |app: &mut App| {
            let code = format!("local r = gv.call('machine.copy', {{entity = '{rod}', by = {{0, -0.12}}}})\nreturn r.root");
            app.call("script.eval", json!({"code": code})).unwrap_or_else(|e| panic!("script.eval: {e}"));
        }),
    ));
    plan.push((
        200,
        Box::new(move |app: &mut App| drop(call(app, "machine.name", json!({"entity": cr, "name": "cart2", "kind": "test"})))),
    ));
    plan.push((
        220,
        Box::new(move |app: &mut App| {
            drop(call(app, "machine.move", json!({"entity": cr, "by": [0.0, 0.08], "rot": 0.0})));
        }),
    ));
    plan.push((240, Box::new(move |app: &mut App| drop(call(app, "machine.delete", json!({"entity": spare}))))));
    plan
}

/// Run `plan` from the current tick to `to`: the actions due at a tick are done before it;
/// `frames`: a frame after every tick.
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

/// What the machines are: every root with its machine and its members, and the members'
/// components (the derived index's answer, through the API).
fn machines_now(app: &mut App) -> String {
    let l = call(app, "machine.list", json!({"limit": 2048}));
    let mut out = vec![l.to_string()];
    for m in l["machines"].as_array().unwrap() {
        if m["root"].is_null() {
            continue;
        }
        let r = ent(&m["root"]);
        out.push(call(app, "machine.members", json!({"entity": r})).to_string());
        out.push(format!("{:?}", machine::members(&app.world, r)));
    }
    out.join("\n")
}

/// The signals a tick sent that a machine's life shows: (tick, entity, name, data).
type Said = std::rc::Rc<std::cell::RefCell<Vec<String>>>;

fn ear_all(app: &mut App) -> Said {
    let said: Said = Default::default();
    let into = said.clone();
    app.add_system(gv_core::Stage::PostTick, "test.ear", 950, move |app: &mut App| {
        let tick = app.world.tick + 1;
        for s in app.events::<gv_core::Signal>().iter() {
            if s.name.starts_with("member_") || s.name == "destroyed" || s.name == "joint_broke" || s.name == "spawned" {
                into.borrow_mut().push(format!("{tick} {} {} {}", s.entity, s.name, s.data));
            }
        }
    });
    said
}

const SESSION_TICKS: u64 = 300;

fn digest(parts: &[String]) -> String {
    gv_core::snapshot::hash_hex(gv_core::snapshot::fnv1a(parts.join("\n").as_bytes()))
}

/// (the hash at every 50th tick, what was said, the scripts' vars at the end, machines at the end)
fn session_run(pkg: &std::path::Path, frames: bool) -> (Vec<String>, Vec<String>, Vec<String>, String) {
    let mut e = session_engine(Rig::Workshop, pkg);
    let said = ear_all(&mut e.app);
    let plan = machine_session(&mut e.app);
    let mut hashes = vec![format!("0 {}", e.app.state_hash_hex())];
    run_plan(&mut e, &plan, SESSION_TICKS, frames, |app| {
        if app.world.tick % 50 == 0 {
            hashes.push(format!("{} {}", app.world.tick, app.state_hash_hex()));
        }
    });
    let mut vars: Vec<String> = Vec::new();
    let scripted: Vec<Entity> = e.app.world.query_names(&["script.Script"], &[]).unwrap();
    for s in scripted {
        let c = component(&mut e.app, s, "script.Script");
        vars.push(format!("{s} {} {} {}", c["src"], c["vars"], c["error"]));
    }
    let m = machines_now(&mut e.app);
    let said = said.borrow().clone();
    (hashes, said, vars, m)
}

/// The golden of [`golden_machine_session_is_the_same_with_and_without_frames`]: the hashes
/// at every 50th tick and what was said, natively and in wasm. Pinned after stage 5's review
/// fixes (the review measured 9b623ae9c601afe0 before them): the session copies machines, now
/// made in the original's id order, and saves and spawns a kind, whose file now keeps roles.
const GOLDEN_MACHINE_SESSION: &str = "b93a7e58b87d6104";

/// The long session gives the same state hash at every 50th tick with sim.step alone and
/// with a frame per tick, says the same, and the same natively and in wasm (the digest is
/// pinned).
#[test]
fn golden_machine_session_is_the_same_with_and_without_frames() {
    let pkg = session_package("frames");
    let base = session_run(&pkg, false);
    eprintln!("session hashes {:?}", base.0);
    for s in &base.1 {
        eprintln!("  said {}", &s[..s.len().min(200)]);
    }
    for v in &base.2 {
        eprintln!("  script {}", &v[..v.len().min(600)]);
    }
    eprintln!("  machines at the end:\n{}", base.3);
    assert!(base.2.iter().all(|v| !v.contains("errors")), "every call from inside a tick was made: {:?}", base.2);
    let framed = session_run(&pkg, true);
    assert_eq!(framed.0, base.0, "a frame per tick: the hashes");
    assert_eq!(framed.1, base.1, "a frame per tick: what was said");
    assert_eq!(framed.3, base.3, "a frame per tick: the machines");
    let d = digest(&[base.0.join(","), base.1.join("|")]);
    eprintln!("session digest {d}");
    assert_eq!(d, GOLDEN_MACHINE_SESSION, "native == wasm");
}

/// The tick a line of [`ear_all`] was said in.
fn said_tick(s: &str) -> u64 {
    s.split(' ').next().and_then(|t| t.parse().ok()).unwrap_or(0)
}

/// The long session with an image kept after every tick: restored from each and run on,
/// every tick has the uninterrupted run's hash and the same is said; right after each restore
/// the machines (machine.list and machine.members: the derived member index, rebuilt) are what
/// they were, the ticks a weld split a machine included. And the same through `project.save`
/// / `project.open` at every 25th tick.
#[test]
fn the_machine_session_is_the_same_after_a_restore_at_every_tick_and_a_project_save_and_open() {
    let pkg = session_package("restore");
    let mut e = session_engine(Rig::Workshop, &pkg);
    let said = ear_all(&mut e.app);
    let plan = machine_session(&mut e.app);
    let start = e.app.world.tick;
    let mut images: Vec<(u64, Vec<u8>, String, String)> =
        vec![(start, e.app.snapshot().unwrap(), e.app.state_hash_hex(), machines_now(&mut e.app))];
    run_plan(&mut e, &plan, SESSION_TICKS, false, |app| {
        let m = machines_now(app);
        images.push((app.world.tick, app.snapshot().unwrap(), app.state_hash_hex(), m));
    });
    let said_all = said.borrow().clone();
    let hashes: Vec<String> = images.iter().map(|i| i.2.clone()).collect();
    let splits: Vec<u64> = said_all.iter().filter(|s| s.contains("member_removed")).map(|s| said_tick(s)).collect();
    assert!(!splits.is_empty(), "the session splits a machine");
    let mut bad = Vec::new();
    for (k, image) in images[..images.len() - 1].iter().enumerate() {
        said.borrow_mut().clear();
        e.app.restore(&image.1).unwrap();
        assert_eq!(e.app.world.tick, image.0);
        if machines_now(&mut e.app) != image.3 {
            bad.push(format!("the machines right after a restore at tick {}", image.0));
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
        let expected: Vec<String> = said_all.iter().filter(|s| said_tick(s) > image.0).cloned().collect();
        if *said.borrow() != expected {
            bad.push(format!("restored at tick {}: something else was said", image.0));
        }
    }
    eprintln!("restore: {} images, splits in ticks {splits:?}", images.len());
    for at in (1..SESSION_TICKS).step_by(25) {
        e.app.restore(&images[at as usize].1).unwrap();
        let name = format!("session{at}");
        call(&mut e.app, "project.save", json!({"name": name}));
        e.app.restore(&images[0].1).unwrap();
        call(&mut e.app, "project.open", json!({"name": name}));
        assert_eq!(e.app.world.tick, at, "project opened at {at}");
        if e.app.state_hash_hex() != hashes[at as usize] {
            bad.push(format!("project saved and opened at tick {at}: another hash"));
        }
        if machines_now(&mut e.app) != images[at as usize].3 {
            bad.push(format!("project saved and opened at tick {at}: other machines"));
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
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------------------------ at rest

/// The write version of every component column the game registers, by NAME.
fn all_versions(app: &App) -> Vec<(&'static str, u64)> {
    use gravivarg::{body, build, connect, effect, hand, joint, sandbox};
    let w = &app.world;
    vec![
        ("core.Transform2D", w.store_version::<Transform2D>()),
        ("core.Name", w.store_version::<gv_core::Name>()),
        ("physics.RigidBody", w.store_version::<gv_physics::RigidBody>()),
        ("physics.Collider", w.store_version::<gv_physics::Collider>()),
        ("physics.MassProps", w.store_version::<gv_physics::MassProps>()),
        ("physics.DepthLayer", w.store_version::<gv_physics::DepthLayer>()),
        ("physics.Joint", w.store_version::<Joint>()),
        ("physics.Velocity", w.store_version::<gv_physics::Velocity>()),
        ("render.Visual", w.store_version::<gv_render::components::Visual>()),
        ("render.Camera", w.store_version::<gv_render::components::Camera>()),
        ("render.Light", w.store_version::<gv_render::components::Light>()),
        ("audio.Emitter", w.store_version::<gv_audio::Emitter>()),
        ("audio.Listener", w.store_version::<gv_audio::Listener>()),
        ("script.Script", w.store_version::<gv_script::Script>()),
        ("build.Part", w.store_version::<build::Part>()),
        ("build.Kit", w.store_version::<build::Kit>()),
        ("build.Anchor", w.store_version::<Anchor>()),
        ("build.Fastener", w.store_version::<Fastener>()),
        ("build.BoardPoint", w.store_version::<build::BoardPoint>()),
        ("build.Cable", w.store_version::<connect::Cable>()),
        ("body.Body", w.store_version::<body::Body>()),
        ("body.Destroy", w.store_version::<body::Destroy>()),
        ("joint.Stress", w.store_version::<joint::Stress>()),
        ("joint.Bending", w.store_version::<joint::Bending>()),
        ("hand.Hand", w.store_version::<hand::Hand>()),
        ("hand.Scroll", w.store_version::<hand::Scroll>()),
        ("sandbox.Player", w.store_version::<sandbox::Player>()),
        ("sandbox.Spinner", w.store_version::<sandbox::Spinner>()),
        ("machine.Machine", w.store_version::<Machine>()),
        ("machine.Member", w.store_version::<Member>()),
        ("effect.Stream", w.store_version::<effect::Stream>()),
        ("dock.Socket", w.store_version::<gravivarg::dock::Socket>()),
        ("dock.Plug", w.store_version::<gravivarg::dock::Plug>()),
        ("sense.Watch", w.store_version::<gravivarg::sense::Watch>()),
        ("power.Port", w.store_version::<gravivarg::power::Port>()),
        ("power.Wire", w.store_version::<gravivarg::power::Wire>()),
        ("power.Source", w.store_version::<gravivarg::power::Source>()),
        ("power.Load", w.store_version::<gravivarg::power::Load>()),
        ("power.Motor", w.store_version::<gravivarg::power::Motor>()),
        ("power.Switch", w.store_version::<gravivarg::power::Switch>()),
        ("tool.Tool", w.store_version::<gravivarg::tool::Tool>()),
        ("tool.Spent", w.store_version::<gravivarg::tool::Spent>()),
        ("tool.Shown", w.store_version::<gravivarg::tool::Shown>()),
        ("tool.Steady", w.store_version::<gravivarg::tool::Steady>()),
    ]
}

/// Every component of every entity, as JSON, by NAME.
fn all_values(app: &App) -> Vec<String> {
    let mut out = Vec::new();
    for e in app.world.entities() {
        for c in app.world.components_of(e) {
            out.push(format!("{e} {c} {}", app.world.get_json(e, c).map(|v| v.to_string()).unwrap_or_else(|x| x.to_string())));
        }
    }
    out
}

/// 100 rows of 10 welded blocks lying on a floor under gravity, on every layer, ten of them
/// with a script listening for impacts and ten for contacts: as machines (`machines`: each
/// rooted, the scripts machine scripts) or as plain parts (no root, the scripts plain
/// `script.Script`s on a block). Asleep, then 600 ticks: (columns written, machine passes
/// before and after, values that changed). `who`: the caller, for a temp folder of its own
/// (tests run in parallel, and `tmp` empties its folder first).
fn rest(machines: bool, who: &str) -> (Vec<&'static str>, (u64, u64), Vec<String>) {
    let pkg = session_package(&format!("rest_{}_{who}", if machines { "m" } else { "p" }));
    let mut e = engine_over(Rig::Workshop, &[&pkg]);
    let app = &mut e.app;
    floor(app, -9.5, 9.5, 0.0);
    let mut bodies = Vec::new();
    for k in 0..100 {
        let (layer, col) = (k % 8, (k / 8) as f32);
        let (b, _) = row(app, 10, [-8.0 + 1.3 * col, 0.0121], layer);
        let src = match k % 10 {
            0 => Some(("impact", "core:/scripts/machine_impacts.lua")),
            5 => Some(("contact", "rvs:/scripts/ear.lua")),
            _ => None,
        };
        match (src, machines) {
            (Some((l, s)), true) => drop(call(app, "machine.script", json!({"entity": b[0], "src": s, "listen": [l]}))),
            (None, true) => drop(root_of(app, b[0])),
            (Some((_, s)), false) => drop(call(app, "entity.set", json!({"entity": b[0], "components": {"script.Script": {"src": s}}}))),
            (None, false) => {}
        }
        bodies.extend(b);
    }
    let names: Vec<&str> = all_versions(app).iter().map(|v| v.0).collect();
    let missing: Vec<String> = app.world.registry().names().filter(|n| !names.contains(n)).map(str::to_string).collect();
    assert!(missing.is_empty(), "registered columns not versioned here: {missing:?}");
    let mut t = 0;
    while !bodies.iter().all(|b| sleeping(app, *b)) {
        step(app, 10);
        t += 10;
        assert!(t <= 1200, "asleep: {} of {}", bodies.iter().filter(|b| sleeping(app, **b)).count(), bodies.len());
    }
    step(app, 2);
    let before = (all_versions(app), machine::passes(app), all_values(app));
    step(app, 600);
    let after = (all_versions(app), machine::passes(app), all_values(app));
    let written: Vec<&str> = before.0.iter().zip(&after.0).filter(|(a, b)| a.1 != b.1).map(|(a, _)| a.0).collect();
    let mut changed: Vec<String> = after.2.iter().filter(|v| !before.2.contains(v)).take(5).cloned().collect();
    if before.2.len() != after.2.len() {
        changed.push(format!("{} values became {}", before.2.len(), after.2.len()));
    }
    eprintln!("rest (machines {machines}): asleep after {t} ticks; 600 ticks: written {written:?}, passes {} -> {}", before.1, after.1);
    (written, (before.1, after.1), changed)
}

/// 100 machines asleep for 600 ticks (ten with scripts listening for impacts, ten for
/// contacts): every column of every component the game registers is checked, by its write
/// version, and every value. The machines write no column that the same world without machines
/// does not write (that world writes core.Transform2D only: see
/// [`a_world_at_rest_writes_no_column_but_the_poses`]), change no value, run no pass.
#[test]
fn a_hundred_machines_asleep_write_nothing_a_world_without_machines_does_not() {
    let plain = rest(false, "asleep");
    let machines = rest(true, "asleep");
    assert_eq!(machines.0, plain.0, "the columns written in 600 ticks at rest, with machines and without");
    assert_eq!(machines.1.0, machines.1.1, "machine passes at rest");
    assert!(machines.2.is_empty() && plain.2.is_empty(), "values changed at rest: {:?} / {:?}", machines.2, plain.2);
}

/// A world at rest writes nothing (ADR 0009, docs/systems/machine.md "At rest nothing
/// runs"): 100 rows of welded blocks asleep on a floor, ten of them with a plain script, for
/// 600 ticks. core.Transform2D is written every tick by physics.writeback (agent-friction #133,
/// known); no other column is: physics.Velocity is written only where a velocity changed (the
/// write-back, and the sync only to reset a fixed body's), script.Script only by a hook that
/// changed its vars. (Both were written every tick before, older than stage 5.)
#[test]
fn a_world_at_rest_writes_no_column_but_the_poses() {
    let plain = rest(false, "poses");
    assert!(plain.2.is_empty(), "values changed at rest: {:?}", plain.2);
    assert_eq!(plain.0, vec!["core.Transform2D"], "the columns written in 600 ticks of a world at rest");
}

// ------------------------------------------------------------------------------------ the capture

/// Every string in `v` that is the id of a living entity.
fn ids_in(app: &App, v: &Value, out: &mut Vec<Entity>) {
    match v {
        Value::String(s) => {
            if let Ok(e) = s.parse::<Entity>()
                && app.world.is_alive(e)
            {
                out.push(e);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| ids_in(app, x, out)),
        Value::Object(o) => o.values().for_each(|x| ids_in(app, x, out)),
        _ => {}
    }
}

/// One machine with every kind of entity the workshop makes: parts, a weld with Stress and
/// a Bending, a screw, a bolt, a hinge with a motor (a pin with its lock), a sprung slide, a
/// spring, a slide to the board (a board point), a loose rope (its segments and links) welded
/// on, a weld to a post outside the list, a root with two script entities with vars, an effect
/// stream. Captured at its pivot (`capture_entities`), the reference to the post is dropped and
/// reported and no raw id of the world is kept; spawned twice elsewhere, each copy captured at
/// its own place is the same value, and the two copies share nothing (no reference from one to
/// the other or to the original).
#[test]
fn every_kind_of_entity_round_trips_through_a_capture_and_two_spawns_share_nothing() {
    use gv_assets::scene::{CaptureOptions, Placement, capture_entities, spawn_resolved};
    let pkg = session_package("capture");
    let mut e = space_over(&[&pkg]);
    let app = &mut e.app;
    let y = 0.3;
    let chassis = spawn(app, "rod_11", [0.0, y], 1);
    let wb = spawn(app, "block", [HALF + 0.0125, y], 1);
    let weld = make(
        app,
        json!({"kind": "weld", "a": chassis, "b": wb, "at": [HALF + 0.0005, y], "stress": {"break_force": 50.0, "yield_torque": 1.0, "bend_rate": 0.5, "max_bend": 0.6}}),
    );
    call(app, "entity.set", json!({"entity": weld, "components": {"joint.Bending": {"still": 3}}}));
    let screwed = spawn(app, "rod_7", [-0.045, y], 2);
    make(app, json!({"kind": "screw", "a": screwed, "b": chassis, "at": [-0.04, y]}));
    let bolted = spawn(app, "rod_7", [0.0, y], 0);
    make(app, json!({"kind": "bolt", "a": chassis, "b": bolted, "at": [0.0, y]}));
    let wheel = spawn(app, "wheel", [0.04, y], 2);
    let hinge = make(app, json!({"kind": "hinge", "a": wheel, "at": [0.04, y], "motor": true, "speed": 1.0}));
    let slid = spawn(app, "block", [-HALF - 0.0125, y], 1);
    make(
        app,
        json!({"kind": "slide", "a": slid, "b": chassis, "at": [-HALF - 0.0125, y], "axis": [0.0, 1.0], "travel": [-0.01, 0.01], "spring": {"stiffness": 3.0, "damping": 0.1}}),
    );
    let sprung = spawn(app, "block", [-HALF - 0.0125 - 0.03, y], 1);
    make(app, json!({"kind": "spring", "a": sprung, "b": slid, "at": [-HALF - 0.0425, y], "at_b": [-HALF - 0.0125, y], "stiffness": 2.0}));
    let top = spawn(app, "block", [0.0, y + 0.0055 + 0.0125], 1);
    make(app, json!({"kind": "weld", "a": chassis, "b": top, "at": [0.0, y + 0.0058]}));
    make(app, json!({"kind": "slide", "a": top, "at": [0.0, y + 0.018], "axis": [1.0, 0.0], "travel": [-0.01, 0.01]}));
    let post = post_at(app, [HALF + 0.025 + 0.0105, y]);
    let to_post = make(app, json!({"kind": "weld", "a": wb, "b": post, "at": [HALF + 0.0255, y]}));
    let rope = ent(&call(app, "build.spawn", json!({"kind": "rope", "pos": [0.0, y - 0.05], "layer": 1}))["entity"]);
    let segs = ents(&call(app, "machine.info", json!({"entity": rope}))["bodies"]);
    let first = *segs.iter().min_by(|a, b| pos(app, **a)[0].total_cmp(&pos(app, **b)[0])).unwrap();
    let hang = spawn(app, "block", [pos(app, first)[0] - 0.0125 - 0.0045, pos(app, first)[1]], 1);
    make(app, json!({"kind": "weld", "a": hang, "b": first, "at": [pos(app, first)[0] - 0.0043, pos(app, first)[1]]}));
    let rod = spawn_turned(app, "rod_7", [pos(app, hang)[0], (pos(app, hang)[1] + y) * 0.5], 0, std::f32::consts::FRAC_PI_2);
    make(app, json!({"kind": "screw", "a": hang, "b": rod, "at": [pos(app, hang)[0], pos(app, hang)[1]]}));
    make(app, json!({"kind": "screw", "a": slid, "b": rod, "at": [pos(app, rod)[0], y]}));
    call(app, "machine.root", json!({"entity": chassis, "name": "everything", "kind": "test", "listen": ["impact"]}));
    call(
        app,
        "machine.script",
        json!({"entity": chassis, "src": "rvs:/scripts/ear.lua", "name": "ear", "vars": {"note": "plain", "n": 3, "list": [1, 2]}}),
    );
    call(app, "machine.script", json!({"entity": chassis, "src": "core:/scripts/machine_impacts.lua", "listen": ["contact"]}));
    call(
        app,
        "entity.set",
        json!({"entity": chassis, "components": {"effect.Stream": {"effect": "impact_metal", "on": false, "rate": 2.0}}}),
    );
    step(app, 1);
    let info = call(app, "machine.info", json!({"entity": chassis}));
    let root = ent(&info["root"]);
    let mut list: Vec<Entity> = ents(&info["bodies"]);
    let pivot_body = ent(&info["pivot"]["body"]);
    list.retain(|b| *b != pivot_body);
    list.insert(0, pivot_body);
    list.extend(ents(&info["connectors"]));
    list.push(root);
    list.extend(ents(&info["scripts"]));
    // The joints that lock parts on pins, and the points of the board the connectors hold to.
    let mut more = Vec::new();
    for c in &list {
        if let Some(a) = app.world.get::<Anchor>(*c)
            && let Some(l) = a.lock
        {
            more.push(l.joint);
        }
        if let Some(j) = app.world.get::<Joint>(*c) {
            more.extend([j.a, j.b].into_iter().filter(|b| gravivarg::build::is_board_point(&app.world, *b)));
        }
    }
    for m in more {
        if !list.contains(&m) {
            list.push(m);
        }
    }
    assert!(list.contains(&hinge) && list.contains(&to_post), "{info}");
    let kinds: Vec<String> = list
        .iter()
        .filter_map(|c| app.world.get::<Fastener>(*c).map(|f| format!("{:?}", f.kind)))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    eprintln!("capture: {} entities, fasteners {kinds:?}", list.len());
    let origin = tf(app, pivot_body);
    let at = |dx: f32, dy: f32| Placement { pos: [origin.pos[0] + dx, origin.pos[1] + dy], rot: origin.rot };
    let (value, report) = capture_entities(app, &list, &CaptureOptions { origin: at(0.0, 0.0), exclude: vec![] }).unwrap();
    let dropped: Vec<String> = report.dropped.iter().map(|d| format!("{} {} {} {:?}", d.entity, d.component, d.id, d.dropped)).collect();
    eprintln!("capture dropped: {dropped:?}");
    assert!(!report.dropped.is_empty() && report.dropped.iter().all(|d| d.id == post.to_string()), "only the post is outside: {dropped:?}");
    let mut raw = Vec::new();
    for ent in &value.entities {
        ids_in(app, &Value::Object(ent.components.clone()), &mut raw);
    }
    assert!(raw.is_empty(), "raw ids of the world kept in the capture: {raw:?}");
    let spawned = |app: &mut App, p: Placement| -> Vec<Entity> {
        spawn_resolved(app, &value, Some(p), None).unwrap().entities.iter().map(|s| s.entity).collect()
    };
    let (p1, p2) = (at(0.0, 1.5), at(0.0, -1.5));
    let c1 = spawned(app, p1);
    let c2 = spawned(app, p2);
    let mut bad = Vec::new();
    for (c, p) in [(&c1, p1), (&c2, p2)] {
        let (again, r) = capture_entities(app, c, &CaptureOptions { origin: p, exclude: vec![] }).unwrap();
        if !r.dropped.is_empty() {
            bad.push(format!("a copy refers outside itself: {:?}", r.dropped));
        }
        for (i, (a, b)) in value.entities.iter().zip(&again.entities).enumerate() {
            let names: std::collections::BTreeSet<&String> = a.components.keys().chain(b.components.keys()).collect();
            for n in names {
                let (x, y) = (a.components.get(n), b.components.get(n));
                let same = if n == "core.Transform2D" {
                    let near = |v: Option<&Value>, k: usize| v.map_or(f32::NAN, |v| if k < 2 { f(&v["pos"][k]) } else { f(&v["rot"]) });
                    (0..3).all(|k| (near(x, k) - near(y, k)).abs() <= 1e-5)
                } else {
                    x == y
                };
                if !same {
                    bad.push(format!("entities[{i}] {n}: {x:?} became {y:?}"));
                }
            }
        }
        let own: std::collections::BTreeSet<Entity> = c.iter().copied().collect();
        for e in c {
            for n in app.world.components_of(*e) {
                let v = app.world.get_json(*e, n).unwrap();
                let mut ids = Vec::new();
                ids_in(app, &v, &mut ids);
                for id in ids.into_iter().filter(|id| !own.contains(id)) {
                    bad.push(format!("{e} {n} of a copy names {id}, which is not of that copy"));
                }
            }
        }
    }
    step(app, 3);
    assert_eq!(app.last_panic, None);
    all_finite(app);
    for c in [&c1, &c2] {
        let i = call(app, "machine.info", json!({"entity": c[0]}));
        let mut parts = ents(&i["bodies"]);
        parts.extend(ents(&i["scripts"]));
        parts.push(ent(&i["root"]));
        if !parts.iter().all(|x| c.contains(x)) {
            bad.push(format!("a copy's machine is not of that copy: {i}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------------------------ preload

/// A copy of a loaded chain carries its load from its first tick (the preload is the
/// poses): an image taken right after `machine.copy`, restored, gives the uninterrupted run's
/// hashes and loads for 120 ticks, and neither run breaks a weld of the copy, whose limits are
/// a tenth over each link's static load.
#[test]
fn a_copy_of_a_loaded_chain_comes_back_loaded_after_a_restore() {
    let rig = Rig::Workshop;
    let mut e = engine(rig);
    let app = &mut e.app;
    let c = chain(app, 16, None, 3.0);
    settle(app, rig, &c);
    let r = call(app, "machine.copy", json!({"entity": c.bodies[0], "by": [0.1, 0.0]}));
    let map: Vec<(Entity, Entity)> = r["map"].as_array().unwrap().iter().map(|p| (ent(&p[0]), ent(&p[1]))).collect();
    let welds: Vec<Entity> = c.welds.iter().map(|w| map.iter().find(|(o, _)| o == w).unwrap().1).collect();
    for (i, w) in welds.iter().enumerate() {
        call(app, "joint.set", json!({"joint": w, "stress": {"break_force": 1.1 * c.below[i] * rig.g()}}));
    }
    let image = app.snapshot().unwrap();
    let run = |app: &mut App| -> (Vec<String>, f32, usize) {
        let (mut hashes, mut off) = (Vec::new(), 0.0f32);
        for _ in 0..120 {
            step(app, 1);
            hashes.push(app.state_hash_hex());
            for (i, w) in welds.iter().enumerate() {
                if alive(app, *w) {
                    let (force, _, now) = load(app, *w);
                    if now {
                        off = off.max((force / (c.below[i] * rig.g()) - 1.0).abs());
                    }
                }
            }
        }
        (hashes, off, welds.iter().filter(|w| !alive(app, **w)).count())
    };
    let first = run(app);
    app.restore(&image).unwrap();
    let again = run(app);
    eprintln!("preload: off {:.4} % / {:.4} %, broken {} / {}", first.1 * 100.0, again.1 * 100.0, first.2, again.2);
    assert_eq!((first.2, again.2), (0, 0), "welds of the copy broke");
    assert!(first.1 < 0.02 && again.1 < 0.02, "off its static load: {} / {}", first.1, again.1);
    assert_eq!(first.0, again.0, "restored right after the copy");
}

// ------------------------------------------------------------------------------------ old worlds, cost

/// The machine plugin switched off: its two components registered (other plugins read their
/// stores), no systems, no relay, no methods.
struct MachinesOff;
impl gv_core::Plugin for MachinesOff {
    fn name(&self) -> &'static str {
        "machine"
    }
    fn build(&self, app: &mut App) {
        app.world.register::<Machine>("off").register::<Member>("off");
    }
}

/// A paused nogpu engine like the game's (the workshop scene, or `scene`), with or without the
/// machine plugin.
fn game(scene: Option<&str>, machines: bool) -> Engine {
    use gravivarg::*;
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=error", &format!("--packages={}", packages().display())]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend(scene.map(|s| format!("--scene={s}")));
    let mut cfg = gv_engine::EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| {
        if machines {
            add_plugins_for(app, "test", boots.as_deref());
        } else {
            let marker = boots.as_deref().is_none_or(|s| s == SHOWCASE_SCENE);
            let scene = match boots.as_deref() {
                Some("none") => None,
                Some(s) => Some(s.to_string()),
                None => Some(SHOWCASE_SCENE.to_string()),
            };
            app.add_plugin(sandbox::SandboxPlugin { mode: "test", marker })
                .add_plugin(body::BodyPlugin)
                .add_plugin(effect::EffectPlugin)
                .add_plugin(build::BuildPlugin)
                .add_plugin(joint::JointPlugin)
                .add_plugin(MachinesOff)
                .add_plugin(hand::HandPlugin)
                // The workshop's kit holds tools since stage 7: their components are the tool
                // plugin's.
                .add_plugin(tool::ToolPlugin)
                .add_plugin(editor::EditorPlugin)
                .add_plugin(project::ProjectPlugin { scene });
        }
    });
    for i in 0..500 {
        assert_eq!(e.frame(DT), gv_engine::Step::Continue);
        let ready = scene == Some("none") || !e.app.world.find_by_name("bench").is_empty();
        if i > 2 && ready && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    e
}

/// The rover on the marble pile (tests/perf.rs `rover_scene`).
fn rover(machines: bool) -> Engine {
    let mut e = game(None, machines);
    let app = &mut e.app;
    step(app, 90);
    for row in 0..3 {
        for i in 0..29 - (row % 2) {
            let at = [-0.238 + 0.0165 * i as f32 + (row % 2) as f32 * 0.00825, 0.012 + 0.02 * row as f32];
            spawn(app, "marble", at, 3);
        }
    }
    step(app, 150);
    let at = [-0.12, 0.085];
    spawn(app, "rod_11", at, 2);
    let mut pins = Vec::new();
    for dx in [-0.05, 0.05] {
        let axle = [at[0] + dx, at[1]];
        let item = spawn(app, "motor", axle, 3);
        let wheel = spawn(app, "wheel", axle, 4);
        let pin = ent(&call(app, "build.use", json!({"item": item}))["entity"]);
        assert_eq!(call(app, "build.snap", json!({"entity": wheel, "delta": -1}))["locked"], json!([pin]));
        pins.push(pin);
    }
    step(app, 60);
    for pin in pins {
        call(app, "build.motor", json!({"anchor": pin, "on": true, "speed": -5.0, "max_torque": 0.02}));
    }
    step(app, 1);
    e
}

/// 85 ropes on a floor: the part limit (tests/perf.rs `rope_scene`).
fn ropes(machines: bool) -> Engine {
    let mut e = game(Some("none"), machines);
    let app = &mut e.app;
    apply_rig(app, Rig::Workshop);
    floor(app, -0.5, 0.5, 0.0);
    for i in 0..85 {
        let (col, layer, row) = (i % 7, (i / 7) % 8, i / 56);
        let at = [-0.36 + 0.12 * col as f32, 0.01 + 0.012 * row as f32];
        call(app, "build.spawn", json!({"kind": "rope", "pos": at, "layer": layer}));
    }
    step(app, 1);
    e
}

/// (tick mean ms, machine.track + machine.follow mean ms, the hash every 20th tick)
fn timed(e: &mut Engine, ticks: u64) -> (f64, f64, Vec<String>) {
    let app = &mut e.app;
    app.perf.reset();
    let mut hashes = Vec::new();
    for t in 1..=ticks {
        step(app, 1);
        if t % 20 == 0 {
            hashes.push(app.state_hash_hex());
        }
    }
    let n = app.perf.tick.count as f64;
    let own = ["machine.track", "machine.follow"].iter().map(|s| app.perf.systems.get(*s).map_or(0.0, |p| p.total_ms)).sum::<f64>();
    (app.perf.tick.total_ms / n, own / n, hashes)
}

/// The worlds of before stage 5 (the rover on the marble pile, the part limit in
/// ropes: no machine component, the scenes unchanged since c3a7f5f but for the workshop's tool
/// shelf and kit of stage 7, which hold no machine either) run with the same hashes
/// with the machine plugin and without it, and an image taken without it, restored into an
/// engine with it, runs on with the same hashes. What the plugin costs a tick there, by the
/// per-system clock: `machine.track` + `machine.follow` within the 0.03 ms machine.md states
/// for a world without machines, and the whole tick against the plugin switched off (printed).
#[test]
fn old_worlds_run_the_same_with_the_machine_plugin_and_cost_it_nothing() {
    let mut lines = Vec::new();
    type Scene = (&'static str, fn(bool) -> Engine, u64);
    let scenes: [Scene; 2] = [("rover", rover, 120), ("ropes", ropes, 40)];
    for (name, make_scene, ticks) in scenes {
        let mut best = [(f64::MAX, f64::MAX); 2];
        let mut hashes: [Vec<String>; 2] = Default::default();
        for _ in 0..2 {
            for (k, on) in [false, true].into_iter().enumerate() {
                let mut e = make_scene(on);
                let (tick, own, h) = timed(&mut e, ticks);
                best[k] = (best[k].0.min(tick), best[k].1.min(own));
                hashes[k] = h;
            }
        }
        assert_eq!(hashes[0], hashes[1], "{name}: the same run with and without the machine plugin");
        // An image of the world without the plugin, opened with it.
        let mut off = make_scene(false);
        let image = off.app.snapshot().unwrap();
        let mut on = make_scene(true);
        on.app.restore(&image).unwrap();
        for _ in 0..30 {
            step(&mut off.app, 1);
            step(&mut on.app, 1);
            assert_eq!(on.app.state_hash_hex(), off.app.state_hash_hex(), "{name}: an image without machines, restored with the plugin");
        }
        lines.push(format!(
            "{name}: tick {:.3} ms without the plugin, {:.3} ms with it ({:+.1} %); machine.track + follow {:.5} ms",
            best[0].0,
            best[1].0,
            100.0 * (best[1].0 / best[0].0 - 1.0),
            best[1].1
        ));
        assert!(best[1].1 <= 0.03, "{name}: machine.track + follow {:.4} ms a tick in a world without machines", best[1].1);
    }
    eprintln!("cost old worlds:\n  {}", lines.join("\n  "));
}

/// 1 024 blocks welded in one chain, in rows that turn back (tests/machine.rs `chain_1024`),
/// without gravity, from `x0`.
fn chain_of(app: &mut App, n: usize, x0: f32, y0: f32) -> Vec<Entity> {
    const ROW: usize = 250;
    let at = |i: usize| -> [f32; 2] {
        let (row, col) = (i / ROW, i % ROW);
        let col = if row % 2 == 0 { col } else { ROW - 1 - col };
        [x0 + W * col as f32, y0 + W * row as f32]
    };
    let blocks: Vec<Entity> = (0..n).map(|i| spawn(app, "block", at(i), 1)).collect();
    for i in 1..blocks.len() {
        let (p, q) = (at(i - 1), at(i));
        make(app, json!({"kind": "weld", "a": blocks[i - 1], "b": blocks[i], "at": [(p[0] + q[0]) * 0.5, (p[1] + q[1]) * 0.5]}));
    }
    blocks
}

fn time_call(app: &mut App, m: &str, p: Value) -> (f64, Result<Value, gv_core::ApiError>) {
    let t = gv_core::perf::now();
    let r = app.call(m, p);
    ((gv_core::perf::now() - t) * 1000.0, r)
}

/// The tick after an edit, by the per-system clock: (the five machine systems, the whole tick).
fn tick_after(app: &mut App) -> (f64, f64) {
    app.perf.reset();
    step(app, 1);
    let five = ["machine.track", "machine.follow", "build.prepare", "joint.stress", "script.signals"]
        .iter()
        .map(|s| app.perf.systems.get(*s).map_or(0.0, |p| p.total_ms))
        .sum::<f64>();
    (five, app.perf.tick.total_ms)
}

/// A machine of 1 024 welded blocks: `machine.move` (a turn, the room checked with shapes)
/// and the tick after it; `machine.copy` of it (refused: the workshop holds 1 024 parts) and of
/// one of 512 (to the limit) and the tick after it; against machine.md's 500-block numbers
/// (move 18.7 / 29.4 ms, copy 68.7 / 96.4 ms a call, test profile, native / wasm) and the bound
/// its test holds (1.5 s a call). The machine plugin's systems at rest after: 0.15 ms.
#[test]
fn what_a_machine_of_1024_bodies_costs_to_move_and_copy() {
    let mut e = space();
    let app = &mut e.app;
    let big = chain_of(app, 1024, -7.5, 0.5);
    root_of(app, big[0]);
    step(app, 2);
    let (mv, r) = time_call(app, "machine.move", json!({"entity": big[0], "by": [0.0, 0.3], "turn": 0.01}));
    let r = r.unwrap_or_else(|e| panic!("move: {e}"));
    assert_eq!(r["moved"].as_array().map(Vec::len), Some(1024), "{:.200}", r.to_string());
    let mv_tick = tick_after(app);
    let (cp_refused, r) = time_call(app, "machine.copy", json!({"entity": big[0], "by": [0.0, 1.0]}));
    let err = r.expect_err("a copy past 1 024 parts");
    assert_eq!(err.code, codes::BAD_STATE, "{err}");
    let mut e2 = space();
    let app2 = &mut e2.app;
    let half = chain_of(app2, 512, -7.5, 0.5);
    root_of(app2, half[0]);
    step(app2, 2);
    let (cp, r) = time_call(app2, "machine.copy", json!({"entity": half[0], "by": [0.0, 1.0]}));
    let r = r.unwrap_or_else(|e| panic!("copy: {e}"));
    assert_eq!(r["bodies"].as_array().map(Vec::len), Some(512));
    let cp_tick = tick_after(app2);
    step(app2, 5);
    app2.perf.reset();
    step(app2, 60);
    let rest =
        ["machine.track", "machine.follow"].iter().map(|s| app2.perf.systems.get(*s).map_or(0.0, |p| p.total_ms)).sum::<f64>() / 60.0;
    eprintln!(
        "cost 1024: machine.move {mv:.1} ms, the tick after {:.2} / {:.2} ms; machine.copy of 1024 refused in {cp_refused:.2} ms; copy of 512 {cp:.1} ms, the tick after {:.2} / {:.2} ms; at rest track+follow {rest:.4} ms",
        mv_tick.0, mv_tick.1, cp_tick.0, cp_tick.1
    );
    assert!(mv < 1500.0 && cp < 1500.0, "a call over machine.md's bound of 1.5 s");
    assert!(cp_refused < 50.0, "a refused copy costs {cp_refused} ms");
    assert!(rest < 0.15, "at rest: {rest} ms");
}

/// The relay: one machine of 10 blocks with 50 script entities listening for impacts
/// (`ear.lua`, which counts by name), dropped 3 cm onto a floor: what `script.signals` costs
/// over the 60 ticks of the fall and the bounces, against the same machine with one script and
/// with none, by the per-system clock; every script hears every impact of every member.
#[test]
fn what_the_relay_costs_with_fifty_scripts_hearing_impacts() {
    let pkg = session_package("relay");
    let mut out = Vec::new();
    for scripts in [0usize, 1, 50] {
        let mut e = engine_over(Rig::Workshop, &[&pkg]);
        let app = &mut e.app;
        floor(app, -1.0, 1.0, 0.0);
        let (b, _) = row(app, 10, [0.0, 0.05], 1);
        let r = root_of(app, b[0]);
        let mut ears = Vec::new();
        for k in 0..scripts {
            let s = call(
                app,
                "machine.script",
                json!({"entity": r, "src": "rvs:/scripts/ear.lua", "name": format!("ear{k}"), "listen": ["impact"]}),
            );
            ears.push(ent(&s["script"]));
        }
        if scripts == 0 {
            call(app, "entity.patch", json!({"entity": r, "component": "machine.Machine", "pointer": "/listen", "value": ["impact"]}));
        }
        step(app, 1);
        app.perf.reset();
        step(app, 60);
        let sig = app.perf.systems.get("script.signals").map_or(0.0, |p| p.total_ms);
        let tick = app.perf.tick.total_ms;
        let heard: Vec<i64> =
            ears.iter().map(|s| component(app, *s, "script.Script")["vars"]["heard"]["impact"].as_i64().unwrap_or(0)).collect();
        out.push(format!(
            "{scripts} scripts: script.signals {:.3} ms over 60 ticks ({:.4} a tick), the tick {:.3} ms; impacts heard {:?}",
            sig,
            sig / 60.0,
            tick / 60.0,
            heard.iter().take(3).collect::<Vec<_>>()
        ));
        assert!(
            heard.windows(2).all(|w| w[0] == w[1]) && heard.first().is_none_or(|h| *h > 0),
            "every script hears every impact: {heard:?}"
        );
    }
    eprintln!("cost relay:\n  {}", out.join("\n  "));
}

/// `machine.move {slide: true}` (the editor's drag of a machine: `editor::way`) of a
/// machine of n welded blocks by 0.3 m, timed around the call: n = 256 and n = 1 024. Each of
/// its bodies is checked at each of the way's samples against the bodies near it (a grid of
/// boxes built once a call, the machine's own left out: `editor::Near`), so it costs what it
/// moves: 24 and 126 ms when this was written (test profile; 5.3 times for 4 times the bodies).
/// It was 0.32 s and 4.9 s, 15 times, while every check walked every body and every joint of
/// the world. Asserted: under 8 times for 4 times the bodies (linear is 4, square 16), and the
/// 1.5 s a call machine.md states as the bound for a whole-machine edit.
#[test]
fn a_sliding_move_of_a_machine_costs_what_it_moves() {
    let mut ms = Vec::new();
    for n in [256usize, 1024] {
        let mut e = space();
        let app = &mut e.app;
        let big = chain_of(app, n, -7.5, 0.5);
        root_of(app, big[0]);
        step(app, 2);
        let (t, r) = time_call(app, "machine.move", json!({"entity": big[0], "by": [0.0, 0.3], "slide": true}));
        let r = r.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(r["fraction"], json!(1.0), "nothing in the way");
        ms.push(t);
    }
    eprintln!("slide: 256 blocks {:.1} ms, 1024 blocks {:.1} ms ({:.1} x)", ms[0], ms[1], ms[1] / ms[0]);
    assert!(
        ms[1] < 8.0 * ms[0] && ms[1] < 1500.0,
        "a sliding move of 1 024 bodies: {:.0} ms, {:.1} times the 256 one",
        ms[1],
        ms[1] / ms[0]
    );
}
