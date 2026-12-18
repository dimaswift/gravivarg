//! What a cold agent reads (`rpc.discover`, the system docs, ADR 0009) against what the engine
//! does: the quick start works in the game's world, the examples name what the game has, the
//! docs describe the kit as it is, every method they name is one the engine has, every link
//! between them lands on a file and a heading, ARCHITECTURE.md's table of systems is what the
//! engine registers, "tool" means one thing, agent.md's worked example and its section on a
//! machine's own script run as written, and the docs' API tables name the fields the methods
//! declare. Natively and as wasm under node
//! (`cargo wtest -p gravivarg --test tool_agent`).
mod stress;
mod tooling;
use gv_core::{App, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use std::collections::BTreeSet;
use std::f32::consts::FRAC_PI_2;
use stress::*;
use tooling::*;

/// The workshop start scene as the game boots it (the kit on its shelf), paused and loaded.
fn shop() -> Engine {
    shop_with(&[])
}

/// [`shop`] with more package folders on `--packages` after the game's own.
fn shop_with(more: &[std::path::PathBuf]) -> Engine {
    let folders: Vec<String> = std::iter::once(packages()).chain(more.iter().cloned()).map(|p| p.display().to_string()).collect();
    let args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=warn", &format!("--packages={}", folders.join(","))]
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

/// The docs an agent reads to learn the API: every system doc and the architecture.
fn api_docs() -> Vec<(String, String)> {
    let dir = format!("{}/../../docs/systems", env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<_> =
        std::fs::read_dir(&dir).unwrap().map(|d| d.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
    files.sort();
    let mut docs: Vec<(String, String)> = files
        .iter()
        .map(|p| (format!("systems/{}", p.file_name().unwrap().to_string_lossy()), std::fs::read_to_string(p).unwrap()))
        .collect();
    docs.push(("ARCHITECTURE.md".to_string(), doc("ARCHITECTURE.md")));
    docs
}

/// Every `<word>.<word>` of a text whose first word is `groups`' (an API group), with its line:
/// not a file name (`effect.md`, `tools.json`), not a longer path (`app.world.insert`), not a
/// Rust call or path (`app.call(`, `world.tick::`).
fn dotted_names(text: &str, groups: &BTreeSet<String>) -> Vec<(usize, String)> {
    const FILES: [&str; 21] = [
        "md", "json", "rs", "toml", "lua", "luau", "png", "wav", "glb", "py", "glsl", "js", "mjs", "html", "txt", "ui", "theme", "scene",
        "prefab", "gvpk", "log",
    ];
    let word = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let b: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < b.len() {
            let before_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || "_./:-".contains(b[i - 1]));
            if !(before_ok && b[i].is_ascii_lowercase()) {
                i += 1;
                continue;
            }
            let g0 = i;
            while i < b.len() && (b[i].is_ascii_lowercase() || b[i] == '_') {
                i += 1;
            }
            if i + 1 >= b.len() || b[i] != '.' || !b[i + 1].is_ascii_lowercase() {
                continue;
            }
            let group: String = b[g0..i].iter().collect();
            let v0 = i + 1;
            let mut j = v0;
            while j < b.len() && word(b[j]) {
                j += 1;
            }
            let verb: String = b[v0..j].iter().collect();
            let longer = j + 1 < b.len() && b[j] == '.' && b[j + 1].is_ascii_alphanumeric();
            let rust = j < b.len() && (b[j] == '(' || (b[j] == ':' && b.get(j + 1) == Some(&':')));
            i = j;
            if groups.contains(&group) && !FILES.contains(&verb.as_str()) && !longer && !rust {
                out.push((n + 1, format!("{group}.{verb}")));
            }
        }
    }
    out
}

/// What the names in the docs that look like methods but are none are. Each must not be a
/// method (or the doc means the method) and must still be named by a doc (or it goes).
const NOT_METHODS: [(&str, &str); 26] = [
    ("app.call", "Rust: App::call, how a test calls a method"),
    ("assets.bytes_cached", "a perf.stats gauge"),
    ("assets.decode_ms", "a perf.stats gauge"),
    ("assets.in_flight", "a perf.stats gauge"),
    ("assets.queued", "a perf.stats gauge"),
    ("assets.sim_pending", "a perf.stats gauge"),
    ("audio.master_volume", "a settings key (settings.get / settings.set)"),
    ("body.rename", "a SolidCraft command (cooking.md)"),
    ("control.pump", "the frame's phase in which the control hub serves requests (gv_control::Hub::pump)"),
    ("editor.inspect", "a perf.stats span: the inspector's read-outs"),
    ("engine.hello", "the control link's first notification (control.md)"),
    ("joint.bend_boxes_refreshed", "a perf.stats gauge"),
    ("joint.bend_sync_all", "a perf.stats gauge"),
    ("joint.bends_alone", "a perf.stats gauge"),
    ("joint.bends_in_series", "a perf.stats gauge"),
    ("joint.series_one_by_one", "a perf.stats gauge"),
    ("physics.bodies", "a perf.stats gauge"),
    ("render.sprites", "a perf.stats gauge"),
    ("sim.paused", "a field of a panel's data source `sim` (sim.status), in ui.md's example"),
    ("sim.run", "the id of a button in ui.md's example panel"),
    ("sim.timescale", "a field of a panel's data source `sim` (sim.status), in ui.md's example"),
    ("world.take_runtime", "Rust: World::take_runtime"),
    ("world.tick", "Rust: the tick of the world (World::tick)"),
    ("control.log_push", "the control plane's own method (gv_control, only with --control)"),
    ("control.quit", "the control plane's own method (gv_control, only with --control)"),
    ("control.status", "the control plane's own method (gv_control, only with --control)"),
];

/// Methods that are gone, which the docs still name for an agent that knows the old name; each
/// answers METHOD_NOT_FOUND with the new one in `data.similar`.
const RETIRED: [(&str, &str); 1] = [("editor.tool", "editor.mode")];

/// Every `<group>.<verb>` the system docs and the architecture name is a method of the game's
/// API (`rpc.discover`, its built-ins included), a system (`app.systems`), or listed above as
/// what it is or as retired. A renamed or removed method is a doc that sends an agent to a
/// method that does not exist. (It caught `build.shift` in editor.md, the Rust function
/// `build::shift` written as if it were a method, and `power.source` / `power.load` /
/// `power.motor` / `power.switch` / `power.net` / `dock.socket` in editor.md's read-outs table,
/// fields of `power.info` and `dock.info` written as if they were methods.)
#[test]
fn every_method_the_docs_name_is_one_the_engine_has() {
    let mut e = shop();
    let app = &mut e.app;
    let mut known: BTreeSet<String> = app.api.infos().map(|i| i.name.to_string()).collect();
    let builtins = call(app, "rpc.discover", json!({"group": "rpc"}));
    for m in builtins["methods"].as_array().unwrap() {
        known.insert(m["name"].as_str().unwrap().to_string());
    }
    assert!(known.contains("rpc.discover") && known.contains("rpc.batch"), "the built-ins: {builtins}");
    let systems: BTreeSet<String> = app.systems().iter().map(|s| s.name.clone()).collect();
    let mut groups: BTreeSet<String> = known.iter().map(|m| m.split('.').next().unwrap().to_string()).collect();
    groups.insert("control".to_string());
    let listed: BTreeSet<&str> = NOT_METHODS.iter().chain(RETIRED.iter()).map(|(n, _)| *n).collect();
    let mut wrong = Vec::new();
    let mut named = BTreeSet::new();
    for (file, text) in api_docs() {
        for (line, name) in dotted_names(&text, &groups) {
            named.insert(name.clone());
            if !known.contains(&name) && !systems.contains(&name) && !listed.contains(name.as_str()) {
                wrong.push(format!("{file}:{line}: `{name}` is no method, system or listed name"));
            }
        }
    }
    for (name, what) in NOT_METHODS {
        if known.contains(name) {
            wrong.push(format!("`{name}` is listed as {what}, but it is a method"));
        }
        if !named.contains(name) {
            wrong.push(format!("`{name}` ({what}) is named by no doc any more: take it off the list"));
        }
    }
    for (old, new) in RETIRED {
        if !named.contains(old) {
            wrong.push(format!("retired `{old}` is named by no doc any more"));
        }
        match app.call(old, json!({})) {
            Ok(r) => wrong.push(format!("retired `{old}` answers: {r}")),
            Err(err) => {
                let similar = err.data["similar"].to_string();
                if err.code != gv_core::codes::METHOD_NOT_FOUND || !similar.contains(new) {
                    wrong.push(format!("retired `{old}` does not point to `{new}`: {err:?}"));
                }
            }
        }
    }
    println!("{} names checked, {} methods known", named.len(), known.len());
    assert!(wrong.is_empty(), "the docs name methods the engine does not have:\n  {}", wrong.join("\n  "));
}

/// Every relative link of the system docs, the architecture and the ADRs lands on a file, and
/// one with `#anchor` into a doc on one of its headings (GitHub's anchors). It caught joint.md's
/// link to effect.md's "Levels", a heading effect.md no longer has.
#[test]
fn every_link_between_the_docs_lands_on_a_heading() {
    fn slug(h: &str) -> String {
        h.trim()
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '-' || *c == ' ' || *c == '_')
            .collect::<String>()
            .replace(' ', "-")
    }
    fn headings(text: &str) -> Vec<String> {
        let mut fence = false;
        let mut out = Vec::new();
        for l in text.lines() {
            if l.starts_with("```") {
                fence = !fence;
            }
            if !fence && l.starts_with('#') {
                out.push(slug(l.trim_start_matches('#')));
            }
        }
        out
    }
    let root = std::path::PathBuf::from(format!("{}/../../docs", env!("CARGO_MANIFEST_DIR")));
    let mut files = Vec::new();
    for dir in ["", "systems", "adr"] {
        let mut here: Vec<_> = std::fs::read_dir(root.join(dir))
            .unwrap()
            .map(|d| d.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "md"))
            .collect();
        here.sort();
        files.extend(here);
    }
    let mut bad = Vec::new();
    let mut links = 0;
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap();
        let name = path.strip_prefix(&root).unwrap().display().to_string();
        for (n, line) in text.lines().enumerate() {
            let mut rest = line;
            while let Some(at) = rest.find("](") {
                let target: String = rest[at + 2..].chars().take_while(|c| *c != ')' && !c.is_whitespace()).collect();
                rest = &rest[at + 2..];
                if target.starts_with("http") || target.contains("...") || target.is_empty() {
                    continue;
                }
                links += 1;
                let (file, anchor) = target.split_once('#').map_or((target.as_str(), None), |(f, a)| (f, Some(a)));
                let to = if file.is_empty() { path.clone() } else { path.parent().unwrap().join(file) };
                let Ok(body) = std::fs::read_to_string(&to) else {
                    if !to.exists() {
                        bad.push(format!("{name}:{}: {target}: no such file", n + 1));
                    }
                    continue;
                };
                if let Some(a) = anchor
                    && file.ends_with(".md") | file.is_empty()
                    && !headings(&body).contains(&a.to_string())
                {
                    bad.push(format!("{name}:{}: {target}: no such heading", n + 1));
                }
            }
        }
    }
    println!("{links} links in {} docs", files.len());
    assert!(bad.is_empty(), "links that land nowhere:\n  {}", bad.join("\n  "));
}

