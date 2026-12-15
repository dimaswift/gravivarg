//! The part catalog and the body plugin as an agent meets them through the engine's API:
//! discover, the catalog, a spawn of every kind, body.info / set / define_material / destroy, the
//! editor, the hand, projects, bundles, and what a read may do. Where a doc or an error message
//! could send an agent the wrong way, a test here pins what it is told instead.
//! Runs natively and as wasm under node (`cargo wtest -p gravivarg --test agent_view`).
use gv_core::{ApiError, App, Entity, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step};
use std::path::{Path, PathBuf};

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

/// An empty folder for this test's packages (one per test and per target).
fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gravivarg_agent_view").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

/// `<root>/<id>/`: a package that depends on core, with `files` (paths relative to it).
fn package(root: &Path, id: &str, files: &[(&str, String)]) {
    let dir = root.join(id);
    write(&dir.join("package.toml"), &format!("[package]\nid = \"{id}\"\nversion = \"1.0.0\"\n\n[dependencies]\ncore = \">=0.1\"\n"));
    for (rel, text) in files {
        write(&dir.join(rel), text);
    }
}

fn nap() {
    #[cfg(not(target_os = "emscripten"))]
    std::thread::sleep(std::time::Duration::from_micros(100));
}

/// Frames without time passing until content is booted and every loading gate is open.
fn ready(e: &mut Engine) {
    for _ in 0..20_000 {
        assert_eq!(e.frame(0.0), Step::Continue);
        if e.booted() && e.app.loading_total() == 0 {
            // One more: the editor makes a scene's kit into parts in the frame after the gates open.
            assert_eq!(e.frame(0.0), Step::Continue);
            return;
        }
        nap();
    }
    panic!("never ready: {:?}", e.app.loading());
}

/// Paused nogpu engine set up like the game executable over the repo's packages and the ones
/// under `roots`, loaded, saves in memory. `scene`: None = the workshop, "none" = an empty world.
fn engine_over(roots: &[&Path], scene: Option<&str>) -> Engine {
    let repo = packages();
    let mut all: Vec<String> = vec![repo.display().to_string()];
    all.extend(roots.iter().map(|r| r.display().to_string()));
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--log=warn", "--paused", &format!("--packages={}", all.join(","))]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend(scene.map(|s| format!("--scene={s}")));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    ready(&mut e);
    assert_eq!(e.app.world.tick, 0, "paused: no ticks before the test steps");
    e
}

fn workshop() -> Engine {
    engine_over(&[], None)
}

fn shop_physics() -> Value {
    let path = packages().join("core/scenes/workshop.scene.json");
    let scene: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    scene["resources"]["physics.Settings"].clone()
}

/// Empty world without gravity: parts stay where they are put.
fn space_over(roots: &[&Path]) -> Engine {
    let mut e = engine_over(roots, Some("none"));
    call(&mut e.app, "physics.settings", shop_physics());
    call(&mut e.app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    e
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p.clone()).unwrap_or_else(|e| panic!("{m} {p}: {e}"))
}

fn err(app: &mut App, m: &str, p: Value) -> ApiError {
    match app.call(m, p.clone()) {
        Err(e) => e,
        Ok(r) => panic!("{m} {p} should be refused, it answered {r}"),
    }
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}")) as f32
}

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

fn kind_names(app: &mut App) -> Vec<String> {
    call(app, "build.catalog", json!({}))["kinds"].as_array().unwrap().iter().map(|k| k["kind"].as_str().unwrap().to_string()).collect()
}

fn component(app: &mut App, e: Entity, name: &str) -> Value {
    call(app, "entity.get", json!({"entity": e}))["components"].get(name).cloned().unwrap_or(Value::Null)
}

/// `a` is `b` within `rel` of it.
fn close(a: f32, b: f32, rel: f64) -> bool {
    (f64::from(a) - f64::from(b)).abs() <= rel * f64::from(b).abs()
}

/// Warnings and errors logged since `cursor` that say `word`. (The log is the process's: the
/// other tests of this file write to it too, so a test asks for a word only it uses, and a
/// failing test's panic message is not a warning of the engine.)
fn warnings(app: &mut App, cursor: u64, word: &str) -> Vec<String> {
    let r = call(app, "log.tail", json!({"level": "warn", "after": cursor, "limit": 1000}));
    let lines = r["records"].as_array().unwrap().iter().filter(|r| r["target"] != "panic");
    lines
        .map(|r| format!("{} {}", r["target"].as_str().unwrap_or(""), r["msg"].as_str().unwrap_or("")))
        .filter(|l| l.contains(word))
        .collect()
}

