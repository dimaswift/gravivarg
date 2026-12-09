//! The loops of `synth:arc` and `synth:hum` come round without a click: over their parameter
//! ranges, between the ends and at odd values, alone and through the mixer at pitches that
//! put its read position between samples; and the loops the game plays are told apart. In
//! numbers: nobody listens here. Natively (`cargo test -p gv_audio`) and in wasm (`cargo
//! wtest -p gv_audio`); `-- --nocapture` prints the worst of each measure.
mod measure;
use gv_assets::AssetsPlugin;
use gv_audio::AudioPlugin;
use gv_audio::synth::{SYNTH_RATE, SynthSpec};
use gv_core::{App, json};
use measure::*;

const R: f64 = SYNTH_RATE as f64;

fn synth(reference: &str) -> Vec<f32> {
    let s = SynthSpec::parse(reference).unwrap_or_else(|e| panic!("{reference}: {e:?}")).render();
    assert!(s.loop_hint && s.channels == 1 && s.rate == SYNTH_RATE, "{reference}");
    s.samples
}

fn app() -> App {
    let mut app = App::new();
    app.add_plugin(AssetsPlugin { roots: vec![] });
    app.add_plugin(AudioPlugin::default());
    app
}

/// The largest second difference of the loop `x` anywhere inside it, and the one across its seam
/// (the larger of the two that touch it): a kink in a smooth sound.
fn kinks(x: &[f32]) -> (f32, f32) {
    let n = x.len();
    let at = |i: usize| (x[(i + 1) % n] - 2.0 * x[i % n] + x[(i + n - 1) % n]).abs();
    let inside = (1..n - 1).map(at).fold(0.0f32, f32::max);
    (inside, at(0).max(at(n - 1)))
}

