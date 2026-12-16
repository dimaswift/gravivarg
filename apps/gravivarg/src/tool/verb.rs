//! The verbs of a tool (docs/systems/tool.md, "Verbs"): what it does at its tip, as data. A
//! tool's verbs are stored as self-describing JSON (a JSON array in JSON images, its text in
//! binary ones), checked whenever they are written, so a verb added later changes no layout
//! fingerprint and refuses no save.
use gv_core::{Deserialize, JsonSchema, Serialize, Value};
use serde::{Deserializer, Serializer, de::Error as _, ser::Error as _};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// The most ticks of work a verb takes (ten seconds).
pub const MAX_TICKS: u32 = 600;
/// The longest name (a kind, a tag, an effect, a signal), bytes.
pub const MAX_NAME: usize = 64;
/// The most kinds a verb names, and the most verbs a tool has.
pub const MAX_LIST: usize = 16;
/// The most of one consumable a verb uses at once.
pub const MAX_USES: u32 = 99;

fn one() -> u32 {
    1
}

/// A name of the data (a part kind, a material tag, an effect, a signal): a lower-case letter,
/// then lower-case letters, digits, '_', '-' or '.', 64 bytes at most.
pub fn name_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_NAME
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.'))
}

/// A string for a message: what was sent, cut to a line.
pub fn clip(s: &str) -> String {
    if s.len() <= 80 { s.to_string() } else { format!("{}… ({} bytes)", s.chars().take(40).collect::<String>(), s.len()) }
}

pub(crate) fn check_name(what: &str, s: &str) -> Result<(), String> {
    if name_ok(s) {
        Ok(())
    } else {
        Err(format!(
            "{what} '{}' is not a name: a lower-case letter, then lower-case letters, digits, '_', '-' or '.' ({MAX_NAME} bytes at most)",
            clip(s)
        ))
    }
}

/// A kind as people read it: `weld_rod` → "weld rod".
pub fn spoken(kind: &str) -> String {
    kind.replace('_', " ")
}

/// Which two bodies a join holds together.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Targets {
    /// Two bodies side by side on the tool's layer, both within its reach of the tip (a weld).
    Touching,
    /// Two bodies stacked on the two layers behind the tool (or, with none there, in front of
    /// it), both under the tip (a screw, a bolt).
    Stacked,
}

/// What a join makes: a connector of `joint.make`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Makes {
    /// weld (touching), screw or bolt (stacked).
    pub kind: String,
    /// The force it breaks at, N (joint.make's `strength`). Left out with `stress`: it never breaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<f32>,
    /// Its limits, each stated (joint.make's `stress`), instead of `strength`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stress: Option<Value>,
}

/// What `unjoin` does with what the connector was made of.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Returns {
    /// Back into the tool (a screwdriver): what a join of a tool used (`tool.Spent`).
    Loaded,
    /// Nothing comes back (a cutter).
    #[default]
    Nothing,
}

/// `load`: take a consumable body at the tip (or at `at`) into the tool. One joined to anything
/// (welded into a frame, on a pin, in a hand) is not taken.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Load {
    /// The part kinds it takes, each one the tool `holds`.
    pub kinds: Vec<String>,
    /// Where it takes them, [x, y] m in the tool's frame, within 0.5 m of its origin (left out:
    /// the tip). A torch's jaw, where a rod is clamped, is not its tip, the far end of the rod.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[f32; 2]>,
    /// Ticks of work it takes (1..=600, default 1).
    #[serde(default = "one")]
    pub ticks: u32,
    /// An effect on the tool while it is worked (effect.list).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
}

/// `join`: use up loaded consumables to join the two bodies at the tip, through `joint.make`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Join {
    /// touching or stacked.
    pub targets: Targets,
    /// What one join uses up, by kind (each one the tool `holds`, 1..=99).
    #[serde(default)]
    pub uses: BTreeMap<String, u32>,
    /// The connector it makes.
    pub makes: Makes,
    /// Ticks of work it takes (1..=600, default 1).
    #[serde(default = "one")]
    pub ticks: u32,
    /// A tag both bodies' materials must have (body.materials), e.g. "weldable".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<String>,
    /// An effect on the tool while it is worked (effect.list), e.g. "arc".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
}

/// `unjoin`: take out (or cut) the connector at the tip.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Unjoin {
    /// The connector kinds it takes out: weld, screw, bolt, slide, spring.
    pub kinds: Vec<String>,
    /// Ticks of work it takes (1..=600, default 1).
    #[serde(default = "one")]
    pub ticks: u32,
    /// loaded: what a tool's join used comes back into the tool; nothing (default): it is gone.
    #[serde(default)]
    pub returns: Returns,
    /// An effect on the tool while it is worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
}

