//! Effects: what is heard and seen when something happens (docs/systems/effect.md).
//!
//! - An **effect** is a named recipe: a sound (one of a few variants) and particle recipes.
//!   The recipes are a runtime table read from `tables/effects.json` of the mounted packages,
//!   in package order (a later package adds and replaces). They are presentation: never in
//!   the state hash, and nothing that writes state reads them.
//! - [`emit`] makes a **burst**: an effect at a place, with a strength. Inside a tick it is a
//!   tick-local [`Burst`] event; between ticks it goes straight to the presentation pool.
//! - The **pool** ([`Pool`], a runtime resource) holds the bursts of the last ticks until a
//!   frame starts their sounds (merged, capped, the loudest first, within a level budget) and
//!   remembers the last 256 for `effect.recent`. A restore empties it, and so does a scene
//!   that replaced the world.
//! - Two systems make the workshop audible: `effect.impacts` turns the tick's
//!   `physics.Impact`s into the `impact` effects of the two materials (the whole hit is
//!   weighed: `effect.motion` remembers how the bodies moved when the tick began), and
//!   `effect.destroyed` plays the effect a destroyed body is announced with.
//! - **Particles** ([`particles`]): a burst whose recipe has particles leaves one record in the
//!   pool, and a frame draws every particle as a closed form of its record and its age. No tick
//!   does anything per particle.
//! - **Streams** ([`stream`]): `effect.Stream` is the one component of this plugin, and the only
//!   state: an effect that runs on an entity. A tick emits its bursts (particles only) at a
//!   rate, a frame holds its loop through gv_audio's held loops.
//!
//! Nothing here writes simulation state: the systems read components, resources and tick-local
//! events and write the pool, counters, the frame's sprites and the mixer.
//!
//! **Where the systems run** (the one place the orders are stated):
//!
//! | System | Stage, order | |
//! |---|---|---|
//! | `effect.motion` | Tick [`ORDER_MOTION`] (496) | how the awake bodies move as the tick begins |
//! | `effect.impacts` | PostTick [`ORDER_IMPACTS`] (880) | the tick's impacts become bursts |
//! | `effect.destroyed` | PostTick [`ORDER_DESTROYED`] (895) | announced bodies become bursts |
//! | `effect.streams` | PostTick [`stream::ORDER_STREAMS`] (920) | the streams that are on emit; one seen to turn on plays its sound |
//! | `effect.collect` | PostTick [`ORDER_COLLECT`] (last) | the tick's bursts go to the pool, particle records are made |
//! | `effect.sounds` | Frame [`ORDER_SOUNDS`] (-950) | the sounds of the waiting bursts start |
//! | `effect.loops` | Frame [`stream::ORDER_LOOPS`] (-940) | the loops of the running streams are held (before `audio.update`, -900) |
//! | `effect.particles` | Frame [`particles::ORDER_PARTICLES`] (-10) | the live records become sprites (before `render.extract`, 0) |
//! | `effect.forget` | PostRestore 0 | the pool is emptied |
use crate::body::{self, Body, Materials};
use crate::catalog::Skipped;
use crate::hand::Hand;
use crate::results::{self, BurstOutcome, BurstRecord, EffectCounters, ImpactCounters};
use gv_assets::scene::SceneLoads;
use gv_assets::{AssetId, AssetPath, Assets};
use gv_audio::{AudioRuntime, Bus, PointPlay};
use gv_core::{ApiError, App, Deserialize, Entity, JsonSchema, Plugin, Serialize, Stage, Transform2D, World, json, spec};
use gv_physics::{BodyKind, Collider, DepthLayer, Impact, MassMode, MassProps, PhysicsState, RigidBody};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

pub mod particles;
pub mod stream;

pub use stream::{Drive, Stream};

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
/// Bursts kept per tick: the emissions of streams give way first, then the weakest; as many
/// wait between ticks at most.
pub const MAX_BURSTS_PER_TICK: usize = 64;
/// Sounds a frame starts, the loudest first.
pub const MAX_SOUNDS_PER_FRAME: usize = 12;
/// Bursts `effect.recent` remembers.
pub const RECENT: usize = 256;
/// A frame starts the sounds of the bursts of as many ticks back as a frame may run
/// (`sim.set {max_ticks_per_update}`, 8 by default), and of no more than this many; older ones
/// are not heard.
pub const MAX_HEARD_TICKS: u32 = 64;
/// A burst's position is within this of the origin on each axis (what a positioned play takes).
pub const MAX_POS: f32 = gv_audio::MAX_PLAY_POS;
/// Tick: how the bodies move is remembered after `physics.sync` (490) wrote what was changed
/// between ticks and `build.top_speed` (495) slowed what was too fast, before `physics.step`
/// (500).
pub const ORDER_MOTION: i32 = 496;
/// PostTick: the tick's impacts become bursts, before `body.announce`.
pub const ORDER_IMPACTS: i32 = 880;
/// PostTick: the bodies announced this tick, after `body.announce` (890), before the scripts (900).
pub const ORDER_DESTROYED: i32 = 895;
/// PostTick: the tick's bursts go to the pool, after everything that emits (the last system
/// of the stage: `audio.emitters` runs at `i32::MAX - 100`), before the events are cleared
/// (`i32::MAX`).
pub const ORDER_COLLECT: i32 = i32::MAX - 50;
/// Frame: sounds are started after the assets were polled (-1000), before `audio.update` (-900).
pub const ORDER_SOUNDS: i32 = -950;

/// The burst queue of a tick is cut back to the strongest [`MAX_BURSTS_PER_TICK`] when it
/// reaches this, so a tick that emits without end holds no more.
const QUEUE_COMPACT: usize = 256;
/// Pairs the chatter rule remembers at most.
const MAX_PAIRS: usize = 1024;
/// Most ticks a scene's parts may be given to settle in (`impact.settle_ticks`).
pub const MAX_SETTLE_TICKS: u32 = 600;
/// It looks for the ones past their time when it holds more than this (and more than twice
/// what was left the last time).
const PAIRS_ROOM: usize = 32;
/// Effects that are counted by name at most: the table's (the rows of names it no longer has
/// go when it is built again).
const MAX_COUNTED: usize = MAX_EFFECTS;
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
        de_from: "from (the strength a burst needs)", 0.0, 1.0;
        de_soft: "soft (how soft what sounds like this is)", 0.0, 1.0;
        de_fade_in: "fade_in (seconds)", 0.0, gv_audio::MAX_HOLD_FADE;
        de_fade_out: "fade_out (seconds)", 0.0, gv_audio::MAX_HOLD_FADE;
    }
    /// `ref` of a loop: one sound (checked as a sound afterwards, [`super::sound_key`]).
    pub fn de_ref<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        let s = String::deserialize(d)?;
        if s.len() <= MAX_REF { Ok(s) } else { Err(D::Error::custom(format!("a sound reference of {} bytes, {MAX_REF} at most", s.len()))) }
    }
    pub fn de_count<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        let n = u32::deserialize(d)?;
        if (1..=256).contains(&n) { Ok(n) } else { Err(D::Error::custom(format!("count must be 1..=256 particles, got {n}"))) }
    }
    pub fn de_refractory<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        let n = u32::deserialize(d)?;
        if n <= 600 { Ok(n) } else { Err(D::Error::custom(format!("refractory_ticks must be 0..=600, got {n}"))) }
    }
    pub fn de_settle<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        let n = u32::deserialize(d)?;
        if n <= MAX_SETTLE_TICKS { Ok(n) } else { Err(D::Error::custom(format!("settle_ticks must be 0..={MAX_SETTLE_TICKS}, got {n}"))) }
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
        for c in &v {
            for x in &c[..3] {
                range("color ([from, to], each [r, g, b, a]): r, g, b", *x, 0.0, 16.0).map_err(D::Error::custom)?;
            }
            // what a sprite takes (`gv_render::Sprite::check`): light may be brighter than
            // white, nothing is more opaque than opaque
            range("color ([from, to], each [r, g, b, a]): a", c[3], 0.0, 1.0).map_err(D::Error::custom)?;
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

/// What a particle does at the surface its burst came from: the plane through the burst's
/// place, across its direction (a burst without a direction has none).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    /// There is no surface: it flies where its flight takes it (smoke, the pieces of a body).
    #[default]
    None,
    /// It starts on the open side and never shows beyond the surface: one that comes back to
    /// it stays on it and goes on along it (the sparks and the dust of a hit).
    Slide,
}

