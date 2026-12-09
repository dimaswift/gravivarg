//! Procedural mechanical sounds, synthesized from parameters into PCM (48 kHz mono).
//!
//! A sound reference `synth:<kind>?k=v&k=v` names one; e.g. `synth:clank?freq=300&decay=0.6`.
//! Parameters are validated (unknown names and out-of-range values are errors listing the
//! valid ones) and normalized into a canonical key (all params, sorted), so equal sounds are
//! synthesized once. Synthesis uses [`crate::dmath`] only → bit-identical natively and in wasm.
use crate::{dmath, sound::SoundData};
use gv_core::JsonSchema;
use serde::Serialize;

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
    KindDef {
        name: "thud",
        doc: "Dull hit: a sine body whose pitch falls as it dies, and a short low-passed noise burst (wood, plastic, rubber, a part landing)",
        params: &[
            p("freq", 180.0, 40.0, 2000.0, "pitch the body settles at, Hz"),
            p("decay", 0.08, 0.01, 0.4, "decay time constant of the body, s"),
            p("drop", 0.5, 0.0, 2.0, "how far above freq the pitch starts: at freq x (1 + drop)"),
            p("noise", 0.3, 0.0, 1.0, "level of the contact noise against the body"),
            p(
                "brightness",
                0.4,
                0.0,
                1.0,
                "0 dull (rubber) .. 1 bright (hard wood): noise cutoff 300 Hz .. 6 kHz and the level of the second mode",
            ),
            p("gain", 0.8, 0.0, 1.0, "output level"),
            p("seed", 1.0, 0.0, 1_000_000.0, "noise seed"),
        ],
    },
    KindDef {
        name: "clink",
        doc: "Glassy ping: four high inharmonic partials with a fast attack and a short ring, and a tick of noise (glass, ceramic, a small piece of metal)",
        params: &[
            p("freq", 2600.0, 500.0, 12000.0, "lowest partial, Hz"),
            p("decay", 0.04, 0.005, 0.4, "decay time constant of the lowest partial, s (higher ones die sooner)"),
            p("spread", 1.0, 0.2, 2.0, "how far apart the partials are: at 1 they sit at 1 : 2.32 : 4.25 : 6.63"),
            p("gain", 0.7, 0.0, 1.0, "output level"),
            p("seed", 1.0, 0.0, 1_000_000.0, "partial phases and detune, noise seed"),
        ],
    },
    KindDef {
        name: "shatter",
        doc: "Something breaks into pieces: a crack of noise, then `pieces` clinks of varied pitch that land ever more sparsely over `dur`",
        params: &[
            p("pieces", 14.0, 1.0, 64.0, "number of pieces (rounded)"),
            p("dur", 0.6, 0.05, 2.0, "time over which the pieces land, s (half of them in its first quarter)"),
            p("freq", 2600.0, 500.0, 12000.0, "middle pitch of the pieces, Hz"),
            p("decay", 0.05, 0.005, 0.2, "longest ring of a piece, s (time constant; pieces ring 0.5 .. 1 of it)"),
            p("spread", 0.7, 0.0, 2.0, "pitch range of the pieces, octaves either way"),
            p("gain", 0.8, 0.0, 1.0, "output level (the peak is 0.9 x gain)"),
            p("seed", 1.0, 0.0, 1_000_000.0, "when the pieces land, their pitch, level and ring"),
        ],
    },
    KindDef {
        name: "snap",
        doc: "A joint or a rod breaks: a crack of 1 to 3 ms of white noise and a short low body after it",
        params: &[
            p("freq", 220.0, 60.0, 2000.0, "pitch the body settles at, Hz (it starts 40 % higher)"),
            p("decay", 0.06, 0.01, 0.4, "decay time constant of the body, s"),
            p("crack", 0.7, 0.0, 1.0, "level of the crack against the body, and its length: 1 ms .. 3 ms"),
            p("gain", 0.8, 0.0, 1.0, "output level"),
            p("seed", 1.0, 0.0, 1_000_000.0, "noise seed"),
        ],
    },
    KindDef {
        name: "arc",
        doc: "Seamless 3 s loop of an electric arc, a weld burning: a harsh buzz that strikes once a cycle, a hiss at 2 to 8 kHz that flares with every strike, and irregular crackle (loops by default; hold it for as long as it burns)",
        params: &[
            p(
                "freq",
                100.0,
                40.0,
                400.0,
                "strikes per second, Hz: twice the mains frequency (rounded to a whole number of samples per cycle)",
            ),
            p("hiss", 0.6, 0.0, 1.0, "level of the hiss against the buzz"),
            p("crackle", 0.4, 0.0, 1.0, "how dense the crackle is: 60 x crackle pops a second, at moments the seed picks"),
            p("gain", 0.7, 0.0, 1.0, "output level"),
            p("seed", 1.0, 0.0, 1_000_000.0, "the hiss, and when the pops come and how loud and long each is"),
        ],
    },
    KindDef {
        name: "hum",
        doc: "Seamless 2 s loop of something electrical that is on (a transformer, a charger, an idle motor): a fundamental with the odd harmonics 3 to 9, and a second, fainter hum half a hertz above it that makes the two beat slowly (loops by default; vary pitch for speed)",
        params: &[
            p("freq", 50.0, 20.0, 400.0, "fundamental, Hz (a whole number of cycles fills the loop: it is within 0.001 % of this)"),
            p("harmonics", 0.5, 0.0, 1.0, "level of the odd harmonics against the fundamental: 0 a pure tone, 1 a harsh buzz"),
            p("gain", 0.5, 0.0, 1.0, "output level"),
            p("seed", 1.0, 0.0, 1_000_000.0, "the phase of every partial: another waveform of the same level"),
        ],
    },
];

