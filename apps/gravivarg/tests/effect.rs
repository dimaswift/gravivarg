//! Effects (docs/systems/effect.md): the table, bursts, the pool, what hits and destruction
//! sound like. Driven through the engine API on a paused nogpu engine with the repo packages.
//! Runs natively and as wasm under node (`cargo wtest -p gravivarg`): counts, strengths and
//! the golden render must be the same in both.
use gv_core::{ApiError, App, Entity, Stage, Value, codes, json};
use gv_engine::{Engine, EngineConfig, Step};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const DT: f64 = 1.0 / 60.0;

fn packages() -> PathBuf {
    PathBuf::from(format!("{}/../../packages", env!("CARGO_MANIFEST_DIR")))
}

/// An empty folder for this test's packages (one per test and per target: tests run side by
/// side, and natively and under node at once).
fn tmp(name: &str) -> PathBuf {
    let target = if cfg!(target_os = "emscripten") { "wasm" } else { "native" };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gravivarg_effect").join(target).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

/// `<root>/<id>/`: a package that depends on core, with `files` (paths relative to it).
fn package(root: &Path, id: &str, files: &[(&str, String)]) {
    let dir = root.join(id);
    write(&dir.join("package.toml"), &format!("[package]\nid = \"{id}\"\nversion = \"1.0.0\"\n\n[dependencies]\ncore = \">=0.1\"\n"));
    for (rel, text) in files {
        write(&dir.join(rel), text);
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&src, &dst);
        } else {
            std::fs::write(&dst, std::fs::read(&src).unwrap()).unwrap();
        }
    }
}

fn config(roots: &[PathBuf], scene: Option<&str>) -> EngineConfig {
    let roots: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
    let mut args: Vec<String> = ["--mode=nogpu", "--audio=off", "--paused", "--log=off"].iter().map(|s| s.to_string()).collect();
    args.push(format!("--packages={}", roots.join(",")));
    args.extend(scene.map(|s| format!("--scene={s}")));
    let mut cfg = EngineConfig::from_args_and_env(&args, &|_| None).unwrap();
    gravivarg::configure(&mut cfg);
    cfg
}

/// Frames until the content is loaded (a paused engine: no tick runs).
fn wait(e: &mut Engine, scene: Option<&str>) {
    for i in 0..500 {
        assert_eq!(e.frame(DT), Step::Continue);
        let ready = scene == Some("none") || !e.app.world.find_by_name("bench").is_empty();
        if i > 2 && ready && call(&mut e.app, "assets.stats", json!({}))["sim_pending"].as_u64() == Some(0) {
            break;
        }
    }
}

fn load(e: &mut Engine, scene: Option<&str>) {
    wait(e, scene);
    assert_eq!(e.app.world.tick, 0, "paused: no ticks before the test steps");
}

/// Paused nogpu engine set up like the game executable over the package folders `roots`,
/// loaded. `scene`: None = the workshop, "none" = an empty world. `more` adds to the app after
/// the game's plugins.
fn engine_from(roots: &[PathBuf], scene: Option<&str>, more: impl FnOnce(&mut App) + 'static) -> Engine {
    let cfg = config(roots, scene);
    let boots = cfg.scene.clone();
    let mut e = Engine::new(cfg, move |app| {
        gravivarg::add_plugins_for(app, "test", boots.as_deref());
        more(app);
    });
    e.app.world.insert_runtime(gv_persist::Persist::new(Box::new(gv_persist::MemoryStorage::new())));
    load(&mut e, scene);
    e
}

fn engine_with(scene: Option<&str>, more: impl FnOnce(&mut App) + 'static) -> Engine {
    engine_from(&[packages()], scene, more)
}

/// The repo's packages with the package folders `roots` on top.
fn engine_over(roots: &[&Path], scene: Option<&str>) -> Engine {
    let mut all = vec![packages()];
    all.extend(roots.iter().map(|r| r.to_path_buf()));
    engine_from(&all, scene, |_| {})
}

fn engine(scene: Option<&str>) -> Engine {
    engine_with(scene, |_| {})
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

fn spawn(app: &mut App, kind: &str, at: [f32; 2], layer: i32) -> Entity {
    ent(&call(app, "build.spawn", json!({"kind": kind, "pos": at, "layer": layer}))["entity"])
}

/// Every burst `effect.recent` still holds, oldest first.
fn recent(app: &mut App) -> Vec<Value> {
    call(app, "effect.recent", json!({"limit": 256}))["bursts"].as_array().unwrap().clone()
}

fn stats(app: &mut App) -> Value {
    call(app, "effect.stats", json!({}))
}

// ------------------------------------------------------------------------------------ measuring sound

/// Standard base64 (what `audio.render_offline {wav: true}` returns).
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

/// What the mixer plays in the next `seconds`, mono: the samples and the reply of
/// `audio.render_offline` (peak, rms, clipped, hash).
fn render(app: &mut App, seconds: f64) -> (Vec<f32>, Value) {
    let r = call(app, "audio.render_offline", json!({"seconds": seconds, "channels": 1, "wav": true}));
    let wav = gv_audio::sound::decode_wav(&base64(r["wav_base64"].as_str().unwrap())).unwrap();
    assert_eq!(wav.channels, 1);
    (wav.samples, r)
}

/// Power spectrum of `x` (bins 0..=n/2 of a radix-2 FFT of the zero-padded signal) and the
/// width of a bin in Hz at 48 kHz.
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
    ((0..=n / 2).map(|k| re[k] * re[k] + im[k] * im[k]).collect(), 48_000.0 / n as f64)
}

/// A sound in numbers: its peak, the seconds until it has fallen under 1 % of the peak for
/// good, its rms over that time, and its spectral centroid in Hz (the mean frequency weighted
/// by power).
#[derive(Debug, Clone, Copy)]
struct Heard {
    peak: f32,
    seconds: f64,
    rms: f64,
    centroid: f64,
}

fn heard(x: &[f32]) -> Heard {
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let end = x.iter().rposition(|v| v.abs() > peak * 0.01).map_or(0, |i| i + 1);
    let body = &x[..end];
    let rms = (body.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / body.len().max(1) as f64).sqrt();
    let (p, hz) = power_spectrum(body);
    let total: f64 = p.iter().sum::<f64>().max(1e-30);
    let centroid = p.iter().enumerate().map(|(k, v)| k as f64 * hz * v).sum::<f64>() / total;
    Heard { peak, seconds: end as f64 / 48_000.0, rms, centroid }
}

/// One frame of a paused engine: the sounds of the waiting bursts are started.
fn frame(e: &mut Engine) {
    assert_eq!(e.frame(DT), Step::Continue);
}

/// What one variant of an effect sounds like at `strength` and `pitch`, alone.
fn sound_of(e: &mut Engine, effect: &str, variant: usize, strength: f32, pitch: f32) -> (Heard, Value) {
    let info = call(&mut e.app, "effect.info", json!({"name": effect}));
    let sound = &info["sound"];
    let one = json!({"ref": sound["ref"][variant], "volume": sound["volume"], "pitch": sound["pitch"], "bus": sound["bus"]});
    call(&mut e.app, "effect.define", json!({"name": "probe", "sound": one}));
    call(&mut e.app, "audio.stop", json!({"all": true}));
    render(&mut e.app, 0.05);
    call(&mut e.app, "effect.emit", json!({"effect": "probe", "pos": [0.0, 0.12], "strength": strength, "pitch": pitch}));
    frame(e);
    let (x, r) = render(&mut e.app, 3.0);
    assert_eq!(r["voices_after"], 0, "{effect} is longer than 3 s");
    (heard(&x), r)
}

/// One part of `kind` let go `gap` above where it rests on the bench of the settled workshop
/// (snapshot slot "rest"): the speed it closes at (from its speed and height at the start of
/// the tick it touches in), its mass, and the strengths of its bursts.
fn let_go(app: &mut App, kind: &str, rest: f32, gap: f32) -> (f32, f32, Vec<f32>) {
    let height = |app: &App, e: Entity| app.world.get::<gv_core::Transform2D>(e).unwrap().pos[1];
    call(app, "snapshot.load", json!({"slot": "rest"}));
    let from = last(app);
    let part = ent(&call(app, "build.spawn", json!({"kind": kind, "pos": [0.0, rest + gap], "layer": 1, "force": true}))["entity"]);
    let mass = f(&call(app, "body.info", json!({"entity": part}))["mass"]);
    // The speed of the tick before and the height it ended at: when a tick falls less than
    // gravity alone would have it, the bench was touched in it.
    let (mut closing, mut before, mut y) = (f32::NAN, 0.0f32, height(app, part));
    for _ in 0..600 {
        step(app, 1);
        let now = height(app, part);
        let v = (now - y) * 60.0;
        if v > before - 0.008 {
            closing = (before * before + 2.0 * 0.981 * (y - rest).max(0.0)).sqrt();
            step(app, 30);
            break;
        }
        (before, y) = (v, now);
    }
    let mine = bursts_after(app, from).iter().filter(|b| b["entity"] == json!(part)).map(|b| f(&b["strength"])).collect();
    (closing, mass, mine)
}

/// The gaps of `slow_hits_are_weighed_whole_whichever_tick_they_land_in`: 1 to 200 mm, the
/// small ones a millimetre apart, so the contact starts at every phase of a tick.
fn hit_gaps() -> Vec<f32> {
    (1..=7).map(|i| i as f32 * 0.001).chain((4..=30).map(|i| i as f32 * 0.002)).chain([0.1, 0.2]).collect()
}

/// A hit is weighed whole whichever tick it lands in (effect.md, "Impacts": the rest of a hit
/// that straddles two ticks is added). A marble, a weight and a wheel let go 1 to 200 mm above
/// the bench (0.14 to 2 m/s): every one that closes at `HEARD_FROM` or faster is heard exactly
/// once, and the speed the rule made of it (its strength back to a speed) is within
/// `WEIGHED` of the speed it closed at. A slower one (down to `min_speed`, 0.1 m/s) is heard
/// once or not at all, and never weighed above the band.
#[test]
fn slow_hits_are_weighed_whole_whichever_tick_they_land_in() {
    /// From this closing speed on physics reports every hit (effect.md, "Known limits").
    const HEARD_FROM: f32 = 0.15;
    /// Weighed speed over closing speed.
    const WEIGHED: (f32, f32) = (0.85, 1.15);
    let mut e = workshop();
    let app = &mut e.app;
    call(app, "snapshot.save", json!({"slot": "rest"}));
    let mut wrong = Vec::new();
    let (mut lowest, mut highest, mut hits) = (f32::MAX, f32::MIN, 0);
    for kind in ["marble", "weight", "wheel"] {
        let rest = {
            call(app, "snapshot.load", json!({"slot": "rest"}));
            let part = spawn(app, kind, [0.0, 0.05], 1);
            step(app, 400);
            app.world.get::<gv_core::Transform2D>(part).unwrap().pos[1]
        };
        println!("| {kind} | gap mm | closes at m/s | weighed as m/s | ratio | strength | bursts of the part |");
        for gap in hit_gaps() {
            let (closing, mass, mine) = let_go(app, kind, rest, gap);
            let what = format!("{kind} let go {:.0} mm up, closing at {closing:.3} m/s", gap * 1000.0);
            if mine.len() > 1 {
                wrong.push(format!("{what}: heard {} times: {mine:?}", mine.len()));
            }
            let Some(strength) = mine.first().copied() else {
                println!("| {kind} | {:.0} | {closing:.3} | - | - | - | 0 |", gap * 1000.0);
                if closing >= HEARD_FROM {
                    wrong.push(format!("{what}: not heard"));
                }
                continue;
            };
            let weighed = strength * (2.0 * 0.006 / mass).sqrt();
            let ratio = weighed / closing;
            println!("| {kind} | {:.0} | {closing:.3} | {weighed:.3} | {ratio:.2} | {strength:.3} | {} |", gap * 1000.0, mine.len());
            hits += 1;
            if strength < 1.0 {
                (lowest, highest) = (lowest.min(ratio), highest.max(ratio));
                if !(WEIGHED.0..=WEIGHED.1).contains(&ratio) {
                    wrong.push(format!("{what}: weighed as {weighed:.3} m/s, {ratio:.2} of it"));
                }
            } else if weighed < WEIGHED.0 * closing.min((2.0 * 0.006 / mass).sqrt()) {
                wrong.push(format!("{what}: at full strength and weighed as {weighed:.3} m/s"));
            }
        }
    }
    println!("{hits} hits heard, weighed at {lowest:.3}..{highest:.3} of the speed they closed at");
    assert!(wrong.is_empty(), "{} of {hits} hits wrong:\n{}", wrong.len(), wrong.join("\n"));
    assert!(hits >= 80, "{hits}");
}

/// Tuning: every effect in numbers. `cargo test -p gravivarg --test effect measure_ -- --ignored --nocapture`.
#[test]
#[ignore]
fn measure_levels() {
    let mut e = engine(None);
    let list = call(&mut e.app, "effect.list", json!({}));
    println!("| effect | variant | strength | peak | rms | length s | centroid Hz |");
    for row in list["effects"].as_array().unwrap() {
        let name = row["name"].as_str().unwrap();
        for v in 0..row["variants"].as_u64().unwrap() as usize {
            for s in [0.2f32, 0.5, 1.0] {
                if v > 0 && s < 1.0 {
                    continue;
                }
                let (h, r) = sound_of(&mut e, name, v, s, 1.0);
                println!(
                    "| {name} | {v} | {s} | {:.3} | {:.4} | {:.3} | {:.0} | clipped {}",
                    h.peak, h.rms, h.seconds, h.centroid, r["clipped"]
                );
            }
        }
    }
}

// ------------------------------------------------------------------------------------ scenes

fn awake(app: &mut App) -> u64 {
    call(app, "physics.stats", json!({}))["awake"].as_u64().unwrap()
}

/// Steps until everything sleeps; returns the ticks it took (panics after `most`).
fn settle(app: &mut App, most: u64) -> u64 {
    for t in 0..most {
        if awake(app) == 0 {
            return t;
        }
        step(app, 1);
    }
    panic!("not at rest after {most} ticks: {} awake", awake(app));
}

/// A z12 pinion on a motor pin driving a z20 gear on a free pin, on layer 1 of the workshop
/// (centre distance 32 mm). Returns (pinion, gear, motor pin).
fn gear_train(app: &mut App, speed: f32) -> (Entity, Entity, Entity) {
    let (drive, driven) = ([-0.02, 0.12], [0.012, 0.12]);
    let pinion = spawn(app, "gear_12", drive, 1);
    let pin = ent(&call(app, "build.axle", json!({"at": drive, "motor": true, "speed": speed}))["pin"]);
    // In mesh with the pinion: closer than a part is put down next to another.
    let gear = ent(&call(app, "build.spawn", json!({"kind": "gear_20", "pos": driven, "layer": 1, "force": true}))["entity"]);
    call(app, "build.axle", json!({"at": driven}));
    (pinion, gear, pin)
}

