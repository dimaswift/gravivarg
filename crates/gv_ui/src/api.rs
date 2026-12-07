//! `ui.*`: define, show and inspect panels, act on views, read and write UI state, themes.
//!
//! Every method is host state (`.host()`): the UI is not simulation state, so script hooks
//! never touch it. Methods that change the UI are `.mutates().no_rollback()` (an atomic batch
//! cannot undo them, and a data source may not call them).
use crate::{
    doc::{Panel, kinds_json},
    input::{MAX_INPUT_EVENTS, UiInput},
    theme::{THEME_FORMAT, Theme},
    ui::{self, Ui, refresh, run_event, target},
    view::{state_get, state_set},
};
use gv_core::{ApiError, App, JsonSchema, spec};
use serde::Deserialize;
use serde_json::{Value, json};

fn yes() -> bool {
    true
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DefineParams {
    /// The panel document: {format: "gv-ui/1", name, data, state, order, root}. `ui.kinds`
    /// lists the node types, their properties and events, actions and expression functions.
    doc: Value,
    /// Show it at once (default true); `ui.show` switches it later.
    #[serde(default = "yes")]
    show: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NameParams {
    /// Panel name.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ShowParams {
    /// Panel name.
    name: String,
    /// true shows it, false hides it (its state stays).
    shown: bool,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct ListParams {
    /// Include each panel's document.
    #[serde(default)]
    docs: bool,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct TreeParams {
    /// Only this panel's views.
    #[serde(default)]
    panel: Option<String>,
    /// Include each view's screen rectangle [x0, y0, x1, y1] in points (default true; only an
    /// engine that draws the UI has them).
    #[serde(default = "yes")]
    rects: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ActParams {
    /// The view's id (`ui.tree` lists them).
    id: String,
    /// Which event: click, double_click, change, commit, submit, close (default: the view's
    /// first event, e.g. click for a button).
    #[serde(default)]
    event: Option<String>,
    /// The new value for change / commit / submit (a toggle without one flips).
    #[serde(default)]
    value: Option<Value>,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct StateParams {
    /// A UI state path such as "state.browser.filter" (default: the whole state).
    #[serde(default)]
    path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetParams {
    /// A UI state path such as "state.browser.filter".
    path: String,
    /// The value to write.
    value: Value,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct ThemeParams {
    /// Switch to this theme.
    #[serde(default)]
    name: Option<String>,
    /// Define (or replace) a theme: {format: "gv-ui-theme/1", name, base, font_size, scale,
    /// colors, vars, roles}; it becomes the current one unless `name` says otherwise.
    #[serde(default)]
    define: Option<Value>,
    /// Also list the style colour and variable names a theme may set.
    #[serde(default)]
    names: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InputParams {
    /// Input for the next UI frames, in order: {type: "mouse_move", pos: [x, y]},
    /// {type: "mouse_button", button: "left", down: true}, {type: "wheel", delta: [0, -1]},
    /// {type: "key", key: "enter", down: true}, {type: "text", text: "abc"},
    /// {type: "mouse_leave"}, {type: "focus", focused: true}. Positions are points.
    events: Vec<UiInput>,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct LoadParams {
    /// A panel (*.ui.json) or theme (*.theme.json) file, e.g. "core:/ui/sim.ui.json"
    /// (default: read every package's /ui/ folder again).
    #[serde(default)]
    path: Option<String>,
}

fn no_ui() -> ApiError {
    ApiError::bad_state("this engine has no UI").hint("the UI plugin is part of every engine built by gv_engine::build_app")
}

fn unknown_panel(ui: &Ui, name: &str) -> ApiError {
    let similar = gv_core::registry::similar(name, ui.panels.keys().map(String::as_str));
    ApiError::not_found("panel", name).with("similar", json!(similar)).hint("ui.list lists the panels")
}

fn define(app: &mut App, p: DefineParams) -> Result<Value, ApiError> {
    let panel = Panel::parse(&p.doc).map_err(|e| ApiError::invalid(e).hint("ui.kinds lists node types, properties, events and actions"))?;
    let mut ui = app.world.runtime_mut::<Ui>().ok_or_else(no_ui)?;
    let (name, nodes) = (panel.name.clone(), panel.nodes);
    let replaced = ui.define(panel, p.show, None);
    Ok(json!({"name": name, "nodes": nodes, "replaced": replaced, "shown": p.show}))
}

fn remove(app: &mut App, p: NameParams) -> Result<Value, ApiError> {
    let mut ui = app.world.runtime_mut::<Ui>().ok_or_else(no_ui)?;
    if ui.panels.remove(&p.name).is_none() {
        return Err(unknown_panel(&ui, &p.name));
    }
    ui.data.remove(&p.name);
    Ok(json!({"removed": p.name}))
}

fn show(app: &mut App, p: ShowParams) -> Result<Value, ApiError> {
    let mut ui = app.world.runtime_mut::<Ui>().ok_or_else(no_ui)?;
    if !ui.panels.contains_key(&p.name) {
        return Err(unknown_panel(&ui, &p.name));
    }
    ui.panels.get_mut(&p.name).expect("checked").shown = p.shown;
    ui.dirty = true;
    Ok(json!({"name": p.name, "shown": p.shown}))
}

fn list(app: &mut App, p: ListParams) -> Result<Value, ApiError> {
    let ui = app.world.runtime::<Ui>().ok_or_else(no_ui)?;
    let panels: Vec<Value> = ui
        .panels
        .values()
        .map(|e| {
            let errors: serde_json::Map<String, Value> = ui
                .data
                .get(&e.panel.name)
                .map(|m| m.iter().filter_map(|(k, f)| f.error.as_ref().map(|err| (k.clone(), json!(err)))).collect())
                .unwrap_or_default();
            let mut v = json!({
                "name": e.panel.name, "shown": e.shown, "order": e.panel.order, "nodes": e.panel.nodes,
                "data": e.panel.data.iter().map(|d| json!({"name": d.name, "call": d.method, "every": d.every})).collect::<Vec<_>>(),
            });
            if let Some(f) = &e.file {
                v["file"] = json!(f);
            }
            if !errors.is_empty() {
                v["data_errors"] = Value::Object(errors);
            }
            if p.docs {
                v["doc"] = e.panel.source.clone();
            }
            v
        })
        .collect();
    let files: serde_json::Map<String, Value> =
        ui.files.iter().map(|(path, f)| (path.clone(), json!({"defines": f.defines, "error": f.error}))).collect();
    Ok(json!({
        "panels": panels,
        "theme": ui.theme,
        "themes": ui.themes.keys().collect::<Vec<_>>(),
        "backend": ui.backend_name(),
        "frame": ui.frame,
        "host": ui.host,
        "capture": ui.capture,
        "last_frame": ui.stats,
        "files": files,
        "problems": ui.problems.iter().map(|(f, m)| json!({"frame": f, "message": m})).collect::<Vec<_>>(),
    }))
}

fn tree(app: &mut App, p: TreeParams) -> Result<Value, ApiError> {
    let drawn = app.world.runtime::<Ui>().ok_or_else(no_ui)?.backend.is_some();
    let stale = app.world.runtime::<Ui>().is_some_and(|u| u.frame == 0);
    if !drawn || stale {
        refresh(app, false);
    }
    let ui = app.world.runtime::<Ui>().ok_or_else(no_ui)?;
    if let Some(name) = &p.panel
        && !ui.panels.contains_key(name)
    {
        return Err(unknown_panel(&ui, name));
    }
    let views: Vec<Value> = ui
        .views
        .iter()
        .zip(&ui.view_panels)
        .filter(|(_, n)| p.panel.as_ref().is_none_or(|w| w == *n))
        .map(|(v, _)| v.to_json(p.rects))
        .collect();
    Ok(json!({
        "frame": ui.frame,
        "viewport": {"width": ui.host.size[0], "height": ui.host.size[1]},
        "views": views,
        "duplicates": ui.duplicates,
        "truncated": ui.truncated,
    }))
}

fn act(app: &mut App, p: ActParams) -> Result<Value, ApiError> {
    if !app.world.has_runtime::<Ui>() {
        return Err(no_ui());
    }
    refresh(app, false);
    let (t, kind, current) = {
        let ui = app.world.runtime::<Ui>().expect("checked");
        let Some(t) = target(&ui, &p.id) else {
            let ids = ui.ids();
            let similar = gv_core::registry::similar(&p.id, ids.iter().map(String::as_str));
            return Err(ApiError::not_found("view", &p.id)
                .with("similar", json!(similar))
                .hint("ui.tree lists the views of the shown panels"));
        };
        let v = ui.find(&p.id).expect("found above").1;
        (t, v.kind, v.value.clone())
    };
    let Some(&first) = kind.events.first() else {
        return Err(ApiError::invalid(format!("a '{}' has no events", kind.name)));
    };
    let event = match &p.event {
        None => first,
        Some(e) => *kind
            .events
            .iter()
            .find(|k| **k == e)
            .ok_or_else(|| ApiError::invalid(format!("a '{}' has no '{e}' event", kind.name)).with("events", json!(kind.events)))?,
    };
    if !t.enabled {
        return Err(
            ApiError::bad_state(format!("view '{}' is disabled", p.id)).hint("its `enabled` expression (or a parent's) is false right now")
        );
    }
    let value = match (event, p.value) {
        ("change" | "commit" | "submit", Some(v)) => v,
        ("change", None) if kind.is("toggle") => Value::Bool(!crate::expr::truthy(&current)),
        ("change" | "commit" | "submit", None) => current,
        (_, v) => v.unwrap_or(Value::Null),
    };
    let mut bound = None;
    if event == "change"
        && let Some(b) = &t.bind
    {
        let mut ui = app.world.runtime_mut::<Ui>().expect("checked");
        state_set(&mut ui.state, b, value.clone()).map_err(ApiError::invalid)?;
        bound = Some(b.clone());
    }
    let results = run_event(app, &t, event, value.clone());
    if let Some(mut ui) = app.world.runtime_mut::<Ui>() {
        ui.dirty = true;
    }
    let failed = results.iter().any(|r| r.get("error").is_some());
    Ok(json!({"id": p.id, "event": event, "value": value, "bound": bound, "calls": results, "ok": !failed}))
}

fn state(app: &mut App, p: StateParams) -> Result<Value, ApiError> {
    let ui = app.world.runtime::<Ui>().ok_or_else(no_ui)?;
    match &p.path {
        None => Ok(ui.state.clone()),
        Some(path) => {
            if path != "state" && !path.starts_with("state.") {
                return Err(ApiError::invalid(format!("'{path}' is not a UI state path"))
                    .hint("paths start with \"state.\", e.g. \"state.browser.filter\""));
            }
            if path == "state" {
                return Ok(ui.state.clone());
            }
            Ok(state_get(&[("state", &ui.state)], path).cloned().unwrap_or(Value::Null))
        }
    }
}

fn set(app: &mut App, p: SetParams) -> Result<Value, ApiError> {
    let mut ui = app.world.runtime_mut::<Ui>().ok_or_else(no_ui)?;
    state_set(&mut ui.state, &p.path, p.value)
        .map_err(|e| ApiError::invalid(e).hint("paths start with \"state.\", e.g. \"state.browser.filter\""))?;
    ui.dirty = true;
    Ok(json!({"path": p.path}))
}

fn theme(app: &mut App, p: ThemeParams) -> Result<Value, ApiError> {
    let mut ui = app.world.runtime_mut::<Ui>().ok_or_else(no_ui)?;
    if let Some(doc) = &p.define {
        let t = Theme::parse(doc, &ui.names)
            .map_err(|e| ApiError::invalid(e).hint("ui.theme {\"names\": true} lists the colour and variable names"))?;
        let name = t.name.clone();
        ui.define_theme(t);
        if p.name.is_none() {
            ui.use_theme(&name);
        }
    }
    if let Some(n) = &p.name
        && !ui.use_theme(n)
    {
        let similar = gv_core::registry::similar(n, ui.themes.keys().map(String::as_str));
        return Err(ApiError::not_found("theme", n)
            .with("similar", json!(similar))
            .with("themes", json!(ui.themes.keys().collect::<Vec<_>>())));
    }
    let mut out = json!({
        "theme": ui.current_theme().to_json(),
        "themes": ui.themes.keys().collect::<Vec<_>>(),
    });
    if p.names {
        out["names"] = json!({
            "colors": ui.names.colors,
            "vars": ui.names.vars.iter().map(|(n, c)| json!({"name": n, "values": c})).collect::<Vec<_>>(),
            "roles": crate::theme::ROLES.iter().map(|(n, c, d)| json!({"name": n, "default": c, "doc": d})).collect::<Vec<_>>(),
            "format": THEME_FORMAT,
        });
    }
    Ok(out)
}

fn input(app: &mut App, p: InputParams) -> Result<Value, ApiError> {
    let backend = app.world.runtime::<Ui>().ok_or_else(no_ui)?.backend_name();
    if backend == "none" {
        return Err(ApiError::bad_state("this engine does not draw its UI, so there is nothing to send input to")
            .hint("launch with mode headless, windowed or web; without drawing, ui.act runs a view's events directly"));
    }
    if p.events.len() > MAX_INPUT_EVENTS {
        return Err(ApiError::invalid(format!("at most {MAX_INPUT_EVENTS} events at a time")));
    }
    let n = p.events.len();
    for e in p.events {
        ui::push_input(app, e);
    }
    Ok(json!({"queued": n, "hint": "ImGui takes one button change per frame: let a few frames pass, then ui.tree / ui.state"}))
}

fn load(app: &mut App, p: LoadParams) -> Result<Value, ApiError> {
    if !app.world.has_runtime::<Ui>() {
        return Err(no_ui());
    }
    // Files read before are read again (an edited panel shows up without a file watcher);
    // the scan finds new ones.
    let again: Vec<gv_assets::AssetId> = {
        let ui = app.world.runtime::<Ui>().expect("checked");
        ui.files.iter().filter(|(f, _)| p.path.as_ref().is_none_or(|w| w == *f)).map(|(_, f)| f.id).collect()
    };
    if let Some(mut assets) = app.world.runtime_mut::<gv_assets::Assets>() {
        if p.path.is_none() {
            assets.remount(); // new files (on the web the mount finishes later: the scan waits)
        }
        for id in again {
            let _ = assets.reload(id);
        }
    }
    match &p.path {
        None => {
            app.world.runtime_mut::<Ui>().expect("checked").scanned = false;
            ui::scan(app);
        }
        Some(path) => ui::load_file(app, path).map_err(|e| ApiError::invalid(format!("{path}: {e}")))?,
    }
    let ui = app.world.runtime::<Ui>().expect("checked");
    let files: serde_json::Map<String, Value> = ui
        .files
        .iter()
        .filter(|(f, _)| p.path.as_ref().is_none_or(|w| w == *f))
        .map(|(path, f)| (path.clone(), json!({"defines": f.defines, "error": f.error, "loaded": f.generation != u64::MAX})))
        .collect();
    if let Some(path) = &p.path
        && let Some(e) = ui.files.get(path).and_then(|f| f.error.clone())
    {
        return Err(ApiError::invalid(format!("{path}: {e}")));
    }
    Ok(json!({"files": files}))
}

pub(crate) fn register(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "ui.define",
        spec("ui", "Define or replace a UI panel from a document (checked; errors name the place)").mutates().no_rollback().host().example(json!({"doc": {
            "name": "hello", "root": {"type": "window", "title": "Hello", "anchor": "top_right", "children": [
                {"type": "text", "text": "tick {sim.tick}"},
                {"type": "button", "id": "hello.pause", "label": "{sim.paused ? 'Resume' : 'Pause'}", "on_click": {"call": "{sim.paused ? 'sim.resume' : 'sim.pause'}"}}
            ]},
            "data": {"sim": {"call": "sim.status"}}
        }})),
        define,
    );
    api.add("ui.remove", spec("ui", "Remove a UI panel").mutates().no_rollback().host().example(json!({"name": "hello"})), remove);
    api.add(
        "ui.show",
        spec("ui", "Show or hide a UI panel").mutates().no_rollback().host().example(json!({"name": "hello", "shown": false})),
        show,
    );
    api.add("ui.list", spec("ui", "UI panels, themes, files, the backend, the last frame and recent problems").host(), list);
    api.add(
        "ui.tree",
        spec("ui", "The UI as it is now: every view with its id, type, evaluated properties, value, events and screen rect")
            .host()
            .example(json!({"panel": "hello"})),
        tree,
    );
    api.add(
        "ui.act",
        spec(
            "ui",
            "Act on a view as a user would: click a button, change a slider, submit a field (runs its actions; returns their calls)",
        )
        .mutates()
        .no_rollback()
        .host()
        .control_only()
        .example(json!({"id": "hello.pause"})),
        act,
    );
    api.add(
        "ui.state",
        spec("ui", "Read UI state (what bind, set and toggle write; panels read it as `state`)")
            .host()
            .example(json!({"path": "state.browser"})),
        state,
    );
    api.add(
        "ui.set",
        spec("ui", "Write a UI state value")
            .mutates()
            .no_rollback()
            .host()
            .example(json!({"path": "state.browser.filter", "value": "gear"})),
        set,
    );
    api.add(
        "ui.theme",
        spec("ui", "The current theme; switch ({name}) or define ({define: doc}) themes; {names: true} lists what a theme may set")
            .mutates()
            .no_rollback()
            .host()
            .example(json!({"name": "blueprint"})),
        theme,
    );
    api.add(
        "ui.kinds",
        spec("ui", "The panel vocabulary: node types with properties and events, actions, expression functions").host(),
        |_, _: ListParams| Ok(kinds_json()),
    );
    api.add(
        "ui.input",
        spec("ui", "Send pointer, key and text input to the drawn UI (points, top-left origin), as the user's devices would")
            .mutates()
            .no_rollback()
            .host()
            .control_only()
            .example(json!({"events": [{"type": "mouse_move", "pos": [100, 40]}, {"type": "mouse_button", "button": "left", "down": true}, {"type": "mouse_button", "button": "left", "down": false}]})),
        input,
    );
    api.add(
        "ui.load",
        spec("ui", "Load (or read again) a panel (*.ui.json) or theme (*.theme.json) file, or every package's /ui/ folder")
            .mutates()
            .no_rollback()
            .host()
            .example(json!({"path": "core:/ui/sim.ui.json"})),
        load,
    );
}
