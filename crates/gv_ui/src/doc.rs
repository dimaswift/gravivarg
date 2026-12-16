//! Panel documents: the JSON an agent, a mod or the game writes to describe a piece of UI, and
//! the checked form it is parsed into once ([`Panel`], a tree of [`Node`]s with their templates
//! and actions parsed).
//!
//! ```json
//! { "format": "gv-ui/1", "name": "sim",
//!   "data": { "sim": { "call": "sim.status" } },
//!   "root": { "type": "window", "title": "Simulation", "anchor": "top", "children": [
//!     { "type": "button", "id": "sim.start", "label": "{sim.paused ? 'Start' : 'Pause'}",
//!       "on_click": { "call": "{sim.paused ? 'sim.resume' : 'sim.pause'}" } },
//!     { "type": "slider", "label": "Speed", "value": "{sim.timescale}", "min": 0, "max": 4,
//!       "on_change": { "call": "sim.set", "params": { "timescale": "{value}" } } } ] } }
//! ```
//!
//! Everything is checked when the panel is defined, with the place of the mistake in the
//! message (`root.children[1].on_change: unknown key 'parms' (similar: ["params"])`), so a
//! mistake never shows up as a blank spot at run time. [`KINDS`] is the widget vocabulary
//! (`ui.kinds` returns it).
use crate::expr::Template;
use serde_json::{Map, Value};
use std::{collections::BTreeMap, rc::Rc};

pub const FORMAT: &str = "gv-ui/1";
/// Nodes in one panel document, and how deep they nest.
pub const MAX_NODES: usize = 4000;
pub const MAX_DEPTH: usize = 32;
/// Actions in one event's list (with nested `then` / `else`).
pub const MAX_ACTIONS: usize = 64;

/// One property a widget kind reads.
#[derive(Clone, Copy, Debug)]
pub struct Prop {
    pub name: &'static str,
    /// `text`, `bool`, `number`, `[x, y]`, `color`, a `"a" | "b"` choice, ...
    pub ty: &'static str,
    pub doc: &'static str,
}
const fn p(name: &'static str, ty: &'static str, doc: &'static str) -> Prop {
    Prop { name, ty, doc }
}

/// A widget kind: what a node's `"type"` may be.
#[derive(Debug)]
pub struct Kind {
    pub name: &'static str,
    pub doc: &'static str,
    /// Takes `children`.
    pub container: bool,
    pub props: &'static [Prop],
    /// Events it reports: `on_<event>` holds the actions.
    pub events: &'static [&'static str],
    /// Has a value the user edits: takes `value` or `bind`, reports `change`.
    pub value: bool,
}

/// Properties every node takes.
pub const COMMON: &[Prop] = &[
    p("id", "text", "stable name for ui.act and ui.tree; unique in the whole UI (default: a path made of kinds and positions)"),
    p("if", "bool", "the node (and its children) exists only while this is true"),
    p("each", "array", "repeat the node for every item of this array (an object gives {key, value} items, a number n gives 0..n-1)"),
    p("as", "name", "the loop variable (default: item)"),
    p("index", "name", "the loop position variable (default: i)"),
    p("key", "text", "names a loop item in its id instead of its position (stays the same when the list is reordered)"),
    p("enabled", "bool", "false greys the node (and its children) out and stops its events"),
    p("tooltip", "text", "shown when the pointer rests on the node"),
];

const VALUE: Prop = p("value", "any", "the value shown (an expression over the panel's data)");
const BIND: Prop = p("bind", "path", "'state.<path>': shows that UI state value and writes it on change (instead of value)");
const LABEL: Prop = p("label", "text", "the text on or beside the widget");
const WIDTH: Prop = p("width", "number", "width in points; negative = the rest of the line minus that much");