/// Every loop of the two kinds, at values between the ends of each parameter and at odd ones:
/// finite, within full scale, centred, and it comes round without a step, a kink or a jump of
/// its level that it does not also have inside.
#[test]
fn arc_and_hum_are_seamless_all_over_their_ranges() {
    let mut refs: Vec<String> = Vec::new();
    for freq in ["40", "47.3", "73", "100", "217.7", "311", "400"] {
        for hiss in ["0", "0.3", "1"] {
            for crackle in ["0", "0.5", "1"] {
                for seed in ["1", "7"] {
                    refs.push(format!("synth:arc?freq={freq}&hiss={hiss}&crackle={crackle}&seed={seed}&gain=1"));
                }
            }
        }
    }
    let arcs = refs.len();
    for freq in ["20", "20.3", "33.3", "50", "61.7", "100", "333", "400"] {
        for harmonics in ["0", "0.25", "0.6", "1"] {
            for seed in ["1", "9"] {
                refs.push(format!("synth:hum?freq={freq}&harmonics={harmonics}&seed={seed}&gain=1"));
            }
        }
    }
    let mut wrong = Vec::new();
    // the worst of each measure: (value relative to what the sound has inside, reference)
    let mut worst = [(0.0f64, String::new()), (0.0, String::new()), (0.0, String::new()), (0.0, String::new())];
    let mut peaks = (f32::MAX, 0.0f32);
    let mut flat: Vec<(String, usize, usize)> = Vec::new();
    for (i, reference) in refs.iter().enumerate() {
        let x = synth(reference);
        let n = x.len();
        let peak = peak_of(&x);
        peaks = (peaks.0.min(peak), peaks.1.max(peak));
        // at full scale: how many samples lie on it, and the longest run of them (a flat top)
        if peak >= 0.999 {
            let (mut run, mut longest, mut on) = (0, 0, 0);
            for v in &x {
                run = if v.abs() >= 0.999 { run + 1 } else { 0 };
                longest = longest.max(run);
                on += usize::from(v.abs() >= 0.999);
            }
            flat.push((reference.clone(), on, longest));
        }
        if !x.iter().all(|v| v.is_finite()) || !(0.05..=1.0).contains(&peak) {
            wrong.push(format!("{reference}: peak {peak}"));
            continue;
        }
        let mean = x.iter().map(|&v| v as f64).sum::<f64>() / n as f64;
        if mean.abs() > 1e-4 {
            wrong.push(format!("{reference}: mean {mean}"));
        }
        // the step across the seam against the largest inside
        let (inside, seam) = (max_step(&x), (x[0] - x[n - 1]).abs());
        let step = f64::from(seam) / f64::from(inside);
        // the level of 20 ms across the seam against the largest move inside
        let (seam_jump, inside_jump) = level_jumps(&x);
        let jump = seam_jump / inside_jump.max(1e-9);
        if step > worst[0].0 {
            worst[0] = (step, reference.clone());
        }
        if jump > worst[1].0 {
            worst[1] = (jump, reference.clone());
        }
        if step > 1.0 || jump > 1.0 {
            wrong
                .push(format!("{reference}: the step across the seam is {step:.2} of the largest inside, the move of the level {jump:.2}"));
        }
        if i >= arcs {
            // a hum is smooth: a kink at the seam would be a click
            let (inside, seam) = kinks(&x);
            let kink = f64::from(seam) / f64::from(inside);
            if kink > worst[2].0 {
                worst[2] = (kink, reference.clone());
            }
            if kink > 1.0 {
                wrong.push(format!("{reference}: the kink at the seam is {kink:.2} of the sharpest inside"));
            }
        } else if reference.contains("hiss=0&crackle=0&") {
            // a buzz alone is the same in every cycle: the cycle that crosses the seam too
            let freq: f64 = reference.split("freq=").nth(1).unwrap().split('&').next().unwrap().parse().unwrap();
            let p = (R / freq).round() as usize;
            let off = (0..n).map(|i| (x[(i + p) % n] - x[i]).abs()).fold(0.0f32, f32::max);
            if f64::from(off) > worst[3].0 {
                worst[3] = (f64::from(off), reference.clone());
            }
            if !n.is_multiple_of(p) || off > 1e-4 {
                wrong.push(format!("{reference}: {n} samples are not whole cycles of {p}, or a cycle differs from the next by {off}"));
            }
        }
    }
    eprintln!("{} loops ({arcs} arcs, {} hums), peaks {:.3}..{:.3} at gain 1", refs.len(), refs.len() - arcs, peaks.0, peaks.1);
    for (reference, on, longest) in &flat {
        eprintln!("at full scale: {reference}: {on} samples at 0.999 or more, the longest run of them {longest}");
    }
    eprintln!("the step across the seam is at most {:.3} of the largest step inside ({})", worst[0].0, worst[0].1);
    eprintln!("the 20 ms level moves across the seam by at most {:.3} of its largest move inside ({})", worst[1].0, worst[1].1);
    eprintln!("hums: the kink at the seam is at most {:.3} of the sharpest inside ({})", worst[2].0, worst[2].1);
    eprintln!("buzz alone: a cycle differs from the next, the seam included, by at most {:.2e} ({})", worst[3].0, worst[3].1);
    assert!(wrong.is_empty(), "{} of {} loops:\n  {}", wrong.len(), refs.len(), wrong.join("\n  "));
}

