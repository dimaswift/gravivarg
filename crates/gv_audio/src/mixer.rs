//! Real-time mixer. The main thread owns a [`MixerControl`] (command producer + event consumer);
//! the platform audio callback owns the [`MixerHandle`] and calls [`MixerHandle::render`].
//!
//! Real-time rules for `render`: no allocation, no locks, no syscalls besides a clock read,
//! bounded work (≤ [`MAX_VOICES`] voices, ≤ 512 commands per callback). Sounds arrive as
//! `Arc<SoundData>` inside commands and go back to the main thread inside [`Event`]s, so the
//! audio thread never frees sample memory.
//!
//! Signal path per voice: linear-interpolated resampling (step = pitch × src_rate / out_rate;
//! a voice with a `glide` moves its pitch there per sample) → per-sample smoothed balance gains
//! (× a linear fade-in, × a linear fade-out once stopped) → bus buffer. Buses: `master` (direct voices) + `sfx`,
//! `music`, `ui`, each with a smoothed gain; the sum × master gain goes through
//! [`dmath::soft_limit`] (identity below 0.75). Everything uses IEEE `+ - * /` only, so an
//! offline render is bit-identical natively and in wasm.
use crate::{
    dmath,
    ring::{Consumer, Producer, spsc},
    sound::SoundData,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicU64, Ordering::Relaxed},
};

/// Simultaneous voices. Starting one more steals the oldest non-looping voice.
pub const MAX_VOICES: usize = 64;
/// Internal block (frames): parameter changes (pitch, bus gain targets) apply per block.
pub const BLOCK: usize = 256;
/// Default output rate before a device reports its own.
pub const DEFAULT_RATE: u32 = 48_000;
const CMD_CAPACITY: usize = 1024;
const EVENT_CAPACITY: usize = 1024;
const GRAVE_CAPACITY: usize = 256;
const MAX_CMDS_PER_RENDER: usize = 512;
/// Gain smoothing time constant (seconds): de-zippers volume/pan/bus changes.
const SMOOTH_TAU: f32 = 0.004;

/// Mixer bus. Voices play on `sfx` (default), `music`, `ui` or `master` (bypasses sub-bus gain);
/// the `master` gain scales everything.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum Bus {
    Master,
    #[default]
    Sfx,
    Music,
    Ui,
}

impl Bus {
    pub const ALL: [Bus; 4] = [Bus::Master, Bus::Sfx, Bus::Music, Bus::Ui];
    pub fn index(self) -> usize {
        self as usize
    }
    pub fn name(self) -> &'static str {
        match self {
            Bus::Master => "master",
            Bus::Sfx => "sfx",
            Bus::Music => "music",
            Bus::Ui => "ui",
        }
    }
}

/// Parameters of a voice (validated by the caller; clamped again here).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceParams {
    pub volume: f32,
    pub pan: f32,
    pub pitch: f32,
    pub looping: bool,
    pub bus: Bus,
    /// Frames over which the voice rises from silence when it starts (linear; 0 = it starts at
    /// its volume, as a one-shot does).
    pub fade_in: u32,
    /// Time constant in seconds with which the pitch follows a [`Cmd::Set`], per sample
    /// (0 = the new pitch applies from the next block on, as a step). Held loops glide.
    pub glide: f32,
}

impl Default for VoiceParams {
    fn default() -> Self {
        VoiceParams { volume: 1.0, pan: 0.0, pitch: 1.0, looping: false, bus: Bus::Sfx, fade_in: 0, glide: 0.0 }
    }
}

/// Main → audio thread.
pub enum Cmd {
    Play {
        id: u32,
        sound: Arc<SoundData>,
        params: VoiceParams,
    },
    Set {
        id: u32,
        volume: Option<f32>,
        pan: Option<f32>,
        pitch: Option<f32>,
    },
    Stop {
        id: u32,
        fade_frames: u32,
    },
    /// Stop every voice on `bus` (`None` = all voices).
    StopBus {
        bus: Option<Bus>,
        fade_frames: u32,
    },
    BusGain {
        bus: Bus,
        gain: f32,
    },
}

/// Why a voice ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    /// Reached the end of a non-looping sound.
    Finished,
    /// `audio.stop` (after its fade).
    Stopped,
    /// Taken over by a newer voice (all slots busy).
    Stolen,
    /// Never started: all slots busy with looping voices.
    Rejected,
}

/// Audio → main thread: a voice is gone; carries the sound back so it is dropped on the main thread.
pub struct Event {
    pub id: u32,
    pub reason: EndReason,
    pub sound: Arc<SoundData>,
}

