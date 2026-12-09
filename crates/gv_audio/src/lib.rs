//! # gv_audio — mixer, decoders, procedural sounds, `audio.*` API (platform-agnostic)
//!
//! - The main thread owns [`AudioRuntime`] (a runtime resource): the sound bank, a mirror of the
//!   voices, and the command side of the mixer. Commands go to the mixer through a lock-free
//!   SPSC ring; voice-end events come back through another ring.
//! - The platform audio callback (CoreAudio thread natively, ScriptProcessor on the web) owns
//!   the [`MixerHandle`] and calls [`MixerHandle::render`] (no allocation, no locks).
//!   gv_engine hands it over with [`take_mixer`] + [`set_output`]. Without a device the mixer
//!   stays in-process: voices advance only through `audio.render_offline` (deterministic,
//!   bit-identical natively and in wasm) or a *virtual* real-time output ([`set_virtual_output`]).
//! - Sounds: `synth:<kind>?k=v` procedural sounds ([`synth`]: click, clank, ratchet, motor,
//!   tone, noise, thud, clink, shatter, snap, arc, hum) or asset paths decoded from gv_assets
//!   bytes ([`sound`]: WAV, Ogg Vorbis, QOA).
//! - `audio.Emitter` makes entities play sounds when they receive a `core::Signal` (read in
//!   `PostTick`); audio never mutates simulation state.
//! - A one-shot at a world position ([`PlayOpts::pos`], `audio.play {pos}`, [`play_at`]) is
//!   heard by the `audio.Listener` from where it starts: its gain and pan are worked out once.
//! - A held loop ([`hold`]) sounds for as long as a game system says so in every frame, and is
//!   heard from where it is now: `audio.update` starts it, makes its volume, pitch, gain and
//!   pan follow, and fades it out when it is no longer held.
//!
//! CONTRACT: [`AudioPlugin`], [`MixerHandle`] (`render(&mut self, out: &mut [f32], channels)`).
pub mod dmath;
pub mod mixer;
pub mod ring;
pub mod sound;
pub mod synth;

pub use mixer::{Bus, EndReason, MAX_VOICES, MixerHandle};
pub use sound::{SoundData, SoundInfo};

use base64::Engine as _;
use gv_assets::{AssetId, AssetPath, Assets, LoadState, Priority};
use gv_core::{ApiError, App, Component, JsonSchema, Plugin, Signal, Stage, Transform2D, spec};
use mixer::{Cmd, MixerControl, VoiceParams};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, atomic::Ordering::Relaxed},
};

/// Emitter plays started per tick at most (after merging identical sounds); the rest are dropped.
pub const MAX_EMITTER_PLAYS_PER_TICK: usize = 16;
/// Voices waiting for their sound to load, at most.
pub const MAX_PENDING: usize = 256;
/// Emitter plays still waiting for their sound after this many frames are dropped (a late
/// impact sound is worse than none).
const EMITTER_PENDING_FRAMES: u32 = 30;
const MAX_WARNINGS: usize = 32;
/// Synthesized sounds no voice plays, and failed sounds, are dropped from the bank after this
/// many frames without use (synth sounds are rendered again on the next play).
pub const SOUND_EVICT_FRAMES: u64 = 600;
/// Bytes of synthesized sounds kept in the bank; past it the least recently used ones that no
/// voice plays are dropped at the next frame.
pub const SYNTH_BUDGET_BYTES: usize = 64 << 20;
const SWEEP_EVERY: u64 = 60;
/// Mixer voices spent on held loops at most ([`hold`]), those that are fading out included. The
/// other 48 of the 64 are left to everything else.
pub const MAX_HELD_VOICES: usize = 16;
/// Keys remembered at most; a hold of one more is dropped and counted.
pub const MAX_HELD_KEYS: usize = 4096;
/// A held loop without a voice takes one from a loop that has one only when it is this many
/// times louder (volume x gain): two that are nearly equal do not swap in every frame.
pub const HELD_HYSTERESIS: f32 = 1.25;
/// Default rise of a held loop when it starts, s.
pub const HOLD_FADE_IN: f32 = 0.03;
/// Default fall of a held loop when it is no longer held, s.
pub const HOLD_FADE_OUT: f32 = 0.08;
/// Longest fade a hold may ask for, s.
pub const MAX_HOLD_FADE: f32 = 10.0;
/// Time constant with which the pitch of a held loop follows what is held, s (the mixer
/// glides per sample; volume and pan are smoothed as for every voice, about 4 ms).
pub const HOLD_PITCH_GLIDE: f32 = 0.02;
/// A held loop whose sound cannot be played (failed, unknown, refused by a mixer whose every
/// slot loops) asks again after this many frames.
const HELD_RETRY_FRAMES: u64 = 60;

// ------------------------------------------------------------------------------------ components

fn one() -> f32 {
    1.0
}
fn min_volume_default() -> f32 {
    0.01
}

/// Plays sounds when its entity receives `core::Signal`s (from physics contacts, scripts...).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Emitter {
    /// Signal name → sound reference (`"synth:clank?freq=300"`, `"core:/sfx/hit.ogg"`). The key
    /// `"*"` matches any signal without its own entry.
    #[serde(default)]
    pub sounds: BTreeMap<String, String>,
    /// Linear gain 0..4 for every sound of this emitter (default 1).
    #[serde(default = "one")]
    pub volume: f32,
    /// Playback-rate multiplier 0.05..8 (default 1).
    #[serde(default = "one")]
    pub pitch: f32,
    /// Random pitch variation ±fraction (0..0.5, default 0); reproducible (derived from tick,
    /// entity and signal name, not from the simulation RNG).
    #[serde(default)]
    pub pitch_jitter: f32,
    /// Mixer bus: sfx (default) | music | ui | master.
    #[serde(default)]
    pub bus: Bus,
    /// Attenuate and pan by position relative to the `audio.Listener` entity (both need
    /// `core.Transform2D`). Without a listener the sound plays centred at full volume.
    #[serde(default)]
    pub spatial: bool,
    /// JSON pointer into the signal's `data` whose number scales the volume, e.g. `"/impulse"`.
    /// The scaled value (|x| × volume_scale) is clamped to 0..1 and multiplies `volume`.
    #[serde(default)]
    pub volume_from: Option<String>,
    /// Multiplier for the `volume_from` number (default 1).
    #[serde(default = "one")]
    pub volume_scale: f32,
    /// Plays quieter than this final volume are skipped (default 0.01): tiny contacts stay silent.
    #[serde(default = "min_volume_default")]
    pub min_volume: f32,
}

impl Default for Emitter {
    fn default() -> Self {
        Emitter {
            sounds: BTreeMap::new(),
            volume: 1.0,
            pitch: 1.0,
            pitch_jitter: 0.0,
            bus: Bus::Sfx,
            spatial: false,
            volume_from: None,
            volume_scale: 1.0,
            min_volume: 0.01,
        }
    }
}
impl Component for Emitter {
    const NAME: &'static str = "audio.Emitter";
}

fn listener_range() -> f32 {
    30.0
}
fn listener_inner() -> f32 {
    3.0
}
fn listener_pan_width() -> f32 {
    10.0
}

/// The "ears" for spatial emitters (usually on the camera or the player). First one found wins.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Listener {
    /// Distance (m) at and beyond which spatial sounds are silent (default 30).
    #[serde(default = "listener_range")]
    pub range: f32,
    /// Distance (m) within which spatial sounds play at full volume (default 3).
    #[serde(default = "listener_inner")]
    pub inner: f32,
    /// Horizontal offset (m) that pans a sound fully left/right (default 10).
    #[serde(default = "listener_pan_width")]
    pub pan_width: f32,
}
impl Default for Listener {
    fn default() -> Self {
        Listener { range: 30.0, inner: 3.0, pan_width: 10.0 }
    }
}
impl Component for Listener {
    const NAME: &'static str = "audio.Listener";
}

/// Spatial gain and pan for a source at `src` heard by `l` at `at`.
pub fn spatialize(l: &Listener, at: [f32; 2], src: [f32; 2]) -> (f32, f32) {
    let dx = src[0] - at[0];
    let dy = src[1] - at[1];
    let d = (dx * dx + dy * dy).sqrt();
    let range = l.range.max(0.001);
    let inner = l.inner.clamp(0.0, range);
    let gain = if d <= inner {
        1.0
    } else if d >= range {
        0.0
    } else {
        let t = (range - d) / (range - inner);
        t * t
    };
    let pan = if l.pan_width > 0.0 { (dx / l.pan_width).clamp(-1.0, 1.0) } else { 0.0 };
    (gain, pan)
}

/// The ears that positioned sounds are heard by: the first `audio.Listener` that has a
/// `core.Transform2D`, and where it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Ears {
    pub listener: Listener,
    pub at: [f32; 2],
}

/// The world's [`Ears`]. None: no listener has a `core.Transform2D`.
pub fn ears(world: &gv_core::World) -> Option<Ears> {
    let ls = world.store::<Listener>();
    ls.iter().find_map(|(e, l)| world.get::<Transform2D>(e).map(|t| Ears { listener: l.clone(), at: t.pos }))
}

/// How a sound at `pos` is heard: `(gain 0..1, pan -1..1)` from [`spatialize`]. Without ears it
/// plays centred at full volume, as a spatial emitter does without a listener. A listener or a
/// position that is not a number is heard as nothing (gain 0).
pub fn hear(ears: Option<&Ears>, pos: [f32; 2]) -> (f32, f32) {
    let Some(e) = ears else { return (1.0, 0.0) };
    let (gain, pan) = spatialize(&e.listener, e.at, pos);
    if gain.is_finite() && pan.is_finite() { (gain.clamp(0.0, 1.0), pan.clamp(-1.0, 1.0)) } else { (0.0, 0.0) }
}

// -------------------------------------------------------------------------------------- runtime

/// Where the mixer output goes.
#[derive(Clone, Debug, Serialize, JsonSchema, PartialEq)]
pub struct OutputInfo {
    /// `"none"` (no device: voices advance only via `audio.render_offline`), `"virtual"` (real-time
    /// clock, no sound), `"attached"` (handed to a device that has not reported yet), or the
    /// device backend (`"coreaudio"`, `"webaudio"`).
    pub backend: String,
    /// The device's sample rate, Hz.
    pub sample_rate: u32,
    /// Its channels.
    pub channels: u32,
    /// Web: the AudioContext waits for a user gesture (click/key); emitter sounds are skipped.
    pub suspended: bool,
}

/// State of a voice in `audio.voices`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VoiceState {
    /// Sent to the mixer.
    Playing,
    /// Waiting for its sound to finish loading.
    Pending,
    /// Fading out: after `audio.stop`, or the voice of a held loop that was let go.
    Stopping,
}

/// One voice as the main thread sees it.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct VoiceInfo {
    /// The voice id.
    pub voice: u32,
    /// Canonical sound key.
    pub sound: String,
    /// playing | pending | stopping.
    pub state: VoiceState,
    /// Its mixer bus.
    pub bus: Bus,
    /// Linear gain, 0..4.
    pub volume: f32,
    /// -1 (left) .. 1 (right).
    pub pan: f32,
    /// Playback rate, 0.05..8.
    pub pitch: f32,
    /// It loops until it is stopped.
    #[serde(rename = "loop")]
    pub looping: bool,
    /// Sound length in seconds at pitch 1 (None while pending).
    pub duration_s: Option<f64>,
    /// Seconds of output rendered since the voice started.
    pub elapsed_s: f64,
    /// Entity whose `audio.Emitter` started it (None = API/script).
    pub entity: Option<gv_core::Entity>,
    /// World position it was started at (positioned plays; `volume` and `pan` are what the
    /// listener heard from there at that moment), or where a held loop is now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pos: Option<[f32; 2]>,
    /// The key of the held loop it sounds for ([`hold`]), as 16 hex digits: its `volume`, `pan`,
    /// `pitch` and `pos` follow what is held in every frame. One that is `stopping` is the
    /// fade-out of a loop that is no longer held (or lost its voice).
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "hex_key")]
    #[schemars(with = "Option<String>")]
    pub held: Option<u64>,
    #[serde(skip)]
    started_frame: u64,
}

fn hex_key<S: serde::Serializer>(key: &Option<u64>, s: S) -> Result<S::Ok, S::Error> {
    match key {
        Some(k) => s.serialize_str(&gv_core::snapshot::hash_hex(*k)),
        None => s.serialize_none(),
    }
}

