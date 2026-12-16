//! Effects that run are heard: the loops of streams through the real path (a stream that is
//! on, the frames of a running simulation, `audio.render_offline`), in numbers, since a test
//! cannot listen (docs/systems/effect.md, "Streams" and "Measured").
//! Runs natively (`cargo test -p gravivarg --test effect_loops`) and as wasm under node
//! (`cargo wtest -p gravivarg --test effect_loops`).
use gv_core::{App, Entity, Value, json};
use gv_engine::{Engine, EngineConfig, Step};
use std::path::PathBuf;

/// A frame of a paused engine.
const DT: f64 = 1.0 / 60.0;
/// The length of a tick as the world has it (an f32): a frame of exactly this runs one tick.
const TICK: f64 = (1.0f32 / 60.0) as f64;
/// Samples of the offline mixer in a second, and in the 1/60 s that follows a frame.
const RATE: usize = 48_000;
const FRAME: usize = RATE / 60;

// ------------------------------------------------------------------------------------ harness

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

fn call(app: &mut App, m: &str, p: Value) -> Value {
    app.call(m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn step(app: &mut App, ticks: u64) {
    let r = call(app, "sim.step", json!({"ticks": ticks}));
    assert_eq!(r["ticks_run"], json!(ticks), "sim.step stopped early: {r}");
}

fn ent(v: &Value) -> Entity {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("not an entity: {v} ({e})"))
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}")) as f32
}

fn u(v: &Value) -> u64 {
    v.as_u64().unwrap_or_else(|| panic!("not a count: {v}"))
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}"))
}

fn base64(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(s.len() * 3 / 4), 0u32, 0);
    for v in s.bytes().filter_map(val) {
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// What the mixer plays in the next `seconds`, mono.
fn render(app: &mut App, seconds: f64) -> (Vec<f32>, Value) {
    let r = call(app, "audio.render_offline", json!({"seconds": seconds, "channels": 1, "wav": true}));
    let wav = gv_audio::sound::decode_wav(&base64(s(&r["wav_base64"]))).unwrap();
    assert_eq!(wav.channels, 1);
    (wav.samples, r)
}

/// The workshop, settled and silent, with its simulation running: every frame of [`TICK`]
/// runs one tick, as in the game.
fn workshop() -> Engine {
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=off"].iter().map(|s| s.to_string()).collect();
    args.push(format!("--packages={}", packages().display()));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| gravivarg::add_plugins_for(app, "test", boots.as_deref()));
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        if i > 2
            && !e.app.world.find_by_name("bench").is_empty()
            && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0)
        {
            break;
        }
    }
    step(&mut e.app, 120);
    assert_eq!(u(&call(&mut e.app, "physics.stats", json!({}))["awake"]), 0);
    // What the settling started is not what these tests listen to.
    assert_eq!(e.frame(DT), Step::Continue);
    call(&mut e.app, "audio.stop", json!({"all": true}));
    call(&mut e.app, "audio.render_offline", json!({"seconds": 0.05}));
    call(&mut e.app, "sim.resume", json!({}));
    let quiet = run(&mut e, 3);
    assert_eq!(peak_of(&quiet), 0.0, "the settled workshop is silent");
    e
}

/// `frames` frames of the running (or paused) engine, 1/60 s of the mixer after each: what
/// is heard in that time.
fn run(e: &mut Engine, frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames * FRAME);
    for _ in 0..frames {
        let (tick, paused) = (e.app.world.tick, e.app.control.paused);
        assert_eq!(e.frame(TICK), Step::Continue);
        assert_eq!(e.app.world.tick, tick + u64::from(!paused), "a frame of a running engine is one tick");
        let (x, _) = render(&mut e.app, 1.0 / 60.0);
        assert_eq!(x.len(), FRAME);
        out.extend(x);
    }
    out
}

/// The same in two channels, as the output gets it: (the highest sample of either channel,
/// the rms, the samples over full scale). This is what the mixer's limiter sees.
fn run_out(e: &mut Engine, frames: usize) -> (f32, f64, u64) {
    let (mut peak, mut energy, mut clipped) = (0.0f32, 0.0f64, 0);
    for _ in 0..frames {
        assert_eq!(e.frame(TICK), Step::Continue);
        let r = call(&mut e.app, "audio.render_offline", json!({"seconds": 1.0 / 60.0, "channels": 2}));
        assert_eq!(u(&r["frames"]), FRAME as u64);
        peak = peak.max(f(&r["peak"]));
        energy += f64::from(f(&r["rms"])).powi(2);
        clipped += u(&r["clipped"]);
    }
    (peak, (energy / frames.max(1) as f64).sqrt(), clipped)
}

