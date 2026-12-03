//! Serialized script state: the `script.Script` component and the `script.Settings` /
//! `script.Mods` resources. Everything a script remembers between hook calls lives here (rule 4:
//! no simulation state in Lua upvalues), so snapshots and replays stay exact.
use gv_core::{Component, JsonSchema, Resource};
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::Error as _};
use serde_json::{Map, Value};
use std::{borrow::Cow, collections::BTreeMap};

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
            Map::deserialize(d).map(Vars)
        } else {
            let m = BTreeMap::<String, Bin>::deserialize(d)?;
            Ok(Vars(m.into_iter().map(|(k, v)| (k, v.into_json())).collect()))
        }
    }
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

#[derive(Deserialize)]
#[serde(rename = "ScriptValue")]
enum Bin {
    Null,
    Bool(bool),
    U64(u64),
    I64(i64),
    F64(f64),
    Str(String),
    Arr(Vec<Bin>),
    Obj(BTreeMap<String, Bin>),
}
impl Bin {
    fn into_json(self) -> Value {
        match self {
            Bin::Null => Value::Null,
            Bin::Bool(b) => Value::Bool(b),
            Bin::U64(u) => Value::from(u),
            Bin::I64(i) => Value::from(i),
            Bin::F64(f) => serde_json::Number::from_f64(f).map_or(Value::Null, Value::Number),
            Bin::Str(t) => Value::String(t),
            Bin::Arr(a) => Value::Array(a.into_iter().map(Bin::into_json).collect()),
            Bin::Obj(m) => Value::Object(m.into_iter().map(|(k, v)| (k, v.into_json())).collect()),
        }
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

/// `script.Settings`: simulation-relevant scripting limits. Serialized because the budget decides
/// *where* a runaway script is killed, which changes results.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Interrupts (Luau safepoints: loop back-edges and calls) one hook call may use before it is
    /// killed. Deterministic: counts work, not time.
    pub hook_budget: u64,
    /// Max rounds of signal dispatch per tick (signals sent while dispatching start a new round).
    pub max_signal_rounds: u32,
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
