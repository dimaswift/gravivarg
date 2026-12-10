//! `scene::capture_entities`: living entities as a prefab value that `spawn_resolved` copies
//! anywhere. Runs natively and under node (`cargo wtest -p gv_assets`).
mod common;
use common::*;
use gv_assets::scene::{CaptureOptions, Dropped, Placement, ResolvedPrefab, capture_entities, spawn_resolved};
use gv_core::{App, Component, Entity, JsonSchema, Name, Transform2D, api::codes, json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// A component that must reference another entity (like physics.Joint's bodies).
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

/// References that may be none, and text that looks like a reference.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
struct Hold {
    #[serde(default)]
    host: Option<Entity>,
    #[serde(default)]
    note: String,
}
impl Component for Hold {
    const NAME: &'static str = "test.Hold";
}

/// A map with keys that are not strings: it has a binary form, not a JSON one.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
struct Grid {
    cells: BTreeMap<[u8; 2], u8>,
}
impl Component for Grid {
    const NAME: &'static str = "test.Grid";
}

fn app() -> App {
    let root = tmp_dir("capture");
    package(&root, "game", "1.0.0", "");
    let mut app = app_with(vec![root]);
    app.world
        .register::<Link>("test: entity references")
        .register::<Hold>("test: optional reference")
        .register::<Grid>("test: no JSON form");
    app
}

fn body(app: &mut App, name: &str, pos: [f32; 2], rot: f32) -> Entity {
    let e = app.world.spawn_named(name);
    app.world.insert(e, Transform2D { pos, rot });
    e
}

fn pose(app: &App, e: Entity) -> Transform2D {
    *app.world.get::<Transform2D>(e).unwrap()
}

/// Two bodies with the same name, a joint between them, a pin on the first; every pose on a
/// grid of 1/64 m, so moving them by whole metres is exact in f32.
fn machine(app: &mut App) -> Vec<Entity> {
    let a = body(app, "block", [0.25, 1.5], 0.5);
    let b = body(app, "block", [0.75, 1.5], -0.25);
    let j = body(app, "weld", [0.5, 1.5], 0.0);
    app.world.insert(j, Link { target: a, others: vec![b] });
    let pin = app.world.spawn_named("pin");
    app.world.insert(pin, Hold { host: Some(a), note: "@not a reference".into() });
    vec![a, b, j, pin]
}

fn capture(app: &App, list: &[Entity], origin: Placement) -> (ResolvedPrefab, gv_assets::scene::CaptureReport) {
    capture_entities(app, list, &CaptureOptions { origin, exclude: vec![] }).unwrap()
}

#[test]
fn a_capture_spawned_elsewhere_captures_to_the_same_value() {
    let mut app = app();
    let list = machine(&mut app);
    let here = Placement { pos: [0.5, 1.5], rot: 0.0 };
    let (value, report) = capture(&app, &list, here);
    assert!(report.dropped.is_empty(), "{report:?}");
    // No raw id of the world is in the value; the references are prefab-local.
    let text = format!("{:?}", value.entities);
    for e in &list {
        assert!(!text.contains(&format!("\"{e}\"")), "raw id {e} in {text}");
    }
    assert_eq!(value.entities[2].components["test.Link"], json!({"target": "@#0", "others": ["@#1"]}));
    assert_eq!(value.entities[3].components["test.Hold"]["note"], "@@not a reference", "an @ string is escaped");
    assert_eq!(value.entities[0].components["core.Transform2D"], json!({"pos": [-0.25, 0.0], "rot": 0.5}), "relative to the origin");
    assert!(value.entities[3].components.get("core.Transform2D").is_none(), "a pin without a pose");
    assert_eq!(value.entities[0].name.as_deref(), Some("block"), "names stay names, even when two share one");

    // Spawned 3 m to the right and 2 m down.
    let there = Placement { pos: [3.5, -0.5], rot: 0.0 };
    let copy: Vec<Entity> = spawn_resolved(&mut app, &value, Some(there), None).unwrap().entities.iter().map(|s| s.entity).collect();
    assert_eq!(copy.len(), list.len());
    for (o, c) in list.iter().zip(&copy) {
        assert_ne!(o, c);
        assert_eq!(app.world.get::<Name>(*o).map(|n| n.0.clone()), app.world.get::<Name>(*c).map(|n| n.0.clone()));
        if app.world.has::<Transform2D>(*o) {
            let (po, pc) = (pose(&app, *o), pose(&app, *c));
            assert_eq!(pc.pos, [po.pos[0] + 3.0, po.pos[1] - 2.0], "moved by the placement");
            assert_eq!(pc.rot, po.rot);
        } else {
            assert!(!app.world.has::<Transform2D>(*c), "a root or member without a pose gets none");
        }
    }
    let link = app.world.get_cloned::<Link>(copy[2]).unwrap();
    assert_eq!(link, Link { target: copy[0], others: vec![copy[1]] }, "references bind to the copy");
    let hold = app.world.get_cloned::<Hold>(copy[3]).unwrap();
    assert_eq!(hold, Hold { host: Some(copy[0]), note: "@not a reference".into() });

    // The copy captured at its own place is the same value.
    let (again, report) = capture(&app, &copy, there);
    assert!(report.dropped.is_empty());
    assert_eq!(again, value);
}

/// A turned placement: the same value up to f32 rounding of the turned poses.
#[test]
fn a_turned_copy_captures_to_the_same_value_within_rounding() {
    let mut app = app();
    let list = machine(&mut app);
    let here = Placement { pos: [0.4, 1.3], rot: 0.3 };
    let (value, _) = capture(&app, &list, here);
    let there = Placement { pos: [-2.0, 0.7], rot: 1.9 };
    let copy: Vec<Entity> = spawn_resolved(&mut app, &value, Some(there), None).unwrap().entities.iter().map(|s| s.entity).collect();
    // Turned with the placement: the distance between the two blocks stays.
    let d = |p: Transform2D, q: Transform2D| ((p.pos[0] - q.pos[0]).powi(2) + (p.pos[1] - q.pos[1]).powi(2)).sqrt();
    assert!((d(pose(&app, copy[0]), pose(&app, copy[1])) - 0.5).abs() < 1e-6);
    let turn = pose(&app, copy[0]).rot - pose(&app, list[0]).rot;
    assert!((turn - (1.9 - 0.3)).abs() < 1e-6, "{turn}");
    let (again, _) = capture(&app, &copy, there);
    fn close(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Number(x), Value::Number(y)) => (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() < 1e-6,
            (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| close(p, q)),
            (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| close(v, w))),
            _ => a == b,
        }
    }
    for (a, b) in value.entities.iter().zip(&again.entities) {
        assert_eq!(a.name, b.name);
        assert!(close(&Value::Object(a.components.clone()), &Value::Object(b.components.clone())), "{a:?}\n{b:?}");
    }
    // Spawned at the origin it was captured at, every entity is where it was.
    let back: Vec<Entity> = spawn_resolved(&mut app, &value, Some(here), None).unwrap().entities.iter().map(|s| s.entity).collect();
    for (o, c) in list.iter().zip(&back).filter(|(o, _)| app.world.has::<Transform2D>(**o)) {
        let (po, pc) = (pose(&app, *o), pose(&app, *c));
        assert!(d(po, pc) < 1e-6 && (po.rot - pc.rot).abs() < 1e-6, "{po:?} {pc:?}");
    }
}

