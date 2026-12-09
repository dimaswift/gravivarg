//! Effects: what is heard (and, from stage 3, seen) when something happens
//! (docs/systems/effect.md).
//!
//! - An **effect** is a named recipe: a sound (one of a few variants) and particle recipes.
//!   The recipes are a runtime table read from `tables/effects.json` of the mounted packages,
//!   in package order (a later package adds and replaces). They are presentation: never in
//!   the state hash, and nothing that writes state reads them.
//! - [`emit`] makes a **burst**: an effect at a place, with a strength. Inside a tick it is a
//!   tick-local [`Burst`] event; between ticks it goes straight to the presentation pool.
//! - The **pool** ([`Pool`], a runtime resource) holds the bursts of the last ticks until a
//!   frame starts their sounds (merged, capped, the loudest first) and remembers the last 256
//!   for `effect.recent`. A restore empties it.
//! - Two systems make the workshop audible: `effect.impacts` turns the tick's
//!   `physics.Impact`s into the `impact` effects of the two materials, and `effect.destroyed`
//!   plays the effect a destroyed body is announced with.
//!
//! Nothing here writes simulation state: the systems read components, resources and tick-local
//! events and write the pool, counters and the mixer.
use crate::body::{self, Body, Materials};
use crate::catalog::Skipped;
use crate::hand::Hand;
use crate::results::{self, BurstOutcome, BurstRecord, EffectCounters, ImpactCounters};
use gv_assets::{AssetId, AssetPath, Assets};
use gv_audio::{AudioRuntime, Bus, PointPlay};
use gv_core::{ApiError, App, Deserialize, Entity, JsonSchema, Plugin, Serialize, Stage, Transform2D, World, json, spec};
use gv_physics::{BodyKind, DepthLayer, Impact, MassMode, MassProps, RigidBody};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

/// The effects table of a package: `<package>:/tables/effects.json`.
pub const TABLE_FILE: &str = "/tables/effects.json";
/// Most effects of a table.
pub const MAX_EFFECTS: usize = 1024;
/// Most bytes of an effect's name.
pub const MAX_NAME: usize = body::MAX_NAME;
/// Most variants of an effect's sound.
pub const MAX_VARIANTS: usize = 8;
/// Most particle recipes of an effect.
pub const MAX_PARTICLES: usize = 8;
/// Most bytes of a sound reference.
pub const MAX_REF: usize = 256;
/// Most bytes of an effect's `doc`.
pub const MAX_DOC: usize = 400;
/// Bursts kept per tick, the strongest first; as many wait between ticks at most.
pub const MAX_BURSTS_PER_TICK: usize = 64;
/// Sounds a frame starts, the loudest first.
pub const MAX_SOUNDS_PER_FRAME: usize = 12;
/// Bursts `effect.recent` remembers.
pub const RECENT: usize = 256;
/// A frame starts the sounds of the bursts of this many ticks back; older ones are not heard.
pub const HEARD_TICKS: u64 = 2;
/// A burst's position is within this of the origin on each axis (what a positioned play takes).
pub const MAX_POS: f32 = gv_audio::MAX_PLAY_POS;
/// PostTick: the tick's impacts become bursts, before `body.announce`.
pub const ORDER_IMPACTS: i32 = 880;
/// PostTick: the bodies announced this tick, after `body.announce` (890), before the scripts (900).
pub const ORDER_DESTROYED: i32 = 895;
/// PostTick: the tick's bursts go to the pool, after everything that emits, before the events
/// are cleared.
pub const ORDER_COLLECT: i32 = i32::MAX - 200;
/// Frame: sounds are started after the assets were polled (-1000), before `audio.update` (-900).
pub const ORDER_SOUNDS: i32 = -950;

/// The burst queue of a tick is cut back to the strongest [`MAX_BURSTS_PER_TICK`] when it
/// reaches this, so a tick that emits without end holds no more.
const QUEUE_COMPACT: usize = 256;
/// Pairs the chatter rule remembers at most.
const MAX_PAIRS: usize = 1024;
/// Effects that are counted by name at most.
const MAX_COUNTED: usize = 2 * MAX_EFFECTS;
/// The first index of the bursts emitted between ticks (the ones of a tick are ranked from 0).
const DIRECT_INDEX: u32 = 1 << 16;
/// The file of a recipe that `effect.define` made.
pub const API_FILE: &str = "api";

// ------------------------------------------------------------------------------------ validation

/// What a recipe may hold. Every rule is enforced when a value is read (the serde adapters):
/// a table file, `effect.define`.
mod check {
    use super::*;
    use serde::{Deserializer, de::Error as _};

    /// A string for a message: what was sent, cut to a line.
    pub(super) fn clip(s: &str) -> String {
        if s.len() <= 80 { s.to_string() } else { format!("{}… ({} bytes)", s.chars().take(40).collect::<String>(), s.len()) }
    }
    /// The name of an effect in a table.
    pub(super) fn name(s: &str) -> Result<(), String> {
        let ok = !s.is_empty()
            && s.len() <= MAX_NAME
            && s.as_bytes()[0].is_ascii_lowercase()
            && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.'));
        if ok {
            Ok(())
        } else {
            Err(format!(
                "'{}' is not an effect name: a lower-case letter, then lower-case letters, digits, '_', '-' or '.' ({MAX_NAME} at most)",
                clip(s)
            ))
        }
    }
    pub(super) fn range(what: &str, v: f32, lo: f32, hi: f32) -> Result<f32, String> {
        if v.is_finite() && (lo..=hi).contains(&v) { Ok(v) } else { Err(format!("{what} must be {lo}..={hi}, got {v:e}")) }
    }
    fn de_range<'de, D: Deserializer<'de>>(d: D, what: &str, lo: f32, hi: f32) -> Result<f32, D::Error> {
        range(what, f32::deserialize(d)?, lo, hi).map_err(D::Error::custom)
    }
    macro_rules! ranged {
        ($($f:ident: $what:literal, $lo:expr, $hi:expr;)*) => {
            $(pub fn $f<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
                de_range(d, $what, $lo, $hi)
            })*
        };
    }
    ranged! {
        de_volume: "volume", 0.0, 4.0;
        de_pitch: "pitch", 0.05, 8.0;
        de_jitter: "jitter", 0.0, 0.5;
        de_life: "life (seconds)", 0.01, 10.0;
        de_speed: "speed (m/s)", 0.0, 100.0;
        de_spread: "spread (radians)", 0.0, std::f32::consts::TAU;
        de_gravity: "gravity (times the world's)", -10.0, 10.0;
        de_drag: "drag (1/s)", 0.0, 100.0;
        de_stretch: "stretch", 0.0, 100.0;
        de_min_speed: "min_speed (m/s)", 0.0, 100.0;
        de_full_energy: "full_energy (joules)", 1.0e-9, 1.0e6;
        de_pitch_mass: "pitch_mass (kg)", 1.0e-6, 1.0e6;
        de_pitch_power: "pitch_power", 0.0, 2.0;
    }
    pub fn de_count<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        let n = u32::deserialize(d)?;
        if (1..=256).contains(&n) { Ok(n) } else { Err(D::Error::custom(format!("count must be 1..=256 particles, got {n}"))) }
    }
    pub fn de_refractory<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        let n = u32::deserialize(d)?;
        if n <= 600 { Ok(n) } else { Err(D::Error::custom(format!("refractory_ticks must be 0..=600, got {n}"))) }
    }
    pub fn de_size<'de, D: Deserializer<'de>>(d: D) -> Result<[f32; 2], D::Error> {
        let v = <[f32; 2]>::deserialize(d)?;
        for x in v {
            range("size (metres, [from, to])", x, 0.0, 1.0).map_err(D::Error::custom)?;
        }
        Ok(v)
    }
    pub fn de_color<'de, D: Deserializer<'de>>(d: D) -> Result<[[f32; 4]; 2], D::Error> {
        let v = <[[f32; 4]; 2]>::deserialize(d)?;
        for x in v.iter().flatten() {
            range("color ([from, to], each [r, g, b, a])", *x, 0.0, 16.0).map_err(D::Error::custom)?;
        }
        Ok(v)
    }
    pub fn de_doc<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        let s = String::deserialize(d)?;
        if s.len() <= MAX_DOC { Ok(s) } else { Err(D::Error::custom(format!("doc is {} bytes, {MAX_DOC} at most", s.len()))) }
    }
    pub fn de_name<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        let s = String::deserialize(d)?;
        name(&s).map_err(D::Error::custom)?;
        Ok(s)
    }
    pub fn de_particles<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<ParticleDef>, D::Error> {
        struct Few;
        impl<'de> serde::de::Visitor<'de> for Few {
            type Value = Vec<ParticleDef>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                write!(f, "a list of at most {MAX_PARTICLES} particle recipes")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(p) = seq.next_element::<ParticleDef>()? {
                    if out.len() == MAX_PARTICLES {
                        return Err(A::Error::custom(format!("more than {MAX_PARTICLES} particle recipes in one effect")));
                    }
                    out.push(p);
                }
                Ok(out)
            }
        }
        d.deserialize_seq(Few)
    }
    /// `ref`: one sound or a list of variants. The strings are checked as sounds afterwards
    /// ([`super::sound_key`]: that needs the mounted packages).
    pub fn de_refs<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
        struct Refs;
        fn one<E: serde::de::Error>(s: &str) -> Result<String, E> {
            if s.len() <= MAX_REF {
                Ok(s.to_string())
            } else {
                Err(E::custom(format!("a sound reference of {} bytes, {MAX_REF} at most", s.len())))
            }
        }
        impl<'de> serde::de::Visitor<'de> for Refs {
            type Value = Vec<String>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                write!(f, "a sound (\"synth:thud?freq=200\") or a list of 1 to {MAX_VARIANTS} of them")
            }
            fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Self::Value, E> {
                Ok(vec![one(s)?])
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(s) = seq.next_element::<String>()? {
                    if out.len() == MAX_VARIANTS {
                        return Err(A::Error::custom(format!("more than {MAX_VARIANTS} variants of one sound")));
                    }
                    out.push(one(&s)?);
                }
                if out.is_empty() {
                    return Err(A::Error::custom("ref is an empty list: state one sound at least, or leave `sound` out"));
                }
                Ok(out)
            }
        }
        d.deserialize_any(Refs)
    }
    /// The effects of a table file, each stated once (a JSON map keeps only the last of two
    /// equal keys without a word), and no more than a table holds.
    pub(super) fn stated_once<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, EffectDef>, D::Error> {
        struct Once;
        impl<'de> serde::de::Visitor<'de> for Once {
            type Value = BTreeMap<String, EffectDef>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("the effects by name")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    name(&key).map_err(A::Error::custom)?;
                    if out.contains_key(&key) {
                        return Err(A::Error::custom(format!(
                            "effect '{}' is stated twice in this file: state it once (a map keeps only the last one)",
                            clip(&key)
                        )));
                    }
                    if out.len() == MAX_EFFECTS {
                        return Err(A::Error::custom(format!("more than {MAX_EFFECTS} effects in one table")));
                    }
                    let def: EffectDef = map.next_value()?;
                    out.insert(key, def);
                }
                Ok(out)
            }
        }
        d.deserialize_map(Once)
    }
}