fn log_cursor(app: &mut App) -> u64 {
    call(app, "log.tail", json!({"limit": 1}))["cursor"].as_u64().unwrap_or(0)
}

/// The toolbox before the stage (the Rust `CATALOG` of commit 1a65921), in its order, less the
/// `screw` and `welder` items that went in stage 7 of ADR 0009 (the first was between the rope
/// and the anchor, the second after the motor).
const KINDS_BEFORE: [&str; 15] = [
    "gear_12", "gear_20", "gear_32", "rod_5", "rod_7", "rod_11", "crank", "wheel", "marble", "drum", "block", "weight", "rope", "anchor",
    "motor",
];

/// The devices of stage 6 C (rootless machine kinds of the core package), after them by their
/// order.
const DEVICES: [&str; 5] = ["battery", "electric_motor", "wire", "button", "lamp"];

/// The hand tools of stage 7 and what they use up (kind files of the core package), last.
const KIT: [&str; 6] = ["torch", "weld_rod", "screwdriver", "screw", "bolt", "nut"];

/// The catalog's kinds in order: the toolbox of before, the devices, the kit.
fn kinds_now() -> Vec<&'static str> {
    KINDS_BEFORE.iter().chain(&DEVICES).chain(&KIT).copied().collect()
}

// ------------------------------------------------------------------------------------ discover

/// `rpc.discover {group}` of the two groups an agent builds with: every method has a one-line
/// summary, closed params whose fields are documented, a declared result and an example; the
/// flags say what the method does.
#[test]
fn discover_describes_body_and_build_for_a_cold_agent() {
    let mut e = workshop();
    let app = &mut e.app;
    let mut flags = std::collections::BTreeMap::new();
    for group in ["body", "build"] {
        let d = call(app, "rpc.discover", json!({"group": group}));
        let methods = d["methods"].as_array().unwrap_or_else(|| panic!("{d}"));
        assert!(!methods.is_empty(), "{group}");
        for m in methods {
            let name = m["name"].as_str().unwrap();
            let summary = m["summary"].as_str().unwrap_or("");
            assert!(!summary.is_empty() && !summary.contains('\n') && summary.len() <= 200, "{name}: one-line summary, got {summary:?}");
            assert_eq!(m["params"]["additionalProperties"], json!(false), "{name}: params refuse unknown fields");
            for (field, schema) in m["params"]["properties"].as_object().into_iter().flatten() {
                assert!(schema["description"].as_str().is_some_and(|d| !d.is_empty()), "{name}.{field} has no doc");
            }
            assert!(m["result"].is_object(), "{name}: no declared result");
            assert!(!m["example"].is_null(), "{name}: no example");
            assert_eq!(m["scriptable"], json!(true), "{name}: scripts build too");
            flags.insert(name.to_string(), m["mutates"].as_bool().unwrap());
        }
    }
    let reads: Vec<&str> = flags.iter().filter(|(_, m)| !**m).map(|(n, _)| n.as_str()).collect();
    assert_eq!(reads, ["body.info", "body.materials", "build.catalog", "build.motors", "build.state"], "{flags:?}");
    for m in ["body.define_material", "body.set", "body.destroy", "body.copy", "build.spawn", "build.delete"] {
        assert_eq!(flags.get(m), Some(&true), "{m} changes the world");
    }
}

// ------------------------------------------------------------------------------------ the session

