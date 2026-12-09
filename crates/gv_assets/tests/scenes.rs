//! Scenes and prefabs: "@name" references, save roundtrip, {{vars}}, placement, failure
//! atomicity, in-tick use, and a golden state hash that must match natively and in wasm.
mod common;
use common::*;
use gv_core::{App, Component, Entity, JsonSchema, Resource, Stage, Transform2D, codes, json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

/// A test component holding entity references (core has none).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Link {
    target: Entity,
    #[serde(default)]
    others: Vec<Entity>,
    #[serde(default)]
    label: String,
}
impl Component for Link {
    const NAME: &'static str = "test.Link";
}

fn with_link(mut app: App) -> App {
    app.world.register::<Link>("test: entity references");
    app
}

fn find(app: &App, name: &str) -> Entity {
    let v = app.world.find_by_name(name);
    assert_eq!(v.len(), 1, "expected one entity named {name}, found {v:?}");
    v[0]
}
fn pos(app: &App, name: &str) -> [f32; 2] {
    app.world.get::<Transform2D>(find(app, name)).unwrap().pos
}
fn near(a: [f32; 2], b: [f32; 2]) -> bool {
    (a[0] - b[0]).abs() < 1e-5 && (a[1] - b[1]).abs() < 1e-5
}

const LEVEL: &str = r#"{
  "format": "gv-scene/1",
  "entities": [
    {"name": "a", "components": {"core.Transform2D": {"pos": [1, 2]},
       "test.Link": {"target": "@b", "others": ["@a", "@b"], "label": "@@literal"}}},
    {"name": "b", "components": {"core.Transform2D": {"pos": [3, 4], "rot": 0.5}, "test.Link": {"target": "@a"}}},
    {"components": {"core.Transform2D": {"pos": [5, 6]}}},
    {"components": {"test.Link": {"target": "@a", "label": "unnamed refers to a"}}}
  ]
}"#;

fn game_root(name: &str) -> std::path::PathBuf {
    let root = tmp_dir(name);
    let d = package(&root, "game", "1.0.0", "");
    write(&d, "scenes/level.scene.json", LEVEL);
    root
}