pub const KINDS: &[Kind] = &[
    Kind {
        name: "window",
        doc: "A top-level window. With `anchor` it sticks to a side or corner of the viewport; without, it floats where the user drags it.",
        container: true,
        props: &[
            p("title", "text", "title bar text"),
            p(
                "anchor",
                "\"top_left\" | \"top\" | \"top_right\" | \"left\" | \"center\" | \"right\" | \"bottom_left\" | \"bottom\" | \"bottom_right\"",
                "stick to that place of the viewport",
            ),
            p("offset", "[x, y]", "distance from the anchor (default [8, 8]); for a floating window, its first position"),
            p("size", "[w, h]", "size in points; 0 on an axis fits the content (default [0, 0])"),
            p(
                "max_size",
                "[w, h]",
                "the most it grows to on each axis, points; 0: no limit; negative: the viewport less that much (a window that fits its content scrolls past it)",
            ),
            p("fill", "\"width\" | \"height\"", "an anchored window spans the viewport on that axis"),
            p("title_bar", "bool", "show the title bar (default: true for floating windows, false for anchored ones)"),
            p("resizable", "bool", "the user can resize it (default false)"),
            p("collapsible", "bool", "the title bar collapses it (default false)"),
            p("closable", "bool", "show a close button; pressing it reports `close`"),
            p("background", "number", "background opacity 0..1 (default: the theme's)"),
            p("scrollbar", "bool", "show a scrollbar when the content is taller than `size` (default true)"),
            p("menu_bar", "bool", "the window has a menu bar (put a `menu_bar` node first)"),
            p("inputs", "bool", "false lets clicks pass through to the game (labels, overlays)"),
        ],
        events: &["close"],
        value: false,
    },
    Kind {
        name: "modal",
        doc: "A dialog that blocks the rest of the UI while `open` is true.",
        container: true,
        props: &[
            p("title", "text", "title bar text"),
            p("open", "bool", "shown while true (required)"),
            p("closable", "bool", "show a close button; pressing it reports `close` (set the state `open` reads to false there)"),
            p("size", "[w, h]", "size in points; 0 on an axis fits the content"),
        ],
        events: &["close"],
        value: false,
    },
    Kind {
        name: "panel",
        doc: "A region inside a window with its own scrolling.",
        container: true,
        props: &[
            WIDTH,
            p("height", "number", "height in points; 0 = the rest of the window; negative = the rest minus that much"),
            p("border", "\"none\" | \"line\" | \"frame\"", "outline (default none)"),
            p("fit", "bool", "as tall as its content (then `height` is ignored)"),
        ],
        events: &[],
        value: false,
    },
    Kind {
        name: "row",
        doc: "Its children side by side.",
        container: true,
        props: &[p("spacing", "number", "points between children (default: the theme's)")],
        events: &[],
        value: false,
    },
    Kind {
        name: "group",
        doc: "Its children as one block (a column inside a row).",
        container: true,
        props: &[],
        events: &[],
        value: false,
    },
    Kind {
        name: "collapsing",
        doc: "A header that shows or hides its children.",
        container: true,
        props: &[LABEL, p("open", "bool", "open when first shown (default false)")],
        events: &[],
        value: false,
    },
    Kind { name: "tabs", doc: "A tab bar; its children are `tab` nodes.", container: true, props: &[], events: &[], value: false },
    Kind {
        name: "tab",
        doc: "One tab of `tabs`: its children show while it is selected.",
        container: true,
        props: &[LABEL, p("select", "bool", "true selects the tab (for one frame is enough)")],
        events: &["click"],
        value: false,
    },
    Kind {
        name: "table",
        doc: "A grid: each child is one cell, filled row by row.",
        container: true,
        props: &[
            p(
                "columns",
                "number | array",
                "how many columns, or one {label, width} (or a label) per column; width > 0 fixed points, < 0 a stretch weight",
            ),
            p("header", "bool", "show the column labels (default: true when any column has a label)"),
            p("borders", "bool", "draw cell borders (default false)"),
            p("striped", "bool", "alternate row backgrounds (default false)"),
            p("height", "number", "scroll inside this height (default: as tall as the rows)"),
        ],
        events: &[],
        value: false,
    },
    Kind {
        name: "menu_bar",
        doc: "A menu bar: at the top of a window with `menu_bar`, or across the viewport when it is a panel's root.",
        container: true,
        props: &[],
        events: &[],
        value: false,
    },
    Kind {
        name: "menu",
        doc: "A menu in a `menu_bar` or another `menu`; its children are `menu_item`, `menu`, `separator`.",
        container: true,
        props: &[LABEL],
        events: &[],
        value: false,
    },
    Kind {
        name: "menu_item",
        doc: "An entry of a `menu`.",
        container: false,
        props: &[
            LABEL,
            p("shortcut", "text", "shortcut text shown at the right (display only)"),
            p("checked", "bool", "show a check mark"),
        ],
        events: &["click"],
        value: false,
    },
    Kind {
        name: "text",
        doc: "A line or paragraph of text.",
        container: false,
        props: &[
            p("text", "text", "what it says"),
            p(
                "style",
                "\"normal\" | \"dim\" | \"wrap\" | \"bullet\"",
                "dim = secondary colour, wrap = wraps at the window edge, bullet = with a dot",
            ),
            p("color", "color", "text colour: [r, g, b, a] in 0..1, \"#rrggbb[aa]\", or a theme colour name"),
            p("size", "number", "font size in points (default: the theme's)"),
        ],
        events: &[],
        value: false,
    },
    Kind { name: "heading", doc: "A section title with a rule.", container: false, props: &[LABEL], events: &[], value: false },
    Kind { name: "separator", doc: "A horizontal rule.", container: false, props: &[], events: &[], value: false },
    Kind {
        name: "spacer",
        doc: "Empty space.",
        container: false,
        props: &[p("width", "number", "points (default 0)"), p("height", "number", "points (default: one line spacing)")],
        events: &[],
        value: false,
    },
    Kind {
        name: "button",
        doc: "A push button.",
        container: false,
        props: &[
            LABEL,
            WIDTH,
            p("height", "number", "height in points (default: one line)"),
            p("small", "bool", "no padding (fits in a line of text)"),
            p("style", "\"default\" | \"primary\" | \"danger\" | \"flat\"", "theme role (default: default)"),
            p("active", "bool", "drawn pressed (a mode that is on)"),
            p(
                "align",
                "\"left\" | \"center\" | \"right\"",
                "where a label narrower than the button goes (with a `width`; default center); a longer one is cut at its edge",
            ),
        ],
        events: &["click"],
        value: false,
    },
    Kind { name: "toggle", doc: "A check box.", container: false, props: &[LABEL, VALUE, BIND], events: &["change"], value: true },
    Kind {
        name: "radio",
        doc: "One choice of several: `selected` says whether it is the current one; `click` picks it.",
        container: false,
        props: &[LABEL, p("selected", "bool", "drawn as chosen")],
        events: &["click"],
        value: false,
    },
    Kind {
        name: "item",
        doc: "A selectable line (lists, browsers).",
        container: false,
        props: &[LABEL, p("selected", "bool", "drawn highlighted"), p("height", "number", "height in points (default: one line)")],
        events: &["click", "double_click"],
        value: false,
    },
    Kind {
        name: "slider",
        doc: "A slider. `change` fires while it is dragged, `commit` when it is released.",
        container: false,
        props: &[
            LABEL,
            VALUE,
            BIND,
            p("min", "number", "lowest value (default 0)"),
            p("max", "number", "highest value (default 1)"),
            p("integer", "bool", "whole numbers only"),
            p("format", "text", "printf format of the number, e.g. \"%.2fx\" (default \"%.3f\", \"%d\" for integers)"),
            p("log", "bool", "logarithmic scale"),
            WIDTH,
        ],
        events: &["change", "commit"],
        value: true,
    },
    Kind {
        name: "number",
        doc: "A number field (type a value, or drag it with `drag`).",
        container: false,
        props: &[
            LABEL,
            VALUE,
            BIND,
            p("min", "number", "lowest value"),
            p("max", "number", "highest value"),
            p("step", "number", "the +/- buttons' step (0 = no buttons; default 0)"),
            p("integer", "bool", "whole numbers only"),
            p("format", "text", "printf format of the number (default \"%.3f\")"),
            p("drag", "bool", "drag to change instead of typing"),
            WIDTH,
        ],
        events: &["change", "commit"],
        value: true,
    },
    Kind {
        name: "input",
        doc: "A text field. `change` fires on every edit, `submit` on Enter.",
        container: false,
        props: &[
            LABEL,
            VALUE,
            BIND,
            p("hint", "text", "greyed text shown while empty"),
            p("lines", "number", "more than 1 makes a multi-line box of that many lines"),
            p("password", "bool", "show dots"),
            p("focus", "bool", "takes the keyboard focus when its window appears, and whenever this turns true"),
            p("max", "number", "longest text in bytes (default 256, at most 65536)"),
            WIDTH,
        ],
        events: &["change", "submit"],
        value: true,
    },
    Kind {
        name: "combo",
        doc: "A drop-down choice.",
        container: false,
        props: &[LABEL, VALUE, BIND, p("options", "array", "the choices: values, or {value, label} objects"), WIDTH],
        events: &["change"],
        value: true,
    },
    Kind {
        name: "progress",
        doc: "A progress bar.",
        container: false,
        props: &[
            p("value", "number", "0..1"),
            p("text", "text", "text on the bar (default: the percentage)"),
            p(
                "color",
                "role | colour",
                "the bar's fill: a role (ok, warn, danger...) or a colour, a little see-through so its text reads; default the theme's",
            ),
            WIDTH,
            p("height", "number", "height in points"),
        ],
        events: &[],
        value: false,
    },
    Kind {
        name: "swatch",
        doc: "A colour square.",
        container: false,
        props: &[p("color", "color", "the colour"), p("size", "number", "side in points (default: one line)")],
        events: &["click"],
        value: false,
    },
    Kind {
        name: "shapes",
        doc: "Lines, boxes, circles and text drawn in viewport points over (or under) the windows: selection boxes, guides, labels on things in the world.",
        container: false,
        props: &[
            p("layer", "\"front\" | \"back\"", "over every window (default) or under them"),
            p(
                "items",
                "array",
                "shapes: {rect: [x0, y0, x1, y1]} | {line: [x0, y0, x1, y1]} | {circle: [x, y, r]} | {text: \"..\", at: [x, y]}, each with color, and fill (bool), thickness, rounding where they apply",
            ),
        ],
        events: &[],
        value: false,
    },
];