/// The toolbox is the one of before, every kind spawns and says what it is made of, a rod
/// becomes a copper one (mass, friction, look, in the components and in physics), and a wrong
/// name is answered with the right ones.
#[test]
fn an_agent_lists_the_catalog_spawns_every_kind_and_reads_its_body() {
    let mut e = space_over(&[]);
    let app = &mut e.app;
    let cat = call(app, "build.catalog", json!({}));
    assert_eq!(kind_names(app), kinds_now(), "the kinds of the Rust catalog in the same order, then the devices and the kit");
    assert!(cat.get("skipped").is_none_or(Value::is_null), "{}", cat["skipped"]);
    for k in cat["kinds"].as_array().unwrap() {
        let name = k["kind"].as_str().unwrap();
        if name == "rope" {
            assert_eq!((k["source"].clone(), k["package"].clone()), (json!("builtin"), json!(null)), "{k}");
        } else {
            assert_eq!(
                (k["source"].clone(), k["package"].clone()),
                (json!(format!("core:/prefabs/kinds/{name}.prefab.json")), json!("core")),
                "{k}"
            );
            // The file the catalog names is there to read.
            let info = call(app, "scene.prefab_info", json!({"prefab": k["source"]}));
            assert_eq!(info["doc"], k["doc"], "{name}");
        }
        assert!(k["doc"].as_str().is_some_and(|d| !d.is_empty()), "{name} has no doc");
    }
    let materials = call(app, "body.materials", json!({}));
    assert_eq!(materials["default"], "steel");
    let mut made = std::collections::BTreeMap::new();
    for (i, kind) in KINDS_BEFORE.iter().chain(&KIT).enumerate() {
        let r = call(app, "build.spawn", json!({"kind": kind, "pos": [-0.15 + 0.15 * (i % 3) as f32, 0.15], "layer": 1 + i / 3}));
        let root = ent(&r["entity"]);
        assert_eq!(r["entities"].as_array().unwrap().len(), if *kind == "rope" { 12 } else { 1 }, "{kind}");
        for part in r["entities"].as_array().unwrap() {
            let info = call(app, "body.info", json!({"entity": part}));
            let material = info["material"].as_str().unwrap_or_else(|| panic!("{kind}: no material: {info}"));
            assert!(materials["materials"].get(material).is_some() && info["known"] == true, "{kind}: {info}");
            assert!(f(&info["mass"]) > 0.0 && f(&info["friction"]) > 0.0 && f(&info["density"]) > 0.0, "{kind}: {info}");
            // The mass is the material's density times the stated volume, and physics has it.
            assert!(close(f(&info["mass"]), f(&info["density"]) * f(&info["volume"]), 1e-5), "{kind}: {info}");
            let physics = call(app, "physics.body", json!({"entity": part}));
            assert!(close(f(&physics["mass"]), f(&info["mass"]), 1e-6), "{kind}: physics {physics} body {info}");
            assert_eq!(component(app, ent(part), "build.Part")["kind"], json!(kind), "the spawn writes the kind");
        }
        made.insert(*kind, root);
    }

    // A rod made of copper.
    let rod = made["rod_7"];
    let steel = call(app, "body.info", json!({"entity": rod}));
    assert_eq!((steel["material"].as_str(), f(&steel["density"]), f(&steel["friction"])), (Some("steel"), 7850.0, 0.5), "{steel}");
    assert!(close(f(&steel["mass"]), 0.0137, 0.01), "body.md: a rod_7 weighs 13.7 g: {steel}");
    let copper = call(app, "body.set", json!({"entity": rod, "material": "copper"}));
    assert_eq!(
        (copper["material"].as_str(), f(&copper["density"]), f(&copper["friction"]), copper["look"].as_str()),
        (Some("copper"), 8960.0, 0.55, Some("pm/copper")),
        "{copper}"
    );
    assert!(close(f(&copper["mass"]), f(&steel["mass"]) * 8960.0 / 7850.0, 1e-6), "{copper}");
    assert!(close(f(&copper["inertia"]), f(&steel["inertia"]) * 8960.0 / 7850.0, 1e-5), "{copper}");
    assert!(close(f(&copper["mass"]), 0.0156, 0.01), "body.md: 15.6 g of copper: {copper}");
    assert_eq!(copper["center"], steel["center"]);
    assert_eq!(f(&component(app, rod, "physics.Collider")["friction"]), 0.55);
    assert_eq!(component(app, rod, "physics.MassProps")["mass"], copper["mass"]);
    assert_eq!(component(app, rod, "render.Visual")["material"], "pm/copper");
    let physics = call(app, "physics.body", json!({"entity": rod}));
    assert!(close(f(&physics["mass"]), f(&copper["mass"]), 1e-6), "{physics}");
    step(app, 2);
    assert_eq!(call(app, "body.info", json!({"entity": rod}))["mass"], copper["mass"], "the tick leaves it");
    let back = call(app, "body.set", json!({"entity": rod, "material": "steel"}));
    assert_eq!(back["mass"], steel["mass"], "steel again is the old mass, to the bit");

    // Wrong names.
    let bad = err(app, "build.spawn", json!({"kind": "gear_21", "pos": [0.0, 0.25], "layer": 7}));
    assert_eq!(bad.code, codes::INVALID_PARAMS, "{bad}");
    assert!(bad.data["similar"].as_array().is_some_and(|s| s.contains(&json!("gear_20"))) && bad.hint_text().is_some(), "{bad:?}");
    assert_eq!(bad.data["kinds"].as_array().map(Vec::len), Some(kinds_now().len()), "{bad:?}");
    let bad = err(app, "body.set", json!({"entity": rod, "material": "coper"}));
    assert_eq!((bad.code, bad.data["similar"].clone()), (codes::INVALID_PARAMS, json!(["copper"])), "{bad:?}");
    assert!(bad.data["materials"].as_array().is_some_and(|m| m.len() == 9) && bad.hint_text().is_some(), "{bad:?}");
    let bad = err(app, "body.set", json!({"entity": rod, "matrial": "copper"}));
    assert_eq!(bad.code, codes::INVALID_PARAMS, "{bad}");
    assert!(bad.data.to_string().contains("material"), "an unknown field is answered with the fields: {bad:?}");
}

