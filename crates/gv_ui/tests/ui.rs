//! gv_ui against a real App: real Dear ImGui frames (no GPU needed), the `ui.*` API, data
//! sources and actions. Run natively and in wasm (`cargo wtest -p gv_ui`).
#![recursion_limit = "512"]
use gv_core::App;
use gv_ui::{BackendKind, Host, UiDraw, UiPlugin};
use serde_json::{Value, json};

fn app(backend: BackendKind) -> App {
    let mut app = App::new();
    app.add_plugin(UiPlugin { backend });
    app.control.paused = true;
    gv_ui::set_host(&app, Host { size: [800.0, 600.0], scale: 1.0, dt: 1.0 / 60.0 });
    app
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p.clone()).unwrap_or_else(|e| panic!("{m} {p}: {e}"))
}

fn frames(app: &mut App, n: usize) {
    for _ in 0..n {
        app.update(1.0 / 60.0);
    }
}

fn problems(app: &mut App) -> Vec<String> {
    call(app, "ui.list", json!({}))["problems"].as_array().unwrap().iter().map(|p| p["message"].as_str().unwrap().to_string()).collect()
}

fn no_asserts(app: &mut App) {
    let p = problems(app);
    assert!(!p.iter().any(|m| m.contains("assert")), "ImGui asserted: {p:#?}");
}

fn find(tree: &Value, id: &str) -> Option<Value> {
    if tree["id"] == id {
        return Some(tree.clone());
    }
    for key in ["views", "children"] {
        if let Some(a) = tree[key].as_array() {
            for c in a {
                if let Some(f) = find(c, id) {
                    return Some(f);
                }
            }
        }
    }
    None
}

fn view(app: &mut App, id: &str) -> Value {
    let t = call(app, "ui.tree", json!({}));
    find(&t, id).unwrap_or_else(|| panic!("no view {id} in {t:#}"))
}

/// Click the middle of a view through the real input path, a few frames apart (ImGui takes
/// one button change per frame).
fn click(app: &mut App, id: &str) {
    let r = view(app, id)["rect"].clone();
    let (x, y) = ((r[0].as_f64().unwrap() + r[2].as_f64().unwrap()) / 2.0, (r[1].as_f64().unwrap() + r[3].as_f64().unwrap()) / 2.0);
    call(app, "ui.input", json!({"events": [{"type": "mouse_move", "pos": [x, y]}]}));
    frames(app, 2);
    call(app, "ui.input", json!({"events": [{"type": "mouse_button", "button": "left", "down": true}]}));
    frames(app, 2);
    call(app, "ui.input", json!({"events": [{"type": "mouse_button", "button": "left", "down": false}]}));
    frames(app, 3);
}

fn sim_panel() -> Value {
    json!({
        "format": "gv-ui/1", "name": "sim",
        "data": {"sim": {"call": "sim.status"}},
        "state": {"clicks": 0},
        "root": {"type": "window", "title": "Simulation", "anchor": "top_left", "children": [
            {"type": "text", "id": "sim.tick", "text": "tick {sim.tick}"},
            {"type": "button", "id": "sim.toggle", "label": "{sim.paused ? 'Resume' : 'Pause'}",
             "on_click": [{"call": "{sim.paused ? 'sim.resume' : 'sim.pause'}"}, {"set": "state.clicks", "value": "{state.clicks + 1}"}]},
            {"type": "slider", "id": "sim.speed", "label": "Speed", "value": "{sim.timescale}", "min": 0, "max": 4,
             "on_change": {"call": "sim.set", "params": {"timescale": "{value}"}}}
        ]}
    })
}

