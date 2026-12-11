//! Streams: effects that run (docs/systems/effect.md, "Streams").
//!
//! `effect.Stream` is a component, and the only state of the effect plugin: an effect that is
//! on, on an entity. Everything else is derived from it:
//!
//! - **A tick emits.** `effect.streams` (PostTick [`ORDER_STREAMS`]) emits, for every stream
//!   that is on, the bursts of this tick: n = floor((tick + 1) × rate × dt + phase) -
//!   floor(tick × rate × dt + phase), the phase from the entity. There is no accumulator and the
//!   system never writes the component: a machine with running streams writes no state. An
//!   emission makes particles only.
//! - **A stream seen to turn on** plays the sound of its effect once. "Seen" is a memory of the
//!   pool (which streams were on in the last tick), never state: after a restore or a scene that
//!   replaced the world, the streams that are on were not seen to turn on.
//! - **A frame holds the loop.** `effect.loops` (Frame [`ORDER_LOOPS`], before `audio.update`)
//!   holds, through gv_audio's held loops, the loop of every stream that is on, from state, in
//!   every frame: a restore, a skipped frame or a scene load needs no bookkeeping. Not while the
//!   simulation is paused. The `drive` of a stream (a number of one of the entity's components)
//!   is read here and only here, for the [`MAX_DRIVEN`] loudest loops in earshot.
use super::{Burst, Emit, Pool, Source, Table, admit, audio_state, check as fx, enqueue, pool_now, table, tick_seconds};
use crate::build::{rotate, to_world};
use crate::results::{self, DriveRow, LoopRow, LoopState, StreamRow, StreamStats};
use gv_audio::{AudioRuntime, Hold};
use gv_core::{ApiError, App, Component, Deserialize, Entity, JsonSchema, ReflectError, Serialize, Transform2D, World, json, spec};
use gv_physics::DepthLayer;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// PostTick: the streams emit when the poses of the tick are final (`physics.writeback` 510
/// and `build.follow` 520 are Tick systems) and the tick's scripts ran and its destroyed
/// bodies are gone (`script.signals` 900, `body.remove` 910), before `effect.collect`.
pub const ORDER_STREAMS: i32 = 920;
/// Frame: the loops are held after the sounds of the bursts were started (-950), before
/// `audio.update` (-900) makes it so.
pub const ORDER_LOOPS: i32 = -940;
/// Most emissions a second.
pub const MAX_RATE: f32 = 60.0;
/// Most emissions of one stream in one tick (a world whose tick is longer than 1/15 s gets
/// fewer than its rate asks for; counted `over_rate`).
pub const MAX_EMISSIONS_PER_TICK: u64 = 4;
/// Loops whose drive a frame reads at most: the loudest in earshot before the drive, twice
/// what gv_audio gives a voice ([`gv_audio::MAX_HELD_VOICES`]), so that it chooses among them
/// by what they sound like with their drives.
pub const MAX_DRIVEN: usize = 2 * gv_audio::MAX_HELD_VOICES;
/// The offset of a stream is within this of the entity's origin on each axis, metres.
pub const MAX_OFFSET: f32 = 100.0;
/// Most bytes of the name of a drive's component.
pub const MAX_COMPONENT: usize = 128;
/// Most bytes of a drive's pointer.
pub const MAX_POINTER: usize = 256;
/// The largest scale of a drive.
pub const MAX_SCALE: f32 = 1.0e9;
/// (component, pointer) pairs a warning is remembered for.
const MAX_WARNED: usize = 64;

// ------------------------------------------------------------------------------------ the component

/// What a stream may say: every rule is enforced when the component is read (entity.spawn /
/// set / patch, scenes, kinds, snapshots, saves).
mod check {
    use super::*;
    use serde::{Deserializer, de::Error as _};