// ------------------------------------------------------------------------------------ recipes

fn one() -> f32 {
    1.0
}

/// The forms of `ref`, for the schema.
#[derive(JsonSchema)]
#[schemars(untagged)]
#[allow(dead_code)]
enum RefForms {
    /// One sound.
    One(String),
    /// 1 to 8 variants of it: a burst plays one of them.
    Variants(Vec<String>),
}

/// The sound of an effect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SoundDef {
    /// The sound: `synth:<kind>?k=v` (audio.synths) or an asset path (`core:/sfx/hit.ogg`), or
    /// a list of 1 to 8 variants of it, of which a burst plays one. Read back as the list of
    /// canonical keys.
    #[serde(rename = "ref", deserialize_with = "check::de_refs")]
    #[schemars(with = "RefForms")]
    pub refs: Vec<String>,
    /// Linear gain at strength 1, 0..4 (default 1): a burst plays at volume × its strength.
    #[serde(default = "one", deserialize_with = "check::de_volume")]
    pub volume: f32,
    /// Playback rate, 0.05..8 (default 1), times the pitch of the burst.
    #[serde(default = "one", deserialize_with = "check::de_pitch")]
    pub pitch: f32,
    /// How much the pitch varies from burst to burst, 0..0.5 (default 0): a factor of
    /// 1 ± jitter, the same for the same tick and place in the tick.
    #[serde(default, deserialize_with = "check::de_jitter")]
    pub jitter: f32,
    /// Mixer bus: sfx (default) | ui | music | master.
    #[serde(default)]
    pub bus: Bus,
}

/// How a particle is blended over what is behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Blend {
    /// Added: sparks, glow.
    Add,
    /// Over: dust, smoke, chips.
    #[default]
    Alpha,
}

/// What a particle looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    /// A streak along its velocity.
    Spark,
    /// A soft round cloud.
    Puff,
    /// A small disc.
    #[default]
    Dot,
}

/// One particle recipe of an effect: a burst of particles. Read, checked and counted in this
/// stage; drawn from stage 3 on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct ParticleDef {
    /// Particles at strength 1, 1..256 (a burst makes count × its strength, rounded up).
    #[serde(deserialize_with = "check::de_count")]
    pub count: u32,
    /// How long one lives, seconds, 0.01..10.
    #[serde(deserialize_with = "check::de_life")]
    pub life: f32,
    /// Its starting speed, m/s, 0..100.
    #[serde(deserialize_with = "check::de_speed")]
    pub speed: f32,
    /// The angle the directions are spread over around the burst's direction, radians, 0..2π
    /// (2π: every direction).
    #[serde(deserialize_with = "check::de_spread")]
    pub spread: f32,
    /// How much of the world's gravity pulls it, -10..10 (1: it falls like a part, 0: it
    /// floats, below 0: it rises).
    #[serde(deserialize_with = "check::de_gravity")]
    pub gravity: f32,
    /// How fast it loses speed, 1/s, 0..100.
    #[serde(deserialize_with = "check::de_drag")]
    pub drag: f32,
    /// Its size over its life, metres, [from, to], each 0..1.
    #[serde(deserialize_with = "check::de_size")]
    pub size: [f32; 2],
    /// Its colour over its life, [from, to], each linear [r, g, b, a] in 0..16 (above 1 glows
    /// when added).
    #[serde(deserialize_with = "check::de_color")]
    pub color: [[f32; 4]; 2],
    /// add | alpha.
    pub blend: Blend,
    /// spark | puff | dot.
    pub shape: Shape,
    /// How far a spark is drawn out along its velocity, 0..100 (seconds of travel × 100).
    #[serde(deserialize_with = "check::de_stretch")]
    pub stretch: f32,
}

impl Default for ParticleDef {
    fn default() -> Self {
        ParticleDef {
            count: 8,
            life: 0.4,
            speed: 0.5,
            spread: std::f32::consts::TAU,
            gravity: 1.0,
            drag: 0.0,
            size: [0.002, 0.0],
            color: [[1.0, 1.0, 1.0, 1.0], [1.0, 1.0, 1.0, 0.0]],
            blend: Blend::Alpha,
            shape: Shape::Dot,
            stretch: 0.0,
        }
    }
}

/// An effect: a sound and particle recipes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EffectDef {
    /// What it is, for people (400 bytes at most).
    #[serde(default, deserialize_with = "check::de_doc")]
    pub doc: String,
    /// Its sound (none: silent).
    #[serde(default)]
    pub sound: Option<SoundDef>,
    /// Its particle recipes, 8 at most.
    #[serde(default, deserialize_with = "check::de_particles")]
    pub particles: Vec<ParticleDef>,
}

