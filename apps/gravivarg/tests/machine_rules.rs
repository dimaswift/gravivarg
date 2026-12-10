//! Machines against the project's rules and what an agent meets (ADR 0009 stage 5, its
//! review): a save into a bundle, refusals that name the right things and say the right way,
//! schemas that say what a method takes, the engine crates' layering, one code path for a
//! copy, a duplicate and a saved kind, roles kept by a saved kind, why a part left, hostile
//! layers and pivots. Natively and as wasm under node (`cargo wtest -p gravivarg --test
//! machine_rules`).
use gv_core::{App, Entity, Value, codes, json};
use gv_engine::Engine;
use std::f32::consts::FRAC_PI_2;
use std::path::{Path, PathBuf};

mod stress;
use stress::*;

/// A paused engine with the workshop's settings and no gravity (as tests/machine_whole.rs).
fn space() -> Engine {
    let mut e = engine_over(Rig::Workshop, &[]);
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

/// The cart of tests/machine_whole.rs: a chassis, two wheels on axles, a mast welded on top,
/// rooted with the chassis as pivot. Its bodies, sorted, and its root.
fn cart(app: &mut App, at: [f32; 2], layer: i32) -> (Vec<Entity>, Entity) {
    let chassis = spawn(app, "rod_11", at, layer);
    let wheels = [spawn(app, "wheel", [at[0] - 0.04, at[1]], layer + 1), spawn(app, "wheel", [at[0] + 0.04, at[1]], layer + 1)];
    for w in wheels {
        call(app, "build.axle", json!({"at": pos(app, w)}));
    }
    let mast = spawn_turned(app, "rod_7", [at[0], at[1] + 0.0055 + 0.0355 + 0.001], layer, FRAC_PI_2);
    make(app, json!({"kind": "weld", "a": chassis, "b": mast, "at": [at[0], at[1] + 0.006]}));
    let root = ent(&call(app, "machine.root", json!({"entity": chassis, "name": "cart", "pivot": chassis}))["root"]);
    let mut bodies = vec![chassis, wheels[0], wheels[1], mast];
    bodies.sort();
    (bodies, root)
}

/// `machine.save`'s result says `kind`: "build.spawn {kind} makes it". A bundle adds no kinds to
/// the catalog (agent-friction #138), so a save into a draft bundle (the only place the browser
/// can write to) is refused with a hint to `dry_run` or a folder package, rather than answering
/// `written: true` for a kind `build.spawn` could never make; `dry_run` into it still returns
/// the file.
#[test]
fn a_machine_save_into_a_draft_bundle_is_refused_and_dry_run_gives_the_file() {
    let mut e = space();
    let app = &mut e.app;
    let (bodies, _root) = cart(app, [0.0, 0.1], 1);
    step(app, 1);
    call(app, "bundle.new", json!({"id": "rrbundle", "dependencies": {"core": ">=0.1"}}));
    // Refused, nothing changed (`refused` checks the state hash).
    let err = refused(app, "machine.save", json!({"entity": bodies[0], "name": "rrcart", "package": "rrbundle"}), codes::BAD_STATE);
    let hint = err.hint_text().unwrap_or_default().to_string();
    assert!(hint.contains("dry_run") && hint.contains("folder"), "a refusal says what to do instead: {err:?}");
    let dry = call(app, "machine.save", json!({"entity": bodies[0], "name": "rrcart", "package": "rrbundle", "dry_run": true}));
    assert_eq!(dry["written"], json!(false), "{dry}");
    assert!(dry["file"]["entities"].as_array().is_some_and(|e| e.len() > 4), "dry_run returns the file: {dry}");
    let spawned = app.call("build.spawn", json!({"kind": "rrcart", "pos": [0.3, 0.3], "layer": 2}));
    assert!(spawned.is_err(), "nothing was saved, so there is no such kind");
}

/// machine.md: a move is refused "naming what is in the way (`data.blocked_by`)"; a move out of
/// the workshop is refused as params and names the machine's parts that would leave in
/// `data.outside`, never as what is in its way.
#[test]
fn a_move_out_of_the_workshop_names_nothing_of_its_own_in_the_way() {
    let mut e = space();
    let app = &mut e.app;
    let (bodies, root) = cart(app, [0.0, 0.1], 1);
    step(app, 1);
    let err = refused(app, "machine.move", json!({"entity": root, "to": [99.0, 0.0]}), codes::INVALID_PARAMS);
    assert!(err.data.get("blocked_by").is_none(), "nothing is in its way: {err:?}");
    let outside: Vec<Entity> =
        serde_json::from_value(err.data["outside"].clone()).unwrap_or_else(|e| panic!("data.outside: {e} in {err:?}"));
    assert_eq!(outside, bodies, "every body of the cart would leave the workshop: {err:?}");
}

/// The params schema `rpc.discover` gives is what the method takes: a value the schema allows
/// is not refused as params (`machine.list`'s `limit` is 1..=2048 in its schema, as in the
/// method).
#[test]
fn machine_list_takes_every_limit_its_schema_allows() {
    let mut e = space();
    let app = &mut e.app;
    let d = call(app, "rpc.discover", json!({"method": "machine.list"}));
    let limit = &d["methods"][0]["params"]["properties"]["limit"];
    let min = limit["minimum"].as_i64().expect("limit has a minimum");
    let r = app.call("machine.list", json!({"limit": min}));
    assert!(r.is_ok(), "the schema says limit >= {min} ({limit}); limit {min} is refused: {:?}", r.err().map(|e| e.message));
}

/// ADR 0009 principle 9 and ARCHITECTURE.md §3: the engine crates the stage touched learned
/// primitives only, with no word of the game's machines, parts or workshop systems, not in
/// their doc comments either (they would go stale when the game changes).
#[test]
fn the_engine_crates_of_the_stage_name_no_game_system() {
    const WORDS: [&str; 6] = ["build.follow", "joint.stress", "joint.Stress", "gravivarg's", "member_added", "machine's root"];
    let crates = PathBuf::from(format!("{}/../../crates", env!("CARGO_MANIFEST_DIR")));
    let mut hits = Vec::new();
    for c in ["gv_physics", "gv_script", "gv_assets"] {
        scan(&crates.join(c).join("src"), &WORDS, &mut hits);
    }
    assert!(hits.is_empty(), "engine crates name game systems:\n{}", hits.join("\n"));
}

/// The engine crates the stage touched learned primitives each with its own tests and docs:
/// the public gv_physics primitives stage 5 added (`sync_written`, `agreement`, `Moves`,
/// `copy_blockers_at`) are named by a test of gv_physics (`cargo test -p gv_physics`, natively
/// and in wasm) and by docs/systems/physics.md.
#[test]
fn the_physics_primitives_of_the_stage_are_tested_and_documented_in_gv_physics() {
    const NAMES: [&str; 4] = ["sync_written", "agreement", "Moves", "copy_blockers_at"];
    let root = PathBuf::from(format!("{}/../..", env!("CARGO_MANIFEST_DIR")));
    let mut tests = String::new();
    let dir = root.join("crates/gv_physics/tests");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|d| d.unwrap().path()).collect();
    files.sort();
    for p in files.iter().filter(|p| p.extension().is_some_and(|x| x == "rs")) {
        tests.push_str(&std::fs::read_to_string(p).unwrap());
    }
    let untested: Vec<&str> = NAMES.iter().copied().filter(|n| !tests.contains(n)).collect();
    let doc = std::fs::read_to_string(root.join("docs/systems/physics.md")).unwrap();
    let undocumented: Vec<&str> = NAMES.iter().copied().filter(|n| !doc.contains(n)).collect();
    assert!(
        untested.is_empty() && undocumented.is_empty(),
        "gv_physics primitives of stage 5 named by no test in crates/gv_physics/tests: {untested:?}; \
         not in docs/systems/physics.md: {undocumented:?}"
    );
}