    fn de_range<'de, D: Deserializer<'de>>(d: D, what: &str, lo: f32, hi: f32) -> Result<f32, D::Error> {
        fx::range(what, f32::deserialize(d)?, lo, hi).map_err(D::Error::custom)
    }
    fn de_pair<'de, D: Deserializer<'de>>(d: D, what: &str, lo: f32, hi: f32) -> Result<[f32; 2], D::Error> {
        let v = <[f32; 2]>::deserialize(d)?;
        for x in v {
            fx::range(what, x, lo, hi).map_err(D::Error::custom)?;
        }
        Ok(v)
    }
    pub fn de_effect<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        let s = String::deserialize(d)?;
        if !s.is_empty() && s.len() <= super::super::MAX_NAME {
            Ok(s)
        } else {
            Err(D::Error::custom(format!(
                "effect must be the name of an effect, 1..={} bytes (effect.list lists them), got {} bytes",
                super::super::MAX_NAME,
                s.len()
            )))
        }
    }
    pub fn de_strength<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        de_range(d, "strength", 0.0, 1.0)
    }
    pub fn de_pitch<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        de_range(d, "pitch", 0.05, 8.0)
    }
    pub fn de_rate<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        de_range(d, "rate (emissions a second)", 0.0, MAX_RATE)
    }
    pub fn de_offset<'de, D: Deserializer<'de>>(d: D) -> Result<[f32; 2], D::Error> {
        de_pair(d, "offset (each of [x, y], metres in the entity's frame)", -MAX_OFFSET, MAX_OFFSET)
    }
    pub fn de_dir<'de, D: Deserializer<'de>>(d: D) -> Result<[f32; 2], D::Error> {
        de_pair(d, "dir (each of [x, y] in the entity's frame)", -1.0e6, 1.0e6)
    }
    pub fn de_scale<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        de_range(d, "scale", -MAX_SCALE, MAX_SCALE)
    }
    pub fn de_pitches<'de, D: Deserializer<'de>>(d: D) -> Result<[f32; 2], D::Error> {
        de_pair(d, "pitch (each of [at level 0, at level 1])", 0.05, 8.0)
    }
    pub fn de_volumes<'de, D: Deserializer<'de>>(d: D) -> Result<[f32; 2], D::Error> {
        de_pair(d, "volume (each of [at level 0, at level 1])", 0.0, 4.0)
    }
    pub fn de_component<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        let s = String::deserialize(d)?;
        if !s.is_empty() && s.len() <= MAX_COMPONENT {
            Ok(s)
        } else {
            Err(D::Error::custom(format!(
                "component must be the name of a component, 1..={MAX_COMPONENT} bytes (\"physics.Velocity\"), got {} bytes",
                s.len()
            )))
        }
    }
    pub fn de_pointer<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        let s = String::deserialize(d)?;
        if s.len() > MAX_POINTER {
            return Err(D::Error::custom(format!("pointer is {} bytes, {MAX_POINTER} at most", s.len())));
        }
        if s.is_empty() || s.starts_with('/') {
            Ok(s)
        } else {
            Err(D::Error::custom(format!(
                "pointer must be a JSON pointer (\"/angvel\", or \"\" for a component that is a number), got '{}'",
                fx::clip(&s)
            )))
        }
    }
}

fn one() -> f32 {
    1.0
}
fn ones() -> [f32; 2] {
    [1.0, 1.0]
}
fn up() -> [f32; 2] {
    [0.0, 1.0]
}