/// `spawn`: make a part of `kind` at the tip, on the tool's layer, turned as the tool.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Spawn {
    /// The part kind (build.catalog).
    pub kind: String,
    /// What one part uses up, by kind (each one the tool `holds`).
    #[serde(default)]
    pub uses: BTreeMap<String, u32>,
    /// Ticks of work it takes (1..=600, default 1).
    #[serde(default = "one")]
    pub ticks: u32,
    /// An effect on the tool while it is worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
}

/// `destroy`: remove a part of one of `kinds` at the tip.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Destroy {
    /// The part kinds it removes.
    pub kinds: Vec<String>,
    /// Ticks of work it takes (1..=600, default 1).
    #[serde(default = "one")]
    pub ticks: u32,
    /// An effect on the tool while it is worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
}

/// `signal`: hand the work to the tool's own script: `tool_work {name, tip, layer, targets,
/// loaded, holder, progress, ticks}` every tick of work, `tool_done` after `ticks`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Signal {
    /// A name the script reads in the data (`name`).
    pub name: String,
    /// Ticks of work it takes (1..=600, default 1).
    #[serde(default = "one")]
    pub ticks: u32,
    /// An effect on the tool while it is worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
}

/// One verb: `{"load": {...}}`, `{"join": {...}}`, `{"unjoin": {...}}`, `{"spawn": {...}}`,
/// `{"destroy": {...}}` or `{"signal": {...}}`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Verb {
    Load(Load),
    Join(Join),
    Unjoin(Unjoin),
    Spawn(Spawn),
    Destroy(Destroy),
    Signal(Signal),
}

/// Checks a join's `strength` / `stress` for a connector kind the way joint.make does: the
/// reason it would be refused.
pub type LimitsCheck = dyn Fn(&str, Option<f32>, Option<&Value>) -> Result<(), String>;

/// The connector kinds `unjoin` may name.
pub const UNJOIN_KINDS: [&str; 5] = ["weld", "screw", "bolt", "slide", "spring"];

