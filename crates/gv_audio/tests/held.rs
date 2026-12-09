//! Held loops (`gv_audio::hold`, docs/systems/audio.md "Held loops"): what a game system holds
//! frame by frame is what sounds. Nobody listens here: every claim is a level, a step, a
//! frequency or a counter measured on `audio.render_offline` and `audio.status`. Natively
//! (`cargo test -p gv_audio`) and in wasm (`cargo wtest -p gv_audio`).
mod measure;
use gv_assets::{Assets, AssetsPlugin};
use gv_audio::sound::SoundData;
use gv_audio::{AudioPlugin, Bus, HOLD_FADE_IN, HOLD_FADE_OUT, Hold, Listener, MAX_HELD_VOICES, hold};
use gv_core::{App, Entity, Stage, Transform2D, Value, json};
use measure::*;
use std::collections::BTreeMap;

const RATE: f64 = 48_000.0;
/// Frames of sound in one frame of a game at 60 Hz.
const SPF: usize = 800;
/// A step the 16-bit WAV of a render may add to a step of the sound.
const BIT: f32 = 1.0 / 32768.0;

fn app() -> App {
    let mut app = App::new();
    app.add_plugin(AssetsPlugin { roots: vec![] });
    app.add_plugin(AudioPlugin::default());
    app
}

/// An app with one `audio.Listener` (range 30, inner 3, pan_width 10) at `at`.
fn ears_app(at: [f32; 2]) -> (App, Entity) {
    let mut app = app();
    let l = app.world.spawn_named("ears");
    app.world.insert(l, Listener::default());
    app.world.insert(l, Transform2D { pos: at, rot: 0.0 });
    (app, l)
}

/// A pure tone of `hz` at half level under `key`: one second, so that it loops without a seam.
fn tone(app: &mut App, key: &str, hz: usize) {
    let samples = (0..48_000).map(|i| gv_audio::dmath::sin_turns(((i * hz) % 48_000) as f32 / 48_000.0) * 0.5).collect();
    gv_audio::insert_sound(app, key, SoundData::new(1, 48_000, samples).unwrap()).unwrap();
}

/// The rms of a pure tone at half level.
const TONE_RMS: f64 = 0.5 * std::f64::consts::FRAC_1_SQRT_2;

/// The largest step a pure tone of `hz` at the level `peak` makes from one sample to the next.
fn tone_step(hz: f64, peak: f64) -> f32 {
    (peak * 2.0 * (std::f64::consts::PI * hz / RATE).sin()) as f32
}

