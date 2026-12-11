//! Whole-world snapshots. Binary (postcard) for quicksaves/rollback/agent repro, JSON for agents
//! and debugging. Columns are keyed by stable component NAME, so saves survive refactors of Rust
//! type names, and unknown (mod) columns and resources are preserved verbatim as orphans.
//!
//! Contract (tested): `restore(snapshot(w))` followed by the same ticks yields bit-identical state
//! on every platform; re-snapshotting a restored world yields identical bytes.
//!
//! Snapshots are untrusted input (agents, save files, mods): decoding builds a detached world and
//! validates everything (allocator invariants, tick range, every row's entity, each type's
//! invariants, layout fingerprints, full consumption of every part) before the live world is
//! touched. A refused image changes nothing and says which part failed ([`SnapshotError`]).
//!
//! Format 2 stores a layout fingerprint ([`crate::registry::type_fingerprint`]) next to every
//! binary column and resource: postcard is positional, so data written with another layout of a
//! type is refused by name instead of being misdecoded. Format 1 (no fingerprints) is still read.
//!
//! Long-term save games use the same format plus a header with engine/package versions (see
//! docs/systems/persistence.md); physics blobs are tied to the rapier version.
use crate::{
    Allocator, ComponentInfo, Entity, ResourceInfo, World,
    store::ErasedStore,
    world::{JSON_SUFFIX, Orphan, ReflectError, SnapshotError},
};
use base64::Engine as _;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{any::Any, cell::RefCell, collections::BTreeMap};

/// Bump when the snapshot envelope changes. Component layouts are covered by fingerprints.
pub const FORMAT_VERSION: u32 = 2;
/// Oldest envelope this build still reads.
pub const MIN_FORMAT_VERSION: u32 = 1;
/// Largest tick a snapshot may carry (2^53: exact as a JSON number and in Lua).
pub const MAX_TICK: u64 = 1 << 53;

/// One binary column or resource: its layout fingerprint (`None`: runtime-defined JSON data, or
/// written by format 1) and its postcard bytes.
#[derive(Serialize, Deserialize, Clone)]
struct Part {
    schema: Option<u64>,
    bytes: Vec<u8>,
}

#[derive(Serialize)]
struct BinSnapshotRef<'a> {
    format: u32,
    tick: u64,
    alloc: &'a Allocator,
    columns: BTreeMap<String, Part>,
    resources: BTreeMap<String, Part>,
}

#[derive(Deserialize)]
struct BinSnapshot {
    _format: u32,
    tick: u64,
    alloc: Allocator,
    columns: BTreeMap<String, Part>,
    resources: BTreeMap<String, Part>,
}

#[derive(Deserialize)]
struct BinSnapshotV1 {
    _format: u32,
    tick: u64,
    alloc: Allocator,
    columns: BTreeMap<String, Vec<u8>>,
    resources: BTreeMap<String, Vec<u8>>,
}

/// Top-level keys of a JSON image.
const JSON_KEYS: &[&str] = &["format", "tick", "alloc", "components", "resources", "orphan_columns", "orphan_resources", "opaque"];

const REEXPORT: &str = "load it with the build that wrote it and re-export it as JSON (snapshot.export {\"format\":\"json\",\"full\":true}), which this build can import";

fn fe(e: impl std::fmt::Display) -> ReflectError {
    ReflectError::Format(e.to_string())
}
fn serr(part: &'static str, name: &str, msg: impl Into<String>) -> ReflectError {
    ReflectError::snapshot(part, Some(name), msg)
}
fn envelope(msg: impl Into<String>) -> ReflectError {
    ReflectError::snapshot("envelope", None, msg)
}

/// postcard value that must use every byte (leftovers mean another layout wrote it).
fn decode_exact<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    let (v, rest) = postcard::take_from_bytes(bytes).map_err(|e| format!("does not decode: {e}"))?;
    if !rest.is_empty() {
        return Err(format!("{} bytes left over after decoding: it was written with a different layout", rest.len()));
    }
    Ok(v)
}

fn check_schema(part: &'static str, name: &str, saved: Option<u64>, ours: Option<u64>) -> Result<(), ReflectError> {
    match (saved, ours) {
        (Some(s), Some(o)) if s != o => Err(serr(
            part,
            name,
            format!(
                "was saved with a different layout of '{name}' (fingerprint {s:016x}, this build {o:016x}): a field or variant was added, removed, reordered, renamed or retyped since; {REEXPORT}"
            ),
        )),
        (Some(_), None) => {
            Err(serr(part, name, format!("was saved by a Rust type but '{name}' is a runtime-defined (Lua) component in this build")))
        }
        _ => Ok(()),
    }
}

