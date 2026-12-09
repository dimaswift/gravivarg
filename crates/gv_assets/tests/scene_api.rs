//! scene.save with references outside the saved set (agent_ux-8) and scene.prefab_info
//! (agent_ux-14). Runs natively and under node (`cargo wtest -p gv_assets`).
mod common;
use common::*;
use gv_core::{App, Component, Entity, JsonSchema, Transform2D, json};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A component referencing other entities (like physics.Joint's bodies).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Link {
    target: Entity,
    #[serde(default)]
    others: Vec<Entity>,
}
impl Component for Link {
    const NAME: &'static str = "test.Link";
}

fn app() -> App {
    let root = tmp_dir("scene_api");
    package(&root, "game", "1.0.0", "");
    let mut app = app_with(vec![root]);
    app.world.register::<Link>("test: entity references");
    app
}

#[test]
fn scene_save_with_filter_includes_or_reports_referenced_entities() {
    let mut app = app();
    let b1 = app.world.spawn_named("b1");
    app.world.insert(b1, Transform2D { pos: [1.0, 0.0], rot: 0.0 });
    let b2 = app.world.spawn_named("b2");
    app.world.insert(b2, Transform2D { pos: [2.0, 0.0], rot: 0.0 });
    let hub = app.world.spawn_named("hub");
    app.world.insert(hub, Link { target: b2, others: vec![] });
    let j = app.world.spawn_named("joint");
    app.world.insert(j, Link { target: b1, others: vec![hub] });
    let save = |app: &mut App, extra: Value| {
        let mut p = json!({"path": "game:/scenes/joints.scene.json", "with": ["test.Link"], "dry_run": true});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        app.call("scene.save", p).unwrap()
    };

    // Default with `with`: referenced entities come along (transitively: joint -> hub -> b2).
    let r = save(&mut app, json!({}));
    assert_eq!(r["entities"], 4, "{r:#}");
    assert!(r.get("dangling").is_none() && r.get("warnings").is_none(), "{r:#}");
    let text = r["scene"].to_string();
    assert!(text.contains("\"@b1\"") && text.contains("\"@b2\"") && text.contains("\"@hub\""), "{text}");
    assert!(!text.contains(&format!("\"{b1}\"")), "no raw ids: {text}");

    // Opt out: references outside the set are reported (not only logged).
    let r = save(&mut app, json!({"include_referenced": false}));
    assert_eq!(r["entities"], 2, "{r:#}");
    let d = r["dangling"].as_array().unwrap_or_else(|| panic!("{r:#}"));
    assert_eq!(d.len(), 2, "{r:#}");
    let joint_ref = d.iter().find(|x| x["name"] == "joint").unwrap();
    assert_eq!(joint_ref["component"], "test.Link");
    assert_eq!(joint_ref["pointer"], "/target");
    assert_eq!(joint_ref["id"], b1.to_string());
    assert_eq!(joint_ref["alive"], true);
    let hub_ref = d.iter().find(|x| x["name"] == "hub").unwrap();
    assert_eq!(hub_ref["pointer"], "/target");
    assert!(r["warnings"][0].as_str().unwrap().contains("include_referenced"), "{r:#}");

    // A reference to a dead entity cannot be pulled in: reported with alive=false, also when
    // writing the file.
    app.world.despawn(b2);
    let r = app.call("scene.save", json!({"path": "game:/scenes/joints.scene.json", "with": ["test.Link"]})).unwrap();
    assert_eq!(r["written"], true);
    let d = r["dangling"].as_array().unwrap_or_else(|| panic!("{r:#}"));
    assert_eq!(d.len(), 1, "{r:#}");
    assert_eq!(d[0]["alive"], false);
    assert_eq!(d[0]["id"], b2.to_string());
    assert!(r["warnings"][0].as_str().unwrap().contains("dead"), "{r:#}");
}