/// Counters shared with the main thread (relaxed atomics; stats only).
#[derive(Default)]
pub struct Shared {
    /// Output sample rate (Hz) the mixer renders at; the main thread sets it from the device.
    pub sample_rate: AtomicU32,
    /// Frames rendered since creation.
    pub frames: AtomicU64,
    /// Voices active after the last render.
    pub active: AtomicU32,
    /// Max |sample| before the limiter since the last [`Shared::take_peak`] (f32 bits).
    pub peak_bits: AtomicU32,
    /// Samples whose pre-limiter magnitude exceeded 1.0 (would have clipped).
    pub clipped: AtomicU64,
    /// `render` calls.
    pub renders: AtomicU64,
    /// Wall time spent in `render` (ns, monotonic clock).
    pub render_ns: AtomicU64,
    /// Voice-end events lost because the event ring and the overflow were full. Stays 0: the
    /// main thread drains events before every command it queues (see `AudioRuntime::send`).
    pub events_dropped: AtomicU64,
}

impl Shared {
    /// Peak since the previous call, then reset.
    pub fn take_peak(&self) -> f32 {
        f32::from_bits(self.peak_bits.swap(0, Relaxed))
    }
}

struct Voice {
    /// 0 = free slot.
    id: u32,
    sound: Option<Arc<SoundData>>,
    /// Read position in source frames.
    pos: f64,
    params: VoiceParams,
    /// Current (smoothed) left/right gains.
    gl: f32,
    gr: f32,
    /// Linear fade-out: frames left / total (total 0 = not fading).
    fade_left: u32,
    fade_total: u32,
    /// Linear fade-in: frames of `params.fade_in` still to rise through (0 = risen).
    rise_left: u32,
    /// The pitch it plays at now (a voice with a glide moves it towards `params.pitch`).
    pitch_now: f32,
    /// Start order (for stealing the oldest).
    seq: u64,
}

impl Voice {
    fn empty() -> Voice {
        Voice {
            id: 0,
            sound: None,
            pos: 0.0,
            params: VoiceParams::default(),
            gl: 0.0,
            gr: 0.0,
            fade_left: 0,
            fade_total: 0,
            rise_left: 0,
            pitch_now: 1.0,
            seq: 0,
        }
    }
    fn targets(&self) -> (f32, f32) {
        let p = &self.params;
        (p.volume * (1.0 - p.pan).min(1.0), p.volume * (1.0 + p.pan).min(1.0))
    }
}

fn sanitize(mut p: VoiceParams) -> VoiceParams {
    p.volume = if p.volume.is_finite() { p.volume.clamp(0.0, 4.0) } else { 1.0 };
    p.pan = if p.pan.is_finite() { p.pan.clamp(-1.0, 1.0) } else { 0.0 };
    p.pitch = if p.pitch.is_finite() { p.pitch.clamp(0.01, 16.0) } else { 1.0 };
    p.glide = if p.glide.is_finite() { p.glide.clamp(0.0, 1.0) } else { 0.0 };
    p
}

/// The mixer state (owned by whoever renders: the audio callback or an offline render).
pub struct Mixer {
    cmds: Consumer<Cmd>,
    events: Producer<Event>,
    shared: Arc<Shared>,
    voices: Box<[Voice]>,
    /// 4 stereo bus buffers of BLOCK frames, interleaved L/R: [master-direct, sfx, music, ui].
    bus_buf: Box<[f32]>,
    /// Final stereo block.
    mix: Box<[f32]>,
    bus_target: [f32; 4],
    bus_gain: [f32; 4],
    /// Events that did not fit into the event ring (retried next render; never reallocates).
    grave: Vec<Event>,
    seq: u64,
    rate: u32,
    smooth_k: f32,
}

/// Main-thread side of a mixer.
pub struct MixerControl {
    pub cmds: Producer<Cmd>,
    pub events: Consumer<Event>,
    pub shared: Arc<Shared>,
}