/// At its first tick: defines `vars.name` as a material, makes `vars.part` of it and destroys
/// `vars.part`: all inside the tick, through the API a script has.
const MAKER: &str = r#"
function on_tick(self, dt)
	if self.vars.done then return end
	self.vars.done = true
	local d = gv.call("body.define_material", {
		name = self.vars.name, density = 917, friction = 0.05, look = "pm/glass",
		effects = { destroy = "shatter" }, tags = { "brittle" },
	})
	self.vars.replaced = d.replaced
	local info = gv.call("body.set", { entity = self.vars.part, material = self.vars.name })
	self.vars.mass = info.mass
	self.vars.friction = info.friction
	local _, e = gv.try_call("body.set", { entity = self.vars.part, material = "icee" })
	self.vars.similar = e and e.data and e.data.similar
	self.vars.destroy = gv.call("body.destroy", { entity = self.vars.part })
end
"#;

/// On the part: tells `vars.witness` what it hears of its end.
const MOURNER: &str = r#"
function on_destroyed(self, data)
	gv.signal(self.vars.witness, "report", {
		tick = gv.tick(), data = data, alive = gv.exists(self.entity),
		info = gv.call("body.info", { entity = self.entity }),
	})
end
"#;

const WITNESS: &str = r#"
function on_report(self, data)
	local reports = self.vars.reports or {}
	table.insert(reports, data)
	self.vars.reports = reports
end
"#;

/// A script defines a material, makes a part of it and destroys the part; the part's own
/// script hears `destroyed` with what it was while it can still read itself, and then it is gone.
#[test]
fn a_script_defines_a_material_and_a_part_hears_its_end() {
    let root = tmp("scripts");
    package(
        &root,
        "agentmod",
        &[("scripts/maker.lua", MAKER.into()), ("scripts/mourner.lua", MOURNER.into()), ("scripts/witness.lua", WITNESS.into())],
    );
    let mut e = space_over(&[&root]);
    let app = &mut e.app;
    let gear = spawn(app, "gear_20", [0.0, 0.1], 1);
    let pom = call(app, "body.info", json!({"entity": gear}));
    let witness = ent(&call(
        app,
        "entity.spawn",
        json!({"name": "witness", "components": {"script.Script": {"src": "agentmod:/scripts/witness.lua"}}}),
    )["entity"]);
    call(
        app,
        "entity.set",
        json!({"entity": gear, "components": {"script.Script": {"src": "agentmod:/scripts/mourner.lua", "vars": {"witness": witness}}}}),
    );
    let maker = json!({"script.Script": {"src": "agentmod:/scripts/maker.lua", "vars": {"name": "ice", "part": gear}}});
    let maker = ent(&call(app, "entity.spawn", json!({"name": "maker", "components": maker}))["entity"]);
    step(app, 3);
    let script = |app: &mut App, e: Entity| {
        let s = component(app, e, "script.Script");
        assert_eq!((s["enabled"].clone(), s["error"].clone()), (json!(true), json!(null)), "the script of {e} failed: {s}");
        s["vars"].clone()
    };
    let did = script(app, maker);
    assert_eq!((did["replaced"].clone(), did["similar"].clone()), (json!(false), json!(["ice"])), "{did}");
    assert_eq!(did["destroy"]["already"], json!(false), "{did}");
    assert!(close(f(&did["mass"]), f(&pom["mass"]) * 917.0 / 1410.0, 1e-5), "ice for POM: {did} was {pom}");
    let table = call(app, "body.materials", json!({}));
    assert_eq!(table["materials"]["ice"]["density"], json!(917.0), "{table}");
    assert_eq!(table["materials"].as_object().unwrap().len(), 10);
    let reports = script(app, witness)["reports"].as_array().cloned().unwrap_or_default();
    assert_eq!(reports.len(), 1, "announced once: {reports:?}");
    let r = &reports[0];
    assert_eq!(
        (r["alive"].clone(), r["data"]["material"].clone(), r["data"]["effect"].clone()),
        (json!(true), json!("ice"), json!("shatter")),
        "{r}"
    );
    assert_eq!(ent(&r["data"]["entity"]), gear, "{r}");
    assert_eq!((r["info"]["destroying"].clone(), r["info"]["material"].clone()), (json!(true), json!("ice")), "{r}");
    assert!(!app.world.is_alive(gear), "gone after the tick that announced it");
    let gone = err(app, "body.info", json!({"entity": gear}));
    assert_eq!(gone.code, codes::NOT_FOUND, "{gone}");
    assert!(gone.hint_text().is_some(), "{gone:?}");
}