#[test]
fn prefab_info_describes_cooked_parts() {
    let mut app = app_with(vec![repo_packages()]);
    let r = app.call("scene.prefab_info", json!({"prefab": "/prefabs/parts/spur_gear_z12.prefab.json"})).unwrap();
    assert_eq!(r["prefab"], "core:/prefabs/parts/spur_gear_z12.prefab.json");
    assert!(r["doc"].as_str().unwrap().contains("spur_gear_z12"), "{r:#}");
    assert_eq!(r["vars"]["kind"], "dynamic");
    assert!(r["anchors"]["bore"].is_array(), "{r:#}");
    assert!(r["components"].as_array().unwrap().iter().any(|c| c == "physics.MassProps"), "{r:#}");
    let part = &r["part"];
    assert_eq!(part["path"], "core:/parts/spur_gear_z12.part.json", "{r:#}");
    assert_eq!(part["parameters"]["N"]["value"], 12.0, "{r:#}");
    assert_eq!(part["parameters"]["module"]["value"], 2.0);
    assert_eq!(part["parameters"]["module"]["unit"], "mm");
    assert!(part["parameters"]["rp"]["value"].is_number());

    // A plain prefab: no part, required vars listed.
    let r = app.call("scene.prefab_info", json!({"prefab": "/prefabs/pair.prefab.json"})).unwrap();
    assert!(r.get("part").is_none(), "{r:#}");
    assert_eq!(r["vars"]["gap"], 1.0);
    assert!(r["entities"].as_array().unwrap().iter().any(|e| e["prefab"] == "/prefabs/marker.prefab.json"), "{r:#}");
    let e = app.call("scene.prefab_info", json!({"prefab": "/prefabs/nope.prefab.json"})).unwrap_err();
    assert_eq!(e.code, gv_core::codes::NOT_FOUND, "{e:?}");
    assert!(e.data["hint"].is_string());
}

const SHELF: &str = r#"{
  "doc": "A shelf with a jar on it",
  "meta": {"shop": {"price": 12, "tags": ["wood", "kitchen"]}, "note": "anything at all"},
  "vars": {"w": 2.0, "label": "shelf"},
  "anchors": {"left": [-1.0, 0.0]},
  "entities": [
    {"name": "{{label}}", "components": {"core.Transform2D": {"pos": [0.0, 1.0]}}},
    {"prefab": "game:/prefabs/jar.prefab.json", "name": "jar", "vars": {"x": "{{w}}"},
     "components": {"test.Link": {"others": ["@{{label}}"]}}}
  ]}"#;
const JAR: &str = r#"{"vars": {"x": 0.0},
  "components": {"core.Transform2D": {"pos": ["{{x}}", 0.5]}, "test.Link": {"target": "@shelf"}}}"#;

