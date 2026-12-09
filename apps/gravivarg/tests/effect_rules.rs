//! Effects and the project's rules: what an agent meets (discover, list, define, drop,
//! destroy), the bundle rule, declared results, the order of the systems, and the documents
//! that state them. Runs natively and as wasm under node
//! (`cargo test -p gravivarg --test effect_rules`, `cargo wtest -p gravivarg --test effect_rules`).
use gv_core::{App, Entity, Stage, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use std::path::{Path, PathBuf};

const DT: f64 = 1.0 / 60.0;

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gravivarg_effect_rules").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

fn package(root: &Path, id: &str, files: &[(&str, String)]) {
    let dir = root.join(id);
    write(&dir.join("package.toml"), &format!("[package]\nid = \"{id}\"\nversion = \"1.0.0\"\n\n[dependencies]\ncore = \">=0.1\"\n"));
    for (rel, text) in files {
        write(&dir.join(rel), text);
    }
}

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
    assert_eq!(e.app.world.tick, 0);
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

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

/// Put a part where there is room for it: the first of a few spots above the bench.
fn drop_in(app: &mut App, kind: &str) -> Entity {
    let mut refused = Vec::new();
    for layer in [1, 2, 3] {
        for at in [[0.0, 0.2], [0.0, 0.3], [-0.2, 0.25], [0.2, 0.25], [-0.35, 0.2], [0.35, 0.2], [0.0, 0.45]] {
            match app.call("build.spawn", json!({"kind": kind, "pos": at, "layer": layer})) {
                Ok(r) => {
                    println!("{kind} at {at:?} layer {layer}");
                    return ent(&r["entity"]);
                }
                Err(e) => refused.push(e.to_string()),
            }
        }
    }
    panic!("no room for a {kind}: {refused:?}");
}

fn names(list: &Value) -> Vec<String> {
    list["effects"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect()
}

const PING: &str = r#"{"name": "ping", "sound": {"ref": ["synth:clink?freq=3200", "synth:clink?freq=3300&seed=2"], "volume": 0.5, "jitter": 0.05}, "doc": "a test ping"}"#;

fn ping() -> Value {
    serde_json::from_str(PING).unwrap()
}

// ------------------------------------------------------------------------------------ the agent

/// On a body: when it is destroyed it emits the effect its vars name, where it was.
const BOOM: &str = r#"
function on_destroyed(self, data)
	gv.call("effect.emit", { effect = self.vars.effect, pos = data.pos, strength = 0.5 })
end
"#;

/// Once, in its first tick: what a hook is told when it reaches for the methods that are not
/// its to call.
const PROBER: &str = r#"
function on_tick(self)
	if self.vars.done then return end
	self.vars.done = true
	local _, e1 = gv.try_call("effect.list", {})
	local _, e2 = gv.try_call("effect.define", { name = "fromhook", sound = { ref = "synth:thud" } })
	local r3, e3 = gv.try_call("effect.emit", { effect = "no_such_effect", pos = { 0, 0.1 } })
	self.vars.list = e1 and e1.message or "went through"
	self.vars.define = e2 and e2.message or "went through"
	self.vars.emit = e3 and e3.message or r3
end
"#;

fn flag(m: &Value, key: &str, default: bool) -> bool {
    m.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn bursts(app: &mut App) -> Vec<Value> {
    call(app, "effect.recent", json!({"limit": 256}))["bursts"].as_array().unwrap().clone()
}

/// The first burst a body made itself by hitting something.
fn first_hit(app: &mut App, body: Entity) -> Value {
    let id = serde_json::to_value(body).unwrap();
    let all = bursts(app);
    all.iter().find(|b| b["source"] == "impact" && b["entity"] == id).cloned().unwrap_or_else(|| panic!("{body:?} hit nothing: {all:?}"))
}

/// The session the brief asks for, through the engine's one API, as an agent that knows only
/// what `rpc.discover` and the docs say: discover, list the effects, drop parts and read
/// `effect.recent`, make a rod of copper and read the difference, define an effect with the
/// API and one in a package file, give a material a new impact effect, destroy a part from
/// Luau and emit an effect from its `on_destroyed`.
#[test]
fn an_agent_discovers_lists_drops_defines_and_destroys() {
    let root = tmp("session");
    let table = json!({"effects": {"chime": {"doc": "a package's own effect", "sound": {"ref": "synth:clink?freq=1800&decay=0.2", "volume": 0.4}}}});
    package(
        &root,
        "revpack",
        &[("tables/effects.json", table.to_string()), ("scripts/boom.lua", BOOM.into()), ("scripts/prober.lua", PROBER.into())],
    );
    let mut e = engine_from(&[packages(), root], None);
    let app = &mut e.app;

    // Discover: six methods, each usable cold (one-line summary, strict documented params, a
    // declared result), marked as the docs say.
    let d = call(app, "rpc.discover", json!({"group": "effect"}));
    let methods = d["methods"].as_array().unwrap();
    let marks: Vec<(String, bool, bool, bool, bool)> = methods
        .iter()
        .map(|m| {
            let name = m["name"].as_str().unwrap().to_string();
            let summary = m["summary"].as_str().unwrap();
            assert!(!summary.is_empty() && !summary.contains('\n'), "{name}: summary {summary:?}");
            assert_eq!(m["params"]["additionalProperties"], json!(false), "{name}: unknown fields are not refused: {}", m["params"]);
            for (field, schema) in m["params"]["properties"].as_object().into_iter().flatten() {
                assert!(schema["description"].as_str().is_some_and(|t| !t.is_empty()), "{name}.{field} has no doc");
            }
            assert!(m.get("result").is_some(), "{name} declares no result");
            (name, flag(m, "mutates", false), flag(m, "scriptable", true), flag(m, "host", false), flag(m, "no_rollback", false))
        })
        .collect();
    let want = |n: &str, mutates, scriptable, host, no_rollback| (n.to_string(), mutates, scriptable, host, no_rollback);
    assert_eq!(
        marks,
        vec![
            want("effect.define", false, false, false, true),
            want("effect.emit", false, true, false, false),
            // A host method is not a hook's to call: discover shows it as not scriptable.
            want("effect.info", false, false, true, false),
            want("effect.list", false, false, true, false),
            want("effect.recent", false, false, true, false),
            want("effect.stats", false, false, true, false),
            want("effect.streams", false, false, true, false),
        ]
    );

    // The effects: the 19 of the base game and the one of the package above it.
    let list = call(app, "effect.list", json!({}));
    let all = names(&list);
    assert_eq!(all.len(), 20, "{all:?}");
    let chime = list["effects"].as_array().unwrap().iter().find(|r| r["name"] == "chime").unwrap();
    assert_eq!((chime["package"].as_str(), chime["file"].as_str()), (Some("revpack"), Some("revpack:/tables/effects.json")));
    assert!(list.get("skipped").is_none(), "{list}");
    let glass = call(app, "effect.info", json!({"name": "impact_glass"}));
    assert_eq!(glass["used_by"], json!(["glass.impact"]));
    assert_eq!(glass["sound"]["ref"].as_array().unwrap().len(), 3);
    // A name that is nearly right says which one was meant.
    let miss = app.call("effect.info", json!({"name": "impact_glas"})).unwrap_err();
    assert_eq!(miss.data["similar"], json!(["impact_glass"]), "{miss} {}", miss.data);
    assert!(miss.hint_text().is_some_and(|h| h.contains("effect.list")), "{miss} {}", miss.data);
    // effect.emit answers the same for a known and an unknown name.
    let known = call(app, "effect.emit", json!({"effect": "impact_metal", "pos": [0, 0.05], "strength": 0.6}));
    let unknown = call(app, "effect.emit", json!({"effect": "no_such_effect", "pos": [0, 0.05], "strength": 0.6}));
    assert_eq!(known, unknown);
    assert_eq!(known, json!({"emitted": true}));

    // The quick start of effect.md: a marble dropped on the bench is glass on wood.
    call(app, "snapshot.save", json!({"slot": "start"}));
    let marble = spawn(app, "marble", [0.0, 0.2], 1);
    step(app, 120);
    let hit = first_hit(app, marble);
    assert_eq!(hit["effect"], "impact_glass", "{hit}");
    let strength = hit["strength"].as_f64().unwrap();
    assert!((0.3..0.5).contains(&strength), "the doc says about 0.4: {hit}");
    let at_once: Vec<String> =
        bursts(app).iter().filter(|b| b["tick"] == hit["tick"]).map(|b| b["effect"].as_str().unwrap().to_string()).collect();
    assert!(at_once.contains(&"impact_wood".to_string()), "the bench is heard too: {at_once:?}");
    println!("marble: tick {} strength {strength} pitch {}", hit["tick"], hit["pitch"]);

    // The same rod from the same place, of steel and of copper.
    let mut rods = Vec::new();
    for material in ["steel", "copper"] {
        call(app, "snapshot.load", json!({"slot": "start"}));
        assert!(bursts(app).is_empty(), "a restore forgets the bursts of the world before");
        let rod = drop_in(app, "rod_7");
        if material != "steel" {
            call(app, "body.set", json!({"entity": rod, "material": material}));
        }
        let info = call(app, "body.info", json!({"entity": rod}));
        step(app, 120);
        let hit = first_hit(app, rod);
        println!(
            "{material} rod: mass {} threshold {} -> {} strength {} pitch {} at tick {}",
            info["mass"], info["impact_threshold"], hit["effect"], hit["strength"], hit["pitch"], hit["tick"]
        );
        rods.push((info, hit));
    }
    let (steel, copper) = (&rods[0], &rods[1]);
    assert_eq!((steel.1["effect"].as_str(), copper.1["effect"].as_str()), (Some("impact_metal"), Some("impact_metal_bright")));
    let num = |v: &Value| v.as_f64().unwrap_or_else(|| panic!("no number: {v}"));
    assert!(num(&copper.1["strength"]) > num(&steel.1["strength"]), "the heavier rod is louder");
    assert!(num(&copper.1["pitch"]) < num(&steel.1["pitch"]), "the heavier rod is lower");
    let ratio = num(&copper.0["impact_threshold"]) / num(&steel.0["impact_threshold"]);
    assert!((ratio - 8960.0 / 7850.0).abs() < 1e-3, "the threshold follows the mass: {ratio}");

    // A new effect by the API and a material that names it for its hits; another material
    // names the package's effect.
    call(app, "snapshot.load", json!({"slot": "start"}));
    // The effects table is no state; the materials are.
    let h0 = app.state_hash_hex();
    let defined = call(app, "effect.define", ping());
    assert_eq!((defined["replaced"].as_bool(), defined["effect"]["file"].as_str()), (Some(false), Some("api")));
    assert_eq!(app.state_hash_hex(), h0, "effect.define changed the state hash");
    call(app, "body.define_material", json!({"name": "bell_bronze", "density": 8800.0, "friction": 0.5, "effects": {"impact": "ping"}}));
    assert_ne!(app.state_hash_hex(), h0, "body.define_material is state");
    call(
        app,
        "body.define_material",
        json!({"name": "crystal", "density": 2600.0, "friction": 0.4, "effects": {"impact": "chime", "destroy": "destroy_glass"}}),
    );
    assert_eq!(call(app, "effect.info", json!({"name": "ping"}))["used_by"], json!(["bell_bronze.impact"]));
    assert_eq!(call(app, "effect.info", json!({"name": "chime"}))["used_by"], json!(["crystal.impact"]));
    let bell = drop_in(app, "rod_7");
    call(app, "body.set", json!({"entity": bell, "material": "bell_bronze"}));
    let gem = spawn(app, "marble", [0.0, 0.2], 2);
    call(app, "body.set", json!({"entity": gem, "material": "crystal"}));
    // A threshold of the body's own, and the weight's again (body.md).
    let derived = call(app, "body.info", json!({"entity": bell}))["impact_threshold"].as_f64().unwrap();
    let stated = call(app, "body.set", json!({"entity": bell, "impact_threshold": 2.0}));
    assert_eq!(stated["impact_threshold"].as_f64(), Some(2.0), "{stated}");
    let collider = call(app, "entity.get", json!({"entity": bell}))["components"]["physics.Collider"]["impact_threshold"].clone();
    assert_eq!(collider.as_f64(), Some(2.0));
    let cleared = call(app, "body.set", json!({"entity": bell, "clear": ["impact_threshold"]}));
    assert_eq!(cleared["impact_threshold"].as_f64(), Some(derived), "{cleared}");
    let bad = app.call("body.set", json!({"entity": bell, "impact_threshold": -1.0})).unwrap_err();
    assert!(bad.hint_text().is_some_and(|h| !h.is_empty()), "{bad} {}", bad.data);
    println!("a threshold below zero: {bad}");
    step(app, 120);
    assert_eq!(first_hit(app, bell)["effect"], "ping");
    assert_eq!(first_hit(app, gem)["effect"], "chime");

    // A hook may emit and nothing else: it is told so.
    let c = json!({"script.Script": {"src": "revpack:/scripts/prober.lua"}});
    let prober = ent(&call(app, "entity.spawn", json!({"name": "prober", "components": c}))["entity"]);
    // Destroy the crystal marble from Luau; its own script emits the package's effect.
    call(
        app,
        "entity.set",
        json!({"entity": gem, "components": {"script.Script": {"src": "revpack:/scripts/boom.lua", "vars": {"effect": "chime"}}}}),
    );
    let before = call(app, "effect.recent", json!({}))["next"].clone();
    let code = format!("return gv.call('body.destroy', {{entity = '{}'}})", serde_json::to_value(gem).unwrap().as_str().unwrap());
    let r = call(app, "script.eval", json!({"code": code}));
    println!("body.destroy from Luau: {r}");
    step(app, 1);
    let told = call(app, "entity.get", json!({"entity": prober}))["components"]["script.Script"]["vars"].clone();
    println!("a hook is told: {told}");
    assert_eq!(told["emit"], json!({"emitted": true}), "{told}");
    assert_ne!(told["list"], "went through", "effect.list is a host method");
    assert_ne!(told["define"], "went through", "effect.define is control only");
    assert_eq!(call(app, "script.errors", json!({}))["errors"].as_array().map(Vec::len), Some(0));
    assert!(!app.world.is_alive(gem));
    let after = call(app, "effect.recent", json!({"after": before, "limit": 256}));
    let seen: Vec<(String, String)> = after["bursts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| (b["source"].as_str().unwrap().to_string(), b["effect"].as_str().unwrap().to_string()))
        .collect();
    println!("the tick of the destruction: {seen:?}");
    assert!(seen.contains(&("destroyed".into(), "destroy_glass".into())), "{seen:?}");
    assert!(seen.contains(&("api".into(), "chime".into())), "{seen:?}");
    // A frame starts the sounds; what is heard, in numbers.
    assert_eq!(e.frame(DT), Step::Continue);
    let app = &mut e.app;
    let after = call(app, "effect.recent", json!({"after": before, "limit": 256}));
    for b in after["bursts"].as_array().unwrap() {
        println!("  {} {} -> {} sound {} volume {} gain {}", b["source"], b["effect"], b["outcome"], b["sound"], b["volume"], b["gain"]);
    }
    let outcome = |source: &str, effect: &str| {
        let b = after["bursts"].as_array().unwrap().iter().find(|b| b["source"] == source && b["effect"] == effect).unwrap();
        b["outcome"].as_str().unwrap().to_string()
    };
    assert_eq!(outcome("destroyed", "destroy_glass"), "played");
    assert_eq!(outcome("api", "chime"), "played");
    let heard = call(app, "audio.render_offline", json!({"seconds": 0.5}));
    println!("rendered: {heard}");
    assert!(heard["peak"].as_f64().unwrap() > 0.01, "{heard}");
}

// ------------------------------------------------------------------------------------ defects

/// A bundle's `tables/effects.json` is left out with the reason "a bundle adds no effects
/// ...; use effect.define". An author who does that and goes on writing the bundle keeps the
/// effect: `bundle.new` / `bundle.write` mount the packages again, and what `effect.define`
/// added stays over the files' table (it goes when a table file itself is read again, with a
/// warning that names it).
#[test]
fn an_effect_defined_as_the_bundle_rule_says_outlives_the_next_bundle_write() {
    let mut e = engine(None);
    let app = &mut e.app;
    call(app, "bundle.new", json!({"id": "revfx", "dependencies": {"core": ">=0.1"}}));
    let table = json!({"effects": {"ping": {"sound": {"ref": "synth:clink?freq=3200"}}}});
    call(app, "bundle.write", json!({"path": "revfx:/tables/effects.json", "text": table.to_string()}));
    // The rule, as the agent is told it.
    let list = call(app, "effect.list", json!({}));
    let reason = list["skipped"][0]["reason"].as_str().unwrap_or_else(|| panic!("{list}")).to_string();
    assert!(reason.contains("use effect.define"), "{reason}");
    assert!(!names(&list).contains(&"ping".to_string()));
    // So the agent does that, and a material names the effect.
    call(app, "effect.define", ping());
    call(app, "body.define_material", json!({"name": "bell_bronze", "density": 8800.0, "friction": 0.5, "effects": {"impact": "ping"}}));
    assert_eq!(call(app, "effect.info", json!({"name": "ping"}))["used_by"], json!(["bell_bronze.impact"]));
    // ... and goes on writing the bundle: a file that has nothing to do with effects.
    let cursor = call(app, "log.tail", json!({"limit": 1}))["cursor"].clone();
    call(app, "bundle.write", json!({"path": "revfx:/README.md", "text": "# revfx\n"}));
    let said: Vec<String> = call(app, "log.tail", json!({"after": cursor, "limit": 100}))["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| format!("{} {} {}", r["level"], r["target"], r["msg"]))
        .collect();
    println!("the log after bundle.write: {said:?}");
    let material = call(app, "body.materials", json!({}))["materials"]["bell_bronze"]["effects"].clone();
    println!("bell_bronze still names: {material}");
    let info = app.call("effect.info", json!({"name": "ping"}));
    assert!(
        info.is_ok(),
        "effect.define's effect is gone after bundle.write of a README: {:?}",
        info.map_err(|e| format!("{e} {}", e.data))
    );
}

/// `audio.play` and `audio.status` answer more since effects play at a point (`voice` may be
/// null, `state`, `gain`, `pan`; `stats.point_plays`, `point_dropped`, `inaudible`), and they
/// declare it: `rpc.discover` shows the result, an agent program sees the return type, and
/// tests/api_results.rs holds every reply of the `audio` group to what is declared.
#[test]
fn the_audio_methods_this_stage_changed_declare_their_result() {
    let mut e = engine(None);
    let app = &mut e.app;
    let mut none = Vec::new();
    for method in ["audio.play", "audio.status"] {
        let d = call(app, "rpc.discover", json!({"method": method}));
        if d["methods"][0].get("result").is_none() {
            none.push(method);
        }
    }
    // What an agent gets instead: the reply itself, read from a call.
    let r = call(app, "audio.play", json!({"sound": "synth:clink", "pos": [0.0, 0.12]}));
    println!("audio.play {{pos}} answers {r}");
    let r = call(app, "audio.play", json!({"sound": "synth:clink", "pos": [900.0, 0.12]}));
    println!("audio.play far away answers {r}");
    assert!(none.is_empty(), "no declared result (rpc.discover has no `result`): {none:?}");
}

/// The docs give `effect.collect` as "PostTick, last" (effect.md, engine.md, workshop.md),
/// and it is: only the clearing of the tick's events runs after it (`audio.emitters` runs
/// before).
#[test]
fn effect_collect_is_the_last_system_of_post_tick_as_the_docs_say() {
    let e = engine(None);
    let post: Vec<(i32, String)> = e.app.systems().into_iter().filter(|s| s.stage == Stage::PostTick).map(|s| (s.order, s.name)).collect();
    let at = post.iter().position(|(_, n)| n == "effect.collect").expect("effect.collect");
    let later: Vec<&(i32, String)> = post[at + 1..].iter().filter(|(_, n)| !n.starts_with("core.clear_events<")).collect();
    assert!(later.is_empty(), "effect.collect ({}) is not last: after it run {later:?}", post[at].0);
}

/// The reason an agent reads for a bundle's effects table cites docs/systems/bundles.md, and
/// that document states the rule: its row on game registries names the effects table,
/// `effect.list` and `effect.define`.
#[test]
fn the_document_the_bundle_rule_cites_states_the_rule() {
    assert!(gravivarg::effect::BUNDLE_TABLE_REASON.contains("docs/systems/bundles.md"));
    let doc = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/systems/bundles.md"));
    let lines: Vec<&str> =
        doc.lines().filter(|l| l.contains("effects.json") || l.contains("effect.define") || l.contains("effect.list")).collect();
    assert!(!lines.is_empty(), "docs/systems/bundles.md never mentions tables/effects.json, effect.define or effect.list");
}