fn peak_of(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

fn rms_of(x: &[f32]) -> f64 {
    (x.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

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
            (gv_audio::dmath::cos_turns(t) as f64, -gv_audio::dmath::sin_turns(t) as f64)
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
    ((0..=n / 2).map(|k| re[k] * re[k] + im[k] * im[k]).collect(), RATE as f64 / n as f64)
}

/// The frequency of the strongest line of `x` (Hz) and the mean frequency weighted by power.
fn pitch_of(x: &[f32]) -> (f64, f64) {
    let (p, hz) = power_spectrum(x);
    let top = p.iter().enumerate().skip(1).max_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |(k, _)| k);
    let total: f64 = p.iter().sum::<f64>().max(1e-30);
    (top as f64 * hz, p.iter().enumerate().map(|(k, v)| k as f64 * hz * v).sum::<f64>() / total)
}

fn stats(app: &mut App) -> Value {
    call(app, "effect.stats", json!({}))
}

fn stream_of(app: &mut App, e: Entity) -> Value {
    call(app, "effect.streams", json!({"entity": e}))["streams"][0].clone()
}

/// A thing that only has a place, a depth layer and a stream.
fn streamer(app: &mut App, name: &str, at: [f32; 2], stream: Value) -> Entity {
    let c = json!({"core.Transform2D": {"pos": at, "rot": 0.0}, "physics.DepthLayer": {"index": 1}, "effect.Stream": stream});
    ent(&call(app, "entity.spawn", json!({"name": name, "components": c}))["entity"])
}

fn switch(app: &mut App, e: Entity, pointer: &str, value: Value) {
    call(app, "entity.patch", json!({"entity": e, "component": "effect.Stream", "pointer": pointer, "value": value}));
}

fn status(app: &mut App) -> Value {
    call(app, "audio.status", json!({}))
}

/// The number of the last burst so far.
fn last(app: &mut App) -> u64 {
    u(&call(app, "effect.recent", json!({"limit": 1}))["next"])
}

fn bursts_after(app: &mut App, after: u64) -> Vec<Value> {
    call(app, "effect.recent", json!({"limit": 256, "after": after}))["bursts"].as_array().unwrap().clone()
}

/// The rms of `x` in windows of `ms` milliseconds.
fn levels(x: &[f32], ms: usize) -> Vec<f64> {
    x.chunks_exact(RATE * ms / 1000).map(rms_of).collect()
}

/// An effect with a start sound (a steel hit) and the loop of the arc.
fn define_weld(app: &mut App, start: bool) {
    let hit = call(app, "effect.info", json!({"name": "impact_metal"}))["sound"]["ref"][0].clone();
    let mut def = json!({"name": "weld", "loop": {"ref": "synth:arc", "volume": 0.5}, "particles": [{"count": 2, "life": 0.2}]});
    if start {
        def["sound"] = json!({"ref": hit, "volume": 0.5});
    }
    call(app, "effect.define", def);
}

// ------------------------------------------------------------------------------------ on and off

/// The shipped loops as docs/systems/effect.md has them ("Levels", the loops): the effect,
/// the volume of its loop, and at the listener, alone, at strength 1: the peak and the rms of
/// a second.
const DOC_LOOPS: [(&str, f32, f32, f64); 3] =
    [("motor_hum", 0.096, 0.0313, 0.0151), ("arc", 0.16, 0.0662, 0.0156), ("screw_drive", 0.18, SCREW_PEAK, SCREW_RMS)];
/// The screwdriver's ratchet (stage 7's review), measured as the others: its peak and rms.
const SCREW_PEAK: f32 = 0.0887;
const SCREW_RMS: f64 = 0.0071;

/// A stream that is switched on is heard from the frame that sees it on, at its level once
/// the fade-in of its loop is over, on a rising line until then; switched off it falls over
/// the loop's fade-out and is then silent, to the sample. Measured for the two shipped loops
/// that are tones, whose levels are the documented ones (the screwdriver's ratchet is
/// clicks: `the_screwdrivers_loop_ticks_at_its_level_and_stops_with_its_fade_out`).
#[test]
fn a_loop_is_heard_within_its_fade_in_and_silent_after_its_fade_out() {
    let mut e = workshop();
    let looped = call(&mut e.app, "effect.list", json!({}))["effects"].as_array().unwrap().iter().filter(|r| r["loop"].is_string()).count();
    assert_eq!(looped, DOC_LOOPS.len(), "the table has other loops than the doc");
    for (effect, fade_in, fade_out, steady_within) in [("motor_hum", 0.08f64, 0.25f64, 0.2f64), ("arc", 0.03, 0.12, 0.35)] {
        let info = call(&mut e.app, "effect.info", json!({"name": effect}));
        let doc = DOC_LOOPS.iter().find(|d| d.0 == effect).unwrap();
        assert_eq!(f(&info["loop"]["volume"]), doc.1, "{effect}: volume");
        assert_eq!(
            (f64::from(f(&info["loop"]["fade_in"])), f64::from(f(&info["loop"]["fade_out"]))),
            (f64::from(fade_in as f32), f64::from(fade_out as f32)),
            "{info}"
        );
        let a = streamer(&mut e.app, effect, [0.0, 0.1], json!({"effect": effect}));
        assert_eq!(peak_of(&run(&mut e, 5)), 0.0, "{effect}: a stream that is off is silent");
        let row = stream_of(&mut e.app, a);
        assert_eq!((s(&row["loop"]["state"]), s(&row["loop"]["would"]), row["loop"].get("voice")), ("off", "off", None), "{row}");
        // On: heard in the frame that sees it.
        switch(&mut e.app, a, "/on", json!(true));
        let x = run(&mut e, 120);
        assert!(peak_of(&x[..FRAME]) > 0.0, "{effect}: heard in the first frame");
        let row = stream_of(&mut e.app, a);
        assert_eq!((s(&row["loop"]["state"]), s(&row["loop"]["would"]), row["loop"]["voice"].is_u64()), ("held", "held", true), "{row}");
        let all = call(&mut e.app, "effect.streams", json!({}));
        assert_eq!((u(&all["held"]), u(&all["on"]), &all["paused"], s(&all["audio"])), (1, 1, &json!(false), "on"), "{all}");
        // Its level: the second second. A rising line until the fade-in is over, and from
        // then on within `steady_within` of the level in every tenth of a second (a hum
        // wavers by 14 %, an arc crackles; measured below).
        let steady = rms_of(&x[RATE..]);
        let rise = levels(&x[..(fade_in * RATE as f64) as usize], 10);
        assert!(rise.windows(2).all(|w| w[1] > w[0]) && rise[0] < 0.25 * steady, "{effect}: it rises from silence: {rise:?} to {steady}");
        let after: Vec<f64> = levels(&x[((fade_in + 0.02) * RATE as f64) as usize..], 100).iter().map(|l| l / steady).collect();
        let (lo, hi) = (after.iter().copied().fold(f64::MAX, f64::min), after.iter().copied().fold(0.0, f64::max));
        eprintln!(
            "LOOP {effect}: peak {:.4}, rms {steady:.4}; rising over {fade_in} s: {:?}; then {lo:.3}..{hi:.3} of its level in every tenth of a second",
            peak_of(&x[RATE..]),
            rise.iter().map(|l| (l / steady * 100.0).round() / 100.0).collect::<Vec<_>>()
        );
        assert!(lo > 1.0 - steady_within && hi < 1.0 + steady_within, "{effect}: at its level once the fade-in is over: {lo}..{hi}");
        let (peak, rms) = (peak_of(&x[RATE..]), steady);
        assert!(
            (peak / doc.2 - 1.0).abs() < 0.03 && (rms / doc.3 - 1.0).abs() < 0.03,
            "{effect}: peak {peak:.4} and rms {rms:.4} are not the documented {} and {}",
            doc.2,
            doc.3
        );
        // Off: it falls over the fade-out, and then there is nothing.
        switch(&mut e.app, a, "/on", json!(false));
        let y = run(&mut e, 30);
        let n = (fade_out * RATE as f64) as usize;
        let fall = levels(&y[..n], 20);
        assert!(
            fall[0] > 0.5 * steady && fall.windows(2).all(|w| w[1] < w[0] * 1.3) && *fall.last().unwrap() < 0.25 * steady,
            "{effect}: it falls: {fall:?} from {steady}"
        );
        assert!(peak_of(&y[n / 2..n]) > 0.0, "{effect}: still fading at half its fade-out");
        assert_eq!(peak_of(&y[n + 480..]), 0.0, "{effect}: silent, to the sample, 10 ms after its fade-out of {fade_out} s");
        let row = stream_of(&mut e.app, a);
        assert_eq!((s(&row["loop"]["state"]), row["loop"].get("voice")), ("off", None), "{row}");
        assert_eq!(u(&call(&mut e.app, "audio.voices", json!({}))["count"]), 0);
        call(&mut e.app, "entity.despawn", json!({"entity": a}));
    }
    let st = status(&mut e.app);
    assert_eq!((u(&st["stats"]["held_started"]), u(&st["stats"]["held_faded"]), u(&st["stats"]["held_lost"])), (2, 2, 0), "{st}");
}

/// The times of the clicks in `x`: where it first goes over half of `peak`, 30 ms or more
/// after the click before.
fn clicks_of(x: &[f32], peak: f32) -> Vec<usize> {
    let mut at: Vec<usize> = Vec::new();
    for (i, v) in x.iter().enumerate() {
        if v.abs() > 0.5 * peak && at.last().is_none_or(|l| i - l > RATE * 30 / 1000) {
            at.push(i);
        }
    }
    at
}

/// The screwdriver's loop is a ratchet, not a tone: it is heard from its first click (in the
/// first frame of a stream switched on), it ticks about eleven times a second (six clicks a
/// loop of 0.54 s) at its documented level, every loop as loud as the next; switched off it
/// is silent 10 ms after its fade-out of 0.06 s, to the sample. (A rising and a falling line
/// over 10 ms steps, as `a_loop_is_heard_within_its_fade_in_and_silent_after_its_fade_out`
/// asks of a tone, says nothing of clicks 83 ms apart.)
#[test]
fn the_screwdrivers_loop_ticks_at_its_level_and_stops_with_its_fade_out() {
    let mut e = workshop();
    let info = call(&mut e.app, "effect.info", json!({"name": "screw_drive"}));
    let doc = DOC_LOOPS.iter().find(|d| d.0 == "screw_drive").unwrap();
    assert_eq!(f(&info["loop"]["volume"]), doc.1, "{info}");
    assert_eq!((f(&info["loop"]["fade_in"]), f(&info["loop"]["fade_out"])), (0.02, 0.06), "{info}");
    let a = streamer(&mut e.app, "screw_drive", [0.0, 0.1], json!({"effect": "screw_drive"}));
    assert_eq!(peak_of(&run(&mut e, 5)), 0.0, "a stream that is off is silent");
    switch(&mut e.app, a, "/on", json!(true));
    let x = run(&mut e, 180);
    assert!(peak_of(&x[..FRAME]) > 0.0, "heard in the first frame");
    let row = stream_of(&mut e.app, a);
    assert_eq!((s(&row["loop"]["state"]), row["loop"]["voice"].is_u64()), ("held", true), "{row}");
    let (peak, rms) = (peak_of(&x[RATE..2 * RATE]), rms_of(&x[RATE..2 * RATE]));
    // Every loop as loud as the next: the rms of each 0.54 s after the first.
    let loop_len = RATE * 538 / 1000;
    let each: Vec<f64> = x[RATE / 10..].chunks_exact(loop_len).map(rms_of).map(|l| l / rms).collect();
    let clicks = clicks_of(&x[RATE..2 * RATE], peak).len();
    eprintln!("SCREW peak {peak:.4} rms {rms:.4}; {clicks} clicks in a second; loops at {each:.3?} of the level");
    assert!(
        (peak / doc.2 - 1.0).abs() < 0.03 && (rms / doc.3 - 1.0).abs() < 0.03,
        "peak {peak:.4} and rms {rms:.4} are not the documented {} and {}",
        doc.2,
        doc.3
    );
    assert!((10..=12).contains(&clicks), "about eleven clicks a second: {clicks}");
    assert!(each.len() >= 4 && each.iter().all(|l| (l - 1.0).abs() < SCREW_LOOPS_WITHIN), "every loop at the level: {each:?}");
    // Off: nothing is louder than it was, and 10 ms after the fade-out nothing at all.
    switch(&mut e.app, a, "/on", json!(false));
    let y = run(&mut e, 30);
    let n = (0.06 * RATE as f64) as usize;
    assert!(peak_of(&y[..n]) <= peak * 1.001, "its fade-out is no louder than the loop: {} > {peak}", peak_of(&y[..n]));
    assert_eq!(peak_of(&y[n + 480..]), 0.0, "silent, to the sample, 10 ms after its fade-out of 0.06 s");
    let row = stream_of(&mut e.app, a);
    assert_eq!((s(&row["loop"]["state"]), row["loop"].get("voice")), ("off", None), "{row}");
    let st = status(&mut e.app);
    assert_eq!((u(&st["stats"]["held_started"]), u(&st["stats"]["held_faded"]), u(&st["stats"]["held_lost"])), (1, 1, 0), "{st}");
}

/// How far the rms of one loop of the ratchet may be from the rms of a second: ten times what
/// was measured (every loop at 0.997 of it; the test's SCREW line).
const SCREW_LOOPS_WITHIN: f64 = 0.03;

/// A stream that leaves is not heard on: its entity despawned, its component removed, its
/// effect changed to one without a loop, moved out of earshot. And one that comes into
/// earshot is.
#[test]
fn a_loop_ends_with_its_stream_and_follows_its_entity() {
    let mut e = workshop();
    let silent_after = |e: &mut Engine, what: &str| {
        let y = run(e, 30);
        assert!(peak_of(&y[..FRAME]) > 0.0, "{what}: it was heard");
        assert_eq!(peak_of(&y[(0.12 * RATE as f64) as usize + 480..]), 0.0, "{what}: silent after the fade-out");
    };
    let a = streamer(&mut e.app, "a", [0.0, 0.1], json!({"effect": "arc", "on": true}));
    run(&mut e, 30);
    call(&mut e.app, "entity.despawn", json!({"entity": a}));
    silent_after(&mut e, "despawned");
    let a = streamer(&mut e.app, "a", [0.0, 0.1], json!({"effect": "arc", "on": true}));
    run(&mut e, 30);
    call(&mut e.app, "entity.remove", json!({"entity": a, "components": ["effect.Stream"]}));
    silent_after(&mut e, "component removed");
    call(&mut e.app, "entity.set", json!({"entity": a, "components": {"effect.Stream": {"effect": "arc", "on": true}}}));
    run(&mut e, 30);
    switch(&mut e.app, a, "/effect", json!("impact_metal"));
    silent_after(&mut e, "an effect without a loop");
    switch(&mut e.app, a, "/effect", json!("arc"));
    run(&mut e, 30);
    // Far away: the listener's range is the end of it; nearer again it is back, quieter
    // with the distance.
    let near = rms_of(&run(&mut e, 30));
    call(&mut e.app, "entity.patch", json!({"entity": a, "component": "core.Transform2D", "pointer": "/pos", "value": [1000.0, 0.1]}));
    silent_after(&mut e, "out of earshot");
    let row = stream_of(&mut e.app, a);
    assert_eq!(
        (s(&row["loop"]["state"]), s(&row["loop"]["would"]), f(&row["loop"]["gain"])),
        ("out_of_earshot", "out_of_earshot", 0.0),
        "{row}"
    );
    let ears = call(&mut e.app, "world.query", json!({"with": ["audio.Listener"], "include": ["audio.Listener", "core.Transform2D"]}));
    let l = &ears["entities"][0]["components"];
    let (range, inner, at) = (
        f(&l["audio.Listener"]["range"]),
        f(&l["audio.Listener"]["inner"]),
        [f(&l["core.Transform2D"]["pos"][0]), f(&l["core.Transform2D"]["pos"][1])],
    );
    // Straight above the listener: no pan, which would halve what one channel of two hears.
    let half = [at[0], at[1] + 0.5 * (inner + range)];
    call(&mut e.app, "entity.patch", json!({"entity": a, "component": "core.Transform2D", "pointer": "/pos", "value": half}));
    run(&mut e, 30);
    let far = rms_of(&run(&mut e, 30));
    let gain = f(&stream_of(&mut e.app, a)["loop"]["gain"]);
    eprintln!("LOOP an arc at the listener {near:.4} rms; half way to the end of its range (gain {gain:.3}) {far:.4}");
    assert!(gain > 0.05 && gain < 0.95 && far > 0.0, "{gain}");
    assert!(
        (far / near - f64::from(gain)).abs() < 0.1 * f64::from(gain),
        "heard at the listener's gain for its place: {far} / {near} against {gain}"
    );
}

// ------------------------------------------------------------------------------------ the start sound

/// The effect's `sound` is played once when a stream is seen to turn on, at the stream's
/// strength, and never by the bursts the stream emits; a stream that goes on running plays
/// it no more, one that is switched off and on plays it again.
#[test]
fn the_start_sound_is_played_once_when_a_stream_turns_on() {
    let heard_at_start = |start: bool| {
        let mut e = workshop();
        define_weld(&mut e.app, start);
        let from = last(&mut e.app);
        let a = streamer(&mut e.app, "welder", [0.0, 0.1], json!({"effect": "weld", "rate": 30.0, "strength": 0.8}));
        let played = u(&status(&mut e.app)["stats"]["played"]);
        switch(&mut e.app, a, "/on", json!(true));
        let x = run(&mut e, 120);
        let starts: Vec<Value> = bursts_after(&mut e.app, from);
        // The bursts a stream emits are not listed: the only one is its start.
        assert_eq!(starts.len(), 1, "{starts:?}");
        let b = &starts[0];
        assert_eq!(
            (s(&b["source"]), s(&b["effect"]), ent(&b["entity"]), f(&b["strength"]), u(&b["particles"])),
            ("stream_start", "weld", a, 0.8, 0),
            "{b}"
        );
        assert_eq!(s(&b["outcome"]), if start { "played" } else { "silent" }, "{b}");
        let st = stats(&mut e.app);
        assert_eq!(
            (u(&st["streams"]["started"]), u(&st["streams"]["emissions"]), u(&st["effects"]["weld"]["streamed"])),
            (1, 60, 60),
            "{st}"
        );
        assert_eq!(u(&st["effects"]["weld"]["played"]), u64::from(start), "{st}");
        // The mixer started the loop, and the start sound if there is one: nothing else in 2 s.
        let au = status(&mut e.app);
        assert_eq!((u(&au["stats"]["played"]) - played, u(&au["stats"]["held_started"])), (1 + u64::from(start), 1), "{au}");
        (e, a, x)
    };
    let (mut e, a, with) = heard_at_start(true);
    let (_, _, without) = heard_at_start(false);
    let (first, alone) = (rms_of(&with[..RATE / 10]), rms_of(&without[..RATE / 10]));
    let (later, later_alone) = (rms_of(&with[RATE..]), rms_of(&without[RATE..]));
    eprintln!(
        "START the first tenth of a second with the start sound {first:.4} rms, without {alone:.4}; the second second {later:.4} and {later_alone:.4}"
    );
    assert!(first > 1.3 * alone, "the start is heard over the loop: {first} against {alone}");
    assert_eq!(later.to_bits(), later_alone.to_bits(), "after it has ended there is the loop alone, the same samples");
    // Off and on again: once more.
    let from = last(&mut e.app);
    switch(&mut e.app, a, "/on", json!(false));
    run(&mut e, 20);
    switch(&mut e.app, a, "/on", json!(true));
    run(&mut e, 60);
    // A change of what it is at, how strong and how fast is no start.
    switch(&mut e.app, a, "/strength", json!(0.5));
    switch(&mut e.app, a, "/rate", json!(60.0));
    run(&mut e, 30);
    let starts = bursts_after(&mut e.app, from);
    assert_eq!(starts.len(), 1, "{starts:?}");
    assert_eq!(
        (s(&starts[0]["source"]), s(&starts[0]["outcome"]), f(&starts[0]["strength"])),
        ("stream_start", "played", 0.8),
        "{starts:?}"
    );
    assert_eq!(u(&stats(&mut e.app)["streams"]["started"]), 2);
    // One that is on when it is made starts too; one whose effect nobody has starts nothing
    // that is heard.
    let from = last(&mut e.app);
    streamer(&mut e.app, "second", [0.05, 0.1], json!({"effect": "weld", "on": true}));
    streamer(&mut e.app, "nobody", [0.05, 0.1], json!({"effect": "nobody_has_it", "on": true}));
    run(&mut e, 10);
    let starts = bursts_after(&mut e.app, from);
    let got: Vec<(&str, &str, &str)> = starts.iter().map(|b| (s(&b["source"]), s(&b["effect"]), s(&b["outcome"]))).collect();
    assert_eq!(got, [("stream_start", "weld", "played"), ("stream_start", "nobody_has_it", "unknown")], "{starts:?}");
}

// ------------------------------------------------------------------------------------ the drive

/// The drive of a stream moves its loop: the pitch and the volume go from the first of their
/// two ends to the second with the level, which is the number the pointer finds times the
/// scale. Measured: the strongest line of the hum and its rms.
#[test]
fn a_drive_raises_the_pitch_and_the_level_of_a_hum() {
    let mut e = workshop();
    let drive = json!({"component": "core.Transform2D", "pointer": "/rot", "scale": 0.5, "pitch": [0.5, 2.0], "volume": [0.4, 1.0]});
    let a = streamer(&mut e.app, "motor", [0.0, 0.1], json!({"effect": "motor_hum", "on": true, "pitch": 1.2, "drive": drive}));
    let volume = f(&call(&mut e.app, "effect.info", json!({"name": "motor_hum"}))["loop"]["volume"]);
    let mut heard = Vec::new();
    for (rot, level) in [(0.0f32, 0.0f32), (1.0, 0.5), (2.0, 1.0), (-2.0, 1.0), (50.0, 1.0), (0.5, 0.25)] {
        call(&mut e.app, "entity.patch", json!({"entity": a, "component": "core.Transform2D", "pointer": "/rot", "value": rot}));
        run(&mut e, 20);
        let x = run(&mut e, 60);
        let (line, _) = pitch_of(&x);
        let row = stream_of(&mut e.app, a);
        let (want_pitch, want_volume) = (1.2 * (0.5 + 1.5 * level), volume * (0.4 + 0.6 * level));
        assert!(
            (f(&row["drive"]["level"]) - level).abs() < 1e-6
                && (f(&row["loop"]["pitch"]) - want_pitch).abs() < 1e-5
                && (f(&row["loop"]["volume"]) - want_volume).abs() < 1e-6,
            "{row}"
        );
        // The hum is 100 Hz at pitch 1; the spectrum of one second resolves 0.73 Hz.
        assert!(
            (line - 100.0 * f64::from(want_pitch)).abs() < 1.5,
            "rot {rot}: the strongest line is at {line} Hz, {} expected",
            100.0 * want_pitch
        );
        heard.push((rot, level, line, rms_of(&x)));
    }
    eprintln!("DRIVE (number, level, strongest line Hz, rms): {heard:?}");
    // The level of the sound follows the volume's two ends: 0.4 at rest, 1 at full.
    let (rest, half, full) = (heard[0].3, heard[1].3, heard[2].3);
    assert!((rest / full - 0.4).abs() < 0.03 && (half / full - 0.7).abs() < 0.03, "{rest} {half} {full}");
    assert_eq!(u(&stats(&mut e.app)["streams"]["drive_faults"]), 0);
    // A drive that finds no number is level 0, counted in every frame that holds the loop,
    // with one warning for its component and pointer, however many frames and streams.
    let cursor = call(&mut e.app, "log.tail", json!({"limit": 1}))["cursor"].as_u64().unwrap_or(0);
    switch(&mut e.app, a, "/drive/pointer", json!("/nothing"));
    let drive = json!({"component": "core.Transform2D", "pointer": "/nothing"});
    streamer(&mut e.app, "another", [0.05, 0.1], json!({"effect": "motor_hum", "on": true, "strength": 0.0, "drive": drive}));
    let other = streamer(&mut e.app, "third", [0.05, 0.1], json!({"effect": "arc", "on": true, "strength": 0.001, "drive": drive}));
    run(&mut e, 20);
    let x = run(&mut e, 60);
    assert!(
        (pitch_of(&x).0 - 60.0).abs() < 1.5 && (rms_of(&x) / rest - 1.0).abs() < 0.05,
        "the first of the two ends: {:?}, rms {} against {rest}",
        pitch_of(&x),
        rms_of(&x)
    );
    // Two loops are held with it (the one at strength 0 is silent: its drive is not read).
    assert_eq!(u(&stats(&mut e.app)["streams"]["drive_faults"]), 2 * 80);
    assert_eq!(s(&stream_of(&mut e.app, other)["drive"]["fault"]), "nothing is at '/nothing' in core.Transform2D");
    let warned = |app: &mut App| {
        let r = call(app, "log.tail", json!({"level": "warn", "after": cursor, "limit": 1000}));
        r["records"].as_array().unwrap().iter().filter(|r| r["target"] == "effect").map(|r| s(&r["msg"]).to_string()).collect::<Vec<_>>()
    };
    let said = warned(&mut e.app);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("nothing is at '/nothing' in core.Transform2D") && said[0].contains("effect.streams"), "{said:?}");
    // Another pointer is another warning.
    switch(&mut e.app, a, "/drive/component", json!("no.Such"));
    run(&mut e, 5);
    let said = warned(&mut e.app);
    assert!(said.len() == 2 && said[1].contains("no component is called 'no.Such'"), "{said:?}");
}

