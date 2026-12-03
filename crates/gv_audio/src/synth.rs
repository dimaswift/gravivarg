//! Procedural mechanical sounds, synthesized from parameters into PCM (48 kHz mono).
//!
//! A sound reference `synth:<kind>?k=v&k=v` names one; e.g. `synth:clank?freq=300&decay=0.6`.
//! Parameters are validated (unknown names and out-of-range values are errors listing the
//! valid ones) and normalized into a canonical key (all params, sorted), so equal sounds are
//! synthesized once. Synthesis uses [`crate::dmath`] only → bit-identical natively and in wasm.
use crate::{dmath, sound::SoundData};
use serde_json::{Value, json};

/// Sample rate of synthesized sounds (the mixer resamples to the device rate).
pub const SYNTH_RATE: u32 = 48_000;

struct ParamDef {
    name: &'static str,
    default: f32,
    min: f32,
    max: f32,
    doc: &'static str,
}

struct KindDef {
    name: &'static str,
    doc: &'static str,
    params: &'static [ParamDef],
}

const fn p(name: &'static str, default: f32, min: f32, max: f32, doc: &'static str) -> ParamDef {
    ParamDef { name, default, min, max, doc }
}

const KINDS: &[KindDef] = &[
    KindDef {
        name: "click",
        doc: "Short tick: sine ping + noise burst (switches, latches, UI)",
        params: &[
            p("freq", 3200.0, 100.0, 16000.0, "ping frequency, Hz"),
            p("decay", 0.012, 0.001, 0.5, "decay time constant, s"),
            p("noise", 0.35, 0.0, 1.0, "noise vs tone mix"),
            p("gain", 0.8, 0.0, 1.0, "output level"),
            p("seed", 1.0, 0.0, 1_000_000.0, "noise seed"),
        ],
    },
    KindDef {
        name: "clank",
        doc: "Metal impact: inharmonic modal resonator bank excited by a strike (collisions, drops)",
        params: &[
            p("freq", 520.0, 40.0, 8000.0, "fundamental mode, Hz"),
            p("decay", 0.4, 0.02, 5.0, "decay of the fundamental, s (higher modes decay faster)"),
            p("brightness", 0.6, 0.0, 1.0, "level of the higher modes"),
            p("gain", 0.8, 0.0, 1.0, "output level"),
            p("seed", 1.0, 0.0, 1_000_000.0, "mode phase / strike noise seed"),
        ],
    },
    KindDef {
        name: "ratchet",
        doc: "Train of pawl clicks (ratchets, gear teeth, winding)",
        params: &[
            p("clicks", 8.0, 1.0, 200.0, "number of clicks"),
            p("rate", 18.0, 1.0, 100.0, "clicks per second"),
            p("freq", 2600.0, 100.0, 16000.0, "click ping frequency, Hz"),
            p("decay", 0.008, 0.001, 0.2, "per-click decay, s"),
            p("jitter", 0.1, 0.0, 0.5, "timing randomization (fraction of the interval)"),
            p("gain", 0.7, 0.0, 1.0, "output level"),
            p("seed", 1.0, 0.0, 1_000_000.0, "jitter seed"),
        ],
    },
    KindDef {
        name: "motor",
        doc: "Seamless 1 s hum loop: shaft harmonics + gear whine + load noise (loops by default; vary pitch for rpm)",
        params: &[
            p("rpm", 1800.0, 60.0, 30000.0, "shaft speed (fundamental = rpm/60 Hz, rounded to 1 Hz for a seamless loop)"),
            p("teeth", 12.0, 0.0, 64.0, "gear teeth (whine at teeth × fundamental; 0 = none; rounded)"),
            p("load", 0.5, 0.0, 1.0, "load: louder hum and more noise"),
            p("gain", 0.6, 0.0, 1.0, "output level"),
            p("seed", 1.0, 0.0, 1_000_000.0, "noise seed"),
        ],
    },
    KindDef {
        name: "tone",
        doc: "Plain oscillator with 5 ms attack/release (UI beeps, tests)",
        params: &[
            p("freq", 440.0, 20.0, 20000.0, "frequency, Hz"),
            p("dur", 0.25, 0.01, 30.0, "duration, s"),
            p("wave", 0.0, 0.0, 3.0, "0 sine | 1 square | 2 saw | 3 triangle (names accepted)"),
            p("gain", 0.5, 0.0, 1.0, "output level"),
        ],
    },
    KindDef {
        name: "noise",
        doc: "Noise burst (air, steam, grinding)",
        params: &[
            p("dur", 0.3, 0.01, 30.0, "duration, s"),
            p("color", 0.0, 0.0, 1.0, "0 white .. 1 dark (low-passed)"),
            p("decay", 0.0, 0.0, 30.0, "exponential decay time constant, s (0 = flat)"),
            p("gain", 0.5, 0.0, 1.0, "output level"),
            p("seed", 1.0, 0.0, 1_000_000.0, "noise seed"),
        ],
    },
];