#[test]
fn scene_refs_resolve_and_save_roundtrips() {
    let root = game_root("scene_roundtrip");
    let mut app = with_link(app_with(vec![root.clone()]));
    let r = app.call("scene.load", json!({"path": "/scenes/level.scene.json"})).unwrap();
    assert_eq!(r["count"], 4, "{r:#}");
    let (a, b) = (find(&app, "a"), find(&app, "b"));
    let la = app.world.get::<Link>(a).unwrap().clone();
    assert_eq!(la, Link { target: b, others: vec![a, b], label: "@literal".into() }, "forward refs + '@@' escape");
    assert_eq!(app.world.get::<Link>(b).unwrap().target, a);
    let hash_loaded = app.state_hash();

    // Save: references become "@name"; unnamed referenced entities get a generated name.
    let r = app.call("scene.save", json!({"path": "game:/scenes/out.scene.json"})).unwrap();
    assert_eq!(r["written"], true);
    assert_eq!(r["entities"], 4);
    let text = std::fs::read_to_string(root.join("game/scenes/out.scene.json")).unwrap();
    let saved: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(saved["entities"][0]["components"]["test.Link"]["target"], "@b", "{text}");
    assert_eq!(saved["entities"][0]["components"]["test.Link"]["label"], "@@literal", "{text}");
    assert!(saved["entities"][0]["components"].get("core.Name").is_none(), "names go to 'name'");

    // Reload into a fresh app: identical world (same ids, same components, same hash).
    let mut app2 = with_link(app_with(vec![root.clone()]));
    app2.call("scene.load", json!({"path": "game:/scenes/out.scene.json"})).unwrap();
    assert_eq!(app2.state_hash(), hash_loaded, "save -> load reproduces the world exactly");

    // clear=true replaces the world; loading the same file again gives the same content.
    let r = app2.call("scene.load", json!({"path": "game:/scenes/out.scene.json", "clear": true})).unwrap();
    assert_eq!(r["cleared"], 4);
    assert_eq!(app2.world.entity_count(), 4);
    let (a2, b2) = (find(&app2, "a"), find(&app2, "b"));
    assert_eq!(app2.world.get::<Link>(a2).unwrap().target, b2);

    // A referenced entity without a name gets one.
    let mut app3 = with_link(app_with(vec![root.clone()]));
    let anon = app3.world.spawn();
    app3.world.insert(anon, Transform2D { pos: [9.0, 9.0], rot: 0.0 });
    let holder = app3.world.spawn_named("holder");
    app3.world.insert(holder, Link { target: anon, others: vec![], label: String::new() });
    let r = app3.call("scene.save", json!({"path": "game:/scenes/anon.scene.json", "dry_run": true})).unwrap();
    assert_eq!(r["written"], false);
    let ents = r["scene"]["entities"].as_array().unwrap();
    let gen_name = ents[0]["name"].as_str().unwrap().to_string();
    assert!(gen_name.starts_with("entity_"), "{r:#}");
    assert_eq!(ents[1]["components"]["test.Link"]["target"], format!("@{gen_name}"));
    assert!(!root.join("game/scenes/anon.scene.json").exists(), "dry_run writes nothing");

    // `with` / `exclude` filters.
    let r = app
        .call(
            "scene.save",
            json!({"path": "game:/scenes/x.scene.json", "with": ["test.Link"], "exclude": ["core.Transform2D"], "dry_run": true}),
        )
        .unwrap();
    assert_eq!(r["entities"], 3);
    assert!(!r["scene"].to_string().contains("core.Transform2D"));

    // Errors are actionable.
    let e = app.call("scene.save", json!({"path": "game:/scenes/x.json"})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    assert!(e.data["hint"].is_string());
    let e = app.call("scene.save", json!({"path": "nope:/scenes/x.scene.json"})).unwrap_err();
    assert!(e.data["hint"].is_string(), "{e:?}");
    let e = app.call("scene.save", json!({"path": "game:/scenes/x.scene.json", "with": ["test.Lnik"]})).unwrap_err();
    assert!(e.data["similar"].as_array().unwrap().iter().any(|s| s == "test.Link"), "{e:?}");
}

#[test]
fn scene_failures_leave_the_world_unchanged() {
    let root = tmp_dir("scene_failures");
    let d = package(&root, "game", "1.0.0", "");
    let scene = |ents: Value| json!({"entities": ents}).to_string();
    write(&d, "scenes/unresolved.scene.json", scene(json!([{"name": "x", "components": {"test.Link": {"target": "@nobody"}}}])));
    write(&d, "scenes/typo.scene.json", scene(json!([{"components": {"core.Transfrom2D": {"pos": [0, 0]}}}])));
    write(&d, "scenes/badvalue.scene.json", scene(json!([{"name": "ok"}, {"components": {"core.Transform2D": {"pos": "here"}}}])));
    write(
        &d,
        "scenes/ambiguous.scene.json",
        scene(json!([{"name": "dup"}, {"name": "dup"}, {"components": {"test.Link": {"target": "@dup"}}}])),
    );
    write(&d, "scenes/world_ref.scene.json", scene(json!([{"components": {"test.Link": {"target": "@anchor"}}}])));
    write(&d, "scenes/notjson.scene.json", "{ entities: oops");
    write(&d, "scenes/unknown_field.scene.json", r#"{"entities": [], "entites": []}"#);
    write(&d, "scenes/vars_no_prefab.scene.json", scene(json!([{"vars": {"x": 1}}])));
    let mut app = with_link(app_with(vec![root]));
    let anchor = app.world.spawn_named("anchor");
    let keep = app.world.spawn_named("keep");
    let count = app.world.entity_count();

    for (file, code, needle) in [
        ("unresolved", codes::INVALID_PARAMS, "@nobody"),
        ("typo", codes::INVALID_PARAMS, "core.Transfrom2D"),
        ("badvalue", codes::INVALID_PARAMS, "core.Transform2D"),
        ("ambiguous", codes::INVALID_PARAMS, "ambiguous"),
        ("notjson", codes::INVALID_PARAMS, "not a scene"),
        ("unknown_field", codes::INVALID_PARAMS, "entites"),
        ("vars_no_prefab", codes::INVALID_PARAMS, "vars"),
    ] {
        for clear in [false, true] {
            let e = app.call("scene.load", json!({"path": format!("/scenes/{file}.scene.json"), "clear": clear})).unwrap_err();
            assert_eq!(e.code, code, "{file}: {e:?}");
            assert!(e.message.contains(needle), "{file}: {e:?}");
            assert!(e.data["hint"].is_string(), "{file}: {e:?}");
            assert_eq!(app.world.entity_count(), count, "{file} (clear={clear}) left entities behind");
            assert!(app.world.is_alive(keep));
        }
    }
    let e = app.call("scene.load", json!({"path": "/scenes/typo.scene.json"})).unwrap_err();
    assert!(e.data["similar"].as_array().unwrap().iter().any(|s| s == "core.Transform2D"), "{e:?}");
    let e = app.call("scene.load", json!({"path": "/scenes/levle.scene.json"})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND, "{e:?}");
    assert!(e.data["hint"].is_string());

    // References may target uniquely named entities already in the world.
    app.call("scene.load", json!({"path": "/scenes/world_ref.scene.json"})).unwrap();
    let linked = app.world.entities().find(|&e| app.world.get::<Link>(e).is_some()).unwrap();
    assert_eq!(app.world.get::<Link>(linked).unwrap().target, anchor);
}

/// A JSON-settable test resource: nested map (merge patch), an entity reference ("@name").
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Tuning {
    gain: f32,
    #[serde(default)]
    focus: Option<Entity>,
    #[serde(default)]
    tags: BTreeMap<String, f32>,
    #[serde(default)]
    mode: String,
}
impl Default for Tuning {
    fn default() -> Self {
        Tuning { gain: 1.0, focus: None, tags: BTreeMap::from([("a".into(), 1.0), ("b".into(), 2.0)]), mode: "idle".into() }
    }
}
impl Resource for Tuning {
    const NAME: &'static str = "test.Tuning";
}
/// Sorts after test.Tuning: a failure here must roll test.Tuning back.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
struct Zeta {
    level: u32,
}
impl Resource for Zeta {
    const NAME: &'static str = "test.Zeta";
}
/// Opaque (not JSON-settable), like the rapier world.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
struct Blob {
    bytes: Vec<u8>,
}
impl Resource for Blob {
    const NAME: &'static str = "test.Blob";
    const INSPECT: bool = false;
}

fn with_resources(mut app: App) -> App {
    app.world.register_resource::<Tuning>("test: tuning");
    app.world.register_resource::<Zeta>("test: zeta");
    app.world.register_resource::<Blob>("test: opaque blob");
    app
}
fn tuning(app: &App) -> Tuning {
    app.world.resource::<Tuning>().clone()
}

#[test]
fn scene_resources_are_merge_patched_atomically_and_saved() {
    let root = tmp_dir("scene_resources");
    let d = package(&root, "game", "1.0.0", "");
    let cam = json!([{"name": "cam", "components": {"core.Transform2D": {"pos": [1, 2]}}}]);
    let scene = |res: Value, ents: Value| json!({"format": "gv-scene/1", "resources": res, "entities": ents}).to_string();
    write(
        &d,
        "scenes/res.scene.json",
        scene(json!({"test.Tuning": {"gain": 2.5, "focus": "@cam", "tags": {"b": null, "c": 3}}}), cam.clone()),
    );
    write(&d, "scenes/set.scene.json", scene(json!({"test.Tuning": {"gain": 2.5, "focus": "@cam", "tags": {"c": 3}}}), cam.clone()));
    write(&d, "scenes/two.scene.json", scene(json!({"test.Zeta": {"level": 7}, "test.Tuning": {"mode": "run"}}), json!([])));
    write(&d, "scenes/unknown.scene.json", scene(json!({"test.Tunnig": {"gain": 3}}), json!([{"name": "x"}])));
    write(&d, "scenes/opaque.scene.json", scene(json!({"test.Blob": {"bytes": [1]}}), json!([{"name": "x"}])));
    write(
        &d,
        "scenes/badvalue.scene.json",
        scene(json!({"test.Tuning": {"gain": 9}, "test.Zeta": {"level": "high"}}), json!([{"name": "x"}])),
    );
    write(&d, "scenes/unresolved.scene.json", scene(json!({"test.Tuning": {"gain": 9, "focus": "@ghost"}}), json!([{"name": "x"}])));
    write(&d, "scenes/world_ref.scene.json", scene(json!({"test.Tuning": {"focus": "@anchor"}}), json!([])));
    write(&d, "scenes/notobject.scene.json", r#"{"resources": [1], "entities": []}"#);

    // Merge patch onto the current value: set, delete (null), add; untouched fields stay.
    let mut app = with_resources(app_with(vec![root.clone()]));
    let r = app.call("scene.load", json!({"path": "/scenes/res.scene.json"})).unwrap();
    assert_eq!(r["resources"], json!(["test.Tuning"]), "{r:#}");
    let t = tuning(&app);
    assert_eq!(t.gain, 2.5);
    assert_eq!(t.focus, Some(find(&app, "cam")), "'@name' resolves to the scene's entity");
    assert_eq!(t.tags, BTreeMap::from([("a".into(), 1.0), ("c".into(), 3.0)]));
    assert_eq!(t.mode, "idle");
    // Several resources (applied in NAME order); a scene without resources reports none.
    let r = app.call("scene.load", json!({"path": "/scenes/two.scene.json"})).unwrap();
    assert_eq!(r["resources"], json!(["test.Tuning", "test.Zeta"]));
    assert_eq!(app.world.resource::<Zeta>().level, 7);
    assert_eq!(tuning(&app).mode, "run");
    assert_eq!(tuning(&app).gain, 2.5, "a later patch keeps earlier values");

    // Failures leave entities AND resources exactly as they were (also with clear).
    let anchor = app.world.spawn_named("anchor");
    // (Entity generations may advance on failure, so the state hash is not compared.)
    let (before, zeta, count) = (tuning(&app), app.world.resource::<Zeta>().clone(), app.world.entity_count());
    for (file, needle) in [
        ("unknown", "test.Tunnig"),
        ("opaque", "opaque"),
        ("badvalue", "test.Zeta"),
        ("unresolved", "@ghost"),
        ("notobject", "not a scene"),
    ] {
        for clear in [false, true] {
            let e = app.call("scene.load", json!({"path": format!("/scenes/{file}.scene.json"), "clear": clear})).unwrap_err();
            assert_eq!(e.code, codes::INVALID_PARAMS, "{file}: {e:?}");
            assert!(e.message.contains(needle), "{file}: {e:?}");
            assert!(e.data["hint"].is_string(), "{file}: {e:?}");
            assert_eq!(app.world.entity_count(), count, "{file} (clear={clear}) left entities behind");
            assert_eq!(tuning(&app), before, "{file} (clear={clear}) changed test.Tuning");
            assert_eq!(*app.world.resource::<Zeta>(), zeta, "{file} (clear={clear}) changed test.Zeta");
        }
    }
    let e = app.call("scene.load", json!({"path": "/scenes/unknown.scene.json"})).unwrap_err();
    assert!(e.data["similar"].as_array().unwrap().iter().any(|s| s == "test.Tuning"), "{e:?}");
    let e = app.call("scene.load", json!({"path": "/scenes/badvalue.scene.json"})).unwrap_err();
    assert_eq!(e.data["resource"], "test.Zeta", "{e:?}");

    // References may target uniquely named world entities, but not the ones being cleared.
    app.call("scene.load", json!({"path": "/scenes/world_ref.scene.json"})).unwrap();
    assert_eq!(tuning(&app).focus, Some(anchor));
    let e = app.call("scene.load", json!({"path": "/scenes/world_ref.scene.json", "clear": true})).unwrap_err();
    assert!(e.message.contains("@anchor"), "{e:?}");
    assert!(app.world.is_alive(anchor));
    // A successful clear load sets the resource and replaces the entities.
    let r = app.call("scene.load", json!({"path": "/scenes/res.scene.json", "clear": true})).unwrap();
    assert_eq!(r["cleared"], json!(count));
    assert_eq!(app.world.entity_count(), 1);
    assert_eq!(tuning(&app).focus, Some(find(&app, "cam")));

    // scene.save includes chosen resources (full value, entity refs as "@name") and round-trips.
    // (A saved value is a merge patch too: map keys deleted since the default would come back.)
    let mut app = with_resources(app_with(vec![root.clone()]));
    app.call("scene.load", json!({"path": "/scenes/set.scene.json"})).unwrap();
    let hash_loaded = app.state_hash();
    let r = app.call("scene.save", json!({"path": "game:/scenes/out.scene.json", "dry_run": true})).unwrap();
    assert!(r["scene"].get("resources").is_none(), "no resources unless asked: {r:#}");
    let r = app.call("scene.save", json!({"path": "game:/scenes/out.scene.json", "resources": ["test.Tuning"]})).unwrap();
    assert_eq!(r["written"], true);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(root.join("game/scenes/out.scene.json")).unwrap()).unwrap();
    assert_eq!(saved["resources"]["test.Tuning"]["focus"], "@cam", "{saved:#}");
    assert_eq!(saved["resources"]["test.Tuning"]["gain"], json!(2.5));
    let mut app2 = with_resources(app_with(vec![root.clone()]));
    app2.call("scene.load", json!({"path": "game:/scenes/out.scene.json"})).unwrap();
    assert_eq!(tuning(&app2), tuning(&app));
    assert_eq!(app2.state_hash(), hash_loaded, "save -> load reproduces entities and resources");
    let e = app.call("scene.save", json!({"path": "game:/scenes/x.scene.json", "resources": ["test.Tunig"], "dry_run": true})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    assert!(e.data["similar"].as_array().unwrap().iter().any(|s| s == "test.Tuning"), "{e:?}");
    let e = app.call("scene.save", json!({"path": "game:/scenes/x.scene.json", "resources": ["test.Blob"], "dry_run": true})).unwrap_err();
    assert!(e.message.contains("opaque") && e.data["hint"].is_string(), "{e:?}");
}

#[test]
fn prefab_vars_placement_and_nesting() {
    let root = tmp_dir("prefabs");
    let d = package(&root, "extra", "1.0.0", "[dependencies]\ncore = \"*\"\n");
    write(
        &d,
        "prefabs/required.prefab.json",
        r#"{"vars": {"who": null, "n": 1}, "name": "{{who}}-{{n}}", "components": {"core.Transform2D": {"pos": ["{{n}}", 0]}}}"#,
    );
    write(&d, "prefabs/loop.prefab.json", r#"{"entities": [{"name": "l"}, {"prefab": "/prefabs/loop.prefab.json"}]}"#);
    write(&d, "prefabs/typo.prefab.json", r#"{"vars": {"x": 0}, "components": {"core.Transform2D": {"pos": ["{{y}}", 0]}}}"#);
    let mut app = app_with(vec![repo_packages(), root]);

    let r = app.call("scene.spawn", json!({"prefab": "/prefabs/marker.prefab.json", "vars": {"x": 1.5, "y": -2, "label": "m1"}})).unwrap();
    assert_eq!(r["count"], 1);
    assert!(near(pos(&app, "m1"), [1.5, -2.0]));
    let root_e: Entity = serde_json::from_value(r["root"].clone()).unwrap();
    assert_eq!(root_e, find(&app, "m1"));

    // name + placement: (1, 2) rotated by 90° -> (-2, 1), then + (10, 0)
    let half_pi = std::f32::consts::FRAC_PI_2;
    app.call(
        "scene.spawn",
        json!({"prefab": "/prefabs/marker.prefab.json", "name": "placed", "vars": {"x": 1, "y": 2},
        "at": {"pos": [10, 0], "rot": half_pi}}),
    )
    .unwrap();
    assert!(near(pos(&app, "placed"), [8.0, 1.0]), "{:?}", pos(&app, "placed"));
    assert!((app.world.get::<Transform2D>(find(&app, "placed")).unwrap().rot - half_pi).abs() < 1e-6);

    // Nested prefab + interpolation ("{{label}}_end") + placement of children.
    let r = app
        .call(
            "scene.spawn",
            json!({"prefab": "/prefabs/pair.prefab.json", "vars": {"label": "p", "gap": 2}, "at": {"pos": [0, 5], "rot": half_pi}}),
        )
        .unwrap();
    assert_eq!(r["count"], 2);
    assert!(near(pos(&app, "p"), [0.0, 5.0]));
    assert!(near(pos(&app, "p_end"), [0.0, 7.0]), "{:?}", pos(&app, "p_end"));

    // Errors.
    let e = app.call("scene.spawn", json!({"prefab": "/prefabs/marker.prefab.json", "vars": {"z": 1}})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    assert_eq!(e.data["declared_vars"], json!(["label", "x", "y"]), "{e:?}");
    let e = app.call("scene.spawn", json!({"prefab": "/prefabs/required.prefab.json"})).unwrap_err();
    assert!(e.message.contains("requires var 'who'"), "{e:?}");
    assert!(e.data["hint"].as_str().unwrap().contains("who"));
    let r = app.call("scene.spawn", json!({"prefab": "/prefabs/required.prefab.json", "vars": {"who": "bob", "n": 3}})).unwrap();
    assert_eq!(r["entities"][0]["name"], "bob-3");
    assert!(near(pos(&app, "bob-3"), [3.0, 0.0]));
    let e = app.call("scene.spawn", json!({"prefab": "/prefabs/loop.prefab.json"})).unwrap_err();
    assert!(e.message.contains("deeper than 8"), "{e:?}");
    let e = app.call("scene.spawn", json!({"prefab": "/prefabs/typo.prefab.json"})).unwrap_err();
    assert!(e.message.contains("unknown var") && e.message.contains("declared: x"), "{e:?}");
    let e = app.call("scene.spawn", json!({"prefab": "/prefabs/markr.prefab.json"})).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
    assert!(e.data["similar"].as_array().unwrap().iter().any(|s| s == "/prefabs/marker.prefab.json"), "{e:?}");
    let e = app.call("scene.spawn", json!({"prefab": "/prefabs/marker.prefab.json", "at": {"pos": [0, 0], "angle": 1}})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS, "deny_unknown_fields on placement");
    let count = app.world.entity_count();
    assert!(app.call("scene.spawn", json!({"prefab": "/prefabs/loop.prefab.json"})).is_err());
    assert_eq!(app.world.entity_count(), count);
}

/// The former start scene (core components and core prefabs only), now test content: the repo
/// start scene is the mechanical showcase, which needs the physics/render/audio/script plugins.
const PLAIN_SCENE: &str = r#"{"format": "gv-scene/1", "entities": [
  {"name": "origin", "components": {"core.Transform2D": {"pos": [0.0, 0.0]}}},
  {"prefab": "/prefabs/marker.prefab.json", "name": "left", "vars": {"x": -4.0, "y": 0.5}},
  {"prefab": "/prefabs/marker.prefab.json", "name": "right", "vars": {"x": 4.0, "y": 0.5}},
  {"prefab": "/prefabs/marker.prefab.json", "name": "top", "vars": {"y": 3.0}, "components": {"core.Transform2D": {"rot": 0.25}}},
  {"prefab": "/prefabs/pair.prefab.json", "vars": {"label": "pair", "gap": 2.0}}]}"#;

/// The repo packages plus an "extra" package with `/scenes/plain.scene.json`.
fn plain_roots(name: &str) -> Vec<std::path::PathBuf> {
    let root = tmp_dir(name);
    let d = package(&root, "extra", "1.0.0", "[dependencies]\ncore = \"*\"\n");
    write(&d, "scenes/plain.scene.json", PLAIN_SCENE);
    vec![repo_packages(), root]
}

#[test]
fn prefabs_spawn_inside_ticks_scenes_do_not() {
    let roots = plain_roots("in_tick");
    let extra = roots[1].join("extra");
    let mut app = app_with(roots);
    settle(&mut app);
    // Created after mounting: not preloaded, so a tick cannot read it (no IO inside ticks).
    write(&extra, "scenes/late.scene.json", PLAIN_SCENE);
    let results: Rc<RefCell<Vec<Result<Value, gv_core::ApiError>>>> = Rc::default();
    let out = results.clone();
    app.add_system(Stage::Tick, "test.spawner", 100, move |app| {
        if app.world.tick == 2 {
            out.borrow_mut()
                .push(app.call("scene.spawn", json!({"prefab": "/prefabs/marker.prefab.json", "vars": {"label": "from_tick"}})));
            out.borrow_mut().push(app.call("scene.load", json!({"path": "/scenes/late.scene.json"})));
            out.borrow_mut().push(app.call("scene.load", json!({"path": "/scenes/plain.scene.json", "clear": true})));
            out.borrow_mut().push(app.call("assets.enable_package", json!({"id": "test_mod"})));
            out.borrow_mut().push(app.call("scene.load", json!({"path": "/scenes/plain.scene.json"})));
        }
    });
    app.step(4);
    let r = results.borrow();
    assert!(r[0].is_ok(), "prefabs are preloaded: {:?}", r[0]);
    let e = r[1].as_ref().unwrap_err();
    assert_eq!(e.code, codes::BAD_STATE, "{e:?}");
    assert!(e.data["hint"].as_str().unwrap().contains("critical"));
    assert_eq!(r[2].as_ref().unwrap_err().code, codes::BAD_STATE);
    assert_eq!(r[3].as_ref().unwrap_err().code, codes::BAD_STATE);
    assert!(r[4].is_ok(), "package scenes are preloaded too: {:?}", r[4]);
    drop(r);
    find(&app, "from_tick");

    // Once requested (loaded) outside the tick, a scene can be instantiated from inside one.
    app.call("assets.request", json!({"path": "/scenes/late.scene.json", "priority": "critical", "wait": true})).unwrap();
    results.borrow_mut().clear();
    let out = results.clone();
    app.add_system(Stage::Tick, "test.loader", 100, move |app| {
        if app.world.tick == 5 {
            out.borrow_mut().push(app.call("scene.load", json!({"path": "/scenes/late.scene.json"})));
        }
    });
    app.step(2);
    assert!(results.borrow()[0].is_ok(), "{:?}", results.borrow()[0]);
}

#[test]
fn scene_list_and_start_scene() {
    let mut app = app_with(vec![repo_packages()]);
    let l = app.call("scene.list", json!({})).unwrap();
    assert_eq!(l["start_scene"], "core:/scenes/sandbox.scene.json");
    let prefabs: Vec<&str> = l["prefabs"].as_array().unwrap().iter().map(|p| p["path"].as_str().unwrap()).collect();
    // The workshop's kind files (prefabs/kinds/, docs/systems/workshop.md) are prefabs like any
    // other and sort before these two.
    let kinds = prefabs.iter().filter(|p| p.starts_with("/prefabs/kinds/")).count();
    assert!(kinds >= 16 && prefabs[..kinds].iter().all(|p| p.starts_with("/prefabs/kinds/")), "{prefabs:?}");
    assert!(prefabs.contains(&"/prefabs/kinds/gear_20.prefab.json"), "{prefabs:?}");
    assert_eq!(prefabs[kinds..kinds + 2], ["/prefabs/marker.prefab.json", "/prefabs/pair.prefab.json"]);
    // gv_cook writes one prefab per cooked part (they parse as prefabs; spawning them needs the
    // physics and render plugins).
    for part in ["crank_arm", "perforated_beam_11", "spur_gear_z12", "spur_gear_z32"] {
        let p = format!("/prefabs/parts/{part}.prefab.json");
        assert!(prefabs.contains(&p.as_str()), "{prefabs:?}");
        let text = std::fs::read_to_string(repo_packages().join("core").join(&p[1..])).unwrap();
        let pf: gv_assets::scene::PrefabFile = serde_json::from_str(&text).unwrap();
        assert!(pf.components.contains_key("physics.MassProps") && !pf.anchors.is_empty(), "{p}");
    }
    assert_eq!(l["pending_loads"], json!([]));
    let l = app.call("scene.list", json!({"prefix": "core:/scenes/"})).unwrap();
    assert_eq!(l["scenes"][0]["path"], "core:/scenes/sandbox.scene.json");
    let e = app.call("scene.list", json!({"prefx": "/"})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
}

/// Golden content lives here (not in packages/core) so content edits don't move the hash.
const GOLDEN_MARKER: &str = r#"{"vars": {"x": 0.0, "y": 0.0, "label": "marker"}, "name": "{{label}}",
  "components": {"core.Transform2D": {"pos": ["{{x}}", "{{y}}"], "rot": 0.0}}}"#;
const GOLDEN_PAIR: &str = r#"{"vars": {"label": "pair", "gap": 1.0}, "entities": [
  {"name": "{{label}}", "components": {"core.Transform2D": {"pos": [0.0, 0.0]}}},
  {"prefab": "/prefabs/marker.prefab.json", "vars": {"x": "{{gap}}", "label": "{{label}}_end"}}]}"#;
const GOLDEN_SCENE: &str = r#"{"entities": [
  {"name": "origin", "components": {"core.Transform2D": {"pos": [0.0, 0.0]}}},
  {"prefab": "/prefabs/marker.prefab.json", "name": "left", "vars": {"x": -4.0, "y": 0.5}},
  {"prefab": "/prefabs/marker.prefab.json", "name": "top", "vars": {"y": 3.0}, "components": {"core.Transform2D": {"rot": 0.25}}},
  {"prefab": "/prefabs/pair.prefab.json", "vars": {"label": "pair", "gap": 2.0}}]}"#;

