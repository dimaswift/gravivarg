//! The World: entities, component stores, serialized resources, and runtime (non-serialized)
//! resources. Typed access for hot paths; by-NAME JSON reflection for agents, Lua and scenes.
//!
//! Borrowing: stores and resources live in `RefCell`s so several can be borrowed at once through
//! `&World` (e.g. read `Transform2D` while mutating `Velocity`). Borrowing the same store mutably
//! twice panics with a clear message — keep borrows short and scoped.
use crate::{
    Allocator, Entity,
    registry::{Component, Registry, Resource, TypeMap},
    store::{ErasedStore, SetError, Store},
};
use serde_json::Value;
use std::{
    any::{Any, TypeId},
    cell::{Cell, Ref, RefCell, RefMut},
    collections::BTreeMap,
    fmt,
};

/// Errors from the by-name (reflection) API. Messages are written for agents: they say what was
/// expected and list valid alternatives.
#[derive(Debug, Clone)]
pub enum ReflectError {
    UnknownComponent {
        name: String,
        similar: Vec<String>,
    },
    UnknownResource {
        name: String,
        known: Vec<String>,
    },
    NoSuchEntity(Entity),
    MissingComponent {
        entity: Entity,
        name: String,
    },
    Deserialize {
        name: String,
        msg: String,
    },
    /// The value deserialized but breaks an invariant of the type (`check_invariants`).
    Invalid {
        name: String,
        msg: String,
    },
    /// `reason` says which step failed; `valid` lists the pointers that exist at the deepest
    /// existing prefix.
    BadPointer {
        name: String,
        pointer: String,
        reason: String,
        valid: Vec<String>,
    },
    Opaque(String),
    /// A snapshot or save image that is malformed or does not fit this build (agent/user input).
    Snapshot(Box<SnapshotError>),
    /// Encoding failed (an engine bug, not bad input).
    Format(String),
}

/// Where and why a snapshot image was refused. Nothing was changed.
#[derive(Debug, Clone)]
pub struct SnapshotError {
    /// `envelope`, `tick`, `alloc`, `column` or `resource`.
    pub part: &'static str,
    /// Column or resource name.
    pub name: Option<String>,
    /// Row inside the column, when known.
    pub row: Option<usize>,
    pub entity: Option<Entity>,
    pub msg: String,
}

impl ReflectError {
    pub(crate) fn snapshot(part: &'static str, name: Option<&str>, msg: impl Into<String>) -> Self {
        Self::Snapshot(Box::new(SnapshotError { part, name: name.map(String::from), row: None, entity: None, msg: msg.into() }))
    }
    /// A pointer that does not resolve in `v` (the current value of `name`).
    pub fn bad_pointer(name: &str, pointer: &str, v: &Value) -> Self {
        let keys = |prefix: &str, v: &Value| -> Vec<String> {
            match v {
                Value::Object(m) => m.keys().take(32).map(|k| format!("{prefix}/{}", k.replace('~', "~0").replace('/', "~1"))).collect(),
                Value::Array(a) => (0..a.len().min(32)).map(|i| format!("{prefix}/{i}")).collect(),
                _ => Vec::new(),
            }
        };
        if !pointer.is_empty() && !pointer.starts_with('/') {
            return Self::BadPointer {
                name: name.into(),
                pointer: pointer.into(),
                reason: "a JSON pointer is \"\" (the whole value) or starts with '/', e.g. \"/pos/0\"".into(),
                valid: keys("", v),
            };
        }
        let (mut cur, mut prefix) = (v, String::new());
        let mut reason = String::new();
        for tok in pointer.split('/').skip(1) {
            let key = tok.replace("~1", "/").replace("~0", "~");
            let next = match cur {
                Value::Object(m) => m.get(&key),
                Value::Array(a) => key.parse::<usize>().ok().and_then(|i| a.get(i)),
                _ => None,
            };
            match next {
                Some(n) => {
                    cur = n;
                    prefix.push('/');
                    prefix.push_str(tok);
                }
                None => {
                    let at = if prefix.is_empty() { "the value".to_string() } else { format!("'{prefix}'") };
                    reason = match cur {
                        Value::Object(_) => format!("{at} has no field '{key}'"),
                        Value::Array(a) => format!("{at} is an array of {} elements; '{key}' is not an index below {}", a.len(), a.len()),
                        other => format!("{at} is {other}, which has no children"),
                    };
                    break;
                }
            }
        }
        Self::BadPointer { name: name.into(), pointer: pointer.into(), reason, valid: keys(&prefix, cur) }
    }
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
            Self::Invalid { name, msg } => write!(f, "invalid '{name}': {msg}"),
            Self::BadPointer { name, pointer, reason, .. } => {
                write!(f, "JSON pointer '{pointer}' does not resolve in '{name}': {reason}")
            }
            Self::Opaque(name) => write!(f, "resource '{name}' is opaque (not JSON-inspectable); use its plugin's API methods"),
            Self::Snapshot(s) => {
                write!(f, "snapshot refused, {}", s.part)?;
                if let Some(n) = &s.name {
                    write!(f, " '{n}'")?;
                }
                if let Some(r) = s.row {
                    write!(f, " row {r}")?;
                }
                if let Some(e) = s.entity {
                    write!(f, " (entity {e})")?;
                }
                write!(f, ": {}", s.msg)
            }
            Self::Format(m) => write!(f, "snapshot/format error: {m}"),
        }
    }
}
impl std::error::Error for ReflectError {}

