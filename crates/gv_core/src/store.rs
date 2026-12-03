use crate::{Allocator, Entity, registry::Component};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{DeserializeOwned, DeserializeSeed, SeqAccess, Visitor},
    ser::SerializeSeq,
};
use std::{any::Any, cell::Cell, fmt, marker::PhantomData};

const NONE: u32 = u32::MAX;

/// Sparse-set component store. Dense arrays are iterated in insertion order (with swap-remove),
/// which is deterministic and is serialized verbatim.
pub struct Store<T> {
    sparse: Vec<u32>,
    ents: Vec<Entity>,
    vals: Vec<T>,
}

impl<T> Default for Store<T> {
    fn default() -> Self {
        Store { sparse: Vec::new(), ents: Vec::new(), vals: Vec::new() }
    }
}

impl<T> Store<T> {
    #[inline]
    fn slot(&self, e: Entity) -> Option<usize> {
        let d = *self.sparse.get(e.index as usize)?;
        (d != NONE && self.ents[d as usize] == e).then_some(d as usize)
    }
    pub fn len(&self) -> usize {
        self.vals.len()
    }
    pub fn is_empty(&self) -> bool {
        self.vals.is_empty()
    }
    pub fn contains(&self, e: Entity) -> bool {
        self.slot(e).is_some()
    }
    pub fn get(&self, e: Entity) -> Option<&T> {
        self.slot(e).map(|d| &self.vals[d])
    }
    pub fn get_mut(&mut self, e: Entity) -> Option<&mut T> {
        self.slot(e).map(|d| &mut self.vals[d])
    }
    pub fn insert(&mut self, e: Entity, v: T) -> Option<T> {
        if let Some(d) = self.slot(e) {
            return Some(std::mem::replace(&mut self.vals[d], v));
        }
        let i = e.index as usize;
        if i >= self.sparse.len() {
            self.sparse.resize(i + 1, NONE);
        }
        if self.sparse[i] != NONE {
            // A row of an older generation of this index (only reachable through corrupt data:
            // snapshot loading drops rows of dead entities). Replace it so the sparse set stays
            // consistent instead of leaving an unreachable row behind.
            let stale = self.ents[self.sparse[i] as usize];
            log::error!(target: "core", "store: dropping stale row of {stale} while inserting {e} (same index)");
            self.remove(stale);
        }
        self.sparse[i] = self.ents.len() as u32;
        self.ents.push(e);
        self.vals.push(v);
        None
    }
    pub fn remove(&mut self, e: Entity) -> Option<T> {
        let d = self.slot(e)?;
        self.sparse[e.index as usize] = NONE;
        self.ents.swap_remove(d);
        let v = self.vals.swap_remove(d);
        if d < self.ents.len() {
            self.sparse[self.ents[d].index as usize] = d as u32;
        }
        Some(v)
    }
    pub fn entities(&self) -> &[Entity] {
        &self.ents
    }
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (Entity, &T)> {
        self.ents.iter().copied().zip(self.vals.iter())
    }
    pub fn iter_mut(&mut self) -> impl ExactSizeIterator<Item = (Entity, &mut T)> {
        self.ents.iter().copied().zip(self.vals.iter_mut())
    }
    pub fn clear(&mut self) {
        self.sparse.clear();
        self.ents.clear();
        self.vals.clear();
    }
}

/// Column format: sequence of (entity, value) in dense order.
impl<T: Serialize> Serialize for Store<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut seq = s.serialize_seq(Some(self.len()))?;
        for row in self.iter() {
            seq.serialize_element(&row)?;
        }
        seq.end()
    }
}
/// For trusted data only (rows are not validated): snapshots load columns through
/// [`ErasedStore::load_column`], which checks every row against the snapshot's allocator.
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Store<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = Store<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a sequence of [entity, component] pairs")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Store<T>, A::Error> {
                let mut s = Store::default();
                while let Some((e, v)) = a.next_element::<(Entity, T)>()? {
                    s.insert(e, v);
                }
                Ok(s)
            }
        }
        d.deserialize_seq(V(PhantomData))
    }
}

/// Why a snapshot column could not be loaded.
#[derive(Debug, Clone)]
pub struct ColumnError {
    /// Index of the offending row inside the column, when known.
    pub row: Option<usize>,
    /// Entity of the offending row, when known.
    pub entity: Option<Entity>,
    pub msg: String,
}