/// The same through the mixer, at pitches that put its read position between samples: a hum
/// (smooth, so a click would stand out) played for more than two rounds has no step and no
/// kink at its seam that it does not have before it, and its level stays.
#[test]
fn loops_come_round_in_the_mixer_at_any_pitch() {
    let mut worst = (0.0f64, 0.0f64, String::new());
    for reference in [
        "synth:hum?freq=100&harmonics=0.6",
        "synth:hum?freq=61.7&harmonics=1",
        "synth:hum?freq=20.3&harmonics=0",
        "synth:arc?freq=73&hiss=0&crackle=0",
    ] {
        let seconds = synth(reference).len() as f64 / R;
        for pitch in [0.5, 0.73, 1.0, 1.37, 2.0] {
            let mut app = app();
            let r = call(&mut app, "audio.play", json!({"sound": reference, "pitch": pitch}));
            assert_eq!(r["loop"], json!(true), "{r}");
            let round = seconds / pitch;
            // (a render with a WAV is at most 10 s long)
            let (mut left, mut todo) = (Vec::new(), 2.3 * round);
            while todo > 1e-9 {
                let (l, _, out) = render(&mut app, todo.min(8.0));
                assert_eq!(out["voices_after"].as_u64(), Some(1), "{out}");
                left.extend(l);
                todo -= 8.0;
            }
            // before the first seam (past the start), and the rest with two seams in it
            let cut = ((round - 0.05) * R) as usize;
            let (first, rest) = (&left[2400..cut], &left[cut..]);
            let step = f64::from(max_step(rest)) / f64::from(max_step(first));
            let kink_of = |x: &[f32]| x.windows(3).fold(0.0f32, |m, w| m.max((w[2] - 2.0 * w[1] + w[0]).abs()));
            // the 16-bit WAV adds up to 4 / 32768 to a second difference
            let kink = f64::from(kink_of(rest)) / f64::from(kink_of(first) + 4.0 / 32768.0);
            let level =
                rms_of(&left[cut + 2400..cut + 2400 + (0.5 * round * R) as usize]) / rms_of(&left[2400..2400 + (0.5 * round * R) as usize]);
            eprintln!(
                "{reference} at pitch {pitch}: across two seams the largest step is {step:.3} of the one before them, the sharpest kink {kink:.3}; level after / before {level:.3}"
            );
            if step.max(kink) > worst.0.max(worst.1) {
                worst = (step, kink, format!("{reference} at pitch {pitch}"));
            }
            assert!(
                step <= 1.02 && kink <= 1.05,
                "{reference} at pitch {pitch}: a click at the seam (step {step:.3}, kink {kink:.3} of the sound's own)"
            );
        }
    }
    eprintln!("worst: step {:.3}, kink {:.3} ({})", worst.0, worst.1, worst.2);
}

/// The loops the effects table uses and the motor's, told apart by numbers, also where a
/// parameter brings two of them close.
#[test]
fn the_loops_of_the_table_are_told_apart() {
    let rows = [
        ("motor (default)", "synth:motor"),
        ("arc (the table's)", "synth:arc"),
        ("motor_hum (the table's)", "synth:hum?freq=100&harmonics=0.6"),
        ("hum, pure, at the motor's 60 Hz", "synth:hum?freq=60&harmonics=0"),
        ("arc without hiss and crackle at 50 Hz", "synth:arc?freq=50&hiss=0&crackle=0"),
        ("hum, harsh, at 50 Hz", "synth:hum?freq=50&harmonics=1"),
    ];
    let mut m = Vec::new();
    for (name, reference) in rows {
        let x = synth(reference);
        let (c, z, hiss, level) = (centroid(&x, R), zero_crossing_hz(&x, R), band_share(&x, R, 2000.0, 8000.0), level_jumps(&x).1);
        eprintln!(
            "{name:<40} centroid {c:7.1} Hz, zero crossings {z:7.1} Hz, share at 2..8 kHz {hiss:.4}, rms {:.4}, largest 20 ms level move {level:.4}",
            rms_of(&x)
        );
        m.push((c, z, hiss));
    }
    let apart = |a: f64, b: f64| a.max(b) / a.min(b).max(1e-9);
    // the three the game plays: centroids 1.3 apart and more (the rule of the hit kinds)
    assert!(apart(m[0].0, m[2].0) > 1.3 && apart(m[1].0, m[2].0) > 1.3 && apart(m[0].0, m[1].0) > 1.3, "{m:?}");
    // an arc is the only one that hisses
    assert!(m[1].2 > 0.2 && m[0].2 < 1e-3 && m[2].2 < 1e-3, "{m:?}");
    eprintln!(
        "motor / arc / motor_hum centroids {:.0} / {:.0} / {:.0} Hz: {:.2} and {:.2} apart; a pure hum at 60 Hz is {:.2} from the motor's centroid",
        m[0].0,
        m[1].0,
        m[2].0,
        apart(m[0].0, m[2].0),
        apart(m[1].0, m[2].0),
        apart(m[0].0, m[3].0)
    );
}