/// Counters since startup.
#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct AudioStats {
    /// Voices sent to the mixer.
    pub played: u64,
    /// Voices that played to their end.
    pub finished: u64,
    /// Voices ended by `audio.stop`.
    pub stopped: u64,
    /// Ended early because all voice slots were busy.
    pub stolen: u64,
    /// Never started: all voice slots held looping voices.
    pub rejected: u64,
    /// Plays started by `audio.Emitter`s.
    pub emitter_plays: u64,
    /// Emitter plays merged into another play of the same sound in the same tick.
    pub emitter_merged: u64,
    /// Emitter plays dropped (per-tick cap, suspended output, load timeout, errors).
    pub emitter_dropped: u64,
    /// One-shots of [`play_at`] sent to the mixer.
    pub point_plays: u64,
    /// [`play_at`] calls dropped (suspended output, load timeout, a sound that failed or does
    /// not exist, a full queue, numbers that are not finite).
    pub point_dropped: u64,
    /// Positioned plays that were not started because nothing would be heard: the source at or
    /// beyond the listener's range (`audio.play {pos}`, [`play_at`]) or a [`play_at`] volume of 0.
    pub inaudible: u64,
    /// Looping voices started for held loops ([`hold`]).
    pub held_started: u64,
    /// Voices of held loops that were faded out: the key was no longer held, went out of
    /// earshot or to volume 0, changed its sound or bus, lost its voice to a louder loop, or
    /// the world was restored.
    pub held_faded: u64,
    /// Voices of held loops that something else ended or began to stop (`audio.stop`, a device
    /// that went away, a mixer whose every slot loops): the key starts again. Always
    /// `held_started` = `held_faded` + `held_lost` + the voices that sound for held keys now.
    pub held_lost: u64,
    /// Held keys, frame by frame, that had a voice. Every key held in a frame is counted in
    /// exactly one of `held_heard`, `held_inaudible`, `held_capped` and `held_dropped`.
    pub held_heard: u64,
    /// Held keys, frame by frame, with nothing to hear: at or beyond the listener's range, or
    /// at volume 0. No voice is kept and no sound is looked up.
    pub held_inaudible: u64,
    /// Held keys, frame by frame, that could be heard and were given no voice: not among the
    /// 16 loudest, or waiting for one of the 16 to finish fading out.
    pub held_capped: u64,
    /// Held keys, frame by frame, that were dropped: the output is suspended, the sound is
    /// still loading, failed or does not exist, a number was not finite, more than 4096 keys
    /// were held, or the command queue was full.
    pub held_dropped: u64,
    /// Sounds that failed to load or decode.
    pub load_failures: u64,
    /// Commands refused because the mixer queue was full.
    pub queue_full: u64,
    /// Sounds dropped from the bank (idle synth sounds, stale failures).
    pub sounds_evicted: u64,
    /// Asset-backed sounds decoded again because their asset changed (hot reload).
    pub sounds_reloaded: u64,
}

#[derive(Clone)]
enum Slot {
    Loading(AssetId),
    Ready(Arc<SoundData>),
    Failed(String),
}

/// A sound in the bank.
struct BankEntry {
    slot: Slot,
    /// Asset-backed sounds: the asset and the generation the slot reflects. When the asset's
    /// generation changes (hot reload) or a failed asset is loading again, the sound is decoded
    /// again; voices already playing keep the old data.
    source: Option<(AssetId, u64)>,
    /// Rendered from a `synth:` spec here (can be dropped and rendered again).
    synth: bool,
    /// `frames_seen` at the last play / load / emitter reference.
    used: u64,
}

impl BankEntry {
    fn synth_bytes(&self) -> usize {
        match &self.slot {
            Slot::Ready(d) if self.synth => d.bytes(),
            _ => 0,
        }
    }
    /// Dropping it frees memory and loses nothing: an idle synth sound, or a failure (both are
    /// recreated on the next use). Never a sound a voice or a queued command still holds.
    fn evictable(&self) -> bool {
        match &self.slot {
            Slot::Ready(d) => self.synth && Arc::strong_count(d) == 1,
            Slot::Failed(_) => true,
            Slot::Loading(_) => false,
        }
    }
}

/// Who asked for a voice: decides how long it may wait for its sound and which counters it moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    /// `audio.play` and [`AudioRuntime::play`] without an entity: waits for its sound.
    Api,
    /// An `audio.Emitter`.
    Emitter,
    /// [`play_at`].
    Point,
}

struct Pending {
    id: u32,
    key: String,
    params: VoiceParams,
    looping: Option<bool>,
    origin: Origin,
    /// Frames left before an emitter or [`play_at`] play is dropped (None = API play, waits).
    frames_left: Option<u32>,
}

/// Options for [`AudioRuntime::play`].
#[derive(Clone, Copy, Debug)]
pub struct PlayOpts {
    /// Linear gain 0..4. A positioned play (`pos`) multiplies it by the gain of the distance.
    pub volume: f32,
    /// Stereo balance -1..1. Not used by a positioned play (`pos`): the listener decides.
    pub pan: f32,
    pub pitch: f32,
    /// None = the sound's own hint (procedural motor loops).
    pub looping: Option<bool>,
    pub bus: Bus,
    pub entity: Option<gv_core::Entity>,
    /// The world position the sound comes from. Its gain and pan are worked out once, when
    /// the play is asked for, from the [`Ears`] handed to [`AudioRuntime::play`]; a source at
    /// or beyond the listener's range is not started.
    pub pos: Option<[f32; 2]>,
}
impl Default for PlayOpts {
    fn default() -> Self {
        PlayOpts { volume: 1.0, pan: 0.0, pitch: 1.0, looping: None, bus: Bus::Sfx, entity: None, pos: None }
    }
}

/// What became of a play (`state` of `audio.play`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlayState {
    /// Sent to the mixer.
    Playing,
    /// Waiting for its sound to finish loading.
    Pending,
    /// Not started: a positioned play at or beyond the listener's range. No voice was spent.
    Inaudible,
}

/// Result of `audio.play`.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PlayResult {
    /// The voice id. None (`null`): nothing was started (`state` is `inaudible`).
    pub voice: Option<u32>,
    /// Canonical sound key (use it with `audio.stop {sound}`).
    pub sound: String,
    /// playing | pending (its file is loading) | inaudible (not started).
    pub state: PlayState,
    /// It loops until it is stopped.
    #[serde(rename = "loop")]
    pub looping: bool,
    /// Sound length in seconds at pitch 1 (null while its file loads).
    pub duration_s: Option<f64>,
    /// Positioned plays only: the gain the listener's distance gave, 0..1 (the voice plays at
    /// the stated volume × this).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gain: Option<f32>,
    /// Positioned plays only: the pan the listener heard, -1 (left) .. 1 (right).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pan: Option<f32>,
}

/// What became of a [`play_at`] call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointPlay {
    /// Sent to the mixer: the voice id.
    Playing(u32),
    /// Waits for its asset (dropped if that takes more than 30 frames): the voice id.
    Pending(u32),
    /// Nothing to hear (at or beyond the listener's range, or a volume of 0): not started.
    Inaudible,
    /// Dropped: the output is suspended, the sound failed or does not exist, the queue is
    /// full, or a number was not finite.
    Dropped,
}

/// What a held loop should sound like now (see [`hold`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hold<'a> {
    /// The sound: `synth:<kind>?k=v`, an asset path or an [`insert_sound`] key. It loops,
    /// whatever its own hint says.
    pub sound: &'a str,
    /// Where it is now, world metres: the listener hears it from there in this frame.
    pub pos: [f32; 2],
    /// Linear gain 0..4, which the gain of the distance multiplies. At 0 no voice is kept.
    pub volume: f32,
    /// Playback rate 0.05..8 (a motor that turns faster).
    pub pitch: f32,
    /// Its mixer bus. A key that changes its bus starts again on the new one.
    pub bus: Bus,
    /// Seconds over which it rises when its voice starts, 0..10 ([`HOLD_FADE_IN`]).
    pub fade_in: f32,
    /// Seconds over which it falls when its voice is let go, 0..10 ([`HOLD_FADE_OUT`]).
    pub fade_out: f32,
}

impl<'a> Hold<'a> {
    /// `sound` at `pos`: volume 1, pitch 1, on the sfx bus, with the default fades.
    pub fn at(sound: &'a str, pos: [f32; 2]) -> Self {
        Hold { sound, pos, volume: 1.0, pitch: 1.0, bus: Bus::Sfx, fade_in: HOLD_FADE_IN, fade_out: HOLD_FADE_OUT }
    }
}

/// A held loop as the runtime remembers it between two frames: what the latest [`hold`] asked
/// for, and the voice that sounds for it. Never state: a restore forgets all of them.
struct Held {
    /// The sound as the caller named it.
    sound: String,
    /// Its canonical key, or what to say about a reference that is none.
    key: Result<String, String>,
    pos: [f32; 2],
    volume: f32,
    pitch: f32,
    bus: Bus,
    fade_in: f32,
    fade_out: f32,
    /// Held since the last frame.
    held: bool,
    /// The latest hold had a number that was not finite: it counts as dropped.
    bad: bool,
    /// How the listener hears it in this frame: (gain, pan).
    heard: (f32, f32),
    /// The voice that sounds for it.
    voice: Option<u32>,
    /// Its sound could not be played: it is not asked for again before this frame.
    retry_at: u64,
}

/// A voice of a held loop that is to fade out. It counts against [`MAX_HELD_VOICES`] until
/// the mixer says it has ended.
struct Fading {
    id: u32,
    fade: f32,
    /// The mixer was told. Not yet: the queue was full or the output suspended, and the next
    /// frame tries again, so no voice is left sounding without an owner.
    sent: bool,
}

/// Held loops in numbers, as of the last frame (`audio.status`).
#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct HeldStatus {
    /// Keys held in the last frame.
    pub keys: usize,
    /// Voices that sound for them.
    pub voices: usize,
    /// Voices of held loops that are fading out (they count against `max_voices` until they end).
    pub fading: usize,
    /// Most voices held loops are given, fading ones included.
    pub max_voices: usize,
}

/// Main-thread audio state (runtime resource; never serialized, never hashed).
pub struct AudioRuntime {
    ctl: MixerControl,
    /// The mixer while no device owns it.
    local: Option<MixerHandle>,
    output: OutputInfo,
    virtual_clock: Option<f64>,
    bank: BTreeMap<String, BankEntry>,
    /// Bytes of the synthesized sounds in the bank.
    synth_bytes: usize,
    voices: BTreeMap<u32, VoiceInfo>,
    pending: Vec<Pending>,
    next_id: u32,
    bus_gain: [f32; 4],
    stats: AudioStats,
    warnings: BTreeSet<String>,
    scratch: Vec<f32>,
    frames_seen: u64,
    /// Held loops by key ([`hold`]).
    held: BTreeMap<u64, Held>,
    held_fading: Vec<Fading>,
    /// Keys whose voice the mixer refused since the last frame.
    held_refused: Vec<u64>,
    /// (score, key, has a voice) of the keys that compete for a voice in a frame.
    held_ranks: Vec<(f32, u64, bool)>,
    held_now: HeldStatus,
}

impl Default for AudioRuntime {
    fn default() -> Self {
        Self::new()
    }
}

fn err_queue_full() -> ApiError {
    ApiError::bad_state("audio command queue is full")
        .hint("the audio device is not consuming commands (web: click the page to start audio); retry later or audio.stop {all:true}")
}

impl AudioRuntime {
    pub fn new() -> Self {
        let (ctl, local) = mixer::channel(mixer::DEFAULT_RATE);
        AudioRuntime {
            ctl,
            local: Some(local),
            output: OutputInfo { backend: "none".into(), sample_rate: mixer::DEFAULT_RATE, channels: 2, suspended: false },
            virtual_clock: None,
            bank: BTreeMap::new(),
            synth_bytes: 0,
            voices: BTreeMap::new(),
            pending: Vec::new(),
            next_id: 1,
            bus_gain: [1.0; 4],
            stats: AudioStats::default(),
            warnings: BTreeSet::new(),
            scratch: Vec::new(),
            frames_seen: 0,
            held: BTreeMap::new(),
            held_fading: Vec::new(),
            held_refused: Vec::new(),
            held_ranks: Vec::new(),
            held_now: HeldStatus { max_voices: MAX_HELD_VOICES, ..HeldStatus::default() },
        }
    }

    pub fn output(&self) -> &OutputInfo {
        &self.output
    }
    pub fn stats(&self) -> &AudioStats {
        &self.stats
    }
    pub fn voices(&self) -> impl Iterator<Item = &VoiceInfo> {
        self.voices.values()
    }
    fn rate(&self) -> u32 {
        self.ctl.shared.sample_rate.load(Relaxed).max(1)
    }

    fn warn(&mut self, msg: String) {
        if self.warnings.len() < MAX_WARNINGS && self.warnings.insert(msg.clone()) {
            log::warn!(target: "audio", "{msg}");
        }
    }

    fn send(&mut self, cmd: Cmd) -> Result<(), ApiError> {
        // Every queued command ends at most one voice, so with the event ring drained before
        // each push the events in flight never exceed the queued commands plus the live voices
        // (1024 + 64), which the event ring and the mixer's overflow hold: no voice end is lost.
        self.drain_events();
        match self.ctl.cmds.push(cmd) {
            Ok(()) => Ok(()),
            Err(cmd) => {
                if let Some(m) = self.local.as_mut() {
                    m.process_commands();
                    self.drain_events();
                    if self.ctl.cmds.push(cmd).is_ok() {
                        return Ok(());
                    }
                }
                self.stats.queue_full += 1;
                Err(err_queue_full())
            }
        }
    }