/// What was rendered, frame after frame.
#[derive(Default)]
struct Tape {
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Tape {
    /// One frame of the game: `audio.update` makes what was held since the last one sound,
    /// then 1/60 s is rendered.
    fn frame(&mut self, app: &mut App) {
        app.run_stage(Stage::Frame);
        let (l, r, _) = render(app, 1.0 / 60.0);
        assert_eq!(l.len(), SPF);
        self.left.extend(l);
        self.right.extend(r);
    }
    /// The samples of the frames `from..to`, left and right.
    fn frames(&self, from: usize, to: usize) -> (&[f32], &[f32]) {
        (&self.left[from * SPF..to * SPF], &self.right[from * SPF..to * SPF])
    }
}

fn status(app: &mut App) -> Value {
    call(app, "audio.status", json!({}))
}

/// The counters of held loops: started, faded, lost (voices), heard, inaudible, capped,
/// dropped (keys, frame by frame).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
struct Counts {
    started: u64,
    faded: u64,
    lost: u64,
    heard: u64,
    inaudible: u64,
    capped: u64,
    dropped: u64,
}

fn counts(app: &mut App) -> Counts {
    let s = status(app);
    let n = |k: &str| s["stats"][k].as_u64().unwrap_or_else(|| panic!("no stats.{k} in {s}"));
    Counts {
        started: n("held_started"),
        faded: n("held_faded"),
        lost: n("held_lost"),
        heard: n("held_heard"),
        inaudible: n("held_inaudible"),
        capped: n("held_capped"),
        dropped: n("held_dropped"),
    }
}

/// (keys held in the last frame, voices that sound for them, voices fading out)
fn held_now(app: &mut App) -> (u64, u64, u64) {
    let s = status(app);
    assert_eq!(s["held"]["max_voices"], MAX_HELD_VOICES, "{s}");
    (s["held"]["keys"].as_u64().unwrap(), s["held"]["voices"].as_u64().unwrap(), s["held"]["fading"].as_u64().unwrap())
}

/// The voices of held loops that play, by key, and how many more are fading out.
fn held_voices(app: &mut App) -> (BTreeMap<u64, Value>, usize) {
    let v = call(app, "audio.voices", json!({}));
    let mut playing = BTreeMap::new();
    let mut fading = 0;
    for voice in v["voices"].as_array().unwrap() {
        let Some(key) = voice["held"].as_str() else { continue };
        assert_eq!((key.len(), voice["loop"].as_bool()), (16, Some(true)), "{voice}");
        if voice["state"] == "playing" {
            assert!(
                playing.insert(u64::from_str_radix(key, 16).unwrap(), voice.clone()).is_none(),
                "two voices play for the key {key}: {v}"
            );
        } else {
            assert_eq!(voice["state"], "stopping", "{voice}");
            fading += 1;
        }
    }
    (playing, fading)
}

fn warnings_about(app: &mut App, what: &str) -> usize {
    status(app)["warnings"].as_array().unwrap().iter().filter(|w| w.as_str().unwrap().contains(what)).count()
}

/// What every moment must satisfy: no more than 16 voices on held loops, the fading ones
/// included; every voice that was started is accounted for; the mirror and the mixer agree.
fn check_bounds(app: &mut App) {
    let s = status(app);
    let (voices, fading) = (s["held"]["voices"].as_u64().unwrap(), s["held"]["fading"].as_u64().unwrap());
    assert!(voices + fading <= MAX_HELD_VOICES as u64, "{s}");
    let c = counts(app);
    let (playing, _) = held_voices(app);
    assert_eq!(c.started, c.faded + c.lost + playing.len() as u64, "{c:?} with {} voices playing", playing.len());
}

// ------------------------------------------------------------------------------ one held key

#[test]
fn a_held_key_rises_stays_and_falls_without_a_click() {
    let mut app = app();
    tone(&mut app, "tone", 480);
    let mut tape = Tape::default();
    for f in 0..30 {
        hold(&app, 7, Hold::at("tone", [0.0, 0.0]));
        tape.frame(&mut app);
        let (voices, fading) = held_voices(&mut app);
        assert_eq!((voices.len(), fading, held_now(&mut app)), (1, 0, (1, 1, 0)), "frame {f}");
        let v = &voices[&7];
        assert_eq!(
            (v["sound"].as_str(), v["held"].as_str(), v["bus"].as_str()),
            (Some("tone"), Some("0000000000000007"), Some("sfx")),
            "{v}"
        );
        assert_eq!(
            (v["volume"].as_f64(), v["pan"].as_f64(), v["pitch"].as_f64(), &v["pos"]),
            (Some(1.0), Some(0.0), Some(1.0), &json!([0.0, 0.0])),
            "{v}"
        );
    }
    // let go: it is fading in the frame that follows, and gone when the fade is over
    tape.frame(&mut app);
    assert_eq!((held_voices(&mut app).1, held_now(&mut app)), (1, (0, 0, 1)));
    for _ in 0..7 {
        tape.frame(&mut app);
    }
    assert_eq!((held_voices(&mut app), held_now(&mut app)), ((BTreeMap::new(), 0), (0, 0, 0)));
    let s = status(&mut app);
    assert_eq!(
        (s["voices"].as_u64(), s["mixer"]["active_voices"].as_u64(), s["stats"]["stopped"].as_u64()),
        (Some(0), Some(0), Some(1)),
        "{s}"
    );
    assert_eq!(counts(&mut app), Counts { started: 1, faded: 1, heard: 30, ..Counts::default() });
    assert_eq!(tape.left, tape.right, "no listener: it is centred");

    // the level, one cycle of the tone (100 samples) at a time
    let level = levels(&tape.left, 100);
    let (rise, fall) = ((HOLD_FADE_IN as f64 * RATE) as usize / 100, (HOLD_FADE_OUT as f64 * RATE) as usize / 100);
    assert_eq!((rise, fall), (14, 38));
    eprintln!("rise: {:.3?}", &level[..rise + 2]);
    eprintln!("fall: {:.3?}", &level[240..240 + fall + 2]);
    // it rises from nothing, on a straight line, and is at its level when the fade-in is over
    assert!(tape.left[0] == 0.0 && level[0] < 0.05 * TONE_RMS, "{} {}", tape.left[0], level[0]);
    assert!(level[..=rise].windows(2).all(|w| w[1] > w[0]), "{:?}", &level[..=rise]);
    for (k, l) in level.iter().enumerate().take(rise) {
        let line = (k as f64 * 100.0 + 50.0) / (HOLD_FADE_IN as f64 * RATE);
        assert!((l / TONE_RMS - line).abs() < 0.02, "cycle {k}: {} of the level, the line is at {line}", l / TONE_RMS);
    }
    // it stays
    for (k, l) in level.iter().enumerate().take(240).skip(rise + 1) {
        assert!((l / TONE_RMS - 1.0).abs() < 1e-3, "cycle {k}: {l}");
    }
    // it falls on a straight line from the frame it was let go in (30: sample 24 000), to nothing
    assert!(level[240..=240 + fall].windows(2).all(|w| w[1] < w[0]), "{:?}", &level[240..=240 + fall]);
    for k in 0..fall {
        let line = 1.0 - (k as f64 * 100.0 + 50.0) / (HOLD_FADE_OUT as f64 * RATE);
        assert!(
            (level[240 + k] / TONE_RMS - line).abs() < 0.02,
            "cycle {k} of the fall: {}, the line is at {line}",
            level[240 + k] / TONE_RMS
        );
    }
    let end = 24_000 + (HOLD_FADE_OUT as f64 * RATE).round() as usize;
    assert!(tape.left[end..].iter().all(|&v| v == 0.0), "it is silent {} s after it was let go", HOLD_FADE_OUT);
    assert!(peak_of(&tape.left[end - 100..end]) > 0.0, "and not before");

    // no click: no step at its start or at its end is larger than the steps inside the sound
    let inside = max_step(&tape.left[2400..24_000]);
    let (start, stop) = (max_step(&tape.left[..2400]), max_step(&tape.left[24_000..]));
    eprintln!(
        "largest step: {start:.5} while it rises, {inside:.5} inside, {stop:.5} while it falls (a 480 Hz tone at 0.5: {:.5})",
        tone_step(480.0, 0.5)
    );
    assert!((inside - tone_step(480.0, 0.5)).abs() <= BIT);
    assert!(start <= inside + BIT && stop <= inside + BIT, "{start} {stop} against {inside}");
}

#[test]
fn fades_of_a_held_key_are_as_long_as_it_says() {
    let mut app = app();
    tone(&mut app, "tone", 480);
    let mut tape = Tape::default();
    for _ in 0..30 {
        hold(&app, 1, Hold { fade_in: 0.2, fade_out: 0.3, ..Hold::at("tone", [0.0, 0.0]) });
        tape.frame(&mut app);
    }
    for _ in 0..24 {
        tape.frame(&mut app);
    }
    let level = levels(&tape.left, 100);
    // half way up after 0.1 s, at its level after 0.2 s; half way down 0.15 s after it was let go, silent after 0.3 s
    eprintln!("after 0.1 s {:.4}, 0.2 s {:.4}; 0.15 s after the release {:.4}", level[48], level[97], level[240 + 72]);
    assert!((level[47] / TONE_RMS - 0.495).abs() < 0.01 && (level[96] / TONE_RMS - 1.0).abs() < 1e-3, "{} {}", level[47], level[96]);
    assert!((level[240 + 71] / TONE_RMS - 0.5).abs() < 0.01, "{}", level[240 + 71]);
    let end = 24_000 + 14_400;
    assert!(peak_of(&tape.left[end - 100..end]) > 0.0 && tape.left[end..].iter().all(|&v| v == 0.0));
    assert_eq!(held_now(&mut app), (0, 0, 0));
    // fades of no length: there at once and gone at once (the mixer still smooths the gain over a few ms)
    let mut tape = Tape::default();
    for _ in 0..3 {
        hold(&app, 2, Hold { fade_in: 0.0, fade_out: 0.0, ..Hold::at("tone", [0.0, 0.0]) });
        tape.frame(&mut app);
    }
    tape.frame(&mut app);
    assert!((rms_of(&tape.left[..100]) / TONE_RMS - 1.0).abs() < 1e-3 && tape.left[3 * SPF..].iter().all(|&v| v == 0.0));
    // fades that are out of range are brought into it, ones that are no number drop the hold
    hold(&app, 3, Hold { fade_in: -1.0, fade_out: 1.0e9, ..Hold::at("tone", [0.0, 0.0]) });
    hold(&app, 4, Hold { fade_in: f32::NAN, ..Hold::at("tone", [0.0, 0.0]) });
    hold(&app, 5, Hold { volume: f32::INFINITY, ..Hold::at("tone", [0.0, 0.0]) });
    hold(&app, 6, Hold { pos: [f32::NAN, 0.0], ..Hold::at("tone", [0.0, 0.0]) });
    hold(&app, 8, Hold { pitch: f32::NEG_INFINITY, ..Hold::at("tone", [0.0, 0.0]) });
    let before = counts(&mut app);
    tape.frame(&mut app);
    let after = counts(&mut app);
    assert_eq!((after.started - before.started, after.heard - before.heard, after.dropped - before.dropped), (1, 1, 4));
    assert_eq!(held_voices(&mut app).0.keys().copied().collect::<Vec<_>>(), [3]);
    assert_eq!(warnings_about(&mut app, "not a finite number"), 1);
}

#[test]
fn volume_and_pitch_of_a_held_key_follow() {
    let mut app = app();
    tone(&mut app, "tone", 480);
    let mut tape = Tape::default();
    for f in 0..70 {
        let (volume, pitch) = if f < 20 {
            (1.0, 1.0)
        } else if f < 40 {
            (0.5, 1.0)
        } else {
            (0.5, 1.5)
        };
        hold(&app, 1, Hold { volume, pitch, ..Hold::at("tone", [0.0, 0.0]) });
        tape.frame(&mut app);
    }
    let (voices, _) = held_voices(&mut app);
    assert_eq!((voices[&1]["volume"].as_f64(), voices[&1]["pitch"].as_f64()), (Some(0.5), Some(1.5)), "{voices:?}");
    assert_eq!(counts(&mut app), Counts { started: 1, heard: 70, ..Counts::default() }, "one voice all along");
    let level = |from: usize, to: usize| rms_of(tape.frames(from, to).0);
    let hz = |from: usize, to: usize| tone_hz(tape.frames(from, to).0, RATE);
    eprintln!(
        "level {:.4} at volume 1, {:.4} in the frame it changes, {:.4} one frame on, {:.4} later; {:.1} Hz at pitch 1, {:.1} Hz in the frame it changes, {:.1} Hz three frames on, {:.1} Hz later",
        level(10, 20),
        level(20, 21),
        level(21, 22),
        level(30, 40),
        hz(30, 40),
        hz(40, 41),
        hz(43, 44),
        hz(55, 70)
    );
    // the volume: half the level, reached within the frame it changed in (the mixer smooths it over a few ms)
    assert!((level(10, 20) / TONE_RMS - 1.0).abs() < 1e-3 && (level(30, 40) / TONE_RMS - 0.5).abs() < 1e-3);
    assert!(level(20, 21) < level(10, 20) && level(20, 21) > level(30, 40));
    assert!((level(21, 22) / TONE_RMS - 0.5).abs() < 5e-3, "{}", level(21, 22));
    // the pitch: 480 Hz becomes 720 Hz, gliding there (20 ms time constant)
    assert!((hz(30, 40) - 480.0).abs() < 0.5 && (hz(55, 70) - 720.0).abs() < 0.5, "{} {}", hz(30, 40), hz(55, 70));
    assert!(hz(40, 41) > 520.0 && hz(40, 41) < 690.0, "{}", hz(40, 41));
    assert!((hz(46, 48) - 720.0).abs() < 8.0, "{}", hz(46, 48));
    // and nothing clicks: no step larger than the tone makes at the level and pitch it has
    let (loud, changing, quiet, gliding) =
        (max_step(tape.frames(5, 20).0), max_step(tape.frames(19, 22).0), max_step(tape.frames(22, 40).0), max_step(tape.frames(39, 70).0));
    eprintln!("largest step: {loud:.5} at volume 1, {changing:.5} while it changes, {quiet:.5} at 0.5, {gliding:.5} from pitch 1 to 1.5");
    assert!(changing <= loud + BIT && quiet <= tone_step(480.0, 0.25) + BIT && gliding <= tone_step(720.0, 0.25) + BIT);
    // what an agent sets on the voice of a held key lasts until the next frame
    let id = voices[&1]["voice"].clone();
    call(&mut app, "audio.set_voice", json!({"voice": id, "volume": 2.0, "pan": 0.7}));
    hold(&app, 1, Hold { volume: 0.5, pitch: 1.5, ..Hold::at("tone", [0.0, 0.0]) });
    tape.frame(&mut app);
    let (voices, _) = held_voices(&mut app);
    assert_eq!(
        (voices[&1]["volume"].as_f64(), voices[&1]["pan"].as_f64(), &voices[&1]["voice"]),
        (Some(0.5), Some(0.0), &id),
        "{voices:?}"
    );
    // numbers out of range are brought into it
    hold(&app, 1, Hold { volume: 9.0, pitch: 100.0, ..Hold::at("tone", [0.0, 0.0]) });
    tape.frame(&mut app);
    let (voices, _) = held_voices(&mut app);
    assert_eq!((voices[&1]["volume"].as_f64(), voices[&1]["pitch"].as_f64()), (Some(4.0), Some(8.0)), "{voices:?}");
}

// ------------------------------------------------------------------------------- where it is

/// A tone held for 161 frames while its place goes from 10 m left of the listener to 10 m
/// right of it, an eighth of a metre a frame: by moving the source, or by moving the listener.
fn sweep(listener_moves: bool) -> (Tape, App) {
    let (mut app, ears) = ears_app([0.0, 0.0]);
    tone(&mut app, "tone", 480);
    let mut tape = Tape::default();
    for f in 0..161 {
        let x = (f as f32 - 80.0) / 8.0;
        if listener_moves {
            // (eighths of a metre: the offset between the two is the same number either way)
            app.world.get_mut::<Transform2D>(ears).unwrap().pos = [64.0 - x, 7.0];
            hold(&app, 1, Hold::at("tone", [64.0, 7.0]));
        } else {
            hold(&app, 1, Hold::at("tone", [x, 0.0]));
        }
        tape.frame(&mut app);
    }
    (tape, app)
}

#[test]
fn pan_follows_a_source_that_moves_and_a_listener_that_moves() {
    let (tape, mut app) = sweep(false);
    let (voices, _) = held_voices(&mut app);
    assert_eq!((voices[&1]["pan"].as_f64(), &voices[&1]["pos"]), (Some(1.0), &json!([10.0, 0.0])), "{voices:?}");
    assert_eq!(counts(&mut app), Counts { started: 1, heard: 161, ..Counts::default() });
    // the balance (R - L) / (R + L) of every frame, and what the distance leaves of the level
    let frame = |f: usize| {
        let (l, r) = tape.frames(f, f + 1);
        (rms_of(l), rms_of(r))
    };
    let balance: Vec<f64> = (1..161).map(frame).map(|(l, r)| (r - l) / (r + l)).collect();
    assert!(balance.windows(2).all(|w| w[1] > w[0] - 1e-4), "it moves from left to right without going back: {balance:?}");
    for (f, pan) in [(8, -0.9f64), (40, -0.5), (60, -0.25), (80, 0.0), (100, 0.25), (120, 0.5), (152, 0.9)] {
        let (l, r) = frame(f);
        // the balance law: the near side at full level, the far side at 1 - |pan|; a frame is 1/80 of a pan behind at most
        let far = if pan < 0.0 { r / l } else { l / r };
        let d = (pan * 10.0).abs();
        let gain = if d <= 3.0 { 1.0 } else { ((30.0 - d) / 27.0) * ((30.0 - d) / 27.0) };
        let near = l.max(r);
        eprintln!(
            "frame {f} ({:+.1} m): left {l:.4} right {r:.4}; far / near {far:.3} (pan {pan}), near {near:.4} (gain {gain:.3})",
            pan * 10.0
        );
        assert!((far - (1.0 - pan.abs())).abs() < 0.02, "frame {f}: {far}");
        assert!((near / TONE_RMS - gain).abs() < 0.01, "frame {f}: {near} against a gain of {gain}");
    }
    let (l, r) = frame(160);
    assert!(l < 0.02 * r, "all the way right at 10 m: left {l} right {r}");
    // a listener that moves past a source that stays is the same sound, sample for sample
    let (moved, mut app) = sweep(true);
    assert!(moved.left == tape.left && moved.right == tape.right, "a listener that moves is heard as a source that moves the other way");
    let (voices, _) = held_voices(&mut app);
    assert_eq!((voices[&1]["pan"].as_f64(), &voices[&1]["pos"]), (Some(1.0), &json!([64.0, 7.0])), "{voices:?}");
    // nothing clicks while it moves
    let step = max_step(&tape.left).max(max_step(&tape.right));
    assert!(step <= tone_step(480.0, 0.5) + BIT, "{step}");
}

#[test]
fn a_held_key_out_of_earshot_keeps_no_voice() {
    let (mut app, _) = ears_app([0.0, 0.0]);
    let mut tape = Tape::default();
    let at = |app: &mut App, tape: &mut Tape, pos: [f32; 2], volume: f32, frames: usize| {
        for _ in 0..frames {
            hold(app, 9, Hold { volume, ..Hold::at("synth:hum", pos) });
            tape.frame(app);
            check_bounds(app);
        }
    };
    // beyond the range (30 m): nothing sounds, no voice is spent, the sound is not even made
    at(&mut app, &mut tape, [40.0, 0.0], 1.0, 10);
    let s = status(&mut app);
    assert_eq!((s["voices"].as_u64(), s["sounds"]["ready"].as_u64(), s["stats"]["played"].as_u64()), (Some(0), Some(0), Some(0)), "{s}");
    assert_eq!((counts(&mut app), held_now(&mut app)), (Counts { inaudible: 10, ..Counts::default() }, (1, 0, 0)));
    assert_eq!(peak_of(&tape.left), 0.0);
    // it comes into range: its voice starts, at the level the distance leaves ((30 - 20) / 27)², all the way right
    at(&mut app, &mut tape, [20.0, 0.0], 1.0, 10);
    assert_eq!((counts(&mut app), held_now(&mut app)), (Counts { started: 1, heard: 10, inaudible: 10, ..Counts::default() }, (1, 1, 0)));
    let (l, r) = tape.frames(13, 20);
    let whole = rms_of(&gv_audio::synth::SynthSpec::parse("synth:hum").unwrap().render().samples[..7 * SPF]);
    eprintln!("at 20 m: right {:.5}, left {:.5}; the hum itself {whole:.4}", rms_of(r), rms_of(l));
    assert_eq!(peak_of(l), 0.0);
    assert!((rms_of(r) / whole / (100.0 / 729.0) - 1.0).abs() < 0.1, "{} against {whole}", rms_of(r));
    // it leaves the range: the voice fades out and ends
    at(&mut app, &mut tape, [0.0, 30.0], 1.0, 10);
    assert_eq!(
        (counts(&mut app), held_now(&mut app)),
        (Counts { started: 1, faded: 1, heard: 10, inaudible: 20, ..Counts::default() }, (1, 0, 0))
    );
    assert!(peak_of(tape.frames(20, 24).1) > 0.0 && peak_of(tape.frames(25, 30).1) == 0.0);
    assert_eq!(status(&mut app)["voices"], 0);
    // back in, on the other side: a new voice, all the way left
    at(&mut app, &mut tape, [-12.0, 5.0], 1.0, 10);
    assert_eq!((counts(&mut app).started, held_now(&mut app)), (2, (1, 1, 0)));
    assert!(peak_of(tape.frames(30, 40).0) > 0.01 && peak_of(tape.frames(30, 40).1) == 0.0);
    // a volume of 0 is nothing to hear either
    at(&mut app, &mut tape, [-12.0, 5.0], 0.0, 10);
    assert_eq!(
        (counts(&mut app), held_now(&mut app)),
        (Counts { started: 2, faded: 2, heard: 20, inaudible: 30, ..Counts::default() }, (1, 0, 0))
    );
    // and no step in all of it is larger than the hum's own at the level it had
    let hum = max_step(&gv_audio::synth::SynthSpec::parse("synth:hum").unwrap().render().samples);
    let step = max_step(&tape.left).max(max_step(&tape.right));
    eprintln!("largest step {step:.5}; of the hum at full level {hum:.5}");
    assert!(step <= hum * (18.0f32 / 27.0).powi(2) + BIT, "{step}");
}

// ----------------------------------------------------------------------- many keys, few voices

#[test]
fn the_sixteen_loudest_held_keys_sound_and_a_louder_one_takes_over_with_hysteresis() {
    let mut app = app();
    tone(&mut app, "tone", 480);
    // 20 keys, each a little louder than the one before: 0.020, 0.022 .. 0.058
    let mut volume: Vec<f32> = (0..20).map(|k| 0.02 + 0.002 * k as f32).collect();
    let mut tape = Tape::default();
    let run = |app: &mut App, tape: &mut Tape, volume: &[f32], frames: usize| {
        for _ in 0..frames {
            for (k, v) in volume.iter().enumerate() {
                hold(app, k as u64, Hold { volume: *v, ..Hold::at("tone", [0.0, 0.0]) });
            }
            tape.frame(app);
            check_bounds(app);
            assert!(status(app)["voices"].as_u64().unwrap() <= MAX_HELD_VOICES as u64);
        }
    };
    let sounding = |app: &mut App| -> Vec<u64> { held_voices(app).0.keys().copied().collect() };
    let loudest: Vec<u64> = (4..20).collect();
    run(&mut app, &mut tape, &volume, 10);
    assert_eq!((sounding(&mut app), held_now(&mut app)), (loudest.clone(), (20, 16, 0)));
    assert_eq!(counts(&mut app), Counts { started: 16, heard: 160, capped: 40, ..Counts::default() });
    // what sounds is the sixteen: the tones are in phase, so the level is the sum of their volumes
    let sum: f32 = volume[4..].iter().sum();
    let level = rms_of(tape.frames(5, 10).0);
    eprintln!("16 of 20: level {level:.4}, the 16 loudest add up to {:.4}", TONE_RMS * sum as f64);
    assert!((level / (TONE_RMS * sum as f64) - 1.0).abs() < 2e-3);

    // one without a voice gets louder than the quietest that has one (key 4 at 0.028), but not
    // by a quarter: nothing changes
    volume[0] = 0.030;
    run(&mut app, &mut tape, &volume, 10);
    assert_eq!(sounding(&mut app), loudest);
    assert_eq!(counts(&mut app), Counts { started: 16, heard: 320, capped: 80, ..Counts::default() });

    // by more than a quarter: it takes over. The voice it takes fades out first (0.08 s: five
    // frames in which 15 sound and both wait), then it starts
    volume[0] = 0.036;
    run(&mut app, &mut tape, &volume, 1);
    let after_swap: Vec<u64> = (5..20).collect();
    assert_eq!((sounding(&mut app), held_now(&mut app)), (after_swap.clone(), (20, 15, 1)));
    assert_eq!(counts(&mut app), Counts { started: 16, faded: 1, heard: 335, capped: 85, ..Counts::default() });
    run(&mut app, &mut tape, &volume, 4);
    assert_eq!(
        (sounding(&mut app), counts(&mut app)),
        (after_swap, Counts { started: 16, faded: 1, heard: 395, capped: 105, ..Counts::default() })
    );
    run(&mut app, &mut tape, &volume, 1);
    let with_zero: Vec<u64> = std::iter::once(0).chain(5..20).collect();
    assert_eq!((sounding(&mut app), held_now(&mut app)), (with_zero.clone(), (20, 16, 0)));
    assert_eq!(counts(&mut app), Counts { started: 17, faded: 1, heard: 411, capped: 109, ..Counts::default() });
    run(&mut app, &mut tape, &volume, 9);
    let level = rms_of(tape.frames(tape.left.len() / SPF - 5, tape.left.len() / SPF).0);
    assert!((level / (TONE_RMS * (sum - 0.028 + 0.036) as f64) - 1.0).abs() < 2e-3, "{level}");

    // a little louder than the one it replaced is enough to keep the voice: the bonus is the incumbent's
    volume[0] = 0.030;
    run(&mut app, &mut tape, &volume, 10);
    assert_eq!(sounding(&mut app), with_zero);
    // two that wobble around each other never swap
    for f in 0..60 {
        volume[0] = if f % 2 == 0 { 0.026 } else { 0.031 };
        run(&mut app, &mut tape, &volume, 1);
    }
    let c = counts(&mut app);
    assert_eq!((sounding(&mut app), c.started, c.faded), (with_zero, 17, 1));
    // well below it: the other one has the voice again, six frames later
    volume[0] = 0.02;
    run(&mut app, &mut tape, &volume, 6);
    let c = counts(&mut app);
    assert_eq!((sounding(&mut app), c.started, c.faded, c.lost, c.dropped, c.inaudible), (loudest, 18, 2, 0, 0, 0));
    assert_eq!(c.heard + c.capped, 20 * (tape.left.len() / SPF) as u64, "every key of every frame is in one counter");
    // nothing clicked: no step larger than a tone at the peak of the mix makes, and the slopes of two fades
    let (step, peak) = (max_step(&tape.left), peak_of(&tape.left));
    eprintln!("largest step {step:.5} at a peak of {peak:.4}: a 480 Hz tone of that peak makes {:.5}", tone_step(480.0, peak as f64));
    assert!(step <= tone_step(480.0, peak as f64) + 2.0 * 0.5 * 0.036 / 1440.0 + BIT);
}

#[test]
fn a_thousand_keys_held_for_a_thousand_frames_leave_nothing_behind() {
    let (mut app, ears) = ears_app([0.0, 0.0]);
    // a thousand keys on a line of 80 m: 749 within the listener's 30 m, 251 beyond
    let place = |k: u64| [k as f32 * 0.08 - 40.0, 0.0];
    let volume = |k: u64| 0.05 + 0.00004 * ((k * 7919) % 1000) as f32;
    let listener = Listener::default();
    let level = |k: u64, at: [f32; 2]| volume(k) * gv_audio::spatialize(&listener, at, place(k)).0;
    let frame = |app: &mut App, keys: u64| {
        for k in 0..keys {
            hold(app, k, Hold { volume: volume(k), ..Hold::at("synth:hum", place(k)) });
        }
        app.run_stage(Stage::Frame);
        call(app, "audio.render_offline", json!({"seconds": 1.0 / 60.0}));
        let s = status(app);
        let all = s["voices"].as_u64().unwrap();
        assert!(all <= MAX_HELD_VOICES as u64 && s["mixer"]["active_voices"].as_u64().unwrap() <= MAX_HELD_VOICES as u64, "{s}");
        assert!(s["held"]["voices"].as_u64().unwrap() + s["held"]["fading"].as_u64().unwrap() <= MAX_HELD_VOICES as u64, "{s}");
        all
    };
    // 300 frames in which nothing moves: the sixteen loudest sound, and the counters are exact
    for _ in 0..300 {
        assert_eq!(frame(&mut app, 1000), 16);
    }
    let mut ranked: Vec<u64> = (0..1000).filter(|&k| level(k, [0.0, 0.0]) > 0.0).collect();
    assert_eq!(ranked.len(), 749);
    ranked.sort_by(|a, b| level(*b, [0.0, 0.0]).total_cmp(&level(*a, [0.0, 0.0])).then(a.cmp(b)));
    let mut loudest = ranked[..16].to_vec();
    loudest.sort_unstable();
    assert_eq!(held_voices(&mut app).0.keys().copied().collect::<Vec<_>>(), loudest);
    assert_eq!(counts(&mut app), Counts { started: 16, heard: 16 * 300, inaudible: 251 * 300, capped: 733 * 300, ..Counts::default() });
    assert_eq!(held_now(&mut app), (1000, 16, 0));
    // 700 frames in which the listener walks 25 m to the right and back: the sixteen change
    let mut most = 0;
    for f in 0..700 {
        let x = 25.0 * (1.0 - (f as f32 / 350.0 - 1.0).abs());
        app.world.get_mut::<Transform2D>(ears).unwrap().pos = [x, 0.0];
        most = most.max(frame(&mut app, 1000));
        if f % 50 == 0 {
            check_bounds(&mut app);
        }
    }
    let c = counts(&mut app);
    eprintln!("1000 keys x 1000 frames: {c:?}; at most {most} voices at once");
    assert_eq!(c.heard + c.inaudible + c.capped + c.dropped, 1_000_000, "every key of every frame is in one counter");
    assert_eq!((c.dropped, c.lost), (0, 0));
    assert!(c.started > 50 && c.heard > 15 * 1000 && c.heard <= 16 * 1000, "the sixteen changed as the listener walked: {c:?}");
    assert_eq!(c.started, c.faded + held_voices(&mut app).0.len() as u64);
    assert_eq!(warnings_about(&mut app, ""), 0);
    // and then none: every voice fades and ends, nothing is remembered
    for _ in 0..6 {
        frame(&mut app, 0);
    }
    let (c, s) = (counts(&mut app), status(&mut app));
    assert_eq!((c.started, c.lost, c.heard + c.inaudible + c.capped + c.dropped), (c.faded, 0, 1_000_000));
    assert_eq!((s["voices"].as_u64(), s["mixer"]["active_voices"].as_u64(), s["pending"].as_u64()), (Some(0), Some(0), Some(0)), "{s}");
    assert_eq!(
        (held_now(&mut app), s["stats"]["stopped"].as_u64(), s["stats"]["played"].as_u64()),
        ((0, 0, 0), Some(c.started), Some(c.started)),
        "{s}"
    );
    assert_eq!(
        (s["stats"]["rejected"].as_u64(), s["stats"]["stolen"].as_u64(), s["stats"]["queue_full"].as_u64()),
        (Some(0), Some(0), Some(0)),
        "{s}"
    );
    // more keys than can be remembered (4096) are dropped and counted, the others are served
    for k in 0..5000 {
        hold(&app, k, Hold { volume: 0.01, ..Hold::at("synth:hum", [0.0, 0.0]) });
    }
    app.run_stage(Stage::Frame);
    let d = counts(&mut app);
    assert_eq!((d.dropped - c.dropped, d.heard - c.heard, d.capped - c.capped), (5000 - 4096, 16, 4080));
    assert_eq!(warnings_about(&mut app, "more than 4096 held loops"), 1);
}

#[test]
fn a_key_held_every_other_frame_neither_clicks_nor_leaks() {
    let mut app = app();
    tone(&mut app, "tone", 120);
    let mut tape = Tape::default();
    let mut most = 0;
    for f in 0..600 {
        if f % 2 == 0 {
            hold(&app, 1, Hold::at("tone", [0.0, 0.0]));
        }
        tape.frame(&mut app);
        check_bounds(&mut app);
        most = most.max(status(&mut app)["voices"].as_u64().unwrap());
    }
    for _ in 0..6 {
        tape.frame(&mut app);
    }
    // 300 times held anew: 300 voices started, 300 faded out, none left
    let s = status(&mut app);
    assert_eq!(counts(&mut app), Counts { started: 300, faded: 300, heard: 300, ..Counts::default() });
    assert_eq!(
        (s["voices"].as_u64(), s["mixer"]["active_voices"].as_u64(), s["stats"]["stopped"].as_u64(), held_now(&mut app)),
        (Some(0), Some(0), Some(300), (0, 0, 0)),
        "{s}"
    );
    // a voice that rises for one frame and falls for five: three or four of them at once
    assert!((3..=4).contains(&most), "{most} voices at once");
    // no click: no step larger than a 120 Hz tone at the peak of the mix makes, and the slopes of the fades
    let (step, peak) = (max_step(&tape.left), peak_of(&tape.left));
    let bound = tone_step(120.0, peak as f64) + most as f32 * 0.5 * (1.0 / 1440.0 + 1.0 / 3840.0) + BIT;
    eprintln!(
        "held every other frame: at most {most} voices, peak {peak:.4}, largest step {step:.5} (a 120 Hz tone of that peak and the fades: {bound:.5}); a voice cut off at that peak would step by {peak:.4}"
    );
    assert!(peak > 0.2 && step <= bound, "{step} against {bound}");
    assert!(tape.left[600 * SPF + 4 * SPF..].iter().all(|&v| v == 0.0));
}

#[test]
fn one_shots_and_held_loops_share_the_mixer() {
    const SHOT: &str = "synth:tone?freq=880&dur=2&gain=0.01";
    let hold_16 = |app: &App| {
        for k in 0..16 {
            hold(app, k, Hold { volume: 0.02, ..Hold::at("tone", [0.0, 0.0]) });
        }
    };
    let ids = |app: &mut App| -> Vec<u64> { held_voices(app).0.values().map(|v| v["voice"].as_u64().unwrap()).collect() };
    // 16 loops are held, then a burst of 64 one-shots: every one starts, 48 of them sound, and
    // the 16 that had to make room took it from one-shots, never from a loop
    let mut app = app();
    tone(&mut app, "tone", 480);
    let mut tape = Tape::default();
    for _ in 0..3 {
        hold_16(&app);
        tape.frame(&mut app);
    }
    let loops = ids(&mut app);
    assert_eq!(loops.len(), 16);
    for i in 0..64 {
        let r = call(&mut app, "audio.play", json!({"sound": SHOT}));
        assert_eq!((r["state"].as_str(), r["loop"].as_bool()), (Some("playing"), Some(false)), "one-shot {i}: {r}");
    }
    for _ in 0..3 {
        hold_16(&app);
        tape.frame(&mut app);
    }
    let s = status(&mut app);
    assert_eq!((s["voices"].as_u64(), s["mixer"]["active_voices"].as_u64()), (Some(64), Some(64)), "{s}");
    assert_eq!(
        (s["stats"]["stolen"].as_u64(), s["stats"]["rejected"].as_u64(), s["stats"]["played"].as_u64()),
        (Some(16), Some(0), Some(80)),
        "{s}"
    );
    assert_eq!(
        (ids(&mut app), counts(&mut app)),
        (loops, Counts { started: 16, heard: 96, ..Counts::default() }),
        "the loops are the voices they were"
    );
    let v = call(&mut app, "audio.voices", json!({}));
    assert_eq!(v["voices"].as_array().unwrap().iter().filter(|v| v["held"].is_null() && v["state"] == "playing").count(), 48, "{v}");

    // the other way round: 64 one-shots sound, then 16 keys are held for the first time. Each
    // gets a voice (the 16 oldest one-shots make room)
    let mut app = self::app();
    tone(&mut app, "tone", 480);
    for _ in 0..64 {
        call(&mut app, "audio.play", json!({"sound": SHOT}));
    }
    tape.frame(&mut app);
    for _ in 0..3 {
        hold_16(&app);
        tape.frame(&mut app);
    }
    let s = status(&mut app);
    assert_eq!(
        (s["voices"].as_u64(), s["stats"]["stolen"].as_u64(), s["stats"]["rejected"].as_u64()),
        (Some(64), Some(16), Some(0)),
        "{s}"
    );
    assert_eq!((ids(&mut app).len(), counts(&mut app)), (16, Counts { started: 16, heard: 48, ..Counts::default() }));

    // a mixer whose 64 slots all loop (nothing may steal a loop) has no place for a held one:
    // it is said once, counted, and asked for again every 60 frames, not in every frame
    let mut app = self::app();
    tone(&mut app, "tone", 480);
    for _ in 0..64 {
        call(&mut app, "audio.play", json!({"sound": "tone", "volume": 0.01, "loop": true}));
    }
    for _ in 0..130 {
        hold(&app, 1, Hold { volume: 0.02, ..Hold::at("tone", [0.0, 0.0]) });
        tape.frame(&mut app);
        assert_eq!(ids(&mut app).len(), 0);
    }
    let s = status(&mut app);
    assert_eq!(counts(&mut app), Counts { started: 3, lost: 3, heard: 3, dropped: 127, ..Counts::default() }, "{s}");
    assert_eq!(
        (s["stats"]["rejected"].as_u64(), s["voices"].as_u64(), warnings_about(&mut app, "a held loop found no voice")),
        (Some(3), Some(64), 1),
        "{s}"
    );
    // one of them ends: the next time it asks, the held loop has its voice
    call(&mut app, "audio.stop", json!({"voice": 1, "fade": 0.0}));
    for _ in 0..60 {
        hold(&app, 1, Hold { volume: 0.02, ..Hold::at("tone", [0.0, 0.0]) });
        tape.frame(&mut app);
    }
    assert_eq!((ids(&mut app).len(), counts(&mut app).started), (1, 4));
}

// ------------------------------------------------------------- sounds that change or are none

#[test]
fn a_held_key_that_changes_its_sound_fades_the_old_one_out_and_the_new_one_in() {
    let mut app = app();
    tone(&mut app, "low", 240);
    tone(&mut app, "high", 960);
    let mut tape = Tape::default();
    for f in 0..40 {
        hold(&app, 1, Hold::at(if f < 20 { "low" } else { "high" }, [0.0, 0.0]));
        tape.frame(&mut app);
        check_bounds(&mut app);
        let (voices, fading) = held_voices(&mut app);
        // (the fade of 0.08 s is over within the fifth frame after the change)
        assert_eq!(
            (voices[&1]["sound"].as_str(), fading),
            (Some(if f < 20 { "low" } else { "high" }), (20..24).contains(&f) as usize),
            "frame {f}"
        );
    }
    assert_eq!(counts(&mut app), Counts { started: 2, faded: 1, heard: 40, ..Counts::default() });
    assert_eq!(status(&mut app)["voices"], 1);
    let hz = |from: usize, to: usize| tone_hz(tape.frames(from, to).0, RATE);
    assert!((hz(10, 20) - 240.0).abs() < 0.5 && (hz(30, 40) - 960.0).abs() < 0.5, "{} {}", hz(10, 20), hz(30, 40));
    // there is no gap between the two: over every cycle of the low tone (200 samples) the level
    // is what the two fades add up to, and never less than 0.9 of one tone
    let level = levels(&tape.left[20 * SPF..26 * SPF], 200);
    eprintln!("from the change on, per 1/240 s: {:.3?}", level.iter().map(|l| l / TONE_RMS).collect::<Vec<_>>());
    for (k, l) in level.iter().enumerate() {
        let t = (k as f64 * 200.0 + 100.0) / RATE;
        let (old, new) = ((1.0 - t / HOLD_FADE_OUT as f64).max(0.0), (t / HOLD_FADE_IN as f64).min(1.0));
        let both = (old * old + new * new).sqrt();
        assert!((l / TONE_RMS - both).abs() < 0.03 && l / TONE_RMS > 0.9, "window {k}: {} of a tone, the fades give {both}", l / TONE_RMS);
    }
    let step = max_step(&tape.left);
    assert!(step <= tone_step(240.0, 0.5) + tone_step(960.0, 0.5) + BIT, "{step}");

    // another bus is another voice too; another name for the same sound is not
    for _ in 0..10 {
        hold(&app, 1, Hold { bus: Bus::Music, ..Hold::at("high", [0.0, 0.0]) });
        hold(&app, 2, Hold { volume: 0.1, ..Hold::at("synth:hum", [0.0, 0.0]) });
        tape.frame(&mut app);
    }
    let (voices, _) = held_voices(&mut app);
    let hum = voices[&2]["voice"].clone();
    assert_eq!((voices[&1]["bus"].as_str(), counts(&mut app).started, counts(&mut app).faded), (Some("music"), 4, 2), "{voices:?}");
    for _ in 0..10 {
        hold(&app, 1, Hold { bus: Bus::Music, ..Hold::at("high", [0.0, 0.0]) });
        hold(&app, 2, Hold { volume: 0.1, ..Hold::at(" synth:hum?seed=1&freq=50 ", [0.0, 0.0]) });
        tape.frame(&mut app);
    }
    let (voices, _) = held_voices(&mut app);
    assert_eq!(
        (&voices[&2]["voice"], voices[&2]["sound"].as_str(), counts(&mut app).started),
        (&hum, Some("synth:hum?freq=50&gain=0.5&harmonics=0.5&seed=1"), 4)
    );
    // the last hold of a key in a frame is the one that counts
    hold(&app, 1, Hold { bus: Bus::Music, volume: 0.9, ..Hold::at("low", [0.0, 0.0]) });
    hold(&app, 1, Hold { bus: Bus::Music, volume: 0.25, ..Hold::at("high", [0.0, 0.0]) });
    tape.frame(&mut app);
    let (voices, _) = held_voices(&mut app);
    assert_eq!((voices[&1]["sound"].as_str(), voices[&1]["volume"].as_f64(), counts(&mut app).started), (Some("high"), Some(0.25), 4));
}

fn sine_wav(rate: u32, freq: f32, secs: f32) -> Vec<u8> {
    let n = (rate as f32 * secs) as usize;
    let s: Vec<f32> = (0..n).map(|i| gv_audio::dmath::sin_turns(freq * i as f32 / rate as f32) * 0.4).collect();
    gv_audio::sound::encode_wav16(1, rate, &s)
}

#[test]
fn a_held_sound_that_does_not_exist_is_one_warning_and_exact_counters() {
    let (mut app, _) = ears_app([0.0, 0.0]);
    tone(&mut app, "tone", 480);
    {
        let mut assets = app.world.runtime_mut::<Assets>().unwrap();
        assets.insert_bytes("test:/bad.wav", b"RIFF....WAVEjunk".to_vec()).unwrap();
        assets.insert_bytes("test:/file.wav", sine_wav(24_000, 300.0, 0.5)).unwrap();
    }
    let none = ["synth:nope", "synth:hum?freq=5", "test:/bad.wav", "test:/missing.wav", "", "synth:nope", "nothing-by-this-name"];
    let mut tape = Tape::default();
    for f in 0..200 {
        for (k, sound) in none.iter().enumerate() {
            hold(&app, k as u64, Hold::at(sound, [1.0, 0.0]));
        }
        hold(&app, 100, Hold { volume: 0.1, ..Hold::at("tone", [1.0, 0.0]) });
        hold(&app, 101, Hold { volume: 0.1, ..Hold::at("test:/file.wav", [-1.0, 0.0]) });
        tape.frame(&mut app);
        let (voices, _) = held_voices(&mut app);
        assert!(voices.keys().all(|k| *k >= 100) && voices.contains_key(&100), "frame {f}: {voices:?}");
        if f == 0 {
            // (a file that is in memory is there in the frame it is first asked for)
            assert_eq!(counts(&mut app), Counts { started: 2, heard: 2, dropped: 7, ..Counts::default() });
        }
    }
    let s = status(&mut app);
    // 7 keys x 200 frames without a sound, 2 keys x 200 frames with one: exactly
    assert_eq!(counts(&mut app), Counts { started: 2, heard: 400, dropped: 1400, ..Counts::default() }, "{s}");
    assert_eq!((s["voices"].as_u64(), held_now(&mut app)), (Some(2), (9, 2, 0)), "{s}");
    // one warning for each sound that is none (two keys hold `synth:nope`), not one a frame
    for what in [
        "unknown synth kind 'nope'",
        "freq=5 is out of range 20..400",
        "'test:/bad.wav' failed to load",
        "test:/missing.wav",
        "empty sound reference",
        "nothing-by-this-name",
    ] {
        assert_eq!(warnings_about(&mut app, what), 1, "{what}: {}", s["warnings"]);
    }
    assert_eq!(s["warnings"].as_array().unwrap().len(), 6, "{}", s["warnings"]);
    // a failed file is not decoded again in every frame
    assert!(s["stats"]["load_failures"].as_u64().unwrap() <= 2 * 4, "{s}");
    // what an `audio.play` of the same sound says is what the warning says
    let e = app.call("audio.play", json!({"sound": "synth:nope"})).unwrap_err();
    assert!(s["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().starts_with(&e.message)), "{e}");
    // the key gets a sound that exists: it starts
    for _ in 0..3 {
        hold(&app, 0, Hold { volume: 0.1, ..Hold::at("tone", [1.0, 0.0]) });
        tape.frame(&mut app);
    }
    assert!(held_voices(&mut app).0.contains_key(&0));
}

#[test]
fn nothing_is_started_for_held_keys_while_the_output_is_suspended() {
    let mut app = app();
    tone(&mut app, "tone", 480);
    let mut tape = Tape::default();
    let hold_keys = |app: &App, keys: &[u64]| {
        for k in keys {
            hold(app, *k, Hold { volume: 0.1, ..Hold::at("tone", [0.0, 0.0]) });
        }
    };
    gv_audio::set_suspended(&mut app, true);
    for _ in 0..10 {
        hold_keys(&app, &[1, 2]);
        tape.frame(&mut app);
    }
    let s = status(&mut app);
    assert_eq!((counts(&mut app), held_now(&mut app)), (Counts { dropped: 20, ..Counts::default() }, (2, 0, 0)), "{s}");
    assert_eq!(
        (s["voices"].as_u64(), s["stats"]["played"].as_u64(), s["warnings"].as_array().unwrap().len()),
        (Some(0), Some(0), 0),
        "{s}"
    );
    assert_eq!(peak_of(&tape.left), 0.0);
    // the output is back: what is held in the next frame starts
    gv_audio::set_suspended(&mut app, false);
    hold_keys(&app, &[1, 2]);
    tape.frame(&mut app);
    assert_eq!((counts(&mut app), held_now(&mut app)), (Counts { started: 2, heard: 2, dropped: 20, ..Counts::default() }, (2, 2, 0)));
    let (voices, _) = held_voices(&mut app);
    // suspended while they sound: nothing is sent to a mixer that nobody runs. A key let go in
    // the meantime is let go when the output is back; one that is still held goes on as it was
    gv_audio::set_suspended(&mut app, true);
    for _ in 0..5 {
        hold_keys(&app, &[1]);
        app.run_stage(Stage::Frame);
    }
    assert_eq!((counts(&mut app), held_now(&mut app)), (Counts { started: 2, heard: 2, dropped: 25, ..Counts::default() }, (1, 2, 0)));
    gv_audio::set_suspended(&mut app, false);
    hold_keys(&app, &[1]);
    tape.frame(&mut app);
    let (now, fading) = held_voices(&mut app);
    assert_eq!((now.keys().copied().collect::<Vec<_>>(), &now[&1]["voice"], fading), (vec![1], &voices[&1]["voice"], 1));
    assert_eq!(counts(&mut app), Counts { started: 2, faded: 1, heard: 3, dropped: 25, ..Counts::default() });
    // a restore while it is suspended: the voice has no key any more, and ends when the output is back
    gv_audio::set_suspended(&mut app, true);
    let snapshot = app.snapshot().unwrap();
    app.restore(&snapshot).unwrap();
    app.run_stage(Stage::Frame);
    assert_eq!((held_now(&mut app), counts(&mut app).faded), ((0, 0, 2), 2));
    gv_audio::set_suspended(&mut app, false);
    for _ in 0..6 {
        tape.frame(&mut app);
    }
    let s = status(&mut app);
    assert_eq!((s["voices"].as_u64(), s["mixer"]["active_voices"].as_u64(), held_now(&mut app)), (Some(0), Some(0), (0, 0, 0)), "{s}");
    assert_eq!(counts(&mut app), Counts { started: 2, faded: 2, heard: 3, dropped: 25, ..Counts::default() });
}

// ------------------------------------------------------------------- restores and the state

#[test]
fn a_restore_lets_go_of_what_was_held_and_the_next_frame_starts_it_again() {
    let (mut app, _) = ears_app([0.0, 0.0]);
    tone(&mut app, "tone", 480);
    let mut tape = Tape::default();
    let hold_keys = |app: &App, keys: &[u64]| {
        for k in keys {
            hold(app, *k, Hold { volume: 0.2, ..Hold::at("tone", [*k as f32, 0.0]) });
        }
    };
    for _ in 0..10 {
        hold_keys(&app, &[1, 2]);
        tape.frame(&mut app);
    }
    let (before, _) = held_voices(&mut app);
    let hash = app.state_hash_hex();
    let snapshot = app.snapshot().unwrap();
    // held between the last frame and the restore: forgotten with the rest
    hold_keys(&app, &[1, 2, 3]);
    app.restore(&snapshot).unwrap();
    // at once nothing is held, and the two voices are fading out
    assert_eq!((held_voices(&mut app), held_now(&mut app)), ((BTreeMap::new(), 2), (0, 0, 2)));
    assert_eq!(counts(&mut app), Counts { started: 2, faded: 2, heard: 20, ..Counts::default() });
    // the frames that follow hold key 1 again: it starts again, with a voice of its own
    for f in 0..8 {
        hold_keys(&app, &[1]);
        tape.frame(&mut app);
        check_bounds(&mut app);
        let (voices, fading) = held_voices(&mut app);
        assert_eq!(
            (voices.keys().copied().collect::<Vec<_>>(), fading),
            (vec![1], if f < 4 { 2 } else { 0 }),
            "frame {f} after the restore"
        );
        assert_ne!(voices[&1]["voice"], before[&1]["voice"]);
    }
    let s = status(&mut app);
    assert_eq!(counts(&mut app), Counts { started: 3, faded: 2, heard: 28, ..Counts::default() });
    assert_eq!(
        (s["voices"].as_u64(), s["mixer"]["active_voices"].as_u64(), s["stats"]["stopped"].as_u64(), held_now(&mut app)),
        (Some(1), Some(1), Some(2), (1, 1, 0)),
        "{s}"
    );
    assert_eq!(app.state_hash_hex(), hash, "none of it is state");
    // and nothing clicked: three tones in phase at most, two of them fading
    let (step, peak) = (max_step(&tape.left), peak_of(&tape.left));
    assert!(step <= tone_step(480.0, peak as f64) + 3.0 * 0.1 / 1440.0 + BIT, "{step} at a peak of {peak}");
    // a voice that somebody else stops is not the key's any more: the key starts another, and
    // the one that was stopped ends as it was told to
    let stopped = held_voices(&mut app).0[&1]["voice"].clone();
    call(&mut app, "audio.stop", json!({"voice": stopped, "fade": 0.05}));
    hold_keys(&app, &[1]);
    tape.frame(&mut app);
    let (voices, fading) = held_voices(&mut app);
    assert_eq!((voices.len(), fading, counts(&mut app).lost, counts(&mut app).started), (1, 1, 1, 4));
    assert_ne!(voices[&1]["voice"], stopped);
    check_bounds(&mut app);
    // a device that goes away takes every voice with it: what is held starts again
    gv_audio::detach_output(&mut app);
    for _ in 0..2 {
        hold_keys(&app, &[1]);
        tape.frame(&mut app);
        check_bounds(&mut app);
    }
    let s = status(&mut app);
    assert_eq!(
        (held_voices(&mut app).0.len(), counts(&mut app).lost, counts(&mut app).started, s["voices"].as_u64(), held_now(&mut app)),
        (1, 2, 5, Some(1), (1, 1, 0)),
        "{s}"
    );
}

/// A small simulation: a thing that moves, a listener that follows it slowly.
fn sim_app() -> (App, Entity) {
    let (mut app, ears) = ears_app([0.0, 0.0]);
    let thing = app.world.spawn_named("welder");
    app.world.insert(thing, Transform2D { pos: [-20.0, 1.0], rot: 0.0 });
    app.add_system(Stage::Tick, "test.move", 0, move |app| {
        let tick = app.world.tick as f32;
        app.world.get_mut::<Transform2D>(thing).unwrap().pos[0] += 0.4;
        app.world.get_mut::<Transform2D>(ears).unwrap().pos[1] = 0.01 * tick;
    });
    (app, thing)
}

#[test]
fn held_loops_never_change_simulation_state() {
    // `plain` holds nothing. `held` holds loops from a Frame system and from a Tick system, as a
    // game does, renders them, and is restored on the way. `mute` does the same into a suspended output.
    let (mut plain, _) = sim_app();
    let holding = |suspended: bool| {
        let (mut app, thing) = sim_app();
        gv_audio::set_suspended(&mut app, suspended);
        app.add_system(Stage::Frame, "test.holds", -950, move |app| {
            let pos = app.world.get::<Transform2D>(thing).unwrap().pos;
            let tick = app.world.tick;
            hold(app, 1, Hold { pitch: 1.0 + 0.002 * tick as f32, ..Hold::at("synth:arc", pos) });
            hold(app, 2, Hold { volume: 0.5, ..Hold::at("synth:hum", [3.0, 0.0]) });
            if tick % 20 < 10 {
                hold(app, 3, Hold::at(if tick % 40 < 20 { "synth:motor" } else { "synth:nope" }, [pos[1], pos[0]]));
            }
            for k in 0..40 {
                hold(app, 100 + k, Hold { volume: 0.1, ..Hold::at("synth:hum?freq=120", [k as f32 - 20.0, 2.0]) });
            }
            hold(app, 5, Hold::at("synth:arc", [500.0, 0.0]));
        });
        app.add_system(Stage::Tick, "test.tick_holds", 10, |app| hold(app, 4, Hold::at("synth:hum?freq=80", [0.0, 0.0])));
        app
    };
    let (mut held, mut mute) = (holding(false), holding(true));
    for tick in 0..120 {
        plain.tick();
        for app in [&mut held, &mut mute] {
            app.tick();
            app.run_stage(Stage::Frame);
            call(app, "audio.render_offline", json!({"seconds": 1.0 / 60.0}));
            if tick == 60 {
                let snapshot = app.snapshot().unwrap();
                app.restore(&snapshot).unwrap();
            }
        }
        assert_eq!((held.state_hash_hex(), mute.state_hash_hex()), (plain.state_hash_hex(), plain.state_hash_hex()), "tick {tick}");
    }
    // and `held` did all of it, `mute` counted it, `plain` none of it
    let (h, m, p) = (counts(&mut held), counts(&mut mute), counts(&mut plain));
    eprintln!("held {h:?}\nmute {m:?}");
    assert!(h.started > 20 && h.heard > 120 * 16 - 200 && h.capped > 1000 && h.inaudible >= 120 && h.dropped >= 30 && h.faded > 4, "{h:?}");
    assert_eq!(h.heard + h.inaudible + h.capped + h.dropped, m.dropped);
    assert_eq!((m.started, m.heard, p), (0, 0, Counts::default()));
    assert_eq!(plain.snapshot().unwrap(), held.snapshot().unwrap(), "the snapshots are the same bytes");
}

// ------------------------------------------------------------------------------------ golden

/// The hash of the 120 frames of `held_scene`, and its counters (voices started, voices faded,
/// keys heard frame by frame). Same value natively and in wasm: where a loop is heard from,
/// its fades and its glide are the same numbers on both.
const GOLDEN_HELD_RENDER_HASH: &str = "df0034160c600c9a/7.4.327";

/// Two seconds around a listener: an arc that passes it, a hum that stays and turns faster, a
/// motor on another bus for a while and another sound under its key later, a one-shot, a
/// listener that jumps, and a restore.
fn held_scene() -> (String, f64) {
    let (mut app, ears) = ears_app([1.0, 0.5]);
    let (mut hash, mut loudest) = (FNV_START, 0.0f64);
    for f in 0..120u32 {
        hold(&app, 1, Hold { volume: 0.8, ..Hold::at("synth:arc", [f as f32 * 0.25 - 14.0, 2.0]) });
        hold(&app, 2, Hold { volume: 0.9, pitch: if f < 30 { 1.0 } else { 1.3 }, ..Hold::at("synth:hum", [-4.0, 2.0]) });
        if (10..50).contains(&f) {
            hold(&app, 3, Hold { bus: Bus::Music, fade_in: 0.1, fade_out: 0.2, ..Hold::at("synth:motor?rpm=1500", [6.0, -1.0]) });
        }
        if f >= 70 {
            hold(&app, 3, Hold::at("synth:hum?freq=120&harmonics=1", [6.0, -1.0]));
        }
        match f {
            20 => drop(call(&mut app, "audio.play", json!({"sound": "synth:clank", "pos": [3.0, 0.0]}))),
            60 => app.world.get_mut::<Transform2D>(ears).unwrap().pos = [-2.0, 0.0],
            90 => {
                let snapshot = app.snapshot().unwrap();
                app.restore(&snapshot).unwrap();
            }
            _ => {}
        }
        app.run_stage(Stage::Frame);
        let out = call(&mut app, "audio.render_offline", json!({"seconds": 1.0 / 60.0}));
        for b in out["hash"].as_str().unwrap().bytes() {
            hash = (hash ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
        loudest = loudest.max(out["peak"].as_f64().unwrap());
        assert_eq!(out["clipped"], 0, "frame {f}: {out}");
    }
    let c = counts(&mut app);
    assert_eq!((c.lost, c.dropped, c.capped, c.inaudible), (0, 0, 0, 0), "{c:?}");
    (format!("{}/{}.{}.{}", gv_core::snapshot::hash_hex(hash), c.started, c.faded, c.heard), loudest)
}

#[test]
fn held_render_is_deterministic_and_matches_golden() {
    let (a, peak) = held_scene();
    let (b, _) = held_scene();
    assert_eq!(a, b, "the same holds are the same sound");
    eprintln!("held scene: {a}, peak {peak:.4}");
    assert!(peak > 0.3 && peak < 1.0, "{peak}");
    assert_eq!(a, GOLDEN_HELD_RENDER_HASH, "held loops render other samples than the golden ones (native vs wasm drift?)");
}

/// docs/systems/audio.md, "Known limits": gv_audio has no component that holds a loop and no
/// method for scripts, and the limit names what does: the game's `effect.Stream` holds its
/// effect's loop at its entity's place, and a script switches it with `entity.patch`. (A
/// reader of the limit is not sent only to `audio.play {loop: true}`, which follows no place.)
#[test]
fn the_known_limit_on_loops_names_the_component_that_holds_one() {
    const AUDIO_MD: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/systems/audio.md"));
    let limits = AUDIO_MD.split("## Known limits").nth(1).expect("audio.md has a section of known limits");
    let at = limits.find("no component that holds one").expect("the limit on held loops");
    let item: String = limits[at..].lines().take_while(|l| !l.starts_with("- ")).collect::<Vec<_>>().join(" ");
    assert!(item.contains("effect.Stream") && item.contains("entity.patch"), "audio.md, known limits: \"{}\"", item.trim());
}
