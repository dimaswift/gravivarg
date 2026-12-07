//! The view tree: a panel document expanded against this frame's data. Plain data, the same
//! for every backend: the ImGui backend draws it, `ui.tree` returns it, `ui.act` finds a view
//! in it by id and runs its actions.
use crate::{
    doc::{Kind, Node, Panel},
    expr::{Scope, text, truthy},
};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, rc::Rc};

/// Views in one frame over all panels. A loop over a huge array stops here.
pub const MAX_VIEWS: usize = 20_000;

/// One widget of this frame.
#[derive(Clone, Debug)]
pub struct View {
    /// Unique in the frame. Explicit ids are used as written; others are paths.
    pub id: String,
    pub kind: &'static Kind,
    /// The kind's properties, evaluated. Absent ones are absent.
    pub props: Vec<(&'static str, Value)>,
    /// The edited value of a value kind (from `value` or `bind`).
    pub value: Value,
    pub enabled: bool,
    pub tooltip: String,
    pub children: Vec<View>,
    /// The document node (its actions) and the loop variables it was made under.
    pub node: Rc<Node>,
    pub locals: Rc<Vec<(String, Value)>>,
    /// The UI state path this view writes on change (`bind`), evaluated.
    pub bind: Option<String>,
    /// Viewport rectangle in points `[x0, y0, x1, y1]`: set by a backend that laid the view out.
    pub rect: Option<[f32; 4]>,
}

impl View {
    pub fn prop(&self, name: &str) -> Option<&Value> {
        self.props.iter().find(|(k, _)| *k == name).map(|(_, v)| v)
    }
    pub fn text(&self, name: &str) -> String {
        self.prop(name).map(text).unwrap_or_default()
    }
    pub fn flag(&self, name: &str, default: bool) -> bool {
        self.prop(name).map_or(default, truthy)
    }
    /// A finite number property.
    pub fn num(&self, name: &str) -> Option<f64> {
        self.prop(name).and_then(Value::as_f64).filter(|n| n.is_finite())
    }
    /// A `[x, y]` property (a single number counts for both).
    pub fn pair(&self, name: &str) -> Option<[f32; 2]> {
        match self.prop(name)? {
            Value::Array(a) if a.len() == 2 => {
                let x = a[0].as_f64().filter(|n| n.is_finite())?;
                let y = a[1].as_f64().filter(|n| n.is_finite())?;
                Some([x as f32, y as f32])
            }
            v => v.as_f64().filter(|n| n.is_finite()).map(|n| [n as f32, n as f32]),
        }
    }

    /// Depth-first search by id.
    pub fn find<'a>(&'a self, id: &str) -> Option<&'a View> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(id))
    }

    /// `ui.tree`'s form of a view.
    pub fn to_json(&self, rects: bool) -> Value {
        let mut o = Map::new();
        o.insert("id".into(), json!(self.id));
        o.insert("type".into(), json!(self.kind.name));
        for (k, v) in &self.props {
            o.insert((*k).into(), v.clone());
        }
        if self.kind.value {
            o.insert("value".into(), self.value.clone());
        }
        if let Some(b) = &self.bind {
            o.insert("bind".into(), json!(b));
        }
        if !self.enabled {
            o.insert("enabled".into(), json!(false));
        }
        if !self.tooltip.is_empty() {
            o.insert("tooltip".into(), json!(self.tooltip));
        }
        let events = self.node.events();
        if !events.is_empty() {
            o.insert("events".into(), json!(events));
        }
        if rects && let Some(r) = self.rect {
            // whole points are enough to aim a click
            o.insert("rect".into(), json!(r.map(|v| (v * 10.0).round() / 10.0)));
        }
        if !self.children.is_empty() {
            o.insert("children".into(), self.children.iter().map(|c| c.to_json(rects)).collect());
        }
        Value::Object(o)
    }

    pub fn count(&self) -> usize {
        1 + self.children.iter().map(View::count).sum::<usize>()
    }
}

/// Expands panels into views. One per frame: it keeps the ids used so far and the view budget.
pub struct Expander<'a> {
    pub vars: &'a [(&'a str, &'a Value)],
    /// Id → how many views asked for it (duplicates get `#2`, `#3`, ...).
    used: BTreeMap<String, u32>,
    pub views: usize,
    /// Ids that were asked for twice, and whether the view budget ran out (reported once).
    pub duplicates: Vec<String>,
    pub truncated: bool,
}

