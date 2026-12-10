//! The fixing items (the screw, the welder) make what `joint.make` makes, through the same
//! function, and refuse what it refuses; and `build.catalog` says what `max_connectors` counts
//! (ADR 0009 stage 4 and its review). Natively and as wasm under node (`cargo wtest -p
//! gravivarg --test fixing_items`).
mod stress;

use gv_core::{App, Entity, Value, codes, json};
use stress::*;

// ------------------------------------------------------------------------------------ the tool items

/// A rod on layer 0 and a rod on layer 1 that turns on it (a hinge at its end hole).
fn axle_pair(app: &mut App, y: f32) -> (Entity, Entity, Entity) {
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let host = spawn(app, "rod_7", [0.2, y], 0);
    let part = spawn(app, "rod_7", [0.2, y], 1);
    let pin = ent(&call(app, "joint.make", json!({"kind": "hinge", "a": part, "at": [0.17, y]}))["connector"]);
    (host, part, pin)
}

/// joint.md, "Making": `build.fix` makes the weld or the screw "through the function
/// `joint.make` uses (`connect::fasten`), as do the welder and screw items". That function
/// refuses to fix a part to the body it turns on (it would stop the axle); the screw item
/// refuses it too (stage 4 review: it screwed the part to its axle's host).
#[test]
fn the_screw_item_does_not_fix_a_part_to_the_body_it_turns_on() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let y = 0.36;
    let (host, part, pin) = axle_pair(app, y);
    let by_make = refused(app, "joint.make", json!({"kind": "screw", "a": part, "b": host, "at": [0.22, y]}), codes::BAD_STATE);
    assert!(by_make.message.contains("turn on each other"), "{by_make:?}");
    let by_fix = refused(app, "build.fix", json!({"at": [0.22, y], "part": part}), codes::BAD_STATE);
    assert!(by_fix.message.contains("turn on each other"), "{by_fix:?}");
    let item = spawn(app, "screw", [0.22, y], 2);
    let used = app.call("build.use", json!({"item": item}));
    let kinds: Vec<Value> = call(app, "joint.list", json!({"entity": part}))["connectors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| json!([c["kind"], c["connector"]]))
        .collect();
    let err = used.expect_err(&format!("the screw item screwed {part} to {host}, which it turns on (axle {pin}); joint.list {kinds:?}"));
    assert!(err.message.contains("turn on each other") && err.data["hint"].is_string(), "{err:?}");
}

/// The same function refuses a second fixing of two bodies at a point ("are already fixed
/// together here"): a bolt there, then the screw item at the bolt (stage 4 review: it added a
/// screw beside the bolt). It says which fixing holds them, in `data.fastener`.
#[test]
fn the_screw_item_does_not_add_a_fixing_where_one_holds_the_two() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let y = 0.36;
    let host = spawn(app, "rod_7", [0.2, y], 0);
    let part = spawn(app, "rod_7", [0.2, y], 1);
    let bolt = make(app, json!({"kind": "bolt", "a": part, "b": host, "at": [0.22, y]}));
    let again = refused(app, "joint.make", json!({"kind": "screw", "a": part, "b": host, "at": [0.22, y]}), codes::BAD_STATE);
    assert!(again.message.contains("already fixed together here"), "{again:?}");
    let item = spawn(app, "screw", [0.22, y], 2);
    let used = app.call("build.use", json!({"item": item}));
    let err = used.expect_err(&format!("the screw item added a screw where bolt {bolt} holds {part} and {host}"));
    assert!(err.message.contains("already fixed together here (a bolt)") && err.data["fastener"] == json!(bolt), "{err:?}");
}

/// joint.md, "Reading": a screw's `a` and `b` are "the one behind and the one in front", as
/// `joint.make` and `build.fix` make it. A screw made by the screw item is the same screw
/// (stage 4 review: the item made them the other way round).
#[test]
fn a_screw_from_the_item_has_its_bodies_in_the_order_joint_make_gives() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let y = 0.36;
    let behind = spawn(app, "rod_7", [0.2, y], 0);
    let front = spawn(app, "rod_7", [0.2, y], 1);
    let made = make(app, json!({"kind": "screw", "a": front, "b": behind, "at": [0.17, y]}));
    let i = info(app, made);
    assert_eq!((ent(&i["a"]), ent(&i["b"])), (behind, front), "joint.make: {i}");
    let item = spawn(app, "screw", [0.22, y], 2);
    let used = call(app, "build.use", json!({"item": item}));
    let by_item = ent(&used["entity"]);
    let i = info(app, by_item);
    assert_eq!((ent(&i["a"]), ent(&i["b"])), (behind, front), "the screw item's screw (behind {behind}, in front {front}): {i}");
}

// ------------------------------------------------------------------------------------ the catalog's words

/// `build.catalog`'s `max_connectors` says what it bounds. Since stage 4 it bounds pins, ropes
/// and every fastener but a rope's links (`build::connectors`: bolts, slides, springs too);
/// its description does not list only the kinds there were before (stage 4 review).
#[test]
fn the_catalogs_max_connectors_names_what_it_counts() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let d = call(app, "rpc.discover", json!({"method": "build.catalog"}));
    let text = d.to_string();
    let at = text.find("max_connectors").expect("build.catalog declares max_connectors");
    let around = &text[at..(at + 200).min(text.len())];
    assert!(around.contains("bolt") || around.contains("connectors") && !around.contains("screws, welds and ropes"), "{around}");
}
