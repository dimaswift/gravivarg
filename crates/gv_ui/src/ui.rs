//! The UI runtime: panels, themes, UI state, data sources, the view tree of the last frame,
//! and the action runner. One [`Ui`] per engine, a runtime resource (never hashed or saved:
//! the UI is not simulation state, it only calls the API like an agent does).
use crate::{
    backend::{Backend, FrameIn, UiEvent},
    doc::{Action, Node, Panel},
    draw::UiDraw,
    expr::{Scope, text, truthy},
    input::{Capture, Host, MAX_INPUT_EVENTS, UiInput},
    theme::{Names, Theme, builtin},
    view::{Expander, View, state_get, state_set},
};
use gv_assets::{AssetId, Assets, LoadState, Priority};
use gv_core::{ApiError, App};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};

static NULL: Value = Value::Null;
/// Problems kept for `ui.list` (older ones are dropped; all of them go to the log).
const MAX_PROBLEMS: usize = 50;
/// UI files the engine reads at start: every package's `/ui/*.ui.json` and `/ui/*.theme.json`.
pub const UI_DIR: &str = "/ui/";

pub(crate) struct Entry {
    pub panel: Rc<Panel>,
    pub shown: bool,
    /// The package file it came from.
    pub file: Option<String>,
}

pub(crate) struct Fetched {
    pub params: Value,
    pub value: Value,
    pub error: Option<String>,
    pub frame: u64,
}

pub(crate) struct File {
    pub id: AssetId,
    /// Generation last parsed (`u64::MAX` = not yet).
    pub generation: u64,
    /// The panel or theme name it defined.
    pub defines: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct FrameStats {
    pub views: usize,
    pub vertices: usize,
    pub indices: usize,
    pub cmds: usize,
    pub textures: usize,
    pub events: usize,
}

pub struct Ui {
    pub(crate) panels: BTreeMap<String, Entry>,
    pub(crate) state: Value,
    pub(crate) themes: BTreeMap<String, Theme>,
    pub(crate) theme: String,
    pub(crate) theme_version: u64,
    pub(crate) names: Names,
    /// Panel → data source → last result.
    pub(crate) data: BTreeMap<String, BTreeMap<String, Fetched>>,
    /// The roots of the last built frame (back to front) and the panel each came from.
    pub(crate) views: Vec<View>,
    pub(crate) view_panels: Vec<String>,
    pub(crate) duplicates: Vec<String>,
    pub(crate) truncated: bool,
    /// `ui` in expressions: the viewport, frame and pointer.
    pub(crate) info: Value,
    pub(crate) frame: u64,
    pub host: Host,
    pub(crate) input: Vec<UiInput>,
    pub(crate) capture: Capture,
    pub(crate) backend: Option<Box<dyn Backend>>,
    pub(crate) problems: VecDeque<(u64, String)>,
    pub(crate) clipboard_in: Option<String>,
    pub(crate) clipboard_out: Option<String>,
    pub(crate) files: BTreeMap<String, File>,
    pub(crate) scanned: bool,
    pub(crate) mouse: Option<[f32; 2]>,
    pub(crate) stats: FrameStats,
    /// An action ran since the last frame: sources with `every: 0` are read again.
    pub(crate) dirty: bool,
}

impl Ui {
    pub fn new(backend: Option<Box<dyn Backend>>) -> Ui {
        let names = crate::imgui::names();
        let mut themes = BTreeMap::new();
        for doc in builtin() {
            let t = Theme::parse(&doc, &names).expect("built-in themes parse (theme tests check them)");
            themes.insert(t.name.clone(), t);
        }
        Ui {
            panels: BTreeMap::new(),
            state: Value::Object(Map::new()),
            themes,
            theme: "dark".into(),
            theme_version: 1,
            names,
            data: BTreeMap::new(),
            views: Vec::new(),
            view_panels: Vec::new(),
            duplicates: Vec::new(),
            truncated: false,
            info: Value::Null,
            frame: 0,
            host: Host::default(),
            input: Vec::new(),
            capture: Capture::default(),
            backend,
            problems: VecDeque::new(),
            clipboard_in: None,
            clipboard_out: None,
            files: BTreeMap::new(),
            scanned: false,
            mouse: None,
            stats: FrameStats::default(),
            dirty: true,
        }
    }