/// Create a connected control/mixer pair rendering at `sample_rate`.
pub fn channel(sample_rate: u32) -> (MixerControl, MixerHandle) {
    let (cp, cc) = spsc::<Cmd>(CMD_CAPACITY);
    let (ep, ec) = spsc::<Event>(EVENT_CAPACITY);
    let shared = Arc::new(Shared::default());
    shared.sample_rate.store(sample_rate.max(1), Relaxed);
    let mixer = Mixer {
        cmds: cc,
        events: ep,
        shared: shared.clone(),
        voices: (0..MAX_VOICES).map(|_| Voice::empty()).collect(),
        bus_buf: vec![0.0; 4 * BLOCK * 2].into_boxed_slice(),
        mix: vec![0.0; BLOCK * 2].into_boxed_slice(),
        bus_target: [1.0; 4],
        bus_gain: [1.0; 4],
        grave: Vec::with_capacity(GRAVE_CAPACITY),
        seq: 0,
        rate: 0,
        smooth_k: 1.0,
    };
    (MixerControl { cmds: cp, events: ec, shared }, MixerHandle { mixer: Box::new(mixer) })
}

impl Mixer {
    fn sync_rate(&mut self) {
        let r = self.shared.sample_rate.load(Relaxed).max(1);
        if r != self.rate {
            self.rate = r;
            self.smooth_k = dmath::smoothing_coeff(SMOOTH_TAU, r as f32);
        }
    }

    fn emit(&mut self, ev: Event) {
        if let Err(ev) = self.events.push(ev) {
            if self.grave.len() < self.grave.capacity() {
                self.grave.push(ev);
            } else {
                // Cannot happen while the main thread drains before queueing commands (at most
                // queued commands + live voices = 1088 events are in flight; ring + grave hold
                // 1280). If it did, the Arc would be freed here, on the audio thread.
                self.shared.events_dropped.fetch_add(1, Relaxed);
            }
        }
    }

    fn flush_grave(&mut self) {
        while let Some(ev) = self.grave.pop() {
            if let Err(ev) = self.events.push(ev) {
                self.grave.push(ev);
                break;
            }
        }
    }

    fn end_voice(&mut self, slot: usize, reason: EndReason) {
        let v = &mut self.voices[slot];
        let id = v.id;
        v.id = 0;
        if let Some(sound) = v.sound.take() {
            self.emit(Event { id, reason, sound });
        }
    }

    fn find(&self, id: u32) -> Option<usize> {
        if id == 0 {
            return None;
        }
        self.voices.iter().position(|v| v.id == id)
    }

    fn stop_slot(&mut self, slot: usize, fade_frames: u32) {
        if fade_frames == 0 {
            self.end_voice(slot, EndReason::Stopped);
        } else {
            let v = &mut self.voices[slot];
            if v.fade_total == 0 {
                v.fade_total = fade_frames;
                v.fade_left = fade_frames;
            } else if fade_frames < v.fade_total {
                // already fading, and this fade is the steeper one: it goes on from the level
                // the voice has now (never from full level again), and so ends sooner
                v.fade_left = (v.fade_left as u64 * fade_frames as u64 / v.fade_total as u64) as u32;
                v.fade_total = fade_frames;
            }
        }
    }

    /// Apply queued commands (bounded). Called at the start of every render; the main thread
    /// also calls it (through the handle) when it owns an unattached mixer.
    pub fn process_commands(&mut self) {
        for _ in 0..MAX_CMDS_PER_RENDER {
            let Some(cmd) = self.cmds.pop() else { break };
            match cmd {
                Cmd::Play { id, sound, params } => self.start(id, sound, sanitize(params)),
                Cmd::Set { id, volume, pan, pitch } => {
                    if let Some(s) = self.find(id) {
                        let p = &mut self.voices[s].params;
                        if let Some(v) = volume {
                            p.volume = v;
                        }
                        if let Some(v) = pan {
                            p.pan = v;
                        }
                        if let Some(v) = pitch {
                            p.pitch = v;
                        }
                        *p = sanitize(*p);
                    }
                }
                Cmd::Stop { id, fade_frames } => {
                    if let Some(s) = self.find(id) {
                        self.stop_slot(s, fade_frames);
                    }
                }
                Cmd::StopBus { bus, fade_frames } => {
                    for s in 0..self.voices.len() {
                        let v = &self.voices[s];
                        if v.id != 0 && bus.is_none_or(|b| b == v.params.bus) {
                            self.stop_slot(s, fade_frames);
                        }
                    }
                }
                Cmd::BusGain { bus, gain } => {
                    self.bus_target[bus.index()] = if gain.is_finite() { gain.clamp(0.0, 4.0) } else { 1.0 };
                }
            }
        }
    }