// ------------------------------------------------------------------------------------ old users

fn view_ids(app: &mut App) -> Vec<String> {
    fn ids(v: &Value, out: &mut Vec<String>) {
        if let Some(id) = v["id"].as_str() {
            out.push(id.to_string());
        }
        for c in v["children"].as_array().into_iter().flatten() {
            ids(c, out);
        }
    }
    let t = call(app, "ui.tree", json!({}));
    let mut all = Vec::new();
    for v in t["views"].as_array().unwrap() {
        ids(v, &mut all);
    }
    all
}

fn parts_of(app: &mut App, kind: &str) -> Vec<Entity> {
    let st = call(app, "build.state", json!({}));
    st["parts"].as_array().unwrap().iter().filter(|p| p["kind"] == kind).map(|p| ent(&p["entity"])).collect()
}

/// What used the Rust catalog uses the registry: the scene's starter kit is parts before the
/// first tick, the parts panel shows the same kinds in the same order, the editor spawns and
/// duplicates, a hand spawns a part and a tool item, and each answers a wrong kind with the
/// kinds there are.
#[test]
fn the_kit_the_panel_the_editor_and_the_hand_use_the_catalog() {
    let mut e = workshop();
    let app = &mut e.app;
    assert_eq!(app.world.tick, 0);
    assert_eq!(app.world.store::<gravivarg::build::Kit>().len(), 0, "the starter kit is expanded in stasis");
    let kit = call(app, "build.state", json!({}))["parts"].as_array().unwrap().len();
    assert!(kit >= 10, "the starter kit: {kit} parts");
    for p in call(app, "build.state", json!({}))["parts"].as_array().unwrap() {
        let info = call(app, "body.info", json!({"entity": p["entity"]}));
        assert!(info["known"] == true && f(&info["mass"]) > 0.0, "{p}: {info}");
    }
    // The parts panel.
    let ids = view_ids(app);
    let shown: Vec<&str> = ids.iter().filter_map(|i| i.strip_prefix("parts.kind.")).collect();
    // The parts (the devices among them, after the rope, and what the tools use up), then the
    // hand tools: the tool items and the tools.
    let (parts, items) = KINDS_BEFORE.split_at(13);
    let used_up = ["weld_rod", "screw", "bolt", "nut"];
    let panel: Vec<&str> = parts.iter().chain(&DEVICES).chain(&used_up).chain(items).chain(&["torch", "screwdriver"]).copied().collect();
    assert_eq!(shown, panel, "the parts panel: the same kinds in the same order, the devices among the parts");
    // The editor.
    let g = ent(&call(app, "editor.spawn", json!({"kind": "gear_20", "layer": 3}))["entity"]);
    assert_eq!(component(app, g, "build.Part")["kind"], "gear_20");
    assert_eq!(component(app, g, "body.Body")["material"], "pom");
    let twin = ent(&call(app, "editor.duplicate", json!({"entity": g}))["entity"]);
    assert_eq!(
        (component(app, twin, "build.Part"), component(app, twin, "body.Body")),
        (component(app, g, "build.Part"), component(app, g, "body.Body"))
    );
    let bad = err(app, "editor.spawn", json!({"kind": "gear"}));
    assert!(
        bad.data["similar"].as_array().is_some_and(|s| s.len() == 3)
            && bad.data["kinds"].as_array().is_some_and(|k| k.len() == kinds_now().len()),
        "{bad:?}"
    );
    // The hand.
    let bad = err(app, "hand.spawn", json!({"kind": "rod"}));
    assert!(bad.data["similar"].as_array().is_some_and(|s| s.contains(&json!("rod_7"))), "{bad:?}");
    let (wheels, screws) = (parts_of(app, "wheel").len(), parts_of(app, "screw").len());
    call(app, "hand.move", json!({"to": [-0.1, 0.2]}));
    step(app, 30);
    call(app, "hand.spawn", json!({"kind": "wheel"}));
    step(app, 5);
    let hand = call(app, "hand.state", json!({}))["hands"][0].clone();
    assert_eq!(parts_of(app, "wheel").len(), wheels + 1, "hand.spawn: {hand}");
    call(app, "hand.move", json!({"to": [0.1, 0.2]}));
    step(app, 30);
    call(app, "hand.spawn", json!({"kind": "screw"}));
    step(app, 5);
    let hand = call(app, "hand.state", json!({}))["hands"][0].clone();
    assert_eq!(parts_of(app, "screw").len(), screws + 1, "hand.spawn of a consumable (a tool item until stage 7): {hand}");
    let screw = *parts_of(app, "screw").last().unwrap();
    assert_eq!(call(app, "body.info", json!({"entity": screw}))["material"], "steel");
}

