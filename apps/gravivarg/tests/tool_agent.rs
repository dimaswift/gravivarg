//! What a cold agent reads (`rpc.discover`, tool.md, workshop.md, editor.md, ADR 0009 §6)
//! against what the engine does: the quick start works in the game's world, the examples name
//! what the game has, the docs describe the kit as it is and their links land, and "tool" means
//! one thing. Each test holds a defect stage 7's review found (the rules lens). Natively and as
//! wasm under node (`cargo wtest -p gravivarg --test tool_agent`).
mod stress;
mod tooling;
use gv_core::{App, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use std::f32::consts::FRAC_PI_2;
use stress::*;
use tooling::*;

/// The workshop start scene as the game boots it (the kit on its shelf), paused and loaded.
fn shop() -> Engine {
    let args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", &format!("--packages={}", packages().display())]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    assert_eq!(boots.as_deref(), Some(gravivarg::START_SCENE));
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        if i > 2 && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
    e
}

fn doc(rel: &str) -> String {
    let path = format!("{}/../../docs/{rel}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The catalog's row of `kind`, if there is one.
fn row(app: &mut App, kind: &str) -> Option<Value> {
    let c = call(app, "build.catalog", json!({}));
    c["kinds"].as_array().unwrap().iter().find(|k| k["kind"] == kind).cloned()
}

/// Two rod_7 end to end on layer 1 of the start scene's bench, at rest; the top of their seam.
fn rods_on_the_bench(app: &mut App) -> [f32; 2] {
    spawn(app, "rod_7", [-0.08, 0.0058], 1);
    spawn(app, "rod_7", [-0.0088, 0.0058], 1);
    step(app, 30);
    [-0.0444, 0.0118]
}

/// tool.md's quick start (`build.spawn` a tool, `tool.load`, `tool.use`, step, `tool.info`)
/// welds in the game's world, in the workshop's gravity: `tool.use` holds a tool no hand holds
/// still where it is while it works (`tool.Steady`). Stage 7's review: nothing held it, the
/// torch fell off the seam in the first ticks of work, and every `tool.use` test ran without
/// gravity (tooling's `tool_engine`), which hid it. The set-up check: the same calls without
/// gravity.
#[test]
fn tool_use_as_the_quick_start_says_welds_in_the_workshop() {
    // Set-up check: the same calls weld without gravity.
    let mut e = shop();
    let app = &mut e.app;
    let seam = rods_on_the_bench(app);
    // The start scene's `build.Workshop.scale` sets the gravity every tick: off, then none.
    call(app, "world.set_resource", json!({"name": "build.Workshop", "value": {"scale": null}}));
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let torch = tool_at(app, "torch", seam, 1, -FRAC_PI_2);
    call(app, "tool.load", json!({"tool": torch, "kind": "weld_rod", "count": 1}));
    call(app, "tool.use", json!({"tool": torch, "ticks": 60}));
    step(app, 60);
    assert_eq!(connectors(app, "weld").len(), 1, "set-up: without gravity the torch welds the seam ({})", note(app, torch));

    // The game's world: the workshop's gravity (0.981 m/s²).
    let mut e = shop();
    let app = &mut e.app;
    let seam = rods_on_the_bench(app);
    let torch = tool_at(app, "torch", seam, 1, -FRAC_PI_2);
    call(app, "tool.load", json!({"tool": torch, "kind": "weld_rod", "count": 1}));
    call(app, "tool.use", json!({"tool": torch, "ticks": 60}));
    step(app, 60);
    let tip = tool_info(app, torch)["tip"].clone();
    assert_eq!(
        connectors(app, "weld").len(),
        1,
        "tool.use (tool.md's quick start) welds nothing in the workshop: the torch fell (tip now {tip}, seam {seam:?}), note '{}'",
        note(app, torch)
    );
}

/// `rpc.discover {method: "tool.load"}`'s example loads a kind a tool of the game holds. Stage
/// 7's review: it was `{kind: "rod_5"}` (the api_results fixture's probe), and an agent that
/// copied it was refused ("tool 'torch' holds no rod 5").
#[test]
fn tool_load_example_names_what_a_packaged_tool_holds() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let d = call(app, "rpc.discover", json!({"method": "tool.load"}));
    let kind = d["methods"][0]["example"]["kind"].as_str().unwrap().to_string();
    let kit = call(app, "tool.kit", json!({}));
    let holders: Vec<&String> =
        kit["tools"].as_object().unwrap().iter().filter(|(_, t)| t["holds"].get(&kind).is_some()).map(|(n, _)| n).collect();
    assert!(
        !holders.is_empty(),
        "tool.load's example loads '{kind}', which no tool of the game holds (tools: {:?})",
        kit["tools"].as_object().unwrap().keys().collect::<Vec<_>>()
    );
}

/// tool.md says where a hand holds each core tool, and it is where its grip is: the torch "held
/// 13 mm in front of its back end", the screwdriver "held 12.5 mm in front of its back end"
/// (`grip.at` [-0.012, 0] and [-0.01, 0], inside the handle). Stage 7's review: it said "12 mm
/// behind its back end" and "10 mm behind", outside the tool.
#[test]
fn the_core_tools_are_held_where_tool_md_says() {
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let kit = call(app, "tool.kit", json!({}));
    let text = doc("systems/tool.md");
    for (tool, front_mm) in [("torch", 13.0f32), ("screwdriver", 12.5)] {
        let said = format!("held {front_mm} mm in front of its back end");
        assert!(text.contains(&said), "tool.md does not say '{said}' of the {tool}");
        assert!(!text.contains("mm behind its back end"), "tool.md still holds a tool behind its back end");
        let half = f(&kind_file(tool)["components"]["physics.Collider"]["shape"]["cuboid"]["half_extents"][0]);
        let at = f(&kit["tools"][tool]["grip"]["at"][0]);
        near(&format!("{tool}: grip.at x, m (tool.md: {said}; its back end is at -{half})"), at, -half + front_mm / 1000.0, 0.01);
    }
}

/// Every kind workshop.md's "## Tools" section names in its bullets is a tool (a kit) or an item
/// (`item` in `build.catalog`). Stage 7's review: it described the retired items as what the
/// workshop has ("**Screw** (used up)", "**Welder** (stays)"); there is no welder, and the
/// screw is the screwdriver's consumable.
#[test]
fn workshop_md_tools_are_tools_or_items() {
    let text = doc("systems/workshop.md");
    let section: String =
        text.split("\n## Tools\n").nth(1).expect("workshop.md has a '## Tools' section").split("\n## ").next().unwrap().to_string();
    let mut e = engine(Rig::Workshop);
    let app = &mut e.app;
    let mut wrong = Vec::new();
    for line in section.lines().filter(|l| l.starts_with("- **")) {
        let name = line.trim_start_matches("- **").split("**").next().unwrap();
        // The bullets that name kinds: one word ("Screw", "Welder"), or "Anchor / motor".
        for word in name.split(" / ").map(|w| w.trim().to_lowercase()) {
            if word.contains(' ') || word.ends_with('.') {
                continue;
            }
            match row(app, &word) {
                Some(r) if r["item"] == json!(true) || !r["kit"].is_null() => {}
                Some(r) => wrong.push(format!("{word}: a kind that is neither an item nor a tool ({r})")),
                None => wrong.push(format!("{word}: no such kind")),
            }
        }
    }
    assert!(wrong.is_empty(), "workshop.md's Tools section describes what the workshop no longer has: {wrong:?}");
}

/// Every link into the stage's docs (editor.md, tool.md) lands on a heading. Stage 7's review:
/// stage 7 renamed editor.md's "## Tools" to "## Edit modes", and workshop.md still sent
/// readers to "the editor's stasis tools ([editor.md](editor.md#tools))".
#[test]
fn links_into_editor_md_and_tool_md_land_on_headings() {
    fn slug(h: &str) -> String {
        h.trim()
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '-' || *c == ' ' || *c == '_')
            .collect::<String>()
            .replace(' ', "-")
    }
    let dir = format!("{}/../../docs/systems", env!("CARGO_MANIFEST_DIR"));
    let mut bad = Vec::new();
    for target in ["editor.md", "tool.md"] {
        let heads: Vec<String> =
            doc(&format!("systems/{target}")).lines().filter(|l| l.starts_with('#')).map(|l| slug(l.trim_start_matches('#'))).collect();
        let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|d| d.unwrap().path()).collect();
        files.sort();
        for path in files.into_iter().filter(|p| p.extension().is_some_and(|x| x == "md")) {
            let text = std::fs::read_to_string(&path).unwrap();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            let needle = if name == target { "](#".to_string() } else { format!("]({target}#") };
            for (i, line) in text.lines().enumerate() {
                let mut rest = line;
                while let Some(at) = rest.find(&needle) {
                    let anchor: String = rest[at + needle.len()..].chars().take_while(|c| *c != ')').collect();
                    if !heads.contains(&anchor) {
                        bad.push(format!("{name}:{}: {target}#{anchor}", i + 1));
                    }
                    rest = &rest[at + needle.len()..];
                }
            }
        }
    }
    assert!(bad.is_empty(), "links to headings that do not exist: {bad:?}");
}

