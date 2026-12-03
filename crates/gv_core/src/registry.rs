//! Type registry: every component and resource is known by a stable, namespaced NAME
//! (`"core.Transform2D"`, `"physics.RigidBody"`, `"mymod.Fuel"`). The NAME is the only identity
//! that ever leaves Rust: saves, Lua, MCP and scene files all use it. Never persist TypeIds.
use crate::store::{DynStore, ErasedStore, Store};
use schemars::{JsonSchema, Schema};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    any::TypeId,
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

/// A component: plain data + serde + schemars. `NAME` is the stable identifier.
///
/// Layout contract: binary snapshots (postcard) are positional, so adding, removing, reordering
/// or retyping a field — or inserting an enum variant — changes the layout, and
/// `#[serde(default)]` does NOT make old binary data readable (it only helps JSON). Every
/// snapshot records a schema fingerprint per column; a load whose fingerprint differs from this
/// build's is refused with an error naming the column instead of being misdecoded.
pub trait Component: Serialize + DeserializeOwned + JsonSchema + 'static {
    const NAME: &'static str;
    /// Invariants serde cannot express (ranges, odd numbers...). Checked on every reflected write
    /// (`entity.spawn/set/patch`, Lua, scenes) and on every row loaded from a snapshot. Return a
    /// message saying what is wrong and what to do instead. Default: no extra checks.
    fn check_invariants(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Singleton simulation data (physics state, RNG, fixed dt...). Serialized with snapshots and
/// hashed. `Default` is used when a snapshot predates the resource. Same layout contract as
/// [`Component`].
pub trait Resource: Serialize + DeserializeOwned + JsonSchema + Default + 'static {
    const NAME: &'static str;
    /// `false` for large opaque state (e.g. the rapier world) that must not be dumped as JSON by
    /// `world.resource`; expose it through dedicated API methods instead.
    const INSPECT: bool = true;
    /// Invariants serde cannot express. Checked by `world.set_resource`, scene resource patches,
    /// snapshot import/restore and save loads. Default: no extra checks.
    fn check_invariants(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Clone)]