    pub fn backend_name(&self) -> &'static str {
        self.backend.as_ref().map_or("none", |b| b.name())
    }

    pub(crate) fn problem(&mut self, msg: String) {
        log::warn!(target: "ui", "{msg}");
        if self.problems.len() >= MAX_PROBLEMS {
            self.problems.pop_front();
        }
        self.problems.push_back((self.frame, msg));
    }

    pub(crate) fn current_theme(&self) -> &Theme {
        self.themes.get(&self.theme).or_else(|| self.themes.get("dark")).expect("the dark theme is built in")
    }

    /// Define (or replace) a panel. Its state defaults are merged into the UI state.
    pub(crate) fn define(&mut self, panel: Panel, shown: bool, file: Option<String>) -> bool {
        crate::view::state_defaults(&mut self.state, &panel.state);
        let name = panel.name.clone();
        self.data.remove(&name);
        self.dirty = true;
        self.panels.insert(name, Entry { panel: Rc::new(panel), shown, file }).is_some()
    }

    pub(crate) fn define_theme(&mut self, theme: Theme) {
        if theme.name == self.theme {
            self.theme_version += 1;
        }
        self.themes.insert(theme.name.clone(), theme);
    }

    pub(crate) fn use_theme(&mut self, name: &str) -> bool {
        if !self.themes.contains_key(name) {
            return false;
        }
        if self.theme != name {
            self.theme = name.to_string();
            self.theme_version += 1;
        }
        true
    }

    /// Panels in drawing order (order, then name), shown ones only.
    fn shown(&self) -> Vec<Rc<Panel>> {
        let mut list: Vec<Rc<Panel>> = self.panels.values().filter(|e| e.shown).map(|e| e.panel.clone()).collect();
        list.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
        list
    }

    /// The variables a panel's expressions see.
    pub(crate) fn vars<'a>(&'a self, panel: &'a Panel) -> Vec<(&'a str, &'a Value)> {
        let data = self.data.get(&panel.name);
        let mut vars: Vec<(&str, &Value)> =
            panel.data.iter().map(|d| (d.name.as_str(), data.and_then(|m| m.get(&d.name)).map_or(&NULL, |f| &f.value))).collect();
        vars.push(("state", &self.state));
        vars.push(("ui", &self.info));
        vars
    }

    pub(crate) fn find(&self, id: &str) -> Option<(usize, &View)> {
        self.views.iter().enumerate().find_map(|(i, v)| v.find(id).map(|f| (i, f)))
    }

    pub(crate) fn ids(&self) -> Vec<String> {
        fn walk(v: &View, out: &mut Vec<String>) {
            out.push(v.id.clone());
            for c in &v.children {
                walk(c, out);
            }
        }
        let mut out = Vec::new();
        for v in &self.views {
            walk(v, &mut out);
        }
        out
    }
}

// ------------------------------------------------------------------------------- engine side

/// The host viewport (points), pixel scale and frame time, set by the engine every frame.
pub fn set_host(app: &App, host: Host) {
    if let Some(mut ui) = app.world.runtime_mut::<Ui>() {
        ui.host = host;
    }
}

/// Queue an input event for the next UI frame.
pub fn push_input(app: &App, e: UiInput) {
    if let Some(mut ui) = app.world.runtime_mut::<Ui>() {
        if let UiInput::MouseMove { pos } = &e {
            ui.mouse = Some(*pos);
        }
        if matches!(e, UiInput::MouseLeave) {
            ui.mouse = None;
        }
        if ui.input.len() < MAX_INPUT_EVENTS {
            ui.input.push(e);
        }
    }
}

/// What the UI claimed in its last frame (the engine keeps those events from the game).
pub fn capture(app: &App) -> Capture {
    app.world.runtime::<Ui>().map(|u| u.capture).unwrap_or_default()
}

/// The system clipboard's text changed (the UI pastes it).
pub fn set_clipboard(app: &App, text: String) {
    if let Some(mut ui) = app.world.runtime_mut::<Ui>() {
        ui.clipboard_in = Some(text);
    }
}

/// Text the user copied in the UI since the last call (for the system clipboard).
pub fn take_clipboard(app: &App) -> Option<String> {
    app.world.runtime_mut::<Ui>().and_then(|mut u| u.clipboard_out.take())
}