/// ADR 0009 §6: the editor's tools became modes "so 'tool' means one thing" (a body a hand holds
/// and works), and the API says so: `build.catalog` marks the anchor and the motor `item` (no
/// row has a `tool` flag, and no item is a tool), and the editor's selection says `what:
/// "item"` of an anchor and `what: "tool"` of the torch. Stage 7's review: the catalog marked
/// the items `tool: true` (the torch and the screwdriver `tool: false`), and the selection said
/// `tool` of an anchor and `part` of the torch (agent-friction #156).
#[test]
fn tool_means_one_thing_in_the_api() {
    let mut e = shop();
    let app = &mut e.app;
    let mut wrong = Vec::new();
    let c = call(app, "build.catalog", json!({}));
    let mut items = Vec::new();
    for k in c["kinds"].as_array().unwrap() {
        if k.get("tool").is_some() {
            wrong.push(format!("build.catalog's row of {} has a `tool` flag: {k}", k["kind"]));
        }
        if k["item"] == json!(true) {
            items.push(k["kind"].as_str().unwrap().to_string());
            if !k["kit"].is_null() {
                wrong.push(format!("{} is an item and a tool: {k}", k["kind"]));
            }
        }
    }
    assert_eq!(items, ["anchor", "motor"], "the items");
    let q = call(app, "world.query", json!({"with": ["build.Part"], "include": ["build.Part"], "limit": 4096}));
    let mut seen = Vec::new();
    for x in q["entities"].as_array().unwrap() {
        let kind = x["components"]["build.Part"]["kind"].as_str().unwrap_or("").to_string();
        let want = match kind.as_str() {
            "anchor" | "motor" => "item",
            "torch" | "screwdriver" => "tool",
            _ => continue,
        };
        call(app, "editor.select", json!({"entity": x["entity"]}));
        let what = call(app, "editor.state", json!({}))["selected"]["what"].clone();
        let is_tool = app.world.has::<gravivarg::tool::Tool>(ent(&x["entity"]));
        if what != json!(want) || (want == "tool") != is_tool {
            wrong.push(format!("the editor's selection says what: {what} of the {kind} {} (a tool: {is_tool})", x["entity"]));
        }
        seen.push(kind);
    }
    seen.sort();
    seen.dedup();
    assert_eq!(seen, ["anchor", "motor", "screwdriver", "torch"], "the start scene's kit");
    assert!(wrong.is_empty(), "'tool' does not mean one thing: {wrong:?}");
}