/// One particle recipe of an effect: the particles a burst makes (docs/systems/effect.md,
/// "Particles"). A burst keeps one record; a frame draws every particle from it in closed form.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct ParticleDef {
    /// Particles at strength 1, 1..256 (a burst makes count × its strength, rounded up).
    #[serde(deserialize_with = "check::de_count")]
    pub count: u32,
    /// The strength a burst needs for this recipe to take part, 0..1 (default 0: every burst;
    /// 0.5: sparks for hard hits only).
    #[serde(deserialize_with = "check::de_from")]
    pub from: f32,
    /// How long one lives at most, seconds, 0.01..10 (each lives 0.6 to 1 times this).
    #[serde(deserialize_with = "check::de_life")]
    pub life: f32,
    /// Its starting speed at most, m/s, 0..100 (each starts at 0.5 to 1 times this).
    #[serde(deserialize_with = "check::de_speed")]
    pub speed: f32,
    /// The angle the directions are spread over around the burst's direction, radians, 0..2π
    /// (2π: every direction). A burst without a direction counts as pointing up.
    #[serde(deserialize_with = "check::de_spread")]
    pub spread: f32,
    /// How much of the world's gravity pulls it, -10..10 (1: it falls like a part, 0: it
    /// floats, below 0: it rises).
    #[serde(deserialize_with = "check::de_gravity")]
    pub gravity: f32,
    /// How fast it loses speed, 1/s, 0..100.
    #[serde(deserialize_with = "check::de_drag")]
    pub drag: f32,
    /// Its size (across) over its life, metres, [from, to], each 0..1 (each particle is 0.75
    /// to 1 times this).
    #[serde(deserialize_with = "check::de_size")]
    pub size: [f32; 2],
    /// Its colour over its life, [from, to], each linear [r, g, b, a]: r, g, b in 0..16 (above
    /// 1 glows when added), a counts up to 1. Whatever it says, a particle fades to nothing
    /// over the last fifth of its life.
    #[serde(deserialize_with = "check::de_color")]
    pub color: [[f32; 4]; 2],
    /// add | alpha.
    pub blend: Blend,
    /// spark | puff | dot.
    pub shape: Shape,
    /// How far it is drawn out along its velocity, 0..100 (default 0: round): its length is
    /// its speed × this hundredths of a second, never less than its size and never more than
    /// the way it has come. A spark becomes a streak, a dot a chip or a splinter that flies
    /// end on.
    #[serde(deserialize_with = "check::de_stretch")]
    pub stretch: f32,
    /// What it does at the surface its burst came from: none (default) | slide.
    pub surface: Surface,
    /// Held, not thrown (default false): while an `effect.Stream` of the effect is on, count ×
    /// its strength of these are at the stream's place, at their first size and colour, in
    /// every frame, where the frame draws the stream's entity (between two ticks like the
    /// part itself), and gone when it is off. The glow of an arc, a flame, a lamp: what is
    /// where its source is, at any `rate`. The emissions of a stream leave it out, and a
    /// burst that no stream emitted (`effect.emit`, a hit) throws it like any other recipe:
    /// a flash of `life`.
    pub held: bool,
    /// Drawn behind the parts of the burst's depth layer instead of in front of them (default
    /// false): what a hit throws comes out from behind the part that hit and never lies on
    /// its face.
    pub behind: bool,
    /// It takes two hard things (default false): in a hit this recipe counts the strength ×
    /// (1 - the `soft` of the impact effect of what was hit). The sparks of steel: on steel
    /// all of them, on wood only when it is thrown hard. Any other burst counts in full.
    pub hard: bool,
}

impl Default for ParticleDef {
    fn default() -> Self {
        ParticleDef {
            count: 8,
            from: 0.0,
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
            surface: Surface::None,
            held: false,
            behind: false,
            hard: false,
        }
    }
}

fn hold_fade_in() -> f32 {
    gv_audio::HOLD_FADE_IN
}
fn hold_fade_out() -> f32 {
    gv_audio::HOLD_FADE_OUT
}

/// The loop of an effect: what an `effect.Stream` of it sounds like for as long as it is on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LoopDef {
    /// The sound, one: `synth:<kind>?k=v` (audio.synths: arc, hum and motor are made to loop)
    /// or an asset path. It is played as a loop whatever it is. Read back as its canonical key.
    #[serde(rename = "ref", deserialize_with = "check::de_ref")]
    pub sound: String,
    /// Linear gain, 0..4 (default 1), times the stream's strength and its drive's volume.
    #[serde(default = "one", deserialize_with = "check::de_volume")]
    pub volume: f32,
    /// Playback rate, 0.05..8 (default 1), times the stream's pitch and its drive's pitch.
    #[serde(default = "one", deserialize_with = "check::de_pitch")]
    pub pitch: f32,
    /// Mixer bus: sfx (default) | ui | music | master.
    #[serde(default)]
    pub bus: Bus,
    /// Seconds over which it rises when its stream turns on, 0..10 (default 0.03).
    #[serde(default = "hold_fade_in", deserialize_with = "check::de_fade_in")]
    pub fade_in: f32,
    /// Seconds over which it falls when its stream turns off, 0..10 (default 0.08).
    #[serde(default = "hold_fade_out", deserialize_with = "check::de_fade_out")]
    pub fade_out: f32,
}

