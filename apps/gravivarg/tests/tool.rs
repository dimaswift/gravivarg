//! Tools (docs/systems/tool.md): the kit from the packages' tables, every verb and every
//! refusal note, the work of a hand (held across ticks, let go early, a tool dropped, two hands,
//! the F key), `tool.use {on}`, and what a tool is not (buildable). The tools are data: the test
//! package's `tables/tools.json` and kinds (tests/tooling/mod.rs). Runs natively and as wasm
//! under node (`cargo wtest -p gravivarg --test tool`).
mod stress;
mod tooling;
use gravivarg::tool::{Kit, Shown, Spent, Tool};
use gv_core::{Entity, Value, json};
use stress::*;
use tooling::*;

/// A seam of two steel plates (weldable).
const A: [f32; 2] = [0.1, 0.1];

// ------------------------------------------------------------------------------------ the kit

/// A world that holds a tool gets the packages' kit: a mod's row replaces a tool by name and
/// adds its own; a table file with a bad row is left out whole, with the reason (`tool.kit`
/// lists it, a warning names it). What a world's kit may hold is checked on every write: a bad
/// def is refused.
#[test]
fn the_kit_comes_from_the_tables_and_bad_rows_are_left_out() {
    let root = tool_package("kit");
    let write = |rel: &str, text: &str| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write("tlmod/package.toml", "[package]\nid = \"tlmod\"\nversion = \"1.0.0\"\n\n[dependencies]\ntl = \">=1.0\"\n");
    write(
        "tlmod/tables/tools.json",
        r#"{"tools": {
            "test_cutter": {"tip": [0.02, 0.0], "reach": 0.008, "verbs": [{"unjoin": {"kinds": ["weld", "screw"], "ticks": 7}}]},
            "mod_tool": {"tip": [0.01, 0.0], "reach": 0.002, "verbs": [{"signal": {"name": "hello"}}]}
        }}"#,
    );
    write("tlbad/package.toml", "[package]\nid = \"tlbad\"\nversion = \"1.0.0\"\n\n[dependencies]\ncore = \">=0.1\"\n");
    write(
        "tlbad/tables/tools.json",
        r#"{"tools": {"bad_tool": {"tip": [0.0, 0.0], "reach": 0.004, "verbs": [{"glue": {"kinds": ["x"]}}]}, "fine_tool": {"tip": [0.0, 0.0], "reach": 0.004, "verbs": []}}}"#,
    );
    let mut e = engine_over(Rig::Workshop, &[&root]);
    let app = &mut e.app;
    let k = call(app, "tool.kit", json!({}));
    let names: Vec<&str> = k["tools"].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(names, ["mod_tool", "screwdriver", "test_cutter", "test_driver", "test_maker", "test_wand", "test_welder", "torch"], "{k}");
    assert_eq!(k["taken"], json!(false), "no tool yet: the packages' kit, not yet the world's: {k}");
    assert_eq!(call(app, "world.resource", json!({"name": "tool.Kit"}))["tools"], json!({}));
    assert_eq!(f(&k["tools"]["test_cutter"]["reach"]), 0.008, "the mod's row replaces the tool: {k}");
    assert_eq!(k["files"]["test_cutter"], "tlmod:/tables/tools.json", "{k}");
    assert_eq!(k["files"]["test_welder"], "tl:/tables/tools.json", "{k}");
    let skipped = k["skipped"].to_string();
    assert!(skipped.contains("tlbad:/tables/tools.json") && skipped.contains("glue"), "the bad file is left out whole: {skipped}");
    assert!(!names.contains(&"fine_tool"));
    eprintln!("KIT skipped: {skipped}");
    // The verbs are read back as they were written.
    assert_eq!(
        k["tools"]["test_welder"]["verbs"][1]["join"],
        json!({"targets": "touching", "uses": {"test_rod": 1}, "makes": {"kind": "weld", "strength": 5.0}, "ticks": 30, "needs": "weldable", "effect": "arc"})
    );
    // Bad defs refused on write, the state left as it was (the kit came with the first tool).
    tool_at(app, "test_driver", [0.3, 0.3], 1, 0.0);
    assert_eq!(call(app, "tool.kit", json!({}))["taken"], json!(true));
    for (bad, why) in [
        (json!({"targets": "touching", "makes": {"kind": "screw"}}), "touching bodies are welded"),
        (
            json!({"targets": "stacked", "makes": {"kind": "bolt", "strength": 5.0, "stress": {"break_force": 2.0}}}),
            "both state the limits",
        ),
        (json!({"targets": "stacked", "uses": {"test_glue": 1}, "makes": {"kind": "screw"}}), "does not hold"),
        (json!({"targets": "stacked", "makes": {"kind": "screw"}, "ticks": 0}), "ticks 0"),
        (json!({"targets": "stacked", "makes": {"kind": "screw"}, "colour": "red"}), "unknown field"),
    ] {
        let err = refused(
            app,
            "world.set_resource",
            json!({"name": "tool.Kit", "pointer": "/tools/test_driver/verbs/3", "value": {"join": bad}}),
            gv_core::codes::INVALID_PARAMS,
        );
        assert!(err.to_string().contains(why), "{why}: {err}");
    }
    let err = app
        .call("world.set_resource", json!({"name": "tool.Kit", "pointer": "/tools/test_wand/verbs/0", "value": {"glue": {}}}))
        .expect_err("an unknown verb");
    assert!(err.to_string().contains("unknown variant `glue`") && err.to_string().contains("signal"), "{err}");
    let err = app
        .call("world.set_resource", json!({"name": "tool.Kit", "pointer": "/tools/test_wand/reach", "value": 0.2}))
        .expect_err("a reach too long");
    assert!(err.to_string().contains("reach 0.2"), "{err}");
}