/// A project keeps what its world made of its materials: a defined material and the bodies
/// made of it and of copper come back with `project.open`, and `project.new` starts from the
/// packages' table.
#[test]
fn a_project_round_trip_keeps_changed_materials() {
    let mut e = workshop();
    let app = &mut e.app;
    let rod = ent(&call(app, "editor.spawn", json!({"kind": "rod_7", "layer": 3}))["entity"]);
    let gear = ent(&call(app, "editor.spawn", json!({"kind": "gear_32", "layer": 4}))["entity"]);
    call(app, "body.define_material", json!({"name": "ice", "density": 917.0, "friction": 0.05, "look": "pm/glass", "tags": ["brittle"]}));
    let copper = call(app, "body.set", json!({"entity": rod, "material": "copper"}));
    let ice = call(app, "body.set", json!({"entity": gear, "material": "ice", "friction": 0.2}));
    let table = call(app, "world.resource", json!({"name": "body.Materials"}));
    let hash = app.state_hash_hex();
    call(app, "project.save", json!({"name": "icy"}));

    call(app, "project.new", json!({"name": "plain"}));
    let fresh = call(app, "body.materials", json!({}));
    assert!(
        fresh["materials"].get("ice").is_none() && fresh["materials"].as_object().unwrap().len() == 9,
        "a new world: the packages' table: {fresh}"
    );
    assert!(parts_of(app, "gear_32").iter().all(|g| component(app, *g, "body.Body")["material"] != "ice"));

    let opened = call(app, "project.open", json!({"name": "icy"}));
    assert_eq!(opened["warnings"], json!([]), "{opened}");
    assert_eq!(call(app, "world.resource", json!({"name": "body.Materials"})), table, "the table came back");
    assert_eq!(call(app, "body.info", json!({"entity": rod})), copper);
    assert_eq!(call(app, "body.info", json!({"entity": gear})), ice);
    assert_eq!(app.state_hash_hex(), hash, "the world is the saved one");
    step(app, 30);
    assert_eq!(call(app, "body.info", json!({"entity": rod}))["mass"], copper["mass"]);
}

// ------------------------------------------------------------------------------------ layering

/// One round body: a kind that is all in its file.
fn puck(order: Option<u32>) -> String {
    let meta = order.map_or(json!({}), |o| json!({"kind": {"order": o, "radius": 0.012}}));
    json!({
        "doc": "Rubber puck, radius 10 mm",
        "meta": meta,
        "components": {
            "body.Body": {"material": "rubber", "volume": 2.0e-6},
            "build.Part": {"sockets": [[0.0, 0.0]]},
            "physics.Collider": {"shape": {"circle": {"radius": 0.01}}},
            "physics.MassProps": {"mass": 0.0022, "center": [0.0, 0.0]},
            "physics.RigidBody": {"kind": "dynamic"},
        },
    })
    .to_string()
}

const JELLY_TABLE: &str = r#"{"materials": {"jelly": {"density": 1050, "friction": 0.9}}}"#;