/// An effect: a sound, particle recipes and a loop.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EffectDef {
    /// What it is, for people (400 bytes at most).
    #[serde(default, deserialize_with = "check::de_doc")]
    pub doc: String,
    /// Its sound (none: silent): played once by a burst, and once when a stream of the effect
    /// is seen to turn on.
    #[serde(default)]
    pub sound: Option<SoundDef>,
    /// Its particle recipes, 8 at most, drawn in this order (the last one on top).
    #[serde(default, deserialize_with = "check::de_particles")]
    pub particles: Vec<ParticleDef>,
    /// Its loop (none: a stream of it has no sound of its own). Only an `effect.Stream` plays
    /// it; a burst ignores it.
    #[serde(default, rename = "loop")]
    pub looped: Option<LoopDef>,
    /// How soft what sounds like this is, 0..1 (default 0: hard, like steel or glass). It
    /// counts when this is the `impact` effect of a material: a hit on something of that
    /// material throws that much less of the `hard` particle recipes of what hit it (the
    /// sparks of a steel weight on a wooden bench).
    #[serde(default, deserialize_with = "check::de_soft")]
    pub soft: f32,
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
    /// pitch = (pitch_mass / mass) ^ this, kept within 0.88..1.14 (0..2; 0: mass does not
    /// matter).
    #[serde(deserialize_with = "check::de_pitch_power")]
    pub pitch_power: f32,
    /// A pair that made a burst fewer ticks ago than this makes another only when it hits at
    /// least twice as strong (0..600).
    #[serde(deserialize_with = "check::de_refractory")]
    pub refractory_ticks: u32,
    /// The hits of this many ticks after a scene was loaded are its parts settling: counted
    /// (`settling`), not played (0..600; 0: every hit is played).
    #[serde(deserialize_with = "check::de_settle")]
    pub settle_ticks: u32,
}

impl Default for ImpactSettings {
    fn default() -> Self {
        ImpactSettings { min_speed: 0.1, full_energy: 0.006, pitch_mass: 0.01, pitch_power: 0.08, refractory_ticks: 6, settle_ticks: 30 }
    }
}

/// The pitch the mass of a body gives its sound stays within this band, a factor 1.295 from
/// end to end: less than the materials are apart, so that a light part of one material is not
/// taken for a heavy part of another (docs/systems/effect.md, "Content").
pub const MASS_PITCH: (f32, f32) = (0.88, 1.14);

/// What the sounds one frame starts may add up to (volume × gain): a frame whose sounds would
/// go over it starts them all quieter by the same factor. Sounds that peak at 0.8 of their
/// volume or less, as every shipped one does (0.76 at most), then begin under the knee of the
/// mixer's limiter (0.75) together, however many parts land or break in one frame.
pub const LEVEL_BUDGET: f32 = 0.9;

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
    if let Some(looped) = def.looped.as_mut() {
        looped.sound = sound_key(assets, &looped.sound).map_err(|why| format!("loop: {why}"))?;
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
    /// What `effect.define` added: laid over the files' effects whenever the table is built,
    /// until a table file is read again.
    defined: BTreeMap<String, Arc<Recipe>>,
}