fn scan(dir: &Path, words: &[&str], hits: &mut Vec<String>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{dir:?}: {e}")).map(|d| d.unwrap().path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            scan(&p, words, hits);
        } else if p.extension().is_some_and(|x| x == "rs") {
            let text = std::fs::read_to_string(&p).unwrap();
            for (i, line) in text.lines().enumerate() {
                if let Some(w) = words.iter().find(|w| line.contains(**w)) {
                    hits.push(format!("{}:{}: '{w}': {}", p.display(), i + 1, line.trim()));
                }
            }
        }
    }
}

/// Every entity of a machine (bodies, connectors, the joints that hold parts on pins, root,
/// scripts), each component of it as JSON with ids as "E" and the pose relative to `pivot`:
/// sorted, so that two machines made the same way give the same list.
fn dump(app: &mut App, root: Entity) -> Vec<String> {
    let info = call(app, "machine.info", json!({"entity": root}));
    let pivot = pos(app, ent(&info["pivot"]["body"]));
    let mut list: Vec<Entity> = ["bodies", "connectors", "scripts"]
        .iter()
        .flat_map(|k| info[*k].as_array().unwrap().iter().map(ent).collect::<Vec<_>>())
        .chain([root])
        .collect();
    let locks: Vec<Entity> =
        list.iter().filter_map(|e| app.world.get::<gravivarg::build::Anchor>(*e).and_then(|a| a.lock.map(|l| l.joint))).collect();
    list.extend(locks);
    let mut out = Vec::new();
    for e in list {
        let comps = call(app, "entity.get", json!({"entity": e}))["components"].clone();
        let mut m = comps.as_object().unwrap().clone();
        if let Some(t) = m.get_mut("core.Transform2D") {
            let p = [t["pos"][0].as_f64().unwrap() as f32 - pivot[0], t["pos"][1].as_f64().unwrap() as f32 - pivot[1]];
            *t = json!({"pos": [(p[0] * 1e4).round() / 1e4, (p[1] * 1e4).round() / 1e4], "rot": (t["rot"].as_f64().unwrap() * 1e4).round() / 1e4});
        }
        let mut v = Value::Object(m);
        ids_as_e(&mut v);
        for (name, c) in v.as_object().unwrap() {
            out.push(format!("{name} {c}"));
        }
    }
    out.sort();
    out
}