/// The kinds whose sound is a loop: a play of one loops unless it says otherwise.
const LOOP_KINDS: [&str; 3] = ["motor", "arc", "hum"];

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
            "thud" => thud(self),
            "clink" => clink(self.get("freq"), self.get("decay"), self.get("spread"), self.get("gain"), self.get("seed")),
            "shatter" => shatter(self),
            "snap" => snap(self.get("freq"), self.get("decay"), self.get("crack"), self.get("gain"), self.get("seed")),
            "arc" => arc(self.get("freq"), self.get("hiss"), self.get("crackle"), self.get("gain"), self.get("seed")),
            "hum" => hum(self.get("freq"), self.get("harmonics"), self.get("gain"), self.get("seed")),
            _ => noise(self.get("dur"), self.get("color"), self.get("decay"), self.get("gain"), self.get("seed")),
        };
        let mut d = SoundData { channels: 1, rate: SYNTH_RATE, samples, loop_hint: false };
        d.loop_hint = LOOP_KINDS.contains(&self.kind.name);
        d
    }
}

/// Every synth kind with its parameters (for `audio.synths`).
pub fn describe() -> Vec<KindInfo> {
    KINDS
        .iter()
        .map(|k| KindInfo {
            kind: k.name.to_string(),
            doc: k.doc.to_string(),
            example: format!("synth:{}", k.name),
            params: k
                .params
                .iter()
                .map(|p| ParamInfo { name: p.name.to_string(), default: p.default, min: p.min, max: p.max, doc: p.doc.to_string() })
                .collect(),
        })
        .collect()
}

/// A parameter of a synth kind (`audio.synths`).
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ParamInfo {
    /// Its name (`synth:<kind>?<name>=<value>`).
    pub name: String,
    /// Its value when it is left out.
    pub default: f32,
    /// The least it takes.
    pub min: f32,
    /// The most it takes.
    pub max: f32,
    /// What it does.
    pub doc: String,
}