// ------------------------------------------------------------------------------------- files

/// Read every package's `/ui/` panels and themes (once; `ui.load` again).
pub(crate) fn scan(app: &mut App) {
    let paths: Vec<String> = {
        let Some(assets) = app.world.runtime::<Assets>() else { return };
        if !assets.is_mounted() {
            return;
        }
        assets.vfs().list(UI_DIR).into_iter().map(|f| f.path).filter(|p| p.ends_with(".ui.json") || p.ends_with(".theme.json")).collect()
    };
    if let Some(mut ui) = app.world.runtime_mut::<Ui>() {
        ui.scanned = true;
    }
    for p in paths {
        if let Err(e) = load_file(app, &p)
            && let Some(mut ui) = app.world.runtime_mut::<Ui>()
        {
            ui.problem(format!("{p}: {e}"));
        }
    }
}

/// Start reading a panel (`*.ui.json`) or theme (`*.theme.json`) file; it is parsed when it
/// arrives and again whenever it changes (hot reload).
pub(crate) fn load_file(app: &mut App, path: &str) -> Result<(), String> {
    if !(path.ends_with(".ui.json") || path.ends_with(".theme.json")) {
        return Err("UI files are panels (*.ui.json) or themes (*.theme.json)".into());
    }
    let id = {
        let mut assets = app.world.runtime_mut::<Assets>().ok_or("no asset system in this engine")?;
        if assets.has_sync_io() { assets.load_now(path).map_err(|e| e.to_string())? } else { assets.request(path, Priority::High)? }
    };
    let mut ui = app.world.runtime_mut::<Ui>().ok_or("no UI in this engine")?;
    match ui.files.get_mut(path) {
        Some(f) if f.id == id => {}
        Some(f) => {
            f.id = id;
            f.generation = u64::MAX;
        }
        None => {
            ui.files.insert(path.to_string(), File { id, generation: u64::MAX, defines: None, error: None });
        }
    }
    drop(ui);
    poll_files(app);
    Ok(())
}

/// Parse files that arrived or changed.
pub(crate) fn poll_files(app: &mut App) {
    let ready: Vec<(String, Result<Value, String>, u64)> = {
        let (Some(ui), Some(assets)) = (app.world.runtime::<Ui>(), app.world.runtime::<Assets>()) else { return };
        ui.files
            .iter()
            .filter_map(|(path, f)| match assets.state(f.id) {
                LoadState::Ready => {
                    let g = assets.generation(f.id);
                    (g != f.generation).then(|| {
                        let doc = assets
                            .bytes(f.id)
                            .ok_or_else(|| "not a text file".to_string())
                            .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| format!("not JSON: {e}")));
                        (path.clone(), doc, g)
                    })
                }
                LoadState::Failed(e) if f.error.as_deref() != Some(e.as_str()) => Some((path.clone(), Err(e), f.generation)),
                _ => None,
            })
            .collect()
    };
    if ready.is_empty() {
        return;
    }
    let mut ui = app.world.runtime_mut::<Ui>().expect("checked above");
    for (path, doc, generation) in ready {
        let result = doc.and_then(|doc| {
            if path.ends_with(".theme.json") {
                let t = Theme::parse(&doc, &ui.names)?;
                let name = t.name.clone();
                ui.define_theme(t);
                Ok(name)
            } else {
                let p = Panel::parse(&doc)?;
                let name = p.name.clone();
                let shown = ui.panels.get(&name).is_none_or(|e| e.shown);
                ui.define(p, shown, Some(path.clone()));
                Ok(name)
            }
        });
        let f = ui.files.get_mut(&path).expect("listed above");
        f.generation = generation;
        match result {
            Ok(name) => {
                f.defines = Some(name);
                f.error = None;
            }
            Err(e) => {
                f.error = Some(e.clone());
                ui.problem(format!("{path}: {e}"));
            }
        }
    }
}

// ------------------------------------------------------------------------------------- frame

/// The `ui.frame` system: with a backend, build, draw and dispatch a frame. Without one the
/// tree is built only when asked for (`ui.tree`, `ui.act`), so a simulation-only engine pays
/// nothing for panels nobody sees.
pub fn frame_system(app: &mut App) {
    let drawn = app.world.runtime::<Ui>().is_some_and(|u| u.backend.is_some());
    if drawn {
        let events = refresh(app, true);
        dispatch(app, events);
    } else if let Some(mut ui) = app.world.runtime_mut::<Ui>() {
        ui.input.clear();
    }
}