/// docs/ARCHITECTURE.md §4 has one table of every plugin's systems with their stages and
/// orders, taken from the registrations: it is what `app.systems()` lists, no more and no
/// less (the event-clearing systems of gv_core as one row, one per event type).
#[test]
fn the_architecture_table_of_systems_is_what_the_engine_registers() {
    let e = shop();
    let arch = doc("ARCHITECTURE.md");
    let start =
        arch.find("| Plugin | Crate | Startup / PreTick |").expect("ARCHITECTURE.md §4 has the table of the plugins and their systems");
    let order = |t: &str| -> i32 {
        match t {
            "MIN" => i32::MIN,
            "MAX" => i32::MAX,
            t => match t.strip_prefix("MAX-") {
                Some(n) => i32::MAX - n.parse::<i32>().unwrap_or_else(|_| panic!("an order: {t}")),
                None => t.parse().unwrap_or_else(|_| panic!("an order: {t}")),
            },
        }
    };
    let ticked = |t: &str| t.trim().trim_matches('`').to_string();
    let mut documented = BTreeSet::new();
    let mut events = BTreeSet::new();
    for row in arch[start..].lines().skip(2).take_while(|l| l.starts_with('|')) {
        let cells: Vec<&str> = row.split('|').map(str::trim).collect();
        assert_eq!(cells.len(), 9, "a row of 7 columns: {row}");
        if cells[1] == "(core)" {
            let (name, types) = cells[5].split_once(" one per event type ").expect("the core row names its event types");
            assert_eq!(name, "`core.clear_events<…>` MAX,", "{row}");
            events.extend(types.trim_matches(['(', ')']).split(',').map(ticked));
            continue;
        }
        for (col, stage) in [(3, "PreTick"), (4, "Tick"), (5, "PostTick"), (6, "Frame"), (7, "PostRestore")] {
            for part in cells[col].split([',', ';']).map(str::trim).filter(|p| !p.is_empty()) {
                let (stage, part) = part.strip_prefix("Startup ").map_or((stage, part), |p| ("Startup", p));
                let (name, at) = part.rsplit_once(' ').unwrap_or_else(|| panic!("`name` order: {part} ({row})"));
                documented.insert((stage.to_string(), ticked(name), order(at)));
            }
        }
    }
    let mut registered = BTreeSet::new();
    let mut cleared = BTreeSet::new();
    for s in e.app.systems() {
        let stage = format!("{:?}", s.stage);
        if let Some(of) = s.name.strip_prefix("core.clear_events<") {
            assert_eq!((stage.as_str(), s.order), ("PostTick", i32::MAX), "{}", s.name);
            cleared.insert(of.trim_end_matches('>').rsplit("::").next().unwrap_or(of).to_string());
        } else {
            registered.insert((stage, s.name, s.order));
        }
    }
    let missing: Vec<_> = registered.difference(&documented).collect();
    let stale: Vec<_> = documented.difference(&registered).collect();
    println!("{} systems in the table, {} event types cleared", documented.len(), events.len());
    assert!(missing.is_empty() && stale.is_empty(), "ARCHITECTURE.md §4's table: not in it {missing:?}; not registered {stale:?}");
    assert_eq!(cleared, events, "the event types the core row names");
}

