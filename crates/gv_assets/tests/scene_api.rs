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