/// Saved data whose type is not registered (or could not be adopted), kept verbatim.
#[derive(Clone, PartialEq)]
pub(crate) enum Orphan {
    /// From JSON (an image imported while the type was unknown).
    Json(Value),
    /// postcard bytes and the layout fingerprint they were written with.
    Bin { bytes: Vec<u8>, schema: Option<u64> },
}

/// Snapshot key of a JSON-sourced orphan: `<name>#json`.
pub(crate) const JSON_SUFFIX: &str = "#json";

/// A number no version was before, in any world of this process.
fn fresh_version() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Write versions of a world's columns or resources ([`World::store_version`]), by index.
/// Runtime only: never saved, never hashed.
struct Versions {
    /// The version of everything that was not written since `all` was last called.
    base: Cell<u64>,
    /// The version of what was written since (0: not written).
    each: RefCell<Vec<u64>>,
}

impl Versions {
    fn new() -> Self {
        Versions { base: Cell::new(fresh_version()), each: RefCell::new(Vec::new()) }
    }
    fn get(&self, i: usize) -> u64 {
        self.each.borrow().get(i).copied().filter(|v| *v != 0).unwrap_or(self.base.get())
    }
    /// Index `i` may have been written.
    fn touch(&self, i: usize) {
        let mut each = self.each.borrow_mut();
        if each.len() <= i {
            each.resize(i + 1, 0);
        }
        each[i] = fresh_version();
    }
    /// Everything was replaced.
    fn all(&self) {
        self.each.borrow_mut().clear();
        self.base.set(fresh_version());
    }
}