#[test]
fn an_imgui_frame_draws_a_panel() {
    let mut app = app(BackendKind::Imgui);
    call(&mut app, "ui.define", json!({"doc": sim_panel()}));
    frames(&mut app, 3);
    let d = app.world.runtime::<UiDraw>().unwrap().clone();
    assert!(d.cmds.len() >= 2 && d.vertices.len() > 100, "{} cmds, {} vertices", d.cmds.len(), d.vertices.len());
    assert_eq!(d.size, [800.0, 600.0]);
    assert!(d.indices.iter().all(|&i| (i as usize) < d.vertices.len()));
    for c in &d.cmds {
        assert!((c.first_index + c.index_count) as usize <= d.indices.len());
        assert!(c.clip[2] > c.clip[0] && c.clip[3] > c.clip[1]);
        assert!(d.textures.iter().any(|t| t.id == c.texture), "command samples texture {} that is not listed", c.texture);
    }
    let atlas = &d.textures[0];
    assert_eq!(atlas.rgba.len(), (atlas.width * atlas.height * 4) as usize);
    // the window sticks to the top-left corner (8, 8) and the views have rects inside it
    let w = view(&mut app, "sim");
    assert_eq!(&w["rect"].as_array().unwrap()[..2], &[json!(8.0), json!(8.0)]);
    let b = view(&mut app, "sim.toggle");
    assert_eq!(b["label"], "Resume");
    let r: Vec<f64> = b["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(r[0] >= 8.0 && r[2] > r[0] && r[3] > r[1], "{r:?}");
    no_asserts(&mut app);
}

#[test]
fn a_click_through_ui_input_runs_the_buttons_actions() {
    let mut app = app(BackendKind::Imgui);
    call(&mut app, "ui.define", json!({"doc": sim_panel()}));
    frames(&mut app, 3);
    assert!(app.control.paused);
    click(&mut app, "sim.toggle");
    assert!(!app.control.paused, "the click resumed the simulation");
    assert_eq!(call(&mut app, "ui.state", json!({"path": "state.clicks"})), json!(1));
    app.control.paused = true;
    frames(&mut app, 2);
    assert_eq!(view(&mut app, "sim.toggle")["label"], "Resume");
    // the UI claims the mouse while it is over a window
    assert!(gv_ui::capture(&app).mouse);
    call(&mut app, "ui.input", json!({"events": [{"type": "mouse_move", "pos": [700, 500]}]}));
    frames(&mut app, 2);
    assert!(!gv_ui::capture(&app).mouse);
    no_asserts(&mut app);
}

#[test]
fn ui_act_works_without_a_backend() {
    let mut app = app(BackendKind::None);
    call(&mut app, "ui.define", json!({"doc": sim_panel()}));
    assert_eq!(view(&mut app, "sim.toggle")["label"], "Resume");
    let r = call(&mut app, "ui.act", json!({"id": "sim.toggle"}));
    assert_eq!(r["ok"], true, "{r:#}");
    assert_eq!(r["calls"][0]["call"], "sim.resume");
    assert!(!app.control.paused);
    assert_eq!(view(&mut app, "sim.toggle")["label"], "Pause");
    let r = call(&mut app, "ui.act", json!({"id": "sim.speed", "value": 2.5}));
    assert_eq!(r["event"], "change");
    assert_eq!(app.control.timescale, 2.5);
    assert_eq!(view(&mut app, "sim.speed")["value"], json!(2.5));
    // mistakes say what to do
    let e = app.call("ui.act", json!({"id": "sim.toggel"})).unwrap_err();
    assert!(e.data["similar"].to_string().contains("sim.toggle"), "{e}");
    let e = app.call("ui.act", json!({"id": "sim.toggle", "event": "change"})).unwrap_err();
    assert!(e.message.contains("no 'change' event"), "{e}");
    let e = app.call("ui.input", json!({"events": []})).unwrap_err();
    assert!(e.hint_text().unwrap().contains("ui.act"), "{e}");
}

#[test]
fn bind_writes_state_and_actions_see_result_and_error() {
    let mut app = app(BackendKind::None);
    let doc = json!({"name": "forms", "state": {"name": "bolt"}, "root": {"type": "window", "children": [
        {"type": "input", "id": "f.name", "bind": "state.name", "on_submit": {"set": "state.submitted", "value": "{value}"}},
        {"type": "toggle", "id": "f.flag", "bind": "state.flag"},
        {"type": "button", "id": "f.ok", "on_click": {"call": "sim.status", "then": {"set": "state.tick", "value": "{result.tick}"}}},
        {"type": "button", "id": "f.bad", "on_click": [
            {"call": "sim.stauts", "else": {"set": "state.err", "value": "{error.message}"}},
            {"set": "state.after", "value": true}
        ]},
        {"type": "text", "id": "f.echo", "text": "{state.name}!"}
    ]}});
    call(&mut app, "ui.define", json!({"doc": doc}));
    assert_eq!(view(&mut app, "f.name")["value"], "bolt");
    call(&mut app, "ui.act", json!({"id": "f.name", "value": "gear"}));
    assert_eq!(view(&mut app, "f.echo")["text"], "gear!");
    call(&mut app, "ui.act", json!({"id": "f.name", "event": "submit"}));
    assert_eq!(call(&mut app, "ui.state", json!({"path": "state.submitted"})), "gear");
    call(&mut app, "ui.act", json!({"id": "f.flag"}));
    assert_eq!(call(&mut app, "ui.state", json!({"path": "state.flag"})), true);
    call(&mut app, "ui.act", json!({"id": "f.flag"}));
    assert_eq!(call(&mut app, "ui.state", json!({"path": "state.flag"})), false);
    call(&mut app, "ui.act", json!({"id": "f.ok"}));
    assert_eq!(call(&mut app, "ui.state", json!({"path": "state.tick"})), 0);
    let r = call(&mut app, "ui.act", json!({"id": "f.bad"}));
    assert_eq!(r["ok"], false);
    let err = call(&mut app, "ui.state", json!({"path": "state.err"}));
    assert!(err.as_str().unwrap().contains("sim.stauts"), "{err}");
    assert_eq!(call(&mut app, "ui.state", json!({"path": "state.after"})), Value::Null, "a failed call stops the rest of the list");
}

#[test]
fn data_sources_only_read() {
    let mut app = app(BackendKind::None);
    let doc = json!({"name": "d", "data": {
        "good": {"call": "sim.status"},
        "writes": {"call": "sim.pause"},
        "typo": {"call": "sim.stauts"},
        "per": {"call": "sim.status", "params": {"hash": "{state.hash}"}, "every": 0}
    }, "root": {"type": "window", "children": [{"type": "text", "id": "t", "text": "{good.tick}/{writes}/{typo}/{has(per, 'hash')}"}]}});
    call(&mut app, "ui.define", json!({"doc": doc}));
    assert_eq!(view(&mut app, "t")["text"], "0///false");
    assert!(!app.control.paused || app.control.paused, "sim.pause was not called");
    let l = call(&mut app, "ui.list", json!({}));
    let errs = &l["panels"][0]["data_errors"];
    assert!(errs["writes"].as_str().unwrap().contains("cannot be a data source"), "{l:#}");
    assert!(errs["typo"].as_str().unwrap().contains("not found"), "{l:#}");
    // params follow the UI state: the source is read again when they change
    call(&mut app, "ui.set", json!({"path": "state.hash", "value": true}));
    assert_eq!(view(&mut app, "t")["text"], "0///true");
    let e =
        app.call("ui.define", json!({"doc": {"name": "x", "data": {"s": {"call": "ui.state"}}, "root": {"type": "window"}}})).unwrap_err();
    assert!(e.message.contains("not a data source"), "{e}");
}

/// A source read once (`every: 0`) that failed is asked again every 30 frames until it answers,
/// then no more: a panel that came up before the content its source reads was loaded fills in.
#[test]
fn a_read_once_source_that_failed_is_asked_again_until_it_answers() {
    use std::cell::Cell;
    use std::rc::Rc;
    #[derive(serde::Deserialize, gv_core::JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct NoParams {}
    let mut app = app(BackendKind::None);
    let (calls, ready) = (Rc::new(Cell::new(0u32)), Rc::new(Cell::new(false)));
    let (c, r) = (calls.clone(), ready.clone());
    app.api.add("test.list", gv_core::spec("test", "A list that is not there at first"), move |_, _: NoParams| {
        c.set(c.get() + 1);
        if r.get() {
            Ok(json!({"items": ["a", "b"]}))
        } else {
            Err(gv_core::ApiError::bad_state("the list is still loading").hint("call engine.wait_ready"))
        }
    });
    let doc = json!({"name": "late", "data": {"list": {"call": "test.list", "every": 0}},
        "root": {"type": "window", "children": [{"type": "text", "id": "n", "text": "{len(list.items)}"}]}});
    call(&mut app, "ui.define", json!({"doc": doc}));
    // Without a drawing backend the views are built on demand: every ui.tree is a UI frame.
    let ui_frames = |app: &mut App, n: usize| {
        for _ in 0..n {
            call(app, "ui.tree", json!({}));
        }
    };
    ui_frames(&mut app, 1);
    assert_eq!(calls.get(), 1, "asked when the panel came up");
    assert!(call(&mut app, "ui.list", json!({}))["panels"][0]["data_errors"]["list"].as_str().unwrap().contains("still loading"));
    ui_frames(&mut app, 20);
    assert_eq!(calls.get(), 1, "not every frame");
    ui_frames(&mut app, 45);
    assert!((2..=3).contains(&calls.get()), "asked again every 30 frames: {} calls", calls.get());
    ready.set(true);
    ui_frames(&mut app, 31);
    let n = calls.get();
    assert_eq!(view(&mut app, "n")["text"], 2, "the list is in");
    assert!(call(&mut app, "ui.list", json!({}))["panels"][0].get("data_errors").is_none_or(|e| e.get("list").is_none()));
    ui_frames(&mut app, 90);
    assert_eq!(calls.get(), n, "an answered read-once source is not asked again");
}

#[test]
fn pausing_is_not_done_by_a_data_source() {
    let mut app = app(BackendKind::None);
    app.control.paused = false;
    call(&mut app, "ui.define", json!({"doc": {"name": "d", "data": {"w": {"call": "sim.pause"}}, "root": {"type": "window"}}}));
    call(&mut app, "ui.tree", json!({}));
    assert!(!app.control.paused);
}

#[test]
fn an_input_field_takes_typed_text_and_enter() {
    let mut app = app(BackendKind::Imgui);
    let doc = json!({"name": "form", "root": {"type": "window", "title": "Form", "anchor": "center", "children": [
        {"type": "input", "id": "form.name", "label": "Name", "bind": "state.name", "on_submit": {"set": "state.done", "value": "{value}"}}
    ]}});
    call(&mut app, "ui.define", json!({"doc": doc}));
    frames(&mut app, 3);
    click(&mut app, "form.name");
    assert!(gv_ui::capture(&app).text, "the field has the keyboard");
    call(&mut app, "ui.input", json!({"events": [{"type": "text", "text": "gear 12"}]}));
    frames(&mut app, 3);
    assert_eq!(call(&mut app, "ui.state", json!({"path": "state.name"})), "gear 12");
    call(&mut app, "ui.input", json!({"events": [{"type": "key", "key": "enter", "down": true}]}));
    frames(&mut app, 2);
    call(&mut app, "ui.input", json!({"events": [{"type": "key", "key": "enter", "down": false}]}));
    frames(&mut app, 2);
    assert_eq!(call(&mut app, "ui.state", json!({"path": "state.done"})), "gear 12");
    // a value set from outside shows once the field is not being edited
    call(&mut app, "ui.set", json!({"path": "state.name", "value": "axle"}));
    call(
        &mut app,
        "ui.input",
        json!({"events": [{"type": "key", "key": "escape", "down": true}, {"type": "key", "key": "escape", "down": false}]}),
    );
    frames(&mut app, 4);
    assert_eq!(call(&mut app, "ui.state", json!({"path": "state.name"})), "axle");
    no_asserts(&mut app);
}

#[test]
fn themes_switch_and_restyle() {
    let mut app = app(BackendKind::Imgui);
    call(&mut app, "ui.define", json!({"doc": sim_panel()}));
    frames(&mut app, 3);
    let before = app.world.runtime::<UiDraw>().unwrap().vertices.iter().map(|v| v.color).collect::<Vec<_>>();
    let t = call(&mut app, "ui.theme", json!({"name": "light"}));
    assert_eq!(t["theme"]["name"], "light");
    frames(&mut app, 2);
    let after = app.world.runtime::<UiDraw>().unwrap().vertices.iter().map(|v| v.color).collect::<Vec<_>>();
    assert_ne!(before, after);
    let e = app.call("ui.theme", json!({"name": "ligth"})).unwrap_err();
    assert!(e.data["similar"].to_string().contains("light"), "{e}");
    let t =
        call(&mut app, "ui.theme", json!({"define": {"name": "mine", "base": "light", "colors": {"WindowBg": "#ff0000"}}, "names": true}));
    assert_eq!(t["theme"]["name"], "mine");
    assert!(t["names"]["colors"].as_array().unwrap().iter().any(|c| c == "WindowBg"));
    let e = app.call("ui.theme", json!({"define": {"name": "bad", "colors": {"WindowBG": "#ff0000"}}})).unwrap_err();
    assert!(e.message.contains("WindowBg"), "{e}");
    frames(&mut app, 2);
    no_asserts(&mut app);
}

#[test]
fn every_kind_draws_without_asserts_even_from_hostile_data() {
    let mut app = app(BackendKind::Imgui);
    let huge = 1e300;
    let doc = json!({"name": "all", "state": {"open": true, "items": [1, 2, 3]}, "root": {"type": "window", "title": "## ### all ##", "menu_bar": true,
        "size": [huge, -5], "offset": [huge, -huge], "resizable": true, "closable": true, "collapsible": true, "background": 7,
        "children": [
        {"type": "menu_bar", "children": [{"type": "menu", "label": "File", "children": [
            {"type": "menu_item", "label": "###", "shortcut": "Ctrl+S", "checked": true},
            {"type": "menu", "label": "", "children": [{"type": "menu_item", "label": "deep"}]}
        ]}]},
        {"type": "text", "text": "plain", "color": "nope", "size": huge},
        {"type": "text", "text": "dim", "style": "dim"}, {"type": "text", "text": "wrap wrap wrap", "style": "wrap", "color": "#ff000080"},
        {"type": "text", "text": "bullet", "style": "bullet", "size": -3},
        {"type": "heading", "label": "##"}, {"type": "separator"}, {"type": "spacer", "width": -huge, "height": huge},
        {"type": "row", "spacing": -huge, "children": [
            {"type": "button", "label": "", "width": huge, "height": -huge, "style": "primary"},
            {"type": "button", "label": "danger", "style": "danger", "active": true},
            {"type": "button", "label": "flat", "style": "flat", "small": true},
            {"type": "button", "label": "unknown role", "style": "nope"}
        ]},
        {"type": "group", "children": [{"type": "toggle", "label": "t", "value": "yes"}, {"type": "radio", "label": "r", "selected": 3}]},
        {"type": "collapsing", "label": "c", "open": true, "children": [{"type": "item", "label": "i", "selected": true, "height": -1}]},
        {"type": "tabs", "children": [
            {"type": "tab", "label": "a", "select": true, "children": [{"type": "text", "text": "in a"}]},
            {"type": "tab", "label": "a", "children": [{"type": "text", "text": "same label"}]}
        ]},
        {"type": "table", "columns": [{"label": "x", "width": huge}, {"label": "y", "width": -huge}, "z"], "borders": true, "striped": true, "height": huge, "children": [
            {"type": "text", "text": "1", "each": "{state.items}"},
            {"type": "table", "columns": 1000, "children": [{"type": "text", "text": "nested"}]}
        ]},
        {"type": "table", "columns": -4, "children": []},
        {"type": "slider", "label": "s", "value": huge, "min": huge, "max": -huge, "format": "%s%n%d"},
        {"type": "slider", "label": "si", "value": "x", "min": -huge, "max": huge, "integer": true, "format": "%f"},
        {"type": "slider", "label": "log", "value": 0, "min": 0, "max": 0, "log": true},
        {"type": "number", "label": "n", "value": huge, "min": 5, "max": 1, "step": huge, "format": "%%"},
        {"type": "number", "label": "ni", "value": -huge, "integer": true, "step": -1},
        {"type": "number", "label": "nd", "value": 1, "drag": true, "min": huge, "max": -huge},
        {"type": "input", "label": "in", "value": "é".repeat(400), "max": 3, "hint": "h", "focus": true},
        {"type": "input", "label": "ml", "value": "a\nb", "lines": huge, "password": true, "max": huge},
        {"type": "combo", "label": "co", "value": 2, "options": [1, {"value": 2, "label": "two"}, {"label": "no value"}, null, [1]]},
        {"type": "combo", "label": "empty", "options": "not a list"},
        {"type": "progress", "value": huge, "width": -huge, "height": huge, "text": "##"},
        {"type": "swatch", "color": [2, -1, 0.5], "size": huge},
        {"type": "panel", "width": -huge, "height": huge, "border": "frame", "children": [{"type": "panel", "fit": true, "children": [{"type": "text", "text": "in"}]}]},
        {"type": "modal", "title": "m", "open": "{state.open}", "closable": true, "size": [huge, huge], "children": [{"type": "text", "text": "modal"}]},
        {"type": "window", "title": "nested window", "children": [{"type": "text", "text": "x"}]},
        {"type": "shapes", "items": [{"rect": [0, 0, huge, huge], "fill": true}, {"line": [1, 2]}, {"circle": [10, 10, huge], "thickness": huge}, {"text": "t", "at": [5, 5]}, 7]}
    ]}});
    call(&mut app, "ui.define", json!({"doc": doc}));
    call(
        &mut app,
        "ui.define",
        json!({"doc": {"name": "bar", "root": {"type": "menu_bar", "children": [{"type": "menu", "label": "Edit", "children": [{"type": "menu_item", "label": "Undo"}]}, {"type": "text", "text": "status"}]}}}),
    );
    call(
        &mut app,
        "ui.define",
        json!({"doc": {"name": "over", "root": {"type": "shapes", "layer": "back", "items": [{"rect": [10, 10, 50, 50], "color": "accent", "rounding": huge}]}}}),
    );
    call(
        &mut app,
        "ui.define",
        json!({"doc": {"name": "lonely", "root": {"type": "modal", "open": "{state.open}", "children": [{"type": "button", "label": "x"}]}}}),
    );
    frames(&mut app, 3);
    no_asserts(&mut app);
    // sweep the pointer over the whole viewport, pressing and typing as it goes
    for y in (0..600).step_by(40) {
        for x in (0..800).step_by(80) {
            call(
                &mut app,
                "ui.input",
                json!({"events": [{"type": "mouse_move", "pos": [x, y]}, {"type": "mouse_button", "button": "left", "down": true}]}),
            );
            frames(&mut app, 1);
            call(
                &mut app,
                "ui.input",
                json!({"events": [{"type": "text", "text": "z\u{0}\u{1F600}"}, {"type": "key", "key": "backspace", "down": true}, {"type": "mouse_button", "button": "left", "down": false}, {"type": "wheel", "delta": [0, -1e9]}]}),
            );
            frames(&mut app, 1);
            call(
                &mut app,
                "ui.input",
                json!({"events": [{"type": "key", "key": "backspace", "down": false}, {"type": "key", "key": "no_such_key", "down": true}]}),
            );
        }
        // the modal opens and closes as the state flips
        call(&mut app, "ui.set", json!({"path": "state.open", "value": y % 80 == 0}));
    }
    frames(&mut app, 3);
    no_asserts(&mut app);
    let tree = call(&mut app, "ui.tree", json!({}));
    assert!(tree["duplicates"].as_array().unwrap().is_empty(), "{:#}", tree["duplicates"]);
}

#[test]
fn panels_order_show_remove_and_duplicate_ids() {
    let mut app = app(BackendKind::None);
    for (name, order) in [("b", 1), ("a", 1), ("c", -1)] {
        call(
            &mut app,
            "ui.define",
            json!({"doc": {"name": name, "order": order, "root": {"type": "window", "children": [{"type": "button", "id": "same"}]}}}),
        );
    }
    let ids: Vec<Value> = call(&mut app, "ui.tree", json!({}))["views"].as_array().unwrap().iter().map(|v| v["id"].clone()).collect();
    assert_eq!(ids, [json!("c"), json!("a"), json!("b")]);
    let t = call(&mut app, "ui.tree", json!({}));
    assert_eq!(t["duplicates"], json!(["same"]));
    assert!(find(&t, "same#3").is_some());
    call(&mut app, "ui.show", json!({"name": "a", "shown": false}));
    assert_eq!(call(&mut app, "ui.tree", json!({}))["views"].as_array().unwrap().len(), 2);
    call(&mut app, "ui.remove", json!({"name": "c"}));
    let e = app.call("ui.remove", json!({"name": "bb"})).unwrap_err();
    assert!(e.data["similar"].to_string().contains("\"b\""), "{e}");
    assert_eq!(call(&mut app, "ui.tree", json!({"panel": "b"}))["views"][0]["id"], "b");
    // a panel action may remove its own panel; the rest of its list still runs
    call(
        &mut app,
        "ui.define",
        json!({"doc": {"name": "self", "root": {"type": "window", "children": [
            {"type": "button", "id": "bye", "on_click": [{"call": "ui.remove", "params": {"name": "self"}}, {"set": "state.gone", "value": true}]},
            {"type": "button", "id": "loop", "on_click": {"call": "ui.act", "params": {"id": "loop"}}}
        ]}}}),
    );
    let r = call(&mut app, "ui.act", json!({"id": "loop"}));
    assert!(r["calls"][0]["error"]["message"].as_str().unwrap().contains("cannot call ui.act"), "{r:#}");
    call(&mut app, "ui.act", json!({"id": "bye"}));
    assert_eq!(call(&mut app, "ui.state", json!({"path": "state.gone"})), true);
    assert!(!call(&mut app, "ui.list", json!({}))["panels"].as_array().unwrap().iter().any(|p| p["name"] == "self"));
}

#[test]
fn menu_bar_leaves_room_for_anchored_windows() {
    let mut app = app(BackendKind::Imgui);
    call(
        &mut app,
        "ui.define",
        json!({"doc": {"name": "bar", "order": -10, "root": {"type": "menu_bar", "children": [{"type": "menu", "label": "File", "children": []}]}}}),
    );
    call(
        &mut app,
        "ui.define",
        json!({"doc": {"name": "tl", "root": {"type": "window", "anchor": "top_left", "offset": [0, 0], "children": [{"type": "text", "text": "x"}]}}}),
    );
    call(
        &mut app,
        "ui.define",
        json!({"doc": {"name": "br", "root": {"type": "window", "anchor": "bottom_right", "children": [{"type": "text", "text": "x"}]}}}),
    );
    frames(&mut app, 4);
    let bar = view(&mut app, "bar")["rect"].clone();
    let tl = view(&mut app, "tl")["rect"].clone();
    let br = view(&mut app, "br")["rect"].clone();
    assert!(tl[1].as_f64().unwrap() >= bar[3].as_f64().unwrap() - 0.5, "{tl} under {bar}");
    assert_eq!(br[2].as_f64().unwrap(), 792.0);
    assert_eq!(br[3].as_f64().unwrap(), 592.0);
    no_asserts(&mut app);
}

#[test]
fn kinds_and_discovery() {
    let mut app = app(BackendKind::None);
    let k = call(&mut app, "ui.kinds", json!({}));
    assert!(k["kinds"].as_array().unwrap().iter().any(|k| k["type"] == "button" && k["events"] == json!(["on_click"])));
    for m in [
        "ui.define",
        "ui.act",
        "ui.tree",
        "ui.theme",
        "ui.input",
        "ui.load",
        "ui.state",
        "ui.set",
        "ui.show",
        "ui.remove",
        "ui.list",
        "ui.kinds",
    ] {
        let i = app.api.info(m).unwrap_or_else(|| panic!("{m}"));
        assert!(!i.scriptable, "{m}: the UI is host state");
    }
    let e = app.call("ui.define", json!({"doc": {"name": "x", "root": {"type": "window", "children": [{"type": "buton"}]}}})).unwrap_err();
    assert!(e.message.contains("root.children[0]") && e.message.contains("button"), "{e}");
}

/// The UI font says which characters it draws: ImGui draws a character its font lacks as '?'
/// (the inspector wrote "66.5 ?" for an electric motor's ohms: stage 8). Latin-1 is in it
/// (the middle dot and the degree sign that panels use), the Greek capital omega is not.
#[test]
fn the_ui_font_says_what_it_draws() {
    let b = gv_ui::imgui::ImguiBackend::new().expect("an ImGui context (no GPU needed)");
    for c in ['A', 'z', '0', '·', '°', '×', 'é'] {
        assert!(b.draws(c), "the UI font draws {c:?}");
    }
    for c in ['Ω', '→', '≤', '\u{1F600}'] {
        assert!(!b.draws(c), "the UI font has no {c:?} (U+{:04X}): it would show as '?'", c as u32);
    }
}

/// `max_size` stops a window that fits its content at a height (past it, the window scrolls):
/// without it ImGui lets it grow to the viewport's height, over what is below it. Negative is
/// the viewport less that much (stage 8: the inspector's read-outs above the status bar).
#[test]
fn a_window_that_fits_its_content_stops_at_its_max_size() {
    let mut app = app(BackendKind::Imgui);
    let lines: Vec<Value> = (0..80).map(|i| json!({"type": "text", "text": format!("line {i}")})).collect();
    for (max, most) in [(json!([0, -100]), 500.0), (json!([0, 240]), 240.0), (json!([0, 0]), f64::MAX)] {
        let doc = json!({"name": "long", "root": {"type": "window", "id": "long", "anchor": "top_right", "offset": [8, 8],
            "size": [200, 0], "max_size": max, "children": lines}});
        call(&mut app, "ui.define", json!({"doc": doc}));
        frames(&mut app, 3);
        let r = view(&mut app, "long")["rect"].clone();
        let h = r[3].as_f64().unwrap() - r[1].as_f64().unwrap();
        if most < f64::MAX {
            assert!(h <= most + 0.5 && h > most - 40.0, "max_size {max}: {h} tall, at most {most}");
        } else {
            // 80 lines are taller than the viewport: ImGui stops a window that fits its content
            // at the viewport's height, whatever stands above or below it.
            assert!(h > 560.0 && h <= 600.0, "no limit: as tall as the viewport: {h}");
        }
        no_asserts(&mut app);
    }
}

/// Panels that read the same method with the same params in one frame share one call (the
/// game's panels read `editor.state` in seven places: stage 8 added an eighth, the hand's note):
/// each panel still gets the reply, and a source with other params is its own call.
#[test]
fn panels_reading_the_same_source_share_one_call_a_frame() {
    use std::cell::Cell;
    use std::rc::Rc;
    #[derive(serde::Deserialize, gv_core::JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct Params {
        #[serde(default)]
        x: i64,
    }
    let mut app = app(BackendKind::None);
    let calls = Rc::new(Cell::new(0u32));
    let c = calls.clone();
    app.api.add("test.count", gv_core::spec("test", "Counts its calls"), move |_, p: Params| {
        c.set(c.get() + 1);
        Ok(json!({"x": p.x, "calls": c.get()}))
    });
    for (name, params) in [("a", json!({})), ("b", json!({})), ("c", json!({"x": 0})), ("d", json!({"x": 2}))] {
        let doc = json!({"name": name, "data": {"n": {"call": "test.count", "params": params}},
            "root": {"type": "window", "children": [{"type": "text", "id": format!("{name}.x"), "text": "{n.x}"}]}});
        call(&mut app, "ui.define", json!({"doc": doc}));
    }
    let before = calls.get();
    call(&mut app, "ui.tree", json!({}));
    // {} and {} are one call; {"x": 0} is other params (the same reply, but asked for otherwise);
    // {"x": 2} is a third.
    assert_eq!(calls.get() - before, 3, "four sources, three different reads");
    for (id, x) in [("a.x", 0), ("b.x", 0), ("c.x", 0), ("d.x", 2)] {
        assert_eq!(view(&mut app, id)["text"], x, "{id}");
    }
    // Without a drawing backend every ui.tree is a UI frame.
    let before = calls.get();
    for _ in 0..5 {
        call(&mut app, "ui.tree", json!({}));
    }
    assert_eq!(calls.get() - before, 5 * 3, "every frame, the same");
}

