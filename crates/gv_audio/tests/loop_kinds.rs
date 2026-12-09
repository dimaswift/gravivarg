//! The two sounds of things that stay on, `synth:arc` and `synth:hum`, in numbers: nobody
//! listens to them here. Natively (`cargo test -p gv_audio`) and in wasm (`cargo wtest -p
//! gv_audio`). Their golden hashes are in `audio.rs` (`synth_kinds_match_golden`); that they
//! are bounded, centred and seamless at both ends of every parameter is a unit test of
//! `synth.rs`.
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

/// The smallest and the largest of the rms levels of the 100 ms windows of `x`.
fn level_range(x: &[f32]) -> (f64, f64) {
    levels(x, 4800).iter().fold((f64::MAX, 0.0f64), |(lo, hi), &v| (lo.min(v), hi.max(v)))
}

/// The three loops are three sounds: where their power is (the spectral centroid, as the hit
/// kinds are told apart), how often they cross zero, how much of them is hiss, which partials
/// they have and whether their level stays.
#[test]
fn loop_kinds_are_told_apart_by_numbers() {
    let (motor, hum, arc) = (synth("synth:motor"), synth("synth:hum"), synth("synth:arc"));
    let c = [centroid(&motor, R), centroid(&hum, R), centroid(&arc, R)];
    let z = [zero_crossing_hz(&motor, R), zero_crossing_hz(&hum, R), zero_crossing_hz(&arc, R)];
    let hiss = [band_share(&motor, R, 2000.0, 8000.0), band_share(&hum, R, 2000.0, 8000.0), band_share(&arc, R, 2000.0, 8000.0)];
    eprintln!("motor / hum / arc: centroid {c:.0?} Hz, zero crossings {z:.0?} Hz, share of the power at 2 to 8 kHz {hiss:.4?}");
    // the centroid: a motor at 60 Hz, a hum at 114 Hz, an arc at 1.7 kHz
    assert!((50.0..70.0).contains(&c[0]) && (100.0..130.0).contains(&c[1]) && (1400.0..2000.0).contains(&c[2]), "{c:?}");
    assert!(c[1] > 1.7 * c[0] && c[2] > 12.0 * c[1], "{c:?}");
    // an arc crosses zero thousands of times a second, the two low ones as often as their fundamental says
    assert!(z[0] < 80.0 && z[1] < 80.0 && z[2] > 2000.0, "{z:?}");
    // only the arc hisses
    assert!(hiss[0] < 1e-3 && hiss[1] < 1e-6 && (0.2..0.3).contains(&hiss[2]), "{hiss:?}");

    // a hum is a fundamental and odd harmonics, a motor has the second one, an arc has all of them
    let of = |x: &[f32], hz: f64| partial(x, hz, R);
    let hum_partials: Vec<f64> = [50.0, 100.0, 150.0, 200.0, 250.0, 350.0, 450.0].iter().map(|&hz| of(&hum, hz)).collect();
    let motor_partials = [of(&motor, 30.0), of(&motor, 60.0), of(&motor, 90.0)];
    let arc_partials = [of(&arc, 100.0), of(&arc, 200.0), of(&arc, 300.0)];
    eprintln!(
        "hum at 50 100 150 200 250 350 450 Hz: {hum_partials:.4?}; motor at 30 60 90 Hz: {motor_partials:.4?}; arc at 100 200 300 Hz: {arc_partials:.4?}"
    );
    assert!((hum_partials[0] - 0.168).abs() < 2e-3, "{hum_partials:?}");
    assert!(hum_partials[1] < 1e-4 && hum_partials[3] < 1e-4, "a hum has no even harmonic: {hum_partials:?}");
    for (h, of_first) in [(2, 0.7), (4, 0.45), (5, 0.25), (6, 0.12)] {
        // the levels the synth states, at `harmonics` 0.5
        assert!((hum_partials[h] / hum_partials[0] - of_first).abs() < 0.01, "{hum_partials:?}");
    }
    assert!((motor_partials[1] / motor_partials[0] - 0.5).abs() < 0.01 && motor_partials[2] > 0.05, "{motor_partials:?}");
    // a sawtooth: the harmonic h at 1 / h
    assert!(
        (arc_partials[1] / arc_partials[0] - 0.5).abs() < 0.02 && (arc_partials[2] / arc_partials[0] - 1.0 / 3.0).abs() < 0.02,
        "{arc_partials:?}"
    );

    // a hum beats (its level over 100 ms goes up and down once in the loop), a motor does not
    let (m, h, a) = (level_range(&motor), level_range(&hum), level_range(&arc));
    eprintln!("the level over 100 ms: motor {:.4} to {:.4}, hum {:.4} to {:.4}, arc {:.4} to {:.4}", m.0, m.1, h.0, h.1, a.0, a.1);
    assert!(m.1 / m.0 < 1.01, "{m:?}");
    assert!(h.1 / h.0 > 1.2 && h.1 / h.0 < 1.5, "{h:?}");
    let hum_levels = levels(&hum, 4800);
    let turns = hum_levels.windows(2).filter(|w| w[1] > w[0]).count();
    // one swell in the 2 s: it rises for about half of the twenty windows
    assert!((7..=13).contains(&turns), "{hum_levels:?}");
}