pub struct ComponentInfo {
    pub name: Arc<str>,
    pub rust_type: Option<(TypeId, &'static str)>,
    pub doc: Arc<str>,
    pub(crate) schema: Arc<dyn Fn() -> Schema + Send + Sync>,
    pub(crate) new_store: Arc<dyn Fn() -> Box<dyn ErasedStore> + Send + Sync>,
    pub(crate) layout: Option<fn() -> u64>,
    pub(crate) fingerprint: Arc<OnceLock<Option<u64>>>,
}

impl ComponentInfo {
    pub fn schema(&self) -> Schema {
        (self.schema)()
    }
    /// Layout fingerprint written next to the column in binary snapshots (see
    /// [`type_fingerprint`]). `None` for runtime-defined (Lua) components: their binary column
    /// stores JSON text, which is self-describing.
    pub fn schema_fingerprint(&self) -> Option<u64> {
        *self.fingerprint.get_or_init(|| self.layout.map(|f| f()))
    }
}

pub(crate) type ResSer = fn(&dyn std::any::Any) -> &dyn erased_serde::Serialize;
pub(crate) type ResDe = fn(&mut dyn erased_serde::Deserializer) -> Result<Box<dyn std::any::Any>, erased_serde::Error>;
pub(crate) type ResDefault = fn() -> Box<dyn std::any::Any>;
pub(crate) type ResCheck = fn(&dyn std::any::Any) -> Result<(), String>;

#[derive(Clone)]
pub struct ResourceInfo {
    pub name: &'static str,
    pub doc: Arc<str>,
    pub type_id: TypeId,
    pub inspect: bool,
    pub(crate) ser: ResSer,
    pub(crate) de: ResDe,
    pub(crate) default: ResDefault,
    pub(crate) check: ResCheck,
    pub(crate) schema: Arc<dyn Fn() -> Schema + Send + Sync>,
    pub(crate) layout: fn() -> u64,
    pub(crate) fingerprint: Arc<OnceLock<u64>>,
}

impl ResourceInfo {
    pub fn schema(&self) -> Schema {
        (self.schema)()
    }
    /// Layout fingerprint written next to the resource in binary snapshots (see [`type_fingerprint`]).
    pub fn schema_fingerprint(&self) -> u64 {
        *self.fingerprint.get_or_init(self.layout)
    }
}

/// Stable 64-bit fingerprint of `T`'s binary (postcard) layout: its canonical JSON schema (see
/// [`schema_fingerprint`]) plus the trace of `Deserialize` requests a positional format sees,
/// which adds the field order and nesting the schema loses. Doc-comment edits and Rust type
/// renames do not change it, nor do numeric bounds (`#[schemars(range(..))]`); added, removed,
/// reordered, renamed or retyped fields and enum variants do, and so do `length`/`regex`
/// attributes (see [`NON_LAYOUT_KEYWORDS`]). Identical on every platform.
pub fn type_fingerprint<T: DeserializeOwned + JsonSchema>() -> u64 {
    let schema = schemars::SchemaGenerator::default().into_root_schema_for::<T>();
    let root = schema.as_value();
    let mut out = Vec::new();
    canon_schema(root, root, &mut Vec::new(), &mut out);
    out.push(b'|');
    out.extend(crate::layout::trace::<T>().as_bytes());
    crate::snapshot::fnv1a(&out)
}

/// Stable 64-bit fingerprint of a JSON schema with documentation keywords and numeric bounds
/// removed (`description`, `title`, `default`, `minimum`...), object keys sorted and `$ref`s
/// inlined.
pub fn schema_fingerprint(schema: &Schema) -> u64 {
    let root = schema.as_value();
    let mut out = Vec::new();
    let mut stack = Vec::new();
    canon_schema(root, root, &mut stack, &mut out);
    crate::snapshot::fnv1a(&out)
}

/// Schema keywords that do not describe the data layout: documentation, and the numeric bounds
/// `#[schemars(range(..))]` emits (they only validate input; schemars also adds `minimum: 0` to
/// every unsigned integer). Integer width and signedness stay in `format` (`uint8`, `int64`...).
/// String and array constraints are kept: a custom schema can be told apart only by them (an
/// `Entity` is a string with a `pattern` but a u64 in postcard), and `minItems`/`maxItems` carry
/// fixed array lengths, so `#[schemars(length(..))]` and `regex` do change the fingerprint.
const NON_LAYOUT_KEYWORDS: &[&str] = &[
    "$schema",
    "$id",
    "$comment",
    "title",
    "description",
    "default",
    "examples",
    "deprecated",
    "readOnly",
    "writeOnly",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
];

fn canon_schema<'a>(v: &'a Value, root: &'a Value, stack: &mut Vec<&'a str>, out: &mut Vec<u8>) {
    match v {
        Value::Object(m) => {
            if let Some(r) = m.get("$ref").and_then(Value::as_str) {
                let name = r.rsplit('/').next().unwrap_or(r);
                if let Some(pos) = stack.iter().position(|s| *s == name) {
                    out.extend(format!("{{rec:{}}}", stack.len() - pos).as_bytes());
                    return;
                }
                let def = root.get("$defs").and_then(|d| d.get(name)).or_else(|| root.get("definitions").and_then(|d| d.get(name)));
                if let Some(def) = def {
                    stack.push(name);
                    canon_schema(def, root, stack, out);
                    stack.pop();
                    return;
                }
            }
            let mut keys: Vec<&String> =
                m.keys().filter(|k| !NON_LAYOUT_KEYWORDS.contains(&k.as_str()) && *k != "$defs" && *k != "definitions").collect();
            keys.sort();
            out.push(b'{');
            for k in keys {
                canon_plain(&Value::String(k.clone()), out);
                out.push(b':');
                let x = &m[k];
                match k.as_str() {
                    // name → schema maps
                    "properties" | "patternProperties" | "dependentSchemas" => match x {
                        Value::Object(props) => {
                            let mut names: Vec<&String> = props.keys().collect();
                            names.sort();
                            out.push(b'{');
                            for n in names {
                                canon_plain(&Value::String(n.clone()), out);
                                out.push(b':');
                                canon_schema(&props[n], root, stack, out);
                                out.push(b',');
                            }
                            out.push(b'}');
                        }
                        other => canon_plain(other, out),
                    },
                    // plain data
                    "enum" | "const" | "required" | "type" | "format" => canon_plain(x, out),
                    // subschemas (single or arrays of them)
                    _ => match x {
                        Value::Array(items) => {
                            out.push(b'[');
                            for i in items {
                                canon_schema(i, root, stack, out);
                                out.push(b',');
                            }
                            out.push(b']');
                        }
                        other => canon_schema(other, root, stack, out),
                    },
                }
                out.push(b',');
            }
            out.push(b'}');
        }
        other => canon_plain(other, out),
    }
}

