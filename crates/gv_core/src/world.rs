//! The World: entities, component stores, serialized resources, and runtime (non-serialized)
//! resources. Typed access for hot paths; by-NAME JSON reflection for agents, Lua and scenes.
//!
//! Borrowing: stores and resources live in `RefCell`s so several can be borrowed at once through
//! `&World` (e.g. read `Transform2D` while mutating `Velocity`). Borrowing the same store mutably
//! twice panics with a clear message — keep borrows short and scoped.
use crate::{
    Allocator, Entity,
    registry::{Component, Registry, Resource},
    store::{ErasedStore, Store},
};
use serde_json::Value;
use std::{
    any::{Any, TypeId},
    cell::{Ref, RefCell, RefMut},
    collections::{BTreeMap, HashMap},
    fmt,
};

/// Errors from the by-name (reflection) API. Messages are written for agents: they say what was
/// expected and list valid alternatives.
#[derive(Debug, Clone)]
pub enum ReflectError {
    UnknownComponent { name: String, similar: Vec<String> },
    UnknownResource { name: String, known: Vec<String> },
    NoSuchEntity(Entity),
    MissingComponent { entity: Entity, name: String },
    Deserialize { name: String, msg: String },
    BadPointer { name: String, pointer: String },
    Opaque(String),
    Format(String),
}

impl fmt::Display for ReflectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownComponent { name, similar } if similar.is_empty() => {
                write!(f, "unknown component '{name}'; call world.schemas to list components")
            }
            Self::UnknownComponent { name, similar } => {
                write!(f, "unknown component '{name}'; did you mean: {}", similar.join(", "))
            }
            Self::UnknownResource { name, known } => write!(f, "unknown resource '{name}'; known resources: {}", known.join(", ")),
            Self::NoSuchEntity(e) => {
                write!(f, "entity {e} does not exist (despawned or never spawned)")
            }
            Self::MissingComponent { entity, name } => {
                write!(f, "entity {entity} has no component '{name}'")
            }
            Self::Deserialize { name, msg } => {
                write!(f, "value does not match schema of '{name}': {msg}")
            }
            Self::BadPointer { name, pointer } => {
                write!(f, "JSON pointer '{pointer}' does not exist in '{name}'")
            }
            Self::Opaque(name) => write!(f, "resource '{name}' is opaque (not JSON-inspectable); use its plugin's API methods"),
            Self::Format(m) => write!(f, "snapshot/format error: {m}"),
        }
    }
}
impl std::error::Error for ReflectError {}

pub(crate) enum Orphan {
    Json(Value),
    Bin(Vec<u8>),
}