/// The hiss follows the buzz: its level is highest at the strike and falls to about a quarter
/// before the next one. Measured as what `hiss` adds to the power at each phase of the cycle.
#[test]
fn arc_hiss_flares_with_every_strike() {
    const P: usize = 480; // one cycle at 100 Hz
    let by_phase = |x: &[f32]| -> Vec<f64> {
        assert_eq!(x.len() % P, 0);
        let mut e = vec![0.0f64; P];
        for (i, &v) in x.iter().enumerate() {
            e[i % P] += v as f64 * v as f64;
        }
        e.iter().map(|v| v / (x.len() / P) as f64).collect()
    };
    let (with, without) = (by_phase(&synth("synth:arc?hiss=1&crackle=0&gain=1")), by_phase(&synth("synth:arc?hiss=0&crackle=0&gain=1")));
    let tenth = |k: usize| {
        (with[k * 48..(k + 1) * 48].iter().zip(&without[k * 48..(k + 1) * 48]).map(|(a, b)| a - b).sum::<f64>() / 48.0).max(0.0).sqrt()
    };
    let by_tenth: Vec<f64> = (0..10).map(tenth).collect();
    eprintln!("the hiss by tenth of the cycle: {by_tenth:.4?}");
    assert!(by_tenth.windows(2).all(|w| w[1] < w[0]), "{by_tenth:?}");
    let ratio = by_tenth[0] / by_tenth[9];
    assert!((3.0..4.5).contains(&ratio), "the hiss at the strike is {ratio} times the hiss before the next one");
    // and as loud as the buzz at `hiss` 1: the two add up to 1.41 of the buzz alone
    let (both, buzz) = (rms_of(&synth("synth:arc?hiss=1&crackle=0&gain=1")), rms_of(&synth("synth:arc?hiss=0&crackle=0&gain=1")));
    eprintln!("rms of the buzz {buzz:.4}, of buzz and hiss {both:.4}");
    assert!((both / buzz - std::f64::consts::SQRT_2).abs() < 0.03, "{both} against {buzz}");
    // `hiss` is the hiss: without it there is next to nothing at 2 to 8 kHz, with it nearly half of the power
    let share = |q: &str| band_share(&synth(&format!("synth:arc?crackle=0&{q}")), R, 2000.0, 8000.0);
    let (none, default, full) = (share("hiss=0"), share("hiss=0.6"), share("hiss=1"));
    eprintln!("share of the power at 2 to 8 kHz for hiss 0 / 0.6 / 1: {none:.4} / {default:.4} / {full:.4}");
    assert!(none < 0.02 && (0.2..0.3).contains(&default) && (0.4..0.5).contains(&full), "{none} {default} {full}");
}

/// What `crackle` adds, measured on an arc without hiss as what one cycle does not share with
/// the one before (the buzz is the same in every cycle).
#[test]
fn arc_crackle_is_irregular_and_as_dense_as_asked() {
    const P: usize = 480;
    // (share of the 5 ms windows with a pop in them, lengths of the quiet runs between them)
    let pops = |crackle: &str| -> (f64, Vec<f64>, f32) {
        let x = synth(&format!("synth:arc?hiss=0&crackle={crackle}&gain=1"));
        let n = x.len();
        let rest: Vec<f32> = (0..n).map(|i| x[i] - x[(i + n - P) % n]).collect();
        let busy: Vec<bool> = rest.chunks_exact(240).map(|w| peak_of(w) > 0.03).collect();
        let mut runs = Vec::new();
        let mut run = 0;
        for &b in &busy {
            if !b {
                run += 1;
            } else if run > 0 {
                runs.push(run as f64);
                run = 0;
            }
        }
        (busy.iter().filter(|b| **b).count() as f64 / busy.len() as f64, runs, peak_of(&rest))
    };
    // none: every cycle is the one before, to the last bit
    let (share, _, rest) = pops("0");
    assert_eq!((share, rest), (0.0, 0.0));
    let mut shares = Vec::new();
    for crackle in ["0.1", "0.4", "1"] {
        let (share, runs, rest) = pops(crackle);
        let mean = runs.iter().sum::<f64>() / runs.len() as f64;
        let cv = (runs.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / runs.len() as f64).sqrt() / mean;
        eprintln!(
            "crackle {crackle}: a pop in {share:.3} of the 5 ms windows, {} gaps of {mean:.1} windows on average, spread / mean {cv:.2}, largest pop {rest:.3}",
            runs.len()
        );
        // gaps of one length would have a spread of 0; gaps at random have one near their mean
        assert!(cv > 0.8, "crackle {crackle} is regular: {cv}");
        assert!(rest > 0.2 && runs.len() >= 20, "crackle {crackle}: {rest} {}", runs.len());
        shares.push(share);
    }
    assert!(shares[0] < 0.12 && (0.2..0.4).contains(&shares[1]) && (0.45..0.7).contains(&shares[2]), "{shares:?}");
}

