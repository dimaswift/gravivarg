//! What the tests of the loop kinds and of held loops measure a sound with, since nobody can
//! listen: levels, steps, zero crossings and a spectrum. Only `dmath` and IEEE arithmetic, so
//! the numbers are the same natively and in wasm.
#![allow(dead_code)]
use gv_audio::dmath;
use gv_core::{App, Value, json};

/// Calls `m`; a failure is the test's.
pub fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

/// Renders `seconds` in stereo through `audio.render_offline`: the left and the right channel
/// (as the 16-bit WAV has them: steps of 1 / 32768) and the reply.
pub fn render(app: &mut App, seconds: f64) -> (Vec<f32>, Vec<f32>, Value) {
    let r = call(app, "audio.render_offline", json!({"seconds": seconds, "wav": true}));
    use base64::Engine as _;
    let wav = base64::engine::general_purpose::STANDARD.decode(r["wav_base64"].as_str().unwrap()).unwrap();
    let d = gv_audio::sound::decode(&wav).unwrap();
    assert_eq!(d.channels, 2);
    let side = |c: usize| d.samples.iter().skip(c).step_by(2).copied().collect::<Vec<f32>>();
    (side(0), side(1), r)
}

/// The level of the partial at `hz` in `x`: the amplitude a sine of that frequency would have.
/// Exact when a whole number of its cycles fills `x`.
pub fn partial(x: &[f32], hz: f64, rate: f64) -> f64 {
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, &v) in x.iter().enumerate() {
        let turns = hz * i as f64 / rate;
        let t = (turns - turns.floor()) as f32;
        re += v as f64 * dmath::cos_turns(t) as f64;
        im += v as f64 * dmath::sin_turns(t) as f64;
    }
    2.0 * (re * re + im * im).sqrt() / x.len().max(1) as f64
}

/// The rms of every window of `len` samples of `x` that follows the one before.
pub fn levels(x: &[f32], len: usize) -> Vec<f64> {
    x.chunks_exact(len).map(rms_of).collect()
}

/// Max |sample|.
pub fn peak_of(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// Root mean square.
pub fn rms_of(x: &[f32]) -> f64 {
    (x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

/// The largest step between two samples that follow each other.
pub fn max_step(x: &[f32]) -> f32 {
    x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
}

/// Sign changes per second, halved: the frequency a pure tone would have.
pub fn zero_crossing_hz(x: &[f32], rate: f64) -> f64 {
    let crossings = x.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
    crossings as f64 * 0.5 * rate / x.len().max(1) as f64
}

/// The frequency of a tone: from its first upward zero crossing to its last.
pub fn tone_hz(x: &[f32], rate: f64) -> f64 {
    let ups: Vec<usize> = (1..x.len()).filter(|&i| x[i - 1] < 0.0 && x[i] >= 0.0).collect();
    if ups.len() < 2 {
        return 0.0;
    }
    (ups.len() - 1) as f64 * rate / (ups[ups.len() - 1] - ups[0]) as f64
}

/// Power spectrum of `x` (bins 0..=n/2 of a radix-2 FFT of the zero-padded signal) and the
/// width of a bin in Hz at `rate`. The twiddles come from `dmath`.
pub fn power_spectrum(x: &[f32], rate: f64) -> (Vec<f64>, f64) {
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
    ((0..=n / 2).map(|k| re[k] * re[k] + im[k] * im[k]).collect(), rate / n as f64)
}

/// Spectral centroid in Hz: the mean frequency weighted by power (as the impact kinds are
/// measured in `audio.rs` and `impact_kinds.rs`).
pub fn centroid(x: &[f32], rate: f64) -> f64 {
    let (p, hz) = power_spectrum(x, rate);
    let total: f64 = p.iter().sum::<f64>().max(1e-30);
    p.iter().enumerate().map(|(k, v)| k as f64 * hz * v).sum::<f64>() / total
}

/// The share of the power of `x` between `lo` and `hi` Hz.
pub fn band_share(x: &[f32], rate: f64, lo: f64, hi: f64) -> f64 {
    let (p, hz) = power_spectrum(x, rate);
    let total: f64 = p.iter().sum::<f64>().max(1e-30);
    p.iter().enumerate().filter(|(k, _)| (lo..hi).contains(&(*k as f64 * hz))).map(|(_, v)| v).sum::<f64>() / total
}

/// How far the level of 20 ms windows moves from one window to the next: across the seam of
/// the loop `x` (its last 20 ms against its first), and the most anywhere inside it (looked at
/// every 2 ms).
pub fn level_jumps(x: &[f32]) -> (f64, f64) {
    const W: usize = 960;
    let n = x.len();
    let seam = (rms_of(&x[..W]) - rms_of(&x[n - W..])).abs();
    let inside = (0..=n - 2 * W).step_by(96).map(|s| (rms_of(&x[s + W..s + 2 * W]) - rms_of(&x[s..s + W])).abs()).fold(0.0, f64::max);
    (seam, inside)
}

/// FNV-1a 64 over the f32 bits, continued from `h` (the hash `audio.render_offline` uses).
pub fn pcm_fnv(mut h: u64, samples: &[f32]) -> u64 {
    for x in samples {
        for b in x.to_bits().to_le_bytes() {
            h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}
pub const FNV_START: u64 = 0xcbf2_9ce4_8422_2325;