    fn next_voice_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        id
    }

    /// Canonical key for a sound reference without loading anything.
    pub fn key_of(sound: &str) -> Result<String, ApiError> {
        let s = sound.trim();
        if s.is_empty() {
            return Err(ApiError::invalid("empty sound reference").hint(SOUND_HINT));
        }
        if s.starts_with("synth:") {
            let spec = synth::SynthSpec::parse(s).map_err(|e| ApiError::invalid(e.message).hint(e.hint))?;
            return Ok(spec.canonical());
        }
        if s.contains(":/") || s.starts_with('/') {
            let p = AssetPath::parse(s).map_err(|e| ApiError::invalid(e).hint(SOUND_HINT))?;
            return Ok(p.to_string());
        }
        Ok(s.to_string())
    }

    /// Find or start loading a sound. Synth sounds are rendered now; asset sounds are requested
    /// from gv_assets and decoded when their bytes are ready.
    fn resolve(&mut self, sound: &str, assets: Option<&mut Assets>) -> Result<(String, Slot), ApiError> {
        let s = sound.trim();
        let key = if self.bank.contains_key(s) { s.to_string() } else { Self::key_of(s)? };
        let now = self.frames_seen;
        if self.bank.contains_key(&key) {
            if let Some(assets) = assets.as_deref() {
                self.refresh(&key, assets);
            }
            if let Some(e) = self.bank.get_mut(&key) {
                e.used = now;
                return Ok((key, e.slot.clone()));
            }
        }
        let (slot, source, synth) = if key.starts_with("synth:") {
            let spec = synth::SynthSpec::parse(&key).map_err(|e| ApiError::invalid(e.message).hint(e.hint))?;
            (Slot::Ready(Arc::new(spec.render())), None, true)
        } else if key.contains(":/") || key.starts_with('/') {
            let Some(assets) = assets else {
                return Err(ApiError::unsupported(format!("cannot load '{key}': no asset system in this app"))
                    .hint("add gv_assets::AssetsPlugin, or use synth: sounds (audio.synths)"));
            };
            let id = assets.request(&key, Priority::Normal).map_err(|e| ApiError::invalid(e).hint(SOUND_HINT))?;
            (self.check_asset(&key, id, assets), Some((id, assets.generation(id))), false)
        } else {
            return Err(ApiError::not_found("sound", &key)
                .with("similar", json!(gv_core::registry::similar(&key, self.bank.keys().map(String::as_str))))
                .hint(SOUND_HINT));
        };
        self.put(key.clone(), BankEntry { slot: slot.clone(), source, synth, used: now });
        Ok((key, slot))
    }

    /// `audio.load`: [`Self::resolve`], except that a sound that failed is tried again (the
    /// asset is requested again, so a file fixed on disk is picked up).
    fn load(&mut self, sound: &str, assets: Option<&mut Assets>) -> Result<(String, Slot), ApiError> {
        let s = sound.trim();
        for k in [Some(s.to_string()), Self::key_of(s).ok()].into_iter().flatten() {
            if matches!(self.bank.get(&k).map(|e| &e.slot), Some(Slot::Failed(_))) {
                self.bank.remove(&k);
            }
        }
        self.resolve(s, assets)
    }

    /// Insert or replace a bank entry (keeps the synth byte count).
    fn put(&mut self, key: String, e: BankEntry) {
        self.synth_bytes += e.synth_bytes();
        if let Some(old) = self.bank.insert(key, e) {
            self.synth_bytes -= old.synth_bytes();
        }
    }

    /// Does this asset-backed sound no longer reflect its asset? (A new generation: hot reload
    /// or a replaced asset; or a failed asset that is loading again, e.g. after assets.reload.)
    fn stale(e: &BankEntry, assets: &Assets) -> bool {
        let Some((id, generation)) = e.source else { return false };
        match &e.slot {
            Slot::Loading(_) => false,
            Slot::Ready(_) => assets.generation(id) != generation,
            Slot::Failed(_) => assets.generation(id) != generation || matches!(assets.state(id), LoadState::Queued | LoadState::Loading),
        }
    }

    /// Decode a stale asset-backed sound again (see [`Self::stale`]).
    fn refresh(&mut self, key: &str, assets: &Assets) {
        let Some((id, _)) = self.bank.get(key).filter(|e| Self::stale(e, assets)).and_then(|e| e.source) else { return };
        let slot = self.check_asset(key, id, assets);
        self.stats.sounds_reloaded += 1;
        if let Some(e) = self.bank.get_mut(key) {
            e.slot = slot;
            e.source = Some((id, assets.generation(id)));
        }
    }

    /// Drop idle synthesized sounds and stale failures (see [`SOUND_EVICT_FRAMES`],
    /// [`SYNTH_BUDGET_BYTES`]). Main thread only, after `drain_events`, so the last reference
    /// to a sound is never dropped on the audio thread.
    fn evict_sounds(&mut self) {
        let now = self.frames_seen;
        let over = self.synth_bytes > SYNTH_BUDGET_BYTES;
        if !over && !now.is_multiple_of(SWEEP_EVERY) {
            return;
        }
        let idle = |e: &BankEntry| e.evictable() && now.saturating_sub(e.used) >= SOUND_EVICT_FRAMES;
        let mut gone: Vec<String> = self.bank.iter().filter(|(_, e)| idle(e)).map(|(k, _)| k.clone()).collect();
        let mut bytes = self.synth_bytes - self.bank.values().filter(|e| idle(e)).map(BankEntry::synth_bytes).sum::<usize>();
        if bytes > SYNTH_BUDGET_BYTES {
            // least recently used first; sounds that voices play are never candidates
            let mut lru: Vec<(u64, &String, usize)> = self
                .bank
                .iter()
                .filter(|(_, e)| !idle(e) && e.evictable() && e.synth_bytes() > 0)
                .map(|(k, e)| (e.used, k, e.synth_bytes()))
                .collect();
            lru.sort();
            let mut extra = Vec::new();
            for (_, k, b) in lru {
                if bytes <= SYNTH_BUDGET_BYTES {
                    break;
                }
                bytes -= b;
                extra.push(k.clone());
            }
            gone.extend(extra);
        }
        for k in gone {
            if let Some(e) = self.bank.remove(&k) {
                self.synth_bytes -= e.synth_bytes();
                self.stats.sounds_evicted += 1;
            }
        }
    }

    fn check_asset(&mut self, key: &str, id: AssetId, assets: &Assets) -> Slot {
        match assets.state(id) {
            LoadState::Ready => match assets.bytes(id) {
                Some(b) => match sound::decode(&b) {
                    Ok(d) => Slot::Ready(Arc::new(d)),
                    Err(e) => {
                        self.stats.load_failures += 1;
                        Slot::Failed(format!("decode '{key}': {e}"))
                    }
                },
                None => {
                    self.stats.load_failures += 1;
                    Slot::Failed(format!("'{key}' is not a byte asset"))
                }
            },
            LoadState::Failed(e) => {
                self.stats.load_failures += 1;
                Slot::Failed(e)
            }
            LoadState::Unknown | LoadState::Queued | LoadState::Loading => Slot::Loading(id),
        }
    }

    /// [`Self::resolve`] for something that wants to play: the canonical key and the sound
    /// (None while its file loads), or why it cannot be played.
    fn playable(&mut self, sound: &str, assets: Option<&mut Assets>) -> Result<(String, Option<Arc<SoundData>>), ApiError> {
        let (key, slot) = self.resolve(sound, assets)?;
        match slot {
            Slot::Failed(e) => {
                Err(ApiError::bad_state(format!("sound '{key}' failed to load: {e}")).with("error", json!(e)).hint(failed_sound_hint(&key)))
            }
            Slot::Ready(data) => Ok((key, Some(data))),
            Slot::Loading(_) => Ok((key, None)),
        }
    }

    /// Start a voice (or queue it until its sound has loaded). With `opts.pos` the sound comes
    /// from that world position: `ears` (see [`ears`]) hear it once, now, with [`hear`]; the gain
    /// multiplies `opts.volume`, the pan replaces `opts.pan`, and a source at or beyond the
    /// listener's range is not started (`state: inaudible`, no voice). Without `opts.pos`
    /// `ears` is not looked at.
    pub fn play(&mut self, assets: Option<&mut Assets>, ears: Option<&Ears>, sound: &str, opts: PlayOpts) -> Result<PlayResult, ApiError> {
        let origin = if opts.entity.is_some() { Origin::Emitter } else { Origin::Api };
        let heard = opts.pos.map(|pos| hear(ears, pos));
        self.start(assets, sound, opts, heard, origin)
    }

    /// [`Self::play`] with the hearing worked out (`heard`: gain and pan of a positioned play).
    fn start(
        &mut self,
        assets: Option<&mut Assets>,
        sound: &str,
        opts: PlayOpts,
        heard: Option<(f32, f32)>,
        origin: Origin,
    ) -> Result<PlayResult, ApiError> {
        let (key, data) = self.playable(sound, assets)?;
        let (volume, pan) = match heard {
            Some((gain, pan)) => (opts.volume * gain, pan),
            None => (opts.volume, opts.pan),
        };
        let (gain, heard_pan) = (heard.map(|h| h.0), heard.map(|h| h.1));
        let looping = opts.looping.unwrap_or(data.as_ref().is_some_and(|d| d.loop_hint));
        let duration_s = data.as_ref().map(|d| d.duration_s());
        let reply = |voice: Option<u32>, state: PlayState| PlayResult {
            voice,
            sound: key.clone(),
            state,
            looping,
            duration_s,
            gain,
            pan: heard_pan,
        };
        if gain.is_some_and(|g| g <= 0.0) {
            // at or beyond the listener's range: the sound is known and loads, no voice is spent
            self.stats.inaudible += 1;
            return Ok(reply(None, PlayState::Inaudible));
        }
        let params = VoiceParams { volume, pan, pitch: opts.pitch, looping, bus: opts.bus, ..VoiceParams::default() };
        let info = |id: u32, state: VoiceState, started_frame: u64| VoiceInfo {
            voice: id,
            sound: key.clone(),
            state,
            bus: opts.bus,
            volume,
            pan,
            pitch: opts.pitch,
            looping,
            duration_s,
            elapsed_s: 0.0,
            entity: opts.entity,
            pos: opts.pos,
            held: None,
            started_frame,
        };
        match data {
            Some(data) => {
                let id = self.next_voice_id();
                self.send(Cmd::Play { id, sound: data, params })?;
                self.stats.played += 1;
                if origin == Origin::Point {
                    self.stats.point_plays += 1;
                }
                let started = self.ctl.shared.frames.load(Relaxed);
                self.voices.insert(id, info(id, VoiceState::Playing, started));
                Ok(reply(Some(id), PlayState::Playing))
            }
            None => {
                if self.pending.len() >= MAX_PENDING {
                    return Err(ApiError::bad_state(format!("{MAX_PENDING} voices already wait for sounds to load"))
                        .hint("preload with audio.load and play when audio.sounds reports them ready"));
                }
                let id = self.next_voice_id();
                self.pending.push(Pending {
                    id,
                    key: key.clone(),
                    params,
                    looping: opts.looping,
                    origin,
                    frames_left: (origin != Origin::Api).then_some(EMITTER_PENDING_FRAMES),
                });
                self.voices.insert(id, info(id, VoiceState::Pending, 0));
                Ok(reply(Some(id), PlayState::Pending))
            }
        }
    }

    /// [`play_at`] with the world's ears and assets handed in.
    fn point(&mut self, assets: Option<&mut Assets>, ears: Option<&Ears>, sound: &str, pos: [f32; 2], opts: PlayOpts) -> PointPlay {
        if !(pos[0].is_finite() && pos[1].is_finite() && opts.volume.is_finite() && opts.pitch.is_finite()) {
            self.stats.point_dropped += 1;
            self.warn("play_at: a position, volume or pitch that is not a finite number (the play is dropped)".into());
            return PointPlay::Dropped;
        }
        if self.output.suspended {
            self.stats.point_dropped += 1;
            return PointPlay::Dropped;
        }
        // what nobody would hear costs nothing: no bank lookup, no voice
        let (gain, pan) = hear(ears, pos);
        let volume = opts.volume.clamp(0.0, 4.0);
        if gain <= 0.0 || volume <= 0.0 {
            self.stats.inaudible += 1;
            return PointPlay::Inaudible;
        }
        let opts = PlayOpts { volume, pitch: opts.pitch.clamp(0.05, 8.0), looping: Some(false), entity: None, pos: Some(pos), ..opts };
        match self.start(assets, sound, opts, Some((gain, pan)), Origin::Point) {
            Ok(PlayResult { voice: Some(id), state: PlayState::Playing, .. }) => PointPlay::Playing(id),
            Ok(PlayResult { voice: Some(id), .. }) => PointPlay::Pending(id),
            Ok(_) => PointPlay::Inaudible,
            Err(e) => {
                self.stats.point_dropped += 1;
                // the text of the bank's own warning for a sound that failed to load, so a
                // sound is reported once however many plays ask for it
                self.warn(format!("{} ({})", e.message, hint_of(&e)));
                PointPlay::Dropped
            }
        }
    }

    /// Stop one voice (fade in seconds). Returns false if it does not exist.
    pub fn stop_voice(&mut self, id: u32, fade_s: f32) -> Result<bool, ApiError> {
        if let Some(i) = self.pending.iter().position(|p| p.id == id) {
            self.pending.remove(i);
            self.voices.remove(&id);
            return Ok(true);
        }
        let fade_frames = (fade_s.max(0.0) * self.rate() as f32) as u32;
        match self.voices.get(&id).map(|v| v.state) {
            Some(VoiceState::Playing) | Some(VoiceState::Stopping) => {
                self.send(Cmd::Stop { id, fade_frames })?;
                if let Some(v) = self.voices.get_mut(&id) {
                    v.state = VoiceState::Stopping;
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn drain_events(&mut self) {
        while let Some(ev) = self.ctl.events.pop() {
            match ev.reason {
                EndReason::Finished => self.stats.finished += 1,
                EndReason::Stopped => self.stats.stopped += 1,
                EndReason::Stolen => self.stats.stolen += 1,
                EndReason::Rejected => self.stats.rejected += 1,
            }
            let gone = self.voices.remove(&ev.id);
            if ev.reason == EndReason::Rejected
                && let Some(key) = gone.and_then(|v| v.held)
            {
                self.held_refused.push(key);
                self.warn(format!(
                    "a held loop found no voice: all {MAX_VOICES} mixer slots hold looping voices, which nothing may steal \
                     (audio.voices lists them, audio.stop ends one; the loop asks again every {HELD_RETRY_FRAMES} frames)"
                ));
            }
            // ev.sound (Arc) drops here, on the main thread
        }
    }

    fn poll_loading(&mut self, assets: Option<&mut Assets>) {
        if let Some(assets) = assets {
            // loading sounds, and asset-backed sounds whose asset changed (hot reload)
            let work: Vec<(String, bool)> = self
                .bank
                .iter()
                .filter_map(|(k, e)| match e.slot {
                    Slot::Loading(_) => Some((k.clone(), true)),
                    _ => Self::stale(e, assets).then(|| (k.clone(), false)),
                })
                .collect();
            for (key, loading) in work {
                if !loading {
                    self.refresh(&key, assets);
                    continue;
                }
                let Some(Slot::Loading(id)) = self.bank.get(&key).map(|e| e.slot.clone()) else { continue };
                let slot = self.check_asset(&key, id, assets);
                if let Slot::Failed(e) = &slot {
                    self.warn(format!("sound '{key}' failed to load: {e} ({})", failed_sound_hint(&key)));
                }
                if let Some(e) = self.bank.get_mut(&key) {
                    e.slot = slot;
                    e.source = Some((id, assets.generation(id)));
                }
            }
        }
        // start pending voices whose sound is ready
        let mut i = 0;
        while i < self.pending.len() {
            let p = &mut self.pending[i];
            match self.bank.get(&p.key).map(|e| &e.slot) {
                Some(Slot::Ready(data)) => {
                    let data = data.clone();
                    let p = self.pending.remove(i);
                    let looping = p.looping.unwrap_or(data.loop_hint);
                    let started = self.ctl.shared.frames.load(Relaxed);
                    match self.send(Cmd::Play { id: p.id, sound: data.clone(), params: VoiceParams { looping, ..p.params } }) {
                        Ok(()) => {
                            self.stats.played += 1;
                            if p.origin == Origin::Point {
                                self.stats.point_plays += 1;
                            }
                            if let Some(v) = self.voices.get_mut(&p.id) {
                                v.state = VoiceState::Playing;
                                v.looping = looping;
                                v.duration_s = Some(data.duration_s());
                                v.started_frame = started;
                            }
                        }
                        Err(_) => {
                            self.voices.remove(&p.id);
                            if p.origin == Origin::Point {
                                self.stats.point_dropped += 1;
                            }
                        }
                    }
                }
                Some(Slot::Loading(_)) => {
                    if let Some(f) = p.frames_left.as_mut() {
                        if *f == 0 {
                            let p = self.pending.remove(i);
                            self.voices.remove(&p.id);
                            self.count_dropped(p.origin);
                            continue;
                        }
                        *f -= 1;
                    }
                    i += 1;
                }
                _ => {
                    let p = self.pending.remove(i);
                    self.voices.remove(&p.id);
                    self.count_dropped(p.origin);
                }
            }
        }
    }

    /// A pending play that will never start (its sound took too long or failed).
    fn count_dropped(&mut self, origin: Origin) {
        match origin {
            Origin::Api => {}
            Origin::Emitter => self.stats.emitter_dropped += 1,
            Origin::Point => self.stats.point_dropped += 1,
        }
    }

    /// See [`hold`]: what `key` should sound like in the coming frame.
    pub fn hold(&mut self, key: u64, hold: Hold<'_>) {
        let numbers = [hold.pos[0], hold.pos[1], hold.volume, hold.pitch, hold.fade_in, hold.fade_out];
        let bad = !numbers.iter().all(|v| v.is_finite());
        if bad {
            self.warn("hold: a position, volume, pitch or fade that is not a finite number (the key is not held in that frame)".into());
        }
        if !self.held.contains_key(&key) {
            if self.held.len() >= MAX_HELD_KEYS {
                self.stats.held_dropped += 1;
                self.warn(format!("more than {MAX_HELD_KEYS} held loops: the keys beyond are dropped"));
                return;
            }
            let fresh = Held {
                sound: hold.sound.to_string(),
                key: held_key(hold.sound),
                pos: [0.0; 2],
                volume: 0.0,
                pitch: 1.0,
                bus: hold.bus,
                fade_in: HOLD_FADE_IN,
                fade_out: HOLD_FADE_OUT,
                held: true,
                bad,
                heard: (0.0, 0.0),
                voice: None,
                retry_at: 0,
            };
            self.held.insert(key, fresh);
        }
        let Some(h) = self.held.get_mut(&key) else { return };
        (h.held, h.bad) = (true, bad);
        if bad {
            // nothing that is not a number is kept: its voice, if it has one, fades
            return;
        }
        if h.sound != hold.sound {
            h.sound.clear();
            h.sound.push_str(hold.sound);
            h.key = held_key(hold.sound);
            h.retry_at = 0;
        }
        h.pos = hold.pos;
        h.volume = hold.volume.clamp(0.0, 4.0);
        h.pitch = hold.pitch.clamp(0.05, 8.0);
        h.bus = hold.bus;
        h.fade_in = hold.fade_in.clamp(0.0, MAX_HOLD_FADE);
        h.fade_out = hold.fade_out.clamp(0.0, MAX_HOLD_FADE);
    }

    /// The voice that sounds for the held loop `key` now, if it has one.
    pub fn held_voice(&self, key: u64) -> Option<u32> {
        self.held.get(&key).and_then(|h| h.voice)
    }

    /// The voice `id` of a held loop is to fade out over `fade` seconds ([`Self::flush_fades`]
    /// tells the mixer).
    fn fade_held(&mut self, id: u32, fade: f32) {
        self.stats.held_faded += 1;
        self.held_fading.push(Fading { id, fade, sent: false });
    }

    /// Tell the mixer about the fades it has not heard of, and forget the voices that ended.
    fn flush_fades(&mut self) {
        let mut fading = std::mem::take(&mut self.held_fading);
        for f in fading.iter_mut().filter(|f| !f.sent) {
            // one that somebody else is stopping already keeps the fade it has
            f.sent = match self.voices.get(&f.id).map(|v| v.state) {
                Some(VoiceState::Playing) => self.stop_voice(f.id, f.fade).is_ok(),
                _ => true,
            };
        }
        fading.retain(|f| self.voices.contains_key(&f.id));
        self.held_fading = fading;
    }

    /// The voice `id` follows what its key holds: volume x gain, pan and pitch go to the mixer
    /// when they changed (it smooths them), the voice mirror says where the loop is.
    fn follow_held(&mut self, id: u32, h: &Held) {
        let (gain, pan) = h.heard;
        let volume = (h.volume * gain).clamp(0.0, 4.0);
        let Some(v) = self.voices.get(&id) else { return };
        let (volume, pan, pitch) =
            ((v.volume != volume).then_some(volume), (v.pan != pan).then_some(pan), (v.pitch != h.pitch).then_some(h.pitch));
        // a full queue: the mirror keeps what the mixer has, and the next frame sends again
        let sent = (volume.is_none() && pan.is_none() && pitch.is_none()) || self.send(Cmd::Set { id, volume, pan, pitch }).is_ok();
        if let Some(v) = self.voices.get_mut(&id) {
            if sent {
                v.volume = volume.unwrap_or(v.volume);
                v.pan = pan.unwrap_or(v.pan);
                v.pitch = pitch.unwrap_or(v.pitch);
            }
            v.pos = Some(h.pos);
        }
    }

    /// Make the mixer sound what is held ([`hold`]): once a frame, from `audio.update`.
    ///
    /// Every key held since the last frame is heard from where it is now and lands in one
    /// counter. The [`MAX_HELD_VOICES`] loudest that can sound have a voice: one that has none
    /// starts (fading in) when fewer than that many voices are spent on held loops, those
    /// still fading out included; one that has one follows what is held. A voice whose key is
    /// no longer held, is out of earshot, changed its sound or lost to a louder key fades out.
    fn reconcile_held(&mut self, mut assets: Option<&mut Assets>, ears: Option<&Ears>) {
        if self.held.is_empty() && self.held_fading.is_empty() {
            self.held_refused.clear();
            self.held_now = HeldStatus { max_voices: MAX_HELD_VOICES, ..HeldStatus::default() };
            return;
        }
        self.drain_events();
        let now = self.frames_seen;
        for key in std::mem::take(&mut self.held_refused) {
            if let Some(h) = self.held.get_mut(&key) {
                h.retry_at = now + HELD_RETRY_FRAMES;
            }
        }
        if self.output.suspended {
            // nothing is sent to a mixer that nobody runs (emitter plays are skipped too): what
            // is held is counted, what sounded stays as it is until the output is back
            let mut keys = 0;
            self.held.retain(|_, h| {
                let was = std::mem::take(&mut h.held);
                keys += was as usize;
                was || h.voice.is_some()
            });
            self.stats.held_dropped += keys as u64;
            self.held_now = HeldStatus {
                keys,
                voices: self.held.values().filter(|h| h.voice.is_some()).count(),
                fading: self.held_fading.len(),
                max_voices: MAX_HELD_VOICES,
            };
            return;
        }
        let rate = self.rate() as f32;
        let mut held = std::mem::take(&mut self.held);
        let mut ranks = std::mem::take(&mut self.held_ranks);
        ranks.clear();
        let (mut heard, mut inaudible, mut capped, mut dropped) = (0u64, 0u64, 0u64, 0u64);
        let mut keys = 0;
        'keys: for (&key, h) in held.iter_mut() {
            // a voice that ended, or that somebody else is stopping, is no longer this key's
            if let Some(id) = h.voice {
                let state = self.voices.get(&id).map(|v| v.state);
                if state != Some(VoiceState::Playing) {
                    h.voice = None;
                    self.stats.held_lost += 1;
                    if state.is_some() {
                        self.held_fading.push(Fading { id, fade: 0.0, sent: true });
                    }
                }
            }
            if !h.held {
                // let go: it fades, and nothing of it is remembered
                if let Some(id) = h.voice.take() {
                    self.fade_held(id, h.fade_out);
                }
                continue;
            }
            keys += 1;
            // what the key is worth in this frame; a key that cannot sound lets its voice go
            let fate = 'fate: {
                if h.bad {
                    break 'fate &mut dropped;
                }
                let sound = match &h.key {
                    Ok(sound) => sound,
                    Err(why) => {
                        if h.retry_at <= now {
                            h.retry_at = now + HELD_RETRY_FRAMES;
                            self.warn(why.clone());
                        }
                        break 'fate &mut dropped;
                    }
                };
                // a voice of another sound or on another bus is the old one: it fades out
                // while the new one fades in
                if let Some(id) = h.voice
                    && self.voices.get(&id).is_some_and(|v| v.sound != *sound || v.bus != h.bus)
                {
                    h.voice = None;
                    self.fade_held(id, h.fade_out);
                }
                h.heard = hear(ears, h.pos);
                let level = h.volume * h.heard.0;
                if level.is_nan() || level <= 0.0 {
                    // what nobody would hear costs nothing: no bank lookup, no voice
                    break 'fate &mut inaudible;
                }
                if h.voice.is_none() && h.retry_at > now {
                    break 'fate &mut dropped;
                }
                if now.is_multiple_of(SWEEP_EVERY)
                    && let Some(e) = self.bank.get_mut(sound)
                {
                    // held, with or without a voice: its sound is in use
                    e.used = now;
                }
                let voiced = h.voice.is_some();
                ranks.push((if voiced { level * HELD_HYSTERESIS } else { level }, key, voiced));
                continue 'keys;
            };
            *fate += 1;
            if let Some(id) = h.voice.take() {
                self.fade_held(id, h.fade_out);
            }
        }
        // the loudest first; a key that has a voice counts for more, so that two that are
        // nearly equal do not swap in every frame
        ranks.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut winners = 0;
        let mut voiced_winners = 0;
        let mut starts: Vec<(u64, Arc<SoundData>)> = Vec::new();
        for &(_, key, voiced) in &ranks {
            if winners >= MAX_HELD_VOICES {
                capped += 1;
                if voiced
                    && let Some(h) = held.get_mut(&key)
                    && let Some(id) = h.voice.take()
                {
                    self.fade_held(id, h.fade_out);
                }
                continue;
            }
            let Some(h) = held.get_mut(&key) else { continue };
            if let Some(id) = h.voice {
                winners += 1;
                voiced_winners += 1;
                heard += 1;
                self.follow_held(id, h);
                continue;
            }
            // one of the loudest that has no voice yet: can its sound be played?
            let Ok(sound) = &h.key else { continue };
            match self.playable(sound, assets.as_deref_mut()) {
                Ok((_, Some(data))) => {
                    winners += 1;
                    starts.push((key, data));
                }
                // still loading: it starts in the frame its sound is there, if it is still held
                Ok((_, None)) => dropped += 1,
                Err(e) => {
                    dropped += 1;
                    h.retry_at = now + HELD_RETRY_FRAMES;
                    // the text of `play_at`'s warning: a sound is reported once, whoever asks
                    self.warn(format!("{} ({})", e.message, hint_of(&e)));
                }
            }
        }
        self.flush_fades();
        // voices spent on held loops: those that sound and those still fading out
        let mut spent = voiced_winners + self.held_fading.len();
        for (key, data) in starts {
            let Some(h) = held.get_mut(&key) else { continue };
            if spent >= MAX_HELD_VOICES {
                // it waits for a fade to end
                capped += 1;
                continue;
            }
            let (gain, pan) = h.heard;
            let volume = (h.volume * gain).clamp(0.0, 4.0);
            let params = VoiceParams {
                volume,
                pan,
                pitch: h.pitch,
                looping: true,
                bus: h.bus,
                fade_in: (h.fade_in * rate) as u32,
                glide: HOLD_PITCH_GLIDE,
            };
            let id = self.next_voice_id();
            let duration_s = Some(data.duration_s());
            if self.send(Cmd::Play { id, sound: data, params }).is_err() {
                // the queue is full: it asks again in the next frame
                dropped += 1;
                continue;
            }
            self.stats.played += 1;
            self.stats.held_started += 1;
            let started_frame = self.ctl.shared.frames.load(Relaxed);
            let info = VoiceInfo {
                voice: id,
                sound: h.key.clone().unwrap_or_default(),
                state: VoiceState::Playing,
                bus: h.bus,
                volume,
                pan,
                pitch: h.pitch,
                looping: true,
                duration_s,
                elapsed_s: 0.0,
                entity: None,
                pos: Some(h.pos),
                held: Some(key),
                started_frame,
            };
            self.voices.insert(id, info);
            h.voice = Some(id);
            heard += 1;
            spent += 1;
        }
        // a key that was not held in this frame is forgotten (its voice is fading by now)
        held.retain(|_, h| {
            h.bad = false;
            std::mem::take(&mut h.held)
        });
        self.held_now = HeldStatus {
            keys,
            voices: held.values().filter(|h| h.voice.is_some()).count(),
            fading: self.held_fading.len(),
            max_voices: MAX_HELD_VOICES,
        };
        self.held = held;
        self.held_ranks = ranks;
        self.stats.held_heard += heard;
        self.stats.held_inaudible += inaudible;
        self.stats.held_capped += capped;
        self.stats.held_dropped += dropped;
    }

    /// Forget every held loop and fade its voice out: the world was restored, and what was
    /// held belongs to the state that is gone. The holds of the next frame start again.
    fn release_held(&mut self) {
        for h in std::mem::take(&mut self.held).into_values() {
            if let Some(id) = h.voice {
                self.fade_held(id, h.fade_out);
            }
        }
        self.held_refused.clear();
        if !self.output.suspended {
            self.flush_fades();
        }
        self.held_now = HeldStatus { fading: self.held_fading.len(), max_voices: MAX_HELD_VOICES, ..HeldStatus::default() };
    }

    /// Main-thread housekeeping, once per frame (the `audio.update` system). `ears` (see
    /// [`ears`]) hear the held loops from where they are in this frame.
    pub fn frame(&mut self, mut assets: Option<&mut Assets>, ears: Option<&Ears>) {
        self.frames_seen += 1;
        self.poll_loading(assets.as_deref_mut());
        self.reconcile_held(assets, ears);
        if let Some(m) = self.local.as_mut() {
            match self.virtual_clock {
                Some(last) => {
                    // `last` = time up to which audio has been rendered; whole frames only, so
                    // very short frames accumulate instead of rounding to zero.
                    let now = gv_core::perf::now();
                    let last = last.max(now - 0.25);
                    let rate = m.sample_rate() as f64;
                    let frames = ((now - last).max(0.0) * rate) as usize;
                    self.virtual_clock = Some(last + frames as f64 / rate);
                    if frames > 0 {
                        self.scratch.resize(frames * 2, 0.0);
                        m.render(&mut self.scratch, 2);
                    } else {
                        m.process_commands();
                    }
                }
                None => m.process_commands(),
            }
        }
        self.drain_events();
        self.evict_sounds();
    }

    fn elapsed_of(&self, v: &VoiceInfo) -> f64 {
        if v.state == VoiceState::Pending {
            return 0.0;
        }
        self.ctl.shared.frames.load(Relaxed).saturating_sub(v.started_frame) as f64 / self.rate() as f64
    }
}

/// The canonical key of a held loop's sound, or the warning for a reference that is none.
fn held_key(sound: &str) -> Result<String, String> {
    AudioRuntime::key_of(sound).map_err(|e| format!("{} ({})", e.message, hint_of(&e)))
}

fn hint_of(e: &ApiError) -> String {
    e.data.get("hint").and_then(Value::as_str).unwrap_or_default().to_string()
}

const SOUND_HINT: &str = "a sound is 'synth:<kind>?k=v' (audio.synths lists kinds and params) or an asset path '<package>:/<path>.wav|.ogg|.qoa'; audio.sounds lists loaded sounds";

/// What to do about a sound that failed to load or decode (`play` errors, `audio.sounds`,
/// warnings): asset sounds name the exact `assets.info` / `assets.reload` calls.
fn failed_sound_hint(key: &str) -> String {
    if key.starts_with("synth:") {
        return "audio.synths lists the procedural sounds and their parameters".into();
    }
    if !(key.contains(":/") || key.starts_with('/')) {
        return SOUND_HINT.into();
    }
    let p = serde_json::to_string(key).unwrap_or_default();
    format!(
        "check the file (WAV/OGG/QOA): assets.info {{\"path\": {p}}} shows how the path resolves and why it failed; after \
         fixing or adding it, assets.reload {{\"path\": {p}}} (or audio.load) loads it again; audio.sounds shows the state"
    )
}

// ------------------------------------------------------------------- engine-facing functions

/// Take the mixer to hand it to an audio device (`gv_platform::audio::AudioDevice::start`).
/// None if it is already attached or the plugin is missing. Follow with [`set_output`].
pub fn take_mixer(app: &mut App) -> Option<MixerHandle> {
    let mut rt = app.world.runtime_mut::<AudioRuntime>()?;
    let m = rt.local.take()?;
    rt.virtual_clock = None;
    rt.output.backend = "attached".into();
    Some(m)
}

/// Record the device the mixer now renders for (its real sample rate, channels, backend).
pub fn set_output(app: &mut App, info: OutputInfo) {
    if let Some(mut rt) = app.world.runtime_mut::<AudioRuntime>() {
        rt.ctl.shared.sample_rate.store(info.sample_rate.max(1), Relaxed);
        rt.output = info;
    }
}

/// Web: the AudioContext is suspended until a user gesture.
pub fn set_suspended(app: &mut App, suspended: bool) {
    if let Some(mut rt) = app.world.runtime_mut::<AudioRuntime>() {
        rt.output.suspended = suspended;
    }
}

/// The device is gone: start a fresh in-process mixer (playing voices are dropped).
pub fn detach_output(app: &mut App) {
    if let Some(mut rt) = app.world.runtime_mut::<AudioRuntime>() {
        let rate = rt.rate();
        let (ctl, local) = mixer::channel(rate);
        rt.ctl = ctl;
        rt.local = Some(local);
        rt.voices.retain(|_, v| v.state == VoiceState::Pending);
        rt.output = OutputInfo { backend: "none".into(), sample_rate: rate, channels: 2, suspended: false };
        let gains = rt.bus_gain;
        for b in Bus::ALL {
            let _ = rt.send(Cmd::BusGain { bus: b, gain: gains[b.index()] });
        }
    }
}

/// Without a device: advance voices on the real-time clock (no sound) instead of only through
/// `audio.render_offline`. Ignored while a device owns the mixer.
pub fn set_virtual_output(app: &mut App, on: bool) {
    if let Some(mut rt) = app.world.runtime_mut::<AudioRuntime>() {
        if rt.local.is_none() {
            return;
        }
        rt.virtual_clock = on.then(gv_core::perf::now);
        rt.output.backend = if on { "virtual" } else { "none" }.into();
    }
}

/// Register an in-memory sound under `key` (procedural game sounds, tests). Replaces any
/// previous sound with that key (voices already playing keep the old data).
pub fn insert_sound(app: &mut App, key: &str, data: SoundData) -> Result<(), String> {
    let mut rt = app.world.runtime_mut::<AudioRuntime>().ok_or("AudioPlugin is not installed")?;
    let key = AudioRuntime::key_of(key).map_err(|e| e.message)?;
    let used = rt.frames_seen;
    rt.put(key, BankEntry { slot: Slot::Ready(Arc::new(data)), source: None, synth: false, used });
    Ok(())
}

/// Start a voice from Rust: [`AudioRuntime::play`] with the world's assets and [`ears`] (the
/// `audio.play` implementation). With `opts.pos` the sound is heard from that position.
pub fn play(app: &mut App, sound: &str, opts: PlayOpts) -> Result<PlayResult, ApiError> {
    let ears = if opts.pos.is_some() { ears(&app.world) } else { None };
    let mut rt = runtime(app)?;
    let mut assets = app.world.runtime_mut::<Assets>();
    rt.play(assets.as_deref_mut(), ears.as_ref(), sound, opts)
}

/// A one-shot at a world position, for game systems that start many of them (impacts, breaks):
/// it never fails into its caller. The first `audio.Listener` with a `core.Transform2D` hears
/// it once, now ([`hear`]): the gain of the distance multiplies `volume` (0..4), and the pan
/// is fixed for the life of the voice. Without a listener it plays centred at `volume`.
///
/// The rules are those of emitter plays: skipped and counted while the output is suspended;
/// an asset still loading after 30 frames is dropped; a sound that failed or does not exist is
/// one warning for that sound, not one per play. Nothing is merged or capped here: the caller
/// decides how many plays a tick is worth. `audio.status` counts every call under exactly one
/// of `stats.point_plays` (sent to the mixer; a pending one when it starts), `stats.inaudible`
/// (at or beyond the listener's range, or a volume of 0: no bank lookup and no voice) and
/// `stats.point_dropped`. It only writes [`AudioRuntime`], never simulation state.
pub fn play_at(app: &mut App, sound: &str, pos: [f32; 2], volume: f32, pitch: f32, bus: Bus) -> PointPlay {
    if !app.world.has_runtime::<AudioRuntime>() {
        return PointPlay::Dropped;
    }
    let ears = ears(&app.world);
    let Some(mut rt) = app.world.runtime_mut::<AudioRuntime>() else { return PointPlay::Dropped };
    let mut assets = app.world.runtime_mut::<Assets>();
    rt.point(assets.as_deref_mut(), ears.as_ref(), sound, pos, PlayOpts { volume, pitch, bus, ..PlayOpts::default() })
}

/// Hold a loop: `key` (any number its caller picks, one per thing that sounds) should be
/// sounding in the coming frame, like `hold` says. A game system calls this in every frame for
/// everything that sounds now, in the Frame stage before `audio.update` (order -900), which
/// makes it so. (A hold lasts one frame: a system that holds from a tick stage lets go in
/// every frame without a tick, and a Frame system after `audio.update` is heard a frame late.)
///
///
/// - a key held for the first time starts a looping voice that fades in;
/// - while it is held, its volume, pitch, and the gain and pan of where it is follow what is
///   held, smoothed by the mixer. The first `audio.Listener` with a `core.Transform2D` hears it
///   in every frame ([`hear`]), so a loop is heard moving, and so is a listener that moves;
/// - a key that was not held in a frame fades out and its voice ends. Whether a loop sounds
///   while the simulation is paused is its caller's business: one that stops holding gets the
///   fade;
/// - at or beyond the listener's range, or at volume 0, a held key keeps no voice;
/// - at most [`MAX_HELD_VOICES`] mixer voices are spent on held loops, fading ones included:
///   the loudest (volume x gain) have them, and one without a voice takes over only when it
///   is [`HELD_HYSTERESIS`] times louder than one that has one;
/// - a key whose sound or bus changes fades the old voice out and the new one in.
///
/// It never fails into its caller and follows the rules of emitter plays: nothing is started
/// while the output is suspended, a sound that failed or does not exist is one warning for
/// that sound (asked for again every 60 frames, not in every frame), a sound still loading
/// starts when it is there. Numbers out of range are brought into it; a hold with a number
/// that is not finite is not held. The last hold of a key in a frame is the one that counts.
/// `audio.status` counts every held key of every frame in exactly one of `stats.held_heard`,
/// `held_inaudible`, `held_capped` and `held_dropped`; `audio.voices` names the key of a held
/// voice. It only writes [`AudioRuntime`], never simulation state, and a restore forgets
/// every hold.
pub fn hold(app: &App, key: u64, hold: Hold<'_>) {
    if let Some(mut rt) = app.world.runtime_mut::<AudioRuntime>() {
        rt.hold(key, hold);
    }
}

// ------------------------------------------------------------------------------------- systems

fn jitter(tick: u64, entity: gv_core::Entity, name: &str) -> f32 {
    let mut b = Vec::with_capacity(16 + name.len());
    b.extend_from_slice(&tick.to_le_bytes());
    b.extend_from_slice(&entity.to_bits().to_le_bytes());
    b.extend_from_slice(name.as_bytes());
    let h = gv_core::snapshot::fnv1a(&b);
    ((h >> 40) as u32) as f32 / 16_777_216.0 * 2.0 - 1.0
}

struct EmitReq {
    entity: gv_core::Entity,
    volume: f32,
    pan: f32,
    pitch: f32,
}

/// PostTick: turn this tick's signals into plays. Reads the world, writes only [`AudioRuntime`].
fn emitter_system(app: &mut App) {
    if !app.world.has_runtime::<AudioRuntime>() {
        return;
    }
    let tick = app.world.tick;
    let mut reqs: BTreeMap<(String, Bus), EmitReq> = BTreeMap::new();
    let mut merged = 0u64;
    let mut warnings: Vec<String> = Vec::new();
    {
        let signals = app.events::<Signal>();
        if signals.is_empty() {
            return;
        }
        let emitters = app.world.store::<Emitter>();
        if emitters.is_empty() {
            return;
        }
        let listener = ears(&app.world);
        for sig in signals.iter() {
            let Some(em) = emitters.get(sig.entity) else { continue };
            let Some(sound) = em.sounds.get(sig.name.as_ref()).or_else(|| em.sounds.get("*")) else { continue };
            let mut volume = if em.volume.is_finite() { em.volume.clamp(0.0, 4.0) } else { 1.0 };
            if let Some(ptr) = &em.volume_from {
                match sig.data.pointer(ptr).and_then(Value::as_f64) {
                    Some(x) => volume *= ((x.abs() as f32) * em.volume_scale).clamp(0.0, 1.0),
                    None => warnings.push(format!(
                        "audio.Emitter on {}: volume_from '{ptr}' is not a number in signal '{}' data {} (playing at base volume)",
                        sig.entity, sig.name, sig.data
                    )),
                }
            }
            let mut pan = 0.0;
            if em.spatial
                && let Some(ears) = &listener
                && let Some(t) = app.world.get::<Transform2D>(sig.entity)
            {
                let (g, p) = spatialize(&ears.listener, ears.at, t.pos);
                volume *= g;
                pan = p;
            }
            if volume.is_nan() || volume <= 0.0 || volume < em.min_volume.max(0.0) {
                continue;
            }
            let mut pitch = if em.pitch.is_finite() { em.pitch.clamp(0.05, 8.0) } else { 1.0 };
            if em.pitch_jitter > 0.0 {
                pitch *= 1.0 + em.pitch_jitter.min(0.5) * jitter(tick, sig.entity, &sig.name);
            }
            let req = EmitReq { entity: sig.entity, volume, pan, pitch };
            match reqs.entry((sound.clone(), em.bus)) {
                std::collections::btree_map::Entry::Vacant(v) => {
                    v.insert(req);
                }
                std::collections::btree_map::Entry::Occupied(mut o) => {
                    merged += 1;
                    if req.volume > o.get().volume {
                        o.insert(req);
                    }
                }
            }
        }
    }
    let Some(mut rt) = app.world.runtime_mut::<AudioRuntime>() else { return };
    let mut assets = app.world.runtime_mut::<Assets>();
    rt.stats.emitter_merged += merged;
    for w in warnings {
        rt.warn(w);
    }
    if rt.output.suspended {
        rt.stats.emitter_dropped += reqs.len() as u64;
        return;
    }
    for (i, ((sound, bus), r)) in reqs.into_iter().enumerate() {
        if i >= MAX_EMITTER_PLAYS_PER_TICK {
            rt.stats.emitter_dropped += 1;
            continue;
        }
        let opts = PlayOpts { volume: r.volume, pan: r.pan, pitch: r.pitch, looping: Some(false), bus, entity: Some(r.entity), pos: None };
        match rt.play(assets.as_deref_mut(), None, &sound, opts) {
            Ok(_) => rt.stats.emitter_plays += 1,
            Err(e) => {
                rt.stats.emitter_dropped += 1;
                rt.warn(format!("audio.Emitter on {}: cannot play '{sound}': {} ({})", r.entity, e.message, hint_of(&e)));
            }
        }
    }
}

/// Frame: load/decode, start pending voices, advance an in-process mixer, collect ended voices.
fn update_system(app: &mut App) {
    // Every second: load the sounds emitters reference (and keep them from being evicted).
    let (preload, holds): (Vec<String>, bool) = {
        let Some(rt) = app.world.runtime::<AudioRuntime>() else { return };
        let preload = if rt.frames_seen.is_multiple_of(SWEEP_EVERY) {
            let emitters = app.world.store::<Emitter>();
            let refs: BTreeSet<&String> = emitters.iter().flat_map(|(_, em)| em.sounds.values()).collect();
            refs.into_iter().cloned().collect()
        } else {
            Vec::new()
        };
        (preload, !rt.held.is_empty())
    };
    // held loops are heard from where they are in this frame
    let listener = if holds { ears(&app.world) } else { None };
    let Some(mut rt) = app.world.runtime_mut::<AudioRuntime>() else { return };
    let mut assets = app.world.runtime_mut::<Assets>();
    for s in preload {
        if let Err(e) = rt.resolve(&s, assets.as_deref_mut()) {
            rt.warn(format!("audio.Emitter sound '{s}': {} ({})", e.message, hint_of(&e)));
            // remember the bad reference so it is not retried every second
            let used = rt.frames_seen;
            rt.put(s, BankEntry { slot: Slot::Failed(e.message), source: None, synth: false, used });
        }
    }
    rt.frame(assets.as_deref_mut(), listener.as_ref());
    let voices = rt.voices.len() as f64;
    drop(rt);
    drop(assets);
    app.perf.gauge("audio.voices", voices);
}

// ----------------------------------------------------------------------------------------- API

fn default_fade() -> f32 {
    0.01
}
fn default_channels() -> u32 {
    2
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlayParams {
    /// Sound: `synth:<kind>?k=v` (see audio.synths) or an asset path like `core:/sfx/hit.ogg`
    /// (WAV, Ogg Vorbis or QOA).
    pub sound: String,
    /// Linear gain 0..4 (default 1).
    #[serde(default = "one")]
    pub volume: f32,
    /// Stereo balance -1 (left) .. 1 (right), default 0. Not together with `pos`.
    #[serde(default)]
    pub pan: Option<f32>,
    /// Playback rate 0.05..8 (2 = an octave up and twice as fast), default 1.
    #[serde(default = "one")]
    pub pitch: f32,
    /// Loop until stopped. Default: the sound's own hint (synth:motor, synth:arc and synth:hum
    /// loop, others don't). With `pos` a loop stays where it started: one that should follow
    /// its place is a held loop, which a game system holds from Rust (`gv_audio::hold`).
    #[serde(default, rename = "loop")]
    pub looping: Option<bool>,
    /// Bus: sfx (default) | music | ui | master.
    #[serde(default)]
    pub bus: Bus,
    /// World position `[x, y]` (metres, each within ±1e6) the sound comes from. The first
    /// `audio.Listener` with a `core.Transform2D` hears it once, at the start (a loop too): the
    /// gain of the distance multiplies `volume` and the pan is fixed (the reply has `gain` and `pan`). At or
    /// beyond the listener's `range` nothing is started (`state: "inaudible"`, `voice: null`).
    /// Without a listener it plays centred at `volume`.
    #[serde(default)]
    pub pos: Option<[f32; 2]>,
}

/// World positions a play accepts: within this of the origin on each axis.
pub const MAX_PLAY_POS: f32 = 1.0e6;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StopParams {
    /// Stop this voice (id from audio.play / audio.voices).
    #[serde(default)]
    pub voice: Option<u32>,
    /// Stop every voice playing this sound.
    #[serde(default)]
    pub sound: Option<String>,
    /// Stop every voice on this bus.
    #[serde(default)]
    pub bus: Option<Bus>,
    /// Stop every voice.
    #[serde(default)]
    pub all: bool,
    /// Fade-out time in seconds, 0..10 (default 0.01; 0 = cut).
    #[serde(default = "default_fade")]
    pub fade: f32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetVoiceParams {
    /// Voice id from audio.play / audio.voices.
    pub voice: u32,
    /// New linear gain 0..4.
    #[serde(default)]
    pub volume: Option<f32>,
    /// New balance -1..1.
    #[serde(default)]
    pub pan: Option<f32>,
    /// New playback rate 0.05..8 (motor rpm, engine revs).
    #[serde(default)]
    pub pitch: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetBusParams {
    /// master | sfx | music | ui.
    pub bus: Bus,
    /// Linear gain 0..4 (smoothed over a few ms).
    pub volume: f32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VoicesParams {
    /// Only voices on this bus.
    #[serde(default)]
    pub bus: Option<Bus>,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LoadParams {
    /// Sound references to load/synthesize ahead of time (max 256).
    pub sounds: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderOfflineParams {
    /// Seconds of audio to render, 0 < seconds ≤ 60. Advances every voice by that much.
    pub seconds: f64,
    /// Output channels 1 | 2 (default 2).
    #[serde(default = "default_channels")]
    pub channels: u32,
    /// Change the mixer's sample rate first (8000..192000 Hz; default: keep, 48000 initially).
    #[serde(default)]
    pub sample_rate: Option<u32>,
    /// Include the audio as a base64 16-bit WAV (seconds ≤ 10).
    #[serde(default)]
    pub wav: bool,
}

/// Result of `audio.render_offline`.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct RenderResult {
    /// Frames rendered.
    pub frames: usize,
    /// The rate they were rendered at, Hz.
    pub sample_rate: u32,
    /// 1 (mono) or 2 (stereo).
    pub channels: u32,
    /// Max |sample| of the output (after the limiter, ≤ 1).
    pub peak: f32,
    /// Root mean square of the output samples.
    pub rms: f64,
    /// Samples whose mix exceeded 1.0 before the limiter.
    pub clipped: u64,
    /// FNV-1a of the f32 output bits (deterministic: identical natively and in wasm).
    pub hash: String,
    /// Voices the mixer played when the render began.
    pub voices_before: usize,
    /// Voices still playing when it ended.
    pub voices_after: usize,
    /// The output as a base64 16-bit WAV (`wav: true` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wav_base64: Option<String>,
}

/// Result of `audio.stop`.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct StopResult {
    /// The voices that were stopped (they fade out over `fade` seconds).
    pub stopped: Vec<u32>,
}

/// Result of `audio.voices`.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct VoicesResult {
    /// How many voices are listed.
    pub count: usize,
    /// Most voices the mixer plays at once.
    pub max: usize,
    /// The live voices, by id.
    pub voices: Vec<VoiceInfo>,
}

/// Result of `audio.set_bus`.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct BusResult {
    /// The bus.
    pub bus: Bus,
    /// Its gain now.
    pub volume: f32,
    /// Its gain before.
    pub previous: f32,
}

/// The sound bank in numbers (`audio.status`).
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct BankStatus {
    /// Sounds ready to play.
    pub ready: usize,
    /// Sounds whose file is loading.
    pub loading: usize,
    /// Sounds that failed to load or decode.
    pub failed: usize,
    /// Bytes of PCM the ready sounds hold.
    pub bytes: usize,
    /// Of those, bytes of synthesized sounds (dropped when idle, past 64 MiB).
    pub synth_bytes: usize,
}

/// The mixer in numbers (`audio.status`).
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct MixerStatus {
    /// Frames rendered since the start.
    pub frames_rendered: u64,
    /// The same in seconds of output.
    pub seconds_rendered: f64,
    /// Voices active after the last render.
    pub active_voices: u32,
    /// Max |sample| before the limiter since the start.
    pub peak: f32,
    /// Samples whose mix exceeded 1.0 before the limiter.
    pub clipped: u64,
    /// Voice-end events lost (stays 0).
    pub events_dropped: u64,
    /// Render calls.
    pub callbacks: u64,
    /// Time spent rendering per second of output, 0..1.
    pub cpu_load: f64,
}

/// Result of `audio.status`.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct StatusResult {
    /// Where the mixer output goes.
    pub output: OutputInfo,
    /// The rate the mixer renders at, Hz.
    pub mixer_rate: u32,
    /// The gain of every bus, by name (master, sfx, music, ui).
    pub buses: BTreeMap<String, f32>,
    /// Live voices (`audio.voices` lists them).
    pub voices: usize,
    /// Plays that wait for their sound to load.
    pub pending: usize,
    /// Most voices the mixer plays at once.
    pub max_voices: usize,
    /// The sound bank.
    pub sounds: BankStatus,
    /// The mixer.
    pub mixer: MixerStatus,
    /// Held loops as of the last frame (`gv_audio::hold`; `audio.voices` names their keys).
    pub held: HeldStatus,
    /// Counters since startup.
    pub stats: AudioStats,
    /// What went wrong so far, each said once (a sound that failed, a play that was dropped).
    pub warnings: Vec<String>,
}

/// ready | loading | failed: a sound of the bank.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SoundState {
    /// Decoded or synthesized: a play starts at once.
    Ready,
    /// Its file is loading.
    Loading,
    /// It could not be loaded or decoded (`error`, `hint`).
    Failed,
}

/// A sound of the bank (`audio.sounds`, `audio.load`).
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct SoundEntry {
    /// Its canonical key (for `audio.load`: what was asked, when that is no sound).
    pub sound: String,
    /// ready | loading | failed.
    pub state: SoundState,
    /// A ready sound: 1 (mono) or 2 (stereo).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u16>,
    /// A ready sound: its sample rate, Hz.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    /// A ready sound: its length in seconds at pitch 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<f64>,
    /// A ready sound: bytes of PCM it holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<usize>,
    /// A ready sound: it is made to loop (a play loops unless it says otherwise).
    #[serde(rename = "loop", skip_serializing_if = "Option::is_none")]
    pub looping: Option<bool>,
    /// A failed sound: why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// A failed sound: what to do.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl SoundEntry {
    fn of(sound: &str, state: SoundState) -> Self {
        SoundEntry {
            sound: sound.to_string(),
            state,
            channels: None,
            sample_rate: None,
            duration_s: None,
            bytes: None,
            looping: None,
            error: None,
            hint: None,
        }
    }
    fn failed(sound: &str, error: String, hint: String) -> Self {
        SoundEntry { error: Some(error), hint: Some(hint), ..Self::of(sound, SoundState::Failed) }
    }
}

fn check_range(name: &str, v: f32, lo: f32, hi: f32) -> Result<f32, ApiError> {
    if v.is_finite() && (lo..=hi).contains(&v) {
        Ok(v)
    } else {
        Err(ApiError::invalid(format!("{name} = {v} is out of range {lo}..{hi}")).hint(format!("pass {name} between {lo} and {hi}")))
    }
}

fn runtime(app: &App) -> Result<std::cell::RefMut<'_, AudioRuntime>, ApiError> {
    app.world.runtime_mut::<AudioRuntime>().ok_or_else(|| ApiError::internal("AudioRuntime missing").hint("add gv_audio::AudioPlugin"))
}