/// Every entity id in `v` written "E".
fn ids_as_e(v: &mut Value) {
    match v {
        Value::String(s) => {
            let mut it = s.splitn(2, 'v');
            if let (Some(a), Some(b)) = (it.next(), it.next())
                && !a.is_empty()
                && !b.is_empty()
                && a.bytes().all(|c| c.is_ascii_digit())
                && b.bytes().all(|c| c.is_ascii_digit())
            {
                *s = "E".into();
            }
        }
        Value::Array(a) => a.iter_mut().for_each(ids_as_e),
        Value::Object(o) => o.values_mut().for_each(ids_as_e),
        _ => {}
    }
}

fn diff(a: &[String], b: &[String]) -> (Vec<String>, Vec<String>) {
    let only_a = a.iter().filter(|x| !b.contains(x)).cloned().collect();
    let only_b = b.iter().filter(|x| !a.contains(x)).cloned().collect();
    (only_a, only_b)
}

/// One code path: `machine.copy`, the editor's duplicate of a machine (`whole::copy_whole`) and
/// `build.spawn` of the kind `machine.save` wrote make the same machine: the same components
/// with the same values (ids and the place aside) as the original, but the root's `kind` a
/// spawned kind names. Roles (`core.Name`) that several members share come back as they were
/// (two wheels "wheel", not "wheel_1" and "wheel_2"), and the root gets no name: scripts find
/// their parts by role with `machine.members {name}` on a spawned kind too.
#[test]
fn a_copy_a_duplicate_and_a_saved_kind_make_the_same_machine() {
    let dir = stress::tmp("machine_rules_one_path");
    stress::package(&dir, "rrpk", &[]);
    let mut e = engine_over(Rig::Workshop, &[&dir]);
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let app = &mut e.app;
    let (bodies, root) = cart(app, [0.0, 0.1], 1);
    call(
        app,
        "machine.script",
        json!({"entity": root, "src": "core:/scripts/machine_impacts.lua", "vars": {"k": 2}, "listen": ["impact"]}),
    );
    step(app, 1);
    call(app, "machine.save", json!({"entity": root, "name": "rrpath", "package": "rrpk"}));
    let spawned = ent(&call(app, "build.spawn", json!({"kind": "rrpath", "pos": [0.3, 0.1], "layer": 1}))["root"]);
    let copied = ent(&call(app, "machine.copy", json!({"entity": root, "at": [-0.3, 0.1]}))["root"]);
    call(app, "editor.select", json!({"entity": bodies[0], "machine": true}));
    let dup = call(app, "editor.duplicate", json!({"entity": bodies[0]}));
    let duplicated = ent(&dup["root"]);
    step(app, 1);
    // What a spawned kind is meant to differ in: the root says its kind.
    call(app, "machine.name", json!({"entity": root, "kind": "rrpath"}));
    for r in [copied, duplicated] {
        call(app, "machine.name", json!({"entity": r, "kind": "rrpath"}));
    }
    let original = dump(app, root);
    let mut report = Vec::new();
    for (what, r) in [("machine.copy", copied), ("editor.duplicate", duplicated), ("build.spawn of the saved kind", spawned)] {
        let d = dump(app, r);
        let (lost, new) = diff(&original, &d);
        if !lost.is_empty() || !new.is_empty() {
            report.push(format!(
                "{what}:\n  only the original has:\n    {}\n  only the {what} has:\n    {}",
                lost.join("\n    "),
                new.join("\n    ")
            ));
        }
    }
    let wheels = |app: &mut App, r: Entity| call(app, "machine.members", json!({"entity": r, "name": "wheel"}))["count"].clone();
    let found = [wheels(app, root), wheels(app, copied), wheels(app, duplicated), wheels(app, spawned)];
    assert!(
        report.is_empty(),
        "machine.members {{name: \"wheel\"}} finds {found:?} on the original, the copy, the duplicate and the spawned kind\n{}",
        report.join("\n")
    );
}