// ------------------------------------------------------------------------------------ agent.md

/// Run a Luau program as `agent.run` (MCP `run`) does, pumping engine frames until it replies.
fn run(e: &mut Engine, code: &str) -> Result<Value, gv_core::ApiError> {
    let tok = match e.app.dispatch("agent.run", json!({"code": code, "timeout_s": 600}), true) {
        gv_core::Reply::Deferred(t) => t,
        gv_core::Reply::Now(r) => return r,
    };
    for _ in 0..1_000_000 {
        if let Some((_, r)) = e.app.api.take_completed().into_iter().find(|(t, _)| *t == tok) {
            return r;
        }
        assert_eq!(e.frame(DT), Step::Continue);
    }
    panic!("the program never finished");
}

/// docs/systems/agent.md from "## Building the five use cases" to the next "## ".
fn worked_example() -> String {
    section("Building the five use cases")
}

/// docs/systems/agent.md from "## {heading}" to the next "## ".
fn section(heading: &str) -> String {
    let text = doc("systems/agent.md");
    let from = text.find(&format!("\n## {heading}\n")).unwrap_or_else(|| panic!("agent.md has a section \"{heading}\""));
    let rest = &text[from + 4..];
    let to = rest.find("\n## ").map(|i| i + 1).unwrap_or(rest.len());
    rest[..to].to_string()
}