/// The kit's layout does not name a verb: its verbs are JSON (text in a binary image), so a verb
/// added later changes no fingerprint and refuses no save. Every new type's trace is complete,
/// and a world with tools goes through a binary image and back whole.
#[test]
fn verbs_are_self_describing_and_the_layouts_are_complete() {
    for (name, t) in [
        ("tool.Kit", gv_core::registry::layout_trace::<Kit>()),
        ("tool.Tool", gv_core::registry::layout_trace::<Tool>()),
        ("tool.Spent", gv_core::registry::layout_trace::<Spent>()),
        ("tool.Shown", gv_core::registry::layout_trace::<Shown>()),
        ("tool.Steady", gv_core::registry::layout_trace::<gravivarg::tool::Steady>()),
    ] {
        assert!(t.complete, "{name}: {}", t.text);
    }
    let kit = gv_core::registry::layout_trace::<Kit>().text;
    for verb in ["load", "join", "unjoin", "spawn", "destroy", "signal", "touching"] {
        assert!(!kit.contains(verb), "the kit's layout names {verb}: {kit}");
    }
    eprintln!("LAYOUT tool.Kit {kit}; fingerprint {}", gv_core::snapshot::hash_hex(gv_core::registry::type_fingerprint::<Kit>()));
    let mut e = tool_engine("layouts");
    let app = &mut e.app;
    let w = tool_at(app, "test_welder", [0.5, 0.5], 1, 0.0);
    call(app, "tool.load", json!({"tool": w, "kind": "test_rod", "count": 2}));
    let kit = call(app, "world.resource", json!({"name": "tool.Kit"}));
    let image = app.snapshot().unwrap();
    call(app, "tool.load", json!({"tool": w, "kind": "test_rod"}));
    call(app, "world.set_resource", json!({"name": "tool.Kit", "value": {"tools": {}}}));
    app.restore(&image).unwrap();
    assert_eq!(call(app, "world.resource", json!({"name": "tool.Kit"})), kit);
    assert_eq!(loaded(app, w, "test_rod"), 2);
}

/// A world without tools hashes as it did before there were any: the core packages ship the
/// torch and the screwdriver (`tool.kit` shows them, `taken` false), yet the world's kit stays
/// empty and out of its image until a tool comes. A torch spawned brings it at once; a tool
/// made another way (`entity.spawn` with `tool.Tool`) before the next tick. Deleting the tool
/// keeps the kit (a save keeps its kit); a restore to before the tool has none again.
#[test]
fn a_world_without_a_tool_leaves_the_kit_out_of_its_image() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let k = call(app, "tool.kit", json!({}));
    assert_eq!((k["taken"].clone(), k["packaged"].clone()), (json!(false), json!(["screwdriver", "torch"])), "{k}");
    assert!(k["tools"]["torch"]["verbs"].is_array(), "the packages' kit it would take: {k}");
    let image = |app: &mut gv_core::App| call(app, "snapshot.export", json!({"format": "json"}))["resources"].clone();
    let r = image(app);
    assert!(r.get("tool.Kit").is_none() && r.get("core.Time").is_some(), "{r}");
    step(app, 30);
    assert!(image(app).get("tool.Kit").is_none(), "30 ticks without a tool: still none");
    let before = app.snapshot().unwrap();
    let torch = spawn(app, "torch", [0.1, 0.1], 1);
    assert_eq!(call(app, "tool.kit", json!({}))["taken"], json!(true), "the torch brought the kit at once");
    assert_eq!(image(app)["tool.Kit"]["tools"].as_object().map(|t| t.len()), Some(2));
    assert_eq!(tool_info(app, torch)["known"], json!(true), "{}", tool_info(app, torch));
    call(app, "build.delete", json!({"entity": torch}));
    step(app, 1);
    assert!(image(app).get("tool.Kit").is_some(), "the kit stays when its tool goes");
    app.restore(&before).unwrap();
    assert!(image(app).get("tool.Kit").is_none(), "restored to before the torch: no kit");
    // A tool made without build.spawn: the kit comes before the next tick.
    let made =
        call(app, "entity.spawn", json!({"components": {"core.Transform2D": {"pos": [0.2, 0.2]}, "tool.Tool": {"def": "screwdriver"}}}));
    let e2 = ent(&made["entity"]);
    assert_eq!(tool_info(app, e2)["known"], json!(false), "not yet: no tick since");
    step(app, 1);
    assert_eq!(tool_info(app, e2)["known"], json!(true));
}

// ------------------------------------------------------------------------------------ verbs