/// The numbers docs/systems/audio.md states for the two kinds at their defaults.
#[test]
fn loop_kinds_measure_what_the_doc_says() {
    for (kind, seconds, peak, rms, centre, crossings) in
        [("arc", 3.0, 0.427, 0.098, 1678.0, 2377.0), ("hum", 2.0, 0.323, 0.161, 114.0, 53.0)]
    {
        let x = synth(&format!("synth:{kind}"));
        let got = (x.len() as f64 / R, peak_of(&x) as f64, rms_of(&x), centroid(&x, R), zero_crossing_hz(&x, R));
        eprintln!("{kind}: {:.3} s, peak {:.3}, rms {:.4}, centroid {:.0} Hz, zero crossings {:.0} Hz", got.0, got.1, got.2, got.3, got.4);
        assert_eq!(got.0, seconds);
        assert!((got.1 - peak).abs() < 2e-3 && (got.2 - rms).abs() < 1e-3, "{kind}: {got:?}");
        assert!((got.3 / centre - 1.0).abs() < 0.01 && (got.4 / crossings - 1.0).abs() < 0.02, "{kind}: {got:?}");
        let mean = x.iter().map(|&v| v as f64).sum::<f64>() / x.len() as f64;
        assert!(mean.abs() < 1e-6 * got.1, "{kind}: mean {mean}");
    }
    // `freq` is what its name says: the buzz and the fundamental are where it puts them
    for (reference, hz) in [
        ("synth:arc?freq=60&hiss=0&crackle=0", 60.0),
        ("synth:arc?freq=240&hiss=0&crackle=0", 240.0),
        ("synth:hum?freq=60&harmonics=0", 60.0),
        ("synth:hum?freq=333&harmonics=0", 333.0),
    ] {
        let x = synth(reference);
        let z = zero_crossing_hz(&x, R);
        assert!((z / hz - 1.0).abs() < 0.02, "{reference}: {z} Hz");
    }
    // `harmonics` moves a hum from a pure tone to a buzz
    let c = |h: &str| centroid(&synth(&format!("synth:hum?harmonics={h}")), R);
    let (pure, default, harsh) = (c("0"), c("0.5"), c("1"));
    eprintln!("hum: centroid {pure:.0} / {default:.0} / {harsh:.0} Hz for harmonics 0 / 0.5 / 1");
    assert!((pure - 50.0).abs() < 1.0 && default > 2.0 * pure && harsh > 1.3 * default, "{pure} {default} {harsh}");
}