/// A scene + prefab spawns with rotated placement (libm sin/cos), then a few ticks.
/// Golden: identical on aarch64-apple-darwin and wasm32-unknown-emscripten.
fn golden_app() -> App {
    let root = tmp_dir("golden");
    let d = package(&root, "golden", "1.0.0", "[scenes]\nstart = \"scenes/g.scene.json\"\n");
    write(&d, "prefabs/marker.prefab.json", GOLDEN_MARKER);
    write(&d, "prefabs/pair.prefab.json", GOLDEN_PAIR);
    write(&d, "scenes/g.scene.json", GOLDEN_SCENE);
    let mut app = app_with(vec![root]);
    let start = app.world.runtime::<gv_assets::Assets>().unwrap().start_scene().unwrap();
    let r = app.call("scene.load", json!({"path": start, "clear": true})).unwrap();
    assert_eq!(r["count"], 5, "{r:#}");
    for i in 0..5 {
        let rot = 0.37 * i as f32;
        app.call(
            "scene.spawn",
            json!({"prefab": "/prefabs/pair.prefab.json", "vars": {"label": format!("pair{i}"), "gap": 1.25 + i as f32},
                "at": {"pos": [i as f32 * 0.7, -1.3], "rot": rot}}),
        )
        .unwrap();
    }
    app.step(10);
    app
}