/// What drives the loop of a stream: a number of one of the entity's own components. The
/// level is |the number| × `scale`, kept within 0..1; the loop's pitch and volume are
/// multiplied by the mix of their two ends at that level, and the opacity of its glow (its
/// effect's `held` recipes) by the volume's. Read by frames only, never by a tick.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Drive {
    /// The component of this entity that holds the number, by name ("physics.Velocity"),
    /// 1..128 bytes. One the entity does not have (or nobody registered) reads as level 0.
    #[serde(deserialize_with = "check::de_component")]
    pub component: String,
    /// The JSON pointer of the number in it ("/angvel"), 256 bytes at most. One that leads
    /// nowhere or to something that is not a number reads as level 0.
    #[serde(deserialize_with = "check::de_pointer")]
    pub pointer: String,
    /// What the number is multiplied by to give the level (default 1; within ±1e9): 1 / the
    /// value at which the loop is at its upper end.
    #[serde(default = "one", deserialize_with = "check::de_scale")]
    pub scale: f32,
    /// The pitch factor [at level 0, at level 1], each 0.05..8 (default [1, 1]).
    #[serde(default = "ones", deserialize_with = "check::de_pitches")]
    pub pitch: [f32; 2],
    /// The volume factor [at level 0, at level 1], each 0..4 (default [1, 1]); its glow's
    /// opacity is multiplied by it too (a lamp's glow follows its volts).
    #[serde(default = "ones", deserialize_with = "check::de_volumes")]
    pub volume: [f32; 2],
}

/// `effect.Stream`: an effect that runs on this entity. Minimal form: `{"effect": "arc",
/// "on": true}`. While it is on, every tick emits the effect's particles at the entity's pose
/// (`rate` times a second) and every frame holds there the effect's loop and what its `held`
/// particle recipes show (a glow); a stream seen to turn on plays the effect's sound once.
/// Switch it with entity.set / entity.patch (`/on`).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Stream {
    /// The effect, by name (`effect.list`), 1..64 bytes. One the table does not have does
    /// nothing.
    #[serde(deserialize_with = "check::de_effect")]
    pub effect: String,
    /// It runs (default false).
    #[serde(default)]
    pub on: bool,
    /// How strong, 0..1 (default 1): the particles of an emission and the loop's volume are
    /// scaled by it.
    #[serde(default = "one", deserialize_with = "check::de_strength")]
    pub strength: f32,
    /// Pitch factor of its loop and of its start sound, 0.05..8 (default 1).
    #[serde(default = "one", deserialize_with = "check::de_pitch")]
    pub pitch: f32,
    /// Emissions a second, 0..60 (default 0: none; its loop sounds and its glow is held all
    /// the same). Each is a burst of the effect's particles (those of its `held` recipes left
    /// out: a stream holds them in every frame, whatever its rate).
    #[serde(default, deserialize_with = "check::de_rate")]
    pub rate: f32,
    /// Where it emits and sounds, [x, y] m in the entity's frame, each within ±100 (default
    /// [0, 0]).
    #[serde(default, deserialize_with = "check::de_offset")]
    pub offset: [f32; 2],
    /// The direction of its emissions, [x, y] in the entity's frame (default [0, 1]; [0, 0]:
    /// none). It turns with the entity and is kept as a unit vector.
    #[serde(default = "up", deserialize_with = "check::de_dir")]
    pub dir: [f32; 2],
    /// What drives its loop (none: the loop plays at the stream's strength and pitch).
    #[serde(default)]
    pub drive: Option<Drive>,
}
impl Component for Stream {
    const NAME: &'static str = "effect.Stream";
}

// ------------------------------------------------------------------------------------ the memory

/// What the pool remembers of the streams between ticks. Runtime, never state: a restore or a
/// scene that replaced the world forgets all of it but the totals.
#[derive(Default)]
pub(crate) struct Memory {
    /// The streams that were on when the last tick looked, by entity (or what
    /// [`Memory::prime`] found in a world that just came): a stream that is on and not in it
    /// turned on.
    was_on: Vec<Entity>,
    /// `was_on` says nothing (the world went back without a restore): the next look only
    /// learns, and no stream counts as having turned on.
    learn: bool,
    /// Emissions per stream since the pool was last emptied.
    emissions: BTreeMap<Entity, u64>,
    total_emissions: u64,
    over_rate: u64,
    started: u64,
    drive_faults: u64,
    /// The (component, pointer) pairs a warning was written for.
    warned: BTreeSet<(String, String)>,
}