/// A gear on a motor that hums by how fast it turns: the hum of the faster one is higher,
/// by what its angular velocity says.
#[test]
fn a_gear_that_turns_faster_hums_higher() {
    let mut e = workshop();
    let mut lines = Vec::new();
    for (i, speed) in [2.0f32, 8.0].iter().enumerate() {
        let at = [-0.1 + 0.2 * i as f32, 0.12];
        let gear = ent(&call(&mut e.app, "build.spawn", json!({"kind": "gear_12", "pos": at, "layer": 1}))["entity"]);
        call(&mut e.app, "build.axle", json!({"at": at, "motor": true, "speed": speed}));
        let drive = json!({"component": "physics.Velocity", "pointer": "/angvel", "scale": 0.1, "pitch": [0.6, 1.8], "volume": [0.4, 1.0]});
        call(
            &mut e.app,
            "entity.set",
            json!({"entity": gear, "components": {"effect.Stream": {"effect": "motor_hum", "on": true, "drive": drive}}}),
        );
        // A kind has no physics.Velocity (physics writes it back only where it is): the
        // drive says so until the gear has one.
        assert_eq!(s(&stream_of(&mut e.app, gear)["drive"]["fault"]), "the entity has no physics.Velocity");
        call(&mut e.app, "entity.set", json!({"entity": gear, "components": {"physics.Velocity": {"linvel": [0.0, 0.0], "angvel": 0.0}}}));
        run(&mut e, 60);
        let x = run(&mut e, 60);
        let row = stream_of(&mut e.app, gear);
        let level = f(&row["drive"]["level"]);
        let (line, _) = pitch_of(&x);
        assert!((level - 0.1 * speed).abs() < 0.02, "the gear turns at {speed} rad/s: {row}");
        assert!((line - 100.0 * f64::from(0.6 + 1.2 * level)).abs() < 2.0, "{line} Hz at level {level}");
        lines.push(line);
        switch(&mut e.app, gear, "/on", json!(false));
        run(&mut e, 30);
    }
    eprintln!("GEAR the hum of a gear at 2 rad/s {:.1} Hz, at 8 rad/s {:.1} Hz", lines[0], lines[1]);
    assert!(lines[1] > 1.5 * lines[0], "{lines:?}");
}