/// The catalog is derived from the packages and is not state: a mod's kind is in the toolbox
/// (where its `order` puts it, from the mod's file) and the world's state hash is the one
/// without the mod. The materials table is state: a mod's material changes the hash and is in
/// the world's `body.Materials`.
#[test]
fn the_catalog_is_not_state_and_the_materials_table_is() {
    let plain = engine_over(&[], Some("none")).app.state_hash_hex();

    let kinds = tmp("mod_kinds");
    package(&kinds, "modkinds", &[("prefabs/kinds/puck.prefab.json", puck(Some(85)))]);
    let mut e = engine_over(&[&kinds], Some("none"));
    let app = &mut e.app;
    assert_eq!(app.state_hash_hex(), plain, "a kind file changes no state");
    let names = kind_names(app);
    let at = names.iter().position(|k| k == "puck").unwrap_or_else(|| panic!("no puck in {names:?}"));
    assert_eq!(
        (names.len(), names[at - 1].as_str(), names[at + 1].as_str()),
        (kinds_now().len() + 1, "wheel", "marble"),
        "order 85 is between 80 and 90: {names:?}"
    );
    let cat = call(app, "build.catalog", json!({}));
    let k = &cat["kinds"][at];
    assert_eq!(
        (k["source"].as_str(), k["package"].as_str(), k["doc"].as_str()),
        (Some("modkinds:/prefabs/kinds/puck.prefab.json"), Some("modkinds"), Some("Rubber puck, radius 10 mm")),
        "{k}"
    );
    assert_eq!(app.state_hash_hex(), plain, "reading the catalog changes no state");
    let p = spawn(app, "puck", [0.0, 0.1], 0);
    let info = call(app, "body.info", json!({"entity": p}));
    assert_eq!((info["material"].as_str(), f(&info["density"])), (Some("rubber"), 1100.0), "{info}");
    assert!(close(f(&info["mass"]), 1100.0 * 2.0e-6, 1e-6), "{info}");
    // The snapshot carries the part, not the catalog.
    call(app, "snapshot.save", json!({"slot": "kept"}));
    let h = app.state_hash_hex();
    call(app, "build.delete", json!({"entity": p}));
    call(app, "snapshot.load", json!({"slot": "kept"}));
    assert_eq!(app.state_hash_hex(), h);
    assert_eq!(kind_names(app).len(), kinds_now().len() + 1);

    let tables = tmp("mod_tables");
    package(&tables, "modtables", &[("tables/materials.json", JELLY_TABLE.into())]);
    let mut e = engine_over(&[&tables], Some("none"));
    let app = &mut e.app;
    assert_ne!(app.state_hash_hex(), plain, "the world's table is state");
    let table = call(app, "world.resource", json!({"name": "body.Materials"}));
    assert_eq!((table["materials"]["jelly"]["density"].clone(), table["default"].clone()), (json!(1050.0), json!("steel")), "{table}");
    assert_eq!(table["materials"].as_object().unwrap().len(), 10);
}

// ------------------------------------------------------------------------------------ bundles

/// workshop.md says how to add a kind: write `prefabs/kinds/<name>.prefab.json` into a package,
/// `assets.reload {}`, and read `build.catalog`. The only way an agent has to write a package
/// file through the API is a bundle (`bundle.new`, `bundle.write`), and bundles add no kinds
/// (bundles.md). The file is not dropped without a word: `build.catalog` lists it in `skipped`
/// with that rule, one warning names it, and `build.spawn` of its name says so in
/// `data.skipped`. The toolbox is the one without the bundle, and the file is still a prefab.
#[test]
fn a_kind_file_in_a_bundle_is_listed_as_skipped_with_the_rule() {
    let mut e = space_over(&[]);
    let plain = kind_names(&mut e.app);
    let before = log_cursor(&mut e.app);
    call(&mut e.app, "bundle.new", json!({"id": "kindbundle", "dependencies": {"core": ">=0.1"}}));
    call(&mut e.app, "bundle.write", json!({"path": "kindbundle:/prefabs/kinds/puck.prefab.json", "text": puck(Some(85))}));
    call(&mut e.app, "assets.reload", json!({}));
    ready(&mut e);
    let app = &mut e.app;
    // The file is there and is a prefab the engine reads.
    let info = call(app, "scene.prefab_info", json!({"prefab": "kindbundle:/prefabs/kinds/puck.prefab.json"}));
    assert_eq!(info["meta"]["kind"]["order"], json!(85), "{info}");
    let cat = call(app, "build.catalog", json!({}));
    assert_eq!(kind_names(app), plain, "a bundle adds no kind");
    let skipped = cat["skipped"].as_array().unwrap_or_else(|| panic!("no skipped in {cat}"));
    assert_eq!(skipped.len(), 1, "{cat}");
    assert_eq!(skipped[0]["file"], "kindbundle:/prefabs/kinds/puck.prefab.json");
    assert_eq!(skipped[0]["reason"], gravivarg::catalog::BUNDLE_KIND_REASON);
    assert!(skipped[0]["reason"].as_str().unwrap().contains("a bundle adds no kinds (docs/systems/bundles.md)"), "{cat}");
    let warned = warnings(app, before, "kindbundle");
    assert_eq!(warned.len(), 1, "one warning names the file: {warned:?}");
    let refusal = err(app, "build.spawn", json!({"kind": "puck", "pos": [0.0, 0.1]}));
    assert!(refusal.data["skipped"].to_string().contains("a bundle adds no kinds"), "{refusal:?}");
    // Asking again warns no more.
    call(app, "build.catalog", json!({}));
    step(app, 2);
    assert_eq!(warnings(app, before, "kindbundle").len(), 1);
}