pub fn kind(name: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.name == name)
}

impl Kind {
    pub fn is(&self, name: &str) -> bool {
        self.name == name
    }
}

/// What a UI event does. Lists run in order; a failed `call` runs its `else` and stops the
/// rest of the list.
#[derive(Clone, Debug)]
pub enum Action {
    /// Call an API method. `result` (or `error`) is in scope for `then` (`else`).
    Call { method: Template, params: Template, then: Vec<Action>, otherwise: Vec<Action> },
    /// Write a UI state value: `{"set": "state.a.b", "value": ...}`.
    Set { path: Template, value: Template },
    /// Flip a UI state bool: `{"toggle": "state.a.b"}`.
    Toggle { path: Template },
}

/// A parsed node of a panel document.
#[derive(Debug)]
pub struct Node {
    pub kind: &'static Kind,
    pub id: Option<Template>,
    pub cond: Option<Template>,
    pub each: Option<Template>,
    pub var: String,
    pub index: String,
    pub key: Option<Template>,
    pub enabled: Option<Template>,
    pub tooltip: Option<Template>,
    pub bind: Option<Template>,
    /// The kind's own properties that the document sets.
    pub props: Vec<(&'static str, Template)>,
    /// Event name → actions.
    pub actions: BTreeMap<&'static str, Vec<Action>>,
    pub children: Vec<Rc<Node>>,
}

impl Node {
    pub fn prop(&self, name: &str) -> Option<&Template> {
        self.props.iter().find(|(k, _)| *k == name).map(|(_, t)| t)
    }
    /// Events that do something here (have actions, or write a bound value).
    pub fn events(&self) -> Vec<&'static str> {
        let mut ev: Vec<&'static str> = self.actions.keys().copied().collect();
        if self.bind.is_some() && !ev.contains(&"change") {
            ev.push("change");
        }
        ev
    }
}

