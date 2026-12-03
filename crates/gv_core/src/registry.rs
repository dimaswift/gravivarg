//! Type registry: every component and resource is known by a stable, namespaced NAME
//! (`"core.Transform2D"`, `"physics.RigidBody"`, `"mymod.Fuel"`). The NAME is the only identity
//! that ever leaves Rust: saves, Lua, MCP and scene files all use it. Never persist TypeIds.
use crate::store::{DynStore, ErasedStore, Store};
use schemars::{JsonSchema, Schema};
use serde::{Serialize, de::DeserializeOwned};
use std::{any::TypeId, collections::BTreeMap, sync::Arc};

/// A component: plain data + serde + schemars. `NAME` is the stable identifier.
pub trait Component: Serialize + DeserializeOwned + JsonSchema + 'static {
    const NAME: &'static str;
}

/// Singleton simulation data (physics state, RNG, fixed dt...). Serialized with snapshots and
/// hashed. `Default` is used when a snapshot predates the resource.
pub trait Resource: Serialize + DeserializeOwned + JsonSchema + Default + 'static {
    const NAME: &'static str;
    /// `false` for large opaque state (e.g. the rapier world) that must not be dumped as JSON by
    /// `world.resource`; expose it through dedicated API methods instead.
    const INSPECT: bool = true;
}

#[derive(Clone)]
pub struct ComponentInfo {
    pub name: Arc<str>,
    pub rust_type: Option<(TypeId, &'static str)>,
    pub doc: Arc<str>,
    pub(crate) schema: Arc<dyn Fn() -> Schema + Send + Sync>,
    pub(crate) new_store: Arc<dyn Fn() -> Box<dyn ErasedStore> + Send + Sync>,
}

impl ComponentInfo {
    pub fn schema(&self) -> Schema {
        (self.schema)()
    }
}

pub(crate) type ResSer = fn(&dyn std::any::Any) -> &dyn erased_serde::Serialize;
pub(crate) type ResDe = fn(&mut dyn erased_serde::Deserializer) -> Result<Box<dyn std::any::Any>, erased_serde::Error>;
pub(crate) type ResDefault = fn() -> Box<dyn std::any::Any>;

#[derive(Clone)]
pub struct ResourceInfo {
    pub name: &'static str,
    pub doc: Arc<str>,
    pub type_id: TypeId,
    pub inspect: bool,
    pub(crate) ser: ResSer,
    pub(crate) de: ResDe,
    pub(crate) default: ResDefault,
    pub(crate) schema: Arc<dyn Fn() -> Schema + Send + Sync>,
}

impl ResourceInfo {
    pub fn schema(&self) -> Schema {
        (self.schema)()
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
            schema: Arc::new(|| schemars::SchemaGenerator::default().into_root_schema_for::<R>()),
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

    /// `{ "<name>": { "doc", "rust_type", "schema" } }` for agent discovery.
    pub fn schemas_json(&self, filter: Option<&[String]>) -> serde_json::Value {
        let mut out = serde_json::Map::new();
        for (name, &i) in &self.by_name {
            if filter.is_some_and(|f| !f.iter().any(|n| n == &**name)) {
                continue;
            }
            let c = &self.components[i];
            out.insert(
                name.to_string(),
                serde_json::json!({ "doc": &*c.doc, "rust_type": c.rust_type.map(|t| t.1), "schema": (c.schema)() }),
            );
        }
        serde_json::Value::Object(out)
    }
}

/// Simple "did you mean" ranking: shared prefix/substring first, then edit distance.
pub fn similar<'a>(needle: &str, candidates: impl Iterator<Item = &'a str>) -> Vec<String> {
    let n = needle.to_ascii_lowercase();
    let mut scored: Vec<(usize, &str)> = candidates
        .map(|c| {
            let cl = c.to_ascii_lowercase();
            let d = if cl.contains(&n) || n.contains(&cl) { 0 } else { levenshtein(&n, &cl) };
            (d, c)
        })
        .filter(|(d, c)| *d <= (needle.len().max(c.len()) / 2).max(2))
        .collect();
    scored.sort();
    scored.into_iter().take(5).map(|(_, c)| c.to_string()).collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != *cb)).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}