// ------------------------------------------------------------------------------------ paused, restored

/// While the simulation is paused no loop is held: it fades out and the world is silent, and
/// `effect.streams` says that it is paused and that the loop would be held. Resumed, it is
/// heard again, and nothing was seen to turn on.
#[test]
fn a_paused_world_is_silent_and_says_why() {
    let mut e = workshop();
    define_weld(&mut e.app, true);
    let a = streamer(&mut e.app, "welder", [0.0, 0.1], json!({"effect": "weld", "on": true, "rate": 60.0}));
    run(&mut e, 60);
    let steady = rms_of(&run(&mut e, 60));
    let (played, hash) = (u(&status(&mut e.app)["stats"]["played"]), e.app.state_hash_hex());
    call(&mut e.app, "sim.pause", json!({}));
    let y = run(&mut e, 60);
    assert!(peak_of(&y[..FRAME]) > 0.0);
    assert_eq!(peak_of(&y[(0.08 * RATE as f64) as usize + 480..]), 0.0, "a paused world is silent once the loop has faded (0.08 s)");
    assert_eq!(e.app.state_hash_hex(), hash, "and stands still");
    let all = call(&mut e.app, "effect.streams", json!({}));
    // (The workshop's torch has an arc too, off: its row is listed first.)
    let row = &stream_of(&mut e.app, a);
    assert_eq!((&all["paused"], u(&all["held"]), u(&all["on"])), (&json!(true), 0, 1), "{all}");
    assert_eq!((s(&row["loop"]["state"]), s(&row["loop"]["would"]), row["loop"].get("voice")), ("paused", "held", None), "{row}");
    // Stepped while paused (an agent's sim.step, a fast-forward): ticks, particles, no loop.
    let emitted = u(&stream_of(&mut e.app, a)["emissions"]);
    step(&mut e.app, 30);
    assert_eq!(peak_of(&run(&mut e, 10)), 0.0, "stepping a paused world holds no loop");
    assert_eq!(u(&stream_of(&mut e.app, a)["emissions"]), emitted + 30);
    // Resumed: heard again at its level, without a start.
    call(&mut e.app, "sim.resume", json!({}));
    run(&mut e, 30);
    let again = rms_of(&run(&mut e, 60));
    eprintln!("PAUSED the arc before the pause {steady:.4} rms, after it {again:.4}");
    assert!((again / steady - 1.0).abs() < 0.2, "{again} against {steady}");
    assert_eq!(s(&stream_of(&mut e.app, a)["loop"]["state"]), "held");
    assert_eq!(u(&stats(&mut e.app)["streams"]["started"]), 1, "it was on all the time");
    let au = status(&mut e.app);
    assert_eq!((u(&au["stats"]["played"]) - played, u(&au["stats"]["held_started"])), (1, 2), "one more voice, the loop's: {au}");
    // Without an audio runtime there is nothing to hold, and the row says so.
    drop(e.app.world.take_runtime::<gv_audio::AudioRuntime>());
    assert_eq!(e.frame(TICK), Step::Continue);
    let all = call(&mut e.app, "effect.streams", json!({}));
    let row = stream_of(&mut e.app, a);
    assert_eq!((s(&all["audio"]), s(&row["loop"]["state"]), s(&row["loop"]["would"])), ("absent", "no_audio", "held"), "{all}");
}

