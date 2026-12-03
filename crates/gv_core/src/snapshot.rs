//! Whole-world snapshots. Binary (postcard) for quicksaves/rollback/agent repro, JSON for agents
//! and debugging. Columns are keyed by stable component NAME, so saves survive refactors of Rust
//! type names, and unknown (mod) columns are preserved verbatim as orphans.
//!
//! Contract (tested): `restore(snapshot(w))` followed by the same ticks yields bit-identical state
//! on every platform; re-snapshotting a restored world yields identical bytes.
//!
//! Long-term save games use the same format plus a header with engine/package versions (see
//! docs/systems/persistence.md); physics blobs are tied to the rapier version.
use crate::{
    Allocator, World,
    world::{Orphan, ReflectError},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{cell::RefCell, collections::BTreeMap};

/// Bump when the snapshot envelope changes. Component data versioning is per component.
pub const FORMAT_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct BinSnapshot {
    format: u32,
    tick: u64,
    alloc: Allocator,
    columns: BTreeMap<String, Vec<u8>>,
    resources: BTreeMap<String, Vec<u8>>,
}

fn fe(e: impl std::fmt::Display) -> ReflectError {
    ReflectError::Format(e.to_string())
}

impl World {
    /// Byte-exact binary image of all simulation state (entities, components, resources, tick).
    pub fn to_postcard(&self) -> Result<Vec<u8>, ReflectError> {
        let mut columns = BTreeMap::new();
        for (name, &i) in &self.registry.by_name {
            let s = self.stores[i].borrow();
            if s.is_empty() {
                continue;
            }
            columns.insert(name.to_string(), postcard::to_stdvec(s.column()).map_err(fe)?);
        }
        for (name, o) in &self.orphans {
            match o {
                Orphan::Bin(b) => {
                    columns.insert(name.clone(), b.clone());
                }
                Orphan::Json(v) => {
                    // A JSON-sourced orphan is re-encoded as a JSON string column so binary saves keep it.
                    log::warn!(target: "core", "orphan column '{name}' came from JSON; stored as JSON text in binary snapshot");
                    columns.insert(format!("{name}#json"), postcard::to_stdvec(&v.to_string()).map_err(fe)?);
                }
            }
        }
        let mut resources = BTreeMap::new();
        for (info, r) in self.registry.resources.iter().zip(&self.resources) {
            if let Some(r) = r {
                resources.insert(info.name.to_string(), postcard::to_stdvec((info.ser)(r.borrow().as_ref())).map_err(fe)?);
            }
        }
        for (name, bytes) in &self.orphan_resources {
            resources.entry(name.clone()).or_insert_with(|| bytes.clone());
        }
        postcard::to_stdvec(&BinSnapshot { format: FORMAT_VERSION, tick: self.tick, alloc: self.alloc.clone(), columns, resources })
            .map_err(fe)
    }

    /// A fresh world with the same registry, empty stores and default resources (no runtime).
    fn fresh_like(&self) -> World {
        let mut w = World::new();
        w.registry = self.registry.clone();
        w.stores = self.registry.components.iter().map(|c| RefCell::new((c.new_store)())).collect();
        w.resources = self.registry.resources.iter().map(|r| Some(RefCell::new((r.default)()))).collect();
        w
    }

    /// Replace all simulation state with a binary snapshot. Keeps the registry and runtime
    /// resources. Resources missing from the snapshot are reset to `Default`.
    pub fn restore_postcard(&mut self, bytes: &[u8]) -> Result<(), ReflectError> {
        let w = self.decode_postcard(bytes)?;
        self.adopt_state(w);
        Ok(())
    }

    /// Decode a binary snapshot into a detached world (for diffing/inspection).
    pub fn decode_postcard(&self, bytes: &[u8]) -> Result<World, ReflectError> {
        let snap: BinSnapshot = postcard::from_bytes(bytes).map_err(|e| fe(format!("not a gravivarg snapshot: {e}")))?;
        if snap.format != FORMAT_VERSION {
            return Err(fe(format!("snapshot format {} is not supported (expected {})", snap.format, FORMAT_VERSION)));
        }
        let mut w = self.fresh_like();
        w.tick = snap.tick;
        w.alloc = snap.alloc;
        for (name, bytes) in snap.columns {
            if let Some(base) = name.strip_suffix("#json") {
                let text: String = postcard::from_bytes(&bytes).map_err(fe)?;
                let v: Value = serde_json::from_str(&text).map_err(fe)?;
                w.orphans.insert(base.to_string(), Orphan::Json(v));
                continue;
            }
            match self.registry.by_name.get(name.as_str()) {
                Some(&i) => {
                    let mut de = postcard::Deserializer::from_bytes(&bytes);
                    w.stores[i]
                        .borrow_mut()
                        .load_column(&mut <dyn erased_serde::Deserializer>::erase(&mut de))
                        .map_err(|e| fe(format!("column {name}: {e}")))?;
                }
                None => {
                    w.orphans.insert(name, Orphan::Bin(bytes));
                }
            }
        }
        for (name, bytes) in snap.resources {
            let Some(&i) = self.registry.res_by_name.get(name.as_str()) else {
                log::warn!(target: "core", "snapshot has unknown resource '{name}' (plugin/mod not loaded); kept verbatim and written back on save");
                w.orphan_resources.insert(name, bytes);
                continue;
            };
            let info = &self.registry.resources[i];
            let mut de = postcard::Deserializer::from_bytes(&bytes);
            let r = (info.de)(&mut <dyn erased_serde::Deserializer>::erase(&mut de)).map_err(|e| fe(format!("resource {name}: {e}")))?;
            w.resources[i] = Some(RefCell::new(r));
        }
        Ok(w)
    }

    fn adopt_state(&mut self, w: World) {
        self.tick = w.tick;
        self.alloc = w.alloc;
        self.stores = w.stores;
        self.resources = w.resources;
        self.orphans = w.orphans;
        self.orphan_resources = w.orphan_resources;
    }

    /// Human/agent-readable image: `{format, tick, alloc, components:{name:[[entity,value],...]}, resources:{...}}`.
    /// Opaque resources (e.g. the rapier world) are included as JSON too (large) unless `compact`.
    pub fn to_json(&self, compact: bool) -> Result<Value, ReflectError> {
        let mut columns = serde_json::Map::new();
        for (name, &i) in &self.registry.by_name {
            let s = self.stores[i].borrow();
            if s.is_empty() {
                continue;
            }
            columns.insert(name.to_string(), serde_json::to_value(s.column()).map_err(fe)?);
        }
        for (name, o) in &self.orphans {
            if let Orphan::Json(v) = o {
                columns.insert(name.clone(), v.clone());
            }
        }
        let mut resources = serde_json::Map::new();
        for (info, r) in self.registry.resources.iter().zip(&self.resources) {
            if compact && !info.inspect {
                resources.insert(info.name.to_string(), Value::String("<opaque>".into()));
                continue;
            }
            if let Some(r) = r {
                resources.insert(info.name.to_string(), serde_json::to_value((info.ser)(r.borrow().as_ref())).map_err(fe)?);
            }
        }
        Ok(serde_json::json!({ "format": FORMAT_VERSION, "tick": self.tick, "alloc": self.alloc,
            "components": columns, "resources": resources }))
    }

    /// Replace all simulation state from a JSON image produced by `to_json(false)`.
    pub fn restore_json(&mut self, v: &Value) -> Result<(), ReflectError> {
        let mut w = self.fresh_like();
        w.tick = v["tick"].as_u64().ok_or_else(|| fe("missing 'tick'"))?;
        w.alloc = serde_json::from_value(v["alloc"].clone()).map_err(fe)?;
        if let Some(cols) = v["components"].as_object() {
            for (name, col) in cols {
                match self.registry.by_name.get(name.as_str()) {
                    Some(&i) => w.stores[i]
                        .borrow_mut()
                        .load_column(&mut <dyn erased_serde::Deserializer>::erase(col.clone()))
                        .map_err(|e| fe(format!("column {name}: {e}")))?,
                    None => {
                        w.orphans.insert(name.clone(), Orphan::Json(col.clone()));
                    }
                }
            }
        }
        if let Some(res) = v["resources"].as_object() {
            for (name, val) in res {
                let Some(&i) = self.registry.res_by_name.get(name.as_str()) else {
                    continue;
                };
                if val.as_str() == Some("<opaque>") {
                    // Compact JSON elides opaque resources (e.g. physics.World): keep the current
                    // value instead of resetting it to Default, so a compact export → import of an
                    // unchanged world is exact. Exact transfer of opaque state needs full=true or postcard.
                    let info = &self.registry.resources[i];
                    if let Some(cur) = self.resources[i].as_ref() {
                        let bytes = postcard::to_stdvec((info.ser)(cur.borrow().as_ref())).map_err(fe)?;
                        let mut de = postcard::Deserializer::from_bytes(&bytes);
                        let r = (info.de)(&mut <dyn erased_serde::Deserializer>::erase(&mut de)).map_err(fe)?;
                        w.resources[i] = Some(RefCell::new(r));
                    }
                    continue;
                }
                let info = &self.registry.resources[i];
                let r = (info.de)(&mut <dyn erased_serde::Deserializer>::erase(val.clone()))
                    .map_err(|e| fe(format!("resource {name}: {e}")))?;
                w.resources[i] = Some(RefCell::new(r));
            }
        }
        self.adopt_state(w);
        Ok(())
    }

    /// Deterministic 64-bit FNV-1a hash of the full binary snapshot (replay/desync/golden checks).
    pub fn state_hash(&self) -> u64 {
        let bytes = self.to_postcard().expect("snapshot");
        fnv1a(&bytes)
    }
}

/// FNV-1a 64. Stable across platforms and Rust versions (unlike `DefaultHasher`).
pub fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3))
}

/// Hex form used in API responses and golden files (`"0x1a2b..."` is ambiguous in JSON numbers).
pub fn hash_hex(h: u64) -> String {
    format!("{h:016x}")
}