impl Memory {
    /// The world went back without a restore: the next tick only learns which streams are on.
    pub(super) fn forget(&mut self) {
        self.was_on.clear();
        self.learn = true;
        self.emissions.clear();
    }

    /// A world just came (a restore, a scene that replaced the one before): the streams that
    /// are on in it were not seen to turn on, so none of them plays its start sound.
    pub(super) fn prime(&mut self, world: &World) {
        self.was_on = world.store::<Stream>().iter().filter(|(_, s)| s.on).map(|(e, _)| e).collect();
        self.was_on.sort_unstable();
        self.learn = false;
    }
}

/// How many emissions a stream of `rate` on entity `e` makes in `tick`: the whole numbers
/// that (tick × rate × dt + phase) passes in it. No state: the same for the same tick whatever
/// ran before, and two entities are out of step by their phases.
pub fn emissions(tick: u64, e: Entity, rate: f32, dt: f64) -> u64 {
    let per_tick = f64::from(rate) * dt;
    if !(per_tick > 0.0 && per_tick.is_finite()) {
        return 0;
    }
    let phase = (super::mix(e.to_bits(), 0x5354_5245) >> 11) as f64 / (1u64 << 53) as f64;
    let (from, to) = (tick as f64 * per_tick + phase, (tick + 1) as f64 * per_tick + phase);
    let n = to.floor() - from.floor();
    if n >= 1.0 { n as u64 } else { 0 }
}

/// PostTick [`ORDER_STREAMS`]: every stream that is on emits the bursts of this tick at the
/// entity's pose (with `offset`, `dir` turned with it, on its depth layer), and one that was not
/// on in the last tick plays the sound of its effect once. Reads the components and writes the
/// pool and the tick's burst queue: no state, and never the component.
pub(crate) fn emit_system(app: &mut App) {
    let world = &app.world;
    let streams = world.store::<Stream>();
    let Some(mut pool) = world.runtime_mut::<Pool>() else { return };
    if streams.is_empty() {
        // Nothing runs: only that is remembered.
        if !pool.streams.was_on.is_empty() {
            pool.streams.was_on.clear();
        }
        pool.streams.learn = false;
        return;
    }
    let (tick, dt) = (world.tick, f64::from(tick_seconds(world)));
    let mut memory = std::mem::take(&mut pool.streams);
    let learning = memory.learn;
    let mut on_now: Vec<Entity> = Vec::with_capacity(memory.was_on.len());
    let mut bursts: Vec<Burst> = Vec::new();
    let mut table: Option<Arc<Table>> = None;
    let (transforms, layers) = (world.store::<Transform2D>(), world.store::<DepthLayer>());
    for (e, s) in streams.iter() {
        if !s.on {
            continue;
        }
        on_now.push(e);
        let asked = emissions(tick, e, s.rate, dt);
        let started = !learning && memory.was_on.binary_search(&e).is_err();
        if asked == 0 && !started {
            continue;
        }
        // A stream without a pose is nowhere.
        let Some(t) = transforms.get(e) else { continue };
        let (pos, dir) = (to_world(t, s.offset), rotate(s.dir, t.rot));
        let layer = layers.get(e).map_or(0, |l| l.index);
        let table = table.get_or_insert_with(|| super::table(world));
        let burst = |source| Emit { effect: &s.effect, pos, layer, strength: s.strength, dir, pitch: s.pitch, soft: 0.0, source };
        if started {
            memory.started += 1;
            bursts.extend(admit(&mut pool, table, burst(Source::Started(e))));
        }
        let n = asked.min(MAX_EMISSIONS_PER_TICK);
        memory.over_rate += asked - n;
        if n > 0 {
            memory.total_emissions += n;
            *memory.emissions.entry(e).or_default() += n;
            for _ in 0..n {
                bursts.extend(admit(&mut pool, table, burst(Source::Stream(e))));
            }
        }
    }
    on_now.sort_unstable();
    // The memory of the emissions holds the streams there are and not much more.
    if memory.emissions.len() > 2 * streams.len() + 64 {
        memory.emissions.retain(|e, _| streams.contains(*e));
    }
    memory.was_on = on_now;
    memory.learn = false;
    pool.streams = memory;
    if !bursts.is_empty() {
        let mut queue = app.events_mut::<Burst>();
        for b in bursts {
            enqueue(&mut pool, &mut queue.0, b);
        }
    }
}