/// The workshop doc (docs/systems/workshop.md, rule 6 of CLAUDE.md) describes the kit as it is:
/// no retired item ("**Screw** (used up)", "**Welder** (stays)"), and its links into editor.md
/// land on headings. Stage 7's review: both were there, the link `editor.md#tools` a heading
/// the editor's doc no longer has (it is "Edit modes" now).
#[test]
fn the_docs_describe_the_kit_as_it_is() {
    let root = format!("{}/../../docs/systems", env!("CARGO_MANIFEST_DIR"));
    let workshop = std::fs::read_to_string(format!("{root}/workshop.md")).unwrap();
    let editor = std::fs::read_to_string(format!("{root}/editor.md")).unwrap();
    let mut wrong = Vec::new();
    for retired in ["**Welder** (stays)", "**Screw** (used up)"] {
        if let Some(line) = workshop.lines().find(|l| l.contains(retired)) {
            wrong.push(format!("workshop.md describes a retired item: {line}"));
        }
    }
    // GitHub-style anchors of editor.md's headings.
    let anchors: Vec<String> = editor
        .lines()
        .filter(|l| l.starts_with('#'))
        .map(|l| {
            l.trim_start_matches('#')
                .trim()
                .to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-' || *c == '_')
                .collect::<String>()
                .replace(' ', "-")
        })
        .collect();
    for (n, line) in workshop.lines().enumerate() {
        let mut rest = line;
        while let Some(i) = rest.find("editor.md#") {
            let link = &rest[i + "editor.md#".len()..];
            let anchor: String = link.chars().take_while(|c| *c != ')').collect();
            if !anchors.contains(&anchor) {
                wrong.push(format!("workshop.md:{}: editor.md#{anchor} is no heading of editor.md", n + 1));
            }
            rest = &link[anchor.len()..];
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