fn sound_entry(key: &str, slot: &Slot) -> SoundEntry {
    match slot {
        Slot::Ready(d) => SoundEntry {
            channels: Some(d.channels),
            sample_rate: Some(d.rate),
            duration_s: Some(d.duration_s()),
            bytes: Some(d.bytes()),
            looping: Some(d.loop_hint),
            ..SoundEntry::of(key, SoundState::Ready)
        },
        Slot::Loading(_) => SoundEntry::of(key, SoundState::Loading),
        Slot::Failed(e) => SoundEntry::failed(key, e.clone(), failed_sound_hint(key)),
    }
}

/// Render `seconds` from the in-process mixer (the `audio.render_offline` implementation).
pub fn render_offline(app: &mut App, p: RenderOfflineParams) -> Result<RenderResult, ApiError> {
    let mut rt = runtime(app)?;
    let rt = &mut *rt;
    if !(p.seconds.is_finite() && p.seconds > 0.0 && p.seconds <= 60.0) {
        return Err(ApiError::invalid(format!("seconds = {} must be in (0, 60]", p.seconds))
            .hint("render at most 60 s per call; call again to continue"));
    }
    if !(1..=2).contains(&p.channels) {
        return Err(ApiError::invalid(format!("channels = {} (1 or 2)", p.channels)).hint("use channels 1 (mono) or 2 (stereo)"));
    }
    if p.wav && p.seconds > 10.0 {
        return Err(ApiError::invalid("wav output is limited to 10 s").hint("render ≤ 10 s with wav:true, or drop wav for stats only"));
    }
    if let Some(r) = p.sample_rate
        && !(8000..=192_000).contains(&r)
    {
        return Err(ApiError::invalid(format!("sample_rate = {r} is out of range 8000..192000")).hint("typical rates: 44100, 48000"));
    }
    let backend = rt.output.backend.clone();
    let Some(m) = rt.local.as_mut() else {
        return Err(ApiError::bad_state(format!("the mixer is attached to the live audio device ({backend})"))
            .hint("render_offline needs an unattached mixer: run with --mode=nogpu or --mode=headless, or --audio=off"));
    };
    if let Some(r) = p.sample_rate {
        m.set_sample_rate(r);
    }
    let rate = m.sample_rate();
    m.process_commands();
    let voices_before = m.active_voices();
    let ch = p.channels as usize;
    let frames = (p.seconds * rate as f64).round() as usize;
    let mut out = vec![0.0f32; frames * ch];
    let clipped0 = rt.ctl.shared.clipped.load(Relaxed);
    for chunk in out.chunks_mut(4096 * ch) {
        m.render(chunk, ch);
    }
    let voices_after = m.active_voices();
    let clipped = rt.ctl.shared.clipped.load(Relaxed) - clipped0;
    let peak = out.iter().fold(0.0f32, |a, x| a.max(x.abs()));
    let rms = if out.is_empty() { 0.0 } else { (out.iter().map(|&x| x as f64 * x as f64).sum::<f64>() / out.len() as f64).sqrt() };
    let mut bytes = Vec::with_capacity(out.len() * 4);
    for x in &out {
        bytes.extend_from_slice(&x.to_bits().to_le_bytes());
    }
    let hash = gv_core::snapshot::hash_hex(gv_core::snapshot::fnv1a(&bytes));
    let wav_base64 = p.wav.then(|| base64::engine::general_purpose::STANDARD.encode(sound::encode_wav16(ch as u16, rate, &out)));
    rt.output.sample_rate = rate;
    rt.drain_events();
    Ok(RenderResult { frames, sample_rate: rate, channels: p.channels, peak, rms, clipped, hash, voices_before, voices_after, wav_base64 })
}