/// Why a reflected write ([`ErasedStore::set_dyn`]) was refused.
#[derive(Debug, Clone)]
pub enum SetError {
    /// The value does not deserialize into the component type.
    Deserialize(String),
    /// The value deserialized but breaks an invariant (`Component::check_invariants`).
    Invalid(String),
}

/// Deserializes a column (`[[entity, value], ...]`) row by row, remembering which row failed
/// (postcard drops custom error text, so the row index travels on the side).
struct RowsSeed<'a, V> {
    row: &'a Cell<Option<usize>>,
    _v: PhantomData<V>,
}
impl<'de, V: Deserialize<'de>> DeserializeSeed<'de> for RowsSeed<'_, V> {
    type Value = Vec<(Entity, V)>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        struct Vis<'a, V>(&'a Cell<Option<usize>>, PhantomData<V>);
        impl<'de, V: Deserialize<'de>> Visitor<'de> for Vis<'_, V> {
            type Value = Vec<(Entity, V)>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a sequence of [entity, component] pairs")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Self::Value, A::Error> {
                // The length prefix comes from the input: never trust it for preallocation.
                let mut rows = Vec::with_capacity(a.size_hint().unwrap_or(0).min(1024));
                loop {
                    self.0.set(Some(rows.len()));
                    match a.next_element::<(Entity, V)>()? {
                        Some(r) => rows.push(r),
                        None => break,
                    }
                }
                self.0.set(None);
                Ok(rows)
            }
        }
        d.deserialize_seq(Vis(self.row, PhantomData))
    }
}

fn read_rows<V: DeserializeOwned>(d: &mut dyn erased_serde::Deserializer) -> Result<Vec<(Entity, V)>, ColumnError> {
    let row = Cell::new(None);
    RowsSeed::<V> { row: &row, _v: PhantomData }.deserialize(d).map_err(|e| ColumnError {
        row: row.get(),
        entity: None,
        msg: e.to_string(),
    })
}

/// Rows that passed [`check_rows`], and the dead entities whose rows were dropped.
type CheckedRows<V> = (Vec<(Entity, V)>, Vec<Entity>);

/// Check decoded rows against the snapshot's allocator before anything touches a sparse array:
/// an index outside the allocator or a second row for one entity is an error; rows of entities
/// that are not alive (left in an orphan column while their mod was not loaded, then despawned)
/// are dropped and returned.
fn check_rows<V>(
    rows: Vec<(Entity, V)>,
    alloc: &Allocator,
    check: impl Fn(&V) -> Result<(), String>,
) -> Result<CheckedRows<V>, ColumnError> {
    let mut seen = if rows.is_empty() { Vec::new() } else { vec![false; alloc.len()] };
    let mut keep = Vec::with_capacity(rows.len());
    let mut dropped = Vec::new();
    for (i, (e, v)) in rows.into_iter().enumerate() {
        let idx = e.index as usize;
        if idx >= alloc.len() {
            return Err(ColumnError {
                row: Some(i),
                entity: Some(e),
                msg: format!(
                    "entity {e} is outside the snapshot's allocator ({} entity slots); rows can only belong to allocated entities",
                    alloc.len()
                ),
            });
        }
        if !alloc.is_alive(e) {
            dropped.push(e);
            continue;
        }
        if seen[idx] {
            return Err(ColumnError { row: Some(i), entity: Some(e), msg: format!("entity {e} has more than one row") });
        }
        seen[idx] = true;
        check(&v).map_err(|msg| ColumnError { row: Some(i), entity: Some(e), msg })?;
        keep.push((e, v));
    }
    Ok((keep, dropped))
}

/// Type-erased view of a store. Format-agnostic: any serde format (JSON, postcard, Lua via
/// mlua's serde support, RON...) works through erased_serde, so the registry needs no per-format code.
pub trait ErasedStore: Any {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn entities(&self) -> &[Entity];
    fn contains(&self, e: Entity) -> bool;
    fn remove(&mut self, e: Entity) -> bool;
    fn get_dyn(&self, e: Entity) -> Option<&dyn erased_serde::Serialize>;
    /// Insert or replace from any deserializer; checks the component's invariants.
    fn set_dyn(&mut self, e: Entity, d: &mut dyn erased_serde::Deserializer) -> Result<(), SetError>;
    fn column(&self) -> &dyn erased_serde::Serialize;
    /// Replace the whole store with a column decoded from a snapshot. Rows are checked against
    /// `alloc` (the snapshot's allocator) before anything is inserted; returns the entities whose
    /// rows were dropped because they are not alive.
    fn load_column(&mut self, d: &mut dyn erased_serde::Deserializer, alloc: &Allocator) -> Result<Vec<Entity>, ColumnError>;
}