/// The ```` ```lua ```` blocks of `section`, each as `run` gets it (lines left-trimmed).
fn lua_blocks(section: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut rest = section;
    while let Some(start) = rest.find("```lua") {
        let body = &rest[start + "```lua".len()..];
        let end = body.find("```").expect("the block ends");
        blocks.push(body[..end].lines().map(|l| l.trim_start()).collect::<Vec<_>>().join("\n"));
        rest = &body[end + 3..];
    }
    blocks
}

/// agent.md's worked example is code an agent pastes into `run`, block by block, on the
/// workshop as it boots: the helpers (globals of the agent VM, which persist between programs),
/// then use case 1, which runs the motor and returns the crank's speed (6 rad/s: 9 V over the
/// motor's k of 1.5). Stage 8's review: the block called `spin`, a helper only the prose
/// described: "attempt to call a nil value" at its last line.
#[test]
fn the_worked_examples_code_blocks_run_as_written() {
    let blocks = lua_blocks(&worked_example());
    assert_eq!(blocks.len(), 2, "the helpers and use case 1: {blocks:#?}");
    assert!(blocks[0].contains("function spin") && blocks[1].contains("build.spawn"), "{blocks:#?}");
    let mut e = shop();
    let mut last = Value::Null;
    for block in &blocks {
        last = run(&mut e, block).unwrap_or_else(|err| {
            panic!(
                "agent.md's code block does not run as written: {} (line {}: {})\n{block}",
                err.message, err.data["line"], err.data["source_lines"]
            )
        });
    }
    assert!(last["ticks_run"].as_u64().unwrap_or(0) >= 180, "use case 1 ran its steps: {last}");
    let spin = last["result"].as_f64().unwrap_or_else(|| panic!("use case 1 returns the crank's speed: {last}"));
    assert!((spin - 6.0).abs() < 0.1, "the crank turns at 9 V / 1.5: {spin} rad/s ({last})");
}

