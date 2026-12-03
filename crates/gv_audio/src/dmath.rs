//! Deterministic float math for synthesis and mixing.
//!
//! `f32::sin/exp/tanh` call the platform libm, whose last bits differ between macOS and
//! emscripten (the web-platform spike measured mixer checksums differing in the 7th digit).
//! Everything here uses only `+ - * /`, `floor` and bit manipulation, which IEEE-754 defines
//! exactly, so offline renders hash identically natively and in wasm.

/// sin(2π·t) for `t` in turns (any finite value). Max abs error ≈ 4e-6 (−108 dB).
#[inline]
pub fn sin_turns(t: f32) -> f32 {
    let mut x = t - t.floor(); // [0, 1)
    // fold to [-0.25, 0.25] using sin(π - a) = sin(a) symmetry
    if x > 0.75 {
        x -= 1.0;
    } else if x > 0.25 {
        x = 0.5 - x;
    }
    let z = x * std::f32::consts::TAU; // [-π/2, π/2]
    let z2 = z * z;
    // Taylor to z^11 (Horner)
    z * (1.0 + z2 * (-1.0 / 6.0 + z2 * (1.0 / 120.0 + z2 * (-1.0 / 5040.0 + z2 * (1.0 / 362_880.0 + z2 * (-1.0 / 39_916_800.0))))))
}

/// cos(2π·t) for `t` in turns.
#[inline]
pub fn cos_turns(t: f32) -> f32 {
    sin_turns(t + 0.25)
}

/// 2^x, relative error ≈ 2e-7 for |x| < 126; saturates to 0 / f32::MAX outside.
pub fn exp2(x: f32) -> f32 {
    if x.is_nan() {
        return f32::NAN;
    }
    if x < -126.0 {
        return 0.0;
    }
    if x > 127.0 {
        return f32::MAX;
    }
    let k = x.floor();
    let f = x - k; // [0, 1)
    // 2^f = e^(f ln2), degree-7 Taylor on [0, ln2) (error < 1e-7)
    let y = f * std::f32::consts::LN_2;
    let p = 1.0 + y * (1.0 + y * (0.5 + y * (1.0 / 6.0 + y * (1.0 / 24.0 + y * (1.0 / 120.0 + y * (1.0 / 720.0 + y * (1.0 / 5040.0)))))));
    let bits = ((k as i32 + 127) as u32) << 23;
    p * f32::from_bits(bits)
}

/// e^x (deterministic).
pub fn exp(x: f32) -> f32 {
    exp2(x * std::f32::consts::LOG2_E)
}

/// Smooth saturation ≈ tanh(x): rational approximation, exact 0 at 0, ±1 beyond |x| ≥ 3.
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    if x >= 3.0 {
        1.0
    } else if x <= -3.0 {
        -1.0
    } else {
        let x2 = x * x;
        // clamp: near ±3 the rational rounds to 1 ulp above 1
        (x * (27.0 + x2) / (27.0 + 9.0 * x2)).clamp(-1.0, 1.0)
    }
}

/// Output limiter curve: identity up to |x| = 0.75, then a smooth knee into ±1 (continuous
/// value and slope at the knee). Quiet mixes pass through bit-exact.
#[inline]
pub fn soft_limit(x: f32) -> f32 {
    const T: f32 = 0.75;
    let a = x.abs();
    if a <= T {
        x
    } else {
        let y = T + (1.0 - T) * soft_clip((a - T) / (1.0 - T));
        if x < 0.0 { -y } else { y }
    }
}

/// xorshift32 noise in [-1, 1). `state` must be non-zero.
#[inline]
pub fn noise(state: &mut u32) -> f32 {
    let mut s = *state;
    s ^= s << 13;
    s ^= s >> 17;
    s ^= s << 5;
    *state = s;
    // 24 high bits → exact float in [0,1)
    (s >> 8) as f32 * (2.0 / 16_777_216.0) - 1.0
}

/// One-pole smoothing coefficient for a time constant `tau` seconds at `rate` Hz.
pub fn smoothing_coeff(tau: f32, rate: f32) -> f32 {
    if tau <= 0.0 || rate <= 0.0 { 1.0 } else { 1.0 - exp(-1.0 / (tau * rate)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sin_close_to_libm() {
        let mut worst = 0.0f32;
        for i in -2000..2000 {
            let t = i as f32 / 997.0;
            let e = (sin_turns(t) - (t * std::f32::consts::TAU).sin()).abs();
            worst = worst.max(e);
        }
        assert!(worst < 2e-5, "worst sin error {worst}");
        assert_eq!(sin_turns(0.0), 0.0);
        assert!((cos_turns(0.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn exp_close_to_libm() {
        for i in -400..400 {
            let x = i as f32 / 37.0;
            let a = exp(x);
            let b = x.exp();
            assert!(((a - b) / b).abs() < 2e-6, "exp({x}) = {a} vs {b}");
        }
        assert_eq!(exp2(-200.0), 0.0);
        assert_eq!(exp2(3.0), 8.0);
    }

    #[test]
    fn soft_clip_is_monotonic_and_bounded() {
        let mut prev = -2.0;
        for i in -500..=500 {
            let y = soft_clip(i as f32 / 100.0);
            assert!(y >= prev && (-1.0..=1.0).contains(&y));
            prev = y;
        }
        assert!((soft_clip(0.1) - 0.1f32.tanh()).abs() < 1e-4);
        let mut prev = -2.0;
        for i in -1000..=1000 {
            let x = i as f32 / 100.0;
            let y = soft_limit(x);
            assert!(y >= prev && (-1.0..=1.0).contains(&y), "soft_limit({x}) = {y}");
            prev = y;
        }
        assert_eq!(soft_limit(0.5), 0.5);
        assert_eq!(soft_limit(-0.75), -0.75);
        assert!((soft_limit(0.7501) - 0.7501).abs() < 1e-4);
    }

    #[test]
    fn noise_is_deterministic_and_bounded() {
        let mut s = 1;
        let v: Vec<f32> = (0..1000).map(|_| noise(&mut s)).collect();
        assert!(v.iter().all(|x| (-1.0..1.0).contains(x)));
        let mut s2 = 1;
        assert_eq!(v[999], (0..1000).map(|_| noise(&mut s2)).last().unwrap());
    }
}