/// A rover built with the building tools only: a rod as the chassis (layer 2), two motor pins
/// on it and a wheel on each (layer 3).
fn build_rover(app: &mut App, at: [f32; 2]) -> (Entity, [Entity; 2]) {
    let chassis = spawn(app, "rod_11", at, 2);
    let pins: Vec<Entity> = [-0.05, 0.05]
        .iter()
        .map(|dx| {
            let axle = [at[0] + dx, at[1]];
            let item = spawn(app, "motor", axle, 3);
            let wheel = spawn(app, "wheel", axle, 4);
            let used = call(app, "build.use", json!({"item": item}));
            let pin = ent(&used["entity"]);
            assert_eq!(call(app, "build.snap", json!({"entity": wheel, "delta": -1}))["locked"], json!([pin]));
            pin
        })
        .collect();
    (chassis, [pins[0], pins[1]])
}

fn drive(app: &mut App, pins: [Entity; 2], speed: f32) {
    for pin in pins {
        call(app, "build.motor", json!({"anchor": pin, "on": true, "speed": speed, "max_torque": 0.02}));
    }
}

fn pour_marbles(app: &mut App) -> Vec<Entity> {
    let mut all = Vec::new();
    for row in 0..3 {
        for i in 0..29 - (row % 2) {
            let at = [-0.238 + 0.0165 * i as f32 + (row % 2) as f32 * 0.00825, 0.012 + 0.02 * row as f32];
            all.push(spawn(app, "marble", at, 3));
        }
    }
    all
}

/// The bursts numbered above `after`, as (tick, effect, strength) lines.
fn bursts_after(app: &mut App, after: u64) -> Vec<Value> {
    call(app, "effect.recent", json!({"limit": 256, "after": after}))["bursts"].as_array().unwrap().clone()
}

fn emitted(app: &mut App) -> u64 {
    stats(app)["total"]["emitted"].as_u64().unwrap()
}

/// Tuning: what a scene emits per second. `cargo test -p gravivarg --test effect measure_ -- --ignored --nocapture`.
#[test]
#[ignore]
fn measure_scenes() {
    let per_second = |app: &mut App, seconds: u64, what: &str| {
        let mut line = Vec::new();
        for _ in 0..seconds {
            let before = emitted(app);
            step(app, 60);
            line.push(emitted(app) - before);
        }
        println!("{what}: bursts per second {line:?}  impacts {}", stats(app)["impacts"]);
    };
    // The workshop's start.
    {
        let mut e = engine(None);
        let app = &mut e.app;
        step(app, 5);
        let t = 5 + settle(app, 2000);
        println!("workshop start: asleep after {t} ticks, {} bursts, impacts {}", emitted(app), stats(app)["impacts"]);
        per_second(app, 10, "workshop at rest");
    }
    // A stack of ten weights, in the workshop and under real gravity.
    for scale in [json!(10.0), json!(1.0)] {
        let mut e = engine(None);
        let app = &mut e.app;
        call(app, "build.workshop", json!({"scale": scale}));
        for i in 0..10 {
            spawn(app, "weight", [0.0, 0.0085 + 0.0165 * i as f32], 1);
        }
        per_second(app, 3, &format!("stack of ten at scale {scale}, settling"));
        println!("   awake {}", awake(app));
        per_second(app, 10, "   stack at rest");
    }
    // A parked rover.
    {
        let mut e = engine(None);
        let app = &mut e.app;
        step(app, 90);
        let (_, pins) = build_rover(app, [-0.12, 0.05]);
        per_second(app, 3, "rover put down");
        println!("   awake {}", awake(app));
        per_second(app, 10, "   rover left with its motors on (3 rad/s, the default of a motor pin)");
        drive(app, pins, -5.0);
        per_second(app, 3, "   rover driving on the bench");
        drive(app, pins, 5.0);
        per_second(app, 3, "   rover driving back");
    }
    // The rover on the marble pile.
    {
        let mut e = engine(None);
        let app = &mut e.app;
        step(app, 90);
        pour_marbles(app);
        per_second(app, 3, "marbles poured");
        let (_, pins) = build_rover(app, [-0.12, 0.085]);
        per_second(app, 1, "rover on marbles put down");
        drive(app, pins, -5.0);
        per_second(app, 3, "   rover over marbles");
        drive(app, pins, 5.0);
        per_second(app, 3, "   rover back over marbles");
        let all = recent(app);
        let mut by: std::collections::BTreeMap<String, (u32, f32)> = Default::default();
        for b in &all {
            let e = by.entry(b["effect"].as_str().unwrap().to_string()).or_default();
            e.0 += 1;
            e.1 = e.1.max(f(&b["strength"]));
        }
        println!("   last 256: {by:?}");
    }
    // A gear train.
    for speed in [3.0f32, 10.0] {
        let mut e = engine(None);
        let app = &mut e.app;
        step(app, 90);
        let (pinion, gear, _) = gear_train(app, speed);
        per_second(app, 10, &format!("gear train at {speed} rad/s"));
        let w = |app: &mut App, e: Entity| f(&call(app, "physics.body", json!({"entity": e}))["angvel"]);
        println!("   pinion {} gear {}", w(app, pinion), w(app, gear));
        let strengths: Vec<String> = recent(app).iter().rev().take(12).map(|b| format!("{:.3}", f(&b["strength"]))).collect();
        println!("   last strengths {strengths:?}");
    }
}

// ------------------------------------------------------------------------------------ helpers

/// The number of the last burst so far (`after` of `bursts_after`).
fn last(app: &mut App) -> u64 {
    call(app, "effect.recent", json!({"limit": 1}))["next"].as_u64().unwrap()
}

/// `ticks` ticks, a frame after each: what a tick emitted is heard.
fn play(e: &mut Engine, ticks: u64) {
    for _ in 0..ticks {
        step(&mut e.app, 1);
        frame(e);
    }
}