fn register_api(app: &mut App) {
    app.api.add(
        "audio.play",
        spec("audio", "Play a sound (synth:<kind>?k=v or an asset path), with `pos` from a place in the world; returns the voice id (null: out of the listener's range, nothing started)")
            .returns::<PlayResult>()
            .example(json!({"sound": "synth:clank?freq=300", "volume": 0.8, "pan": -0.3})),
        |app, p: PlayParams| {
            check_range("volume", p.volume, 0.0, 4.0)?;
            let pan = check_range("pan", p.pan.unwrap_or(0.0), -1.0, 1.0)?;
            check_range("pitch", p.pitch, 0.05, 8.0)?;
            if let Some(pos) = p.pos {
                if p.pan.is_some() {
                    return Err(ApiError::invalid("pos and pan are both given").hint(
                        "pick one: `pos` places the sound in the world and the audio.Listener decides its pan (the reply says which); \
                         `pan` plays it unplaced at that balance",
                    ));
                }
                if let Some(i) = pos.iter().position(|v| !(v.is_finite() && v.abs() <= MAX_PLAY_POS)) {
                    return Err(ApiError::invalid(format!("pos[{i}] = {} is not a world position", pos[i]))
                        .hint(format!("pos is [x, y] in metres, each a finite number within ±{MAX_PLAY_POS}")));
                }
            }
            let opts = PlayOpts { volume: p.volume, pan, pitch: p.pitch, looping: p.looping, bus: p.bus, entity: None, pos: p.pos };
            play(app, &p.sound, opts)
        },
    );
    app.api.add(
        "audio.stop",
        spec("audio", "Stop voices: one voice, every voice of a sound, a bus, or all (with fade)")
            .returns::<StopResult>()
            .example(json!({"voice": 3, "fade": 0.1})),
        |app, p: StopParams| {
            let selectors = p.voice.is_some() as u8 + p.sound.is_some() as u8 + p.bus.is_some() as u8 + p.all as u8;
            if selectors != 1 {
                return Err(ApiError::invalid("give exactly one of voice | sound | bus | all:true")
                    .hint("e.g. {\"voice\": 3} or {\"sound\": \"synth:motor\"} or {\"all\": true}"));
            }
            check_range("fade", p.fade, 0.0, 10.0)?;
            let mut rt = runtime(app)?;
            let mut stopped = Vec::new();
            if let Some(id) = p.voice {
                if !rt.stop_voice(id, p.fade)? {
                    let ids: Vec<u32> = rt.voices.keys().copied().take(20).collect();
                    return Err(ApiError::not_found("voice", id)
                        .with("voices", json!(ids))
                        .hint("audio.voices lists live voices; one-shot voices end by themselves"));
                }
                stopped.push(id);
            } else {
                let key = match &p.sound {
                    Some(s) => Some(AudioRuntime::key_of(s)?),
                    None => None,
                };
                let ids: Vec<u32> = rt
                    .voices
                    .values()
                    .filter(|v| p.all || key.as_deref().is_some_and(|k| v.sound == k) || p.bus.is_some_and(|b| v.bus == b))
                    .map(|v| v.voice)
                    .collect();
                for id in ids {
                    if rt.stop_voice(id, p.fade)? {
                        stopped.push(id);
                    }
                }
            }
            Ok(StopResult { stopped })
        },
    );
    app.api.add(
        "audio.set_voice",
        spec("audio", "Change a playing voice's volume / pan / pitch (smoothed)")
            .returns::<VoiceInfo>()
            .example(json!({"voice": 3, "pitch": 1.5})),
        |app, p: SetVoiceParams| {
            if p.volume.is_none() && p.pan.is_none() && p.pitch.is_none() {
                return Err(ApiError::invalid("nothing to change").hint("pass at least one of volume, pan, pitch"));
            }
            if let Some(v) = p.volume {
                check_range("volume", v, 0.0, 4.0)?;
            }
            if let Some(v) = p.pan {
                check_range("pan", v, -1.0, 1.0)?;
            }
            if let Some(v) = p.pitch {
                check_range("pitch", v, 0.05, 8.0)?;
            }
            let mut rt = runtime(app)?;
            let Some(state) = rt.voices.get(&p.voice).map(|v| v.state) else {
                return Err(ApiError::not_found("voice", p.voice).hint("audio.voices lists live voices"));
            };
            if state == VoiceState::Pending {
                if let Some(pe) = rt.pending.iter_mut().find(|x| x.id == p.voice) {
                    pe.params.volume = p.volume.unwrap_or(pe.params.volume);
                    pe.params.pan = p.pan.unwrap_or(pe.params.pan);
                    pe.params.pitch = p.pitch.unwrap_or(pe.params.pitch);
                }
            } else {
                rt.send(Cmd::Set { id: p.voice, volume: p.volume, pan: p.pan, pitch: p.pitch })?;
            }
            // sending first collects ended voices: this one may have just finished
            let Some(v) = rt.voices.get_mut(&p.voice) else {
                return Err(ApiError::not_found("voice", p.voice).hint("the voice has just ended; audio.voices lists live voices"));
            };
            v.volume = p.volume.unwrap_or(v.volume);
            v.pan = p.pan.unwrap_or(v.pan);
            v.pitch = p.pitch.unwrap_or(v.pitch);
            Ok(v.clone())
        },
    );
    app.api.add(
        "audio.voices",
        spec("audio", "Live voices: id, sound, state, bus, volume/pan/pitch, loop, elapsed")
            .host()
            .returns::<VoicesResult>()
            .example(json!({})),
        |app, p: VoicesParams| {
            let rt = runtime(app)?;
            let voices: Vec<VoiceInfo> = rt
                .voices
                .values()
                .filter(|v| p.bus.is_none_or(|b| v.bus == b))
                .map(|v| VoiceInfo { elapsed_s: rt.elapsed_of(v), ..v.clone() })
                .collect();
            Ok(VoicesResult { count: voices.len(), max: MAX_VOICES, voices })
        },
    );
    app.api.add(
        "audio.set_bus",
        spec("audio", "Set a bus gain (master | sfx | music | ui)").returns::<BusResult>().example(json!({"bus": "music", "volume": 0.5})),
        |app, p: SetBusParams| {
            check_range("volume", p.volume, 0.0, 4.0)?;
            let mut rt = runtime(app)?;
            rt.send(Cmd::BusGain { bus: p.bus, gain: p.volume })?;
            let previous = std::mem::replace(&mut rt.bus_gain[p.bus.index()], p.volume);
            Ok(BusResult { bus: p.bus, volume: p.volume, previous })
        },
    );
    app.api.add(
        "audio.status",
        spec("audio", "Output device, bus gains, voice/sound counts, mixer load and counters")
            .host()
            .returns::<StatusResult>()
            .example(json!({})),
        |app, _: NoParams| {
            let rt = runtime(app)?;
            let sh = &rt.ctl.shared;
            let frames = sh.frames.load(Relaxed);
            let render_s = sh.render_ns.load(Relaxed) as f64 * 1e-9;
            let audio_s = frames as f64 / rt.rate() as f64;
            let (mut ready, mut loading, mut failed, mut bytes) = (0, 0, 0, 0usize);
            for e in rt.bank.values() {
                match &e.slot {
                    Slot::Ready(d) => {
                        ready += 1;
                        bytes += d.bytes();
                    }
                    Slot::Loading(_) => loading += 1,
                    Slot::Failed(_) => failed += 1,
                }
            }
            let buses: BTreeMap<String, f32> = Bus::ALL.iter().map(|b| (b.name().to_string(), rt.bus_gain[b.index()])).collect();
            Ok(StatusResult {
                output: rt.output.clone(),
                mixer_rate: rt.rate(),
                buses,
                voices: rt.voices.len(),
                pending: rt.pending.len(),
                max_voices: MAX_VOICES,
                sounds: BankStatus { ready, loading, failed, bytes, synth_bytes: rt.synth_bytes },
                mixer: MixerStatus {
                    frames_rendered: frames,
                    seconds_rendered: audio_s,
                    active_voices: sh.active.load(Relaxed),
                    peak: f32::from_bits(sh.peak_bits.load(Relaxed)),
                    clipped: sh.clipped.load(Relaxed),
                    events_dropped: sh.events_dropped.load(Relaxed),
                    callbacks: sh.renders.load(Relaxed),
                    cpu_load: if audio_s > 0.0 { render_s / audio_s } else { 0.0 },
                },
                held: rt.held_now.clone(),
                stats: rt.stats.clone(),
                warnings: rt.warnings.iter().cloned().collect(),
            })
        },
    );
    app.api.add(
        "audio.sounds",
        spec("audio", "Sounds in the bank: ready / loading / failed, format, duration, bytes")
            .host()
            .returns::<Vec<SoundEntry>>()
            .example(json!({})),
        |app, _: NoParams| {
            let rt = runtime(app)?;
            Ok(rt.bank.iter().map(|(k, e)| sound_entry(k, &e.slot)).collect::<Vec<SoundEntry>>())
        },
    );
    app.api.add(
        "audio.synths",
        spec("audio", "Procedural sound kinds and their parameters (for synth:<kind>?k=v)")
            .returns::<Vec<synth::KindInfo>>()
            .example(json!({})),
        |_app, _: NoParams| Ok(synth::describe()),
    );
    app.api.add(
        "audio.load",
        spec("audio", "Preload / synthesize sounds so the first play is instant")
            .host()
            .returns::<Vec<SoundEntry>>()
            .example(json!({"sounds": ["synth:click", "core:/sfx/hit.ogg"]})),
        |app, p: LoadParams| {
            if p.sounds.len() > 256 {
                return Err(ApiError::invalid(format!("{} sounds (max 256 per call)", p.sounds.len())).hint("split into several calls"));
            }
            let mut rt = runtime(app)?;
            let mut assets = app.world.runtime_mut::<Assets>();
            let out: Vec<SoundEntry> = p
                .sounds
                .iter()
                .map(|s| match rt.load(s, assets.as_deref_mut()) {
                    Ok((k, slot)) => sound_entry(&k, &slot),
                    Err(e) => SoundEntry::failed(s, e.message.clone(), hint_of(&e)),
                })
                .collect();
            Ok(out)
        },
    );
    app.api.add(
        "audio.render_offline",
        spec("audio", "Render N seconds from the unattached mixer (no device): stats, hash, optional WAV")
            .control_only()
            .returns::<RenderResult>()
            .example(json!({"seconds": 1.0})),
        render_offline,
    );
}

