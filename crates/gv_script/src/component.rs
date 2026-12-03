//! Serialized script state: the `script.Script` component and the `script.Settings` /
//! `script.Mods` resources. Everything a script remembers between hook calls lives here (rule 4:
//! no simulation state in Lua upvalues), so snapshots and replays stay exact.
use gv_core::{Component, JsonSchema, Resource};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, DeserializeSeed, EnumAccess, Error as _, MapAccess, SeqAccess, VariantAccess, Visitor},
    ser::Error as _,
};
use serde_json::{Map, Value};
use std::{borrow::Cow, fmt};

/// Deepest nesting of `Vars` (the vars object itself is level 1), like Lua → JSON conversion.
/// Enforced when decoding snapshots and saves too: a crafted file with deeper nesting would
/// otherwise overflow the stack (an abort natively, a dead tab on the web).
pub const MAX_VARS_DEPTH: usize = 64;

/// Per-entity (or per-mod) script state: a JSON object. Lua sees it as `self.vars`.
///
/// Human-readable formats (JSON, Lua) see a plain object. Binary formats (postcard snapshots)
/// carry a tagged tree (postcard cannot `deserialize_any`) that keeps every number's exact bits
/// and kind (unsigned/signed/float), so binary snapshots round-trip bit for bit.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Vars(pub Map<String, Value>);

impl Serialize for Vars {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() { self.0.serialize(s) } else { BinMap(&self.0).serialize(s) }
    }
}
impl<'de> Deserialize<'de> for Vars {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            let m = Map::deserialize(d)?;
            let depth = depth_of(&m);
            if depth > MAX_VARS_DEPTH {
                return Err(D::Error::custom(too_deep(depth)));
            }
            Ok(Vars(m))
        } else {
            BinMapSeed { depth: 1 }.deserialize(d).map(Vars)
        }
    }
}

fn too_deep(depth: usize) -> String {
    format!("script vars nested {depth} levels deep; at most {MAX_VARS_DEPTH} levels are allowed (flatten the data, or use string keys)")
}

/// Nesting depth of an object (1 = flat), without recursion.
fn depth_of(m: &Map<String, Value>) -> usize {
    let mut max = 1;
    let mut stack: Vec<(&Value, usize)> = m.values().map(|v| (v, 2)).collect();
    while let Some((v, d)) = stack.pop() {
        match v {
            Value::Array(a) => {
                max = max.max(d);
                stack.extend(a.iter().map(|x| (x, d + 1)));
            }
            Value::Object(o) => {
                max = max.max(d);
                stack.extend(o.values().map(|x| (x, d + 1)));
            }
            _ => {}
        }
    }
    max
}

// Binary encoding of JSON values. Variant order is part of the snapshot format: append only.
const BIN: &str = "ScriptValue";
struct BinRef<'a>(&'a Value);
struct BinMap<'a>(&'a Map<String, Value>);
struct BinSeq<'a>(&'a [Value]);

impl Serialize for BinMap<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        // Sorted keys whatever serde_json's map flavour (preserve_order) is.
        let mut entries: Vec<(&String, &Value)> = self.0.iter().collect();
        entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
        s.collect_map(entries.into_iter().map(|(k, v)| (k, BinRef(v))))
    }
}
impl Serialize for BinSeq<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.0.iter().map(BinRef))
    }
}
impl Serialize for BinRef<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Null => s.serialize_unit_variant(BIN, 0, "Null"),
            Value::Bool(b) => s.serialize_newtype_variant(BIN, 1, "Bool", b),
            Value::Number(n) => match (n.as_u64(), n.as_i64(), n.as_f64()) {
                (Some(u), _, _) => s.serialize_newtype_variant(BIN, 2, "U64", &u),
                (None, Some(i), _) => s.serialize_newtype_variant(BIN, 3, "I64", &i),
                (None, None, Some(f)) => s.serialize_newtype_variant(BIN, 4, "F64", &f),
                _ => Err(S::Error::custom(format!("unsupported JSON number {n}"))),
            },
            Value::String(t) => s.serialize_newtype_variant(BIN, 5, "Str", t),
            Value::Array(a) => s.serialize_newtype_variant(BIN, 6, "Arr", &BinSeq(a)),
            Value::Object(m) => s.serialize_newtype_variant(BIN, 7, "Obj", &BinMap(m)),
        }
    }
}

// Decoding the tagged tree straight into JSON values, carrying the depth (a derived recursive
// enum would have no limit). Variants: 0 Null, 1 Bool, 2 U64, 3 I64, 4 F64, 5 Str, 6 Arr, 7 Obj.
const VARIANTS: &[&str] = &["Null", "Bool", "U64", "I64", "F64", "Str", "Arr", "Obj"];