// ------------------------------------------------------------------------------------ the loops

/// The key of a stream's held loop: the entity's bits under a mask of this plugin.
pub fn loop_key(e: Entity) -> u64 {
    e.to_bits() ^ 0x6566_6665_6374_2E53
}

/// The level of a drive now, 0..1, or 0 and why there is no number.
fn read_drive(world: &World, e: Entity, d: &Drive) -> (f32, Option<String>) {
    // (only what is on the pointer's path is read: a frame reads up to 32 of these, and a
    // component may hold a great deal beside the number, a script's `vars` for one)
    let at = match world.get_json_at(e, &d.component, &d.pointer) {
        Ok(Some(v)) => v,
        Ok(None) => return (0.0, Some(format!("nothing is at '{}' in {}", fx::clip(&d.pointer), fx::clip(&d.component)))),
        Err(ReflectError::UnknownComponent { .. }) => return (0.0, Some(format!("no component is called '{}'", fx::clip(&d.component)))),
        Err(ReflectError::MissingComponent { .. }) => return (0.0, Some(format!("the entity has no {}", fx::clip(&d.component)))),
        Err(other) => return (0.0, Some(other.to_string())),
    };
    match at.as_f64().filter(|x| x.is_finite()) {
        Some(x) => {
            let level = (x.abs() * f64::from(d.scale).abs()).clamp(0.0, 1.0);
            (if level.is_finite() { level as f32 } else { 0.0 }, None)
        }
        None => (0.0, Some(format!("'{}' in {} is not a number", fx::clip(&d.pointer), fx::clip(&d.component)))),
    }
}

fn mix_ends(ends: [f32; 2], level: f32) -> f32 {
    ends[0] + (ends[1] - ends[0]) * level
}

/// What a stream's glow (the sprites of its effect's `held` recipes) is drawn at: its drive's
/// volume factor at the level now (1 without a drive), 0..4. A lamp whose stream is driven by
/// its volts glows as brightly as it is lit: the same number that makes a loop louder makes a
/// glow brighter. Read by frames only.
pub(super) fn glow(world: &World, e: Entity, s: &Stream) -> f32 {
    match &s.drive {
        Some(d) => mix_ends(d.volume, read_drive(world, e, d).0).clamp(0.0, 4.0),
        None => 1.0,
    }
}

/// A stream that is on, has a loop and is in earshot: what a frame may hold.
struct Candidate<'a> {
    entity: Entity,
    stream: &'a Stream,
    looped: &'a super::LoopDef,
    pos: [f32; 2],
    gain: f32,
    /// How loud it is before its drive: loop volume × strength × gain.
    base: f32,
}

/// The loops a frame may hold, the loudest first (before their drives; equally loud ones by
/// entity), [`MAX_DRIVEN`] at most, and how many more were in earshot.
fn candidates<'a>(
    world: &World,
    streams: &'a gv_core::Store<Stream>,
    table: &'a Table,
    ears: Option<&gv_audio::Ears>,
) -> (Vec<Candidate<'a>>, Vec<Entity>) {
    let transforms = world.store::<Transform2D>();
    let mut list: Vec<Candidate<'a>> = Vec::new();
    for (entity, stream) in streams.iter() {
        if !stream.on {
            continue;
        }
        let Some(looped) = table.effects.get(&stream.effect).and_then(|r| r.def.looped.as_ref()) else { continue };
        let Some(t) = transforms.get(entity) else { continue };
        let pos = to_world(t, stream.offset);
        let (gain, _) = gv_audio::hear(ears, pos);
        let base = looped.volume * stream.strength * gain;
        // Out of earshot, or silent whatever its drive says.
        if base.is_nan() || base <= 0.0 {
            continue;
        }
        list.push(Candidate { entity, stream, looped, pos, gain, base });
    }
    list.sort_by(|a, b| b.base.total_cmp(&a.base).then(a.entity.cmp(&b.entity)));
    let beyond = if list.len() > MAX_DRIVEN { list.split_off(MAX_DRIVEN).into_iter().map(|c| c.entity).collect() } else { Vec::new() };
    (list, beyond)
}