/// A world restored with a stream that is on: the loop is heard again (a new voice, at the
/// same level), and the start sound is not played a second time.
#[test]
fn a_restored_stream_is_heard_again_without_a_second_start_sound() {
    let mut e = workshop();
    define_weld(&mut e.app, true);
    let from = last(&mut e.app);
    let a = streamer(&mut e.app, "welder", [0.0, 0.1], json!({"effect": "weld", "on": true, "rate": 30.0}));
    run(&mut e, 60);
    call(&mut e.app, "snapshot.save", json!({"slot": "burning"}));
    let (tick, hash) = (e.app.world.tick, e.app.state_hash_hex());
    let before = run(&mut e, 60);
    let later = e.app.state_hash_hex();
    let au = status(&mut e.app);
    let (played, voices) = (u(&au["stats"]["played"]), u(&au["stats"]["held_started"]));
    assert_eq!(bursts_after(&mut e.app, from).iter().filter(|b| b["source"] == "stream_start" && b["outcome"] == "played").count(), 1);
    call(&mut e.app, "snapshot.load", json!({"slot": "burning"}));
    assert_eq!((e.app.world.tick, e.app.state_hash_hex()), (tick, hash));
    let after = run(&mut e, 60);
    assert_eq!(e.app.state_hash_hex(), later, "the same second of the world");
    // Heard again within the fade-in of a new voice, at the level it had.
    let (was, is) = (rms_of(&before[RATE / 2..]), rms_of(&after[RATE / 2..]));
    assert!(peak_of(&after[..2 * FRAME]) > 0.0, "heard in the first frames after the restore");
    eprintln!("RESTORE the arc before the restore {was:.4} rms, after it {is:.4}");
    assert!((is / was - 1.0).abs() < 0.2, "{is} against {was}");
    let au = status(&mut e.app);
    assert_eq!(
        (u(&au["stats"]["played"]) - played, u(&au["stats"]["held_started"]) - voices),
        (1, 1),
        "one new voice, the loop's, and no start sound: {au}"
    );
    let st = stats(&mut e.app);
    assert_eq!(u(&st["streams"]["started"]), 1, "{st}");
    assert!(bursts_after(&mut e.app, 0).iter().all(|b| b["source"] != "stream_start"), "nothing was seen to turn on");
    assert_eq!((s(&stream_of(&mut e.app, a)["loop"]["state"]), u(&stream_of(&mut e.app, a)["emissions"])), ("held", 30));
}