/// How a hit becomes a burst (`impact` of a table file; the systems section of
/// docs/systems/effect.md has the rule and what was measured).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct ImpactSettings {
    /// A hit slower than this makes nothing, m/s (0..100): the speed is the impulse of the hit
    /// over the reduced mass of the two.
    #[serde(deserialize_with = "check::de_min_speed")]
    pub min_speed: f32,
    /// The energy of a hit at strength 1, joules (1e-9..1e6): strength = sqrt(energy / this),
    /// at most 1.
    #[serde(deserialize_with = "check::de_full_energy")]
    pub full_energy: f32,
    /// The mass that sounds at pitch 1, kg (1e-6..1e6).
    #[serde(deserialize_with = "check::de_pitch_mass")]
    pub pitch_mass: f32,
    /// pitch = (pitch_mass / mass) ^ this, kept within 0.5..2 (0..2; 0: mass does not matter).
    #[serde(deserialize_with = "check::de_pitch_power")]
    pub pitch_power: f32,
    /// A pair that made a burst fewer ticks ago than this makes another only when it hits at
    /// least twice as strong (0..600).
    #[serde(deserialize_with = "check::de_refractory")]
    pub refractory_ticks: u32,
}

impl Default for ImpactSettings {
    fn default() -> Self {
        ImpactSettings { min_speed: 0.1, full_energy: 0.006, pitch_mass: 0.01, pitch_power: 0.3, refractory_ticks: 6 }
    }
}

/// A recipe of the table and where it is from.
#[derive(Clone, Debug, PartialEq)]
pub struct Recipe {
    pub def: EffectDef,
    /// The file it was read from, or [`API_FILE`].
    pub file: String,
    /// The package of that file ("": none).
    pub package: String,
}

/// The effects table: runtime data, not state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    pub effects: BTreeMap<String, Arc<Recipe>>,
    pub impact: ImpactSettings,
}

/// A `tables/effects.json`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TableFile {
    /// For people.
    #[serde(default)]
    #[allow(dead_code)]
    doc: Option<String>,
    /// How a hit becomes a burst, from this package on (what it leaves out is the default).
    #[serde(default)]
    impact: Option<ImpactSettings>,
    /// Effects this package adds or replaces, each stated once.
    #[serde(default, deserialize_with = "check::stated_once")]
    effects: BTreeMap<String, EffectDef>,
}

/// The canonical key of a sound a recipe names, or why it is not one: a `synth:` spec with
/// its parameters in range, or a file a mounted package has.
fn sound_key(assets: Option<&Assets>, s: &str) -> Result<String, String> {
    let t = s.trim();
    if t.len() > MAX_REF {
        return Err(format!("a sound reference of {} bytes, {MAX_REF} at most", t.len()));
    }
    if t.starts_with("synth:") {
        return AudioRuntime::key_of(t).map_err(|e| match e.data.get("hint").and_then(gv_core::Value::as_str) {
            Some(hint) => format!("sound '{}': {} ({hint})", check::clip(t), e.message),
            None => format!("sound '{}': {}", check::clip(t), e.message),
        });
    }
    if t.contains(":/") || t.starts_with('/') {
        let path = AssetPath::parse(t).map_err(|e| format!("sound '{}': {e}", check::clip(t)))?;
        let Some(assets) = assets else { return Err(format!("sound '{}': no packages are mounted", check::clip(t))) };
        assets.vfs().resolve(&path).map_err(|e| format!("sound '{}': {}", check::clip(t), e.message))?;
        return Ok(path.to_string());
    }
    Err(format!(
        "'{}' is not a sound: synth:<kind>?k=v (audio.synths lists the kinds) or the path of a .wav, .ogg or .qoa file of a package (core:/sfx/hit.ogg)",
        check::clip(t)
    ))
}

/// `def` with its sounds as canonical keys, or why one of them is not a sound.
fn canonical(mut def: EffectDef, assets: Option<&Assets>) -> Result<EffectDef, String> {
    if let Some(sound) = def.sound.as_mut() {
        for r in sound.refs.iter_mut() {
            *r = sound_key(assets, r)?;
        }
    }
    Ok(def)
}

// ------------------------------------------------------------------------------------ the table

/// The table as it was last read, and what it was read from.
pub(crate) struct Registry {
    table: Arc<Table>,
    /// It was read from the mounted packages at least once.
    built: bool,
    /// `Assets::mount_generation` of `table`.
    mounted: Option<u64>,
    /// The table files with their `Assets::generation` then (one read again makes it stale).
    sources: Vec<(AssetId, u64)>,
    /// Table files that were left out, with why.
    skipped: Vec<Skipped>,
}

impl Default for Registry {
    fn default() -> Self {
        Registry { table: Arc::new(Table::default()), built: false, mounted: None, sources: Vec::new(), skipped: Vec::new() }
    }
}

/// The effects table as the packages (and `effect.define`) gave it last.
pub fn table(world: &World) -> Arc<Table> {
    world.runtime::<Registry>().map_or_else(|| Arc::new(Table::default()), |r| r.table.clone())
}

fn up_to_date(reg: &Registry, assets: &Assets) -> bool {
    assets.is_mounted()
        && reg.built
        && reg.mounted == Some(assets.mount_generation())
        && reg.sources.iter().all(|(id, generation)| assets.generation(*id) == *generation)
}

/// Is the table not the one the mounted packages give (they are still loading, were mounted
/// again, or a table file was read again)? Reads only: the "effect" loading gate.
pub(crate) fn stale(app: &App) -> bool {
    let Some(reg) = app.world.runtime::<Registry>() else { return false };
    if body::in_tick(app) {
        return !reg.built;
    }
    let Some(assets) = app.world.runtime::<Assets>() else { return false };
    !up_to_date(&reg, &assets)
}

/// Why a table file of a bundle is not read (`effect.list` lists the file with it).
pub const BUNDLE_TABLE_REASON: &str =
    "a bundle adds no effects (docs/systems/bundles.md): what things sound like is a package's to say; use effect.define";

/// The table files of the mounted packages as (package, file), in package order, and those of
/// imported bundles, which add none, like materials and kinds.
fn table_files(assets: &Assets) -> (Vec<(String, String)>, Vec<Skipped>) {
    let (mut files, mut left_out) = (Vec::new(), Vec::new());
    for m in assets.vfs().mounts.iter().filter(|m| m.files.contains_key(TABLE_FILE)) {
        let file = format!("{}:{TABLE_FILE}", m.id);
        if m.is_bundle() {
            left_out.push(Skipped { file, reason: BUNDLE_TABLE_REASON.into() });
        } else {
            files.push((m.id.to_string(), file));
        }
    }
    (files, left_out)
}

/// `table` with the effects of one file on top, or why the file is left out.
fn merged(table: &Table, package: &str, file: &str, bytes: &[u8], assets: Option<&Assets>) -> Result<Table, String> {
    let read: TableFile = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let mut next = table.clone();
    for (name, def) in read.effects {
        let def = canonical(def, assets).map_err(|why| format!("effect '{name}': {why}"))?;
        next.effects.insert(name, Arc::new(Recipe { def, file: file.to_string(), package: package.to_string() }));
    }
    if next.effects.len() > MAX_EFFECTS {
        return Err(format!("{} effects with the packages below it, {MAX_EFFECTS} at most", next.effects.len()));
    }
    if let Some(impact) = read.impact {
        next.impact = impact;
    }
    Ok(next)
}

