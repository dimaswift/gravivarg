//! The effects that are seen and that run (docs/systems/effect.md) against the project's rules
//! and through an agent's hands: one session through the engine's one API with its counts and
//! its state hash pinned (the same natively and in wasm), streams switched from hooks, what
//! `rpc.discover` says and declares, wrong input answered with a hint, and the sentences of
//! the documents that are checked against the code (orders of systems, the quick start).
//! (tests/effect_rules.rs holds the rules of the effects that are heard.)
//! `cargo test -p gravivarg --test effect_stream_rules`, `cargo wtest -p gravivarg --test effect_stream_rules`.
use gv_core::{App, Entity, Stage, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use std::path::{Path, PathBuf};

mod oracle;

const DT: f64 = 1.0 / 60.0;

// ------------------------------------------------------------------------------------ harness

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

fn doc(name: &str) -> String {
    let path = format!("{}/../../docs/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gravivarg_effect_stream_rules").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

fn package(root: &Path, id: &str, files: &[(&str, &str)]) {
    let dir = root.join(id);
    write(&dir.join("package.toml"), &format!("[package]\nid = \"{id}\"\nversion = \"1.0.0\"\n\n[dependencies]\ncore = \">=0.1\"\n"));
    for (rel, text) in files {
        write(&dir.join(rel), text);
    }
}

/// Paused nogpu engine set up like the game executable over the package folders `roots`, loaded.
fn engine_from(roots: &[PathBuf], scene: Option<&str>) -> Engine {
    let roots: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=off"].iter().map(|s| s.to_string()).collect();
    args.push(format!("--packages={}", roots.join(",")));
    args.extend(scene.map(|s| format!("--scene={s}")));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        let ready = scene == Some("none") || !e.app.world.find_by_name("bench").is_empty();
        if i > 2 && ready && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    assert_eq!(e.app.world.tick, 0, "paused: no ticks before the test steps");
    e
}

fn engine(scene: Option<&str>) -> Engine {
    engine_from(&[packages()], scene)
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn id(e: Entity) -> String {
    serde_json::to_value(e).unwrap().as_str().unwrap().to_string()
}

fn hash(app: &mut App) -> String {
    call(app, "snapshot.hash", json!({}))["hash"].as_str().unwrap().to_string()
}

fn discover(app: &mut App, method: &str) -> Value {
    call(app, "rpc.discover", json!({"method": method}))["methods"][0].clone()
}

// ------------------------------------------------------------------------------------ content

/// An effect with a sound, particles and a loop, authored as a package file.
const FLARE_TABLE: &str = r#"{
  "doc": "an effect authored as a package file",
  "effects": {
    "rev_flare": {
      "doc": "A magenta flare with a hum, authored as a file.",
      "sound": { "ref": "synth:clink?freq=2200", "volume": 0.3 },
      "loop": { "ref": "synth:hum?freq=120&harmonics=0.4", "volume": 0.25, "fade_in": 0.05, "fade_out": 0.1 },
      "particles": [
        { "count": 24, "life": 0.9, "speed": 0.35, "spread": 1.0, "gravity": 1.0, "drag": 1.0,
          "size": [0.006, 0.002], "color": [[1.0, 0.1, 0.9, 1.0], [0.6, 0.1, 1.0, 1.0]], "blend": "alpha", "shape": "dot", "stretch": 3.0 },
        { "count": 2, "life": 0.05, "speed": 0.0, "size": [0.03, 0.03],
          "color": [[3.0, 0.4, 3.0, 0.5], [3.0, 0.4, 3.0, 0.5]], "blend": "add", "shape": "puff" }
      ]
    }
  }
}"#;

/// The same effect through `effect.define`.
fn fountain() -> Value {
    json!({
        "name": "rev_fountain", "doc": "a green fountain",
        "sound": {"ref": "synth:clink?freq=1800", "volume": 0.4},
        "particles": [
            {"count": 40, "life": 1.2, "speed": 0.45, "spread": 0.9, "gravity": 1, "drag": 0.5, "size": [0.008, 0.003],
             "color": [[0.1, 1.0, 0.2, 1], [0.1, 0.6, 1.0, 1]], "blend": "alpha", "shape": "dot", "stretch": 2},
            {"count": 6, "life": 0.8, "speed": 0.05, "size": [0.02, 0.06], "gravity": -0.3,
             "color": [[4, 2, 0.5, 0.6], [1, 0.2, 0.1, 0]], "blend": "add", "shape": "puff"},
        ],
        "loop": {"ref": "synth:hum?freq=80", "volume": 0.3},
    })
}

/// On an entity with an `effect.Stream`: switches its own stream on at tick `on_at` with
/// `gv.patch`, and the stream of `other` at tick `call_at` with `gv.call("entity.patch")`.
const SWITCH: &str = r#"
function on_tick(self)
	local t = gv.tick()
	if t == self.vars.on_at then gv.patch(self, "effect.Stream", "/on", true) end
	if t == self.vars.call_at then
		gv.call("entity.patch", { entity = self.vars.other, component = "effect.Stream", pointer = "/on", value = true })
	end
end
"#;

/// Draws one sprite for one frame in every tick and keeps what `render.draw` answered: the
/// whole reply, or the message of the error.
const DRAWER: &str = r#"
function on_tick(self)
	local r, err = gv.try_call("render.draw", { sprites = { { pos = { 0, 0.1, 0.02 }, half_length = 0.01 } } })
	self.vars.told = r or (err and err.message) or "nothing"
end
"#;

// ------------------------------------------------------------------------------------ the agent

/// An agent's session through the engine's one API: discover, `render.draw` sprites, an
/// effect with particles and a loop from `effect.define` and from a package file, an emit, a
/// stream spawned on and one switched with `entity.patch` and from Luau, `effect.streams`, a
/// material with a new impact effect and a part dropped. Its counts and its state hash are
/// pinned: the hash was the one the native headless engine gave for this session through gv-mcp
/// (and, until stage 7 put the tool shelf and its kit into the start scene, the wasm build under
/// node and in headless Chrome too; since then this test holds it, natively and in wasm, and
/// stage 7's review changed it with the kit's table: below); the counts are
/// those of the shipped table as it is tuned now (what a stream holds is no particle of a
/// burst).
#[test]
fn an_agent_session_counts_what_the_real_engines_counted() {
    let root = tmp("session");
    package(&root, "revstage3", &[("tables/effects.json", FLARE_TABLE)]);
    let mut e = engine_from(&[packages(), root], None);
    let app = &mut e.app;

    // discover: what the engine says about itself
    let methods = app.api.infos().count();
    println!("{methods} methods without the control plane's own");
    assert_eq!(methods, 232, "docs/ARCHITECTURE.md: 232 methods in the game build");
    for (m, host, mutates, scriptable) in [
        ("effect.emit", false, false, true),
        ("effect.list", true, false, false),
        ("effect.info", true, false, false),
        ("effect.recent", true, false, false),
        ("effect.stats", true, false, false),
        ("effect.streams", true, false, false),
        ("effect.define", false, false, false),
        ("render.draw", false, true, true),
        ("render.stats", true, false, false),
        ("audio.status", true, false, false),
        ("audio.voices", true, false, false),
    ] {
        let i = app.api.info(m).unwrap_or_else(|| panic!("{m}"));
        assert_eq!((i.host, i.mutates, i.scriptable), (host, mutates, scriptable), "{m}: host, mutates, scriptable");
    }
    let stream = call(app, "world.schemas", json!({"names": ["effect.Stream"]}));
    let text = stream.to_string();
    for field in ["effect", "on", "strength", "pitch", "rate", "offset", "dir", "drive"] {
        assert!(text.contains(&format!("\"{field}\"")), "effect.Stream's schema names no `{field}`: {text}");
    }
    assert!(text.contains("\"additionalProperties\":false"), "{text}");

    // the package file was read
    let list = call(app, "effect.list", json!({}));
    assert_eq!(list["effects"].as_array().unwrap().len(), 28, "27 shipped (effect.md) and rev_flare");
    let flare = call(app, "effect.info", json!({"name": "rev_flare"}));
    assert_eq!(flare["file"], "revstage3:/tables/effects.json");
    assert_eq!(flare["particles"].as_array().unwrap().len(), 2);
    assert_eq!(flare["loop"]["ref"], "synth:hum?freq=120&gain=0.5&harmonics=0.4&seed=1");

    // sprites of one's own
    let drawn = call(
        app,
        "render.draw",
        json!({"sprites": [
            {"pos": [0.0, 0.1, 0.02], "half_length": 0.02, "shape": "dot", "color": [1, 0.1, 0.1, 1]},
            {"pos": [0.12, 0.1, 0.02], "half_length": 0.03, "half_width": 0.006, "axis": [1, 1], "shape": "spark", "color": [8, 4, 1, 1], "blend": "add"},
        ], "seconds": 0}),
    );
    assert_eq!((drawn["sprites"].as_u64(), drawn["total_sprites"].as_u64()), (Some(2), Some(2)), "{drawn}");

    // the session
    let defined = call(app, "effect.define", fountain());
    assert_eq!(defined["replaced"], false);
    assert_eq!(defined["effect"]["file"], "api");
    let weld = ent(&call(
        app,
        "entity.spawn",
        json!({"name": "weld", "components": {"core.Transform2D": {"pos": [0.1, 0.05]}, "physics.DepthLayer": {"index": 1},
            "effect.Stream": {"effect": "arc", "on": true, "rate": 60, "dir": [-0.5, 1]}}}),
    )["entity"]);
    let flare = ent(&call(
        app,
        "entity.spawn",
        json!({"name": "flare", "components": {"core.Transform2D": {"pos": [-0.12, 0.09], "rot": 0.4}, "physics.DepthLayer": {"index": 1},
            "effect.Stream": {"effect": "rev_flare", "on": false, "rate": 7.5, "strength": 0.5}}}),
    )["entity"]);
    assert_eq!(
        call(app, "effect.emit", json!({"effect": "rev_fountain", "pos": [0.0, 0.12], "layer": 1, "strength": 1, "dir": [0, 1]})),
        json!({"emitted": true})
    );
    step(app, 30);
    // effect.md, "Quick start": on, emissions 30, loop {state: "paused", would: "held", volume 0.16, pitch 1}
    let s = call(app, "effect.streams", json!({"entity": weld}))["streams"][0].clone();
    assert_eq!((s["on"].as_bool(), s["emissions"].as_u64(), s["known"].as_bool()), (Some(true), Some(30), Some(true)), "{s}");
    assert_eq!((s["loop"]["state"].as_str(), s["loop"]["would"].as_str()), (Some("paused"), Some("held")), "{s}");
    assert_eq!((s["loop"]["volume"].as_f64(), s["loop"]["pitch"].as_f64()), (Some(f64::from(0.16f32)), Some(1.0)), "{s}");
    call(app, "entity.patch", json!({"entity": weld, "component": "effect.Stream", "pointer": "/on", "value": false}));
    let lua = |e: Entity| {
        format!("return gv.call('entity.patch', {{entity = '{}', component = 'effect.Stream', pointer = '/on', value = true}})", id(e))
    };
    call(app, "script.eval", json!({"code": lua(flare)}));
    step(app, 5);
    let s = call(app, "effect.streams", json!({"entity": weld}))["streams"][0].clone();
    assert_eq!((s["on"].as_bool(), s["emissions"].as_u64(), s["loop"]["state"].as_str()), (Some(false), Some(30), Some("off")), "{s}");
    call(app, "script.eval", json!({"code": lua(weld)}));
    let glass = call(app, "body.materials", json!({}))["materials"]["glass"].clone();
    assert_eq!(glass["effects"]["impact"], "impact_glass");
    let mut made = glass.clone();
    made["name"] = json!("glass");
    made["effects"]["impact"] = json!("rev_fountain");
    call(app, "body.define_material", made);
    let marble = ent(&call(app, "build.spawn", json!({"kind": "marble", "pos": [-0.05, 0.25], "layer": 1}))["entity"]);
    step(app, 62);

    let st = call(app, "effect.stats", json!({}));
    let rows: Vec<(String, u64)> = call(app, "effect.streams", json!({}))["streams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["effect"].as_str().unwrap().to_string(), s["emissions"].as_u64().unwrap()))
        .collect();
    let hit = call(app, "effect.recent", json!({"limit": 256}))["bursts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["source"] == "impact" && b["entity"] == json!(marble))
        .cloned()
        .expect("the marble hit the bench");
    let h = hash(app);
    println!(
        "tick {} hash {h}: total {} particles {} streams {} rows {rows:?} the marble's hit {hit}",
        app.world.tick, st["total"], st["particles"], st["streams"]
    );
    assert_eq!(app.world.tick, 97);
    // The torch of the start scene's kit has an arc of its own, off (stage 7): listed first.
    assert_eq!(rows, [("arc".to_string(), 0), ("arc".to_string(), 92), ("rev_flare".to_string(), 9)]);
    let n = |v: &Value| v.as_u64().unwrap();
    assert_eq!(
        (
            n(&st["total"]["emitted"]),
            n(&st["total"]["streamed"]),
            n(&st["total"]["particles"]),
            n(&st["total"]["dropped"]),
            n(&st["total"]["unknown"])
        ),
        (141, 101, 464, 0, 0),
        "92 emissions of the arc make a puff of smoke and two sparks each (its glow is held, not made); 34 bursts of the kit settling (38 before stage 7): {}",
        st["total"]
    );
    assert_eq!(
        (
            n(&st["particles"]["made"]),
            n(&st["particles"]["records_made"]),
            n(&st["particles"]["records"]),
            n(&st["particles"]["stream_records"])
        ),
        (464, 104, 83, 81),
        "{}",
        st["particles"]
    );
    assert_eq!(
        (n(&st["streams"]["emissions"]), n(&st["streams"]["started"]), n(&st["streams"]["on"]), n(&st["streams"]["streams"])),
        (101, 3, 2, 3),
        "{}",
        st["streams"]
    );
    assert_eq!(
        (hit["effect"].as_str(), hit["tick"].as_u64(), hit["particles"].as_u64()),
        (Some("rev_fountain"), Some(77), Some(22)),
        "{hit}"
    );
    assert_eq!(h, "a3fe84c8278c57b0", "the state hash of the same session, natively and in wasm (stage 7's review)");
    // It was e318e8e934afa325 when gv-mcp ran the session, before stage 4 of ADR 0009 gave
    // `build.Fastener` four more kinds, and 7549450a9b09202c from then (the fingerprint stored
    // next to that column changed and no other byte did: `oracle::hash_before_stage_4` held it
    // until stage 7). Stage 7 changed the start scene, the tool shelf and its kit, so neither
    // can be made again. Stage 7's review changed it once more, from 90774172fdd649b2 (gv-mcp's
    // native headless engine), with the counts above as they were: the kit's table, which the
    // world holds as its `tool.Kit`, gave the torch's load a point and the screwdriver's verbs
    // an effect.
}

/// A stream is switched from a script's hook with `gv.patch` and with `gv.call("entity.patch")`
/// (effect.md: "from a script too"), and one of an effect nobody has is state like any other:
/// the component does not ask the table.
#[test]
fn a_hook_switches_streams_and_the_component_does_not_ask_the_table() {
    let root = tmp("hook");
    package(&root, "revstage3", &[("scripts/switch.lua", SWITCH)]);
    let mut e = engine_from(&[packages(), root], Some("none"));
    let app = &mut e.app;
    let other = ent(&call(
        app,
        "entity.spawn",
        json!({"components": {"core.Transform2D": {"pos": [0.2, 0.1]}, "effect.Stream": {"effect": "nobody_has_this", "rate": 60}}}),
    )["entity"]);
    let own = ent(&call(
        app,
        "entity.spawn",
        json!({"components": {"core.Transform2D": {"pos": [0.0, 0.1]}, "effect.Stream": {"effect": "arc", "rate": 60},
            "script.Script": {"src": "revstage3:/scripts/switch.lua", "vars": {"on_at": 3, "call_at": 5, "other": id(other)}}}}),
    )["entity"]);
    step(app, 10);
    assert_eq!(call(app, "script.errors", json!({}))["errors"].as_array().map(Vec::len), Some(0));
    let of = |app: &mut App, e: Entity| call(app, "effect.streams", json!({"entity": e}))["streams"][0].clone();
    let (a, b) = (of(app, own), of(app, other));
    println!("own {a}\nother {b}");
    // hooks run at Tick 100 of the tick they name, the streams emit at PostTick 920 of it:
    // ticks 3..=9 and 5..=9. What a stream emits is counted from its component, whatever the
    // table has: the one of an effect nobody has emits too (its bursts make nothing).
    assert_eq!((a["on"].as_bool(), a["emissions"].as_u64()), (Some(true), Some(7)), "{a}");
    assert_eq!((b["on"].as_bool(), b["known"].as_bool(), b["emissions"].as_u64()), (Some(true), Some(false), Some(5)), "{b}");
    let st = call(app, "effect.stats", json!({}));
    println!("{} {}", st["total"], st["particles"]);
    assert_eq!(st["streams"]["emissions"].as_u64(), Some(12), "{}", st["streams"]);
}

// ------------------------------------------------------------------------------------ rules

/// Presentation is never state: no state hash may depend on whether frames run. `render.draw`
/// is scriptable; how many of its items are live (in the runtime `DebugDraw`, which a frame
/// empties and a tick does not) is something a hook is not told: inside a tick the reply has
/// no `total_lines`, `total_texts`, `total_sprites`. A hook that keeps what it was answered
/// has the same state with a frame after every tick and with none.
#[test]
fn the_state_does_not_depend_on_frames_when_a_hook_draws_sprites() {
    let run = |frames: bool| {
        let root = tmp(if frames { "draw_frames" } else { "draw_no_frames" });
        package(&root, "revstage3", &[("scripts/drawer.lua", DRAWER)]);
        let mut e = engine_from(&[packages(), root], Some("none"));
        let drawer = ent(&call(
            &mut e.app,
            "entity.spawn",
            json!({"components": {"script.Script": {"src": "revstage3:/scripts/drawer.lua"}}}),
        )["entity"]);
        for _ in 0..8 {
            step(&mut e.app, 1);
            if frames {
                assert_eq!(e.frame(DT), Step::Continue);
            }
        }
        assert_eq!(e.app.world.tick, 8, "the engine is paused: frames run no ticks");
        let vars = call(&mut e.app, "entity.get", json!({"entity": drawer}))["components"]["script.Script"]["vars"].clone();
        (hash(&mut e.app), vars)
    };
    let (watched, seen) = run(true);
    let (unwatched, unseen) = run(false);
    println!("a frame after every tick: {watched} {seen}\nno frame: {unwatched} {unseen}");
    assert_eq!(watched, unwatched, "the hook's state with a frame after every tick is {seen}, with no frame {unseen}");
    assert_eq!(seen, unseen);
    let told = &seen["told"];
    assert_eq!((told["sprites"].as_u64(), told.get("total_sprites"), told.get("total_lines")), (Some(1), None, None), "{told}");
}

/// `render.draw` and `render.stats` declare what they answer (`rpc.discover` has a `result`
/// for them, an agent program a return type), and what they answer is what they declare:
/// outside a tick `render.draw` tells the totals of what is live.
#[test]
fn render_draw_and_render_stats_declare_their_result() {
    let mut e = engine(Some("none"));
    let app = &mut e.app;
    let none: Vec<&str> = ["render.draw", "render.stats"].into_iter().filter(|m| discover(app, m).get("result").is_none()).collect();
    assert!(none.is_empty(), "no declared result (rpc.discover has no `result`): {none:?}");
    let r = call(app, "render.draw", json!({"sprites": [{"pos": [0, 0, 0], "half_length": 0.01}]}));
    println!("render.draw answers {r}");
    assert_eq!((r["sprites"].as_u64(), r["total_sprites"].as_u64()), (Some(1), Some(1)), "{r}");
    for (m, reply) in [("render.draw", r), ("render.stats", call(app, "render.stats", json!({})))] {
        let declared = app.api.info(m).unwrap().result.clone();
        let wrong = gv_core::conform::mismatches(&declared, &reply, true);
        assert!(wrong.is_empty(), "{m} answers what it does not declare: {wrong:?}");
    }
}

/// What `rpc.discover` says about `effect.emit` says that a burst is also seen: `strength`
/// decides how many particles there are (count x strength, none under a recipe's `from`),
/// `dir` where they fly and `layer` at which depth they are drawn. An agent that reads only
/// the method learns it.
#[test]
fn effect_emit_says_that_a_burst_is_seen() {
    let mut e = engine(Some("none"));
    let d = discover(&mut e.app, "effect.emit");
    let summary = d["summary"].as_str().unwrap().to_string();
    let fields = d["params"]["properties"].clone();
    let said = |s: &str| ["particle", "seen", "drawn", "sprite"].iter().any(|w| s.to_lowercase().contains(w));
    println!(
        "effect.emit: {summary}\n  strength: {}\n  dir: {}\n  layer: {}",
        fields["strength"]["description"], fields["dir"]["description"], fields["layer"]["description"]
    );
    assert!(said(&summary), "the summary of effect.emit does not mention what is seen: {summary}");
    for field in ["strength", "dir", "layer"] {
        let text = fields[field]["description"].as_str().unwrap_or_default();
        assert!(said(text), "effect.emit's `{field}` does not say what it does to what is seen: {text}");
    }
}

/// docs/systems/effect.md gives the range of a particle's colour as "rgb 0..16, a 0..1", the
/// same words as render.md has for a sprite, and both are held to it: `render.draw` and
/// `effect.define` refuse an alpha above 1 (and take a colour of 16 with alpha 1).
#[test]
fn a_particle_colour_has_the_range_the_document_gives() {
    assert!(doc("systems/effect.md").contains("linear rgba; rgb 0..16, a 0..1"), "effect.md no longer gives this range");
    let mut e = engine(Some("none"));
    let app = &mut e.app;
    let sprite = app.call("render.draw", json!({"sprites": [{"pos": [0, 0, 0], "half_length": 0.01, "color": [1, 1, 1, 1.5]}]}));
    assert!(sprite.is_err(), "render.draw takes a sprite with alpha 1.5");
    let mut effect = fountain();
    effect["particles"][0]["color"] = json!([[1, 1, 1, 1.5], [1, 1, 1, 0]]);
    let defined = app.call("effect.define", effect);
    println!(
        "effect.define with a colour of alpha 1.5: {}",
        defined.as_ref().map(|v| v["effect"]["particles"][0]["color"].to_string()).unwrap_or_else(|e| e.to_string())
    );
    assert!(defined.is_err(), "effect.define takes a colour with alpha 1.5 (effect.md: a 0..1)");
    let hint = defined.unwrap_err();
    assert!(hint.data.get("hint").is_some_and(|h| h.as_str().is_some_and(|h| !h.is_empty())), "refused without a hint: {hint}");
    let mut effect = fountain();
    effect["particles"][0]["color"] = json!([[16, 16, 16, 1], [0, 0, 0, 0]]);
    assert!(app.call("effect.define", effect).is_ok(), "the edges of the range are taken");
}

// ------------------------------------------------------------------------------------ checked

/// System orders are stated in one place (the constants of the effect module) and are what
/// effect.md, workshop.md, audio.md and render.md say.
#[test]
fn the_orders_of_the_systems_are_what_the_documents_say() {
    let e = engine(Some("none"));
    let systems = e.app.systems();
    let at = |stage: Stage, name: &str| {
        systems.iter().find(|s| s.stage == stage && s.name == name).map(|s| s.order).unwrap_or_else(|| panic!("{name}"))
    };
    let got = [
        ("effect.motion", at(Stage::Tick, "effect.motion")),
        ("effect.impacts", at(Stage::PostTick, "effect.impacts")),
        ("effect.destroyed", at(Stage::PostTick, "effect.destroyed")),
        ("effect.streams", at(Stage::PostTick, "effect.streams")),
        ("effect.sounds", at(Stage::Frame, "effect.sounds")),
        ("effect.loops", at(Stage::Frame, "effect.loops")),
        ("audio.update", at(Stage::Frame, "audio.update")),
        ("effect.particles", at(Stage::Frame, "effect.particles")),
        ("render.extract", at(Stage::Frame, "render.extract")),
    ];
    println!("{got:?}");
    assert_eq!(got.map(|(_, o)| o), [496, 880, 895, 920, -950, -940, -900, -10, 0]);
    let effect = doc("systems/effect.md");
    for row in [
        "| `effect.impacts` | PostTick 880 |",
        "| `effect.destroyed` | PostTick 895 |",
        "| `effect.streams` | PostTick 920 |",
        "| `effect.sounds` | Frame -950 |",
        "| `effect.loops` | Frame -940 |",
        "| `effect.particles` | Frame -10 |",
    ] {
        assert!(effect.contains(row), "effect.md has no row {row}");
    }
    assert!(doc("systems/workshop.md").contains("| PostTick 880, 895, 920, last; Frame -950, -940, -10 |"));
    // the scripts (PostTick 900) and body.remove (910) ran before the streams emit, and the
    // collection of the tick's bursts is the last system of PostTick but the clearing of events
    let post: Vec<(i32, &str)> = systems.iter().filter(|s| s.stage == Stage::PostTick).map(|s| (s.order, s.name.as_str())).collect();
    let pos = |name: &str| post.iter().position(|(_, n)| *n == name).unwrap_or_else(|| panic!("{name}: {post:?}"));
    assert!(
        pos("script.signals") < pos("body.remove")
            && pos("body.remove") < pos("effect.streams")
            && pos("effect.streams") < pos("effect.collect"),
        "{post:?}"
    );
}

/// Wrong input is refused with a message and a hint that say what to do, never with a panic.
#[test]
fn wrong_input_is_answered_with_a_hint() {
    let mut e = engine(Some("none"));
    let app = &mut e.app;
    let with = |at: &str, v: Value| {
        let mut f = fountain();
        *f.pointer_mut(at).unwrap_or_else(|| panic!("{at}")) = v;
        f
    };
    let mut extra = fountain();
    extra["particles"][0]["size_px"] = json!(3);
    let mut no_ref = fountain();
    no_ref["loop"] = json!({"volume": 0.3});
    let lone = ent(&call(app, "entity.spawn", json!({"components": {"core.Transform2D": {"pos": [0, 0]}}}))["entity"]);
    let stream = |v: Value| json!({"components": {"effect.Stream": v}});
    let cases: Vec<(&str, Value)> = vec![
        ("effect.define", with("/particles/0/count", json!(100000))),
        ("effect.define", with("/particles/0/life", json!(0))),
        ("effect.define", with("/particles/0/shape", json!("star"))),
        ("effect.define", with("/particles/0/blend", json!("additive"))),
        ("effect.define", with("/particles/0/color", json!([[1, 1, 1, 1], [99, 1, 1, 1]]))),
        ("effect.define", with("/particles/0/size", json!([0.008]))),
        ("effect.define", extra),
        ("effect.define", with("/loop/ref", json!("synth:nosuchkind"))),
        ("effect.define", with("/loop/volume", json!(9))),
        ("effect.define", no_ref),
        ("effect.define", with("/name", json!("Bad Name"))),
        ("effect.emit", json!({"effect": "arc", "pos": [0, 0], "strength": 2})),
        ("effect.emit", json!({"effect": "arc", "pos": [0, 0], "size": 2})),
        ("effect.info", json!({"name": "arcc"})),
        ("effect.streams", json!({"entity": lone})),
        ("effect.streams", json!({"entity": "999v0"})),
        ("effect.streams", json!({"limit": 0})),
        ("entity.spawn", stream(json!({"effect": "arc", "rate": 600}))),
        ("entity.spawn", stream(json!({"effect": "arc", "on": "yes"}))),
        ("entity.spawn", stream(json!({"on": true}))),
        ("entity.spawn", stream(json!({"effect": "arc", "speed": 3}))),
        ("entity.spawn", stream(json!({"effect": "arc", "dir": [0, 0]}))),
        ("entity.spawn", stream(json!({"effect": "arc", "drive": {"component": "physics.Velocity"}}))),
        ("entity.spawn", stream(json!({"effect": "arc", "drive": {"component": "physics.Velocity", "pointer": "angvel"}}))),
        ("entity.spawn", stream(json!({"effect": "", "rate": 1}))),
        ("render.draw", json!({"sprites": [{"pos": [0, 0, 0], "half_length": -1}]})),
        ("render.draw", json!({"sprites": [{"pos": [0, 0, 0], "half_length": 0.1, "shape": "star"}]})),
        ("render.draw", json!({"sprites": [{"pos": [0, 0], "half_length": 0.1}]})),
    ];
    let mut bare = Vec::new();
    for (m, p) in cases {
        match app.call(m, p.clone()) {
            Ok(r) => println!("{m} {p}\n  TAKEN: {r}"),
            Err(err) => {
                println!("{m}: {err}\n  hint: {}", err.hint_text().unwrap_or_default());
                if err.hint_text().is_none_or(|h| h.is_empty()) {
                    bare.push(format!("{m} {p}: {err}"));
                }
            }
        }
    }
    assert!(bare.is_empty(), "refused without a hint:\n{}", bare.join("\n"));
}

/// effect.md's quick start, line by line, on the workshop the game boots.
#[test]
fn the_quick_start_of_the_document_is_what_happens() {
    let mut e = engine(None);
    let app = &mut e.app;
    let list = call(app, "effect.list", json!({}));
    assert_eq!(list["effects"].as_array().unwrap().len(), 27, "27 effects");
    let glass = call(app, "effect.info", json!({"name": "impact_glass"}));
    println!("impact_glass: {glass}");
    assert_eq!(glass["sound"]["ref"].as_array().unwrap().len(), 3, "3 clink variants");
    assert!((glass["sound"]["volume"].as_f64().unwrap() - 0.37).abs() < 1e-6);
    assert_eq!(glass["particles"].as_array().unwrap().len(), 1);
    assert!((glass["particles"][0]["from"].as_f64().unwrap() - 0.25).abs() < 1e-6);
    assert_eq!(glass["used_by"], json!(["glass.impact"]));
    assert_eq!(
        call(app, "effect.emit", json!({"effect": "impact_metal", "pos": [0, 0.05], "strength": 0.6, "dir": [0, 1]})),
        json!({"emitted": true})
    );
    assert_eq!(call(app, "effect.emit", json!({"effect": "whatever", "pos": [0, 0.05]})), json!({"emitted": true}));
    let marble = ent(&call(app, "build.spawn", json!({"kind": "marble", "pos": [0, 0.2], "layer": 1}))["entity"]);
    step(app, 120);
    let recent = call(app, "effect.recent", json!({"limit": 8}));
    let hits: Vec<&Value> =
        recent["bursts"].as_array().unwrap().iter().filter(|b| b["entity"] == json!(marble) || b["other"] == json!(marble)).collect();
    println!("the marble: {hits:?}");
    let of = |name: &str| hits.iter().find(|b| b["effect"] == name).unwrap_or_else(|| panic!("no {name} in {hits:?}"));
    let (g, w) = (of("impact_glass"), of("impact_wood"));
    assert!((g["strength"].as_f64().unwrap() - 0.4).abs() < 0.05, "strength about 0.4: {g}");
    assert_eq!((g["particles"].as_u64(), w["particles"].as_u64()), (Some(2), Some(3)), "particles 2 and 3");
    let stats = call(app, "effect.stats", json!({}));
    for key in ["total", "impacts", "particles", "streams"] {
        assert!(stats.get(key).is_some(), "effect.stats has no {key}");
    }
}

/// tests/api_results.rs calls every method with its example on a world without streams, so
/// the rows of `effect.streams` (and a voice of a held loop in `audio.voices`) never meet
/// their declared type there. Here they do: streams that are held, driven, at fault, placed
/// nowhere and of an effect nobody has, on a running engine, and every reply of the readers
/// fits what it declares, every field declared.
#[test]
fn the_rows_of_the_readers_are_what_they_declare() {
    let tick = f64::from(1.0f32 / 60.0);
    let mut e = engine(None);
    let app = &mut e.app;
    let stream = |v: Value| json!({"core.Transform2D": {"pos": [0.1, 0.1], "rot": 0.5}, "effect.Stream": v});
    for c in [
        stream(json!({"effect": "arc", "on": true, "rate": 60})),
        stream(json!({"effect": "motor_hum", "on": true, "drive": {"component": "core.Transform2D", "pointer": "/rot", "scale": 1.0}})),
        stream(json!({"effect": "motor_hum", "on": true, "drive": {"component": "physics.Velocity", "pointer": "/angvel"}})),
        json!({"effect.Stream": {"effect": "arc", "on": true, "rate": 10}}),
        stream(json!({"effect": "nobody_has_this", "on": true, "rate": 5})),
        stream(json!({"effect": "arc", "on": false})),
    ] {
        call(app, "entity.spawn", json!({"components": c}));
    }
    call(app, "build.spawn", json!({"kind": "marble", "pos": [0, 0.2], "layer": 1}));
    call(app, "effect.emit", json!({"effect": "impact_metal", "pos": [0, 0.05], "strength": 0.6}));
    call(app, "sim.resume", json!({}));
    for _ in 0..60 {
        let before = e.app.world.tick;
        assert_eq!(e.frame(tick), Step::Continue);
        assert_eq!(e.app.world.tick, before + 1);
    }
    let app = &mut e.app;
    let streams = call(app, "effect.streams", json!({}));
    let states: Vec<String> = streams["streams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| format!("{} {} {}", s["effect"].as_str().unwrap(), s["loop"]["state"], s["drive"]["fault"]))
        .collect();
    println!("{states:?}\n{}", streams["streams"][1]);
    assert!(states.iter().any(|s| s.contains("\"held\"")), "no loop is held on a running engine: {states:?}");
    assert!(states.iter().any(|s| s.contains("physics.Velocity")), "no drive is at fault: {states:?}");
    let mut wrong = Vec::new();
    for (m, p) in [
        ("effect.streams", json!({})),
        ("effect.recent", json!({"limit": 256})),
        ("effect.stats", json!({})),
        ("effect.info", json!({"name": "arc"})),
        ("effect.list", json!({})),
        ("audio.voices", json!({})),
        ("audio.status", json!({})),
    ] {
        let declared = app.api.info(m).unwrap().result.clone();
        assert!(!declared.is_null(), "{m} declares no result");
        let reply = call(app, m, p);
        for w in gv_core::conform::mismatches(&declared, &reply, true) {
            wrong.push(format!("{m}: {w}"));
        }
    }
    let voices = call(app, "audio.voices", json!({}));
    println!("voices: {}", voices["voices"]);
    assert!(voices["voices"].as_array().unwrap().iter().any(|v| v["held"].is_string()), "no voice of a held loop: {voices}");
    assert!(wrong.is_empty(), "replies that are not what is declared:\n  {}", wrong.join("\n  "));
}

/// docs/systems/engine.md, "Stages / orders", names "the effect systems" one by one, the
/// three of the streams, the loops and the particles among them (`effect.streams` PostTick
/// 920, `effect.loops` Frame -940 and `effect.particles` Frame -10).
#[test]
fn engine_md_names_the_effect_systems() {
    let engine = doc("systems/engine.md");
    let at = engine.find("and the effect systems (").expect("engine.md lists the effect systems");
    let list: String = engine[at..].chars().take_while(|c| *c != ')').collect();
    let missing: Vec<&str> = ["effect.streams", "effect.loops", "effect.particles"].into_iter().filter(|s| !list.contains(s)).collect();
    assert!(missing.is_empty(), "engine.md's list of the effect systems has no {missing:?}: \"{}\"", list.replace('\n', " "));
}