// ------------------------------------------------------------------------------------ many

/// Twenty streams that run at once: sixteen have a voice (the cap of held loops), the others
/// are said to be capped; together they are held to the level budget, so the mix of all of
/// them with hits on the bench stays under the knee of the limiter (0.75), where the mixer
/// changes nothing.
#[test]
fn twenty_streams_keep_the_cap_and_the_mix_stays_under_the_knee() {
    let mut e = workshop();
    let made: Vec<Entity> = (0..20)
        .map(|i| {
            let at = [-0.19 + 0.02 * i as f32, 0.06 + 0.01 * (i % 3) as f32];
            let effect = if i % 4 == 3 { "motor_hum" } else { "arc" };
            streamer(&mut e.app, "s", at, json!({"effect": effect, "on": true, "rate": 60.0, "strength": 1.0 - 0.01 * i as f32}))
        })
        .collect();
    run(&mut e, 60);
    let (peak_alone, rms_alone, _) = run_out(&mut e, 60);
    let all = call(&mut e.app, "effect.streams", json!({}));
    let rows = all["streams"].as_array().unwrap();
    let state = |name: &str| rows.iter().filter(|r| r["loop"]["state"] == name).count();
    // The twenty and the workshop torch's arc, off (stage 7).
    assert_eq!((u(&all["total"]), u(&all["on"]), u(&all["held"]), u(&all["max_held"])), (21, 20, 16, 16), "{all}");
    assert_eq!((state("held"), state("capped")), (16, 4), "{rows:?}");
    // The quietest are the ones without a voice: four of the five hums (0.096 × their strength
    // against the arcs' 0.16).
    let capped: Vec<Entity> = rows.iter().filter(|r| r["loop"]["state"] == "capped").map(|r| ent(&r["entity"])).collect();
    assert_eq!(capped, [made[7], made[11], made[15], made[19]], "{rows:?}");
    let au = status(&mut e.app);
    assert_eq!((u(&au["held"]["keys"]), u(&au["held"]["voices"]), u(&au["held"]["max_voices"])), (20, 16, 16), "{au}");
    // The budget: what the sixteen ask for together, and what they are held at.
    let asked = f(&all["asked"]);
    let held: f32 = rows.iter().filter(|r| r["loop"]["state"] == "held").map(|r| f(&r["loop"]["volume"]) * f(&r["loop"]["gain"])).sum();
    assert!(asked > 2.2 && (f(&all["budget"]) - 0.75).abs() < 1e-6 && (held - 0.75).abs() < 1e-3, "asked {asked}, held {held}: {all}");
    assert_eq!(f(&all["budget"]), gravivarg::effect::stream::LOOP_BUDGET);
    assert!(peak_alone < 0.45, "twenty streams alone: {peak_alone}");
    // With hits: marbles, weights and a gear dropped on the bench under them, then a marble
    // destroyed.
    let from = last(&mut e.app);
    let spawn = |app: &mut App, kind: &str, at: [f32; 2], layer: i32| {
        ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer, "force": true}))["entity"])
    };
    let mut marble = None;
    for i in 0..12 {
        let kind = ["marble", "weight", "marble", "gear_12"][i % 4];
        let part = spawn(&mut e.app, kind, [-0.2 + 0.035 * i as f32, 0.15 + 0.01 * (i % 2) as f32], 2 + (i % 3) as i32);
        marble = marble.or((kind == "marble").then_some(part));
    }
    let first = run_out(&mut e, 50);
    call(&mut e.app, "body.destroy", json!({"entity": marble.unwrap()}));
    let then = run_out(&mut e, 100);
    let (peak, rms, clipped) = (first.0.max(then.0), ((first.1.powi(2) + 2.0 * then.1.powi(2)) / 3.0).sqrt(), first.2 + then.2);
    let bursts = bursts_after(&mut e.app, from);
    let played = bursts.iter().filter(|b| b["outcome"] == "played").count();
    let frames_with_three = {
        let mut by_tick = std::collections::BTreeMap::new();
        for b in bursts.iter().filter(|b| b["outcome"] == "played") {
            *by_tick.entry(u(&b["tick"])).or_insert(0) += 1;
        }
        by_tick.values().filter(|n| **n >= 3).count()
    };
    let st = status(&mut e.app);
    eprintln!(
        "TWENTY streams (15 arcs, 5 hums) ask for {asked:.2}, are held at {held:.3}: peak {peak_alone:.3}, rms {rms_alone:.4}; with {played} sounds of hits ({frames_with_three} frames with three or more) and a marble destroyed: peak {peak:.3}, rms {rms:.4}, clipped {clipped}"
    );
    assert!(played >= 6 && frames_with_three >= 1, "{played} sounds, {frames_with_three} frames with three: {bursts:?}");
    assert!(peak > peak_alone && peak < 0.75, "the mix stays under the knee of the limiter: {peak}");
    assert_eq!((clipped, u(&st["mixer"]["clipped"])), (0, 0));
    assert!(u(&st["stats"]["held_capped"]) > 0 && u(&st["held"]["voices"]) == 16, "{st}");
    // The particles of twenty streams at 60 a second are bounded like any others.
    let p = stats(&mut e.app)["particles"].clone();
    assert!(u(&p["stream_records"]) == u(&p["max_records"]) && u(&p["records_dropped"]) > 0, "{p}");
    // And the hits under them were seen: the streams do not take the records of other bursts.
    assert!(bursts.iter().any(|b| b["source"] == "impact" && u(&b["particles"]) > 0), "{bursts:?}");
}