    fn start(&mut self, id: u32, sound: Arc<SoundData>, params: VoiceParams) {
        let slot = match self.voices.iter().position(|v| v.id == 0) {
            Some(s) => s,
            None => {
                let oldest = self.voices.iter().enumerate().filter(|(_, v)| !v.params.looping).min_by_key(|(_, v)| v.seq).map(|(i, _)| i);
                match oldest {
                    Some(s) => {
                        self.end_voice(s, EndReason::Stolen);
                        s
                    }
                    None => {
                        self.emit(Event { id, reason: EndReason::Rejected, sound });
                        return;
                    }
                }
            }
        };
        self.seq += 1;
        let v = &mut self.voices[slot];
        *v = Voice {
            id,
            sound: Some(sound),
            pos: 0.0,
            params,
            gl: 0.0,
            gr: 0.0,
            fade_left: 0,
            fade_total: 0,
            rise_left: params.fade_in,
            pitch_now: params.pitch,
            seq: self.seq,
        };
        let (l, r) = v.targets();
        v.gl = l;
        v.gr = r;
    }

    fn mix_block(&mut self, n: usize) {
        self.bus_buf.fill(0.0);
        let k = self.smooth_k;
        let rate = self.rate as f64;
        for slot in 0..self.voices.len() {
            if self.voices[slot].id == 0 {
                continue;
            }
            let bus = self.voices[slot].params.bus.index();
            let buf = &mut self.bus_buf[bus * BLOCK * 2..bus * BLOCK * 2 + n * 2];
            if let Some(reason) = mix_voice(&mut self.voices[slot], buf, n, k, rate) {
                self.end_voice(slot, reason);
            }
        }
        // buses → master
        for i in 0..n {
            for b in 0..4 {
                self.bus_gain[b] += (self.bus_target[b] - self.bus_gain[b]) * k;
            }
            let g = &self.bus_gain;
            let mut l = self.bus_buf[i * 2];
            let mut r = self.bus_buf[i * 2 + 1];
            for (b, &gb) in g.iter().enumerate().skip(1) {
                let o = b * BLOCK * 2 + i * 2;
                l += self.bus_buf[o] * gb;
                r += self.bus_buf[o + 1] * gb;
            }
            self.mix[i * 2] = l * g[0];
            self.mix[i * 2 + 1] = r * g[0];
        }
    }

    /// Render interleaved `out` with `channels` channels (1 = mono downmix, 2 = stereo, more =
    /// stereo in the first two, silence in the rest).
    pub fn render(&mut self, out: &mut [f32], channels: usize) {
        let t0 = std::time::Instant::now();
        self.sync_rate();
        self.flush_grave();
        self.process_commands();
        if channels == 0 {
            out.fill(0.0);
            return;
        }
        let frames = out.len() / channels;
        let mut peak = 0.0f32;
        let mut clipped = 0u64;
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(BLOCK);
            self.mix_block(n);
            for f in 0..n {
                let (l, r) = (self.mix[f * 2], self.mix[f * 2 + 1]);
                let m = l.abs().max(r.abs());
                if m > peak {
                    peak = m;
                }
                if m > 1.0 {
                    clipped += 1;
                }
                let o = &mut out[(done + f) * channels..(done + f + 1) * channels];
                if channels == 1 {
                    o[0] = dmath::soft_limit((l + r) * 0.5);
                } else {
                    o[0] = dmath::soft_limit(l);
                    o[1] = dmath::soft_limit(r);
                    o[2..].fill(0.0);
                }
            }
            done += n;
        }
        out[frames * channels..].fill(0.0);
        let s = &self.shared;
        s.frames.fetch_add(frames as u64, Relaxed);
        s.active.store(self.voices.iter().filter(|v| v.id != 0).count() as u32, Relaxed);
        if peak.is_finite() {
            // non-negative f32 bit patterns order like the floats
            s.peak_bits.fetch_max(peak.to_bits(), Relaxed);
        }
        s.clipped.fetch_add(clipped, Relaxed);
        s.renders.fetch_add(1, Relaxed);
        s.render_ns.fetch_add(t0.elapsed().as_nanos() as u64, Relaxed);
    }
}