/// A validated procedural sound description.
#[derive(Clone, Debug, PartialEq)]
pub struct SynthSpec {
    kind: &'static KindDef,
    values: Vec<f32>,
}

impl PartialEq for KindDef {
    fn eq(&self, o: &Self) -> bool {
        self.name == o.name
    }
}
impl std::fmt::Debug for KindDef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

/// Parse error with an agent-facing hint.
#[derive(Clone, Debug, PartialEq)]
pub struct SynthError {
    pub message: String,
    pub hint: String,
}

fn kind_names() -> String {
    KINDS.iter().map(|k| k.name).collect::<Vec<_>>().join(", ")
}

fn params_doc(k: &KindDef) -> String {
    k.params.iter().map(|p| format!("{} ({}..{}, default {}): {}", p.name, p.min, p.max, p.default, p.doc)).collect::<Vec<_>>().join("; ")
}

fn decode_component(s: &str) -> String {
    // minimal percent-decoding for values like "wave=sine"
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl SynthSpec {
    /// Parse `synth:<kind>?k=v&...` (the `synth:` prefix is optional here).
    pub fn parse(s: &str) -> Result<SynthSpec, SynthError> {
        let body = s.trim().strip_prefix("synth:").unwrap_or(s.trim());
        let (kind_s, query) = body.split_once('?').unwrap_or((body, ""));
        let kind = KINDS.iter().find(|k| k.name == kind_s.trim()).ok_or_else(|| SynthError {
            message: format!("unknown synth kind '{kind_s}'"),
            hint: format!("kinds: {}; e.g. synth:clank?freq=300 (audio.synths lists every parameter)", kind_names()),
        })?;
        let mut values: Vec<f32> = kind.params.iter().map(|p| p.default).collect();
        for kv in query.split('&').filter(|s| !s.is_empty()) {
            let (k, v) = kv.split_once('=').ok_or_else(|| SynthError {
                message: format!("synth:{}: parameter '{kv}' has no value", kind.name),
                hint: format!("write k=v; parameters: {}", params_doc(kind)),
            })?;
            let k = decode_component(k).trim().to_ascii_lowercase();
            let v = decode_component(v);
            let Some(i) = kind.params.iter().position(|p| p.name == k) else {
                return Err(SynthError {
                    message: format!("synth:{}: unknown parameter '{k}'", kind.name),
                    hint: format!("parameters: {}", params_doc(kind)),
                });
            };
            let pd = &kind.params[i];
            let num = match (kind.name, pd.name, v.trim()) {
                ("tone", "wave", "sine") => 0.0,
                ("tone", "wave", "square") => 1.0,
                ("tone", "wave", "saw") => 2.0,
                ("tone", "wave", "triangle") => 3.0,
                (_, _, t) => t.parse::<f32>().map_err(|_| SynthError {
                    message: format!("synth:{}: '{k}={v}' is not a number", kind.name),
                    hint: format!("{}: {}..{} ({})", pd.name, pd.min, pd.max, pd.doc),
                })?,
            };
            if !num.is_finite() || num < pd.min || num > pd.max {
                return Err(SynthError {
                    message: format!("synth:{}: {k}={v} is out of range {}..{}", kind.name, pd.min, pd.max),
                    hint: format!("{}: {} (default {})", pd.name, pd.doc, pd.default),
                });
            }
            values[i] = num;
        }
        Ok(SynthSpec { kind, values })
    }

    pub fn kind(&self) -> &'static str {
        self.kind.name
    }

    fn get(&self, name: &str) -> f32 {
        self.kind.params.iter().position(|p| p.name == name).map(|i| self.values[i]).unwrap_or(0.0)
    }

    /// Canonical reference: every parameter, sorted by name (`synth:click?decay=0.012&freq=3200&...`).
    pub fn canonical(&self) -> String {
        let mut kv: Vec<(&str, f32)> = self.kind.params.iter().map(|p| p.name).zip(self.values.iter().copied()).collect();
        kv.sort_by(|a, b| a.0.cmp(b.0));
        let q: Vec<String> = kv.iter().map(|(k, v)| format!("{k}={v}")).collect();
        format!("synth:{}?{}", self.kind.name, q.join("&"))
    }

    /// Synthesize (48 kHz mono). Deterministic on every platform.
    pub fn render(&self) -> SoundData {
        let samples = match self.kind.name {
            "click" => click(self.get("freq"), self.get("decay"), self.get("noise"), self.get("gain"), self.get("seed")),
            "clank" => clank(self.get("freq"), self.get("decay"), self.get("brightness"), self.get("gain"), self.get("seed")),
            "ratchet" => ratchet(self),
            "motor" => motor(self.get("rpm"), self.get("teeth"), self.get("load"), self.get("gain"), self.get("seed")),
            "tone" => tone(self.get("freq"), self.get("dur"), self.get("wave"), self.get("gain")),
            _ => noise(self.get("dur"), self.get("color"), self.get("decay"), self.get("gain"), self.get("seed")),
        };
        let mut d = SoundData { channels: 1, rate: SYNTH_RATE, samples, loop_hint: false };
        d.loop_hint = self.kind.name == "motor";
        d
    }
}