/// Frames between reads of an `every: 0` data source whose last read failed.
pub(crate) const FAILED_SOURCE_RETRY: u64 = 30;

/// Read data sources, expand the shown panels into views and, with `draw`, run the backend.
/// Returns the events the backend reported.
pub(crate) fn refresh(app: &mut App, draw: bool) -> Vec<UiEvent> {
    if !app.world.has_runtime::<Ui>() {
        return Vec::new();
    }
    if !app.world.runtime::<Ui>().expect("checked").scanned {
        scan(app);
    }
    poll_files(app);
    // 1. this frame's `ui` variable, and the data sources that are due
    let jobs = {
        let mut ui = app.world.runtime_mut::<Ui>().expect("checked");
        ui.frame += 1;
        ui.info = json!({
            "width": ui.host.size[0], "height": ui.host.size[1], "scale": ui.host.scale,
            "frame": ui.frame, "theme": ui.theme,
            "mouse": ui.mouse,
            "capture": {"mouse": ui.capture.mouse, "keyboard": ui.capture.keyboard},
            "windows": windows_drawn(&ui.views),
        });
        let mut jobs = Vec::new();
        for p in ui.shown() {
            let base = [("state", &ui.state), ("ui", &ui.info)];
            for d in &p.data {
                let params = d.params.eval(&Scope { vars: &base, locals: &[] });
                let due = match ui.data.get(&p.name).and_then(|m| m.get(&d.name)) {
                    None => true,
                    Some(f) => {
                        // A source read once that failed (content still loading when the panel
                        // came up) is asked again now and then, until it answers.
                        let retry = f.error.is_some() && ui.frame.saturating_sub(f.frame) >= FAILED_SOURCE_RETRY;
                        f.params != params
                            || (d.every == 0 && (ui.dirty || retry))
                            || (d.every > 0 && ui.frame.saturating_sub(f.frame) >= d.every as u64)
                    }
                };
                if due {
                    jobs.push((p.name.clone(), d.name.clone(), d.method.clone(), params));
                }
            }
        }
        ui.dirty = false;
        jobs
    };
    // 2. read them (no UI borrow held: the method runs against the whole app). Sources of the
    // same method with the same params share one call a frame: the methods only read, and the
    // game's panels read `editor.state {}` in six places.
    let mut results = Vec::with_capacity(jobs.len());
    let mut read_now: Vec<(String, Value, Result<Value, ApiError>)> = Vec::new();
    for (panel, name, method, params) in jobs {
        let r = match read_now.iter().find(|(m, p, _)| *m == method && *p == params) {
            Some((_, _, r)) => r.clone(),
            None => {
                let r = read(app, &method, params.clone());
                read_now.push((method.clone(), params.clone(), r.clone()));
                r
            }
        };
        results.push((panel, name, method, params, r));
    }
    // 3. store, expand, draw
    let mut ui = app.world.runtime_mut::<Ui>().expect("checked");
    let frame = ui.frame;
    for (panel, name, method, params, r) in results {
        let (value, error) = match r {
            Ok(v) => (v, None),
            Err(e) => (Value::Null, Some(format!("{method}: {}", e.message))),
        };
        let before = ui.data.get(&panel).and_then(|m| m.get(&name)).and_then(|f| f.error.clone());
        if let Some(e) = &error
            && before.as_ref() != Some(e)
        {
            ui.problem(format!("panel '{panel}', data '{name}': {e}"));
        }
        ui.data.entry(panel).or_default().insert(name, Fetched { params, value, error, frame });
    }
    let mut views = Vec::new();
    let mut names = Vec::new();
    let mut used = BTreeMap::new();
    let mut count = 0;
    let mut duplicates = Vec::new();
    let mut truncated = false;
    for p in ui.shown() {
        let vars = ui.vars(&p);
        let mut ex = Expander::new(&vars, count).with_used(std::mem::take(&mut used));
        if let Some(v) = ex.panel(&p) {
            views.push(v);
            names.push(p.name.clone());
        }
        count = ex.views;
        truncated |= ex.truncated;
        duplicates.append(&mut ex.duplicates);
        used = ex.into_used();
    }
    let new_dups: Vec<String> = duplicates.iter().filter(|d| !ui.duplicates.contains(d)).cloned().collect();
    for d in new_dups {
        ui.problem(format!("view id '{d}' is used more than once; the later ones are '{d}#2', ... (give them their own ids)"));
    }
    if truncated && !ui.truncated {
        ui.problem(format!("the UI has more than {} views; the rest are not shown", crate::view::MAX_VIEWS));
    }
    ui.duplicates = duplicates;
    ui.truncated = truncated;
    let mut events = Vec::new();
    let mut draw_out = None;
    if draw {
        let input = std::mem::take(&mut ui.input);
        let clipboard = ui.clipboard_in.take();
        let ui = &mut *ui;
        let theme = ui.themes.get(&ui.theme).or_else(|| ui.themes.get("dark")).expect("built in");
        if let Some(b) = ui.backend.as_mut() {
            let out = b.frame(
                FrameIn { frame, host: ui.host, input: &input, theme, theme_version: ui.theme_version, clipboard: clipboard.as_deref() },
                &mut views,
            );
            ui.capture = out.capture;
            if out.clipboard.is_some() {
                ui.clipboard_out = out.clipboard;
            }
            for p in out.problems {
                ui.problem(p);
            }
            ui.stats = FrameStats {
                views: count,
                vertices: out.draw.vertices.len(),
                indices: out.draw.indices.len(),
                cmds: out.draw.cmds.len(),
                textures: out.draw.textures.len(),
                events: out.events.len(),
            };
            events = out.events;
            draw_out = Some(out.draw);
        }
    } else {
        ui.stats.views = count;
    }
    ui.views = views;
    ui.view_panels = names;
    drop(ui);
    if let Some(d) = draw_out {
        app.world.insert_runtime::<UiDraw>(d);
    }
    events
}