/// Mix `n` frames of one voice into `buf` (stereo interleaved). Returns why it ended, if it did.
#[inline]
fn mix_voice(v: &mut Voice, buf: &mut [f32], n: usize, k: f32, out_rate: f64) -> Option<EndReason> {
    let sound = v.sound.as_ref()?;
    let frames = sound.frames();
    if frames == 0 {
        return Some(EndReason::Finished);
    }
    let src = &sound.samples[..];
    let stereo = sound.channels == 2;
    // A voice without a glide steps to its pitch here, once a block (what it always did); one
    // with a glide moves towards it sample by sample.
    let glide = v.params.glide > 0.0;
    let glide_k = if glide { dmath::smoothing_coeff(v.params.glide, out_rate as f32) } else { 1.0 };
    if !glide {
        v.pitch_now = v.params.pitch;
    }
    let mut step = v.params.pitch as f64 * sound.rate as f64 / out_rate;
    let (tl, tr) = v.targets();
    let looping = v.params.looping;
    let total = frames as f64;
    let rise_total = v.params.fade_in;
    for i in 0..n {
        v.gl += (tl - v.gl) * k;
        v.gr += (tr - v.gr) * k;
        if glide {
            v.pitch_now += (v.params.pitch - v.pitch_now) * glide_k;
            step = v.pitch_now as f64 * sound.rate as f64 / out_rate;
        }
        let mut fade = 1.0;
        if v.fade_total > 0 {
            if v.fade_left == 0 {
                return Some(EndReason::Stopped);
            }
            fade = v.fade_left as f32 / v.fade_total as f32;
            v.fade_left -= 1;
        }
        if v.rise_left > 0 {
            // silent at the first frame, at its level `fade_in` frames later
            fade *= 1.0 - v.rise_left as f32 / rise_total as f32;
            v.rise_left -= 1;
        }
        let ip = v.pos as usize;
        let frac = (v.pos - ip as f64) as f32;
        let next = if ip + 1 < frames {
            Some(ip + 1)
        } else if looping {
            Some(0)
        } else {
            None
        };
        let (al, ar) = if stereo { (src[ip * 2], src[ip * 2 + 1]) } else { (src[ip], src[ip]) };
        let (bl, br) = match next {
            Some(j) if stereo => (src[j * 2], src[j * 2 + 1]),
            Some(j) => (src[j], src[j]),
            None => (0.0, 0.0),
        };
        let sl = al + (bl - al) * frac;
        let sr = ar + (br - ar) * frac;
        buf[i * 2] += sl * v.gl * fade;
        buf[i * 2 + 1] += sr * v.gr * fade;
        v.pos += step;
        if v.pos >= total {
            if looping {
                v.pos -= total;
                if v.pos >= total {
                    v.pos %= total;
                }
            } else {
                return Some(EndReason::Finished);
            }
        }
    }
    None
}

/// What the platform audio callback owns. `Send`; [`MixerHandle::render`] is real-time safe.
pub struct MixerHandle {
    mixer: Box<Mixer>,
}

impl Default for MixerHandle {
    /// A detached mixer (no control side): renders silence.
    fn default() -> Self {
        channel(DEFAULT_RATE).1
    }
}

impl MixerHandle {
    /// Fill interleaved `out` (len = frames × channels) with the next block.
    pub fn render(&mut self, out: &mut [f32], channels: usize) {
        self.mixer.render(out, channels)
    }
    /// Apply queued commands without rendering (an unattached mixer on the main thread).
    pub fn process_commands(&mut self) {
        self.mixer.process_commands()
    }
    /// Output sample rate the mixer currently renders at.
    pub fn sample_rate(&self) -> u32 {
        self.mixer.shared.sample_rate.load(Relaxed)
    }
    /// Change the output sample rate (call before handing the mixer to a device, or use the
    /// shared counters from the control side).
    pub fn set_sample_rate(&mut self, rate: u32) {
        self.mixer.shared.sample_rate.store(rate.max(1), Relaxed);
    }
    /// Active voices right now.
    pub fn active_voices(&self) -> usize {
        self.mixer.voices.iter().filter(|v| v.id != 0).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, frames: usize, value: f32) -> Arc<SoundData> {
        Arc::new(SoundData::new(1, rate, vec![value; frames]).unwrap())
    }

    fn drain(c: &mut MixerControl) -> Vec<(u32, EndReason)> {
        std::iter::from_fn(|| c.events.pop()).map(|e| (e.id, e.reason)).collect()
    }

    #[test]
    fn plays_pans_and_finishes() {
        let (mut c, mut m) = channel(48_000);
        let s = tone(48_000, 100, 0.5);
        c.cmds.push(Cmd::Play { id: 1, sound: s.clone(), params: VoiceParams { pan: -1.0, ..Default::default() } }).ok().unwrap();
        let mut out = vec![0.0; 2 * 150];
        m.render(&mut out, 2);
        assert_eq!(out[0], 0.5); // left at full
        assert_eq!(out[1], 0.0); // right silent (hard left)
        assert_eq!(out[2 * 120], 0.0); // finished after 100 frames
        assert_eq!(drain(&mut c), vec![(1, EndReason::Finished)]);
        assert_eq!(m.active_voices(), 0);
        assert_eq!(Arc::strong_count(&s), 1); // the event carried it back and was dropped by drain()
    }

