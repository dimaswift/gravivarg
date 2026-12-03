use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use std::{borrow::Cow, fmt, str::FromStr};

/// Generational entity handle. Human-readable formats (JSON, Lua) see "12v3"; binary formats a u64.
#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Entity {
    pub index: u32,
    pub generation: u32,
}

impl Entity {
    pub fn to_bits(self) -> u64 {
        ((self.generation as u64) << 32) | self.index as u64
    }
    pub fn from_bits(b: u64) -> Self {
        Entity { index: b as u32, generation: (b >> 32) as u32 }
    }
}
impl fmt::Display for Entity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}v{}", self.index, self.generation)
    }
}
impl fmt::Debug for Entity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}
impl FromStr for Entity {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let (i, g) = s.split_once('v').ok_or_else(|| format!("bad entity '{s}', expected '<index>v<generation>' e.g. '3v0'"))?;
        Ok(Entity {
            index: i.parse().map_err(|e| format!("bad entity index in '{s}': {e}"))?,
            generation: g.parse().map_err(|e| format!("bad entity generation in '{s}': {e}"))?,
        })
    }
}
impl Serialize for Entity {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() { s.collect_str(self) } else { s.serialize_u64(self.to_bits()) }
    }
}
impl<'de> Deserialize<'de> for Entity {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            let s = String::deserialize(d)?;
            s.parse().map_err(D::Error::custom)
        } else {
            u64::deserialize(d).map(Entity::from_bits)
        }
    }
}
impl schemars::JsonSchema for Entity {
    fn schema_name() -> Cow<'static, str> {
        "Entity".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "pattern": "^[0-9]+v[0-9]+$",
            "description": "Entity handle '<index>v<generation>', e.g. '3v0'"
        })
    }
}

/// Generational index allocator. LIFO free list. Fully serialized so restored worlds hand out
/// exactly the same ids as the original run would have.
///
/// Invariants (checked by [`Allocator::validate`] whenever a snapshot is decoded): `generations`
/// and `alive` have the same length, and `free` lists every dead index exactly once.
#[derive(Default, Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allocator {
    generations: Vec<u32>,
    alive: Vec<bool>,
    free: Vec<u32>,
}

impl Allocator {
    pub fn alloc(&mut self) -> Entity {
        if let Some(index) = self.free.pop() {
            self.alive[index as usize] = true;
            Entity { index, generation: self.generations[index as usize] }
        } else {
            let index = self.generations.len() as u32;
            self.generations.push(0);
            self.alive.push(true);
            Entity { index, generation: 0 }
        }
    }
    pub fn is_alive(&self, e: Entity) -> bool {
        let i = e.index as usize;
        i < self.alive.len() && self.alive[i] && self.generations[i] == e.generation
    }
    /// The live entity with this index, whatever its generation.
    pub fn live_at(&self, index: u32) -> Option<Entity> {
        let i = index as usize;
        (*self.alive.get(i)?).then(|| Entity { index, generation: self.generations[i] })
    }
    pub fn free(&mut self, e: Entity) -> bool {
        if !self.is_alive(e) {
            return false;
        }
        let i = e.index as usize;
        self.alive[i] = false;
        self.generations[i] = self.generations[i].wrapping_add(1);
        self.free.push(e.index);
        true
    }
    /// Undo the most recent [`Allocator::alloc`] that returned `e`: the allocator returns to
    /// exactly its previous state (a fresh slot is popped; a reused one goes back on the free
    /// list with its generation unchanged). Returns false if `e` is not alive.
    pub fn unalloc(&mut self, e: Entity) -> bool {
        if !self.is_alive(e) {
            return false;
        }
        let i = e.index as usize;
        if e.generation == 0 && i + 1 == self.generations.len() {
            // Freshly pushed (a reused slot always has generation >= 1).
            self.generations.pop();
            self.alive.pop();
        } else {
            self.alive[i] = false;
            self.free.push(e.index);
        }
        true
    }
    pub fn live_count(&self) -> usize {
        self.alive.len().saturating_sub(self.free.len())
    }
    /// Number of index slots ever handed out (live + free). Every entity index is below it.
    pub fn len(&self) -> usize {
        self.generations.len()
    }
    pub fn is_empty(&self) -> bool {
        self.generations.is_empty()
    }
    /// The id the next [`Allocator::alloc`] returns.
    pub fn peek(&self) -> Entity {
        match self.free.last() {
            Some(&index) => Entity { index, generation: self.generations.get(index as usize).copied().unwrap_or(0) },
            None => Entity { index: self.generations.len() as u32, generation: 0 },
        }
    }
    /// Dead slots waiting for reuse.
    pub fn free_count(&self) -> usize {
        self.free.len()
    }
    /// Current generation of a slot (None past [`Allocator::len`]).
    pub fn generation(&self, index: u32) -> Option<u32> {
        self.generations.get(index as usize).copied()
    }
    /// Check the invariants an allocator decoded from a snapshot must hold (it decides every
    /// future entity id, so a corrupt one would alias live entities or panic later).
    pub fn validate(&self) -> Result<(), String> {
        let len = self.generations.len();
        if self.alive.len() != len {
            return Err(format!("alloc.generations has {len} entries but alloc.alive has {}; they must be equally long", self.alive.len()));
        }
        if len > u32::MAX as usize {
            return Err(format!("alloc has {len} entity slots; at most {} are possible", u32::MAX));
        }
        let mut listed = vec![false; len];
        for (k, &i) in self.free.iter().enumerate() {
            let iu = i as usize;
            if iu >= len {
                return Err(format!("alloc.free[{k}] = {i} is outside the {len} entity slots"));
            }
            if self.alive[iu] {
                return Err(format!("alloc.free[{k}] = {i} is a live entity (alloc.alive[{i}] = true)"));
            }
            if listed[iu] {
                return Err(format!("alloc.free lists index {i} twice"));
            }
            listed[iu] = true;
        }
        let dead = self.alive.iter().filter(|a| !**a).count();
        if dead != self.free.len() {
            return Err(format!(
                "alloc has {dead} dead entity slots but alloc.free lists {}; every dead index must be in alloc.free exactly once",
                self.free.len()
            ));
        }
        Ok(())
    }
    /// Live entities in index order (deterministic).
    pub fn iter_alive(&self) -> impl Iterator<Item = Entity> + '_ {
        self.alive.iter().enumerate().filter(|(_, a)| **a).map(|(i, _)| Entity { index: i as u32, generation: self.generations[i] })
    }
}