/// Decode a binary column into a fresh store, checking fingerprint, rows and full consumption.
pub(crate) fn load_column_bin(
    info: &ComponentInfo,
    bytes: &[u8],
    schema: Option<u64>,
    alloc: &Allocator,
) -> Result<(Box<dyn ErasedStore>, Vec<Entity>), ReflectError> {
    let name = &*info.name;
    check_schema("column", name, schema, info.schema_fingerprint())?;
    let mut store = (info.new_store)();
    let mut de = postcard::Deserializer::from_bytes(bytes);
    let dropped = store.load_column(&mut <dyn erased_serde::Deserializer>::erase(&mut de), alloc).map_err(|e| {
        ReflectError::Snapshot(Box::new(SnapshotError {
            part: "column",
            name: Some(name.into()),
            row: e.row,
            entity: e.entity,
            msg: e.msg,
        }))
    })?;
    let rest = de.finalize().map_err(|e| serr("column", name, e.to_string()))?;
    if !rest.is_empty() {
        return Err(serr(
            "column",
            name,
            format!("{} bytes left over after the last row: it was written with a different layout", rest.len()),
        ));
    }
    Ok((store, dropped))
}

/// Decode a JSON column (`[[entity, value], ...]`) into a fresh store.
pub(crate) fn load_column_json(
    info: &ComponentInfo,
    v: Value,
    alloc: &Allocator,
) -> Result<(Box<dyn ErasedStore>, Vec<Entity>), ReflectError> {
    let mut store = (info.new_store)();
    let dropped = store.load_column(&mut <dyn erased_serde::Deserializer>::erase(v), alloc).map_err(|e| {
        ReflectError::Snapshot(Box::new(SnapshotError {
            part: "column",
            name: Some(info.name.to_string()),
            row: e.row,
            entity: e.entity,
            msg: e.msg,
        }))
    })?;
    Ok((store, dropped))
}

/// Decode a binary resource, checking fingerprint, invariants and full consumption.
pub(crate) fn decode_resource_bin(info: &ResourceInfo, bytes: &[u8], schema: Option<u64>) -> Result<Box<dyn Any>, ReflectError> {
    let name = info.name;
    check_schema("resource", name, schema, Some(info.schema_fingerprint()))?;
    let mut de = postcard::Deserializer::from_bytes(bytes);
    let r = (info.de)(&mut <dyn erased_serde::Deserializer>::erase(&mut de))
        .map_err(|e| serr("resource", name, format!("does not decode: {e}")))?;
    let rest = de.finalize().map_err(|e| serr("resource", name, e.to_string()))?;
    if !rest.is_empty() {
        return Err(serr(
            "resource",
            name,
            format!("{} bytes left over after decoding: it was written with a different layout", rest.len()),
        ));
    }
    (info.check)(r.as_ref()).map_err(|m| serr("resource", name, m))?;
    Ok(r)
}

/// Decode a JSON resource value, checking invariants.
pub(crate) fn decode_resource_json(info: &ResourceInfo, v: Value) -> Result<Box<dyn Any>, ReflectError> {
    let r = (info.de)(&mut <dyn erased_serde::Deserializer>::erase(v)).map_err(|e| {
        serr("resource", info.name, format!("does not match its schema: {e} (world.schemas / world.resource show the shape)"))
    })?;
    (info.check)(r.as_ref()).map_err(|m| serr("resource", info.name, m))?;
    Ok(r)
}

fn dropped_note(name: &str, dropped: &[Entity]) -> Option<String> {
    let first = dropped.first()?;
    Some(format!(
        "column '{name}': dropped {} row(s) of entities that are not alive (first: {first}); they were left in saved data of a mod that was not loaded when those entities were despawned",
        dropped.len()
    ))
}