/// A procedural sound kind (`audio.synths`).
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct KindInfo {
    /// Its name (`synth:<kind>`).
    pub kind: String,
    /// What it sounds like.
    pub doc: String,
    /// The shortest reference that plays it.
    pub example: String,
    /// Its parameters, each with its range.
    pub params: Vec<ParamInfo>,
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

// ------------------------------------------------------------- things that hit and break

/// One-pole low-pass coefficient for a cutoff in Hz.
fn lowpass_k(hz: f32) -> f32 {
    1.0 - dmath::exp(-std::f32::consts::TAU * hz / R)
}

/// Uniform in [0, 1).
fn unit(ns: &mut u32) -> f32 {
    (dmath::noise(ns) + 1.0) * 0.5
}

/// The end of every impact kind, which arrives here at unit gain: no offset, no click at the
/// end, never over full scale, and exactly linear in `gain`.
/// - a 20 Hz DC blocker takes out what a decaying low sine leaves below hearing (it lowers the
///   first half-wave of a body and raises the second, by up to 5 %);
/// - the last 4 ms fade to zero (the envelopes are at e^-8 there);
/// - what is left of the mean goes out as one raised-cosine bump over the whole sound (zero at
///   both ends), so the samples add up to nothing;
/// - a sound the blocker pushed over full scale is scaled back to it, so the peak is at most
///   `gain` once the gain is applied, last.
fn settle(x: &mut [f32], gain: f32) {
    let n = x.len();
    const POLE: f32 = 1.0 - std::f32::consts::TAU * 20.0 / R;
    let (mut x1, mut y1) = (0.0f32, 0.0f32);
    for s in x.iter_mut() {
        let y = *s - x1 + POLE * y1;
        x1 = *s;
        y1 = y;
        *s = y;
    }
    let ramp = frames_for(0.004).min(n / 2).max(1);
    for (i, s) in x.iter_mut().rev().take(ramp).enumerate() {
        *s *= i as f32 / ramp as f32;
    }
    if n > 2 {
        let bump = |i: usize| 0.5 - 0.5 * dmath::cos_turns(i as f32 / (n - 1) as f32);
        let sum: f64 = x.iter().map(|&v| v as f64).sum();
        let area: f64 = (0..n).map(|i| bump(i) as f64).sum();
        if area > 0.0 {
            let k = sum / area;
            for (i, s) in x.iter_mut().enumerate() {
                *s = (*s as f64 - k * bump(i) as f64) as f32;
            }
        }
    }
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let over = peak.max(1.0);
    for s in x.iter_mut() {
        *s = *s / over * gain;
    }
}

fn thud(spec: &SynthSpec) -> Vec<f32> {
    let (freq, decay, drop) = (spec.get("freq"), spec.get("decay"), spec.get("drop"));
    let (noise_mix, brightness) = (spec.get("noise"), spec.get("brightness"));
    let n = frames_for(decay * 8.0 + 0.01);
    let mut ns = seed_u32(spec.get("seed"));
    let mut env = Decay::new(decay);
    // the pitch settles from freq x (1 + drop) to freq within a fifth of the decay
    let mut glide = Decay::new(decay * 0.2);
    // the second mode of a bar, dying 2.5 times sooner: the knock of wood, none for rubber
    const MODE2: f32 = 2.756;
    let mode2 = 0.35 * brightness;
    let mut env2 = Decay::new(decay * 0.4);
    // the contact: noise through two one-pole low-passes, 300 Hz (dull) .. 6 kHz (bright),
    // brought back up to an rms of about 0.3 at any cutoff, and gone within a few ms
    let k = lowpass_k(300.0 * dmath::exp2(brightness * 4.3));
    let makeup = 5.0 * dmath::exp2(-2.06 * brightness);
    let mut burst = Decay::new((decay * 0.1).clamp(0.002, 0.012));
    let (mut lp1, mut lp2) = (0.0f32, 0.0f32);
    let (mut ph, mut ph2) = (0.0f32, 0.0f32);
    let mut out: Vec<f32> = (0..n)
        .map(|_| {
            let inc = freq * (1.0 + drop * glide.next()) / R;
            let body = (dmath::sin_turns(ph) * env.next() + dmath::sin_turns(ph2) * env2.next() * mode2) / (1.0 + mode2);
            ph += inc;
            if ph >= 1.0 {
                ph -= 1.0;
            }
            ph2 += inc * MODE2;
            if ph2 >= 1.0 {
                ph2 -= 1.0;
            }
            lp1 += (dmath::noise(&mut ns) - lp1) * k;
            lp2 += (lp1 - lp2) * k;
            let contact = (lp2 * makeup).clamp(-1.0, 1.0) * burst.next();
            body * (1.0 - noise_mix) + contact * noise_mix
        })
        .collect();
    settle(&mut out, spec.get("gain"));
    out
}

/// Partials of a small stiff piece: (offset from the lowest one, which `spread` scales; level).
const PING_MODES: [(f32, f32); 4] = [(0.0, 1.0), (1.32, 0.7), (3.25, 0.5), (5.63, 0.35)];

/// Adds one struck glassy piece to `out` from frame `start`, never over `level`: the first
/// `modes` partials at freq x (1 + spread x offset), the upper ones detuned by up to 2 %, each
/// at its own phase, with a quarter-millisecond attack; partial i dies 1 + 0.7 i times sooner.
#[allow(clippy::too_many_arguments)]
fn ping(out: &mut [f32], start: usize, freq: f32, decay: f32, spread: f32, level: f32, modes: usize, ns: &mut u32) {
    let attack = frames_for(0.00025);
    let n = frames_for(decay * 8.0).min(out.len().saturating_sub(start));
    let mut parts: Vec<(f32, f32, Decay, f32)> = Vec::with_capacity(modes); // (phase, inc, env, amp)
    for (i, &(offset, amp)) in PING_MODES.iter().take(modes).enumerate() {
        let detune = if i == 0 { 1.0 } else { 1.0 + 0.02 * dmath::noise(ns) };
        let phase = unit(ns);
        let f = freq * (1.0 + spread * offset) * detune;
        if f <= 0.45 * R {
            parts.push((phase, f / R, Decay::new(decay / (1.0 + 0.7 * i as f32)), amp));
        }
    }
    let norm = level / parts.iter().map(|m| m.3).sum::<f32>().max(1.0);
    for (j, o) in out.iter_mut().skip(start).take(n).enumerate() {
        let mut s = 0.0;
        for m in parts.iter_mut() {
            s += dmath::sin_turns(m.0) * m.2.next() * m.3;
            m.0 += m.1;
            if m.0 >= 1.0 {
                m.0 -= 1.0;
            }
        }
        let rise = if j < attack { j as f32 / attack as f32 } else { 1.0 };
        *o += s * rise * norm;
    }
}

fn clink(freq: f32, decay: f32, spread: f32, gain: f32, seed: f32) -> Vec<f32> {
    let n = frames_for(decay * 8.0 + 0.005);
    let mut ns = seed_u32(seed);
    let mut out = vec![0.0f32; n];
    ping(&mut out, 0, freq, decay, spread, 0.85, PING_MODES.len(), &mut ns);
    // the contact itself: 2 ms of noise with its lows taken out (white minus a 2 kHz low-pass)
    let k = lowpass_k(2000.0);
    let mut tick = Decay::new(0.0003);
    let mut lp = 0.0f32;
    for o in out.iter_mut().take(frames_for(0.002)) {
        let w = dmath::noise(&mut ns);
        lp += (w - lp) * k;
        *o += (w - lp) * 0.5 * tick.next() * 0.15;
    }
    settle(&mut out, gain);
    out
}

fn shatter(spec: &SynthSpec) -> Vec<f32> {
    let pieces = spec.get("pieces").round().max(1.0) as usize;
    let (dur, freq, decay, spread) = (spec.get("dur"), spec.get("freq"), spec.get("decay"), spec.get("spread"));
    let n = frames_for(dur + decay * 8.0 + 0.01);
    let mut ns = seed_u32(spec.get("seed"));
    let mut out = vec![0.0f32; n];
    // the crack: white noise that is gone in 30 ms
    let mut crack = Decay::new(0.004);
    for o in out.iter_mut().take(frames_for(0.03)) {
        *o = dmath::noise(&mut ns) * crack.next();
    }
    for k in 0..pieces {
        // piece k lands in its own slice of 0..1, squared: half of them in the first quarter
        let u = (k as f32 + unit(&mut ns)) / pieces as f32;
        let at = dur * u * u;
        let f = (freq * dmath::exp2(spread * dmath::noise(&mut ns))).min(0.4 * R);
        // later pieces are the small ones that travelled: quieter
        let level = (0.35 + 0.65 * unit(&mut ns)) * (1.0 - 0.6 * u);
        let ring = decay * (0.5 + 0.5 * unit(&mut ns));
        ping(&mut out, (at * R) as usize, f, ring, 1.0, level, 3, &mut ns);
    }
    // pieces pile up on each other: bring the peak to 0.9 (x gain) whatever landed together
    let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1.0e-6);
    for o in out.iter_mut() {
        *o *= 0.9 / peak;
    }
    settle(&mut out, spec.get("gain"));
    out
}

fn snap(freq: f32, decay: f32, crack: f32, gain: f32, seed: f32) -> Vec<f32> {
    // a harder snap cracks longer: 1 ms .. 3 ms
    let crack_n = frames_for(0.001 + 0.002 * crack);
    let n = frames_for(decay * 8.0 + 0.008);
    let mut ns = seed_u32(seed);
    let mut env = Decay::new(decay);
    // the body starts 40 % sharp and settles as the stress lets go
    let mut glide = Decay::new(decay * 0.15);
    let body_level = 1.0 - 0.5 * crack;
    let mut ph = 0.0f32;
    let mut out: Vec<f32> = (0..n)
        .map(|i| {
            // the crack falls from full level to nothing while the body comes in under it
            let t = (i as f32 / crack_n as f32).min(1.0);
            let w = 1.0 - t;
            let c = if i < crack_n { dmath::noise(&mut ns) * w * w } else { 0.0 };
            let body = dmath::sin_turns(ph) * env.next() * t;
            ph += freq * (1.0 + 0.4 * glide.next()) / R;
            if ph >= 1.0 {
                ph -= 1.0;
            }
            c * crack + body * body_level
        })
        .collect();
    settle(&mut out, gain);
    out
}

// ------------------------------------------------------------------- things that stay on

/// Length the loops of the things that stay on are made for, s: an arc's crackle must not be
/// heard coming round, a hum's slowest beat (half a hertz) must fit once.
const ARC_LOOP_S: f32 = 3.0;
const HUM_LOOP_S: f32 = 2.0;