/// A read-only API call whose result a panel's expressions see under a name.
#[derive(Clone, Debug)]
pub struct DataSource {
    pub name: String,
    pub method: String,
    /// May use `state` and `ui` (`{"filter": "{state.browser.filter}"}`); the source is read
    /// again whenever they evaluate differently.
    pub params: Template,
    /// Call it every this many frames (1 = every frame). 0 = once, and again after any UI action
    /// (and every 30 frames while it fails, so a source that was asked before the content it
    /// reads was loaded fills in).
    pub every: u32,
}

/// A checked panel document.
#[derive(Debug)]
pub struct Panel {
    pub name: String,
    pub data: Vec<DataSource>,
    /// Defaults merged into the UI state when the panel is defined (existing values win).
    pub state: Value,
    /// Panels draw in ascending order (ties by name); later ones are in front when they overlap.
    pub order: i32,
    pub root: Rc<Node>,
    /// The document as it was given (`ui.list {docs}` returns it).
    pub source: Value,
    pub nodes: usize,
}

fn at(path: &str, msg: impl std::fmt::Display) -> String {
    format!("{path}: {msg}")
}

fn similar<'a>(name: &str, known: impl Iterator<Item = &'a str>) -> String {
    let s = gv_core::registry::similar(name, known);
    if s.is_empty() { String::new() } else { format!(" (similar: {s:?})") }
}

fn object<'a>(v: &'a Value, path: &str, what: &str) -> Result<&'a Map<String, Value>, String> {
    v.as_object().ok_or_else(|| at(path, format!("{what} must be an object, got {}", kind_of(v))))
}