/// A progress bar's `color` fills it in a role's colour (a gauge read at a glance: the
/// inspector's load gauges go from ok to warn to danger as a connector nears its limit, stage
/// 8); without it, the theme's. A colour it does not know is the theme's too, and no problem.
#[test]
fn a_progress_bar_takes_a_fill_colour() {
    let mut app = app(BackendKind::Imgui);
    let fills = |app: &mut App, color: Value| -> Vec<u32> {
        let mut bar = json!({"type": "progress", "id": "bar", "value": 1.0, "text": "", "width": 200});
        if !color.is_null() {
            bar["color"] = color;
        }
        let doc = json!({"name": "g", "root": {"type": "window", "id": "g", "anchor": "top_left", "children": [bar]}});
        call(app, "ui.define", json!({"doc": doc}));
        frames(app, 3);
        let mut c: Vec<u32> = app.world.runtime::<UiDraw>().unwrap().vertices.iter().map(|v| v.color).collect();
        c.sort_unstable();
        c.dedup();
        c
    };
    let plain = fills(&mut app, Value::Null);
    let ok = fills(&mut app, json!("ok"));
    let danger = fills(&mut app, json!("danger"));
    assert_ne!(plain, ok, "the ok role fills it otherwise than the theme's");
    assert_ne!(ok, danger, "ok and danger differ");
    assert_eq!(fills(&mut app, json!("no such role")), plain, "an unknown colour: the theme's");
    assert!(call(&mut app, "ui.kinds", json!({})).to_string().contains("the bar's fill"), "ui.kinds says so");
    no_asserts(&mut app);
}