/// machine.md, "Scripts": a script finds "its parts by role" with `machine.members {name}`;
/// core:/scripts/machine_toggle.lua does. A machine with a button and two lamps saved as a kind
/// and spawned from the catalog works as the original does: its two lamps are both "lamp" (the
/// file names them apart and keeps the role in their `core.Name`), and a press dims them.
#[test]
fn a_saved_toggle_machine_spawned_from_the_catalog_works_its_lamps() {
    let dir = stress::tmp("machine_rules_toggle_kind");
    stress::package(&dir, "rrpk", &[]);
    let mut e = engine_over(Rig::Workshop, &[&dir]);
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let app = &mut e.app;
    const W: f32 = 0.03;
    let blocks: Vec<Entity> = (0..4).map(|i| spawn(app, "block", [W * i as f32, 0.1], 1)).collect();
    for i in 1..4 {
        let (p, q) = (pos(app, blocks[i - 1]), pos(app, blocks[i]));
        make(app, json!({"kind": "weld", "a": blocks[i - 1], "b": blocks[i], "at": [(p[0] + q[0]) * 0.5, (p[1] + q[1]) * 0.5]}));
    }
    for (b, n) in [(blocks[1], "button"), (blocks[2], "lamp"), (blocks[3], "lamp")] {
        call(app, "entity.set", json!({"entity": b, "components": {"core.Name": n}}));
    }
    let vars = json!({"from": "button", "signal": "pressed", "lamp": "lamp"});
    let root =
        ent(&call(app, "machine.script", json!({"entity": blocks[0], "src": "core:/scripts/machine_toggle.lua", "vars": vars}))["root"]);
    step(app, 1);
    // (name, tint) of the members named "lamp" (the tint is f32: 0.2 reads 0.2000000030).
    let tints = |app: &mut App, r: Entity| -> Vec<(String, Vec<f64>)> {
        let lamps = call(app, "machine.members", json!({"entity": r, "name": "lamp"}))["members"].clone();
        let mut out = Vec::new();
        for m in lamps.as_array().unwrap() {
            let n = m["name"].as_str().unwrap_or("").to_string();
            let t = component(app, ent(&m["entity"]), "render.Visual")["tint"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap())
                .collect();
            out.push((n, t));
        }
        out
    };
    let near = |t: &[f64], want: [f64; 4]| t.len() == 4 && t.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-6);
    let press = |app: &mut App, r: Entity| {
        let b = call(app, "machine.members", json!({"entity": r, "name": "button"}))["members"][0]["entity"].clone();
        call(app, "script.signal", json!({"entity": b, "name": "pressed", "data": {}}));
    };
    press(app, root);
    let on = tints(app, root);
    assert!(on.iter().all(|t| near(&t.1, [1.0, 1.0, 0.5, 1.0])) && on.len() == 2, "the original's lamps light: {on:?}");
    call(app, "machine.save", json!({"entity": root, "name": "rrtoggle", "package": "rrpk"}));
    let spawned = ent(&call(app, "build.spawn", json!({"kind": "rrtoggle", "pos": [0.0, 0.3], "layer": 1}))["root"]);
    step(app, 1);
    // The spawned switch starts as the original was saved (on: true, its lamps lit, as the file
    // has their tint); a press turns it off and dims them.
    press(app, spawned);
    let lit = tints(app, spawned);
    let toggle = ent(&call(app, "machine.members", json!({"entity": spawned, "with": ["script.Script"]}))["members"][0]["entity"]);
    let vars = component(app, toggle, "script.Script")["vars"].clone();
    assert!(
        lit.len() == 2 && lit.iter().all(|t| t.0 == "lamp" && near(&t.1, [0.2, 0.2, 0.1, 1.0])),
        "the spawned kind's toggle was pressed and is off ({vars}): both its lamps, named \"lamp\", are dimmed: {lit:?}"
    );
}