fn kind_of(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a bool",
        Value::Number(_) => "a number",
        Value::String(_) => "text",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

fn template(v: &Value, path: &str) -> Result<Template, String> {
    Template::parse(v).map_err(|e| at(path, e))
}

impl Panel {
    /// Parse and check a panel document.
    pub fn parse(doc: &Value) -> Result<Panel, String> {
        let o = object(doc, "panel", "a panel document")?;
        for k in o.keys() {
            if !["format", "name", "data", "state", "order", "root"].contains(&k.as_str()) {
                return Err(format!(
                    "panel: unknown key '{k}'{}; a panel has format, name, data, state, order, root",
                    similar(k, ["format", "name", "data", "state", "order", "root"].into_iter())
                ));
            }
        }
        if let Some(f) = o.get("format")
            && f != FORMAT
        {
            return Err(format!("panel.format: {f} is not a format this engine reads (\"{FORMAT}\")"));
        }
        let name = o.get("name").and_then(Value::as_str).ok_or("panel.name: a panel needs a name (text)")?;
        check_name(name).map_err(|e| format!("panel.name: {e}"))?;
        let mut data = Vec::new();
        if let Some(d) = o.get("data") {
            for (k, v) in object(d, "panel.data", "data")? {
                let path = format!("panel.data.{k}");
                if k == "state" || k == "ui" || k == "value" || k == "result" || k == "error" {
                    return Err(at(&path, "this name is taken (state, ui, value, result and error mean something in every panel)"));
                }
                check_name(k).map_err(|e| at(&path, e))?;
                let s = object(v, &path, "a data source")?;
                for key in s.keys() {
                    if !["call", "params", "every"].contains(&key.as_str()) {
                        return Err(at(
                            &path,
                            format!(
                                "unknown key '{key}'{}; a data source has call, params, every",
                                similar(key, ["call", "params", "every"].into_iter())
                            ),
                        ));
                    }
                }
                let method = s
                    .get("call")
                    .and_then(Value::as_str)
                    .ok_or_else(|| at(&path, "needs \"call\": the API method to read (e.g. \"sim.status\")"))?;
                let every = match s.get("every") {
                    None => 1,
                    Some(e) => e
                        .as_u64()
                        .filter(|n| *n <= 3600)
                        .ok_or_else(|| at(&path, "every: frames between calls, 0 (once and after UI actions) to 3600"))?
                        as u32,
                };
                if method.starts_with("ui.") {
                    return Err(at(&path, format!("'{method}' is not a data source: the panel already sees `state` and `ui`")));
                }
                let params = match s.get("params") {
                    None => Template::Const(Value::Object(Map::new())),
                    Some(p) => template(p, &format!("{path}.params"))?,
                };
                data.push(DataSource { name: k.clone(), method: method.to_string(), params, every });
            }
        }
        data.sort_by(|a: &DataSource, b| a.name.cmp(&b.name));
        let state = o.get("state").cloned().unwrap_or(Value::Null);
        if !(state.is_null() || state.is_object()) {
            return Err(format!("panel.state: default UI state must be an object, got {}", kind_of(&state)));
        }
        let order = match o.get("order") {
            None => 0,
            Some(v) => v.as_i64().filter(|n| n.abs() <= 1_000_000).ok_or("panel.order: a whole number")? as i32,
        };
        let root = o.get("root").ok_or("panel.root: a panel needs a root node (usually {\"type\": \"window\", ...})")?;
        let mut nodes = 0;
        let root = parse_node(root, "root", 0, &mut nodes)?;
        if !(root.kind.is("window") || root.kind.is("modal") || root.kind.is("menu_bar") || root.kind.is("shapes")) {
            return Err(format!(
                "panel.root: the root must be a window, modal, menu_bar or shapes node, not '{}' (put it inside a window)",
                root.kind.name
            ));
        }
        Ok(Panel { name: name.to_string(), data, state, order, root, source: doc.clone(), nodes })
    }
}

/// Panel, theme and data source names: 1 to 64 of `A-Z a-z 0-9 _ - .`.
pub fn check_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty() && name.len() <= 64 && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'));
    if ok { Ok(()) } else { Err(format!("'{name}' is not a name: 1 to 64 characters of A-Z a-z 0-9 _ - .")) }
}

fn ident(v: &Value, path: &str) -> Result<String, String> {
    let s = v.as_str().ok_or_else(|| at(path, "a variable name (text)"))?;
    let ok =
        !s.is_empty() && s.len() <= 32 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') && !s.as_bytes()[0].is_ascii_digit();
    if ok && !["true", "false", "null"].contains(&s) {
        Ok(s.to_string())
    } else {
        Err(at(path, format!("'{s}' is not a variable name (letters, digits and _)")))
    }
}