#[test]
fn golden_scene_state_hash_matches_across_platforms() {
    let app = golden_app();
    assert_eq!(app.world.entity_count(), 15);
    assert!(near(pos(&app, "left"), [-4.0, 0.5]));
    assert!((app.world.get::<Transform2D>(find(&app, "top")).unwrap().rot - 0.25).abs() < 1e-7, "merge-patch override");
    let h = app.state_hash_hex();
    eprintln!("golden scene hash = {h}");
    assert_eq!(h, GOLDEN, "state hash changed: determinism broken or the golden content changed");
    assert_eq!(golden_app().state_hash_hex(), h, "reproducible");
}
const GOLDEN: &str = "799747e9391ab99a";

/// The repo start scene (the mechanical showcase) is valid data: it parses, sets physics.Settings,
/// and every prefab it uses resolves. Without the physics plugin its load fails atomically.
/// (apps/gravivarg/tests/showcase.rs runs it as a machine.)
#[test]
fn repo_start_scene_is_valid_and_needs_its_plugins() {
    let mut app = app_with(vec![repo_packages()]);
    let start = app.world.runtime::<gv_assets::Assets>().unwrap().start_scene().unwrap();
    assert_eq!(start, "core:/scenes/sandbox.scene.json");
    let text = std::fs::read_to_string(repo_packages().join("core/scenes/sandbox.scene.json")).unwrap();
    let scene: gv_assets::scene::SceneFile = serde_json::from_str(&text).unwrap();
    assert_eq!(scene.resources["physics.Settings"]["length_unit"], json!(0.05), "centimetre parts");
    let prefabs: Vec<&String> = scene.entities.iter().filter_map(|e| e.prefab.as_ref()).collect();
    assert!(prefabs.len() >= 5, "{prefabs:?}");
    for p in prefabs {
        let info = app.call("assets.info", json!({"path": p})).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert!(info["resolution"]["canonical"].as_str().unwrap().starts_with("core:/prefabs/parts/"), "{info:#}");
    }
    let count = app.world.entity_count();
    let e = app.call("scene.load", json!({"path": start})).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    assert!(e.message.contains("physics.Settings"), "resources are checked first: {e:?}");
    assert_eq!(app.world.entity_count(), count);
}

#[test]
fn overridden_prefabs_apply_to_scenes() {
    let mut app = app_with(plain_roots("overrides"));
    let r = app.call("scene.load", json!({"path": "/scenes/plain.scene.json"})).unwrap();
    assert_eq!(r["count"], 6, "{r:#}");
    assert!(near(pos(&app, "pair_end"), [2.0, 0.0]));
    // With test_mod enabled the same scene picks up the overridden prefabs.
    app.call("assets.enable_package", json!({"id": "test_mod"})).unwrap();
    let r = app.call("scene.load", json!({"path": "/scenes/plain.scene.json", "clear": true})).unwrap();
    assert_eq!(r["cleared"], 6);
    assert!(near(pos(&app, "pair_end"), [2.0, 0.0]), "gap var given explicitly");
    assert!((app.world.get::<Transform2D>(find(&app, "left")).unwrap().rot - 0.1).abs() < 1e-7, "test_mod marker tilts");
    app.call("scene.load", json!({"path": "/scenes/mod_demo.scene.json"})).unwrap();
    assert!((app.world.get::<Transform2D>(find(&app, "mod_b")).unwrap().rot + 0.1).abs() < 1e-7);
}