/// Canonical JSON of plain data: sorted object keys, arrays in order.
fn canon_plain(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            out.push(b'{');
            for k in keys {
                canon_plain(&Value::String(k.clone()), out);
                out.push(b':');
                canon_plain(&m[k], out);
                out.push(b',');
            }
            out.push(b'}');
        }
        Value::Array(a) => {
            out.push(b'[');
            for x in a {
                canon_plain(x, out);
                out.push(b',');
            }
            out.push(b']');
        }
        other => out.extend(other.to_string().as_bytes()),
    }
}

/// Registry of component and resource types. Owned by the [`crate::World`]; types can be
/// registered at any time (plugins at build, Lua mods at load).
#[derive(Clone, Default)]
pub struct Registry {
    pub(crate) components: Vec<ComponentInfo>,
    pub(crate) by_name: BTreeMap<Arc<str>, usize>,
    pub(crate) by_type: BTreeMap<TypeId, usize>,
    pub(crate) resources: Vec<ResourceInfo>,
    pub(crate) res_by_name: BTreeMap<&'static str, usize>,
}

fn res_ser<R: Resource>(a: &dyn std::any::Any) -> &dyn erased_serde::Serialize {
    a.downcast_ref::<R>().expect("resource type mismatch") as &dyn erased_serde::Serialize
}
fn res_de<R: Resource>(d: &mut dyn erased_serde::Deserializer) -> Result<Box<dyn std::any::Any>, erased_serde::Error> {
    Ok(Box::new(erased_serde::deserialize::<R>(d)?))
}
fn res_default<R: Resource>() -> Box<dyn std::any::Any> {
    Box::new(R::default())
}
fn res_check<R: Resource>(a: &dyn std::any::Any) -> Result<(), String> {
    a.downcast_ref::<R>().map_or(Ok(()), R::check_invariants)
}

/// Result of a registration: the dense index, and whether it was newly added.
pub(crate) struct Registered {
    pub index: usize,
    pub new: bool,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a Rust component type. Idempotent for the same type; panics if a *different*
    /// type already uses the name (two plugins fighting over a name is a bug to fix, not hide).
    pub(crate) fn register<T: Component>(&mut self, doc: &str) -> Registered {
        if let Some(&index) = self.by_type.get(&TypeId::of::<T>()) {
            return Registered { index, new: false };
        }
        assert!(
            !self.by_name.contains_key(T::NAME),
            "component name '{}' is already registered by another type; pick a unique namespaced NAME",
            T::NAME
        );
        let index = self.components.len();
        self.components.push(ComponentInfo {
            name: T::NAME.into(),
            rust_type: Some((TypeId::of::<T>(), std::any::type_name::<T>())),
            doc: doc.into(),
            schema: Arc::new(|| schemars::SchemaGenerator::default().into_root_schema_for::<T>()),
            new_store: Arc::new(|| Box::new(Store::<T>::default()) as Box<dyn ErasedStore>),
            layout: Some(type_fingerprint::<T>),
            fingerprint: Arc::default(),
        });
        self.by_name.insert(T::NAME.into(), index);
        self.by_type.insert(TypeId::of::<T>(), index);
        Registered { index, new: true }
    }

    /// Runtime-defined component (e.g. declared by a Lua mod) holding JSON matching `schema`.
    pub(crate) fn register_dynamic(&mut self, name: &str, doc: &str, schema: serde_json::Value) -> Result<Registered, String> {
        if let Some(&index) = self.by_name.get(name) {
            if self.components[index].rust_type.is_some() {
                return Err(format!("component name '{name}' is already registered by a Rust type"));
            }
            return Ok(Registered { index, new: false });
        }
        let schema = Schema::try_from(schema).map_err(|e| format!("schema for '{name}' must be a JSON object or bool: {e}"))?;
        let index = self.components.len();
        self.components.push(ComponentInfo {
            name: name.into(),
            rust_type: None,
            doc: doc.into(),
            schema: Arc::new(move || schema.clone()),
            new_store: Arc::new(|| Box::new(DynStore::default()) as Box<dyn ErasedStore>),
            layout: None,
            fingerprint: Arc::default(),
        });
        self.by_name.insert(name.into(), index);
        Ok(Registered { index, new: true })
    }