/// The heaps of tests/effect_sound.rs (thirty parts at once; thirty weights one after the
/// other, the loudest of them) under twenty streams that run: the mix stays under the knee
/// of the limiter (0.75) and no sample is over full scale. Measured: 0.549 and 0.729 (the
/// heaps alone: 0.492 and 0.656), so the second has 0.02 to spare: twenty loops at their
/// budget and the loudest heap is where the limiter begins.
#[test]
fn heaps_under_twenty_streams_stay_under_the_knee() {
    let kinds = ["weight", "marble", "gear_12", "block", "wheel", "drum", "screw", "rod_5", "gear_20", "anchor"];
    for scene in ["thirty mixed parts at once", "thirty weights, one after the other"] {
        let mut peaks = Vec::new();
        for streams in [false, true] {
            let mut e = workshop();
            if streams {
                for i in 0..20 {
                    let at = [-0.19 + 0.02 * i as f32, 0.06 + 0.01 * (i % 3) as f32];
                    streamer(
                        &mut e.app,
                        "s",
                        at,
                        json!({"effect": if i % 4 == 3 { "motor_hum" } else { "arc" }, "on": true, "rate": 60.0}),
                    );
                }
                run(&mut e, 60);
            }
            for i in 0..30usize {
                let x = -0.22 + 0.44 * (i % 10) as f32 / 9.0;
                let (kind, at, layer) = if scene.ends_with("at once") {
                    (kinds[i % 10], [x, 0.10 + 0.05 * (i / 10) as f32], 1)
                } else {
                    ("weight", [x, 0.12 + 0.05 * (i / 10) as f32 + 0.004 * (i % 10) as f32], 1 + (i / 10) as i32)
                };
                call(&mut e.app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer, "force": true}));
            }
            peaks.push(run_out(&mut e, 180));
        }
        eprintln!(
            "HEAP {scene}: alone peak {:.3} rms {:.4}; under twenty streams peak {:.3} rms {:.4}",
            peaks[0].0, peaks[0].1, peaks[1].0, peaks[1].1
        );
        assert!(peaks[1].0 > peaks[0].0 && peaks.iter().all(|p| p.0 < 0.75 && p.2 == 0), "{scene}: {peaks:?}");
    }
}