impl<'a> Expander<'a> {
    pub fn new(vars: &'a [(&'a str, &'a Value)], views_so_far: usize) -> Self {
        Expander { vars, used: BTreeMap::new(), views: views_so_far, duplicates: Vec::new(), truncated: false }
    }

    /// Ids already taken by earlier panels of this frame.
    pub fn with_used(mut self, used: BTreeMap<String, u32>) -> Self {
        self.used = used;
        self
    }
    pub fn into_used(self) -> BTreeMap<String, u32> {
        self.used
    }

    /// The panel's root view; None when its `if` is false.
    pub fn panel(&mut self, p: &Panel) -> Option<View> {
        let locals = Rc::new(Vec::new());
        let mut out = Vec::new();
        self.node(&p.root, &p.name, 0, &locals, true, &mut out, true);
        out.into_iter().next()
    }

    fn unique(&mut self, id: String) -> String {
        let n = self.used.entry(id.clone()).or_insert(0);
        *n += 1;
        if *n == 1 {
            id
        } else {
            if *n == 2 {
                self.duplicates.push(id.clone());
            }
            format!("{id}#{n}")
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn node(
        &mut self,
        n: &Rc<Node>,
        parent: &str,
        pos: usize,
        locals: &Rc<Vec<(String, Value)>>,
        enabled: bool,
        out: &mut Vec<View>,
        root: bool,
    ) {
        let Some(each) = &n.each else {
            let auto = if root { parent.to_string() } else { format!("{parent}/{}{pos}", n.kind.name) };
            self.one(n, auto, locals, enabled, out);
            return;
        };
        let list = each.eval(&Scope { vars: self.vars, locals });
        let items: Vec<Value> = match list {
            Value::Array(a) => a,
            Value::Object(o) => o.into_iter().map(|(k, v)| json!({"key": k, "value": v})).collect(),
            Value::Number(c) => (0..c.as_f64().unwrap_or(0.0).clamp(0.0, MAX_VIEWS as f64) as u64).map(Value::from).collect(),
            _ => Vec::new(),
        };
        for (i, item) in items.into_iter().enumerate() {
            if self.views >= MAX_VIEWS {
                self.truncated = true;
                return;
            }
            let mut l = (**locals).clone();
            l.push((n.var.clone(), item));
            l.push((n.index.clone(), Value::from(i)));
            let l = Rc::new(l);
            let name = match &n.key {
                Some(k) => text(&k.eval(&Scope { vars: self.vars, locals: &l })),
                None => i.to_string(),
            };
            self.one(n, format!("{parent}/{}{pos}[{name}]", n.kind.name), &l, enabled, out);
        }
    }

    fn one(&mut self, n: &Rc<Node>, auto_id: String, locals: &Rc<Vec<(String, Value)>>, enabled: bool, out: &mut Vec<View>) {
        if self.views >= MAX_VIEWS {
            self.truncated = true;
            return;
        }
        let scope = Scope { vars: self.vars, locals };
        if let Some(c) = &n.cond
            && !truthy(&c.eval(&scope))
        {
            return;
        }
        self.views += 1;
        let id = match &n.id {
            Some(t) => {
                let s = text(&t.eval(&scope));
                if s.is_empty() { auto_id } else { s }
            }
            None => auto_id,
        };
        let id = self.unique(id);
        let enabled = enabled && n.enabled.as_ref().is_none_or(|e| truthy(&e.eval(&scope)));
        let props: Vec<(&'static str, Value)> = n.props.iter().map(|(k, t)| (*k, t.eval(&scope))).collect();
        let bind = n.bind.as_ref().map(|b| text(&b.eval(&scope)));
        let value = match &bind {
            Some(path) => state_get(self.vars, path).cloned().unwrap_or(Value::Null),
            None => props.iter().find(|(k, _)| *k == "value").map_or(Value::Null, |(_, v)| v.clone()),
        };
        let tooltip = n.tooltip.as_ref().map(|t| text(&t.eval(&scope))).unwrap_or_default();
        let mut children = Vec::new();
        for (i, c) in n.children.iter().enumerate() {
            self.node(c, &id, i, locals, enabled, &mut children, false);
        }
        out.push(View {
            id,
            kind: n.kind,
            props,
            value,
            enabled,
            tooltip,
            children,
            node: n.clone(),
            locals: locals.clone(),
            bind,
            rect: None,
        });
    }
}

/// The value at a `state.a.b` path (the first segment must be `state`).
pub fn state_get<'a>(vars: &[(&str, &'a Value)], path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.');
    if parts.next() != Some("state") {
        return None;
    }
    let mut cur = *vars.iter().find(|(k, _)| *k == "state").map(|(_, v)| v)?;
    for p in parts {
        cur = match cur {
            Value::Object(o) => o.get(p)?,
            Value::Array(a) => a.get(p.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// Write `value` at a `state.a.b` path inside the UI state object, making objects on the way.
/// Refuses paths that are not under `state`, are deeper than 16, or walk through a non-object.
pub fn state_set(state: &mut Value, path: &str, value: Value) -> Result<(), String> {
    let parts: Vec<&str> = path.split('.').collect();
    if parts.len() < 2 || parts[0] != "state" || parts.iter().any(|p| p.is_empty()) {
        return Err(format!("'{path}' is not a UI state path (state.<name>[.<name>...])"));
    }
    if parts.len() > 17 {
        return Err(format!("'{path}' is deeper than 16 names"));
    }
    if !state.is_object() {
        *state = Value::Object(Map::new());
    }
    let mut cur = state;
    for (i, p) in parts[1..].iter().enumerate() {
        let last = i + 2 == parts.len();
        let Value::Object(o) = cur else { return Err(format!("'{path}': {} is not an object", parts[..i + 1].join("."))) };
        if last {
            o.insert((*p).to_string(), value);
            return Ok(());
        }
        let next = o.entry((*p).to_string()).or_insert_with(|| Value::Object(Map::new()));
        if next.is_null() {
            *next = Value::Object(Map::new());
        }
        cur = next;
    }
    Err(format!("'{path}' is not a UI state path"))
}

/// Fill `state` with `defaults` where it has nothing (objects merge key by key).
pub fn state_defaults(state: &mut Value, defaults: &Value) {
    let Value::Object(d) = defaults else { return };
    if !state.is_object() {
        *state = Value::Object(Map::new());
    }
    let Value::Object(s) = state else { return };
    for (k, v) in d {
        match s.get_mut(k) {
            None => {
                s.insert(k.clone(), v.clone());
            }
            Some(cur) if cur.is_object() && v.is_object() => state_defaults(cur, v),
            Some(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Panel;

    fn expand(doc: Value, data: Value) -> (Option<View>, Vec<String>, bool) {
        let p = Panel::parse(&doc).unwrap_or_else(|e| panic!("{e}"));
        let data = data.as_object().cloned().unwrap_or_default();
        let vars = crate::expr::vars_of(&data);
        let mut e = Expander::new(&vars, 0);
        let v = e.panel(&p);
        (v, e.duplicates, e.truncated)
    }
    fn ids(v: &View, out: &mut Vec<String>) {
        out.push(v.id.clone());
        v.children.iter().for_each(|c| ids(c, out));
    }

    #[test]
    fn views_follow_the_data() {
        let doc = json!({"name": "parts", "root": {"type": "window", "title": "Parts ({len(cat.kinds)})", "children": [
            {"type": "text", "text": "none", "if": "{len(cat.kinds) == 0}"},
            {"type": "item", "each": "{cat.kinds}", "as": "k", "key": "{k.name}", "label": "{i + 1}. {k.name}",
             "selected": "{state.pick == k.name}", "enabled": "{!k.locked}"},
            {"type": "button", "id": "parts.spawn", "label": "Spawn", "enabled": "{state.pick}"},
        ]}});
        let data = json!({"cat": {"kinds": [{"name": "gear"}, {"name": "rod", "locked": true}]}, "state": {"pick": "gear"}});
        let (v, dup, cut) = expand(doc.clone(), data);
        let v = v.unwrap();
        assert!(dup.is_empty() && !cut);
        assert_eq!(v.text("title"), "Parts (2)");
        let mut all = Vec::new();
        ids(&v, &mut all);
        assert_eq!(all, vec!["parts", "parts/item1[gear]", "parts/item1[rod]", "parts.spawn"]);
        let gear = v.find("parts/item1[gear]").unwrap();
        assert_eq!((gear.text("label").as_str(), gear.flag("selected", false), gear.enabled), ("1. gear", true, true));
        let rod = v.find("parts/item1[rod]").unwrap();
        assert_eq!((rod.text("label").as_str(), rod.flag("selected", false), rod.enabled), ("2. rod", false, false));
        assert!(v.find("parts.spawn").unwrap().enabled);

        let (v, _, _) = expand(doc, json!({"cat": {"kinds": []}, "state": {}}));
        let v = v.unwrap();
        let mut all = Vec::new();
        ids(&v, &mut all);
        assert_eq!(all, vec!["parts", "parts/text0", "parts.spawn"], "the empty note shows, no items");
        assert!(!v.find("parts.spawn").unwrap().enabled);
    }

    #[test]
    fn a_disabled_parent_disables_its_children_and_a_false_if_removes_them() {
        let doc = json!({"name": "p", "root": {"type": "window", "children": [
            {"type": "group", "enabled": "{on}", "children": [{"type": "button", "id": "a", "label": "A"}]},
            {"type": "group", "if": "{on}", "children": [{"type": "button", "id": "b", "label": "B"}]},
        ]}});
        let (v, _, _) = expand(doc.clone(), json!({"on": false}));
        let v = v.unwrap();
        assert!(!v.find("a").unwrap().enabled);
        assert!(v.find("b").is_none());
        let (v, _, _) = expand(doc, json!({"on": true}));
        let v = v.unwrap();
        assert!(v.find("a").unwrap().enabled && v.find("b").unwrap().enabled);
    }

    #[test]
    fn bound_values_come_from_the_state() {
        let doc = json!({"name": "p", "root": {"type": "window", "children": [
            {"type": "input", "id": "name", "bind": "state.project.name"},
            {"type": "slider", "id": "speed", "value": "{sim.timescale}", "max": 4},
            {"type": "toggle", "id": "row", "each": "{rows}", "as": "r", "key": "{r}", "bind": "state.on.{r}"},
        ]}});
        let (v, _, _) =
            expand(doc, json!({"state": {"project": {"name": "crane"}, "on": {"b": true}}, "sim": {"timescale": 2}, "rows": ["a", "b"]}));
        let v = v.unwrap();
        let name = v.find("name").unwrap();
        assert_eq!((name.value.clone(), name.bind.as_deref()), (json!("crane"), Some("state.project.name")));
        assert_eq!(v.find("speed").unwrap().value, json!(2));
        // an explicit id inside a loop repeats: the second one is renamed and reported
        assert_eq!(v.find("row").unwrap().value, json!(null));
        assert_eq!(v.find("row#2").unwrap().value, json!(true));
        let j = v.to_json(false);
        assert_eq!(
            j["children"][0],
            json!({"id": "name", "type": "input", "value": "crane", "bind": "state.project.name", "events": ["change"]})
        );
    }

    #[test]
    fn duplicate_ids_and_huge_loops_are_reported() {
        let doc = json!({"name": "p", "root": {"type": "window", "children": [
            {"type": "button", "id": "same", "label": "1"}, {"type": "button", "id": "same", "label": "2"},
            {"type": "text", "each": "{n}", "text": "{item}"},
        ]}});
        let (v, dup, cut) = expand(doc, json!({"n": 1e9}));
        assert_eq!(dup, vec!["same"]);
        assert!(cut, "the loop stops at the view budget");
        assert_eq!(v.unwrap().count(), MAX_VIEWS);
    }

    #[test]
    fn state_paths() {
        let mut s = json!({});
        state_set(&mut s, "state.a.b", json!(1)).unwrap();
        state_set(&mut s, "state.a.c", json!([1, 2])).unwrap();
        state_set(&mut s, "state.top", json!("x")).unwrap();
        assert_eq!(s, json!({"a": {"b": 1, "c": [1, 2]}, "top": "x"}));
        assert!(state_set(&mut s, "state.top.under", json!(1)).unwrap_err().contains("is not an object"));
        assert!(state_set(&mut s, "sim.paused", json!(1)).is_err());
        assert!(state_set(&mut s, "state", json!(1)).is_err());
        assert!(state_set(&mut s, "state..x", json!(1)).is_err());
        assert!(state_set(&mut s, &format!("state{}", ".a".repeat(17)), json!(1)).unwrap_err().contains("deeper"));
        let vars = [("state", &s)];
        assert_eq!(state_get(&vars, "state.a.c.1"), Some(&json!(2)));
        assert_eq!(state_get(&vars, "state.nope.x"), None);
        state_defaults(&mut s, &json!({"a": {"b": 9, "d": 4}, "top": "y", "new": true}));
        assert_eq!(s, json!({"a": {"b": 1, "c": [1, 2], "d": 4}, "top": "x", "new": true}), "existing values win");
    }
}