    pub(crate) fn register_resource<R: Resource>(&mut self, doc: &str) -> Registered {
        if let Some(index) = self.resources.iter().position(|r| r.type_id == TypeId::of::<R>()) {
            return Registered { index, new: false };
        }
        assert!(!self.res_by_name.contains_key(R::NAME), "resource name '{}' registered twice", R::NAME);
        let index = self.resources.len();
        self.resources.push(ResourceInfo {
            name: R::NAME,
            doc: doc.into(),
            type_id: TypeId::of::<R>(),
            inspect: R::INSPECT,
            ser: res_ser::<R>,
            de: res_de::<R>,
            default: res_default::<R>,
            check: res_check::<R>,
            schema: Arc::new(|| schemars::SchemaGenerator::default().into_root_schema_for::<R>()),
            layout: type_fingerprint::<R>,
            fingerprint: Arc::default(),
        });
        self.res_by_name.insert(R::NAME, index);
        Registered { index, new: true }
    }

    /// Component names in sorted (deterministic) order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.by_name.keys().map(|k| &**k)
    }
    pub fn info(&self, name: &str) -> Option<&ComponentInfo> {
        self.by_name.get(name).map(|&i| &self.components[i])
    }
    pub fn resource_names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.res_by_name.keys().copied()
    }
    pub fn resource_info(&self, name: &str) -> Option<&ResourceInfo> {
        self.res_by_name.get(name).map(|&i| &self.resources[i])
    }

    /// Up to 5 registered component names close to `name` (for "did you mean" errors).
    pub fn similar_components(&self, name: &str) -> Vec<String> {
        similar(name, self.names())
    }

    /// `{ "<name>": { "doc", "schema" } }` for agent discovery; `debug` adds `rust_type` (an
    /// implementation detail, never a stable identifier).
    pub fn schemas_json(&self, filter: Option<&[String]>, debug: bool) -> serde_json::Value {
        let mut out = serde_json::Map::new();
        for (name, &i) in &self.by_name {
            if filter.is_some_and(|f| !f.iter().any(|n| n == &**name)) {
                continue;
            }
            let c = &self.components[i];
            let mut v = serde_json::json!({ "doc": &*c.doc, "schema": (c.schema)() });
            if debug {
                v["rust_type"] = serde_json::json!(c.rust_type.map(|t| t.1));
            }
            out.insert(name.to_string(), v);
        }
        serde_json::Value::Object(out)
    }
}

/// "Did you mean" candidates for `needle`, best first (at most 5). Case-insensitive. A candidate
/// matches when it is a typo away (optimal-string-alignment distance, so a swapped letter counts
/// once, of at most a third of the shorter name and at least 1), when one name contains the other
/// (for names of 3+ characters), or, weakest, when both end in the same `.verb` (`phys.step` →
/// `sim.step`). Unrelated names are not suggested.
pub fn similar<'a>(needle: &str, candidates: impl Iterator<Item = &'a str>) -> Vec<String> {
    let n = needle.to_ascii_lowercase();
    let verb = n.rsplit_once('.').map(|(_, v)| v).filter(|v| !v.is_empty());
    let mut scored: Vec<(u8, usize, usize, &str)> = candidates
        .filter_map(|c| {
            let cl = c.to_ascii_lowercase();
            let shorter = n.chars().count().min(cl.chars().count());
            let d = osa_distance(&n, &cl);
            let class = if d <= (shorter / 3).max(1) {
                0
            } else if shorter >= 3 && (cl.contains(&n) || n.contains(&cl)) {
                1
            } else if verb.is_some() && cl.rsplit_once('.').map(|(_, v)| v) == verb {
                2
            } else {
                return None;
            };
            Some((class, d, n.len().abs_diff(cl.len()), c))
        })
        .collect();
    scored.sort();
    scored.dedup_by(|a, b| a.3 == b.3);
    scored.into_iter().take(5).map(|s| s.3.to_string()).collect()
}