fn shelf_app(name: &str) -> App {
    let root = tmp_dir(name);
    let dir = package(&root, "game", "1.0.0", "");
    write(&dir, "prefabs/shelf.prefab.json", SHELF);
    write(&dir, "prefabs/jar.prefab.json", JAR);
    write(&dir, "prefabs/typo.prefab.json", r#"{"metta": {"x": 1}, "components": {}}"#);
    write(&dir, "prefabs/list.prefab.json", r#"{"meta": [1, 2], "components": {}}"#);
    // A prefab that nests a good one and then a broken one, and one that nests a missing one.
    write(
        &dir,
        "prefabs/cupboard.prefab.json",
        r#"{"entities": [{"name": "cupboard"}, {"prefab": "game:/prefabs/shelf.prefab.json"}, {"prefab": "game:/prefabs/typo.prefab.json"}]}"#,
    );
    write(&dir, "prefabs/attic.prefab.json", r#"{"entities": [{"name": "attic"}, {"prefab": "game:/prefabs/gone.prefab.json"}]}"#);
    let mut app = app_with(vec![root]);
    app.world.register::<Link>("test: entity references");
    app
}

/// A prefab's `meta` is free JSON: the file loads, `scene.prefab_info` returns it, nothing of it
/// is instantiated, and every other unknown key is still an error.
#[test]
fn a_prefab_carries_free_meta_the_engine_does_not_interpret() {
    let mut app = shelf_app("prefab_meta");
    let r = app.call("scene.prefab_info", json!({"prefab": "game:/prefabs/shelf.prefab.json"})).unwrap();
    assert_eq!(r["meta"], json!({"shop": {"price": 12, "tags": ["wood", "kitchen"]}, "note": "anything at all"}), "{r:#}");
    assert_eq!(r["doc"], "A shelf with a jar on it");
    // A prefab without meta says so with an empty object.
    let r = app.call("scene.prefab_info", json!({"prefab": "game:/prefabs/jar.prefab.json"})).unwrap();
    assert_eq!(r["meta"], json!({}), "{r:#}");
    // Spawning ignores it: the same entities as without.
    let h0 = app.state_hash_hex();
    let r = app.call("scene.spawn", json!({"prefab": "game:/prefabs/shelf.prefab.json"})).unwrap();
    assert_eq!(r["count"], 2, "{r:#}");
    assert_ne!(app.state_hash_hex(), h0);
    for e in app.world.entities().collect::<Vec<_>>() {
        let text = app.world.entity_json(e, None).unwrap().to_string();
        assert!(!text.contains("price") && !text.contains("anything at all"), "meta is not instantiated: {text}");
    }
    // meta is the only free key: a typo elsewhere is still refused, and meta must be an object.
    for f in ["typo", "list"] {
        let e = app.call("scene.prefab_info", json!({"prefab": format!("game:/prefabs/{f}.prefab.json")})).unwrap_err();
        assert_eq!(e.code, gv_core::codes::INVALID_PARAMS, "{f}: {e:?}");
        let e = app.call("scene.spawn", json!({"prefab": format!("game:/prefabs/{f}.prefab.json")})).unwrap_err();
        assert_eq!(e.code, gv_core::codes::INVALID_PARAMS, "{f}: {e:?}");
    }
    // A prefab written by the cook (no meta) serializes as before: the key is left out.
    let pf: gv_assets::scene::PrefabFile = serde_json::from_str(JAR).unwrap();
    assert!(!serde_json::to_string(&pf).unwrap().contains("meta"));
}

/// `resolve_prefab` gives what a spawn would make (nested prefabs, vars, patches) without making
/// it, and `spawn_resolved` makes exactly what `spawn_prefab` makes from the file.
#[test]
fn a_prefab_resolves_into_its_entities_without_spawning() {
    use gv_assets::scene::{Placement, resolve_prefab, spawn_prefab, spawn_resolved};
    let mut app = shelf_app("prefab_resolve");
    let h0 = app.state_hash_hex();
    let vars: serde_json::Map<String, Value> = json!({"w": 3.5}).as_object().unwrap().clone();
    let p = resolve_prefab(&app, "game:/prefabs/shelf.prefab.json", &vars).unwrap().expect("loaded");
    assert_eq!(app.state_hash_hex(), h0, "nothing was spawned");
    assert_eq!(app.world.entities().count(), 0);
    assert_eq!(p.path, "game:/prefabs/shelf.prefab.json");
    assert_eq!(p.doc.as_deref(), Some("A shelf with a jar on it"));
    assert_eq!(p.meta["shop"]["price"], 12);
    assert_eq!(p.anchors["left"], [-1.0, 0.0]);
    assert_eq!(p.files, vec!["game:/prefabs/shelf.prefab.json".to_string(), "game:/prefabs/jar.prefab.json".to_string()]);
    assert_eq!(p.entities.len(), 2);
    assert_eq!(p.entities[0].name.as_deref(), Some("shelf"));
    assert_eq!(p.entities[1].name.as_deref(), Some("jar"));
    // vars reached the nested prefab, its components were patched, references are still names
    assert_eq!(p.entities[1].components["core.Transform2D"], json!({"pos": [3.5, 0.5]}));
    assert_eq!(p.entities[1].components["test.Link"], json!({"target": "@shelf", "others": ["@shelf"]}));

    // The same world from the file and from the resolved prefab.
    let at = Placement { pos: [10.0, -2.0], rot: 0.7 };
    let from_file = spawn_prefab(&mut app, "game:/prefabs/shelf.prefab.json", Some(at), None, &vars).unwrap().expect("loaded");
    let h_file = app.state_hash_hex();
    let world_file: Vec<Value> = from_file.entities.iter().map(|s| app.world.entity_json(s.entity, None).unwrap()).collect();
    for s in from_file.entities.iter().rev() {
        app.world.unspawn(s.entity);
    }
    assert_eq!(app.state_hash_hex(), h0);
    let from_resolved = spawn_resolved(&mut app, &p, Some(at), None).unwrap();
    assert_eq!(app.state_hash_hex(), h_file, "spawn_resolved makes what spawn_prefab makes");
    let world_resolved: Vec<Value> = from_resolved.entities.iter().map(|s| app.world.entity_json(s.entity, None).unwrap()).collect();
    assert_eq!(world_resolved, world_file);
    let jar = from_resolved.entities[1].entity;
    assert_eq!(app.world.get::<Link>(jar).unwrap().target, from_resolved.entities[0].entity, "@shelf is the shelf of this instance");

    // A name for the root: references inside keep resolving by the names in the files.
    let named = spawn_resolved(&mut app, &p, None, Some("pantry".into())).unwrap();
    assert_eq!(named.entities[0].name.as_deref(), Some("pantry"));
    assert_eq!(app.world.get::<gv_core::Name>(named.entities[0].entity).unwrap().0, "pantry");
    assert_eq!(app.world.get::<Link>(named.entities[1].entity).unwrap().target, named.entities[0].entity);

    // The caller may change the components before spawning; a bad one undoes the whole instance.
    let n = app.world.entities().count();
    let h = app.state_hash_hex();
    let mut bad = p.clone();
    bad.entities[1].components.insert("core.Transform2D".into(), json!({"pos": "nowhere"}));
    let e = spawn_resolved(&mut app, &bad, None, None).unwrap_err();
    assert_eq!(e.code, gv_core::codes::INVALID_PARAMS, "{e:?}");
    assert_eq!((app.world.entities().count(), app.state_hash_hex()), (n, h), "all or nothing");

    // Errors are the instantiation's: a missing file, a missing nested file, an unknown var.
    let none = serde_json::Map::new();
    let e = resolve_prefab(&app, "game:/prefabs/nope.prefab.json", &none).unwrap_err();
    assert_eq!(e.code, gv_core::codes::NOT_FOUND, "{e:?}");
    let e = resolve_prefab(&app, "game:/prefabs/shelf.prefab.json", json!({"depth": 1}).as_object().unwrap()).unwrap_err();
    assert!(e.message.contains("no var 'depth'"), "{e:?}");

    // Which files it went through is known also when it fails: the file that is wrong or
    // missing is one of them (a caller that keeps the answer asks again when one changes).
    use gv_assets::scene::resolve_prefab_reading;
    let mut files = vec!["left over".to_string()];
    assert!(resolve_prefab_reading(&app, "game:/prefabs/shelf.prefab.json", &none, &mut files).unwrap().is_some());
    assert_eq!(files, ["game:/prefabs/shelf.prefab.json", "game:/prefabs/jar.prefab.json"]);
    let e = resolve_prefab_reading(&app, "game:/prefabs/cupboard.prefab.json", &none, &mut files).unwrap_err();
    assert!(e.message.contains("typo.prefab.json"), "{e:?}");
    assert_eq!(
        files,
        [
            "game:/prefabs/cupboard.prefab.json",
            "game:/prefabs/shelf.prefab.json",
            "game:/prefabs/jar.prefab.json",
            "game:/prefabs/typo.prefab.json"
        ]
    );
    let e = resolve_prefab_reading(&app, "game:/prefabs/attic.prefab.json", &none, &mut files).unwrap_err();
    assert_eq!(e.code, gv_core::codes::NOT_FOUND, "{e:?}");
    assert_eq!(files, ["game:/prefabs/attic.prefab.json", "game:/prefabs/gone.prefab.json"]);
}

/// `Assets::mount_generation` counts completed mounts: it moves when the packages are mounted
/// again and stays put otherwise.
#[test]
fn the_mount_generation_changes_with_every_mount_and_only_then() {
    let mut app = shelf_app("mount_generation");
    let generation = |app: &App| app.world.runtime::<gv_assets::Assets>().unwrap().mount_generation();
    let g0 = generation(&app);
    assert!(g0 >= 1, "mounted at start");
    app.call("scene.spawn", json!({"prefab": "game:/prefabs/shelf.prefab.json"})).unwrap();
    app.call("assets.list", json!({})).unwrap();
    settle(&mut app);
    assert_eq!(generation(&app), g0, "requests and loads do not mount");
    app.world.runtime_mut::<gv_assets::Assets>().unwrap().remount();
    settle(&mut app);
    assert_eq!(generation(&app), g0 + 1);
}