/// What the loops of a frame may add up to: the sum of volume × the listener's gain over the
/// [`gv_audio::MAX_HELD_VOICES`] loudest. When they ask for more, every loop is held quieter
/// by the same factor (the budget over what they ask), as the sounds a frame starts are
/// ([`super::LEVEL_BUDGET`]): loops of one sound that start in one frame are in phase and add
/// up like one louder loop, so their sum is what must stay under the knee of the mixer's
/// limiter. A shipped loop peaks at 0.43 of its volume: at the budget, 0.32.
pub const LOOP_BUDGET: f32 = 0.75;

/// What `levels` (volume × gain of every loop a frame may hold) ask for together, and the
/// factor the budget leaves them.
fn budget(mut levels: Vec<f32>) -> (f32, f32) {
    levels.retain(|l| *l > 0.0);
    levels.sort_by(|a, b| b.total_cmp(a));
    let asked: f32 = levels.iter().take(gv_audio::MAX_HELD_VOICES).sum();
    (asked, if asked > LOOP_BUDGET { LOOP_BUDGET / asked } else { 1.0 })
}

/// What a candidate is held at with its drive: (volume, pitch, level, fault).
fn driven(world: &World, c: &Candidate) -> (f32, f32, Option<(f32, Option<String>)>) {
    let read = c.stream.drive.as_ref().map(|d| read_drive(world, c.entity, d));
    let (vf, pf) = match (&c.stream.drive, &read) {
        (Some(d), Some((level, _))) => (mix_ends(d.volume, *level), mix_ends(d.pitch, *level)),
        _ => (1.0, 1.0),
    };
    let volume = (c.looped.volume * c.stream.strength * vf).clamp(0.0, 4.0);
    let pitch = (c.looped.pitch * c.stream.pitch * pf).clamp(0.05, 8.0);
    (volume, pitch, read)
}

/// Frame [`ORDER_LOOPS`]: the loop of every stream that is on is held where the entity is, at
/// volume = loop volume × strength × the drive's volume × what the level budget leaves
/// ([`LOOP_BUDGET`]) and pitch = loop pitch × the stream's pitch × the drive's pitch. Derived
/// from state in every frame; gv_audio starts, follows and fades the voices. While the
/// simulation is paused nothing is held (the loops fade out and come back). The drive is read
/// for the [`MAX_DRIVEN`] loudest loops in earshot only.
pub(crate) fn loops_system(app: &mut App) {
    if app.control.paused {
        return;
    }
    let world = &app.world;
    let streams = world.store::<Stream>();
    if streams.is_empty() || !world.has_runtime::<AudioRuntime>() {
        return;
    }
    let table = table(world);
    let ears = gv_audio::ears(world);
    let (list, _) = candidates(world, &streams, &table, ears.as_ref());
    if list.is_empty() {
        return;
    }
    let mut faults: Vec<(&Drive, String)> = Vec::new();
    let held: Vec<(f32, f32)> = list
        .iter()
        .map(|c| {
            let (volume, pitch, read) = driven(world, c);
            if let (Some(d), Some((_, Some(why)))) = (&c.stream.drive, read) {
                faults.push((d, why));
            }
            (volume, pitch)
        })
        .collect();
    let (_, scale) = budget(held.iter().zip(&list).map(|(h, c)| h.0 * c.gain).collect());
    for (c, (volume, pitch)) in list.iter().zip(held) {
        let l = c.looped;
        gv_audio::hold(
            app,
            loop_key(c.entity),
            Hold { sound: &l.sound, pos: c.pos, volume: volume * scale, pitch, bus: l.bus, fade_in: l.fade_in, fade_out: l.fade_out },
        );
    }
    if faults.is_empty() {
        return;
    }
    let Some(mut pool) = world.runtime_mut::<Pool>() else { return };
    let memory = &mut pool.streams;
    memory.drive_faults += faults.len() as u64;
    for (d, why) in faults {
        if memory.warned.len() >= MAX_WARNED || memory.warned.contains(&(d.component.clone(), d.pointer.clone())) {
            continue;
        }
        memory.warned.insert((d.component.clone(), d.pointer.clone()));
        log::warn!(
            target: "effect",
            "the drive of an effect.Stream reads no number: {why}; its level counts as 0 (effect.streams shows every stream's drive; one warning for this component and pointer)"
        );
    }
}