/// The inline calls `group.verb {k: v, ...}` of `section` (a bare `{entity, name}` names
/// `entity` and `name`): how many there are, and one line for each required field one leaves out.
fn calls_missing_fields(app: &mut App, section: &str) -> (usize, Vec<String>) {
    let mut missing = Vec::new();
    let mut checked = 0;
    let mut rest = section;
    while let Some(i) = rest.find('`') {
        let after = &rest[i + 1..];
        let Some(j) = after.find('`') else { break };
        let span = after[..j].split_whitespace().collect::<Vec<_>>().join(" ");
        rest = &after[j + 1..];
        let Some((method, args)) = span.split_once(" {") else { continue };
        let is_method = method
            .split_once('.')
            .is_some_and(|(g, v)| !g.is_empty() && !v.is_empty() && method.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c == '.'));
        if !is_method || !args.ends_with('}') {
            continue;
        }
        let d = call(app, "rpc.discover", json!({"method": method}));
        let Some(schema) = d["methods"].as_array().and_then(|m| m.first()).map(|m| m["params"].clone()) else { continue };
        // Top-level keys of `{k: v, k2, k3: [a, b]}`.
        let inner = &args[..args.len() - 1];
        let (mut depth, mut cur, mut keys) = (0, String::new(), Vec::new());
        for c in inner.chars() {
            match c {
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    keys.push(cur.split(':').next().unwrap().trim().to_string());
                    cur.clear();
                    continue;
                }
                _ => {}
            }
            cur.push(c);
        }
        keys.push(cur.split(':').next().unwrap().trim().to_string());
        checked += 1;
        for req in schema["required"].as_array().into_iter().flatten().filter_map(|r| r.as_str()) {
            if !keys.iter().any(|k| k == req) {
                missing.push(format!("`{span}`: no `{req}`"));
            }
        }
    }
    (checked, missing)
}