/// Bring the table up to date with the mounted packages. True when it is the one they give;
/// false while packages are mounting or a table file is loading. Never reads inside a tick:
/// there the table is the one the tick started with. What `effect.define` added is gone when
/// the table is read again.
pub(crate) fn refresh(app: &App) -> bool {
    let (mounted, (files, mut skipped), warned) = {
        let Some(mut reg) = app.world.runtime_mut::<Registry>() else { return true };
        if body::in_tick(app) {
            return reg.built;
        }
        let Some(assets) = app.world.runtime::<Assets>() else {
            // No packages at all: no effects.
            reg.built = true;
            return true;
        };
        if up_to_date(&reg, &assets) {
            return true;
        }
        if !assets.is_mounted() {
            return false;
        }
        (assets.mount_generation(), table_files(&assets), reg.skipped.clone())
    };
    let (mut table, mut used) = (Table::default(), 0);
    for (package, path) in &files {
        let next = match body::read(app, path) {
            Ok(Some(bytes)) => merged(&table, package, path, &bytes, app.world.runtime::<Assets>().as_deref()),
            Ok(None) => return false,
            Err(why) => Err(why),
        };
        match next {
            Ok(next) => {
                table = next;
                used += 1;
            }
            Err(reason) => skipped.push(Skipped { file: path.clone(), reason }),
        }
    }
    let generations: Vec<(AssetId, u64)> = {
        let Some(assets) = app.world.runtime::<Assets>() else { return false };
        if !assets.is_mounted() || assets.mount_generation() != mounted {
            return false;
        }
        let mut ids = BTreeSet::new();
        for (_, path) in &files {
            let Ok(p) = AssetPath::parse(path) else { continue };
            ids.insert(p.id());
            if let Ok(r) = assets.vfs().resolve(&p) {
                ids.insert(r.canonical.id());
            }
        }
        ids.into_iter().map(|id| (id, assets.generation(id))).collect()
    };
    for s in skipped.iter().filter(|s| !warned.contains(s)) {
        log::warn!(target: "effect", "effects table {} left out: {}", s.file, s.reason);
    }
    log::info!(target: "effect", "effects table: {} effect(s) from {used} file(s)", table.effects.len());
    let Some(mut reg) = app.world.runtime_mut::<Registry>() else { return true };
    reg.table = Arc::new(table);
    reg.sources = generations;
    reg.skipped = skipped;
    reg.built = true;
    reg.mounted = Some(mounted);
    true
}

// ------------------------------------------------------------------------------------ bursts

/// What emitted a burst.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// `effect.emit`: an agent, a script.
    Api,
    /// A hit: the entity that sounds and the one it hit.
    Impact { entity: Entity, other: Entity },
    /// A body that was destroyed.
    Destroyed(Entity),
    /// Game code, by a short name ("weld", "break"), and the entity it is about.
    Game(&'static str, Option<Entity>),
}

impl Source {
    fn parts(self) -> (&'static str, Option<Entity>, Option<Entity>) {
        match self {
            Source::Api => ("api", None, None),
            Source::Impact { entity, other } => ("impact", Some(entity), Some(other)),
            Source::Destroyed(e) => ("destroyed", Some(e), None),
            Source::Game(name, e) => (name, e, None),
        }
    }
}

/// What [`emit`] takes.
#[derive(Clone, Copy, Debug)]
pub struct Emit<'a> {
    /// The effect, by name. One the table does not have plays nothing.
    pub effect: &'a str,
    /// Where, world [x, y] m.
    pub pos: [f32; 2],
    /// Its depth layer.
    pub layer: i32,
    /// How strong, 0..1 (kept within).
    pub strength: f32,
    /// Its direction ([0, 0]: none); kept as a unit vector.
    pub dir: [f32; 2],
    /// Pitch factor (kept within 0.05..8).
    pub pitch: f32,
    pub source: Source,
}

/// An effect at a place: the tick-local event [`emit`] queues inside a tick
/// (`app.events::<Burst>()`), moved to the pool by `effect.collect` at the end of PostTick.
#[derive(Clone, Debug, PartialEq)]
pub struct Burst {
    pub effect: String,
    pub pos: [f32; 2],
    pub layer: i32,
    pub strength: f32,
    pub dir: [f32; 2],
    pub pitch: f32,
    pub source: Source,
}

/// A burst that waits for a frame.
struct Waiting {
    seq: u64,
    tick: u64,
    /// Its place among the bursts of its tick, the strongest first; from [`DIRECT_INDEX`] on
    /// for the ones emitted between ticks.
    index: u32,
    direct: bool,
    burst: Burst,
}

/// The presentation pool: the bursts whose sound a frame has yet to start, the last
/// [`RECENT`] bursts, the counters, and the pairs the chatter rule remembers. A runtime
/// resource: never serialized, never hashed; a restore empties it (the counters stay).
#[derive(Default)]
pub(crate) struct Pool {
    waiting: Vec<Waiting>,
    recent: VecDeque<BurstRecord>,
    /// The number of the last burst kept (they are numbered from 1).
    seq: u64,
    /// The tick of the last collect, to notice a world that went back.
    last_tick: u64,
    /// Bursts emitted between ticks since the pool was emptied.
    direct: u32,
    total: EffectCounters,
    refused: u64,
    by_effect: BTreeMap<String, EffectCounters>,
    impacts: ImpactCounters,
    /// Pairs that made a burst, with its tick and strength.
    pairs: BTreeMap<(Entity, Entity), (u64, f32)>,
}

/// What a frame decided about a burst.
struct Decision {
    outcome: BurstOutcome,
    sound: Option<String>,
    volume: Option<f32>,
    pitch: Option<f32>,
    gain: Option<f32>,
    voice: Option<u32>,
    particles: u64,
}

impl Decision {
    fn of(outcome: BurstOutcome) -> Self {
        Decision { outcome, sound: None, volume: None, pitch: None, gain: None, voice: None, particles: 0 }
    }
}

impl Pool {
    fn count(&mut self, effect: &str, f: impl Fn(&mut EffectCounters)) {
        f(&mut self.total);
        if let Some(c) = self.by_effect.get_mut(effect) {
            f(c);
        }
    }

    /// An emitted burst is counted; an effect of the table is counted by name from here on.
    fn count_emitted(&mut self, effect: &str, known: bool) {
        if known && self.by_effect.len() < MAX_COUNTED && !self.by_effect.contains_key(effect) {
            self.by_effect.insert(effect.to_string(), EffectCounters::default());
        }
        self.count(effect, |c| c.emitted += 1);
    }

    fn record_mut(&mut self, seq: u64) -> Option<&mut BurstRecord> {
        let first = self.recent.front()?.seq;
        self.recent.get_mut(usize::try_from(seq.checked_sub(first)?).ok()?)
    }

    /// Keep a burst: it gets its number, a record and a place in the queue for the next frame.
    fn keep(&mut self, tick: u64, index: u32, direct: bool, burst: Burst, known: bool) {
        self.seq += 1;
        let seq = self.seq;
        let (source, entity, other) = burst.source.parts();
        self.recent.push_back(BurstRecord {
            seq,
            tick,
            effect: burst.effect.clone(),
            pos: burst.pos,
            layer: burst.layer,
            strength: burst.strength,
            pitch: burst.pitch,
            dir: burst.dir,
            source: source.to_string(),
            entity,
            other,
            known,
            outcome: BurstOutcome::Pending,
            sound: None,
            volume: None,
            played_pitch: None,
            gain: None,
            voice: None,
        });
        while self.recent.len() > RECENT {
            self.recent.pop_front();
        }
        self.waiting.push(Waiting { seq, tick, index, direct, burst });
    }

    /// A burst is decided: its record says so and it is counted, once.
    fn settle(&mut self, seq: u64, effect: &str, d: Decision) {
        self.count(effect, |c| {
            c.particles += d.particles;
            match d.outcome {
                BurstOutcome::Pending => {}
                BurstOutcome::Played => c.played += 1,
                BurstOutcome::Loading => c.loading += 1,
                BurstOutcome::Merged => c.merged += 1,
                BurstOutcome::Capped => c.capped += 1,
                BurstOutcome::TooOld => c.too_old += 1,
                BurstOutcome::NoAudio => c.no_audio += 1,
                BurstOutcome::Inaudible => c.inaudible += 1,
                BurstOutcome::Silent => c.silent += 1,
                BurstOutcome::Unknown => c.unknown += 1,
                BurstOutcome::Failed => c.failed += 1,
                BurstOutcome::Dropped => c.dropped += 1,
            }
        });
        if let Some(r) = self.record_mut(seq) {
            r.outcome = d.outcome;
            r.sound = d.sound;
            r.volume = d.volume;
            r.played_pitch = d.pitch;
            r.gain = d.gain;
            r.voice = d.voice;
        }
    }