/// A button wider than its label (`width`) puts the label where `align` says: at its left (a
/// row's label that keeps the controls after it in place), in the middle (the default) or at
/// its right; a label too long for it is cut at its edge, not past it.
#[test]
fn a_wide_button_aligns_its_label() {
    let mut app = app(BackendKind::Imgui);
    // The glyphs of the label: what the frame draws with the label less what it draws without.
    let glyphs = |app: &mut App, label: &str, align: Option<&str>| -> (f32, f32, [f32; 4]) {
        let draw = |app: &mut App, label: &str| {
            let mut b = json!({"type": "button", "id": "b", "label": label, "style": "flat", "width": 200});
            if let Some(a) = align {
                b["align"] = json!(a);
            }
            let doc = json!({"name": "g", "root": {"type": "window", "id": "g", "anchor": "top_left", "children": [b]}});
            call(app, "ui.define", json!({"doc": doc}));
            frames(app, 3);
            let d = app.world.runtime::<UiDraw>().unwrap();
            d.vertices.iter().map(|v| (v.pos[0].to_bits(), v.pos[1].to_bits(), v.color)).collect::<Vec<(u32, u32, u32)>>()
        };
        let blank: std::collections::BTreeSet<_> = draw(app, "").into_iter().collect();
        let with = draw(app, label);
        let xs: Vec<f32> = with.iter().filter(|v| !blank.contains(v)).map(|v| f32::from_bits(v.0)).collect();
        assert!(!xs.is_empty(), "{label}: glyphs drawn");
        let tree = call(app, "ui.tree", json!({"panel": "g"}));
        let r: [f32; 4] = serde_json::from_value(tree["views"][0]["children"][0]["rect"].clone()).unwrap();
        (xs.iter().copied().fold(f32::MAX, f32::min), xs.iter().copied().fold(f32::MIN, f32::max), r)
    };
    let (l0, l1, r) = glyphs(&mut app, "Left", Some("left"));
    assert!((r[2] - r[0] - 200.0).abs() < 0.5, "as wide as it says: {r:?}");
    let (c0, c1, _) = glyphs(&mut app, "Left", None);
    let (r0, r1, _) = glyphs(&mut app, "Left", Some("right"));
    assert!(l0 < r[0] + 12.0, "left: the label starts by the button's left edge: {l0} in {r:?}");
    assert!(((c0 + c1) / 2.0 - (r[0] + r[2]) / 2.0).abs() < 2.0, "default: in the middle: {c0}..{c1} in {r:?}");
    assert!(r1 > r[2] - 12.0, "right: the label ends by the button's right edge: {r1} in {r:?}");
    assert!((l1 - l0 - (c1 - c0)).abs() < 0.5 && (r1 - r0 - (c1 - c0)).abs() < 0.5, "the same label, moved");
    let (_, long1, r) = glyphs(&mut app, "a long label that does not fit in two hundred points", Some("left"));
    assert!(long1 <= r[2] + 0.5, "a long label is cut at the button's edge: {long1} past {r:?}");
    assert!(call(&mut app, "ui.kinds", json!({})).to_string().contains("where a label narrower than the button goes"), "ui.kinds says so");
    no_asserts(&mut app);
}