impl Orphan {
    fn to_part(&self) -> Result<Part, ReflectError> {
        Ok(match self {
            Orphan::Bin { bytes, schema } => Part { schema: *schema, bytes: bytes.clone() },
            // JSON-sourced data is kept as JSON text in binary snapshots (key `<name>#json`).
            Orphan::Json(v) => Part { schema: None, bytes: postcard::to_stdvec(&v.to_string()).map_err(fe)? },
        })
    }
    fn to_json(&self) -> Value {
        match self {
            Orphan::Bin { bytes, schema } => {
                json!({"schema": schema.map(crate::snapshot::hash_hex), "postcard": base64::engine::general_purpose::STANDARD.encode(bytes)})
            }
            Orphan::Json(v) => json!({ "json": v }),
        }
    }
}

/// `{"schema": hex|null, "postcard": base64}` or `{"json": value}` (see [`Orphan::to_json`]).
fn orphan_from_json(part: &'static str, key: &str, v: &Value) -> Result<Orphan, ReflectError> {
    let bad = || {
        serr(
            part,
            key,
            "orphan data must be {\"schema\": hex or null, \"postcard\": base64} or {\"json\": value}, as snapshot.export writes it",
        )
    };
    let o = v.as_object().ok_or_else(bad)?;
    if let Some(j) = o.get("json") {
        return if o.len() == 1 { Ok(Orphan::Json(j.clone())) } else { Err(bad()) };
    }
    if o.keys().any(|k| k != "schema" && k != "postcard") {
        return Err(bad());
    }
    let b64 = o.get("postcard").and_then(Value::as_str).ok_or_else(bad)?;
    let bytes =
        base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| serr(part, key, format!("postcard is not base64: {e}")))?;
    let schema = match o.get("schema") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(u64::from_str_radix(s, 16).map_err(|_| bad())?),
        Some(_) => return Err(bad()),
    };
    Ok(Orphan::Bin { bytes, schema })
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
            let schema = self.registry.components[i].schema_fingerprint();
            columns.insert(name.to_string(), Part { schema, bytes: postcard::to_stdvec(s.column()).map_err(fe)? });
        }
        for (key, o) in &self.orphans {
            // A live column wins over orphan data of the same name (kept when adoption failed).
            if !columns.contains_key(key) {
                columns.insert(key.clone(), o.to_part()?);
            }
        }
        let mut resources = BTreeMap::new();
        for (info, r) in self.registry.resources.iter().zip(&self.resources) {
            if let Some(r) = r {
                let bytes = postcard::to_stdvec((info.ser)(r.borrow().as_ref())).map_err(fe)?;
                if info.left_out(&bytes) {
                    continue;
                }
                resources.insert(info.name.to_string(), Part { schema: Some(info.schema_fingerprint()), bytes });
            }
        }
        for (key, o) in &self.orphan_resources {
            if !resources.contains_key(key) {
                resources.insert(key.clone(), o.to_part()?);
            }
        }
        postcard::to_stdvec(&BinSnapshotRef { format: FORMAT_VERSION, tick: self.tick, alloc: &self.alloc, columns, resources }).map_err(fe)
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
    /// resources. Resources missing from the snapshot are reset to `Default`. A refused snapshot
    /// changes nothing.
    pub fn restore_postcard(&mut self, bytes: &[u8]) -> Result<(), ReflectError> {
        let w = self.decode_postcard(bytes)?;
        self.adopt_state(w);
        Ok(())
    }

    /// Decode and validate a binary snapshot into a detached world (restore, diff, inspection).
    pub fn decode_postcard(&self, bytes: &[u8]) -> Result<World, ReflectError> {
        let (format, _) = postcard::take_from_bytes::<u32>(bytes).map_err(|e| envelope(format!("not a gravivarg snapshot: {e}")))?;
        let not_snapshot = |e: postcard::Error| envelope(format!("not a gravivarg snapshot (format {format}): {e}"));
        let (tick, alloc, columns, resources) = match format {
            2 => {
                let (s, rest) = postcard::take_from_bytes::<BinSnapshot>(bytes).map_err(not_snapshot)?;
                if !rest.is_empty() {
                    return Err(envelope(format!("{} bytes left over after the snapshot (truncated or concatenated data?)", rest.len())));
                }
                (s.tick, s.alloc, s.columns, s.resources)
            }
            1 => {
                let (s, rest) = postcard::take_from_bytes::<BinSnapshotV1>(bytes).map_err(not_snapshot)?;
                if !rest.is_empty() {
                    return Err(envelope(format!("{} bytes left over after the snapshot (truncated or concatenated data?)", rest.len())));
                }
                let parts = |m: BTreeMap<String, Vec<u8>>| m.into_iter().map(|(k, bytes)| (k, Part { schema: None, bytes })).collect();
                (s.tick, s.alloc, parts(s.columns), parts(s.resources))
            }
            f => {
                return Err(envelope(format!(
                    "snapshot format {f} is not supported (this build reads {MIN_FORMAT_VERSION}..={FORMAT_VERSION}); {REEXPORT}"
                )));
            }
        };
        let mut w = self.fresh_like();
        set_tick_alloc(&mut w, tick, alloc)?;
        for (key, part) in columns {
            self.load_bin_column(&mut w, key, part)?;
        }
        let mut seen = Vec::new();
        for (key, part) in resources {
            seen.push(key.clone());
            self.load_bin_resource(&mut w, key, part)?;
        }
        note_missing_resources(&mut w, &seen);
        Ok(w)
    }

    fn load_bin_column(&self, w: &mut World, key: String, part: Part) -> Result<(), ReflectError> {
        if let Some(base) = key.strip_suffix(JSON_SUFFIX) {
            let text: String = decode_exact(&part.bytes).map_err(|m| serr("column", &key, m))?;
            let v: Value = serde_json::from_str(&text).map_err(|e| serr("column", &key, format!("is not JSON text: {e}")))?;
            return self.load_json_column(w, base, v);
        }
        match self.registry.by_name.get(key.as_str()) {
            Some(&i) => {
                let (store, dropped) = load_column_bin(&self.registry.components[i], &part.bytes, part.schema, &w.alloc)?;
                w.stores[i] = RefCell::new(store);
                w.notes.extend(dropped_note(&key, &dropped));
            }
            None => {
                w.orphans.insert(key, Orphan::Bin { bytes: part.bytes, schema: part.schema });
            }
        }
        Ok(())
    }

    fn load_json_column(&self, w: &mut World, name: &str, v: Value) -> Result<(), ReflectError> {
        let Some(&i) = self.registry.by_name.get(name) else {
            w.orphans.insert(format!("{name}{JSON_SUFFIX}"), Orphan::Json(v));
            return Ok(());
        };
        if !w.stores[i].borrow().is_empty() {
            w.notes.push(format!("a JSON copy of column '{name}' was kept as orphan data: the image also has binary rows for it"));
            w.orphans.insert(format!("{name}{JSON_SUFFIX}"), Orphan::Json(v));
            return Ok(());
        }
        let (store, dropped) = load_column_json(&self.registry.components[i], v, &w.alloc)?;
        w.stores[i] = RefCell::new(store);
        w.notes.extend(dropped_note(name, &dropped));
        Ok(())
    }

    fn load_bin_resource(&self, w: &mut World, key: String, part: Part) -> Result<(), ReflectError> {
        if let Some(base) = key.strip_suffix(JSON_SUFFIX) {
            let text: String = decode_exact(&part.bytes).map_err(|m| serr("resource", &key, m))?;
            let v: Value = serde_json::from_str(&text).map_err(|e| serr("resource", &key, format!("is not JSON text: {e}")))?;
            return self.load_json_resource(w, base, v);
        }
        match self.registry.res_by_name.get(key.as_str()) {
            Some(&i) => w.resources[i] = Some(RefCell::new(decode_resource_bin(&self.registry.resources[i], &part.bytes, part.schema)?)),
            None => {
                log::warn!(target: "core", "snapshot has unknown resource '{key}' (plugin/mod not loaded); kept verbatim and written back on save");
                w.orphan_resources.insert(key, Orphan::Bin { bytes: part.bytes, schema: part.schema });
            }
        }
        Ok(())
    }

    fn load_json_resource(&self, w: &mut World, name: &str, v: Value) -> Result<(), ReflectError> {
        match self.registry.res_by_name.get(name) {
            Some(&i) => w.resources[i] = Some(RefCell::new(decode_resource_json(&self.registry.resources[i], v)?)),
            None => {
                w.orphan_resources.insert(format!("{name}{JSON_SUFFIX}"), Orphan::Json(v));
            }
        }
        Ok(())
    }

    pub(crate) fn adopt_state(&mut self, w: World) {
        self.tick = w.tick;
        self.alloc = w.alloc;
        self.stores = w.stores;
        self.resources = w.resources;
        self.orphans = w.orphans;
        self.orphan_resources = w.orphan_resources;
        self.notes = w.notes;
        self.written_all();
    }

    /// Human/agent-readable image: `{format, tick, alloc, components:{name:[[entity,value],...]},
    /// resources:{...}}`, plus `orphan_columns`/`orphan_resources` (saved data of types this
    /// build does not have, verbatim) when there are any. With `compact`, opaque resources (e.g.
    /// the rapier world) are written as `"<opaque>"` and their hashes go under `opaque`: an import
    /// keeps the importing engine's value only if it is that exact value.
    pub fn to_json(&self, compact: bool) -> Result<Value, ReflectError> {
        let mut columns = serde_json::Map::new();
        for (name, &i) in &self.registry.by_name {
            let s = self.stores[i].borrow();
            if s.is_empty() {
                continue;
            }
            columns.insert(name.to_string(), serde_json::to_value(s.column()).map_err(fe)?);
        }
        let mut orphan_columns = serde_json::Map::new();
        for (key, o) in &self.orphans {
            match (key.strip_suffix(JSON_SUFFIX), o) {
                (Some(base), Orphan::Json(v)) if !columns.contains_key(base) && !self.registry.by_name.contains_key(base) => {
                    columns.insert(base.to_string(), v.clone());
                }
                _ => {
                    orphan_columns.insert(key.clone(), o.to_json());
                }
            }
        }
        let mut resources = serde_json::Map::new();
        let mut opaque = serde_json::Map::new();
        for (info, r) in self.registry.resources.iter().zip(&self.resources) {
            let Some(r) = r else { continue };
            if info.sparse && info.left_out(&postcard::to_stdvec((info.ser)(r.borrow().as_ref())).map_err(fe)?) {
                continue;
            }
            if compact && !info.inspect {
                resources.insert(info.name.to_string(), Value::String("<opaque>".into()));
                let bytes = postcard::to_stdvec((info.ser)(r.borrow().as_ref())).map_err(fe)?;
                opaque.insert(info.name.to_string(), json!(hash_hex(fnv1a(&bytes))));
                continue;
            }
            resources.insert(info.name.to_string(), serde_json::to_value((info.ser)(r.borrow().as_ref())).map_err(fe)?);
        }
        let mut orphan_resources = serde_json::Map::new();
        for (key, o) in &self.orphan_resources {
            match (key.strip_suffix(JSON_SUFFIX), o) {
                (Some(base), Orphan::Json(v)) if !resources.contains_key(base) && !self.registry.res_by_name.contains_key(base) => {
                    resources.insert(base.to_string(), v.clone());
                }
                _ => {
                    orphan_resources.insert(key.clone(), o.to_json());
                }
            }
        }
        let mut out = json!({ "format": FORMAT_VERSION, "tick": self.tick, "alloc": self.alloc,
            "components": columns, "resources": resources });
        if !orphan_columns.is_empty() {
            out["orphan_columns"] = Value::Object(orphan_columns);
        }
        if !orphan_resources.is_empty() {
            out["orphan_resources"] = Value::Object(orphan_resources);
        }
        if !opaque.is_empty() {
            out["opaque"] = Value::Object(opaque);
        }
        Ok(out)
    }

    /// Replace all simulation state from a JSON image produced by [`World::to_json`]. A refused
    /// image changes nothing.
    pub fn restore_json(&mut self, v: &Value) -> Result<(), ReflectError> {
        let w = self.decode_json(v)?;
        self.adopt_state(w);
        Ok(())
    }

    /// Decode and validate a JSON image into a detached world. `"<opaque>"` resources keep this
    /// world's value when the image's `opaque` hash says it is the same value, and are reset to
    /// `Default` (their plugin rebuilds them, see `notes`) otherwise.
    pub fn decode_json(&self, v: &Value) -> Result<World, ReflectError> {
        let obj = v
            .as_object()
            .ok_or_else(|| envelope("a JSON snapshot image must be an object, as snapshot.export {\"format\":\"json\"} writes it"))?;
        if let Some(k) = obj.keys().find(|k| !JSON_KEYS.contains(&k.as_str())) {
            return Err(envelope(format!("unknown key '{k}'; a JSON image has {}", JSON_KEYS.join(", "))));
        }
        match obj.get("format").and_then(Value::as_u64) {
            Some(f) if (MIN_FORMAT_VERSION as u64..=FORMAT_VERSION as u64).contains(&f) => {}
            Some(f) => {
                return Err(envelope(format!("format {f} is not supported (this build reads {MIN_FORMAT_VERSION}..={FORMAT_VERSION})")));
            }
            None => return Err(envelope("missing or non-integer 'format' (snapshot.export writes it)")),
        }
        let tick = obj
            .get("tick")
            .and_then(Value::as_u64)
            .ok_or_else(|| ReflectError::snapshot("tick", None, "missing or not a non-negative integer"))?;
        let alloc: Allocator = serde_json::from_value(obj.get("alloc").cloned().unwrap_or(Value::Null))
            .map_err(|e| ReflectError::snapshot("alloc", None, format!("{e} (expected {{generations, alive, free}})")))?;
        let section = |k: &str| -> Result<Option<&serde_json::Map<String, Value>>, ReflectError> {
            match obj.get(k) {
                None => Ok(None),
                Some(Value::Object(m)) => Ok(Some(m)),
                Some(_) => Err(envelope(format!("'{k}' must be an object"))),
            }
        };
        let mut w = self.fresh_like();
        set_tick_alloc(&mut w, tick, alloc)?;
        for (name, col) in section("components")?.into_iter().flatten() {
            self.load_json_column(&mut w, name, col.clone())?;
        }
        for (key, o) in section("orphan_columns")?.into_iter().flatten() {
            match orphan_from_json("column", key, o)? {
                Orphan::Bin { bytes, schema } => self.load_bin_column(&mut w, key.clone(), Part { schema, bytes })?,
                Orphan::Json(j) => self.load_json_column(&mut w, key.strip_suffix(JSON_SUFFIX).unwrap_or(key), j)?,
            }
        }
        let opaque = section("opaque")?;
        let mut seen = Vec::new();
        for (name, val) in section("resources")?.into_iter().flatten() {
            seen.push(name.clone());
            match self.registry.res_by_name.get(name.as_str()) {
                Some(&i) if val.as_str() == Some("<opaque>") => {
                    let info = &self.registry.resources[i];
                    let cur =
                        self.resources[i].as_ref().map(|c| postcard::to_stdvec((info.ser)(c.borrow().as_ref()))).transpose().map_err(fe)?;
                    let same = cur
                        .as_ref()
                        .is_some_and(|b| opaque.and_then(|o| o.get(name)).and_then(Value::as_str) == Some(hash_hex(fnv1a(b)).as_str()));
                    match cur {
                        Some(bytes) if same => w.resources[i] = Some(RefCell::new(decode_resource_bin(info, &bytes, None)?)),
                        _ => w.notes.push(format!(
                            "resource '{name}' was elided from this compact image (\"<opaque>\") and is not this engine's current value: it starts from Default and its plugin rebuilds it; export with full=true (or postcard) to transfer it exactly"
                        )),
                    }
                }
                _ => self.load_json_resource(&mut w, name, val.clone())?,
            }
        }
        for (key, o) in section("orphan_resources")?.into_iter().flatten() {
            match orphan_from_json("resource", key, o)? {
                Orphan::Bin { bytes, schema } => self.load_bin_resource(&mut w, key.clone(), Part { schema, bytes })?,
                Orphan::Json(j) => self.load_json_resource(&mut w, key.strip_suffix(JSON_SUFFIX).unwrap_or(key), j)?,
            }
        }
        note_missing_resources(&mut w, &seen);
        Ok(w)
    }

    /// Deterministic 64-bit FNV-1a hash of the full binary snapshot (replay/desync/golden checks).
    pub fn state_hash(&self) -> u64 {
        let bytes = self.to_postcard().expect("snapshot");
        fnv1a(&bytes)
    }
}

fn set_tick_alloc(w: &mut World, tick: u64, alloc: Allocator) -> Result<(), ReflectError> {
    if tick > MAX_TICK {
        return Err(ReflectError::snapshot("tick", None, format!("tick {tick} is above the largest supported tick {MAX_TICK} (2^53)")));
    }
    alloc.validate().map_err(|m| ReflectError::snapshot("alloc", None, m))?;
    w.tick = tick;
    w.alloc = alloc;
    Ok(())
}

fn note_missing_resources(w: &mut World, seen: &[String]) {
    for info in w.registry.resources.iter().filter(|i| !i.sparse) {
        if !seen.iter().any(|s| s == info.name || s.strip_suffix(JSON_SUFFIX) == Some(info.name)) {
            w.notes.push(format!("resource '{}' was not in the image (added since it was written?): it starts from Default", info.name));
        }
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
