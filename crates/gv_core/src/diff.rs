//! Structural diffs of world state, for agents ("what changed between these two snapshots?")
//! and for desync/regression debugging. Works on the JSON image, so it sees exactly what
//! `entity.get` shows. Opaque resources are compared by hash only.
use crate::{Entity, World, world::ReflectError};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Change {
    /// RFC 6901 pointer inside the compared value (`/pos/0`).
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub a: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub b: Option<Value>,
}

/// Recursive JSON diff. Numbers within `eps` are equal. Stops after `max` changes.
pub fn diff_values(a: &Value, b: &Value, eps: f64, max: usize) -> (Vec<Change>, bool) {
    let mut out = Vec::new();
    let truncated = !walk(a, b, &mut String::new(), eps, max, &mut out);
    (out, truncated)
}

fn esc(k: &str) -> String {
    k.replace('~', "~0").replace('/', "~1")
}

/// Returns false when `max` was reached.
fn walk(a: &Value, b: &Value, path: &mut String, eps: f64, max: usize, out: &mut Vec<Change>) -> bool {
    if out.len() >= max {
        return false;
    }
    match (a, b) {
        (Value::Object(ma), Value::Object(mb)) => {
            let keys: std::collections::BTreeSet<&String> = ma.keys().chain(mb.keys()).collect();
            for k in keys {
                let len = path.len();
                path.push('/');
                path.push_str(&esc(k));
                let ok = match (ma.get(k), mb.get(k)) {
                    (Some(x), Some(y)) => walk(x, y, path, eps, max, out),
                    (x, y) => push(out, path, x.cloned(), y.cloned(), max),
                };
                path.truncate(len);
                if !ok {
                    return false;
                }
            }
            true
        }
        (Value::Array(va), Value::Array(vb)) => {
            for i in 0..va.len().max(vb.len()) {
                let len = path.len();
                path.push('/');
                path.push_str(&i.to_string());
                let ok = match (va.get(i), vb.get(i)) {
                    (Some(x), Some(y)) => walk(x, y, path, eps, max, out),
                    (x, y) => push(out, path, x.cloned(), y.cloned(), max),
                };
                path.truncate(len);
                if !ok {
                    return false;
                }
            }
            true
        }
        (Value::Number(x), Value::Number(y)) => {
            let same = match (x.as_f64(), y.as_f64()) {
                (Some(fx), Some(fy)) if eps > 0.0 => (fx - fy).abs() <= eps,
                _ => x == y,
            };
            same || push(out, path, Some(a.clone()), Some(b.clone()), max)
        }
        _ if a == b => true,
        _ => push(out, path, Some(a.clone()), Some(b.clone()), max),
    }
}

fn push(out: &mut Vec<Change>, path: &str, a: Option<Value>, b: Option<Value>, max: usize) -> bool {
    if out.len() >= max {
        return false;
    }
    out.push(Change { path: if path.is_empty() { "/".into() } else { path.to_string() }, a, b });
    out.len() < max
}

#[derive(Serialize, Debug, Default)]
pub struct WorldDiff {
    pub tick_a: u64,
    pub tick_b: u64,
    pub identical: bool,
    pub spawned: Vec<Entity>,
    pub despawned: Vec<Entity>,
    /// component name → entity → changes (only entities alive in both).
    pub components: BTreeMap<String, BTreeMap<String, Vec<Change>>>,
    /// component name → entities that gained / lost it.
    pub added: BTreeMap<String, Vec<Entity>>,
    pub removed: BTreeMap<String, Vec<Entity>>,
    pub resources: BTreeMap<String, Vec<Change>>,
    pub truncated: bool,
    pub change_count: usize,
}

fn column_map(col: &Value) -> BTreeMap<String, Value> {
    col.as_array()
        .map(|rows| rows.iter().filter_map(|r| Some((r.get(0)?.as_str()?.to_string(), r.get(1)?.clone()))).collect())
        .unwrap_or_default()
}