    /// A burst emitted between ticks: it waits with at most [`MAX_BURSTS_PER_TICK`] of its
    /// kind, and the weakest of them gives way to a stronger one.
    fn keep_direct(&mut self, tick: u64, burst: Burst, known: bool) {
        let weakest = self
            .waiting
            .iter()
            .enumerate()
            .filter(|(_, w)| w.direct)
            .min_by(|(_, a), (_, b)| a.burst.strength.total_cmp(&b.burst.strength).then(b.seq.cmp(&a.seq)))
            .map(|(i, w)| (i, w.burst.strength));
        let waiting = self.waiting.iter().filter(|w| w.direct).count();
        if waiting >= MAX_BURSTS_PER_TICK {
            match weakest {
                Some((i, strength)) if burst.strength > strength => {
                    let gone = self.waiting.remove(i);
                    self.settle(gone.seq, &gone.burst.effect, Decision::of(BurstOutcome::Dropped));
                }
                _ => {
                    self.count(&burst.effect, |c| c.dropped += 1);
                    return;
                }
            }
        }
        let index = DIRECT_INDEX.wrapping_add(self.direct);
        self.direct = self.direct.wrapping_add(1);
        self.keep(tick, index, true, burst, known);
    }

    /// The world is at `tick`: one that went back without a restore starts over.
    fn at(&mut self, tick: u64) {
        if tick < self.last_tick {
            self.forget();
        }
        self.last_tick = tick;
    }

    /// Is a burst of `tick` too old for a frame that finds the world at `frame`?
    fn too_old(tick: u64, frame: u64) -> bool {
        tick.saturating_add(HEARD_TICKS) < frame
    }

    /// What no frame can hear any more is decided: the next frame finds the world at `frame`
    /// or later. This is what keeps the queue short through a fast-forward without frames.
    fn expire(&mut self, frame: u64) {
        if !self.waiting.iter().any(|w| Self::too_old(w.tick, frame)) {
            return;
        }
        let (old, young): (Vec<Waiting>, Vec<Waiting>) =
            std::mem::take(&mut self.waiting).into_iter().partition(|w| Self::too_old(w.tick, frame));
        self.waiting = young;
        for w in old {
            self.settle(w.seq, &w.burst.effect, Decision::of(BurstOutcome::TooOld));
        }
    }

    /// The world was restored or replaced: nothing of the one before is heard or remembered.
    /// The counters and the numbering go on.
    fn forget(&mut self) {
        self.waiting.clear();
        self.recent.clear();
        self.pairs.clear();
        self.direct = 0;
        self.last_tick = 0;
    }
}

/// Empty the pool (a world restored or replaced: `Stage::PostRestore`, `project.new`).
pub(crate) fn forget(app: &App) {
    if let Some(mut pool) = app.world.runtime_mut::<Pool>() {
        pool.forget();
    }
}

fn unit(dir: [f32; 2]) -> [f32; 2] {
    let len2 = dir[0] * dir[0] + dir[1] * dir[1];
    if !(len2.is_finite() && len2 > 0.0) {
        return [0.0, 0.0];
    }
    let len = len2.sqrt();
    [dir[0] / len, dir[1] / len]
}

/// The strongest [`MAX_BURSTS_PER_TICK`] of a tick's queue stay, ties in the order they were
/// emitted; the rest is returned.
fn strongest(queue: &mut Vec<Burst>) -> Vec<Burst> {
    queue.sort_by(|a, b| b.strength.total_cmp(&a.strength));
    if queue.len() > MAX_BURSTS_PER_TICK { queue.split_off(MAX_BURSTS_PER_TICK) } else { Vec::new() }
}

/// Emit an effect. Inside a tick it becomes a tick-local [`Burst`] (the strongest
/// [`MAX_BURSTS_PER_TICK`] of a tick are kept); between ticks it goes straight to the pool,
/// so nothing is queued that a snapshot would miss. It writes no simulation state, and what it
/// returns does not depend on the effects table: a name the table does not have is ordinary
/// input (counted, plays nothing). False: refused and counted (a position, strength or pitch
/// that is no number, a position beyond [`MAX_POS`], a name that is empty or longer than
/// [`MAX_NAME`]); nothing that is not finite is ever stored.
pub fn emit(app: &App, e: Emit) -> bool {
    let known = table(&app.world).effects.contains_key(e.effect);
    let Some(mut pool) = app.world.runtime_mut::<Pool>() else { return false };
    let fine = !e.effect.is_empty()
        && e.effect.len() <= MAX_NAME
        && e.pos.iter().all(|x| x.is_finite() && x.abs() <= MAX_POS)
        && e.strength.is_finite()
        && e.pitch.is_finite();
    if !fine {
        pool.refused += 1;
        return false;
    }
    let burst = Burst {
        effect: e.effect.to_string(),
        pos: e.pos,
        layer: e.layer,
        strength: e.strength.clamp(0.0, 1.0),
        dir: unit(e.dir),
        pitch: e.pitch.clamp(0.05, 8.0),
        source: e.source,
    };
    pool.count_emitted(&burst.effect, known);
    if body::in_tick(app) {
        let cut = {
            let mut queue = app.events_mut::<Burst>();
            queue.0.push(burst);
            if queue.0.len() >= QUEUE_COMPACT { strongest(&mut queue.0) } else { Vec::new() }
        };
        for b in cut {
            pool.count(&b.effect, |c| c.dropped += 1);
        }
    } else {
        // Between ticks the world is at the tick that runs next: a frame now finds it there.
        let tick = app.world.tick;
        pool.at(tick);
        pool.expire(tick);
        pool.keep_direct(tick, burst, known);
    }
    true
}

/// PostTick, last: the tick's bursts go to the pool, the strongest first.
fn collect(app: &mut App) {
    let tick = app.world.tick;
    let mut bursts: Vec<Burst> = {
        let mut queue = app.events_mut::<Burst>();
        if queue.0.is_empty() { Vec::new() } else { queue.0.drain(..).collect() }
    };
    let Some(mut pool) = app.world.runtime_mut::<Pool>() else { return };
    // The frame after this tick finds the world one tick on.
    pool.at(tick);
    pool.expire(tick + 1);
    if bursts.is_empty() {
        return;
    }
    for b in strongest(&mut bursts) {
        pool.count(&b.effect, |c| c.dropped += 1);
    }
    let table = table(&app.world);
    for (i, b) in bursts.into_iter().enumerate() {
        let known = table.effects.contains_key(&b.effect);
        pool.keep(tick, i as u32, false, b, known);
    }
}

/// 64 well-mixed bits of a burst's tick and place in it: what its variant and its jitter are
/// drawn from, the same in every run and on every platform (integer arithmetic only; never
/// `core.Rng`, which is simulation state).
fn mix(tick: u64, index: u32) -> u64 {
    let mut z = tick.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(index).wrapping_add(0x632B_E59B_D9B4_E019);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Whether sounds can be started: on | suspended | absent.
fn audio_state(world: &World) -> &'static str {
    match world.runtime::<AudioRuntime>() {
        None => "absent",
        Some(rt) if rt.output().suspended => "suspended",
        Some(_) => "on",
    }
}

/// A sound a frame may start.
struct Candidate {
    /// Its place in the frame's list of waiting bursts.
    at: usize,
    key: String,
    bus: Bus,
    volume: f32,
    pitch: f32,
    gain: f32,
    particles: u64,
}