#[test]
fn references_outside_the_list_are_taken_out_and_reported() {
    let mut app = app();
    let list = machine(&mut app);
    let (a, b, j, pin) = (list[0], list[1], list[2], list[3]);
    let ghost = app.world.spawn_named("ghost");
    app.world.despawn(ghost);
    app.world.insert(j, Link { target: a, others: vec![b, ghost] });
    // Capture without the first block: the joint's target and the pin's host are outside.
    let (value, report) = capture(&app, &[b, j, pin], Placement::default());
    let got: Vec<(usize, Entity, &str, &str, String, bool, Dropped)> = report
        .dropped
        .iter()
        .map(|d| (d.index, d.entity, d.component.as_str(), d.pointer.as_str(), d.id.clone(), d.alive, d.dropped))
        .collect();
    assert_eq!(
        got,
        vec![
            // The joint does not hold without its target: the component goes, both references reported.
            (1, j, "test.Link", "/others/1", ghost.to_string(), false, Dropped::Component),
            (1, j, "test.Link", "/target", a.to_string(), true, Dropped::Component),
            // The pin's host may be none.
            (2, pin, "test.Hold", "/host", a.to_string(), true, Dropped::Field),
        ]
    );
    assert!(value.entities[1].components.get("test.Link").is_none());
    assert_eq!(value.entities[2].components["test.Hold"], json!({"host": null, "note": "@@not a reference"}));
    // An element of a list goes alone when the rest holds.
    app.world.insert(j, Link { target: b, others: vec![a, b, ghost] });
    let (value, report) = capture(&app, &[b, j], Placement::default());
    assert_eq!(value.entities[1].components["test.Link"], json!({"target": "@#0", "others": ["@#0"]}));
    let how: Vec<(&str, Dropped, bool)> = report.dropped.iter().map(|d| (d.pointer.as_str(), d.dropped, d.alive)).collect();
    assert_eq!(how, vec![("/others/0", Dropped::Element, true), ("/others/2", Dropped::Element, false)]);
    // The report is JSON for an agent.
    let r = serde_json::to_value(&report).unwrap();
    assert_eq!(r["dropped"][0]["dropped"], "element");
    assert_eq!(r["dropped"][0]["entity"], json!(j));
    // Spawned, the copy holds no reference to the world it was captured from.
    let copy = spawn_resolved(&mut app, &value, Some(Placement { pos: [5.0, 0.0], rot: 0.0 }), None).unwrap();
    let link = app.world.get_cloned::<Link>(copy.entities[1].entity).unwrap();
    assert_eq!(link, Link { target: copy.entities[0].entity, others: vec![copy.entities[0].entity] });
}