fn parse_node(v: &Value, path: &str, depth: usize, count: &mut usize) -> Result<Rc<Node>, String> {
    let o = object(v, path, "a node")?;
    *count += 1;
    if *count > MAX_NODES {
        return Err(at(path, format!("a panel holds at most {MAX_NODES} nodes (use `each` for repeated ones)")));
    }
    if depth >= MAX_DEPTH {
        return Err(at(path, format!("nodes nest at most {MAX_DEPTH} deep")));
    }
    let ty = o.get("type").and_then(Value::as_str).ok_or_else(|| at(path, "a node needs \"type\" (ui.kinds lists the kinds)"))?;
    let Some(k) = kind(ty) else {
        return Err(at(path, format!("unknown type '{ty}'{}; ui.kinds lists the kinds", similar(ty, KINDS.iter().map(|k| k.name)))));
    };
    let mut n = Node {
        kind: k,
        id: None,
        cond: None,
        each: None,
        var: "item".into(),
        index: "i".into(),
        key: None,
        enabled: None,
        tooltip: None,
        bind: None,
        props: Vec::new(),
        actions: BTreeMap::new(),
        children: Vec::new(),
    };
    for (key, val) in o {
        let kp = format!("{path}.{key}");
        match key.as_str() {
            "type" => {}
            "id" => n.id = Some(template(val, &kp)?),
            "if" => n.cond = Some(template(val, &kp)?),
            "each" => n.each = Some(template(val, &kp)?),
            "as" => n.var = ident(val, &kp)?,
            "index" => n.index = ident(val, &kp)?,
            "key" => n.key = Some(template(val, &kp)?),
            "enabled" => n.enabled = Some(template(val, &kp)?),
            "tooltip" => n.tooltip = Some(template(val, &kp)?),
            "children" => {
                if !k.container {
                    return Err(at(&kp, format!("a '{}' has no children", k.name)));
                }
                let list = val.as_array().ok_or_else(|| at(&kp, "children must be an array of nodes"))?;
                for (i, c) in list.iter().enumerate() {
                    let child = parse_node(c, &format!("{kp}[{i}]"), depth + 1, count)?;
                    if k.is("tabs") && !child.kind.is("tab") {
                        return Err(at(&format!("{kp}[{i}]"), format!("a child of 'tabs' must be a 'tab', not '{}'", child.kind.name)));
                    }
                    if child.kind.is("tab") && !k.is("tabs") {
                        return Err(at(&format!("{kp}[{i}]"), format!("a 'tab' goes inside 'tabs', not inside '{}'", k.name)));
                    }
                    n.children.push(child);
                }
            }
            "bind" if k.value => {
                let s = val.as_str().ok_or_else(|| at(&kp, "bind is a UI state path (text), e.g. \"state.browser.filter\""))?;
                if !s.starts_with("state.") || s.len() <= 6 {
                    return Err(at(
                        &kp,
                        format!(
                            "'{s}' is not a UI state path: bind writes UI state, so it starts with \"state.\" (to change the game, use on_change with a call)"
                        ),
                    ));
                }
                n.bind = Some(template(val, &kp)?);
            }
            ev if ev.starts_with("on_") => {
                let name = &ev[3..];
                let Some(event) = k.events.iter().find(|e| **e == name) else {
                    let known: Vec<String> = k.events.iter().map(|e| format!("on_{e}")).collect();
                    return Err(at(
                        path,
                        format!("a '{}' has no '{ev}' event{}; it has {known:?}", k.name, similar(ev, known.iter().map(String::as_str))),
                    ));
                };
                let mut total = 0;
                n.actions.insert(event, parse_actions(val, &kp, &mut total)?);
            }
            other => {
                let Some(prop) = k.props.iter().find(|p| p.name == other) else {
                    let known: Vec<&str> = k
                        .props
                        .iter()
                        .map(|p| p.name)
                        .chain(COMMON.iter().map(|p| p.name))
                        .chain(k.container.then_some("children"))
                        .collect();
                    return Err(at(
                        path,
                        format!("a '{}' has no property '{other}'{}; it has {known:?}", k.name, similar(other, known.iter().copied())),
                    ));
                };
                n.props.push((prop.name, template(val, &kp)?));
            }
        }
    }
    if n.bind.is_some() && n.prop("value").is_some() {
        return Err(at(path, "give either value or bind, not both"));
    }
    if n.each.is_none() && n.key.is_some() {
        return Err(at(path, "key names the items of an `each` loop; this node has no each"));
    }
    if k.is("modal") && n.prop("open").is_none() {
        return Err(at(path, "a modal needs \"open\": the condition that shows it (e.g. \"{state.confirm_delete}\")"));
    }
    Ok(Rc::new(n))
}

fn parse_actions(v: &Value, path: &str, total: &mut usize) -> Result<Vec<Action>, String> {
    let list: Vec<&Value> = match v {
        Value::Array(a) => a.iter().collect(),
        other => vec![other],
    };
    let mut out = Vec::new();
    for (i, a) in list.iter().enumerate() {
        let ap = if v.is_array() { format!("{path}[{i}]") } else { path.to_string() };
        let o = object(a, &ap, "an action")?;
        *total += 1;
        if *total > MAX_ACTIONS {
            return Err(at(path, format!("an event runs at most {MAX_ACTIONS} actions")));
        }
        let keys: Vec<&str> = o.keys().map(String::as_str).collect();
        let only = |allowed: &[&str]| -> Result<(), String> {
            match keys.iter().find(|k| !allowed.contains(k)) {
                Some(k) => Err(at(&ap, format!("unknown key '{k}'{}; this action has {allowed:?}", similar(k, allowed.iter().copied())))),
                None => Ok(()),
            }
        };
        let text = |key: &str| -> Result<Template, String> {
            let val = &o[key];
            if !val.is_string() {
                return Err(at(&format!("{ap}.{key}"), format!("must be text, got {}", kind_of(val))));
            }
            template(val, &format!("{ap}.{key}"))
        };
        let state_path = |key: &str| -> Result<Template, String> {
            let s = o[key].as_str().unwrap_or("");
            if !s.starts_with("state.") || s.len() <= 6 {
                return Err(at(
                    &format!("{ap}.{key}"),
                    format!("'{s}' is not a UI state path: it starts with \"state.\" (to change the game, use a call)"),
                ));
            }
            text(key)
        };
        if o.contains_key("call") {
            only(&["call", "params", "then", "else"])?;
            let then = match o.get("then") {
                Some(t) => parse_actions(t, &format!("{ap}.then"), total)?,
                None => Vec::new(),
            };
            let otherwise = match o.get("else") {
                Some(t) => parse_actions(t, &format!("{ap}.else"), total)?,
                None => Vec::new(),
            };
            let params = match o.get("params") {
                Some(p) => template(p, &format!("{ap}.params"))?,
                None => Template::Const(Value::Object(Map::new())),
            };
            out.push(Action::Call { method: text("call")?, params, then, otherwise });
        } else if o.contains_key("set") {
            only(&["set", "value"])?;
            let value = o.get("value").ok_or_else(|| at(&ap, "set needs \"value\""))?;
            out.push(Action::Set { path: state_path("set")?, value: template(value, &format!("{ap}.value"))? });
        } else if o.contains_key("toggle") {
            only(&["toggle"])?;
            out.push(Action::Toggle { path: state_path("toggle")? });
        } else {
            return Err(at(
                &ap,
                "an action is {\"call\": method, \"params\": {..}}, {\"set\": \"state.path\", \"value\": ..} or {\"toggle\": \"state.path\"}",
            ));
        }
    }
    Ok(out)
}