/// Frame: the sounds of the waiting bursts are started. Only bursts of the last
/// [`HEARD_TICKS`] ticks are heard; the bursts of one effect, and bursts that chose the same
/// sound on the same bus, are one sound, the loudest of them; the loudest
/// [`MAX_SOUNDS_PER_FRAME`] are started. Each is a
/// point play of gv_audio at volume = recipe volume × strength and pitch = recipe pitch ×
/// burst pitch × jitter. Without audio, or with its output suspended, everything is counted
/// and nothing is started.
fn sounds(app: &mut App) {
    let waiting = {
        let Some(mut pool) = app.world.runtime_mut::<Pool>() else { return };
        if pool.waiting.is_empty() {
            return;
        }
        std::mem::take(&mut pool.waiting)
    };
    let now = app.world.tick;
    let table = table(&app.world);
    let audible = audio_state(&app.world) == "on";
    let ears = gv_audio::ears(&app.world);
    let mut decided: Vec<Option<Decision>> = Vec::with_capacity(waiting.len());
    let mut candidates: Vec<Candidate> = Vec::new();
    for (at, w) in waiting.iter().enumerate() {
        let b = &w.burst;
        // None: its sound may be started (it is a candidate).
        let outcome: Option<Decision> = 'decide: {
            if Pool::too_old(w.tick, now) {
                break 'decide Some(Decision::of(BurstOutcome::TooOld));
            }
            let Some(recipe) = table.effects.get(&b.effect) else { break 'decide Some(Decision::of(BurstOutcome::Unknown)) };
            let particles: u64 =
                recipe.def.particles.iter().map(|p| u64::from((p.count as f32 * b.strength).ceil().clamp(0.0, 256.0) as u32)).sum();
            let with = |outcome| Decision { particles, ..Decision::of(outcome) };
            let Some(sound) = recipe.def.sound.as_ref().filter(|s| !s.refs.is_empty()) else {
                break 'decide Some(with(BurstOutcome::Silent));
            };
            if !audible {
                break 'decide Some(with(BurstOutcome::NoAudio));
            }
            let bits = mix(w.tick, w.index);
            let key = &sound.refs[((bits >> 32) % sound.refs.len() as u64) as usize];
            // -1 .. 1 from 24 bits
            let u = ((bits & 0xFF_FFFF) as f32) / 8_388_608.0 - 1.0;
            let volume = (sound.volume * b.strength).clamp(0.0, 4.0);
            let pitch = (sound.pitch * b.pitch * (1.0 + sound.jitter * u)).clamp(0.05, 8.0);
            let (gain, _) = gv_audio::hear(ears.as_ref(), b.pos);
            if !(volume > 0.0 && gain > 0.0 && pitch.is_finite()) {
                break 'decide Some(Decision {
                    sound: Some(key.clone()),
                    volume: Some(volume),
                    gain: Some(gain),
                    ..with(BurstOutcome::Inaudible)
                });
            }
            candidates.push(Candidate { at, key: key.clone(), bus: sound.bus, volume, pitch, gain, particles });
            None
        };
        decided.push(outcome);
    }
    // The same sound is started once in a frame, for the loudest burst (the earliest among
    // equals): the bursts of one effect are one sound, and so are bursts of different effects
    // that chose the same sound on the same bus.
    let loud = |c: &Candidate| c.volume * c.gain;
    let effect_of = |c: &Candidate| waiting[c.at].burst.effect.as_str();
    let mut merge = |mut list: Vec<Candidate>, same: &dyn Fn(&Candidate, &Candidate) -> std::cmp::Ordering| {
        list.sort_by(|a, b| same(a, b).then(loud(b).total_cmp(&loud(a))).then(a.at.cmp(&b.at)));
        let mut winners: Vec<Candidate> = Vec::new();
        for c in list {
            if winners.last().is_some_and(|w| same(w, &c).is_eq()) {
                decided[c.at] = Some(Decision {
                    sound: Some(c.key),
                    volume: Some(c.volume),
                    pitch: Some(c.pitch),
                    gain: Some(c.gain),
                    particles: c.particles,
                    ..Decision::of(BurstOutcome::Merged)
                });
            } else {
                winners.push(c);
            }
        }
        winners
    };
    let per_effect = merge(candidates, &|a, b| effect_of(a).cmp(effect_of(b)));
    let mut winners = merge(per_effect, &|a, b| (&a.key, a.bus).cmp(&(&b.key, b.bus)));
    winners.sort_by(|a, b| loud(b).total_cmp(&loud(a)).then(a.at.cmp(&b.at)));
    for (rank, c) in winners.into_iter().enumerate() {
        let (outcome, voice) = if rank >= MAX_SOUNDS_PER_FRAME {
            (BurstOutcome::Capped, None)
        } else {
            match gv_audio::play_at(app, &c.key, waiting[c.at].burst.pos, c.volume, c.pitch, c.bus) {
                PointPlay::Playing(id) => (BurstOutcome::Played, Some(id)),
                PointPlay::Pending(id) => (BurstOutcome::Loading, Some(id)),
                PointPlay::Inaudible => (BurstOutcome::Inaudible, None),
                PointPlay::Dropped => (BurstOutcome::Failed, None),
            }
        };
        decided[c.at] = Some(Decision {
            sound: Some(c.key),
            volume: Some(c.volume),
            pitch: Some(c.pitch),
            gain: Some(c.gain),
            voice,
            particles: c.particles,
            ..Decision::of(outcome)
        });
    }
    let Some(mut pool) = app.world.runtime_mut::<Pool>() else { return };
    for (w, d) in waiting.into_iter().zip(decided) {
        if let Some(d) = d {
            pool.settle(w.seq, &w.burst.effect, d);
        }
    }
}

// ------------------------------------------------------------------------------------ what emits

/// The mass a body is known to have: a dynamic body whose `physics.MassProps` state its whole
/// mass. None counts as infinitely heavy: a fixed or kinematic body, no body at all, a mass
/// physics derives from the collider.
fn mass_of(rigid: Option<&RigidBody>, mass: Option<&MassProps>) -> Option<f32> {
    let dynamic = rigid.is_some_and(|rb| rb.kind == BodyKind::Dynamic);
    mass.filter(|m| dynamic && m.mode == MassMode::Replace).map(|m| m.mass).filter(|m| m.is_finite() && *m > 0.0)
}

/// The pitch of a body of `mass`: (pitch_mass / mass) ^ pitch_power within 0.5..2, a light
/// part higher than a heavy one. What has no known mass is as low as it gets. `libm::powf`:
/// the same bits natively and in wasm.
fn mass_pitch(s: &ImpactSettings, mass: Option<f32>) -> f32 {
    let Some(mass) = mass else { return 0.5 };
    let p = libm::powf(s.pitch_mass / mass, s.pitch_power);
    if p.is_finite() { p.clamp(0.5, 2.0) } else { 1.0 }
}

/// A burst to emit once the borrows of the world are back.
struct Planned {
    effect: String,
    pos: [f32; 2],
    layer: i32,
    strength: f32,
    dir: [f32; 2],
    pitch: f32,
    source: Source,
}