    #[test]
    fn resamples_by_pitch_and_rate() {
        let (mut c, mut m) = channel(48_000);
        // 24 kHz source, 100 frames → 200 output frames at pitch 1; 100 at pitch 2
        c.cmds.push(Cmd::Play { id: 1, sound: tone(24_000, 100, 0.25), params: VoiceParams::default() }).ok().unwrap();
        c.cmds
            .push(Cmd::Play { id: 2, sound: tone(24_000, 100, 0.25), params: VoiceParams { pitch: 2.0, ..Default::default() } })
            .ok()
            .unwrap();
        let mut out = vec![0.0; 2 * 300];
        m.render(&mut out, 2);
        assert_eq!(out[2 * 50], 0.5); // both
        assert_eq!(out[2 * 150], 0.25); // only the pitch-1 voice
        assert_eq!(out[2 * 250], 0.0);
        let mut ev = drain(&mut c);
        ev.sort_by_key(|e| e.0);
        assert_eq!(ev, vec![(1, EndReason::Finished), (2, EndReason::Finished)]);
    }

    #[test]
    fn loops_until_stopped_with_fade() {
        let (mut c, mut m) = channel(48_000);
        c.cmds
            .push(Cmd::Play { id: 7, sound: tone(48_000, 10, 0.5), params: VoiceParams { looping: true, ..Default::default() } })
            .ok()
            .unwrap();
        let mut out = vec![0.0; 2 * 1000];
        m.render(&mut out, 2);
        assert!(out.iter().all(|&x| x == 0.5));
        assert!(drain(&mut c).is_empty());
        c.cmds.push(Cmd::Stop { id: 7, fade_frames: 100 }).ok().unwrap();
        m.render(&mut out, 2);
        assert!(out[2 * 50] < 0.5 && out[2 * 50] > 0.0);
        assert_eq!(out[2 * 200], 0.0);
        assert_eq!(drain(&mut c), vec![(7, EndReason::Stopped)]);
    }

    #[test]
    fn steals_oldest_and_rejects_when_all_loop() {
        let (mut c, mut m) = channel(48_000);
        for id in 1..=MAX_VOICES as u32 {
            c.cmds.push(Cmd::Play { id, sound: tone(48_000, 10_000, 0.01), params: VoiceParams::default() }).ok().unwrap();
        }
        c.cmds.push(Cmd::Play { id: 100, sound: tone(48_000, 10_000, 0.01), params: VoiceParams::default() }).ok().unwrap();
        m.process_commands();
        assert_eq!(drain(&mut c), vec![(1, EndReason::Stolen)]);
        c.cmds.push(Cmd::StopBus { bus: None, fade_frames: 0 }).ok().unwrap();
        m.process_commands();
        assert_eq!(drain(&mut c).len(), MAX_VOICES);
        for id in 1..=MAX_VOICES as u32 {
            c.cmds
                .push(Cmd::Play { id, sound: tone(48_000, 10, 0.01), params: VoiceParams { looping: true, ..Default::default() } })
                .ok()
                .unwrap();
        }
        c.cmds.push(Cmd::Play { id: 200, sound: tone(48_000, 10, 0.01), params: VoiceParams::default() }).ok().unwrap();
        m.process_commands();
        assert_eq!(drain(&mut c), vec![(200, EndReason::Rejected)]);
    }

    #[test]
    fn buses_scale_and_limiter_bounds_output() {
        let (mut c, mut m) = channel(48_000);
        c.cmds.push(Cmd::BusGain { bus: Bus::Sfx, gain: 0.0 }).ok().unwrap();
        c.cmds.push(Cmd::Play { id: 1, sound: tone(48_000, 48_000, 0.5), params: VoiceParams::default() }).ok().unwrap();
        c.cmds
            .push(Cmd::Play {
                id: 2,
                sound: tone(48_000, 48_000, 0.5),
                params: VoiceParams { bus: Bus::Music, volume: 2.2, ..Default::default() },
            })
            .ok()
            .unwrap();
        let mut out = vec![0.0; 2 * 4800];
        m.render(&mut out, 2);
        // sfx smoothly faded to 0; music at 1.1 pre-limit → limited below 1
        let last = out[out.len() - 2];
        assert!(last < 1.0 && last > 0.9, "{last}");
        assert!(out.iter().all(|x| x.abs() <= 1.0));
        assert!(c.shared.clipped.load(Relaxed) > 0);
        assert!(c.shared.take_peak() >= 1.09);
        let mut mono = vec![0.0; 10];
        m.render(&mut mono, 1);
        let mut quad = vec![9.0; 4 * 10 + 1];
        m.render(&mut quad, 4);
        assert_eq!((quad[2], quad[3], quad[40]), (0.0, 0.0, 0.0));
        m.render(&mut quad, 0);
    }