/// Four arcs fit into the budget as they are (4 x 0.16 = 0.64): nothing is held quieter
/// until what is held adds up to more than 0.75.
#[test]
fn the_level_budget_leaves_a_few_loops_alone() {
    let mut e = workshop();
    let volume = f(&call(&mut e.app, "effect.info", json!({"name": "arc"}))["loop"]["volume"]);
    assert_eq!(volume, 0.16);
    let arc = streamer(&mut e.app, "arc", [0.0, 0.1], json!({"effect": "arc", "on": true}));
    run(&mut e, 30);
    let one = rms_of(&run(&mut e, 60));
    let all = call(&mut e.app, "effect.streams", json!({}));
    assert_eq!((f(&all["asked"]), f(&all["budget"]), f(&stream_of(&mut e.app, arc)["loop"]["volume"])), (volume, 0.75, volume), "{all}");
    // A second one at half strength: 0.24 together, as asked.
    let second = streamer(&mut e.app, "arc2", [0.05, 0.1], json!({"effect": "arc", "on": true, "strength": 0.5, "pitch": 1.3}));
    run(&mut e, 30);
    assert_eq!(
        (f(&stream_of(&mut e.app, arc)["loop"]["volume"]), f(&stream_of(&mut e.app, second)["loop"]["volume"])),
        (volume, 0.5 * volume)
    );
    // Four at full strength ask for 0.64: as asked.
    switch(&mut e.app, second, "/strength", json!(1.0));
    let more: Vec<Entity> = (0..3)
        .map(|i| {
            let on = i < 2;
            streamer(&mut e.app, "arc3", [0.0, 0.1], json!({"effect": "arc", "on": on, "pitch": 0.8 + 0.1 * i as f32}))
        })
        .collect();
    run(&mut e, 30);
    let all = call(&mut e.app, "effect.streams", json!({}));
    assert!((f(&all["asked"]) - 4.0 * volume).abs() < 1e-6, "{all}");
    for stream in [arc, second, more[0], more[1]] {
        assert_eq!(f(&stream_of(&mut e.app, stream)["loop"]["volume"]), volume);
    }
    // A fifth: they ask for 0.8 and every one is held at 0.75 / 0.8 of what it asks.
    switch(&mut e.app, more[2], "/on", json!(true));
    run(&mut e, 30);
    let five = rms_of(&run(&mut e, 60));
    let all = call(&mut e.app, "effect.streams", json!({}));
    assert!((f(&all["asked"]) - 5.0 * volume).abs() < 1e-6, "{all}");
    for stream in [arc, second, more[0], more[1], more[2]] {
        let held = f(&stream_of(&mut e.app, stream)["loop"]["volume"]);
        assert!((held - 0.75 / 5.0).abs() < 1e-6, "{held}: {all}");
    }
    // Five that are not in step (their pitches differ) at 0.15 each: between what five
    // strangers add up to (sqrt 5 of one) and what five in step would (5 of one), each at
    // 0.15 / 0.16 of the one that was alone.
    eprintln!("BUDGET one arc {one:.4} rms; five that ask for 0.8 together, held at 0.75: {five:.4}");
    let each = one * 0.15 / 0.16;
    assert!(five > 0.8 * 5f64.sqrt() * each && five < 5.0 * each, "{five} against {one}");
}

// ------------------------------------------------------------------------------------ golden

/// What a fixed second and a half of streams sounds like: an arc switched on and off, a hum
/// whose drive rises. The hash of everything the mixer played, the frames with sound in
/// them, the peak. The same natively and in wasm.
const GOLDEN_LOOPS: (&str, usize, &str) = ("edc180b02304f388", 90, "0.0727");

#[test]
fn golden_render_of_running_streams() {
    let mut e = workshop();
    let arc = streamer(&mut e.app, "arc", [0.1, 0.05], json!({"effect": "arc", "rate": 60.0, "dir": [0.3, 1.0]}));
    let drive = json!({"component": "core.Transform2D", "pointer": "/rot", "scale": 0.5, "pitch": [0.6, 1.8], "volume": [0.4, 1.0]});
    let hum = streamer(&mut e.app, "hum", [-0.15, 0.1], json!({"effect": "motor_hum", "on": true, "drive": drive}));
    let (mut h, mut loud, mut peak): (u64, usize, f32) = (0xcbf2_9ce4_8422_2325, 0, 0.0);
    for frame in 0..90 {
        match frame {
            10 => switch(&mut e.app, arc, "/on", json!(true)),
            60 => switch(&mut e.app, arc, "/on", json!(false)),
            _ => {}
        }
        if frame >= 20 {
            let rot = 0.03 * (frame - 20) as f32;
            call(&mut e.app, "entity.patch", json!({"entity": hum, "component": "core.Transform2D", "pointer": "/rot", "value": rot}));
        }
        assert_eq!(e.frame(TICK), Step::Continue);
        let r = call(&mut e.app, "audio.render_offline", json!({"seconds": 1.0 / 60.0, "channels": 2}));
        assert_eq!((u(&r["frames"]), u(&r["clipped"])), (800, 0), "{r}");
        for byte in s(&r["hash"]).bytes() {
            h = (h ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        loud += usize::from(f(&r["rms"]) > 0.0);
        peak = peak.max(f(&r["peak"]));
    }
    let got = (format!("{h:016x}"), loud, format!("{peak:.4}"));
    eprintln!("GOLDEN loops {got:?}");
    assert_eq!((got.0.as_str(), got.1, got.2.as_str()), GOLDEN_LOOPS);
}

// ------------------------------------------------------------------------------------ measure

/// Prints what the shipped loops are (run with `-- --ignored --nocapture`): the numbers of
/// docs/systems/effect.md, "Measured".
#[test]
#[ignore = "prints a table; nothing is asserted that the other tests do not"]
fn measure_the_shipped_loops() {
    let mut e = workshop();
    for effect in ["arc", "motor_hum", "screw_drive"] {
        let info = call(&mut e.app, "effect.info", json!({"name": effect}));
        let a = streamer(&mut e.app, effect, [0.0, 0.1], json!({"effect": effect, "on": true}));
        run(&mut e, 30);
        let x = run(&mut e, 180);
        assert!(f(&info["loop"]["volume"]) > 0.0);
        let (line, centroid) = pitch_of(&x);
        eprintln!(
            "LOOP {effect}: volume {} peak {:.4} rms {:.4} strongest line {line:.1} Hz centroid {centroid:.0} Hz ({})",
            info["loop"]["volume"],
            peak_of(&x),
            rms_of(&x),
            stream_of(&mut e.app, a)["loop"]
        );
        switch(&mut e.app, a, "/on", json!(false));
        run(&mut e, 30);
    }
}
