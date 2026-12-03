//! Lightweight always-on timing: per-tick, per-system and per-frame stats plus named gauges that
//! plugins set (`physics.bodies`, `render.draw_calls`, `assets.loading` ...). Read by `perf.stats`.
//! Not simulation state; never serialized or hashed.
use serde::Serialize;
use std::{collections::BTreeMap, sync::OnceLock, time::Instant};

static START: OnceLock<Instant> = OnceLock::new();

/// Seconds since the first call (monotonic). Works natively and on emscripten.
pub fn now() -> f64 {
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Running statistics of a duration in milliseconds.
#[derive(Serialize, Clone, Debug, Default)]
pub struct Stat {
    pub count: u64,
    pub last_ms: f64,
    /// Exponential moving average (alpha 0.05 ≈ last ~40 samples).
    pub avg_ms: f64,
    /// Max since the last `perf.reset`.
    pub max_ms: f64,
    pub total_ms: f64,
}

impl Stat {
    pub fn record(&mut self, secs: f64) {
        let ms = secs * 1000.0;
        self.avg_ms = if self.count == 0 { ms } else { self.avg_ms + 0.05 * (ms - self.avg_ms) };
        self.count += 1;
        self.last_ms = ms;
        self.max_ms = self.max_ms.max(ms);
        self.total_ms += ms;
    }
}

#[derive(Default, Debug)]
pub struct Perf {
    pub tick: Stat,
    /// Whole frame (driver-measured, includes render/present).
    pub frame: Stat,
    pub systems: BTreeMap<String, Stat>,
    /// Arbitrary named timings recorded by plugins (`render.extract`, `assets.decode` ...).
    pub spans: BTreeMap<String, Stat>,
    /// Instantaneous values set by plugins.
    pub gauges: BTreeMap<String, f64>,
}

impl Perf {
    pub fn record_tick(&mut self, secs: f64) {
        self.tick.record(secs);
    }
    pub fn record_frame(&mut self, secs: f64) {
        self.frame.record(secs);
    }
    pub fn record_system(&mut self, name: &str, secs: f64) {
        match self.systems.get_mut(name) {
            Some(s) => s.record(secs),
            None => {
                let mut s = Stat::default();
                s.record(secs);
                self.systems.insert(name.to_string(), s);
            }
        }
    }
    pub fn record_span(&mut self, name: &str, secs: f64) {
        match self.spans.get_mut(name) {
            Some(s) => s.record(secs),
            None => {
                let mut s = Stat::default();
                s.record(secs);
                self.spans.insert(name.to_string(), s);
            }
        }
    }
    pub fn gauge(&mut self, name: &str, v: f64) {
        match self.gauges.get_mut(name) {
            Some(g) => *g = v,
            None => {
                self.gauges.insert(name.to_string(), v);
            }
        }
    }
    pub fn reset(&mut self) {
        *self = Perf { gauges: std::mem::take(&mut self.gauges), ..Perf::default() };
    }
    pub fn to_json(&self) -> serde_json::Value {
        let fps = if self.frame.avg_ms > 0.0 { 1000.0 / self.frame.avg_ms } else { 0.0 };
        serde_json::json!({
            "tick": self.tick,
            "frame": self.frame,
            "fps": (fps * 10.0).round() / 10.0,
            "systems": self.systems,
            "spans": self.spans,
            "gauges": self.gauges,
        })
    }
}
