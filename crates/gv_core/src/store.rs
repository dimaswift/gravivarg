use crate::{Entity, registry::Component};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{SeqAccess, Visitor},
    ser::SerializeSeq,
};
use std::{any::Any, fmt, marker::PhantomData};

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
        debug_assert!(self.sparse[i] == NONE, "stale component for reused index {e}");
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
    fn set_dyn(&mut self, e: Entity, d: &mut dyn erased_serde::Deserializer) -> Result<(), erased_serde::Error>;
    fn column(&self) -> &dyn erased_serde::Serialize;
    fn load_column(&mut self, d: &mut dyn erased_serde::Deserializer) -> Result<(), erased_serde::Error>;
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
    fn set_dyn(&mut self, e: Entity, d: &mut dyn erased_serde::Deserializer) -> Result<(), erased_serde::Error> {
        let v: T = erased_serde::deserialize(d)?;
        self.insert(e, v);
        Ok(())
    }
    fn column(&self) -> &dyn erased_serde::Serialize {
        self
    }
    fn load_column(&mut self, d: &mut dyn erased_serde::Deserializer) -> Result<(), erased_serde::Error> {
        *self = erased_serde::deserialize::<Store<T>>(d)?;
        Ok(())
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
    fn set_dyn(&mut self, e: Entity, d: &mut dyn erased_serde::Deserializer) -> Result<(), erased_serde::Error> {
        let v: serde_json::Value = erased_serde::deserialize(d)?;
        self.0.insert(e, v);
        Ok(())
    }
    fn column(&self) -> &dyn erased_serde::Serialize {
        self
    }
    fn load_column(&mut self, d: &mut dyn erased_serde::Deserializer) -> Result<(), erased_serde::Error> {
        // postcard & co. cannot deserialize_any, so binary formats carry each value as a JSON string.
        if d.erased_is_human_readable() {
            self.0 = erased_serde::deserialize(d)?;
        } else {
            let rows: Vec<(Entity, String)> = erased_serde::deserialize(d)?;
            self.0.clear();
            for (e, s) in rows {
                let v = serde_json::from_str(&s).map_err(serde::de::Error::custom)?;
                self.0.insert(e, v);
            }
        }
        Ok(())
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