    #[test]
    fn set_changes_params_and_unknown_ids_are_ignored() {
        let (mut c, mut m) = channel(48_000);
        c.cmds.push(Cmd::Play { id: 3, sound: tone(48_000, 48_000, 0.5), params: VoiceParams::default() }).ok().unwrap();
        c.cmds.push(Cmd::Set { id: 3, volume: Some(f32::NAN), pan: Some(1.0), pitch: None }).ok().unwrap();
        c.cmds.push(Cmd::Set { id: 99, volume: Some(0.0), pan: None, pitch: None }).ok().unwrap();
        c.cmds.push(Cmd::Stop { id: 99, fade_frames: 0 }).ok().unwrap();
        let mut out = vec![0.0; 2 * 2000];
        m.render(&mut out, 2);
        let n = out.len();
        assert!(out[n - 2] < 0.01 && (out[n - 1] - 0.5).abs() < 1e-3, "{} {}", out[n - 2], out[n - 1]);
    }

    /// A voice with `fade_in` is silent at its first frame and at its level that many frames
    /// later, on a straight line; stopped while it rises, it falls from where it is.
    #[test]
    fn fade_in_rises_from_silence() {
        let (mut c, mut m) = channel(48_000);
        let params = VoiceParams { looping: true, fade_in: 100, ..Default::default() };
        c.cmds.push(Cmd::Play { id: 1, sound: tone(48_000, 10, 0.5), params }).ok().unwrap();
        let mut out = vec![0.0; 2 * 300];
        m.render(&mut out, 2);
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        assert_eq!(left[0], 0.0);
        for (i, v) in left[..100].iter().enumerate() {
            assert!((v - 0.5 * i as f32 / 100.0).abs() < 1.0e-6, "frame {i}: {v}");
        }
        assert!(left[100..].iter().all(|&v| v == 0.5), "at its level after the rise");
        // one that is stopped half way up falls from there: no frame is louder than the last of the rise
        let params = VoiceParams { looping: true, fade_in: 100, ..Default::default() };
        c.cmds.push(Cmd::Stop { id: 1, fade_frames: 0 }).ok().unwrap();
        c.cmds.push(Cmd::Play { id: 2, sound: tone(48_000, 10, 0.5), params }).ok().unwrap();
        let mut out = vec![0.0; 2 * 50];
        m.render(&mut out, 2);
        c.cmds.push(Cmd::Stop { id: 2, fade_frames: 40 }).ok().unwrap();
        let mut rest = vec![0.0; 2 * 60];
        m.render(&mut rest, 2);
        let (top, after): (f32, Vec<f32>) = (out[2 * 49], rest.iter().step_by(2).copied().collect());
        assert!((top - 0.245).abs() < 1.0e-6, "{top}");
        assert!(
            after[0] <= top + 0.5 / 100.0 && after.windows(2).take(20).all(|w| (w[1] - w[0]).abs() <= 0.5 / 40.0 + 1.0e-6),
            "{after:?}"
        );
        assert!(after[40..].iter().all(|&v| v == 0.0), "{after:?}");
        assert_eq!(drain(&mut c), vec![(1, EndReason::Stopped), (2, EndReason::Stopped)]);
    }

    /// The frequency a pure tone has between its first and its last upward zero crossing.
    fn measured_hz(x: &[f32], rate: f32) -> f32 {
        let ups: Vec<usize> = (1..x.len()).filter(|&i| x[i - 1] < 0.0 && x[i] >= 0.0).collect();
        (ups.len() - 1) as f32 * rate / (ups[ups.len() - 1] - ups[0]) as f32
    }