/// One `ScriptValue` at `depth` (the level a container found here would have).
struct BinSeed {
    depth: usize,
}
/// A `ScriptValue` object or the vars map itself, at `depth`.
struct BinMapSeed {
    depth: usize,
}
struct BinSeqSeed {
    depth: usize,
}
/// Variant tag: postcard sends the index, self-describing formats the name.
struct Tag(u32);

impl<'de> Deserialize<'de> for Tag {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = Tag;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a ScriptValue variant")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Tag, E> {
                if v < VARIANTS.len() as u64 { Ok(Tag(v as u32)) } else { Err(E::invalid_value(de::Unexpected::Unsigned(v), &self)) }
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Tag, E> {
                VARIANTS.iter().position(|n| *n == v).map(|i| Tag(i as u32)).ok_or_else(|| E::unknown_variant(v, VARIANTS))
            }
        }
        d.deserialize_identifier(V)
    }
}

impl<'de> DeserializeSeed<'de> for BinSeed {
    type Value = Value;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        struct V {
            depth: usize,
        }
        impl<'de> Visitor<'de> for V {
            type Value = Value;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a ScriptValue")
            }
            fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<Value, A::Error> {
                let (Tag(tag), v) = data.variant::<Tag>()?;
                Ok(match tag {
                    0 => {
                        v.unit_variant()?;
                        Value::Null
                    }
                    1 => Value::Bool(v.newtype_variant()?),
                    2 => Value::from(v.newtype_variant::<u64>()?),
                    3 => Value::from(v.newtype_variant::<i64>()?),
                    4 => serde_json::Number::from_f64(v.newtype_variant()?).map_or(Value::Null, Value::Number),
                    5 => Value::String(v.newtype_variant()?),
                    6 | 7 if self.depth > MAX_VARS_DEPTH => return Err(A::Error::custom(too_deep(self.depth))),
                    6 => Value::Array(v.newtype_variant_seed(BinSeqSeed { depth: self.depth })?),
                    _ => Value::Object(v.newtype_variant_seed(BinMapSeed { depth: self.depth })?),
                })
            }
        }
        d.deserialize_enum(BIN, VARIANTS, V { depth: self.depth })
    }
}

impl<'de> DeserializeSeed<'de> for BinSeqSeed {
    type Value = Vec<Value>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Vec<Value>, D::Error> {
        struct V {
            depth: usize,
        }
        impl<'de> Visitor<'de> for V {
            type Value = Vec<Value>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a ScriptValue array")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<Value>, A::Error> {
                let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(4096));
                while let Some(x) = seq.next_element_seed(BinSeed { depth: self.depth + 1 })? {
                    out.push(x);
                }
                Ok(out)
            }
        }
        d.deserialize_seq(V { depth: self.depth })
    }
}

impl<'de> DeserializeSeed<'de> for BinMapSeed {
    type Value = Map<String, Value>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Map<String, Value>, D::Error> {
        struct V {
            depth: usize,
        }
        impl<'de> Visitor<'de> for V {
            type Value = Map<String, Value>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a ScriptValue map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Map<String, Value>, A::Error> {
                let mut out = Map::new();
                while let Some(k) = map.next_key::<String>()? {
                    let v = map.next_value_seed(BinSeed { depth: self.depth + 1 })?;
                    out.insert(k, v);
                }
                Ok(out)
            }
        }
        d.deserialize_map(V { depth: self.depth })
    }
}

impl JsonSchema for Vars {
    fn schema_name() -> Cow<'static, str> {
        "ScriptVars".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "object",
            "description": "Script state (JSON object). Lua reads/writes it as self.vars; written back after every hook. String keys only; arrays stay arrays.",
            "additionalProperties": true
        })
    }
}

fn yes() -> bool {
    true
}