/// Diff `a` → `b`. `max` bounds the total number of reported field changes.
pub fn world_diff(a: &World, b: &World, eps: f64, max: usize) -> Result<WorldDiff, ReflectError> {
    let ja = a.to_json(true)?;
    let jb = b.to_json(true)?;
    let mut d = WorldDiff { tick_a: a.tick, tick_b: b.tick, ..Default::default() };

    let ea: std::collections::BTreeSet<Entity> = a.entities().collect();
    let eb: std::collections::BTreeSet<Entity> = b.entities().collect();
    d.spawned = eb.difference(&ea).copied().collect();
    d.despawned = ea.difference(&eb).copied().collect();

    let empty = serde_json::Map::new();
    let ca = ja["components"].as_object().unwrap_or(&empty);
    let cb = jb["components"].as_object().unwrap_or(&empty);
    let names: std::collections::BTreeSet<&String> = ca.keys().chain(cb.keys()).collect();
    let mut budget = max;
    for name in names {
        let ma = ca.get(name).map(column_map).unwrap_or_default();
        let mb = cb.get(name).map(column_map).unwrap_or_default();
        for (e, va) in &ma {
            let Ok(ent) = e.parse::<Entity>() else {
                continue;
            };
            match mb.get(e) {
                Some(vb) => {
                    if budget == 0 {
                        d.truncated |= va != vb;
                        continue;
                    }
                    let (ch, trunc) = diff_values(va, vb, eps, budget);
                    d.truncated |= trunc;
                    if !ch.is_empty() {
                        budget -= ch.len();
                        d.change_count += ch.len();
                        d.components.entry(name.clone()).or_default().insert(e.clone(), ch);
                    }
                }
                None if eb.contains(&ent) => d.removed.entry(name.clone()).or_default().push(ent),
                None => {}
            }
        }
        for e in mb.keys() {
            if !ma.contains_key(e)
                && let Ok(ent) = e.parse::<Entity>()
                && ea.contains(&ent)
            {
                d.added.entry(name.clone()).or_default().push(ent);
            }
        }
    }

    let ra = ja["resources"].as_object().unwrap_or(&empty);
    let rb = jb["resources"].as_object().unwrap_or(&empty);
    let rnames: std::collections::BTreeSet<&String> = ra.keys().chain(rb.keys()).collect();
    for name in rnames {
        let (va, vb) = (ra.get(name).unwrap_or(&Value::Null), rb.get(name).unwrap_or(&Value::Null));
        if va == &json!("<opaque>") && vb == &json!("<opaque>") {
            // Compare opaque resources by their binary hash.
            let (ha, hb) = (resource_hash(a, name)?, resource_hash(b, name)?);
            if ha != hb {
                d.change_count += 1;
                d.resources.insert(name.clone(), vec![Change { path: "/".into(), a: Some(json!(ha)), b: Some(json!(hb)) }]);
            }
            continue;
        }
        let (ch, trunc) = diff_values(va, vb, eps, budget.max(1));
        d.truncated |= trunc;
        if !ch.is_empty() {
            budget = budget.saturating_sub(ch.len());
            d.change_count += ch.len();
            d.resources.insert(name.clone(), ch);
        }
    }
    d.identical = d.spawned.is_empty()
        && d.despawned.is_empty()
        && d.components.is_empty()
        && d.added.is_empty()
        && d.removed.is_empty()
        && d.resources.is_empty()
        && !d.truncated
        && a.tick == b.tick;
    Ok(d)
}

fn resource_hash(w: &World, name: &str) -> Result<String, ReflectError> {
    let Some(&i) = w.registry.res_by_name.get(name) else {
        return Ok("-".into());
    };
    let info = &w.registry.resources[i];
    let Some(cell) = w.resources[i].as_ref() else {
        return Ok("-".into());
    };
    let bytes = postcard::to_stdvec((info.ser)(cell.borrow().as_ref())).map_err(|e| ReflectError::Format(e.to_string()))?;
    Ok(crate::snapshot::hash_hex(crate::snapshot::fnv1a(&bytes)))
}