/// Every inline call agent.md's worked example writes as `group.verb {k: v, ...}` names every
/// field its method requires (a bare `{entity, name}` names `entity` and `name`). Stage 8's
/// review: `build.spawn {kind: "agent_crank_stand", layer: 3}` was refused ("missing field
/// `pos`") and `tool.load {kind: "weld_rod"}` missed its `tool` (the cold agent sent them).
#[test]
fn every_call_the_worked_example_writes_names_its_required_fields() {
    let mut e = shop();
    let (checked, missing) = calls_missing_fields(&mut e.app, &worked_example());
    assert!(checked >= 8, "the worked example's inline calls were found ({checked})");
    assert!(missing.is_empty(), "calls in agent.md's worked example miss required fields:\n{}", missing.join("\n"));
}

/// agent.md's "A machine's own script, written as code" runs as written in the workshop as it
/// boots, with `mygame` a folder of `--packages` (the example writes there): the script it gives
/// `machine.write_script` lands in that package and turns the cart's motor on at 3 rad/s, and the
/// calls its prose writes name their required fields. `machine.write_script`'s check: the
/// example sat in "Building the five use cases", a third block the two tests above hold to two,
/// and its prose wrote `machine.script {src}` and `build.spawn {kind: "cart"}`.
#[test]
fn the_written_script_example_runs_as_written() {
    let section = section("A machine's own script, written as code");
    let blocks = lua_blocks(&section);
    assert_eq!(blocks.len(), 1, "one program: {blocks:#?}");
    let root = tmp("agent_md_mygame");
    package(&root, "mygame", &[]);
    let mut e = shop_with(std::slice::from_ref(&root));
    let last = run(&mut e, &blocks[0]).unwrap_or_else(|err| {
        panic!(
            "agent.md's code block does not run as written: {} (line {}: {})\n{}",
            err.message, err.data["line"], err.data["source_lines"], blocks[0]
        )
    });
    assert_eq!(last["result"], "mygame:/scripts/machines/cart_drive.lua", "{last}");
    assert_eq!(last["ticks_run"], 30, "{last}");
    let file = std::fs::read_to_string(root.join("mygame/scripts/machines/cart_drive.lua")).expect("the script is a file of mygame");
    assert!(file.contains("function on_tick(self, dt)") && file.contains("build.motor"), "{file}");
    let rows = call(&mut e.app, "world.query", json!({"with": ["build.Anchor"], "include": ["build.Anchor"], "limit": 100_000}));
    let driven: Vec<_> = rows["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["components"]["build.Anchor"]["motor"].as_object())
        .filter(|m| m["on"] == true)
        .collect();
    assert_eq!(driven.len(), 1, "the cart's one motor pin runs: {rows}");
    assert_eq!(driven[0]["speed"].as_f64(), Some(3.0), "at vars.speed: {rows}");

    let (checked, missing) = calls_missing_fields(&mut e.app, &section);
    assert!(checked >= 3, "the section's inline calls were found ({checked})");
    assert!(missing.is_empty(), "calls in agent.md's written-script section miss required fields:\n{}", missing.join("\n"));
}

/// The cells of a docs table that state a method's params or result (`{a, b?, ...}`) name the
/// fields the method declares (`rpc.discover`), and mark with `?` exactly the ones that may be
/// left out. Stage 8's review: joint.md's new API table wrote `note?` for a field `joint.make`
/// always returns.
#[test]
fn the_api_tables_of_the_docs_name_the_fields_the_methods_declare() {
    let mut e = shop();
    let app = &mut e.app;
    /// The top-level fields of `{...}`: (name, marked optional).
    fn fields(cell: &str) -> Option<Vec<(String, bool)>> {
        let body = cell.strip_prefix("`{")?;
        let mut depth = 0;
        let mut end = None;
        for (i, c) in body.char_indices() {
            match c {
                '{' | '[' | '(' => depth += 1,
                ']' | ')' => depth -= 1,
                '}' if depth == 0 => {
                    end = Some(i);
                    break;
                }
                '}' => depth -= 1,
                _ => {}
            }
        }
        let inner = &body[..end?];
        let mut out = Vec::new();
        let (mut d, mut start) = (0, 0);
        let bytes: Vec<char> = inner.chars().collect();
        let mut parts = Vec::new();
        for (i, c) in bytes.iter().enumerate() {
            match c {
                '{' | '[' | '(' => d += 1,
                '}' | ']' | ')' => d -= 1,
                ',' if d == 0 => {
                    parts.push(bytes[start..i].iter().collect::<String>());
                    start = i + 1;
                }
                _ => {}
            }
        }
        parts.push(bytes[start..].iter().collect::<String>());
        for p in parts {
            // `a | b`: two fields when each is a bare name (`strength? | stress?`, `at | by`);
            // after anything else the alternatives are values (`state playing | pending`).
            for alt in p.split('|') {
                let alt = alt.trim().trim_start_matches('\\').trim();
                let name: String = alt.chars().take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_').collect();
                if name.is_empty() {
                    break;
                }
                let rest = alt[name.len()..].trim_start();
                out.push((name.clone(), rest.starts_with('?')));
                if !rest.trim_start_matches('?').trim().is_empty() {
                    break;
                }
            }
        }
        Some(out)
    }
    /// A schema that takes null.
    fn nullable(s: &Value) -> bool {
        s["type"] == "null"
            || s["type"].as_array().is_some_and(|t| t.iter().any(|x| x == "null"))
            || ["anyOf", "oneOf"].iter().any(|k| s[*k].as_array().is_some_and(|a| a.iter().any(nullable)))
    }
    let dir = std::path::PathBuf::from(format!("{}/../../docs/systems", env!("CARGO_MANIFEST_DIR")));
    let mut files: Vec<_> =
        std::fs::read_dir(&dir).unwrap().map(|d| d.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
    files.sort();
    let mut wrong = Vec::new();
    let mut checked = 0;
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let mut header: Option<Vec<String>> = None;
        for (n, line) in lines.iter().enumerate() {
            if !line.starts_with('|') {
                header = None;
                continue;
            }
            let row = line.replace("\\|", "\u{1}");
            let cells: Vec<String> = row.trim().trim_matches('|').split('|').map(|c| c.trim().replace('\u{1}', "|")).collect();
            if lines.get(n + 1).is_some_and(|l| l.starts_with("|---")) {
                header = Some(cells);
                continue;
            }
            let Some(h) = &header else { continue };
            let Some(method) = cells[0].strip_prefix('`').and_then(|c| c.strip_suffix('`')) else { continue };
            let Some(info) = app.api.info(method) else { continue };
            for (j, cell) in cells.iter().enumerate() {
                let col = h.get(j).map(|c| c.to_lowercase()).unwrap_or_default();
                let schema = if col.contains("param") {
                    &info.params
                } else if col.contains("result") || col.contains("answer") || col.contains("return") {
                    &info.result
                } else {
                    continue;
                };
                let (Some(fs), Some(props)) = (fields(cell), schema["properties"].as_object()) else { continue };
                let required: BTreeSet<&str> = schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                checked += 1;
                for (name, optional) in fs {
                    let at = format!("{}:{}: {method} {col}", path.file_name().unwrap().to_string_lossy(), n + 1);
                    if !props.contains_key(&name) {
                        wrong.push(format!("{at}: `{name}` is no field of it ({:?})", props.keys().collect::<Vec<_>>()));
                    } else if optional && required.contains(name.as_str()) && !nullable(&props[&name]) {
                        // `?`: left out, or null. A field that is always there with a value is no `?`.
                        wrong.push(format!("{at}: `{name}` is written `{name}?` but is always there and never null: {}", props[&name]));
                    } else if !optional && !col.contains("param") && !required.contains(name.as_str()) {
                        // A reply's field written without `?` is always there.
                        wrong.push(format!("{at}: `{name}` is written as always there but may be left out"));
                    }
                }
            }
        }
    }
    println!("{checked} cells checked");
    assert!(checked > 20, "{checked}");
    assert!(wrong.is_empty(), "the docs' API tables say what the methods do not:\n  {}", wrong.join("\n  "));
}