pub struct World {
    pub(crate) registry: Registry,
    pub(crate) alloc: Allocator,
    pub(crate) stores: Vec<RefCell<Box<dyn ErasedStore>>>,
    pub(crate) resources: Vec<Option<RefCell<Box<dyn Any>>>>,
    /// Columns found in a save whose component is not registered (e.g. a mod that is not loaded),
    /// keyed by snapshot key (`<name>`, or `<name>#json` for JSON-sourced data). Kept verbatim,
    /// written back on save and adopted when the component is registered.
    pub(crate) orphans: BTreeMap<String, Orphan>,
    /// Same for resources.
    pub(crate) orphan_resources: BTreeMap<String, Orphan>,
    /// What the last restore had to do beyond a plain load (rows dropped, data kept as orphan,
    /// resources reset...). Not simulation state: never saved or hashed.
    pub(crate) notes: Vec<String>,
    /// Non-serialized runtime state (VMs, caches, GPU handles, IO queues). Never hashed or saved.
    /// Keyed by TypeId; never iterated, so HashMap order is irrelevant.
    runtime: TypeMap<RefCell<Box<dyn Any>>>,
    /// Write versions of the columns ([`World::store_version`]). Not state.
    store_versions: Versions,
    /// Write versions of the resources ([`World::resource_version`]). Not state.
    resource_versions: Versions,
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
            notes: Vec::new(),
            runtime: TypeMap::default(),
            store_versions: Versions::new(),
            resource_versions: Versions::new(),
            tick: 0,
        }
    }
    /// The columns and resources were replaced as a whole (a restore): every version is new.
    pub(crate) fn written_all(&self) {
        self.store_versions.all();
        self.resource_versions.all();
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
            let info = self.registry.resources[r.index].clone();
            let mut value: Option<Box<dyn Any>> = None;
            for key in [R::NAME.to_string(), format!("{}{JSON_SUFFIX}", R::NAME)] {
                let Some(o) = self.orphan_resources.remove(&key) else { continue };
                if value.is_some() {
                    self.orphan_resources.insert(key, o);
                    continue;
                }
                let decoded = match &o {
                    Orphan::Bin { bytes, schema } => crate::snapshot::decode_resource_bin(&info, bytes, *schema),
                    Orphan::Json(v) => crate::snapshot::decode_resource_json(&info, v.clone()),
                };
                match decoded {
                    Ok(v) => value = Some(v),
                    Err(e) => {
                        // Never drop saved data: keep it (written back on save) and say so.
                        let msg = format!(
                            "saved resource '{key}' could not be adopted ({e}); it starts from Default and the saved data is kept as orphan data"
                        );
                        log::error!(target: "core", "{msg}");
                        self.notes.push(msg);
                        self.orphan_resources.insert(key, o);
                    }
                }
            }
            self.resources.push(Some(RefCell::new(value.unwrap_or_else(|| Box::new(R::default())))));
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
    /// Names of saved resources whose type is not registered (mod not loaded) or whose saved data
    /// could not be adopted, sorted.
    pub fn orphan_resource_names(&self) -> Vec<String> {
        base_names(self.orphan_resources.keys())
    }
    /// What the last restore (snapshot.load/import, save.load) had to do beyond a plain load:
    /// rows dropped, data kept as orphan, resources reset to Default, plugin rebuilds. Not
    /// simulation state.
    pub fn restore_notes(&self) -> &[String] {
        &self.notes
    }
    /// Add a restore note (for `PostRestore` systems, e.g. a plugin that rebuilds its state).
    pub fn note_restore(&mut self, msg: impl Into<String>) {
        self.notes.push(msg.into());
    }
    /// A column saved while its component was unknown becomes live when the type is registered
    /// (binary data first, then a JSON copy), unless the live column already has rows.
    fn adopt_orphan(&mut self, index: usize) {
        let info = self.registry.components[index].clone();
        let name = info.name.to_string();
        for key in [name.clone(), format!("{name}{JSON_SUFFIX}")] {
            let Some(o) = self.orphans.remove(&key) else { continue };
            if !self.stores[index].borrow().is_empty() {
                self.notes.push(format!("saved column '{key}' is kept as orphan data: '{name}' already has rows"));
                self.orphans.insert(key, o);
                continue;
            }
            let res = match &o {
                Orphan::Bin { bytes, schema } => crate::snapshot::load_column_bin(&info, bytes, *schema, &self.alloc),
                Orphan::Json(v) => crate::snapshot::load_column_json(&info, v.clone(), &self.alloc),
            };
            match res {
                Ok((store, dropped)) => {
                    self.stores[index] = RefCell::new(store);
                    self.store_versions.touch(index);
                    if let Some(first) = dropped.first() {
                        self.notes.push(format!(
                            "column '{name}': dropped {} saved row(s) of entities that are not alive (first: {first})",
                            dropped.len()
                        ));
                    }
                }
                Err(e) => {
                    let msg = format!("could not adopt saved column '{key}' ({e}); the data is kept as orphan data");
                    log::error!(target: "core", "{msg}");
                    self.notes.push(msg);
                    self.orphans.insert(key, o);
                }
            }
        }
    }

    // ---------------------------------------------------------------- entities
    pub fn spawn(&mut self) -> Entity {
        self.alloc.alloc()
    }
    pub fn is_alive(&self, e: Entity) -> bool {
        self.alloc.is_alive(e)
    }
    /// The live entity with this index (any generation): what a stale id most likely meant.
    pub fn live_at(&self, index: u32) -> Option<Entity> {
        self.alloc.live_at(index)
    }
    /// Removes all components of `e` and frees the id (generation bumps; stale handles go dead).
    pub fn despawn(&mut self, e: Entity) -> bool {
        if !self.alloc.is_alive(e) {
            return false;
        }
        self.remove_all(e);
        self.alloc.free(e)
    }
    /// Take every component of `e` out of its column.
    fn remove_all(&mut self, e: Entity) {
        for (i, s) in self.stores.iter().enumerate() {
            if s.borrow_mut().remove(e) {
                self.store_versions.touch(i);
            }
        }
    }
    /// Undo the most recent [`World::spawn`] that returned `e` (all-or-nothing spawns that fail
    /// after allocating): its components are removed and the allocator returns to exactly its
    /// previous state, so the state hash and later entity ids are as if it never happened. Undo
    /// several spawns in reverse order.
    pub fn unspawn(&mut self, e: Entity) -> bool {
        if !self.alloc.is_alive(e) {
            return false;
        }
        self.remove_all(e);
        self.alloc.unalloc(e)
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
            Ok(b) => {
                self.store_versions.touch(i);
                RefMut::map(b, |b| b.as_any_mut().downcast_mut::<Store<T>>().unwrap())
            }
            Err(_) => panic!("store {} is already borrowed; shorten the other borrow", T::NAME),
        }
    }
    /// A number that is a new one whenever the column of `T` may have been written: after
    /// every mutable borrow of it (`store_mut`, `get_mut`, `insert`, `remove`), every reflected
    /// write (`entity.set`, `entity.patch`, a scene, a script's `gv.set`), every despawn that
    /// took a row of it, and every restore. The same number at two moments means that nothing
    /// of the column was written in between, so a system that checked every row then need not
    /// check them again. Not state: never saved or hashed, and a different number in every run
    /// and every world. Compare it for equality with one read earlier from the same world;
    /// nothing else about it means anything.
    pub fn store_version<T: Component>(&self) -> u64 {
        self.store_versions.get(self.idx::<T>())
    }
    /// [`World::store_version`] for the component of NAME `name` (None: no component of that
    /// name is registered): for code that reads a column it knows by name only.
    pub fn store_version_named(&self, name: &str) -> Option<u64> {
        self.registry.by_name.get(name).map(|&i| self.store_versions.get(i))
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
        self.resource_versions.touch(i);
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
        let i = self.res_idx::<R>();
        let cell = self.resources[i].as_ref().unwrap_or_else(|| panic!("resource {} missing", R::NAME));
        match cell.try_borrow_mut() {
            Ok(b) => {
                self.resource_versions.touch(i);
                RefMut::map(b, |b| b.downcast_mut::<R>().unwrap())
            }
            Err(_) => panic!("resource {} is already borrowed", R::NAME),
        }
    }
    /// [`World::store_version`] for the resource `R`: a new number after every `resource_mut`,
    /// `insert_resource`, reflected write (`world.set_resource`, a scene's resources) and restore.
    pub fn resource_version<R: Resource>(&self) -> u64 {
        self.resource_versions.get(self.res_idx::<R>())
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
        (info.check)(r.as_ref()).map_err(|msg| ReflectError::Invalid { name: name.into(), msg })?;
        self.resources[i] = Some(RefCell::new(r));
        self.resource_versions.touch(i);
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
        self.store_versions.touch(i);
        self.stores[i].borrow_mut().set_dyn(e, d).map_err(|err| match err {
            SetError::Deserialize(msg) => ReflectError::Deserialize { name: name.into(), msg },
            SetError::Invalid(msg) => ReflectError::Invalid { name: name.into(), msg },
        })
    }
    pub fn get_json(&self, e: Entity, name: &str) -> Result<Value, ReflectError> {
        self.with_dyn(e, name, |v| serde_json::to_value(v))?.map_err(|err| ReflectError::Format(err.to_string()))
    }
    /// The value at `pointer` (RFC 6901: `"/pos/0"`) inside a component, None when nothing is
    /// there: what `get_json(e, name)?.pointer(pointer)` gives, without writing the rest of
    /// the component out. It costs what lies on the path, whatever else the component holds
    /// ([`crate::pointer`]): for code that reads one number of a component in every frame.
    pub fn get_json_at(&self, e: Entity, name: &str, pointer: &str) -> Result<Option<Value>, ReflectError> {
        self.with_dyn(e, name, |v| crate::pointer::read(v, pointer))?.map_err(|err| ReflectError::Format(err.to_string()))
    }
    pub fn set_json(&mut self, e: Entity, name: &str, v: Value) -> Result<(), ReflectError> {
        self.set_dyn(e, name, &mut <dyn erased_serde::Deserializer>::erase(v))
    }
    /// Would [`World::set_json`] take `v` as component `name`? Checks what it checks (the name is
    /// registered, the value deserializes, the type's invariants hold) and changes nothing: for
    /// content that is validated before anything is spawned from it (a catalog of prefabs).
    pub fn check_json(&self, name: &str, v: Value) -> Result<(), ReflectError> {
        let i = self.idx_by_name(name)?;
        let mut scratch = (self.registry.components[i].new_store)();
        scratch.set_dyn(Entity { index: 0, generation: 0 }, &mut <dyn erased_serde::Deserializer>::erase(v)).map_err(|err| match err {
            SetError::Deserialize(msg) => ReflectError::Deserialize { name: name.into(), msg },
            SetError::Invalid(msg) => ReflectError::Invalid { name: name.into(), msg },
        })
    }
    /// Set one field: `patch_json(e, "core.Transform2D", "/pos/0", json!(5.0))` (RFC 6901 pointer).
    pub fn patch_json(&mut self, e: Entity, name: &str, pointer: &str, v: Value) -> Result<(), ReflectError> {
        let mut cur = self.get_json(e, name)?;
        match cur.pointer_mut(pointer) {
            Some(slot) => *slot = v,
            None => return Err(ReflectError::bad_pointer(name, pointer, &cur)),
        }
        self.set_json(e, name, cur)
    }
    pub fn remove_by_name(&mut self, e: Entity, name: &str) -> Result<bool, ReflectError> {
        self.check_alive(e)?;
        let i = self.idx_by_name(name)?;
        self.store_versions.touch(i);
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
    /// Names of saved columns whose component type is not registered (mod not loaded) or whose
    /// saved data could not be adopted, sorted.
    pub fn orphan_names(&self) -> Vec<String> {
        base_names(self.orphans.keys())
    }
}

/// Orphan keys without the `#json` suffix, deduplicated (BTreeMap keys are sorted).
pub(crate) fn base_names<'a>(keys: impl Iterator<Item = &'a String>) -> Vec<String> {
    let mut v: Vec<String> = keys.map(|k| k.strip_suffix(JSON_SUFFIX).unwrap_or(k).to_string()).collect();
    v.sort();
    v.dedup();
    v
}