// ------------------------------------------------------------------------------------ API

/// The streams of `effect.stats`.
pub(super) fn stats(app: &App) -> StreamStats {
    let streams = app.world.store::<Stream>();
    let on = streams.iter().filter(|(_, s)| s.on).count();
    let Some(pool) = app.world.runtime::<Pool>() else { return StreamStats { streams: streams.len(), on, ..StreamStats::default() } };
    let m = &pool.streams;
    StreamStats {
        streams: streams.len(),
        on,
        emissions: m.total_emissions,
        over_rate: m.over_rate,
        started: m.started,
        drive_faults: m.drive_faults,
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StreamsParams {
    /// Only the stream of this entity.
    #[serde(default)]
    entity: Option<Entity>,
    /// Most streams to list, 1..1024 (default 256), by entity.
    #[serde(default)]
    limit: Option<u32>,
}

/// `effect.streams`: every stream as it is now, derived from state the way the frame does it
/// (the drive is read for every stream listed), and what the mixer holds.
fn streams_api(app: &mut App, p: StreamsParams) -> Result<results::EffectStreams, ApiError> {
    const M: &str = "effect.streams";
    let limit = p.limit.unwrap_or(256);
    if !(1..=1024).contains(&limit) {
        return Err(ApiError::invalid(format!("{M}: limit must be 1..=1024, got {limit}")).hint("leave it out for the first 256"));
    }
    let world = &app.world;
    if let Some(e) = p.entity
        && !world.has::<Stream>(e)
    {
        return Err(ApiError::new(gv_core::codes::NOT_FOUND, format!("{M}: {e} has no effect.Stream")).hint(
            "leave `entity` out to list every stream; entity.set {entity, components: {\"effect.Stream\": {effect, on}}} makes one",
        ));
    }
    let paused = app.control.paused;
    let audio = audio_state(world);
    let table = table(world);
    let ears = gv_audio::ears(world);
    let streams = world.store::<Stream>();
    let (list, beyond) = candidates(world, &streams, &table, ears.as_ref());
    // What each candidate would be held at, and which of them gv_audio would give a voice:
    // the loudest by volume × gain.
    let loud: Vec<f32> = list.iter().map(|c| driven(world, c).0 * c.gain).collect();
    let mut by_loudness: Vec<usize> = (0..list.len()).filter(|i| loud[*i] > 0.0).collect();
    by_loudness.sort_by(|a, b| loud[*b].total_cmp(&loud[*a]).then(list[*a].entity.cmp(&list[*b].entity)));
    let voiced: BTreeSet<Entity> = by_loudness.iter().take(gv_audio::MAX_HELD_VOICES).map(|i| list[*i].entity).collect();
    let (asked, scale) = budget(loud);
    let (transforms, layers) = (world.store::<Transform2D>(), world.store::<DepthLayer>());
    let runtime = world.runtime::<AudioRuntime>();
    let pool = pool_now(world);
    let mut entities: Vec<Entity> = streams.entities().to_vec();
    entities.sort_unstable();
    let (total, on) = (entities.len(), streams.iter().filter(|(_, s)| s.on).count());
    let mut rows = Vec::new();
    let mut sounding = 0;
    for e in entities {
        let Some(s) = streams.get(e) else { continue };
        let voice = runtime.as_ref().and_then(|rt| rt.held_voice(loop_key(e)));
        sounding += usize::from(voice.is_some());
        if p.entity.is_some_and(|only| only != e) || rows.len() >= limit as usize {
            continue;
        }
        let recipe = table.effects.get(&s.effect);
        let pose = transforms.get(e);
        let pos = pose.map(|t| to_world(t, s.offset));
        let dir = pose.map_or([0.0, 0.0], |t| super::unit(rotate(s.dir, t.rot)));
        let drive = s.drive.as_ref().map(|d| {
            let (level, fault) = read_drive(world, e, d);
            let glow = mix_ends(d.volume, level).clamp(0.0, 4.0);
            DriveRow { component: d.component.clone(), pointer: d.pointer.clone(), level, glow, fault }
        });
        let looped = recipe.and_then(|r| r.def.looped.as_ref()).map(|l| {
            let level = drive.as_ref().map_or(0.0, |d| d.level);
            let (vf, pf) = s.drive.as_ref().map_or((1.0, 1.0), |d| (mix_ends(d.volume, level), mix_ends(d.pitch, level)));
            let volume = (l.volume * s.strength * vf).clamp(0.0, 4.0);
            let pitch = (l.pitch * s.pitch * pf).clamp(0.05, 8.0);
            let gain = pos.map_or(0.0, |at| gv_audio::hear(ears.as_ref(), at).0);
            let would = if !s.on {
                LoopState::Off
            } else if pos.is_none() {
                LoopState::Unplaced
            } else if gain.is_nan() || gain <= 0.0 {
                LoopState::OutOfEarshot
            } else if volume.is_nan() || volume <= 0.0 {
                LoopState::Silent
            } else if beyond.contains(&e) || !voiced.contains(&e) {
                LoopState::Capped
            } else {
                LoopState::Held
            };
            // The budget is shared by the loops that ask for a voice.
            let volume = if matches!(would, LoopState::Held | LoopState::Capped) { volume * scale } else { volume };
            let state = match would {
                LoopState::Off | LoopState::Unplaced => would,
                _ if voice.is_some() => LoopState::Held,
                _ if audio != "on" => LoopState::NoAudio,
                _ if paused => LoopState::Paused,
                LoopState::Held => LoopState::Waiting,
                other => other,
            };
            LoopRow { sound: l.sound.clone(), state, would, volume, pitch, gain, voice }
        });
        rows.push(StreamRow {
            entity: e,
            effect: s.effect.clone(),
            known: recipe.is_some(),
            on: s.on,
            strength: s.strength,
            pitch: s.pitch,
            rate: s.rate,
            pos,
            dir,
            layer: layers.get(e).map_or(0, |l| l.index),
            emissions: pool.as_ref().and_then(|p| p.streams.emissions.get(&e).copied()).unwrap_or(0),
            drive,
            looped,
        });
    }
    Ok(results::EffectStreams {
        streams: rows,
        total,
        on,
        held: sounding,
        paused,
        audio: audio.to_string(),
        max_held: gv_audio::MAX_HELD_VOICES,
        max_driven: MAX_DRIVEN,
        asked,
        budget: LOOP_BUDGET,
        tick: world.tick,
    })
}

pub(super) fn register_api(app: &mut App) {
    app.api.add(
        "effect.streams",
        spec(
            "effect",
            "The effect.Stream of every entity: effect, on, strength, emissions, the level of its drive, and its loop (held, paused, capped, out of earshot)",
        )
        .host()
        .returns::<results::EffectStreams>()
        .example(json!({})),
        streams_api,
    );
}
