//! Structural diffs of world state, for agents ("what changed between these two snapshots?")
//! and for desync/regression debugging. Works on the JSON image, so it sees exactly what
//! `entity.get` shows. Opaque resources are compared by hash only.
use crate::{Entity, World, world::ReflectError};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// One changed field.
#[derive(Serialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Change {
    /// RFC 6901 pointer inside the compared value (`/pos/0`).
    pub path: String,
    /// The value in a (absent: not there).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub a: Option<Value>,
    /// The value in b (absent: not there).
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

/// What changed between two states (`snapshot.diff`).
#[derive(Serialize, JsonSchema, Debug, Default)]
pub struct WorldDiff {
    pub tick_a: u64,
    pub tick_b: u64,
    /// State hashes (as snapshot.hash) of both sides.
    pub hash_a: String,
    pub hash_b: String,
    /// The two states are exactly the same (equal hashes). With `eps` > 0 a diff can list no
    /// change and still not be identical.
    pub identical: bool,
    /// Entities alive only in b / only in a (at most `max_changes` each; the counts are totals).
    pub spawned: Vec<Entity>,
    pub despawned: Vec<Entity>,
    pub spawned_count: usize,
    pub despawned_count: usize,
    /// component name → entity → changes (only entities alive in both).
    pub components: BTreeMap<String, BTreeMap<String, Vec<Change>>>,
    /// component name → entities that gained / lost it (at most `max_changes` each).
    pub added: BTreeMap<String, Vec<Entity>>,
    pub removed: BTreeMap<String, Vec<Entity>>,
    pub resources: BTreeMap<String, Vec<Change>>,
    /// The entity allocators differ (despawns, free-list order): later spawns get other ids.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allocator: Option<AllocDiff>,
    /// Data of components / resources this build does not have (orphans) that differs, by name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub orphan_columns: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub orphan_resources: Vec<String>,
    /// Something was left out (a list or the field changes hit `max_changes`).
    pub truncated: bool,
    /// Field changes found (components and resources).
    pub change_count: usize,
}

/// How two entity allocators differ.
#[derive(Serialize, JsonSchema, Debug, PartialEq)]
pub struct AllocDiff {
    /// The id the next entity.spawn gets in a / in b.
    pub next_spawn_a: Entity,
    pub next_spawn_b: Entity,
    /// Dead slots waiting for reuse in a / in b.
    pub free_a: usize,
    pub free_b: usize,
    /// Slots whose generation differs: `[index, generation in a, generation in b]` (null: no
    /// such slot yet). At most `max_changes`.
    pub generations: Vec<(u32, Option<u32>, Option<u32>)>,
}

fn column_map(col: &Value) -> BTreeMap<String, Value> {
    col.as_array()
        .map(|rows| rows.iter().filter_map(|r| Some((r.get(0)?.as_str()?.to_string(), r.get(1)?.clone()))).collect())
        .unwrap_or_default()
}

/// Keep the first `max` of `v`; true when some were dropped.
fn cap<T>(v: &mut Vec<T>, max: usize) -> bool {
    let over = v.len() > max;
    v.truncate(max);
    over
}

fn alloc_diff(a: &crate::Allocator, b: &crate::Allocator, max: usize) -> (Option<AllocDiff>, bool) {
    if a == b {
        return (None, false);
    }
    let mut generations: Vec<(u32, Option<u32>, Option<u32>)> = (0..a.len().max(b.len()) as u32)
        .filter_map(|i| {
            let (ga, gb) = (a.generation(i), b.generation(i));
            (ga != gb).then_some((i, ga, gb))
        })
        .take(max.saturating_add(1))
        .collect();
    let truncated = cap(&mut generations, max);
    let d = AllocDiff { next_spawn_a: a.peek(), next_spawn_b: b.peek(), free_a: a.free_count(), free_b: b.free_count(), generations };
    (Some(d), truncated)
}

/// Names of orphans (by snapshot key) whose data differs between the two maps.
fn orphan_diff(a: &BTreeMap<String, crate::world::Orphan>, b: &BTreeMap<String, crate::world::Orphan>) -> Vec<String> {
    let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    crate::world::base_names(keys.into_iter().filter(|k| a.get(*k) != b.get(*k)))
}

/// Diff `a` → `b`. `max` bounds the number of reported field changes and the length of every
/// entity list.
pub fn world_diff(a: &World, b: &World, eps: f64, max: usize) -> Result<WorldDiff, ReflectError> {
    let ja = a.to_json(true)?;
    let jb = b.to_json(true)?;
    let hash = |w: &World| -> Result<String, ReflectError> { Ok(crate::snapshot::hash_hex(crate::snapshot::fnv1a(&w.to_postcard()?))) };
    let mut d = WorldDiff { tick_a: a.tick, tick_b: b.tick, hash_a: hash(a)?, hash_b: hash(b)?, ..Default::default() };

    let ea: std::collections::BTreeSet<Entity> = a.entities().collect();
    let eb: std::collections::BTreeSet<Entity> = b.entities().collect();
    d.spawned = eb.difference(&ea).copied().collect();
    d.despawned = ea.difference(&eb).copied().collect();
    (d.spawned_count, d.despawned_count) = (d.spawned.len(), d.despawned.len());
    d.truncated |= cap(&mut d.spawned, max) | cap(&mut d.despawned, max);
    let (alloc, trunc) = alloc_diff(&a.alloc, &b.alloc, max);
    d.allocator = alloc;
    d.truncated |= trunc;
    d.orphan_columns = orphan_diff(&a.orphans, &b.orphans);
    d.orphan_resources = orphan_diff(&a.orphan_resources, &b.orphan_resources);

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
    for list in d.added.values_mut().chain(d.removed.values_mut()) {
        d.truncated |= cap(list, max);
    }
    d.identical = d.hash_a == d.hash_b;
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