/// Turns a loop so that it starts where its level is steadiest: of the cuts at every multiple
/// of `step` samples, the one where the 20 ms before it and the 20 ms after it differ least in
/// level (the first of them). The loop is the same loop wherever it is cut; cut there, the
/// level never moves further across its seam than it does somewhere inside it.
fn cut_where_steady(x: &mut [f32], step: usize) {
    const WINDOW: usize = 960;
    let n = x.len();
    if n < 4 * WINDOW || step == 0 {
        return;
    }
    // the energy up to each sample, over two turns of the loop and a window more
    let mut energy = Vec::with_capacity(2 * n + WINDOW + 1);
    energy.push(0.0f64);
    for i in 0..2 * n + WINDOW {
        let v = x[i % n] as f64;
        energy.push(energy[i] + v * v);
    }
    let level = |from: usize| ((energy[from + WINDOW] - energy[from]) / WINDOW as f64).sqrt();
    let (mut cut, mut least) = (0, f64::MAX);
    for at in (0..n).step_by(step) {
        let jump = (level(at + n) - level(at + n - WINDOW)).abs();
        if jump < least {
            (cut, least) = (at, jump);
        }
    }
    x.rotate_left(cut);
}

/// A two-pole Butterworth low-pass or high-pass (the cookbook form), its coefficients from
/// `dmath`.
struct TwoPole {
    b: [f32; 3],
    a: [f32; 2],
    x: [f32; 2],
    y: [f32; 2],
}

impl TwoPole {
    fn new(hz: f32, high_pass: bool) -> TwoPole {
        let (sin, cos) = (dmath::sin_turns(hz / R), dmath::cos_turns(hz / R));
        // Q = 1 / sqrt 2: no peak at the corner
        let alpha = sin * std::f32::consts::FRAC_1_SQRT_2;
        let a0 = 1.0 + alpha;
        let (edge, mid) = if high_pass { ((1.0 + cos) * 0.5, -(1.0 + cos)) } else { ((1.0 - cos) * 0.5, 1.0 - cos) };
        TwoPole { b: [edge / a0, mid / a0, edge / a0], a: [-2.0 * cos / a0, (1.0 - alpha) / a0], x: [0.0; 2], y: [0.0; 2] }
    }
    #[inline]
    fn next(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1] - self.a[0] * self.y[0] - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// An electric arc as a loop of a whole number of its cycles (about [`ARC_LOOP_S`]).
/// - The buzz: one cycle of `P` samples (48 000 / freq, rounded), a sawtooth built from its
///   harmonics up to 5 kHz (32 at most), so one sharp edge per cycle: the arc striking again.
/// - The hiss: white noise through two two-pole high-passes at 2 kHz and two two-pole
///   low-passes at 8 kHz, run in from the end of the loop so that it comes round without a
///   seam. Its level follows the cycle of the buzz: full at the strike, a quarter of that
///   just before the next one. At `hiss` 1 it is as loud as the buzz.
/// - The crackle: 60 x `crackle` pops a second, each a burst of white noise that dies with a
///   time constant of 0.15 to 1.95 ms, at a moment, level (0.15 to 0.5) and length the seed
///   picks; a pop near the end of the loop runs on into its start.
///
/// The three add up, what is left of the mean is taken out, and the mixer's limiter curve
/// (identity below 0.75) rounds off a pop that lands on a crest, so every sample is within
/// `gain`. The loop starts at the strike where its level is steadiest ([`cut_where_steady`]).
fn arc(freq: f32, hiss: f32, crackle: f32, gain: f32, seed: f32) -> Vec<f32> {
    let period = ((R / freq).round() as usize).max(2);
    let cycles = ((ARC_LOOP_S * R / period as f32).round() as usize).max(1);
    let n = cycles * period;
    let hz = R / period as f32;
    // one cycle of the buzz, peak 1
    let harmonics = ((5000.0 / hz) as usize).clamp(1, 32);
    let mut cycle: Vec<f32> = (0..period)
        .map(|j| (1..=harmonics).map(|h| dmath::sin_turns(((h * j) % period) as f32 / period as f32) / h as f32).sum())
        .collect();
    let top = cycle.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1.0e-6);
    for v in cycle.iter_mut() {
        *v /= top;
    }
    // the hiss flares at the strike (the edge of the sawtooth is where the cycle begins)
    let flare: Vec<f32> = (0..period)
        .map(|j| {
            let left = 1.0 - j as f32 / period as f32;
            0.25 + 0.75 * left * left
        })
        .collect();
    let mut ns = seed_u32(seed);
    let white: Vec<f32> = (0..n).map(|_| dmath::noise(&mut ns)).collect();
    let mut filters = [TwoPole::new(2000.0, true), TwoPole::new(2000.0, true), TwoPole::new(8000.0, false), TwoPole::new(8000.0, false)];
    let mut band = |w: f32| filters.iter_mut().fold(w, |v, f| f.next(v));
    // the filters remember a few ms: run them in over the end of the loop, so that its first
    // sample follows its last as any sample follows the one before
    for &w in &white[n - n.min(4096)..] {
        band(w);
    }
    const BUZZ: f32 = 0.24;
    // the band is 0.41 of the level of the white noise it is cut from (an rms of 0.235), and
    // the flare leaves 0.55 of that: this makes the hiss as loud as the buzz (rms 0.12) at
    // `hiss` 1
    const HISS: f32 = 0.93;
    let mut out: Vec<f32> = (0..n).map(|i| BUZZ * cycle[i % period] + hiss * HISS * band(white[i]) * flare[i % period]).collect();
    let pops = (crackle * 60.0 * n as f32 / R).round() as usize;
    for _ in 0..pops {
        let at = ((unit(&mut ns) * n as f32) as usize).min(n - 1);
        // few loud ones among many faint ones
        let u = unit(&mut ns);
        let level = 0.15 + 0.35 * u * u;
        let tau = 0.00015 * dmath::exp2(3.7 * unit(&mut ns));
        let mut env = Decay::new(tau);
        for j in 0..frames_for(tau * 8.0) {
            out[(at + j) % n] += dmath::noise(&mut ns) * env.next() * level;
        }
    }
    let mean = (out.iter().map(|&v| v as f64).sum::<f64>() / n as f64) as f32;
    for v in out.iter_mut() {
        *v = dmath::soft_limit(*v - mean);
    }
    cut_where_steady(&mut out, period);
    for v in out.iter_mut() {
        *v *= gain;
    }
    out
}

