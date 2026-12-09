//! The sounds of hits and of breaking in numbers: the four impact synth kinds (thud, clink,
//! shatter, snap) measured over their whole parameter ranges, since nobody can listen.
//! Runs natively (`cargo test -p gv_audio --test impact_kinds`) and as wasm under node
//! (`cargo wtest -p gv_audio --test impact_kinds`); the numbers must be the same in both.
use gv_audio::dmath;
use gv_audio::synth::{SYNTH_RATE, SynthSpec, describe};

const R: f64 = SYNTH_RATE as f64;

#[derive(Clone, Debug)]
struct Param {
    name: String,
    min: f32,
    max: f32,
}

fn params(kind: &str) -> Vec<Param> {
    let d = describe();
    let k = d.iter().find(|k| k.kind == kind).unwrap_or_else(|| panic!("no kind {kind}"));
    k.params.iter().map(|p| Param { name: p.name.clone(), min: p.min, max: p.max }).collect()
}

/// Integer-only random numbers: the same sequence natively and in wasm.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / 16_777_216.0
    }
}

fn reference(kind: &str, values: &[(String, f32)]) -> String {
    let q: Vec<String> = values.iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("synth:{kind}?{}", q.join("&"))
}

fn value(values: &[(String, f32)], name: &str) -> f32 {
    values.iter().find(|(k, _)| k == name).map(|(_, v)| *v).unwrap_or_else(|| panic!("no {name}"))
}

/// What the doc says a kind's length is (audio.md: 8 time constants and a few ms; a shatter
/// its `dur` on top), in frames, as `synth.rs` counts them.
fn documented_frames(kind: &str, v: &[(String, f32)]) -> usize {
    let secs = match kind {
        "thud" => value(v, "decay") * 8.0 + 0.01,
        "clink" => value(v, "decay") * 8.0 + 0.005,
        "snap" => value(v, "decay") * 8.0 + 0.008,
        "shatter" => value(v, "dur") + value(v, "decay") * 8.0 + 0.01,
        _ => unreachable!(),
    };
    ((secs * SYNTH_RATE as f32) as usize).max(1)
}