/// Every synth kind with its parameters (for `audio.synths`).
pub fn describe() -> Value {
    Value::Array(
        KINDS
            .iter()
            .map(|k| {
                json!({
                    "kind": k.name,
                    "doc": k.doc,
                    "example": format!("synth:{}", k.name),
                    "params": k.params.iter().map(|p| json!({"name": p.name, "default": p.default, "min": p.min, "max": p.max, "doc": p.doc})).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

const R: f32 = SYNTH_RATE as f32;

fn seed_u32(seed: f32) -> u32 {
    (seed as u32).wrapping_mul(0x9E37_79B9) | 1
}

fn frames_for(secs: f32) -> usize {
    ((secs * R) as usize).max(1)
}

/// Exponential envelope stepped multiplicatively (deterministic, cheap).
struct Decay {
    v: f32,
    k: f32,
}
impl Decay {
    fn new(tau: f32) -> Decay {
        Decay { v: 1.0, k: if tau > 0.0 { dmath::exp(-1.0 / (tau * R)) } else { 1.0 } }
    }
    #[inline]
    fn next(&mut self) -> f32 {
        let v = self.v;
        self.v *= self.k;
        v
    }
}

fn click(freq: f32, decay: f32, noise_mix: f32, gain: f32, seed: f32) -> Vec<f32> {
    let n = frames_for(decay * 7.0 + 0.002);
    let mut env = Decay::new(decay);
    let mut ns = seed_u32(seed);
    let inc = freq / R;
    let mut ph = 0.0f32;
    (0..n)
        .map(|_| {
            let tone = dmath::sin_turns(ph);
            ph += inc;
            if ph >= 1.0 {
                ph -= 1.0;
            }
            let s = tone * (1.0 - noise_mix) + dmath::noise(&mut ns) * noise_mix;
            s * env.next() * gain
        })
        .collect()
}

fn clank(freq: f32, decay: f32, brightness: f32, gain: f32, seed: f32) -> Vec<f32> {
    // free-free bar mode ratios (inharmonic → metallic)
    const RATIOS: [f32; 5] = [1.0, 2.756, 5.404, 8.933, 13.344];
    const AMPS: [f32; 5] = [1.0, 0.6, 0.45, 0.3, 0.2];
    let n = frames_for((decay * 6.0).min(8.0) + 0.01);
    let mut ns = seed_u32(seed);
    let mut modes: Vec<(f32, f32, Decay, f32)> = Vec::new(); // (phase, inc, env, amp)
    for (i, (&r, &a)) in RATIOS.iter().zip(&AMPS).enumerate() {
        let f = freq * r;
        if f > 0.45 * R {
            break;
        }
        let amp = if i == 0 { a } else { a * brightness };
        let phase = (dmath::noise(&mut ns) + 1.0) * 0.5;
        modes.push((phase, f / R, Decay::new(decay / (1.0 + 0.9 * i as f32)), amp));
    }
    let norm: f32 = 1.0 / modes.iter().map(|m| m.3).sum::<f32>().max(1.0);
    let strike = frames_for(0.003);
    let mut strike_env = Decay::new(0.001);
    (0..n)
        .map(|i| {
            let mut s = 0.0;
            for m in modes.iter_mut() {
                s += dmath::sin_turns(m.0) * m.2.next() * m.3;
                m.0 += m.1;
                if m.0 >= 1.0 {
                    m.0 -= 1.0;
                }
            }
            if i < strike {
                s += dmath::noise(&mut ns) * 0.5 * strike_env.next();
            }
            s * norm * gain
        })
        .collect()
}

fn ratchet(spec: &SynthSpec) -> Vec<f32> {
    let clicks = spec.get("clicks").round().max(1.0) as usize;
    let rate = spec.get("rate");
    let freq = spec.get("freq");
    let decay = spec.get("decay");
    let jitter = spec.get("jitter");
    let gain = spec.get("gain");
    let mut ns = seed_u32(spec.get("seed"));
    let interval = 1.0 / rate;
    let one = click(freq, decay, 0.5, 1.0, spec.get("seed"));
    let total = frames_for(interval * clicks as f32 + decay * 7.0 + 0.01);
    let mut out = vec![0.0f32; total];
    for c in 0..clicks {
        let t = (c as f32 + jitter * 0.5 * dmath::noise(&mut ns)).max(0.0) * interval;
        let start = (t * R) as usize;
        let level = if c % 2 == 0 { 1.0 } else { 0.8 };
        for (j, s) in one.iter().enumerate() {
            if let Some(o) = out.get_mut(start + j) {
                *o += s * level * gain;
            }
        }
    }
    out
}

fn motor(rpm: f32, teeth: f32, load: f32, gain: f32, seed: f32) -> Vec<f32> {
    // 1 s loop with integer-Hz components → seamless when looped.
    let n = SYNTH_RATE as usize;
    let f0 = (rpm / 60.0).round().max(1.0);
    let teeth = teeth.round();
    let comps: [(f32, f32); 4] = [(f0, 0.5), (2.0 * f0, 0.25), (3.0 * f0, 0.12), (teeth * f0, if teeth > 0.0 { 0.15 } else { 0.0 })];
    let mut ns = seed_u32(seed);
    let hum_level = 0.5 + 0.5 * load;
    let noise_level = 0.06 * load;
    let mut lp = 0.0f32;
    (0..n)
        .map(|i| {
            let t = i as f32 / R;
            let mut s = 0.0;
            for &(f, a) in &comps {
                if a > 0.0 && f < 0.45 * R {
                    // phase = f·t in turns; f integer and t = i/R → exact loop at i = R
                    let ph = (f * i as f32 / R) - (f * i as f32 / R).floor();
                    s += dmath::sin_turns(ph) * a;
                }
            }
            let _ = t;
            lp += (dmath::noise(&mut ns) - lp) * 0.2;
            (s * hum_level + lp * noise_level) * gain
        })
        .collect()
}

fn tone(freq: f32, dur: f32, wave: f32, gain: f32) -> Vec<f32> {
    let n = frames_for(dur);
    let ramp = frames_for(0.005).min(n / 2).max(1);
    let inc = freq / R;
    let wave = wave.round() as u32;
    let mut ph = 0.0f32;
    (0..n)
        .map(|i| {
            let s = match wave {
                1 => {
                    if ph < 0.5 {
                        0.7
                    } else {
                        -0.7
                    }
                }
                2 => (2.0 * ph - 1.0) * 0.7,
                3 => (1.0 - 4.0 * (ph - 0.5).abs()) * 0.9,
                _ => dmath::sin_turns(ph),
            };
            ph += inc;
            if ph >= 1.0 {
                ph -= 1.0;
            }
            let env = if i < ramp {
                i as f32 / ramp as f32
            } else if i >= n - ramp {
                (n - i) as f32 / ramp as f32
            } else {
                1.0
            };
            s * env * gain
        })
        .collect()
}

fn noise(dur: f32, color: f32, decay: f32, gain: f32, seed: f32) -> Vec<f32> {
    let n = frames_for(dur);
    let mut ns = seed_u32(seed);
    let mut env = Decay::new(decay);
    let ramp = frames_for(0.003).min(n / 2).max(1);
    // one-pole low-pass: color 0 → k = 1 (white), 1 → k = 0.02 (dark)
    let k = 1.0 - color * 0.98;
    let makeup = 1.0 + color * 3.0;
    let mut lp = 0.0f32;
    (0..n)
        .map(|i| {
            lp += (dmath::noise(&mut ns) - lp) * k;
            let fade = if i >= n - ramp { (n - i) as f32 / ramp as f32 } else { 1.0 };
            (lp * makeup).clamp(-1.0, 1.0) * env.next() * fade * gain
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_validates_and_canonicalizes() {
        let a = SynthSpec::parse("synth:click").unwrap();
        let b = SynthSpec::parse("synth:click?freq=3200&decay=0.012").unwrap();
        assert_eq!(a.canonical(), b.canonical());
        assert!(a.canonical().starts_with("synth:click?decay=0.012&freq=3200"));
        let e = SynthSpec::parse("synth:clonk").unwrap_err();
        assert!(e.hint.contains("clank"), "{e:?}");
        let e = SynthSpec::parse("synth:clank?frq=3").unwrap_err();
        assert!(e.message.contains("unknown parameter 'frq'") && e.hint.contains("freq ("), "{e:?}");
        let e = SynthSpec::parse("synth:clank?freq=1").unwrap_err();
        assert!(e.message.contains("out of range"), "{e:?}");
        assert!(SynthSpec::parse("synth:clank?freq=abc").is_err());
        assert!(SynthSpec::parse("synth:clank?freq").is_err());
        assert!(SynthSpec::parse("synth:clank?freq=NaN").is_err());
        assert_eq!(SynthSpec::parse("synth:tone?wave=square").unwrap().get("wave"), 1.0);
        assert_eq!(SynthSpec::parse("synth:tone?wave=%73ine").unwrap().get("wave"), 0.0);
        assert!(SynthSpec::parse("synth:tone?wave=%é%").is_err()); // no panic on multi-byte chars
    }

    #[test]
    fn every_kind_renders_bounded_audio() {
        for k in KINDS {
            let s = SynthSpec::parse(&format!("synth:{}", k.name)).unwrap().render();
            assert!(s.frames() > 10, "{}", k.name);
            assert!(s.samples.iter().all(|x| x.is_finite() && x.abs() <= 1.0), "{} out of range", k.name);
            let peak = s.samples.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!(peak > 0.05, "{} is silent (peak {peak})", k.name);
        }
    }

    #[test]
    fn motor_loops_seamlessly() {
        let s = SynthSpec::parse("synth:motor?rpm=1234&teeth=7&load=0").unwrap().render();
        assert!(s.loop_hint);
        let n = s.samples.len();
        assert_eq!(n, SYNTH_RATE as usize);
        // wrap-around step is as small as a typical step (no click at the loop point)
        let wrap = (s.samples[0] - s.samples[n - 1]).abs();
        let typical = s.samples.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(wrap <= typical * 1.01, "wrap {wrap} vs max step {typical}");
    }

    #[test]
    fn clank_decays() {
        let s = SynthSpec::parse("synth:clank?decay=0.1").unwrap().render();
        let n = s.samples.len();
        let head: f32 = s.samples[..n / 10].iter().map(|x| x * x).sum();
        let tail: f32 = s.samples[n - n / 10..].iter().map(|x| x * x).sum();
        assert!(tail < head * 1e-3, "tail {tail} head {head}");
    }

    #[test]
    fn describe_lists_all_kinds() {
        let d = describe();
        assert_eq!(d.as_array().unwrap().len(), KINDS.len());
        assert!(d[0]["params"].as_array().unwrap().iter().any(|p| p["name"] == "freq"));
    }
}