/// The widget vocabulary as JSON (`ui.kinds`).
pub fn kinds_json() -> Value {
    let props = |list: &[Prop]| -> Value { list.iter().map(|p| serde_json::json!({"name": p.name, "type": p.ty, "doc": p.doc})).collect() };
    serde_json::json!({
        "format": FORMAT,
        "common": props(COMMON),
        "kinds": KINDS.iter().map(|k| serde_json::json!({
            "type": k.name,
            "doc": k.doc,
            "children": k.container,
            "props": props(k.props),
            "events": k.events.iter().map(|e| format!("on_{e}")).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "actions": [
            {"form": {"call": "<method>", "params": {}, "then": [], "else": []}, "doc": "call an API method; `result` is in scope for then, `error` ({code, message, hint}) for else"},
            {"form": {"set": "state.<path>", "value": "<any>"}, "doc": "write a UI state value"},
            {"form": {"toggle": "state.<path>"}, "doc": "flip a UI state bool"},
        ],
        "scope": {
            "<data name>": "the result of that data source's call",
            "state": "UI state (ui.state reads it; set, toggle and bind write it)",
            "ui": "{width, height, scale, frame, theme, mouse: [x, y]}: the viewport in points",
            "<loop variables>": "inside `each`: the item (`as`, default item) and its position (`index`, default i)",
            "value": "in on_change / on_commit / on_submit actions: the new value",
        },
        "functions": crate::expr::FUNCTIONS.iter().map(|(_, sig, doc)| serde_json::json!({"call": sig, "doc": doc})).collect::<Vec<_>>(),
        "templates": "a string that is exactly one {expression} keeps the value's type; otherwise the parts are joined as text; {{ and }} are literal braces",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn err(doc: Value) -> String {
        Panel::parse(&doc).expect_err("should be refused")
    }
    fn win(children: Value) -> Value {
        json!({"name": "t", "root": {"type": "window", "children": children}})
    }

    #[test]
    fn a_panel_parses_with_its_actions() {
        let p = Panel::parse(&json!({
            "format": "gv-ui/1", "name": "sim", "order": 3,
            "data": {"sim": {"call": "sim.status"}, "cat": {"call": "build.catalog", "every": 0}},
            "state": {"speed": 1},
            "root": {"type": "window", "title": "Sim", "anchor": "top", "children": [
                {"type": "button", "id": "sim.start", "label": "{sim.paused ? 'Start' : 'Pause'}",
                 "on_click": [{"call": "sim.resume", "then": {"set": "state.ran", "value": true}, "else": [{"toggle": "state.failed"}]}]},
                {"type": "slider", "bind": "state.speed", "min": 0, "max": 4,
                 "on_change": {"call": "sim.set", "params": {"timescale": "{value}"}}},
                {"type": "item", "each": "{cat.kinds}", "as": "k", "key": "{k.name}", "label": "{k.name}"},
            ]},
        }))
        .unwrap();
        assert_eq!((p.name.as_str(), p.order, p.nodes, p.data.len()), ("sim", 3, 4, 2));
        assert_eq!(p.data.iter().map(|d| (d.name.as_str(), d.every)).collect::<Vec<_>>(), vec![("cat", 0), ("sim", 1)]);
        let b = &p.root.children[0];
        assert_eq!(b.events(), vec!["click"]);
        let Action::Call { then, otherwise, .. } = &b.actions["click"][0] else { panic!("a call") };
        assert!(matches!(then[0], Action::Set { .. }) && matches!(otherwise[0], Action::Toggle { .. }));
        assert_eq!(p.root.children[1].events(), vec!["change"], "bind and on_change are one event");
        assert_eq!(p.root.children[2].var, "k");
    }

    #[test]
    fn mistakes_are_refused_with_their_place() {
        let cases: Vec<(Value, &str)> = vec![
            (json!({"root": {"type": "window"}}), "panel.name"),
            (json!({"name": "bad name", "root": {"type": "window"}}), "not a name"),
            (json!({"name": "t", "root": {"type": "window"}, "extra": 1}), "unknown key 'extra'"),
            (json!({"name": "t", "format": "gv-ui/9", "root": {"type": "window"}}), "not a format"),
            (json!({"name": "t"}), "needs a root"),
            (json!({"name": "t", "root": {"type": "button", "label": "x"}}), "the root must be a window"),
            (json!({"name": "t", "data": {"state": {"call": "sim.status"}}, "root": {"type": "window"}}), "this name is taken"),
            (
                json!({"name": "t", "data": {"s": {"cal": "sim.status"}}, "root": {"type": "window"}}),
                "unknown key 'cal' (similar: [\"call\"])",
            ),
            (win(json!([{"type": "buton"}])), "unknown type 'buton' (similar: [\"button\"])"),
            (win(json!([{"type": "button", "lable": "x"}])), "no property 'lable' (similar: [\"label\"])"),
            (win(json!([{"type": "button", "on_change": {"call": "x.y"}}])), "no 'on_change' event"),
            (win(json!([{"type": "button", "children": []}])), "has no children"),
            (win(json!([{"type": "button", "label": "{a +}"}])), "root.children[0].label"),
            (win(json!([{"type": "button", "on_click": {"cal": "x.y"}}])), "an action is"),
            (win(json!([{"type": "button", "on_click": {"call": "x.y", "parms": {}}}])), "unknown key 'parms' (similar: [\"params\"])"),
            (win(json!([{"type": "button", "on_click": {"set": "sim.paused", "value": 1}}])), "not a UI state path"),
            (win(json!([{"type": "button", "on_click": {"set": "state.x"}}])), "set needs \"value\""),
            (win(json!([{"type": "toggle", "bind": "sim.paused"}])), "not a UI state path"),
            (win(json!([{"type": "toggle", "bind": "state.a", "value": true}])), "either value or bind"),
            (win(json!([{"type": "text", "bind": "state.a"}])), "no property 'bind'"),
            (win(json!([{"type": "tabs", "children": [{"type": "text", "text": "x"}]}])), "must be a 'tab'"),
            (win(json!([{"type": "modal", "title": "x"}])), "a modal needs \"open\""),
            (win(json!([{"type": "text", "key": "{i}"}])), "has no each"),
            (win(json!([{"type": "text", "each": "{list}", "as": "1x"}])), "not a variable name"),
            (win(json!(["text"])), "a node must be an object"),
        ];
        for (doc, needle) in cases {
            let e = err(doc.clone());
            assert!(e.contains(needle), "{doc}\n  gave: {e}\n  expected to contain: {needle}");
        }
    }

    #[test]
    fn size_limits() {
        let mut deep = json!({"type": "text", "text": "x"});
        for _ in 0..MAX_DEPTH + 2 {
            deep = json!({"type": "group", "children": [deep]});
        }
        assert!(err(win(json!([deep]))).contains("nest at most"));
        let many: Vec<Value> = (0..MAX_NODES + 1).map(|_| json!({"type": "separator"})).collect();
        assert!(err(win(Value::Array(many))).contains("at most 4000 nodes"));
        let actions: Vec<Value> = (0..MAX_ACTIONS + 1).map(|_| json!({"toggle": "state.x"})).collect();
        assert!(err(win(json!([{"type": "button", "on_click": actions}]))).contains("at most 64 actions"));
    }

    #[test]
    fn the_vocabulary_is_consistent() {
        let mut names: Vec<&str> = KINDS.iter().map(|k| k.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), KINDS.len(), "kind names are unique");
        for k in KINDS {
            let mut props: Vec<&str> = k.props.iter().map(|p| p.name).collect();
            props.sort_unstable();
            props.dedup();
            assert_eq!(props.len(), k.props.len(), "{}: property names are unique", k.name);
            for p in k.props {
                assert!(!COMMON.iter().any(|c| c.name == p.name), "{}.{} shadows a common property", k.name, p.name);
                assert!(!p.name.starts_with("on_") && p.name != "children" && p.name != "type");
            }
            assert_eq!(k.value, k.props.iter().any(|p| p.name == "bind"), "{}: value kinds take bind", k.name);
            assert_eq!(k.value, k.events.contains(&"change"), "{}: value kinds report change", k.name);
        }
        let j = kinds_json();
        assert_eq!(j["kinds"].as_array().unwrap().len(), KINDS.len());
        assert!(j["functions"].as_array().unwrap().len() >= 25);
    }
}