/// `script.Script`: runs a Luau script on this entity.
///
/// Hooks (all optional) defined by the script, as globals or fields of a returned table:
/// `on_spawn(self)`, `on_tick(self, dt)`, `on_<signal>(self, data)`, `on_signal(self, name, data)`.
/// `self = {entity = "3v0", src = "...", vars = {...}}`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Script {
    /// Script asset path, e.g. "core:/scripts/spinner.lua" (loaded through gv_assets, Critical priority).
    pub src: String,
    /// Per-entity script state (JSON object). Exposed to Lua as `self.vars`; written back after each hook.
    #[serde(default)]
    pub vars: Vars,
    /// Hooks run only while true. The engine sets it to false when a hook errors or exceeds its budget.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Internal: `on_spawn` already ran for this entity. Set false to run `on_spawn` again.
    #[serde(default)]
    pub started: bool,
    /// Why the engine disabled this script (null while healthy). Cleared by hot reload / script.reload.
    #[serde(default)]
    pub error: Option<String>,
}
impl Component for Script {
    const NAME: &'static str = "script.Script";
}
impl Script {
    /// A fresh, enabled script with empty vars.
    pub fn new(src: impl Into<String>) -> Self {
        Script { src: src.into(), vars: Vars::default(), enabled: true, started: false, error: None }
    }
    /// Builder: initial vars (must be a JSON object; anything else becomes `{}`).
    pub fn with_vars(mut self, vars: Value) -> Self {
        self.vars = Vars(match vars {
            Value::Object(m) => m,
            _ => Map::new(),
        });
        self
    }
}

/// Largest accepted `script.Settings.hook_budget` (about 1-2 s of pure Lua natively).
pub const MAX_HOOK_BUDGET: u64 = 100_000_000;
/// Largest accepted `script.Settings.max_signal_rounds`.
pub const MAX_SIGNAL_ROUNDS: u32 = 64;

/// `script.Settings`: simulation-relevant scripting limits. Serialized because the budget decides
/// *where* a runaway script is killed, which changes results. Values are validated on every
/// write (world.set_resource, snapshots, saves); scripts cannot change them.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Interrupts (Luau safepoints: loop back-edges and calls) one hook call may use before it is
    /// killed, 1..=100000000. Deterministic: counts work, not time.
    #[serde(deserialize_with = "hook_budget")]
    #[schemars(range(min = 1, max = 100_000_000))]
    pub hook_budget: u64,
    /// Max rounds of signal dispatch per tick (signals sent while dispatching start a new round), 1..=64.
    #[serde(deserialize_with = "signal_rounds")]
    #[schemars(range(min = 1, max = 64))]
    pub max_signal_rounds: u32,
}

fn hook_budget<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let v = u64::deserialize(d)?;
    if (1..=MAX_HOOK_BUDGET).contains(&v) {
        Ok(v)
    } else {
        Err(D::Error::custom(format!(
            "hook_budget {v} is out of range 1..={MAX_HOOK_BUDGET} (0 would kill every hook, a huge value disables the runaway-script kill)"
        )))
    }
}
fn signal_rounds<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let v = u32::deserialize(d)?;
    if (1..=MAX_SIGNAL_ROUNDS).contains(&v) {
        Ok(v)
    } else {
        Err(D::Error::custom(format!("max_signal_rounds {v} is out of range 1..={MAX_SIGNAL_ROUNDS}")))
    }
}

impl Settings {
    /// `hook_budget` within its valid range (for values inserted from Rust without validation).
    pub fn budget(&self) -> u64 {
        self.hook_budget.clamp(1, MAX_HOOK_BUDGET)
    }
    /// `max_signal_rounds` within its valid range.
    pub fn rounds(&self) -> u32 {
        self.max_signal_rounds.clamp(1, MAX_SIGNAL_ROUNDS)
    }
}
impl Default for Settings {
    fn default() -> Self {
        Settings { hook_budget: crate::DEFAULT_HOOK_BUDGET, max_signal_rounds: 8 }
    }
}
impl Resource for Settings {
    const NAME: &'static str = "script.Settings";
}

/// One loaded mod main script (a package-wide script with no entity).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ModState {
    /// Package id; the script runs in this package's environment (its globals are visible to the
    /// package's entity scripts).
    pub package: String,
    /// Main script asset path, e.g. "core:/scripts/main.lua".
    pub src: String,
    /// Mod state, `self.vars` in Lua.
    #[serde(default)]
    pub vars: Vars,
    /// Hooks run only while true (set false on error).
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Internal: `on_load` already ran.
    #[serde(default)]
    pub loaded: bool,
    /// Why the engine disabled this mod (null while healthy).
    #[serde(default)]
    pub error: Option<String>,
}

/// `script.Mods`: mod main scripts in load order. Hooks: `on_load(self)`, `on_tick(self, dt)`,
/// `on_signal(self, entity, name, data)` (every signal), with `self = {package, src, vars}`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Mods {
    /// Loaded mods; ticked in this order, before entity scripts.
    pub mods: Vec<ModState>,
}
impl Resource for Mods {
    const NAME: &'static str = "script.Mods";
}
