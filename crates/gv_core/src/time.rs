//! Fixed-step time and deterministic randomness.
use crate::{JsonSchema, Resource};
use serde::{Deserialize, Serialize};

/// Fixed simulation step. Part of simulation state (changing `dt` changes results).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Time {
    /// Seconds per fixed tick. Default 1/60.
    pub dt: f32,
}
impl Default for Time {
    fn default() -> Self {
        Time { dt: 1.0 / 60.0 }
    }
}
impl Resource for Time {
    const NAME: &'static str = "core.Time";
}

/// PCG32 (XSH-RR). Deterministic on every platform; the only allowed randomness in simulation.
/// Serialized, so snapshots continue the same random sequence.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct Rng {
    state: u64,
    inc: u64,
}
impl Default for Rng {
    fn default() -> Self {
        Rng::seeded(0x9E37_79B9_7F4A_7C15)
    }
}
impl Resource for Rng {
    const NAME: &'static str = "core.Rng";
}
impl Rng {
    pub fn seeded(seed: u64) -> Self {
        let mut r = Rng { state: 0, inc: (seed << 1) | 1 };
        r.next_u32();
        r.state = r.state.wrapping_add(seed);
        r.next_u32();
        r
    }
    pub fn next_u32(&mut self) -> u32 {
        let old = self.state;
        self.state = old.wrapping_mul(6364136223846793005).wrapping_add(self.inc);
        let xorshifted = (((old >> 18) ^ old) >> 27) as u32;
        let rot = (old >> 59) as u32;
        xorshifted.rotate_right(rot)
    }
    /// Uniform in [0, 1). Exact (24-bit mantissa), no float transcendental math.
    pub fn next_f32(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (1.0 / 16_777_216.0)
    }
    /// Uniform in [lo, hi).
    pub fn range_f32(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next_f32()
    }
    /// Uniform integer in [0, n). `n` must be > 0.
    pub fn below(&mut self, n: u32) -> u32 {
        // Lemire's nearly-divisionless method, deterministic.
        let mut m = self.next_u32() as u64 * n as u64;
        if (m as u32) < n {
            let t = n.wrapping_neg() % n;
            while (m as u32) < t {
                m = self.next_u32() as u64 * n as u64;
            }
        }
        (m >> 32) as u32
    }
}

/// Control-plane state of the simulation clock. NOT simulation state: not serialized, not
/// hashed (pausing must not change the state hash).
#[derive(Clone, Debug)]
pub struct SimControl {
    pub paused: bool,
    /// Multiplier applied to real time in `App::update`. Ignored by `sim.step`.
    pub timescale: f64,
    /// Real-time accumulator in seconds.
    pub accumulator: f64,
    /// Spiral-of-death guard: at most this many ticks per `App::update`.
    pub max_ticks_per_update: u32,
    /// Loading gates ([`App::add_loading_gate`]): while any reports pending work, API ticks
    /// (`sim.step`, `sim.step_until`) are refused and engine drivers hold real-time ticks.
    pub gates: Vec<LoadingGate>,
    /// Prefetchers ([`App::add_prefetch`]): request what the current state references before
    /// the gates are read, so the gates also cover work nobody has asked for yet.
    pub prefetchers: Vec<Prefetcher>,
}
impl Default for SimControl {
    fn default() -> Self {
        SimControl { paused: false, timescale: 1.0, accumulator: 0.0, max_ticks_per_update: 8, gates: Vec::new(), prefetchers: Vec::new() }
    }
}

/// A named function that requests the simulation-critical assets the current state references
/// (script sources, collider assets, ...) without touching simulation state. Run by
/// [`App::prefetch`]: before API ticks, after restores, and by engine drivers before their gate
/// check, so a control-plane mutation followed by `sim.step` is gated like a frame in between.
#[derive(Clone, Copy, Debug)]
pub struct Prefetcher {
    pub name: &'static str,
    pub run: fn(&crate::App),
}

/// A named source of simulation-critical work in flight (package mounting, critical asset
/// loads, pending scene loads, content boot). Ticking while it reports `> 0` would make the
/// result depend on IO timing, so nothing ticks until every gate reports 0.
#[derive(Clone, Copy, Debug)]
pub struct LoadingGate {
    /// Shown in errors and `sim.status` (`"assets"`, `"boot"`).
    pub name: &'static str,
    /// Number of pending items; 0 = open.
    pub pending: fn(&crate::App) -> usize,
}