/// An agent's question "why did this part leave?" is answered without a listening script: the
/// pass that lets a member go logs which machine it left and `why` ("unbound"), and `log.tail`
/// reads it (machine.md, "Signals").
#[test]
fn an_agent_reads_in_the_log_why_a_part_left_its_machine() {
    let mut e = space();
    let app = &mut e.app;
    let (bodies, root) = cart(app, [0.0, 0.1], 1);
    step(app, 1);
    let mast = bodies[3];
    let weld = ent(&call(app, "machine.info", json!({"entity": root}))["connectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| app.world.has::<gravivarg::build::Fastener>(ent(c)))
        .unwrap()
        .clone());
    let cursor = call(app, "log.tail", json!({"limit": 1}))["cursor"].clone();
    call(app, "joint.break", json!({"joint": weld}));
    step(app, 1);
    let info = call(app, "machine.info", json!({"entity": mast}));
    assert!(info["root"].is_null(), "the mast left the cart: {info}");
    let logs = call(app, "log.tail", json!({"after": cursor, "level": "trace", "limit": 1000}));
    let id = mast.to_string();
    let said_in_log =
        logs["records"].as_array().into_iter().flatten().any(|r| r.to_string().contains(&id) && r.to_string().contains("unbound"));
    let said_in_info = info.to_string().contains("unbound") || info.to_string().contains(&root.to_string());
    assert!(
        said_in_log || said_in_info,
        "after the weld broke, nothing an agent reads says why {mast} left machine {root}: machine.info {info}; log since: {logs}"
    );
}

/// CLAUDE.md rule 3: never panic on agent input. `machine.copy {layer}` takes any i32 (its
/// schema says `format: int32` and no range); a layer outside 0..=7 is refused as params, as
/// `body.copy` refuses it, with nothing changed (the layers are worked out in i64: `i32::MIN`
/// and `i32::MAX` overflowed before).
#[test]
fn machine_copy_refuses_any_layer_outside_the_range_without_a_panic() {
    let mut e = space();
    let app = &mut e.app;
    let (_bodies, root) = cart(app, [0.0, 0.1], 1);
    step(app, 1);
    for layer in [i32::MIN, i32::MAX, -1, 8] {
        let before = app.state_hash_hex();
        let r = app.call("machine.copy", json!({"entity": root, "by": [0.0, 0.2], "layer": layer}));
        let err = r.expect_err("a layer outside 0..=7 is refused");
        assert_eq!((err.code, app.state_hash_hex() == before), (codes::INVALID_PARAMS, true), "machine.copy {{layer: {layer}}}: {err:?}");
    }
}

/// Errors carry hints that say what to do (CLAUDE.md rule 3). A copy refused for a layer below
/// 0 is told to give a higher one, not a lower one.
#[test]
fn a_copy_refused_below_layer_0_is_not_told_to_go_lower() {
    let mut e = space();
    let app = &mut e.app;
    let (_bodies, root) = cart(app, [0.0, 0.1], 1);
    step(app, 1);
    let err = refused(app, "machine.copy", json!({"entity": root, "by": [0.0, 0.2], "layer": -1}), codes::INVALID_PARAMS);
    let hint = err.hint_text().unwrap_or_default().to_string();
    assert!(!hint.contains("lower layer"), "layer -1 is too low, yet the hint says: {hint}");
}

/// machine.md, "Hostile input": refused where written is "a pivot that is not finite ... or
/// farther than 20 m from its body's origin": the distance, not each axis, so a pivot at
/// [15, 15] m (21.2 m away) is refused by `entity.set` and `machine.pivot {local}`.
#[test]
fn a_pivot_farther_than_20_m_from_its_body_is_refused_as_the_docs_say() {
    let mut e = space();
    let app = &mut e.app;
    let (bodies, root) = cart(app, [0.0, 0.1], 1);
    step(app, 1);
    let far = [15.0f32, 15.0];
    assert!((far[0] * far[0] + far[1] * far[1]).sqrt() > 20.0);
    let set = app.call(
        "entity.set",
        json!({"entity": root, "components": {"machine.Machine": {"name": "cart", "pivot": {"body": bodies[0], "local": far}}}}),
    );
    let pivot = app.call("machine.pivot", json!({"entity": root, "body": bodies[0], "local": far}));
    assert!(
        set.is_err() && pivot.is_err(),
        "a pivot {:.1} m from its body's origin: entity.set answers {:?}, machine.pivot {:?}",
        (far[0] * far[0] + far[1] * far[1]).sqrt(),
        set.map(|_| "taken").map_err(|e| e.message),
        pivot.map(|_| "taken").map_err(|e| e.message)
    );
}