/// PostTick 880: every `physics.Impact` of the tick is weighed and, when it is a hit, heard as
/// the `impact` effect of each of the two materials (docs/systems/effect.md, "Impacts").
///
/// With m the reduced mass of the two (a body without a known mass is infinitely heavy) and I
/// the impulse of the impact: v = I / m is the speed they closed at, E = I² / 2m the energy
/// the hit took. Under `min_speed` it is nothing. strength = sqrt(E / full_energy), at most 1.
/// A pair that made a burst fewer than `refractory_ticks` ago makes another only when it is at
/// least twice as strong. Each of the two entities whose material names an `impact` effect
/// emits it at the contact point, on its own layer, along the normal, pitched by its own mass.
/// An entity without a `body.Body` is made of the default material; a hand makes no sound of
/// its own.
fn impacts(app: &mut App) {
    let hits: Vec<Impact> = {
        let hits = app.events::<Impact>();
        if hits.is_empty() {
            return;
        }
        hits.to_vec()
    };
    let settings = table(&app.world).impact;
    let tick = app.world.tick;
    let mut planned: Vec<Planned> = Vec::new();
    {
        let world = &app.world;
        let Some(materials) = world.try_resource::<Materials>() else { return };
        let Some(mut pool) = world.runtime_mut::<Pool>() else { return };
        let (rigids, masses, bodies, layers, hands) = (
            world.store::<RigidBody>(),
            world.store::<MassProps>(),
            world.store::<Body>(),
            world.store::<DepthLayer>(),
            world.store::<Hand>(),
        );
        for hit in hits {
            pool.impacts.seen += 1;
            let (ma, mb) = (mass_of(rigids.get(hit.a), masses.get(hit.a)), mass_of(rigids.get(hit.b), masses.get(hit.b)));
            let reduced = match (ma, mb) {
                (Some(a), Some(b)) => a * b / (a + b),
                (Some(m), None) | (None, Some(m)) => m,
                (None, None) => {
                    pool.impacts.soft += 1;
                    continue;
                }
            };
            let speed = hit.impulse / reduced;
            // NaN is not a speed: the comparison is not negated.
            if !(speed.is_finite() && speed >= settings.min_speed && hit.point.iter().all(|x| x.is_finite())) {
                pool.impacts.soft += 1;
                continue;
            }
            let energy = hit.impulse * hit.impulse / (2.0 * reduced);
            let strength = (energy / settings.full_energy).sqrt().clamp(0.0, 1.0);
            if strength.is_nan() || strength <= 0.0 {
                pool.impacts.soft += 1;
                continue;
            }
            let pair = (hit.a, hit.b);
            if let Some((then, last)) = pool.pairs.get(&pair)
                && tick.saturating_sub(*then) < u64::from(settings.refractory_ticks)
                && strength < 2.0 * last
            {
                pool.impacts.chatter += 1;
                continue;
            }
            let before = planned.len();
            for (me, other, mass, sign) in [(hit.a, hit.b, ma, 1.0f32), (hit.b, hit.a, mb, -1.0)] {
                if hands.contains(me) {
                    continue;
                }
                let Some(effect) = body::material_effect(&materials, bodies.get(me), body::IMPACT_EFFECT) else { continue };
                planned.push(Planned {
                    effect: effect.to_string(),
                    pos: hit.point,
                    layer: layers.get(me).map_or(0, |l| l.index),
                    strength,
                    dir: [hit.normal[0] * sign, hit.normal[1] * sign],
                    pitch: mass_pitch(&settings, mass),
                    source: Source::Impact { entity: me, other },
                });
            }
            if planned.len() == before {
                pool.impacts.mute += 1;
                continue;
            }
            pool.impacts.heard += 1;
            pool.pairs.insert(pair, (tick, strength));
        }
        // The memory of the chatter rule stays small: what is past its time goes, and a tick
        // that still holds too much starts over.
        if pool.pairs.len() > MAX_PAIRS / 2 {
            let keep = u64::from(settings.refractory_ticks);
            pool.pairs.retain(|_, (then, _)| tick.saturating_sub(*then) < keep);
            if pool.pairs.len() > MAX_PAIRS {
                pool.pairs.clear();
            }
        }
    }
    for p in planned {
        emit(
            app,
            Emit { effect: &p.effect, pos: p.pos, layer: p.layer, strength: p.strength, dir: p.dir, pitch: p.pitch, source: p.source },
        );
    }
}

/// PostTick 895: every body announced this tick (`body.announce`, 890) is heard as the effect
/// its `destroyed` signal names ([`body::destroy_effect`]: the one stated, else its material's
/// `destroy` effect), where it is, on its layer, pitched by its mass. The scripts (900) and
/// the removal (910) come after. `build.delete` announces nothing and stays silent.
fn destroyed(app: &mut App) {
    let announced: Vec<Entity> = {
        let events = app.events::<body::Announced>();
        if events.is_empty() {
            return;
        }
        events.iter().map(|a| a.0).collect()
    };
    let settings = table(&app.world).impact;
    for e in announced {
        let world = &app.world;
        let Some(effect) = body::destroy_effect(world, e) else { continue };
        let Some(pos) = world.get::<Transform2D>(e).map(|t| t.pos) else { continue };
        let layer = world.get::<DepthLayer>(e).map_or(0, |l| l.index);
        let pitch = mass_pitch(&settings, mass_of(world.get::<RigidBody>(e).as_deref(), world.get::<MassProps>(e).as_deref()));
        emit(app, Emit { effect: &effect, pos, layer, strength: 1.0, dir: [0.0, 0.0], pitch, source: Source::Destroyed(e) });
    }
}