/// Bursts as one number: tick, effect, strength, pitch, place and depth layer of each, bit for
/// bit. The same natively and in wasm, or the simulation or the impact rule differs between
/// them. (What has no depth layer, the bench, bursts on the layer of what hit it: the digests
/// of everything above layer 0 changed with that rule in the review of stage 3, and nothing
/// else in them did.)
fn digest(bursts: &[Value]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bursts {
        let line = format!(
            "{}|{}|{:08x}|{:08x}|{:08x}|{:08x}|{}",
            b["tick"],
            b["effect"].as_str().unwrap(),
            f(&b["strength"]).to_bits(),
            f(&b["pitch"]).to_bits(),
            f(&b["pos"][0]).to_bits(),
            f(&b["pos"][1]).to_bits(),
            b["layer"]
        );
        for byte in line.bytes() {
            h = (h ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    format!("{h:016x}")
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("not a string: {v}"))
}

fn u(v: &Value) -> u64 {
    v.as_u64().unwrap_or_else(|| panic!("not a count: {v}"))
}

/// The call fails with `code` and a hint; nothing panics, the state is untouched.
fn fails(app: &mut App, m: &str, p: Value, code: i32) -> ApiError {
    let before = app.state_hash_hex();
    let e = match app.call(m, p.clone()) {
        Err(e) => e,
        Ok(v) => panic!("{m} {p} went through: {v}"),
    };
    assert_eq!(app.state_hash_hex(), before, "{m} {p}: a refused call changed the state");
    assert_eq!(e.code, code, "{m} {p}: {e}");
    assert!(e.hint_text().is_some_and(|h| !h.is_empty()), "{m} {p}: no hint: {e}");
    e
}

/// The workshop after its start: the kits have settled (they clatter for 21 ticks and sleep
/// after 95).
fn workshop() -> Engine {
    let mut e = engine(None);
    step(&mut e.app, 120);
    assert_eq!(awake(&mut e.app), 0);
    e
}

// ------------------------------------------------------------------------------------ rest

/// What the three scenes of `golden_rest_is_silent` emit while they settle: (ticks until everything
/// sleeps, bursts, impacts heard, digest of the bursts). Pinned: the same natively and in wasm.
const GOLDEN_SETTLING: [(&str, u64, u64, u64, &str); 3] = [
    // (95, 38, 19, "54f384465deb4cf5") until stage 7 put the tool shelf and its kit in the scene
    // and took the welder and screw items out.
    ("workshop start", 95, 34, 17, "033a7500ddd15b2f"),
    ("parked rover", 46, 4, 2, "bc04d2b8318f4541"),
    ("stack of ten weights", 38, 8, 4, "adf3e206b3f3bf5b"),
];

/// Rest is silent. The workshop's start scene, a rover put down with its motors off and a
/// stack of ten weights each make noise while they settle, and then nothing: once everything
/// sleeps, 600 ticks emit no burst and physics reports no impact at all (the resting load of a
/// part is 35 times under its threshold in the workshop).
#[test]
fn golden_rest_is_silent() {
    type Scene<'a> = (&'a str, &'a dyn Fn(&mut App));
    let scenes: [Scene; 3] = [
        ("workshop start", &|_| {}),
        ("parked rover", &|app| {
            step(app, 120);
            let (_, pins) = build_rover(app, [-0.12, 0.05]);
            for pin in pins {
                call(app, "build.motor", json!({"anchor": pin, "on": false}));
            }
        }),
        ("stack of ten weights", &|app| {
            step(app, 120);
            for i in 0..10 {
                spawn(app, "weight", [0.0, 0.0085 + 0.0165 * i as f32], 1);
            }
        }),
    ];
    let mut got = Vec::new();
    for (name, build) in scenes {
        let mut e = engine(None);
        let app = &mut e.app;
        build(app);
        let (from, before) = (last(app), stats(app));
        step(app, 5);
        let ticks = 5 + settle(app, 1500);
        let settled = stats(app);
        let bursts = bursts_after(app, from);
        let count = u(&settled["total"]["emitted"]) - u(&before["total"]["emitted"]);
        assert_eq!(bursts.len() as u64, count, "{name}: effect.recent holds them all");
        let heard = u(&settled["impacts"]["heard"]) - u(&before["impacts"]["heard"]);
        got.push((name, ticks, count, heard, digest(&bursts)));
        // Three more ticks and the last bursts are too old for any frame: nothing waits. A
        // second later the last dust and crumbs of the settling are gone too: no record lives.
        step(app, 3);
        assert_eq!(u(&stats(app)["waiting"]), 0, "{name}");
        step(app, 60);
        let quiet = stats(app);
        assert_eq!((u(&quiet["waiting"]), &quiet["impacts"], u(&quiet["particles"]["records"])), (0, &settled["impacts"], 0), "{name}");
        step(app, 600);
        assert_eq!(stats(app), quiet, "{name}: at rest for 600 ticks, something was emitted or an impact reported");
        assert_eq!(awake(app), 0, "{name}");
    }
    let got: Vec<(&str, u64, u64, u64, &str)> = got.iter().map(|g| (g.0, g.1, g.2, g.3, g.4.as_str())).collect();
    assert_eq!(got, GOLDEN_SETTLING);
}

// ------------------------------------------------------------------------------------ settling

/// The impact bursts since `from`: their ticks (first, last) and their outcomes.
fn hits_since(app: &mut App, from: u64) -> ((u64, u64), Vec<String>) {
    let b: Vec<Value> = bursts_after(app, from).into_iter().filter(|b| b["source"] == "impact").collect();
    let ticks: Vec<u64> = b.iter().map(|b| u(&b["tick"])).collect();
    let span = (ticks.iter().copied().min().unwrap_or(0), ticks.iter().copied().max().unwrap_or(0));
    (span, b.iter().map(|b| s(&b["outcome"]).to_string()).collect())
}

/// A scene's parts settle when it is loaded, and that is not heard: the hits of the first
/// `impact.settle_ticks` ticks (30) after a scene load of the control plane (the start scene,
/// `scene.load`, `project.new`) are listed and counted as `settling` and no frame plays them.
/// Measured: the workshop's start is 34 bursts in ticks 4 to 21 (38 until stage 7 changed its
/// kit: what lies on the shelf rests where it is put). Only hits are muted: what an
/// agent or a script emits and what is destroyed is heard in those ticks too. A restore starts
/// no such window and ends one: it puts back a world as it was. The setting changes no state.
#[test]
fn a_loaded_scene_settles_in_silence() {
    let mut e = engine(None);
    call(&mut e.app, "snapshot.save", json!({"slot": "start"}));
    play(&mut e, 120);
    let (span, outcomes) = hits_since(&mut e.app, 0);
    assert_eq!((span, outcomes.len()), ((4, 21), 34), "the start scene settles: {outcomes:?}");
    assert!(outcomes.iter().all(|o| o == "settling"), "{outcomes:?}");
    let st = stats(&mut e.app);
    assert_eq!((u(&st["total"]["settling"]), u(&st["total"]["played"]), u(&st["impacts"]["heard"])), (34, 0, 17), "{st}");
    accounted(&st);
    assert_eq!(call(&mut e.app, "audio.status", json!({}))["stats"]["played"], 0, "no voice was started");
    assert!(span.1 < u(&call(&mut e.app, "effect.list", json!({}))["impact"]["settle_ticks"]));
    let quiet = e.app.state_hash_hex();
    // Past those ticks a hit is a hit.
    let from = last(&mut e.app);
    spawn(&mut e.app, "marble", [0.0, 0.14], 1);
    play(&mut e, 60);
    assert_eq!(hits_since(&mut e.app, from).1, ["played", "played"], "a marble dropped after the scene settled");
    let dropped = e.app.state_hash_hex();

    // The scene loaded again, over the old world: its parts settle again, in silence; an
    // emit and a destroyed part of those ticks are heard.
    call(&mut e.app, "scene.load", json!({"path": "core:/scenes/workshop.scene.json", "clear": true}));
    let from = last(&mut e.app);
    let loaded = e.app.world.tick;
    call(&mut e.app, "effect.emit", json!({"effect": "impact_metal", "pos": [0.0, 0.1]}));
    let marble = spawn(&mut e.app, "marble", [0.0, 0.14], 1);
    call(&mut e.app, "body.destroy", json!({"entity": marble}));
    play(&mut e, 60);
    let all = bursts_after(&mut e.app, from);
    let of = |source: &str| -> Vec<&str> { all.iter().filter(|b| b["source"] == source).map(|b| s(&b["outcome"])).collect() };
    assert_eq!((of("api"), of("destroyed")), (vec!["played"], vec!["played"]), "{all:?}");
    let (span, outcomes) = hits_since(&mut e.app, from);
    assert!(outcomes.len() >= 30 && outcomes.iter().all(|o| o == "settling"), "{outcomes:?}");
    assert!(span.0 >= loaded && span.1 < loaded + 30, "{span:?} after a load at tick {loaded}");

    // A restore is no load: the world of tick 0 put back settles as it did, and is heard.
    call(&mut e.app, "snapshot.load", json!({"slot": "start"}));
    let from = last(&mut e.app);
    play(&mut e, 120);
    let (span, outcomes) = hits_since(&mut e.app, from);
    assert_eq!((span, outcomes.len()), ((4, 21), 34));
    assert!(outcomes.iter().all(|o| o != "settling") && outcomes.iter().any(|o| o == "played"), "{outcomes:?}");
    assert_eq!(e.app.state_hash_hex(), quiet, "the same world, heard or not");

    // The setting is not state: with settle_ticks 0 the start is heard and the hashes are the same.
    let root = tmp("settle");
    package(&root, "loud", &[("tables/effects.json", json!({"impact": {"settle_ticks": 0}, "effects": {}}).to_string())]);
    let mut loud = engine_over(&[&root], None);
    assert_eq!(call(&mut loud.app, "effect.list", json!({}))["impact"]["settle_ticks"], 0);
    play(&mut loud, 120);
    let (span, outcomes) = hits_since(&mut loud.app, 0);
    assert_eq!((span, outcomes.len()), ((4, 21), 34));
    assert!(outcomes.iter().all(|o| o != "settling") && outcomes.iter().any(|o| o == "played"), "{outcomes:?}");
    assert_eq!(loud.app.state_hash_hex(), quiet, "settle_ticks changed the simulation");
    spawn(&mut loud.app, "marble", [0.0, 0.14], 1);
    play(&mut loud, 60);
    assert_eq!(loud.app.state_hash_hex(), dropped, "settle_ticks changed the simulation");
}

// ------------------------------------------------------------------------------------ drops

/// A part of `kind` let go `h` above the bench of the settled workshop (layer 1, where
/// nothing else is): the bursts of the next 240 ticks, the part and the bench.
fn dropped(kind: &str, h: f32) -> (Vec<Value>, Entity, Entity) {
    let mut e = workshop();
    let app = &mut e.app;
    let from = last(app);
    let part = spawn(app, kind, [0.0, 0.04 + h], 1);
    step(app, 240);
    let bench = app.world.find_by_name("bench")[0];
    (bursts_after(app, from), part, bench)
}

/// The two bursts of a part's first hit: (the part's, the other's).
fn first_hit(bursts: &[Value], part: Entity) -> (Value, Value) {
    let tick = bursts.first().unwrap_or_else(|| panic!("nothing was heard"))["tick"].clone();
    let first: Vec<&Value> = bursts.iter().filter(|b| b["tick"] == tick).collect();
    assert_eq!(first.len(), 2, "one burst for each of the two: {first:?}");
    let mine = first.iter().find(|b| ent(&b["entity"]) == part).unwrap_or_else(|| panic!("none of the part: {first:?}"));
    let other = first.iter().find(|b| ent(&b["other"]) == part).unwrap_or_else(|| panic!("none of what it hit: {first:?}"));
    ((*mine).clone(), (*other).clone())
}

/// Strengths of the marble's first hit from the five heights, and the digest of all the
/// bursts of the five drops. Pinned: the same natively and in wasm.
const GOLDEN_MARBLE_DROPS: ([&str; 5], &str) = (["0.2194", "0.2742", "0.3510", "0.4058", "0.4607"], "a0cf4b2e39a75890");

/// A marble dropped on the bench from five heights is heard once: at its first hit one burst
/// of glass for the marble and one of wood for the bench, at the same place and strength, and
/// nothing after (it does not bounce high enough to hit again). The higher, the stronger.
#[test]
fn golden_a_dropped_marble_is_heard_once_and_louder_from_higher() {
    let (mut strengths, mut all) = (Vec::new(), Vec::new());
    for h in [0.02f32, 0.05, 0.1, 0.15, 0.2] {
        let (bursts, marble, bench) = dropped("marble", h);
        assert_eq!(bursts.len(), 2, "from {h} m: {bursts:?}");
        let (mine, other) = first_hit(&bursts, marble);
        assert_eq!((s(&mine["effect"]), s(&other["effect"])), ("impact_glass", "impact_wood"));
        assert_eq!(
            (s(&mine["source"]), s(&other["source"]), ent(&other["entity"]), ent(&mine["other"])),
            ("impact", "impact", bench, bench)
        );
        assert_eq!((&mine["strength"], &mine["pos"], &mine["layer"]), (&other["strength"], &other["pos"], &json!(1)));
        assert_eq!(other["layer"], 1, "the bench has no depth layer of its own: its half is on the layer of what hit it");
        assert!((mine["known"] == true) && (other["known"] == true));
        // The marble's pitch is (10 g / 5.4 g) ^ 0.08; the bench has no mass to speak of: as
        // low as the mass makes a sound.
        assert!((f(&mine["pitch"]) - 1.0505).abs() < 1e-3 && f(&other["pitch"]) == 0.88, "{mine} {other}");
        // Along the normal, out of the heavier of the two, the same for both bursts: what the
        // hit throws off flies up from the bench (stage 3; in stage 2 each burst pointed from
        // its own entity to the other, which nothing used).
        assert!(mine["dir"] == other["dir"] && f(&mine["dir"][1]) > 0.99, "{mine} {other}");
        assert!(f(&mine["pos"][1]).abs() < 0.002 && f(&mine["pos"][0]).abs() < 0.002, "at the contact: {mine}");
        strengths.push(f(&mine["strength"]));
        all.extend(bursts);
    }
    assert!(strengths.windows(2).all(|w| w[1] > w[0] * 1.1), "rising with the height: {strengths:?}");
    assert!(strengths[0] > 0.1 && strengths[4] < 0.6, "{strengths:?}");
    let shown: Vec<String> = strengths.iter().map(|x| format!("{x:.4}")).collect();
    let shown: Vec<&str> = shown.iter().map(String::as_str).collect();
    assert_eq!((shown.as_slice(), digest(&all).as_str()), (&GOLDEN_MARBLE_DROPS.0[..], GOLDEN_MARBLE_DROPS.1));
}

/// From the same height a steel weight (40 g) is louder than a screw (0.44 g; a 2 g screw item
/// until stage 7, the same pitch: both are under the band's top) and lower; a small
/// gear is higher than a large one of the same plastic. Heard through a frame after every
/// tick: the sound of each burst is started at the recipe's volume times its strength.
#[test]
fn heavy_parts_are_louder_and_lower() {
    let hit = |kind: &str| {
        let mut e = workshop();
        let from = last(&mut e.app);
        let part = spawn(&mut e.app, kind, [0.0, 0.14], 1);
        play(&mut e, 120);
        let bursts = bursts_after(&mut e.app, from);
        let (mine, bench) = first_hit(&bursts, part);
        assert_eq!((s(&mine["outcome"]), s(&bench["outcome"])), ("played", "played"), "{mine} {bench}");
        assert_eq!(f(&mine["gain"]), 1.0, "the bench is within the listener's inner range");
        mine
    };
    let (weight, screw, small, large) = (hit("weight"), hit("screw"), hit("gear_12"), hit("gear_32"));
    assert_eq!((s(&weight["effect"]), s(&screw["effect"])), ("impact_metal", "impact_metal"));
    assert_eq!((s(&small["effect"]), s(&large["effect"])), ("impact_plastic", "impact_plastic"));
    assert!(f(&weight["strength"]) > 2.0 * f(&screw["strength"]), "{} against {}", weight["strength"], screw["strength"]);
    assert!(f(&weight["volume"]) > 2.0 * f(&screw["volume"]), "{} against {}", weight["volume"], screw["volume"]);
    assert!((f(&weight["volume"]) - 0.28 * f(&weight["strength"])).abs() < 1e-6, "volume = recipe volume x strength: {weight}");
    // (10 g / mass) ^ 0.08, kept within 0.88..1.14.
    for (burst, mass) in [(&weight, 0.04f32), (&screw, 0.000443907), (&small, 0.00323), (&large, 0.0265)] {
        let want = (0.01 / mass).powf(0.08).clamp(0.88, 1.14);
        assert!((f(&burst["pitch"]) - want).abs() < 2e-3, "pitch {} for {mass} kg, expected {want}", burst["pitch"]);
        // What was played: the recipe's pitch (1) x the burst's x a jitter of at most 7 %.
        let ratio = f(&burst["played_pitch"]) / f(&burst["pitch"]);
        assert!((ratio - 1.0).abs() <= 0.0701, "jitter {ratio}");
    }
    // Lower, and by less than the materials are apart: the screw against 40 g is 1.27 (the
    // band's top, 1.14, against 0.895), the whole band 1.295.
    assert!(f(&screw["pitch"]) > 1.25 * f(&weight["pitch"]) && f(&small["pitch"]) > 1.15 * f(&large["pitch"]));
    assert!(f(&screw["pitch"]) < 1.3 * f(&weight["pitch"]));
}

// ------------------------------------------------------------------------------------ rates

/// Bursts in each of `seconds` seconds of 60 ticks, a frame after every tick, and the sounds
/// started in each.
fn per_second(e: &mut Engine, seconds: usize) -> (Vec<u64>, Vec<u64>) {
    let (mut bursts, mut started) = (Vec::new(), Vec::new());
    for _ in 0..seconds {
        let before = stats(&mut e.app);
        play(e, 60);
        let after = stats(&mut e.app);
        bursts.push(u(&after["total"]["emitted"]) - u(&before["total"]["emitted"]));
        started.push(u(&after["total"]["played"]) - u(&before["total"]["played"]));
    }
    (bursts, started)
}

/// Bursts and started sounds per second of the running mechanisms. Pinned: the same natively
/// and in wasm (docs/systems/effect.md, "Measured", has the table).
const GOLDEN_RATES: [(&str, &[u64], &[u64]); 4] = [
    ("gear train at 3 rad/s", &[0, 0, 0, 0, 0, 0], &[0, 0, 0, 0, 0, 0]),
    ("gear train at 10 rad/s", &[18, 16, 20, 16, 14, 16], &[9, 8, 10, 8, 7, 8]),
    ("rover on the bench", &[0, 0, 0, 0, 0], &[0, 0, 0, 0, 0]),
    ("rover over the marble pile", &[116, 92, 110, 90, 110, 114], &[28, 20, 33, 28, 29, 29]),
];

/// A running mechanism is heard, and not without end: a gear train turning slowly is silent
/// (its teeth close on each other under 0.1 m/s), a fast one ticks 7 to 10 times a second, a
/// rover rolling on the bench is silent (rolling is no hit), and one ploughing through a pile
/// of 86 marbles is the noisiest thing the workshop does: about 100 bursts a second, heard as
/// 20 to 33 sounds (the bursts of one effect in a frame are one sound). Bounds are asserted
/// for each second.
#[test]
fn golden_running_mechanisms_are_heard_within_bounds() {
    let mut got: Vec<(&str, Vec<u64>, Vec<u64>)> = Vec::new();
    // A z12 pinion driving a z20 gear, slowly and fast.
    for (name, speed) in [("gear train at 3 rad/s", 3.0f32), ("gear train at 10 rad/s", 10.0)] {
        let mut e = workshop();
        gear_train(&mut e.app, speed);
        play(&mut e, 60);
        let (bursts, started) = per_second(&mut e, 6);
        assert!(bursts.iter().all(|n| *n <= 40) && started.iter().all(|n| *n <= 20), "{name}: {bursts:?} {started:?}");
        if speed > 5.0 {
            assert!(bursts.iter().all(|n| *n >= 4), "{name}: it ticks: {bursts:?}");
        }
        got.push((name, bursts, started));
    }
    // The rover on the bare bench, there and back.
    {
        let mut e = workshop();
        let (_, pins) = build_rover(&mut e.app, [-0.12, 0.05]);
        drive(&mut e.app, pins, -5.0);
        play(&mut e, 60);
        let (mut bursts, mut started) = per_second(&mut e, 2);
        drive(&mut e.app, pins, 5.0);
        let back = per_second(&mut e, 3);
        bursts.extend(back.0);
        started.extend(back.1);
        assert!(bursts.iter().all(|n| *n <= 12), "rover on the bench: {bursts:?}");
        got.push(("rover on the bench", bursts, started));
    }
    // The rover over the marble pile (tests/workshop.rs `rover_run`), there and back.
    {
        let mut e = engine(None);
        step(&mut e.app, 90);
        pour_marbles(&mut e.app);
        step(&mut e.app, 150);
        let (_, pins) = build_rover(&mut e.app, [-0.12, 0.085]);
        step(&mut e.app, 60);
        // (The pour itself is over the cap: 86 marbles land in one tick, and the 64 strongest
        // of its 172 bursts are kept.)
        let before = stats(&mut e.app);
        assert!(u(&before["total"]["dropped"]) > 0, "{before}");
        drive(&mut e.app, pins, -5.0);
        let (mut bursts, mut started) = per_second(&mut e, 3);
        drive(&mut e.app, pins, 5.0);
        let back = per_second(&mut e, 3);
        bursts.extend(back.0);
        started.extend(back.1);
        assert!(bursts.iter().all(|n| *n <= 200 && *n >= 10), "rover over the marbles: {bursts:?}");
        // At most three materials meet there (glass, rubber, wood; the chassis is steel):
        // the bursts of one effect in a frame are one sound.
        assert!(started.iter().all(|n| *n <= 60), "rover over the marbles: {started:?}");
        let s = stats(&mut e.app);
        let more = |k: &str| u(&s["total"][k]) - u(&before["total"][k]);
        assert_eq!((more("dropped"), more("capped"), more("failed"), more("too_old")), (0, 0, 0, 0), "{s}");
        assert!(u(&call(&mut e.app, "audio.status", json!({}))["voices"]) <= 64);
        got.push(("rover over the marble pile", bursts, started));
    }
    let got: Vec<(&str, &[u64], &[u64])> = got.iter().map(|g| (g.0, g.1.as_slice(), g.2.as_slice())).collect();
    assert_eq!(got, GOLDEN_RATES);
}

// ------------------------------------------------------------------------------------ destruction

/// A destroyed body is heard once, as its material says: one burst of its `destroy` effect in
/// the tick that announces it, where it was, on its layer, at full strength, pitched by its
/// mass. An effect stated with the call wins; one the table does not have plays nothing and
/// breaks nothing; a part deleted with `build.delete` goes silently.
#[test]
fn a_destroyed_body_is_heard_as_its_material_says() {
    let run = |stated: Option<&str>| {
        let mut e = workshop();
        let marble = spawn(&mut e.app, "marble", [0.0, 0.02], 1);
        let block = spawn(&mut e.app, "block", [0.08, 0.03], 1);
        play(&mut e, 90);
        assert_eq!(awake(&mut e.app), 0);
        let from = last(&mut e.app);
        let at = call(&mut e.app, "entity.get", json!({"entity": marble}))["components"]["core.Transform2D"]["pos"].clone();
        let mut p = json!({"entity": marble});
        if let Some(effect) = stated {
            p["effect"] = json!(effect);
        }
        let reply = call(&mut e.app, "body.destroy", p);
        assert_eq!(reply["effect"], stated.unwrap_or("destroy_glass"), "{reply}");
        assert!(bursts_after(&mut e.app, from).is_empty(), "nothing before the tick that announces it");
        play(&mut e, 1);
        let bursts = bursts_after(&mut e.app, from);
        assert_eq!(bursts.len(), 1, "{bursts:?}");
        let b = bursts[0].clone();
        assert_eq!(
            (s(&b["effect"]), s(&b["source"]), ent(&b["entity"]), b.get("other")),
            (stated.unwrap_or("destroy_glass"), "destroyed", marble, None)
        );
        assert_eq!((&b["pos"], &b["layer"], f(&b["strength"]), &b["dir"]), (&at, &json!(1), 1.0, &json!([0.0, 0.0])));
        assert!((f(&b["pitch"]) - 1.0505).abs() < 1e-3, "pitched by its 5.4 g: {b}");
        assert!(!e.app.world.is_alive(marble), "and it is gone");
        // The part next to it is deleted: no sound.
        call(&mut e.app, "build.delete", json!({"entity": block}));
        play(&mut e, 30);
        assert_eq!(bursts_after(&mut e.app, from).len(), 1, "build.delete is silent, and nothing else was heard");
        (b, e.app.state_hash_hex(), stats(&mut e.app))
    };
    let (own, hash, _) = run(None);
    assert_eq!((s(&own["outcome"]), own["known"] == true), ("played", true), "{own}");
    assert!(s(&own["sound"]).starts_with("synth:shatter?"), "glass shatters: {own}");
    assert!((f(&own["volume"]) - 0.5).abs() < 1e-6, "{own}");
    let (stated, stated_hash, _) = run(Some("destroy_wood"));
    assert_eq!(s(&stated["outcome"]), "played");
    assert!(s(&stated["sound"]).starts_with("synth:snap?"), "the stated effect wins: {stated}");
    let (unknown, unknown_hash, stats) = run(Some("kaboom"));
    assert_eq!((s(&unknown["outcome"]), unknown["known"] == false, unknown.get("sound")), ("unknown", true, None), "{unknown}");
    assert_eq!(u(&stats["total"]["unknown"]), 1, "{stats}");
    assert_eq!(stats["effects"].get("kaboom"), None, "a name the table does not have gets no counter of its own: {stats}");
    // What it sounded like is not state: the three worlds are the same afterwards.
    assert_eq!((stated_hash.as_str(), unknown_hash.as_str()), (hash.as_str(), hash.as_str()));
}

// ------------------------------------------------------------------------------------ principles

/// At its `vars.wait`-th tick after the first: `gv.try_call(vars.method, vars.params)`, inside
/// the tick (on_tick runs in the Tick stage). What came of it stays in its vars, which are
/// state: the reply is in the state hash.
const CALLER: &str = r#"
function on_tick(self, dt)
	local wait = self.vars.wait
	if wait == nil then return end
	if wait > 0 then
		self.vars.wait = wait - 1
		return
	end
	self.vars.wait = nil
	local result, err = gv.try_call(self.vars.method, self.vars.params)
	self.vars.ok = err == nil
	self.vars.result = result
	if err ~= nil then self.vars.error = err.message end
	self.vars.ran = gv.tick()
end
"#;

/// A folder with the package of the script above.
fn scripted(name: &str) -> PathBuf {
    let root = tmp(name);
    package(&root, "efftest", &[("scripts/caller.lua", CALLER.into())]);
    root
}

fn caller(app: &mut App, wait: u32, method: &str, params: Value) -> Entity {
    let c = json!({"script.Script": {"src": "efftest:/scripts/caller.lua", "vars": {"wait": wait, "method": method, "params": params}}});
    ent(&call(app, "entity.spawn", json!({"name": "caller", "components": c}))["entity"])
}

fn vars(app: &mut App, e: Entity) -> Value {
    call(app, "entity.get", json!({"entity": e}))["components"]["script.Script"]["vars"].clone()
}

/// An effect is no state. `effect.emit` between ticks puts its burst straight into the
/// presentation pool: a snapshot taken right after misses nothing, the ticks after it give
/// the same hash before and after a restore, and the same hash as a session that never
/// emitted. The reply is the same for an effect the table does not have.
#[test]
fn an_emit_between_ticks_queues_nothing_a_snapshot_would_miss() {
    let session = |emit: bool| {
        let mut e = workshop();
        let app = &mut e.app;
        spawn(app, "marble", [0.0, 0.2], 1);
        step(app, 7);
        if emit {
            for (effect, strength) in [("impact_metal", 0.4), ("no_such_effect", 1.0), ("destroy_glass", 0.9)] {
                let r = call(
                    app,
                    "effect.emit",
                    json!({"effect": effect, "pos": [0.1, 0.05], "layer": 2, "strength": strength, "dir": [0, 3], "pitch": 1.5}),
                );
                assert_eq!(r, json!({"emitted": true}), "{effect}");
            }
            let st = stats(app);
            // The start scene's 34 settling hits, then these three.
            assert_eq!((u(&st["waiting"]), u(&st["total"]["emitted"]) - 34), (3, 3), "{st}");
            let b = &recent(app)[34..];
            assert_eq!(
                (u(&b[0]["tick"]), s(&b[0]["source"]), s(&b[0]["outcome"]), &b[0]["dir"], b[1]["known"] == false),
                (127, "api", "pending", &json!([0.0, 1.0]), true)
            );
        }
        call(app, "snapshot.save", json!({"slot": "p"}));
        let before = app.state_hash_hex();
        step(app, 60);
        let first = app.state_hash_hex();
        call(app, "snapshot.load", json!({"slot": "p"}));
        assert_eq!(app.state_hash_hex(), before);
        let st = stats(app);
        assert_eq!((u(&st["waiting"]), u(&st["recent"]), u(&st["pairs"])), (0, 0, 0), "a restore empties the pool: {st}");
        step(app, 60);
        assert_eq!(app.state_hash_hex(), first, "the same ticks after the restore");
        first
    };
    assert_eq!(session(true), session(false), "emitting changed the simulation");
}

/// A script calls `effect.emit` inside a tick: the burst is a tick-local event of that tick
/// (stamped with it, heard by the frame after), the reply the script keeps is the constant
/// one, and a restore replays the tick with the same burst and the same hash. Scripts cannot
/// reach the host methods or `effect.define`.
#[test]
fn a_script_emits_inside_a_tick() {
    let root = scripted("script");
    let mut e = engine_over(&[&root], None);
    step(&mut e.app, 120);
    let app = &mut e.app;
    let emitter = caller(app, 2, "effect.emit", json!({"effect": "impact_glass", "pos": [0.0, 0.1], "strength": 0.5}));
    let lister = caller(app, 2, "effect.list", json!({}));
    let definer = caller(app, 2, "effect.define", json!({"name": "mine"}));
    call(app, "snapshot.save", json!({"slot": "s"}));
    let from = last(app);
    let mut hashes = Vec::new();
    for round in 0..2 {
        if round == 1 {
            call(&mut e.app, "snapshot.load", json!({"slot": "s"}));
        }
        play(&mut e, 6);
        let app = &mut e.app;
        let v = vars(app, emitter);
        assert_eq!((&v["ok"], &v["result"], u(&v["ran"])), (&json!(true), &json!({"emitted": true}), 122), "{v}");
        let bursts = bursts_after(app, from);
        let b = bursts.last().unwrap();
        assert_eq!(bursts.len(), 1, "one burst a round (the restore emptied the list): {bursts:?}");
        assert_eq!(u(&b["seq"]), from + 1 + round as u64, "the numbering goes on");
        assert_eq!(
            (u(&b["tick"]), s(&b["effect"]), s(&b["source"]), s(&b["outcome"]), f(&b["strength"])),
            (122, "impact_glass", "api", "played", 0.5),
            "{b}"
        );
        for (who, method) in [(lister, "effect.list"), (definer, "effect.define")] {
            let v = vars(app, who);
            assert_eq!(v["ok"], false, "{method} from a script: {v}");
        }
        fails(app, "effect.info", json!({"name": "mine"}), codes::NOT_FOUND);
        hashes.push(app.state_hash_hex());
    }
    assert_eq!(hashes[0], hashes[1]);
}

/// How a session of `session_hash` hears.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Ears {
    /// The offline mixer, a frame after every tick.
    Frames,
    /// The offline mixer, and no frame at all.
    NoFrames,
    /// The output is suspended (a browser before the first click).
    Suspended,
    /// No audio runtime at all.
    Absent,
}

/// One scripted session: parts dropped, a script emitting inside a tick, an emit between
/// ticks, a body destroyed. Returns the state hash and the stats of the effects.
fn session_hash(roots: &[PathBuf], ears: Ears) -> (String, Value, Value) {
    let mut e = engine_from(roots, None, |_| {});
    match ears {
        Ears::Suspended => gv_audio::set_suspended(&mut e.app, true),
        Ears::Absent => drop(e.app.world.take_runtime::<gv_audio::AudioRuntime>()),
        _ => {}
    }
    let go = |e: &mut Engine, ticks: u64| if ears == Ears::NoFrames { step(&mut e.app, ticks) } else { play(e, ticks) };
    go(&mut e, 120);
    let marble = spawn(&mut e.app, "marble", [0.05, 0.15], 1);
    spawn(&mut e.app, "weight", [0.0, 0.2], 1);
    spawn(&mut e.app, "gear_12", [-0.05, 0.1], 1);
    caller(&mut e.app, 10, "effect.emit", json!({"effect": "impact_metal", "pos": [0.0, 0.1], "strength": 0.7}));
    go(&mut e, 60);
    assert_eq!(call(&mut e.app, "effect.emit", json!({"effect": "impact_glass", "pos": [0.1, 0.1]})), json!({"emitted": true}));
    call(&mut e.app, "body.destroy", json!({"entity": marble}));
    go(&mut e, 30);
    let list = call(&mut e.app, "effect.list", json!({}));
    (e.app.state_hash_hex(), stats(&mut e.app), list)
}

/// The state hash of a session does not depend on what things sound like: the same with the
/// shipped effects table, with a core package that has no effects table, with one whose table
/// is empty, with frames and without, with the output suspended and without any audio at
/// all. What differs is only what became of the bursts.
#[test]
fn the_state_hash_does_not_depend_on_the_table_or_on_audio() {
    let scripts = scripted("session");
    let shipped = [packages(), scripts.clone()];
    let (hash, st, list) = session_hash(&shipped, Ears::Frames);
    assert_eq!(list["effects"].as_array().unwrap().len(), 27);
    let shipped_impact = list["impact"].clone();
    assert_eq!(u(&shipped_impact["refractory_ticks"]), 6, "{list}");
    assert!(u(&st["total"]["played"]) >= 8 && u(&st["total"]["unknown"]) == 0 && st["audio"] == "on", "{st}");
    let emitted = u(&st["total"]["emitted"]);

    // No frames: the same bursts, none heard.
    let (h, quiet, _) = session_hash(&shipped, Ears::NoFrames);
    assert_eq!(h, hash, "frames changed the simulation");
    assert_eq!((u(&quiet["total"]["emitted"]), u(&quiet["total"]["played"])), (emitted, 0), "{quiet}");
    assert_eq!(quiet["impacts"], st["impacts"]);

    // The output suspended, and no audio at all: counted, nothing started, nothing panics.
    for (ears, state) in [(Ears::Suspended, "suspended"), (Ears::Absent, "absent")] {
        let (h, deaf, _) = session_hash(&shipped, ears);
        assert_eq!(h, hash, "{ears:?}");
        let t = &deaf["total"];
        assert_eq!(
            (u(&t["emitted"]), u(&t["played"]), u(&t["no_audio"]), s(&deaf["audio"])),
            (emitted, 0, emitted - u(&t["merged"]) - u(&t["too_old"]) - u(&t["settling"]), state),
            "{deaf}"
        );
        assert_eq!(u(&t["merged"]), 0, "nothing is merged when nothing is started: {deaf}");
    }

    // A core package without an effects table, and one whose table has no effects.
    for (name, table) in [("bare", None), ("empty", Some(r#"{"doc": "nothing sounds", "effects": {}}"#))] {
        let root = tmp(name);
        copy_dir(&packages(), &root);
        let file = root.join("core/tables/effects.json");
        std::fs::remove_file(&file).unwrap();
        if let Some(text) = table {
            write(&file, text);
        }
        let (h, st, list) = session_hash(&[root, scripts.clone()], Ears::Frames);
        assert_eq!(h, hash, "{name}: the effects table changed the simulation");
        assert_eq!((list["effects"].as_array().unwrap().len(), list.get("skipped")), (0, None), "{name}: {list}");
        // Without a file the rule for hits is the one in the code, which is the shipped one.
        assert_eq!(list["impact"], shipped_impact, "{name}");
        let t = &st["total"];
        assert_eq!(
            (u(&t["emitted"]), u(&t["unknown"]) + u(&t["settling"]), u(&t["played"])),
            (emitted, emitted, 0),
            "{name}: every burst names an effect nobody has (the hits of the start settle whatever they name): {st}"
        );
        assert_eq!(st["effects"], json!({}), "{name}");
    }
}

// ------------------------------------------------------------------------------------ bounds

/// Everything that was emitted is accounted for, once.
fn accounted(st: &Value) {
    let t = &st["total"];
    let decided: u64 =
        ["played", "loading", "merged", "capped", "too_old", "no_audio", "inaudible", "silent", "unknown", "failed", "dropped", "settling"]
            .iter()
            .map(|k| u(&t[*k]))
            .sum();
    assert_eq!(u(&t["emitted"]), decided + u(&st["waiting"]), "{st}");
}

/// A noisy scene (the rover ploughing through the marble pile, a gear train rattling at
/// 10 rad/s) fast-forwarded 5 000 ticks without a frame: the pool never holds more than the
/// bursts of nine ticks (the eight a frame hears and the one that runs), the list the last
/// 256, the chatter memory stays small, and every burst is accounted for. With frames again a frame starts 12 sounds at most and the mixer
/// stays under its 64 voices. A restore empties the pool and leaves the counters.
#[test]
fn a_fast_forward_keeps_the_pool_small_and_a_restore_empties_it() {
    let mut e = engine(None);
    let app = &mut e.app;
    step(app, 90);
    pour_marbles(app);
    step(app, 150);
    let (_, pins) = build_rover(app, [-0.12, 0.085]);
    gear_train(app, 10.0);
    step(app, 60);
    call(app, "snapshot.save", json!({"slot": "noisy"}));
    let before = stats(app);
    for leg in 0..25 {
        drive(app, pins, if leg % 2 == 0 { -5.0 } else { 5.0 });
        step(app, 200);
        let st = stats(app);
        assert!(u(&st["waiting"]) <= 9 * 64 && u(&st["recent"]) <= 256 && u(&st["pairs"]) <= 1024, "leg {leg}: {st}");
        accounted(&st);
    }
    let st = stats(app);
    let more = |k: &str| u(&st["total"][k]) - u(&before["total"][k]);
    assert!(more("emitted") > 5_000, "a noisy scene: {st}");
    assert_eq!((more("played"), more("capped"), more("dropped")), (0, 0, 0), "no frame, and no tick over the cap: {st}");
    assert!(more("too_old") + u(&st["waiting"]) >= more("emitted"), "{st}");
    // Frames again.
    for _ in 0..300 {
        let was = u(&stats(&mut e.app)["total"]["played"]);
        play(&mut e, 1);
        let now = stats(&mut e.app);
        assert!(u(&now["total"]["played"]) - was <= 12 && u(&now["waiting"]) == 0, "{now}");
        assert!(u(&call(&mut e.app, "audio.status", json!({}))["voices"]) <= 64);
    }
    let app = &mut e.app;
    let heard = stats(app);
    assert!(u(&heard["total"]["played"]) > 100, "{heard}");
    accounted(&heard);
    // The restore.
    let numbered = last(app);
    call(app, "snapshot.load", json!({"slot": "noisy"}));
    let st = stats(app);
    assert_eq!((u(&st["waiting"]), u(&st["recent"]), u(&st["pairs"])), (0, 0, 0), "{st}");
    assert_eq!((&st["total"], &st["impacts"]), (&heard["total"], &heard["impacts"]), "the counters stay");
    let r = call(app, "effect.recent", json!({}));
    assert_eq!((r["bursts"].as_array().unwrap().len(), u(&r["next"]), u(&r["waiting"])), (0, numbered, 0), "{r}");
    step(app, 20);
    assert!(u(&call(app, "effect.recent", json!({"limit": 1}))["bursts"][0]["seq"]) > numbered, "the numbering goes on");
}

/// A tick keeps its 64 strongest bursts, ties in the order they were emitted, and counts the
/// rest as dropped; the bursts emitted between two ticks are kept the same way.
#[test]
fn a_tick_keeps_its_64_strongest_bursts() {
    let go = Rc::new(std::cell::Cell::new(false));
    let trigger = go.clone();
    let mut e = engine_with(Some("none"), move |app| {
        app.add_system(Stage::Tick, "test.emit", 0, move |app| {
            if !trigger.replace(false) {
                return;
            }
            // 300 bursts in 20 strengths, 15 of each; x says which is which.
            for i in 0..300 {
                let e = gravivarg::effect::Emit {
                    effect: "impact_wood",
                    pos: [i as f32, 0.0],
                    layer: 0,
                    strength: ((i % 20) as f32 + 1.0) / 20.0,
                    dir: [0.0, 0.0],
                    pitch: 1.0,
                    soft: 0.0,
                    source: gravivarg::effect::Source::Game("test", None),
                };
                assert!(gravivarg::effect::emit(app, e));
            }
        });
    });
    let app = &mut e.app;
    step(app, 3);
    go.set(true);
    step(app, 1);
    let st = stats(app);
    assert_eq!((u(&st["total"]["emitted"]), u(&st["total"]["dropped"]), u(&st["waiting"])), (300, 236, 64), "{st}");
    let kept: Vec<(u32, f32)> = recent(app).iter().map(|b| (f(&b["pos"][0]) as u32, f(&b["strength"]))).collect();
    // The four strongest levels whole, in emission order, and the first four of the fifth.
    let mut want: Vec<(u32, f32)> = Vec::new();
    for level in [19u32, 18, 17, 16] {
        want.extend((0..15).map(|k| (k * 20 + level, (level as f32 + 1.0) / 20.0)));
    }
    want.extend((0..4).map(|k| (k * 20 + 15, 0.8)));
    assert_eq!(kept, want);
    assert!(recent(app).iter().all(|b| b["tick"] == 3 && b["source"] == "test" && b["outcome"] == "pending"));
    // Between ticks: 70 bursts, each stronger than the one before; the 6 weakest give way.
    // (Nine ticks on, no frame can hear the bursts of tick 3 any more: they wait no longer.)
    step(app, 9);
    let from = last(app);
    for i in 0..70 {
        call(app, "effect.emit", json!({"effect": "impact_wood", "pos": [i, 0], "strength": (i + 1) as f32 / 70.0}));
    }
    let st = stats(app);
    assert_eq!((u(&st["total"]["emitted"]), u(&st["total"]["dropped"]), u(&st["waiting"])), (370, 242, 64), "{st}");
    let outcomes: Vec<&str> = bursts_after(app, from)
        .iter()
        .map(|b| s(&b["outcome"]).to_string())
        .map(|o| if o == "dropped" { "dropped" } else { "pending" })
        .collect();
    assert_eq!(outcomes.iter().filter(|o| **o == "dropped").count(), 6);
    assert!(outcomes[..6].iter().all(|o| *o == "dropped"), "{outcomes:?}");
    // A weaker one than all that wait is dropped itself.
    call(app, "effect.emit", json!({"effect": "impact_wood", "pos": [0, 0], "strength": 0.01}));
    let st = stats(app);
    assert_eq!((u(&st["total"]["emitted"]), u(&st["total"]["dropped"]), u(&st["waiting"])), (371, 243, 64), "{st}");
    accounted(&st);
}

// ------------------------------------------------------------------------------------ presentation

fn define(app: &mut App, name: &str, sound: Value) -> Value {
    call(app, "effect.define", json!({"name": name, "sound": sound}))
}

fn emit(app: &mut App, effect: &str, strength: f32) {
    assert_eq!(call(app, "effect.emit", json!({"effect": effect, "pos": [0.0, 0.0], "strength": strength})), json!({"emitted": true}));
}

fn outcomes(app: &mut App, from: u64) -> Vec<String> {
    bursts_after(app, from).iter().map(|b| s(&b["outcome"]).to_string()).collect()
}

/// What a frame does with the bursts that wait: the same sound is started once (the bursts
/// of one effect are one sound, and so are effects that chose the same sound: the loudest
/// wins, the others are merged), the 12 loudest sounds are started and the rest capped; a
/// burst older than the ticks a frame may run is not heard any more; an effect without a sound is silent and
/// its particles are counted; with the output suspended everything is counted and nothing
/// started.
#[test]
fn a_frame_starts_each_sound_once_and_twelve_at_most() {
    let mut e = engine(Some("none"));
    let app = &mut e.app;
    for i in 0..20 {
        let r = define(app, &format!("t{i:02}"), json!({"ref": format!("synth:clink?freq={}", 1000 + 100 * i), "volume": 0.5}));
        assert_eq!((r["replaced"] == false, s(&r["effect"]["file"]), s(&r["effect"]["package"])), (true, "api", ""), "{r}");
    }
    step(app, 1);
    // Twenty sounds in one frame.
    let from = last(app);
    for i in 0..20 {
        emit(app, &format!("t{i:02}"), (i + 1) as f32 / 20.0);
    }
    frame(&mut e);
    let app = &mut e.app;
    let got = outcomes(app, from);
    let want: Vec<&str> = (0..20).map(|i| if i < 8 { "capped" } else { "played" }).collect();
    assert_eq!(got, want);
    let b = bursts_after(app, from);
    let info = call(app, "effect.info", json!({"name": "t19"}));
    // The level budget: the twelve started ask for 0.5 x (9 + .. + 20) / 20 = 4.35 together,
    // so each is started at 0.9 / 4.35 of its volume.
    let quieter = 0.9f32 / 4.35;
    assert_eq!((&b[19]["sound"], f(&b[19]["gain"]), b[19]["voice"].is_u64()), (&info["sound"]["ref"][0], 1.0, true), "{}", b[19]);
    for (i, burst) in b.iter().enumerate().skip(8) {
        let want = 0.5 * (i + 1) as f32 / 20.0 * quieter;
        assert!((f(&burst["volume"]) - want).abs() < 1e-6, "burst {i} at {}, the budget says {want}", burst["volume"]);
    }
    let started: f32 = b[8..].iter().map(|x| f(&x["volume"])).sum();
    assert!((started - 0.9).abs() < 1e-5, "what a frame starts adds up to 0.9 at most: {started}");
    assert!(s(&b[19]["sound"]).starts_with("synth:clink?") && f(&b[19]["played_pitch"]) == 1.0, "no jitter stated: {}", b[19]);
    assert_eq!((b[0].get("voice"), f(&b[0]["volume"])), (None, 0.025), "a capped one says what it would have been: {}", b[0]);
    // One effect three times: the loudest is the one that plays.
    let from = last(app);
    for strength in [0.3, 0.9, 0.5] {
        emit(app, "t00", strength);
    }
    frame(&mut e);
    let app = &mut e.app;
    assert_eq!(outcomes(app, from), ["merged", "played", "merged"]);
    assert!((f(&bursts_after(app, from)[1]["volume"]) - 0.45).abs() < 1e-6);
    // Two effects that are the same sound.
    for name in ["twin_a", "twin_b"] {
        define(app, name, json!({"ref": "synth:thud?freq=200", "volume": 1.0}));
    }
    let from = last(app);
    emit(app, "twin_a", 0.4);
    emit(app, "twin_b", 0.6);
    emit(app, "t05", 0.6);
    frame(&mut e);
    let app = &mut e.app;
    assert_eq!(outcomes(app, from), ["merged", "played", "played"]);
    // A frame hears as many ticks back as a frame may run (`max_ticks_per_update`, 8 by
    // default, 64 at most): eight ticks later a burst is still heard, nine ticks later it is
    // too old.
    for (most, ticks, outcome) in
        [(8, 8, "played"), (8, 9, "too_old"), (2, 2, "played"), (2, 3, "too_old"), (64, 64, "played"), (64, 65, "too_old")]
    {
        let app = &mut e.app;
        call(app, "sim.set", json!({"max_ticks_per_update": most}));
        let from = last(app);
        emit(app, "t07", 1.0);
        step(app, ticks);
        assert_eq!(outcomes(app, from), [if ticks == most { "pending" } else { "too_old" }], "before any frame");
        frame(&mut e);
        assert_eq!(outcomes(&mut e.app, from), [outcome], "after {ticks} ticks, hearing {most}");
    }
    let app = &mut e.app;
    call(app, "sim.set", json!({"max_ticks_per_update": 8}));
    // No sound: silent, and its particles are counted (count x strength, rounded up).
    let dust = call(
        app,
        "effect.define",
        json!({"name": "dust", "particles": [{"count": 10}, {"count": 3, "shape": "puff", "blend": "alpha"}], "doc": "a puff"}),
    );
    assert_eq!((dust["effect"]["particles"].as_array().unwrap().len(), dust["effect"]["sound"].is_null()), (2, true), "{dust}");
    let from = last(app);
    emit(app, "dust", 0.45);
    emit(app, "t03", 0.0);
    emit(app, "nothing_of_that_name", 1.0);
    frame(&mut e);
    let app = &mut e.app;
    assert_eq!(outcomes(app, from), ["silent", "inaudible", "unknown"]);
    let st = stats(app);
    assert_eq!(
        (u(&st["effects"]["dust"]["particles"]), u(&st["effects"]["dust"]["silent"]), u(&st["total"]["particles"])),
        (7, 1, 7),
        "{st}"
    );
    // The output suspended.
    gv_audio::set_suspended(app, true);
    let from = last(app);
    emit(app, "t03", 1.0);
    emit(app, "dust", 1.0);
    frame(&mut e);
    let app = &mut e.app;
    assert_eq!(outcomes(app, from), ["no_audio", "silent"]);
    assert_eq!(stats(app)["audio"], "suspended");
    gv_audio::set_suspended(app, false);
    let from = last(app);
    emit(app, "t03", 1.0);
    frame(&mut e);
    assert_eq!(outcomes(&mut e.app, from), ["played"]);
    accounted(&stats(&mut e.app));
}

/// Which variant and what jitter 24 bursts of one effect got, one a tick. Pinned: drawn from
/// the tick and the burst's place in it, the same in every run, natively and in wasm.
const GOLDEN_VARIANTS: (&str, &str) = ("111112020120002202112120", "2a38a0f2dc648d40");

/// The variant and the jitter of a burst come from its tick and its place in the tick, never
/// from the simulation's random numbers: the same in two runs, all variants are used, the
/// pitch stays within the jitter, and `core.Rng` is where it was.
#[test]
fn golden_variant_and_jitter_come_from_the_tick() {
    let run = || {
        let mut e = workshop();
        let rng = call(&mut e.app, "world.resource", json!({"name": "core.Rng"}));
        let from = last(&mut e.app);
        for _ in 0..24 {
            emit(&mut e.app, "impact_metal", 1.0);
            emit(&mut e.app, "impact_glass", 0.5);
            play(&mut e, 1);
        }
        let app = &mut e.app;
        assert_eq!(call(app, "world.resource", json!({"name": "core.Rng"})), rng, "the simulation's random numbers are untouched");
        let refs: Vec<Value> = call(app, "effect.info", json!({"name": "impact_metal"}))["sound"]["ref"].as_array().unwrap().clone();
        let bursts: Vec<Value> = bursts_after(app, from).into_iter().filter(|b| b["effect"] == "impact_metal").collect();
        assert_eq!(bursts.len(), 24);
        let mut variants = String::new();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in &bursts {
            assert_eq!(s(&b["outcome"]), "played");
            let v = refs.iter().position(|r| r == &b["sound"]).unwrap_or_else(|| panic!("not a variant: {b}"));
            variants.push(char::from(b'0' + v as u8));
            let pitch = f(&b["played_pitch"]);
            assert!((pitch - 1.0).abs() <= 0.0601 && pitch != 1.0, "jitter 0.06: {pitch}");
            for byte in pitch.to_bits().to_le_bytes() {
                h = (h ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        (variants, format!("{h:016x}"))
    };
    let (a, b) = (run(), run());
    assert_eq!(a, b);
    assert!(['0', '1', '2'].iter().all(|v| a.0.contains(*v)), "every variant is used: {}", a.0);
    assert_eq!((a.0.as_str(), a.1.as_str()), GOLDEN_VARIANTS);
}

// ------------------------------------------------------------------------------------ API

/// `effect.list`, `effect.info`, `effect.define`, `effect.recent` and `effect.stats`: what an
/// agent reads to know what there is to hear and what was heard.
#[test]
fn the_api_lists_describes_and_defines_effects() {
    let mut e = workshop();
    let app = &mut e.app;
    let list = call(app, "effect.list", json!({}));
    let names: Vec<&str> = list["effects"].as_array().unwrap().iter().map(|r| s(&r["name"])).collect();
    // The effects that are heard when something happens (three variants each), and the ones
    // that run (a loop, no sound of their own: the arc, the hum, the screwdriver's ratchet);
    // how many particle recipes each has.
    let shipped = [
        ("arc", 0, 5),
        ("bend", 3, 0),
        ("bend_weld", 3, 1),
        ("break", 3, 1),
        ("break_bolt", 3, 1),
        ("break_dock", 3, 1),
        ("break_hinge", 3, 2),
        ("break_screw", 3, 1),
        ("break_spring", 3, 1),
        ("break_weld", 3, 2),
        ("destroy_glass", 3, 3),
        ("destroy_metal", 3, 2),
        ("destroy_plastic", 3, 1),
        ("destroy_rubber", 3, 1),
        ("destroy_wood", 3, 2),
        ("dock", 3, 1),
        ("impact_glass", 3, 1),
        ("impact_metal", 3, 1),
        ("impact_metal_bright", 3, 1),
        ("impact_plastic", 3, 1),
        ("impact_rubber", 3, 1),
        ("impact_wood", 3, 1),
        ("lamp_glow", 0, 3),
        ("motor_hum", 0, 0),
        ("power_spark", 3, 1),
        ("screw_drive", 0, 1),
        ("switch", 3, 0),
    ];
    assert_eq!(names, shipped.map(|x| x.0));
    for (row, (name, variants, recipes)) in list["effects"].as_array().unwrap().iter().zip(shipped) {
        assert_eq!(
            (s(&row["file"]), s(&row["package"]), u(&row["variants"]), u(&row["particles"])),
            ("core:/tables/effects.json", "core", variants, recipes),
            "{row}"
        );
        // A loop where there is no sound of its own, but for `lamp_glow`: a silent held glow.
        assert_eq!(row["loop"].is_string(), variants == 0 && name != "lamp_glow", "{name}: {row}");
        assert!(s(&row["doc"]).len() > 10, "{row}");
    }
    assert_eq!((u(&list["max_effects"]), list.get("skipped")), (1024, None));
    let impact = &list["impact"];
    assert_eq!(
        (
            f(&impact["min_speed"]),
            f(&impact["full_energy"]),
            f(&impact["pitch_mass"]),
            f(&impact["pitch_power"]),
            u(&impact["refractory_ticks"]),
            u(&impact["settle_ticks"])
        ),
        (0.1, 0.006, 0.01, 0.08, 6, 30)
    );
    // Every material names an impact and a destroy effect the table has.
    let materials = call(app, "body.materials", json!({}));
    for (name, m) in materials["materials"].as_object().unwrap() {
        for event in ["impact", "destroy"] {
            let effect = s(&m["effects"][event]);
            assert!(names.contains(&effect) && effect.starts_with(event), "{name}.{event} = {effect}");
        }
    }
    // One effect.
    let info = call(app, "effect.info", json!({"name": "impact_metal"}));
    let sound = &info["sound"];
    let refs: Vec<&str> = sound["ref"].as_array().unwrap().iter().map(s).collect();
    assert_eq!(refs.len(), 3);
    assert!(
        refs.iter().all(|r| r.starts_with("synth:clank?") && r.contains("&gain=")),
        "canonical keys (every parameter, sorted): {refs:?}"
    );
    assert_eq!((f(&sound["volume"]), f(&sound["pitch"]), f(&sound["jitter"]), s(&sound["bus"])), (0.28, 1.0, 0.06, "sfx"));
    assert_eq!(info["used_by"], json!(["iron.impact", "steel.impact"]));
    assert_eq!(
        (s(&info["file"]), s(&info["package"]), u(&info["stats"]["emitted"])),
        ("core:/tables/effects.json", "core", 33),
        "most of the kits are steel: {info}"
    );
    let near = fails(app, "effect.info", json!({"name": "impact_metl"}), codes::NOT_FOUND);
    assert!(near.data["similar"].to_string().contains("impact_metal"), "{near:?}");
    // A new one, and one replaced: runtime recipes, marked as the API's.
    let ping = call(
        app,
        "effect.define",
        json!({"name": "ping", "sound": {"ref": "synth:clink?freq=3200", "volume": 0.5, "jitter": 0.1, "bus": "ui"}, "doc": "a test tone"}),
    );
    assert_eq!(
        (ping["replaced"] == false, s(&ping["effect"]["file"]), s(&ping["effect"]["doc"]), s(&ping["effect"]["sound"]["bus"])),
        (true, "api", "a test tone", "ui"),
        "{ping}"
    );
    let over = call(app, "effect.define", json!({"name": "impact_metal", "sound": {"ref": ["synth:thud?freq=90", "synth:thud?freq=95"]}}));
    assert_eq!(
        (over["replaced"] == true, over["effect"]["sound"]["ref"].as_array().unwrap().len(), f(&over["effect"]["sound"]["volume"])),
        (true, 2, 1.0),
        "{over}"
    );
    assert_eq!(over["effect"]["used_by"], json!(["iron.impact", "steel.impact"]), "and steel sounds like it from now on");
    let list = call(app, "effect.list", json!({}));
    let api: Vec<&str> = list["effects"].as_array().unwrap().iter().filter(|r| r["file"] == "api").map(|r| s(&r["name"])).collect();
    assert_eq!(api, ["impact_metal", "ping"]);
    // Defining is not state.
    let hash = app.state_hash_hex();
    call(app, "effect.define", json!({"name": "pong"}));
    assert_eq!(app.state_hash_hex(), hash);
    // The latest bursts, and reading on from a number.
    let from = last(app);
    for i in 0..5 {
        emit(app, "ping", (i + 1) as f32 / 5.0);
    }
    let latest = call(app, "effect.recent", json!({"limit": 2}));
    let seqs = |r: &Value| r["bursts"].as_array().unwrap().iter().map(|b| u(&b["seq"])).collect::<Vec<u64>>();
    assert_eq!(
        (seqs(&latest), u(&latest["next"]), u(&latest["missed"]), u(&latest["waiting"]), u(&latest["tick"])),
        (vec![from + 4, from + 5], from + 5, 0, 5, 120)
    );
    let page = call(app, "effect.recent", json!({"limit": 2, "after": from}));
    assert_eq!((seqs(&page), u(&page["next"])), (vec![from + 1, from + 2], from + 2));
    let rest = call(app, "effect.recent", json!({"after": from + 2}));
    assert_eq!((seqs(&rest), u(&rest["next"])), (vec![from + 3, from + 4, from + 5], from + 5));
    let none = call(app, "effect.recent", json!({"after": from + 5}));
    assert_eq!((seqs(&none), u(&none["next"]), u(&none["missed"])), (vec![], from + 5, 0));
    let b = &rest["bursts"][0];
    for key in ["seq", "tick", "effect", "pos", "layer", "strength", "pitch", "dir", "source", "known", "outcome"] {
        assert!(b.get(key).is_some(), "{key} of {b}");
    }
    // Beyond the 256 it keeps, it says how many were missed.
    for _ in 0..5 {
        for i in 0..60 {
            emit(&mut e.app, "ping", 0.5 + i as f32 / 200.0);
        }
        frame(&mut e);
    }
    let app = &mut e.app;
    let all = call(app, "effect.recent", json!({"limit": 256, "after": from}));
    assert_eq!((seqs(&all).len(), u(&all["missed"]), seqs(&all)[0]), (256, 49, from + 50), "{}", all["missed"]);
    let st = stats(app);
    for key in
        ["total", "refused", "effects", "impacts", "waiting", "recent", "pairs", "audio", "max_bursts_per_tick", "max_sounds_per_frame"]
    {
        assert!(st.get(key).is_some(), "{key} of {st}");
    }
    assert_eq!(
        (u(&st["effects"]["ping"]["emitted"]), u(&st["recent"]), u(&st["max_bursts_per_tick"]), u(&st["max_sounds_per_frame"])),
        (305, 256, 64, 12),
        "{st}"
    );
    // The packages mounted again (no file changed): what the API defined stays.
    call(app, "assets.reload", json!({}));
    wait(&mut e, None);
    let app = &mut e.app;
    assert_eq!(s(&call(app, "effect.info", json!({"name": "ping"}))["file"]), "api");
    assert_eq!(u(&call(app, "effect.info", json!({"name": "ping"}))["stats"]["emitted"]), 305, "and its counters");
    // The table file read again: what the API defined is gone, the file's recipe is back.
    call(app, "assets.reload", json!({"path": "core:/tables/effects.json"}));
    wait(&mut e, None);
    let app = &mut e.app;
    fails(app, "effect.info", json!({"name": "ping"}), codes::NOT_FOUND);
    assert_eq!(stats(app)["effects"].get("ping"), None, "an effect the table no longer has is not counted by name");
    let back = call(app, "effect.info", json!({"name": "impact_metal"}));
    assert_eq!((s(&back["file"]), back["sound"]["ref"].as_array().unwrap().len()), ("core:/tables/effects.json", 3));
    assert_eq!(u(&back["stats"]["emitted"]), 33, "the counters stay: {back}");
}

/// Every parameter of every method, given something it cannot be: a structured error with a
/// hint, never a panic, and nothing emitted or defined.
#[test]
fn hostile_parameters_are_refused_with_a_hint() {
    let mut e = workshop();
    let app = &mut e.app;
    let long = "x".repeat(300);
    let before = stats(app);
    let good = json!({"effect": "impact_metal", "pos": [0.0, 0.1]});
    let with = |k: &str, v: Value| {
        let mut p = good.clone();
        p[k] = v;
        p
    };
    let mut emits = vec![
        json!({}),
        json!(null),
        json!([1]),
        json!("impact_metal"),
        json!({"pos": [0, 0]}),
        json!({"effect": "impact_metal"}),
        with("extra", json!(1)),
    ];
    for bad in [json!(5), json!(null), json!(""), json!(["a"]), json!(long), json!("x".repeat(65))] {
        emits.push(with("effect", bad));
    }
    for bad in [
        json!(0),
        json!("here"),
        json!([1]),
        json!([1, 2, 3]),
        json!([null, 0]),
        json!(["NaN", 0]),
        json!([0, "Infinity"]),
        json!([1e39, 0]),
        json!([0, -1e39]),
        json!([1.0e7, 0]),
        json!({"x": 0, "y": 0}),
    ] {
        emits.push(with("pos", bad.clone()));
        emits.push(with("dir", bad));
    }
    for bad in [json!(-0.5), json!(1.5), json!("loud"), json!(null), json!([1]), json!(1e39), json!(-1e39), json!("NaN")] {
        emits.push(with("strength", bad));
    }
    for bad in [json!(0), json!(0.01), json!(-1), json!(9), json!("high"), json!(null), json!(1e39), json!("NaN")] {
        emits.push(with("pitch", bad));
    }
    for bad in [json!(1.5), json!("top"), json!(null), json!(1e12), json!(-1e12), json!([0])] {
        emits.push(with("layer", bad));
    }
    for p in emits {
        fails(app, "effect.emit", p, codes::INVALID_PARAMS);
    }
    for p in [json!({}), json!({"name": 5}), json!({"name": null}), json!({"name": ["a"]}), json!({"name": "impact_metal", "more": 1})] {
        fails(app, "effect.info", p, codes::INVALID_PARAMS);
    }
    for name in ["", "nope", "Impact_Metal", long.as_str()] {
        let err = fails(app, "effect.info", json!({"name": name}), codes::NOT_FOUND);
        assert!(err.message.len() < 200, "a long name is not repeated whole: {} bytes", err.message.len());
    }
    for p in [
        json!({"limit": 0}),
        json!({"limit": 257}),
        json!({"limit": -1}),
        json!({"limit": "all"}),
        json!({"limit": 1.5}),
        json!({"limit": 1e12}),
        json!({"after": -1}),
        json!({"after": "x"}),
        json!({"after": 1.5}),
        json!({"since": 3}),
    ] {
        fails(app, "effect.recent", p, codes::INVALID_PARAMS);
    }
    assert_eq!(call(app, "effect.recent", json!({"after": u64::MAX}))["bursts"], json!([]), "a number from the future is nothing yet");
    for m in ["effect.stats", "effect.list"] {
        fails(app, m, json!({"verbose": true}), codes::INVALID_PARAMS);
        fails(app, m, json!([1]), codes::INVALID_PARAMS);
    }
    // effect.define: the name, the sound, the particles, the doc.
    let sound = |k: &str, v: Value| {
        let mut snd = json!({"ref": "synth:clink"});
        snd[k] = v;
        json!({"name": "probe", "sound": snd})
    };
    let particle = |k: &str, v: Value| {
        let mut p = json!({});
        p[k] = v;
        json!({"name": "probe", "particles": [p]})
    };
    let mut defines = vec![
        json!({}),
        json!({"sound": {"ref": "synth:clink"}}),
        json!({"name": "probe", "extra": 1}),
        json!({"name": "probe", "doc": "d".repeat(401)}),
        json!({"name": "probe", "doc": 5}),
    ];
    for bad in [json!(""), json!("Loud"), json!("9lives"), json!("a b"), json!(long), json!(5), json!(null), json!("x".repeat(65))] {
        defines.push(json!({"name": bad}));
    }
    for bad in [json!("synth:clink"), json!(5), json!([]), json!({}), json!({"volume": 1.0})] {
        defines.push(json!({"name": "probe", "sound": bad}));
    }
    for bad in [
        json!(5),
        json!(null),
        json!(""),
        json!([]),
        json!(["synth:clink", 5]),
        json!(["synth:clink", ""]),
        json!((0..9).map(|i| format!("synth:clink?seed={i}")).collect::<Vec<_>>()),
        json!("core:/sounds/nothing_of_that_name.wav"),
        json!("nowhere:/x.wav"),
        json!("synth:kazoo"),
        json!("synth:clink?freq=NaN"),
        json!("synth:clink?freq=1e39"),
        json!("synth:clink?wobble=1"),
        json!(format!("synth:clink?seed={long}")),
    ] {
        defines.push(sound("ref", bad));
    }
    for (k, bads) in [
        ("volume", vec![json!(-0.1), json!(4.5), json!("NaN"), json!(1e39), json!(null), json!([1])]),
        ("pitch", vec![json!(0), json!(0.01), json!(8.5), json!(-1), json!(1e39), json!("high")]),
        ("jitter", vec![json!(-0.1), json!(0.6), json!(1e39), json!("some")]),
        ("bus", vec![json!("loud"), json!(5), json!(null)]),
        ("gain", vec![json!(1)]),
    ] {
        for bad in bads {
            defines.push(sound(k, bad));
        }
    }
    defines.push(json!({"name": "probe", "particles": (0..9).map(|_| json!({})).collect::<Vec<_>>()}));
    defines.push(json!({"name": "probe", "particles": {"count": 1}}));
    defines.push(json!({"name": "probe", "particles": [5]}));
    for (k, bads) in [
        ("count", vec![json!(0), json!(257), json!(-1), json!(1.5), json!("many"), json!(1e12)]),
        ("life", vec![json!(0), json!(11), json!(-1), json!(1e39), json!("long")]),
        ("speed", vec![json!(-1), json!(101), json!(1e39)]),
        ("spread", vec![json!(-1), json!(7), json!("wide")]),
        ("gravity", vec![json!(-11), json!(11), json!(1e39)]),
        ("drag", vec![json!(-1), json!(101)]),
        ("stretch", vec![json!(-1), json!(101)]),
        ("size", vec![json!(1), json!([1]), json!([0.01, 0.01, 0.01]), json!([-1, 0]), json!([1e39, 0]), json!(["big", 0]), json!([2, 0])]),
        (
            "color",
            vec![
                json!("red"),
                json!([[1, 1, 1, 1]]),
                json!([[1, 1, 1], [1, 1, 1]]),
                json!([[1, 1, 1, 1], [1e39, 0, 0, 0]]),
                json!([[1, 1, 1, 1], [-1, 0, 0, 0]]),
            ],
        ),
        ("blend", vec![json!("multiply"), json!(5)]),
        ("shape", vec![json!("star"), json!(null)]),
        ("glow", vec![json!(1)]),
    ] {
        for bad in bads {
            defines.push(particle(k, bad));
        }
    }
    for p in defines {
        fails(app, "effect.define", p, codes::INVALID_PARAMS);
    }
    fails(app, "effect.info", json!({"name": "probe"}), codes::NOT_FOUND);
    let after = stats(app);
    assert_eq!(
        (&after["total"], &after["refused"], &after["waiting"]),
        (&before["total"], &before["refused"], &before["waiting"]),
        "nothing was emitted"
    );
    // What a caller in Rust hands to `emit` is refused and counted, not stored.
    use gravivarg::effect::{Emit, Source, emit as emit_fn};
    let base = Emit {
        effect: "impact_metal",
        pos: [0.0, 0.0],
        layer: 0,
        strength: 1.0,
        dir: [0.0, 0.0],
        pitch: 1.0,
        soft: 0.0,
        source: Source::Game("test", None),
    };
    let bad = [
        Emit { pos: [f32::NAN, 0.0], ..base },
        Emit { pos: [0.0, f32::INFINITY], ..base },
        Emit { pos: [2.0e6, 0.0], ..base },
        Emit { strength: f32::NAN, ..base },
        Emit { strength: f32::INFINITY, ..base },
        Emit { pitch: f32::NAN, ..base },
        Emit { pitch: f32::NEG_INFINITY, ..base },
        Emit { effect: "", ..base },
        Emit { effect: &long, ..base },
    ];
    for b in bad {
        assert!(!emit_fn(app, b), "{b:?}");
    }
    // Out of range but finite is kept within; a direction that is no number is no direction.
    assert!(emit_fn(app, Emit { strength: 7.0, pitch: 100.0, dir: [f32::NAN, 1.0], layer: i32::MIN, ..base }));
    assert!(emit_fn(app, Emit { strength: -3.0, pitch: -1.0, dir: [f32::INFINITY, f32::INFINITY], ..base }));
    let st = stats(app);
    assert_eq!((u(&st["refused"]), u(&st["total"]["emitted"]) - u(&before["total"]["emitted"])), (9, 2), "{st}");
    let kept = recent(app);
    let (a, b) = (&kept[kept.len() - 2], &kept[kept.len() - 1]);
    assert_eq!(
        (f(&a["strength"]), f(&a["pitch"]), &a["dir"], f(&b["strength"]), f(&b["pitch"]), &b["dir"]),
        (1.0, 8.0, &json!([0.0, 0.0]), 0.0, 0.05, &json!([0.0, 0.0]))
    );
    frame(&mut e);
    let from = last(&mut e.app) - 2;
    assert_eq!(outcomes(&mut e.app, from), ["played", "inaudible"]);
}

// ------------------------------------------------------------------------------------ table files

fn effect_file(effects: Value) -> String {
    json!({"effects": effects}).to_string()
}

/// Warnings logged since `cursor` that say `word`.
fn warnings(app: &mut App, cursor: u64, word: &str) -> Vec<String> {
    let r = call(app, "log.tail", json!({"level": "warn", "after": cursor, "limit": 1000}));
    let lines = r["records"].as_array().unwrap().iter().filter(|r| r["target"] != "panic");
    lines.map(|r| format!("{} {}", s(&r["target"]), s(&r["msg"]))).filter(|l| l.contains(word)).collect()
}

/// A package's `tables/effects.json` adds effects and replaces the ones below it, and its
/// `impact` replaces the rule for hits. A file that cannot be used is left out whole, with one
/// warning, and listed with why: broken JSON, too many effects, numbers that are none or out
/// of range, a sound that does not exist, nine variants, a name of 300 bytes, a name stated
/// twice, an unknown field. A bundle adds none and is listed with the rule. Nothing panics,
/// and the world is the same with and without the files.
#[test]
fn table_files_add_replace_and_are_left_out_whole() {
    let root = tmp("tables");
    let good = json!({
        "doc": "A louder workshop",
        "impact": {"min_speed": 0.2, "full_energy": 0.01, "refractory_ticks": 3},
        "effects": {
            "impact_metal": {"doc": "a bell", "sound": {"ref": "synth:clink?freq=900", "volume": 0.2}},
            "whoosh": {"sound": {"ref": ["synth:thud?freq=80", "louder:/sounds/blip.wav"], "pitch": 0.5, "bus": "ui"}, "particles": [{"count": 12, "life": 0.3, "shape": "spark", "blend": "add", "color": [[1, 0.8, 0.2, 1], [1, 0.2, 0, 0]], "size": [0.002, 0.0005], "stretch": 2}]},
        }
    });
    package(&root, "louder", &[("tables/effects.json", good.to_string())]);
    // A sound file of its own: 8 samples of 16-bit mono PCM at 48 kHz.
    let mut wav: Vec<u8> = Vec::new();
    wav.extend(b"RIFF");
    wav.extend(52u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    for field in [1u16, 1] {
        wav.extend(field.to_le_bytes());
    }
    wav.extend(48_000u32.to_le_bytes());
    wav.extend(96_000u32.to_le_bytes());
    for field in [2u16, 16] {
        wav.extend(field.to_le_bytes());
    }
    wav.extend(b"data");
    wav.extend(16u32.to_le_bytes());
    for sample in [0i16, 8000, 16000, 8000, 0, -8000, -16000, -8000] {
        wav.extend(sample.to_le_bytes());
    }
    std::fs::create_dir_all(root.join("louder/sounds")).unwrap();
    std::fs::write(root.join("louder/sounds/blip.wav"), wav).unwrap();
    let long = "n".repeat(300);
    let snd = |k: &str, v: Value| {
        let mut sound = json!({"ref": "synth:clink"});
        sound[k] = v;
        effect_file(json!({"bad": {"sound": sound}}))
    };
    let bad: Vec<(&str, String, &str)> = vec![
        ("b01_broken", "{\"effects\": ".into(), "EOF"),
        ("b02_nan_token", "{\"effects\": {\"x\": {\"sound\": {\"ref\": \"synth:clink\", \"volume\": NaN}}}}".into(), "expected"),
        ("b03_many", effect_file(Value::Object((0..10_000).map(|i| (format!("e{i}"), json!({}))).collect())), "1024"),
        ("b04_nan_string", snd("volume", json!("NaN")), "expected f32"),
        ("b05_huge", snd("volume", json!(1e38)), "volume"),
        ("b06_overflow", snd("pitch", json!(1e39)), "out of range"),
        ("b07_no_such_file", snd("ref", json!("core:/sounds/no_such_sound.wav")), "no_such_sound"),
        ("b08_no_such_synth", snd("ref", json!("synth:kazoo")), "kazoo"),
        ("b09_nine_variants", snd("ref", json!((0..9).map(|i| format!("synth:clink?seed={i}")).collect::<Vec<_>>())), "8"),
        ("b10_long_name", effect_file(json!({long.clone(): {}})), "name"),
        ("b11_twice", "{\"effects\": {\"same\": {}, \"same\": {}}}".into(), "twice"),
        ("b12_unknown_field", effect_file(json!({"x": {"loudness": 1}})), "loudness"),
        ("b13_nine_particles", effect_file(json!({"x": {"particles": (0..9).map(|_| json!({})).collect::<Vec<_>>()}})), "8"),
        ("b14_color", effect_file(json!({"x": {"particles": [{"color": [[1, 1, 1, 1], [17, 0, 0, 0]]}]}})), "color"),
        ("b15_impact", json!({"impact": {"full_energy": 0}, "effects": {}}).to_string(), "full_energy"),
        ("b16_impact_nan", "{\"impact\": {\"min_speed\": \"NaN\"}}".into(), "expected f32"),
        ("b17_not_a_table", "[1, 2, 3]".into(), "expected"),
        ("b18_upper", effect_file(json!({"Loud": {}})), "name"),
        ("b19_jitter", snd("jitter", json!(0.9)), "jitter"),
        ("b20_null", "null".into(), "expected"),
    ];
    for (id, text, _) in &bad {
        package(&root, id, &[("tables/effects.json", text.clone())]);
    }
    let plain_hash = {
        let mut e = engine(None);
        step(&mut e.app, 150);
        e.app.state_hash_hex()
    };
    let mut e = engine_over(&[&root], None);
    let app = &mut e.app;
    let list = call(app, "effect.list", json!({}));
    let names: Vec<&str> = list["effects"].as_array().unwrap().iter().map(|r| s(&r["name"])).collect();
    assert_eq!(names.len(), 28, "the shipped twenty-seven and one more: {names:?}");
    let row =
        |name: &str| list["effects"].as_array().unwrap().iter().find(|r| r["name"] == name).unwrap_or_else(|| panic!("no {name}")).clone();
    assert_eq!(
        (
            s(&row("impact_metal")["file"]),
            s(&row("impact_metal")["package"]),
            u(&row("impact_metal")["variants"]),
            s(&row("impact_metal")["doc"])
        ),
        ("louder:/tables/effects.json", "louder", 1, "a bell"),
        "replaced whole"
    );
    assert_eq!((s(&row("whoosh")["package"]), u(&row("whoosh")["variants"]), u(&row("whoosh")["particles"])), ("louder", 2, 1));
    assert_eq!(s(&row("impact_wood")["package"]), "core");
    // A later file's `impact` replaces the rule whole: what it does not state is the default.
    let impact = &list["impact"];
    assert_eq!(
        (
            f(&impact["min_speed"]),
            f(&impact["full_energy"]),
            f(&impact["pitch_mass"]),
            f(&impact["pitch_power"]),
            u(&impact["refractory_ticks"]),
            u(&impact["settle_ticks"])
        ),
        (0.2, 0.01, 0.01, 0.08, 3, 30)
    );
    let whoosh = call(app, "effect.info", json!({"name": "whoosh"}));
    assert_eq!(whoosh["sound"]["ref"][1], "louder:/sounds/blip.wav", "{whoosh}");
    assert!(s(&whoosh["sound"]["ref"][0]).starts_with("synth:thud?"));
    assert_eq!(
        (f(&whoosh["particles"][0]["life"]), s(&whoosh["particles"][0]["shape"]), s(&whoosh["particles"][0]["blend"])),
        (0.3, "spark", "add")
    );
    // The files left out, each with why.
    let skipped: Vec<(String, String)> =
        list["skipped"].as_array().unwrap().iter().map(|k| (s(&k["file"]).to_string(), s(&k["reason"]).to_string())).collect();
    let files: Vec<&str> = skipped.iter().map(|k| k.0.as_str()).collect();
    let want: Vec<String> = bad.iter().map(|b| format!("{}:/tables/effects.json", b.0)).collect();
    assert_eq!(files, want.iter().map(String::as_str).collect::<Vec<_>>());
    let unclear: Vec<String> = bad
        .iter()
        .zip(&skipped)
        .filter(|((_, _, word), (_, reason))| !reason.contains(word))
        .map(|((id, _, word), (_, reason))| format!("{id}: '{reason}' does not say '{word}'"))
        .collect();
    assert!(unclear.is_empty(), "{unclear:#?}");
    for ((id, _, _), (_, reason)) in bad.iter().zip(&skipped) {
        assert!(reason.len() < 400, "{id}: a reason of {} bytes", reason.len());
        assert_eq!(warnings(app, 0, &format!("{id}:/tables")).len(), 1, "{id}: one warning");
    }
    // Frames and ticks later the warnings are still one each, and the world is the plain one.
    step(app, 150);
    for _ in 0..5 {
        frame(&mut e);
    }
    let app = &mut e.app;
    assert_eq!(warnings(app, 0, "b01_broken:/tables").len(), 1);
    assert_eq!(app.state_hash_hex(), plain_hash, "table files changed the simulation");
    let st = stats(app);
    assert!(u(&st["impacts"]["heard"]) < 19, "with min_speed 0.2 fewer hits of the start are heard: {st}");
    // A bundle's table is not read: listed with the rule, one warning.
    let cursor = call(app, "log.tail", json!({"limit": 1}))["cursor"].as_u64().unwrap_or(0);
    call(app, "bundle.new", json!({"id": "soundbundle", "dependencies": {"core": ">=0.1"}}));
    call(
        app,
        "bundle.write",
        json!({"path": "soundbundle:/tables/effects.json", "text": effect_file(json!({"boing": {"sound": {"ref": "synth:thud"}}}))}),
    );
    call(app, "assets.reload", json!({}));
    wait(&mut e, None);
    let app = &mut e.app;
    let list = call(app, "effect.list", json!({}));
    assert_eq!(list["effects"].as_array().unwrap().len(), 28, "a bundle adds no effect (the shipped 27 and whoosh)");
    let rule: Vec<&Value> =
        list["skipped"].as_array().unwrap().iter().filter(|k| k["file"] == "soundbundle:/tables/effects.json").collect();
    assert_eq!(rule.len(), 1, "{list}");
    assert_eq!(s(&rule[0]["reason"]), gravivarg::effect::BUNDLE_TABLE_REASON);
    assert!(
        s(&rule[0]["reason"]).contains("a bundle adds no effects (docs/systems/bundles.md)")
            && s(&rule[0]["reason"]).contains("effect.define")
    );
    assert_eq!(warnings(app, cursor, "soundbundle").len(), 1, "one warning names the file");
    assert_eq!(warnings(app, cursor, "b01_broken:/tables").len(), 0, "and the files already warned about are not warned about again");
    call(app, "effect.define", json!({"name": "boing", "sound": {"ref": "synth:thud"}}));
}

// ------------------------------------------------------------------------------------ levels

/// The bursts `(effect, strength, pitch, x)` emitted into one frame at bench height: the peak
/// of the stereo output while they play, and the samples that clipped.
fn peak_of(e: &mut Engine, bursts: &[(&str, f32, f32, f32)]) -> (f32, u64) {
    call(&mut e.app, "audio.stop", json!({"all": true}));
    render(&mut e.app, 0.05);
    for (effect, strength, pitch, x) in bursts {
        call(&mut e.app, "effect.emit", json!({"effect": effect, "pos": [x, 0.0], "strength": strength, "pitch": pitch}));
    }
    let from = last(&mut e.app) - bursts.len() as u64;
    frame(e);
    assert!(outcomes(&mut e.app, from).iter().all(|o| o == "played"), "{:?}", outcomes(&mut e.app, from));
    let r = call(&mut e.app, "audio.render_offline", json!({"seconds": 2.0, "channels": 2}));
    assert_eq!(r["voices_after"], 0, "longer than 2 s: {bursts:?}");
    (f(&r["peak"]), u(&r["clipped"]))
}

/// One variant of a shipped effect as an effect of its own (`effect.define`), with the
/// shipped volume.
fn single(app: &mut App, effect: &str, variant: usize) -> String {
    let info = call(app, "effect.info", json!({"name": effect}));
    let name = format!("one_{effect}_{variant}");
    define(app, &name, json!({"ref": info["sound"]["ref"][variant], "volume": info["sound"]["volume"]}));
    name
}

/// No effect clips: every variant of every shipped effect, alone at strength 1, as low and as
/// high as a hit can pitch it, in the middle of the bench and at its edge, stays far under
/// full scale (an impact under 0.3, a destruction under 0.5), and is there to be heard. Half
/// the strength is half the level. Three parts that hit the bench in the same frame (steel,
/// glass and plastic on wood: four sounds, whatever variants they draw) stay under 0.9.
#[test]
fn no_effect_clips_and_three_parts_in_a_frame_stay_under_the_knee() {
    let mut e = workshop();
    let list = call(&mut e.app, "effect.list", json!({}));
    let mut loudest = 0.0f32;
    for row in list["effects"].as_array().unwrap() {
        let effect = s(&row["name"]);
        let limit = if effect.starts_with("impact") { 0.3 } else { 0.5 };
        for v in 0..u(&row["variants"]) as usize {
            let one = single(&mut e.app, effect, v);
            let (full, clipped) = peak_of(&mut e, &[(&one, 1.0, 1.0, 0.0)]);
            assert!(clipped == 0 && full < limit && full > 0.1, "{effect} variant {v}: peak {full}, {clipped} clipped");
            let (half, _) = peak_of(&mut e, &[(&one, 0.5, 1.0, 0.0)]);
            assert!((half - full / 2.0).abs() < 0.002, "{effect} variant {v}: {half} at half strength, {full} at full");
            for (pitch, x) in [(0.5, 0.0), (2.0, 0.0), (1.0, 0.24), (1.0, -0.24)] {
                let (peak, clipped) = peak_of(&mut e, &[(&one, 1.0, pitch, x)]);
                assert!(clipped == 0 && peak < limit && peak > 0.05, "{effect} variant {v} at pitch {pitch}, x {x}: peak {peak}");
                loudest = loudest.max(peak);
            }
            loudest = loudest.max(full);
        }
    }
    assert!(loudest < 0.5, "{loudest}");
    // Three parts on the bench in one frame, every combination of the variants they can draw.
    let mut worst = 0.0f32;
    for metal in 0..3 {
        for glass in 0..3 {
            for other in 0..3 {
                let names = [
                    single(&mut e.app, "impact_metal", metal),
                    single(&mut e.app, "impact_glass", glass),
                    single(&mut e.app, "impact_plastic", other),
                    single(&mut e.app, "impact_wood", other),
                ];
                // A 40 g weight, a marble and a small gear, each as it pitches; the bench low.
                // They ask for 0.28 + 0.37 + 0.42 + 0.38 = 1.45 together: the level budget
                // starts them at 0.9 / 1.45 of that, under the knee of the limiter.
                let bursts = [
                    (names[0].as_str(), 1.0, 0.895, 0.0),
                    (names[1].as_str(), 1.0, 1.05, 0.0),
                    (names[2].as_str(), 1.0, 1.095, 0.0),
                    (names[3].as_str(), 1.0, 0.88, 0.0),
                ];
                let (peak, clipped) = peak_of(&mut e, &bursts);
                assert!(clipped == 0 && peak < 0.75, "variants {metal} {glass} {other}: peak {peak}, {clipped} clipped");
                worst = worst.max(peak);
            }
        }
    }
    println!("loudest effect alone {loudest:.3}; three parts and the bench in a frame {worst:.3}");
    assert!(worst > 0.2, "{worst}");
}

// ------------------------------------------------------------------------------------ golden

/// What a fixed scene sounds like: a weight, a marble and a gear dropped on the bench, then
/// the marble destroyed; 150 ticks, a frame and 1/60 s of the offline mixer after each. The
/// hash of everything the mixer played, the ticks with sound in them, and the bursts. The
/// same natively and in wasm.
const GOLDEN_DROP_SCENE: (&str, usize, &str) = ("7701f02e6ca1b227", 79, "4198d47012efd438");

#[test]
fn golden_render_of_a_drop_scene() {
    let mut e = workshop();
    call(&mut e.app, "audio.stop", json!({"all": true}));
    render(&mut e.app, 0.05);
    let from = last(&mut e.app);
    spawn(&mut e.app, "weight", [0.0, 0.14], 1);
    let marble = spawn(&mut e.app, "marble", [0.06, 0.19], 1);
    spawn(&mut e.app, "gear_12", [-0.06, 0.1], 1);
    let (mut h, mut loud, mut peak, mut energy): (u64, usize, f32, f64) = (0xcbf2_9ce4_8422_2325, 0, 0.0, 0.0);
    for tick in 0..150 {
        if tick == 110 {
            call(&mut e.app, "body.destroy", json!({"entity": marble}));
        }
        play(&mut e, 1);
        let r = call(&mut e.app, "audio.render_offline", json!({"seconds": 1.0 / 60.0, "channels": 2}));
        assert_eq!((u(&r["frames"]), u(&r["clipped"])), (800, 0), "{r}");
        for byte in s(&r["hash"]).bytes() {
            h = (h ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        loud += usize::from(f(&r["rms"]) > 0.0);
        peak = peak.max(f(&r["peak"]));
        energy += f64::from(f(&r["rms"])).powi(2);
    }
    let bursts = bursts_after(&mut e.app, from);
    let rms = (energy / 150.0).sqrt();
    println!("drop scene: {} bursts, {loud} of 150 ticks with sound, peak {peak:.3}, rms {rms:.4}", bursts.len());
    assert!(rms > 0.001 && peak > 0.05 && peak < 0.9, "rms {rms}, peak {peak}");
    assert!(
        bursts.iter().filter(|b| b["outcome"] == "played").count() >= 7,
        "three hits, the bench each time, and the end of the marble: {bursts:?}"
    );
    assert_eq!(bursts.iter().filter(|b| b["effect"] == "destroy_glass" && b["outcome"] == "played").count(), 1);
    assert_eq!((format!("{h:016x}").as_str(), loud, digest(&bursts).as_str()), GOLDEN_DROP_SCENE);
}

// ------------------------------------------------------------------------------------ the rule

/// Impacts handed to `effect.impacts` as physics would (a system right before it sends what
/// the test queued): the rule itself, without a simulation around it.
#[test]
fn the_impact_rule() {
    use gv_physics::Impact;
    let queue: Rc<RefCell<Vec<Impact>>> = Rc::new(RefCell::new(Vec::new()));
    let feed = queue.clone();
    let mut e = engine_with(Some("none"), move |app| {
        app.add_system(Stage::PostTick, "test.impacts", 870, move |app| {
            let mut events = app.events_mut::<Impact>();
            events.0.extend(feed.borrow_mut().drain(..));
        });
    });
    let app = &mut e.app;
    call(app, "physics.set_gravity", json!({"gravity": [0.0, 0.0]}));
    let mut thing = |name: &str, x: f32, kind: &str, mass: Option<f32>, material: Option<&str>, layer: i32| {
        let mut c = json!({
            "core.Transform2D": {"pos": [x, 0.0]},
            "physics.RigidBody": {"kind": kind},
            "physics.Collider": {"shape": {"circle": {"radius": 0.01}}},
            "physics.DepthLayer": {"index": layer},
        });
        if let Some(mass) = mass {
            c["physics.MassProps"] = json!({"mass": mass, "center": [0.0, 0.0]});
        }
        if let Some(material) = material {
            c["body.Body"] = json!({"material": material});
        }
        ent(&call(app, "entity.spawn", json!({"name": name, "components": c}))["entity"])
    };
    let steel = thing("steel", 0.0, "dynamic", Some(0.04), Some("steel"), 2);
    let glass = thing("glass", 1.0, "dynamic", Some(0.01), Some("glass"), 3);
    let wall = thing("wall", 2.0, "fixed", None, Some("wood"), 0);
    let wall2 = thing("wall2", 3.0, "fixed", Some(5.0), Some("wood"), 0);
    let plain = thing("plain", 4.0, "dynamic", Some(0.02), None, 1);
    let derived = thing("derived", 5.0, "dynamic", None, Some("rubber"), 1);
    let twin = thing("twin", 6.0, "dynamic", Some(0.04), Some("steel"), 2);
    step(app, 2);
    assert_eq!(u(&stats(app)["impacts"]["seen"]), 0, "nothing touches");
    let hit = |a: Entity, b: Entity, impulse: f32, force: f32| Impact { a, b, point: [0.25, 0.5], normal: [0.0, 1.0], force, impulse };
    // What one tick with these impacts emits, and what the rule counted.
    let tick = |app: &mut App, hits: &[Impact]| {
        let (from, before) = (last(app), stats(app)["impacts"].clone());
        queue.borrow_mut().extend_from_slice(hits);
        step(app, 1);
        let after = stats(app)["impacts"].clone();
        let d = |k: &str| u(&after[k]) - u(&before[k]);
        assert_eq!(d("seen"), hits.len() as u64);
        (bursts_after(app, from), [d("heard"), d("soft"), d("chatter"), d("mute")])
    };
    // Two bodies with a mass: reduced mass 8 g; 0.004 N·s is 0.5 m/s and 1 mJ.
    let (b, counted) = tick(app, &[hit(steel, glass, 0.004, 1.0)]);
    assert_eq!(counted, [1, 0, 0, 0]);
    assert_eq!(b.len(), 2);
    let want = (0.001f32 / 0.006).sqrt();
    for (burst, effect, me, other, layer, pitch) in
        [(&b[0], "impact_metal", steel, glass, 2, (0.01f32 / 0.04).powf(0.08)), (&b[1], "impact_glass", glass, steel, 3, 1.0)]
    {
        assert_eq!(
            (s(&burst["effect"]), ent(&burst["entity"]), ent(&burst["other"]), &burst["layer"], &burst["pos"]),
            (effect, me, other, &json!(layer), &json!([0.25, 0.5])),
            "{burst}"
        );
        assert!((f(&burst["strength"]) - want).abs() < 1e-6 && (f(&burst["pitch"]) - pitch).abs() < 1e-3, "{burst}");
        // The normal points from a to b, and steel (a, 40 g) is the heavier.
        assert_eq!(burst["dir"], json!([0.0, 1.0]), "along the normal, out of the heavier, the same for both");
    }
    step(app, 10);
    // The direction is the way the hit throws things: out of the heavier body, whichever of
    // the two is `a`; what has no mass of its own is the heaviest; equals: from a to b.
    for (a, b_, want) in
        [(glass, steel, -1.0), (steel, wall, -1.0), (wall, steel, 1.0), (steel, derived, -1.0), (steel, twin, 1.0), (twin, steel, 1.0)]
    {
        let (b, _) = tick(app, &[hit(a, b_, 0.02, 1.0)]);
        assert!(!b.is_empty(), "{a} {b_}");
        for burst in &b {
            assert_eq!(burst["dir"], json!([0.0, want]), "{a} against {b_}: {burst}");
        }
        step(app, 10);
    }
    // Against something without a mass of its own the part's mass counts: 40 g at 0.1 m/s is
    // the slowest hit that is heard. A fixed body is infinitely heavy whatever its MassProps
    // say, and so is a dynamic one whose mass physics derives from its shape.
    for (other, effect) in [(wall, "impact_wood"), (wall2, "impact_wood"), (derived, "impact_rubber")] {
        let (b, counted) = tick(app, &[hit(steel, other, 0.0041, 0.0)]);
        assert_eq!((counted, b.len()), ([1, 0, 0, 0], 2), "{b:?}");
        assert_eq!((s(&b[0]["effect"]), s(&b[1]["effect"]), f(&b[1]["pitch"])), ("impact_metal", effect, 0.88));
        assert!((f(&b[0]["strength"]) - (0.0041f32 * 0.0041 / 0.08 / 0.006).sqrt()).abs() < 1e-6, "{}", b[0]);
        let (b, counted) = tick(app, &[hit(steel, other, 0.0039, 1.0e9)]);
        assert_eq!((counted, b.len()), ([0, 1, 0, 0], 0), "under min_speed, whatever the force says");
        step(app, 10);
    }
    // Neither has a mass, or the numbers are none: nothing.
    let nothing = [
        hit(wall, wall2, 1.0, 1.0),
        hit(steel, glass, f32::NAN, 1.0),
        hit(steel, glass, f32::INFINITY, 1.0),
        hit(steel, glass, -0.004, 1.0),
        hit(steel, glass, 0.0, 1.0),
        Impact { point: [f32::NAN, 0.0], ..hit(steel, glass, 0.004, 1.0) },
        Impact { point: [0.0, f32::INFINITY], ..hit(steel, glass, 0.004, 1.0) },
    ];
    let (b, counted) = tick(app, &nothing);
    assert_eq!((counted, b.len()), ([0, 7, 0, 0], 0), "{b:?}");
    // Without a body.Body it is made of the default material (steel); a hit that takes more
    // than the full energy is at strength 1. A normal that is no number is no direction.
    let (b, counted) = tick(app, &[Impact { normal: [f32::NAN, 0.0], ..hit(wall, plain, 0.5, 1.0) }]);
    assert_eq!(counted, [1, 0, 0, 0]);
    assert_eq!(
        (s(&b[0]["effect"]), s(&b[1]["effect"]), f(&b[0]["strength"]), &b[1]["dir"], &b[1]["layer"]),
        ("impact_wood", "impact_metal", 1.0, &json!([0.0, 0.0]), &json!(1))
    );
    step(app, 10);
    // Chatter: within 6 ticks of its last burst a pair is heard again only when it hits at
    // least twice as strong; then that one is what the next is measured against.
    let strength_of = |impulse: f32| (impulse * impulse / (2.0 * 0.008) / 0.006).sqrt();
    let (b, _) = tick(app, &[hit(steel, glass, 0.002, 1.0)]);
    assert!((f(&b[0]["strength"]) - strength_of(0.002)).abs() < 1e-6);
    let (b, counted) = tick(app, &[hit(steel, glass, 0.0039, 1.0)]);
    assert_eq!((counted, b.len()), ([0, 0, 1, 0], 0), "not twice as strong, a tick later");
    step(app, 3);
    let (b, counted) = tick(app, &[hit(steel, glass, 0.004, 1.0)]);
    assert_eq!((counted, b.len()), ([1, 0, 0, 0], 2), "twice as strong: heard");
    let (_, counted) = tick(app, &[hit(steel, glass, 0.0079, 1.0)]);
    assert_eq!(counted, [0, 0, 1, 0], "measured against the last one heard");
    // Another pair is not held back by this one, in either order of the same tick.
    let (b, counted) = tick(app, &[hit(steel, wall, 0.005, 1.0), hit(steel, glass, 0.001, 1.0)]);
    assert_eq!((counted, b.len()), ([1, 0, 1, 0], 2));
    // Six ticks after its last burst the pair starts afresh, however weak.
    step(app, 4);
    let (b, counted) = tick(app, &[hit(steel, glass, 0.001, 1.0)]);
    assert_eq!((counted, b.len()), ([1, 0, 0, 0], 2), "{b:?}");
    // A material that names no impact effect is mute; when both are, nothing is heard.
    call(app, "body.define_material", json!({"name": "felt", "density": 300.0, "friction": 0.9}));
    for part in [steel, glass] {
        call(app, "body.set", json!({"entity": part, "material": "felt"}));
    }
    step(app, 10);
    let (b, counted) = tick(app, &[hit(steel, glass, 0.004, 1.0)]);
    assert_eq!((counted, b.len()), ([0, 0, 0, 1], 0));
    let (b, counted) = tick(app, &[hit(steel, wall, 0.02, 1.0)]);
    assert_eq!(
        (counted, b.len(), s(&b[0]["effect"]), ent(&b[0]["entity"])),
        ([1, 0, 0, 0], 1, "impact_wood", wall),
        "only the wall sounds"
    );
    let st = stats(app);
    assert_eq!(u(&st["total"]["dropped"]) + u(&st["refused"]), 0, "{st}");
}