    /// A voice with `glide` moves to a new pitch sample by sample; one without steps to it at
    /// the next block, as every voice always did.
    #[test]
    fn glide_moves_the_pitch_without_a_step() {
        let sine: Vec<f32> = (0..48_000).map(|i| dmath::sin_turns((i % 100) as f32 / 100.0) * 0.5).collect();
        let sine = Arc::new(SoundData::new(1, 48_000, sine).unwrap());
        // the pitch at each output frame, from how far the voice moved through its sound
        let pitches = |glide: f32| -> (Vec<f32>, Vec<f32>) {
            let (mut c, mut m) = channel(48_000);
            c.cmds
                .push(Cmd::Play { id: 1, sound: sine.clone(), params: VoiceParams { looping: true, glide, ..Default::default() } })
                .ok()
                .unwrap();
            let mut a = vec![0.0; 2 * 4800];
            m.render(&mut a, 2);
            c.cmds.push(Cmd::Set { id: 1, volume: None, pan: None, pitch: Some(2.0) }).ok().unwrap();
            let mut b = vec![0.0; 2 * 9600];
            m.render(&mut b, 2);
            (a.iter().step_by(2).copied().collect(), b.iter().step_by(2).copied().collect())
        };
        let (before, after) = pitches(0.02);
        assert!((measured_hz(&before, 48_000.0) - 480.0).abs() < 0.5);
        // one time constant on, the pitch has covered 63 % of the way; five on, all of it
        let at = |from: usize| measured_hz(&after[from..from + 480], 48_000.0);
        let (early, one_tau, late) = (at(0), at(960 - 240), at(4800));
        assert!(early > 480.0 && early < 700.0, "{early}");
        assert!((one_tau - (480.0 + 480.0 * 0.632)).abs() < 25.0, "{one_tau}");
        assert!((late - 960.0).abs() < 5.0, "{late}");
        // no step in the sound: none larger than the tone makes at the pitch it ends at
        let largest = |x: &[f32]| x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        let at_two = 0.5 * 2.0 * dmath::sin_turns(0.5 * 960.0 / 48_000.0);
        assert!(largest(&after) <= at_two * 1.001, "{} against {at_two}", largest(&after));
        assert!((before[4799] - after[0]).abs() <= at_two, "the first frame at the new pitch follows the last at the old one");
        // without a glide the very first block is at the new pitch
        let (_, stepped) = pitches(0.0);
        assert!((measured_hz(&stepped[..480], 48_000.0) - 960.0).abs() < 5.0);
        // a glide that is not a number, or negative, is none
        for glide in [f32::NAN, -1.0, f32::INFINITY] {
            let (_, x) = pitches(glide);
            assert_eq!(x, stepped, "glide {glide}");
        }
    }

    /// A voice that is fading out and is stopped again goes on from the level it has: a second
    /// stop with a shorter fade ends it sooner, and never makes it louder first.
    #[test]
    fn a_second_stop_goes_on_from_where_the_fade_is() {
        let fading = |second: Option<u32>| -> (Vec<f32>, Vec<f32>) {
            let (mut c, mut m) = channel(48_000);
            c.cmds
                .push(Cmd::Play { id: 1, sound: tone(48_000, 10, 0.5), params: VoiceParams { looping: true, ..Default::default() } })
                .ok()
                .unwrap();
            c.cmds.push(Cmd::Stop { id: 1, fade_frames: 1000 }).ok().unwrap();
            let mut first = vec![0.0; 2 * 500];
            m.render(&mut first, 2);
            if let Some(fade_frames) = second {
                c.cmds.push(Cmd::Stop { id: 1, fade_frames }).ok().unwrap();
            }
            let mut rest = vec![0.0; 2 * 600];
            m.render(&mut rest, 2);
            assert_eq!(drain(&mut c), vec![(1, EndReason::Stopped)]);
            (first.iter().step_by(2).copied().collect(), rest.iter().step_by(2).copied().collect())
        };
        let (first, alone) = fading(None);
        assert!((first[499] - 0.2505).abs() < 1.0e-6 && alone[499] > 0.0 && alone[500] == 0.0, "{} {}", first[499], alone[499]);
        // a shorter one: from a quarter of a second's worth of level, a 100-frame fade has 50 frames to go
        let (_, shorter) = fading(Some(100));
        assert!(shorter[0] <= first[499] && shorter[0] > 0.24, "it went on from {} at {}", first[499], shorter[0]);
        assert!(shorter.windows(2).all(|w| w[1] <= w[0]), "it only falls: {:?}", &shorter[..60]);
        assert!(shorter[49] > 0.0 && shorter[50] == 0.0, "{:?}", &shorter[..60]);
        // a longer one changes nothing, and neither does the same again
        for second in [5000, 1000] {
            assert_eq!(fading(Some(second)).1, alone, "a second stop with a fade of {second} frames");
        }
        // one without a fade ends it at once
        assert!(fading(Some(0)).1.iter().all(|&v| v == 0.0));
    }
}