/// The same for materials: `tables/materials.json` of a bundle is not read, and
/// `body.materials` lists it in `skipped` with the rule and what to use instead, with one
/// warning. The world's table is the one without the bundle.
#[test]
fn a_materials_table_in_a_bundle_is_listed_as_left_out_with_the_rule() {
    let mut e = space_over(&[]);
    let plain = call(&mut e.app, "body.materials", json!({}));
    assert_eq!(plain.get("skipped"), None, "{plain}");
    let before = log_cursor(&mut e.app);
    call(&mut e.app, "bundle.new", json!({"id": "tablebundle", "dependencies": {"core": ">=0.1"}}));
    call(&mut e.app, "bundle.write", json!({"path": "tablebundle:/tables/materials.json", "text": JELLY_TABLE}));
    call(&mut e.app, "assets.reload", json!({}));
    ready(&mut e);
    let app = &mut e.app;
    // The file is there to read.
    let listed = call(app, "assets.list", json!({"prefix": "tablebundle:/tables/"}));
    assert!(listed.to_string().contains("materials.json"), "{listed}");
    let table = call(app, "body.materials", json!({}));
    assert_eq!((&table["materials"], &table["default"]), (&plain["materials"], &plain["default"]), "a bundle adds no material");
    let skipped = table["skipped"].as_array().unwrap_or_else(|| panic!("no skipped in {table}"));
    assert_eq!(skipped.len(), 1, "{table}");
    assert_eq!(skipped[0]["file"], "tablebundle:/tables/materials.json");
    assert_eq!(skipped[0]["reason"], gravivarg::body::BUNDLE_TABLE_REASON);
    let reason = skipped[0]["reason"].as_str().unwrap();
    assert!(reason.contains("a bundle adds no materials (docs/systems/bundles.md)") && reason.contains("body.define_material"), "{reason}");
    assert_eq!(warnings(app, before, "tablebundle").len(), 1, "one warning names the file");
    let rod = spawn(app, "rod_7", [0.0, 0.1], 0);
    err(app, "body.set", json!({"entity": rod, "material": "jelly"}));
    // What the reason says to use instead works.
    call(app, "body.define_material", json!({"name": "jelly", "density": 1050.0, "friction": 0.9}));
    let info = call(app, "body.set", json!({"entity": rod, "material": "jelly"}));
    assert_eq!(info["resolved"], "jelly", "{info}");
    step(app, 2);
    assert_eq!(warnings(app, before, "tablebundle").len(), 1);
}

// ------------------------------------------------------------------------------------ reads

/// `body.materials` and `body.info` are reads in `rpc.discover` (`mutates: false`), and a read
/// leaves the state as it is (a panel may bind them, the control link lets them through while
/// the simulation is held). On a world whose table was written empty they answer from the table
/// the world is about to get and store nothing: the state hash after the read is the one
/// before it, and the next tick (its prefetch) gives the world that table.
#[test]
fn a_read_of_the_materials_leaves_the_state_hash_alone() {
    for (method, on_part) in [("body.materials", false), ("body.info", true)] {
        let mut e = space_over(&[]);
        let app = &mut e.app;
        let rod = spawn(app, "rod_7", [0.0, 0.1], 0);
        let d = call(app, "rpc.discover", json!({"method": method}));
        assert_eq!(
            (d["methods"][0]["name"].as_str(), d["methods"][0]["mutates"].as_bool()),
            (Some(method), Some(false)),
            "{method} is declared a read"
        );
        let filled = call(app, "body.materials", json!({}));
        call(app, "world.set_resource", json!({"name": "body.Materials", "value": {"default": "", "materials": {}}}));
        let before = app.state_hash_hex();
        let params = if on_part { json!({"entity": rod}) } else { json!({}) };
        let reply = call(app, method, params);
        assert_eq!(app.state_hash_hex(), before, "{method} (mutates: false) changed the state; it answered {reply}");
        assert_eq!(call(app, "world.resource", json!({"name": "body.Materials"})), json!({"default": "", "materials": {}}));
        // It answers as if the world had its table.
        if on_part {
            assert_eq!((reply["resolved"].as_str(), f(&reply["density"])), (Some("steel"), 7850.0), "{reply}");
        } else {
            assert_eq!((&reply["materials"], &reply["default"]), (&filled["materials"], &filled["default"]));
        }
        // The tick gives the world the table the read answered from.
        step(app, 1);
        let stored = call(app, "world.resource", json!({"name": "body.Materials"}));
        assert_eq!((&stored["materials"], &stored["default"]), (&filled["materials"], &filled["default"]));
    }
}
