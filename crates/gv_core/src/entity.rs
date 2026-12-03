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
#[derive(Default, Clone, PartialEq, Debug, Serialize, Deserialize)]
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
    pub fn live_count(&self) -> usize {
        self.alive.len() - self.free.len()
    }
    /// Live entities in index order (deterministic).
    pub fn iter_alive(&self) -> impl Iterator<Item = Entity> + '_ {
        self.alive.iter().enumerate().filter(|(_, a)| **a).map(|(i, _)| Entity { index: i as u32, generation: self.generations[i] })
    }
}