/// Something electrical that is on, as a loop of a whole number of cycles (about
/// [`HUM_LOOP_S`]): two hums, the second half a hertz above the first and at 18 % of its
/// level, each a fundamental and the odd harmonics 3, 5, 7 and 9 at 0.7, 0.45, 0.25 and 0.12
/// of it (x 2 x `harmonics`). Every partial turns a whole number of times in the loop, so the
/// loop has no seam and no offset, and its rms is the same for every seed: the seed gives
/// each partial its phase. The sum of the levels is brought to `gain`, so the peak is under
/// it. The loop starts where its level is steadiest ([`cut_where_steady`], to the millisecond).
fn hum(freq: f32, harmonics: f32, gain: f32, seed: f32) -> Vec<f32> {
    const ODD: [(usize, f32); 5] = [(1, 1.0), (3, 0.7), (5, 0.45), (7, 0.25), (9, 0.12)];
    const SECOND: f32 = 0.18;
    let turns = ((freq * HUM_LOOP_S).round() as usize).max(1);
    let n = ((turns as f32 * R / freq).round() as usize).max(2 * turns);
    let mut ns = seed_u32(seed);
    // (turns in the loop, where it is now in 1/n turns, level)
    let mut parts: Vec<(usize, usize, f32)> = Vec::with_capacity(2 * ODD.len());
    for (base, of_first) in [(turns, 1.0), (turns + 1, SECOND)] {
        for &(h, level) in &ODD {
            let level = if h == 1 { level } else { level * 2.0 * harmonics };
            let phase = ((unit(&mut ns) * n as f32) as usize).min(n - 1);
            // a partial that would not fit under half the rate, or has no level, is left out
            if level > 0.0 && 2 * h * base < n {
                parts.push((h * base, phase, level * of_first));
            }
        }
    }
    let norm = 1.0 / parts.iter().map(|p| p.2).sum::<f32>().max(1.0e-6);
    let mut out: Vec<f32> = (0..n)
        .map(|_| {
            let mut s = 0.0;
            for p in parts.iter_mut() {
                s += dmath::sin_turns(p.1 as f32 / n as f32) * p.2;
                p.1 += p.0;
                if p.1 >= n {
                    p.1 -= n;
                }
            }
            s * norm
        })
        .collect();
    cut_where_steady(&mut out, 48);
    for v in out.iter_mut() {
        *v *= gain;
    }
    out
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
        assert_eq!(d.len(), KINDS.len());
        assert!(d[0].params.iter().any(|p| p.name == "freq"));
        // every parameter of every kind states a range that holds its default, and says what it is
        for k in KINDS {
            assert!(!k.doc.is_empty(), "{}", k.name);
            for p in k.params {
                assert!(p.min < p.max && (p.min..=p.max).contains(&p.default) && !p.doc.is_empty(), "{}.{}", k.name, p.name);
            }
        }
    }

    /// The kinds for things that hit and break.
    const IMPACT_KINDS: [&str; 4] = ["thud", "clink", "shatter", "snap"];

    fn kind(name: &str) -> &'static KindDef {
        KINDS.iter().find(|k| k.name == name).unwrap()
    }

    fn reference(k: &KindDef, values: &[(usize, f32)]) -> String {
        let q: Vec<String> = values.iter().map(|&(i, v)| format!("{}={v}", k.params[i].name)).collect();
        format!("synth:{}?{}", k.name, q.join("&"))
    }

    /// What every impact sound must be, whatever its parameters: finite and within ±1, under
    /// 4 s, silent in its last 2 ms (no click at the end) and without an offset. Returns the
    /// sound, the level its last 2 ms reach and its mean as a fraction of its peak.
    fn measured(reference: &str) -> (SoundData, f32, f64) {
        let s = SynthSpec::parse(reference).unwrap_or_else(|e| panic!("{reference}: {e:?}")).render();
        let x = &s.samples;
        assert!(x.iter().all(|v| v.is_finite() && v.abs() <= 1.0), "{reference}: a sample is not within ±1");
        assert!(s.duration_s() < 4.0 && x.len() > 96, "{reference}: {} s", s.duration_s());
        let tail = x[x.len() - 96..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(tail < 1e-3, "{reference}: the last 2 ms reach {tail}");
        let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let mean = (x.iter().map(|&v| v as f64).sum::<f64>() / x.len() as f64).abs();
        assert!(mean <= 1e-3 * peak as f64, "{reference}: mean {mean} against a peak of {peak}");
        let offset = if peak > 0.0 { mean / peak as f64 } else { 0.0 };
        (s, tail, offset)
    }

    fn settled(reference: &str) -> SoundData {
        measured(reference).0
    }

    fn peak(s: &SoundData) -> f32 {
        s.samples.iter().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    #[test]
    fn impact_kinds_are_bounded_settled_and_centred_at_every_end() {
        let mut rng = 0x1234_5678u32;
        let mut renders = 0;
        // the worst over everything rendered here: (last 2 ms, mean / peak, peak)
        let mut worst = (0.0f32, 0.0f64, 0.0f32);
        let mut settled = |r: &str| {
            let (s, tail, offset) = measured(r);
            worst = (worst.0.max(tail), worst.1.max(offset), worst.2.max(peak(&s)));
            s
        };
        for name in IMPACT_KINDS {
            let k = kind(name);
            assert!(peak(&settled(&format!("synth:{name}"))) > 0.3, "{name} at its defaults");
            // every parameter at each end of its range, the others at their defaults: still a sound
            for (i, p) in k.params.iter().enumerate() {
                for end in [p.min, p.max] {
                    let r = reference(k, &[(i, end)]);
                    let s = settled(&r);
                    renders += 1;
                    if p.name != "gain" {
                        assert!(peak(&s) > 0.05, "{r} is silent");
                    } else if end == 0.0 {
                        assert_eq!(peak(&s), 0.0, "{r}");
                    }
                }
            }
            // all at once: every minimum, every maximum, and 12 corners picked by a fixed sequence
            let all = |f: &mut dyn FnMut(&ParamDef) -> f32| k.params.iter().enumerate().map(|(i, p)| (i, f(p))).collect::<Vec<_>>();
            settled(&reference(k, &all(&mut |p| p.min)));
            settled(&reference(k, &all(&mut |p| p.max)));
            for _ in 0..12 {
                let corner = all(&mut |p| if dmath::noise(&mut rng) < 0.0 { p.min } else { p.max });
                settled(&reference(k, &corner));
            }
            renders += 14;
        }
        assert_eq!(renders, 2 * (7 + 5 + 7 + 5) + 4 * 14);
        eprintln!("over {renders} renders: the last 2 ms reach {:e}, the mean {:e} of the peak, the peak {}", worst.0, worst.1, worst.2);
        // far inside what is asked for (1e-3 and 1e-3); a bare body at gain 1 is held to full scale
        assert!(worst.0 < 2e-4 && worst.1 < 1e-8 && worst.2 == 1.0, "{worst:?}");
    }

    /// `gain` is applied last, to a sound that never passes full scale: the peak is at most
    /// `gain`, and a sound at another gain is the same sound, sample by sample.
    #[test]
    fn impact_kinds_are_linear_in_gain_and_peak_under_it() {
        for name in IMPACT_KINDS {
            let k = kind(name);
            // the loudest each kind gets: only its body or only its noise, and the defaults
            for q in ["", "&noise=0&brightness=0", "&noise=1&brightness=1", "&crack=0", "&crack=1", "&freq=500", "&pieces=64"] {
                let (key, _) = q.trim_start_matches('&').split_once('=').unwrap_or(("gain", ""));
                if !k.params.iter().any(|p| p.name == key) {
                    continue;
                }
                let at = |gain: f32| settled(&format!("synth:{name}?gain={gain}{q}"));
                let full = at(1.0);
                let top = peak(&full);
                assert!(top > 0.5 && top <= 1.0, "{name}{q}: peak {top} at gain 1");
                for gain in [0.5f32, 0.8, 0.3] {
                    let s = at(gain);
                    assert!(
                        s.samples.iter().zip(&full.samples).all(|(a, b)| *a == *b * gain),
                        "{name}{q}: gain {gain} is not gain 1 x {gain}"
                    );
                    assert!(peak(&s) <= gain, "{name}{q}: peak {} over gain {gain}", peak(&s));
                }
            }
        }
        // the peak of a shatter is 0.9 x gain, whatever its pieces do
        for q in ["", "&pieces=1", "&pieces=64&dur=0.05", "&seed=5"] {
            let top = peak(&settled(&format!("synth:shatter?gain=1{q}")));
            assert!((top - 0.9).abs() < 0.01, "shatter{q}: {top}");
        }
    }

    /// What settling costs a bare body (no contact noise, no second mode), against the same
    /// decaying sine left alone: the blocker takes 1.2 dB off the lowest one (40 Hz), and from
    /// 80 Hz up it is the onset that costs: its second half-wave comes out up to 5 % over the
    /// first and is held to full scale. With the contact noise of the defaults nothing is held.
    #[test]
    fn settling_costs_a_bare_body_about_half_a_decibel() {
        let db = |freq: f32| {
            let s = settled(&format!("synth:thud?freq={freq}&drop=0&noise=0&brightness=0&decay=0.4&gain=1"));
            let n = SYNTH_RATE as usize / 10;
            let rms = |x: &mut dyn Iterator<Item = f32>| (x.map(|v| v as f64 * v as f64).sum::<f64>() / n as f64).sqrt();
            let mut env = Decay::new(0.4);
            let alone = rms(&mut (0..n).map(|i| dmath::sin_turns(freq * i as f32 / R) * env.next()));
            (20.0 * (rms(&mut s.samples[..n].iter().copied()) / alone).log10(), peak(&s))
        };
        let costs: Vec<(f32, f64, f32)> = [40.0, 80.0, 180.0, 500.0, 2000.0].iter().map(|&f| (f, db(f).0, db(f).1)).collect();
        eprintln!("a bare thud body against an unfiltered one (Hz, dB, peak): {costs:?}");
        assert!((-1.3..-1.0).contains(&costs[0].1) && costs[0].2 < 0.95, "{costs:?}");
        for c in &costs[1..] {
            assert!((-0.6..0.0).contains(&c.1) && c.2 == 1.0, "{costs:?}");
        }
        // the defaults at gain 1 stay clear of full scale: nothing is scaled back
        for name in IMPACT_KINDS {
            let top = peak(&settled(&format!("synth:{name}?gain=1")));
            assert!(top < 0.95, "{name}: {top}");
        }
    }

    #[test]
    fn impact_kind_lengths_follow_their_parameters() {
        let frames = |r: &str| settled(r).frames();
        let secs = |x: f32| frames_for(x);
        // a body or a ring is given 8 time constants, then a few ms to fade
        assert_eq!(frames("synth:thud"), secs(0.08 * 8.0 + 0.01));
        assert_eq!(frames("synth:thud?decay=0.2"), secs(0.2 * 8.0 + 0.01));
        assert_eq!(frames("synth:clink"), secs(0.04 * 8.0 + 0.005));
        assert_eq!(frames("synth:clink?decay=0.1"), secs(0.1 * 8.0 + 0.005));
        assert_eq!(frames("synth:snap"), secs(0.06 * 8.0 + 0.008));
        assert_eq!(frames("synth:snap?decay=0.3"), secs(0.3 * 8.0 + 0.008));
        // shatter: the time the pieces land in, then the longest ring
        assert_eq!(frames("synth:shatter"), secs(0.6 + 0.05 * 8.0 + 0.01));
        assert_eq!(frames("synth:shatter?dur=1.5"), secs(1.5 + 0.05 * 8.0 + 0.01));
        assert_eq!(frames("synth:shatter?decay=0.1"), secs(0.6 + 0.1 * 8.0 + 0.01));
        // neither the number of pieces nor the seed moves the end
        assert_eq!(frames("synth:shatter?pieces=64&seed=9"), frames("synth:shatter"));
        // the longest of each stays under 4 s
        for (r, longest) in [
            ("synth:thud?decay=0.4", 3.21),
            ("synth:clink?decay=0.4", 3.205),
            ("synth:shatter?dur=2&decay=0.2", 3.61),
            ("synth:snap?decay=0.4", 3.208),
        ] {
            let s = settled(r).duration_s();
            assert!((s - longest).abs() < 1e-3 && s < 4.0, "{r}: {s} s");
        }
    }

    #[test]
    fn a_seed_gives_another_take_of_the_same_sound() {
        let rms = |s: &SoundData| (s.samples.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / s.samples.len() as f64).sqrt();
        for name in IMPACT_KINDS {
            let first = settled(&format!("synth:{name}?seed=1"));
            assert_eq!(first, settled(&format!("synth:{name}")), "{name}: seed 1 is the default");
            for seed in [0, 2, 77, 1_000_000] {
                let take = settled(&format!("synth:{name}?seed={seed}"));
                assert_ne!(take.samples, first.samples, "{name}: seed {seed} is the same take");
                assert_eq!(take.frames(), first.frames(), "{name}: a seed changes the length");
                let (a, b) = (rms(&take), rms(&first));
                assert!(a > b * 0.6 && a < b * 1.6, "{name}: seed {seed} has rms {a} against {b}");
                let (a, b) = (peak(&take), peak(&first));
                assert!(a > b * 0.7 && a < b * 1.4, "{name}: seed {seed} has peak {a} against {b}");
            }
        }
    }

    /// What `settle` is for: without it a low, short thud is a lopsided pulse.
    #[test]
    fn settle_takes_out_the_offset_and_the_end() {
        // a decaying rectified 37 Hz wave: a mean of a quarter of its peak and a cut-off end
        let mut x: Vec<f32> = (0..4800).map(|i| dmath::sin_turns(37.0 * i as f32 / R).abs() * dmath::exp(-(i as f32) / 2400.0)).collect();
        let mean = |x: &[f32]| x.iter().map(|&v| v as f64).sum::<f64>() / x.len() as f64;
        assert!(mean(&x) > 0.2 && x[4799].abs() > 0.01, "{} {}", mean(&x), x[4799]);
        settle(&mut x, 1.0);
        assert!(mean(&x).abs() < 1e-7, "{}", mean(&x));
        // the cut-off end is a 4 ms ramp to nothing now (a sound still loud there stays loud up
        // to the ramp: the kinds give their envelopes 8 time constants before it)
        assert!(x[4799].abs() < 1e-6 && x[4799 - 48].abs() < 0.26 * 0.13, "{} {}", x[4799], x[4799 - 48]);
        assert!(x.iter().all(|v| v.abs() <= 1.0));
        // full-scale noise comes back to full scale, not over it
        let mut ns = 7u32;
        let mut x: Vec<f32> = (0..4800).map(|i| if dmath::noise(&mut ns) < 0.0 || i % 97 == 0 { -1.0 } else { 1.0 }).collect();
        settle(&mut x, 1.0);
        let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert_eq!(peak, 1.0);
    }

    // ------------------------------------------------------------- things that stay on

    /// The kinds that are loops.
    const LOOPS: [&str; 2] = ["arc", "hum"];

    /// How far the level of 20 ms windows jumps from one window to the next: across the seam
    /// (the last 20 ms of the loop against its first), and the most anywhere inside it (every
    /// 2 ms).
    fn level_jumps(x: &[f32]) -> (f64, f64) {
        const W: usize = 960;
        let mut sq = vec![0.0f64; x.len() + 1];
        for (i, &v) in x.iter().enumerate() {
            sq[i + 1] = sq[i] + v as f64 * v as f64;
        }
        let level = |from: usize| ((sq[from + W] - sq[from]) / W as f64).sqrt();
        let n = x.len();
        let seam = (level(0) - level(n - W)).abs();
        let inside = (0..=n - 2 * W).step_by(96).map(|s| (level(s + W) - level(s)).abs()).fold(0.0, f64::max);
        (seam, inside)
    }

    /// What every loop must be, whatever its parameters: finite and within ±1, marked as a
    /// loop, without an offset, and without a seam: the step from its last sample to its first
    /// is no larger than 1.5 times the largest step inside it, and the level of 20 ms windows
    /// jumps no further across the seam than it does somewhere inside. Returns the sound, the
    /// seam step against the largest inside, the seam jump against the largest inside, and the
    /// mean against the peak.
    fn looped(reference: &str) -> (SoundData, f32, f64, f64) {
        let s = SynthSpec::parse(reference).unwrap_or_else(|e| panic!("{reference}: {e:?}")).render();
        let x = &s.samples;
        let n = x.len();
        assert!(s.loop_hint && s.channels == 1 && s.rate == SYNTH_RATE, "{reference}");
        assert!(x.iter().all(|v| v.is_finite() && v.abs() <= 1.0), "{reference}: a sample is not within ±1");
        assert!((1.9..3.1).contains(&s.duration_s()), "{reference}: {} s", s.duration_s());
        let top = peak(&s);
        let mean = (x.iter().map(|&v| v as f64).sum::<f64>() / n as f64).abs();
        assert!(mean <= 1e-3 * top as f64, "{reference}: mean {mean} against a peak of {top}");
        let (seam, inside) = ((x[0] - x[n - 1]).abs(), x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs())));
        assert!(seam <= 1.5 * inside, "{reference}: the loop closes with a step of {seam}, the largest inside it is {inside}");
        let (jump, elsewhere) = level_jumps(x);
        assert!(jump <= elsewhere, "{reference}: the level jumps by {jump} across the seam and by at most {elsewhere} inside");
        let ratio = |a: f64, b: f64| if b > 0.0 { a / b } else { 0.0 };
        (s, ratio(seam as f64, inside as f64) as f32, ratio(jump, elsewhere), ratio(mean, top as f64))
    }

    #[test]
    fn loop_kinds_are_bounded_centred_and_seamless_at_every_end() {
        let mut rng = 0x0bad_5eedu32;
        let mut renders = 0;
        // the worst over everything rendered here: (seam step / largest step, seam jump / largest jump, peak, mean / peak)
        let mut worst = (0.0f32, 0.0f64, 0.0f32, 0.0f64);
        let mut check = |r: &str| {
            let (s, step, jump, mean) = looped(r);
            worst = (worst.0.max(step), worst.1.max(jump), worst.2.max(peak(&s)), worst.3.max(mean));
            s
        };
        for name in LOOPS {
            let k = kind(name);
            assert!(peak(&check(&format!("synth:{name}"))) > 0.3, "{name} at its defaults");
            for (i, p) in k.params.iter().enumerate() {
                for end in [p.min, p.max] {
                    let r = reference(k, &[(i, end)]);
                    let s = check(&r);
                    renders += 1;
                    if p.name != "gain" {
                        assert!(peak(&s) > 0.1, "{r} is silent");
                    } else if end == 0.0 {
                        assert_eq!(peak(&s), 0.0, "{r}");
                    } else {
                        assert!(peak(&s) <= 1.0 && peak(&s) > 0.4, "{r}: {}", peak(&s));
                    }
                }
            }
            let all = |f: &mut dyn FnMut(&ParamDef) -> f32| k.params.iter().enumerate().map(|(i, p)| (i, f(p))).collect::<Vec<_>>();
            check(&reference(k, &all(&mut |p| p.min)));
            check(&reference(k, &all(&mut |p| p.max)));
            for _ in 0..8 {
                let corner = all(&mut |p| if dmath::noise(&mut rng) < 0.0 { p.min } else { p.max });
                check(&reference(k, &corner));
            }
            renders += 10;
        }
        assert_eq!(renders, 2 * (5 + 4) + 2 * 10);
        eprintln!(
            "over {renders} renders: the seam step is at most {:.3} of the largest step, the seam jump at most {:.3} of the largest jump, the peak {}, the mean at most {:.1e} of the peak",
            worst.0, worst.1, worst.2, worst.3
        );
    }

    #[test]
    fn loop_kinds_fill_a_whole_number_of_cycles() {
        let frames = |r: &str| looped(r).0.frames();
        // an arc: 3 s of whole cycles, each a whole number of samples
        assert_eq!(frames("synth:arc"), 144_000);
        assert_eq!(frames("synth:arc?freq=40"), 144_000); // 1200 samples x 120
        assert_eq!(frames("synth:arc?freq=400"), 144_000); // 120 samples x 1200
        assert_eq!(frames("synth:arc?freq=397"), 121 * 1190); // 396.7 Hz
        assert_eq!(frames("synth:arc?freq=41"), 1171 * 123); // 40.99 Hz
        // a hum: 2 s, or the whole number of cycles nearest to it
        assert_eq!(frames("synth:hum"), 96_000);
        assert_eq!(frames("synth:hum?freq=20"), 96_000);
        assert_eq!(frames("synth:hum?freq=400"), 96_000);
        assert_eq!(frames("synth:hum?freq=50.3"), 96_382); // 101 cycles
        assert_eq!(frames("synth:hum?freq=20.3"), 96_946); // 41 cycles
        // neither the seed nor anything but `freq` moves the length
        assert_eq!(frames("synth:arc?seed=9&hiss=1&crackle=1&gain=1"), 144_000);
        assert_eq!(frames("synth:hum?seed=9&harmonics=1&gain=1"), 96_000);
    }

    #[test]
    fn a_seed_gives_another_take_of_a_loop() {
        let rms = |s: &SoundData| (s.samples.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / s.samples.len() as f64).sqrt();
        for name in LOOPS {
            let first = looped(&format!("synth:{name}?seed=1")).0;
            assert_eq!(first, looped(&format!("synth:{name}")).0, "{name}: seed 1 is the default");
            for seed in [0, 2, 77, 1_000_000] {
                let take = looped(&format!("synth:{name}?seed={seed}")).0;
                assert_ne!(take.samples, first.samples, "{name}: seed {seed} is the same take");
                assert_eq!(take.frames(), first.frames(), "{name}: a seed changes the length");
                // a hum is the same partials at other phases: the same rms to the last digits
                let (a, b) = (rms(&take), rms(&first));
                let band = if name == "hum" { 1.0e-4 } else { 0.05 };
                assert!((a / b - 1.0).abs() < band, "{name}: seed {seed} has rms {a} against {b}");
                // the peak of an arc is its loudest pop on a crest of the hiss: it is another one
                let (a, b) = (peak(&take), peak(&first));
                assert!(a > b * 0.6 && a < b * 1.7, "{name}: seed {seed} has peak {a} against {b}");
            }
        }
    }

    /// `gain` is the last thing applied: the peak is at most `gain`, and the loop at another
    /// gain is the same loop.
    #[test]
    fn loop_kinds_peak_under_their_gain() {
        for name in LOOPS {
            for q in ["", "&hiss=1&crackle=1", "&harmonics=1", "&harmonics=0", "&freq=400"] {
                let (key, _) = q.trim_start_matches('&').split_once('=').unwrap_or(("gain", ""));
                if !kind(name).params.iter().any(|p| p.name == key) {
                    continue;
                }
                let full = looped(&format!("synth:{name}?gain=1{q}")).0;
                assert!(peak(&full) > 0.4 && peak(&full) <= 1.0, "{name}{q}: peak {} at gain 1", peak(&full));
                for gain in [0.5f32, 0.25] {
                    let s = looped(&format!("synth:{name}?gain={gain}{q}")).0;
                    assert!(peak(&s) <= gain, "{name}{q}: peak {} over gain {gain}", peak(&s));
                    assert!(
                        s.samples.iter().zip(&full.samples).all(|(a, b)| *a == *b * gain),
                        "{name}{q}: gain {gain} is not gain 1 x {gain}"
                    );
                }
            }
        }
    }
}