/// `ui.windows`: the windows the backend drew in the last frame, `{id: [x0, y0, x1, y1]}` in
/// points (a panel drawn in the world keeps clear of them: the hand's note of the inspector).
/// Empty before the first drawn frame and without a backend that lays views out.
fn windows_drawn(views: &[View]) -> Value {
    let mut out = Map::new();
    for v in views {
        if v.kind.name == "window"
            && let Some(r) = v.rect
        {
            out.insert(v.id.clone(), json!(r));
        }
    }
    Value::Object(out)
}

/// Call a data source's method: read-only methods only.
fn read(app: &mut App, method: &str, params: Value) -> Result<Value, ApiError> {
    let Some(info) = app.api.info(method) else {
        let similar = gv_core::registry::similar(method, app.api.infos().map(|i| i.name));
        return Err(ApiError::not_found("method", method).with("similar", json!(similar)));
    };
    if info.mutates || info.deferred {
        return Err(ApiError::invalid(format!("{method} changes the world or replies later, so it cannot be a data source"))
            .hint("data sources read: use a method without the mutates or deferred flag (rpc.discover)"));
    }
    app.call_read_only(method, params)
}

// ----------------------------------------------------------------------------------- actions

/// Where an event happened: enough to run its actions after the tree is gone.
pub(crate) struct Target {
    pub panel: String,
    pub node: Rc<Node>,
    pub locals: Rc<Vec<(String, Value)>>,
    pub bind: Option<String>,
    pub enabled: bool,
}

pub(crate) fn target(ui: &Ui, id: &str) -> Option<Target> {
    let (i, v) = ui.find(id)?;
    Some(Target {
        panel: ui.view_panels[i].clone(),
        node: v.node.clone(),
        locals: v.locals.clone(),
        bind: v.bind.clone(),
        enabled: v.enabled,
    })
}

/// Run the backend's events: bound values are written now, actions at the end of the frame.
pub(crate) fn dispatch(app: &mut App, events: Vec<UiEvent>) {
    for ev in events {
        let t = {
            let Some(mut ui) = app.world.runtime_mut::<Ui>() else { return };
            let Some(t) = target(&ui, &ev.id) else { continue };
            if !t.enabled {
                continue;
            }
            if ev.event == "change"
                && let Some(b) = &t.bind
                && let Err(e) = state_set(&mut ui.state, b, ev.value.clone())
            {
                ui.problem(format!("{}: bind: {e}", ev.id));
            }
            t
        };
        if t.node.actions.contains_key(ev.event) {
            app.defer(move |app| {
                run_event(app, &t, ev.event, ev.value);
            });
        }
    }
}