#[test]
fn loop_kinds_play_through_the_api_and_come_round_without_a_step() {
    let mut app = app();
    let synths = call(&mut app, "audio.synths", json!({}));
    for kind in ["arc", "hum"] {
        let k = synths.as_array().unwrap().iter().find(|k| k["kind"] == kind).unwrap_or_else(|| panic!("audio.synths has no {kind}"));
        assert!(k["doc"].as_str().unwrap().contains("loop"), "{k}");
        for p in k["params"].as_array().unwrap() {
            let (lo, hi, d) = (p["min"].as_f64().unwrap(), p["max"].as_f64().unwrap(), p["default"].as_f64().unwrap());
            assert!(lo < hi && (lo..=hi).contains(&d) && p["doc"].as_str().unwrap().len() > 10, "{kind}: {p}");
        }
        for name in ["freq", "gain", "seed"] {
            assert!(k["params"].as_array().unwrap().iter().any(|p| p["name"] == name), "{kind} has no {name}");
        }
    }
    let range = |kind: &str, name: &str| {
        let k = synths.as_array().unwrap().iter().find(|k| k["kind"] == kind).unwrap();
        let p = k["params"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap();
        (p["default"].as_f64().unwrap(), p["min"].as_f64().unwrap(), p["max"].as_f64().unwrap())
    };
    assert_eq!(
        (range("arc", "freq"), range("arc", "hiss"), range("arc", "crackle")),
        ((100.0, 40.0, 400.0), (0.6000000238418579, 0.0, 1.0), (0.4000000059604645, 0.0, 1.0))
    );
    assert_eq!((range("hum", "freq"), range("hum", "harmonics")), ((50.0, 20.0, 400.0), (0.5, 0.0, 1.0)));

    // rendered once, cached under the canonical key, and it loops without being told to
    for (kind, key, seconds) in [
        ("arc", "synth:arc?crackle=0.4&freq=100&gain=0.7&hiss=0.6&seed=1", 3.0),
        ("hum", "synth:hum?freq=50&gain=0.5&harmonics=0.5&seed=1", 2.0),
    ] {
        let r = call(&mut app, "audio.play", json!({"sound": format!("synth:{kind}")}));
        assert_eq!(
            (r["sound"].as_str(), r["state"].as_str(), r["loop"].as_bool(), r["duration_s"].as_f64()),
            (Some(key), Some("playing"), Some(true), Some(seconds)),
            "{r}"
        );
        // it goes on across its seam: the step there is no larger than 1.5 times the largest
        // inside the sound, and the level of the 20 ms after it is the level of the 20 ms before
        // it as nearly as anywhere inside (the 16-bit WAV adds a step of its own to each)
        let whole = synth(&format!("synth:{kind}"));
        let n = whole.len();
        let (inside, (_, inside_jump)) = (max_step(&whole), level_jumps(&whole));
        let (left, right, out) = render(&mut app, seconds + 0.5);
        assert_eq!((out["voices_before"].as_u64(), out["voices_after"].as_u64()), (Some(1), Some(1)), "{out}");
        assert_eq!(left, right, "centred");
        let across = (left[n] - left[n - 1]).abs();
        let jump = (rms_of(&left[n..n + 960]) - rms_of(&left[n - 960..n])).abs();
        eprintln!(
            "{kind}: the step across the seam {across:.4} (largest inside {inside:.4}), the level moves by {jump:.5} across it (at most {inside_jump:.5} inside)"
        );
        assert!(across <= 1.5 * inside + 2.0 / 32768.0, "{kind}: {across} against {inside}");
        assert!(jump <= inside_jump + 1.0 / 32768.0, "{kind}: {jump} against {inside_jump}");
        // the second time round it is the same sound
        let (again, _, _) = render(&mut app, seconds);
        let tail = &left[n..];
        let off = tail.iter().zip(&again[n - tail.len()..]).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(off <= 1.0 / 32768.0, "{kind}: the loop differs by {off} the second time round");
        // told not to loop, the same bank entry is played once
        let once = call(
            &mut app,
            "audio.play",
            json!({"sound": format!("synth:{kind}?seed=1&freq={}", if kind == "arc" { 100 } else { 50 }), "loop": false}),
        );
        assert_eq!((once["sound"].as_str(), once["loop"].as_bool()), (Some(key), Some(false)), "{once}");
        let out = call(&mut app, "audio.render_offline", json!({"seconds": seconds + 0.1}));
        assert_eq!((out["voices_before"].as_u64(), out["voices_after"].as_u64()), (Some(2), Some(1)), "{out}");
        call(&mut app, "audio.stop", json!({"all": true, "fade": 0.0}));
        call(&mut app, "audio.render_offline", json!({"seconds": 0.01}));
    }
    assert_eq!(app.call("audio.status", json!({})).unwrap()["sounds"]["ready"], 2, "one bank entry per kind");
    // a parameter outside its range, or one the kind does not have, is refused with the range
    for (bad, says) in [
        ("synth:arc?freq=20", "freq"),
        ("synth:arc?hiss=2", "hiss"),
        ("synth:arc?crackle=-1", "crackle"),
        ("synth:arc?harmonics=1", "crackle ("),
        ("synth:hum?freq=500", "freq"),
        ("synth:hum?harmonics=1.5", "harmonics"),
        ("synth:hum?hiss=1", "harmonics ("),
        ("synth:hum?seed=-1", "seed"),
    ] {
        let e = app.call("audio.play", json!({"sound": bad})).unwrap_err();
        assert!(e.data["hint"].as_str().unwrap().contains(says), "{bad}: {e}");
    }
}