impl Default for Registry {
    fn default() -> Self {
        Registry {
            table: Arc::new(Table::default()),
            built: false,
            mounted: None,
            sources: Vec::new(),
            skipped: Vec::new(),
            defined: BTreeMap::new(),
        }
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
pub const BUNDLE_TABLE_REASON: &str = "a bundle adds no effects (docs/systems/bundles.md): what things sound like is a package's to say; use effect.define (what it adds stays while the bundle is written)";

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
/// there the table is the one the tick started with.
///
/// What `effect.define` added lies over the files' effects and stays when the packages are
/// only mounted again (`bundle.new`, `bundle.write`, a package enabled). It goes, with a
/// warning that names it, when a table file is read again (a hot reload or `assets.reload` of
/// it): then the table is what the files say. The per-effect counters of names the table no
/// longer has go with them (the totals keep what they counted).
pub(crate) fn refresh(app: &App) -> bool {
    let (mounted, (files, mut skipped), warned, reread) = {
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
        let reread = reg.built && reg.sources.iter().any(|(id, generation)| assets.generation(*id) != *generation);
        (assets.mount_generation(), table_files(&assets), reg.skipped.clone(), reread)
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
    let from_files = table.effects.len();
    let Some(mut reg) = app.world.runtime_mut::<Registry>() else { return true };
    // What effect.define added: over the files' effects, or gone with a table file read again
    // (and whatever no longer fits under the cap).
    let mut gone: Vec<String> = Vec::new();
    if reread {
        gone.extend(std::mem::take(&mut reg.defined).into_keys());
    }
    for (name, recipe) in &reg.defined {
        if table.effects.len() < MAX_EFFECTS || table.effects.contains_key(name) {
            table.effects.insert(name.clone(), recipe.clone());
        } else {
            gone.push(name.clone());
        }
    }
    reg.defined.retain(|name, _| !gone.contains(name));
    if !gone.is_empty() {
        let shown: Vec<&str> = gone.iter().take(8).map(String::as_str).collect();
        log::warn!(
            target: "effect",
            "{} effect(s) that effect.define added are gone ({}{}): {}; define them again",
            gone.len(),
            shown.join(", "),
            if gone.len() > shown.len() { ", ..." } else { "" },
            if reread { "a table file was read again" } else { "the table is full" }
        );
    }
    log::info!(
        target: "effect",
        "effects table: {from_files} effect(s) from {used} file(s), {} from effect.define",
        reg.defined.len()
    );
    // Only the effects of the table are counted by name.
    if let Some(mut pool) = app.world.runtime_mut::<Pool>() {
        pool.by_effect.retain(|name, _| table.effects.contains_key(name));
    }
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
    /// An emission of a running `effect.Stream` (the entity that has it): particles only, no
    /// sound; counted, and not listed in `effect.recent`.
    Stream(Entity),
    /// A stream that was seen to turn on: the sound of its effect, once, and no particles.
    Started(Entity),
}

impl Source {
    fn parts(self) -> (&'static str, Option<Entity>, Option<Entity>) {
        match self {
            Source::Api => ("api", None, None),
            Source::Impact { entity, other } => ("impact", Some(entity), Some(other)),
            Source::Destroyed(e) => ("destroyed", Some(e), None),
            Source::Game(name, e) => (name, e, None),
            Source::Stream(e) => ("stream", Some(e), None),
            Source::Started(e) => ("stream_start", Some(e), None),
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
    /// How soft what it hit is, 0..1 (kept within; 0: hard, and what anything that is not a
    /// hit says): the `hard` particle recipes count the strength × (1 - this).
    pub soft: f32,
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
    /// How soft what it hit is, 0..1 ([`Emit::soft`]).
    pub soft: f32,
    pub source: Source,
    /// The effects table had the effect when this was emitted.
    pub known: bool,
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
    /// How many of them there may be before the ones past their time are looked for.
    pairs_room: usize,
    /// How the bodies moved when the last two ticks began.
    motion: Motion,
    /// The scene loads of the control plane last seen ([`notice`]).
    loads: SceneLoads,
    /// The first tick after the last of them (None: none since the pool was made, or a
    /// restore since): the ticks from here on are the ones its parts settle in.
    loaded_at: Option<u64>,
    /// The records of the bursts whose particles a frame may still draw.
    particles: particles::Particles,
    /// What is remembered of the streams: which were on in the last tick, their emissions.
    streams: stream::Memory,
}

/// How a body moved when a tick began: its linear velocity (of the centre of mass) and its
/// angular velocity.
type Moving = [f32; 3];

/// What `effect.motion` remembers of a body: how it moved when a tick began.
#[derive(Clone, Copy, Default)]
struct Moved {
    /// The tick + 1 (0: nothing).
    stamp: u64,
    /// The generation of the physics handle this is about (its index is the place in the list).
    generation: u32,
    moving: Moving,
}

/// How the bodies moved when the last two ticks began, by the index of their physics handle:
/// what a slow hit is weighed with ([`impacts`]). Runtime memory of the presentation, never
/// state: a restore forgets it, and the hits of the two ticks after one are weighed without.
#[derive(Default)]
struct Motion {
    /// The tick `effect.motion` last ran in, and the one before: a body that was asleep keeps
    /// an older stamp.
    now: Vec<Moved>,
    was: Vec<Moved>,
    /// How many bodies physics had when they were last all looked at (None: never, or
    /// forgotten since).
    counted: Option<usize>,
    /// The tick it was last written in, + 1 (0: never, or forgotten since).
    last: u64,
}

impl Motion {
    /// A tick begins: what was written in the last one becomes the one before.
    fn begin(&mut self, tick: u64) {
        if tick + 1 < self.last {
            self.forget();
        }
        if self.last != tick + 1 {
            std::mem::swap(&mut self.now, &mut self.was);
            self.last = tick + 1;
        }
    }

    /// One store for a body ([`motion`] does the same in place for the awake bodies of every
    /// tick).
    fn keep(&mut self, index: u32, generation: u32, moving: Moving) {
        let moved = Moved { stamp: self.last, generation, moving };
        match self.now.get_mut(index as usize) {
            Some(m) => *m = moved,
            None => {
                self.now.resize(index as usize + 1, Moved::default());
                self.now[index as usize] = moved;
            }
        }
    }

    /// How the body moved when `tick` began; None: it was asleep then, or not looked at.
    fn at(&self, handle: (u32, u32), tick: u64) -> Option<Moving> {
        for list in [&self.now, &self.was] {
            if let Some(m) = list.get(handle.0 as usize)
                && m.stamp == tick + 1
                && m.generation == handle.1
            {
                return Some(m.moving);
            }
        }
        None
    }

    fn forget(&mut self) {
        self.now.clear();
        self.was.clear();
        self.counted = None;
        self.last = 0;
    }
}

/// What a frame decided about a burst.
struct Decision {
    outcome: BurstOutcome,
    sound: Option<String>,
    volume: Option<f32>,
    pitch: Option<f32>,
    gain: Option<f32>,
    voice: Option<u32>,
}

impl Decision {
    fn of(outcome: BurstOutcome) -> Self {
        Decision { outcome, sound: None, volume: None, pitch: None, gain: None, voice: None }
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
    /// Returns whether the table has the effect. Only its effects have a row here (the rows
    /// of the others go when the table is built again, [`refresh`]), so one that has a row
    /// is not looked up in the table: one lookup for a burst, not two.
    fn count_emitted(&mut self, effect: &str, table: &Table) -> bool {
        self.total.emitted += 1;
        let room = self.by_effect.len() < MAX_COUNTED;
        if let Some(c) = self.by_effect.get_mut(effect) {
            c.emitted += 1;
            return true;
        }
        let known = table.effects.contains_key(effect);
        if known && room {
            self.by_effect.insert(effect.to_string(), EffectCounters { emitted: 1, ..EffectCounters::default() });
        }
        known
    }

    fn record_mut(&mut self, seq: u64) -> Option<&mut BurstRecord> {
        let first = self.recent.front()?.seq;
        self.recent.get_mut(usize::try_from(seq.checked_sub(first)?).ok()?)
    }

    /// Keep a burst: it gets its number, a record and a place in the queue for the next frame.
    /// `made`: the particles it made.
    fn keep(&mut self, tick: u64, index: u32, direct: bool, burst: Burst, made: u32) {
        let known = burst.known;
        if made > 0 {
            self.count(&burst.effect, |c| c.particles += u64::from(made));
        }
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
            particles: made,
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
        self.count(effect, |c| match d.outcome {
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
            BurstOutcome::Settling => c.settling += 1,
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
    /// kind, and the weakest of them gives way to a stronger one. Its particles are born at
    /// `tick`: the world is there now, and the picture shows them when it is too.
    fn keep_direct(&mut self, tick: u64, burst: Burst, table: &Table, dt: f32) {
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
        let made = self.particles.of_burst(table, &burst, tick, mix(tick, index), dt);
        self.keep(tick, index, true, burst, made);
    }

    /// The world is at `tick`: one that went back without a restore starts over.
    fn at(&mut self, tick: u64) {
        if tick < self.last_tick {
            self.forget();
        }
        self.last_tick = tick;
    }

    /// Is a burst of `tick` too old for a frame that finds the world at `frame` and hears
    /// `heard` ticks back ([`heard_ticks`])?
    fn too_old(tick: u64, frame: u64, heard: u64) -> bool {
        tick.saturating_add(heard) < frame
    }

    /// What no frame can hear any more is decided: the next frame finds the world at `frame`
    /// or later. This is what keeps the queue short through a fast-forward without frames.
    fn expire(&mut self, frame: u64, heard: u64) {
        // They wait in the order of their ticks: the old ones are the first ones (this runs
        // in every tick, and in a fast-forward every tick has some).
        let mut waiting = std::mem::take(&mut self.waiting);
        let mut old = 0;
        while waiting.get(old).is_some_and(|w| Self::too_old(w.tick, frame, heard)) {
            self.settle(waiting[old].seq, &waiting[old].burst.effect, Decision::of(BurstOutcome::TooOld));
            old += 1;
        }
        if old > 0 {
            waiting.drain(..old);
        }
        // Whatever order they are in, none that is too old stays.
        if waiting.iter().any(|w| Self::too_old(w.tick, frame, heard)) {
            let (old, young): (Vec<Waiting>, Vec<Waiting>) = waiting.into_iter().partition(|w| Self::too_old(w.tick, frame, heard));
            waiting = young;
            for w in old {
                self.settle(w.seq, &w.burst.effect, Decision::of(BurstOutcome::TooOld));
            }
        }
        self.waiting = waiting;
    }

    /// The world was restored or replaced: nothing of the one before is heard or remembered.
    /// The counters and the numbering go on, and every burst that still waited is counted as
    /// dropped, so that the counters add up. A restore also ends the ticks a scene settles in:
    /// it puts back a world as it was, in which nothing settles that was not already falling.
    fn forget(&mut self) {
        for w in std::mem::take(&mut self.waiting) {
            self.settle(w.seq, &w.burst.effect, Decision::of(BurstOutcome::Dropped));
        }
        self.recent.clear();
        self.pairs.clear();
        self.motion.forget();
        self.particles.clear();
        self.streams.forget();
        self.direct = 0;
        self.last_tick = 0;
        self.loaded_at = None;
    }

    /// Could `tick` be one a scene settles in, whatever the table says (it need not be read
    /// to know that none does)?
    fn may_settle(&self, tick: u64) -> bool {
        self.settling(tick, MAX_SETTLE_TICKS)
    }

    /// Do the parts of a scene loaded a moment ago still settle at `tick`?
    fn settling(&self, tick: u64, settle_ticks: u32) -> bool {
        self.loaded_at.is_some_and(|at| tick >= at && tick - at < u64::from(settle_ticks))
    }
}

/// The pool, after a look at the scenes the control plane loaded since it was last asked for
/// (`gv_assets::scene::SceneLoads`): one that replaced the world empties it like a restore
/// does (nothing of the old world is heard in the new one), and the ticks from here on are
/// the ones the parts of the scene settle in (`impact.settle_ticks`). Between ticks and in a
/// frame; the systems of a tick start from [`motion`], which asks here.
fn pool_now(world: &World) -> Option<std::cell::RefMut<'_, Pool>> {
    let mut pool = world.runtime_mut::<Pool>()?;
    if let Some(loads) = world.runtime::<SceneLoads>().map(|l| *l)
        && loads != pool.loads
    {
        if loads.cleared != pool.loads.cleared {
            pool.forget();
            // The streams that are on in the new world were not seen to turn on.
            pool.streams.prime(world);
        }
        pool.loads = loads;
        pool.loaded_at = Some(world.tick);
    }
    Some(pool)
}

/// How many ticks back a frame hears: as many as a frame of the running engine may run, so
/// that every burst of a frame's ticks is heard whatever the frame rate and the speed
/// (`max_ticks_per_update`: 8 by default), [`MAX_HEARD_TICKS`] at most.
fn heard_ticks(app: &App) -> u64 {
    u64::from(app.control.max_ticks_per_update.clamp(1, MAX_HEARD_TICKS))
}

/// Empty the pool (a world restored: `Stage::PostRestore`). The streams that are on in the
/// restored world were not seen to turn on: their start sounds are not played again.
fn forget(app: &App) {
    if let Some(mut pool) = app.world.runtime_mut::<Pool>() {
        pool.forget();
        pool.streams.prime(&app.world);
    }
}

/// The length of a tick, seconds (1/60 when the world states none that can be used).
fn tick_seconds(world: &World) -> f32 {
    world.try_resource::<gv_core::Time>().map(|t| t.dt).filter(|dt| dt.is_finite() && *dt > 0.0).unwrap_or(1.0 / 60.0)
}

fn unit(dir: [f32; 2]) -> [f32; 2] {
    let len2 = dir[0] * dir[0] + dir[1] * dir[1];
    if !(len2.is_finite() && len2 > 0.0) {
        return [0.0, 0.0];
    }
    let len = len2.sqrt();
    [dir[0] / len, dir[1] / len]
}

/// The [`MAX_BURSTS_PER_TICK`] of a tick's queue that stay; the rest is returned. The bursts
/// streams emit give way first (they are particles only, and a hit is never dropped for
/// them); among the others, and among them, the strongest stay, ties in the order they were
/// emitted. A tick without streams is cut as it always was.
fn strongest(queue: &mut Vec<Burst>) -> Vec<Burst> {
    let streamed = |b: &Burst| matches!(b.source, Source::Stream(_));
    queue.sort_by(|a, b| streamed(a).cmp(&streamed(b)).then(b.strength.total_cmp(&a.strength)));
    if queue.len() > MAX_BURSTS_PER_TICK { queue.split_off(MAX_BURSTS_PER_TICK) } else { Vec::new() }
}

/// What [`emit`] makes of what it is asked for: the burst, counted as emitted, or None:
/// refused, and counted as that.
fn admit(pool: &mut Pool, table: &Table, e: Emit) -> Option<Burst> {
    let fine = !e.effect.is_empty()
        && e.effect.len() <= MAX_NAME
        && e.pos.iter().all(|x| x.is_finite() && x.abs() <= MAX_POS)
        && e.strength.is_finite()
        && e.pitch.is_finite();
    if !fine {
        pool.refused += 1;
        return None;
    }
    let known = pool.count_emitted(e.effect, table);
    Some(Burst {
        effect: e.effect.to_string(),
        pos: e.pos,
        layer: e.layer,
        strength: e.strength.clamp(0.0, 1.0),
        dir: unit(e.dir),
        pitch: e.pitch.clamp(0.05, 8.0),
        soft: if e.soft.is_finite() { e.soft.clamp(0.0, 1.0) } else { 0.0 },
        source: e.source,
        known,
    })
}

/// A burst joins the queue of its tick; a queue that got long is cut back to the strongest.
fn enqueue(pool: &mut Pool, queue: &mut Vec<Burst>, burst: Burst) {
    queue.push(burst);
    if queue.len() >= QUEUE_COMPACT {
        for b in strongest(queue) {
            pool.count(&b.effect, |c| c.dropped += 1);
        }
    }
}

/// Emit an effect. Inside a tick it becomes a tick-local [`Burst`] (the strongest
/// [`MAX_BURSTS_PER_TICK`] of a tick are kept); between ticks it goes straight to the pool,
/// so nothing is queued that a snapshot would miss. It writes no simulation state, and what it
/// returns does not depend on the effects table: a name the table does not have is ordinary
/// input (counted, plays nothing). False: refused and counted (a position, strength or pitch
/// that is no number, a position beyond [`MAX_POS`], a name that is empty or longer than
/// [`MAX_NAME`]); nothing that is not finite is ever stored.
pub fn emit(app: &App, e: Emit) -> bool {
    let table = table(&app.world);
    let in_tick = body::in_tick(app);
    let Some(mut pool) = (if in_tick { app.world.runtime_mut::<Pool>() } else { pool_now(&app.world) }) else { return false };
    let Some(burst) = admit(&mut pool, &table, e) else { return false };
    if in_tick {
        enqueue(&mut pool, &mut app.events_mut::<Burst>().0, burst);
    } else {
        // Between ticks the world is at the tick that runs next: a frame now finds it there.
        let tick = app.world.tick;
        pool.at(tick);
        pool.expire(tick, heard_ticks(app));
        pool.keep_direct(tick, burst, &table, tick_seconds(&app.world));
    }
    true
}

/// PostTick, last: the tick's bursts go to the pool, the strongest first; those of a loaded
/// scene's first ticks as `settling`. A burst whose recipe has particles leaves one record of
/// them ([`particles`]): nothing is done per particle here. The emissions of streams are
/// counted (`streamed`) and neither listed nor heard: what a stream sounds like is its loop.
fn collect(app: &mut App) {
    let (tick, heard) = (app.world.tick, heard_ticks(app));
    let mut bursts: Vec<Burst> = {
        let mut queue = app.events_mut::<Burst>();
        if queue.0.is_empty() { Vec::new() } else { queue.0.drain(..).collect() }
    };
    let Some(mut pool) = app.world.runtime_mut::<Pool>() else { return };
    // The frame after this tick finds the world one tick on.
    pool.at(tick);
    pool.expire(tick + 1, heard);
    pool.particles.expire(tick + 1);
    if bursts.is_empty() {
        return;
    }
    for b in strongest(&mut bursts) {
        pool.count(&b.effect, |c| c.dropped += 1);
    }
    let table = table(&app.world);
    let dt = tick_seconds(&app.world);
    // The parts of a scene loaded a moment ago settle: their hits are listed and counted,
    // and no frame plays or draws them. What a script or an agent emits and what is destroyed
    // is heard and seen.
    let settling = pool.may_settle(tick) && pool.settling(tick, table.impact.settle_ticks);
    for (i, b) in bursts.into_iter().enumerate() {
        let settles = settling && matches!(b.source, Source::Impact { .. });
        // The picture shows the world as this tick leaves it when it is at tick + 1.
        let made = if settles || matches!(b.source, Source::Started(_)) {
            0
        } else {
            pool.particles.of_burst(&table, &b, tick + 1, mix(tick, i as u32), dt)
        };
        if matches!(b.source, Source::Stream(_)) {
            pool.count(&b.effect, |c| {
                c.streamed += 1;
                c.particles += u64::from(made);
            });
            continue;
        }
        let effect = if settles { Some(b.effect.clone()) } else { None };
        pool.keep(tick, i as u32, false, b, made);
        if let Some(effect) = effect
            && let Some(w) = pool.waiting.pop()
        {
            pool.settle(w.seq, &effect, Decision::of(BurstOutcome::Settling));
        }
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
}

/// Frame: the sounds of the waiting bursts are started. Only bursts of the last
/// [`heard_ticks`] ticks are heard (every tick a frame of the running engine ran); the bursts
/// of one effect, and bursts that chose the same sound on the same bus, are one sound, the
/// loudest of them; the loudest [`MAX_SOUNDS_PER_FRAME`] are started, all of them quieter by
/// one factor when they add up to more than [`LEVEL_BUDGET`]. Each is a point play of gv_audio
/// at volume = recipe volume × strength and pitch = recipe pitch × burst pitch × jitter.
/// Without audio, or with its output suspended, everything is counted and nothing is started.
/// The hits of a scene that settles are counted and not started.
fn sounds(app: &mut App) {
    let waiting = {
        let Some(mut pool) = pool_now(&app.world) else { return };
        if pool.waiting.is_empty() {
            return;
        }
        std::mem::take(&mut pool.waiting)
    };
    let (now, heard) = (app.world.tick, heard_ticks(app));
    let table = table(&app.world);
    let audible = audio_state(&app.world) == "on";
    let ears = gv_audio::ears(&app.world);
    let mut decided: Vec<Option<Decision>> = Vec::with_capacity(waiting.len());
    let mut candidates: Vec<Candidate> = Vec::new();
    for (at, w) in waiting.iter().enumerate() {
        let b = &w.burst;
        // None: its sound may be started (it is a candidate).
        let outcome: Option<Decision> = 'decide: {
            if Pool::too_old(w.tick, now, heard) {
                break 'decide Some(Decision::of(BurstOutcome::TooOld));
            }
            let Some(recipe) = table.effects.get(&b.effect) else { break 'decide Some(Decision::of(BurstOutcome::Unknown)) };
            let Some(sound) = recipe.def.sound.as_ref().filter(|s| !s.refs.is_empty()) else {
                break 'decide Some(Decision::of(BurstOutcome::Silent));
            };
            if !audible {
                break 'decide Some(Decision::of(BurstOutcome::NoAudio));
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
                    ..Decision::of(BurstOutcome::Inaudible)
                });
            }
            candidates.push(Candidate { at, key: key.clone(), bus: sound.bus, volume, pitch, gain });
            None
        };
        decided.push(outcome);
    }
    // The same sound is started once in a frame, for the loudest burst: the bursts of one
    // effect are one sound, and so are bursts of different effects that chose the same sound
    // on the same bus. Among equally loud ones it is the highest: two parts of one material
    // that hit each other are one sound, the lighter part's, whichever was made first (then
    // the earliest).
    let loud = |c: &Candidate| c.volume * c.gain;
    let effect_of = |c: &Candidate| waiting[c.at].burst.effect.as_str();
    let higher = |a: &Candidate, b: &Candidate| waiting[b.at].burst.pitch.total_cmp(&waiting[a.at].burst.pitch);
    let mut merge = |mut list: Vec<Candidate>, same: &dyn Fn(&Candidate, &Candidate) -> std::cmp::Ordering| {
        list.sort_by(|a, b| same(a, b).then(loud(b).total_cmp(&loud(a))).then(higher(a, b)).then(a.at.cmp(&b.at)));
        let mut winners: Vec<Candidate> = Vec::new();
        for c in list {
            if winners.last().is_some_and(|w| same(w, &c).is_eq()) {
                decided[c.at] = Some(Decision {
                    sound: Some(c.key),
                    volume: Some(c.volume),
                    pitch: Some(c.pitch),
                    gain: Some(c.gain),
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
    // The level budget: what this frame starts adds up to LEVEL_BUDGET at most; a frame that
    // would go over starts all its sounds quieter by the same factor.
    let asked: f32 = winners.iter().take(MAX_SOUNDS_PER_FRAME).map(loud).sum();
    let quieter = if asked > LEVEL_BUDGET { LEVEL_BUDGET / asked } else { 1.0 };
    for (rank, mut c) in winners.into_iter().enumerate() {
        let (outcome, voice) = if rank >= MAX_SOUNDS_PER_FRAME {
            (BurstOutcome::Capped, None)
        } else {
            c.volume *= quieter;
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

/// The pitch of a body of `mass`: (pitch_mass / mass) ^ pitch_power within [`MASS_PITCH`], a
/// light part higher than a heavy one. What has no known mass is as low as it gets.
/// `libm::powf`: the same bits natively and in wasm.
fn mass_pitch(s: &ImpactSettings, mass: Option<f32>) -> f32 {
    let Some(mass) = mass else { return MASS_PITCH.0 };
    let p = libm::powf(s.pitch_mass / mass, s.pitch_power);
    if p.is_finite() { p.clamp(MASS_PITCH.0, MASS_PITCH.1) } else { 1.0 }
}

/// Tick 496: how every body that is awake moves as the tick begins is remembered for the
/// tick's hits ([`unreported`]). The awake bodies are walked, not all of them; in a tick that
/// finds another number of bodies all are (a new body joins the awake ones in its first step).
/// Reads physics, writes the pool: no state.
fn motion(app: &mut App) {
    let tick = app.world.tick;
    let Some(mut pool) = pool_now(&app.world) else { return };
    let Some(st) = app.world.try_resource::<PhysicsState>() else { return };
    let motion = &mut pool.motion;
    motion.begin(tick);
    let bodies = &st.world.bodies;
    let count = bodies.len();
    if motion.counted == Some(count) {
        // The loop of every tick: one pass inside the iterator, one store a body.
        let (stamp, now) = (motion.last, &mut motion.now);
        st.world.islands.active_bodies().for_each(|h| {
            let Some(b) = bodies.get(h) else { return };
            let (v, (index, generation)) = (b.vels(), h.into_raw_parts());
            let moved = Moved { stamp, generation, moving: [v.linvel.x, v.linvel.y, v.angvel] };
            match now.get_mut(index as usize) {
                Some(m) => *m = moved,
                None => {
                    now.resize(index as usize + 1, Moved::default());
                    now[index as usize] = moved;
                }
            }
        });
    } else {
        motion.counted = Some(count);
        for (h, b) in bodies.iter().filter(|(_, b)| !b.is_fixed() && !b.is_sleeping()) {
            let (v, (index, generation)) = (b.linvel(), h.into_raw_parts());
            motion.keep(index, generation, [v.x, v.y, b.angvel()]);
        }
    }
}

/// The part of a hit's impulse that physics did not report with it, N·s (0 or more).
///
/// A slow hit takes two physics steps: the contact brakes the part in one and stops it in the
/// next. `physics.Impact` carries the impulse from the step whose force passed the threshold
/// to the end of the tick (physics.md), so two parts of a hit can be missing:
///
/// - **what the next tick takes**: the tick ended between the two steps, and the bodies still
///   close on each other at the contact. Added in full: the speed they close at there, along
///   the normal, times the mass the contact feels;
/// - **what the step before took**: it braked with a force under the threshold, so with less
///   than threshold × the length of a step. Added when the two closed faster as this tick or
///   the one before began ([`Motion`]) than the impulse so far accounts for, and never more
///   than that bound.
///
/// The mass the contact feels is that of two free bodies at the contact point along the
/// normal (1 / (1/m + arm² / inertia) of each; a fixed or kinematic body is infinitely
/// heavy): for a hit through the centre it is the reduced mass of the rule.
fn unreported(st: &PhysicsState, motion: &Motion, hit: &Impact, tick: u64, bound: f32) -> f32 {
    let (n, p) = (hit.normal, hit.point);
    if !(n.iter().chain(p.iter()).all(|x| x.is_finite()) && hit.impulse.is_finite() && hit.impulse > 0.0) {
        return 0.0;
    }
    // Along the normal from a to b: how fast they close now, how fast they did as this tick
    // and the one before began, and the inverse of the mass the contact feels.
    let (mut now, mut before, mut felt) = (0.0f32, [0.0f32; 2], 0.0f32);
    for (e, sign) in [(hit.a, 1.0f32), (hit.b, -1.0)] {
        let Some(h) = st.body_handle(e) else { continue };
        let Some(b) = st.world.bodies.get(h) else { continue };
        if b.is_fixed() || !b.is_enabled() {
            continue;
        }
        let (c, v, w) = (b.center_of_mass(), b.linvel(), b.angvel());
        let arm = [p[0] - c.x, p[1] - c.y];
        // The velocity of the body's point at the contact, along the normal.
        let along = |m: Moving| (m[0] - m[2] * arm[1]) * n[0] + (m[1] + m[2] * arm[0]) * n[1];
        now += sign * along([v.x, v.y, w]);
        for (back, sum) in before.iter_mut().enumerate() {
            if let Some(then) = tick.checked_sub(back as u64).and_then(|t| motion.at(h.into_raw_parts(), t)) {
                *sum += sign * along(then);
            }
        }
        let mass = b.mass_properties();
        let turn = arm[0] * n[1] - arm[1] * n[0];
        felt += mass.effective_inv_mass.x * n[0] * n[0]
            + mass.effective_inv_mass.y * n[1] * n[1]
            + mass.effective_world_inv_inertia * turn * turn;
    }
    if !(felt.is_finite() && felt > 0.0) {
        return 0.0;
    }
    let next = (now / felt).max(0.0);
    let closing = before[0].max(before[1]) / felt;
    let earlier = (closing - (hit.impulse + next)).clamp(0.0, bound.max(0.0));
    let more = next + earlier;
    if more.is_finite() { more } else { 0.0 }
}

/// PostTick 880: every `physics.Impact` of the tick is weighed and, when it is a hit, heard as
/// the `impact` effect of each of the two materials (docs/systems/effect.md, "Impacts").
///
/// With m the reduced mass of the two (a body without a known mass is infinitely heavy) and I
/// the impulse of the impact: v = I / m is the speed they closed at, E = I² / 2m the energy
/// the hit took. Under `min_speed` it is nothing. strength = sqrt(E / full_energy), at most 1.
/// A pair that made a burst fewer than `refractory_ticks` ago makes another only when it is at
/// least twice as strong. Each of the two entities whose material names an `impact` effect
/// emits it at the contact point, on its own layer, pitched by its own mass, in the direction
/// the hit throws things: along the normal, out of the heavier of the two.
/// An entity without a `body.Body` is made of the default material; a hand makes no sound of
/// its own.
fn impacts(app: &mut App) {
    let hits = app.events::<Impact>();
    if hits.is_empty() {
        return;
    }
    let table = table(&app.world);
    let settings = table.impact;
    let tick = app.world.tick;
    {
        let world = &app.world;
        let Some(materials) = world.try_resource::<Materials>() else { return };
        let Some(mut pool) = world.runtime_mut::<Pool>() else { return };
        let Some(st) = world.try_resource::<PhysicsState>() else { return };
        let (rigids, masses, colliders) = (world.store::<RigidBody>(), world.store::<MassProps>(), world.store::<Collider>());
        // What only a hit that is heard asks for: looked up for the first one (most ticks
        // with impacts have none).
        let mut of_the_heard = None;
        let mut bursts: Vec<Burst> = Vec::new();
        // The length of a physics step, s.
        let step_seconds = {
            let dt = world.try_resource::<gv_core::Time>().map_or(0.0, |t| t.dt);
            let substeps = world.try_resource::<gv_physics::Settings>().map_or(1, |s| s.substeps.max(1));
            if dt.is_finite() && dt > 0.0 { dt / substeps as f32 } else { 0.0 }
        };
        for hit in hits.iter() {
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
            // The whole hit: what physics reported for this tick and what it left out. The
            // force of the step before the reported one was under the pair's threshold.
            let threshold = [hit.a, hit.b].iter().filter_map(|e| colliders.get(*e).and_then(|c| c.impact_threshold)).reduce(f32::min);
            let impulse = hit.impulse + unreported(&st, &pool.motion, hit, tick, threshold.unwrap_or(0.0) * step_seconds);
            let speed = impulse / reduced;
            // NaN is not a speed: the comparison is not negated.
            if !(speed.is_finite() && speed >= settings.min_speed && hit.point.iter().all(|x| x.is_finite())) {
                pool.impacts.soft += 1;
                continue;
            }
            let energy = impulse * impulse / (2.0 * reduced);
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
            let (bodies, layers, hands) =
                of_the_heard.get_or_insert_with(|| (world.store::<Body>(), world.store::<DepthLayer>(), world.store::<Hand>()));
            let mut sounds = false;
            // The way the hit throws things, the same for both bursts: out of the heavier of
            // the two (what has no known mass, the bench, is the heaviest) towards the lighter;
            // between equals from a to b. The normal points from a to b.
            let out = match (ma, mb) {
                (Some(a), Some(b)) if b > a => -1.0f32,
                (Some(_), None) => -1.0,
                _ => 1.0,
            };
            let dir = [hit.normal[0] * out, hit.normal[1] * out];
            for (me, other, mass) in [(hit.a, hit.b, ma), (hit.b, hit.a, mb)] {
                if hands.contains(me) {
                    continue;
                }
                let Some(effect) = body::material_effect(&materials, bodies.get(me), body::IMPACT_EFFECT) else { continue };
                sounds = true;
                // The hit is in one place: what has no depth layer of its own (the bench, a
                // wall) throws its half on the layer of the part that hit it, not on layer 0
                // behind it.
                let layer = layers.get(me).or_else(|| layers.get(other)).map_or(0, |l| l.index);
                // How soft what it hit is: what the impact effect of the other one's material
                // says (a hand, a thing without one: hard).
                let soft = body::material_effect(&materials, bodies.get(other), body::IMPACT_EFFECT)
                    .and_then(|name| table.effects.get(name))
                    .map_or(0.0, |r| r.def.soft);
                let emit = Emit {
                    effect,
                    pos: hit.point,
                    layer,
                    strength,
                    dir,
                    pitch: mass_pitch(&settings, mass),
                    soft,
                    source: Source::Impact { entity: me, other },
                };
                bursts.extend(admit(&mut pool, &table, emit));
            }
            if !sounds {
                pool.impacts.mute += 1;
                continue;
            }
            pool.impacts.heard += 1;
            pool.pairs.insert(pair, (tick, strength));
        }
        // The memory of the chatter rule stays small (it is looked up for every hit): what is
        // past its time goes when the pairs are twice what was left the last time, and a tick
        // that still holds too much starts over.
        if pool.pairs.len() > pool.pairs_room {
            let keep = u64::from(settings.refractory_ticks);
            pool.pairs.retain(|_, (then, _)| tick.saturating_sub(*then) < keep);
            if pool.pairs.len() > MAX_PAIRS {
                pool.pairs.clear();
            }
            pool.pairs_room = (2 * pool.pairs.len()).clamp(PAIRS_ROOM, MAX_PAIRS / 2);
        }
        // What [`emit`] does inside a tick, for all of them at once.
        if !bursts.is_empty() {
            let mut queue = app.events_mut::<Burst>();
            for b in bursts {
                enqueue(&mut pool, &mut queue.0, b);
            }
        }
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
        emit(app, Emit { effect: &effect, pos, layer, strength: 1.0, dir: [0.0, 0.0], pitch, soft: 0.0, source: Source::Destroyed(e) });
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
    /// Its depth layer (default 0): its particles are drawn just in front of the parts of
    /// that layer.
    #[serde(default)]
    layer: i32,
    /// How strong, 0..1 (default 1): its sound plays at the recipe's volume × this, and each
    /// of its particle recipes makes count × this particles (rounded up; none under the
    /// recipe's `from`).
    #[serde(default = "one")]
    strength: f32,
    /// Its direction [x, y] (default [0, 0]: none), each within ±1e6; kept as a unit vector.
    /// Its particles fly within their recipe's `spread` around it (up without one).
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
    /// Its loop (none: a stream of it has no sound of its own).
    #[serde(default, rename = "loop")]
    looped: Option<LoopDef>,
    /// How soft what sounds like this is, 0..1 (default 0: hard): as the `impact` effect of
    /// a material, a hit on it throws that much less of the `hard` particle recipes of what
    /// hit it.
    #[serde(default, deserialize_with = "check::de_soft")]
    soft: f32,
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
        Emit {
            effect: &p.effect,
            pos: p.pos,
            layer: p.layer,
            strength: p.strength,
            dir: p.dir,
            pitch: p.pitch,
            soft: 0.0,
            source: Source::Api,
        },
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
    let stats = pool_now(&app.world).and_then(|p| p.by_effect.get(name).copied()).unwrap_or_default();
    results::EffectInfo {
        name: name.to_string(),
        doc: recipe.def.doc.clone(),
        file: recipe.file.clone(),
        package: recipe.package.clone(),
        sound: recipe.def.sound.clone(),
        particles: recipe.def.particles.clone(),
        looped: recipe.def.looped.clone(),
        soft: recipe.def.soft,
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
                looped: r.def.looped.as_ref().map(|l| l.sound.clone()),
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
        // No name of an effect is longer than MAX_NAME: nothing is like a longer one.
        let similar = if p.name.len() <= MAX_NAME {
            gv_core::registry::similar(&p.name, table.effects.keys().map(String::as_str))
        } else {
            Vec::new()
        };
        return Err(ApiError::new(gv_core::codes::NOT_FOUND, format!("{M}: no effect '{}'", check::clip(&p.name)))
            .hint("effect.list lists the effects; effect.define adds one")
            .with("similar", json!(similar)));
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
    let Some(pool) = pool_now(&app.world) else { return Err(ApiError::internal(format!("{M}: no effect pool"))) };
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
    let streams = stream::stats(app);
    let Some(pool) = pool_now(&app.world) else { return Err(ApiError::internal("effect.stats: no effect pool")) };
    Ok(results::EffectStats {
        total: pool.total,
        refused: pool.refused,
        effects: pool.by_effect.clone(),
        impacts: pool.impacts,
        particles: pool.particles.stats(app.world.tick),
        streams,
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
    let def = canonical(
        EffectDef { doc: p.doc, sound: p.sound, particles: p.particles, looped: p.looped, soft: p.soft },
        app.world.runtime::<Assets>().as_deref(),
    )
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
        reg.defined.insert(p.name.clone(), recipe.clone());
    }
    Ok(results::EffectDefined { replaced, effect: info_of(app, &p.name, &recipe) })
}

fn register_api(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "effect.emit",
        spec(
            "effect",
            "Emit an effect at a place: its sound is heard and its particles are seen there (the reply is the same whatever the effect \
             is; of the bursts emitted between ticks at most 64 wait for a frame, the weakest give way and are counted as dropped)",
        )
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
            "One effect: its sound (canonical keys of the variants, volume, pitch, jitter), particles, loop, where it is from, who uses it",
        )
        .host()
        .returns::<results::EffectInfo>()
        .example(json!({"name": "impact_metal"})),
        info,
    );
    api.add(
        "effect.recent",
        spec(
            "effect",
            "The last bursts (256 kept): tick, effect, place, strength, pitch, what emitted it, its particles, and what became of its sound",
        )
            .host()
            .returns::<results::EffectRecent>()
            .example(json!({"limit": 8})),
        recent,
    );
    api.add(
        "effect.stats",
        spec(
            "effect",
            "Counters of bursts, in all and per effect (played, merged, capped, too old, no audio), of impacts, particles and streams",
        )
        .host()
        .returns::<results::EffectStats>()
        .example(json!({})),
        stats,
    );
    api.add(
        "effect.define",
        spec("effect", "Add or replace an effect until a table file is read again (it is not state: no snapshot or save holds it)")
            .control_only()
            .no_rollback()
            .returns::<results::EffectDefined>()
            .example(json!({"name": "ping", "sound": {"ref": "synth:clink?freq=3200", "volume": 0.5}, "doc": "a test tone"})),
        define,
    );
    stream::register_api(app);
}

/// Effects. Add after [`crate::body::BodyPlugin`] (it plays what bodies announce).
pub struct EffectPlugin;

impl Plugin for EffectPlugin {
    fn name(&self) -> &'static str {
        "effect"
    }
    fn build(&self, app: &mut App) {
        app.world.register::<Stream>(
            "An effect that runs on this entity: {effect, on, strength, pitch, rate, offset, dir, drive?}. While `on`, every tick emits its particles (`rate` a second) at the entity's pose and a frame holds the effect's loop there; a stream seen to turn on plays the effect's sound once. Switch it with entity.set / entity.patch; effect.streams lists them.",
        );
        app.world.insert_runtime(Registry::default());
        app.world.insert_runtime(Pool::default());
        app.add_event::<Burst>();
        // Registered by the plugins that send them; here too, so that the systems below never
        // ask for a queue that is not there.
        app.add_event::<Impact>();
        app.add_event::<body::Announced>();
        app.add_system(Stage::Tick, "effect.motion", ORDER_MOTION, motion);
        app.add_system(Stage::PostTick, "effect.impacts", ORDER_IMPACTS, impacts);
        app.add_system(Stage::PostTick, "effect.destroyed", ORDER_DESTROYED, destroyed);
        app.add_system(Stage::PostTick, "effect.streams", stream::ORDER_STREAMS, stream::emit_system);
        app.add_system(Stage::PostTick, "effect.collect", ORDER_COLLECT, collect);
        app.add_system(Stage::Frame, "effect.sounds", ORDER_SOUNDS, sounds);
        app.add_system(Stage::Frame, "effect.loops", stream::ORDER_LOOPS, stream::loops_system);
        app.add_system(Stage::Frame, "effect.particles", particles::ORDER_PARTICLES, particles::feed_system);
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