// ------------------------------------------------------------------------------------ API

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EmitParams {
    /// The effect, by name (`effect.list`), 1 to 64 bytes. One the table does not have plays
    /// nothing, and the reply is the same.
    effect: String,
    /// Where, world [x, y] m, each within ±1e6.
    pos: [f32; 2],
    /// Its depth layer (default 0).
    #[serde(default)]
    layer: i32,
    /// How strong, 0..1 (default 1): its sound plays at the recipe's volume × this.
    #[serde(default = "one")]
    strength: f32,
    /// Its direction [x, y] (default [0, 0]: none), each within ±1e6; kept as a unit vector.
    #[serde(default)]
    dir: [f32; 2],
    /// Pitch factor, 0.05..8 (default 1).
    #[serde(default = "one")]
    pitch: f32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InfoParams {
    /// The effect, by name.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RecentParams {
    /// Most bursts to return, 1..256 (default 32): with `after` the first ones after it, else
    /// the latest.
    #[serde(default)]
    limit: Option<u32>,
    /// Only bursts numbered above this (`next` of the reply before).
    #[serde(default)]
    after: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DefineParams {
    /// Its name: a lower-case letter, then lower-case letters, digits, '_', '-' or '.' (64 at
    /// most). An effect of that name is replaced.
    #[serde(deserialize_with = "check::de_name")]
    name: String,
    /// Its sound (none: silent).
    #[serde(default)]
    sound: Option<SoundDef>,
    /// Its particle recipes, 8 at most.
    #[serde(default, deserialize_with = "check::de_particles")]
    particles: Vec<ParticleDef>,
    /// What it is, for people.
    #[serde(default, deserialize_with = "check::de_doc")]
    doc: String,
}

fn still_loading(method: &str) -> ApiError {
    ApiError::bad_state(format!("{method}: the effects table is still loading ({TABLE_FILE} of the packages)"))
        .hint("call engine.wait_ready, then try again")
        .with("loading", json!({"effect": 1}))
}

/// The table as the mounted packages give it now, or the error that it is still loading.
fn current(app: &App, method: &str) -> Result<Arc<Table>, ApiError> {
    if refresh(app) { Ok(table(&app.world)) } else { Err(still_loading(method)) }
}

fn emit_api(app: &mut App, p: EmitParams) -> Result<results::Emitted, ApiError> {
    const M: &str = "effect.emit";
    let number = |what: &str, v: f32, lo: f32, hi: f32, hint: &str| {
        check::range(what, v, lo, hi).map_err(|why| ApiError::invalid(format!("{M}: {why}")).hint(hint.to_string()))
    };
    if p.effect.is_empty() || p.effect.len() > MAX_NAME {
        return Err(ApiError::invalid(format!("{M}: effect must be a name of 1..={MAX_NAME} bytes, got {} bytes", p.effect.len()))
            .hint("effect.list lists the effects"));
    }
    for x in p.pos {
        number("pos (each of [x, y], metres)", x, -MAX_POS, MAX_POS, "pass a place in the world, like [0.1, 0.05]")?;
    }
    for x in p.dir {
        number("dir (each of [x, y])", x, -MAX_POS, MAX_POS, "pass a direction like [0, 1], or leave it out")?;
    }
    number("strength", p.strength, 0.0, 1.0, "1 is a full hit, 0.2 a light one")?;
    number("pitch", p.pitch, 0.05, 8.0, "1 plays the effect as it is, 2 an octave up")?;
    emit(
        app,
        Emit { effect: &p.effect, pos: p.pos, layer: p.layer, strength: p.strength, dir: p.dir, pitch: p.pitch, source: Source::Api },
    );
    Ok(results::Emitted { emitted: true })
}

fn info_of(app: &App, name: &str, recipe: &Recipe) -> results::EffectInfo {
    let used_by = app
        .world
        .try_resource::<Materials>()
        .map(|t| {
            t.materials
                .iter()
                .flat_map(|(material, m)| {
                    m.effects.iter().filter(|(_, e)| e.as_str() == name).map(move |(event, _)| format!("{material}.{event}"))
                })
                .collect()
        })
        .unwrap_or_default();
    let stats = app.world.runtime::<Pool>().and_then(|p| p.by_effect.get(name).copied()).unwrap_or_default();
    results::EffectInfo {
        name: name.to_string(),
        doc: recipe.def.doc.clone(),
        file: recipe.file.clone(),
        package: recipe.package.clone(),
        sound: recipe.def.sound.clone(),
        particles: recipe.def.particles.clone(),
        used_by,
        stats,
    }
}

fn list(app: &mut App, _: NoParams) -> Result<results::EffectList, ApiError> {
    let table = current(app, "effect.list")?;
    let skipped: Vec<results::CatalogSkipped> = app
        .world
        .runtime::<Registry>()
        .map(|r| r.skipped.iter().map(|s| results::CatalogSkipped { file: s.file.clone(), reason: s.reason.clone() }).collect())
        .unwrap_or_default();
    Ok(results::EffectList {
        effects: table
            .effects
            .iter()
            .map(|(name, r)| results::EffectRow {
                name: name.clone(),
                doc: r.def.doc.clone(),
                file: r.file.clone(),
                package: r.package.clone(),
                variants: r.def.sound.as_ref().map_or(0, |s| s.refs.len()),
                particles: r.def.particles.len(),
            })
            .collect(),
        impact: table.impact,
        max_effects: MAX_EFFECTS,
        skipped: (!skipped.is_empty()).then_some(skipped),
    })
}

fn info(app: &mut App, p: InfoParams) -> Result<results::EffectInfo, ApiError> {
    const M: &str = "effect.info";
    let table = current(app, M)?;
    let Some(recipe) = table.effects.get(&p.name) else {
        return Err(ApiError::new(gv_core::codes::NOT_FOUND, format!("{M}: no effect '{}'", check::clip(&p.name)))
            .hint("effect.list lists the effects; effect.define adds one")
            .with("similar", json!(gv_core::registry::similar(&p.name, table.effects.keys().map(String::as_str)))));
    };
    Ok(info_of(app, &p.name, recipe))
}

fn recent(app: &mut App, p: RecentParams) -> Result<results::EffectRecent, ApiError> {
    const M: &str = "effect.recent";
    let limit = p.limit.unwrap_or(32);
    if !(1..=RECENT as u32).contains(&limit) {
        return Err(ApiError::invalid(format!("{M}: limit must be 1..={RECENT}, got {limit}")).hint("leave it out for the latest 32"));
    }
    let limit = limit as usize;
    let tick = app.world.tick;
    let Some(pool) = app.world.runtime::<Pool>() else { return Err(ApiError::internal(format!("{M}: no effect pool"))) };
    let (bursts, missed): (Vec<BurstRecord>, u64) = match p.after {
        Some(after) => {
            // Bursts are numbered from 1: the numbers above `after` and below the first one
            // still kept are gone.
            let first = pool.recent.front().map_or(pool.seq.saturating_add(1), |r| r.seq);
            let missed = first.saturating_sub(after.saturating_add(1));
            (pool.recent.iter().filter(|r| r.seq > after).take(limit).cloned().collect(), missed)
        }
        None => (pool.recent.iter().skip(pool.recent.len().saturating_sub(limit)).cloned().collect(), 0),
    };
    let next = bursts.last().map_or_else(|| p.after.unwrap_or(pool.seq).min(pool.seq), |r| r.seq);
    Ok(results::EffectRecent { bursts, next, missed, waiting: pool.waiting.len(), tick })
}

fn stats(app: &mut App, _: NoParams) -> Result<results::EffectStats, ApiError> {
    let audio = audio_state(&app.world).to_string();
    let Some(pool) = app.world.runtime::<Pool>() else { return Err(ApiError::internal("effect.stats: no effect pool")) };
    Ok(results::EffectStats {
        total: pool.total,
        refused: pool.refused,
        effects: pool.by_effect.clone(),
        impacts: pool.impacts,
        waiting: pool.waiting.len(),
        recent: pool.recent.len(),
        pairs: pool.pairs.len(),
        audio,
        max_bursts_per_tick: MAX_BURSTS_PER_TICK,
        max_sounds_per_frame: MAX_SOUNDS_PER_FRAME,
    })
}

fn define(app: &mut App, p: DefineParams) -> Result<results::EffectDefined, ApiError> {
    const M: &str = "effect.define";
    let table = current(app, M)?;
    let def = canonical(EffectDef { doc: p.doc, sound: p.sound, particles: p.particles }, app.world.runtime::<Assets>().as_deref())
        .map_err(|why| {
            ApiError::invalid(format!("{M}: {why}")).hint("audio.synths lists the synth kinds and their parameters; assets.list the files")
        })?;
    let replaced = table.effects.contains_key(&p.name);
    if !replaced && table.effects.len() >= MAX_EFFECTS {
        return Err(ApiError::bad_state(format!("{M}: the table is full ({MAX_EFFECTS} effects)")).hint("replace an effect (effect.list)"));
    }
    let recipe = Arc::new(Recipe { def, file: API_FILE.to_string(), package: String::new() });
    let mut next = (*table).clone();
    next.effects.insert(p.name.clone(), recipe.clone());
    if let Some(mut reg) = app.world.runtime_mut::<Registry>() {
        reg.table = Arc::new(next);
    }
    Ok(results::EffectDefined { replaced, effect: info_of(app, &p.name, &recipe) })
}

fn register_api(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "effect.emit",
        spec("effect", "Emit an effect at a place: its sound is heard there (the reply is the same whatever the effect is)")
            .returns::<results::Emitted>()
            .example(json!({"effect": "impact_metal", "pos": [0.1, 0.05], "strength": 0.6})),
        emit_api,
    );
    api.add(
        "effect.list",
        spec("effect", "The effects: name, doc, the file and package each is from; how a hit becomes a burst; table files left out")
            .host()
            .returns::<results::EffectList>()
            .example(json!({})),
        list,
    );
    api.add(
        "effect.info",
        spec(
            "effect",
            "One effect: its sound (canonical keys of the variants, volume, pitch, jitter), particles, where it is from, who uses it",
        )
        .host()
        .returns::<results::EffectInfo>()
        .example(json!({"name": "impact_metal"})),
        info,
    );
    api.add(
        "effect.recent",
        spec("effect", "The last bursts (256 kept): tick, effect, place, strength, pitch, what emitted it, and what became of its sound")
            .host()
            .returns::<results::EffectRecent>()
            .example(json!({"limit": 8})),
        recent,
    );
    api.add(
        "effect.stats",
        spec("effect", "Counters of bursts, in all and per effect (played, merged, capped, too old, no audio), and of impacts")
            .host()
            .returns::<results::EffectStats>()
            .example(json!({})),
        stats,
    );
    api.add(
        "effect.define",
        spec("effect", "Add or replace an effect until the table is read again (it is not state: no snapshot or save holds it)")
            .control_only()
            .no_rollback()
            .returns::<results::EffectDefined>()
            .example(json!({"name": "ping", "sound": {"ref": "synth:clink?freq=3200", "volume": 0.5}, "doc": "a test tone"})),
        define,
    );
}

/// Effects. Add after [`crate::body::BodyPlugin`] (it plays what bodies announce).
pub struct EffectPlugin;

impl Plugin for EffectPlugin {
    fn name(&self) -> &'static str {
        "effect"
    }
    fn build(&self, app: &mut App) {
        app.world.insert_runtime(Registry::default());
        app.world.insert_runtime(Pool::default());
        app.add_event::<Burst>();
        // Registered by the plugins that send them; here too, so that the systems below never
        // ask for a queue that is not there.
        app.add_event::<Impact>();
        app.add_event::<body::Announced>();
        app.add_system(Stage::PostTick, "effect.impacts", ORDER_IMPACTS, impacts);
        app.add_system(Stage::PostTick, "effect.destroyed", ORDER_DESTROYED, destroyed);
        app.add_system(Stage::PostTick, "effect.collect", ORDER_COLLECT, collect);
        app.add_system(Stage::Frame, "effect.sounds", ORDER_SOUNDS, sounds);
        app.add_system(Stage::PostRestore, "effect.forget", 0, |app| forget(app));
        // The table files are critical content: requested here, every frame and before every
        // API tick, and the "effect" gate holds ticks until the table is the one the mounted
        // packages give (a file read again included: hot reload, assets.reload).
        app.add_prefetch("effect", |app| {
            if !body::in_tick(app) {
                refresh(app);
            }
        });
        app.add_loading_gate("effect", |app| usize::from(stale(app)));
        // Where files are read at once (native, node) the table is there from the start.
        refresh(app);
        register_api(app);
    }
}