pub struct World {
    pub(crate) registry: Registry,
    pub(crate) alloc: Allocator,
    pub(crate) stores: Vec<RefCell<Box<dyn ErasedStore>>>,
    pub(crate) resources: Vec<Option<RefCell<Box<dyn Any>>>>,
    /// Columns found in a save whose component is not registered (e.g. a mod that is not loaded).
    /// Kept verbatim and written back on save so mod data survives.
    pub(crate) orphans: BTreeMap<String, Orphan>,
    /// Resources found in a save whose type is not registered (mod not loaded): postcard bytes,
    /// written back verbatim on save and adopted when the resource type is registered.
    pub(crate) orphan_resources: BTreeMap<String, Vec<u8>>,
    /// Non-serialized runtime state (VMs, caches, GPU handles, IO queues). Never hashed or saved.
    /// Keyed by TypeId; never iterated, so HashMap order is irrelevant.
    runtime: HashMap<TypeId, RefCell<Box<dyn Any>>>,
    /// Simulation tick counter (number of fixed ticks executed). Serialized.
    pub tick: u64,
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    pub fn new() -> Self {
        World {
            registry: Registry::default(),
            alloc: Allocator::default(),
            stores: Vec::new(),
            resources: Vec::new(),
            orphans: BTreeMap::new(),
            orphan_resources: BTreeMap::new(),
            runtime: HashMap::new(),
            tick: 0,
        }
    }
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    // ---------------------------------------------------------------- registration
    /// Register a component type (idempotent). Call from your plugin's `build`.
    pub fn register<T: Component>(&mut self, doc: &str) -> &mut Self {
        let r = self.registry.register::<T>(doc);
        if r.new {
            self.stores.push(RefCell::new((self.registry.components[r.index].new_store)()));
            self.adopt_orphan(r.index);
        }
        self
    }
    /// Register a runtime-defined JSON component (Lua mods). Idempotent for the same name.
    pub fn register_dynamic(&mut self, name: &str, doc: &str, schema: Value) -> Result<&mut Self, String> {
        let r = self.registry.register_dynamic(name, doc, schema)?;
        if r.new {
            self.stores.push(RefCell::new((self.registry.components[r.index].new_store)()));
            self.adopt_orphan(r.index);
        }
        Ok(self)
    }
    /// Register a resource type (idempotent) and insert its `Default` value if absent.
    pub fn register_resource<R: Resource>(&mut self, doc: &str) -> &mut Self {
        let r = self.registry.register_resource::<R>(doc);
        if r.new {
            let value: R = match self.orphan_resources.remove(R::NAME) {
                Some(bytes) => postcard::from_bytes(&bytes).unwrap_or_else(|e| {
                    log::warn!(target: "core", "saved resource '{}' does not match its schema ({e}); using Default", R::NAME);
                    R::default()
                }),
                None => R::default(),
            };
            self.resources.push(Some(RefCell::new(Box::new(value))));
        }
        self
    }
    /// Is a resource with this NAME registered?
    pub fn has_resource(&self, name: &str) -> bool {
        self.registry.res_by_name.contains_key(name)
    }
    /// Non-panicking typed access: `None` if `R` is not registered (or not present).
    pub fn try_resource<R: Resource>(&self) -> Option<Ref<'_, R>> {
        let i = self.registry.resources.iter().position(|r| r.type_id == TypeId::of::<R>())?;
        let cell = self.resources[i].as_ref()?;
        cell.try_borrow().ok().map(|b| Ref::map(b, |b| b.downcast_ref::<R>().unwrap()))
    }
    /// Names of saved resources whose type is not registered (mod not loaded).
    pub fn orphan_resource_names(&self) -> Vec<String> {
        self.orphan_resources.keys().cloned().collect()
    }
    /// A column saved while its component was unknown becomes live when the type is registered.
    fn adopt_orphan(&mut self, index: usize) {
        let name = self.registry.components[index].name.to_string();
        let Some(o) = self.orphans.remove(&name) else {
            return;
        };
        let mut store = self.stores[index].borrow_mut();
        let res = match &o {
            Orphan::Json(v) => store.load_column(&mut <dyn erased_serde::Deserializer>::erase(v.clone())),
            Orphan::Bin(b) => {
                let mut de = postcard::Deserializer::from_bytes(b);
                store.load_column(&mut <dyn erased_serde::Deserializer>::erase(&mut de))
            }
        };
        if let Err(e) = res {
            log::error!(target: "core", "could not adopt saved column '{name}': {e}; data kept as orphan");
            drop(store);
            self.orphans.insert(name, o);
        }
    }

    // ---------------------------------------------------------------- entities
    pub fn spawn(&mut self) -> Entity {
        self.alloc.alloc()
    }
    pub fn is_alive(&self, e: Entity) -> bool {
        self.alloc.is_alive(e)
    }
    /// Removes all components of `e` and frees the id (generation bumps; stale handles go dead).
    pub fn despawn(&mut self, e: Entity) -> bool {
        if !self.alloc.is_alive(e) {
            return false;
        }
        for s in &self.stores {
            s.borrow_mut().remove(e);
        }
        self.alloc.free(e)
    }
    /// Live entities in index order (deterministic).
    pub fn entities(&self) -> impl Iterator<Item = Entity> + '_ {
        self.alloc.iter_alive()
    }
    pub fn entity_count(&self) -> usize {
        self.alloc.live_count()
    }
    /// Spawn with a `core.Name`. Convenience for tests, scenes and tools.
    pub fn spawn_named(&mut self, name: &str) -> Entity {
        let e = self.spawn();
        self.insert(e, crate::Name(name.to_string()));
        e
    }
    /// Entities whose `core.Name` equals `name`, in dense store order.
    pub fn find_by_name(&self, name: &str) -> Vec<Entity> {
        self.store::<crate::Name>().iter().filter(|(_, n)| n.0 == name).map(|(e, _)| e).collect()
    }

    // ---------------------------------------------------------------- typed API (hot paths)
    #[track_caller]
    fn idx<T: Component>(&self) -> usize {
        match self.registry.by_type.get(&TypeId::of::<T>()) {
            Some(&i) => i,
            None => panic!(
                "component {} ({}) is not registered; call world.register::<{}>(doc) in a plugin",
                T::NAME,
                std::any::type_name::<T>(),
                std::any::type_name::<T>()
            ),
        }
    }
    pub fn is_registered<T: Component>(&self) -> bool {
        self.registry.by_type.contains_key(&TypeId::of::<T>())
    }
    #[track_caller]
    pub fn store<T: Component>(&self) -> Ref<'_, Store<T>> {
        let i = self.idx::<T>();
        let cell = &self.stores[i];
        match cell.try_borrow() {
            Ok(b) => Ref::map(b, |b| b.as_any().downcast_ref::<Store<T>>().unwrap()),
            Err(_) => panic!("store {} is already mutably borrowed; shorten the other borrow", T::NAME),
        }
    }
    #[track_caller]
    pub fn store_mut<T: Component>(&self) -> RefMut<'_, Store<T>> {
        let i = self.idx::<T>();
        let cell = &self.stores[i];
        match cell.try_borrow_mut() {
            Ok(b) => RefMut::map(b, |b| b.as_any_mut().downcast_mut::<Store<T>>().unwrap()),
            Err(_) => panic!("store {} is already borrowed; shorten the other borrow", T::NAME),
        }
    }
    #[track_caller]
    pub fn insert<T: Component>(&mut self, e: Entity, v: T) -> Option<T> {
        assert!(self.alloc.is_alive(e), "insert {} on dead entity {e}", T::NAME);
        self.store_mut::<T>().insert(e, v)
    }
    pub fn remove<T: Component>(&mut self, e: Entity) -> Option<T> {
        self.store_mut::<T>().remove(e)
    }
    pub fn has<T: Component>(&self, e: Entity) -> bool {
        self.store::<T>().contains(e)
    }
    pub fn get<T: Component>(&self, e: Entity) -> Option<Ref<'_, T>> {
        Ref::filter_map(self.store::<T>(), |s| s.get(e)).ok()
    }
    pub fn get_mut<T: Component>(&self, e: Entity) -> Option<RefMut<'_, T>> {
        RefMut::filter_map(self.store_mut::<T>(), |s| s.get_mut(e)).ok()
    }
    /// Clone of a component (convenient when you must not hold a borrow).
    pub fn get_cloned<T: Component + Clone>(&self, e: Entity) -> Option<T> {
        self.store::<T>().get(e).cloned()
    }

    // ---------------------------------------------------------------- serialized resources
    #[track_caller]
    fn res_idx<R: Resource>(&self) -> usize {
        self.registry
            .resources
            .iter()
            .position(|r| r.type_id == TypeId::of::<R>())
            .unwrap_or_else(|| panic!("resource {} not registered; call world.register_resource::<R>(doc)", R::NAME))
    }
    pub fn insert_resource<R: Resource>(&mut self, r: R) {
        let i = match self.registry.resources.iter().position(|ri| ri.type_id == TypeId::of::<R>()) {
            Some(i) => i,
            None => {
                self.register_resource::<R>("");
                self.res_idx::<R>()
            }
        };
        self.resources[i] = Some(RefCell::new(Box::new(r)));
    }
    #[track_caller]
    pub fn resource<R: Resource>(&self) -> Ref<'_, R> {
        let cell = self.resources[self.res_idx::<R>()].as_ref().unwrap_or_else(|| panic!("resource {} missing", R::NAME));
        match cell.try_borrow() {
            Ok(b) => Ref::map(b, |b| b.downcast_ref::<R>().unwrap()),
            Err(_) => panic!("resource {} is already mutably borrowed", R::NAME),
        }
    }
    #[track_caller]
    pub fn resource_mut<R: Resource>(&self) -> RefMut<'_, R> {
        let cell = self.resources[self.res_idx::<R>()].as_ref().unwrap_or_else(|| panic!("resource {} missing", R::NAME));
        match cell.try_borrow_mut() {
            Ok(b) => RefMut::map(b, |b| b.downcast_mut::<R>().unwrap()),
            Err(_) => panic!("resource {} is already borrowed", R::NAME),
        }
    }
    pub fn resource_json(&self, name: &str) -> Result<Value, ReflectError> {
        let (i, info) = self.res_info(name)?;
        if !info.inspect {
            return Err(ReflectError::Opaque(name.into()));
        }
        let cell = self.resources[i].as_ref().ok_or_else(|| ReflectError::Format(format!("resource {name} missing")))?;
        serde_json::to_value((info.ser)(cell.borrow().as_ref())).map_err(|e| ReflectError::Format(e.to_string()))
    }
    pub fn set_resource_json(&mut self, name: &str, v: Value) -> Result<(), ReflectError> {
        let (i, info) = self.res_info(name)?;
        if !info.inspect {
            return Err(ReflectError::Opaque(name.into()));
        }
        let de = info.de;
        let r = de(&mut <dyn erased_serde::Deserializer>::erase(v))
            .map_err(|e| ReflectError::Deserialize { name: name.into(), msg: e.to_string() })?;
        self.resources[i] = Some(RefCell::new(r));
        Ok(())
    }
    fn res_info(&self, name: &str) -> Result<(usize, crate::ResourceInfo), ReflectError> {
        self.registry.res_by_name.get(name).map(|&i| (i, self.registry.resources[i].clone())).ok_or_else(|| ReflectError::UnknownResource {
            name: name.into(),
            known: self.registry.resource_names().map(String::from).collect(),
        })
    }

    // ---------------------------------------------------------------- runtime (non-serialized) resources
    pub fn insert_runtime<T: 'static>(&mut self, v: T) {
        self.runtime.insert(TypeId::of::<T>(), RefCell::new(Box::new(v)));
    }
    pub fn has_runtime<T: 'static>(&self) -> bool {
        self.runtime.contains_key(&TypeId::of::<T>())
    }
    #[track_caller]
    pub fn runtime<T: 'static>(&self) -> Option<Ref<'_, T>> {
        let cell = self.runtime.get(&TypeId::of::<T>())?;
        match cell.try_borrow() {
            Ok(b) => Some(Ref::map(b, |b| b.downcast_ref::<T>().unwrap())),
            Err(_) => panic!("runtime resource {} is already mutably borrowed", std::any::type_name::<T>()),
        }
    }
    #[track_caller]
    pub fn runtime_mut<T: 'static>(&self) -> Option<RefMut<'_, T>> {
        let cell = self.runtime.get(&TypeId::of::<T>())?;
        match cell.try_borrow_mut() {
            Ok(b) => Some(RefMut::map(b, |b| b.downcast_mut::<T>().unwrap())),
            Err(_) => panic!("runtime resource {} is already borrowed", std::any::type_name::<T>()),
        }
    }
    /// Temporarily take a runtime resource out (e.g. a script VM that needs `&mut App` while
    /// running). Put it back with `insert_runtime`.
    pub fn take_runtime<T: 'static>(&mut self) -> Option<T> {
        self.runtime.remove(&TypeId::of::<T>()).map(|c| *c.into_inner().downcast::<T>().unwrap())
    }
    /// Get-or-insert-default for runtime resources.
    pub fn runtime_or_default<T: Default + 'static>(&mut self) -> RefMut<'_, T> {
        if !self.has_runtime::<T>() {
            self.insert_runtime(T::default());
        }
        self.runtime_mut::<T>().unwrap()
    }

    // ---------------------------------------------------------------- reflection API (by NAME)
    fn idx_by_name(&self, name: &str) -> Result<usize, ReflectError> {
        self.registry
            .by_name
            .get(name)
            .copied()
            .ok_or_else(|| ReflectError::UnknownComponent { name: name.into(), similar: self.registry.similar_components(name) })
    }
    fn check_alive(&self, e: Entity) -> Result<(), ReflectError> {
        if self.alloc.is_alive(e) { Ok(()) } else { Err(ReflectError::NoSuchEntity(e)) }
    }
    pub fn has_component_named(&self, e: Entity, name: &str) -> Result<bool, ReflectError> {
        let i = self.idx_by_name(name)?;
        Ok(self.stores[i].borrow().contains(e))
    }
    /// Number of entities that have the named component.
    pub fn count_named(&self, name: &str) -> Result<usize, ReflectError> {
        let i = self.idx_by_name(name)?;
        Ok(self.stores[i].borrow().len())
    }
    /// Names of components attached to `e`, sorted.
    pub fn components_of(&self, e: Entity) -> Vec<&str> {
        self.registry.by_name.iter().filter(|(_, i)| self.stores[**i].borrow().contains(e)).map(|(n, _)| &**n).collect()
    }
    /// Borrow a component type-erased; `f` can feed it to ANY serde serializer (JSON, Lua, postcard).
    pub fn with_dyn<R>(&self, e: Entity, name: &str, f: impl FnOnce(&dyn erased_serde::Serialize) -> R) -> Result<R, ReflectError> {
        self.check_alive(e)?;
        let i = self.idx_by_name(name)?;
        let s = self.stores[i].borrow();
        let v = s.get_dyn(e).ok_or_else(|| ReflectError::MissingComponent { entity: e, name: name.into() })?;
        Ok(f(v))
    }
    /// Insert or replace a component from ANY serde deserializer (serde_json::Value, mlua::Value...).
    pub fn set_dyn(&mut self, e: Entity, name: &str, d: &mut dyn erased_serde::Deserializer) -> Result<(), ReflectError> {
        self.check_alive(e)?;
        let i = self.idx_by_name(name)?;
        self.stores[i].borrow_mut().set_dyn(e, d).map_err(|err| ReflectError::Deserialize { name: name.into(), msg: err.to_string() })
    }
    pub fn get_json(&self, e: Entity, name: &str) -> Result<Value, ReflectError> {
        self.with_dyn(e, name, |v| serde_json::to_value(v))?.map_err(|err| ReflectError::Format(err.to_string()))
    }
    pub fn set_json(&mut self, e: Entity, name: &str, v: Value) -> Result<(), ReflectError> {
        self.set_dyn(e, name, &mut <dyn erased_serde::Deserializer>::erase(v))
    }
    /// Set one field: `patch_json(e, "core.Transform2D", "/pos/0", json!(5.0))` (RFC 6901 pointer).
    pub fn patch_json(&mut self, e: Entity, name: &str, pointer: &str, v: Value) -> Result<(), ReflectError> {
        let mut cur = self.get_json(e, name)?;
        *cur.pointer_mut(pointer).ok_or_else(|| ReflectError::BadPointer { name: name.into(), pointer: pointer.into() })? = v;
        self.set_json(e, name, cur)
    }
    pub fn remove_by_name(&mut self, e: Entity, name: &str) -> Result<bool, ReflectError> {
        self.check_alive(e)?;
        let i = self.idx_by_name(name)?;
        Ok(self.stores[i].borrow_mut().remove(e))
    }
    /// `{ "<name>": <value>, ... }` for every (or the listed) component(s) on `e`.
    pub fn entity_json(&self, e: Entity, only: Option<&[String]>) -> Result<Value, ReflectError> {
        self.check_alive(e)?;
        let mut m = serde_json::Map::new();
        for name in self.components_of(e) {
            if only.is_some_and(|o| !o.iter().any(|n| n == name)) {
                continue;
            }
            m.insert(name.to_string(), self.get_json(e, name)?);
        }
        Ok(Value::Object(m))
    }
    /// Entities having all `with` components and none of `without`, in the dense order of the
    /// first `with` store (or index order when `with` is empty).
    pub fn query_names(&self, with: &[&str], without: &[&str]) -> Result<Vec<Entity>, ReflectError> {
        let w: Vec<usize> = with.iter().map(|n| self.idx_by_name(n)).collect::<Result<_, _>>()?;
        let wo: Vec<usize> = without.iter().map(|n| self.idx_by_name(n)).collect::<Result<_, _>>()?;
        let keep = |e: Entity| {
            w.iter().skip(1).all(|&i| self.stores[i].borrow().contains(e)) && wo.iter().all(|&i| !self.stores[i].borrow().contains(e))
        };
        Ok(match w.first() {
            Some(&first) => {
                let s0 = self.stores[first].borrow();
                s0.entities().iter().copied().filter(|&e| keep(e)).collect()
            }
            None => self.entities().filter(|&e| keep(e)).collect(),
        })
    }
    /// Per-component entity counts, sorted by name.
    pub fn component_counts(&self) -> BTreeMap<String, usize> {
        self.registry.by_name.iter().map(|(n, &i)| (n.to_string(), self.stores[i].borrow().len())).filter(|(_, c)| *c > 0).collect()
    }
    /// Names of saved columns whose component type is not registered (mod not loaded).
    pub fn orphan_names(&self) -> Vec<String> {
        self.orphans.keys().cloned().collect()
    }
}