#[test]
fn hostile_lists_give_a_structured_error_or_a_clean_result() {
    let mut app = app();
    let list = machine(&mut app);
    let opts = CaptureOptions::default();
    let dead = app.world.spawn();
    app.world.despawn(dead);
    // A component without a JSON form (a map with keys that are not strings).
    app.world.insert(list[1], Grid { cells: BTreeMap::from([([1, 2], 3)]) });
    let before = app.state_hash_hex();

    let e = capture_entities(&app, &[], &opts).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS, "{e}");
    assert!(e.hint_text().is_some());

    let e = capture_entities(&app, &[list[0], dead], &opts).unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND, "{e}");
    assert_eq!(e.data["index"], 1);
    assert_eq!(e.data["entity"], json!(dead));

    let e = capture_entities(&app, &[list[0], list[1], list[0]], &opts).unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS, "{e}");
    assert_eq!(e.data["indices"], json!([0, 2]));

    let e = capture_entities(&app, &list, &CaptureOptions { exclude: vec!["test.Lnk".into()], ..Default::default() }).unwrap_err();
    assert_eq!(e.data["similar"][0], "test.Link", "{e}");

    let e = capture_entities(&app, &list, &CaptureOptions { origin: Placement { pos: [f32::NAN, 0.0], rot: 0.0 }, ..Default::default() })
        .unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS, "{e}");

    // A component without a JSON form is named; left out, the rest is captured.
    let e = capture_entities(&app, &list, &opts).unwrap_err();
    assert_eq!(e.code, codes::UNSUPPORTED, "{e}");
    assert_eq!((e.data["component"].as_str(), e.data["index"].as_u64()), (Some("test.Grid"), Some(1)));
    assert!(e.hint_text().unwrap().contains("exclude"), "{e}");
    let (value, _) = capture_entities(&app, &list, &CaptureOptions { exclude: vec!["test.Grid".into()], ..Default::default() }).unwrap();
    assert!(value.entities[1].components.get("test.Grid").is_none() && value.entities[1].components.contains_key("core.Transform2D"));

    // Capturing changes nothing.
    assert_eq!(app.state_hash_hex(), before);
}

/// 10 000 entities in a chain of references: captured and spawned whole.
#[test]
fn ten_thousand_entities_capture_and_spawn() {
    let mut app = app();
    let n = 10_000;
    let mut list = Vec::with_capacity(n);
    for i in 0..n {
        let e = body(&mut app, "link", [(i % 100) as f32 * 0.125, (i / 100) as f32 * 0.125], 0.0);
        if let Some(&prev) = list.last() {
            app.world.insert(e, Link { target: prev, others: vec![] });
        }
        list.push(e);
    }
    let t = std::time::Instant::now();
    let (value, report) = capture(&app, &list, Placement::default());
    let captured = t.elapsed();
    assert!(report.dropped.is_empty());
    assert_eq!(value.entities.len(), n);
    let t = std::time::Instant::now();
    let copy = spawn_resolved(&mut app, &value, Some(Placement { pos: [20.0, 0.0], rot: 0.0 }), None).unwrap();
    let spawned = t.elapsed();
    assert_eq!(copy.entities.len(), n);
    let last = copy.entities[n - 1].entity;
    assert_eq!(app.world.get::<Link>(last).unwrap().target, copy.entities[n - 2].entity);
    assert_eq!(pose(&app, copy.entities[n - 1].entity).pos, [99.0 * 0.125 + 20.0, 99.0 * 0.125]);
    println!("capture of {n} entities: {captured:?}; spawn: {spawned:?}");
}