// ---------------------------------------------------------------------------------------- plugin

/// Audio subsystem: components, runtime, systems, `audio.*` API.
#[derive(Default)]
pub struct AudioPlugin {}

impl Plugin for AudioPlugin {
    fn name(&self) -> &'static str {
        "audio"
    }
    fn build(&self, app: &mut App) {
        app.world
            .register::<Emitter>(
                "Plays sounds when the entity receives signals: {sounds: {signal_name: sound}, volume, pitch, pitch_jitter, bus, spatial, volume_from, volume_scale, min_volume}. Never affects simulation.",
            )
            .register::<Listener>("Ears for spatial audio.Emitter sounds (needs core.Transform2D): range, inner, pan_width in metres.");
        app.world.insert_runtime(AudioRuntime::new());
        // Late in PostTick so signals sent by PostTick systems (script dispatch) are seen; event
        // queues are cleared at i32::MAX.
        app.add_system(Stage::PostTick, "audio.emitters", i32::MAX - 100, emitter_system);
        // After assets.poll (-1000).
        app.add_system(Stage::Frame, "audio.update", -900, update_system);
        // What was held belongs to the world that was replaced.
        app.add_system(Stage::PostRestore, "audio.release_held", 0, |app| {
            if let Some(mut rt) = app.world.runtime_mut::<AudioRuntime>() {
                rt.release_held();
            }
        });
        register_api(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(rt: &AudioRuntime) -> (u64, u64, u64, u64) {
        (rt.stats.point_plays, rt.stats.point_dropped, rt.stats.inaudible, rt.stats.played)
    }

    /// A `play_at` whose asset is still loading waits for it for 30 frames: it is counted as a
    /// play when it starts, and as dropped when the asset takes longer or fails.
    #[test]
    fn pending_point_plays_start_or_are_dropped() {
        let mut rt = AudioRuntime::new();
        for key in ["test:/soon.wav", "test:/slow.wav", "test:/broken.wav"] {
            rt.put(key.into(), BankEntry { slot: Slot::Loading(AssetId(7)), source: None, synth: false, used: 0 });
        }
        let opts = PlayOpts { volume: 0.5, ..PlayOpts::default() };
        let mut ids = Vec::new();
        for key in ["test:/soon.wav", "test:/slow.wav", "test:/broken.wav"] {
            match rt.point(None, None, key, [1.0, 0.0], opts) {
                PointPlay::Pending(id) => ids.push(id),
                other => panic!("{key}: {other:?}"),
            }
        }
        assert_eq!((stats(&rt), rt.pending.len(), rt.voices.len()), ((0, 0, 0, 0), 3, 3));
        assert!(rt.voices.values().all(|v| v.state == VoiceState::Pending && v.pos == Some([1.0, 0.0]) && !v.looping));
        for _ in 0..10 {
            rt.frame(None, None);
        }
        assert_eq!((stats(&rt), rt.pending.len()), ((0, 0, 0, 0), 3), "still within their 30 frames");
        // one arrives, one fails
        let tone = Arc::new(SoundData::new(1, 48_000, vec![0.25; 48_000]).unwrap());
        rt.bank.get_mut("test:/soon.wav").unwrap().slot = Slot::Ready(tone);
        rt.bank.get_mut("test:/broken.wav").unwrap().slot = Slot::Failed("not a sound".into());
        rt.frame(None, None);
        assert_eq!((stats(&rt), rt.pending.len()), ((1, 1, 0, 1), 1));
        assert_eq!(rt.voices.get(&ids[0]).map(|v| (v.state, v.volume, v.duration_s)), Some((VoiceState::Playing, 0.5, Some(1.0))));
        assert!(!rt.voices.contains_key(&ids[2]));
        // the third never comes: dropped once its 30 frames are over, and not before
        for _ in 0..EMITTER_PENDING_FRAMES - 11 {
            rt.frame(None, None);
        }
        assert_eq!((stats(&rt), rt.pending.len()), ((1, 1, 0, 1), 1));
        rt.frame(None, None);
        assert_eq!((stats(&rt), rt.pending.len()), ((1, 2, 0, 1), 0));
        assert_eq!(rt.voices.keys().copied().collect::<Vec<_>>(), vec![ids[0]]);
        // an API play of a loading sound waits for as long as it takes; an out-of-range one is
        // not queued at all
        let ears = Ears { listener: Listener::default(), at: [0.0, 0.0] };
        let api = rt.play(None, Some(&ears), "test:/slow.wav", PlayOpts { pos: Some([4.0, 0.0]), ..PlayOpts::default() }).unwrap();
        assert_eq!(
            (api.state, api.gain, api.pan),
            (PlayState::Pending, Some(spatialize(&ears.listener, [0.0, 0.0], [4.0, 0.0]).0), Some(0.4))
        );
        let far = rt.play(None, Some(&ears), "test:/slow.wav", PlayOpts { pos: Some([40.0, 0.0]), ..PlayOpts::default() }).unwrap();
        assert_eq!((far.state, far.voice, far.gain, far.pan), (PlayState::Inaudible, None, Some(0.0), Some(1.0)));
        for _ in 0..100 {
            rt.frame(None, None);
        }
        assert_eq!((stats(&rt), rt.pending.len()), ((1, 2, 1, 1), 1));
    }

    #[test]
    fn hearing_is_bounded_whatever_the_listener() {
        assert_eq!(hear(None, [1.0e9, f32::NAN]), (1.0, 0.0), "no ears: centred at full volume");
        let ears = |l: Listener, at: [f32; 2]| Ears { listener: l, at };
        let e = ears(Listener::default(), [0.0, 0.0]);
        assert_eq!(hear(Some(&e), [0.0, 3.0]), (1.0, 0.0));
        assert_eq!(hear(Some(&e), [-30.0, 0.0]), (0.0, -1.0));
        assert_eq!(hear(Some(&e), [5.0, 0.0]), spatialize(&e.listener, e.at, [5.0, 0.0]));
        // numbers that are not numbers, in the listener, where it is or in the source: gain 0
        // or a finite gain and pan, never a NaN
        let bad = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -1.0, 1.0e30];
        for &range in &bad {
            for &inner in &bad {
                for &pan_width in &bad {
                    for &x in &bad {
                        for at in [[x, 0.0], [0.0, x]] {
                            let (g, p) = hear(Some(&ears(Listener { range, inner, pan_width }, at)), [1.0, 2.0]);
                            assert!((0.0..=1.0).contains(&g) && (-1.0..=1.0).contains(&p), "{range} {inner} {pan_width} {at:?}: {g} {p}");
                            let (g, p) = hear(Some(&ears(Listener { range, inner, pan_width }, [1.0, 2.0])), at);
                            assert!(
                                (0.0..=1.0).contains(&g) && (-1.0..=1.0).contains(&p),
                                "{range} {inner} {pan_width} from {at:?}: {g} {p}"
                            );
                        }
                    }
                }
            }
        }
    }

    fn held(rt: &AudioRuntime) -> [u64; 7] {
        let s = &rt.stats;
        [s.held_started, s.held_faded, s.held_lost, s.held_heard, s.held_inaudible, s.held_capped, s.held_dropped]
    }

    fn loop_of(value: f32) -> Arc<SoundData> {
        Arc::new(SoundData::new(1, 48_000, vec![value; 4800]).unwrap())
    }

    /// A held key whose file is still loading has no voice and is counted as dropped, frame by
    /// frame, without a warning; it starts in the frame the file is there. One whose file
    /// failed is one warning, and is asked for again 60 frames later, not in every frame.
    #[test]
    fn held_keys_wait_for_a_sound_that_loads_and_ask_rarely_for_one_that_failed() {
        let mut rt = AudioRuntime::new();
        for key in ["test:/soon.wav", "test:/broken.wav"] {
            rt.put(key.into(), BankEntry { slot: Slot::Loading(AssetId(7)), source: None, synth: false, used: 0 });
        }
        let frame = |rt: &mut AudioRuntime| {
            rt.hold(1, Hold::at("test:/soon.wav", [0.0, 0.0]));
            rt.hold(2, Hold::at("test:/broken.wav", [0.0, 0.0]));
            rt.frame(None, None);
        };
        for _ in 0..10 {
            frame(&mut rt);
        }
        assert_eq!((held(&rt), rt.voices.len(), rt.warnings.len(), rt.pending.len()), ([0, 0, 0, 0, 0, 0, 20], 0, 0, 0));
        assert_eq!((rt.held_voice(1), rt.held_now.keys, rt.held_now.voices), (None, 2, 0));
        rt.bank.get_mut("test:/soon.wav").unwrap().slot = Slot::Ready(loop_of(0.25));
        rt.bank.get_mut("test:/broken.wav").unwrap().slot = Slot::Failed("not a sound".into());
        frame(&mut rt);
        assert_eq!((held(&rt), rt.voices.len(), rt.warnings.len()), ([1, 0, 0, 1, 0, 0, 21], 1, 1));
        let voice = rt.held_voice(1).expect("it started");
        assert_eq!(rt.voices[&voice].held, Some(1));
        assert!(rt.voices[&voice].looping && rt.voices[&voice].duration_s == Some(0.1));
        // the file is repaired ten frames later: the key hears of it when it asks again, 60
        // frames after it was refused
        for _ in 0..10 {
            frame(&mut rt);
        }
        rt.bank.get_mut("test:/broken.wav").unwrap().slot = Slot::Ready(loop_of(0.5));
        for _ in 0..49 {
            frame(&mut rt);
            assert_eq!(rt.held_voice(2), None);
        }
        assert_eq!(held(&rt), [1, 0, 0, 60, 0, 0, 80]);
        frame(&mut rt);
        assert!(rt.held_voice(2).is_some());
        assert_eq!((held(&rt), rt.warnings.len()), ([2, 0, 0, 62, 0, 0, 80], 1));
    }

    /// A device that does not take commands (a full queue): a hold that cannot start is counted
    /// as dropped and starts when there is room; what a key holds reaches its voice later; a
    /// fade that could not be sent is sent later. No voice is left without an owner.
    #[test]
    fn a_full_command_queue_loses_no_held_voice() {
        let mut rt = AudioRuntime::new();
        rt.put("loop".into(), BankEntry { slot: Slot::Ready(loop_of(0.25)), source: None, synth: false, used: 0 });
        let fill = |rt: &mut AudioRuntime| {
            let mut n = 0;
            while rt.ctl.cmds.push(Cmd::BusGain { bus: Bus::Ui, gain: 1.0 }).is_ok() {
                n += 1;
            }
            n
        };
        // a device owns the mixer and is not running it (when it runs, it takes 512 commands at a time)
        let mut device = rt.local.take().unwrap();
        let run = |device: &mut MixerHandle| (0..3).for_each(|_| device.process_commands());
        assert!(fill(&mut rt) > 1000);
        for _ in 0..3 {
            rt.hold(1, Hold::at("loop", [0.0, 0.0]));
            rt.frame(None, None);
        }
        assert_eq!((held(&rt), rt.voices.len(), rt.stats.queue_full), ([0, 0, 0, 0, 0, 0, 3], 0, 3));
        // it runs again: the next frame starts the voice
        run(&mut device);
        rt.hold(1, Hold::at("loop", [0.0, 0.0]));
        rt.frame(None, None);
        let voice = rt.held_voice(1).unwrap();
        assert_eq!((held(&rt), rt.voices.len()), ([1, 0, 0, 1, 0, 0, 3], 1));
        // full again while the key asks for another volume: the mirror says what the mixer has
        run(&mut device);
        fill(&mut rt);
        rt.hold(1, Hold { volume: 0.5, pitch: 2.0, ..Hold::at("loop", [0.0, 0.0]) });
        rt.frame(None, None);
        assert_eq!((rt.voices[&voice].volume, rt.voices[&voice].pitch, rt.stats.queue_full), (1.0, 1.0, 4));
        run(&mut device);
        rt.hold(1, Hold { volume: 0.5, pitch: 2.0, ..Hold::at("loop", [0.0, 0.0]) });
        rt.frame(None, None);
        assert_eq!((rt.voices[&voice].volume, rt.voices[&voice].pitch, rt.stats.queue_full), (0.5, 2.0, 4));
        // full while the key is let go: the fade is owed, and paid when there is room
        run(&mut device);
        fill(&mut rt);
        rt.frame(None, None);
        assert_eq!(
            (held(&rt), rt.voices[&voice].state, rt.held_now.fading, rt.held.len()),
            ([1, 1, 0, 3, 0, 0, 3], VoiceState::Playing, 1, 0)
        );
        rt.frame(None, None);
        assert_eq!((rt.voices[&voice].state, rt.held_now.fading), (VoiceState::Playing, 1), "still owed");
        run(&mut device);
        rt.frame(None, None);
        assert_eq!((rt.voices[&voice].state, rt.held_now.fading), (VoiceState::Stopping, 1));
        let mut out = vec![0.0; 2 * 4800];
        device.render(&mut out, 2);
        rt.frame(None, None);
        assert_eq!((held(&rt), rt.voices.len(), rt.held_now.fading, rt.stats.stopped), ([1, 1, 0, 3, 0, 0, 3], 0, 0, 1));
        assert_eq!(device.active_voices(), 0);
    }

    /// The sound of a held key stays in the bank for as long as the key is held, with or
    /// without a voice, and leaves it like any other when the key is let go.
    #[test]
    fn a_held_sound_is_not_evicted() {
        let mut rt = AudioRuntime::new();
        let ears = Ears { listener: Listener::default(), at: [0.0, 0.0] };
        // 16 loud keys have the voices; key 99 is in earshot and has none
        for _ in 0..SOUND_EVICT_FRAMES + 2 * SWEEP_EVERY {
            for k in 0..16 {
                rt.hold(k, Hold::at("synth:hum", [0.0, 0.0]));
            }
            rt.hold(99, Hold { volume: 0.1, ..Hold::at("synth:hum?freq=70", [0.0, 0.0]) });
            rt.frame(None, Some(&ears));
        }
        assert_eq!((rt.held_voice(99), rt.held_now.voices), (None, 16));
        assert_eq!(rt.stats.held_started, 16);
        let sounds: Vec<&String> = rt.bank.keys().collect();
        assert_eq!(sounds.len(), 1, "a key without a voice does not make its sound: {sounds:?}");
        assert_eq!(rt.stats.sounds_evicted, 0);
        // let go: the voices end, and the sound leaves the bank when its time is up
        let mut device = rt.local.take().unwrap();
        let mut out = vec![0.0; 2 * 9600];
        rt.frame(None, None);
        device.render(&mut out, 2);
        rt.local = Some(device);
        for _ in 0..SOUND_EVICT_FRAMES + 2 * SWEEP_EVERY {
            rt.frame(None, None);
        }
        assert_eq!((rt.voices.len(), rt.bank.len(), rt.stats.sounds_evicted), (0, 0, 1));
    }
}