impl<T: Component> ErasedStore for Store<T> {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn len(&self) -> usize {
        Store::len(self)
    }
    fn entities(&self) -> &[Entity] {
        Store::entities(self)
    }
    fn contains(&self, e: Entity) -> bool {
        Store::contains(self, e)
    }
    fn remove(&mut self, e: Entity) -> bool {
        Store::remove(self, e).is_some()
    }
    fn get_dyn(&self, e: Entity) -> Option<&dyn erased_serde::Serialize> {
        self.get(e).map(|v| v as &dyn erased_serde::Serialize)
    }
    fn set_dyn(&mut self, e: Entity, d: &mut dyn erased_serde::Deserializer) -> Result<(), SetError> {
        let v: T = erased_serde::deserialize(d).map_err(|err| SetError::Deserialize(err.to_string()))?;
        v.check_invariants().map_err(SetError::Invalid)?;
        self.insert(e, v);
        Ok(())
    }
    fn column(&self) -> &dyn erased_serde::Serialize {
        self
    }
    fn load_column(&mut self, d: &mut dyn erased_serde::Deserializer, alloc: &Allocator) -> Result<Vec<Entity>, ColumnError> {
        let (rows, dropped) = check_rows(read_rows::<T>(d)?, alloc, T::check_invariants)?;
        self.clear();
        for (e, v) in rows {
            self.insert(e, v);
        }
        Ok(dropped)
    }
}

/// Runtime-defined component (e.g. declared by a Lua mod): stores raw JSON values, validated
/// against a user-supplied JSON schema by the caller (not done in the spike).
#[derive(Default)]
pub struct DynStore(pub Store<serde_json::Value>);

impl ErasedStore for DynStore {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn len(&self) -> usize {
        self.0.len()
    }
    fn entities(&self) -> &[Entity] {
        self.0.entities()
    }
    fn contains(&self, e: Entity) -> bool {
        self.0.contains(e)
    }
    fn remove(&mut self, e: Entity) -> bool {
        self.0.remove(e).is_some()
    }
    fn get_dyn(&self, e: Entity) -> Option<&dyn erased_serde::Serialize> {
        self.0.get(e).map(|v| v as &dyn erased_serde::Serialize)
    }
    fn set_dyn(&mut self, e: Entity, d: &mut dyn erased_serde::Deserializer) -> Result<(), SetError> {
        let v: serde_json::Value = erased_serde::deserialize(d).map_err(|err| SetError::Deserialize(err.to_string()))?;
        self.0.insert(e, v);
        Ok(())
    }
    fn column(&self) -> &dyn erased_serde::Serialize {
        self
    }
    fn load_column(&mut self, d: &mut dyn erased_serde::Deserializer, alloc: &Allocator) -> Result<Vec<Entity>, ColumnError> {
        // postcard & co. cannot deserialize_any, so binary formats carry each value as a JSON string.
        let rows: Vec<(Entity, serde_json::Value)> = if d.erased_is_human_readable() {
            read_rows(d)?
        } else {
            read_rows::<String>(d)?
                .into_iter()
                .enumerate()
                .map(|(i, (e, s))| {
                    serde_json::from_str(&s).map(|v| (e, v)).map_err(|err| ColumnError {
                        row: Some(i),
                        entity: Some(e),
                        msg: format!("row is not JSON text: {err}"),
                    })
                })
                .collect::<Result<_, _>>()?
        };
        let (rows, dropped) = check_rows(rows, alloc, |_| Ok(()))?;
        self.0.clear();
        for (e, v) in rows {
            self.0.insert(e, v);
        }
        Ok(dropped)
    }
}

impl Serialize for DynStore {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            return self.0.serialize(s);
        }
        let mut seq = s.serialize_seq(Some(self.0.len()))?;
        for (e, v) in self.0.iter() {
            seq.serialize_element(&(e, v.to_string()))?;
        }
        seq.end()
    }
}