impl Verb {
    /// Its name ("load", "join"...).
    pub fn name(&self) -> &'static str {
        match self {
            Verb::Load(_) => "load",
            Verb::Join(_) => "join",
            Verb::Unjoin(_) => "unjoin",
            Verb::Spawn(_) => "spawn",
            Verb::Destroy(_) => "destroy",
            Verb::Signal(_) => "signal",
        }
    }
    /// Ticks of work it takes.
    pub fn ticks(&self) -> u32 {
        match self {
            Verb::Load(v) => v.ticks,
            Verb::Join(v) => v.ticks,
            Verb::Unjoin(v) => v.ticks,
            Verb::Spawn(v) => v.ticks,
            Verb::Destroy(v) => v.ticks,
            Verb::Signal(v) => v.ticks,
        }
    }
    /// The effect on the tool while it is worked.
    pub fn effect(&self) -> Option<&str> {
        match self {
            Verb::Load(v) => v.effect.as_deref(),
            Verb::Join(v) => v.effect.as_deref(),
            Verb::Unjoin(v) => v.effect.as_deref(),
            Verb::Spawn(v) => v.effect.as_deref(),
            Verb::Destroy(v) => v.effect.as_deref(),
            Verb::Signal(v) => v.effect.as_deref(),
        }
    }
    /// Where it works in the tool's frame when not at the tip (a load's `at`).
    pub fn at(&self) -> Option<[f32; 2]> {
        match self {
            Verb::Load(v) => v.at,
            _ => None,
        }
    }
    /// What it uses up, by kind.
    pub fn uses(&self) -> Option<&BTreeMap<String, u32>> {
        match self {
            Verb::Join(v) => Some(&v.uses),
            Verb::Spawn(v) => Some(&v.uses),
            _ => None,
        }
    }

    /// The rules data cannot break, with what the tool `holds`: names, counts, ranges, and
    /// that what it loads or uses is something the tool holds. `limits` checks a join's
    /// strength or stress for its kind the way joint.make does.
    pub fn check(&self, holds: &BTreeMap<String, u32>, limits: &LimitsCheck) -> Result<(), String> {
        let n = self.name();
        let ticks = self.ticks();
        if !(1..=MAX_TICKS).contains(&ticks) {
            return Err(format!("{n}: ticks {ticks} must be 1..={MAX_TICKS} (60 a second)"));
        }
        if let Some(e) = self.effect() {
            check_name(&format!("{n}: effect"), e)?;
        }
        let list = |what: &str, kinds: &[String]| -> Result<(), String> {
            if kinds.is_empty() || kinds.len() > MAX_LIST {
                return Err(format!("{n}: {what} lists {} kinds: name 1..={MAX_LIST}", kinds.len()));
            }
            for (i, k) in kinds.iter().enumerate() {
                check_name(&format!("{n}: {what}"), k)?;
                if kinds[..i].contains(k) {
                    return Err(format!("{n}: {what} names '{k}' twice"));
                }
            }
            Ok(())
        };
        let held = |what: &str, kind: &str| -> Result<(), String> {
            if holds.contains_key(kind) {
                Ok(())
            } else {
                Err(format!(
                    "{n}: {what} '{kind}', which the tool does not hold: add it to holds ({})",
                    if holds.is_empty() { "it holds nothing".to_string() } else { holds.keys().cloned().collect::<Vec<_>>().join(", ") }
                ))
            }
        };
        let uses = |u: &BTreeMap<String, u32>| -> Result<(), String> {
            if u.len() > MAX_LIST {
                return Err(format!("{n}: uses names {} kinds, {MAX_LIST} at most", u.len()));
            }
            for (k, c) in u {
                check_name(&format!("{n}: uses"), k)?;
                held("uses", k)?;
                if !(1..=MAX_USES).contains(c) {
                    return Err(format!("{n}: uses {c} of '{k}': 1..={MAX_USES}"));
                }
            }
            Ok(())
        };
        match self {
            Verb::Load(v) => {
                list("kinds", &v.kinds)?;
                for k in &v.kinds {
                    held("loads", k)?;
                }
            }
            Verb::Join(v) => {
                uses(&v.uses)?;
                if let Some(t) = &v.needs {
                    check_name("join: needs", t)?;
                }
                let k = v.makes.kind.as_str();
                match (v.targets, k) {
                    (Targets::Touching, "weld") | (Targets::Stacked, "screw" | "bolt") => {}
                    (Targets::Touching, _) => {
                        return Err(format!("join: makes '{}' of touching bodies: touching bodies are welded (kind weld)", clip(k)));
                    }
                    (Targets::Stacked, _) => {
                        return Err(format!("join: makes '{}' of stacked bodies: stacked bodies are joined by a screw or a bolt", clip(k)));
                    }
                }
                limits(k, v.makes.strength, v.makes.stress.as_ref()).map_err(|why| format!("join: makes: {why}"))?;
            }
            Verb::Unjoin(v) => {
                list("kinds", &v.kinds)?;
                if let Some(k) = v.kinds.iter().find(|k| !UNJOIN_KINDS.contains(&k.as_str())) {
                    return Err(format!("unjoin: kinds names '{}': a connector kind of {}", clip(k), UNJOIN_KINDS.join(", ")));
                }
            }
            Verb::Spawn(v) => {
                check_name("spawn: kind", &v.kind)?;
                uses(&v.uses)?;
            }
            Verb::Destroy(v) => list("kinds", &v.kinds)?,
            Verb::Signal(v) => check_name("signal: name", &v.name)?,
        }
        Ok(())
    }
}

/// A tool's verbs, in order. JSON: an array of verbs; binary: the array's JSON text (so a verb
/// added later changes no layout). Every verb is read whole: an unknown verb or field is
/// refused with what there is.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Verbs(pub Vec<Verb>);

impl Serialize for Verbs {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            self.0.serialize(s)
        } else {
            s.serialize_str(&serde_json::to_string(&self.0).map_err(S::Error::custom)?)
        }
    }
}

impl<'de> Deserialize<'de> for Verbs {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let verbs: Vec<Verb> = if d.is_human_readable() {
            Vec::<Verb>::deserialize(d)?
        } else {
            let text = String::deserialize(d)?;
            if text.is_empty() { Vec::new() } else { serde_json::from_str(&text).map_err(D::Error::custom)? }
        };
        if verbs.len() > MAX_LIST {
            return Err(D::Error::custom(format!("{} verbs: a tool has {MAX_LIST} at most", verbs.len())));
        }
        Ok(Verbs(verbs))
    }
}

impl JsonSchema for Verbs {
    fn schema_name() -> Cow<'static, str> {
        "ToolVerbs".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "array",
            "maxItems": 16,
            "items": {"type": "object"},
            "description": "What the tool does, in order: each tick of work the first verb that applies runs. Each is one of {\"load\": {kinds, at?, ticks?, effect?}}, {\"join\": {targets: touching | stacked, uses, makes: {kind, strength? | stress?}, ticks?, needs?, effect?}}, {\"unjoin\": {kinds, ticks?, returns?: loaded | nothing, effect?}}, {\"spawn\": {kind, uses?, ticks?, effect?}}, {\"destroy\": {kinds, ticks?, effect?}}, {\"signal\": {name, ticks?, effect?}} (docs/systems/tool.md)."
        })
    }
}