/// Optimal string alignment distance: Levenshtein plus adjacent transpositions.
fn osa_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = v;
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::{similar, type_fingerprint};
    use schemars::JsonSchema;
    use serde::Deserialize;

    /// Numeric bounds and doc comments do not change the binary layout, so they must not change
    /// the fingerprint (a range tweak would otherwise refuse every old save); a retyped field
    /// must, including where only the schema sees it (the trace follows the first enum variant).
    #[test]
    fn fingerprint_ignores_numeric_bounds_but_not_types() {
        use crate::Entity;
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Plain {
            budget: u64,
            rounds: u32,
            name: String,
            scale: f32,
            dims: [u8; 3],
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Bounded {
            /// Documented now.
            #[schemars(range(min = 1, max = 100_000_000))]
            budget: u64,
            #[schemars(range(min = 1, max = 64))]
            rounds: u32,
            name: String,
            #[schemars(range(min = 0.0, max = 10.0))]
            scale: f32,
            dims: [u8; 3],
        }
        #[derive(Deserialize, JsonSchema)]
        #[allow(dead_code)]
        struct Patterned {
            budget: u64,
            rounds: u32,
            #[schemars(length(min = 1, max = 32), regex(pattern = "^[a-z]+$"))]
            name: String,
            scale: f32,
            dims: [u8; 3],
        }
        let plain = type_fingerprint::<Plain>();
        assert_eq!(type_fingerprint::<Bounded>(), plain, "range attributes only validate");
        assert_ne!(type_fingerprint::<Patterned>(), plain, "length/regex are kept (documented)");

        // In a later enum variant only the schema guards the layout.
        macro_rules! second_variant {
            ($name:ident, $t:ty) => {
                #[derive(Deserialize, JsonSchema)]
                #[allow(dead_code)]
                enum $name {
                    A,
                    B($t),
                }
            };
        }
        second_variant!(WPlain, Plain);
        second_variant!(WBounded, Bounded);
        second_variant!(WString, String);
        second_variant!(WEntity, Entity);
        second_variant!(WU64, u64);
        second_variant!(WU32, u32);
        second_variant!(WI64, i64);
        second_variant!(WArr3, [u8; 3]);
        second_variant!(WArr4, [u8; 4]);
        second_variant!(WVec, Vec<u8>);
        let fp = |f: fn() -> u64| f();
        assert_eq!(fp(type_fingerprint::<WBounded>), fp(type_fingerprint::<WPlain>));
        let distinct = [
            ("String", fp(type_fingerprint::<WString>)),
            ("Entity (u64 in postcard, a patterned string in the schema)", fp(type_fingerprint::<WEntity>)),
            ("u64", fp(type_fingerprint::<WU64>)),
            ("u32", fp(type_fingerprint::<WU32>)),
            ("i64", fp(type_fingerprint::<WI64>)),
            ("[u8; 3]", fp(type_fingerprint::<WArr3>)),
            ("[u8; 4]", fp(type_fingerprint::<WArr4>)),
            ("Vec<u8>", fp(type_fingerprint::<WVec>)),
        ];
        for (i, (a, fa)) in distinct.iter().enumerate() {
            for (b, fb) in &distinct[i + 1..] {
                assert_ne!(fa, fb, "{a} and {b} in a later enum variant must not share a fingerprint");
            }
        }
    }

    #[test]
    fn similar_suggests_typos_not_unrelated_names() {
        let s = |n: &str, c: &[&str]| similar(n, c.iter().copied());
        assert_eq!(s("spcae", &["space", "shift", "escape"]), vec!["space"]);
        assert!(s("agentmod", &["test_mod"]).is_empty(), "{:?}", s("agentmod", &["test_mod"]));
        assert_eq!(s("Velocity", &["test.Velocity", "core.Name"]), vec!["test.Velocity"]);
        assert_eq!(s("entity.spwn", &["entity.spawn", "entity.get", "sim.step"])[0], "entity.spawn");
        assert_eq!(s("phys.step", &["sim.step", "physics.stats"]), vec!["sim.step"]);
        assert!(s("ab", &["xy", "cd"]).is_empty());
    }
}