/// Run a view's actions for `event` now. Returns one entry per call made.
pub(crate) fn run_event(app: &mut App, t: &Target, event: &str, value: Value) -> Vec<Value> {
    let mut out = Vec::new();
    let Some(actions) = t.node.actions.get(event) else { return out };
    let mut locals: Vec<(String, Value)> = (*t.locals).clone();
    locals.push(("value".into(), value));
    run(app, &t.panel, actions, &mut locals, &mut out);
    if let Some(mut ui) = app.world.runtime_mut::<Ui>() {
        ui.dirty = true;
    }
    out
}

fn eval(app: &App, panel: &str, locals: &[(String, Value)], t: &crate::expr::Template) -> Value {
    let Some(ui) = app.world.runtime::<Ui>() else { return Value::Null };
    let Some(p) = ui.panels.get(panel).map(|e| e.panel.clone()) else {
        // the panel was removed by an earlier action: state and ui are still there
        return t.eval(&Scope { vars: &[("state", &ui.state), ("ui", &ui.info)], locals });
    };
    let vars = ui.vars(&p);
    t.eval(&Scope { vars: &vars, locals })
}

/// Returns false when a call failed (the rest of the list does not run).
fn run(app: &mut App, panel: &str, actions: &[Action], locals: &mut Vec<(String, Value)>, out: &mut Vec<Value>) -> bool {
    for a in actions {
        match a {
            Action::Set { path, value } => {
                let p = text(&eval(app, panel, locals, path));
                let v = eval(app, panel, locals, value);
                let mut ui = app.world.runtime_mut::<Ui>().expect("the UI runs this");
                if let Err(e) = state_set(&mut ui.state, &p, v) {
                    ui.problem(format!("panel '{panel}': set: {e}"));
                }
            }
            Action::Toggle { path } => {
                let p = text(&eval(app, panel, locals, path));
                let mut ui = app.world.runtime_mut::<Ui>().expect("the UI runs this");
                let cur = truthy(state_get(&[("state", &ui.state)], &p).unwrap_or(&NULL));
                if let Err(e) = state_set(&mut ui.state, &p, Value::Bool(!cur)) {
                    ui.problem(format!("panel '{panel}': toggle: {e}"));
                }
            }
            Action::Call { method, params, then, otherwise } => {
                let m = text(&eval(app, panel, locals, method));
                let p = eval(app, panel, locals, params);
                let p = if p.is_null() { json!({}) } else { p };
                match call(app, &m, p.clone()) {
                    Ok(r) => {
                        out.push(json!({"call": m, "params": p, "result": r}));
                        if !then.is_empty() {
                            locals.push(("result".into(), r));
                            let ok = run(app, panel, then, locals, out);
                            locals.pop();
                            if !ok {
                                return false;
                            }
                        }
                    }
                    Err(e) => {
                        let err = serde_json::to_value(&e).unwrap_or(Value::Null);
                        out.push(json!({"call": m, "params": p, "error": err}));
                        if let Some(mut ui) = app.world.runtime_mut::<Ui>() {
                            ui.problem(format!("panel '{panel}': {m}: {}", e.message));
                        }
                        locals.push(("error".into(), err));
                        run(app, panel, otherwise, locals, out);
                        locals.pop();
                        return false;
                    }
                }
            }
        }
    }
    true
}

/// A call made by a panel action: like an agent's, except methods that reply later and
/// methods that act on panels (an action that clicks panels could loop forever).
fn call(app: &mut App, method: &str, params: Value) -> Result<Value, ApiError> {
    if method == "ui.act" || method == "ui.input" {
        return Err(ApiError::invalid(format!("a panel action cannot call {method}"))
            .hint("call the methods the other view's actions call instead"));
    }
    match app.api.info(method) {
        None => {
            let similar = gv_core::registry::similar(method, app.api.infos().map(|i| i.name));
            Err(ApiError::not_found("method", method).with("similar", json!(similar)))
        }
        Some(i) if i.deferred => Err(ApiError::unsupported(format!("{method} replies later; a panel action cannot wait for it"))),
        Some(_) => app.call(method, params),
    }
}