/// The welder through `tool.use`: every refusal note (nothing at the tip, no rod loaded, the
/// parts are not weldable, only one part), each said once as `tool_refused`; `load` takes a rod
/// at the tip into it (the rod's body goes, it is drawn on the tool); `join` works 30 ticks with
/// the arc on, then welds through joint.make: the weld has the def's strength and `tool.Spent`,
/// the rod is used up and no longer drawn, the arc off.
#[test]
fn the_welder_loads_a_rod_and_welds_and_says_why_not() {
    let mut e = tool_engine("welder");
    let app = &mut e.app;
    let heard = ears(app, TOOL_SIGNALS);
    let (p, q) = plates(app, A, 2);
    spawn(app, "block", [0.3, 0.088], 2);
    spawn(app, "block", [0.3, 0.112], 2);
    spawn(app, "test_plate", [0.1, 0.3], 2);
    let rod = spawn(app, "test_rod", [0.1, 0.5], 2);
    let w = tool_at(app, "test_welder", [0.5, 0.5], 2, 0.0);
    step(app, 1);
    let refusals =
        |heard: &Said| said(heard, "tool_refused").into_iter().map(|x| x.2["note"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    // Nothing at the tip: one tick of work, and it says why.
    work(app, w, 3);
    assert_eq!(note(app, w), "nothing at the tip");
    assert_eq!(tool_info(app, w)["working"], json!(false), "three ticks asked, three worked");
    assert_eq!(refusals(&heard), ["nothing at the tip"], "said once while it stays the same");
    // At a seam of steel, without a rod.
    move_tip(app, w, seam_tip(A));
    work(app, w, 2);
    assert_eq!(note(app, w), "no test rod loaded");
    // Wood is not weldable (said before the rod: there is nothing to do here with one either).
    move_tip(app, w, [0.286, 0.1]);
    work(app, w, 2);
    assert_eq!(note(app, w), "the parts are not weldable");
    move_tip(app, w, [0.088, 0.3]);
    work(app, w, 2);
    assert_eq!(note(app, w), "only one part at the tip: a join holds two that touch");
    assert_eq!(
        refusals(&heard),
        ["nothing at the tip", "no test rod loaded", "the parts are not weldable", "only one part at the tip: a join holds two that touch"]
    );
    // Load: the rod at the tip goes into the tool, and is drawn on it.
    move_tip(app, w, [0.09, 0.5]);
    call(app, "tool.use", json!({"tool": w}));
    step(app, 1);
    assert!(!alive(app, rod), "the rod's body is gone");
    assert_eq!(loaded(app, w, "test_rod"), 1);
    let done = said(&heard, "tool_done");
    assert_eq!(done.len(), 1, "{done:?}");
    assert_eq!(
        (done[0].1, done[0].2["verb"].clone(), done[0].2["loaded"].clone(), done[0].2["count"].clone()),
        (w, json!("load"), json!("test_rod"), json!(1))
    );
    assert_eq!(tool_info(app, w)["working"], json!(false), "a verb done ends the work");
    let shown: Vec<(Entity, Shown)> = app.world.store::<Shown>().iter().map(|(e, s)| (e, s.clone())).collect();
    assert_eq!(shown.len(), 1, "the rod is drawn on the tool");
    assert_eq!((shown[0].1.tool, shown[0].1.kind.as_str()), (w, "test_rod"));
    assert_eq!(tf(app, shown[0].0), tf(app, w), "at the tool's pose");
    let v = component(app, shown[0].0, "render.Visual");
    assert_eq!((f(&v["offset"][0]), f(&v["offset"][1]), v["material"].clone()), (0.012, 0.0, json!("pm/steel_brushed")), "{v}");
    // Join: 30 ticks at the seam, the arc on while it works.
    move_tip(app, w, seam_tip(A));
    call(app, "tool.use", json!({"tool": w}));
    step(app, 15);
    let i = tool_info(app, w);
    assert_eq!(
        (i["verb"].clone(), i["progress"].clone(), i["ticks"].clone(), i["note"].clone()),
        (json!("join"), json!(15), json!(30), json!("")),
        "{i}"
    );
    let mut target: Vec<Entity> = i["target"].as_array().unwrap().iter().map(ent).collect();
    target.sort();
    let mut pq = vec![p, q];
    pq.sort();
    assert_eq!(target, pq);
    assert_eq!(component(app, w, "effect.Stream")["on"], json!(true), "the arc runs");
    assert_eq!(component(app, w, "effect.Stream")["effect"], json!("arc"));
    assert!(connectors(app, "weld").is_empty(), "not yet");
    step(app, 15);
    let welds = connectors(app, "weld");
    assert_eq!(welds.len(), 1, "welded after 30 ticks");
    let weld = welds[0];
    assert_eq!(stress_of(app, weld).and_then(|s| s.break_force), Some(5.0), "the def's strength");
    assert_eq!(component(app, weld, "tool.Spent"), json!({"uses": {"test_rod": 1}}));
    assert_eq!(loaded(app, w, "test_rod"), 0, "the rod is used up");
    assert!(app.world.store::<Shown>().is_empty(), "and no longer drawn");
    assert_eq!(component(app, w, "effect.Stream")["on"], json!(false), "the arc is off");
    let started = said(&heard, "tool_started");
    let done = said(&heard, "tool_done");
    assert_eq!(started.iter().filter(|x| x.2["verb"] == "join").count(), 1, "{started:?}");
    let d = done.last().unwrap();
    assert_eq!((d.2["verb"].clone(), d.2["made"].clone(), d.2["kind"].clone()), (json!("join"), json!(weld), json!("weld")), "{d:?}");
    assert_eq!(said(&heard, "tool_refused").len(), 4, "no refusal while it worked");
}

/// The driver: stacked parts behind it, screws, bolts and nuts. The first verb that applies
/// runs: with a bolt and no nut the bolt join does not apply and the screw join does; the screw
/// is taken out again (`unjoin`, back into the tool); with a nut, the bolt (stronger); a screw
/// lying at the tip is loaded until the tool is full; and the notes of what is missing.
#[test]
fn the_driver_joins_stacked_parts_with_a_screw_or_a_bolt_and_a_nut() {
    let mut e = tool_engine("driver");
    let app = &mut e.app;
    let heard = ears(app, TOOL_SIGNALS);
    let stack = |app: &mut gv_core::App, at: [f32; 2]| (spawn(app, "test_plate", at, 2), spawn(app, "test_plate", at, 1));
    let (s1, s2, s3, s4) = ([0.1, -0.1], [0.2, -0.1], [0.3, -0.1], [0.4, -0.1]);
    let (f1, b1) = stack(app, s1);
    stack(app, s2);
    spawn(app, "test_plate", s3, 2);
    let (f4, b4) = stack(app, s4);
    for x in [f4, b4] {
        call(app, "entity.patch", json!({"entity": x, "component": "physics.RigidBody", "pointer": "/kind", "value": "fixed"}));
    }
    let d = tool_at(app, "test_driver", [0.5, -0.1], 3, 0.0);
    // A screw lying at the tip, on the tool's layer: loaded.
    let screw = spawn(app, "test_screw", [0.5015, -0.1], 3);
    step(app, 1);
    work(app, d, 1);
    assert!(!alive(app, screw));
    assert_eq!(loaded(app, d, "test_screw"), 1);
    // Full: a screw at the tip, and no room for it.
    call(app, "tool.load", json!({"tool": d, "kind": "test_screw", "count": 3}));
    let screw = spawn(app, "test_screw", [0.5015, -0.1], 3);
    step(app, 1);
    work(app, d, 1);
    assert_eq!(note(app, d), "the tool is full: it holds 4 test screw");
    assert!(alive(app, screw));
    call(app, "build.delete", json!({"entity": screw}));
    // Without a nut, a bolt join does not apply; the screw join does.
    call(app, "tool.load", json!({"tool": d, "kind": "test_bolt"}));
    move_tip(app, d, s1);
    call(app, "tool.use", json!({"tool": d}));
    step(app, 1);
    let i = tool_info(app, d);
    assert_eq!((i["verb"].clone(), i["ticks"].clone(), i["note"].clone()), (json!("join"), json!(20), json!("")), "{i}");
    step(app, 19);
    let screws = connectors(app, "screw");
    assert_eq!(screws.len(), 1, "screwed after 20 ticks");
    let s = stress_of(app, screws[0]).unwrap();
    assert_eq!((s.break_force, s.break_torque), (Some(20.0), Some(0.05)), "the def's stress");
    let info = call(app, "joint.info", json!({"joint": screws[0]}));
    let mut bodies: Vec<Entity> = [&info["a"], &info["b"]].iter().map(|x| ent(x)).collect();
    bodies.sort();
    let mut want = vec![f1, b1];
    want.sort();
    assert_eq!(bodies, want, "{info}");
    assert_eq!(loaded(app, d, "test_screw"), 3);
    // F again on the screw: out, and back into the tool.
    work(app, d, 10);
    assert!(connectors(app, "screw").is_empty(), "taken out");
    assert_eq!(loaded(app, d, "test_screw"), 4);
    let done = said(&heard, "tool_done");
    let last = &done.last().unwrap().2;
    assert_eq!(
        (last["verb"].clone(), last["kind"].clone(), last["returned"].clone()),
        (json!("unjoin"), json!("screw"), json!({"test_screw": 1})),
        "{last}"
    );
    // With a nut: the bolt.
    call(app, "tool.load", json!({"tool": d, "kind": "test_nut"}));
    move_tip(app, d, s2);
    work(app, d, 30);
    let bolts = connectors(app, "bolt");
    assert_eq!(bolts.len(), 1);
    assert_eq!(stress_of(app, bolts[0]).and_then(|s| s.break_force), Some(40.0));
    assert_eq!(component(app, bolts[0], "tool.Spent"), json!({"uses": {"test_bolt": 1, "test_nut": 1}}));
    assert_eq!((loaded(app, d, "test_bolt"), loaded(app, d, "test_nut")), (0, 0));
    // Out again: the bolt and the nut back in.
    work(app, d, 10);
    assert!(connectors(app, "bolt").is_empty());
    assert_eq!((loaded(app, d, "test_bolt"), loaded(app, d, "test_nut")), (1, 1));
    // What is missing.
    move_tip(app, d, s3);
    work(app, d, 1);
    assert_eq!(note(app, d), "only one part under the tip: a join holds two stacked");
    move_tip(app, d, s4);
    work(app, d, 1);
    assert_eq!(note(app, d), "neither part can move");
    // No screw, a bolt and no nut: the first verb that got furthest says it.
    let fresh = [0.1, -0.3];
    stack(app, fresh);
    let d2 = tool_at(app, "test_driver", fresh, 3, 0.0);
    call(app, "tool.load", json!({"tool": d2, "kind": "test_bolt"}));
    step(app, 1);
    work(app, d2, 1);
    assert_eq!(note(app, d2), "no test nut loaded");
}

/// Two parts as near the tip as each other are one target, whichever is the nearer in a tick: a
/// tip that wavers across the seam (a hand's tremor, parts settling) keeps its progress and
/// welds in 30 ticks. (It started again every time the nearer of the two changed.)
#[test]
fn a_tip_that_wavers_across_a_seam_keeps_its_progress() {
    let mut e = tool_engine("waver");
    let app = &mut e.app;
    let (p, q) = plates(app, A, 1);
    let w = tool_at(app, "test_welder", seam_tip(A), 1, 0.0);
    call(app, "tool.load", json!({"tool": w, "kind": "test_rod"}));
    step(app, 1);
    call(app, "tool.use", json!({"tool": w}));
    let mut targets = Vec::new();
    for i in 0..29 {
        // 0.1 mm above the seam, then below it: the upper plate is the nearer, then the lower.
        let dy = if i % 2 == 0 { 1.0e-4 } else { -1.0e-4 };
        move_tip(app, w, [seam_tip(A)[0], A[1] + dy]);
        step(app, 1);
        let i = tool_info(app, w);
        assert_eq!(i["progress"], json!(targets.len() + 1), "the work goes on: {i}");
        targets.push(i["target"].clone());
    }
    assert!(targets.windows(2).all(|t| t[0] == t[1]), "one target: {targets:?}");
    step(app, 1);
    let welds = connectors(app, "weld");
    assert_eq!(welds.len(), 1, "welded at the 30th tick: {}", tool_info(app, w));
    let ji = call(app, "joint.info", json!({"joint": welds[0]}));
    let mut bodies = vec![ent(&ji["a"]), ent(&ji["b"])];
    bodies.sort();
    let mut pq = vec![p, q];
    pq.sort();
    assert_eq!(bodies, pq);
}

/// The cutter cuts a weld at its tip (made by joint.make, so nothing was spent on it: nothing
/// comes back); then nothing is there.
#[test]
fn the_cutter_cuts_a_weld() {
    let mut e = tool_engine("cutter");
    let app = &mut e.app;
    let heard = ears(app, TOOL_SIGNALS);
    let (p, q) = plates(app, A, 1);
    let weld = make(app, json!({"kind": "weld", "a": p, "b": q, "at": [0.092, 0.1]}));
    let c = tool_at(app, "test_cutter", seam_tip(A), 1, 0.0);
    step(app, 1);
    work(app, c, 4);
    assert!(alive(app, weld), "five ticks of work");
    work(app, c, 5);
    assert!(!alive(app, weld), "cut");
    let d = said(&heard, "tool_done");
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!((d[0].2["removed"].clone(), d[0].2["kind"].clone(), d[0].2["returned"].clone()), (json!(weld), json!("weld"), json!({})));
    work(app, c, 1);
    assert_eq!(note(app, c), "nothing at the tip");
}

/// The maker makes a pellet at its tip (spawn, 3 ticks: through build.spawn), then removes the
/// pellet it finds there (destroy, the first verb, 2 ticks); a def that names a kind the catalog
/// does not have says so.
#[test]
fn the_maker_spawns_and_destroys() {
    let mut e = tool_engine("maker");
    let app = &mut e.app;
    let heard = ears(app, TOOL_SIGNALS);
    let m = tool_at(app, "test_maker", [0.0, 0.3], 1, 0.0);
    step(app, 1);
    work(app, m, 2);
    assert!(parts(app, "test_pellet").is_empty(), "three ticks to make one");
    work(app, m, 3);
    let made = parts(app, "test_pellet");
    assert_eq!(made.len(), 1);
    assert!(dist(pos(app, made[0]), [0.0, 0.3]) < 1.0e-4, "at the tip: {:?}", pos(app, made[0]));
    assert_eq!(said(&heard, "tool_done")[0].2, json!({"verb": "spawn", "made": made[0], "kind": "test_pellet", "used": {}}));
    work(app, m, 2);
    assert!(!alive(app, made[0]), "removed");
    assert_eq!(said(&heard, "tool_done")[1].2, json!({"verb": "destroy", "removed": made[0], "kind": "test_pellet"}));
    call(
        app,
        "world.set_resource",
        json!({"name": "tool.Kit", "pointer": "/tools/test_maker/verbs", "value": [{"spawn": {"kind": "no_such_part"}}]}),
    );
    work(app, m, 1);
    assert_eq!(note(app, m), "there is no part kind 'no_such_part' to make");
}

/// The wand hands its work to its script: `tool_work {name, tip, layer, targets, loaded,
/// holder, progress, ticks}` in each of its 3 ticks, then `tool_done`; its script hears them
/// all (and `tool_started`).
#[test]
fn a_signal_tool_hands_the_work_to_its_script() {
    let mut e = tool_engine("wand");
    let app = &mut e.app;
    let heard = ears(app, TOOL_SIGNALS);
    let plate = spawn(app, "test_plate", [0.212, 0.3], 1);
    let w = tool_at(app, "test_wand", [0.2, 0.3], 1, 0.0);
    step(app, 2);
    call(app, "tool.use", json!({"tool": w}));
    step(app, 3);
    let works = said(&heard, "tool_work");
    assert_eq!(works.len(), 3, "{works:?}");
    for (i, x) in works.iter().enumerate() {
        assert_eq!(x.1, w);
        let d = &x.2;
        assert_eq!(
            (d["name"].clone(), d["targets"].clone(), d["layer"].clone(), d["holder"].clone(), d["progress"].clone(), d["ticks"].clone()),
            (json!("probe"), json!([plate]), json!(1), Value::Null, json!(i + 1), json!(3)),
            "{d}"
        );
        assert!(dist([f(&d["tip"][0]), f(&d["tip"][1])], [0.2, 0.3]) < 1.0e-4, "{d}");
    }
    assert_eq!(said(&heard, "tool_done").last().unwrap().2, json!({"verb": "signal", "name": "probe"}));
    let vars = component(app, w, "script.Script")["vars"].clone();
    assert_eq!(vars["heard"], json!({"tool_started": 1, "tool_work": 3, "tool_done": 1}), "{vars}");
    assert_eq!(vars["last"]["progress"], json!(3), "{vars}");
}

// ------------------------------------------------------------------------------------ hands

/// A hand takes the welder by its grip (the grab puts it there), carries its tip to a seam and
/// holds `work`: the progress grows tick by tick; let go after 10 ticks, it is lost; held 30
/// ticks, the weld is made and the work ends though `work` is still held (one weld per press).
/// The hand ignores `use` while it holds a tool.
#[test]
fn a_hand_works_a_tool_while_work_is_held() {
    let mut e = tool_engine("hand");
    let app = &mut e.app;
    plates(app, A, 0);
    let w = tool_at(app, "test_welder", [0.08, 0.2], 0, 0.0);
    call(app, "tool.load", json!({"tool": w, "kind": "test_rod", "count": 2}));
    step(app, 1);
    let h = take(app, 1, [0.037, 0.2], 0);
    assert_eq!(hand(app, 1)["grip"]["target"], json!(w), "{}", hand(app, 1));
    // By its grip: the grip point on the hand, the tool turned as the hand.
    let t = tf(app, w);
    assert!(dist(t.pos, [pos(app, h)[0] + 0.01, pos(app, h)[1]]) < 1.5e-3 && t.rot.abs() < 0.05, "{t:?} hand {:?}", pos(app, h));
    let gj = hand(app, 1)["grip"]["joint"].clone();
    let grip = call(app, "joint.info", json!({"joint": gj}));
    assert_eq!(grip["kind"], "grip", "{grip}");
    carry_tip(app, 1, "test_welder", seam_tip(A));
    let tip = &tool_info(app, w)["tip"];
    assert!(dist([f(&tip[0]), f(&tip[1])], seam_tip(A)) < 2.0e-3, "carried there: {tip}");
    assert_eq!(tool_info(app, w)["holder"], json!(h));
    // Held 10 ticks, let go: the progress is lost.
    call(app, "hand.work", json!({"on": true}));
    step(app, 10);
    let i = tool_info(app, w);
    assert_eq!((i["working"].clone(), i["progress"].clone(), i["verb"].clone()), (json!(true), json!(10), json!("join")), "{i}");
    call(app, "hand.work", json!({"on": false}));
    step(app, 1);
    let i = tool_info(app, w);
    assert_eq!((i["working"].clone(), i["progress"].clone(), i["target"].clone()), (json!(false), json!(0), json!([])), "{i}");
    step(app, 40);
    assert!(connectors(app, "weld").is_empty(), "no weld from work let go early");
    // Held through: welded at the 30th tick; the work ends though work is still held.
    call(app, "hand.work", json!({"on": true}));
    step(app, 30);
    assert_eq!(connectors(app, "weld").len(), 1);
    assert_eq!(loaded(app, w, "test_rod"), 1);
    assert_eq!(tool_info(app, w)["working"], json!(false));
    step(app, 40);
    assert_eq!(connectors(app, "weld").len(), 1, "one weld per press");
    // `use` is ignored by a hand that holds a tool.
    let before = hand(app, 1)["note"].clone();
    call(app, "hand.use", json!({}));
    step(app, 1);
    assert_eq!(hand(app, 1)["note"], before);
    assert_eq!(tool_info(app, w)["working"], json!(false), "use does not work it either");
}

/// The tool dropped while it works: the work stops in the next tick, the progress is lost, no
/// weld comes of it.
#[test]
fn a_tool_dropped_mid_work_stops() {
    let mut e = tool_engine("dropped");
    let app = &mut e.app;
    plates(app, A, 0);
    let w = tool_at(app, "test_welder", [0.08, 0.2], 0, 0.0);
    call(app, "tool.load", json!({"tool": w, "kind": "test_rod"}));
    step(app, 1);
    take(app, 1, [0.037, 0.2], 0);
    carry_tip(app, 1, "test_welder", seam_tip(A));
    call(app, "hand.work", json!({"on": true}));
    step(app, 12);
    assert_eq!(tool_info(app, w)["progress"], json!(12));
    call(app, "hand.grab", json!({"on": false}));
    step(app, 1);
    let i = tool_info(app, w);
    assert_eq!((i["working"].clone(), i["progress"].clone(), i["holder"].clone()), (json!(false), json!(0), Value::Null), "{i}");
    step(app, 40);
    assert!(connectors(app, "weld").is_empty());
    assert_eq!(loaded(app, w, "test_rod"), 1, "nothing used");
}

/// Two players, each with a welder at a seam of their own, work at once: two welds. A hand
/// holding a part (not a tool) ignores `work`.
#[test]
fn two_hands_with_tools_work_at_once_and_a_hand_without_one_ignores_work() {
    let mut e = tool_engine("two");
    let app = &mut e.app;
    let (c, d) = ([0.1, 0.1], [0.1, -0.1]);
    plates(app, c, 0);
    plates(app, d, 0);
    let w1 = tool_at(app, "test_welder", [0.08, 0.2], 0, 0.0);
    let w2 = tool_at(app, "test_welder", [0.08, -0.2], 0, 0.0);
    for w in [w1, w2] {
        call(app, "tool.load", json!({"tool": w, "kind": "test_rod"}));
    }
    step(app, 1);
    take(app, 1, [0.037, 0.2], 0);
    take(app, 2, [0.037, -0.2], 0);
    carry_tip(app, 1, "test_welder", seam_tip(c));
    carry_tip(app, 2, "test_welder", seam_tip(d));
    assert_eq!(hand(app, 2)["grip"]["target"], json!(w2));
    call(app, "hand.work", json!({"player": 1, "on": true}));
    call(app, "hand.work", json!({"player": 2, "on": true}));
    step(app, 30);
    assert_eq!(connectors(app, "weld").len(), 2, "both welded");
    assert_eq!((loaded(app, w1, "test_rod"), loaded(app, w2, "test_rod")), (0, 0));
    // A hand holding a plate: work does nothing.
    let plate = spawn(app, "test_plate", [-0.2, 0.2], 0);
    step(app, 1);
    take(app, 3, [-0.2 - 0.0165, 0.2], 0);
    assert_eq!(hand(app, 3)["grip"]["target"], json!(plate), "{}", hand(app, 3));
    let before: Vec<Tool> = [w1, w2].iter().map(|w| app.world.get_cloned::<Tool>(*w).unwrap()).collect();
    call(app, "hand.work", json!({"player": 3, "on": true}));
    step(app, 5);
    let after: Vec<Tool> = [w1, w2].iter().map(|w| app.world.get_cloned::<Tool>(*w).unwrap()).collect();
    assert_eq!(before, after);
    assert_eq!(call(app, "tool.list", json!({"working": true}))["count"], json!(0));
}

/// Two players hold one loaded welder (a hand may grab what another holds), its tip at a seam:
/// player 1 holds work 40 ticks and the welder welds, as with one hand (the control, after
/// player 2 lets go). Stage 7's review: the second hand, only holding the tool, stopped the
/// work of the hand that held work in every tick (a hand's work stops when its hand lets go,
/// and the other hand's grip counted as "not working"), so a tool held by two hands never
/// worked.
#[test]
fn a_tool_held_by_two_hands_works_for_the_hand_that_holds_work() {
    let mut e = tool_engine("two_hands_one_tool");
    let app = &mut e.app;
    let c = [0.1, 0.1];
    plates(app, c, 0);
    let w = tool_at(app, "test_welder", [0.08, 0.2], 0, 0.0);
    call(app, "tool.load", json!({"tool": w, "kind": "test_rod", "count": 2}));
    step(app, 1);
    take(app, 1, [0.037, 0.2], 0);
    carry_tip(app, 1, "test_welder", seam_tip(c));
    assert_eq!(hand(app, 1)["grip"]["target"], json!(w));
    let at = pos(app, w);
    take(app, 2, [at[0] + 0.004, at[1] + 0.003 + 0.006 + 0.0015], 0);
    step(app, 30);
    let tip = |app: &mut gv_core::App| {
        let t = tool_info(app, w)["tip"].clone();
        [f(&t[0]), f(&t[1])]
    };
    let held: Vec<bool> = [1u32, 2].iter().map(|p| hand(app, *p)["grip"]["target"] == json!(w)).collect();
    let tip_off = dist(tip(app), seam_tip(c));
    assert_eq!(held, [true, true], "both hands hold the welder");
    assert!(tip_off < 0.002, "the tip is still at the seam: {tip_off}");
    call(app, "hand.work", json!({"player": 1, "on": true}));
    let mut working = Vec::new();
    for _ in 0..40 {
        step(app, 1);
        let i = tool_info(app, w);
        working.push(format!("{}/{}", i["working"], i["progress"]));
    }
    call(app, "hand.work", json!({"player": 1, "on": false}));
    step(app, 1);
    let two = connectors(app, "weld").len();
    // The control: player 2 lets go; the same work welds the next seam (the welder holds a
    // second rod; the first weld is where it was).
    call(app, "hand.grab", json!({"player": 2, "on": false}));
    step(app, 30);
    let d = [0.1, -0.1];
    plates(app, d, 0);
    step(app, 1);
    carry_tip(app, 1, "test_welder", seam_tip(d));
    call(app, "hand.work", json!({"player": 1, "on": true}));
    step(app, 40);
    call(app, "hand.work", json!({"player": 1, "on": false}));
    step(app, 1);
    let one = connectors(app, "weld").len() - two;
    assert_eq!(one, 1, "the control welds with one hand: {}", tool_info(app, w));
    assert_eq!(two, 1, "two hands hold it, player 1 holds work: working/progress by tick {working:?}");
}

/// The F key: pressed it is `use` (ignored by a hand holding a tool), held it is `work`.
#[test]
fn the_f_key_held_works_the_tool() {
    let mut e = tool_engine("key");
    let app = &mut e.app;
    plates(app, A, 0);
    let w = tool_at(app, "test_welder", [0.08, 0.2], 0, 0.0);
    call(app, "tool.load", json!({"tool": w, "kind": "test_rod"}));
    step(app, 1);
    take(app, 1, [0.037, 0.2], 0);
    carry_tip(app, 1, "test_welder", seam_tip(A));
    call(app, "input.press", json!({"key": gravivarg::hand::WORK_KEY}));
    step(app, 5);
    assert_eq!(hand(app, 1)["held"].as_array().unwrap().iter().filter(|c| *c == "work").count(), 1, "{}", hand(app, 1));
    assert_eq!(tool_info(app, w)["progress"], json!(5));
    step(app, 25);
    call(app, "input.release", json!({"key": gravivarg::hand::WORK_KEY}));
    step(app, 1);
    assert_eq!(connectors(app, "weld").len(), 1, "welded with F held 30 ticks");
    assert!(!hand(app, 1)["held"].as_array().unwrap().iter().any(|c| c == "work"));
}

// ------------------------------------------------------------------------------------ agents

/// `tool.use {on}` works only on what includes that body; its params are checked, and a tool
/// and what it shows are not buildable (joint.make refuses them, with a hint).
#[test]
fn tool_use_on_a_body_and_what_a_tool_is_not() {
    let mut e = tool_engine("agents");
    let app = &mut e.app;
    let (p, _) = plates(app, A, 1);
    let far = spawn(app, "test_plate", [0.3, 0.3], 1);
    let w = tool_at(app, "test_welder", seam_tip(A), 1, 0.0);
    call(app, "tool.load", json!({"tool": w, "kind": "test_rod", "count": 2}));
    step(app, 1);
    call(app, "tool.use", json!({"tool": w, "on": far, "ticks": 2}));
    step(app, 2);
    assert_eq!(note(app, w), format!("{far} is not at the tip"));
    call(app, "tool.use", json!({"tool": w, "on": p}));
    step(app, 30);
    assert_eq!(connectors(app, "weld").len(), 1, "on a plate at the tip");
    // Params.
    refused(app, "tool.use", json!({"tool": p}), gv_core::codes::BAD_STATE);
    refused(app, "tool.use", json!({"tool": w, "ticks": 0}), gv_core::codes::INVALID_PARAMS);
    refused(app, "tool.use", json!({"tool": w, "ticks": 601}), gv_core::codes::INVALID_PARAMS);
    refused(app, "tool.load", json!({"tool": w, "kind": "test_screw"}), gv_core::codes::INVALID_PARAMS);
    refused(app, "tool.load", json!({"tool": w, "kind": "test_rod", "count": 3}), gv_core::codes::BAD_STATE);
    refused(app, "tool.info", json!({"tool": p}), gv_core::codes::BAD_STATE);
    // Not buildable: neither the tool nor what it shows.
    let err = refused(app, "joint.make", json!({"kind": "weld", "a": w, "b": p, "at": seam_tip(A)}), gv_core::codes::BAD_STATE);
    assert!(err.data["hint"].as_str().unwrap().contains("tool.Tool"), "{err:?}");
    step(app, 1);
    let shown = app.world.store::<Shown>().iter().map(|(e, _)| e).next().expect("the rod left is drawn");
    refused(app, "joint.make", json!({"kind": "weld", "a": shown, "b": p, "at": seam_tip(A)}), gv_core::codes::BAD_STATE);
    // A tool whose def the kit does not have does nothing, and says so.
    call(app, "entity.patch", json!({"entity": w, "component": "tool.Tool", "pointer": "/def", "value": "no_such_tool"}));
    refused(app, "tool.use", json!({"tool": w}), gv_core::codes::BAD_STATE);
    call(app, "entity.patch", json!({"entity": w, "component": "tool.Tool", "pointer": "/working", "value": true}));
    step(app, 1);
    let i = tool_info(app, w);
    assert_eq!((i["known"].clone(), i["working"].clone()), (json!(false), json!(false)), "{i}");
    assert!(i["note"].as_str().unwrap().starts_with("unknown tool 'no_such_tool'"), "{i}");
}

/// The notes the other tests do not reach: a join that needs more than is loaded, an unjoin
/// with no room for what it would give back, a tool with no verbs worked, and a verb refused by
/// the method it goes through (build.spawn where a part is): each said as `tool_refused`.
#[test]
fn every_other_refusal_says_why() {
    let mut e = tool_engine("notes");
    let app = &mut e.app;
    let heard = ears(app, TOOL_SIGNALS);
    // Two bolts needed, one loaded (the bolt join comes before the screw join, both short; the
    // kit came with the first tool).
    let at = [0.1, -0.1];
    spawn(app, "test_plate", at, 1);
    spawn(app, "test_plate", at, 0);
    let d = tool_at(app, "test_driver", at, 2, 0.0);
    call(app, "world.set_resource", json!({"name": "tool.Kit", "pointer": "/tools/test_driver/verbs/2/join/uses/test_bolt", "value": 2}));
    call(app, "tool.load", json!({"tool": d, "kind": "test_bolt"}));
    call(app, "tool.load", json!({"tool": d, "kind": "test_nut"}));
    step(app, 1);
    work(app, d, 1);
    assert_eq!(note(app, d), "2 test bolt needed, 1 loaded");
    // No room for what an unjoin gives back: a cutter that holds one bolt and one nut, a bolt
    // in it, at a bolt a driver made (it spent a bolt and a nut).
    call(app, "world.set_resource", json!({"name": "tool.Kit", "pointer": "/tools/test_driver/verbs/2/join/uses/test_bolt", "value": 1}));
    work(app, d, 30);
    let bolt = connectors(app, "bolt");
    assert_eq!(bolt.len(), 1, "{}", tool_info(app, d));
    call(
        app,
        "world.set_resource",
        json!({"name": "tool.Kit", "pointer": "/tools/test_cutter", "value": {"tip": [0.02, 0.0], "reach": 0.004, "holds": {"test_bolt": 1, "test_nut": 1}, "verbs": [{"unjoin": {"kinds": ["bolt"], "ticks": 2, "returns": "loaded"}}]}}),
    );
    call(app, "build.delete", json!({"entity": d}));
    let c = tool_at(app, "test_cutter", at, 2, 0.0);
    call(app, "tool.load", json!({"tool": c, "kind": "test_bolt"}));
    step(app, 1);
    work(app, c, 2);
    assert_eq!(note(app, c), "no room in the tool for 1 test bolt");
    assert!(alive(app, bolt[0]));
    // A tool with no verbs, worked (tool.use refuses it; set working by hand data).
    call(app, "world.set_resource", json!({"name": "tool.Kit", "pointer": "/tools/test_wand/verbs", "value": []}));
    let w = tool_at(app, "test_wand", [0.5, 0.5], 1, 0.0);
    let err = refused(app, "tool.use", json!({"tool": w}), gv_core::codes::BAD_STATE);
    assert!(err.message.contains("no verbs"), "{err:?}");
    call(
        app,
        "entity.patch",
        json!({"entity": w, "component": "tool.Tool", "pointer": "", "value": {"def": "test_wand", "working": true, "left": 2}}),
    );
    step(app, 1);
    assert_eq!(note(app, w), "this tool has no verbs");
    step(app, 1);
    assert_eq!(tool_info(app, w)["working"], json!(false));
    // The method a verb goes through refuses it: the maker's tip inside a plate on its layer.
    let m = tool_at(app, "test_maker", [0.3, 0.3], 1, 0.0);
    spawn(app, "test_plate", [0.305, 0.3], 1);
    step(app, 1);
    work(app, m, 3);
    let n = note(app, m);
    assert!(!n.is_empty() && !n.starts_with("build.spawn"), "{n}");
    assert_eq!(tool_info(app, m)["progress"], json!(0));
    assert!(parts(app, "test_pellet").is_empty());
    let notes: Vec<String> = said(&heard, "tool_refused").into_iter().map(|x| x.2["note"].as_str().unwrap().to_string()).collect();
    assert_eq!(notes, ["2 test bolt needed, 1 loaded", "no room in the tool for 1 test bolt", "this tool has no verbs", n.as_str()]);
    eprintln!("NOTES the method's refusal: {n}");
}

/// A hand grabs a tool by its grip only where the tool fits: with a block where the grip would
/// put it, the hand holds it where it touched it.
#[test]
fn a_grab_holds_a_tool_where_it_is_when_its_grip_pose_is_taken() {
    let mut e = tool_engine("grab");
    let app = &mut e.app;
    // The world takes the packages' kit with its first tool: the grip is changed after it.
    let w = tool_at(app, "test_welder", [0.08, 0.2], 0, 0.0);
    call(app, "world.set_resource", json!({"name": "tool.Kit", "pointer": "/tools/test_welder/grip/at", "value": [-0.03, 0.0]}));
    spawn(app, "block", [0.09, 0.2], 0);
    step(app, 1);
    let before = pos(app, w);
    take(app, 1, [0.037, 0.2], 0);
    assert_eq!(hand(app, 1)["grip"]["target"], json!(w), "{}", hand(app, 1));
    assert!(dist(pos(app, w), before) < 1.0e-3, "held where it was: {:?} {:?}", pos(app, w), before);
    // Without the block, by the grip: 30 mm right of the hand.
    call(app, "hand.grab", json!({"on": false}));
    step(app, 1);
    let blocks = parts(app, "block");
    call(app, "build.delete", json!({"entity": blocks[0]}));
    call(app, "hand.grab", json!({"on": true}));
    step(app, 1);
    let h = ent(&hand(app, 1)["entity"]);
    assert_eq!(hand(app, 1)["grip"]["target"], json!(w));
    assert!(dist(pos(app, w), [pos(app, h)[0] + 0.03, pos(app, h)[1]]) < 1.5e-3, "{:?} hand {:?}", pos(app, w), pos(app, h));
}
