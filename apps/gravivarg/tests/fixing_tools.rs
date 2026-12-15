//! The screwdriver makes what `joint.make` makes, through the same function, and refuses what
//! it refuses; and `build.catalog` says what `max_connectors` counts (ADR 0009 stage 4 and its
//! review, rewritten in stage 7 when the screw and welder items went: what they pinned now
//! holds through the screwdriver of tables/tools.json). Natively and as wasm under node (`cargo
//! wtest -p gravivarg --test fixing_tools`).
mod stress;
mod tooling;

use gv_core::{App, Entity, codes, json};
use stress::*;
use tooling::{connectors, note, tool_at, tool_info, work};

// ------------------------------------------------------------------------------------ the screwdriver

/// A rod on layer 0 and a rod on layer 1 that turns on it (a hinge at its end hole).
fn axle_pair(app: &mut App, y: f32) -> (Entity, Entity, Entity) {
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let host = spawn(app, "rod_7", [0.2, y], 0);
    let part = spawn(app, "rod_7", [0.2, y], 1);
    let pin = ent(&call(app, "joint.make", json!({"kind": "hinge", "a": part, "at": [0.17, y]}))["connector"]);
    (host, part, pin)
}

/// The core's screwdriver on layer 2 with its tip at `tip`, loaded with `kinds` (one of each).
fn screwdriver_at(app: &mut App, tip: [f32; 2], kinds: &[&str]) -> Entity {
    let sd = tool_at(app, "screwdriver", tip, 2, 0.0);
    step(app, 1);
    for k in kinds {
        call(app, "tool.load", json!({"tool": sd, "kind": k}));
    }
    sd
}

/// joint.md, "Making": `build.fix` makes the weld or the screw "through the function
/// `joint.make` uses (`connect::fasten`)", as does the screwdriver. That function refuses to
/// fix a part to the body it turns on (it would stop the axle); the screwdriver refuses it too,
/// says why, and keeps its screw (stage 4 review: the screw item screwed the part to its axle's
/// host).
#[test]
fn the_screwdriver_does_not_fix_a_part_to_the_body_it_turns_on() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let y = 0.36;
    let (host, part, pin) = axle_pair(app, y);
    let by_make = refused(app, "joint.make", json!({"kind": "screw", "a": part, "b": host, "at": [0.22, y]}), codes::BAD_STATE);
    assert!(by_make.message.contains("turn on each other"), "{by_make:?}");
    let by_fix = refused(app, "build.fix", json!({"at": [0.22, y], "part": part}), codes::BAD_STATE);
    assert!(by_fix.message.contains("turn on each other"), "{by_fix:?}");
    // F held a tick past a screw's 30: refused at the end, it starts again on the same two,
    // and the note stays (it used to be wiped by the tick after).
    let sd = screwdriver_at(app, [0.22, y], &["screw"]);
    work(app, sd, 31);
    let made = connectors(app, "screw");
    assert!(made.is_empty(), "the screwdriver screwed {part} to {host}, which it turns on (axle {pin}): {made:?}");
    assert!(note(app, sd).contains("turn on each other"), "{}", tool_info(app, sd));
    assert_eq!(tool_info(app, sd)["loaded"], json!({"screw": 1}), "the screw stays in the tool");
}

/// The same function refuses a second fixing of two bodies at a point ("are already fixed
/// together here", saying which fixing holds them in `data.fastener`). The screwdriver never
/// gets there: over a fixing it takes it out (its `unjoin` comes before its joins), so F at a
/// bolt does not add a screw beside it (stage 4 review: the screw item did). A bolt made by
/// `joint.make` spent nothing: nothing comes back into the tool.
#[test]
fn the_screwdriver_does_not_add_a_fixing_where_one_holds_the_two() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let y = 0.36;
    let host = spawn(app, "rod_7", [0.2, y], 0);
    let part = spawn(app, "rod_7", [0.2, y], 1);
    let bolt = make(app, json!({"kind": "bolt", "a": part, "b": host, "at": [0.22, y]}));
    let again = refused(app, "joint.make", json!({"kind": "screw", "a": part, "b": host, "at": [0.22, y]}), codes::BAD_STATE);
    assert!(again.message.contains("already fixed together here") && again.data["fastener"] == json!(bolt), "{again:?}");
    let sd = screwdriver_at(app, [0.22, y], &["screw"]);
    work(app, sd, 21);
    assert_eq!((connectors(app, "screw"), connectors(app, "bolt")), (vec![], vec![]), "{}", tool_info(app, sd));
    assert_eq!(tool_info(app, sd)["loaded"], json!({"screw": 1}));
}

/// joint.md, "Reading": a screw's `a` and `b` are "the one behind and the one in front", as
/// `joint.make` and `build.fix` make it. A screw the screwdriver drives is the same screw
/// (stage 4 review: the screw item made them the other way round).
#[test]
fn a_screw_from_the_screwdriver_has_its_bodies_in_the_order_joint_make_gives() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let y = 0.36;
    let behind = spawn(app, "rod_7", [0.2, y], 0);
    let front = spawn(app, "rod_7", [0.2, y], 1);
    let made = make(app, json!({"kind": "screw", "a": front, "b": behind, "at": [0.17, y]}));
    let i = info(app, made);
    assert_eq!((ent(&i["a"]), ent(&i["b"])), (behind, front), "joint.make: {i}");
    let sd = screwdriver_at(app, [0.22, y], &["screw"]);
    work(app, sd, 31);
    let by_tool: Vec<Entity> = connectors(app, "screw").into_iter().filter(|c| *c != made).collect();
    assert_eq!(by_tool.len(), 1, "{}", tool_info(app, sd));
    let i = info(app, by_tool[0]);
    assert_eq!((ent(&i["a"]), ent(&i["b"])), (behind, front), "the screwdriver's screw (behind {behind}, in front {front}): {i}");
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