fn peak_of(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

fn rms_of(x: &[f32]) -> f64 {
    (x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

/// Seconds until the sound has fallen below 1 % of its peak for good.
fn audible_s(x: &[f32]) -> f64 {
    let floor = peak_of(x) * 0.01;
    x.iter().rposition(|v| v.abs() > floor).map_or(0, |i| i + 1) as f64 / R
}

fn fnv(mut h: u64, samples: &[f32]) -> u64 {
    for x in samples {
        for b in x.to_bits().to_le_bytes() {
            h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

/// Power spectrum (radix-2 FFT of the zero-padded signal, twiddles from dmath) and bin width.
fn power_spectrum(x: &[f32]) -> (Vec<f64>, f64) {
    let n = x.len().next_power_of_two().max(2);
    let mut re: Vec<f64> = x.iter().map(|&v| v as f64).collect();
    re.resize(n, 0.0);
    let mut im = vec![0.0f64; n];
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if j > i {
            re.swap(i, j);
        }
    }
    let twiddle: Vec<(f64, f64)> = (0..n / 2)
        .map(|k| {
            let t = k as f32 / n as f32;
            (dmath::cos_turns(t) as f64, -dmath::sin_turns(t) as f64)
        })
        .collect();
    let mut len = 2;
    while len <= n {
        let stride = n / len;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (wr, wi) = twiddle[k * stride];
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * wr - im[b] * wi, re[b] * wi + im[b] * wr);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        len *= 2;
    }
    ((0..=n / 2).map(|k| re[k] * re[k] + im[k] * im[k]).collect(), R / n as f64)
}

fn centroid(x: &[f32]) -> f64 {
    let (p, hz) = power_spectrum(x);
    let total: f64 = p.iter().sum::<f64>().max(1e-30);
    p.iter().enumerate().map(|(k, v)| k as f64 * hz * v).sum::<f64>() / total
}

/// One render in numbers.
#[derive(Debug, Clone)]
struct Take {
    reference: String,
    frames: usize,
    peak: f32,
    /// |mean| / peak
    offset: f64,
    /// the level the last 2 ms reach
    tail: f32,
    /// |first sample| / peak
    first: f32,
    /// The step from silence to the first sample against the largest step between two samples
    /// later in the sound: over 1, the sound starts with a jump sharper than anything in it.
    onset: f32,
    rms: f64,
    audible: f64,
    gain: f32,
}

/// Renders `values` of `kind` and checks what must hold for every impact sound; what does not
/// goes to `wrong`.
fn take(kind: &str, values: &[(String, f32)], wrong: &mut Vec<String>, hash: &mut u64) -> Take {
    let r = reference(kind, values);
    let spec = SynthSpec::parse(&r).unwrap_or_else(|e| panic!("{r}: {e:?}"));
    let s = spec.render();
    let x = &s.samples;
    *hash = fnv(*hash, x);
    let gain = value(values, "gain");
    let peak = peak_of(x);
    if !x.iter().all(|v| v.is_finite()) {
        wrong.push(format!("{r}: a sample is not finite"));
    }
    if peak > 1.0 {
        wrong.push(format!("{r}: peak {peak} over full scale"));
    }
    if peak > gain * 1.000_001 {
        wrong.push(format!("{r}: peak {peak} over its gain {gain}"));
    }
    let want = documented_frames(kind, values);
    if x.len() != want {
        wrong.push(format!("{r}: {} frames, the documented length is {want}", x.len()));
    }
    if s.duration_s() >= 4.0 {
        wrong.push(format!("{r}: {} s", s.duration_s()));
    }
    let mean = (x.iter().map(|&v| v as f64).sum::<f64>() / x.len() as f64).abs();
    let offset = if peak > 0.0 { mean / peak as f64 } else { 0.0 };
    if offset > 1e-3 {
        wrong.push(format!("{r}: offset {offset:e} of the peak"));
    }
    let tail = x[x.len().saturating_sub(96)..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if tail >= 1e-3 {
        wrong.push(format!("{r}: the last 2 ms reach {tail}"));
    }
    if x.last().copied().unwrap_or(0.0).abs() > 1e-6 {
        wrong.push(format!("{r}: the last sample is {}", x[x.len() - 1]));
    }
    // The start: a hit begins at once, with noise (thud, shatter, snap) or a 0.25 ms attack
    // (clink). It is no click as long as the step from silence to the first sample is no
    // sharper than the steps the sound is made of (measured: at most 1.06 of the largest).
    let inside = x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    if x[0].abs() > 1.1 * inside {
        wrong.push(format!("{r}: starts with a step of {}, the largest step inside it is {inside}", x[0]));
    }
    Take {
        reference: r,
        frames: x.len(),
        peak,
        offset,
        tail,
        first: if peak > 0.0 { x[0].abs() / peak } else { 0.0 },
        onset: {
            let step = x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
            if step > 0.0 { x[0].abs() / step } else { 0.0 }
        },
        rms: rms_of(x),
        audible: audible_s(x),
        gain,
    }
}

/// Every corner of a kind's parameter box (each parameter at its minimum or its maximum).
fn corners(ps: &[Param]) -> Vec<Vec<(String, f32)>> {
    (0..1usize << ps.len())
        .map(|bits| ps.iter().enumerate().map(|(i, p)| (p.name.clone(), if bits >> i & 1 == 0 { p.min } else { p.max })).collect())
        .collect()
}

/// `n` seeded points inside the box: half of them uniform, half uniform in the logarithm
/// (where the minimum is above zero), so the low ends of decay and freq are covered.
fn random_points(ps: &[Param], n: usize, rng: &mut Lcg) -> Vec<Vec<(String, f32)>> {
    (0..n)
        .map(|i| {
            ps.iter()
                .map(|p| {
                    let u = rng.unit();
                    let v = if p.name == "seed" {
                        (u * 1_000_000.0).floor()
                    } else if i % 2 == 1 && p.min > 0.0 {
                        // log-uniform, by dmath: the same bits on every platform
                        p.min * dmath::exp2(u * (p.max / p.min).log2())
                    } else {
                        p.min + u * (p.max - p.min)
                    };
                    (p.name.clone(), v.clamp(p.min, p.max))
                })
                .collect()
        })
        .collect()
}

struct Sweep {
    takes: Vec<Take>,
    wrong: Vec<String>,
    hash: u64,
}

fn sweep(kind: &str, random: usize) -> Sweep {
    let ps = params(kind);
    let mut rng = Lcg(0x5EED_0000 + kind.len() as u64 * 977 + kind.as_bytes()[1] as u64);
    let (mut takes, mut wrong, mut hash) = (Vec::new(), Vec::new(), 0xcbf2_9ce4_8422_2325u64);
    let mut points = corners(&ps);
    points.extend(random_points(&ps, random, &mut rng));
    for v in &points {
        takes.push(take(kind, v, &mut wrong, &mut hash));
    }
    Sweep { takes, wrong, hash }
}

fn summary(kind: &str, s: &Sweep) -> String {
    let loud: Vec<&Take> = s.takes.iter().filter(|t| t.gain > 0.0).collect();
    let fold = |f: &dyn Fn(&Take) -> f64, max: bool| {
        loud.iter().map(|t| f(t)).fold(if max { f64::MIN } else { f64::MAX }, |a, b| if max { a.max(b) } else { a.min(b) })
    };
    format!(
        "{kind}: {} renders ({} with gain > 0), hash {:016x}; peak/gain {:.4}..{:.4}; offset up to {:.2e}; last 2 ms up to {:.2e}; first sample up to {:.3} of the peak and {:.3} of the largest step inside the sound; rms/gain {:.4}..{:.4}; audible {:.4}..{:.3} s; frames {}..{}",
        s.takes.len(),
        loud.len(),
        s.hash,
        fold(&|t| (t.peak / t.gain) as f64, false),
        fold(&|t| (t.peak / t.gain) as f64, true),
        s.takes.iter().map(|t| t.offset).fold(0.0, f64::max),
        s.takes.iter().map(|t| t.tail as f64).fold(0.0, f64::max),
        fold(&|t| t.first as f64, true),
        fold(&|t| t.onset as f64, true),
        fold(&|t| t.rms / t.gain as f64, false),
        fold(&|t| t.rms / t.gain as f64, true),
        fold(&|t| t.audible, false),
        fold(&|t| t.audible, true),
        s.takes.iter().map(|t| t.frames).min().unwrap(),
        s.takes.iter().map(|t| t.frames).max().unwrap(),
    )
}

/// Hash of every sample of a kind's sweep (all corners, then the seeded random points). The
/// same natively and in wasm.
const GOLDEN_SWEEP_HASHES: [(&str, usize, &str); 4] = [
    ("thud", 250, "3bb5b762517cbea8"),
    ("clink", 250, "6b012a7833967f99"),
    ("shatter", 200, "e85954cab453165d"),
    ("snap", 250, "3109942eccb874bb"),
];

/// Every corner of every impact kind and a few hundred seeded random points inside: finite,
/// within ±1 and under the gain, of the documented length, without an offset, silent at the
/// end, starting no sharper than the noise it is made of, and never silent when it has a gain.
#[test]
fn golden_impact_kinds_over_their_whole_ranges() {
    let mut got = Vec::new();
    let mut wrong = Vec::new();
    for (kind, random, _) in GOLDEN_SWEEP_HASHES {
        let s = sweep(kind, random);
        eprintln!("{}", summary(kind, &s));
        // nothing that has a gain is silent: its peak is within 20 dB of the gain (measured:
        // the quietest is a thud that is all dull contact noise, at 0.21 of its gain)
        let quiet: Vec<&Take> = s.takes.iter().filter(|t| t.gain > 0.01 && t.peak < 0.1 * t.gain).collect();
        for t in quiet.iter().take(5) {
            wrong.push(format!("{}: peak {} is under a tenth of its gain", t.reference, t.peak));
        }
        // the quietest and the weakest, to look at
        let mut by_peak: Vec<&Take> = s.takes.iter().filter(|t| t.gain > 0.01).collect();
        by_peak.sort_by(|a, b| (a.peak / a.gain).total_cmp(&(b.peak / b.gain)));
        for t in by_peak.iter().take(3) {
            eprintln!("   lowest peak/gain {:.4}: {}", t.peak / t.gain, t.reference);
        }
        by_peak.sort_by(|a, b| (a.rms / a.gain as f64).total_cmp(&(b.rms / b.gain as f64)));
        for t in by_peak.iter().take(3) {
            eprintln!(
                "   lowest rms/gain {:.5} (audible {:.4} s of {:.3} s): {}",
                t.rms / t.gain as f64,
                t.audible,
                t.frames as f64 / R,
                t.reference
            );
        }
        by_peak.sort_by(|a, b| b.onset.total_cmp(&a.onset));
        for t in by_peak.iter().take(3) {
            eprintln!(
                "   sharpest start: the first sample is {:.3} of the peak, {:.3} of the largest step inside: {}",
                t.first, t.onset, t.reference
            );
        }
        wrong.extend(s.wrong.iter().take(8).cloned());
        got.push((kind, random, format!("{:016x}", s.hash)));
    }
    for (k, n, h) in &got {
        eprintln!("    (\"{k}\", {n}, \"{h}\"),");
    }
    assert!(wrong.is_empty(), "{} things wrong:\n{}", wrong.len(), wrong.join("\n"));
    let got: Vec<(&str, usize, &str)> = got.iter().map(|(k, n, h)| (*k, *n, h.as_str())).collect();
    assert_eq!(got, GOLDEN_SWEEP_HASHES);
}

/// audio.md, "Measured": the table of the kinds at their defaults.
#[test]
fn the_documented_numbers_of_the_kinds_are_the_numbers_measured() {
    let zero_crossing_hz = |x: &[f32]| x.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count() as f64 * 0.5 * R / x.len() as f64;
    // (kind, length s, audible s, peak, rms, centroid Hz, zero crossings Hz)
    let doc: [(&str, f64, f64, f64, f64, f64, f64); 5] = [
        ("thud", 0.650, 0.357, 0.541, 0.0871, 211.0, 182.0),
        ("clank", 2.410, 1.619, 0.689, 0.0882, 689.0, 533.0),
        ("clink", 0.325, 0.151, 0.549, 0.0488, 4307.0, 2720.0),
        ("shatter", 1.010, 0.630, 0.721, 0.0674, 5515.0, 2820.0),
        ("snap", 0.488, 0.275, 0.524, 0.0894, 424.0, 246.0),
    ];
    let mut wrong = Vec::new();
    for (kind, len, audible, peak, rms, cent, zc) in doc {
        let x = SynthSpec::parse(&format!("synth:{kind}")).unwrap().render().samples;
        // audio.rs counts "audible" to the last sample over 1 % (without the + 1)
        let floor = peak_of(&x) * 0.01;
        let aud = x.iter().rposition(|v| v.abs() > floor).unwrap_or(0) as f64 / R;
        let got = (x.len() as f64 / R, aud, peak_of(&x) as f64, rms_of(&x), centroid(&x), zero_crossing_hz(&x));
        eprintln!(
            "{kind}: {:.3} s, audible {:.3} s, peak {:.3}, rms {:.4}, centroid {:.0} Hz, zero crossings {:.0} Hz",
            got.0, got.1, got.2, got.3, got.4, got.5
        );
        let near = |a: f64, b: f64, tol: f64| (a - b).abs() <= tol;
        if !(near(got.0, len, 0.0006)
            && near(got.1, audible, 0.0006)
            && near(got.2, peak, 0.0006)
            && near(got.3, rms, 0.00006)
            && near(got.4, cent, 0.6)
            && near(got.5, zc, 0.6))
        {
            wrong.push(format!("{kind}: the doc says {:?}, measured {got:?}", (len, audible, peak, rms, cent, zc)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// audio.md: "a `seed` changes the take ..., never the length. At the defaults, and for the
/// recipes the game ships, its rms stays within 0.6 .. 1.6 of seed 1 ... Where a parameter
/// leaves one random thing to carry the whole sound it is wider, up to 0.85 .. 2.0". Measured
/// over 200 seeds, at the defaults and away from them: how far apart two takes of one sound
/// are in level. The two wide cases are the ones the doc names: a thud that is all contact
/// noise (0.86 .. 1.69) and a shatter of one piece (0.88 .. 2.0).
#[test]
fn a_seed_keeps_the_level_within_the_documented_band() {
    let mut wrong = Vec::new();
    // (kind, parameters, the band the doc gives it)
    const USUAL: (f64, f64) = (0.6, 1.6);
    const WIDE: (f64, f64) = (0.85, 2.0);
    let cases: [(&str, &str, (f64, f64)); 12] = [
        ("thud", "", USUAL),
        ("thud", "&noise=1", WIDE),
        ("thud", "&freq=420&decay=0.0185&drop=0.3&noise=0.45&brightness=0.6", USUAL),
        ("clink", "", USUAL),
        ("clink", "&freq=2600&decay=0.035", USUAL),
        ("clink", "&decay=0.005", USUAL),
        ("shatter", "", USUAL),
        ("shatter", "&pieces=12&dur=0.45&freq=2600&decay=0.04", USUAL),
        ("shatter", "&pieces=1", WIDE),
        ("shatter", "&pieces=3", USUAL),
        ("snap", "", USUAL),
        ("snap", "&crack=1&decay=0.01", USUAL),
    ];
    for (kind, q, (low, high)) in cases {
        let at = |seed: u32| SynthSpec::parse(&format!("synth:{kind}?seed={seed}{q}")).unwrap().render().samples;
        let first = at(1);
        let (r1, p1) = (rms_of(&first), peak_of(&first));
        let (mut rlo, mut rhi, mut plo, mut phi) = (f64::MAX, f64::MIN, f32::MAX, f32::MIN);
        let (mut lo_seed, mut hi_seed) = (0, 0);
        let mut lengths_differ = 0;
        for seed in 0..200u32 {
            let x = at(seed * 37 + 2);
            lengths_differ += usize::from(x.len() != first.len());
            let (r, p) = (rms_of(&x) / r1, peak_of(&x) / p1);
            if r < rlo {
                (rlo, lo_seed) = (r, seed * 37 + 2);
            }
            if r > rhi {
                (rhi, hi_seed) = (r, seed * 37 + 2);
            }
            (plo, phi) = (plo.min(p), phi.max(p));
        }
        eprintln!(
            "{kind}{q}: over 200 seeds rms {rlo:.3}..{rhi:.3} of seed 1 (seeds {lo_seed}, {hi_seed}), peak {plo:.3}..{phi:.3} of seed 1; loudest/quietest take {:.2} dB; lengths that differ {lengths_differ}",
            20.0 * (rhi / rlo).log10()
        );
        assert_eq!(lengths_differ, 0, "{kind}{q}: a seed changed the length");
        if !(rlo > low && rhi < high) {
            wrong.push(format!(
                "synth:{kind}?seed=N{q}: rms {rlo:.3}..{rhi:.3} of seed 1 (seeds {lo_seed} and {hi_seed}); audio.md says {low} .. {high}"
            ));
        }
        // The wide cases are wide: they are what the doc's second band is for.
        if (low, high) == WIDE && rhi < USUAL.1 {
            wrong.push(format!(
                "synth:{kind}?seed=N{q}: rms {rlo:.3}..{rhi:.3} of seed 1 is within the usual band; audio.md names it as wider"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
